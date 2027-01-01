//! The files of a repository as they were at some time, committed or not, kept in a commit of our own
//! that no branch has.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result};

use super::{
    git::{
        fed, git, out,
        refs::{commit_at, git_dir, keep_at, under},
        status::Status,
        word,
    },
    is_repository,
};

#[cfg(test)]
mod bench;
mod diffs;
mod put_back;

pub(crate) use diffs::{Changed, How, PLAIN_DIFF, changed, compared, diff, how_many_changed};
pub(super) use put_back::take_to;
pub(crate) use put_back::{Repository, Span, has_snapshot, laid_over, put_back, what_is_left};

/// Takes the files of `folder` as they are, committed or not, into the index at `index`. Git takes
/// none at all when one of its folders is a repository with no commit yet: that one is left out.
pub(super) fn take_in(folder: &Path, index: &Path) -> Result<()> {
    let with = |args: &[&str]| {
        let mut git = git(folder);
        git.env("GIT_INDEX_FILE", index).args(args);
        git
    };
    let Err(why) = out(&mut with(&["add", "--all", "--", "."])) else { return Ok(()) };
    let listed = out(&mut with(&["ls-files", "--others", "--exclude-standard", "-z"])).unwrap_or_default();
    let begun = |path: &&str| {
        let inner = folder.join(path);
        path.ends_with('/') && inner.join(".git").exists() && commit_at(&inner, "HEAD").is_none()
    };
    let begun: Vec<String> = listed
        .split(|byte| *byte == 0)
        .filter_map(|path| std::str::from_utf8(path).ok())
        .filter(begun)
        .map(|path| format!(":(exclude,literal){}", path.trim_end_matches('/')))
        .collect();
    if begun.is_empty() {
        return Err(why);
    }
    out(with(&["--no-literal-pathspecs", "add", "--all", "--", "."]).args(begun)).map(drop)
}

