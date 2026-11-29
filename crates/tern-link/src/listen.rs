//! A host's side of the link: devices dial it, each by its own key. The host says who it takes
//! and what it then does with them ([`Gate`]); it offers a new device a pairing when its own
//! screen asks ([`Linked::invite`]); everything about the carrier stays in here.

use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use iroh::{
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use tern_proto::{DeviceId, HostId};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};

use crate::{
    Code, Ticket,
    carrier::{self, ALPN, Open, Relays},
    pairing::Offers,
};

/// What a device says, and what it is told.
pub type Hears = Box<dyn AsyncRead + Unpin + Send>;
pub type Says = Box<dyn AsyncWrite + Unpin + Send>;

/// What a host decides about the devices that dial it.
pub trait Gate: Send + Sync + 'static {
    /// Whether `device` is one this host trusts, and so may speak to it.
    fn trusts(&self, device: &DeviceId) -> bool;

    /// `device` proved it was given the pairing this host offered: it is trusted from now on,
    /// by the `name` it gave. False if it could not be.
    fn trust(&self, device: &DeviceId, name: &str) -> bool;

    /// Speaks the control stream with a device that was admitted, until it goes.
    fn speak(&self, device: DeviceId, hears: Hears, says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>>;

    /// Whether `device` may reach `port` on the host's loopback: only a result's port.
    fn opens(&self, device: &DeviceId, port: u16) -> bool;
}

/// Where a host can be reached, once it can say.
pub type Reached = Pin<Box<dyn Future<Output = Vec<String>> + Send>>;

/// How long a host that uses relays waits to be connected to one before it says where it can
/// be reached. A relay answers in a few seconds; a host with no way out waits this long once,
/// and still has its own addresses to give.
const RELAY_WAIT: Duration = Duration::from_secs(6);

/// The host as its own screen asks things of the link: who it is, where it can be reached,
/// and a pairing for a new device. It is cheap to clone.
#[derive(Clone)]
pub struct Linked {
    /// Who the host is on the link.
    pub host: HostId,
    endpoint: iroh::Endpoint,
    /// The relays it is to be reached through as well as directly.
    relays: Relays,
    offers: Arc<Offers>,
}

/// A pairing a host offers: the digits to show, for a device on its own network, and the long
/// code, for a computer anywhere. Using either ends both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub code: Code,
    pub long: Ticket,
}

impl Linked {
    /// Where a device can reach the host from anywhere: this machine, its address on its
    /// network, its addresses on a tailnet it is on, and its relay. A host is connected to its
    /// relay a few seconds after it starts. Asked before then it waits for that, since a device
    /// that is to reach it from another network needs the relay.
    pub fn reach(&self) -> Reached {
        let (endpoint, relays) = (self.endpoint.clone(), self.relays.clone());
        Box::pin(async move {
            if relays != Relays::Off {
                let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
            }
            carrier::reach(&endpoint, &relays)
        })
    }

    /// Where the host can be reached from anywhere, as [`Linked::reach`] says, for a device
    /// that is connected to keep for the next time it dials: once that is all of it. None if
    /// the host uses relays and reached none in time, since a device told that would no longer
    /// look for it through one.
    pub async fn whereabouts(&self) -> Option<Vec<String>> {
        let reach = self.reach().await;
        (self.relays == Relays::Off || carrier::relays_of(&reach) != Relays::Off).then_some(reach)
    }

    /// Offers a new device a pairing, in place of any offered before, for five minutes: the
    /// digits are announced on this host's network while they are good. Call it inside the
    /// host's runtime.
    pub async fn invite(&self) -> Invitation {
        let reach = self.reach().await;
        let (code, secret) = self.offers.make(&self.host, &carrier::near(&self.endpoint));
        Invitation { code, long: Ticket { host: self.host.clone(), reach, secret } }
    }

    /// The host's addresses on a tailnet its machine is on, where a device on the same tailnet
    /// reaches it from any network with no relay: none if it is on none.
    pub fn tailnet(&self) -> Vec<IpAddr> {
        carrier::tailnet(&self.endpoint).iter().map(SocketAddr::ip).collect()
    }
}

/// A host answering on the link, for as long as this is kept.
pub struct Listening {
    linked: Linked,
    router: Router,
}

impl Listening {
    /// The host as its own screen asks things of the link.
    pub fn linked(&self) -> Linked {
        self.linked.clone()
    }

    /// Stops answering, and tells the devices connected that the host is going, so that they
    /// know at once and not when they next miss it. A pairing it offered is taken back.
    pub async fn close(self) {
        self.linked.offers.end();
        let _ = self.router.shutdown().await;
    }
}

/// What answers a device that dials.
#[derive(Clone)]
struct Door {
    gate: Arc<dyn Gate>,
    linked: Linked,
}

impl std::fmt::Debug for Door {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("a host's door on the link")
    }
}

