//! How commits stand to each other. That never changes, so git is asked once for each pair in a
//! repository, unless that one is told otherwise than its commits say. What is to be deleted for good is
//! asked about anew, and of the commits alone.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex, PoisonError},
};

use sha2::{Digest as _, Sha256};

use super::{
    git, out,
    refs::{Kept, commit_at, under},
};

/// How many answers are kept at once.
const MOST: usize = 4096;

/// What was asked of a commit, and of another or a set of them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Asked {
    Stands(String, String),
    /// Whether it is the other, or came before it.
    Within(String, String),
    /// Whether it is in none of a set.
    Alone(String, [u8; 32]),
}

/// How a commit stands to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// It is the other, or came before it.
    Within,
    /// Each change on the way to it that the other lacks is there as a commit of its own, as it is
    /// once rebased onto it.
    Picked,
    Beyond,
}

/// The answers of each repository, by what its worktrees share.
static ANSWERS: LazyLock<Mutex<HashMap<(PathBuf, Asked), Stands>>> = LazyLock::new(Mutex::default);

/// Whom a question goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    /// Whoever was asked it before, or else git, as the repository has it.
    Any,
    /// Git, each time, and by what the commits themselves say.
    Commits,
}

impl Of {
    /// The answer to `asked`, from before or from `git`: none when it cannot say.
    fn answer(self, folder: &Path, asked: Asked, git: impl FnOnce() -> Option<Stands>) -> Option<Stands> {
        let Some(kept) = Some(self).filter(|of| *of == Self::Any).and_then(|_| Kept::as_written(folder)) else {
            return git();
        };
        let answers = || ANSWERS.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = (fs::canonicalize(&kept.common).unwrap_or_else(|_| kept.common.clone()), asked);
        if let Some(known) = answers().get(&asked) {
            return Some(*known);
        }
        let answer = git()?;
        // Where not all that came before a commit is here, it may yet be fetched, and the commit then
        // turn out to be within another.
        if answer != Stands::Beyond || !kept.common.join("shallow").exists() {
            let mut answers = answers();
            if answers.len() >= MOST {
                answers.clear();
            }
            answers.insert(asked, answer);
        }
        Some(answer)
    }

    fn git(self, folder: &Path) -> Command {
        let mut git = git(folder);
        if self == Self::Commits {
            git.arg("--no-replace-objects").env("GIT_GRAFT_FILE", "/dev/null");
        }
        git
    }
}

/// Whether `commit` is `other`, or came before it.
pub(in crate::files) fn is_within(folder: &Path, commit: &str, other: &str) -> bool {
    within(Of::Any, folder, commit, other)
}

/// As [`is_within`], for what is lost for good where it is not so.
pub(in crate::files) fn is_surely_within(folder: &Path, commit: &str, other: &str) -> bool {
    is_within(folder, commit, other) && within(Of::Commits, folder, commit, other)
}

fn within(of: Of, folder: &Path, commit: &str, other: &str) -> bool {
    if commit.is_empty() || other.is_empty() {
        return false;
    }
    let asked = Asked::Within(commit.to_owned(), other.to_owned());
    commit == other || of.answer(folder, asked, || beyond(of, folder, commit, &[other])) == Some(Stands::Within)
}

/// Whether `commit` goes beyond all that `others` name.
fn beyond(of: Of, folder: &Path, commit: &str, others: &[&str]) -> Option<Stands> {
    let told = out(of.git(folder).args(["rev-list", "--max-count=1", commit, "--not"]).args(others)).ok()?;
    Some(if told.trim_ascii().is_empty() { Stands::Within } else { Stands::Beyond })
}

/// How `commit` stands to `other`, its changes being looked for there one by one.
fn stands(of: Of, folder: &Path, commit: &str, other: &str) -> Option<Stands> {
    let stands = of.answer(folder, Asked::Stands(commit.to_owned(), other.to_owned()), || {
        let between = format!("{other}...{commit}");
        let asked = ["rev-list", "--right-only", "--cherry-mark", "--parents", &between];
        let told = String::from_utf8_lossy(&out(of.git(folder).args(asked)).ok()?).into_owned();
        if told.trim().is_empty() {
            return Some(Stands::Within);
        }
        // A merge has two commits before it, and no change of its own.
        let mut changes = told.lines().filter(|line| line.split(' ').count() <= 2).peekable();
        let picked = changes.peek().is_some() && changes.all(|line| line.starts_with('='));
        Some(if picked { Stands::Picked } else { Stands::Beyond })
    })?;
    // Which tells too whether it came before the other.
    let within = if stands == Stands::Within { Stands::Within } else { Stands::Beyond };
    of.answer(folder, Asked::Within(commit.to_owned(), other.to_owned()), || Some(within));
    Some(stands)
}

/// Whether the work up to `commit` is in `trunk`, here or as last seen on its remote, merged or
/// rebased.
pub(in crate::files) fn is_landed(folder: &Path, commit: &str, trunk: &str) -> bool {
    landed(Of::Any, folder, commit, trunk)
}

