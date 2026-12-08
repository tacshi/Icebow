use std::{
    collections::HashMap,
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use alton_proto::{DeviceId, HostId};
use anyhow::{Context, Result, bail};
use iroh::{
    Watcher,
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};

use crate::{
    Code, Ticket,
    carrier::{self, ALPN, Open, Relays},
    pairing::Offers,
};

pub type Hears = Box<dyn AsyncRead + Unpin + Send>;
pub type Says = Box<dyn AsyncWrite + Unpin + Send>;

pub trait Gate: Send + Sync + 'static {
    fn trusts(&self, device: &DeviceId) -> bool;

    fn trust(&self, device: &DeviceId, name: &str) -> bool;

    fn speak(&self, device: DeviceId, hears: Hears, says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>>;

    fn opens(&self, device: &DeviceId, port: u16) -> bool;
}

pub type Reached = Pin<Box<dyn Future<Output = Vec<String>> + Send>>;

const RELAY_WAIT: Duration = Duration::from_secs(6);
const NETWORK_HEALTH_INTERVAL: Duration = Duration::from_secs(15);
const OPEN_WAIT: Duration = Duration::from_secs(10);
const UNTRUSTED_IDLE: Duration = Duration::from_secs(30);
const LOCAL_CONNECT_WAIT: Duration = Duration::from_secs(5);
const PROBE_CONNECT_WAIT: Duration = Duration::from_secs(3);
const LOOPBACK_IPV4_HEAD_START: Duration = Duration::from_millis(50);
const UNTRUSTED_CONNECTIONS: usize = 32;
const UNTRUSTED_STREAMS: usize = 4;
const TRUSTED_STREAMS: usize = 128;

#[derive(Clone)]
pub struct Linked {
    pub host: HostId,
    endpoint: iroh::Endpoint,
    relays: Relays,
    magic_dns: Arc<Mutex<Option<String>>>,
    reach_tx: tokio::sync::watch::Sender<Vec<String>>,
    offers: Arc<Offers>,
    connections: Arc<Mutex<HashMap<usize, Connection>>>,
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

    /// Whether the underlying iroh endpoint currently has an active connection to at least one relay.
    pub fn has_connected_relay(&self) -> bool {
        self.endpoint.addr().relay_urls().next().is_some()
    }

    /// Number of currently connected trusted remote devices on this link.
    pub fn active_connections(&self) -> usize {
        self.connections.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn disconnect(&self, device: &DeviceId) {
        let connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        for connection in connections.values() {
            if carrier::name_of(connection.remote_id()) == device.0 {
                connection.close(0u32.into(), b"device removed");
            }
        }
    }

    /// Updates the host's detected Tailscale MagicDNS name and pushes a fresh reach list to any
    /// subscribers if the advertised addresses changed.
    pub fn set_magic_dns(&self, dns: Option<String>) {
        let mut slot = self.magic_dns.lock().unwrap_or_else(|e| e.into_inner());
        if *slot == dns {
            return;
        }
        *slot = dns.clone();
        drop(slot);
        let next = carrier::reach(&self.endpoint, &self.relays, dns.as_deref());
        self.reach_tx.send_if_modified(|current| {
            if *current != next {
                *current = next;
                true
            } else {
                false
            }
        });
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
        let (endpoint, relays, magic_dns, reach_tx) =
            (self.endpoint.clone(), self.relays.clone(), self.magic_dns.clone(), self.reach_tx.clone());
        Box::pin(async move {
            if matches!(relays, Relays::Public | Relays::Own(_)) {
                let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
            }
            let dns = magic_dns.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let next = carrier::reach(&endpoint, &relays, dns.as_deref());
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
        let reach = carrier::invite_reach(&self.reach().await);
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
}

impl Listening {
    pub fn linked(&self) -> Linked {
        self.linked.clone()
    }

    pub async fn close(self) {
        let _ = self.presence_stop.send(true);
        self.linked.offers.end();
        let _ = self.router.shutdown().await;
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
        let device = DeviceId(carrier::name_of(connection.remote_id()));
        let mut trusted = self.gate.trusts(&device);
        let mut _untrusted_permit = if trusted {
            None
        } else {
            let Ok(permit) = self.untrusted.clone().try_acquire_owned() else {
                connection.close(0u32.into(), b"busy");
                return Ok(());
            };
            Some(permit)
        };
        let id = connection.stable_id();
        if trusted {
            self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).insert(id, connection.clone());
            if !self.gate.trusts(&device) {
                self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                connection.close(0u32.into(), b"device removed");
                return Ok(());
            }
        }
        let cap = if trusted { TRUSTED_STREAMS } else { UNTRUSTED_STREAMS };
        let mut limit = Arc::new(tokio::sync::Semaphore::new(cap));
        loop {
            if !trusted && self.gate.trusts(&device) {
                self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).insert(id, connection.clone());
                if !self.gate.trusts(&device) {
                    self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    connection.close(0u32.into(), b"device removed");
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
                        connection.close(0u32.into(), b"idle");
                        None
                    }
                }
            };
            let Some((send, recv)) = accepted else { break };
            let Ok(permit) = limit.clone().try_acquire_owned() else {
                connection.close(0u32.into(), b"too many streams");
                break;
            };
            let (door, device, connection) = (self.clone(), device.clone(), connection.clone());
            tokio::spawn(async move {
                let _permit = permit;
                let _ = door.stream(&connection, device, send, recv).await;
            });
        }
        if trusted {
            self.linked.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        }
        Ok(())
    }
}

impl Door {
    async fn stream(
        &self,
        connection: &Connection,
        device: DeviceId,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let open = match tokio::time::timeout(OPEN_WAIT, carrier::recv_open(&mut recv)).await {
            Ok(Ok(open)) => open,
            Ok(Err(why)) => {
                if !self.gate.trusts(&device) {
                    connection.close(0u32.into(), b"bad header");
                }
                return Err(why);
            }
            Err(_) => {
                if !self.gate.trusts(&device) {
                    connection.close(0u32.into(), b"timed out");
                }
                bail!("a stream did not say what it wants in time");
            }
        };
        match open {
            Open::Control {} => {
                if !self.gate.trusts(&device) {
                    send.write_all(&[0]).await?;
                    send.finish()?;
                    bail!("a device this host does not trust");
                }
                send.write_all(&[1]).await?;
                self.gate.speak(device, Box::new(recv), Box::new(send)).await;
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
                        connection.close(0u32.into(), b"untrusted");
                    }
                    bail!("that port is not open to this device");
                }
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
                        connection.close(0u32.into(), b"untrusted");
                    }
                    let _ = send.write_all(&[carrier::PROBE_DENIED]).await;
                    let _ = send.finish();
                    return Ok(());
                }
                let status = match tokio::time::timeout(PROBE_CONNECT_WAIT, connect_loopback(port)).await {
                    Ok(Ok(_stream)) => carrier::PROBE_OPEN,
                    _ => carrier::PROBE_CLOSED,
                };
                let _ = send.write_all(&[status]).await;
                let _ = send.finish();
                Ok(())
            }
        }
    }
}

