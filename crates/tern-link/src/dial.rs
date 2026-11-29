//! A device's line to its host over the link: the control stream as two ordinary halves that
//! block, for a connection keeper that reads on a thread of its own. The link itself runs on a
//! runtime this crate keeps; nothing of it shows through.

use std::{
    io::{Read, Write},
    path::Path,
    sync::{OnceLock, mpsc},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tern_proto::{DeviceId, HostId};

use crate::carrier::{ALPN, Open, address, endpoint, id_of, identity, relays_of, send_open};

/// How long a host is given to answer a dial.
const PATIENCE: Duration = Duration::from_secs(8);

/// Why a device has no line to a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialError {
    /// It is paired with no host: it never was, or the host it was paired with has removed it.
    Unpaired,
    /// The host did not answer where it was last known to be.
    Unreachable,
    /// This device did not get as far as dialing: it could not keep its key, or could not open
    /// its own end of the link. Why, in words a person can read.
    Device(String),
}

/// The host a device paired with, kept between runs: who it is, and where it was reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Paired {
    host: HostId,
    reach: Vec<String>,
}

fn kept(home: &Path) -> std::path::PathBuf {
    home.join("host.json")
}

/// Whether the device whose folder is `home` has a host: it paired, and was not let go.
pub fn paired(home: &Path) -> bool {
    kept(home).is_file()
}

/// Which host the device whose folder is `home` is paired with, if it is paired.
pub fn host_of(home: &Path) -> Option<HostId> {
    let kept = std::fs::read(kept(home)).ok()?;
    serde_json::from_slice::<Paired>(&kept).ok().map(|paired| paired.host)
}

/// Who the host that keeps its folder at `home` is on the link, if one has run there: on a
/// computer that is a host, its own.
pub fn own_host(home: &Path) -> Option<HostId> {
    let key = home.join("host.key");
    key.is_file().then(|| id_of(&key).ok().map(HostId)).flatten()
}

/// Where the host of the device whose folder is `home` was last reached, if it is paired.
pub fn reach_of(home: &Path) -> Vec<String> {
    let Ok(kept) = std::fs::read(kept(home)) else { return Vec::new() };
    serde_json::from_slice::<Paired>(&kept).map(|paired| paired.reach).unwrap_or_default()
}

/// Who the device whose folder is `home` is to its host: its key there, made the first time it
/// is asked for. No host is kept: this is for a device about to be vouched for by another of
/// that person's computers (`pair_with` then keeps the host).
pub fn device_of(home: &Path) -> anyhow::Result<DeviceId> {
    Ok(DeviceId(id_of(&home.join("device.key"))?))
}

/// Where a device keeps what its host called itself last, beside the host it paired with.
fn named(home: &Path) -> std::path::PathBuf {
    home.join("host.name")
}

