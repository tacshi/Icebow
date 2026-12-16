mod result;

use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
    path::PathBuf,
    sync::Mutex,
    time::Duration,
};

use icebow_proto::HostId;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
    task::JoinHandle,
};

use crate::{
    bridge,
    carrier::{
        Open, PROBE_CLOSED, PROBE_DENIED, PROBE_OPEN, Transport, classify_addr, classify_connection, runtime, send_open,
    },
    conn::LinkConn,
};

const WAITS: Duration = Duration::from_secs(30);
const LOCAL_PROBE_WAIT: Duration = Duration::from_millis(250);
const REMOTE_PROBE_WAIT: Duration = Duration::from_secs(3);
/// How long a dial to a loopback port tries IPv4 alone before trying IPv6 beside it.
const LOOPBACK_IPV4_HEAD_START: Duration = Duration::from_millis(50);
const ASYNC_REBIND_RETRY_DELAYS: &[Duration] =
    &[Duration::from_millis(2), Duration::from_millis(3), Duration::from_millis(5), Duration::from_millis(5)];

/// Result of checking whether a loopback TCP port is listening on a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortProbe {
    /// A server accepted a loopback TCP connection on the port.
    Open,
    /// Nothing answered on loopback for the port.
    Closed,
    /// The paired host refuses tunneling to the port (e.g. "Allow localhost previews" is off).
    Denied,
    /// The paired host is disconnected, timed out, or runs an older daemon without `Open::Probe`.
    Unavailable,
}

impl PortProbe {
    /// What a far host's answer to a probe says, by the link's probe codes; no answer is `Unavailable`.
    fn answered(code: Option<u8>) -> Self {
        match code {
            Some(PROBE_OPEN) => PortProbe::Open,
            Some(PROBE_CLOSED) => PortProbe::Closed,
            Some(PROBE_DENIED) => PortProbe::Denied,
            _ => PortProbe::Unavailable,
        }
    }
}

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

#[derive(Clone)]
pub(crate) enum WayInner {
    Direct(LinkConn),
    Bridged { peer_home: PathBuf, target: HostId },
}

impl WayInner {
    fn is_live(&self) -> bool {
        match self {
            WayInner::Direct(conn) => conn.close_reason().is_none(),
            WayInner::Bridged { .. } => true,
        }
    }
}

#[derive(Clone)]
pub struct Way(pub(crate) WayInner);

impl Way {
    pub(crate) fn direct(connection: LinkConn) -> Self {
        Self(WayInner::Direct(connection))
    }

    pub(crate) fn bridged(peer_home: PathBuf, target: HostId) -> Self {
        Self(WayInner::Bridged { peer_home, target })
    }

    /// Returns the transport currently carrying this connection (local LAN, Tailscale, direct P2P, or relay).
    pub fn transport(&self) -> Option<Transport> {
        match &self.0 {
            WayInner::Direct(conn) => conn.transport(),
            WayInner::Bridged { .. } => Some(Transport::Relay),
        }
    }

    /// Watches for path changes on this connection and invokes `on_change` whenever the selected
    /// transport changes (e.g. from Relay to Direct or Tailscale). Ends when the connection closes.
    pub fn watch_transport(&self, mut on_change: impl FnMut(Transport) + Send + 'static) {
        match &self.0 {
            WayInner::Direct(LinkConn::Quic(conn)) => {
                let connection = conn.clone();
                runtime().spawn(async move {
                    let mut last = classify_connection(&connection);
                    if let Some(transport) = last {
                        on_change(transport);
                    }
                    let mut stream = connection.paths_stream();
                    while let Some(path) = stream
                        .wait_any(|path| path.is_selected() && Some(classify_addr(path.remote_addr())) != last)
                        .await
                    {
                        let next = classify_addr(path.remote_addr());
                        last = Some(next);
                        on_change(next);
                    }
                });
            }
            WayInner::Direct(LinkConn::Tsnet(_)) => {
                on_change(Transport::Tailscale);
            }
            WayInner::Bridged { .. } => {
                on_change(Transport::Relay);
            }
        }
    }
}

struct Door {
    local: u16,
    remap: bool,
    task: JoinHandle<()>,
    dropped: std::sync::mpsc::Receiver<()>,
}

pub struct Doors {
    way: watch::Sender<Option<WayInner>>,
    open: Mutex<HashMap<u16, Door>>,
}

impl Default for Doors {
    fn default() -> Self {
        Self { way: watch::Sender::new(None), open: Mutex::new(HashMap::new()) }
    }
}

