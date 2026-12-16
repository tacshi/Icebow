use std::{
    collections::HashMap,
    future::Future,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{DeviceId, HostId, ProxySettings};
use iroh::{
    Watcher,
    endpoint::Connection,
    protocol::{AcceptError, ProtocolHandler, Router},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    Code, Ticket,
    bridge::{PeerBridgeOpened, PeerBridgeReq, spawn_peer_bridge},
    carrier::{self, ALPN, Hears, Open, Says},
    conn::{ConnId, LinkConn, LinkRecv, LinkSend},
    doors::connect_loopback,
    line::{Line, line_from_streams},
    pairing::Offers,
    relays::{self, Relays},
    tailscale::{self, TsnetSupervisor},
};

pub trait Gate: Send + Sync + 'static {
    fn trusts(&self, device: &DeviceId) -> bool;

    fn trust(&self, device: &DeviceId, name: &str) -> bool;

    fn speak(&self, device: DeviceId, hears: Hears, says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>>;

    fn opens(&self, device: &DeviceId, port: u16) -> bool;

    fn peer_present(&self, _device: &DeviceId, _came: bool) {}

    fn allows_local_peer_pid(&self, _pid: u32) -> bool {
        true
    }
}

struct PeerPresenceGuard {
    gate: Arc<dyn Gate>,
    device: DeviceId,
}

impl PeerPresenceGuard {
    fn enter(gate: Arc<dyn Gate>, device: DeviceId) -> Self {
        gate.peer_present(&device, true);
        Self { gate, device }
    }
}

impl Drop for PeerPresenceGuard {
    fn drop(&mut self) {
        self.gate.peer_present(&self.device, false);
    }
}

pub type Reached = Pin<Box<dyn Future<Output = Vec<String>> + Send>>;

const RELAY_WAIT: Duration = Duration::from_secs(6);
const NETWORK_HEALTH_INTERVAL: Duration = Duration::from_secs(15);
const OPEN_WAIT: Duration = Duration::from_secs(10);
const UNTRUSTED_IDLE: Duration = Duration::from_secs(30);
const LOCAL_CONNECT_WAIT: Duration = Duration::from_secs(5);
const PROBE_CONNECT_WAIT: Duration = Duration::from_secs(3);
const SELF_PROBE_ONLINE: Duration = Duration::from_secs(15);
const SELF_PROBE_WAIT: Duration = Duration::from_secs(15);
const UNTRUSTED_CONNECTIONS: usize = 32;
const TSNET_HANDSHAKE_SLOTS: usize = UNTRUSTED_CONNECTIONS * 2;
const UNTRUSTED_STREAMS: usize = 4;
const TRUSTED_STREAMS: usize = 256;
const TRUSTED_TCP_STREAMS: usize = 192;
const PORT_REBIND_DELAYS: &[Duration] =
    &[Duration::from_millis(50), Duration::from_millis(100), Duration::from_millis(150), Duration::from_millis(200)];

#[derive(Clone, Default, PartialEq, Eq)]
struct TailscaleAdvert {
    ips: Vec<IpAddr>,
    dns: Option<String>,
    tsnet: Vec<String>,
    os_tcp_tsnet: Vec<String>,
}

impl TailscaleAdvert {
    fn all_tsnet(&self) -> Vec<String> {
        let mut out = self.tsnet.clone();
        for entry in &self.os_tcp_tsnet {
            if !out.contains(entry) {
                out.push(entry.clone());
            }
        }
        out
    }
}

type OsTailnetMap = HashMap<IpAddr, (String, tokio::task::JoinHandle<()>)>;
type PeerDialLockMap = HashMap<HostId, Arc<tokio::sync::Mutex<()>>>;

struct PeerDialGuard<'a> {
    locks: &'a Mutex<PeerDialLockMap>,
    peer: HostId,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Drop for PeerDialGuard<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&self.peer).is_some_and(|lock| Arc::strong_count(lock) == 1) {
            map.remove(&self.peer);
        }
    }
}

#[derive(Clone)]
pub struct Linked {
    pub host: HostId,
    home: Option<PathBuf>,
    endpoint: iroh::Endpoint,
    secret: iroh::SecretKey,
    peer_endpoints: Arc<tokio::sync::Mutex<HashMap<String, iroh::Endpoint>>>,
    peer_dial_locks: Arc<Mutex<PeerDialLockMap>>,
    relays: Relays,
    proxy: ProxySettings,
    gate: Arc<dyn Gate>,
    tailscale: Arc<Mutex<TailscaleAdvert>>,
    os_tailnet_listeners: Arc<tokio::sync::Mutex<OsTailnetMap>>,
    tsnet_handshake_limit: Arc<tokio::sync::Semaphore>,
    reach_tx: tokio::sync::watch::Sender<Vec<String>>,
    offers: Arc<Offers>,
    connections: Arc<Mutex<HashMap<ConnId, LinkConn>>>,
    reverse_peers: Arc<Mutex<HashMap<HostId, LinkConn>>>,
    outbound_peers: Arc<Mutex<HashMap<HostId, LinkConn>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub code: Code,
    pub long: Ticket,
}

impl Linked {
    pub fn relays(&self) -> &Relays {
        &self.relays
    }

    pub fn proxy(&self) -> &ProxySettings {
        &self.proxy
    }

    /// Whether the underlying iroh endpoint currently has an active, established connection to at least one relay.
    pub fn has_connected_relay(&self) -> bool {
        carrier::has_connected_relay(&self.endpoint)
    }

    /// Whether a stranger can reach this host through the relay it believes it is homed on.
    ///
    /// `home_relay_status` only reports this endpoint's side of the relay session. When another
    /// process registers the same key, `iroh-relay` deactivates this session with
    /// `SameEndpointIdConnected` but keeps answering its pings, so the endpoint still reports
    /// connected while every packet for this host goes elsewhere. This dials the host from a fresh
    /// relay-only endpoint, as a remote computer would. Returns `None` when the answer is unknown:
    /// no connected home relay, or the probe could not reach a relay itself.
    pub async fn reachable_through_relay(&self) -> Option<bool> {
        let home = carrier::connected_relay_urls(&self.endpoint).into_iter().next()?;
        let probe = carrier::relay_probe_endpoint(&self.relays).await.ok()?;
        let reached = if tokio::time::timeout(SELF_PROBE_ONLINE, probe.online()).await.is_err() {
            None
        } else {
            let to = iroh::EndpointAddr::new(self.endpoint.id()).with_relay_url(home);
            match tokio::time::timeout(SELF_PROBE_WAIT, probe.connect(to, ALPN)).await {
                Ok(Ok(connection)) => {
                    connection.close(0u32.into(), b"probe");
                    Some(true)
                }
                _ => Some(false),
            }
        };
        probe.close().await;
        reached
    }