/// What the host of the device whose folder is `home` called itself when it was last heard.
pub fn host_name(home: &Path) -> Option<String> {
    let name = std::fs::read_to_string(named(home)).ok()?;
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

/// Keeps what that host calls itself: a device may next start with its host away, and still
/// say whose sessions these are.
pub fn keep_host_name(home: &Path, name: &str) {
    let _ = std::fs::write(named(home), name.trim());
}

/// Keeps `host`, reached at `reach`, as the host of the device whose folder is `home`.
pub(crate) fn keep(home: &Path, host: &HostId, reach: &[String]) -> anyhow::Result<()> {
    let paired = Paired { host: host.clone(), reach: reach.to_vec() };
    std::fs::write(kept(home), serde_json::to_vec(&paired)?)?;
    Ok(())
}

/// Keeps where `host` says it can be reached now, for the next time the device whose folder is
/// `home` dials it, as long as that is still the host it is paired with: a device that has
/// forgotten it, or paired with another since, keeps nothing of it. A host that moved, went
/// onto a tailnet or chose another relay since the device paired is found there from now on.
pub fn keep_reach(home: &Path, host: &HostId, reach: &[String]) {
    let Ok(kept_host) = std::fs::read(kept(home)) else { return };
    let Ok(paired) = serde_json::from_slice::<Paired>(&kept_host) else { return };
    if paired.host == *host && !reach.is_empty() && paired.reach != reach {
        let _ = keep(home, host, reach);
    }
}

/// Makes `host`, called `name`, the host of the device whose folder is `home`, reached at
/// `reach`, as pairing does, and says who the device is to it. No host is asked: this is for a
/// host that has agreed some other way to trust that device.
pub fn pair_with(home: &Path, host: &HostId, reach: &[String], name: &str) -> anyhow::Result<DeviceId> {
    let device = device_of(home)?;
    keep(home, host, reach)?;
    keep_host_name(home, name);
    Ok(device)
}

/// Where a computer keeps who the other computer's own screen is to this one's host: the two
/// are one computer to a person, and are shown and removed as one.
fn screen(home: &Path) -> std::path::PathBuf {
    home.join("screen")
}

/// Keeps who the host in `home` is as a device of this computer's own host: its own screen.
pub fn keep_screen(home: &Path, device: &DeviceId) {
    let _ = std::fs::write(screen(home), &device.0);
}

/// Who the host kept in `home` is as a device of this computer's own host, if the two paired
/// both ways.
pub fn screen_of(home: &Path) -> Option<DeviceId> {
    let kept = std::fs::read_to_string(screen(home)).ok()?;
    Some(DeviceId(kept.trim().to_owned())).filter(|device| !device.0.is_empty())
}

/// Forgets the host of the device whose folder is `home`. The host goes on trusting the
/// device until its owner removes it there.
pub fn unpair(home: &Path) {
    let _ = std::fs::remove_file(kept(home));
    let _ = std::fs::remove_file(named(home));
}

/// The control stream to a host, as halves that block. Dropping the reading half, or calling
/// `hang_up`, ends the connection.
pub struct Line {
    pub read: Box<dyn Read + Send>,
    pub write: Box<dyn Write + Send>,
    pub hang_up: Box<dyn Fn() + Send + Sync>,
    /// Makes a port on this device's loopback (the first number) lead to a result's port on the
    /// host's loopback (the second), for as long as the connection lasts: each TCP connection
    /// to it is carried on a stream of its own, its bytes untouched. False if the port here
    /// cannot be listened on.
    pub tunnel: Box<dyn Fn(u16, u16) -> bool + Send + Sync>,
}

/// Carries every connection `listener` takes to `port` on the host's loopback, until the
/// connection to the host ends.
async fn carry(connection: iroh::endpoint::Connection, listener: std::net::TcpListener, port: u16) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
    loop {
        let taken = tokio::select! {
            taken = listener.accept() => taken,
            _ = connection.closed() => break,
        };
        let Ok((mut here, _)) = taken else { break };
        let connection = connection.clone();
        tokio::spawn(async move {
            let Ok((mut send, recv)) = connection.open_bi().await else { return };
            if send_open(&mut send, &Open::Tcp { port }).await.is_err() {
                return;
            }
            let mut there = tokio::io::join(recv, send);
            let _ = tokio::io::copy_bidirectional(&mut here, &mut there).await;
        });
    }
}

struct FromHost {
    heard: mpsc::Receiver<Vec<u8>>,
    /// What was heard and not yet read.
    rest: Vec<u8>,
}

impl Read for FromHost {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.rest.is_empty() {
            // The other end going away is the end of the stream.
            let Ok(heard) = self.heard.recv() else { return Ok(0) };
            self.rest = heard;
        }
        let taken = into.len().min(self.rest.len());
        into[..taken].copy_from_slice(&self.rest[..taken]);
        self.rest.drain(..taken);
        Ok(taken)
    }
}

struct ToHost(tokio::sync::mpsc::UnboundedSender<Vec<u8>>);

impl Write for ToHost {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.send(bytes.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The runtime every device's link runs on.
pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("tern-link")
            .enable_all()
            .build()
            .expect("a runtime for the link")
    })
}