impl Doors {
    pub fn go(&self, way: Way) {
        self.way.send_replace(Some(way.0));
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
                tasks.spawn(async move { (port, probe_with_way(way, port).await) });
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
        probe_with_way(self.way.borrow().clone(), remote).await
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

async fn probe_with_way(way: Option<WayInner>, remote: u16) -> PortProbe {
    let Some(inner) = way else {
        return PortProbe::Unavailable;
    };
    match inner {
        WayInner::Direct(connection) => {
            if connection.close_reason().is_some() {
                return PortProbe::Unavailable;
            }
            let check = async {
                let Ok((mut send, mut recv)) = connection.open_bi().await else {
                    return PortProbe::Unavailable;
                };
                if send_open(&mut send, &Open::Probe { port: remote }).await.is_err() {
                    return PortProbe::Unavailable;
                }
                let _ = send.finish().await;
                let mut status = [0u8; 1];
                PortProbe::answered(recv.read_exact(&mut status).await.ok().map(|_| status[0]))
            };
            tokio::time::timeout(REMOTE_PROBE_WAIT, check).await.unwrap_or(PortProbe::Unavailable)
        }
        WayInner::Bridged { peer_home, target } => {
            let answer =
                tokio::time::timeout(REMOTE_PROBE_WAIT, bridge::probe_bridged_port(&peer_home, &target, remote));
            PortProbe::answered(answer.await.ok().flatten())
        }
    }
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
    way: watch::Receiver<Option<WayInner>>,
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

async fn carry(mut here: TcpStream, remote: u16, local: u16, remap: bool, mut way: watch::Receiver<Option<WayInner>>) {
    let live = |way: &Option<WayInner>| way.as_ref().is_some_and(WayInner::is_live);
    let found = tokio::time::timeout(WAITS, way.wait_for(live)).await;
    let Ok(Ok(Some(inner))) = found.map(|found| found.map(|way| way.clone())) else { return };
    match inner {
        WayInner::Direct(connection) => {
            let Ok((mut send, recv)) = connection.open_bi().await else { return };
            if send_open(&mut send, &Open::Tcp { port: remote }).await.is_err() {
                return;
            }
            if remap && local != remote {
                let head = tokio::time::timeout(Duration::from_secs(10), result::head(&mut here, local, remote)).await;
                let Ok(Ok(head)) = head else { return };
                if send.write_all(&head).await.is_err() {
                    return;
                }
            }
            let mut there = tokio::io::join(recv, send);
            let _ = tokio::io::copy_bidirectional(&mut here, &mut there).await;
        }
        WayInner::Bridged { peer_home, target } => {
            let Some((recv, mut send)) = bridge::open_bridged_tcp(&peer_home, &target, remote).await else {
                return;
            };
            if remap && local != remote {
                let head = tokio::time::timeout(Duration::from_secs(10), result::head(&mut here, local, remote)).await;
                let Ok(Ok(head)) = head else { return };
                if send.write_all(&head).await.is_err() {
                    return;
                }
            }
            let mut there = tokio::io::join(recv, send);
            let _ = tokio::io::copy_bidirectional(&mut here, &mut there).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        pin::Pin,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    use icebow_proto::DeviceId;

    use super::*;
    use crate::{Gate, Hears, Relays, Says, dial, listen, pair_with};

    struct TestGate {
        device: DeviceId,
        allow_tunnels: AtomicBool,
    }

    impl Gate for TestGate {
        fn trusts(&self, device: &DeviceId) -> bool {
            *device == self.device
        }

        fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
            false
        }

        fn speak(&self, _device: DeviceId, mut hears: Hears, says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(async move {
                use tokio::io::AsyncReadExt;
                let _keep = says;
                let mut buf = [0u8; 64];
                while let Ok(n) = hears.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                }
            })
        }

        fn opens(&self, device: &DeviceId, port: u16) -> bool {
            self.trusts(device) && port >= 1024 && self.allow_tunnels.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn probe_local_detects_open_and_closed_loopback_ports() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let open_port = listener.local_addr().unwrap().port();
        assert_eq!(probe_local(open_port), PortProbe::Open);

        drop(listener);
        assert_eq!(probe_local(open_port), PortProbe::Closed);
    }

    #[test]
    fn probe_over_link_reports_open_closed_and_denied() {
        let dir = std::env::temp_dir().join(format!("icebow-link-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let host_dir = dir.join("host");
        let client_dir = dir.join("client");
        std::fs::create_dir_all(&host_dir).unwrap();
        std::fs::create_dir_all(&client_dir).unwrap();

        let device = crate::device_of(&client_dir).unwrap();
        let gate = Arc::new(TestGate { device, allow_tunnels: AtomicBool::new(true) });
        let listening = runtime().block_on(listen(&host_dir.join("host.key"), gate.clone(), &Relays::Off)).unwrap();
        let linked = listening.linked();
        let reach = runtime().block_on(linked.reach());
        pair_with(&client_dir, &linked.host, &reach, "TestPC").unwrap();

        let line = dial(&client_dir).unwrap();
        let doors = Doors::default();
        doors.go(line.way.unwrap());

        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let closed_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        assert_eq!(doors.probe(port), PortProbe::Open);
        let mut many = doors.probe_many(&[port, closed_port]);
        many.sort_by_key(|&(p, _)| p);
        let mut expected = vec![(port, PortProbe::Open), (closed_port, PortProbe::Closed)];
        expected.sort_by_key(|&(p, _)| p);
        assert_eq!(many, expected);

        gate.allow_tunnels.store(false, Ordering::Relaxed);
        assert_eq!(doors.probe(port), PortProbe::Denied);

        gate.allow_tunnels.store(true, Ordering::Relaxed);
        drop(server);
        assert_eq!(doors.probe(port), PortProbe::Closed);

        (line.hang_up)();
        runtime().block_on(listening.close());
        let _ = std::fs::remove_dir_all(&dir);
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
