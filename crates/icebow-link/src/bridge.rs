//! The peer bridge: a local-only door the host's `icebowd` opens so this computer's other Icebow
//! clients can reach a paired computer over the link the daemon already holds to it, when that
//! computer cannot be dialed directly. A request names the peer and what to open there: its control
//! line, a TCP port, a probe of one, or how the link to it goes.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

use icebow_proto::HostId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[cfg(unix)]
use crate::carrier::Local;
use crate::{
    Transport,
    carrier::{self, Hears, LOCAL_CONNECT_WAIT, Loopback, SAYS_SECRET, Says, same, write_loopback},
    conn::{LinkConn, LinkRecv, LinkSend},
};

#[cfg(unix)]
pub(crate) fn peer_bridge_socket(home: &Path) -> PathBuf {
    home.join("icebowd.peer.sock")
}

pub(crate) fn peer_bridge_loopback(home: &Path) -> PathBuf {
    home.join("icebowd.peer")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PeerBridgeReq {
    Control { peer: HostId },
    Tcp { peer: HostId, port: u16 },
    Probe { peer: HostId, port: u16 },
    Way { peer: HostId },
}

impl PeerBridgeReq {
    fn parse(raw: &str) -> Self {
        if let Some(rest) = raw.strip_prefix("tcp:")
            && let Some((p, host)) = rest.split_once(':')
            && let Ok(port) = p.parse::<u16>()
            && !host.is_empty()
        {
            return Self::Tcp { peer: HostId(host.to_owned()), port };
        }
        if let Some(rest) = raw.strip_prefix("probe:")
            && let Some((p, host)) = rest.split_once(':')
            && let Ok(port) = p.parse::<u16>()
            && !host.is_empty()
        {
            return Self::Probe { peer: HostId(host.to_owned()), port };
        }
        if let Some(host) = raw.strip_prefix("way:") {
            return Self::Way { peer: HostId(host.to_owned()) };
        }
        Self::Control { peer: HostId(raw.to_owned()) }
    }
}

pub(crate) enum PeerBridgeOpened {
    Stream(LinkSend, LinkRecv),
    Probe(u8),
    Way(LinkConn),
}

/// How a link may go, each told over the bridge by its place here.
const WAYS: [Transport; 4] = [Transport::Local, Transport::Tailscale, Transport::Direct, Transport::Relay];

/// Spawns an authenticated local-only peer bridge in `home` so a local UI client dialing
/// `<home>/hosts/<peer>` can multiplex over an already-established reverse/peer QUIC connection
/// held by the local `icebowd` daemon when `peer`'s inbound relay or firewall is unreachable.
pub(crate) fn spawn_peer_bridge<A, F, Fut>(
    home: &Path,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
    allows_pid: A,
    open_peer: F,
) -> Option<tokio::task::JoinHandle<()>>
where
    A: Fn(u32) -> bool + Send + Sync + 'static,
    F: Fn(PeerBridgeReq) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Option<PeerBridgeOpened>> + Send + 'static,
{
    let home = home.to_path_buf();
    let open_peer = std::sync::Arc::new(open_peer);
    let allows_pid = std::sync::Arc::new(allows_pid);
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(64));
    #[cfg(unix)]
    if Local::of_this_machine() == Local::Socket {
        use std::os::unix::fs::PermissionsExt;
        let sock_path = peer_bridge_socket(&home);
        let _ = std::fs::remove_file(&sock_path);
        let Ok(std_listener) = std::os::unix::net::UnixListener::bind(&sock_path) else { return None };
        if std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)).is_err() {
            drop(std_listener);
            let _ = std::fs::remove_file(&sock_path);
            return None;
        }
        if std_listener.set_nonblocking(true).is_err() {
            let _ = std::fs::remove_file(&sock_path);
            return None;
        }
        let Ok(listener) = tokio::net::UnixListener::from_std(std_listener) else {
            let _ = std::fs::remove_file(&sock_path);
            return None;
        };
        return Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        };
                        let Ok(cred) = stream.peer_cred() else {
                            continue;
                        };
                        if cred.uid() != unsafe { libc::geteuid() } {
                            continue;
                        }
                        let peer_pid = cred.pid().and_then(|p| u32::try_from(p).ok());
                        if peer_pid.is_some_and(|pid| !allows_pid(pid)) {
                            continue;
                        }
                        let Ok(permit) = limit.clone().try_acquire_owned() else {
                            continue;
                        };
                        let open_peer = open_peer.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let (mut r, mut w) = stream.into_split();
                            handle_peer_bridge_client(&mut r, &mut w, open_peer).await;
                        });
                    }
                }
            }
            let _ = std::fs::remove_file(&sock_path);
        }));
    }

    let Ok(std_listener) = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else { return None };
    if std_listener.set_nonblocking(true).is_err() {
        return None;
    }
    let Ok(addr) = std_listener.local_addr() else { return None };
    let secret = carrier::secret();
    let kept = Loopback { port: addr.port(), secret: secret.clone() };
    if write_loopback(&peer_bridge_loopback(&home), &kept).is_err() {
        return None;
    }
    let Ok(listener) = tokio::net::TcpListener::from_std(std_listener) else {
        let _ = std::fs::remove_file(peer_bridge_loopback(&home));
        return None;
    };
    let file_path = peer_bridge_loopback(&home);
    Some(tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    let Ok(permit) = limit.clone().try_acquire_owned() else {
                        continue;
                    };
                    let (open_peer, secret, allows_pid) = (open_peer.clone(), secret.clone(), allows_pid.clone());
                    tokio::spawn(async move {
                        let _permit = permit;
                        let mut said = vec![0; secret.len()];
                        let heard = tokio::time::timeout(SAYS_SECRET, stream.read_exact(&mut said)).await;
                        if !matches!(heard, Ok(Ok(_))) || !same(&said, secret.as_bytes()) {
                            return;
                        }
                        #[cfg(windows)]
                        {
                            let Some(pid) = crate::conn::loopback_peer_pid(&stream) else {
                                return;
                            };
                            if !allows_pid(pid) {
                                return;
                            }
                        }
                        #[cfg(not(windows))]
                        let _ = &allows_pid;
                        if stream.write_all(&[1]).await.is_err() {
                            return;
                        }
                        let (mut r, mut w) = stream.into_split();
                        handle_peer_bridge_client(&mut r, &mut w, open_peer).await;
                    });
                }
            }
        }
        let _ = std::fs::remove_file(&file_path);
    }))
}

