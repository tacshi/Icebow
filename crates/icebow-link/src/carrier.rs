use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use iroh::{
    Endpoint, RelayUrl, SecretKey, TransportAddr,
    address_lookup::{DnsAddressLookup, PkarrPublisher, PkarrResolver},
    endpoint::{
        Connection, LocalTransportAddr, presets,
        transports::{Addr, AddrKind, PathSelection, PathSelectionContext, PathSelectionData, PathSelector},
    },
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{
    RelayProbe, Transport, proxy,
    relays::{Relays, relay},
    tailscale::{is_fake_tun_ip, on_tailnet},
};

const IPV6_RTT_ADVANTAGE: Duration = Duration::from_millis(3);
const RTT_SWITCHING_MIN: Duration = Duration::from_millis(5);
const ENDPOINT_NUDGE_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("icebow-link")
            .enable_all()
            .build()
            .expect("a runtime for the link");
        #[cfg(any(target_os = "android", target_os = "ios"))]
        crate::tailscale::ensure_sigchld_on_altstack(rt.handle());
        rt
    })
}

pub(crate) const ALPN: &[u8] = b"icebow/link/1";

const HEADER: usize = 4096;

pub(crate) const PROBE_CLOSED: u8 = 0;
pub(crate) const PROBE_OPEN: u8 = 1;
pub(crate) const PROBE_DENIED: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "open", rename_all = "snake_case")]
pub(crate) enum Open {
    Control {},
    Reverse {},
    Pair {
        name: String,
        #[serde(default)]
        far: bool,
    },
    Tcp {
        port: u16,
    },
    Probe {
        port: u16,
    },
}

pub(crate) async fn send_open<W: AsyncWrite + Unpin>(send: &mut W, open: &Open) -> Result<()> {
    let body = serde_json::to_vec(open)?;
    send.write_u16(u16::try_from(body.len())?).await?;
    send.write_all(&body).await?;
    Ok(())
}

