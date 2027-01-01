//! A repository's branches and where they stand, read from git's own files without starting it. Where
//! they are kept in a way not read here, or cannot be read just now, git is asked instead.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, ErrorKind, Write as _},
    path::{Path, PathBuf},
};

use super::{git, is_object_id, out, word};

/// How many names a name may stand for, one after the other, as git has it.
const DEEPEST: usize = 5;

/// The `.git` directory of `folder`, following a worktree's `.git` file to it.
pub(in crate::files) fn git_dir(folder: &Path) -> Option<PathBuf> {
    let dot_git = folder.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let pointer = fs::read_to_string(&dot_git).ok()?;
    Some(folder.join(pointer.strip_prefix("gitdir:")?.trim()))
}

/// Where git keeps what it knows of a repository checked out in a folder.
pub(super) struct Kept {
    /// What is of this worktree alone: what it has checked out, and its index.
    pub own: PathBuf,
    /// What all worktrees of the repository share: its branches and its settings.
    pub common: PathBuf,
}

/// What a name stands for.
enum Stands {
    At(String),
    For(String),
}

impl Stands {
    fn read(text: &str) -> Option<Self> {
        let text = text.trim_end();
        match text.strip_prefix("ref:") {
            Some(name) => Some(Self::For(name.trim_start().to_owned())),
            None => is_object_id(text).then(|| Self::At(text.to_owned())),
        }
    }
}

impl Kept {
    /// None for a folder that is no repository's own, such as one within it.
    pub(super) fn of(folder: &Path) -> Option<Self> {
        let own = git_dir(folder)?;
        let common = match fs::read_to_string(own.join("commondir")) {
            Ok(common) => own.join(common.trim_end()),
            Err(why) if why.kind() == ErrorKind::NotFound => own.clone(),
            Err(_) => return None,
        };
        let is_git = own.join("HEAD").is_file() && common.join("objects").is_dir();
        is_git.then_some(Self { own, common })
    }

    /// As [`Self::of`], and none for a repository whose branches are not kept as files.
    pub(super) fn with_files(folder: &Path) -> Option<Self> {
        Self::of(folder).filter(|kept| kept.common.join("refs").is_dir() && !kept.common.join("reftable").exists())
    }

    /// As [`Self::of`], and none for a repository where commits may be told to follow others than they say
    /// themselves.
    pub(super) fn as_written(folder: &Path) -> Option<Self> {
        let kept = Self::with_files(folder)?;
        let replaced = fs::read_dir(kept.common.join("refs/replace")).is_ok_and(|mut any| any.next().is_some());
        let packed = || read(&kept.common.join("packed-refs")).is_ok_and(|all| !all.is_some_and(has_replaced));
        let grafted = kept.common.join("info/grafts").exists();
        (!replaced && !grafted && packed()).then_some(kept)
    }

    fn file(&self, name: &str) -> PathBuf {
        if name == "HEAD" { self.own.join(name) } else { self.common.join(name) }
    }

    fn stands(&self, name: &str) -> io::Result<Option<Stands>> {
        if let Some(text) = read(&self.file(name))? {
            return Ok(Stands::read(&text));
        }
        let Some(packed) = read(&self.common.join("packed-refs"))? else { return Ok(None) };
        let at = packed.lines().find_map(|line| line.split_once(' ').filter(|(_, listed)| *listed == name));
        Ok(at.and_then(|(at, _)| Stands::read(at)))
    }

    /// The last of the names that `name` stands for, one after the other, itself where it stands for
    /// none, and the commit that one is at. Fails where they go round, or are not read here.
    fn follow(&self, name: &str) -> io::Result<(String, Option<String>)> {
        let mut name = name.to_owned();
        for _ in 0..=DEEPEST {
            match self.stands(&name)? {
                Some(Stands::At(commit)) => return Ok((name, Some(commit))),
                Some(Stands::For(other)) if is_plain(&other) => name = other,
                Some(Stands::For(_)) => return Err(ErrorKind::InvalidData.into()),
                None => return Ok((name, None)),
            }
        }
        Err(ErrorKind::InvalidData.into())
    }

    fn under(&self, within: &str) -> io::Result<BTreeMap<String, String>> {
        let mut found = BTreeMap::new();
        let packed = read(&self.common.join("packed-refs"))?.unwrap_or_default();
        for (at, name) in packed.lines().filter_map(|line| line.split_once(' ')) {
            if name.strip_prefix(within).is_some_and(|rest| rest.starts_with('/')) && is_object_id(at) {
                found.insert(name.to_owned(), at.to_owned());
            }
        }
        let mut ahead = vec![within.to_owned()];
        while let Some(folder) = ahead.pop() {
            let entries = match fs::read_dir(self.common.join(&folder)) {
                Ok(entries) => entries,
                Err(why) if why.kind() == ErrorKind::NotFound => continue,
                Err(why) => return Err(why),
            };
            for entry in entries {
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else { continue };
                let name = format!("{folder}/{name}");
                if !is_plain(&name) {
                    continue;
                }
                if entry.file_type()?.is_dir() {
                    ahead.push(name);
                } else if let (_, Some(at)) = self.follow(&name)? {
                    found.insert(name, at);
                }
            }
        }
        Ok(found)
    }
}

