//! How a repository's files stand against its last commit, as one look at it says.

use std::{
    fs,
    path::Path,
    time::{Duration, SystemTime},
};

use anyhow::{Result, bail};
use icebow_proto::{FileChangeKind, LooseFile};
use sha2::{Digest as _, Sha256};

use super::{git, out};

/// What is not committed in a folder, and where the branch checked out there stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::files) struct Status {
    /// The commit checked out: none before the first.
    pub head: Option<String>,
    /// The branch it follows, such as `origin/main`, with how many commits that one lacks. None too
    /// for one that is gone.
    pub upstream: Option<(String, u32)>,
    pub loose: Vec<Loose>,
}

/// A file not as the last commit has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::files) struct Loose {
    pub path: String,
    pub kind: FileChangeKind,
    /// What git says of it, which tells one state of it from another.
    said: String,
}

impl Status {
    /// Looks at all of `folder`, each new file on its own.
    pub(in crate::files) fn of(folder: &Path) -> Result<Self> {
        let asked = ["status", "--porcelain=v2", "--branch", "--ahead-behind", "-z", "--no-renames"];
        let told = out(git(folder).args(asked).args(["--untracked-files=all", "--ignore-submodules=none"]))?;
        let (mut status, mut follows) = (Self::default(), None);
        for line in told.split(|byte| *byte == 0).map(String::from_utf8_lossy).filter(|line| !line.is_empty()) {
            let Some(about) = line.strip_prefix("# ") else {
                status.loose.push(Loose::read(&line)?);
                continue;
            };
            match about.split_once(' ') {
                Some(("branch.oid", at)) if at != "(initial)" => status.head = Some(at.to_owned()),
                Some(("branch.upstream", name)) => follows = Some(name.to_owned()),
                Some(("branch.ab", counts)) => {
                    let ahead = counts.split(' ').next().and_then(|ahead| ahead.strip_prefix('+')?.parse().ok());
                    status.upstream = follows.take().zip(ahead);
                }
                _ => {}
            }
        }
        Ok(status)
    }

    pub(in crate::files) fn into_files(self) -> Vec<LooseFile> {
        self.loose.into_iter().map(|one| LooseFile { path: one.path, kind: one.kind }).collect()
    }

    /// What tells this state of the files of `folder` from any other, and when the last of them that
    /// are not committed was changed. None when a file cannot be looked at closely enough.
    pub(in crate::files) fn mark(&self, folder: &Path) -> Option<([u8; 32], Option<SystemTime>)> {
        let (mut mark, mut latest) = (Sha256::new(), None);
        mark.update(self.head.as_deref().unwrap_or("none"));
        for Loose { path, said, .. } in &self.loose {
            if path.contains(char::REPLACEMENT_CHARACTER) || path.ends_with('/') {
                return None;
            }
            mark.update(format!("\0{said}\0{path}\0"));
            let Ok(about) = fs::symlink_metadata(folder.join(path)) else { continue };
            if about.is_dir() {
                return None;
            }
            let (written, (which, changed)) = (about.modified().ok()?, changed(&folder.join(path), &about)?);
            for at in [written, changed] {
                mark.update(format!("{} ", at.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos()));
                latest = latest.max(Some(at));
            }
            mark.update(format!("{} {which}", about.len()));
        }
        Some((mark.finalize().into(), latest))
    }
}

impl Loose {
    /// What is said of a file comes first, in as many words as its kind takes, and then its path.
    fn read(line: &str) -> Result<Self> {
        let words = match line.as_bytes().first() {
            Some(b'1') => 8,
            Some(b'u') => 10,
            Some(b'?') => 1,
            _ => bail!("git said something of a file that is not understood: {line}"),
        };
        let Some((end, _)) = line.match_indices(' ').nth(words - 1) else {
            bail!("git said too little of a file: {line}");
        };
        let (said, path) = (&line[..end], &line[end + 1..]);
        let kind = match said.split(' ').nth(1) {
            None => FileChangeKind::Added,
            Some(marks) if marks.contains('D') => FileChangeKind::Removed,
            Some(marks) if marks.contains('A') => FileChangeKind::Added,
            _ => FileChangeKind::Changed,
        };
        Ok(Self { path: path.to_owned(), kind, said: said.to_owned() })
    }
}

/// Which file it is, and when it last changed in any way, which the disk keeps by itself: a program can
/// make a file it wrote to look as old as before, and not this. None where the disk does not tell.
#[cfg(unix)]
fn changed(_: &Path, about: &fs::Metadata) -> Option<(String, SystemTime)> {
    use std::os::unix::fs::MetadataExt as _;
    let since = Duration::new(about.ctime().try_into().ok()?, about.ctime_nsec().try_into().ok()?);
    Some((format!("{} {:o}", about.ino(), about.mode()), SystemTime::UNIX_EPOCH + since))
}

