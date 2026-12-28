//! Files on this computer or phone.

use super::{About, Lasts};
use std::{
    io::{Error, ErrorKind, Result, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

pub fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path)
}

/// Keeps `data` at `path`, for this person alone, and makes its folder. It is written whole or not at
/// all: whoever reads meanwhile gets what was there before.
pub fn keep(path: &Path, data: &[u8], _: Lasts) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(Error::from(ErrorKind::InvalidInput));
    };
    std::fs::create_dir_all(folder)?;
    let nth = NEXT.fetch_add(1, Ordering::Relaxed);
    let unfinished = folder.join(format!("{}.tmp.{}.{nth}", name.to_string_lossy(), std::process::id()));
    let mut opens = std::fs::OpenOptions::new();
    opens.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opens, 0o600);
    let mut file = opens.open(&unfinished)?;
    let written = file.write_all(data);
    drop(file);
    let kept = written.and_then(|()| std::fs::rename(&unfinished, path));
    if kept.is_err() {
        let _ = std::fs::remove_file(&unfinished);
    }
    kept
}

/// Lets go of the file at `path`, or of the folder there with all that is in it.
pub fn forget(path: &Path) {
    let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
}

/// The host has the files at `paths` now. Here they are the person's own, and stay.
pub fn handed_over<'a>(_paths: impl IntoIterator<Item = &'a Path>) {}

pub fn about(path: &Path) -> Option<About> {
    let there = std::fs::metadata(path).ok()?;
    Some(About { folder: there.is_dir(), bytes: there.len(), shown: path.to_string_lossy().into_owned() })
}

/// Asks for files the way a browser does, each by its name and what is in it. Elsewhere the system
/// has a dialog of its own, so there are none.
pub async fn choose(_kinds: &str) -> Vec<(String, Vec<u8>)> {
    Vec::new()
}

/// Has the browser save what is at `address` as `name`. Elsewhere the app writes files itself.
pub fn download(_address: &str, _name: &str) {}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn folder(called: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("icebow-ground-{called}-{}", std::process::id()));
        forget(&folder);
        folder
    }

    #[test]
    fn what_is_kept_takes_the_place_of_what_was_and_leaves_nothing_beside_it() {
        let folder = folder("kept");
        let file = folder.join("deeper/prefs");
        keep(&file, b"one", Lasts::ForGood).unwrap();
        keep(&file, b"two", Lasts::ForGood).unwrap();
        assert_eq!(read(&file).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        forget(&folder);
    }

    #[test]
    fn what_cannot_be_kept_leaves_nothing_behind() {
        let folder = folder("unkept");
        let taken = folder.join("prefs");
        std::fs::create_dir_all(taken.join("inside")).unwrap();
        assert!(keep(&taken, b"one", Lasts::ForGood).is_err());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        forget(&folder);
    }
}
