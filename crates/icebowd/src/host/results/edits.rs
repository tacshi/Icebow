//! Changing a text file of a session's folders by hand: read whole to be edited, and written back
//! only over what was read.

use std::{io::Write, path::Path};

use anyhow::{Context, Result, bail};
use icebow_proto::{FileDraft, FileWritten, SessionId};
use sha2::{Digest, Sha256};

use super::{
    Results,
    kinds::{MAX_READ_FILE, is_known_binary_file, language_for},
    readable::ReadableFile,
};

/// Whether `file`, found in one of `folders`, is the session's to change: of a folder it works in
/// itself, and none of Git's own.
pub(super) fn may_change(folders: &[std::path::PathBuf], file: &Path) -> bool {
    folders.iter().filter_map(|folder| folder.canonicalize().ok()).any(|folder| {
        file.strip_prefix(&folder)
            .is_ok_and(|within| !within.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git")))
    })
}

fn version_of(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether every line of `text` ends as Windows ends them. An editor gives lines back ending in
/// `\n` alone, so a file that mixes the two cannot be told apart again.
fn ends_in_crlf(text: &str) -> Result<bool> {
    let (all, windows) = (text.matches('\n').count(), text.matches("\r\n").count());
    if text.matches('\r').count() != windows || (windows != 0 && windows != all) {
        bail!("This file mixes ways to end a line, so Icebow does not edit it.")
    }
    Ok(windows != 0)
}

/// The text that `bytes`, of `file`, are. None when they are no text.
fn text_in<'a>(file: &Path, bytes: &'a [u8]) -> Result<&'a str> {
    match std::str::from_utf8(bytes) {
        Ok(text) if !is_known_binary_file(file) && !text.contains('\0') => Ok(text),
        _ => bail!("This file is not text."),
    }
}

/// Whether `file` can be edited here with all it says, `text`.
pub(super) fn editable(folders: &[std::path::PathBuf], file: &Path, text: &str) -> bool {
    may_change(folders, file)
        && !text.contains('\0')
        && ends_in_crlf(text).is_ok()
        && std::fs::metadata(file).is_ok_and(|about| !about.permissions().readonly())
}

/// Writes `bytes` over `file` all at once, so that who reads it finds the old text or the new.
fn replace(file: &Path, bytes: &[u8]) -> Result<()> {
    let name = file.file_name().context("That file has no name.")?.to_string_lossy();
    let mut mark = [0; 8];
    getrandom::fill(&mut mark).map_err(|why| anyhow::anyhow!("{why}"))?;
    let beside = file.with_file_name(format!(".{name}.icebow-{:016x}", u64::from_ne_bytes(mark)));
    let write = || -> Result<()> {
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        // No one else may read it until it lets in whom the file does.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let mut new = open.open(&beside)?;
        new.set_permissions(std::fs::metadata(file)?.permissions())?;
        new.write_all(bytes)?;
        new.sync_all()?;
        drop(new);
        Ok(std::fs::rename(&beside, file)?)
    };
    write().inspect_err(|_| drop(std::fs::remove_file(&beside)))
}

impl Results {
    fn changeable(&self, session: &SessionId, path: &str) -> Result<std::path::PathBuf> {
        let folders = self.store().folders(session)?;
        let (found, _) = self.resolve_session_file(session, path)?;
        let ReadableFile { file, .. } = found.context("That file is not available from this session.")?;
        if !may_change(&folders, &file) {
            bail!("Only files in the folders this session works in are edited here.")
        }
        let about = std::fs::metadata(&file)?;
        if about.permissions().readonly() {
            bail!("This file may only be read.")
        }
        if about.len() > MAX_READ_FILE as u64 {
            bail!("This file is too large to edit here.")
        }
        Ok(file)
    }

    /// Reads all of `path`, a text file of `session`'s own folders, to be edited.
    pub(in crate::host) fn edit_file(&self, session: &SessionId, path: &str) -> Result<FileDraft> {
        let file = self.changeable(session, path)?;
        let bytes = std::fs::read(&file)?;
        let text = text_in(&file, &bytes)?;
        let text = if ends_in_crlf(text)? { text.replace("\r\n", "\n") } else { text.to_owned() };
        Ok(FileDraft { text, language: language_for(&file).to_owned(), version: version_of(&bytes) })
    }

    /// Writes `text` over `path`, unless it is no longer as it was at `version`: then it says how it
    /// is now, and leaves it alone.
    pub(in crate::host) fn write_file(
        &self,
        session: &SessionId,
        path: &str,
        text: &str,
        version: &str,
    ) -> Result<FileWritten> {
        let file = self.changeable(session, path)?;
        let before = std::fs::read(&file)?;
        let now = version_of(&before);
        if now != version {
            return Ok(FileWritten { written: false, version: now });
        }
        let crlf = ends_in_crlf(text_in(&file, &before)?)?;
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = if crlf { text.replace('\n', "\r\n") } else { text };
        if text.len() > MAX_READ_FILE {
            bail!("That is too much text for a file edited here.")
        }
        text_in(&file, text.as_bytes())?;
        replace(&file, text.as_bytes())?;
        Ok(FileWritten { written: true, version: version_of(text.as_bytes()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-edits-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder.canonicalize().unwrap()
    }

    #[test]
    fn only_files_of_the_sessions_own_folders_are_changed_and_none_of_gits() {
        let root = folder("own");
        std::fs::create_dir_all(root.join("work/.git")).unwrap();
        let folders = [root.join("work")];
        assert!(may_change(&folders, &root.join("work/src/moon.rs")));
        assert!(may_change(&folders, &root.join("work/.gitignore")));
        assert!(!may_change(&folders, &root.join("work/.git/config")));
        assert!(!may_change(&folders, &root.join("other/moon.rs")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lines_end_one_way_or_the_file_is_not_edited() {
        assert!(!ends_in_crlf("a\nb\n").unwrap());
        assert!(!ends_in_crlf("one line").unwrap());
        assert!(ends_in_crlf("a\r\nb").unwrap());
        assert!(ends_in_crlf("a\r\nb\n").is_err());
        assert!(ends_in_crlf("a\rb").is_err());
    }

    #[test]
    fn what_is_offered_to_edit_is_what_can_be() {
        let root = folder("offered");
        let file = root.join("moon.rs");
        std::fs::write(&file, "a\n").unwrap();
        let folders = [root.clone()];
        assert!(editable(&folders, &file, "a\n"));
        assert!(!editable(&folders, &file, "a\r\nb\n"), "it mixes how lines end");
        assert!(!editable(&folders, &file, "a\0b"));
        assert!(!editable(&[root.join("else")], &file, "a\n"));
        let mut only_read = std::fs::metadata(&file).unwrap().permissions();
        only_read.set_readonly(true);
        std::fs::set_permissions(&file, only_read.clone()).unwrap();
        assert!(!editable(&folders, &file, "a\n"));
        assert!(text_in(&root.join("moon.png"), b"text").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_written_over_keeps_who_may_run_it() {
        use std::os::unix::fs::PermissionsExt;
        let folder = folder("mode");
        let script = folder.join("run.sh");
        std::fs::write(&script, "old").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        replace(&script, b"new").unwrap();
        assert_eq!(std::fs::read(&script).unwrap(), b"new");
        assert_eq!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing is left beside it");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
