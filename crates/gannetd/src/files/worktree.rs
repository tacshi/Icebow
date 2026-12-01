use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use gannet_proto::Base;

use super::{
    branch::{checked_out, trunk, trunk_base},
    git, out, word,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Worktree {
    pub origin: PathBuf,
    pub at: PathBuf,
    pub branch: String,
    /// Whether Gannet made the branch, and so may delete it once all of it is in the trunk.
    pub made: bool,
}

impl Worktree {
    /// A session's worktree on a branch of its own, `gannet/{session}`, that Gannet makes.
    pub(crate) fn of(home: &Path, session: &str, name: &str, origin: PathBuf) -> Self {
        let at = home.join("worktrees").join(session).join(name);
        Self { origin, at, branch: format!("gannet/{session}"), made: true }
    }

    /// A session's worktree on a branch the person chose, which Gannet never deletes.
    pub(crate) fn on(home: &Path, session: &str, name: &str, origin: PathBuf, branch: String) -> Self {
        Self { made: false, branch, ..Self::of(home, session, name, origin) }
    }

    /// Makes the worktree again on its branch, as a session going on finds it.
    pub(crate) fn make(&self) -> Result<()> {
        self.make_from(Base::Current).map(drop)
    }

    /// Makes the worktree on its branch. One the person chose that is only on the remote gets a
    /// branch here that follows it. One Gannet makes starts `from` the trunk, the remote's when it
    /// holds the one here, or from what the folder has checked out, and says by name where it
    /// started; it follows no other branch, so its first push makes a branch of its own name.
    pub(crate) fn make_from(&self, from: Base) -> Result<Option<String>> {
        if self.at.is_dir() {
            return Ok(None);
        }
        let parent = self.at.parent().context("a worktree has a folder to be made in")?;
        std::fs::create_dir_all(parent).with_context(|| format!("could not make {}", parent.display()))?;
        let _ = out(git(&self.origin).args(["worktree", "prune"]));
        let at = self.at.to_string_lossy();
        let kept = format!("refs/heads/{}", self.branch);
        let has_branch = out(git(&self.origin).args(["rev-parse", "--verify", "--quiet", &kept])).is_ok();
        let could_not = || format!("could not make a worktree of {}", self.origin.display());
        if has_branch {
            out(git(&self.origin).args(["worktree", "add", "--quiet", &at, &self.branch])).with_context(could_not)?;
            return Ok(None);
        }
        if !self.made {
            let remote = format!("origin/{}", self.branch);
            out(git(&self.origin).args(["worktree", "add", "--quiet", "--track", "-b", &self.branch, &at, &remote]))
                .with_context(could_not)?;
            return Ok(None);
        }
        let (base, named) = match from {
            Base::Trunk => (trunk_base(&self.origin), trunk(&self.origin)),
            Base::Current => (None, checked_out(&self.origin)),
        };
        let base = base.as_deref().unwrap_or("HEAD");
        out(git(&self.origin).args(["worktree", "add", "--quiet", "--no-track", "-b", &self.branch, &at, base]))
            .with_context(could_not)?;
        Ok(named)
    }

    pub(crate) fn remove(&self) -> bool {
        !self.at.is_dir() || out(git(&self.origin).args(["worktree", "remove", &self.at.to_string_lossy()])).is_ok()
    }

    /// Deletes a branch Gannet made when all of it is in the trunk, and says whether it is gone: one
    /// the person chose stays, unless they deleted it themselves.
    pub(crate) fn forget_branch(&self) -> bool {
        let kept = format!("refs/heads/{}", self.branch);
        if self.made
            && let Some(trunk) = trunk(&self.origin)
            && let Ok(head) = word(git(&self.origin).args(["rev-parse", "--verify", &kept]))
            && [format!("refs/heads/{trunk}"), format!("refs/remotes/origin/{trunk}")]
                .iter()
                .any(|target| out(git(&self.origin).args(["merge-base", "--is-ancestor", &head, target])).is_ok())
        {
            let _ = out(git(&self.origin).args(["branch", "--delete", &self.branch]));
        }
        if let Some(parent) = self.at.parent() {
            let _ = std::fs::remove_dir(parent);
        }
        git(&self.origin).args(["show-ref", "--verify", "--quiet", &kept]).status().is_ok_and(|s| s.code() == Some(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_made_from_a_base_starts_there_and_follows_no_branch_of_the_remote() {
        let home = std::env::temp_dir().join(format!("mf-worktree-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let done = git(&repo)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        run(&["init", "--quiet"]);
        run(&["commit", "--quiet", "--allow-empty", "-m", "first"]);
        run(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let main = run(&["rev-parse", "HEAD"]);
        run(&["switch", "--quiet", "-c", "tide-fix"]);
        run(&["commit", "--quiet", "--allow-empty", "-m", "fix tuesday"]);
        let worktree = Worktree::of(&home, "w7", "repo", repo.clone());
        assert_eq!(worktree.make_from(Base::Trunk).unwrap().as_deref(), Some("main"), "it says where it started");
        assert_eq!(word(git(&worktree.at).args(["rev-parse", "HEAD"])).unwrap(), main, "it starts from the base");
        assert_eq!(word(git(&worktree.at).args(["branch", "--show-current"])).unwrap(), "gannet/w7");
        let upstream = out(git(&repo).args(["rev-parse", "--abbrev-ref", "gannet/w7@{upstream}"]));
        assert!(upstream.is_err(), "its first push makes a branch of its own name");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_branch_the_person_chose_is_carried_on_from_here_or_the_remote_and_never_deleted() {
        let home = std::env::temp_dir().join(format!("mf-worktree-carried-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let done = git(&repo)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&["init", "--quiet"]);
        run(&["commit", "--quiet", "--allow-empty", "-m", "first"]);
        run(&["branch", "tide-fix"]);
        run(&["remote", "add", "origin", "https://example.com/tide-tables.git"]);
        run(&["update-ref", "refs/remotes/origin/staithes", "HEAD"]);
        let here = Worktree::on(&home, "w7", "repo", repo.clone(), "tide-fix".into());
        assert_eq!(here.make_from(Base::Trunk).unwrap(), None, "it starts nowhere new");
        assert_eq!(word(git(&here.at).args(["branch", "--show-current"])).unwrap(), "tide-fix");
        assert!(here.remove());
        assert!(!here.forget_branch(), "all of it is in main, and it stays: the person chose it");
        assert_eq!(word(git(&repo).args(["branch", "--list", "tide-fix"])).unwrap(), "tide-fix");
        let there = Worktree::on(&home, "w8", "repo", repo.clone(), "staithes".into());
        there.make().unwrap();
        assert_eq!(word(git(&there.at).args(["branch", "--show-current"])).unwrap(), "staithes");
        let follows = word(git(&repo).args(["rev-parse", "--abbrev-ref", "staithes@{upstream}"])).unwrap();
        assert_eq!(follows, "origin/staithes", "a branch only on the remote gets one here that follows it");
        let _ = std::fs::remove_dir_all(home);
    }
}
