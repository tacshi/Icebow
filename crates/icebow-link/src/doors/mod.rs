//! The doors through which this computer's programs reach a host: ports on loopback that lead to the
//! host's, and the entrances that this computer's own host keeps.

mod bridge;
mod entrance;
mod line;
mod local;
mod result;
mod way;

use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
    sync::Mutex,
    time::Duration,
};

use tokio::{io::AsyncWriteExt, net::TcpStream, sync::watch, task::JoinHandle};

pub(crate) use self::bridge::{PeerBridgeOpened, PeerBridgeReq, serve_peer_bridge};
#[cfg(test)]
pub(crate) use self::bridge::{open_bridged_tcp, watch_bridged};
pub use self::{
    entrance::{Hears, Local, Says},
    line::Line,
    local::{LocalDoor, LocalHostState, LocalLock, open_locally, open_locally_locked, probe_local_host, reach_locally},
    way::Way,
};
use crate::{PortProbe, carrier::runtime};

const WAITS: Duration = Duration::from_secs(30);
const LOCAL_PROBE_WAIT: Duration = Duration::from_millis(250);
const REMOTE_PROBE_WAIT: Duration = Duration::from_secs(3);
/// How long a dial to a loopback port tries IPv4 alone before trying IPv6 beside it.
const LOOPBACK_IPV4_HEAD_START: Duration = Duration::from_millis(50);
const ASYNC_REBIND_RETRY_DELAYS: &[Duration] =
    &[Duration::from_millis(2), Duration::from_millis(3), Duration::from_millis(5), Duration::from_millis(5)];

/// Checks whether a server is listening on loopback (`127.0.0.1` or `::1`) on this computer.
pub fn probe_local(port: u16) -> PortProbe {
    runtime().block_on(probe_local_async(port))
}

pub async fn probe_local_async(port: u16) -> PortProbe {
    match tokio::time::timeout(LOCAL_PROBE_WAIT, connect_loopback(port)).await {
        Ok(Ok(_)) => PortProbe::Open,
        _ => PortProbe::Closed,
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

struct Door {
    local: u16,
    remap: bool,
    task: JoinHandle<()>,
    dropped: std::sync::mpsc::Receiver<()>,
}

pub struct Doors {
    way: watch::Sender<Option<Way>>,
    open: Mutex<HashMap<u16, Door>>,
}

impl Default for Doors {
    fn default() -> Self {
        Self { way: watch::Sender::new(None), open: Mutex::new(HashMap::new()) }
    }
}

impl Doors {
    pub fn go(&self, way: Way) {
        self.way.send_replace(Some(way));
    }

    /// Opens a local loopback listener for a host result server, remapping HTTP `Host`/`Origin`
    /// headers when `remote` is occupied locally and an ephemeral local port is used instead.
    pub fn to(&self, remote: u16) -> io::Result<u16> {
        self.open_door(remote, true)
    }

    /// Opens a raw TCP loopback tunnel to `remote` on the paired host (for dev servers, WebSockets,
    /// HTTP/1.1 keep-alive, etc.) without applying result-server HTTP header rewriting.
    pub fn forward(&self, remote: u16) -> io::Result<u16> {
        self.open_door(remote, false)
    }

    /// Checks whether a server is listening on loopback `remote` on the paired host.
    pub fn probe(&self, remote: u16) -> PortProbe {
        runtime().block_on(self.probe_async(remote))
    }

    /// Probes multiple loopback ports on the paired host concurrently.
    pub fn probe_many(&self, ports: &[u16]) -> Vec<(u16, PortProbe)> {
        if ports.is_empty() {
            return Vec::new();
        }
        if ports.len() == 1 {
            return vec![(ports[0], self.probe(ports[0]))];
        }
        let way = self.way.borrow().clone();
        runtime().block_on(async move {
            let mut results = Vec::with_capacity(ports.len());
            let mut tasks = tokio::task::JoinSet::new();
            for &port in ports {
                let way = way.clone();
                tasks.spawn(async move { (port, probed(way.as_ref(), port).await) });
            }
            while let Some(joined) = tasks.join_next().await {
                if let Ok(item) = joined {
                    results.push(item);
                }
            }
            results
        })
    }

    /// Async variant of [`Self::probe`].
    pub async fn probe_async(&self, remote: u16) -> PortProbe {
        let way = self.way.borrow().clone();
        probed(way.as_ref(), remote).await
    }

    fn open_door(&self, remote: u16, remap: bool) -> io::Result<u16> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(door) = open.get(&remote)
            && !door.task.is_finished()
            && door.remap == remap
        {
            return Ok(door.local);
        }
        let can_block = tokio::runtime::Handle::try_current().is_err();
        let mut retry_in_use = false;
        if let Some(mut previous) = open.remove(&remote) {
            retry_in_use = !can_block && previous.local == remote;
            previous.task.abort();
            if can_block {
                let _ = runtime().block_on(&mut previous.task);
            } else {
                let _ = previous.dropped.recv_timeout(Duration::from_millis(20));
            }
        }
        let listener = bind_loopback_preferring(remote, retry_in_use)?;
        let door = self.door(listener, remote, remap)?;
        let local = door.local;
        open.insert(remote, door);
        Ok(local)
    }

    pub fn close(&self, remote: u16) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(door) = open.remove(&remote) {
            door.task.abort();
        }
    }

    pub fn reopen(&self) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let can_block = tokio::runtime::Handle::try_current().is_err();
        open.retain(|remote, door| {
            door.task.abort();
            if can_block {
                let _ = runtime().block_on(&mut door.task);
            } else {
                let _ = door.dropped.recv_timeout(Duration::from_millis(20));
            }
            match bind_loopback_preferring(door.local, !can_block)
                .and_then(|again| self.door(again, *remote, door.remap))
            {
                Ok(again) => {
                    *door = again;
                    true
                }
                Err(_) => false,
            }
        });
    }

    fn door(&self, listener: TcpListener, remote: u16, remap: bool) -> io::Result<Door> {
        let local = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let _runtime = runtime().enter();
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let (drop_tx, dropped) = std::sync::mpsc::sync_channel(0);
        let task = runtime().spawn(serve(listener, remote, local, remap, self.way.subscribe(), drop_tx));
        Ok(Door { local, remap, task, dropped })
    }
}

