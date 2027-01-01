//! What this computer has to go by: its folders, its name and this program's file, and what a device
//! keeps in its folder of the host it is paired with, which is the host and where it was last reached
//! (`host.json`), what it is called, and the screen that vouched for it.

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use icebow_proto::{DeviceId, HostId};
use serde::{Deserialize, Serialize};

use crate::private::{self, id_of};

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

/// The Icebow folder of this computer that `home` is for another host in (see [`other`]).
pub(crate) fn root_of(home: &Path) -> Option<&Path> {
    let hosts = home.parent()?;
    if hosts.file_name()? == "hosts" { hosts.parent() } else { None }
}

/// Grace window for reverse-paired hosts created via `pair_with` (`Call::Join`), where the remote
/// computer may not have finished calling `Call::Trust` on its own host yet.
const JOIN_GRACE: Duration = Duration::from_secs(30);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Held over each change, which reads what is kept and writes it again.
static CHANGES: Mutex<()> = Mutex::new(());

fn changing() -> MutexGuard<'static, ()> {
    CHANGES.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Paired {
    pub(crate) host: HostId,
    pub(crate) reach: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    joining_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    awaiting_vouch: bool,
    /// Tells this pairing from a later one, also with the same host.
    #[serde(default)]
    pairing: u64,
}

impl Paired {
    /// Whether the host may not trust this device yet, though it will: a voucher has asked it to
    /// while it was away, or this device joined it moments ago. A refusal then is not an unpairing.
    pub(crate) fn may_not_know_us_yet(&self) -> bool {
        self.awaiting_vouch || self.joining_until_ms.is_some_and(|until| now_ms() < until)
    }

    fn is_same_pairing(&self, other: &Self) -> bool {
        self.host == other.host && self.pairing == other.pairing
    }
}

pub(crate) fn paired_host(home: &Path) -> Option<Paired> {
    serde_json::from_slice(&std::fs::read(kept(home)).ok()?).ok()
}

/// Keeps that a dial of `dialed` reached the host, which confirms the pairing, and that it is at
/// `reach` now. Tells what is kept after that: this may have been unpaired meanwhile, and stays so,
/// or paired again, which is left as it is.
pub(crate) fn keep_reached(home: &Path, dialed: &Paired, reach: &[String]) -> Option<HostId> {
    let _changing = changing();
    let now = paired_host(home)?;
    if now.is_same_pairing(dialed) {
        // Where the host told of other places since, those are newer.
        let reach = if now.reach == dialed.reach { reach } else { &now.reach };
        let next = Paired { reach: reach.to_vec(), joining_until_ms: None, awaiting_vouch: false, ..now.clone() };
        if next != now {
            let _ = write(home, &next);
        }
    }
    Some(now.host)
}

/// Forgets the host of `dialed`, which says that it no longer knows this device, and keeps what it was
/// called. Tells whether there is no pairing now: one made since is no longer that one.
pub(crate) fn forget_host(home: &Path, dialed: &Paired) -> bool {
    let _changing = changing();
    match paired_host(home) {
        Some(now) if !now.is_same_pairing(dialed) => false,
        _ => {
            let _ = std::fs::remove_file(kept(home));
            true
        }
    }
}

fn kept(home: &Path) -> PathBuf {
    home.join("host.json")
}

pub fn paired(home: &Path) -> bool {
    kept(home).is_file()
}

pub fn awaiting_vouch(home: &Path) -> bool {
    paired_host(home).is_some_and(|paired| paired.awaiting_vouch)
}

pub fn host_of(home: &Path) -> Option<HostId> {
    Some(paired_host(home)?.host)
}

pub fn own_host(home: &Path) -> Option<HostId> {
    let key = home.join("host.key");
    key.is_file().then(|| id_of(&key).ok().map(HostId)).flatten()
}

pub fn reach_of(home: &Path) -> Vec<String> {
    paired_host(home).map(|paired| paired.reach).unwrap_or_default()
}

pub fn device_of(home: &Path) -> anyhow::Result<DeviceId> {
    Ok(DeviceId(id_of(&home.join("device.key"))?))
}

fn named(home: &Path) -> PathBuf {
    home.join("host.name")
}

