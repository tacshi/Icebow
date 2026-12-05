use std::{
    io::{Read, Write},
    path::Path,
    sync::mpsc,
    time::Duration,
};

use alton_proto::{DeviceId, HostId};
use serde::{Deserialize, Serialize};

use crate::{
    carrier::{ALPN, Open, address, endpoint, id_of, identity, relays_of, runtime, send_open},
    doors::Way,
};

const PATIENCE: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialError {
    Unpaired,
    Unreachable,
    Device(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Paired {
    host: HostId,
    reach: Vec<String>,
}

fn kept(home: &Path) -> std::path::PathBuf {
    home.join("host.json")
}

pub fn paired(home: &Path) -> bool {
    kept(home).is_file()
}

pub fn host_of(home: &Path) -> Option<HostId> {
    let kept = std::fs::read(kept(home)).ok()?;
    serde_json::from_slice::<Paired>(&kept).ok().map(|paired| paired.host)
}

pub fn own_host(home: &Path) -> Option<HostId> {
    let key = home.join("host.key");
    key.is_file().then(|| id_of(&key).ok().map(HostId)).flatten()
}

pub fn reach_of(home: &Path) -> Vec<String> {
    let Ok(kept) = std::fs::read(kept(home)) else { return Vec::new() };
    serde_json::from_slice::<Paired>(&kept).map(|paired| paired.reach).unwrap_or_default()
}

pub fn device_of(home: &Path) -> anyhow::Result<DeviceId> {
    Ok(DeviceId(id_of(&home.join("device.key"))?))
}

fn named(home: &Path) -> std::path::PathBuf {
    home.join("host.name")
}

pub fn host_name(home: &Path) -> Option<String> {
    let name = std::fs::read_to_string(named(home)).ok()?;
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

pub fn keep_host_name(home: &Path, name: &str) {
    let _ = std::fs::write(named(home), name.trim());
}

pub(crate) fn keep(home: &Path, host: &HostId, reach: &[String]) -> anyhow::Result<()> {
    let paired = Paired { host: host.clone(), reach: reach.to_vec() };
    crate::carrier::write_private(&kept(home), &serde_json::to_vec(&paired)?)?;
    Ok(())
}

pub fn keep_reach(home: &Path, host: &HostId, reach: &[String]) {
    let Ok(kept_host) = std::fs::read(kept(home)) else { return };
    let Ok(paired) = serde_json::from_slice::<Paired>(&kept_host) else { return };
    if paired.host == *host && !reach.is_empty() && paired.reach != reach {
        let _ = keep(home, host, reach);
    }
}

pub fn pair_with(home: &Path, host: &HostId, reach: &[String], name: &str) -> anyhow::Result<DeviceId> {
    let device = device_of(home)?;
    keep(home, host, reach)?;
    keep_host_name(home, name);
    Ok(device)
}

fn screen(home: &Path) -> std::path::PathBuf {
    home.join("screen")
}

pub fn keep_screen(home: &Path, device: &DeviceId) {
    let _ = std::fs::write(screen(home), &device.0);
}

pub fn screen_of(home: &Path) -> Option<DeviceId> {
    let kept = std::fs::read_to_string(screen(home)).ok()?;
    Some(DeviceId(kept.trim().to_owned())).filter(|device| !device.0.is_empty())
}

pub fn unpair(home: &Path) {
    let _ = std::fs::remove_file(kept(home));
    let _ = std::fs::remove_file(named(home));
}

pub struct Line {
    pub read: Box<dyn Read + Send>,
    pub write: Box<dyn Write + Send>,
    pub hang_up: Box<dyn Fn() + Send + Sync>,
    pub way: Option<Way>,
}

struct FromHost {
    heard: mpsc::Receiver<Vec<u8>>,
    rest: Vec<u8>,
    cursor: usize,
    connection: iroh::endpoint::Connection,
}

impl Drop for FromHost {
    fn drop(&mut self) {
        self.connection.close(0u32.into(), b"bye");
    }
}

impl Read for FromHost {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.cursor >= self.rest.len() {
            let Ok(heard) = self.heard.recv() else { return Ok(0) };
            self.rest = heard;
            self.cursor = 0;
        }
        let avail = &self.rest[self.cursor..];
        let taken = into.len().min(avail.len());
        into[..taken].copy_from_slice(&avail[..taken]);
        self.cursor += taken;
        if self.cursor >= self.rest.len() {
            self.rest.clear();
            self.cursor = 0;
        }
        Ok(taken)
    }
}

struct ToHost(tokio::sync::mpsc::Sender<Vec<u8>>);

impl Write for ToHost {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.blocking_send(bytes.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn dial(home: &Path) -> Result<Line, DialError> {
    let kept_host = std::fs::read(kept(home)).map_err(|_| DialError::Unpaired)?;
    let Paired { host, reach } = serde_json::from_slice(&kept_host).map_err(|_| DialError::Unpaired)?;
    let key = identity(&home.join("device.key")).map_err(|why| DialError::Device(format!("{why:#}")))?;
    let to = address(&host, &reach).map_err(|_| DialError::Unpaired)?;
    runtime().block_on(async move {
        let endpoint = endpoint(key, false, &relays_of(&reach), None)
            .await
            .map_err(|why| DialError::Device(format!("it could not open its end of the link: {why:#}")))?;
        let reached = async {
            let connection = endpoint.connect(to, ALPN).await?;
            let (mut send, mut recv) = connection.open_bi().await?;
            send_open(&mut send, &Open::Control {}).await?;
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
            let _ = std::fs::remove_file(kept(home));
            return Err(DialError::Unpaired);
        }
        let (heard, from_host) = mpsc::sync_channel(64);
        let (to_host, mut said) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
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
        let way = Way(connection.clone());
        let for_read = connection.clone();
        let hang_up = move || connection.close(0u32.into(), b"bye");
        Ok(Line {
            read: Box::new(FromHost { heard: from_host, rest: Vec::new(), cursor: 0, connection: for_read }),
            write: Box::new(ToHost(to_host)),
            hang_up: Box::new(hang_up),
            way: Some(way),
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
        keep_reach(&home, &host, &now);
        assert!(!paired(&home));
        keep(&home, &host, &then).unwrap();
        keep_reach(&home, &other, &now);
        keep_reach(&home, &host, &[]);
        assert_eq!((host_of(&home), reach_of(&home)), (Some(host.clone()), then));
        keep_reach(&home, &host, &now);
        assert_eq!((host_of(&home), reach_of(&home)), (Some(host), now));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    #[cfg(unix)]
    fn a_device_that_cannot_keep_its_key_says_so_and_not_that_its_host_is_silent() {
        let home = std::env::temp_dir().join(format!("mf-dial-nokey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let paired = Paired { host: HostId("0".repeat(64)), reach: vec!["127.0.0.1:9".to_owned()] };
        std::fs::write(kept(&home), serde_json::to_vec(&paired).unwrap()).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o555)).unwrap();
        let said = dial(&home).err();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let Some(DialError::Device(why)) = said else { panic!("it said {said:?}") };
        assert!(why.contains("device.key"), "{why}");
    }
}
