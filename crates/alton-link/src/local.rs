use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use alton_proto::HostId;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    carrier,
    dial::Line,
    listen::{Hears, Says},
};

pub fn home() -> PathBuf {
    if let Some(home) = std::env::var_os("ALTON_HOME") {
        return PathBuf::from(home);
    }
    let user = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    PathBuf::from(user).join(".alton")
}

pub fn machine_name() -> Option<String> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return None;
        }
        let said = |program: &str, arguments: &[&str]| {
            let answer = std::process::Command::new(program).args(arguments).output().ok()?;
            let name = String::from_utf8(answer.stdout).ok()?;
            let name = name.trim();
            (answer.status.success() && !name.is_empty()).then(|| name.to_owned())
        };
        let given = if cfg!(target_os = "macos") { said("scutil", &["--get", "ComputerName"]) } else { None };
        given
            .or_else(|| std::env::var("COMPUTERNAME").ok().filter(|name| !name.trim().is_empty()))
            .or_else(|| said("hostname", &[]).map(|name| name.split('.').next().unwrap_or_default().to_owned()))
            .filter(|name| !name.is_empty())
    })
    .clone()
}

/// Where this program's file is now, asked afresh at each use: a program that runs on while its
/// folder is moved or renamed is found where it went. macOS tells a program only the path it was
/// started from, so there the system is asked where its file is; elsewhere `current_exe` reads that
/// itself.
pub fn own_program() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    if let Some(now) = program_file() {
        return Some(now);
    }
    std::env::current_exe().ok()
}

/// None once its file has been deleted.
#[cfg(target_os = "macos")]
fn program_file() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let written = unsafe { libc::proc_pidpath(libc::getpid(), path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(usize::try_from(written).ok().filter(|&written| written > 0)?);
    Some(PathBuf::from(std::ffi::OsString::from_vec(path)))
}

pub fn other(home: &Path, host: &HostId) -> PathBuf {
    let name: String = host.0.chars().filter(char::is_ascii_alphanumeric).collect();
    let name = if name.is_empty() { "_invalid" } else { &name };
    home.join("hosts").join(name)
}

pub fn others(home: &Path) -> Vec<PathBuf> {
    let Ok(kept) = std::fs::read_dir(home.join("hosts")) else { return Vec::new() };
    let made = |folder: &PathBuf| std::fs::metadata(folder).and_then(|about| about.created().or(about.modified())).ok();
    let mut folders: Vec<PathBuf> = kept.flatten().map(|entry| entry.path()).filter(|folder| folder.is_dir()).collect();
    folders.sort_by_key(|folder| (made(folder), folder.clone()));
    folders
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Local {
    #[cfg(unix)]
    Socket,
    Loopback,
}

impl Local {
    pub fn of_this_machine() -> Local {
        #[cfg(unix)]
        if std::env::var_os("ALTON_LOCAL").is_none_or(|asked| asked != "loopback") {
            return Local::Socket;
        }
        Local::Loopback
    }
}

#[cfg(unix)]
fn socket(home: &Path) -> PathBuf {
    home.join("altond.sock")
}

fn loopback(home: &Path) -> PathBuf {
    home.join("altond.local")
}

#[derive(Debug, Serialize, Deserialize)]
struct Loopback {
    port: u16,
    secret: String,
}

const LOCAL_CONNECT_WAIT: Duration = Duration::from_millis(500);
const SAYS_SECRET: Duration = Duration::from_secs(5);

fn write_loopback_atomically(home: &Path, kept: &Loopback) -> Result<()> {
    let bytes = serde_json::to_vec(kept)?;
    let tmp = home.join(format!("altond.local.tmp.{}", std::process::id()));
    let file = loopback(home);
    carrier::write_private(&tmp, &bytes)?;
    for attempt in 0..10 {
        match std::fs::rename(&tmp, &file) {
            Ok(()) => return Ok(()),
            Err(why) if attempt < 9 && why.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(why) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(why).with_context(|| format!("could not write {}", file.display()));
            }
        }
    }
    Ok(())
}

fn same(given: &[u8], kept: &[u8]) -> bool {
    given.len() == kept.len() && given.iter().zip(kept).fold(0, |differs, (a, b)| differs | (a ^ b)) == 0
}

enum Listener {
    #[cfg(unix)]
    Socket(std::os::unix::net::UnixListener),
    Loopback(std::net::TcpListener, String),
}

pub struct LocalDoor(Listener);

pub fn open_locally(home: &Path, how: Local) -> Result<LocalDoor> {
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))?;
    }
    if reach_locally(home).is_ok() {
        bail!("An Alton host is already running here ({}).", home.display())
    }
    #[cfg(unix)]
    let _ = std::fs::remove_file(socket(home));
    match how {
        #[cfg(unix)]
        Local::Socket => {
            let _ = std::fs::remove_file(loopback(home));
            use std::os::unix::fs::PermissionsExt;
            let socket = socket(home);
            let listener = std::os::unix::net::UnixListener::bind(&socket)
                .with_context(|| format!("could not listen on {}", socket.display()))?;
            std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            Ok(LocalDoor(Listener::Socket(listener)))
        }
        Local::Loopback => {
            let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .context("could not listen on this machine's loopback")?;
            listener.set_nonblocking(true)?;
            let kept = Loopback { port: listener.local_addr()?.port(), secret: carrier::secret() };
            write_loopback_atomically(home, &kept)?;
            Ok(LocalDoor(Listener::Loopback(listener, kept.secret)))
        }
    }
}