    /// Number of currently connected trusted remote devices on this link.
    pub fn active_connections(&self) -> usize {
        self.connections.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn disconnect(&self, device: &DeviceId) {
        let connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        for connection in connections.values() {
            if carrier::name_of(connection.remote_id()) == device.0 {
                connection.close(0, b"device removed");
            }
        }
        drop(connections);
        let peer_id = HostId(device.0.clone());
        if let Some(conn) = self.reverse_peers.lock().unwrap_or_else(|e| e.into_inner()).remove(&peer_id) {
            conn.close(0, b"device removed");
        }
        if let Some(conn) = self.outbound_peers.lock().unwrap_or_else(|e| e.into_inner()).remove(&peer_id) {
            conn.close(0, b"device removed");
        }
    }

    fn live_peer_connection(&self, peer: &HostId) -> Option<LinkConn> {
        {
            let mut reverse = self.reverse_peers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(conn) = reverse.get(peer) {
                if conn.close_reason().is_none() {
                    return Some(conn.clone());
                }
                reverse.remove(peer);
            }
        }
        {
            let mut outbound = self.outbound_peers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(conn) = outbound.get(peer) {
                if conn.close_reason().is_none() {
                    return Some(conn.clone());
                }
                outbound.remove(peer);
            }
        }
        None
    }

    async fn open_control_on(&self, conn: &LinkConn) -> Option<(LinkSend, LinkRecv)> {
        let (mut send, mut recv) = tokio::time::timeout(OPEN_WAIT, conn.open_bi()).await.ok()?.ok()?;
        carrier::send_open(&mut send, &Open::Control {}).await.ok()?;
        let mut taken = [0u8; 1];
        tokio::time::timeout(OPEN_WAIT, recv.read_exact(&mut taken)).await.ok()?.ok()?;
        (taken[0] == 1).then_some((send, recv))
    }

    async fn lock_peer_dial(&self, peer: &HostId) -> PeerDialGuard<'_> {
        let lock = {
            let mut map = self.peer_dial_locks.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|_, existing| Arc::strong_count(existing) > 1);
            map.entry(peer.clone()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
        };
        let guard = lock.lock_owned().await;
        PeerDialGuard { locks: &self.peer_dial_locks, peer: peer.clone(), guard: Some(guard) }
    }

    async fn peer_endpoint_for(&self, peer_relays: &Relays) -> Option<iroh::Endpoint> {
        if *peer_relays == self.relays || *peer_relays == Relays::Off {
            return Some(self.endpoint.clone());
        }
        let key = peer_relays.name().to_owned();
        let mut map = self.peer_endpoints.lock().await;
        map.retain(|_, ep| !ep.is_closed());
        if let Some(ep) = map.get(&key) {
            return Some(ep.clone());
        }
        let ep = if *peer_relays == Relays::Public {
            carrier::public_client_endpoint(self.secret.clone(), true).await.ok()?
        } else {
            carrier::endpoint(self.secret.clone(), false, peer_relays, None).await.ok()?
        };
        map.insert(key, ep.clone());
        Some(ep)
    }

    async fn dial_peer_conn(&self, peer: &HostId, reach: &[String], budget: Duration) -> Option<LinkConn> {
        let peer_relays = relays::relays_of(reach);
        let tsnet_targets: Vec<(String, u16)> = if peer_relays == Relays::Tailscale {
            reach.iter().filter_map(|p| tailscale::parse_tsnet_entry(p)).collect()
        } else {
            Vec::new()
        };
        let static_addr = carrier::address(peer, reach).ok()?;
        let target_id = static_addr.id;
        let mut race: tokio::task::JoinSet<Option<LinkConn>> = tokio::task::JoinSet::new();

        // Spawn `tsnet:` dials immediately without waiting on OS MagicDNS resolution.
        if let Some(home) = &self.home {
            for (host, port) in &tsnet_targets {
                let home = home.clone();
                let secret = self.secret.clone();
                let host = host.clone();
                let port = *port;
                race.spawn(async move {
                    tokio::time::timeout(budget, tailscale::dial_tsnet_target(&home, &secret, target_id, &host, port))
                        .await
                        .ok()?
                        .ok()
                        .map(LinkConn::Tsnet)
                });
            }
        }
        if let Some(dial_ep) = self.peer_endpoint_for(&peer_relays).await {
            let peer_id = peer.clone();
            let reach_vec = reach.to_vec();
            let has_tsnet = !tsnet_targets.is_empty();
            race.spawn(async move {
                let addr = carrier::resolve_address(&peer_id, &reach_vec).await.ok()?;
                if addr.addrs.is_empty() && peer_relays == Relays::Tailscale && has_tsnet {
                    return None;
                }
                tokio::time::timeout(budget, dial_ep.connect(addr, ALPN)).await.ok()?.ok().map(LinkConn::Quic)
            });
        }
        while let Some(joined) = race.join_next().await {
            if let Ok(Some(conn)) = joined {
                race.abort_all();
                return Some(conn);
            }
        }
        None
    }

    /// Opens a control [`Line`] to `peer`, multiplexing over an already-established bidirectional
    /// peer connection (outbound or reverse) if available, or dialing via this host's own
    /// identity (`host.key`) so daemon-to-daemon RPCs never collide with the UI's `device.key`.
    pub async fn dial_peer(&self, peer: &HostId, reach: &[String]) -> Option<Line> {
        if let Some(existing) = self.live_peer_connection(peer)
            && let Some((send, recv)) = self.open_control_on(&existing).await
        {
            return Some(line_from_streams(send, recv, None, Some(existing), None));
        }
        if *peer == self.host {
            return None;
        }
        let conn = self.dial_peer_conn(peer, reach, OPEN_WAIT).await?;
        let Some((send, recv)) = self.open_control_on(&conn).await else {
            conn.close(0, b"bye");
            return None;
        };
        Some(line_from_streams(send, recv, Some(conn.clone()), Some(conn), None))
    }