async fn probed(way: Option<&Way>, remote: u16) -> PortProbe {
    let Some(way) = way.filter(|way| way.is_live()) else { return PortProbe::Unavailable };
    tokio::time::timeout(REMOTE_PROBE_WAIT, way.probe(remote)).await.unwrap_or(PortProbe::Unavailable)
}

fn bind_loopback_preferring(preferred: u16, retry_addr_in_use: bool) -> io::Result<TcpListener> {
    let delays = if retry_addr_in_use { ASYNC_REBIND_RETRY_DELAYS } else { &[] };
    for attempt in 0..=delays.len() {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, preferred)) {
            Ok(listener) => return Ok(listener),
            Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
                if let Some(&delay) = delays.get(attempt) {
                    std::thread::sleep(delay);
                    continue;
                }
                return TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
            }
            Err(err) => return Err(err),
        }
    }
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
}

impl Drop for Doors {
    fn drop(&mut self) {
        let open = self.open.get_mut().unwrap_or_else(|e| e.into_inner());
        open.values().for_each(|door| door.task.abort());
    }
}

async fn serve(
    listener: tokio::net::TcpListener,
    remote: u16,
    local: u16,
    remap: bool,
    way: watch::Receiver<Option<Way>>,
    _drop_guard: std::sync::mpsc::SyncSender<()>,
) {
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(128));
    loop {
        let _ = &_drop_guard;
        match listener.accept().await {
            Ok((here, _)) => {
                let Ok(permit) = limit.clone().try_acquire_owned() else {
                    continue;
                };
                let way = way.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    carry(here, remote, local, remap, way).await;
                });
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

async fn carry(mut here: TcpStream, remote: u16, local: u16, remap: bool, mut way: watch::Receiver<Option<Way>>) {
    let live = |way: &Option<Way>| way.as_ref().is_some_and(Way::is_live);
    let found = tokio::time::timeout(WAITS, way.wait_for(live)).await;
    let Ok(Ok(Some(way))) = found.map(|found| found.map(|way| way.clone())) else { return };
    let Some((hears, mut says)) = way.open(remote).await else { return };
    if remap && local != remote {
        let head = tokio::time::timeout(Duration::from_secs(10), result::head(&mut here, local, remote)).await;
        let Ok(Ok(head)) = head else { return };
        if says.write_all(&head).await.is_err() {
            return;
        }
    }
    let _ = tokio::io::copy_bidirectional(&mut here, &mut tokio::io::join(hears, says)).await;
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn probe_local_detects_open_and_closed_loopback_ports() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let open_port = listener.local_addr().unwrap().port();
        assert_eq!(probe_local(open_port), PortProbe::Open);

        drop(listener);
        assert_eq!(probe_local(open_port), PortProbe::Closed);
    }

    #[test]
    fn reopen_and_remap_inside_async_runtime_preserve_local_port() {
        let reserved = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reserved.local_addr().unwrap().port();
        drop(reserved);

        runtime().block_on(async {
            let doors = Doors::default();
            let first = doors.forward(port).unwrap();
            assert_eq!(first, port);
            for _ in 0..15 {
                doors.reopen();
                assert_eq!(doors.forward(port).unwrap(), first, "reopen inside Tokio runtime must retain local port");
            }
            // Switching `remap` (`forward` -> `to`) inside a Tokio runtime must also reclaim `port`.
            assert_eq!(doors.to(port).unwrap(), first);
        });
    }
}
