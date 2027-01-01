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
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, watch},
};

use crate::{
    Invitation, Ticket, Transport,
    bridge::{PeerBridgeOpened, PeerBridgeReq, spawn_peer_bridge},
    carrier::{self, ALPN, Hears, Open, Says},
    conn::{ConnId, LinkConn, LinkRecv, LinkSend},
    dial::{Line, line_from_streams},
    doors::connect_loopback,
    kept, local,
    nearby::lan,
    pairing::Offers,
    proxy,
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

/// Which of the two computers made a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Made {
    Here,
    There,
}

/// The links between this host and the other computers, one of each making at most.
#[derive(Clone, Default)]
struct Peers {
    links: Arc<watch::Sender<HashMap<(HostId, Made), LinkConn>>>,
}

impl Peers {
    /// The link that what is opened to `peer` goes by.
    fn live(&self, peer: &HostId) -> Option<LinkConn> {
        let links = self.links.borrow();
        let made = |made| links.get(&(peer.clone(), made)).filter(|link| link.close_reason().is_none()).cloned();
        made(Made::There).or_else(|| made(Made::Here))
    }

    /// Keeps `link`, in place of an earlier one of the same making, which it closes.
    fn keep(&self, peer: &HostId, made: Made, link: &LinkConn) {
        let mut replaced = None;
        self.links.send_modify(|links| replaced = links.insert((peer.clone(), made), link.clone()));
        if let Some(old) = replaced.filter(|old| old.stable_id() != link.stable_id()) {
            old.close(0, b"replaced");
        }
    }

    /// Lets go of the link `id`, unless another took its place.
    fn let_go(&self, peer: &HostId, made: Made, id: ConnId) {
        let place = (peer.clone(), made);
        self.links.send_if_modified(|links| {
            links.get(&place).is_some_and(|link| link.stable_id() == id) && links.remove(&place).is_some()
        });
    }

    /// Closes the links to `peer`, or to every computer.
    fn close(&self, peer: Option<&HostId>, why: &[u8]) {
        let mut gone = Vec::new();
        self.links.send_modify(|links| {
            gone.extend(links.extract_if(|(of, _), _| peer.is_none_or(|peer| of == peer)).map(|(_, link)| link));
        });
        for link in gone {
            link.close(0, why);
        }
    }

    /// Says how what is opened to `peer` goes, now and each time that changes, also as another link
    /// takes over, until there is none. Nothing when there is none now.
    fn ways(&self, peer: &HostId) -> Option<mpsc::UnboundedReceiver<Transport>> {
        self.live(peer)?;
        let (tell, told) = mpsc::unbounded_channel();
        let (peers, peer) = (self.clone(), peer.clone());
        tokio::spawn(async move {
            let mut changes = peers.links.subscribe();
            let follow = async {
                loop {
                    changes.mark_unchanged();
                    let Some(link) = peers.live(&peer) else { return };
                    let goes = async {
                        let tell = |way| {
                            let _ = tell.send(way);
                        };
                        link.clone().watch_transport(tell).await;
                        link.closed().await;
                    };
                    tokio::select! {
                        () = goes => {}
                        _ = changes.changed() => {}
                    }
                }
            };
            tokio::select! {
                () = tell.closed() => {}
                () = follow => {}
            }
        });
        Some(told)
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
const NETWORK_HEALTH_INTERVAL: Duration = Duration::from_secs(30);
const NETWORK_NUDGE_MAX_BACKOFF: Duration = Duration::from_secs(300);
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

#[derive(Default)]
struct OsTailnetListeners {
    closed: bool,
    map: HashMap<IpAddr, (String, tokio::task::JoinHandle<()>)>,
}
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
    os_tailnet_listeners: Arc<tokio::sync::Mutex<OsTailnetListeners>>,
    tsnet_handshake_limit: Arc<tokio::sync::Semaphore>,
    reach_tx: tokio::sync::watch::Sender<Vec<String>>,
    offers: Arc<Offers>,
    connections: Arc<Mutex<HashMap<ConnId, LinkConn>>>,
    peers: Peers,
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
        self.peers.close(Some(&peer_id), b"device removed");
    }