    /// Ensures a Syncthing-style bidirectional peer connection exists to paired computer `peer`:
    /// once established (`Open::Reverse`), both computers can open `Open::Control`, `Open::Tcp`, and
    /// `Open::Probe` streams in either direction over that single connection.
    pub async fn ensure_peer_link(&self, peer: &HostId, reach: &[String]) -> bool {
        let device = DeviceId(peer.0.clone());
        if *peer == self.host || !self.gate.trusts(&device) {
            return false;
        }
        if self.live_peer_connection(peer).is_some() {
            return true;
        }
        let _dial_guard = self.lock_peer_dial(peer).await;
        if !self.gate.trusts(&device) {
            return false;
        }
        if self.live_peer_connection(peer).is_some() {
            return true;
        }
        let peer_relays = relays::relays_of(reach);
        let mut conn = self.dial_peer_conn(peer, reach, RELAY_WAIT).await;
        if conn.is_none()
            && peer_relays == Relays::Public
            && let (Some(dial_ep), Ok(addr)) =
                (self.peer_endpoint_for(&peer_relays).await, carrier::resolve_address(peer, reach).await)
        {
            for url in carrier::alternate_relay_urls(&addr, &carrier::default_public_relay_urls()) {
                let candidate = iroh::EndpointAddr::new(addr.id).with_relay_url(url);
                if let Ok(Ok(c)) = tokio::time::timeout(PROBE_CONNECT_WAIT, dial_ep.connect(candidate, ALPN)).await {
                    conn = Some(LinkConn::Quic(c));
                    break;
                }
            }
        }
        let Some(connection) = conn else { return false };
        let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(OPEN_WAIT, connection.open_bi()).await else {
            connection.close(0, b"bye");
            return false;
        };
        if carrier::send_open(&mut send, &Open::Reverse {}).await.is_err() {
            connection.close(0, b"bye");
            return false;
        }
        let mut taken = [0u8; 1];
        if !matches!(tokio::time::timeout(OPEN_WAIT, recv.read_exact(&mut taken)).await, Ok(Ok(_))) || taken[0] != 1 {
            connection.close(0, b"bye");
            return false;
        }
        let stable_id = connection.stable_id();
        self.connections.lock().unwrap_or_else(|e| e.into_inner()).insert(stable_id, connection.clone());
        let replaced =
            self.outbound_peers.lock().unwrap_or_else(|e| e.into_inner()).insert(peer.clone(), connection.clone());
        if let Some(old) = replaced
            && old.stable_id() != stable_id
        {
            old.close(0, b"replaced");
        }
        if !self.gate.trusts(&device) {
            self.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&stable_id);
            let mut outbound = self.outbound_peers.lock().unwrap_or_else(|e| e.into_inner());
            if outbound.get(peer).is_some_and(|c| c.stable_id() == stable_id) {
                outbound.remove(peer);
            }
            drop(outbound);
            connection.close(0, b"device removed");
            return false;
        }
        let linked = self.clone();
        let peer_id = peer.clone();
        let door = Door {
            gate: self.gate.clone(),
            linked: self.clone(),
            untrusted: Arc::new(tokio::sync::Semaphore::new(UNTRUSTED_CONNECTIONS)),
        };
        let limit = Arc::new(tokio::sync::Semaphore::new(TRUSTED_STREAMS));
        let tcp_limit = Arc::new(tokio::sync::Semaphore::new(TRUSTED_TCP_STREAMS));
        tokio::spawn(async move {
            // Hold `send` and `recv` open for the lifetime of the reverse link so the remote side's
            // `Open::Reverse` handler detects disconnect cleanly when the connection drops.
            let _keep_open = (send, recv);
            let _presence = PeerPresenceGuard::enter(linked.gate.clone(), device.clone());
            while linked.gate.trusts(&device) {
                let Ok((s, r)) = connection.accept_bi().await else { break };
                let Ok(permit) = limit.clone().acquire_owned().await else {
                    break;
                };
                if !linked.gate.trusts(&device) {
                    connection.close(0, b"device removed");
                    break;
                }
                let (door_c, dev_c, conn_c, tcp_c) =
                    (door.clone(), device.clone(), connection.clone(), tcp_limit.clone());
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = door_c.stream(&conn_c, dev_c, s, r, &tcp_c).await;
                });
            }
            linked.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&stable_id);
            let mut map = linked.outbound_peers.lock().unwrap_or_else(|e| e.into_inner());
            if map.get(&peer_id).is_some_and(|c| c.stable_id() == stable_id) {
                map.remove(&peer_id);
            }
        });
        true
    }

    /// Updates the host's detected Tailscale IPs and MagicDNS name and pushes a fresh reach list
    /// to any subscribers if the advertised addresses changed. Returns `true` when the advertised
    /// reach list changed.
    pub fn set_tailscale(&self, ips: Vec<IpAddr>, dns: Option<String>) -> bool {
        let existing_tsnet = self.tailscale.lock().unwrap_or_else(|e| e.into_inner()).tsnet.clone();
        self.set_tailscale_with_tsnet(ips, dns, existing_tsnet)
    }

    /// Updates both system Tailscale (`ips`, `dns`) and built-in `tsnet:` reach entries.
    pub fn set_tailscale_with_tsnet(&self, ips: Vec<IpAddr>, dns: Option<String>, tsnet: Vec<String>) -> bool {
        let (changed_ips, all_tsnet) = {
            let mut slot = self.tailscale.lock().unwrap_or_else(|e| e.into_inner());
            let ips_changed = slot.ips != ips;
            let next =
                TailscaleAdvert { ips: ips.clone(), dns: dns.clone(), tsnet, os_tcp_tsnet: slot.os_tcp_tsnet.clone() };
            if *slot == next {
                return false;
            }
            *slot = next;
            (ips_changed, slot.all_tsnet())
        };
        if changed_ips && self.relays == Relays::Tailscale {
            let this = self.clone();
            let extra_ips = ips.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    this.reconcile_os_tailnet_listeners(&extra_ips).await;
                });
            } else {
                carrier::runtime().spawn(async move {
                    this.reconcile_os_tailnet_listeners(&extra_ips).await;
                });
            }
        }
        let next = carrier::reach_with_tailnet(&self.endpoint, &self.relays, &ips, dns.as_deref(), &all_tsnet);
        self.reach_tx.send_if_modified(|current| {
            if *current != next {
                *current = next;
                true
            } else {
                false
            }
        })
    }

    async fn reconcile_os_tailnet_listeners(&self, extra_ips: &[IpAddr]) {
        if self.relays != Relays::Tailscale {
            return;
        }
        let mut desired: Vec<IpAddr> =
            carrier::tailnet(&self.endpoint).into_iter().map(|a| a.ip().to_canonical()).collect();
        for &ip in extra_ips {
            let c = ip.to_canonical();
            if tailscale::on_tailnet(c) && !desired.contains(&c) {
                desired.push(c);
            }
        }

        let mut map = self.os_tailnet_listeners.lock().await;
        // Abort and remove any listener whose OS tailnet IP is no longer active.
        map.retain(|ip, (_, handle)| {
            if desired.contains(ip) {
                true
            } else {
                handle.abort();
                false
            }
        });

        let door = Door {
            gate: self.gate.clone(),
            linked: self.clone(),
            untrusted: Arc::new(tokio::sync::Semaphore::new(UNTRUSTED_CONNECTIONS)),
        };

        for ip in &desired {
            if map.contains_key(ip) {
                continue;
            }
            let bound = match tokio::net::TcpListener::bind(SocketAddr::new(*ip, tailscale::ICEBOW_TSNET_PORT)).await {
                Ok(l) => Ok(l),
                Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                    tokio::net::TcpListener::bind(SocketAddr::new(*ip, 0)).await
                }
                Err(err) => Err(err),
            };
            let Ok(listener) = bound else { continue };
            let Ok(local) = listener.local_addr() else { continue };
            let Some(entry) = tailscale::tsnet_entry(&ip.to_string(), local.port()) else { continue };
            let door_os = door.clone();
            let secret_os = self.secret.clone();
            let limit = self.tsnet_handshake_limit.clone();
            let handle = tokio::spawn(async move {
                loop {
                    let Ok((stream, peer_addr)) = listener.accept().await else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    let Ok(permit) = limit.clone().try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    let door = door_os.clone();
                    let secret = secret_os.clone();
                    tokio::spawn(async move {
                        let accepted =
                            tailscale::wire::accept_mtls_yamux(stream, &secret, Some(peer_addr.to_string())).await;
                        drop(permit);
                        if let Ok(conn) = accepted {
                            door.accept_conn(LinkConn::Tsnet(conn)).await;
                        }
                    });
                }
            });
            map.insert(*ip, (entry, handle));
        }

        let mut os_entries: Vec<String> = map.values().map(|(e, _)| e.clone()).collect();
        os_entries.sort();
        drop(map);

        let (ips, dns, all_tsnet) = {
            let mut slot = self.tailscale.lock().unwrap_or_else(|e| e.into_inner());
            if slot.os_tcp_tsnet == os_entries {
                return;
            }
            slot.os_tcp_tsnet = os_entries;
            (slot.ips.clone(), slot.dns.clone(), slot.all_tsnet())
        };
        let next = carrier::reach_with_tailnet(&self.endpoint, &self.relays, &ips, dns.as_deref(), &all_tsnet);
        let _ = self.reach_tx.send_if_modified(|current| {
            if *current != next {
                *current = next;
                true
            } else {
                false
            }
        });
    }

    /// Computes and broadcasts the upcoming reach list for `next` to all currently watching
    /// connections before this listener closes to rebind under `next`.
    pub fn announce_reach_for(
        &self,
        next: &Relays,
        extra_tailnet_ips: &[IpAddr],
        magic_dns: Option<&str>,
    ) -> Vec<String> {
        self.announce_reach_for_with_tsnet(next, extra_tailnet_ips, magic_dns, &[])
    }

    /// Like [`Self::announce_reach_for`], also including upcoming built-in `tsnet:` reach entries.
    pub fn announce_reach_for_with_tsnet(
        &self,
        next: &Relays,
        extra_tailnet_ips: &[IpAddr],
        magic_dns: Option<&str>,
        extra_tsnet: &[String],
    ) -> Vec<String> {
        let cached = self.tailscale.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut ips = cached.ips.clone();
        for &ip in extra_tailnet_ips {
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
        let mut tsnet = cached.all_tsnet();
        for entry in extra_tsnet {
            if !tsnet.contains(entry) {
                tsnet.push(entry.clone());
            }
        }
        let dns = magic_dns.or(cached.dns.as_deref());
        let advertised = if *next == self.relays {
            carrier::reach_with_tailnet(&self.endpoint, next, &ips, dns, &tsnet)
        } else {
            carrier::preview_reach(&self.endpoint, next, &ips, dns, &tsnet)
        };
        if !advertised.is_empty() {
            self.reach_tx.send_if_modified(|current| {
                if *current != advertised {
                    *current = advertised.clone();
                    true
                } else {
                    false
                }
            });
        }
        advertised
    }

    /// Subscribes to live updates of this host's reach list whenever its IPs, Tailscale address,
    /// or home relay change.
    pub fn watch_reach(&self) -> tokio::sync::watch::Receiver<Vec<String>> {
        self.reach_tx.subscribe()
    }

    /// Nudges iroh to re-probe network interfaces and relay health (e.g. after wake or network change).
    pub async fn network_change(&self) {
        self.endpoint.network_change().await;
    }

    pub fn reach(&self) -> Reached {
        let (endpoint, relays, tailscale, reach_tx) =
            (self.endpoint.clone(), self.relays.clone(), self.tailscale.clone(), self.reach_tx.clone());
        Box::pin(async move {
            if matches!(relays, Relays::Public | Relays::Own(_)) {
                let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
            }
            let ts = tailscale.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let all_tsnet = ts.all_tsnet();
            let next = carrier::reach_with_tailnet(&endpoint, &relays, &ts.ips, ts.dns.as_deref(), &all_tsnet);
            reach_tx.send_if_modified(|current| {
                if *current != next {
                    *current = next.clone();
                    true
                } else {
                    false
                }
            });
            next
        })
    }

    pub async fn whereabouts(&self) -> Option<Vec<String>> {
        let reach = self.reach().await;
        (!reach.is_empty()).then_some(reach)
    }

    pub async fn invite(&self) -> Invitation {
        let reach = relays::invite_reach(&self.reach().await);
        let (code, secret) = self.offers.make(&self.host, &carrier::near(&self.endpoint));
        Invitation { code, long: Ticket { host: self.host.clone(), reach, secret } }
    }

    pub fn tailnet(&self) -> Vec<IpAddr> {
        carrier::tailnet(&self.endpoint).iter().map(SocketAddr::ip).collect()
    }
}