impl ProtocolHandler for Door {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let device = DeviceId(carrier::name_of(connection.remote_id()));
        // One stream per thing: the control stream, one for each connection to a result, and
        // for a new device the one it pairs on.
        while let Ok((send, recv)) = connection.accept_bi().await {
            let (door, device, connection) = (self.clone(), device.clone(), connection.clone());
            tokio::spawn(async move {
                // A device that goes away mid-stream is ordinary; there is nobody left to tell.
                let _ = door.stream(&connection, device, send, recv).await;
            });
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
        match carrier::recv_open(&mut recv).await? {
            Open::Control {} => {
                // One byte says whether this device is taken, before anything else is said.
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
                // A device that proved it is trusted, and told where the host is.
                let admit = async || {
                    if self.gate.trust(&device, &name) { Some(self.linked.reach().await) } else { None }
                };
                let sides = (&self.linked.host, &device);
                self.linked.offers.answer(sides, far, connection, (send, recv), admit).await
            }
            Open::Tcp { port } => {
                if !self.gate.opens(&device, port) {
                    bail!("that port is not open to this device");
                }
                let mut result =
                    TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.context("nothing answers on that port")?;
                let mut device = tokio::io::join(recv, send);
                tokio::io::copy_bidirectional(&mut result, &mut device).await?;
                Ok(())
            }
        }
    }
}

/// Starts answering devices as the machine whose key is kept in `key` (made the first time),
/// reachable through `relays` as well as directly. The port it listens on is kept beside the
/// key and taken again the next time, so a device that paired finds the host where it left
/// it; if another program has that port by then, any port is taken and kept instead. Call it
/// inside the host's runtime. Dropping what is returned stops it.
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
    let linked = Linked { host, endpoint: endpoint.clone(), relays: relays.clone(), offers: Arc::default() };
    let router = Router::builder(endpoint).accept(ALPN, Door { gate, linked: linked.clone() }).spawn();
    Ok(Listening { linked, router })
}

#[cfg(test)]
mod tests {
    //! The link through a relay and nothing else: through a relay of one's own, started here,
    //! in every run; and through iroh's public relays only when asked, since that talks to
    //! their servers, which learn this machine's address and two keys made for the test.
    //!
    //!     cargo test -p tern-link -- --ignored --nocapture
    use std::time::Instant;

    use iroh::{SecretKey, endpoint::presets};
    use tokio::io::AsyncReadExt;

    use super::*;

    /// A host that takes every device and says back what it hears.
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

    /// A device with no way to a host but a relay: it is told none of the host's own
    /// addresses, and it has no socket of its own to reach one by. Whatever passes between
    /// them passes through the relay at `place`, as a pairing code names it.
    async fn far_device(place: &str) -> iroh::Endpoint {
        let through = Relays::Own(place.to_owned()).mode();
        iroh::Endpoint::builder(presets::Minimal).relay_mode(through).clear_ip_transports().bind().await.unwrap()
    }

    /// A host reached through `relays` alone: a device is taken, and a good deal more than a
    /// frame goes there and back as it was sent.
    fn crossing(name: &str, relays: &Relays) {
        let folder = folder(name);
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let listening = listen(&folder.join("host.key"), Arc::new(Echo), relays).await.unwrap();
            // Asked at once where it can be reached, the host waits for its relay and names it.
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

    /// A relay of one's own on this machine, serving plain HTTP on a port of its choosing.
    fn own_relay(name: &str) -> tern_relay::Running {
        let plain = tern_relay::Listens::Plain(([127, 0, 0, 1], 0).into());
        tern_relay::start(tern_relay::Relay { home: folder(name), listens: plain }).unwrap()
    }

    #[test]
    fn bytes_cross_a_relay_of_ones_own_when_there_is_no_other_way() {
        let relay = own_relay("own-relay");
        // The address the relay gives carries its token, and so does what the host tells a
        // device: both are served.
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
            // The same relay named without its token, and with another: the host is there,
            // and neither device is let onto the relay to find it.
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

    /// What a connected device is told of where the host is: all of it, or nothing. A host
    /// with no relays says where it is at once; one whose relay never answers says nothing,
    /// rather than tell a device to stop looking for it through one.
    #[test]
    fn a_host_tells_a_device_where_it_is_only_once_that_is_all_of_it() {
        let (unrelayed, unanswered) = (folder("whereabouts"), folder("whereabouts-unanswered"));
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        runtime.block_on(async {
            let listening = listen(&unrelayed.join("host.key"), Arc::new(Echo), &Relays::Off).await.unwrap();
            let told = listening.linked().whereabouts().await;
            assert_eq!(told, Some(listening.linked().reach().await));
            listening.close().await;
            // A relay of its own at a port where nothing answers.
            let silent = Relays::Own("http://127.0.0.1:9".to_owned());
            let listening = listen(&unanswered.join("host.key"), Arc::new(Echo), &silent).await.unwrap();
            assert_eq!(listening.linked().whereabouts().await, None);
            listening.close().await;
        });
        let _ = std::fs::remove_dir_all(&unrelayed);
        let _ = std::fs::remove_dir_all(&unanswered);
    }

    /// On a machine on a tailnet, a host is reached there with no relay: where it says it is
    /// carries its address on the tailnet, and a device that is given that and nothing else,
    /// and has no relay, is taken by way of it. On a machine on none, it says it is on none.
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
}