impl LocalDoor {
    pub async fn answer(self, speak: impl Fn(Hears, Says, Option<u32>) + Send + Sync + 'static) -> Result<()> {
        match self.0 {
            #[cfg(unix)]
            Listener::Socket(listener) => {
                let listener = tokio::net::UnixListener::from_std(listener)?;
                loop {
                    let (stream, _) = match listener.accept().await {
                        Ok(accepted) => accepted,
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    let peer_pid = stream.peer_cred().ok().and_then(|c| c.pid()).and_then(|p| u32::try_from(p).ok());
                    let (read, write) = stream.into_split();
                    speak(Box::new(read), Box::new(write), peer_pid);
                }
            }
            Listener::Loopback(listener, secret) => {
                let listener = tokio::net::TcpListener::from_std(listener)?;
                let speak = std::sync::Arc::new(speak);
                let handshakes = std::sync::Arc::new(tokio::sync::Semaphore::new(64));
                loop {
                    let (mut stream, _) = match listener.accept().await {
                        Ok(accepted) => accepted,
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    let Ok(permit) = handshakes.clone().try_acquire_owned() else {
                        continue;
                    };
                    let (speak, secret) = (speak.clone(), secret.clone());
                    tokio::spawn(async move {
                        let _permit = permit;
                        let mut said = vec![0; secret.len()];
                        let heard = tokio::time::timeout(SAYS_SECRET, stream.read_exact(&mut said)).await;
                        if !matches!(heard, Ok(Ok(_))) || !same(&said, secret.as_bytes()) {
                            return;
                        }
                        if stream.write_all(&[1]).await.is_err() {
                            return;
                        }
                        let (read, write) = stream.into_split();
                        speak(Box::new(read), Box::new(write), None);
                    });
                }
            }
        }
    }
}

pub fn reach_locally(home: &Path) -> std::io::Result<Line> {
    #[cfg(unix)]
    if let Ok(stream) = std::os::unix::net::UnixStream::connect(socket(home)) {
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let (write, end) = (stream.try_clone()?, stream.try_clone()?);
        return Ok(Line {
            read: Box::new(stream),
            write: Box::new(write),
            hang_up: Box::new(move || drop(end.shutdown(std::net::Shutdown::Both))),
            way: None,
        });
    }
    let kept: Loopback = serde_json::from_slice(&std::fs::read(loopback(home))?)?;
    let target = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, kept.port));
    let mut stream = TcpStream::connect_timeout(&target, LOCAL_CONNECT_WAIT)?;
    stream.set_read_timeout(Some(SAYS_SECRET))?;
    stream.write_all(kept.secret.as_bytes())?;
    let mut taken = [0];
    stream.read_exact(&mut taken)?;
    if taken[0] != 1 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not an Alton host"));
    }
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let (write, end) = (stream.try_clone()?, stream.try_clone()?);
    Ok(Line {
        read: Box::new(stream),
        write: Box::new(write),
        hang_up: Box::new(move || drop(end.shutdown(std::net::Shutdown::Both))),
        way: None,
    })
}

#[cfg(unix)]
fn peer_bridge_socket(home: &Path) -> PathBuf {
    home.join("altond.peer.sock")
}

fn peer_bridge_loopback(home: &Path) -> PathBuf {
    home.join("altond.peer")
}

