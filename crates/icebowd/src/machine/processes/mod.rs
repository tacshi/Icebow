//! The processes running on this computer, as macOS and Linux tell of them.

use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod lineage;
#[cfg(target_os = "macos")]
pub(crate) use lineage::Lineage;

/// A running process. Its start tells it from a later one given the same id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Process {
    pub(crate) id: i32,
    pub(crate) parent: i32,
    pub(crate) group: i32,
    /// When it started, on a clock of the system's own: only good for comparing.
    pub(crate) started: u64,
}

/// What the system keeps on a process id.
struct Entry {
    parent: i32,
    group: i32,
    started: u64,
    owner: u32,
    /// Ended, without its parent having asked after it yet.
    ended: bool,
}

/// What a process was started with. macOS keeps the environment of its own programs, as `/bin/sh`,
/// to itself: theirs is empty.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Launch {
    pub(crate) program: PathBuf,
    pub(crate) arguments: Vec<Vec<u8>>,
    pub(crate) environment: Vec<Vec<u8>>,
}

impl Process {
    pub(crate) fn of(id: i32) -> Option<Self> {
        system::entry(id).map(|entry| Self::told(id, &entry))
    }

    fn told(id: i32, entry: &Entry) -> Self {
        Self { id, parent: entry.parent, group: entry.group, started: entry.started }
    }

    /// Every process of this user that has not ended.
    pub(crate) fn all() -> Vec<Self> {
        let user = unsafe { libc::geteuid() };
        let own = |id| system::entry(id).filter(|entry| entry.owner == user && !entry.ended);
        system::ids().into_iter().filter_map(|id| Some(Self::told(id, &own(id)?))).collect()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn children(&self) -> Vec<i32> {
        system::children(self.id)
    }

    pub(crate) fn launch(&self) -> Option<Launch> {
        system::launch(self.id)
    }

    /// The folder it is in now, unless the process ended and its id went to another.
    pub(crate) fn folder(&self) -> Option<PathBuf> {
        if self.is_running() { system::folder(self.id) } else { None }
    }

    pub(crate) fn is_running(&self) -> bool {
        system::entry(self.id).is_some_and(|now| now.started == self.started && !now.ended)
    }

    /// Sends `signal`, unless the process ended and its id went to another.
    pub(crate) fn signal(&self, signal: i32) {
        if self.is_running() {
            unsafe {
                libc::kill(self.id, signal);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf, ptr::null_mut};

    use super::{Entry, Launch};

    pub(super) fn ids() -> Vec<i32> {
        let count = unsafe { libc::proc_listallpids(null_mut(), 0) };
        let Ok(count) = usize::try_from(count) else { return Vec::new() };
        let mut ids = vec![0_i32; count + 64];
        let room = i32::try_from(size_of_val(ids.as_slice())).unwrap_or(i32::MAX);
        let found = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), room) };
        ids.truncate(usize::try_from(found).unwrap_or(0));
        ids
    }

    pub(super) fn children(of: i32) -> Vec<i32> {
        let mut ids = vec![0_i32; 256];
        loop {
            let room = i32::try_from(size_of_val(ids.as_slice())).unwrap_or(i32::MAX);
            let found = unsafe { libc::proc_listchildpids(of, ids.as_mut_ptr().cast(), room) };
            let found = usize::try_from(found).unwrap_or(0);
            if found < ids.len() {
                ids.truncate(found);
                return ids;
            }
            ids.resize(ids.len() * 2, 0);
        }
    }