pub struct Listening {
    linked: Linked,
    router: Router,
    presence_stop: tokio::sync::watch::Sender<bool>,
    bridge_task: Option<tokio::task::JoinHandle<()>>,
    presence_task: tokio::task::JoinHandle<()>,
    health_task: tokio::task::JoinHandle<()>,
    tsnet: Option<Arc<TsnetSupervisor>>,
    port_changed: bool,
}

impl Listening {
    pub fn linked(&self) -> Linked {
        self.linked.clone()
    }

    /// Whether binding fell back to a different IPv4 UDP port than the one previously saved in
    /// `host.port`.
    pub fn port_changed(&self) -> bool {
        self.port_changed
    }

    pub fn port(&self) -> Option<u16> {
        carrier::port_of(&self.linked.endpoint)
    }

    pub async fn close(self) {
        let Self { linked, router, presence_stop, bridge_task, presence_task, health_task, tsnet, .. } = self;
        let _ = presence_stop.send(true);
        if let Some(tsnet) = tsnet {
            tsnet.detach_inbound();
        }
        for (_, (_, task)) in linked.os_tailnet_listeners.lock().await.drain() {
            task.abort();
        }
        linked.offers.end();
        for (_, conn) in linked.outbound_peers.lock().unwrap_or_else(|e| e.into_inner()).drain() {
            conn.close(0, b"closing");
        }
        for (_, conn) in linked.reverse_peers.lock().unwrap_or_else(|e| e.into_inner()).drain() {
            conn.close(0, b"closing");
        }
        for (_, conn) in linked.connections.lock().unwrap_or_else(|e| e.into_inner()).drain() {
            conn.close(0, b"closing");
        }
        let peer_eps: Vec<iroh::Endpoint> = linked.peer_endpoints.lock().await.drain().map(|(_, ep)| ep).collect();
        for ep in peer_eps {
            ep.close().await;
        }
        let _ = router.shutdown().await;
        linked.endpoint.close().await;
        drop(router);
        drop(linked);
        let wait = Duration::from_secs(1);
        if let Some(task) = bridge_task {
            let _ = tokio::time::timeout(wait, task).await;
        }
        let _ = tokio::time::timeout(wait, health_task).await;
        let _ = tokio::time::timeout(wait, presence_task).await;
    }
}

#[derive(Clone)]
struct Door {
    gate: Arc<dyn Gate>,
    linked: Linked,
    untrusted: Arc<tokio::sync::Semaphore>,
}

impl std::fmt::Debug for Door {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("a host's door on the link")
    }
}

impl ProtocolHandler for Door {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.accept_conn(LinkConn::Quic(connection)).await;
        Ok(())
    }
}