/// Dials the host this device is paired with. `home` is the device's own folder: its key is
/// kept there, and so is the host it is paired with (`pair` keeps it). A host that no longer
/// trusts the device is forgotten. It waits until the host answers or is given up on.
pub fn dial(home: &Path) -> Result<Line, DialError> {
    let kept_host = std::fs::read(kept(home)).map_err(|_| DialError::Unpaired)?;
    let Paired { host, reach } = serde_json::from_slice(&kept_host).map_err(|_| DialError::Unpaired)?;
    let key = identity(&home.join("device.key")).map_err(|why| DialError::Device(format!("{why:#}")))?;
    let to = address(&host, &reach).map_err(|_| DialError::Unpaired)?;
    runtime().block_on(async move {
        // A device uses the relay its host named, and none of its own choosing.
        let endpoint = endpoint(key, false, &relays_of(&reach), None)
            .await
            .map_err(|why| DialError::Device(format!("it could not open its end of the link: {why:#}")))?;
        let reached = async {
            let connection = endpoint.connect(to, ALPN).await?;
            let (mut send, mut recv) = connection.open_bi().await?;
            send_open(&mut send, &Open::Control {}).await?;
            // One byte back says whether the host takes this device.
            let mut taken = [0];
            recv.read_exact(&mut taken).await?;
            anyhow::Ok((connection, send, recv, taken[0] == 1))
        };
        let Ok(Ok((connection, mut send, mut recv, taken))) = tokio::time::timeout(PATIENCE, reached).await else {
            endpoint.close().await;
            return Err(DialError::Unreachable);
        };
        if !taken {
            connection.close(0u32.into(), b"bye");
            endpoint.close().await;
            // The host it was paired with no longer trusts it: it was removed there.
            let _ = std::fs::remove_file(kept(home));
            return Err(DialError::Unpaired);
        }
        let (heard, from_host) = mpsc::channel();
        let (to_host, mut said) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        // What the host says, a chunk at a time, until either end is gone. The endpoint lives
        // as long as this does.
        tokio::spawn(async move {
            let mut chunk = vec![0; 8192];
            while let Ok(Some(read)) = recv.read(&mut chunk).await {
                if heard.send(chunk[..read].to_vec()).is_err() {
                    break;
                }
            }
            endpoint.close().await;
        });
        tokio::spawn(async move {
            while let Some(bytes) = said.recv().await {
                if send.write_all(&bytes).await.is_err() {
                    break;
                }
            }
        });
        let tunnelled = connection.clone();
        let tunnel = move |here: u16, there: u16| {
            let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", here)) else { return false };
            if listener.set_nonblocking(true).is_err() {
                return false;
            }
            runtime().spawn(carry(tunnelled.clone(), listener, there));
            true
        };
        let hang_up = move || connection.close(0u32.into(), b"bye");
        Ok(Line {
            read: Box::new(FromHost { heard: from_host, rest: Vec::new() }),
            write: Box::new(ToHost(to_host)),
            hang_up: Box::new(hang_up),
            tunnel: Box::new(tunnel),
        })
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-dial-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn where_a_host_is_now_is_kept_for_that_host_alone() {
        let home = folder("moved");
        let (host, other) = (HostId("a".repeat(64)), HostId("b".repeat(64)));
        let (then, now) = (vec!["192.168.1.20:4433".to_owned()], vec!["100.77.132.90:4433".to_owned()]);
        // A device that has no host keeps nothing, and is not made to have one.
        keep_reach(&home, &host, &now);
        assert!(!paired(&home));
        keep(&home, &host, &then).unwrap();
        // Another host's word, or nothing at all, changes nothing.
        keep_reach(&home, &other, &now);
        keep_reach(&home, &host, &[]);
        assert_eq!((host_of(&home), reach_of(&home)), (Some(host.clone()), then));
        keep_reach(&home, &host, &now);
        assert_eq!((host_of(&home), reach_of(&home)), (Some(host), now));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A phone's own folder was once somewhere it could not write (`~/.tern` on a real
    /// iPhone), and what it said was that its host did not answer.
    #[test]
    #[cfg(unix)]
    fn a_device_that_cannot_keep_its_key_says_so_and_not_that_its_host_is_silent() {
        let home = std::env::temp_dir().join(format!("mf-dial-nokey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let paired = Paired { host: HostId("0".repeat(64)), reach: vec!["127.0.0.1:9".to_owned()] };
        std::fs::write(kept(&home), serde_json::to_vec(&paired).unwrap()).unwrap();
        // Nothing more can be written there.
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o555)).unwrap();
        let said = dial(&home).err();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let Some(DialError::Device(why)) = said else { panic!("it said {said:?}") };
        assert!(why.contains("device.key"), "{why}");
    }
}
