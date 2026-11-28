//! Where a host keeps its files, and how its own screen reaches it on the same machine.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use mayfly_proto::HostId;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    carrier,
    dial::Line,
    listen::{Hears, Says},
};

/// Mayfly's folder on this machine: `~/.mayfly`, or what `MAYFLY_HOME` names.
pub fn home() -> PathBuf {
    if let Some(home) = std::env::var_os("MAYFLY_HOME") {
        return PathBuf::from(home);
    }
    let user = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    PathBuf::from(user).join(".mayfly")
}

/// What a person calls this machine: the name its owner gave it, as the system shows it, or
/// else its name on the network without the domain. `None` where the system tells an app
/// neither: a phone keeps the name its owner gave it to itself. The system is asked once.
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

/// The folder a device keeps for one more host, beside the one it has in `home` itself: its
/// key for that host, and where the host was reached. A computer that is a host has one for
/// each other computer it sees; a phone has one for each host after its first.
pub fn other(home: &Path, host: &HostId) -> PathBuf {
    // A host's id is its key, in letters and digits: a folder's name as it is.
    let name: String = host.0.chars().filter(char::is_ascii_alphanumeric).collect();
    home.join("hosts").join(name)
}

/// The folders kept under `home` for other hosts, in the order they were made.
pub fn others(home: &Path) -> Vec<PathBuf> {
    let Ok(kept) = std::fs::read_dir(home.join("hosts")) else { return Vec::new() };
    let made = |folder: &PathBuf| std::fs::metadata(folder).and_then(|about| about.created().or(about.modified())).ok();
    let mut folders: Vec<PathBuf> = kept.flatten().map(|entry| entry.path()).filter(|folder| folder.is_dir()).collect();
    folders.sort_by_key(|folder| (made(folder), folder.clone()));
    folders
}

/// How a host and its own screen speak on one machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Local {
    /// A socket in the host's folder, which only this machine's user can open.
    #[cfg(unix)]
    Socket,
    /// A port on this machine's loopback, and a secret kept in the host's folder that whoever
    /// connects says first: for a machine that has no such sockets.
    Loopback,
}

impl Local {
    /// What this machine uses: a socket where it has them. `MAYFLY_LOCAL=loopback` asks for
    /// the other, to try it on a machine where both work.
    pub fn of_this_machine() -> Local {
        #[cfg(unix)]
        if std::env::var_os("MAYFLY_LOCAL").is_none_or(|asked| asked != "loopback") {
            return Local::Socket;
        }
        Local::Loopback
    }
}

/// The daemon's local socket inside `home`. Only this machine's user can reach it.
#[cfg(unix)]
fn socket(home: &Path) -> PathBuf {
    home.join("mayflyd.sock")
}

/// Where a host on loopback says how to reach it: only this machine's user can read it.
fn loopback(home: &Path) -> PathBuf {
    home.join("mayflyd.local")
}

/// What that file holds.
#[derive(Debug, Serialize, Deserialize)]
struct Loopback {
    port: u16,
    secret: String,
}

/// How long a connection on loopback has to say the secret.
const SAYS_SECRET: Duration = Duration::from_secs(5);

/// Whether two secrets are the same, taking as long whether they are or not.
fn same(given: &[u8], kept: &[u8]) -> bool {
    given.len() == kept.len() && given.iter().zip(kept).fold(0, |differs, (a, b)| differs | (a ^ b)) == 0
}

enum Listener {
    #[cfg(unix)]
    Socket(std::os::unix::net::UnixListener),
    Loopback(std::net::TcpListener, String),
}

/// A host's door for its own screen, open from when it is made. Nothing is answered until
/// [`LocalDoor::answer`] runs.
pub struct LocalDoor(Listener);