fn write_peer_loopback_atomically(home: &Path, kept: &Loopback) -> Result<()> {
    let bytes = serde_json::to_vec(kept)?;
    let file = peer_bridge_loopback(home);
    carrier::write_private(&file, &bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PeerBridgeReq {
    Control { peer: HostId },
    Tcp { peer: HostId, port: u16 },
    Probe { peer: HostId, port: u16 },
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
        Self::Control { peer: HostId(raw.to_owned()) }
    }
}

pub(crate) enum PeerBridgeOpened {
    Stream(iroh::endpoint::SendStream, iroh::endpoint::RecvStream),
    Probe(u8),
}

/// Spawns an authenticated local-only peer bridge in `home` so a local UI client dialing
/// `<home>/hosts/<peer>` can multiplex over an already-established reverse/peer QUIC connection
/// held by the local `altond` daemon when `peer`'s inbound relay or firewall is unreachable.
pub(crate) fn spawn_peer_bridge<A, F, Fut>(
    home: &Path,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
    allows_pid: A,
    open_peer: F,
) where
    A: Fn(u32) -> bool + Send + Sync + 'static,
    F: Fn(PeerBridgeReq) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Option<PeerBridgeOpened>> + Send + 'static,
{
    let home = home.to_path_buf();
    let allows_pid = std::sync::Arc::new(allows_pid);
    let open_peer = std::sync::Arc::new(open_peer);
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(64));
    #[cfg(unix)]
    if Local::of_this_machine() == Local::Socket {
        use std::os::unix::fs::PermissionsExt;
        let sock_path = peer_bridge_socket(&home);
        let _ = std::fs::remove_file(&sock_path);
        let Ok(std_listener) = std::os::unix::net::UnixListener::bind(&sock_path) else { return };
        let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
        if std_listener.set_nonblocking(true).is_err() {
            let _ = std::fs::remove_file(&sock_path);
            return;
        }
        let Ok(listener) = tokio::net::UnixListener::from_std(std_listener) else {
            let _ = std::fs::remove_file(&sock_path);
            return;
        };
        tokio::spawn(async move {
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
                        let peer_pid = stream.peer_cred().ok().and_then(|c| c.pid()).and_then(|p| u32::try_from(p).ok());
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
        });
        return;
    }

    let Ok(std_listener) = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else { return };
    if std_listener.set_nonblocking(true).is_err() {
        return;
    }
    let Ok(addr) = std_listener.local_addr() else { return };
    let secret = carrier::secret();
    let kept = Loopback { port: addr.port(), secret: secret.clone() };
    if write_peer_loopback_atomically(&home, &kept).is_err() {
        return;
    }
    let Ok(listener) = tokio::net::TcpListener::from_std(std_listener) else {
        let _ = std::fs::remove_file(peer_bridge_loopback(&home));
        return;
    };
    let file_path = peer_bridge_loopback(&home);
    tokio::spawn(async move {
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
                    let (open_peer, secret) = (open_peer.clone(), secret.clone());
                    tokio::spawn(async move {
                        let _permit = permit;
                        let mut said = vec![0; secret.len()];
                        let heard = tokio::time::timeout(SAYS_SECRET, stream.read_exact(&mut said)).await;
                        if !matches!(heard, Ok(Ok(_))) || !same(&said, secret.as_bytes()) {
                            return;
                        }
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
    });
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
            let _ = quic_send.finish();
        }
        Some(PeerBridgeOpened::Probe(code)) => {
            let _ = write.write_all(&[1, code]).await;
            let _ = write.flush().await;
        }
        None => {
            let _ = write.write_all(&[0]).await;
        }
    }
}

