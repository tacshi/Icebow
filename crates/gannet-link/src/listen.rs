use std::{
    collections::HashMap,
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use gannet_proto::{DeviceId, HostId};
use iroh::{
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
const OPEN_WAIT: Duration = Duration::from_secs(10);
const UNTRUSTED_IDLE: Duration = Duration::from_secs(30);
const LOCAL_CONNECT_WAIT: Duration = Duration::from_secs(5);
const LOOPBACK_IPV4_HEAD_START: Duration = Duration::from_millis(50);
const UNTRUSTED_CONNECTIONS: usize = 32;
const UNTRUSTED_STREAMS: usize = 4;
const TRUSTED_STREAMS: usize = 128;

#[derive(Clone)]
pub struct Linked {
    pub host: HostId,
    endpoint: iroh::Endpoint,
    relays: Relays,
    offers: Arc<Offers>,
    connections: Arc<Mutex<HashMap<usize, Connection>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub code: Code,
    pub long: Ticket,
}

impl Linked {
    pub fn disconnect(&self, device: &DeviceId) {
        let connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        for connection in connections.values() {
            if carrier::name_of(connection.remote_id()) == device.0 {
                connection.close(0u32.into(), b"device removed");
            }
        }
    }

    pub fn reach(&self) -> Reached {
        let (endpoint, relays) = (self.endpoint.clone(), self.relays.clone());
        Box::pin(async move {
            if relays != Relays::Off {
                let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
            }
            carrier::reach(&endpoint, &relays)
        })
    }

    pub async fn whereabouts(&self) -> Option<Vec<String>> {
        let reach = self.reach().await;
        (self.relays == Relays::Off || carrier::relays_of(&reach) != Relays::Off).then_some(reach)
    }

    pub async fn invite(&self) -> Invitation {
        let reach = self.reach().await;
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
}

impl Listening {
    pub fn linked(&self) -> Linked {
        self.linked.clone()
    }

    pub async fn close(self) {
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
        let trusted = self.gate.trusts(&device);
        let _untrusted_permit = if trusted {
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
        }
        let cap = if trusted { TRUSTED_STREAMS } else { UNTRUSTED_STREAMS };
        let limit = Arc::new(tokio::sync::Semaphore::new(cap));
        loop {
            let accepted = if trusted || self.gate.trusts(&device) {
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
        }
    }
}

/// Connects to a local server listening on `port`, preferring IPv4 loopback (`127.0.0.1`) and
/// falling back to IPv6 loopback (`::1`) after a brief head start (or immediately if IPv4 refuses).
async fn connect_loopback(port: u16) -> std::io::Result<TcpStream> {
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

pub async fn listen(key: &Path, gate: Arc<dyn Gate>, relays: &Relays) -> Result<Listening> {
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
    let linked = Linked {
        host,
        endpoint: endpoint.clone(),
        relays: relays.clone(),
        offers: Arc::default(),
        connections: Arc::default(),
    };
    let door =
        Door { gate, linked: linked.clone(), untrusted: Arc::new(tokio::sync::Semaphore::new(UNTRUSTED_CONNECTIONS)) };
    let router = Router::builder(endpoint).accept(ALPN, door).spawn();
    Ok(Listening { linked, router })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use iroh::{SecretKey, endpoint::presets};
    use tokio::io::AsyncReadExt;

    use super::*;

    struct Echo;

    impl Gate for Echo {
        fn trusts(&self, _device: &DeviceId) -> bool {
            true
        }

        fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
            true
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

        fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
            false
        }
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    async fn far_device(place: &str) -> iroh::Endpoint {
        let through = Relays::Own(place.to_owned()).mode();
        iroh::Endpoint::builder(presets::Minimal).relay_mode(through).clear_ip_transports().bind().await.unwrap()
    }

    fn crossing(name: &str, relays: &Relays) {
        let folder = folder(name);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let listening = listen(&folder.join("host.key"), Arc::new(Echo), relays).await.unwrap();
            let started = Instant::now();
            let reach = listening.linked().reach().await;
            let relay = reach.into_iter().find(|place| place.starts_with("http")).expect("the host reached no relay");
            eprintln!("the host reached its relay after {:?}", started.elapsed());
            let device = far_device(&relay).await;
            let host = carrier::address(&listening.linked().host, std::slice::from_ref(&relay)).unwrap();
            let dialed = Instant::now();
            let connection =
                tokio::time::timeout(Duration::from_secs(30), device.connect(host, ALPN)).await.unwrap().unwrap();
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            let open = Open::Control {};
            carrier::send_open(&mut send, &open).await.unwrap();
            assert_eq!(recv.read_u8().await.unwrap(), 1);
            eprintln!("the device was taken {:?} after it dialed", dialed.elapsed());
            let said: Vec<u8> = (0..256 * 1024).map(|at| (at % 251) as u8).collect();
            let carried = Instant::now();
            let (heard, ()) = tokio::join!(
                async {
                    let mut heard = vec![0; said.len()];
                    recv.read_exact(&mut heard).await.unwrap();
                    heard
                },
                async { send.write_all(&said).await.unwrap() },
            );
            assert!(heard == said, "what came back is not what was sent");
            eprintln!("256 KB went there and back in {:?}", carried.elapsed());
            connection.close(0u32.into(), b"done");
            device.close().await;
            listening.close().await;
        });
        let _ = std::fs::remove_dir_all(&folder);
    }

    fn own_relay(name: &str) -> gannet_relay::Running {
        let plain = gannet_relay::Listens::Plain(([127, 0, 0, 1], 0).into());
        gannet_relay::start(gannet_relay::Relay { home: folder(name), listens: plain }).unwrap()
    }

    #[test]
    fn bytes_cross_a_relay_of_ones_own_when_there_is_no_other_way() {
        let relay = own_relay("own-relay");
        assert!(relay.address().starts_with("http://") && relay.address().contains('@'));
        crossing("own-relayed", &Relays::Own(relay.address().to_owned()));
    }

    #[test]
    fn a_relay_of_ones_own_serves_nobody_without_its_token() {
        let relay = own_relay("own-relay-shut");
        let (token, place) = relay.address().trim_start_matches("http://").split_once('@').unwrap();
        let folder = folder("own-relay-refused");
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let relays = Relays::Own(relay.address().to_owned());
            let listening = listen(&folder.join("host.key"), Arc::new(Echo), &relays).await.unwrap();
            assert!(listening.linked().reach().await.iter().any(|place| place.starts_with("http")));
            for stranger in [format!("http://{place}"), format!("http://{}@{place}", token.replace('a', "b") + "0")] {
                let device = far_device(&stranger).await;
                let host = carrier::address(&listening.linked().host, std::slice::from_ref(&stranger)).unwrap();
                let reached = tokio::time::timeout(Duration::from_secs(2), device.connect(host, ALPN)).await;
                assert!(!matches!(reached, Ok(Ok(_))), "a device without the token reached the host");
                device.close().await;
            }
            listening.close().await;
        });
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_host_tells_a_device_where_it_is_only_once_that_is_all_of_it() {
        let (unrelayed, unanswered) = (folder("whereabouts"), folder("whereabouts-unanswered"));
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let listening = listen(&unrelayed.join("host.key"), Arc::new(Echo), &Relays::Off).await.unwrap();
            let told = listening.linked().whereabouts().await;
            assert_eq!(told, Some(listening.linked().reach().await));
            listening.close().await;
            let silent = Relays::Own("http://127.0.0.1:9".to_owned());
            let listening = listen(&unanswered.join("host.key"), Arc::new(Echo), &silent).await.unwrap();
            assert_eq!(listening.linked().whereabouts().await, None);
            listening.close().await;
        });
        let _ = std::fs::remove_dir_all(&unrelayed);
        let _ = std::fs::remove_dir_all(&unanswered);
    }

    #[test]
    fn a_host_on_a_tailnet_is_reached_there_with_no_relay() {
        let folder = folder("tailnet");
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let listening = listen(&folder.join("host.key"), Arc::new(Echo), &Relays::Off).await.unwrap();
            let linked = listening.linked();
            let reach = linked.reach().await;
            let tailnet: Vec<String> = carrier::tailnet(&linked.endpoint).iter().map(ToString::to_string).collect();
            assert_eq!(linked.tailnet().len(), tailnet.len());
            assert!(tailnet.iter().all(|at| reach.contains(at)), "{tailnet:?} is not all in {reach:?}");
            let Some(at) = tailnet.first() else {
                eprintln!("this machine is on no tailnet: nothing more to try");
                listening.close().await;
                return;
            };
            let device = carrier::endpoint(SecretKey::generate(), false, &Relays::Off, None).await.unwrap();
            let host = carrier::address(&linked.host, std::slice::from_ref(at)).unwrap();
            let connection =
                tokio::time::timeout(Duration::from_secs(10), device.connect(host, ALPN)).await.unwrap().unwrap();
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            carrier::send_open(&mut send, &Open::Control {}).await.unwrap();
            assert_eq!(recv.read_u8().await.unwrap(), 1);
            let paths = connection.paths();
            let by_tailnet: Vec<bool> = paths
                .iter()
                .map(|path| matches!(path.remote_addr(), iroh::TransportAddr::Ip(by) if by.to_string() == *at))
                .collect();
            assert!(!by_tailnet.is_empty() && !by_tailnet.contains(&false), "reached by a way other than {at}");
            connection.close(0u32.into(), b"done");
            device.close().await;
            listening.close().await;
        });
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    #[ignore = "talks to iroh's public relays: pass --ignored"]
    fn bytes_cross_a_relay_when_there_is_no_other_way() {
        crossing("relayed", &Relays::Public);
    }

    #[test]
    fn open_tcp_reaches_ipv4_and_ipv6_only_loopback_servers() {
        struct OpenAll;
        impl Gate for OpenAll {
            fn trusts(&self, _device: &DeviceId) -> bool {
                true
            }
            fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
                true
            }
            fn speak(
                &self,
                _device: DeviceId,
                _hears: Hears,
                _says: Says,
            ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                Box::pin(async {})
            }
            fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
                true
            }
        }

        let folder = folder("open-tcp-loopback");
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let v4_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let v4_port = v4_listener.local_addr().unwrap().port();
            let v4_task = tokio::spawn(async move {
                let (mut sock, _) = v4_listener.accept().await.unwrap();
                let mut buf = [0u8; 4];
                sock.read_exact(&mut buf).await.unwrap();
                tokio::io::AsyncWriteExt::write_all(&mut sock, b"v4ok").await.unwrap();
            });

            let v6_listener = tokio::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.ok();
            let v6_port = v6_listener.as_ref().map(|l| l.local_addr().unwrap().port());
            let v6_task = v6_listener.map(|listener| {
                tokio::spawn(async move {
                    let (mut sock, _) = listener.accept().await.unwrap();
                    let mut buf = [0u8; 4];
                    sock.read_exact(&mut buf).await.unwrap();
                    tokio::io::AsyncWriteExt::write_all(&mut sock, b"v6ok").await.unwrap();
                })
            });

            let listening = listen(&folder.join("host.key"), Arc::new(OpenAll), &Relays::Off).await.unwrap();
            let reach = listening.linked().reach().await;
            let device = carrier::endpoint(SecretKey::generate(), false, &Relays::Off, None).await.unwrap();
            let host = carrier::address(&listening.linked().host, &reach).unwrap();
            let connection =
                tokio::time::timeout(Duration::from_secs(5), device.connect(host, ALPN)).await.unwrap().unwrap();

            // IPv4 loopback
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            carrier::send_open(&mut send, &Open::Tcp { port: v4_port }).await.unwrap();
            send.write_all(b"ping").await.unwrap();
            let mut reply = [0u8; 4];
            recv.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply, b"v4ok");
            v4_task.await.unwrap();

            // IPv6-only loopback (when IPv6 loopback is available on the test machine)
            if let (Some(port), Some(task)) = (v6_port, v6_task) {
                let (mut send, mut recv) = connection.open_bi().await.unwrap();
                carrier::send_open(&mut send, &Open::Tcp { port }).await.unwrap();
                send.write_all(b"ping").await.unwrap();
                let mut reply = [0u8; 4];
                recv.read_exact(&mut reply).await.unwrap();
                assert_eq!(&reply, b"v6ok");
                task.await.unwrap();
            }

            connection.close(0u32.into(), b"done");
            device.close().await;
            listening.close().await;
        });
        let _ = std::fs::remove_dir_all(&folder);
    }
}