#[cfg(windows)]
fn changed(path: &Path, _: &fs::Metadata) -> Option<(String, SystemTime)> {
    use std::os::windows::{fs::OpenOptionsExt as _, io::AsRawHandle as _};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FileBasicInfo,
        GetFileInformationByHandleEx,
    };
    /// From the year Windows counts from to the one Unix does, in the tenths of a microsecond it counts in.
    const TO_UNIX: i64 = 116_444_736_000_000_000;
    let as_it_is = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
    let file = fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(as_it_is).open(path).ok()?;
    let mut about = FILE_BASIC_INFO::default();
    let size = u32::try_from(size_of::<FILE_BASIC_INFO>()).ok()?;
    // SAFETY: the file stays open meanwhile, and `about` has the room it is said to have.
    let told =
        unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FileBasicInfo, (&raw mut about).cast(), size) };
    let since = u64::try_from(about.ChangeTime - TO_UNIX).ok().filter(|since| told != 0 && *since > 0)?;
    let since = Duration::new(since / 10_000_000, u32::try_from(since % 10_000_000 * 100).ok()?);
    Some((format!("{:x}", about.FileAttributes), SystemTime::UNIX_EPOCH + since))
}

/// What is not committed in `folder`.
pub(crate) fn loose(folder: &Path) -> Result<Vec<LooseFile>> {
    Ok(Status::of(folder)?.into_files())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::{repository, run};

    #[test]
    fn a_look_tells_each_file_not_committed_and_where_the_branch_stands() {
        let (home, repo) = repository("status");
        let clean = Status::of(&repo).unwrap();
        assert_eq!((clean.loose.len(), &clean.upstream), (0, &None));
        assert_eq!(clean.head.as_deref(), Some(run(&repo, &["rev-parse", "HEAD"]).as_str()));

        run(&repo, &["switch", "--quiet", "-c", "ebb", "--track", "main"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "second"]);
        std::fs::write(repo.join("tides.csv"), "changed\n").unwrap();
        std::fs::remove_file(repo.join("README.md")).unwrap();
        std::fs::create_dir_all(repo.join("new folder")).unwrap();
        std::fs::write(repo.join("new folder/a file.txt"), "new\n").unwrap();
        std::fs::write(repo.join("staged.txt"), "new\n").unwrap();
        run(&repo, &["add", "staged.txt"]);
        let status = Status::of(&repo).unwrap();
        assert_eq!(status.upstream, Some(("main".to_owned(), 1)));
        let mut said: Vec<_> = status.loose.iter().map(|one| (one.path.as_str(), one.kind)).collect();
        said.sort_by_key(|(path, _)| *path);
        let expected = [
            ("README.md", FileChangeKind::Removed),
            ("new folder/a file.txt", FileChangeKind::Added),
            ("staged.txt", FileChangeKind::Added),
            ("tides.csv", FileChangeKind::Changed),
        ];
        assert_eq!(said, expected);

        let (mark, written) = status.mark(&repo).unwrap();
        assert!(written.is_some());
        assert_eq!(Status::of(&repo).unwrap().mark(&repo).unwrap().0, mark);
        std::fs::write(repo.join("tides.csv"), "changed again\n").unwrap();
        assert_ne!(Status::of(&repo).unwrap().mark(&repo).unwrap().0, mark);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn files_both_sides_of_a_merge_changed_are_told() {
        let (home, repo) = repository("status-conflict");
        run(&repo, &["switch", "--quiet", "-c", "ebb"]);
        std::fs::write(repo.join("tides.csv"), "theirs\n").unwrap();
        run(&repo, &["commit", "--quiet", "-am", "theirs"]);
        run(&repo, &["switch", "--quiet", "main"]);
        std::fs::write(repo.join("tides.csv"), "ours\n").unwrap();
        run(&repo, &["commit", "--quiet", "-am", "ours"]);
        assert!(out(git(&repo).args(["-c", "user.name=Ada", "-c", "user.email=a@b.c", "merge", "ebb"])).is_err());
        let status = Status::of(&repo).unwrap();
        assert_eq!(status.loose.len(), 1);
        assert_eq!((status.loose[0].path.as_str(), status.loose[0].kind), ("tides.csv", FileChangeKind::Changed));
        let _ = std::fs::remove_dir_all(home);
    }
}
