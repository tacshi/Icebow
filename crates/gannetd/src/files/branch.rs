use std::{
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result};
use gannet_proto::{BranchLeft, Branches, KnownBranch, ProjectId};

use super::{
    git,
    github::{self, BranchPr, MergedBranch, open_pulls},
    out, word,
};

const SHORT_COMMIT: usize = 7;

/// The branch a repository has checked out, read from its HEAD without running git, or the start
/// of its commit when it is on no branch.
pub(crate) fn checked_out(folder: &Path) -> Option<String> {
    let head = head(folder)?;
    if let Some(branch) = named(&head) {
        return Some(branch);
    }
    let commit = head.get(..SHORT_COMMIT)?;
    commit.chars().all(|c| c.is_ascii_hexdigit()).then(|| commit.to_owned())
}

/// The branch a repository has checked out, and none when it is on no branch.
pub(crate) fn on_branch(folder: &Path) -> Option<String> {
    named(&head(folder)?)
}

/// What a repository's HEAD says. A worktree's `.git` is a file naming where its HEAD is.
fn head(folder: &Path) -> Option<String> {
    let dot_git = folder.join(".git");
    let kept = if dot_git.is_dir() {
        dot_git
    } else {
        let pointer = std::fs::read_to_string(&dot_git).ok()?;
        folder.join(pointer.strip_prefix("gitdir:")?.trim())
    };
    Some(std::fs::read_to_string(kept.join("HEAD")).ok()?.trim().to_owned())
}

fn named(head: &str) -> Option<String> {
    let named = head.strip_prefix("ref:")?.trim();
    Some(named.strip_prefix("refs/heads/").unwrap_or(named).to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Branch {
    pub name: String,
    pub head: String,
}

impl Branch {
    pub(crate) fn of_its_own(folder: &Path) -> Option<Branch> {
        let name = word(git(folder).args(["symbolic-ref", "--quiet", "--short", "HEAD"])).ok()?;
        let trunk = trunk(folder)?;
        if name == trunk {
            return None;
        }
        let head = word(git(folder).args(["rev-parse", "--verify", "HEAD"])).ok()?;
        (!in_trunk(folder, &head, &trunk)).then_some(Branch { name, head })
    }

    /// Whether the work on this branch is in its trunk here, merged or rebased.
    pub(crate) async fn landed_here(&self, folder: &Path) -> bool {
        let (path, head) = (folder.to_path_buf(), self.head.clone());
        tokio::task::spawn_blocking(move || in_its_trunk(&path, &head)).await.unwrap_or(false)
    }

    /// Whether `pr` was merged holding the work on this branch: its head, or a later commit.
    pub(crate) async fn merged_in(&self, folder: &Path, pr: &BranchPr) -> bool {
        let BranchPr::Merged { head: merged } = pr else { return false };
        let (path, head, merged) = (folder.to_path_buf(), self.head.clone(), merged.clone());
        tokio::task::spawn_blocking(move || {
            head == merged || succeeds(git(&path).args(["merge-base", "--is-ancestor", &head, &merged]))
        })
        .await
        .unwrap_or(false)
    }

    /// Whether the work on this branch landed: in its trunk here, merged or rebased, or else in a
    /// pull request merged on GitHub, as one squashed into the trunk is.
    pub(crate) async fn landed(&self, folder: &Path) -> bool {
        if self.landed_here(folder).await {
            return true;
        }
        let Some(pr) = BranchPr::of(folder, &self.name).await else { return false };
        self.merged_in(folder, &pr).await
    }
}

/// What is left of the branch a pull request was merged from, on GitHub and here.
pub(crate) fn left_of(folder: &Path, merged: &MergedBranch) -> BranchLeft {
    let here = if merged.fork { Leftover::Gone } else { Leftover::of(folder, &merged.name, &merged.head) };
    match here {
        Leftover::Spare => BranchLeft::Deletable,
        _ if merged.deletable_there.is_some() => BranchLeft::Deletable,
        Leftover::Gone if !merged.there => BranchLeft::Deleted,
        _ => BranchLeft::Kept,
    }
}

/// Deletes what is left of the branch a pull request was merged from: on GitHub when the viewer
/// may, and here when it holds nothing the pull request lacks and no worktree has it checked out.
pub(crate) async fn delete_left(folder: &Path, merged: &MergedBranch) -> Result<()> {
    if let Some(id) = &merged.deletable_there {
        github::delete_ref(folder, id).await?;
    }
    if merged.fork {
        return Ok(());
    }
    let gone_there = !merged.there || merged.deletable_there.is_some();
    let (folder, merged) = (folder.to_path_buf(), merged.clone());
    tokio::task::spawn_blocking(move || delete_here(&folder, &merged.name, &merged.head, gone_there)).await?
}

/// What a pull request merged at `merged` left here of its branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leftover {
    /// There is no branch of that name.
    Gone,
    /// One holding nothing beyond what merged, checked out nowhere: it can be deleted.
    Spare,
    /// One holding work of its own, checked out in a worktree, or the trunk.
    Kept,
}

impl Leftover {
    /// What is left here of branch `name`, whose pull request merged at commit `merged`.
    fn of(folder: &Path, name: &str, merged: &str) -> Leftover {
        let kept = format!("refs/heads/{name}");
        let Ok(told) = git(folder).args(["rev-parse", "--verify", "--quiet", &kept]).output() else {
            return Leftover::Kept;
        };
        if !told.status.success() {
            return if told.status.code() == Some(1) { Leftover::Gone } else { Leftover::Kept };
        }
        let head = String::from_utf8_lossy(&told.stdout).trim().to_owned();
        let holds_no_more =
            head == merged || succeeds(git(folder).args(["merge-base", "--is-ancestor", &head, merged]));
        let spare = holds_no_more && trunk(folder).as_deref() != Some(name) && !in_a_worktree(folder, &kept);
        if spare { Leftover::Spare } else { Leftover::Kept }
    }
}

/// Deletes what a pull request merged at `merged` left here of its branch `name`: the branch when
/// it is spare, and, once it is `gone_there` too, what the repository remembers of it on `origin`.
fn delete_here(folder: &Path, name: &str, merged: &str, gone_there: bool) -> Result<()> {
    if Leftover::of(folder, name, merged) == Leftover::Spare {
        out(git(folder).args(["branch", "--delete", "--force", name]))?;
    }
    let remembered = format!("refs/remotes/origin/{name}");
    if gone_there && succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", &remembered])) {
        out(git(folder).args(["update-ref", "-d", &remembered]))?;
    }
    Ok(())
}

