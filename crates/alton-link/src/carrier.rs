use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    str::FromStr,
    sync::{Arc, OnceLock},
    time::Duration,
};

use alton_proto::HostId;
use anyhow::{Context, Result};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
    address_lookup::{DnsAddressLookup, PkarrPublisher, PkarrResolver},
    endpoint::{
        Connection, LocalTransportAddr, RecvStream, SendStream, presets,
        transports::{Addr, AddrKind, PathSelection, PathSelectionContext, PathSelectionData, PathSelector},
    },
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::tailscale::{self, on_tailnet};

pub(crate) const PUBLIC_RELAY_HINT: &str = "relay:public";
const MAGIC_DNS_RESOLVE_WAIT: Duration = Duration::from_millis(1500);
const IPV6_RTT_ADVANTAGE: Duration = Duration::from_millis(3);
const RTT_SWITCHING_MIN: Duration = Duration::from_millis(5);

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("alton-link")
            .enable_all()
            .build()
            .expect("a runtime for the link")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Local,
    Tailscale,
    Direct,
    Relay,
}

impl Transport {
    pub const fn label(self) -> &'static str {
        match self {
            Transport::Local => "Same network",
            Transport::Tailscale => "Tailscale",
            Transport::Direct => "Direct",
            Transport::Relay => "Relay",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Relays {
    Public,
    Tailscale,
    Own(String),
    Off,
}

impl std::fmt::Debug for Relays {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Relays::Public => out.write_str("Public"),
            Relays::Tailscale => out.write_str("Tailscale"),
            Relays::Off => out.write_str("Off"),
            Relays::Own(own) => {
                if let Some((scheme, rest)) = own.split_once("://")
                    && let Some((_, at)) = rest.split_once('@')
                {
                    write!(out, "Own({scheme}://<redacted>@{at})")
                } else {
                    write!(out, "Own({own})")
                }
            }
        }
    }
}

impl Relays {
    pub fn named(text: &str) -> Result<Relays, String> {
        match text.trim() {
            "public" => Ok(Relays::Public),
            "tailscale" => Ok(Relays::Tailscale),
            "off" => Ok(Relays::Off),
            own if relay(own).is_some() => Ok(Relays::Own(own.to_owned())),
            other => Err(format!("`{other}` is not `public`, `tailscale`, `off` or a relay's address (https://…)")),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Relays::Public => "public",
            Relays::Tailscale => "tailscale",
            Relays::Off => "off",
            Relays::Own(own) => own,
        }
    }

    pub(crate) fn mode(&self) -> RelayMode {
        match self {
            Relays::Public => RelayMode::Default,
            Relays::Tailscale | Relays::Off => RelayMode::Disabled,
            Relays::Own(own) => match relay(own) {
                Some((own, Some(token))) => RelayMode::Custom(RelayMap::from(own).with_auth_token(token)),
                Some((own, None)) => RelayMode::Custom(RelayMap::from(own)),
                None => RelayMode::Disabled,
            },
        }
    }
}

fn relay(place: &str) -> Option<(RelayUrl, Option<&str>)> {
    let (scheme, rest) = place.split_once("://").filter(|(scheme, _)| matches!(*scheme, "http" | "https"))?;
    let (token, at) = match rest.split_once('@') {
        Some((token, at)) if !token.is_empty() && !token.contains('/') => (Some(token), at),
        _ => (None, rest),
    };
    let url = RelayUrl::from_str(&format!("{scheme}://{at}")).ok()?;
    Some((url, token))
}

pub(crate) fn relay_host_of(place: &str) -> Option<String> {
    let (url, _) = relay(place)?;
    url.host_str().map(str::to_owned)
}

pub(crate) fn is_public_relay_url(url: &RelayUrl) -> bool {
    let Some(host) = url.host_str() else { return false };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.ends_with(".relay.n0.iroh.link")
        || host.ends_with(".staging-relay.n0.iroh.link")
        || host.ends_with(".relay.n0.iroh-canary.iroh.link")
}

pub(crate) const ALPN: &[u8] = b"alton/link/1";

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

