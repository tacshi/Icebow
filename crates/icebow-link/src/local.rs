use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Frame, Hello, HostId, Reader, try_encode_wire};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    carrier::{self, Hears, LOCAL_CONNECT_WAIT, Local, Loopback, SAYS_SECRET, Says, same, write_loopback},
    line::Line,
};

pub fn home() -> PathBuf {
    if let Some(home) = std::env::var_os("ICEBOW_HOME") {
        return PathBuf::from(home);
    }
    let user = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    PathBuf::from(user).join(".icebow")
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

#[cfg(unix)]
fn socket(home: &Path) -> PathBuf {
    home.join("icebowd.sock")
}

fn loopback(home: &Path) -> PathBuf {
    home.join("icebowd.local")
}

fn lock_file(home: &Path) -> PathBuf {
    home.join("icebowd.lock")
}

fn ensure_home_dir(home: &Path) -> Result<()> {
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Exclusive process-level lock on `<home>/icebowd.lock` held for the full lifetime of a running
/// host (from before `Host::open` through final `Host::shutdown` and PID cleanup).
pub struct LocalLock {
    file: std::fs::File,
}

/// How long a starting host waits for the lock: [`LocalLock::is_held`] has it for a moment too.
const PASSING_CHECK: Duration = Duration::from_millis(500);

/// Unix keeps a lock for as long as any copy of its open file is around, and a program being started
/// has a copy of every open file until it runs. So closing the file is not enough to let go of it.
impl Drop for LocalLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl LocalLock {
    pub fn acquire(home: &Path) -> Result<Self> {
        ensure_home_dir(home)?;
        let until = Instant::now() + PASSING_CHECK;
        loop {
            match Self::take(home)? {
                Some(lock) => return Ok(lock),
                None if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                None => bail!("An Icebow host is already running here ({}).", home.display()),
            }
        }
    }

    /// `None` while someone else holds the lock.
    fn take(home: &Path) -> Result<Option<Self>> {
        let path = lock_file(home);

        #[cfg(unix)]
        let file = {
            use std::os::unix::{fs::OpenOptionsExt, io::AsRawFd};
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&path)
                .with_context(|| format!("could not open {}", path.display()))?;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.raw_os_error() == Some(libc::EAGAIN) {
                    return Ok(None);
                }
                return Err(err).with_context(|| format!("could not lock {}", path.display()));
            }
            file
        };

        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&path)
            {
                Ok(f) => f,
                Err(err) if err.raw_os_error() == Some(32) || err.raw_os_error() == Some(33) => {
                    return Ok(None);
                }
                Err(err) => return Err(err).with_context(|| format!("could not lock {}", path.display())),
            }
        };

        #[cfg(not(any(unix, windows)))]
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("could not open {}", path.display()))?;

        Ok(Some(Self { file }))
    }

    /// Returns `true` when another process currently holds `<home>/icebowd.lock`.
    /// Never creates `<home>` or `<home>/icebowd.lock` if they do not exist yet.
    pub fn is_held(home: &Path) -> bool {
        let path = lock_file(home);
        if !path.exists() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(&path) else {
                return false;
            };
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                let _ = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
                false
            } else {
                let err = std::io::Error::last_os_error();
                err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.raw_os_error() == Some(libc::EAGAIN)
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            match std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path) {
                Ok(_) => false,
                Err(err) => err.raw_os_error() == Some(32) || err.raw_os_error() == Some(33),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    }
}

struct CleanupPath(Option<PathBuf>);