/// A name in `scratch` for an index of our own, so the repository's stays as it is.
fn scratch_index(scratch: &Path) -> Result<PathBuf> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(scratch).with_context(|| format!("could not make {}", scratch.display()))?;
    Ok(scratch.join(format!("index-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed))))
}

/// The tree that names the files of `folder` as they are, committed or not.
pub(super) fn files_of(scratch: &Path, folder: &Path) -> Result<String> {
    let kept = match git_dir(folder) {
        Some(kept) => kept,
        None => PathBuf::from(word(git(folder).args(["rev-parse", "--absolute-git-dir"]))?),
    };
    let index = scratch_index(scratch)?;
    let tree = || -> Result<String> {
        take_in(folder, &index)?;
        word(git(folder).env("GIT_INDEX_FILE", &index).arg("write-tree"))
    };
    let seeded = std::fs::copy(kept.join("index"), &index).is_ok();
    let made = tree().or_else(|why| {
        if !seeded {
            return Err(why);
        }
        let _ = std::fs::remove_file(&index);
        tree()
    });
    let _ = std::fs::remove_file(&index);
    made
}

/// Keeps the files of `folder` as they are, committed or not, at `name`, and says which commit holds them.
pub(crate) fn record(scratch: &Path, folder: &Path, name: &str) -> Result<String> {
    keep(folder, &files_of(scratch, folder)?, name)
}

/// Keeps the files `tree` names at `name`, and says which commit holds them.
fn keep(folder: &Path, tree: &str, name: &str) -> Result<String> {
    keep_after(folder, tree, name, None)
}

/// Keeps the files `tree` names at `name`, in a commit that follows `parent`, and says which it is.
pub(super) fn keep_after(folder: &Path, tree: &str, name: &str, parent: Option<&str>) -> Result<String> {
    let follows = parent.map(|parent| ["-p", parent]);
    let commit = word(
        git(folder)
            .args(["commit-tree", tree, "-m", name])
            .args(follows.iter().flatten())
            .env("GIT_AUTHOR_NAME", "Icebow")
            .env("GIT_AUTHOR_EMAIL", "icebow@localhost")
            .env("GIT_COMMITTER_NAME", "Icebow")
            .env("GIT_COMMITTER_EMAIL", "icebow@localhost"),
    )?;
    keep_at(folder, name, &commit)?;
    Ok(commit)
}

/// The files of a repository as one look found them, kept in a commit.
pub(crate) struct Look {
    pub commit: String,
    pub(super) status: Status,
}

/// The last look at a repository, which the next often finds unchanged.
struct Last {
    mark: [u8; 32],
    commit: String,
    name: String,
}

static LAST: LazyLock<Mutex<HashMap<PathBuf, Last>>> = LazyLock::new(Mutex::default);
/// How many repositories' last looks are kept.
const MOST: usize = 256;
/// How long before a look a file must have been written for its time to tell it from a later state:
/// two writes within one tick of a clock look alike. Some disks count in whole seconds.
const TICK: Duration = Duration::from_millis(20);
const SLOW_TICK: Duration = Duration::from_millis(2500);

/// Looks at the files of `folder` and keeps them at `name`, as [`record`] does. Files that are as the
/// last look found them, or as the last commit has them, are not taken in again.
pub(crate) fn look(scratch: &Path, folder: &Path, name: &str) -> Result<Look> {
    let last = || LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let status = Status::of(folder)?;
    let mark = status.mark(folder);
    let same = mark.and_then(|(mark, _)| {
        let found =
            last().get(folder).filter(|last| last.mark == mark).map(|last| (last.name.clone(), last.commit.clone()));
        found.filter(|(name, commit)| commit_at(folder, name).as_ref() == Some(commit))
    });
    if let Some((_, commit)) = same {
        keep_at(folder, name, &commit)?;
        return Ok(Look { commit, status });
    }
    let taken = SystemTime::now();
    let commit = match &status.head {
        Some(head) if status.loose.is_empty() => keep(folder, &format!("{head}^{{tree}}"), name)?,
        _ => record(scratch, folder, name)?,
    };
    let mut last = last();
    last.remove(folder);
    if let Some((mark, written)) = mark
        && written.is_none_or(|written| is_told_apart(written, taken))
    {
        if last.len() >= MOST {
            last.clear();
        }
        last.insert(folder.to_path_buf(), Last { mark, commit: commit.clone(), name: name.to_owned() });
    }
    Ok(Look { commit, status })
}

/// Whether a file `written` then would have another time on it if it were changed after `taken`.
fn is_told_apart(written: SystemTime, taken: SystemTime) -> bool {
    let whole = written.duration_since(SystemTime::UNIX_EPOCH).is_ok_and(|since| since.subsec_nanos() == 0);
    let tick = if whole { SLOW_TICK } else { TICK };
    taken.duration_since(written).is_ok_and(|since| since > tick)
}

/// Removes `refs/icebow/turns/<session>/*` snapshot refs recorded for an archived session.
pub(crate) fn prune_turn_refs(folder: &Path, session: &str) {
    if !is_repository(folder) || session.is_empty() {
        return;
    }
    let kept = under(folder, &format!("refs/icebow/turns/{session}"));
    if !kept.is_empty() {
        let gone: String = kept.keys().map(|name| format!("delete {name}\n")).collect();
        let _ = fed(git(folder).args(["update-ref", "--stdin"]), gone.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{
        bundle,
        git::spawned,
        tests::{repository, run},
    };

    fn said(repo: &Path, args: &[&str]) -> String {
        word(git(repo).args(args)).unwrap()
    }

    #[test]
    fn a_repository_just_begun_inside_another_does_not_keep_the_rest_from_being_recorded() {
        let (home, repo) = repository("just-begun");
        for inner in ["begun", "deep/er [x]"] {
            std::fs::create_dir_all(repo.join(inner)).unwrap();
            run(&repo.join(inner), &["init", "--quiet"]);
            std::fs::write(repo.join(inner).join("inside.txt"), "theirs\n").unwrap();
        }
        std::fs::write(repo.join("deep/notes.txt"), "kept\n").unwrap();
        let commit = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/before").unwrap();
        let listed = said(&repo, &["ls-tree", "-r", "--name-only", &commit]);
        assert_eq!(listed, ".gitignore\nREADME.md\ndeep/notes.txt\ntides.csv");
        let packed = bundle::pack(&repo, &home.join("staged")).unwrap();
        assert!(packed.patch.is_some(), "what is not committed goes along");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_snapshot_holds_the_files_as_they_are_and_leaves_the_repository_as_it_was() {
        let (home, repo) = repository("holds");
        std::fs::write(repo.join("README.md"), "# tide-tables\n\nFor Whitby.\n").unwrap();
        out(git(&repo).args(["add", "README.md"])).unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\nwed,05:51\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "spring tide on the 3rd\n").unwrap();
        std::fs::create_dir_all(repo.join("build")).unwrap();
        std::fs::write(repo.join("build/out.bin"), "not kept").unwrap();
        let (head, status) = (said(&repo, &["rev-parse", "HEAD"]), said(&repo, &["status", "--porcelain"]));

        let kept = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/before").unwrap();
        assert_eq!(said(&repo, &["rev-parse", "refs/icebow/turns/w1/1/before"]), kept);
        let files = said(&repo, &["ls-tree", "-r", "--name-only", &kept]);
        assert_eq!(files.lines().collect::<Vec<_>>(), [".gitignore", "README.md", "notes.txt", "tides.csv"]);
        assert_eq!(said(&repo, &["show", &format!("{kept}:tides.csv")]).lines().count(), 4);
        assert_eq!(said(&repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(said(&repo, &["status", "--porcelain"]), status);
        assert_eq!(said(&repo, &["branch", "--list"]), "* main");
        assert_eq!(said(&repo, &["log", "--oneline"]).lines().count(), 1);
        assert_eq!(said(&repo, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/tags"]), "refs/heads/main");
        assert_eq!(std::fs::read_dir(home.join("tmp")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_file_written_over_and_made_to_look_as_old_as_before_is_taken_in_again() {
        let (home, repo) = repository("look-as-old");
        let (scratch, file) = (home.join("tmp"), repo.join("new.txt"));
        let before = SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_700);
        let write = |text: &[u8]| {
            let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&file).unwrap();
            std::io::Write::write_all(&mut file, text).unwrap();
            file.set_modified(before).unwrap();
        };
        let held = |name: &str| {
            let look = look(&scratch, &repo, &format!("refs/icebow/turns/w1/{name}")).unwrap();
            run(&repo, &["show", &format!("{}:new.txt", look.commit)])
        };
        write(b"new\n");
        std::thread::sleep(TICK * 3);
        assert_eq!(held("1/before"), "new");
        write(b"old\n");
        assert_eq!(held("1/after"), "old");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_look_at_files_that_did_not_change_takes_nothing_in_again() {
        let (home, repo) = repository("look");
        let scratch = home.join("tmp");
        let look = |name: &str| {
            let started = spawned();
            let look = look(&scratch, &repo, &format!("refs/icebow/turns/w1/{name}")).unwrap();
            assert_eq!(run(&repo, &["rev-parse", &format!("refs/icebow/turns/w1/{name}")]), look.commit);
            (look.commit, spawned() - started - 1)
        };
        let files = |commit: &str| run(&repo, &["rev-parse", &format!("{commit}^{{tree}}")]);
        let (clean, _) = look("1/before");
        assert_eq!(files(&clean), files("HEAD"), "all is committed");
        assert_eq!(look("1/after"), (clean, 1));

        std::fs::write(repo.join("tides.csv"), "changed\n").unwrap();
        std::fs::write(repo.join("new.txt"), "new\n").unwrap();
        std::thread::sleep(TICK * 3);
        let (edited, _) = look("2/before");
        assert_eq!(files(&edited), files_of(&scratch, &repo).unwrap());
        assert_eq!(look("2/after"), (edited.clone(), 1));
        run(&repo, &["update-ref", "-d", "refs/icebow/turns/w1/2/before"]);
        run(&repo, &["update-ref", "-d", "refs/icebow/turns/w1/2/after"]);
        let (kept, started) = look("3/before");
        assert!(started > 1, "a commit that nothing holds any more may be gone");

        std::fs::write(repo.join("new.txt"), "old\n").unwrap();
        let (again, _) = look("3/after");
        assert_ne!(files(&again), files(&kept), "as long as before, and yet another");
        assert_eq!(files(&again), files_of(&scratch, &repo).unwrap());
        let _ = std::fs::remove_dir_all(home);
    }
}