pub(crate) async fn recv_open<R: AsyncRead + Unpin>(recv: &mut R) -> Result<Open> {
    let len = recv.read_u16().await? as usize;
    anyhow::ensure!(len <= HEADER, "a stream's header is too long");
    let mut body = vec![0; len];
    recv.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PathTier {
    Primary,
    /// Through Tailscale, which takes its own share of the time a path with no tunnel does not.
    Tailnet,
    Backup,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum CandidatePathKind {
    Ip { remote: IpAddr, local: Option<IpAddr>, ipv6: bool },
    Relay,
    Other,
}

pub(crate) fn path_sort_key(kind: CandidatePathKind, rtt: Duration, allow_tailnet: bool) -> Option<(PathTier, i128)> {
    match kind {
        CandidatePathKind::Ip { remote, local, ipv6 } => {
            if !allows_ip_on_path(remote, allow_tailnet)
                || local.is_some_and(|ip| !allows_local_ip_on_path(ip, allow_tailnet))
            {
                return None;
            }
            let bias = if ipv6 { -(IPV6_RTT_ADVANTAGE.as_nanos() as i128) } else { 0 };
            let tier = if on_tailnet(remote) { PathTier::Tailnet } else { PathTier::Primary };
            Some((tier, (rtt.as_nanos() as i128).saturating_add(bias)))
        }
        CandidatePathKind::Relay => Some((PathTier::Backup, rtt.as_nanos() as i128)),
        CandidatePathKind::Other => Some((PathTier::Primary, rtt.as_nanos() as i128)),
    }
}

fn should_switch_path(current_key: Option<(PathTier, i128)>, best_key: (PathTier, i128)) -> bool {
    let Some((current_tier, current_biased)) = current_key else {
        return true;
    };
    if current_tier != best_key.0 { true } else { best_key.1 + RTT_SWITCHING_MIN.as_nanos() as i128 <= current_biased }
}

/// Custom [`PathSelector`] matching `iroh`'s `BiasedRttPathSelector` while isolating Tailscale
/// (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`) to `Relays::Tailscale` and rejecting Fake-IP TUN
/// (`198.18.0.0/15`) routes in every mode.
#[derive(Debug, Clone)]
pub(crate) struct IcebowPathSelector {
    allow_tailnet: bool,
}

impl IcebowPathSelector {
    pub(crate) const fn new(allow_tailnet: bool) -> Self {
        Self { allow_tailnet }
    }
}

impl PathSelector for IcebowPathSelector {
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
        let current = ctx.current();
        let mut best: Option<(PathSelectionData<'_>, (PathTier, i128))> = None;
        let mut current_key: Option<(PathTier, i128)> = None;

        for psd in ctx.paths() {
            let Some(stats) = psd.stats() else { continue };
            let network_path = psd.network_path();
            let kind = match network_path.remote() {
                Addr::Ip(sock) => {
                    let local = match network_path.local() {
                        LocalTransportAddr::Ip(ip) => ip,
                        _ => None,
                    };
                    CandidatePathKind::Ip { remote: sock.ip(), local, ipv6: network_path.addr_kind() == AddrKind::IpV6 }
                }
                Addr::Relay(..) => CandidatePathKind::Relay,
                Addr::Custom(..) => CandidatePathKind::Other,
            };
            let Some(key) = path_sort_key(kind, stats.rtt, self.allow_tailnet) else {
                continue;
            };
            if Some(network_path) == current && current_key.is_none_or(|c| key < c) {
                current_key = Some(key);
            }
            if best.as_ref().is_none_or(|(_, b)| key < *b) {
                best = Some((psd, key));
            }
        }

        let mut selection = PathSelection::none();
        if let Some((best_psd, best_key)) = best
            && should_switch_path(current_key, best_key)
        {
            selection.set(&best_psd);
        }
        selection
    }
}

pub(crate) async fn endpoint(key: SecretKey, accepts: bool, relays: &Relays, port: Option<u16>) -> Result<Endpoint> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let allow_tailnet = *relays == Relays::Tailscale;
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(relays.mode())
        .path_selector(Arc::new(IcebowPathSelector::new(allow_tailnet)));
    if let Some(proxy_url) = proxy::iroh_proxy_url(&proxy::proxy(), relays) {
        builder = builder.proxy_url(proxy_url);
    }
    if *relays == Relays::Public {
        if accepts {
            builder = builder.address_lookup(PkarrPublisher::n0_dns());
        }
        builder = builder.address_lookup(PkarrResolver::n0_dns()).address_lookup(DnsAddressLookup::n0_dns());
    }
    if let Some(port) = port {
        builder = builder.bind_addr((Ipv4Addr::UNSPECIFIED, port)).ok().context("that is not a port to listen on")?;
    }
    if accepts {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    Ok(builder.bind().await?)
}

/// Binds a throwaway relay-only [`Endpoint`] with a fresh key, for checking whether a host is
/// reachable through its relay the way a remote computer would reach it.
pub(crate) async fn relay_probe_endpoint(relays: &Relays) -> Result<Endpoint> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .relay_mode(relays.mode())
        .clear_ip_transports();
    if let Some(proxy_url) = proxy::iroh_proxy_url(&proxy::proxy(), relays) {
        builder = builder.proxy_url(proxy_url);
    }
    Ok(builder.bind().await?)
}

const RELAY_PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// Probes a custom relay address (`https://<token>@relay.example.com`) using a throwaway
/// relay-only iroh endpoint, verifying transport reachability, TLS, and token authentication.
pub fn probe_relay(address: &str) -> std::result::Result<RelayProbe, String> {
    runtime().block_on(probe_relay_async(address))
}

/// Async variant of [`probe_relay`].
pub async fn probe_relay_async(address: &str) -> std::result::Result<RelayProbe, String> {
    probe_relay_with_timeout(address, RELAY_PROBE_TIMEOUT).await
}

async fn probe_relay_with_timeout(address: &str, timeout: Duration) -> std::result::Result<RelayProbe, String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("Enter a relay address first (https://<token>@relay.example.com).".to_owned());
    }
    let Some((url, token)) = relay(trimmed) else {
        return Err("Relay address must look like https://<token>@relay.example.com.".to_owned());
    };
    let host = url.host_str().unwrap_or("relay").to_owned();
    let relays = Relays::Own(trimmed.to_owned());
    let started = Instant::now();
    let endpoint = relay_probe_endpoint(&relays).await.map_err(|err| format!("Could not start relay test: {err}"))?;
    let connected = tokio::time::timeout(timeout, endpoint.online()).await.is_ok() && has_connected_relay(&endpoint);
    let latency_ms = started.elapsed().as_millis().max(1) as u64;
    endpoint.close().await;
    if connected {
        return Ok(RelayProbe { url: url.to_string(), latency_ms });
    }
    if token.is_some() {
        Err(format!(
            "Could not connect to {host}. Check that icebow-relay is running, HTTPS is reachable, and the token matches."
        ))
    } else {
        Err(format!(
            "Could not connect to {host}. Check that icebow-relay is running, HTTPS is reachable, and include its token \
             if required."
        ))
    }
}

type ClientEndpointPool = std::sync::Mutex<std::collections::HashMap<([u8; 32], String), Endpoint>>;