    fn live_peer_connection(&self, peer: &HostId) -> Option<LinkConn> {
        self.peers.live(peer)
    }

    /// Has `conn`, a link to `peer`, go over the local network from when there is a way.
    fn seek_lan(&self, conn: &LinkConn, peer: &HostId, reach: &[String]) {
        let (linked, to, reach) = (self.clone(), peer.clone(), reach.to_vec());
        conn.seek_lan(peer.clone(), move || {
            // It may have told of other places since.
            let kept = linked.home.as_ref().map(|home| kept::reach_of(&local::other(home, &to)));
            let reach = kept.filter(|kept| !kept.is_empty()).unwrap_or_else(|| reach.clone());
            let linked = linked.clone();
            async move { Some((linked.peer_endpoint_for(&relays::relays_of(&reach)).await?, reach)) }
        });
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
        let began = tokio::time::Instant::now();
        let mut race: tokio::task::JoinSet<Option<LinkConn>> = tokio::task::JoinSet::new();

        // Spawn `tsnet:` dials immediately without waiting on OS MagicDNS resolution.
        if let Some(home) = &self.home {
            for (host, port) in &tsnet_targets {
                let home = home.clone();
                let secret = self.secret.clone();
                let host = host.clone();
                let port = *port;
                let reach = reach.to_vec();
                race.spawn(async move {
                    let dialing = tailscale::dial_tsnet_target(&home, &secret, target_id, &host, port);
                    let conn = tokio::time::timeout(budget, dialing).await.ok()?.ok()?;
                    lan::head_start(began, &reach).await;
                    Some(conn.into())
                });
            }
        }
        if let Some(dial_ep) = self.peer_endpoint_for(&peer_relays).await {
            for to in carrier::candidates(static_addr, reach, !tsnet_targets.is_empty()) {
                let dial_ep = dial_ep.clone();
                race.spawn(async move {
                    let to = to.await.ok()?;
                    tokio::time::timeout(budget, dial_ep.connect(to, ALPN)).await.ok()?.ok().map(LinkConn::Quic)
                });
            }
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
        if let Some(live) = self.live_peer_connection(peer) {
            self.seek_lan(&live, peer, reach);
            return true;
        }
        let _dial_guard = self.lock_peer_dial(peer).await;
        if !self.gate.trusts(&device) {
            return false;
        }
        if let Some(live) = self.live_peer_connection(peer) {
            self.seek_lan(&live, peer, reach);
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
        self.peers.keep(peer, Made::Here, &connection);
        if !self.gate.trusts(&device) {
            self.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&stable_id);
            self.peers.let_go(peer, Made::Here, stable_id);
            connection.close(0, b"device removed");
            return false;
        }
        self.seek_lan(&connection, peer, reach);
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
            linked.peers.let_go(&peer_id, Made::Here, stable_id);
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

        let mut state = self.os_tailnet_listeners.lock().await;
        if state.closed {
            return;
        }
        let map = &mut state.map;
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
                            door.accept_conn(conn.into()).await;
                        }
                    });
                }
            });
            map.insert(*ip, (entry, handle));
        }

        let mut os_entries: Vec<String> = map.values().map(|(e, _)| e.clone()).collect();
        os_entries.sort();
        drop(state);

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
        lan::look_again();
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

    /// Spends the code of the last invitation on who typed it, or tells how many tries are left.
    pub fn take_code(&self, typed: &str) -> Result<(), u8> {
        self.offers.take(typed)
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
        {
            let mut os = linked.os_tailnet_listeners.lock().await;
            os.closed = true;
            for (_, (_, task)) in os.map.drain() {
                task.abort();
            }
        }
        linked.offers.end();
        linked.peers.close(None, b"closing");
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
                self.linked.peers.keep(&peer, Made::There, connection);
                if !self.gate.trusts(&device) {
                    self.linked.peers.let_go(&peer, Made::There, stable_id);
                    connection.close(0, b"device removed");
                    return Ok(());
                }
                let _presence = PeerPresenceGuard::enter(self.gate.clone(), device);
                let mut buf = [0u8; 1];
                tokio::select! {
                    () = connection.closed() => {}
                    _ = recv.read(&mut buf) => {}
                }
                self.linked.peers.let_go(&peer, Made::There, stable_id);
                Ok(())
            }
            Open::Pair { name, far } => {
                let name: String = name.trim().chars().take(128).collect();
                let admit = async || {
                    if self.gate.trust(&device, &name) {
                        Some(relays::device_reach(&self.linked.reach().await, &device))
                    } else {
                        None
                    }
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
    let active_proxy = proxy::proxy();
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
        os_tailnet_listeners: Arc::new(tokio::sync::Mutex::new(OsTailnetListeners::default())),
        tsnet_handshake_limit: Arc::new(tokio::sync::Semaphore::new(TSNET_HANDSHAKE_SLOTS)),
        reach_tx: reach_tx.clone(),
        offers: Arc::default(),
        connections: Arc::default(),
        peers: Peers::default(),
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
                        PeerBridgeReq::Way { peer } => linked.peers.ways(&peer).map(PeerBridgeOpened::Way),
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
                    if let Some(prev) = prev {
                        prev.withdraw();
                    }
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
            let _ = tokio::task::spawn_blocking(move || prev.withdraw()).await;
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
        let mut offline_nudges: u32 = 0;
        let mut next_offline_nudge: Option<tokio::time::Instant> = None;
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
                    offline_nudges = 0;
                    next_offline_nudge = None;
                    last_fingerprint =
                        interface_fingerprint(&carrier::near(&watch_endpoint), &carrier::tailnet(&watch_endpoint));
                    refresh_advertised(&watch_endpoint, &watch_relays, &health_tailscale, &near_tx, &health_reach_tx);
                }
                relay_updated = relay_status_watch.updated() => {
                    if relay_updated.is_err() {
                        break;
                    }
                    if carrier::has_connected_relay(&watch_endpoint) {
                        offline_nudges = 0;
                        next_offline_nudge = None;
                    }
                    refresh_advertised(&watch_endpoint, &watch_relays, &health_tailscale, &near_tx, &health_reach_tx);
                }
                _ = health_tick.tick() => {
                    let next_fingerprint =
                        interface_fingerprint(&carrier::near(&watch_endpoint), &carrier::tailnet(&watch_endpoint));
                    let has_relay = carrier::has_connected_relay(&watch_endpoint);
                    if has_relay {
                        offline_nudges = 0;
                        next_offline_nudge = None;
                    }
                    let fingerprint_changed = next_fingerprint != last_fingerprint;
                    if fingerprint_changed {
                        offline_nudges = 0;
                        next_offline_nudge = None;
                    }
                    if should_nudge_network_change(&watch_relays, has_relay, &last_fingerprint, &next_fingerprint) {
                        let now = tokio::time::Instant::now();
                        if !fingerprint_changed && next_offline_nudge.is_some_and(|at| now < at) {
                            continue;
                        }
                        last_fingerprint = next_fingerprint;
                        if !has_relay {
                            let backoff = health_interval
                                .saturating_mul(1u32 << offline_nudges.min(4))
                                .min(NETWORK_NUDGE_MAX_BACKOFF);
                            offline_nudges = offline_nudges.saturating_add(1);
                            next_offline_nudge = Some(now + backoff);
                        }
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
                    door.accept_conn(conn.into()).await;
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
    use crate::bridge;

    use super::*;

    /// One that trusts every device, and opens every port to it.
    struct Open4All;

    impl Gate for Open4All {
        fn trusts(&self, _: &DeviceId) -> bool {
            true
        }

        fn trust(&self, _: &DeviceId, _: &str) -> bool {
            true
        }

        fn speak(&self, _: DeviceId, _hears: Hears, _says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(std::future::pending())
        }

        fn opens(&self, _: &DeviceId, _: u16) -> bool {
            true
        }
    }

    /// Has the tailnet address `at` lead to `to`.
    fn through_tailscale(to: &Listening, at: &str) -> tailscale::test_mock::RouteGuard {
        let front = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        front.set_nonblocking(true).unwrap();
        let route = tailscale::test_mock::register(at, 44330, front.local_addr().unwrap());
        let door = Door {
            gate: Arc::new(Open4All),
            linked: to.linked(),
            untrusted: Arc::new(tokio::sync::Semaphore::new(UNTRUSTED_CONNECTIONS)),
        };
        let front = tokio::net::TcpListener::from_std(front).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = front.accept().await {
                let conn = tailscale::wire::accept_mtls_yamux(stream, &door.linked.secret, None).await.unwrap();
                let door = door.clone();
                tokio::spawn(async move { door.accept_conn(conn.into()).await });
            }
        });
        route
    }

    #[tokio::test]
    async fn a_link_through_tailscale_goes_over_the_local_network_and_the_bridge_tells_so() {
        let base = std::env::temp_dir().join(format!("icebow-lan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let at = |name: &str| {
            let home = base.join(name);
            std::fs::create_dir_all(&home).unwrap();
            home
        };
        let (here, there) = (at("a"), at("b"));
        let a = listen(&here.join("key"), Arc::new(Open4All), &Relays::Off).await.unwrap();
        let b = listen(&there.join("key"), Arc::new(Open4All), &Relays::Off).await.unwrap();

        // Each as Tailscale leads there.
        let _routes = [(&a, "100.99.42.94"), (&b, "100.99.42.93")].map(|(to, at)| through_tailscale(to, at));
        let peer = b.linked().host.clone();
        let reach = ["tsnet:100.99.42.93:44330".to_owned(), format!("127.0.0.1:{}", b.port().unwrap())];
        assert!(a.linked().ensure_peer_link(&peer, &reach).await);
        assert!(matches!(a.linked().live_peer_connection(&peer), Some(LinkConn::Tsnet(..))));

        let peer_home = local::other(&here, &peer);
        let (tell, mut ways) = tokio::sync::mpsc::unbounded_channel();
        let (home, host) = (peer_home.clone(), peer.clone());
        tokio::spawn(async move {
            bridge::watch_bridged(&home, &host, &mut |way| tell.send(way).unwrap()).await;
        });
        let mut goes = async |by| {
            let says = async { while ways.recv().await.expect("there is a link") != by {} };
            tokio::time::timeout(Duration::from_secs(5), says).await.expect("it says so soon");
        };
        goes(Transport::Local).await;

        let serves = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = serves.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut stream, _) = serves.accept().await.unwrap();
            stream.write_all(b"tide").await.unwrap();
        });
        let (mut hears, _says) = bridge::open_bridged_tcp(&peer_home, &peer, port).await.unwrap();
        let mut heard = [0; 4];
        hears.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"tide");

        // A link that the other one made takes over, and it tells how that goes.
        let own = a.linked().host.clone();
        let made = b.linked().dial_peer_conn(&own, &["tsnet:100.99.42.94:44330".to_owned()], OPEN_WAIT).await.unwrap();
        let (mut send, mut recv) = made.open_bi().await.unwrap();
        carrier::send_open(&mut send, &Open::Reverse {}).await.unwrap();
        recv.read_exact(&mut [0]).await.unwrap();
        goes(Transport::Tailscale).await;
        made.close(0, b"bye");
        goes(Transport::Local).await;

        a.close().await;
        b.close().await;
        assert_eq!(ways.recv().await, None, "it ends with the last link");
        let _ = std::fs::remove_dir_all(&base);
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
}