impl Door {
    async fn accept_conn(&self, connection: LinkConn) {
        let device = DeviceId(carrier::name_of(connection.remote_id()));
        let mut trusted = self.gate.trusts(&device);
        let mut _untrusted_permit = if trusted {
            None
        } else {
            let Ok(permit) = self.untrusted.clone().try_acquire_owned() else {
                connection.close(0, b"busy");
                return;
            };
            Some(permit)
        };
        let id = connection.stable_id();
        if trusted {
            self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).insert(id, connection.clone());
            if !self.gate.trusts(&device) {
                self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                connection.close(0, b"device removed");
                return;
            }
        }
        let cap = if trusted { TRUSTED_STREAMS } else { UNTRUSTED_STREAMS };
        let mut limit = Arc::new(tokio::sync::Semaphore::new(cap));
        let tcp_limit = Arc::new(tokio::sync::Semaphore::new(TRUSTED_TCP_STREAMS));
        loop {
            if !trusted && self.gate.trusts(&device) {
                self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).insert(id, connection.clone());
                if !self.gate.trusts(&device) {
                    self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    connection.close(0, b"device removed");
                    break;
                }
                trusted = true;
                _untrusted_permit = None;
                limit = Arc::new(tokio::sync::Semaphore::new(TRUSTED_STREAMS));
            }
            let accepted = if trusted {
                connection.accept_bi().await.ok()
            } else {
                match tokio::time::timeout(UNTRUSTED_IDLE, connection.accept_bi()).await {
                    Ok(Ok(streams)) => Some(streams),
                    Ok(Err(_)) => None,
                    Err(_) => {
                        connection.close(0, b"idle");
                        None
                    }
                }
            };
            let Some((send, recv)) = accepted else { break };
            let permit = if trusted {
                let Ok(permit) = limit.clone().acquire_owned().await else { break };
                if !self.gate.trusts(&device) {
                    connection.close(0, b"device removed");
                    break;
                }
                permit
            } else {
                let Ok(permit) = limit.clone().try_acquire_owned() else {
                    connection.close(0, b"too many streams");
                    break;
                };
                permit
            };
            let (door, device, connection, tcp_limit) =
                (self.clone(), device.clone(), connection.clone(), tcp_limit.clone());
            tokio::spawn(async move {
                let _permit = permit;
                let _ = door.stream(&connection, device, send, recv, &tcp_limit).await;
            });
        }
        if trusted {
            self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        }
    }

    async fn stream(
        &self,
        connection: &LinkConn,
        device: DeviceId,
        mut send: LinkSend,
        mut recv: LinkRecv,
        tcp_limit: &Arc<tokio::sync::Semaphore>,
    ) -> Result<()> {
        let open = match tokio::time::timeout(OPEN_WAIT, carrier::recv_open(&mut recv)).await {
            Ok(Ok(open)) => open,
            Ok(Err(why)) => {
                if !self.gate.trusts(&device) {
                    connection.close(0, b"bad header");
                }
                return Err(why);
            }
            Err(_) => {
                if !self.gate.trusts(&device) {
                    connection.close(0, b"timed out");
                }
                bail!("a stream did not say what it wants in time");
            }
        };
        match open {
            Open::Control {} => {
                if !self.gate.trusts(&device) {
                    send.write_all(&[0]).await?;
                    send.finish().await?;
                    bail!("a device this host does not trust");
                }
                send.write_all(&[1]).await?;
                self.gate.speak(device, Box::new(recv), Box::new(send)).await;
                Ok(())
            }
            Open::Reverse {} => {
                if !self.gate.trusts(&device) {
                    send.write_all(&[0]).await?;
                    send.finish().await?;
                    bail!("a peer this host does not trust");
                }
                send.write_all(&[1]).await?;
                let peer = HostId(device.0.clone());
                let stable_id = connection.stable_id();
                let replaced = self
                    .linked
                    .reverse_peers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(peer.clone(), connection.clone());
                if let Some(old) = replaced
                    && old.stable_id() != stable_id
                {
                    old.close(0, b"replaced");
                }
                if !self.gate.trusts(&device) {
                    let mut map = self.linked.reverse_peers.lock().unwrap_or_else(|e| e.into_inner());
                    if map.get(&peer).is_some_and(|c| c.stable_id() == stable_id) {
                        map.remove(&peer);
                    }
                    drop(map);
                    connection.close(0, b"device removed");
                    return Ok(());
                }
                let _presence = PeerPresenceGuard::enter(self.gate.clone(), device);
                let mut buf = [0u8; 1];
                tokio::select! {
                    () = connection.closed() => {}
                    _ = recv.read(&mut buf) => {}
                }
                let mut map = self.linked.reverse_peers.lock().unwrap_or_else(|e| e.into_inner());
                if map.get(&peer).is_some_and(|c| c.stable_id() == stable_id) {
                    map.remove(&peer);
                }
                Ok(())
            }
            Open::Pair { name, far } => {
                let name: String = name.trim().chars().take(128).collect();
                let admit = async || {
                    if self.gate.trust(&device, &name) { Some(self.linked.reach().await) } else { None }
                };
                let sides = (&self.linked.host, &device);
                self.linked.offers.answer(sides, far, connection, (send, recv), admit).await
            }
            Open::Tcp { port } => {
                if !self.gate.opens(&device, port) {
                    if !self.gate.trusts(&device) {
                        connection.close(0, b"untrusted");
                    }
                    bail!("that port is not open to this device");
                }
                let Ok(Ok(_tcp_permit)) =
                    tokio::time::timeout(LOCAL_CONNECT_WAIT, tcp_limit.clone().acquire_owned()).await
                else {
                    bail!("too many concurrent tunnel streams");
                };
                let mut result = tokio::time::timeout(LOCAL_CONNECT_WAIT, connect_loopback(port))
                    .await
                    .context("timed out reaching that port")?
                    .context("nothing answers on that port")?;
                let mut device = tokio::io::join(recv, send);
                tokio::io::copy_bidirectional(&mut result, &mut device).await?;
                Ok(())
            }
            Open::Probe { port } => {
                if !self.gate.opens(&device, port) {
                    if !self.gate.trusts(&device) {
                        connection.close(0, b"untrusted");
                    }
                    let _ = send.write_all(&[carrier::PROBE_DENIED]).await;
                    let _ = send.finish().await;
                    return Ok(());
                }
                let status = match tokio::time::timeout(PROBE_CONNECT_WAIT, connect_loopback(port)).await {
                    Ok(Ok(_stream)) => carrier::PROBE_OPEN,
                    _ => carrier::PROBE_CLOSED,
                };
                let _ = send.write_all(&[status]).await;
                let _ = send.finish().await;
                Ok(())
            }
        }
    }
}

fn interface_fingerprint(near: &[String], tailnet: &[SocketAddr]) -> Vec<String> {
    let mut out = near.to_vec();
    for addr in tailnet {
        let text = addr.to_string();
        if !out.contains(&text) {
            out.push(text);
        }
    }
    out.sort();
    out
}

fn should_nudge_network_change(
    relays: &Relays,
    has_connected_relay: bool,
    prev_fingerprint: &[String],
    next_fingerprint: &[String],
) -> bool {
    prev_fingerprint != next_fingerprint || (matches!(relays, Relays::Public | Relays::Own(_)) && !has_connected_relay)
}

async fn bind_with_preferred_port(
    secret: iroh::SecretKey,
    relays: &Relays,
    preferred: Option<u16>,
    retry_delays: &[Duration],
) -> Result<iroh::Endpoint> {
    if let Some(port) = preferred {
        for attempt in 0..=retry_delays.len() {
            if let Ok(endpoint) = carrier::endpoint(secret.clone(), true, relays, Some(port)).await {
                return Ok(endpoint);
            }
            if let Some(&delay) = retry_delays.get(attempt) {
                tokio::time::sleep(delay).await;
            }
        }
    }
    carrier::endpoint(secret, true, relays, None).await
}

pub async fn listen(key: &Path, gate: Arc<dyn Gate>, relays: &Relays) -> Result<Listening> {
    listen_with_options(key, gate, relays, None, NETWORK_HEALTH_INTERVAL).await
}

pub async fn listen_with_tsnet(
    key: &Path,
    gate: Arc<dyn Gate>,
    relays: &Relays,
    tsnet: Option<Arc<TsnetSupervisor>>,
) -> Result<Listening> {
    listen_with_options(key, gate, relays, tsnet, NETWORK_HEALTH_INTERVAL).await
}

