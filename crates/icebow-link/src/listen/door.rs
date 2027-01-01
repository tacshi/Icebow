//! What takes in whoever connects to this host, and answers each stream that it opens.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{DeviceId, HostId};
use iroh::{
    SecretKey,
    endpoint::Connection,
    protocol::{AcceptError, ProtocolHandler},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

use super::{
    advert::Advert,
    gate::{Gate, Present},
    peers::{Kept, Made, Peers},
};
use crate::{
    carrier::{self, Open},
    conn::{ConnId, LinkConn, LinkRecv, LinkSend},
    doors::connect_loopback,
    pairing::Offers,
    private::name_of,
    relays,
    tailscale::{AsyncByteStream, wire::accept_mtls_yamux},
};

const CLOSING: &[u8] = b"closing";
const REMOVED: &[u8] = b"device removed";
/// How long a stream has to say what it wants.
const OPEN_WAIT: Duration = Duration::from_secs(10);
const LOCAL_CONNECT_WAIT: Duration = Duration::from_secs(5);
const PROBE_CONNECT_WAIT: Duration = Duration::from_secs(3);

/// How many that it does not trust may be connected at the same time.
pub(super) const UNTRUSTED_CONNECTIONS: usize = 32;
const UNTRUSTED_IDLE: Duration = Duration::from_secs(30);
const UNTRUSTED_STREAMS: usize = 4;
const TRUSTED_STREAMS: usize = 256;
const TRUSTED_TCP_STREAMS: usize = 192;
/// How many that come through Tailscale may be saying who they are at the same time.
const HANDSHAKES: usize = UNTRUSTED_CONNECTIONS * 2;

/// Every connection there is, until the host closes.
#[derive(Clone, Default)]
struct Connections(Arc<Mutex<Admissions>>);

#[derive(Default)]
struct Admissions {
    /// The host closed. What was still shaking hands then comes too late.
    closed: bool,
    /// Each, and whether it is a trusted device's.
    live: HashMap<ConnId, (LinkConn, bool)>,
}

impl Connections {
    fn lock(&self) -> MutexGuard<'_, Admissions> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Counts `connection` for as long as what this gives is held, or closes it where the host did.
    fn admit(&self, connection: &LinkConn, trusted: bool) -> Option<Admitted> {
        let mut all = self.lock();
        if all.closed {
            connection.close(0, CLOSING);
            return None;
        }
        let id = connection.stable_id();
        all.live.insert(id, (connection.clone(), trusted));
        Some(Admitted { all: self.clone(), id })
    }
}

struct Admitted {
    all: Connections,
    id: ConnId,
}

impl Admitted {
    /// Its device is trusted from now on.
    fn trust(&self) {
        if let Some((_, trusted)) = self.all.lock().live.get_mut(&self.id) {
            *trusted = true;
        }
    }
}

impl Drop for Admitted {
    fn drop(&mut self) {
        let gone = self.all.lock().live.remove(&self.id);
        drop(gone);
    }
}

fn device_of(connection: &LinkConn) -> DeviceId {
    DeviceId(name_of(connection.remote_id()))
}

/// There is one for the whole host, whatever the ways are that lead to it.
#[derive(Clone)]
pub(super) struct Door(Arc<Inside>);

struct Inside {
    host: HostId,
    secret: SecretKey,
    gate: Arc<dyn Gate>,
    advert: Arc<Advert>,
    offers: Arc<Offers>,
    peers: Peers,
    connections: Connections,
    strangers: Arc<Semaphore>,
    handshakes: Arc<Semaphore>,
}

impl fmt::Debug for Door {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a host's door on the link")
    }
}

impl ProtocolHandler for Door {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.take_in(LinkConn::Quic(connection)).await;
        Ok(())
    }
}

impl Door {
    pub(super) fn new(
        secret: SecretKey,
        gate: Arc<dyn Gate>,
        advert: Arc<Advert>,
        offers: Arc<Offers>,
        peers: Peers,
    ) -> Self {
        Self(Arc::new(Inside {
            host: HostId(name_of(secret.public())),
            secret,
            gate,
            advert,
            offers,
            peers,
            connections: Connections::default(),
            strangers: Arc::new(Semaphore::new(UNTRUSTED_CONNECTIONS)),
            handshakes: Arc::new(Semaphore::new(HANDSHAKES)),
        }))
    }