pub fn host_name(home: &Path) -> Option<String> {
    let name = std::fs::read_to_string(named(home)).ok()?;
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

pub fn keep_host_name(home: &Path, name: &str) {
    let _ = private::write(&named(home), name.trim().as_bytes());
}

fn write(home: &Path, paired: &Paired) -> anyhow::Result<()> {
    private::write(&kept(home), &serde_json::to_vec(paired)?)
}

/// Keeps a new pairing.
fn keep_paired(
    home: &Path,
    host: &HostId,
    reach: &[String],
    joining_until_ms: Option<u64>,
    awaiting_vouch: bool,
) -> anyhow::Result<()> {
    let mut pairing = [0; 8];
    getrandom::fill(&mut pairing).map_err(|why| anyhow::anyhow!("no random number: {why}"))?;
    let pairing = u64::from_ne_bytes(pairing);
    let _changing = changing();
    write(home, &Paired { host: host.clone(), reach: reach.to_vec(), joining_until_ms, awaiting_vouch, pairing })
}

pub(crate) fn keep(home: &Path, host: &HostId, reach: &[String]) -> anyhow::Result<()> {
    keep_paired(home, host, reach, None, false)
}

pub fn keep_reach(home: &Path, host: &HostId, reach: &[String]) {
    let _changing = changing();
    let Some(paired) = paired_host(home) else { return };
    if paired.host == *host && !reach.is_empty() && paired.reach != reach {
        let _ = write(home, &Paired { reach: reach.to_vec(), ..paired });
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

fn screen(home: &Path) -> PathBuf {
    home.join("screen")
}

pub fn keep_screen(home: &Path, device: &DeviceId) {
    let _ = private::write(&screen(home), device.0.as_bytes());
}

pub fn screen_of(home: &Path) -> Option<DeviceId> {
    let kept = std::fs::read_to_string(screen(home)).ok()?;
    Some(DeviceId(kept.trim().to_owned())).filter(|device| !device.0.is_empty())
}

pub fn unpair(home: &Path) {
    let _changing = changing();
    let _ = std::fs::remove_file(kept(home));
    let _ = std::fs::remove_file(named(home));
    let _ = std::fs::remove_file(screen(home));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::private::TestHome;

    #[test]
    fn where_a_host_is_now_is_kept_for_that_host_alone() {
        let home = TestHome::new("kept-moved");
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
    }

    #[test]
    fn what_a_dial_found_is_kept_for_the_pairing_it_dialed_alone() {
        let home = TestHome::new("kept-dialed");
        let (host, other) = (HostId("a".repeat(64)), HostId("b".repeat(64)));
        let [then, now, told] =
            ["192.168.1.20:4433", "192.168.1.21:4433", "192.168.1.22:4433"].map(|at| [at.to_owned()]);
        pair_with(&home, &host, &then, "Studio").unwrap();
        let dialed = paired_host(&home).unwrap();
        assert!(dialed.may_not_know_us_yet());

        assert_eq!(keep_reached(&home, &dialed, &now), Some(host.clone()));
        let confirmed = paired_host(&home).unwrap();
        assert!(!confirmed.may_not_know_us_yet());
        assert_eq!(confirmed.reach, now);
        keep_reach(&home, &host, &told);
        assert_eq!(keep_reached(&home, &confirmed, &then), Some(host.clone()));
        assert_eq!(reach_of(&home), told, "what the host told since is newer");

        keep_pending_vouch(&home, &host, &then, "Studio").unwrap();
        assert!(!forget_host(&home, &confirmed), "it is paired again");
        assert_eq!(keep_reached(&home, &confirmed, &now), Some(host.clone()));
        assert!(awaiting_vouch(&home) && reach_of(&home) == then);
        keep(&home, &other, &then).unwrap();
        assert_eq!(keep_reached(&home, &confirmed, &now), Some(other.clone()));
        assert!(!forget_host(&home, &confirmed) && host_of(&home) == Some(other));

        assert!(forget_host(&home, &paired_host(&home).unwrap()));
        assert_eq!(keep_reached(&home, &confirmed, &now), None);
        assert!(!paired(&home));
    }

    #[test]
    fn updating_host_json_is_atomic_so_concurrent_readers_never_see_empty_or_partial_json() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let home = TestHome::new("kept-atomic-host-json");
        let host = HostId("a".repeat(64));
        let first = vec!["192.168.1.20:4433".to_owned()];
        let second = vec!["192.168.1.21:4433".to_owned(), "https://aps1-1.relay.n0.iroh.link./".to_owned()];
        keep(&home, &host, &first).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let missed = Arc::new(AtomicBool::new(false));
        let reader_home = home.to_path_buf();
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
        assert!(!missed.load(Ordering::SeqCst), "concurrent reader observed missing or partial host.json");
    }

    #[test]
    fn keep_screen_and_host_name_write_privately_and_unpair_removes_screen() {
        let home = TestHome::new("kept-unpair-screen");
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
    }

    #[test]
    fn each_other_host_has_a_folder_of_its_own() {
        let home = TestHome::new("others");
        assert!(others(&home).is_empty());
        let (first, second) = (HostId("ab12".into()), HostId("../cd34".into()));
        std::fs::create_dir_all(other(&home, &first)).unwrap();
        std::fs::create_dir_all(other(&home, &second)).unwrap();
        assert_eq!(other(&home, &second), home.join("hosts").join("cd34"));
        assert_eq!(others(&home).len(), 2);
        assert_eq!(root_of(&other(&home, &first)), Some(&*home));
        assert_eq!(root_of(&home), None);
    }
}