async fn listen_with_options(
    key: &Path,
    gate: Arc<dyn Gate>,
    relays: &Relays,
    tsnet: Option<Arc<TsnetSupervisor>>,
    health_interval: Duration,
) -> Result<Listening> {
    let kept = key.with_extension("port");
    let before = std::fs::read_to_string(&kept).ok().and_then(|port| port.trim().parse::<u16>().ok());
    let secret = carrier::identity(key)?;
    let active_proxy = crate::proxy::proxy();
    let endpoint = bind_with_preferred_port(secret.clone(), relays, before, PORT_REBIND_DELAYS).await?;
    let bound_port = carrier::port_of(&endpoint);
    let port_changed = before.is_some_and(|old| bound_port.is_some_and(|now| now != old));
    if let Some(port) = bound_port
        && before != Some(port)
    {
        let _ = std::fs::write(&kept, port.to_string());
    }
    let host = HostId(carrier::name_of(endpoint.id()));
    let tailscale = Arc::new(Mutex::new(TailscaleAdvert::default()));
    let initial_reach = carrier::reach_with_tailnet(&endpoint, relays, &[], None, &[]);
    let (reach_tx, _) = tokio::sync::watch::channel(initial_reach);
    let linked = Linked {
        host,
        home: key.parent().map(Path::to_path_buf),
        endpoint: endpoint.clone(),
        secret: secret.clone(),
        peer_endpoints: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
        peer_dial_locks: Arc::default(),
        relays: relays.clone(),
        proxy: active_proxy,
        gate: gate.clone(),
        tailscale: tailscale.clone(),
        os_tailnet_listeners: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
        tsnet_handshake_limit: Arc::new(tokio::sync::Semaphore::new(TSNET_HANDSHAKE_SLOTS)),
        reach_tx: reach_tx.clone(),
        offers: Arc::default(),
        connections: Arc::default(),
        reverse_peers: Arc::default(),
        outbound_peers: Arc::default(),
    };
    let watch_endpoint = endpoint.clone();
    let watch_relays = relays.clone();
    let host_for_presence = linked.host.clone();
    let (presence_stop, mut presence_rx) = tokio::sync::watch::channel(false);
    let bridge_task = if let Some(home_dir) = key.parent() {
        let bridge_linked = linked.clone();
        let bridge_gate = gate.clone();
        spawn_peer_bridge(
            home_dir,
            presence_stop.subscribe(),
            move |pid| bridge_gate.allows_local_peer_pid(pid),
            move |req| {
                let linked = bridge_linked.clone();
                async move {
                    match req {
                        PeerBridgeReq::Control { peer } => {
                            let conn = linked.live_peer_connection(&peer)?;
                            let (send, recv) = linked.open_control_on(&conn).await?;
                            Some(PeerBridgeOpened::Stream(send, recv))
                        }
                        PeerBridgeReq::Tcp { peer, port } => {
                            let conn = linked.live_peer_connection(&peer)?;
                            let (mut send, recv) = tokio::time::timeout(OPEN_WAIT, conn.open_bi()).await.ok()?.ok()?;
                            carrier::send_open(&mut send, &Open::Tcp { port }).await.ok()?;
                            Some(PeerBridgeOpened::Stream(send, recv))
                        }
                        PeerBridgeReq::Probe { peer, port } => {
                            let conn = linked.live_peer_connection(&peer)?;
                            let (mut send, mut recv) =
                                tokio::time::timeout(PROBE_CONNECT_WAIT, conn.open_bi()).await.ok()?.ok()?;
                            carrier::send_open(&mut send, &Open::Probe { port }).await.ok()?;
                            let _ = send.finish().await;
                            let mut code = [0u8; 1];
                            tokio::time::timeout(PROBE_CONNECT_WAIT, recv.read_exact(&mut code)).await.ok()?.ok()?;
                            Some(PeerBridgeOpened::Probe(code[0]))
                        }
                    }
                }
            },
        )
    } else {
        None
    };
    let (near_tx, mut near_rx) = tokio::sync::watch::channel(carrier::near(&endpoint));
    let presence_task = tokio::spawn(async move {
        let mut announced: Option<crate::nearby::Announced> = None;
        let mut last_near = Vec::new();
        loop {
            let next_near = near_rx.borrow_and_update().clone();
            if next_near != last_near {
                last_near.clone_from(&next_near);
                let host = host_for_presence.clone();
                let prev = announced.take();
                announced = tokio::task::spawn_blocking(move || {
                    drop(prev);
                    crate::nearby::announce_host(&host, &next_near)
                })
                .await
                .ok()
                .flatten();
            }
            tokio::select! {
                stopped = presence_rx.changed() => {
                    if stopped.is_err() || *presence_rx.borrow() {
                        break;
                    }
                }
                changed = near_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
        }
        if let Some(prev) = announced.take() {
            let _ = tokio::task::spawn_blocking(move || drop(prev)).await;
        }
    });
    let mut health_stop = presence_stop.subscribe();
    let health_tailscale = tailscale.clone();
    let health_reach_tx = reach_tx.clone();
    let health_task = tokio::spawn(async move {
        let mut addr_watch = watch_endpoint.watch_addr();
        let mut relay_status_watch = watch_endpoint.home_relay_status();
        let mut last_fingerprint =
            interface_fingerprint(&carrier::near(&watch_endpoint), &carrier::tailnet(&watch_endpoint));
        let mut health_tick = tokio::time::interval_at(tokio::time::Instant::now() + health_interval, health_interval);
        health_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let refresh_advertised = |ep: &iroh::Endpoint,
                                  relays: &Relays,
                                  tailscale: &Mutex<TailscaleAdvert>,
                                  near_tx: &tokio::sync::watch::Sender<Vec<String>>,
                                  reach_tx: &tokio::sync::watch::Sender<Vec<String>>| {
            let next_near = carrier::near(ep);
            near_tx.send_if_modified(|current| {
                if *current != next_near {
                    *current = next_near;
                    true
                } else {
                    false
                }
            });
            let ts = tailscale.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let all_tsnet = ts.all_tsnet();
            let next = carrier::reach_with_tailnet(ep, relays, &ts.ips, ts.dns.as_deref(), &all_tsnet);
            reach_tx.send_if_modified(|current| {
                if *current != next {
                    *current = next;
                    true
                } else {
                    false
                }
            });
        };
        loop {
            tokio::select! {
                _ = watch_endpoint.closed() => break,
                stopped = health_stop.changed() => {
                    if stopped.is_err() || *health_stop.borrow() {
                        break;
                    }
                }
                updated = addr_watch.updated() => {
                    if updated.is_err() {
                        break;
                    }
                    last_fingerprint =
                        interface_fingerprint(&carrier::near(&watch_endpoint), &carrier::tailnet(&watch_endpoint));
                    refresh_advertised(&watch_endpoint, &watch_relays, &health_tailscale, &near_tx, &health_reach_tx);
                }
                relay_updated = relay_status_watch.updated() => {
                    if relay_updated.is_err() {
                        break;
                    }
                    refresh_advertised(&watch_endpoint, &watch_relays, &health_tailscale, &near_tx, &health_reach_tx);
                }
                _ = health_tick.tick() => {
                    let next_fingerprint =
                        interface_fingerprint(&carrier::near(&watch_endpoint), &carrier::tailnet(&watch_endpoint));
                    let has_relay = carrier::has_connected_relay(&watch_endpoint);
                    if should_nudge_network_change(&watch_relays, has_relay, &last_fingerprint, &next_fingerprint) {
                        last_fingerprint = next_fingerprint;
                        watch_endpoint.network_change().await;
                        refresh_advertised(&watch_endpoint, &watch_relays, &health_tailscale, &near_tx, &health_reach_tx);
                    }
                }
            }
        }
    });
    let door =
        Door { gate, linked: linked.clone(), untrusted: Arc::new(tokio::sync::Semaphore::new(UNTRUSTED_CONNECTIONS)) };
    if let Some(supervisor) = &tsnet {
        let door_for_tsnet = door.clone();
        let secret_for_tsnet = secret.clone();
        let limit_for_tsnet = linked.tsnet_handshake_limit.clone();
        supervisor.attach_inbound(Arc::new(move |stream, remote_addr| {
            let Ok(permit) = limit_for_tsnet.clone().try_acquire_owned() else {
                drop(stream);
                return;
            };
            let door = door_for_tsnet.clone();
            let secret = secret_for_tsnet.clone();
            tokio::spawn(async move {
                let accepted = tailscale::wire::accept_mtls_yamux(stream, &secret, Some(remote_addr)).await;
                drop(permit);
                if let Ok(conn) = accepted {
                    door.accept_conn(LinkConn::Tsnet(conn)).await;
                }
            });
        }));
    }
    // When running in Tailscale mode on a host with an active OS Tailscale interface, bind an
    // mTLS 1.3 + yamux TCP listener strictly on the OS tailnet IP(s) (preferring ICEBOW_TSNET_PORT
    // 44330, falling back to an ephemeral port only on AddrInUse) so built-in-Tailscale clients
    // can reach system-Tailscale hosts without needing system Tailscale themselves.
    if *relays == Relays::Tailscale {
        linked.reconcile_os_tailnet_listeners(&[]).await;
    }
    let router = Router::builder(endpoint).accept(ALPN, door).spawn();
    Ok(Listening { linked, router, presence_stop, bridge_task, presence_task, health_task, tsnet, port_changed })
}

#[cfg(test)]
mod tests {
    use std::{net::TcpListener, pin::Pin, str::FromStr, sync::Arc};

    use iroh::RelayUrl;
    use iroh_relay::server::{RelayConfig, Server, ServerConfig};

    use super::*;

    struct NoopGate;
    impl Gate for NoopGate {
        fn trusts(&self, _device: &DeviceId) -> bool {
            false
        }
        fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
            false
        }
        fn speak(&self, _device: DeviceId, _hears: Hears, _says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(async {})
        }
        fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
            false
        }
    }

    #[test]
    fn network_health_nudge_fires_on_tailscale_toggle_or_dropped_relay() {
        let lan = vec!["192.168.1.240:61880".to_owned(), "127.0.0.1:61880".to_owned()];
        let ts_on = interface_fingerprint(&lan, &["100.77.132.90:61880".parse().unwrap()]);
        let ts_off = interface_fingerprint(&lan, &[]);

        assert!(
            should_nudge_network_change(&Relays::Public, true, &ts_on, &ts_off),
            "Turning Tailscale off while using public relays must nudge iroh to re-probe routes"
        );
        assert!(
            should_nudge_network_change(&Relays::Public, false, &ts_off, &ts_off),
            "Public relay mode with zero connected relays must nudge iroh to reconnect"
        );
        assert!(
            should_nudge_network_change(&Relays::Own("https://relay.example.com".into()), false, &ts_off, &ts_off),
            "Custom relay mode with zero connected relays must nudge iroh to reconnect"
        );
        assert!(!should_nudge_network_change(&Relays::Public, true, &ts_off, &ts_off));
        assert!(!should_nudge_network_change(&Relays::Off, false, &ts_off, &ts_off));
        assert!(!should_nudge_network_change(&Relays::Tailscale, false, &ts_on, &ts_on));
    }

    #[test]
    fn linked_reports_relay_connectivity_and_rebind_recovers_after_outage() {
        let dir = std::env::temp_dir().join(format!("icebow-listen-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let reserved = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = reserved.local_addr().unwrap();
        drop(reserved);
        let relay_url = RelayUrl::from_str(&format!("http://{addr}")).unwrap();

        carrier::runtime().block_on(async {
            let listening =
                listen(&dir.join("host.key"), Arc::new(NoopGate), &Relays::Own(relay_url.to_string())).await.unwrap();
            let first_host = listening.linked().host.clone();
            assert!(!listening.linked().has_connected_relay());
            assert_eq!(listening.linked().active_connections(), 0);

            let mut cfg = ServerConfig::default();
            cfg.relay = Some(RelayConfig::new(addr));
            let server = Server::spawn(cfg).await.expect("spawn relay on reserved port");

            // Re-binding cleanly (as LinkSupervisor does when a relay-mode host stays stranded with
            // zero relays and zero active connections) resets iroh's DNS cache and relay actor backoff
            // while preserving the exact same HostId.
            listening.close().await;
            let recovered =
                listen(&dir.join("host.key"), Arc::new(NoopGate), &Relays::Own(relay_url.to_string())).await.unwrap();
            let _ = recovered.linked().reach().await;
            assert_eq!(recovered.linked().host, first_host);
            assert!(recovered.linked().has_connected_relay(), "freshly rebound listener must attach to live relay");

            recovered.close().await;
            let _ = server.shutdown().await;
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_probe_catches_a_relay_session_taken_over_by_another_process_with_the_same_key() {
        let dir = std::env::temp_dir().join(format!("icebow-listen-twin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        carrier::runtime().block_on(async {
            let mut cfg = ServerConfig::default();
            cfg.relay = Some(RelayConfig::new("127.0.0.1:0".parse::<SocketAddr>().unwrap()));
            let server = Server::spawn(cfg).await.expect("spawn live relay");
            let relays = Relays::Own(format!("http://{}", server.http_addr().unwrap()));

            let listening = listen(&dir.join("host.key"), Arc::new(NoopGate), &relays).await.unwrap();
            let linked = listening.linked();
            let _ = linked.reach().await;
            assert_eq!(linked.reachable_through_relay().await, Some(true));

            // A second process with the same key registers on the relay: the relay routes to it and
            // only deactivates the listener's session, which keeps answering pings.
            let twin = carrier::endpoint(carrier::identity(&dir.join("host.key")).unwrap(), false, &relays, None)
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), twin.online()).await.expect("twin online");
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(linked.has_connected_relay(), "the displaced session still reports connected");
            assert_eq!(linked.reachable_through_relay().await, Some(false));

            twin.close().await;
            let mut back = false;
            for _ in 0..40 {
                if linked.reachable_through_relay().await == Some(true) {
                    back = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            assert!(back, "the listener is reachable again once the twin leaves the relay");

            listening.close().await;
            let _ = server.shutdown().await;
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn has_connected_relay_drops_to_false_when_connected_relay_shuts_down() {
        let dir = std::env::temp_dir().join(format!("icebow-listen-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        carrier::runtime().block_on(async {
            let mut cfg = ServerConfig::default();
            cfg.relay = Some(RelayConfig::new("127.0.0.1:0".parse::<SocketAddr>().unwrap()));
            let server = Server::spawn(cfg).await.expect("spawn live relay");
            let relay_url = RelayUrl::from_str(&format!("http://{}", server.http_addr().unwrap())).unwrap();

            let listening =
                listen(&dir.join("host.key"), Arc::new(NoopGate), &Relays::Own(relay_url.to_string())).await.unwrap();
            let _ = listening.linked().reach().await;
            assert!(listening.linked().has_connected_relay(), "must report connected once online");

            let _ = server.shutdown().await;
            let mut dropped = false;
            for _ in 0..60 {
                if !listening.linked().has_connected_relay() {
                    dropped = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(
                dropped,
                "has_connected_relay must become false after relay drops instead of caching Disconnected RelayStatus URL"
            );

            listening.close().await;
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_tailscale_reports_when_advertised_reach_changes() {
        let dir = std::env::temp_dir().join(format!("icebow-listen-ts-change-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        carrier::runtime().block_on(async {
            let ts_listening = listen(&dir.join("host.key"), Arc::new(NoopGate), &Relays::Tailscale).await.unwrap();
            let linked = ts_listening.linked();
            let ips = vec!["100.81.118.3".parse().unwrap()];
            let dns = Some("rockymac.taild4099.ts.net".to_owned());

            assert!(linked.set_tailscale(ips.clone(), dns.clone()), "first Tailscale advert must change reach");
            assert!(
                !linked.set_tailscale(ips.clone(), dns.clone()),
                "identical Tailscale advert must not report change"
            );
            assert!(
                linked.set_tailscale(vec!["100.81.118.4".parse().unwrap()], dns.clone()),
                "changed Tailscale IP must report reach change"
            );
            ts_listening.close().await;

            let off_listening = listen(&dir.join("host.key"), Arc::new(NoopGate), &Relays::Off).await.unwrap();
            assert!(
                !off_listening.linked().set_tailscale(ips, dns),
                "non-Tailscale mode must not report reach change when Tailscale metadata updates"
            );
            off_listening.close().await;
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn listen_retries_briefly_occupied_preferred_port_and_reports_fallback_change() {
        let dir = std::env::temp_dir().join(format!("icebow-listen-port-rebind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let key = dir.join("host.key");
        let port_file = dir.join("host.port");

        carrier::runtime().block_on(async {
            // 1. Transiently held preferred port: retry succeeds and reclaims the exact port.
            let holder = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
            let preferred = holder.local_addr().unwrap().port();
            std::fs::write(&port_file, preferred.to_string()).unwrap();
            let releaser = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                drop(holder);
            });

            let reclaimed = listen(&key, Arc::new(NoopGate), &Relays::Off).await.unwrap();
            releaser.join().unwrap();
            assert_eq!(reclaimed.port(), Some(preferred), "must reclaim preferred port after brief hold");
            assert!(!reclaimed.port_changed(), "reclaiming the same port must not report a port change");
            reclaimed.close().await;

            // 2. Permanently held preferred port: falls back to an ephemeral port and flags port_changed.
            let blocker = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
            let occupied = blocker.local_addr().unwrap().port();
            std::fs::write(&port_file, occupied.to_string()).unwrap();
            let fallback = listen(&key, Arc::new(NoopGate), &Relays::Off).await.unwrap();
            let new_port = fallback.port().expect("fallback must bind an IPv4 port");
            assert_ne!(new_port, occupied, "fallback must bind a new port while preferred is occupied");
            assert!(fallback.port_changed(), "falling back from saved host.port must report port_changed");
            assert_eq!(std::fs::read_to_string(&port_file).unwrap().trim(), new_port.to_string());
            fallback.close().await;
            drop(blocker);
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct DynamicTrustGate {
        trusted: Mutex<std::collections::HashSet<DeviceId>>,
    }

    impl DynamicTrustGate {
        fn new() -> Self {
            Self { trusted: Mutex::new(std::collections::HashSet::new()) }
        }

        fn allow(&self, id: DeviceId) {
            self.trusted.lock().unwrap_or_else(|e| e.into_inner()).insert(id);
        }

        fn revoke(&self, id: &DeviceId) {
            self.trusted.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        }
    }

    impl Gate for DynamicTrustGate {
        fn trusts(&self, device: &DeviceId) -> bool {
            self.trusted.lock().unwrap_or_else(|e| e.into_inner()).contains(device)
        }

        fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
            false
        }

        fn speak(
            &self,
            _device: DeviceId,
            mut hears: Hears,
            mut says: Says,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(async move {
                let _ = tokio::io::copy(&mut hears, &mut says).await;
            })
        }

        fn opens(&self, device: &DeviceId, _port: u16) -> bool {
            self.trusts(device)
        }
    }

    #[test]
    fn cross_mode_peer_dialing_deduplicates_tracks_connections_and_closes_on_disconnect() {
        let dir = std::env::temp_dir().join(format!("icebow-listen-cross-peer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_a = dir.join("host_a");
        let dir_b = dir.join("host_b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();

        carrier::runtime().block_on(async {
            let mut cfg = ServerConfig::default();
            cfg.relay = Some(RelayConfig::new("127.0.0.1:0".parse::<SocketAddr>().unwrap()));
            let server = Server::spawn(cfg).await.expect("spawn relay");
            let relay_url = format!("http://{}", server.http_addr().unwrap());

            let gate_a = Arc::new(DynamicTrustGate::new());
            let gate_b = Arc::new(DynamicTrustGate::new());

            // Host A runs in `Relays::Tailscale` mode; Host B runs in `Relays::Own(relay_url)` mode.
            let listen_a = listen(&dir_a.join("host.key"), gate_a.clone(), &Relays::Tailscale).await.unwrap();
            let listen_b =
                listen(&dir_b.join("host.key"), gate_b.clone(), &Relays::Own(relay_url.clone())).await.unwrap();
            let linked_a = listen_a.linked();
            let linked_b = listen_b.linked();
            let _ = linked_b.reach().await;

            gate_a.allow(DeviceId(linked_b.host.0.clone()));
            gate_b.allow(DeviceId(linked_a.host.0.clone()));

            // Advertise ONLY the relay URL for Host B (no direct IP addrs), forcing Host A (`Relays::Tailscale`)
            // to dial via a cached client endpoint configured for Host B's `Relays::Own`.
            let relay_only_reach = vec![relay_url.clone()];
            let (r1, r2, r3) = tokio::join!(
                linked_a.ensure_peer_link(&linked_b.host, &relay_only_reach),
                linked_a.ensure_peer_link(&linked_b.host, &relay_only_reach),
                linked_a.ensure_peer_link(&linked_b.host, &relay_only_reach),
            );
            assert!(r1 && r2 && r3, "cross-mode ensure_peer_link must succeed");
            assert_eq!(
                linked_a.active_connections(),
                1,
                "concurrent ensure_peer_link calls must deduplicate to a single registered connection"
            );
            assert_eq!(linked_b.active_connections(), 1);

            // Disconnecting Host B on Host A must immediately tear down the outbound peer connection.
            let dev_b = DeviceId(linked_b.host.0.clone());
            gate_a.revoke(&dev_b);
            linked_a.disconnect(&dev_b);

            let mut cleared = false;
            for _ in 0..40 {
                if linked_a.active_connections() == 0 && linked_b.active_connections() == 0 {
                    cleared = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(cleared, "disconnect must close outbound peer connections on both hosts");

            listen_a.close().await;
            listen_b.close().await;
            let _ = server.shutdown().await;
        });

        let _ = std::fs::remove_dir_all(&dir);
    }
}