/// Whether a worktree of the repository has `branch`, a full ref, checked out.
fn in_a_worktree(folder: &Path, branch: &str) -> bool {
    let told = out(git(folder).args(["for-each-ref", "--format=%(refname)%00%(worktreepath)", branch]));
    let told = String::from_utf8_lossy(&told.unwrap_or_default()).into_owned();
    told.lines().any(|line| line.split_once('\0').is_some_and(|(name, at)| name == branch && !at.is_empty()))
}

fn in_its_trunk(folder: &Path, head: &str) -> bool {
    trunk(folder).is_some_and(|trunk| in_trunk(folder, head, &trunk))
}

fn succeeds(git: &mut Command) -> bool {
    git.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|done| done.success())
}

pub(super) fn trunk(folder: &Path) -> Option<String> {
    let origin = word(git(folder).args(["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]));
    if let Some((_, name)) = origin.ok().as_deref().and_then(|origin| origin.split_once('/')) {
        return Some(name.to_owned());
    }
    let named =
        |name: &&str| succeeds(git(folder).args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{name}")]));
    ["main", "master", "trunk"].into_iter().find(named).map(str::to_owned)
}

/// Where a new branch from the trunk starts: the remote's trunk when it holds the one here, as it
/// does once fetched past it, or else the trunk here.
pub(super) fn trunk_base(folder: &Path) -> Option<String> {
    let trunk = trunk(folder)?;
    let (here, there) = (format!("refs/heads/{trunk}"), format!("refs/remotes/origin/{trunk}"));
    let known = |name: &str| succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", name]));
    match (known(&here), known(&there)) {
        (true, true) if succeeds(git(folder).args(["merge-base", "--is-ancestor", &here, &there])) => Some(there),
        (true, _) => Some(here),
        (false, true) => Some(there),
        (false, false) => None,
    }
}

const FETCHES_FOR: Duration = Duration::from_secs(10);
const LOOKS_FOR: Duration = Duration::from_secs(3);

/// What a project's repository says about its branches, to choose where a new session's work goes:
/// the branch checked out, the trunk, the branches to carry on and the open pull requests. The
/// remote is fetched first, so a new branch from the trunk starts from what the remote has now; one
/// that does not answer in time is left as it was.
pub(crate) async fn branches(project: ProjectId, folder: &Path) -> Result<Branches> {
    let ((), pulls) = tokio::join!(fetch(folder), open_pulls(folder));
    let folder = folder.to_path_buf();
    let looked = tokio::task::spawn_blocking(move || {
        let local = listed(&folder, "refs/heads");
        let elsewhere = |known: &KnownBranch| known.name != "HEAD" && !local.iter().any(|here| here.name == known.name);
        let remote = listed(&folder, "refs/remotes/origin").into_iter().filter(elsewhere).collect();
        Branches {
            project,
            current: checked_out(&folder),
            trunk: trunk(&folder),
            own_work: Branch::of_its_own(&folder).is_some(),
            local,
            remote,
            pulls,
        }
    });
    let looked = tokio::time::timeout(LOOKS_FOR, looked).await;
    Ok(looked.context("The repository did not say its branches in time.")??)
}

async fn fetch(folder: &Path) {
    let mut fetch = tokio::process::Command::from(git(folder));
    fetch.args(["fetch", "--quiet", "origin"]).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let _ = tokio::time::timeout(FETCHES_FOR, fetch.status()).await;
}

const LISTED: usize = 30;

/// The newest branches under `refs`, named without it, each with the folder it is checked out in.
fn listed(folder: &Path, refs: &str) -> Vec<KnownBranch> {
    let newest = ["for-each-ref", "--sort=-committerdate", "--format=%(refname)%00%(worktreepath)", refs];
    let told = out(git(folder).args(newest)).unwrap_or_default();
    let known = |line: &str| {
        let (name, at) = line.split_once('\0')?;
        let name = name.strip_prefix(refs)?.strip_prefix('/')?.to_owned();
        Some(KnownBranch { name, checked_out: Some(at.to_owned()).filter(|at| !at.is_empty()) })
    };
    String::from_utf8_lossy(&told).lines().filter_map(known).take(LISTED).collect()
}

fn in_trunk(folder: &Path, head: &str, trunk: &str) -> bool {
    let targets = [format!("refs/heads/{trunk}"), format!("refs/remotes/origin/{trunk}")];
    targets.iter().filter(|target| succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", target]))).any(
        |target| {
            if succeeds(git(folder).args(["merge-base", "--is-ancestor", head, target])) {
                return true;
            }
            let picked = out(git(folder).args(["cherry", target, head])).unwrap_or_default();
            let picked = String::from_utf8_lossy(&picked);
            let mut commits = picked.lines().filter(|line| !line.trim().is_empty()).peekable();
            commits.peek().is_some() && commits.all(|line| line.starts_with('-'))
        },
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn repository(name: &str) -> (PathBuf, PathBuf) {
        let home = std::env::temp_dir().join(format!("mf-branch-{name}-{}", std::process::id()));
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
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
        std::fs::write(repo.join("README.md"), "# tide-tables\n").unwrap();
        run(&["add", "--all"]);
        run(&["commit", "--quiet", "-m", "first"]);
        (home, repo)
    }

    #[test]
    fn work_on_a_branch_of_its_own_has_landed_once_the_trunk_holds_it_merged_or_rebased() {
        let (home, repo) = repository("landed");
        let run = |args: &[&str]| {
            let done = git(&repo).args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com"]).args(args).output();
            assert!(done.unwrap().status.success(), "git {args:?}");
        };
        assert_eq!(Branch::of_its_own(&repo), None);
        run(&["switch", "--quiet", "-c", "tide-fix"]);
        assert_eq!(Branch::of_its_own(&repo), None);
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:10\n").unwrap();
        run(&["commit", "--quiet", "-am", "fix tuesday"]);
        let own = Branch::of_its_own(&repo).unwrap();
        assert_eq!(own.name, "tide-fix");
        assert!(!in_its_trunk(&repo, &own.head));
        run(&["switch", "--quiet", "main"]);
        std::fs::write(repo.join("README.md"), "# tide-tables\n\nFor Whitby.\n").unwrap();
        run(&["commit", "--quiet", "-am", "readme"]);
        run(&["cherry-pick", "--quiet", "tide-fix"]);
        assert!(in_its_trunk(&repo, &own.head), "a rebased copy of the work is the work");
        run(&["reset", "--quiet", "--hard", "HEAD~1"]);
        assert!(!in_its_trunk(&repo, &own.head));
        run(&["merge", "--quiet", "--no-edit", "tide-fix"]);
        assert!(in_its_trunk(&repo, &own.head));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_branch_checked_out_is_read_from_the_repository_and_from_a_worktree_of_it() {
        let (home, repo) = repository("checked-out");
        let run = |args: &[&str]| assert!(git(&repo).args(args).output().unwrap().status.success(), "git {args:?}");
        assert_eq!(checked_out(&repo).as_deref(), Some("main"));
        run(&["switch", "--quiet", "-c", "feature/tide-fix"]);
        assert_eq!(checked_out(&repo).as_deref(), Some("feature/tide-fix"));
        assert_eq!(on_branch(&repo).as_deref(), Some("feature/tide-fix"));
        run(&["switch", "--quiet", "--detach"]);
        let commit = word(git(&repo).args(["rev-parse", "--short=7", "HEAD"])).unwrap();
        assert_eq!(checked_out(&repo), Some(commit), "on no branch it is the commit");
        assert_eq!(on_branch(&repo), None, "and it is on no branch");
        let apart = home.join("apart");
        run(&["worktree", "add", "--quiet", "-b", "gannet/w7", &apart.to_string_lossy(), "main"]);
        assert_eq!(checked_out(&apart).as_deref(), Some("gannet/w7"));
        assert_eq!(on_branch(&apart).as_deref(), Some("gannet/w7"));
        assert_eq!(checked_out(&home), None, "a folder that is no repository has no branch");
        assert_eq!(on_branch(&home), None);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_branch_from_the_trunk_starts_from_the_remotes_when_it_holds_the_one_here_and_else_from_this_one() {
        let (home, repo) = repository("trunk-base");
        let run = |args: &[&str]| {
            let done = git(&repo).args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com"]).args(args).output();
            assert!(done.unwrap().status.success(), "git {args:?}");
        };
        assert_eq!(trunk_base(&repo).as_deref(), Some("refs/heads/main"), "with no remote, the trunk here");
        run(&["commit", "--quiet", "--allow-empty", "-m", "fetched"]);
        run(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        run(&["reset", "--quiet", "--hard", "HEAD~1"]);
        assert_eq!(trunk_base(&repo).as_deref(), Some("refs/remotes/origin/main"), "the remote's, ahead");
        run(&["commit", "--quiet", "--allow-empty", "-m", "only here"]);
        assert_eq!(trunk_base(&repo).as_deref(), Some("refs/heads/main"), "the one here, gone its own way");
        run(&["switch", "--quiet", "-c", "tide-fix"]);
        assert_eq!(trunk_base(&repo).as_deref(), Some("refs/heads/main"), "whatever the folder has checked out");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_merged_branch_left_here_can_go_only_while_it_holds_nothing_more_and_no_worktree_has_it() {
        let (home, repo) = repository("leftover");
        let run = |args: &[&str]| {
            let done = git(&repo).args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com"]).args(args).output();
            assert!(done.unwrap().status.success(), "git {args:?}");
        };
        let head = |name: &str| word(git(&repo).args(["rev-parse", name])).unwrap();
        run(&["switch", "--quiet", "-c", "tide-fix"]);
        run(&["commit", "--quiet", "--allow-empty", "-m", "fix tuesday"]);
        run(&["switch", "--quiet", "main"]);
        let merged = head("tide-fix");
        assert_eq!(Leftover::of(&repo, "tide-fix", &merged), Leftover::Spare, "the branch as it merged");
        assert_eq!(Leftover::of(&repo, "harbour", &merged), Leftover::Gone);
        assert_eq!(Leftover::of(&repo, "main", &merged), Leftover::Kept, "the trunk, though the merge holds it");
        run(&["switch", "--quiet", "tide-fix"]);
        run(&["commit", "--quiet", "--allow-empty", "-m", "more"]);
        assert_eq!(Leftover::of(&repo, "tide-fix", &merged), Leftover::Kept, "checked out, with work of its own");
        run(&["switch", "--quiet", "main"]);
        assert_eq!(Leftover::of(&repo, "tide-fix", &merged), Leftover::Kept, "with work of its own");
        run(&["branch", "--quiet", "--force", "tide-fix", &merged]);
        let apart = home.join("apart");
        run(&["worktree", "add", "--quiet", &apart.to_string_lossy(), "tide-fix"]);
        assert_eq!(Leftover::of(&repo, "tide-fix", &merged), Leftover::Kept, "in a worktree");
        run(&["worktree", "remove", &apart.to_string_lossy()]);
        assert_eq!(Leftover::of(&repo, "tide-fix", &merged), Leftover::Spare);

        run(&["update-ref", "refs/remotes/origin/tide-fix", &merged]);
        delete_here(&repo, "tide-fix", &merged, false).unwrap();
        let known = |name: &str| succeeds(git(&repo).args(["rev-parse", "--verify", "--quiet", name]));
        assert!(!known("refs/heads/tide-fix"), "the branch here goes");
        assert!(known("refs/remotes/origin/tide-fix"), "what is known of GitHub's stays while it is there");
        delete_here(&repo, "tide-fix", &merged, true).unwrap();
        assert!(!known("refs/remotes/origin/tide-fix"), "and goes with it");
        assert!(known("refs/heads/main"));
        let _ = std::fs::remove_dir_all(home);
    }
}