fn has_replaced(packed: String) -> bool {
    packed.contains(" refs/replace/")
}

/// What the file at `at` says: none when there is none.
fn read(at: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(at) {
        Ok(text) => Ok(Some(text)),
        Err(why) if matches!(why.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        // A branch's folder, where another was named as a part of it.
        Err(_) if at.is_dir() => Ok(None),
        Err(why) => Err(why),
    }
}

/// Whether `name` is a full name as git keeps them, and a path that leads nowhere else.
fn is_plain(name: &str) -> bool {
    let part = |part: &str| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock");
    (name == "HEAD" || name.starts_with("refs/"))
        && name.split('/').all(part)
        && !name.contains("..")
        && !name.chars().any(|c| c.is_control() || matches!(c, '\\' | ':' | ' ' | '~' | '^' | '?' | '*' | '['))
}

/// The commit that `name`, a full name such as `refs/heads/main` or `HEAD`, stands at.
pub(in crate::files) fn commit_at(folder: &Path, name: &str) -> Option<String> {
    if is_plain(name)
        && let Some(kept) = Kept::with_files(folder)
        && let Ok((_, commit)) = kept.follow(name)
    {
        return commit;
    }
    word(git(folder).args(["rev-parse", "--verify", "--quiet", name])).ok().filter(|commit| !commit.is_empty())
}

/// The name that `name` stands for in the end, if it is one that stands for another.
pub(in crate::files) fn points_to(folder: &Path, name: &str) -> Option<String> {
    if let Some(kept) = Kept::with_files(folder)
        && let Ok((last, _)) = kept.follow(name)
    {
        return Some(last).filter(|last| last != name);
    }
    word(git(folder).args(["symbolic-ref", "--quiet", name])).ok()
}

/// All names under `within`, such as `refs/remotes`, by name, with the commit each stands at.
pub(in crate::files) fn under(folder: &Path, within: &str) -> BTreeMap<String, String> {
    if let Some(kept) = Kept::with_files(folder)
        && let Ok(found) = kept.under(within)
    {
        return found;
    }
    let told = out(git(folder).args(["for-each-ref", "--format=%(refname) %(objectname)", within]));
    let told = String::from_utf8_lossy(&told.unwrap_or_default()).into_owned();
    told.lines().filter_map(|line| line.split_once(' ')).map(|(name, at)| (name.to_owned(), at.to_owned())).collect()
}

/// The branches checked out in the other worktrees of the repository, its main one too unless it
/// `is_bare`, each with the commit it is at. None when they have to be asked of git.
pub(in crate::files) fn beside(folder: &Path, is_bare: bool) -> Option<Vec<(String, String)>> {
    let kept = Kept::with_files(folder)?;
    let linked = match fs::read_dir(kept.common.join("worktrees")) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>().ok()?.into_iter().map(|entry| entry.path()).collect(),
        Err(why) if why.kind() == ErrorKind::NotFound => Vec::new(),
        Err(_) => return None,
    };
    let own = fs::canonicalize(&kept.own).ok()?;
    let main = (!is_bare).then(|| kept.common.clone());
    let mut branches = Vec::new();
    for other in main.into_iter().chain(linked) {
        if fs::canonicalize(&other).is_ok_and(|other| other == own) {
            continue;
        }
        let Some(Stands::For(name)) = read(&other.join("HEAD")).ok()?.as_deref().and_then(Stands::read) else {
            continue;
        };
        let (name, at) = kept.follow(&name).ok()?;
        if let Some((branch, at)) = name.strip_prefix("refs/heads/").zip(at) {
            branches.push((branch.to_owned(), at));
        }
    }
    Some(branches)
}

/// Keeps `commit` at `name`, one of our own: written as git would, which takes longer to start than
/// this does in all.
pub(in crate::files) fn keep_at(folder: &Path, name: &str, commit: &str) -> anyhow::Result<()> {
    let ours = name.starts_with("refs/icebow/") && is_plain(name) && is_object_id(commit);
    if ours
        && let Some(kept) = Kept::with_files(folder)
        && write(&kept.common.join(name), commit).is_ok()
    {
        return Ok(());
    }
    out(git(folder).args(["update-ref", name, commit])).map(drop)
}

