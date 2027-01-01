//! How a worktree is made: on a branch that is here, on a new one that starts from another, or on
//! a pull request.

use std::{
    path::Path,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::Base;

use super::{Worktree, hooks};
use crate::files::{
    branch::{checked_out, fetch_trunk, trunk, trunk_base},
    git::{
        HANDS_OVER_WITHIN, from_afar, git,
        history::{is_surely_within, is_within},
        out,
        refs::commit_at,
        settings::{ORIGIN, origin_address},
    },
};

/// How long the branch of another computer's session is waited for.
const FETCHES_BASE_FOR: Duration = Duration::from_secs(10);

/// What a worktree is made on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Start<'a> {
    /// Its branch. One the person chose that is only on the remote gets a branch here that follows
    /// it. One Icebow makes starts from `base`: the trunk, the remote's when it holds the one here, or
    /// what the folder has checked out; it follows no other branch, so its first push makes a branch
    /// of its own name. For a session another computer started, it starts from `preferred` rather than
    /// the trunk if this repository has it, here or on the remote: never from whatever unrelated
    /// branch is checked out here.
    Branch { base: Base, preferred: Option<&'a str> },
    /// A pull request: on its branch, or, for one from a `fork`, on a branch `pr/<number>` here that
    /// follows none.
    Pull { number: u64, fork: bool },
}

impl Worktree {
    /// Makes the worktree again on its branch, as a session going on finds it: one whose branch
    /// went once merged starts it again from the trunk.
    pub(crate) fn make(&self) -> Result<()> {
        self.make_on(Start::Branch { base: Base::Trunk, preferred: None }, &Mutex::new(())).map(drop)
    }

    /// Makes the worktree, unless it stands already, and says by name what a new branch started from.
    /// `one_at_a_time` is held only while the repository's worktrees change: neither while a remote is
    /// waited for, nor while the project's own hooks run.
    pub(crate) fn make_on(&self, start: Start, one_at_a_time: &Mutex<()>) -> Result<Option<String>> {
        validate_branch(&self.branch)?;
        if !self.at.is_dir() || self.is_leftover() {
            self.fetch_for(start)?;
        }
        let hold = || one_at_a_time.lock().unwrap_or_else(PoisonError::into_inner);
        let held = hold();
        if self.stands()? {
            return Ok(None);
        }
        let parent = self.at.parent().context("a worktree has a folder to be made in")?;
        std::fs::create_dir_all(parent).with_context(|| format!("could not make {}", parent.display()))?;
        let _ = out(git(&self.origin).args(["worktree", "prune"]));
        let named = match start {
            Start::Branch { base, preferred } => self.add(base, preferred)?,
            Start::Pull { number, fork } => {
                self.add_pull(number, fork)?;
                None
            }
        };
        drop(held);
        self.initialize(one_at_a_time)?;
        Ok(named)
    }

    /// Has the remote hand over what the worktree is to start from, where that is there.
    fn fetch_for(&self, start: Start) -> Result<()> {
        match start {
            Start::Branch { base, preferred } => {
                let is_new = self.made && commit_at(&self.origin, &self.kept()).is_none();
                if is_new && matches!(base, Base::Trunk) {
                    if let Some(wanted) = preferred {
                        fetch_base(&self.origin, wanted);
                    }
                    if preferred.and_then(|wanted| preferred_base(&self.origin, wanted)).is_none() {
                        fetch_trunk(&self.origin);
                    }
                }
                Ok(())
            }
            Start::Pull { number, fork } => {
                let theirs = self.theirs(number, fork);
                let on_remote = if fork { format!("pull/{number}/head") } else { format!("heads/{}", self.branch) };
                let refspec = format!("+refs/{on_remote}:{theirs}");
                let fetched =
                    from_afar(git(&self.origin).args(["fetch", "--quiet", ORIGIN, &refspec]), HANDS_OVER_WITHIN);
                // A branch of this repository may be here as it was last seen, and gone from the remote.
                let is_here = || [theirs, self.kept()].iter().any(|name| commit_at(&self.origin, name).is_some());
                match fetched {
                    Err(why) if fork || !is_here() => Err(why.context(self.could_not_open(number))),
                    _ => Ok(()),
                }
            }
        }
    }

    /// The full name of the branch it is on.
    fn kept(&self) -> String {
        format!("refs/heads/{}", self.branch)
    }

    /// Where a pull request is, as last seen on the remote.
    fn theirs(&self, number: u64, fork: bool) -> String {
        if fork { format!("refs/remotes/origin/pr/{number}") } else { format!("refs/remotes/origin/{}", self.branch) }
    }

    fn could_not_open(&self, number: u64) -> String {
        format!("could not check out PR #{number} in {}", self.origin.display())
    }

    fn add(&self, base: Base, preferred: Option<&str>) -> Result<Option<String>> {
        let at = self.at.to_string_lossy();
        let mut add = git(&self.origin);
        add.args(["worktree", "add", "--quiet"]);
        let could_not = || format!("could not make a worktree of {}", self.origin.display());
        if commit_at(&self.origin, &self.kept()).is_some() {
            out(add.args([at.as_ref(), &self.branch])).with_context(could_not)?;
            return Ok(None);
        }
        if !self.made {
            let remote = format!("origin/{}", self.branch);
            out(add.args(["--track", "-b", &self.branch, &at, &remote])).with_context(could_not)?;
            return Ok(None);
        }
        let preferred = preferred.and_then(|wanted| preferred_base(&self.origin, wanted));
        let (from, named) = match (base, preferred) {
            (Base::Trunk, Some((from, named))) => (Some(from), Some(named)),
            (Base::Trunk, None) => (trunk_base(&self.origin), trunk(&self.origin)),
            (Base::Current, _) => (None, checked_out(&self.origin)),
        };
        out(add.args(["--no-track", "-b", &self.branch, &at, from.as_deref().unwrap_or("HEAD")]))
            .with_context(could_not)?;
        Ok(named)
    }

    /// Checks out a pull request as it is now. A branch here from an earlier session may hold commits
    /// found nowhere else: it moves only forward, and goes on following what it did. One with commits of
    /// its own is checked out as it is when it has all of the pull request, and otherwise left alone,
    /// the pull request being checked out on no branch, as it is when its branch is checked out
    /// elsewhere.
    fn add_pull(&self, number: u64, fork: bool) -> Result<()> {
        let (kept, theirs) = (self.kept(), self.theirs(number, fork));
        let (here, there) = (commit_at(&self.origin, &kept), commit_at(&self.origin, &theirs));
        let has_all = match (&here, &there) {
            (Some(here), Some(there)) => is_within(&self.origin, there, here),
            (here, _) => here.is_some(),
        };
        let on_its_branch = match (&here, &there) {
            _ if has_all => self.check_out(&[], &self.branch),
            (Some(here), Some(there)) if is_surely_within(&self.origin, here, there) => {
                self.check_out_further_on(here, there)
            }
            (Some(_), _) => Err(anyhow!("{} has commits the pull request lacks", self.branch)),
            (None, _) => {
                let follows = if fork { "--no-track" } else { "--track" };
                self.check_out(&[follows, "-b", &self.branch], &theirs)
            }
        };
        let or_on_none = if has_all && !fork { &kept } else { &theirs };
        on_its_branch
            .or_else(|_| self.check_out(&["--detach"], or_on_none))
            .with_context(|| self.could_not_open(number))
    }

    /// Makes the worktree where `from` is, in the way git is told `how`.
    fn check_out(&self, how: &[&str], from: &str) -> Result<()> {
        let mut add = git(&self.origin);
        add.args(["worktree", "add", "--quiet"]).args(how).arg(&self.at).arg(from);
        out(&mut add).map(drop)
    }

    /// Makes the worktree on its branch, moved on from the commit `here` to `there`: not where the branch
    /// is checked out elsewhere, or is no longer at `here`. It is taken first, as git moves a branch by
    /// its name without asking who has it checked out.
    fn check_out_further_on(&self, here: &str, there: &str) -> Result<()> {
        self.check_out(&["--no-checkout"], &self.branch)?;
        let moved = ["update-ref", "-m", "pull request: fast-forward", &self.kept(), there, here];
        let checked_out = out(git(&self.origin).args(moved))
            .and_then(|_| out(git(&self.at).args(["checkout", "--quiet", "--force", &self.branch, "--"])));
        if checked_out.is_err() {
            let _ = out(git(&self.origin).args(["worktree", "remove", "--force", "--"]).arg(&self.at));
        }
        checked_out.map(drop)
    }

    /// Brings in the ignored files the project wants in each worktree, and runs its hooks: a worktree
    /// whose hooks failed goes again.
    pub(super) fn initialize(&self, one_at_a_time: &Mutex<()>) -> Result<()> {
        if self.holds_a_fork() {
            return Ok(());
        }
        let initialized = hooks::copy_included(&self.origin, &self.at)
            .and_then(|()| hooks::run_setup(&self.origin, &self.at, &self.branch));
        if initialized.is_err() {
            let _held = one_at_a_time.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = out(git(&self.origin).args(["worktree", "remove", "--force", "--", &self.at.to_string_lossy()]));
            if let Some(parent) = self.at.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
        initialized
    }
}

/// The name a branch has here, and on the remote as last seen.
fn names(branch: &str) -> [String; 2] {
    [format!("refs/heads/{branch}"), format!("refs/remotes/origin/{branch}")]
}

fn fetch_base(origin: &Path, wanted: &str) {
    let wanted = wanted.trim();
    if validate_branch(wanted).is_ok() && origin_address(origin).is_some() {
        let [_, there] = names(wanted);
        let refspec = format!("+refs/heads/{wanted}:{there}");
        let _ = from_afar(git(origin).args(["fetch", "--quiet", ORIGIN, &refspec]), FETCHES_BASE_FOR);
    }
}

/// Where a session that goes on from the branch `wanted` of another computer's starts, and the name of
/// that branch: none when it is neither here nor on the remote, as last seen.
fn preferred_base(origin: &Path, wanted: &str) -> Option<(String, String)> {
    let wanted = wanted.trim();
    validate_branch(wanted).ok()?;
    let [here, there] = names(wanted);
    let from = match (commit_at(origin, &here), commit_at(origin, &there)) {
        (Some(at_here), Some(at_there)) if is_within(origin, &at_here, &at_there) => there,
        (Some(_), _) => here,
        (None, Some(_)) => there,
        (None, None) => return None,
    };
    Some((from, wanted.to_owned()))
}

/// Rejects branch names that could be interpreted as git flags or invalid refs.
pub(super) fn validate_branch(branch: &str) -> Result<()> {
    if branch.is_empty()
        || branch.starts_with('-')
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
        || branch.contains("..")
        || branch.contains("@{")
        || branch.contains("//")
        || branch
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\'))
    {
        bail!("invalid git branch name: {branch:?}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::{repository, run};

    #[test]
    fn a_branch_that_moved_as_its_pull_request_was_looked_at_is_left_where_it_went() {
        let (home, repo) = repository("same-pr-moved");
        run(&repo, &["branch", "tides"]);
        let commit = |after: &str, named: &str| run(&repo, &["commit-tree", "-p", after, "-m", named, "main^{tree}"]);
        let here = run(&repo, &["rev-parse", "tides"]);
        let (there, moved) = (commit(&here, "theirs"), commit(&here, "of its own"));
        run(&repo, &["branch", "--force", "tides", &moved]);
        let worktree = Worktree::for_pr(&home, "w1", "repo", repo.clone(), 7, "tides".into(), false);
        assert!(worktree.check_out_further_on(&here, &there).is_err());
        assert_eq!(run(&repo, &["rev-parse", "tides"]), moved);
        assert!(!worktree.at.exists(), "and the pull request can be checked out there on no branch");
        worktree.check_out_further_on(&moved, &commit(&moved, "theirs, later")).unwrap();
        assert_eq!(run(&worktree.at, &["log", "--format=%s", "-2"]), "theirs, later\nof its own");
        assert_eq!(run(&worktree.at, &["status", "--porcelain", "--branch"]), "## tides");
        let _ = std::fs::remove_dir_all(home);
    }
}
