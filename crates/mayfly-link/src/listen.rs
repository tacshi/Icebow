//! A host's side of the link: devices dial it, each by its own key. The host says who it takes
//! and what it then does with them ([`Gate`]); everything about the carrier stays in here.

use std::{future::Future, net::Ipv4Addr, path::Path, pin::Pin, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use iroh::{
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use mayfly_proto::{DeviceId, HostId};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};

use crate::carrier::{self, ALPN, Open, Relays};

/// What a device says, and what it is told.
pub type Hears = Box<dyn AsyncRead + Unpin + Send>;
pub type Says = Box<dyn AsyncWrite + Unpin + Send>;

/// What a host decides about the devices that dial it.
pub trait Gate: Send + Sync + 'static {
    /// Whether `device` may speak to this host: one it trusts, or one that brings the secret
    /// of a pairing code still good, which makes it trusted from now on by the `name` it gave.
    fn admit(&self, device: &DeviceId, name: &str, secret: Option<&str>) -> bool;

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

/// A host answering on the link, for as long as this is kept.
pub struct Listening {
    /// Who the host is on the link.
    pub host: HostId,
    endpoint: iroh::Endpoint,
    router: Router,
    /// The relays it is to be reached through as well as directly.
    relays: Relays,
}

impl Listening {
    /// Stops answering, and tells the devices connected that the host is going, so that they
    /// know at once and not when they next miss it.
    pub async fn close(self) {
        let _ = self.router.shutdown().await;
    }

    /// Where a device can reach the host, which is what a pairing code says: this machine,
    /// its address on its network, and its relay. A host is connected to its relay a few
    /// seconds after it starts. Asked before then it waits for that, since a code without the
    /// relay is no use to a device on another network.
    pub fn reach(&self) -> impl Fn() -> Reached + Send + Sync + 'static {
        let (endpoint, relays) = (self.endpoint.clone(), self.relays.clone());
        move || {
            let (endpoint, relays) = (endpoint.clone(), relays.clone());
            Box::pin(async move {
                if relays != Relays::Off {
                    let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
                }
                carrier::reach(&endpoint, &relays)
            })
        }
    }
}

/// What answers a device that dials.
#[derive(Clone)]
struct Door {
    gate: Arc<dyn Gate>,
}

impl std::fmt::Debug for Door {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("a host's door on the link")
    }
}

impl ProtocolHandler for Door {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let device = DeviceId(carrier::name_of(connection.remote_id()));
        // One stream per thing: the control stream, and one for each connection to a result.
        while let Ok((send, recv)) = connection.accept_bi().await {
            let (gate, device) = (self.gate.clone(), device.clone());
            tokio::spawn(async move {
                // A device that goes away mid-stream is ordinary; there is nobody left to tell.
                let _ = stream(gate, device, send, recv).await;
            });
        }
        Ok(())
    }
}

async fn stream(gate: Arc<dyn Gate>, device: DeviceId, mut send: SendStream, mut recv: RecvStream) -> Result<()> {
    match carrier::recv_open(&mut recv).await? {
        Open::Control { name, secret } => {
            // One byte says whether this device is taken, before anything else is said.
            if !gate.admit(&device, &name, secret.as_deref()) {
                send.write_all(&[0]).await?;
                send.finish()?;
                bail!("a device this host does not trust");
            }
            send.write_all(&[1]).await?;
            gate.speak(device, Box::new(recv), Box::new(send)).await;
            Ok(())
        }
        Open::Tcp { port } => {
            if !gate.opens(&device, port) {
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
    let router = Router::builder(endpoint.clone()).accept(ALPN, Door { gate }).spawn();
    Ok(Listening { host, endpoint, router, relays: relays.clone() })
}

#[cfg(test)]
mod tests {
    //! The link through a relay and nothing else: through a relay of one's own, started here,
    //! in every run; and through iroh's public relays only when asked, since that talks to
    //! their servers, which learn this machine's address and two keys made for the test.
    //!
    //!     cargo test -p mayfly-link -- --ignored --nocapture
    use std::time::Instant;

    use iroh::endpoint::presets;
    use tokio::io::AsyncReadExt;

    use super::*;

    /// A host that takes every device and says back what it hears.
    struct Echo;

    impl Gate for Echo {
        fn admit(&self, _device: &DeviceId, _name: &str, _secret: Option<&str>) -> bool {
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
            let reach = listening.reach()().await;
            let relay = reach.into_iter().find(|place| place.starts_with("http")).expect("the host reached no relay");
            eprintln!("the host reached its relay after {:?}", started.elapsed());
            let device = far_device(&relay).await;
            let host = carrier::address(&listening.host, std::slice::from_ref(&relay)).unwrap();
            let dialed = Instant::now();
            let connection =
                tokio::time::timeout(Duration::from_secs(30), device.connect(host, ALPN)).await.unwrap().unwrap();
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            let open = Open::Control { name: "A device far away".into(), secret: None };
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
    fn own_relay(name: &str) -> mayfly_relay::Running {
        let plain = mayfly_relay::Listens::Plain(([127, 0, 0, 1], 0).into());
        mayfly_relay::start(mayfly_relay::Relay { home: folder(name), listens: plain }).unwrap()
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
            assert!(listening.reach()().await.iter().any(|place| place.starts_with("http")));
            // The same relay named without its token, and with another: the host is there,
            // and neither device is let onto the relay to find it.
            for stranger in [format!("http://{place}"), format!("http://{}@{place}", token.replace('a', "b") + "0")] {
                let device = far_device(&stranger).await;
                let host = carrier::address(&listening.host, std::slice::from_ref(&stranger)).unwrap();
                let reached = tokio::time::timeout(Duration::from_secs(2), device.connect(host, ALPN)).await;
                assert!(!matches!(reached, Ok(Ok(_))), "a device without the token reached the host");
                device.close().await;
            }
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
