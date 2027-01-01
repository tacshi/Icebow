//! An entrance for this user's programs on this computer alone: a Unix socket, or a port on loopback behind
//! a secret that only this user can read. The host's control door and its peer bridge each are one.

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

use crate::{constant_time_eq, private};

/// The two halves of a byte stream as the link hands them around: what a far side says, and where
/// to say things to it.
pub type Hears = Box<dyn AsyncRead + Unpin + Send>;
pub type Says = Box<dyn AsyncWrite + Unpin + Send>;

/// How this computer's local doors (the host's control door and its peer bridge) open: on a Unix
/// socket, or on loopback behind a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Local {
    #[cfg(unix)]
    Socket,
    Loopback,
}

impl Local {
    pub fn of_this_machine() -> Local {
        #[cfg(unix)]
        if std::env::var_os("ICEBOW_LOCAL").is_none_or(|asked| asked != "loopback") {
            return Local::Socket;
        }
        Local::Loopback
    }
}

/// How long a program waits for a port on loopback to take it.
const TAKES: Duration = Duration::from_millis(500);

/// How long either side waits for the other to say its part before anything else is said.
pub(super) const SAYS: Duration = Duration::from_secs(5);

/// How many may be saying the secret at the same time.
const ASKING: usize = 64;

#[derive(Serialize, Deserialize)]
struct Loopback {
    port: u16,
    secret: String,
}

/// Where an entrance is: at its socket, or else where its file for loopback says.
pub(super) struct Entrance {
    pub(super) socket: PathBuf,
    pub(super) loopback: PathBuf,
}

impl Entrance {
    pub(super) fn open(self, how: Local) -> Result<Opened> {
        let _ = std::fs::remove_file(&self.socket);
        match how {
            #[cfg(unix)]
            Local::Socket => {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::remove_file(&self.loopback);
                let listener = UnixListener::bind(&self.socket)
                    .with_context(|| format!("could not listen on {}", self.socket.display()))?;
                let file = Removed(self.socket);
                std::fs::set_permissions(&file.0, std::fs::Permissions::from_mode(0o600))?;
                listener.set_nonblocking(true)?;
                Ok(Opened { listener: Listener::Socket(listener), file })
            }
            Local::Loopback => {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                    .context("could not listen on this machine's loopback")?;
                listener.set_nonblocking(true)?;
                let kept = Loopback { port: listener.local_addr()?.port(), secret: private::secret() };
                private::write(&self.loopback, &serde_json::to_vec(&kept)?)?;
                Ok(Opened { listener: Listener::Loopback(listener, kept.secret.into()), file: Removed(self.loopback) })
            }
        }
    }

    /// Goes in. What is heard and said there may take `patience` at first (see [`Inside::waits`]).
    pub(super) fn enter(&self, patience: Duration) -> io::Result<Inside> {
        #[cfg(unix)]
        if let Ok(stream) = UnixStream::connect(&self.socket) {
            let inside = Inside::Socket(stream);
            inside.waits(Some(patience), patience)?;
            return Ok(inside);
        }
        let (at, secret) = self.kept()?;
        let mut inside = Inside::Loopback(Arc::new(TcpStream::connect_timeout(&at, patience.min(TAKES))?));
        inside.waits(Some(patience), patience)?;
        inside.write_all(secret.as_bytes())?;
        let mut taken = [0];
        inside.read_exact(&mut taken)?;
        if taken == [1] { Ok(inside) } else { Err(not_ours()) }
    }

    /// As [`Self::enter`], for what does not wait for it.
    pub(super) async fn enter_async(&self) -> io::Result<(Hears, Says)> {
        #[cfg(unix)]
        if let Ok(stream) = tokio::net::UnixStream::connect(&self.socket).await {
            let (hears, says) = stream.into_split();
            return Ok((Box::new(hears), Box::new(says)));
        }
        let (at, secret) = self.kept()?;
        let mut stream = timeout(TAKES, tokio::net::TcpStream::connect(at)).await??;
        timeout(SAYS, stream.write_all(secret.as_bytes())).await??;
        let mut taken = [0];
        timeout(SAYS, stream.read_exact(&mut taken)).await??;
        if taken != [1] {
            return Err(not_ours());
        }
        let (hears, says) = stream.into_split();
        Ok((Box::new(hears), Box::new(says)))
    }

    fn kept(&self) -> io::Result<(SocketAddr, String)> {
        let Loopback { port, secret } = serde_json::from_slice(&std::fs::read(&self.loopback)?)?;
        Ok((SocketAddr::from((Ipv4Addr::LOCALHOST, port)), secret))
    }
}

fn not_ours() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "not an Icebow host")
}

/// A file that goes with what it belongs to.
struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

enum Listener {
    #[cfg(unix)]
    Socket(UnixListener),
    Loopback(TcpListener, Arc<str>),
}