async fn handle_peer_bridge_client<R, W, F, Fut>(read: &mut R, write: &mut W, open_peer: std::sync::Arc<F>)
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
    F: Fn(PeerBridgeReq) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Option<PeerBridgeOpened>> + Send + 'static,
{
    let Ok(Ok(len)) = tokio::time::timeout(SAYS_SECRET, read.read_u16()).await else { return };
    if len == 0 || len > 320 {
        return;
    }
    let mut raw = vec![0u8; len as usize];
    if !matches!(tokio::time::timeout(SAYS_SECRET, read.read_exact(&mut raw)).await, Ok(Ok(_))) {
        return;
    }
    let Ok(req_str) = String::from_utf8(raw) else { return };
    match open_peer(PeerBridgeReq::parse(&req_str)).await {
        Some(PeerBridgeOpened::Stream(mut quic_send, mut quic_recv)) => {
            if write.write_all(&[1]).await.is_err() {
                return;
            }
            let mut local_io = tokio::io::join(read, write);
            let mut quic_io = tokio::io::join(&mut quic_recv, &mut quic_send);
            let _ = tokio::io::copy_bidirectional(&mut local_io, &mut quic_io).await;
            let _ = quic_send.finish().await;
        }
        Some(PeerBridgeOpened::Probe(code)) => {
            let _ = write.write_all(&[1, code]).await;
            let _ = write.flush().await;
        }
        Some(PeerBridgeOpened::Way(link)) => {
            if write.write_all(&[1]).await.is_err() {
                return;
            }
            let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
            let tells = async {
                while let Some(now) = told.recv().await {
                    let place = WAYS.iter().position(|way| *way == now).and_then(|place| u8::try_from(place).ok());
                    if let Some(place) = place
                        && write.write_all(&[place]).await.is_err()
                    {
                        break;
                    }
                }
            };
            tokio::select! {
                () = link.watch_transport(move |now| {
                    let _ = tell.send(now);
                }) => {}
                () = tells => {}
                // The client hung up: it says nothing more.
                _ = read.read_u8() => {}
            }
        }
        None => {
            let _ = write.write_all(&[0]).await;
        }
    }
}