impl Drop for CleanupPath {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

enum Listener {
    #[cfg(unix)]
    Socket(std::os::unix::net::UnixListener),
    Loopback(std::net::TcpListener, String),
}

pub struct LocalDoor {
    listener: Listener,
    _cleanup: CleanupPath,
    _lock: Option<LocalLock>,
}

fn bind_local_door(home: &Path, how: Local, lock: Option<LocalLock>) -> Result<LocalDoor> {
    if reach_locally_with_timeout(home, Duration::from_millis(500)).is_ok() {
        bail!("An Icebow host is already running here ({}).", home.display())
    }
    #[cfg(unix)]
    let _ = std::fs::remove_file(socket(home));
    match how {
        #[cfg(unix)]
        Local::Socket => {
            let _ = std::fs::remove_file(loopback(home));
            use std::os::unix::fs::PermissionsExt;
            let socket_path = socket(home);
            let listener = std::os::unix::net::UnixListener::bind(&socket_path)
                .with_context(|| format!("could not listen on {}", socket_path.display()))?;
            std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            Ok(LocalDoor {
                listener: Listener::Socket(listener),
                _cleanup: CleanupPath(Some(socket_path)),
                _lock: lock,
            })
        }
        Local::Loopback => {
            let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .context("could not listen on this machine's loopback")?;
            listener.set_nonblocking(true)?;
            let kept = Loopback { port: listener.local_addr()?.port(), secret: carrier::secret() };
            let loopback_path = loopback(home);
            write_loopback(&loopback_path, &kept)?;
            Ok(LocalDoor {
                listener: Listener::Loopback(listener, kept.secret),
                _cleanup: CleanupPath(Some(loopback_path)),
                _lock: lock,
            })
        }
    }
}

pub fn open_locally(home: &Path, how: Local) -> Result<LocalDoor> {
    let lock = LocalLock::acquire(home)?;
    bind_local_door(home, how, Some(lock))
}

/// Binds the local door while the caller holds [`LocalLock`] for the full daemon shutdown lifecycle.
pub fn open_locally_locked(home: &Path, how: Local, _lock: &LocalLock) -> Result<LocalDoor> {
    bind_local_door(home, how, None)
}

/// Resolves the owning PID of the local client connected to `stream` via `GetExtendedTcpTable`.
/// Called while the client is still awaiting the 1-byte handshake acknowledgement so its TCP row
/// is guaranteed to remain `ESTABLISHED` in the kernel table.
#[cfg(windows)]
pub(crate) fn loopback_peer_pid(stream: &tokio::net::TcpStream) -> Option<u32> {
    use std::net::SocketAddr;

    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
        Networking::WinSock::AF_INET,
    };

    let (SocketAddr::V4(server), SocketAddr::V4(client)) = (stream.local_addr().ok()?, stream.peer_addr().ok()?) else {
        return None;
    };
    let client_ip = u32::from_ne_bytes(client.ip().octets());
    let server_ip = u32::from_ne_bytes(server.ip().octets());
    let client_port_be = u32::from(client.port().to_be());
    let server_port_be = u32::from(server.port().to_be());

    let mut byte_len: u32 = 0;
    let first_rc = unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut byte_len,
            0,
            u32::from(AF_INET),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        )
    };
    if first_rc != ERROR_INSUFFICIENT_BUFFER || byte_len == 0 {
        return None;
    }

    let mut buf: Vec<u32> = Vec::new();
    let mut loaded = false;
    for _ in 0..3 {
        let alloc_bytes = (byte_len as usize).saturating_add(4096);
        let words = alloc_bytes.div_ceil(std::mem::size_of::<u32>());
        buf.resize(words, 0);
        byte_len = (words * std::mem::size_of::<u32>()) as u32;
        let rc = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut byte_len,
                0,
                u32::from(AF_INET),
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if rc == NO_ERROR {
            loaded = true;
            break;
        }
        if rc != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
    }
    if !loaded {
        return None;
    }

    let total_bytes = buf.len() * std::mem::size_of::<u32>();
    if total_bytes < std::mem::size_of::<u32>() {
        return None;
    }
    let table_ptr = buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
    let count = unsafe { std::ptr::addr_of!((*table_ptr).dwNumEntries).read() } as usize;
    let rows_offset = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
    let max_rows = total_bytes.saturating_sub(rows_offset) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
    let rows_ptr = unsafe { std::ptr::addr_of!((*table_ptr).table).cast::<MIB_TCPROW_OWNER_PID>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, count.min(max_rows)) };

    for row in rows {
        if row.dwLocalAddr == client_ip
            && (row.dwLocalPort & 0xFFFF) == client_port_be
            && row.dwRemoteAddr == server_ip
            && (row.dwRemotePort & 0xFFFF) == server_port_be
            && row.dwOwningPid != 0
        {
            return Some(row.dwOwningPid);
        }
    }
    None
}

