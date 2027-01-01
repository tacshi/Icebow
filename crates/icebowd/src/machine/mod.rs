use std::{
    collections::BTreeSet,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;

pub(crate) mod disk;
pub(crate) mod editors;
pub(crate) mod hardware;
pub(crate) mod history;
pub(crate) mod permissions;
pub(crate) mod processes;
pub(crate) mod program;
pub(crate) mod screen;
pub(crate) mod service;
pub(crate) mod simulators;
pub(crate) mod sleep;
pub(crate) mod terminals;
pub(crate) mod time;
pub(crate) mod vault;

/// The JSON files of the host's own that may hold something it does not know of.
static UNREAD: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// What a JSON file of the host's own holds, which is nothing when it is not there. One that is no JSON is
/// set aside under another name, so that saving it again does not lose what it held.
///
/// Fails when it is still there and may hold something: [`may_write_over`] refuses it from then on.
pub(crate) fn try_read_json_or_set_aside<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    let read = read_or_set_aside(path);
    let mut unread = UNREAD.lock().unwrap_or_else(|e| e.into_inner());
    if read.is_ok() {
        unread.remove(path);
    } else {
        unread.insert(path.to_owned());
    }
    read
}

fn read_or_set_aside<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    let raw = match std::fs::read(path) {
        Err(why) if why.kind() == ErrorKind::NotFound => return Ok(T::default()),
        read => read.with_context(|| format!("{} could not be read", path.display()))?,
    };
    let why = match serde_json::from_slice(&raw) {
        Ok(held) => return Ok(held),
        Err(why) => why,
    };
    let aside = |mark: &str| {
        let mut aside = path.as_os_str().to_owned();
        aside.push(mark);
        PathBuf::from(aside)
    };
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let marks = std::iter::once(".unreadable".to_owned()).chain((since..).map(|ms| format!(".unreadable.{ms}")));
    // Never in the place of one set aside before.
    let to = marks.map(|mark| aside(&mark)).find(|to| to.symlink_metadata().is_err()).context("no name is free")?;
    std::fs::rename(path, &to)
        .with_context(|| format!("{} is no JSON ({why}), and could not be set aside", path.display()))?;
    crate::host_log!("{} is no JSON, so it was set aside as {}: {why}", path.display(), to.display());
    Ok(T::default())
}

/// As [`try_read_json_or_set_aside`], for who can go on with nothing when it cannot be read.
pub(crate) fn read_json_or_set_aside<T: DeserializeOwned + Default>(path: &Path) -> T {
    try_read_json_or_set_aside(path).unwrap_or_else(|why| {
        crate::host_log!("{why:#}");
        T::default()
    })
}

/// Fails when `path` holds what the host could not read, which writing it now would lose.
pub(crate) fn may_write_over(path: &Path) -> Result<()> {
    if UNREAD.lock().unwrap_or_else(|e| e.into_inner()).contains(path) {
        bail!("{} could not be read, so it is not written over. Start Icebow again once it can be.", path.display());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};

    use super::read_json_or_set_aside;

    /// Keeps a file from being read by anyone, as another program that has it open may.
    pub(crate) struct Shut {
        #[cfg(unix)]
        path: PathBuf,
        #[cfg(windows)]
        _held: std::fs::File,
    }

    impl Shut {
        #[cfg(unix)]
        pub(crate) fn new(path: &Path) -> Self {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o0)).unwrap();
            Self { path: path.to_owned() }
        }

        #[cfg(windows)]
        pub(crate) fn new(path: &Path) -> Self {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_DELETE: it may be renamed, and not read.
            Self { _held: std::fs::OpenOptions::new().read(true).share_mode(4).open(path).unwrap() }
        }
    }

    #[cfg(unix)]
    impl Drop for Shut {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn fresh(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("icebow-own-file-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn held_in(folder: &Path) -> Vec<Vec<u8>> {
        let files = std::fs::read_dir(folder).unwrap().map(|file| std::fs::read(file.unwrap().path()).unwrap());
        let mut held: Vec<_> = files.collect();
        held.sort();
        held
    }

    #[test]
    fn each_file_that_is_no_json_is_set_aside_as_it_is() {
        let folder = fresh("aside");
        let path = folder.join("own.json");
        assert!(read_json_or_set_aside::<Vec<u8>>(&path).is_empty());
        assert_eq!(held_in(&folder).len(), 0, "one that is not there is only empty");
        let broken = [&b"[\"\xff\xfe\"]"[..], b"[1, 2"];
        for held in broken {
            std::fs::write(&path, held).unwrap();
            assert!(read_json_or_set_aside::<Vec<u8>>(&path).is_empty());
            assert!(!path.exists());
        }
        assert_eq!(held_in(&folder), broken, "none takes the place of another");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_file_that_nobody_may_read_now_stays_where_it_is() {
        let folder = fresh("shut");
        let path = folder.join("own.json");
        std::fs::write(&path, "[1, 2]").unwrap();
        let shut = Shut::new(&path);
        assert!(read_json_or_set_aside::<Vec<u8>>(&path).is_empty());
        drop(shut);
        assert_eq!(read_json_or_set_aside::<Vec<u8>>(&path), [1, 2]);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