pub(crate) fn root_home_of_peer_home(peer_home: &Path) -> Option<&Path> {
    let hosts_dir = peer_home.parent()?;
    if hosts_dir.file_name().and_then(|n| n.to_str()) != Some("hosts") {
        return None;
    }
    hosts_dir.parent()
}

async fn connect_peer_bridge_async(root_home: &Path, header: &str) -> Option<(Hears, Says)> {
    let header_bytes = header.as_bytes();
    let len = u16::try_from(header_bytes.len()).ok()?;

    #[cfg(unix)]
    if let Ok(mut stream) = tokio::net::UnixStream::connect(peer_bridge_socket(root_home)).await {
        tokio::time::timeout(SAYS_SECRET, stream.write_all(&len.to_be_bytes())).await.ok()?.ok()?;
        tokio::time::timeout(SAYS_SECRET, stream.write_all(header_bytes)).await.ok()?.ok()?;
        let mut status = [0u8; 1];
        tokio::time::timeout(SAYS_SECRET, stream.read_exact(&mut status)).await.ok()?.ok()?;
        if status[0] != 1 {
            return None;
        }
        let (r, w) = stream.into_split();
        return Some((Box::new(r), Box::new(w)));
    }

    let kept: Loopback = serde_json::from_slice(&std::fs::read(peer_bridge_loopback(root_home)).ok()?).ok()?;
    let addr = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, kept.port));
    let mut stream = tokio::time::timeout(LOCAL_CONNECT_WAIT, tokio::net::TcpStream::connect(addr)).await.ok()?.ok()?;
    tokio::time::timeout(SAYS_SECRET, stream.write_all(kept.secret.as_bytes())).await.ok()?.ok()?;
    let mut taken = [0u8; 1];
    tokio::time::timeout(SAYS_SECRET, stream.read_exact(&mut taken)).await.ok()?.ok()?;
    if taken[0] != 1 {
        return None;
    }
    tokio::time::timeout(SAYS_SECRET, stream.write_all(&len.to_be_bytes())).await.ok()?.ok()?;
    tokio::time::timeout(SAYS_SECRET, stream.write_all(header_bytes)).await.ok()?.ok()?;
    let mut status = [0u8; 1];
    tokio::time::timeout(SAYS_SECRET, stream.read_exact(&mut status)).await.ok()?.ok()?;
    if status[0] != 1 {
        return None;
    }
    let (r, w) = stream.into_split();
    Some((Box::new(r), Box::new(w)))
}

pub(crate) async fn open_bridged_tcp(peer_home: &Path, target: &HostId, port: u16) -> Option<(Hears, Says)> {
    let root_home = root_home_of_peer_home(peer_home)?;
    let header = format!("tcp:{port}:{}", target.0);
    connect_peer_bridge_async(root_home, &header).await
}

/// Asks the far host, through the bridge, whether a server listens on `port` there. Its answer is
/// one of the link's probe codes (`PROBE_OPEN`, …), or none when the bridge or the host is silent.
pub(crate) async fn probe_bridged_port(peer_home: &Path, target: &HostId, port: u16) -> Option<u8> {
    let root_home = root_home_of_peer_home(peer_home)?;
    let header = format!("probe:{port}:{}", target.0);
    let (mut read, _write) = connect_peer_bridge_async(root_home, &header).await?;
    let mut code = [0u8; 1];
    tokio::time::timeout(SAYS_SECRET, read.read_exact(&mut code)).await.ok()?.ok()?;
    Some(code[0])
}

/// Tells `on_change` how the link that this computer's `icebowd` holds to `target` goes, now and each
/// time that changes, until the link ends.
pub(crate) async fn watch_bridged(peer_home: &Path, target: &HostId, on_change: &mut (impl FnMut(Transport) + Send)) {
    let Some(root_home) = root_home_of_peer_home(peer_home) else { return };
    // Letting go of `_write` would hang up.
    let Some((mut read, _write)) = connect_peer_bridge_async(root_home, &format!("way:{}", target.0)).await else {
        return;
    };
    while let Ok(place) = read.read_u8().await {
        if let Some(way) = WAYS.get(usize::from(place)) {
            on_change(*way);
        }
    }
}