    pub(super) fn trusts(&self, device: &DeviceId) -> bool {
        self.0.gate.trusts(device)
    }

    /// How many trusted devices are connected.
    pub(super) fn connected(&self) -> usize {
        self.0.connections.lock().live.values().filter(|(_, trusted)| *trusted).count()
    }

    #[cfg(test)]
    pub(super) fn strangers(&self) -> usize {
        UNTRUSTED_CONNECTIONS - self.0.strangers.available_permits()
    }

    pub(super) fn disconnect(&self, device: &DeviceId) {
        for (connection, _) in self.0.connections.lock().live.values() {
            if device_of(connection) == *device {
                connection.close(0, REMOVED);
            }
        }
    }

    /// Closes every connection, and lets nobody in any more.
    pub(super) fn close(&self) {
        let mut all = self.0.connections.lock();
        all.closed = true;
        for (_, (connection, _)) in all.live.drain() {
            connection.close(0, CLOSING);
        }
    }

    /// Takes in who came by `stream` through Tailscale, once it said who it is.
    pub(super) fn take_stream(&self, stream: impl AsyncByteStream + 'static) {
        if self.0.connections.lock().closed {
            return;
        }
        let Ok(shakes) = Arc::clone(&self.0.handshakes).try_acquire_owned() else { return };
        let door = self.clone();
        tokio::spawn(async move {
            let came = accept_mtls_yamux(stream, &door.0.secret).await;
            drop(shakes);
            if let Ok(connection) = came {
                door.take_in(connection.into()).await;
            }
        });
    }

    pub(super) async fn take_in(&self, connection: LinkConn) {
        let device = device_of(&connection);
        let stranger = if self.trusts(&device) {
            None
        } else if let Ok(stranger) = Arc::clone(&self.0.strangers).try_acquire_owned() {
            Some(stranger)
        } else {
            return connection.close(0, b"busy");
        };
        let Some(admitted) = self.0.connections.admit(&connection, stranger.is_none()) else { return };
        // It may have been removed just before it was there to be disconnected.
        if stranger.is_none() && !self.trusts(&device) {
            return connection.close(0, REMOVED);
        }
        self.serve(&connection, &admitted, stranger).await;
    }

    /// Holds `connection`, which this host made to a computer, as the link to it, and answers what that one
    /// opens. `asked` is the stream on which it was told of that, and tells it when this ends.
    pub(super) fn hold(&self, connection: LinkConn, asked: (LinkSend, LinkRecv)) -> bool {
        let Some(admitted) = self.0.connections.admit(&connection, true) else { return false };
        let Some(link) = self.link(&connection, Made::Here) else { return false };
        let door = self.clone();
        tokio::spawn(async move {
            let _held = (link, asked);
            door.serve(&connection, &admitted, None).await;
        });
        true
    }

    /// Has `connection` be a link to its computer for as long as what this gives is held, or closes it where
    /// that one is not trusted any more.
    fn link(&self, connection: &LinkConn, made: Made) -> Option<(Kept, Present)> {
        let device = device_of(connection);
        let kept = self.0.peers.keep(&HostId(device.0.clone()), made, connection);
        if !self.trusts(&device) {
            connection.close(0, REMOVED);
            return None;
        }
        Some((kept, Present::say(&self.0.gate, device)))
    }