fn root_home_of_peer_home(peer_home: &Path) -> Option<&Path> {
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

pub(crate) async fn probe_bridged_port(peer_home: &Path, target: &HostId, port: u16) -> crate::doors::PortProbe {
    use crate::doors::PortProbe;
    let Some(root_home) = root_home_of_peer_home(peer_home) else {
        return PortProbe::Unavailable;
    };
    let header = format!("probe:{port}:{}", target.0);
    let Some((mut read, _write)) = connect_peer_bridge_async(root_home, &header).await else {
        return PortProbe::Unavailable;
    };
    let mut code = [0u8; 1];
    match tokio::time::timeout(SAYS_SECRET, read.read_exact(&mut code)).await {
        Ok(Ok(_)) => match code[0] {
            carrier::PROBE_OPEN => PortProbe::Open,
            carrier::PROBE_CLOSED => PortProbe::Closed,
            carrier::PROBE_DENIED => PortProbe::Denied,
            _ => PortProbe::Unavailable,
        },
        _ => PortProbe::Unavailable,
    }
}

/// Attempts to open a control [`Line`] to `target` via the local machine's running `altond`
/// bidirectional peer connection when `peer_home` is `<alton_home>/hosts/<peer>`.
pub(crate) fn reach_peer_via_local_daemon(peer_home: &Path, target: &HostId) -> Option<Line> {
    let root_home = root_home_of_peer_home(peer_home)?;
    let host_bytes = target.0.as_bytes();
    let len = u16::try_from(host_bytes.len()).ok()?;
    let way = Some(crate::doors::Way::bridged(peer_home.to_path_buf(), target.clone()));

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
        return Some(Line {
            read: Box::new(stream),
            write: Box::new(write),
            hang_up: Box::new(move || drop(end.shutdown(std::net::Shutdown::Both))),
            way,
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
    Some(Line {
        read: Box::new(stream),
        write: Box::new(write),
        hang_up: Box::new(move || drop(end.shutdown(std::net::Shutdown::Both))),
        way,
    })
}

/// Attempts to open a control [`Line`] to the paired computer configured in `peer_home`
/// (`<alton_home>/hosts/<peer>`) over the local machine's running `altond` bidirectional peer link.
pub fn dial_via_local_daemon(peer_home: &Path) -> Option<Line> {
    let target = crate::dial::host_of(peer_home)?;
    reach_peer_via_local_daemon(peer_home, &target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-local-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    fn echoing(home: &Path, how: Local) -> tokio::runtime::Runtime {
        let door = open_locally(home, how).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        runtime.spawn(door.answer(|mut hears, mut says, _| {
            tokio::spawn(async move { drop(tokio::io::copy(&mut hears, &mut says).await) });
        }));
        runtime
    }

    fn said_back(home: &Path) -> String {
        let mut line = reach_locally(home).unwrap();
        line.write.write_all(b"hello").unwrap();
        let mut heard = [0; 5];
        line.read.read_exact(&mut heard).unwrap();
        (line.hang_up)();
        String::from_utf8_lossy(&heard).into_owned()
    }

    #[test]
    fn a_host_on_loopback_answers_whoever_can_read_its_folder_and_nobody_else() {
        let home = folder("loopback");
        let _host = echoing(&home, Local::Loopback);
        assert_eq!(said_back(&home), "hello");
        assert!(open_locally(&home, Local::Loopback).is_err());
        let kept: Loopback = serde_json::from_slice(&std::fs::read(loopback(&home)).unwrap()).unwrap();
        let mut stranger = TcpStream::connect((Ipv4Addr::LOCALHOST, kept.port)).unwrap();
        stranger.write_all("0".repeat(kept.secret.len()).as_bytes()).unwrap();
        let mut taken = [0];
        assert!(!matches!(stranger.read(&mut taken), Ok(1)), "a stranger was taken");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn a_host_on_a_socket_answers_and_leaves_no_loopback_door() {
        let home = folder("socket");
        let _host = echoing(&home, Local::Socket);
        assert_eq!(said_back(&home), "hello");
        assert!(!loopback(&home).exists());
        assert!(open_locally(&home, Local::Socket).is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn with_no_host_there_is_nothing_to_reach() {
        assert!(reach_locally(&folder("nobody")).is_err());
    }

    #[test]
    fn each_other_host_has_a_folder_of_its_own() {
        let home = folder("others");
        assert!(others(&home).is_empty());
        let (first, second) = (HostId("ab12".into()), HostId("../cd34".into()));
        std::fs::create_dir_all(other(&home, &first)).unwrap();
        std::fs::create_dir_all(other(&home, &second)).unwrap();
        assert_eq!(other(&home, &second), home.join("hosts").join("cd34"));
        assert_eq!(others(&home).len(), 2);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn reopening_over_stale_loopback_file_never_exposes_empty_or_partial_json() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let home = folder("atomic-loopback");
        std::fs::create_dir_all(&home).unwrap();
        let dead_port = {
            let dead = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            dead.local_addr().unwrap().port()
        };
        let stale = Loopback { port: dead_port, secret: "00112233445566778899aabbccddeeff".into() };
        write_loopback_atomically(&home, &stale).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let saw_corrupt = Arc::new(AtomicBool::new(false));
        let reader_file = loopback(&home);
        let reader_stop = stop.clone();
        let reader_corrupt = saw_corrupt.clone();
        let reader = std::thread::spawn(move || {
            while !reader_stop.load(Ordering::Relaxed) {
                if let Ok(bytes) = std::fs::read(&reader_file)
                    && serde_json::from_slice::<Loopback>(&bytes).is_err()
                {
                    reader_corrupt.store(true, Ordering::SeqCst);
                    break;
                }
            }
        });

        for _ in 0..25 {
            let door = open_locally(&home, Local::Loopback).expect("reopen over stale loopback");
            drop(door);
            write_loopback_atomically(&home, &stale).unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        let _ = std::fs::remove_dir_all(&home);
        assert!(!saw_corrupt.load(Ordering::SeqCst), "altond.local was observed empty or invalid during open_locally");
    }
}
