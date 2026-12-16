//! What a device keeps of the host it is paired with, in its folder: the host and where it was last
//! reached (`host.json`), what it is called, and the screen that vouched for it.

use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use icebow_proto::{DeviceId, HostId};
use serde::{Deserialize, Serialize};

use crate::carrier::id_of;

/// Grace window for reverse-paired hosts created via `pair_with` (`Call::Join`), where the remote
/// computer may not have finished calling `Call::Trust` on its own host yet.
const JOIN_GRACE: Duration = Duration::from_secs(30);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Paired {
    pub(crate) host: HostId,
    pub(crate) reach: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    joining_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    awaiting_vouch: bool,
}

impl Paired {
    /// Whether the host may not trust this device yet, though it will: a voucher has asked it to
    /// while it was away, or this device joined it moments ago. A refusal then is not an unpairing.
    pub(crate) fn may_not_know_us_yet(&self) -> bool {
        self.awaiting_vouch || self.joining_until_ms.is_some_and(|until| now_ms() < until)
    }

    /// Whether the record still says the pairing is unconfirmed, and so is to be kept afresh once a
    /// dial proves it.
    pub(crate) fn is_provisional(&self) -> bool {
        self.awaiting_vouch || self.joining_until_ms.is_some()
    }
}

pub(crate) fn paired_host(home: &Path) -> Option<Paired> {
    serde_json::from_slice(&std::fs::read(kept(home)).ok()?).ok()
}

/// Forgets the host, keeping what it was called, as when it says it no longer knows this device.
pub(crate) fn forget_host(home: &Path) {
    let _ = std::fs::remove_file(kept(home));
}

fn kept(home: &Path) -> std::path::PathBuf {
    home.join("host.json")
}

pub fn paired(home: &Path) -> bool {
    kept(home).is_file()
}

pub fn awaiting_vouch(home: &Path) -> bool {
    let Ok(kept) = std::fs::read(kept(home)) else { return false };
    serde_json::from_slice::<Paired>(&kept).is_ok_and(|paired| paired.awaiting_vouch)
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
    let _ = crate::carrier::write_private(&named(home), name.trim().as_bytes());
}

fn keep_paired(
    home: &Path,
    host: &HostId,
    reach: &[String],
    joining_until_ms: Option<u64>,
    awaiting_vouch: bool,
) -> anyhow::Result<()> {
    let paired = Paired { host: host.clone(), reach: reach.to_vec(), joining_until_ms, awaiting_vouch };
    crate::carrier::write_private(&kept(home), &serde_json::to_vec(&paired)?)?;
    Ok(())
}

pub(crate) fn keep(home: &Path, host: &HostId, reach: &[String]) -> anyhow::Result<()> {
    keep_paired(home, host, reach, None, false)
}

pub fn keep_reach(home: &Path, host: &HostId, reach: &[String]) {
    let Ok(kept_host) = std::fs::read(kept(home)) else { return };
    let Ok(paired) = serde_json::from_slice::<Paired>(&kept_host) else { return };
    if paired.host == *host && !reach.is_empty() && paired.reach != reach {
        let _ = keep_paired(home, host, reach, paired.joining_until_ms, paired.awaiting_vouch);
    }
}

pub fn pair_with(home: &Path, host: &HostId, reach: &[String], name: &str) -> anyhow::Result<DeviceId> {
    let device = device_of(home)?;
    let grace_until = now_ms().saturating_add(JOIN_GRACE.as_millis() as u64);
    keep_paired(home, host, reach, Some(grace_until), false)?;
    keep_host_name(home, name);
    Ok(device)
}

/// Saves a paired computer whose voucher queued `Call::Vouch` while that computer was offline.
/// Preserves `host.json` across untrusted dial attempts until the peer comes online and accepts it.
pub fn keep_pending_vouch(home: &Path, host: &HostId, reach: &[String], name: &str) -> anyhow::Result<DeviceId> {
    let device = device_of(home)?;
    keep_paired(home, host, reach, None, true)?;
    keep_host_name(home, name);
    Ok(device)
}

fn screen(home: &Path) -> std::path::PathBuf {
    home.join("screen")
}

pub fn keep_screen(home: &Path, device: &DeviceId) {
    let _ = crate::carrier::write_private(&screen(home), device.0.as_bytes());
}

pub fn screen_of(home: &Path) -> Option<DeviceId> {
    let kept = std::fs::read_to_string(screen(home)).ok()?;
    Some(DeviceId(kept.trim().to_owned())).filter(|device| !device.0.is_empty())
}

pub fn unpair(home: &Path) {
    let _ = std::fs::remove_file(kept(home));
    let _ = std::fs::remove_file(named(home));
    let _ = std::fs::remove_file(screen(home));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-kept-{name}-{}", std::process::id()));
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
    fn updating_host_json_is_atomic_so_concurrent_readers_never_see_empty_or_partial_json() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let home = folder("atomic-host-json");
        let host = HostId("a".repeat(64));
        let first = vec!["192.168.1.20:4433".to_owned()];
        let second = vec!["192.168.1.21:4433".to_owned(), "https://aps1-1.relay.n0.iroh.link./".to_owned()];
        keep(&home, &host, &first).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let missed = Arc::new(AtomicBool::new(false));
        let reader_home = home.clone();
        let reader_host = host.clone();
        let reader_stop = stop.clone();
        let reader_missed = missed.clone();
        let reader = std::thread::spawn(move || {
            while !reader_stop.load(Ordering::Relaxed) {
                if host_of(&reader_home).as_ref() != Some(&reader_host) {
                    reader_missed.store(true, Ordering::SeqCst);
                    break;
                }
            }
        });

        for i in 0..80 {
            let reach = if i % 2 == 0 { &second } else { &first };
            keep_reach(&home, &host, reach);
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        let _ = std::fs::remove_dir_all(&home);
        assert!(!missed.load(Ordering::SeqCst), "concurrent reader observed missing or partial host.json");
    }

    #[test]
    fn keep_screen_and_host_name_write_privately_and_unpair_removes_screen() {
        let home = folder("unpair-screen");
        let host = HostId("a".repeat(64));
        let screen_dev = DeviceId("b".repeat(64));
        pair_with(&home, &host, &["127.0.0.1:4433".to_owned()], "  Studio Mac  ").unwrap();
        keep_screen(&home, &screen_dev);

        assert_eq!(host_name(&home).as_deref(), Some("Studio Mac"));
        assert_eq!(screen_of(&home), Some(screen_dev));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(named(&home)).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(screen(&home)).unwrap().permissions().mode() & 0o777, 0o600);
        }

        unpair(&home);
        assert!(!paired(&home));
        assert_eq!(host_name(&home), None);
        assert_eq!(screen_of(&home), None);
        assert!(!screen(&home).exists());
        let _ = std::fs::remove_dir_all(&home);
    }
}