/// As [`is_landed`], for what is lost for good where it is not so.
pub(in crate::files) fn is_surely_landed(folder: &Path, commit: &str, trunk: &str) -> bool {
    is_landed(folder, commit, trunk) && landed(Of::Commits, folder, commit, trunk)
}

fn landed(of: Of, folder: &Path, commit: &str, trunk: &str) -> bool {
    let there = commit_at(folder, &format!("refs/remotes/origin/{trunk}"));
    let here = commit_at(folder, &format!("refs/heads/{trunk}"));
    if [&there, &here].into_iter().flatten().any(|trunk| trunk == commit) {
        return true;
    }
    // A trunk that holds the other has all that landed in either.
    let here = here.filter(|here| there.as_ref().is_none_or(|there| !within(of, folder, here, there)));
    let has = |trunk: &String| matches!(stands(of, folder, commit, trunk), Some(Stands::Within | Stands::Picked));
    there.iter().chain(&here).any(has)
}

/// Whether `commit` is on no branch of any remote, as they were last seen.
pub(in crate::files) fn is_unpushed(folder: &Path, commit: &str) -> bool {
    let remotes: BTreeSet<String> = under(folder, "refs/remotes").into_values().collect();
    if remotes.contains(commit) {
        return false;
    }
    if let (Some(only), 1) = (remotes.first(), remotes.len()) {
        return !is_within(folder, commit, only);
    }
    let mut told = Sha256::new();
    remotes.iter().for_each(|one| told.update(one.as_bytes()));
    let asked = Asked::Alone(commit.to_owned(), told.finalize().into());
    Of::Any.answer(folder, asked, || beyond(Of::Any, folder, commit, &["--remotes"])) == Some(Stands::Beyond)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{
        git::{refs::commit_at, spawned},
        tests::{repository, run},
    };

    fn commit(at: &Path, file: &str) -> String {
        std::fs::write(at.join(file), format!("{file}\n")).unwrap();
        run(at, &["add", "--all"]);
        run(at, &["commit", "--quiet", "-m", file]);
        commit_at(at, "HEAD").unwrap()
    }

    #[test]
    fn what_comes_before_a_commit_is_told_of_each_repository_by_itself() {
        let (home, repo) = repository("history-rewritten");
        run(&repo, &["switch", "--quiet", "-c", "ebb"]);
        let work = commit(&repo, "ebb.txt");
        run(&repo, &["switch", "--quiet", "main"]);
        let trunk = commit(&repo, "flood.txt");
        let (apart, grafted) = (home.join("apart"), home.join("grafted"));
        for copy in [&apart, &grafted] {
            run(&home, &["clone", "--quiet", "--no-local", &repo.to_string_lossy(), &copy.to_string_lossy()]);
        }
        run(&repo, &["replace", "--graft", &trunk, &work]);
        std::fs::create_dir_all(grafted.join(".git/info")).unwrap();
        std::fs::write(grafted.join(".git/info/grafts"), format!("{trunk} {work}\n")).unwrap();
        for told_otherwise in [&repo, &grafted] {
            assert!(is_within(told_otherwise, &work, &trunk));
        }
        assert!(!is_within(&apart, &work, &trunk), "what one repository is told is not so in another");
        run(&repo, &["replace", "-d", &trunk]);
        assert!(!is_within(&repo, &work, &trunk), "nor is it once it is told so no more");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn work_is_told_to_have_landed_or_been_pushed_and_git_is_asked_once() {
        let (home, repo) = repository("history");
        let remote = home.join("remote.git");
        run(&home, &["init", "--quiet", "--bare", &remote.to_string_lossy()]);
        run(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
        run(&repo, &["push", "--quiet", "origin", "main"]);
        let first = commit_at(&repo, "HEAD").unwrap();
        run(&repo, &["switch", "--quiet", "-c", "ebb"]);
        let work = commit(&repo, "ebb.txt");
        assert!(is_within(&repo, &first, &work) && !is_within(&repo, &work, &first));
        assert!(is_landed(&repo, &first, "main") && !is_landed(&repo, &work, "main"));
        assert!(is_unpushed(&repo, &work) && !is_unpushed(&repo, &first));

        let started = spawned();
        assert!(!is_landed(&repo, &work, "main") && is_unpushed(&repo, &work));
        assert!(!is_within(&repo, &work, &first));
        assert_eq!(spawned(), started, "nothing it was told before is asked again");

        run(&repo, &["push", "--quiet", "origin", "ebb"]);
        assert!(!is_unpushed(&repo, &work) && !is_landed(&repo, &work, "main"));
        run(&repo, &["switch", "--quiet", "main"]);
        commit(&repo, "flood.txt");
        run(&repo, &["cherry-pick", "ebb"]);
        assert!(is_landed(&repo, &work, "main"), "rebased onto the trunk here");
        let here = commit_at(&repo, "HEAD").unwrap();
        assert!(is_landed(&repo, &here, "main") && is_unpushed(&repo, &here));
        assert!(!is_landed(&repo, &"0".repeat(40), "main"), "git knows no such commit");
        let _ = std::fs::remove_dir_all(home);
    }
}