pub(crate) async fn send_open(send: &mut SendStream, open: &Open) -> Result<()> {
    let body = serde_json::to_vec(open)?;
    send.write_u16(u16::try_from(body.len())?).await?;
    send.write_all(&body).await?;
    Ok(())
}

pub(crate) async fn recv_open(recv: &mut RecvStream) -> Result<Open> {
    let len = recv.read_u16().await? as usize;
    anyhow::ensure!(len <= HEADER, "a stream's header is too long");
    let mut body = vec![0; len];
    recv.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

pub fn valid_host(host: &HostId) -> bool {
    EndpointId::from_str(&host.0).is_ok()
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

    if let Some(folder) = path.parent() {
        if !folder.exists() {
            std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
        }
        #[cfg(unix)]
        if let Ok(meta) = std::fs::metadata(folder) {
            use std::os::unix::fs::PermissionsExt;
            let tightened = meta.permissions().mode() & 0o700;
            if (meta.permissions().mode() & 0o777) != tightened {
                let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(tightened));
            }
        }
    }
    let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    #[cfg(unix)]
    {
        use std::{
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        if let Err(why) = file.write_all(bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(why).with_context(|| format!("could not write {}", path.display()));
        }
        drop(file);
    }
    #[cfg(not(unix))]
    {
        if let Err(why) = std::fs::write(&tmp, bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(why).with_context(|| format!("could not write {}", path.display()));
        }
    }
    for attempt in 0..10 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(why) if attempt < 9 && why.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(why) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(why).with_context(|| format!("could not write {}", path.display()));
            }
        }
    }
    Ok(())
}

pub(crate) fn identity(path: &Path) -> Result<SecretKey> {
    if let Ok(kept) = std::fs::read_to_string(path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(folder) = path.parent()
                && let Ok(meta) = std::fs::metadata(folder)
            {
                let tightened = meta.permissions().mode() & 0o700;
                if (meta.permissions().mode() & 0o777) != tightened {
                    let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(tightened));
                }
            }
            if let Ok(meta) = std::fs::metadata(path) {
                let tightened = meta.permissions().mode() & 0o600;
                if (meta.permissions().mode() & 0o777) != tightened {
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(tightened));
                }
            }
        }
        return SecretKey::from_str(kept.trim()).ok().with_context(|| format!("{} is not a key", path.display()));
    }
    let key = SecretKey::generate();
    let hex: String = key.to_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
    write_private(path, hex.as_bytes())?;
    Ok(key)
}

