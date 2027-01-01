//! The control door of this computer's own host, which its programs go in by.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use icebow_proto::{Frame, Hello, Reader, try_encode_wire};

use super::{
    entrance::{Entrance, Hears, Local, Opened, SAYS, Says},
    line::Line,
};
use crate::private::{self, Lock};

fn entrance(home: &Path) -> Entrance {
    Entrance { socket: home.join("icebowd.sock"), loopback: home.join("icebowd.local") }
}

fn lock_file(home: &Path) -> PathBuf {
    home.join("icebowd.lock")
}

/// Exclusive process-level lock on `<home>/icebowd.lock` held for the full lifetime of a running
/// host (from before `Host::open` through final `Host::shutdown` and PID cleanup).
pub struct LocalLock {
    _held: Lock,
}

/// How long a starting host waits for the lock: [`LocalLock::is_held`] has it for a moment too.
const PASSING_CHECK: Duration = Duration::from_millis(500);

impl LocalLock {
    pub fn acquire(home: &Path) -> Result<Self> {
        private::make_folder(home)?;
        let until = Instant::now() + PASSING_CHECK;
        loop {
            match Lock::take(&lock_file(home))? {
                Some(held) => return Ok(Self { _held: held }),
                None if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                None => bail!("An Icebow host is already running here ({}).", home.display()),
            }
        }
    }

    /// Returns `true` when another process currently holds `<home>/icebowd.lock`.
    /// Never creates `<home>` or `<home>/icebowd.lock` if they do not exist yet.
    pub fn is_held(home: &Path) -> bool {
        Lock::is_held(&lock_file(home))
    }
}

pub struct LocalDoor {
    opened: Opened,
    lock: Option<LocalLock>,
}

impl LocalDoor {
    pub async fn answer(self, speak: impl Fn(Hears, Says, Option<u32>) + Send + Sync + 'static) -> Result<()> {
        let Self { opened, lock: _lock } = self;
        opened.answer(|_| true, speak).await
    }
}

pub fn open_locally(home: &Path, how: Local) -> Result<LocalDoor> {
    let lock = LocalLock::acquire(home)?;
    Ok(LocalDoor { opened: open(home, how)?, lock: Some(lock) })
}

/// Binds the local door while the caller holds [`LocalLock`] for the full daemon shutdown lifecycle.
pub fn open_locally_locked(home: &Path, how: Local, _lock: &LocalLock) -> Result<LocalDoor> {
    Ok(LocalDoor { opened: open(home, how)?, lock: None })
}