/// Writes `commit` to the file at `at` in one go, holding the lock git would.
fn write(at: &Path, commit: &str) -> io::Result<()> {
    let folder = at.parent().ok_or(ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let mut lock = at.as_os_str().to_owned();
    lock.push(".lock");
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&lock)?;
    let written = writeln!(file, "{commit}").and_then(|()| file.sync_all());
    drop(file);
    let written = written.and_then(|()| fs::rename(&lock, at));
    if written.is_err() {
        let _ = fs::remove_file(&lock);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{
        git::spawned,
        tests::{repository, run},
    };

    /// What git itself says of `folder`.
    fn told(folder: &Path, within: &str) -> BTreeMap<String, String> {
        let told = run(folder, &["for-each-ref", "--format=%(refname) %(objectname)", within]);
        told.lines().filter_map(|line| line.split_once(' ')).map(|(a, b)| (a.to_owned(), b.to_owned())).collect()
    }

    #[test]
    fn branches_are_read_as_git_says_them_without_starting_it() {
        let (home, repo) = repository("refs-read");
        let remote = home.join("remote.git");
        run(&home, &["init", "--quiet", "--bare", &remote.to_string_lossy()]);
        run(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
        for branch in ["tide/high", "tide/low", "ebb"] {
            run(&repo, &["branch", branch]);
        }
        run(&repo, &["push", "--quiet", "origin", "main", "tide/high"]);
        run(&repo, &["remote", "set-head", "origin", "main"]);
        run(&repo, &["pack-refs", "--all"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "second"]);
        run(&repo, &["branch", "--force", "ebb", "main"]);
        run(&repo, &["update-ref", "-d", "refs/heads/tide/low"]);
        run(&repo, &["symbolic-ref", "refs/remotes/origin/gone", "refs/remotes/origin/nowhere"]);
        let apart = home.join("apart");
        run(&repo, &["worktree", "add", "--quiet", "-b", "apart", &apart.to_string_lossy()]);

        for folder in [&repo, &apart] {
            let (head, listed) = (run(folder, &["rev-parse", "HEAD"]), told(folder, "refs"));
            let started = spawned();
            assert_eq!(commit_at(folder, "HEAD"), Some(head));
            assert_eq!(under(folder, "refs/heads"), {
                let heads = listed.iter().filter(|(name, _)| name.starts_with("refs/heads/"));
                heads.map(|(a, b)| (a.clone(), b.clone())).collect()
            });
            for (name, at) in &listed {
                assert_eq!(commit_at(folder, name).as_ref(), Some(at), "{name}");
            }
            assert_eq!(commit_at(folder, "refs/heads/tide/low"), None);
            assert_eq!(commit_at(folder, "refs/heads/tide"), None, "a folder of branches is none");
            assert_eq!(commit_at(folder, "refs/remotes/origin/gone"), None);
            let points = points_to(folder, "refs/remotes/origin/HEAD");
            assert_eq!(points.as_deref(), Some("refs/remotes/origin/main"));
            assert_eq!(spawned(), started, "git was not started");
        }
        let here = commit_at(&repo, "HEAD").unwrap();
        assert_eq!(beside(&repo, false), Some(vec![("apart".to_owned(), here.clone())]));
        assert_eq!(beside(&apart, false), Some(vec![("main".to_owned(), here)]));
        assert_eq!(beside(&apart, true), Some(Vec::new()), "one that is bare has nothing checked out");
        assert_eq!(commit_at(&repo, "refs/heads/../../HEAD"), None);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_name_that_stands_for_one_that_stands_for_another_stands_for_the_last() {
        let (home, repo) = repository("refs-chained");
        run(&repo, &["symbolic-ref", "refs/heads/neap", "refs/heads/main"]);
        run(&repo, &["symbolic-ref", "refs/heads/ebb", "refs/heads/neap"]);
        run(&repo, &["symbolic-ref", "HEAD", "refs/heads/ebb"]);
        let started = spawned();
        assert_eq!(points_to(&repo, "HEAD").as_deref(), Some("refs/heads/main"));
        assert_eq!(points_to(&repo, "refs/heads/main"), None);
        assert_eq!(spawned(), started, "git was not started");
        assert_eq!(run(&repo, &["symbolic-ref", "HEAD"]), "refs/heads/main", "as git says it");
        run(&repo, &["symbolic-ref", "refs/heads/neap", "refs/heads/unborn"]);
        assert_eq!(points_to(&repo, "HEAD").as_deref(), Some("refs/heads/unborn"));
        assert_eq!(run(&repo, &["symbolic-ref", "HEAD"]), "refs/heads/unborn");
        std::fs::write(repo.join(".git/refs/heads/neap"), "ref: refs/heads/ebb\n").unwrap();
        assert_eq!((points_to(&repo, "HEAD"), commit_at(&repo, "HEAD")), (None, None), "they go round");
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_commit_is_kept_at_a_name_of_our_own_as_git_would() {
        let (home, repo) = repository("refs-keep");
        let (commit, started) = (commit_at(&repo, "HEAD").unwrap(), spawned());
        let name = "refs/icebow/turns/w1/1/before";
        keep_at(&repo, name, &commit).unwrap();
        assert_eq!(spawned(), started, "git was not started");
        assert_eq!(run(&repo, &["rev-parse", name]), commit);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "second"]);
        let second = commit_at(&repo, "HEAD").unwrap();
        run(&repo, &["pack-refs", "--all"]);
        keep_at(&repo, name, &second).unwrap();
        assert_eq!(run(&repo, &["rev-parse", name]), second, "the newer of the two counts");
        run(&repo, &["fsck", "--strict"]);
        assert!(keep_at(&repo, "refs/icebow/turns/w1", &commit).is_err(), "it is a folder of names");
        let _ = fs::remove_dir_all(home);
    }
}