pub(crate) fn secret() -> String {
    SecretKey::generate().to_bytes()[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn id_of(path: &Path) -> Result<String> {
    Ok(name_of(identity(path)?.public()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PathTier {
    Primary,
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
            Some((PathTier::Primary, (rtt.as_nanos() as i128).saturating_add(bias)))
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
pub(crate) struct AltonPathSelector {
    allow_tailnet: bool,
}

impl AltonPathSelector {
    pub(crate) const fn new(allow_tailnet: bool) -> Self {
        Self { allow_tailnet }
    }
}

impl PathSelector for AltonPathSelector {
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
        .path_selector(Arc::new(AltonPathSelector::new(allow_tailnet)));
    if let Some(proxy_url) = crate::proxy::iroh_proxy_url(&crate::proxy::proxy(), relays) {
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

/// Binds a client-only public-relay [`Endpoint`] with Pkarr/DNS discovery when `with_lookup` is set.
pub(crate) async fn public_client_endpoint(key: SecretKey, with_lookup: bool) -> Result<Endpoint> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(RelayMode::Default)
        .path_selector(Arc::new(AltonPathSelector::new(false)));
    if let Some(proxy_url) = crate::proxy::iroh_proxy_url(&crate::proxy::proxy(), &Relays::Public) {
        builder = builder.proxy_url(proxy_url);
    }
    if with_lookup {
        builder = builder.address_lookup(PkarrResolver::n0_dns()).address_lookup(DnsAddressLookup::n0_dns());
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
    if let Some(proxy_url) = crate::proxy::iroh_proxy_url(&crate::proxy::proxy(), relays) {
        builder = builder.proxy_url(proxy_url);
    }
    Ok(builder.bind().await?)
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
    let fresh = if *relays == Relays::Public {
        public_client_endpoint(key, true).await?
    } else {
        endpoint(key, false, relays, None).await?
    };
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

/// Nudges a cached client [`Endpoint`] after a failed dial; if its configured relay is disconnected,
/// evicts and awaits `close()` synchronously so the next retry binds cleanly without overlapping two
/// same-key relay registrations.
pub(crate) async fn recover_client_endpoint(key: &SecretKey, relays: &Relays, ep: &Endpoint) {
    if matches!(relays, Relays::Public | Relays::Own(_)) && !has_connected_relay(ep) {
        let cache_key = (key.to_bytes(), relays.name().to_owned());
        let removed = {
            let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
            if pool.get(&cache_key).is_some_and(|cached| !cached.is_closed()) { pool.remove(&cache_key) } else { None }
        };
        if let Some(dead) = removed {
            dead.close().await;
        }
    } else {
        ep.network_change().await;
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

pub(crate) fn name_of(id: EndpointId) -> String {
    id.to_string()
}

/// RFC 2544 benchmark range (`198.18.0.0/15`), commonly bound locally by Fake-IP TUN proxies
/// (Clash, Mihomo, Surge, Sing-box) and never routable across peers.
pub(crate) fn is_fake_tun_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => matches!(ip.octets(), [198, 18 | 19, _, _]),
        IpAddr::V6(_) => false,
    }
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

pub(crate) fn collect_near_addrs(
    port: u16,
    outward: Option<IpAddr>,
    bound: impl IntoIterator<Item = IpAddr>,
) -> Vec<String> {
    let mut near = Vec::new();
    let mut push_unique = |addr: SocketAddr| {
        let text = addr.to_string();
        if !near.contains(&text) {
            near.push(text);
        }
    };
    if let Some(ip) = outward
        && !ip.is_loopback()
        && !ip.is_unspecified()
        && !on_tailnet(ip)
        && !is_fake_tun_ip(ip)
    {
        push_unique(SocketAddr::new(ip, port));
    }
    for ip in bound {
        if let IpAddr::V4(v4) = ip.to_canonical()
            && !v4.is_loopback()
            && !v4.is_unspecified()
            && !on_tailnet(IpAddr::V4(v4))
            && !is_fake_tun_ip(IpAddr::V4(v4))
        {
            push_unique(SocketAddr::from((v4, port)));
        }
    }
    push_unique(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    near
}

pub(crate) fn near(endpoint: &Endpoint) -> Vec<String> {
    let Some(port) = port_of(endpoint) else { return Vec::new() };
    let outward = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|socket| socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).and_then(|()| socket.local_addr()))
        .ok()
        .map(|addr| addr.ip());
    collect_near_addrs(port, outward, endpoint.addr().ip_addrs().map(SocketAddr::ip))
}

pub(crate) fn is_local_ip(ip: IpAddr) -> bool {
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

pub(crate) fn tailnet(endpoint: &Endpoint) -> Vec<SocketAddr> {
    endpoint.addr().ip_addrs().copied().filter(|at| on_tailnet(at.ip())).collect()
}

pub(crate) fn reach(endpoint: &Endpoint, relays: &Relays, magic_dns: Option<&str>) -> Vec<String> {
    let mut reach = near(endpoint);
    if *relays == Relays::Tailscale {
        for at in tailnet(endpoint).iter().map(ToString::to_string) {
            if !reach.contains(&at) {
                reach.push(at);
            }
        }
        if let (Some(dns), Some(port)) = (magic_dns, port_of(endpoint))
            && let Some(entry) = tailscale::magic_dns_entry(dns, port)
            && !reach.contains(&entry)
        {
            reach.push(entry);
        }
    }
    match relays {
        Relays::Public => {
            let mut added_relay = false;
            for connected in connected_relay_urls(endpoint) {
                let text = connected.to_string();
                if !reach.contains(&text) {
                    reach.push(text);
                }
                added_relay = true;
            }
            if !added_relay {
                reach.push(PUBLIC_RELAY_HINT.to_owned());
            }
        }
        Relays::Own(own) => {
            let configured = relay(own).map(|(url, _)| url);
            let mut added_relay = false;
            for connected in connected_relay_urls(endpoint) {
                let text = match &configured {
                    Some(url) if *url == connected => own.clone(),
                    _ => connected.to_string(),
                };
                if !reach.contains(&text) {
                    reach.push(text);
                }
                added_relay = true;
            }
            if !added_relay && configured.is_some() && !reach.contains(own) {
                reach.push(own.clone());
            }
        }
        Relays::Tailscale | Relays::Off => {}
    }
    reach
}

pub(crate) fn invite_reach(reach: &[String]) -> Vec<String> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let now_secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let bucket = now_secs / 300;
    reach
        .iter()
        .map(|place| {
            if let Some((scheme, rest)) = place.split_once("://")
                && matches!(scheme, "http" | "https")
                && let Some((token, at)) = rest.split_once('@')
                && !token.is_empty()
                && !token.contains('/')
                && !token.starts_with("invite_")
                && RelayUrl::from_str(&format!("{scheme}://{at}")).is_ok()
                && let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(token.as_bytes())
            {
                mac.update(format!("alton-relay-invite:{bucket}").as_bytes());
                let full = mac.finalize().into_bytes();
                let tag: String = full[..16].iter().map(|b| format!("{b:02x}")).collect();
                format!("{scheme}://invite_{bucket}_{tag}@{at}")
            } else {
                place.clone()
            }
        })
        .collect()
}

pub(crate) fn relays_of(reach: &[String]) -> Relays {
    if let Some(own) = reach.iter().find(|place| matches!(relay(place), Some((_, Some(_))))) {
        return Relays::Own(own.clone());
    }
    if reach.iter().any(|place| {
        place == PUBLIC_RELAY_HINT || matches!(relay(place), Some((url, None)) if is_public_relay_url(&url))
    }) {
        return Relays::Public;
    }
    if let Some(own) = reach.iter().find(|place| relay(place).is_some()) {
        return Relays::Own(own.clone());
    }
    if reach.iter().any(|place| {
        tailscale::parse_magic_dns(place).is_some()
            || place.parse::<SocketAddr>().is_ok_and(|addr| on_tailnet(addr.ip()))
    }) {
        return Relays::Tailscale;
    }
    Relays::Off
}

pub(crate) fn address(host: &HostId, reach: &[String]) -> Result<EndpointAddr> {
    let id = EndpointId::from_str(&host.0).ok().context("that is not a host's key")?;
    let relays = relays_of(reach);
    let has_non_loopback = reach.iter().any(|place| {
        place == PUBLIC_RELAY_HINT
            || relay(place).is_some()
            || tailscale::parse_magic_dns(place).is_some()
            || place
                .parse::<SocketAddr>()
                .is_ok_and(|sock| !sock.ip().is_loopback() && allows_ip_for_relays(sock.ip(), &relays))
    });
    let mut address = EndpointAddr::new(id);
    for place in reach {
        if let Ok(place) = place.parse::<SocketAddr>() {
            if allows_ip_for_relays(place.ip(), &relays) && (!has_non_loopback || !place.ip().is_loopback()) {
                address = address.with_ip_addr(place);
            }
        } else if let Some((relay, _)) = relay(place) {
            address = address.with_relay_url(relay);
        }
    }
    Ok(address)
}

/// Builds an [`EndpointAddr`] from `reach`, also resolving any `ts:<magic-dns>:<port>` entries
/// within a brief timeout when `Relays::Tailscale` is in use.
pub(crate) async fn resolve_address(host: &HostId, reach: &[String]) -> Result<EndpointAddr> {
    let relays = relays_of(reach);
    let mut resolved = address(host, reach)?;
    if relays != Relays::Tailscale {
        return Ok(resolved);
    }
    let dns_entries: Vec<(String, u16)> = reach
        .iter()
        .filter_map(|place| tailscale::parse_magic_dns(place))
        .map(|(host, port)| (host.to_owned(), port))
        .collect();
    if dns_entries.is_empty() {
        return Ok(resolved);
    }
    let lookup = async {
        let mut addrs = Vec::new();
        for (name, port) in dns_entries {
            if let Ok(found) = tokio::net::lookup_host((name.as_str(), port)).await {
                addrs.extend(found);
            }
        }
        addrs
    };
    if let Ok(addrs) = tokio::time::timeout(MAGIC_DNS_RESOLVE_WAIT, lookup).await {
        for addr in addrs {
            if allows_ip_for_relays(addr.ip(), &relays) {
                resolved = resolved.with_ip_addr(addr);
            }
        }
    }
    Ok(resolved)
}

/// Whether dialing a host with cached `relays` should fall back to n0 public relays + Pkarr/DNS
/// when direct/cached addresses do not answer (only when `Relays::Public` is configured, so
/// `Relays::Off`, `Relays::Tailscale`, and `Relays::Own` never contact public infrastructure).
pub(crate) fn allows_public_fallback(relays: &Relays) -> bool {
    matches!(relays, Relays::Public)
}

/// Alternate public relay URLs from `pool` that are not already present in `base`.
pub(crate) fn alternate_relay_urls(base: &EndpointAddr, pool: &[RelayUrl]) -> Vec<RelayUrl> {
    let already: Vec<RelayUrl> = base.relay_urls().cloned().collect();
    pool.iter().filter(|url| !already.iter().any(|existing| existing == *url)).cloned().collect()
}

/// Default n0 public relay URLs for fallback probing.
pub(crate) fn default_public_relay_urls() -> Vec<RelayUrl> {
    iroh::defaults::prod::default_relay_map().urls::<Vec<RelayUrl>>()
}

/// Public discovery and alternate default n0 relay addresses to try when cached addresses fail:
/// includes an empty-addrs [`EndpointAddr`] (so `iroh` awaits `PkarrResolver` + `DnsAddressLookup`
/// instead of short-circuiting on stale cached addresses) plus all other default n0 relays.
#[cfg(test)]
pub(crate) fn public_fallback_addrs(base: &EndpointAddr) -> Vec<EndpointAddr> {
    let mut addrs = vec![EndpointAddr::new(base.id)];
    addrs.extend(
        alternate_relay_urls(base, &default_public_relay_urls())
            .into_iter()
            .map(|url| EndpointAddr::new(base.id).with_relay_url(url)),
    );
    addrs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_of_relays_reads_as_a_person_writes_it() {
        assert_eq!(Relays::named(" public\n"), Ok(Relays::Public));
        assert_eq!(Relays::named("tailscale"), Ok(Relays::Tailscale));
        assert_eq!(Relays::named("off"), Ok(Relays::Off));
        let own = "https://relay.example.com";
        assert_eq!(Relays::named(own), Ok(Relays::Own(own.into())));
        assert_eq!(Relays::named(own).unwrap().name(), own);
        assert!(Relays::named("relay.example.com").unwrap_err().contains("is not `public`, `tailscale`, `off`"));
        assert!(Relays::named("").is_err());
        let asking = "https://00112233445566778899aabbccddeeff@relay.example.com";
        assert_eq!(Relays::named(asking), Ok(Relays::Own(asking.into())));
        let (url, token) = relay(asking).unwrap();
        assert_eq!(
            (url.to_string().as_str(), token),
            ("https://relay.example.com/", Some("00112233445566778899aabbccddeeff"))
        );
        assert_eq!(relay(own).unwrap().1, None);
        assert!(relay("127.0.0.1:4433").is_none() && relay("ftp://relay.example.com").is_none());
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
    fn a_pairing_codes_places_are_addresses_and_a_relay() {
        let host = HostId(name_of(SecretKey::generate().public()));
        let reach =
            ["10.0.0.5:4433".to_owned(), "192.168.1.20:4433".to_owned(), "https://relay.example.com/".to_owned()];
        let address = address(&host, &reach).unwrap();
        assert_eq!(address.ip_addrs().count(), 2);
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        assert_eq!(relays_of(&reach), Relays::Own("https://relay.example.com/".into()));
        assert_eq!(relays_of(&reach[..2]), Relays::Off);
        assert!(super::address(&HostId("not a key".into()), &reach).is_err());
        let asking = ["https://s3cr3t@relay.example.com".to_owned()];
        let address = super::address(&host, &asking).unwrap();
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        assert_eq!(relays_of(&asking), Relays::Own(asking[0].clone()));
    }

    #[test]
    fn public_n0_relays_and_tailscale_entries_classify_accurately() {
        let public = vec![
            "192.168.1.240:55399".to_owned(),
            "100.77.132.90:55399".to_owned(),
            "https://aps1-1.relay.n0.iroh.link./".to_owned(),
        ];
        assert_eq!(relays_of(&public), Relays::Public);
        assert_eq!(relays_of(&["192.168.1.240:55399".to_owned(), PUBLIC_RELAY_HINT.to_owned()]), Relays::Public);

        let ts_ip = vec!["192.168.1.240:55399".to_owned(), "100.77.132.90:55399".to_owned()];
        assert_eq!(relays_of(&ts_ip), Relays::Tailscale);

        let ts_dns = vec!["192.168.1.240:55399".to_owned(), "ts:rockypc.tail1234.ts.net:55399".to_owned()];
        assert_eq!(relays_of(&ts_dns), Relays::Tailscale);

        let host = HostId(name_of(SecretKey::generate().public()));
        let addr = address(&host, &public).unwrap();
        let fallbacks = public_fallback_addrs(&addr);
        assert_eq!(fallbacks.len(), 4, "should include an id-only lookup plus the other 3 default n0 relays");
        assert!(
            fallbacks.iter().any(|fb| fb.ip_addrs().next().is_none() && fb.relay_urls().next().is_none()),
            "must include an empty-addrs EndpointAddr so iroh awaits Pkarr/DNS lookup"
        );
        assert!(
            fallbacks
                .iter()
                .filter(|fb| fb.relay_urls().next().is_some())
                .all(|fb| fb.relay_urls().next().is_some_and(|u| !u.to_string().contains("aps1-1")))
        );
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

    #[test]
    fn lan_interface_discovery_keeps_outward_and_all_non_tailnet_ipv4s_without_duplicates() {
        let addrs = collect_near_addrs(
            55399,
            Some("172.24.0.1".parse().unwrap()),
            [
                "172.24.0.1".parse().unwrap(),
                "192.168.1.88".parse().unwrap(),
                "100.77.132.90".parse().unwrap(),
                "127.0.0.1".parse().unwrap(),
                "fe80::1".parse().unwrap(),
            ],
        );
        assert_eq!(addrs, vec!["172.24.0.1:55399", "192.168.1.88:55399", "127.0.0.1:55399"]);
        assert!(allows_public_fallback(&Relays::Public));
        assert!(!allows_public_fallback(&Relays::Tailscale));
        assert!(!allows_public_fallback(&Relays::Off));
        assert!(!allows_public_fallback(&Relays::Own("https://relay.example.com".into())));
    }

    #[test]
    fn public_relays_exclude_tailscale_and_fake_tun_addresses_from_reach_and_dialing() {
        let near = collect_near_addrs(
            62685,
            Some("198.18.0.1".parse().unwrap()),
            [
                "192.168.1.13".parse().unwrap(),
                "198.18.0.1".parse().unwrap(),
                "198.19.10.2".parse().unwrap(),
                "100.77.132.90".parse().unwrap(),
                "127.0.0.1".parse().unwrap(),
            ],
        );
        assert_eq!(
            near,
            vec!["192.168.1.13:62685", "127.0.0.1:62685"],
            "RFC 2544 / Fake-IP TUN (198.18.0.0/15) and Tailscale IPs must never appear in near addrs"
        );

        runtime().block_on(async {
            let ep = endpoint(SecretKey::generate(), false, &Relays::Off, None).await.unwrap();
            let pub_reach = reach(&ep, &Relays::Public, Some("rockymac.taild4099.ts.net"));
            assert!(
                !pub_reach
                    .iter()
                    .any(|entry| entry.starts_with("ts:")
                        || entry.parse::<SocketAddr>().is_ok_and(|a| on_tailnet(a.ip()))),
                "Through public relays must not advertise Tailscale IPs or MagicDNS: {pub_reach:?}"
            );
            let ts_reach = reach(&ep, &Relays::Tailscale, Some("rockymac.taild4099.ts.net"));
            assert!(
                ts_reach.iter().any(|entry| entry.starts_with("ts:rockymac.taild4099.ts.net:")),
                "Through Tailscale must advertise MagicDNS: {ts_reach:?}"
            );
            ep.close().await;

            let host = HostId(name_of(SecretKey::generate().public()));
            let polluted_public = vec![
                "192.168.1.13:62685".to_owned(),
                "198.18.0.1:62685".to_owned(),
                "100.77.132.90:62685".to_owned(),
                "ts:localhost.invalid:62685".to_owned(),
                "https://aps1-1.relay.n0.iroh.link./".to_owned(),
            ];
            let resolved = resolve_address(&host, &polluted_public).await.unwrap();
            let dialed_ips: Vec<String> = resolved.ip_addrs().map(ToString::to_string).collect();
            assert_eq!(
                dialed_ips,
                vec!["192.168.1.13:62685"],
                "Dialing a Public-relay host must strip cached Tailscale and Fake-IP TUN addresses"
            );
        });

        let ts_kind = CandidatePathKind::Ip {
            remote: "100.77.132.90".parse().unwrap(),
            local: Some("100.88.1.2".parse().unwrap()),
            ipv6: false,
        };
        let fake_tun_kind = CandidatePathKind::Ip { remote: "198.18.0.1".parse().unwrap(), local: None, ipv6: false };
        let lan_kind = CandidatePathKind::Ip {
            remote: "192.168.1.13".parse().unwrap(),
            local: Some("192.168.1.50".parse().unwrap()),
            ipv6: false,
        };
        assert_eq!(path_sort_key(ts_kind, Duration::from_millis(5), false), None);
        assert!(path_sort_key(ts_kind, Duration::from_millis(5), true).is_some());
        assert_eq!(path_sort_key(fake_tun_kind, Duration::from_millis(1), false), None);
        assert_eq!(path_sort_key(fake_tun_kind, Duration::from_millis(1), true), None);
        let public_via_local_fake_tun = CandidatePathKind::Ip {
            remote: "203.211.106.43".parse().unwrap(),
            local: Some("198.18.0.1".parse().unwrap()),
            ipv6: false,
        };
        let public_via_local_tailnet = CandidatePathKind::Ip {
            remote: "203.211.106.43".parse().unwrap(),
            local: Some("100.88.1.2".parse().unwrap()),
            ipv6: false,
        };
        assert_eq!(
            path_sort_key(public_via_local_fake_tun, Duration::from_millis(35), false).map(|(tier, _)| tier),
            Some(PathTier::Primary),
            "Direct public UDP routed out via a local Fake-IP TUN default route (198.18.0.1) must not be rejected"
        );
        assert_eq!(
            path_sort_key(public_via_local_tailnet, Duration::from_millis(15), false),
            None,
            "Paths exiting a local Tailscale interface must remain isolated when allow_tailnet is false"
        );
        let lan_key = path_sort_key(lan_kind, Duration::from_millis(10), false).unwrap();
        let relay_key = path_sort_key(CandidatePathKind::Relay, Duration::from_millis(2), false).unwrap();
        assert!(lan_key < relay_key, "LAN primary path must still beat relay backup path");
        assert!(should_switch_path(Some(relay_key), lan_key));
    }

    #[test]
    fn remote_reach_strips_peer_loopback_while_preserving_pure_loopback_reach() {
        let host = HostId(name_of(SecretKey::generate().public()));
        let remote_reach = vec![
            "192.168.1.240:61880".to_owned(),
            "203.211.106.43:61880".to_owned(),
            "127.0.0.1:61880".to_owned(),
            "https://aps1-1.relay.n0.iroh.link./".to_owned(),
        ];
        let addr = address(&host, &remote_reach).unwrap();
        assert!(
            !addr.ip_addrs().any(|sock| sock.ip().is_loopback()),
            "remote reach with WAN/LAN/relay entries must strip peer 127.0.0.1 so dialer never probes its own loopback: {:?}",
            addr
        );

        let local_only = vec!["127.0.0.1:61880".to_owned()];
        let local_addr = address(&host, &local_only).unwrap();
        assert_eq!(local_addr.ip_addrs().map(ToString::to_string).collect::<Vec<_>>(), vec!["127.0.0.1:61880"]);
    }
}