impl LocalDoor {
    pub async fn answer(self, speak: impl Fn(Hears, Says, Option<u32>) + Send + Sync + 'static) -> Result<()> {
        let Self { listener, _cleanup: keep_cleanup, _lock: keep_lock } = self;
        match listener {
            #[cfg(unix)]
            Listener::Socket(listener) => {
                let listener = tokio::net::UnixListener::from_std(listener)?;
                loop {
                    let _ = (&keep_cleanup, &keep_lock);
                    let (stream, _) = match listener.accept().await {
                        Ok(accepted) => accepted,
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    let Ok(cred) = stream.peer_cred() else {
                        continue;
                    };
                    if cred.uid() != unsafe { libc::geteuid() } {
                        continue;
                    }
                    let peer_pid = cred.pid().and_then(|p| u32::try_from(p).ok());
                    let (read, write) = stream.into_split();
                    speak(Box::new(read), Box::new(write), peer_pid);
                }
            }
            Listener::Loopback(listener, secret) => {
                let listener = tokio::net::TcpListener::from_std(listener)?;
                let speak = std::sync::Arc::new(speak);
                let handshakes = std::sync::Arc::new(tokio::sync::Semaphore::new(64));
                loop {
                    let _ = (&keep_cleanup, &keep_lock);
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
                        #[cfg(windows)]
                        let peer_pid = match loopback_peer_pid(&stream) {
                            Some(pid) => Some(pid),
                            None => return,
                        };
                        #[cfg(not(windows))]
                        let peer_pid = None;
                        if stream.write_all(&[1]).await.is_err() {
                            return;
                        }
                        let (read, write) = stream.into_split();
                        speak(Box::new(read), Box::new(write), peer_pid);
                    });
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalHostState {
    /// No local host is listening or holding `icebowd.lock`.
    Absent,
    /// A local host accepted a connection and completed the `Hello` handshake.
    Alive,
    /// `icebowd.lock` is held or a local socket accepted a connection, yet the host failed to
    /// answer `Hello` within the probe timeout (still starting/shutting down, or deadlocked).
    Unresponsive,
}

fn reach_locally_with_timeout(home: &Path, handshake_timeout: Duration) -> std::io::Result<Line> {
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
    let mut stream = TcpStream::connect_timeout(&target, handshake_timeout.min(LOCAL_CONNECT_WAIT))?;
    stream.set_read_timeout(Some(handshake_timeout))?;
    stream.set_write_timeout(Some(handshake_timeout))?;
    stream.write_all(kept.secret.as_bytes())?;
    let mut taken = [0];
    stream.read_exact(&mut taken)?;
    if taken[0] != 1 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not an Icebow host"));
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

pub fn reach_locally(home: &Path) -> std::io::Result<Line> {
    reach_locally_with_timeout(home, SAYS_SECRET)
}

/// Probes the local host by completing an application-level `Hello` exchange within `timeout`.
/// Distinguishes a live daemon (`Alive`) from no daemon (`Absent`) and a wedged/starting/shutting
/// down daemon (`Unresponsive`).
pub fn probe_local_host(home: &Path, timeout: Duration) -> LocalHostState {
    let probe_stream = |read: &mut dyn Read, write: &mut dyn Write| -> bool {
        let Ok(value) = serde_json::to_value(Frame::Hello(Hello::ours(env!("CARGO_PKG_VERSION")))) else {
            return false;
        };
        let Ok(bytes) = try_encode_wire(&value, false) else { return false };
        if write.write_all(&bytes).is_err() {
            return false;
        }
        let mut reader = Reader::default();
        let mut buf = [0u8; 4096];
        loop {
            match reader.next_frame() {
                Ok(Some(value)) => return matches!(serde_json::from_value::<Frame>(value), Ok(Frame::Hello(_))),
                Ok(None) => {}
                Err(_) => return false,
            }
            match read.read(&mut buf) {
                Ok(0) | Err(_) => return false,
                Ok(n) => reader.feed(&buf[..n]),
            }
        }
    };

    #[cfg(unix)]
    if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket(home)) {
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        if let Ok(mut writer) = stream.try_clone() {
            let ok = probe_stream(&mut stream, &mut writer);
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return if ok { LocalHostState::Alive } else { LocalHostState::Unresponsive };
        }
        return LocalHostState::Unresponsive;
    }

    if let Ok(bytes) = std::fs::read(loopback(home))
        && let Ok(kept) = serde_json::from_slice::<Loopback>(&bytes)
    {
        let target = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, kept.port));
        if let Ok(mut stream) = TcpStream::connect_timeout(&target, timeout.min(LOCAL_CONNECT_WAIT)) {
            let _ = stream.set_read_timeout(Some(timeout));
            let _ = stream.set_write_timeout(Some(timeout));
            let secret_ok = stream.write_all(kept.secret.as_bytes()).is_ok() && {
                let mut taken = [0];
                stream.read_exact(&mut taken).is_ok() && taken[0] == 1
            };
            if secret_ok && let Ok(mut writer) = stream.try_clone() {
                let ok = probe_stream(&mut stream, &mut writer);
                let _ = stream.shutdown(std::net::Shutdown::Both);
                return if ok { LocalHostState::Alive } else { LocalHostState::Unresponsive };
            }
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return if LocalLock::is_held(home) { LocalHostState::Unresponsive } else { LocalHostState::Absent };
        }
    }

    if LocalLock::is_held(home) { LocalHostState::Unresponsive } else { LocalHostState::Absent }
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
        write_loopback(&loopback(&home), &stale).unwrap();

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
            write_loopback(&loopback(&home), &stale).unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        let _ = std::fs::remove_dir_all(&home);
        assert!(!saw_corrupt.load(Ordering::SeqCst), "icebowd.local was observed empty or invalid during open_locally");
    }

    #[test]
    fn lockfile_prevents_racing_open_locally_from_clobbering_live_door_and_releases_on_drop() {
        let home = folder("lock-race");
        // Even before `door.answer(...)` starts serving handshakes on loopback, `icebowd.lock`
        // must block a second `open_locally` from overwriting `icebowd.local` (or unlinking `icebowd.sock`).
        let first = open_locally(&home, Local::Loopback).expect("first open_locally");
        let original = std::fs::read(loopback(&home)).expect("icebowd.local written");
        assert!(open_locally(&home, Local::Loopback).is_err(), "racing open_locally must fail while lock held");
        assert_eq!(std::fs::read(loopback(&home)).unwrap(), original, "icebowd.local must not be overwritten");
        #[cfg(unix)]
        assert!(open_locally(&home, Local::Socket).is_err(), "racing Socket open_locally must also fail");

        drop(first);
        let second = open_locally(&home, Local::Loopback).expect("reopen after LocalDoor dropped");
        drop(second);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_dropped_lock_is_free_at_once_even_while_a_starting_program_has_a_copy_of_its_file() {
        let home = folder("copied");
        let lock = LocalLock::acquire(&home).unwrap();
        #[cfg(unix)]
        let _copy = lock.file.try_clone().unwrap();
        drop(lock);
        assert!(LocalLock::take(&home).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_host_starts_while_someone_checks_whether_one_runs() {
        let home = folder("checked");
        let check = LocalLock::acquire(&home).unwrap();
        let checking = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            drop(check);
        });
        assert!(LocalLock::acquire(&home).is_ok(), "a check is over in a moment, so a host waits for it");
        checking.join().unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn open_locally_locked_cleans_door_on_drop_while_lock_stays_held_until_explicit_drop() {
        let home = folder("locked-shutdown");
        assert!(!LocalLock::is_held(&home));
        let lock = LocalLock::acquire(&home).expect("acquire lock");
        assert!(LocalLock::is_held(&home));
        assert_eq!(probe_local_host(&home, Duration::from_millis(150)), LocalHostState::Unresponsive);

        let door = open_locally_locked(&home, Local::Loopback, &lock).expect("bind locked door");
        assert!(loopback(&home).exists());
        // Dropping the door removes `icebowd.local`, while `lock` keeps concurrent hosts out.
        drop(door);
        assert!(!loopback(&home).exists(), "dropping LocalDoor must remove stale loopback file");
        assert!(LocalLock::is_held(&home), "caller's LocalLock must stay held during teardown");
        assert!(open_locally(&home, Local::Loopback).is_err(), "new host must not start while lock held");

        drop(lock);
        assert!(!LocalLock::is_held(&home));
        assert_eq!(probe_local_host(&home, Duration::from_millis(150)), LocalHostState::Absent);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(windows)]
    #[test]
    fn loopback_door_identifies_connecting_peer_pid_on_windows() {
        let home = folder("peer-pid-win");
        let door = open_locally(&home, Local::Loopback).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        runtime.spawn(door.answer(move |_hears, _says, pid| {
            let _ = tx.send(pid);
        }));
        let line = reach_locally(&home).expect("reach loopback door");
        let observed = rx.recv_timeout(Duration::from_secs(2)).expect("peer_pid delivered");
        assert_eq!(observed, Some(std::process::id()), "LocalDoor must identify connecting client PID on Windows");
        drop(line);
        drop(runtime);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn probe_local_host_distinguishes_absent_unresponsive_and_alive_on_unix() {
        let home = folder("probe-unix");
        assert_eq!(probe_local_host(&home, Duration::from_millis(150)), LocalHostState::Absent);

        // Bind a Unix socket that accepts into backlog but never sends Hello (simulates a deadlocked icebowd).
        std::fs::create_dir_all(&home).unwrap();
        let hung = std::os::unix::net::UnixListener::bind(socket(&home)).unwrap();
        assert_eq!(probe_local_host(&home, Duration::from_millis(150)), LocalHostState::Unresponsive);
        drop(hung);
        let _ = std::fs::remove_file(socket(&home));

        // Now serve a Hello response.
        let door = open_locally(&home, Local::Socket).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        runtime.spawn(door.answer(|mut hears, mut says, _| {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = hears.read(&mut buf).await;
                let value = serde_json::to_value(Frame::Hello(Hello::ours("test"))).unwrap();
                let bytes = try_encode_wire(&value, false).unwrap();
                let _ = says.write_all(&bytes).await;
            });
        }));
        assert_eq!(probe_local_host(&home, Duration::from_secs(1)), LocalHostState::Alive);
        drop(runtime);
        let _ = std::fs::remove_dir_all(&home);
    }
}