fn client_endpoint_pool() -> &'static ClientEndpointPool {
    static POOL: OnceLock<ClientEndpointPool> = OnceLock::new();
    POOL.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Evicts and closes all cached client [`Endpoint`]s so subsequent dials bind fresh endpoints with
/// updated network/proxy settings.
pub(crate) fn clear_client_endpoints() {
    let drained: Vec<Endpoint> = {
        let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
        pool.drain().map(|(_, ep)| ep).collect()
    };
    if drained.is_empty() {
        return;
    }
    runtime().spawn(async move {
        for ep in drained {
            ep.close().await;
        }
    });
}

/// Returns a shared, long-lived client [`Endpoint`] for `(key, relays)` so repeated or concurrent
/// dials reuse an already-online relay session and never trigger `Status::SameEndpointIdConnected`
/// self-eviction on `iroh-relay`.
pub(crate) async fn cached_client_endpoint(key: SecretKey, relays: &Relays) -> Result<Endpoint> {
    let cache_key = (key.to_bytes(), relays.name().to_owned());
    {
        let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = pool.get(&cache_key) {
            if !existing.is_closed() {
                return Ok(existing.clone());
            }
            pool.remove(&cache_key);
        }
    }
    let fresh = endpoint(key, false, relays, None).await?;
    let raced = {
        let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = pool.get(&cache_key).filter(|ep| !ep.is_closed()).cloned() {
            Some(existing)
        } else {
            pool.insert(cache_key, fresh.clone());
            None
        }
    };
    if let Some(raced) = raced {
        fresh.close().await;
        return Ok(raced);
    }
    Ok(fresh)
}

async fn close_endpoint_bounded(dead: Endpoint) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        dead.close().await;
        let _ = tx.send(());
    });
    let _ = tokio::time::timeout(ENDPOINT_NUDGE_TIMEOUT, rx).await;
}

/// Nudges all cached client [`Endpoint`]s after an OS network route transition (e.g., Wi-Fi <-> 5G),
/// closing any public/custom-relay endpoint whose relay connection dropped so subsequent dials bind
/// cleanly on the new route. Each operation is bounded so a wedged post-suspension socket can never
/// stall mobile foreground recovery.
pub(crate) async fn nudge_client_endpoints() {
    let entries: Vec<(([u8; 32], String), Endpoint)> = {
        let pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
        pool.iter().map(|(k, ep)| (k.clone(), ep.clone())).collect()
    };
    for (cache_key, ep) in entries {
        if ep.is_closed() {
            let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
            pool.remove(&cache_key);
            continue;
        }
        let uses_relay = cache_key.1 != "off" && cache_key.1 != "tailscale";
        if uses_relay && !has_connected_relay(&ep) {
            let removed = {
                let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
                pool.remove(&cache_key)
            };
            if let Some(dead) = removed {
                close_endpoint_bounded(dead).await;
            }
        } else {
            let _ = tokio::time::timeout(ENDPOINT_NUDGE_TIMEOUT, ep.network_change()).await;
        }
    }
}

/// Nudges a cached client [`Endpoint`] after a failed dial; if its configured relay is disconnected,
/// evicts and closes it (bounded so a stuck socket cannot hang dial retries) before the next attempt.
pub(crate) async fn recover_client_endpoint(key: &SecretKey, relays: &Relays, ep: &Endpoint) {
    if matches!(relays, Relays::Public | Relays::Own(_)) && !has_connected_relay(ep) {
        let cache_key = (key.to_bytes(), relays.name().to_owned());
        let removed = {
            let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
            if pool.get(&cache_key).is_some_and(|cached| !cached.is_closed()) { pool.remove(&cache_key) } else { None }
        };
        if let Some(dead) = removed {
            close_endpoint_bounded(dead).await;
        }
    } else {
        let _ = tokio::time::timeout(ENDPOINT_NUDGE_TIMEOUT, ep.network_change()).await;
    }
}

pub(crate) fn connected_relay_urls(endpoint: &Endpoint) -> Vec<RelayUrl> {
    use iroh::Watcher as _;
    endpoint
        .home_relay_status()
        .get()
        .into_iter()
        .filter(iroh::endpoint::RelayStatus::is_connected)
        .map(|status| status.url().clone())
        .collect()
}

pub(crate) fn has_connected_relay(endpoint: &Endpoint) -> bool {
    !connected_relay_urls(endpoint).is_empty()
}

pub(crate) fn port_of(endpoint: &Endpoint) -> Option<u16> {
    endpoint.bound_sockets().iter().find(|bound| bound.is_ipv4()).map(SocketAddr::port)
}