/// Opens the door in `home` for the host's own screen. Fails if a host already answers there.
/// The folder is made, and kept for this machine's user alone.
pub fn open_locally(home: &Path, how: Local) -> Result<LocalDoor> {
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))?;
    }
    if reach_locally(home).is_ok() {
        bail!("A Mayfly host is already running here ({}).", home.display())
    }
    // What is left names a door nobody answers at: a daemon that did not stop cleanly.
    let _ = std::fs::remove_file(loopback(home));
    #[cfg(unix)]
    let _ = std::fs::remove_file(socket(home));
    match how {
        #[cfg(unix)]
        Local::Socket => {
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
            let file = loopback(home);
            // Made empty and closed to others before the secret is written into it.
            std::fs::write(&file, "").with_context(|| format!("could not write {}", file.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
            }
            std::fs::write(&file, serde_json::to_vec(&kept)?)?;
            Ok(LocalDoor(Listener::Loopback(listener, kept.secret)))
        }
    }
}

impl LocalDoor {
    /// Answers the host's own screen until this is dropped: `speak` is given each connection
    /// that may speak. Call it inside the host's runtime.
    pub async fn answer(self, speak: impl Fn(Hears, Says) + Send + Sync + 'static) -> Result<()> {
        match self.0 {
            #[cfg(unix)]
            Listener::Socket(listener) => {
                let listener = tokio::net::UnixListener::from_std(listener)?;
                loop {
                    let (stream, _) = listener.accept().await?;
                    let (read, write) = stream.into_split();
                    speak(Box::new(read), Box::new(write));
                }
            }
            Listener::Loopback(listener, secret) => {
                let listener = tokio::net::TcpListener::from_std(listener)?;
                let speak = std::sync::Arc::new(speak);
                loop {
                    let (mut stream, _) = listener.accept().await?;
                    let (speak, secret) = (speak.clone(), secret.clone());
                    // Any program on this machine can open the port. Only one that can read
                    // the host's folder knows what to say first.
                    tokio::spawn(async move {
                        let mut said = vec![0; secret.len()];
                        let heard = tokio::time::timeout(SAYS_SECRET, stream.read_exact(&mut said)).await;
                        if !matches!(heard, Ok(Ok(_))) || !same(&said, secret.as_bytes()) {
                            return;
                        }
                        if stream.write_all(&[1]).await.is_err() {
                            return;
                        }
                        let (read, write) = stream.into_split();
                        speak(Box::new(read), Box::new(write));
                    });
                }
            }
        }
    }
}

/// A line to the host on this machine whose folder is `home`, as halves that block. It
/// tunnels nothing: a result's port on this machine is already here.
pub fn reach_locally(home: &Path) -> std::io::Result<Line> {
    #[cfg(unix)]
    if let Ok(stream) = std::os::unix::net::UnixStream::connect(socket(home)) {
        let (write, end) = (stream.try_clone()?, stream.try_clone()?);
        return Ok(Line {
            read: Box::new(stream),
            write: Box::new(write),
            hang_up: Box::new(move || drop(end.shutdown(std::net::Shutdown::Both))),
            tunnel: Box::new(|_, _| false),
        });
    }
    let kept: Loopback = serde_json::from_slice(&std::fs::read(loopback(home))?)?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, kept.port))?;
    stream.set_read_timeout(Some(SAYS_SECRET))?;
    stream.write_all(kept.secret.as_bytes())?;
    let mut taken = [0];
    stream.read_exact(&mut taken)?;
    stream.set_read_timeout(None)?;
    let (write, end) = (stream.try_clone()?, stream.try_clone()?);
    Ok(Line {
        read: Box::new(stream),
        write: Box::new(write),
        hang_up: Box::new(move || drop(end.shutdown(std::net::Shutdown::Both))),
        tunnel: Box::new(|_, _| false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-local-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    /// A door that says back what it hears, on a runtime of its own until the test ends.
    fn echoing(home: &Path, how: Local) -> tokio::runtime::Runtime {
        let door = open_locally(home, how).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        runtime.spawn(door.answer(|mut hears, mut says| {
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
        // A second host has no place there while the first answers.
        assert!(open_locally(&home, Local::Loopback).is_err());
        // The port is open to every program on the machine. One that does not know the
        // secret is told nothing, and is not taken.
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
        // A name that is not a key's cannot leave the folder.
        assert_eq!(other(&home, &second), home.join("hosts").join("cd34"));
        assert_eq!(others(&home).len(), 2);
        let _ = std::fs::remove_dir_all(&home);
    }
}
