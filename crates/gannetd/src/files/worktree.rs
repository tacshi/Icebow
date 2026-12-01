use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::{branch::trunk, git, out, word};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Worktree {
    pub origin: PathBuf,
    pub at: PathBuf,
    pub branch: String,
}

impl Worktree {
    pub(crate) fn of(home: &Path, session: &str, name: &str, origin: PathBuf) -> Self {
        let at = home.join("worktrees").join(session).join(name);
        Self { origin, at, branch: format!("gannet/{session}") }
    }

    pub(crate) fn make(&self) -> Result<()> {
        if self.at.is_dir() {
            return Ok(());
        }
        let parent = self.at.parent().context("a worktree has a folder to be made in")?;
        std::fs::create_dir_all(parent).with_context(|| format!("could not make {}", parent.display()))?;
        let _ = out(git(&self.origin).args(["worktree", "prune"]));
        let at = self.at.to_string_lossy();
        let kept = format!("refs/heads/{}", self.branch);
        let has_branch = out(git(&self.origin).args(["rev-parse", "--verify", "--quiet", &kept])).is_ok();
        let made = if has_branch {
            out(git(&self.origin).args(["worktree", "add", "--quiet", &at, &self.branch]))
        } else {
            out(git(&self.origin).args(["worktree", "add", "--quiet", "-b", &self.branch, &at, "HEAD"]))
        };
        made.map(drop).with_context(|| format!("could not make a worktree of {}", self.origin.display()))
    }

    pub(crate) fn remove(&self) -> bool {
        !self.at.is_dir() || out(git(&self.origin).args(["worktree", "remove", &self.at.to_string_lossy()])).is_ok()
    }

    /// Deletes the branch when all of it is in the trunk, and says whether it is gone.
    pub(crate) fn forget_branch(&self) -> bool {
        let kept = format!("refs/heads/{}", self.branch);
        if let Some(trunk) = trunk(&self.origin)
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