pub(crate) fn ipv6_port_of(endpoint: &Endpoint) -> Option<u16> {
    endpoint.bound_sockets().iter().find(|bound| bound.is_ipv6()).map(SocketAddr::port)
}

pub(crate) fn allows_ip_on_path(ip: IpAddr, allow_tailnet: bool) -> bool {
    !is_fake_tun_ip(ip) && (allow_tailnet || !on_tailnet(ip))
}

/// Local source IPs on a validated QUIC path may exit a local Fake-IP TUN default gateway
/// (`198.18.0.0/15`, e.g. Clash/Surge/Shadowrocket `utun`) to reach a real public `remote`,
/// while Tailscale `utun` interfaces remain isolated to `Relays::Tailscale`.
pub(crate) fn allows_local_ip_on_path(ip: IpAddr, allow_tailnet: bool) -> bool {
    allow_tailnet || !on_tailnet(ip)
}

pub(crate) fn allows_ip_for_relays(ip: IpAddr, relays: &Relays) -> bool {
    allows_ip_on_path(ip, *relays == Relays::Tailscale)
}

pub(crate) fn is_local_ip(ip: IpAddr) -> bool {
    if on_tailnet(ip) {
        return false;
    }
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

pub(crate) fn classify_addr(addr: &TransportAddr) -> Transport {
    match addr {
        TransportAddr::Relay(_) => Transport::Relay,
        TransportAddr::Ip(socket) => {
            let ip = socket.ip();
            if on_tailnet(ip) {
                Transport::Tailscale
            } else if is_local_ip(ip) {
                Transport::Local
            } else {
                Transport::Direct
            }
        }
        _ => Transport::Direct,
    }
}

pub(crate) fn classify_connection(connection: &Connection) -> Option<Transport> {
    let paths = connection.paths();
    let path = paths.iter().find(|path| path.is_selected()).or_else(|| paths.iter().next())?;
    Some(classify_addr(path.remote_addr()))
}

/// Tells the transport of `connection`, now and each time it changes, until it closes.
pub(crate) async fn follow(connection: &Connection, mut tell: impl FnMut(Transport)) {
    let mut last = classify_connection(connection);
    if let Some(transport) = last {
        tell(transport);
    }
    let mut paths = connection.paths_stream();
    while let Some(path) =
        paths.wait_any(|path| path.is_selected() && Some(classify_addr(path.remote_addr())) != last).await
    {
        let next = classify_addr(path.remote_addr());
        last = Some(next);
        tell(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_with_no_tunnel_comes_before_tailscales_and_both_before_a_relay() {
        let ip = |ip: &str| CandidatePathKind::Ip { remote: ip.parse().unwrap(), local: None, ipv6: false };
        let key = |kind, millis| path_sort_key(kind, Duration::from_millis(millis), true).unwrap();
        let (near, tailnet) = (key(ip("192.168.1.20"), 40), key(ip("100.99.42.90"), 2));
        assert!(near < tailnet && tailnet < key(CandidatePathKind::Relay, 1));
        assert!(should_switch_path(Some(tailnet), near));
    }

    #[test]
    fn a_tailnets_addresses_are_tailscales_two_ranges_and_no_others() {
        let on = |ip: &str| on_tailnet(ip.parse().unwrap());
        for tailnet in ["100.64.0.1", "100.77.132.90", "100.127.255.254", "fd7a:115c:a1e0::1", "::ffff:100.100.1.2"] {
            assert!(on(tailnet), "{tailnet} is on a tailnet");
        }
        for other in
            ["100.63.255.255", "100.128.0.1", "192.168.1.20", "10.0.0.1", "127.0.0.1", "fd7a:115c:a1e1::1", "::1"]
        {
            assert!(!on(other), "{other} is not on a tailnet");
        }
    }

    #[test]
    fn transport_classification_distinguishes_local_tailscale_direct_and_relay() {
        let relay: RelayUrl = "https://aps1-1.relay.n0.iroh.link./".parse().unwrap();
        assert_eq!(classify_addr(&TransportAddr::Relay(relay)), Transport::Relay);
        assert_eq!(classify_addr(&TransportAddr::Ip("100.77.132.90:55399".parse().unwrap())), Transport::Tailscale);
        assert_eq!(classify_addr(&TransportAddr::Ip("192.168.1.240:55399".parse().unwrap())), Transport::Local);
        assert_eq!(classify_addr(&TransportAddr::Ip("127.0.0.1:55399".parse().unwrap())), Transport::Local);
        assert_eq!(classify_addr(&TransportAddr::Ip("203.0.113.10:55399".parse().unwrap())), Transport::Direct);
    }
}