/// Connects to a local server listening on `port`, preferring IPv4 loopback (`127.0.0.1`) and
/// falling back to IPv6 loopback (`::1`) after a brief head start (or immediately if IPv4 refuses).
pub(crate) async fn connect_loopback(port: u16) -> std::io::Result<TcpStream> {
    let v4 = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
    tokio::pin!(v4);
    match tokio::time::timeout(LOOPBACK_IPV4_HEAD_START, &mut v4).await {
        Ok(Ok(stream)) => return Ok(stream),
        Ok(Err(v4_err)) => return TcpStream::connect((Ipv6Addr::LOCALHOST, port)).await.map_err(|_| v4_err),
        Err(_) => {}
    }
    let v6 = TcpStream::connect((Ipv6Addr::LOCALHOST, port));
    tokio::pin!(v6);
    tokio::select! {
        res = &mut v4 => match res {
            Ok(stream) => Ok(stream),
            Err(v4_err) => v6.await.map_err(|_| v4_err),
        },
        res = &mut v6 => match res {
            Ok(stream) => Ok(stream),
            Err(_) => v4.await,
        },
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

pub async fn listen(key: &Path, gate: Arc<dyn Gate>, relays: &Relays) -> Result<Listening> {
    listen_with_health_interval(key, gate, relays, NETWORK_HEALTH_INTERVAL).await
}

async fn listen_with_health_interval(
    key: &Path,
    gate: Arc<dyn Gate>,
    relays: &Relays,
    health_interval: Duration,
) -> Result<Listening> {
    let kept = key.with_extension("port");
    let before = std::fs::read_to_string(&kept).ok().and_then(|port| port.trim().parse::<u16>().ok());
    let secret = carrier::identity(key)?;
    let endpoint = match before {
        Some(port) => match carrier::endpoint(secret.clone(), true, relays, Some(port)).await {
            Ok(endpoint) => endpoint,
            Err(_) => carrier::endpoint(secret, true, relays, None).await?,
        },
        None => carrier::endpoint(secret, true, relays, None).await?,
    };
    if let Some(port) = carrier::port_of(&endpoint) {
        let _ = std::fs::write(&kept, port.to_string());
    }
    let host = HostId(carrier::name_of(endpoint.id()));
    let magic_dns = Arc::new(Mutex::new(None));
    let initial_reach = carrier::reach(&endpoint, relays, None);
    let (reach_tx, _) = tokio::sync::watch::channel(initial_reach);
    let linked = Linked {
        host,
        endpoint: endpoint.clone(),
        relays: relays.clone(),
        magic_dns: magic_dns.clone(),
        reach_tx: reach_tx.clone(),
        offers: Arc::default(),
        connections: Arc::default(),
    };
    let watch_endpoint = endpoint.clone();
    let watch_relays = relays.clone();
    let host_for_presence = linked.host.clone();
    let (presence_stop, mut presence_rx) = tokio::sync::watch::channel(false);
    let (near_tx, mut near_rx) = tokio::sync::watch::channel(carrier::near(&endpoint));
    tokio::spawn(async move {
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
    tokio::spawn(async move {
        let mut addr_watch = watch_endpoint.watch_addr();
        let mut last_fingerprint =
            interface_fingerprint(&carrier::near(&watch_endpoint), &carrier::tailnet(&watch_endpoint));
        let mut health_tick = tokio::time::interval_at(tokio::time::Instant::now() + health_interval, health_interval);
        health_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let refresh_advertised = |ep: &iroh::Endpoint,
                                  relays: &Relays,
                                  magic_dns: &Mutex<Option<String>>,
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
            let dns = magic_dns.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let next = carrier::reach(ep, relays, dns.as_deref());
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
                    refresh_advertised(&watch_endpoint, &watch_relays, &magic_dns, &near_tx, &reach_tx);
                }
                _ = health_tick.tick() => {
                    let next_fingerprint =
                        interface_fingerprint(&carrier::near(&watch_endpoint), &carrier::tailnet(&watch_endpoint));
                    let has_relay = watch_endpoint.addr().relay_urls().next().is_some();
                    if should_nudge_network_change(&watch_relays, has_relay, &last_fingerprint, &next_fingerprint) {
                        last_fingerprint = next_fingerprint;
                        watch_endpoint.network_change().await;
                        refresh_advertised(&watch_endpoint, &watch_relays, &magic_dns, &near_tx, &reach_tx);
                    }
                }
            }
        }
    });
    let door =
        Door { gate, linked: linked.clone(), untrusted: Arc::new(tokio::sync::Semaphore::new(UNTRUSTED_CONNECTIONS)) };
    let router = Router::builder(endpoint).accept(ALPN, door).spawn();
    Ok(Listening { linked, router, presence_stop })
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
        let dir = std::env::temp_dir().join(format!("alton-listen-recover-{}", std::process::id()));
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
}