    /// Answers each stream that `connection` brings for as long as it is open. It is one of the strangers for
    /// as long as it holds `stranger`, which it gives back once it is trusted.
    async fn serve(&self, connection: &LinkConn, admitted: &Admitted, mut stranger: Option<OwnedSemaphorePermit>) {
        let device = device_of(connection);
        let most = |streams| Arc::new(Semaphore::new(streams));
        let tunnels = most(TRUSTED_TCP_STREAMS);
        let mut streams = most(if stranger.is_some() { UNTRUSTED_STREAMS } else { TRUSTED_STREAMS });
        let why: &[u8] = loop {
            if stranger.is_some() && self.trusts(&device) {
                admitted.trust();
                stranger = None;
                streams = most(TRUSTED_STREAMS);
            }
            let brought = if stranger.is_none() {
                connection.accept_bi().await
            } else {
                let Ok(brought) = timeout(UNTRUSTED_IDLE, connection.accept_bi()).await else { break b"idle" };
                brought
            };
            let Ok((send, recv)) = brought else { return };
            let streams = Arc::clone(&streams);
            let opens = if stranger.is_none() {
                let Ok(opens) = streams.acquire_owned().await else { return };
                if !self.trusts(&device) {
                    break REMOVED;
                }
                opens
            } else {
                let Ok(opens) = streams.try_acquire_owned() else { break b"too many streams" };
                opens
            };
            let (door, connection, tunnels) = (self.clone(), connection.clone(), Arc::clone(&tunnels));
            tokio::spawn(async move {
                let _opens = opens;
                let _ = door.answer(&connection, send, recv, &tunnels).await;
            });
        };
        connection.close(0, why);
    }

    async fn answer(
        &self,
        connection: &LinkConn,
        mut send: LinkSend,
        mut recv: LinkRecv,
        tunnels: &Semaphore,
    ) -> Result<()> {
        let device = device_of(connection);
        // One that is not trusted has nothing else to do here.
        let turn_away = |why: &[u8]| {
            if !self.trusts(&device) {
                connection.close(0, why);
            }
        };
        let open = match timeout(OPEN_WAIT, carrier::recv_open(&mut recv)).await {
            Ok(open) => open.inspect_err(|_| turn_away(b"bad header"))?,
            Err(_) => {
                turn_away(b"timed out");
                bail!("a stream did not say what it wants in time");
            }
        };
        match open {
            Open::Control {} | Open::Reverse {} if !self.trusts(&device) => {
                send.write_all(&[0]).await?;
                send.finish().await?;
                bail!("a device this host does not trust");
            }
            Open::Control {} => {
                send.write_all(&[1]).await?;
                self.0.gate.speak(device, Box::new(recv), Box::new(send)).await;
            }
            Open::Reverse {} => {
                send.write_all(&[1]).await?;
                let Some(_link) = self.link(connection, Made::There) else { return Ok(()) };
                tokio::select! {
                    () = connection.closed() => {}
                    _ = recv.read_u8() => {}
                }
            }
            Open::Pair { name, far } => {
                let name: String = name.trim().chars().take(128).collect();
                let admit = async || {
                    let trusts = self.0.gate.trust(&device, &name);
                    if trusts { Some(relays::device_reach(&self.0.advert.reach().await, &device)) } else { None }
                };
                self.0.offers.answer((&self.0.host, &device), far, connection, (send, recv), admit).await?;
            }
            Open::Tcp { port } => {
                if !self.0.gate.opens(&device, port) {
                    turn_away(b"untrusted");
                    bail!("that port is not open to this device");
                }
                let tunnel = timeout(LOCAL_CONNECT_WAIT, tunnels.acquire()).await;
                let _tunnel = tunnel.context("too many concurrent tunnel streams")??;
                let mut there = timeout(LOCAL_CONNECT_WAIT, connect_loopback(port))
                    .await
                    .context("timed out reaching that port")?
                    .context("nothing answers on that port")?;
                copy_bidirectional(&mut there, &mut tokio::io::join(recv, send)).await?;
            }
            Open::Probe { port } => {
                let found = if !self.0.gate.opens(&device, port) {
                    turn_away(b"untrusted");
                    carrier::PROBE_DENIED
                } else if let Ok(Ok(_)) = timeout(PROBE_CONNECT_WAIT, connect_loopback(port)).await {
                    carrier::PROBE_OPEN
                } else {
                    carrier::PROBE_CLOSED
                };
                send.write_all(&[found]).await?;
                send.finish().await?;
            }
        }
        Ok(())
    }
}