/// A control stream opened through the bridge: what the far host says, where to say things to it,
/// and how to hang up.
pub(crate) struct Control {
    pub(crate) read: Box<dyn Read + Send>,
    pub(crate) write: Box<dyn Write + Send>,
    pub(crate) hang_up: Box<dyn Fn() + Send + Sync>,
}

/// Opens a control stream to `target` through this computer's running `icebowd`, which holds a
/// link to it, when `peer_home` is `<icebow_home>/hosts/<peer>`.
pub(crate) fn open_control(peer_home: &Path, target: &HostId) -> Option<Control> {
    let root_home = root_home_of_peer_home(peer_home)?;
    let host_bytes = target.0.as_bytes();
    let len = u16::try_from(host_bytes.len()).ok()?;

    #[cfg(unix)]
    if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(peer_bridge_socket(root_home)) {
        stream.set_read_timeout(Some(SAYS_SECRET)).ok()?;
        stream.set_write_timeout(Some(SAYS_SECRET)).ok()?;
        stream.write_all(&len.to_be_bytes()).ok()?;
        stream.write_all(host_bytes).ok()?;
        let mut status = [0u8; 1];
        stream.read_exact(&mut status).ok()?;
        if status[0] != 1 {
            return None;
        }
        stream.set_read_timeout(None).ok()?;
        stream.set_write_timeout(Some(Duration::from_secs(10))).ok()?;
        let (write, end) = (stream.try_clone().ok()?, stream.try_clone().ok()?);
        return Some(Control {
            read: Box::new(stream),
            write: Box::new(write),
            hang_up: Box::new(move || drop(end.shutdown(std::net::Shutdown::Both))),
        });
    }

    let kept: Loopback = serde_json::from_slice(&std::fs::read(peer_bridge_loopback(root_home)).ok()?).ok()?;
    let addr = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, kept.port));
    let mut stream = TcpStream::connect_timeout(&addr, LOCAL_CONNECT_WAIT).ok()?;
    stream.set_read_timeout(Some(SAYS_SECRET)).ok()?;
    stream.set_write_timeout(Some(SAYS_SECRET)).ok()?;
    stream.write_all(kept.secret.as_bytes()).ok()?;
    let mut taken = [0u8; 1];
    stream.read_exact(&mut taken).ok()?;
    if taken[0] != 1 {
        return None;
    }
    stream.write_all(&len.to_be_bytes()).ok()?;
    stream.write_all(host_bytes).ok()?;
    let mut status = [0u8; 1];
    stream.read_exact(&mut status).ok()?;
    if status[0] != 1 {
        return None;
    }
    stream.set_read_timeout(None).ok()?;
    stream.set_write_timeout(Some(Duration::from_secs(10))).ok()?;
    let (write, end) = (stream.try_clone().ok()?, stream.try_clone().ok()?);
    Some(Control {
        read: Box::new(stream),
        write: Box::new(write),
        hang_up: Box::new(move || drop(end.shutdown(std::net::Shutdown::Both))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn peer_bridge_enforces_allows_pid_and_allows_authorized_caller() {
        let base = std::env::temp_dir().join(format!("icebow-peer-bridge-pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let peer_home = base.join("hosts").join("peer-a");
        std::fs::create_dir_all(&peer_home).unwrap();
        let target = HostId("peer-a".into());

        // 1. Denied caller PID must be rejected before reaching `open_peer`.
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let my_pid = std::process::id();
        let handle = spawn_peer_bridge(
            &base,
            stop_rx,
            move |pid| pid != my_pid,
            |_req| async { Some(PeerBridgeOpened::Probe(7)) },
        )
        .expect("spawn peer bridge");
        assert_eq!(probe_bridged_port(&peer_home, &target, 8080).await, None, "denied PID must be rejected");
        let _ = stop_tx.send(true);
        let _ = handle.await;

        // 2. Authorized caller PID succeeds.
        let (stop_tx2, stop_rx2) = tokio::sync::watch::channel(false);
        let handle2 = spawn_peer_bridge(
            &base,
            stop_rx2,
            move |pid| pid == my_pid,
            |_req| async { Some(PeerBridgeOpened::Probe(9)) },
        )
        .expect("spawn peer bridge");
        assert_eq!(probe_bridged_port(&peer_home, &target, 8080).await, Some(9), "allowed PID must pass");
        let _ = stop_tx2.send(true);
        let _ = handle2.await;

        let _ = std::fs::remove_dir_all(&base);
    }
}