    pub(super) fn entry(id: i32) -> Option<Entry> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        let read =
            unsafe { libc::proc_pidinfo(id, libc::PROC_PIDTBSDINFO, 0, std::ptr::from_mut(&mut info).cast(), size) };
        if read != size {
            return None;
        }
        Some(Entry {
            parent: i32::try_from(info.pbi_ppid).ok()?,
            group: i32::try_from(info.pbi_pgid).ok()?,
            started: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
            owner: info.pbi_uid,
            ended: info.pbi_status == libc::SZOMB,
        })
    }

    pub(super) fn folder(id: i32) -> Option<PathBuf> {
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_vnodepathinfo>() as i32;
        let info_at = std::ptr::from_mut(&mut info).cast();
        if unsafe { libc::proc_pidinfo(id, libc::PROC_PIDVNODEPATHINFO, 0, info_at, size) } != size {
            return None;
        }
        let path = info.pvi_cdir.vip_path.as_flattened().iter().map(|letter| letter.cast_unsigned());
        let path: Vec<u8> = path.take_while(|byte| *byte != 0).collect();
        (!path.is_empty()).then(|| OsString::from_vec(path).into())
    }

    pub(super) fn launch(id: i32) -> Option<Launch> {
        let mut most = 0_i32;
        let mut size = size_of::<i32>();
        let mut asked = [libc::CTL_KERN, libc::KERN_ARGMAX];
        let most_at = std::ptr::from_mut(&mut most).cast();
        if unsafe { libc::sysctl(asked.as_mut_ptr(), 2, most_at, &mut size, null_mut(), 0) } != 0 {
            return None;
        }
        let mut raw = vec![0_u8; usize::try_from(most).ok()?];
        let mut size = raw.len();
        let mut asked = [libc::CTL_KERN, libc::KERN_PROCARGS2, id];
        if unsafe { libc::sysctl(asked.as_mut_ptr(), 3, raw.as_mut_ptr().cast(), &mut size, null_mut(), 0) } != 0 {
            return None;
        }
        read(raw.get(..size)?)
    }

    /// Reads `[argc: i32, program\0, padding\0*, argument\0 × argc, variable\0*, \0]`.
    pub(super) fn read(raw: &[u8]) -> Option<Launch> {
        let (count, rest) = raw.split_first_chunk::<4>()?;
        let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
        let end = rest.iter().position(|byte| *byte == 0)?;
        let (program, rest) = rest.split_at(end);
        let padding = rest.iter().take_while(|byte| **byte == 0).count();
        let mut words = rest[padding..].split(|byte| *byte == 0).map(<[u8]>::to_vec);
        Some(Launch {
            program: OsString::from_vec(program.to_vec()).into(),
            arguments: words.by_ref().take(count).collect(),
            environment: words.take_while(|word| !word.is_empty()).collect(),
        })
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::{
        fs,
        os::unix::{ffi::OsStrExt, fs::MetadataExt},
        path::PathBuf,
    };

    use super::{Entry, Launch};

    pub(super) fn ids() -> Vec<i32> {
        let Ok(entries) = fs::read_dir("/proc") else { return Vec::new() };
        entries.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect()
    }

    pub(super) fn entry(id: i32) -> Option<Entry> {
        let owner = fs::metadata(format!("/proc/{id}")).ok()?.uid();
        let stat = fs::read_to_string(format!("/proc/{id}/stat")).ok()?;
        // The name before it may hold spaces and brackets of its own.
        let told: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
        Some(Entry {
            parent: told.get(1)?.parse().ok()?,
            group: told.get(2)?.parse().ok()?,
            started: told.get(19)?.parse().ok()?,
            owner,
            ended: matches!(*told.first()?, "Z" | "X"),
        })
    }

    pub(super) fn folder(id: i32) -> Option<PathBuf> {
        let folder = fs::read_link(format!("/proc/{id}/cwd")).ok()?;
        // Linux marks a folder deleted since so, which one that is there may be called too.
        let deleted = folder.as_os_str().as_bytes().ends_with(b" (deleted)") && !folder.exists();
        (!deleted).then_some(folder)
    }

    pub(super) fn launch(id: i32) -> Option<Launch> {
        let words = |of: &str| -> Option<Vec<Vec<u8>>> {
            let raw = fs::read(format!("/proc/{id}/{of}")).ok()?;
            let raw = raw.strip_suffix(b"\0").unwrap_or(&raw);
            Some(raw.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect())
        };
        Some(Launch {
            program: fs::read_link(format!("/proc/{id}/exe")).ok()?,
            arguments: words("cmdline")?,
            environment: words("environ").unwrap_or_default(),
        })
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod system {
    use std::path::PathBuf;

    use super::{Entry, Launch};

    pub(super) fn ids() -> Vec<i32> {
        Vec::new()
    }

    pub(super) fn entry(_id: i32) -> Option<Entry> {
        None
    }

    pub(super) fn folder(_id: i32) -> Option<PathBuf> {
        None
    }

    pub(super) fn launch(_id: i32) -> Option<Launch> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn this_process_is_found_with_what_it_was_started_with() {
        let id = i32::try_from(std::process::id()).unwrap();
        let own = Process::of(id).unwrap();
        assert!(own.is_running());
        assert_eq!(own.folder(), std::env::current_dir().unwrap().canonicalize().ok());
        assert!(Process::all().contains(&own));
        let launch = own.launch().unwrap();
        assert_eq!(launch.program.file_name(), std::env::current_exe().unwrap().file_name());
        assert_eq!(launch.arguments.len(), std::env::args_os().count());
        assert!(launch.environment.iter().any(|variable| variable.starts_with(b"PATH=")));
        assert!(!Process { started: own.started + 1, ..own }.is_running());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_empty_argument_is_not_taken_for_the_end_of_the_arguments() {
        let mut raw = 3_i32.to_ne_bytes().to_vec();
        raw.extend_from_slice(b"/bin/x\0\0\0x\0\0A=argument\0B=variable\0\0junk\0");
        let launch = system::read(&raw).unwrap();
        assert_eq!(launch.program, PathBuf::from("/bin/x"));
        assert_eq!(launch.arguments, [b"x".to_vec(), b"".to_vec(), b"A=argument".to_vec()]);
        assert_eq!(launch.environment, [b"B=variable".to_vec()]);
    }
}