fn open(home: &Path, how: Local) -> Result<Opened> {
    // An earlier version may run here, which has no lock.
    if entrance(home).enter(Duration::from_millis(500)).is_ok() {
        bail!("An Icebow host is already running here ({}).", home.display())
    }
    entrance(home).open(how)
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

pub fn reach_locally(home: &Path) -> std::io::Result<Line> {
    Line::inside(entrance(home).enter(SAYS)?, None)
}

/// Probes the local host by completing an application-level `Hello` exchange within `timeout`.
/// Distinguishes a live daemon (`Alive`) from no daemon (`Absent`) and a wedged/starting/shutting
/// down daemon (`Unresponsive`).
pub fn probe_local_host(home: &Path, timeout: Duration) -> LocalHostState {
    match entrance(home).enter(timeout) {
        Ok(mut inside) => {
            let greets = says_hello(&mut inside);
            inside.leave();
            if greets { LocalHostState::Alive } else { LocalHostState::Unresponsive }
        }
        Err(_) if LocalLock::is_held(home) => LocalHostState::Unresponsive,
        Err(_) => LocalHostState::Absent,
    }
}

/// Whether the host at the other end answers a `Hello` with its own.
fn says_hello(host: &mut (impl Read + Write)) -> bool {
    let Ok(ours) = serde_json::to_value(Frame::Hello(Hello::ours(env!("CARGO_PKG_VERSION")))) else { return false };
    let Ok(bytes) = try_encode_wire(&ours, false) else { return false };
    if host.write_all(&bytes).is_err() {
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
        match host.read(&mut buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => reader.feed(&buf[..n]),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpStream};

    #[cfg(unix)]
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::private::TestHome;

    fn loopback(home: &Path) -> PathBuf {
        entrance(home).loopback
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
    fn a_host_hears_of_every_connection_that_is_hung_up() {
        const AT_ONCE: usize = 16;
        const EACH: usize = 40;
        let home = TestHome::new("hung-up");
        let door = open_locally(&home, Local::Loopback).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (tells, ended) = std::sync::mpsc::channel();
        runtime.spawn(door.answer(move |mut hears, mut says, _| {
            let tells = tells.clone();
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut hears, &mut says).await;
                let _ = tells.send(());
            });
        }));
        let hang_up = || {
            let line = reach_locally(&home).unwrap();
            (line.hang_up)();
            line
        };
        // Each line is kept, so that hanging up is all that ends it.
        let lines: Vec<Line> = std::thread::scope(|scope| {
            let many = || (0..EACH).map(|_| hang_up()).collect::<Vec<_>>();
            let callers: Vec<_> = (0..AT_ONCE).map(|_| scope.spawn(many)).collect();
            callers.into_iter().flat_map(|caller| caller.join().unwrap()).collect()
        });
        let heard = lines.iter().take_while(|_| ended.recv_timeout(Duration::from_secs(5)).is_ok()).count();
        assert_eq!(heard, lines.len(), "the host still waits for some that were hung up");
    }

    #[test]
    fn a_host_on_loopback_answers_whoever_can_read_its_folder_and_nobody_else() {
        let home = TestHome::new("loopback");
        let _host = echoing(&home, Local::Loopback);
        assert_eq!(said_back(&home), "hello");
        assert!(open_locally(&home, Local::Loopback).is_err());
        let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(loopback(&home)).unwrap()).unwrap();
        let port = u16::try_from(kept["port"].as_u64().unwrap()).unwrap();
        let mut stranger = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stranger.write_all("0".repeat(kept["secret"].as_str().unwrap().len()).as_bytes()).unwrap();
        let mut taken = [0];
        assert!(!matches!(stranger.read(&mut taken), Ok(1)), "a stranger was taken");
    }

    #[cfg(unix)]
    #[test]
    fn a_host_on_a_socket_answers_and_leaves_no_loopback_door() {
        let home = TestHome::new("socket");
        let _host = echoing(&home, Local::Socket);
        assert_eq!(said_back(&home), "hello");
        assert!(!loopback(&home).exists());
        assert!(open_locally(&home, Local::Socket).is_err());
    }

    #[test]
    fn with_no_host_there_is_nothing_to_reach() {
        assert!(reach_locally(&TestHome::new("nobody")).is_err());
    }

    #[test]
    fn reopening_over_stale_loopback_file_never_exposes_empty_or_partial_json() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let home = TestHome::new("atomic-loopback");
        let dead_port = {
            let dead = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            dead.local_addr().unwrap().port()
        };
        let stale = serde_json::json!({ "port": dead_port, "secret": "00112233445566778899aabbccddeeff" }).to_string();
        private::write(&loopback(&home), stale.as_bytes()).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let saw_corrupt = Arc::new(AtomicBool::new(false));
        let reader_file = loopback(&home);
        let reader_stop = stop.clone();
        let reader_corrupt = saw_corrupt.clone();
        let reader = std::thread::spawn(move || {
            while !reader_stop.load(Ordering::Relaxed) {
                if let Ok(bytes) = std::fs::read(&reader_file)
                    && serde_json::from_slice::<serde_json::Value>(&bytes).is_err()
                {
                    reader_corrupt.store(true, Ordering::SeqCst);
                    break;
                }
            }
        });

        for _ in 0..25 {
            let door = open_locally(&home, Local::Loopback).expect("reopen over stale loopback");
            drop(door);
            private::write(&loopback(&home), stale.as_bytes()).unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        assert!(!saw_corrupt.load(Ordering::SeqCst), "icebowd.local was observed empty or invalid during open_locally");
    }

    #[test]
    fn lockfile_prevents_racing_open_locally_from_clobbering_live_door_and_releases_on_drop() {
        let home = TestHome::new("lock-race");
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
    }

    #[test]
    fn a_host_starts_while_someone_checks_whether_one_runs() {
        let home = TestHome::new("checked");
        let check = LocalLock::acquire(&home).unwrap();
        let checking = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            drop(check);
        });
        assert!(LocalLock::acquire(&home).is_ok(), "a check is over in a moment, so a host waits for it");
        checking.join().unwrap();
    }

    #[test]
    fn open_locally_locked_cleans_door_on_drop_while_lock_stays_held_until_explicit_drop() {
        let home = TestHome::new("locked-shutdown");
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
    }

    #[cfg(windows)]
    #[test]
    fn loopback_door_identifies_connecting_peer_pid_on_windows() {
        let home = TestHome::new("peer-pid-win");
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
    }

    #[cfg(unix)]
    #[test]
    fn probe_local_host_distinguishes_absent_unresponsive_and_alive_on_unix() {
        let home = TestHome::new("probe-unix");
        assert_eq!(probe_local_host(&home, Duration::from_millis(150)), LocalHostState::Absent);

        // Bind a Unix socket that accepts into backlog but never sends Hello (simulates a deadlocked icebowd).
        let hung = std::os::unix::net::UnixListener::bind(entrance(&home).socket).unwrap();
        assert_eq!(probe_local_host(&home, Duration::from_millis(150)), LocalHostState::Unresponsive);
        drop(hung);
        let _ = std::fs::remove_file(entrance(&home).socket);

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
    }
}