pub(super) struct Opened {
    listener: Listener,
    file: Removed,
}

impl Opened {
    /// Lets in each of this user's programs whose process `allows` admits, and gives it to `take`. What
    /// process that is may not be known.
    pub(super) async fn answer(
        self,
        allows: impl Fn(Option<u32>) -> bool + Send + Sync + 'static,
        take: impl Fn(Hears, Says, Option<u32>) + Send + Sync + 'static,
    ) -> Result<()> {
        let Self { listener, file: _file } = self;
        match listener {
            #[cfg(unix)]
            Listener::Socket(listener) => {
                let listener = tokio::net::UnixListener::from_std(listener)?;
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    let Ok(who) = stream.peer_cred() else { continue };
                    let process = who.pid().and_then(|pid| u32::try_from(pid).ok());
                    if who.uid() == unsafe { libc::geteuid() } && allows(process) {
                        let (hears, says) = stream.into_split();
                        take(Box::new(hears), Box::new(says), process);
                    }
                }
            }
            Listener::Loopback(listener, secret) => {
                let listener = tokio::net::TcpListener::from_std(listener)?;
                let (allows, take) = (Arc::new(allows), Arc::new(take));
                let asking = Arc::new(tokio::sync::Semaphore::new(ASKING));
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    let Ok(asks) = Arc::clone(&asking).try_acquire_owned() else { continue };
                    let (allows, take, secret) = (Arc::clone(&allows), Arc::clone(&take), Arc::clone(&secret));
                    tokio::spawn(async move {
                        let let_in = let_in(stream, &secret, &*allows).await;
                        drop(asks);
                        if let Some((stream, process)) = let_in {
                            let (hears, says) = stream.into_split();
                            take(Box::new(hears), Box::new(says), process);
                        }
                    });
                }
            }
        }
    }
}

/// `stream` and the process at its other end, once that has said `secret` and is one that `allows` admits.
async fn let_in(
    mut stream: tokio::net::TcpStream,
    secret: &str,
    allows: &(impl Fn(Option<u32>) -> bool + Sync),
) -> Option<(tokio::net::TcpStream, Option<u32>)> {
    let mut said = vec![0; secret.len()];
    timeout(SAYS, stream.read_exact(&mut said)).await.ok()?.ok()?;
    if !constant_time_eq(&said, secret.as_bytes()) {
        return None;
    }
    #[cfg(windows)]
    let process = Some(loopback_peer_pid(&stream)?);
    #[cfg(not(windows))]
    let process = None;
    if !allows(process) {
        return None;
    }
    stream.write_all(&[1]).await.ok()?;
    Some((stream, process))
}

/// A program's end of what it holds once it is let in.
pub(super) enum Inside {
    #[cfg(unix)]
    Socket(UnixStream),
    /// One socket shared across reading, writing, and hanging up. Windows takes a `try_clone` copy
    /// of a socket that connected only just now for one that is not connected (`WSAENOTCONN`), and
    /// then refuses to hang it up.
    Loopback(Arc<TcpStream>),
}

impl Inside {
    /// Has what is heard and said from now on take so long at most.
    pub(super) fn waits(&self, hears: Option<Duration>, says: Duration) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Socket(stream) => stream.set_read_timeout(hears).and(stream.set_write_timeout(Some(says))),
            Self::Loopback(stream) => stream.set_read_timeout(hears).and(stream.set_write_timeout(Some(says))),
        }
    }

    pub(super) fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            #[cfg(unix)]
            Self::Socket(stream) => Self::Socket(stream.try_clone()?),
            Self::Loopback(stream) => Self::Loopback(Arc::clone(stream)),
        })
    }

    /// Ends it, also for its clones.
    pub(super) fn leave(&self) {
        let _ = match self {
            #[cfg(unix)]
            Self::Socket(stream) => stream.shutdown(Shutdown::Both),
            Self::Loopback(stream) => stream.shutdown(Shutdown::Both),
        };
    }
}

impl Read for Inside {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Socket(stream) => stream.read(into),
            Self::Loopback(stream) => (&**stream).read(into),
        }
    }
}

impl Write for Inside {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Socket(stream) => stream.write(bytes),
            Self::Loopback(stream) => (&**stream).write(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Socket(stream) => stream.flush(),
            Self::Loopback(stream) => (&**stream).flush(),
        }
    }
}

/// Resolves the owning PID of the local client connected to `stream` via `GetExtendedTcpTable`.
/// Called while the client is still awaiting the 1-byte handshake acknowledgement so its TCP row
/// is guaranteed to remain `ESTABLISHED` in the kernel table.
#[cfg(windows)]
fn loopback_peer_pid(stream: &tokio::net::TcpStream) -> Option<u32> {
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
