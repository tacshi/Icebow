use std::{
    collections::HashMap,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result};
use icebow_proto::{BranchLeft, Branches, GitWork, KnownBranch, ProjectId};

use super::{
    git,
    github::{BranchPr, MergedBranch, same_commit},
    out, word,
};
use crate::files::forge::ForgeProvider;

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

/// Snapshot of a repository's local and remote-tracking branch tips, read in one `git for-each-ref`
/// call so settled sessions can be checked in memory without spawning git per session.
#[derive(Debug, Clone, Default)]
pub(crate) struct RepoRefs {
    pub trunk: Option<String>,
    pub heads: HashMap<String, String>,
    pub remotes: HashMap<String, String>,
}

impl RepoRefs {
    pub(crate) fn of(folder: &Path) -> Self {
        let trunk = trunk(folder);
        let mut heads = HashMap::new();
        let mut remotes = HashMap::new();
        let told = out(git(folder).args([
            "for-each-ref",
            "--format=%(refname)%00%(objectname)",
            "refs/heads",
            "refs/remotes/origin",
        ]))
        .unwrap_or_default();
        for line in String::from_utf8_lossy(&told).lines() {
            let Some((name, sha)) = line.split_once('\0') else { continue };
            if let Some(branch) = name.strip_prefix("refs/heads/") {
                heads.insert(branch.to_owned(), sha.to_owned());
            } else if let Some(branch) = name.strip_prefix("refs/remotes/origin/")
                && branch != "HEAD"
            {
                remotes.insert(branch.to_owned(), sha.to_owned());
            }
        }
        Self { trunk, heads, remotes }
    }

    /// Whether `branch` (not the trunk) still exists locally or as an `origin/*` ref.
    pub(crate) fn has_branch(&self, branch: &str) -> bool {
        !branch.is_empty()
            && self.trunk.as_deref() != Some(branch)
            && (self.heads.contains_key(branch) || self.remotes.contains_key(branch))
    }

    /// Whether any non-trunk local or `origin/*` branch sits at `head_sha`.
    pub(crate) fn has_sha(&self, head_sha: &str) -> bool {
        if head_sha.is_empty() {
            return false;
        }
        let not_trunk = |name: &String| self.trunk.as_deref() != Some(name.as_str());
        self.heads.iter().any(|(name, sha)| not_trunk(name) && same_commit(sha, head_sha))
            || self.remotes.iter().any(|(name, sha)| not_trunk(name) && same_commit(sha, head_sha))
    }

    /// Non-trunk local branch names currently pointing at `head_sha`.
    #[cfg(test)]
    pub(crate) fn local_branches_at(&self, head_sha: &str) -> Vec<String> {
        if head_sha.is_empty() {
            return Vec::new();
        }
        self.heads
            .iter()
            .filter(|(name, sha)| self.trunk.as_deref() != Some(name.as_str()) && same_commit(sha, head_sha))
            .map(|(name, _)| name.clone())
            .collect()
    }
}

/// Whether `branch` is the repository's trunk (`main`, `master`, `trunk`, or `origin/HEAD`).
pub(crate) fn is_trunk(folder: &Path, branch: &str) -> bool {
    !branch.is_empty() && trunk(folder).as_deref() == Some(branch)
}

/// Whether `folder` is on its trunk (or detached / with no trunk yet), rather than on a branch of
/// its own that the person checked out before starting a session.
pub(crate) fn on_trunk(folder: &Path) -> bool {
    match (on_branch(folder), trunk(folder)) {
        (Some(current), Some(trunk)) => current == trunk,
        _ => true,
    }
}

/// What a repository's HEAD says. A worktree's `.git` is a file naming where its HEAD is.
fn head(folder: &Path) -> Option<String> {
    let kept = super::git_dir(folder)?;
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
        let BranchPr::Merged { head: merged, .. } = pr else { return false };
        let (path, head, merged) = (folder.to_path_buf(), self.head.clone(), merged.clone());
        tokio::task::spawn_blocking(move || {
            head == merged || succeeds(git(&path).args(["merge-base", "--is-ancestor", &head, &merged]))
        })
        .await
        .unwrap_or(false)
    }

    /// Whether the work on this branch landed: in its trunk here, merged or rebased, or else in a
    /// pull request merged on its forge, as one squashed into the trunk is.
    pub(crate) async fn landed(&self, folder: &Path, forge: &dyn ForgeProvider) -> bool {
        if self.landed_here(folder).await {
            return true;
        }
        let Some(pr) = forge.branch_pr(folder, &self.name).await else { return false };
        self.merged_in(folder, &pr).await
    }
}

/// What is left of the branch a pull request was merged from, on its forge and here.
pub(crate) fn left_of(folder: &Path, merged: &MergedBranch) -> BranchLeft {
    let here = if merged.fork { Leftover::Gone } else { Leftover::of(folder, &merged.name, &merged.head) };
    match here {
        Leftover::Spare => BranchLeft::Deletable,
        _ if merged.deletable_there.is_some() => BranchLeft::Deletable,
        Leftover::Gone if !merged.there => BranchLeft::Deleted,
        _ => BranchLeft::Kept,
    }
}

/// Deletes what is left of the branch a pull request was merged from: on its forge when the viewer
/// may, and here when it holds nothing the pull request lacks and no worktree has it checked out.
pub(crate) async fn delete_left(folder: &Path, merged: &MergedBranch, forge: &dyn ForgeProvider) -> Result<()> {
    if let Some(id) = &merged.deletable_there {
        forge.delete_ref(folder, id).await?;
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
        out(git(folder).args(["branch", "--delete", "--force", "--", name]))?;
    }
    let remembered = format!("refs/remotes/origin/{name}");
    if gone_there && succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", &remembered])) {
        out(git(folder).args(["update-ref", "-d", &remembered]))?;
    }
    Ok(())
}

/// Whether a worktree of the repository has `branch`, a full ref, checked out.
pub(super) fn in_a_worktree(folder: &Path, branch: &str) -> bool {
    worktree_of(folder, branch).is_some()
}

/// The worktree path (main or linked) that has `branch`, a full ref, checked out.
fn worktree_of(folder: &Path, branch: &str) -> Option<std::path::PathBuf> {
    let told = out(git(folder).args(["for-each-ref", "--format=%(refname)%00%(worktreepath)", branch])).ok()?;
    let told = String::from_utf8_lossy(&told);
    told.lines().find_map(|line| {
        let (name, at) = line.split_once('\0')?;
        (name == branch && !at.is_empty()).then(|| std::path::PathBuf::from(at))
    })
}

pub(super) fn in_its_trunk(folder: &Path, head: &str) -> bool {
    trunk(folder).is_some_and(|trunk| in_trunk(folder, head, &trunk))
}

pub(super) fn succeeds(git: &mut Command) -> bool {
    git.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|done| done.success())
}

/// True only for a host-managed `--no-checkout` origin directory (where `.git` is a directory, not
/// a linked worktree's `.git` file) marked with `icebow.managed = true`.
pub(crate) fn is_managed_origin(folder: &Path) -> bool {
    if !folder.join(".git").is_dir() {
        return false;
    }
    word(git(folder).args(["config", "--local", "--bool", "--get", "icebow.managed"]))
        .is_ok_and(|value| value.eq_ignore_ascii_case("true"))
}

pub(super) fn is_clean(folder: &Path) -> bool {
    if is_managed_origin(folder) {
        return true;
    }
    out(git(folder).args(["status", "--porcelain", "--untracked-files=no"])).is_ok_and(|s| s.trim_ascii().is_empty())
}

/// Whether a settled worktree whose branch has already landed can safely run `git worktree remove --force`
/// without destroying tracked edits or untracked user source files (allowing only git-ignored files
/// and disposable lock/setup metadata files).
pub(super) fn can_force_remove_landed_worktree(folder: &Path) -> bool {
    let Ok(raw) = out(git(folder).args(["status", "--porcelain=v1", "-z", "--untracked-files=normal"])) else {
        return false;
    };
    raw.split(|b| *b == 0).filter(|entry| !entry.is_empty()).all(|entry| {
        let Some(path_bytes) = entry.strip_prefix(b"?? ") else {
            return false;
        };
        let Ok(rel) = std::str::from_utf8(path_bytes) else {
            return false;
        };
        if rel.is_empty() || rel.ends_with('/') {
            return false;
        }
        let Some(name) = Path::new(rel).file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        matches!(
            name,
            "Cargo.lock"
                | "package-lock.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "bun.lock"
                | "bun.lockb"
                | ".DS_Store"
                | "Thumbs.db"
                | ".setup-ran"
        )
    })
}

/// Whether `branch` was freshly created locally for this session at or after `since_ms` (including
/// renames of `session_key`), rather than being the trunk, a branch that predates the session, or a
/// local tracking checkout of an existing `origin/<branch>` ref.
pub(crate) fn branch_created_since(folder: &Path, branch: &str, session_key: &str, since_ms: u64) -> bool {
    if branch.is_empty() || trunk(folder).as_deref() == Some(branch) {
        return false;
    }
    if branch == session_key {
        return true;
    }
    let Ok(common) = word(git(folder).args(["rev-parse", "--git-common-dir"])) else {
        return false;
    };
    let mut log_path = folder.join(common).join("logs").join("refs").join("heads");
    for part in branch.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return false;
        }
        log_path.push(part);
    }
    let Ok(text) = std::fs::read_to_string(log_path) else {
        return false;
    };
    let renamed_prefix = format!("Branch: renamed refs/heads/{session_key} to ");
    if text
        .lines()
        .filter_map(|line| line.split_once('\t').map(|(_, subject)| subject.trim()))
        .any(|subject| subject.starts_with(&renamed_prefix))
    {
        return true;
    }
    let Some(oldest) = text.lines().find(|line| !line.trim().is_empty()) else {
        return false;
    };
    let Some((header, subject)) = oldest.split_once('\t') else {
        return false;
    };
    let subject = subject.trim();
    if subject == format!("branch: Created from origin/{branch}")
        || subject
            .strip_prefix("branch: Created from refs/remotes/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(_, remote_branch)| remote_branch == branch)
    {
        return false;
    }
    let mut tokens = header.split_whitespace().rev();
    let _tz = tokens.next();
    let Some(Ok(ts_secs)) = tokens.next().map(str::parse::<u64>) else {
        return false;
    };
    ts_secs >= since_ms / 1000
}

pub(crate) fn is_dirty(folder: &Path) -> bool {
    if is_managed_origin(folder) {
        return false;
    }
    out(git(folder).args(["status", "--porcelain"])).is_ok_and(|s| !s.trim_ascii().is_empty())
}

pub(crate) fn has_commits(folder: &Path) -> bool {
    succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", "HEAD"]))
}

/// Inspects `folder` for unshipped local git work (uncommitted changes or unpushed commits on its
/// current branch). `merged_heads` lists `head_sha`s of pull requests already merged for this
/// session so squash-merged branches whose remote ref was pruned are not re-offered as unpushed.
/// Returns `None` when `folder` is not a working git checkout or has nothing waiting to be
/// committed or pushed.
pub(crate) fn git_work(folder: &Path, has_forge: bool, merged_heads: &[String]) -> Option<GitWork> {
    if !super::is_repository(folder) || is_managed_origin(folder) {
        return None;
    }
    let dirty = is_dirty(folder);
    let has_remote = word(git(folder).args(["remote"])).is_ok_and(|out| !out.trim().is_empty());
    let branch = on_branch(folder);
    let on_trunk_now = match (&branch, trunk(folder)) {
        (Some(current), Some(default)) => *current == default,
        _ => true,
    };
    let unpushed = has_remote && has_unpushed_commits(folder, branch.as_deref(), on_trunk_now, merged_heads);
    if !dirty && !unpushed {
        return None;
    }
    Some(GitWork { dirty, unpushed, on_trunk: on_trunk_now, has_remote, has_forge: has_remote && has_forge })
}

fn has_unpushed_commits(folder: &Path, branch: Option<&str>, on_trunk_now: bool, merged_heads: &[String]) -> bool {
    let Ok(head) = word(git(folder).args(["rev-parse", "--verify", "--quiet", "HEAD"])) else {
        return false;
    };
    if head.is_empty() {
        return false;
    }
    if !on_trunk_now && in_its_trunk(folder, &head) {
        return false;
    }
    if !on_trunk_now
        && merged_heads.iter().any(|merged| {
            !merged.is_empty()
                && (same_commit(&head, merged)
                    || succeeds(git(folder).args(["merge-base", "--is-ancestor", &head, merged])))
        })
    {
        return false;
    }
    if let Some(name) = branch {
        let origin_ref = format!("refs/remotes/origin/{name}");
        if succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", &origin_ref])) {
            let range = format!("{origin_ref}..HEAD");
            return rev_list_has_commits(folder, &[&range]);
        }
        if let Ok(upstream) =
            word(git(folder).args(["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]))
        {
            let matches_branch =
                on_trunk_now || upstream.rsplit_once('/').is_some_and(|(_, remote_branch)| remote_branch == name);
            if matches_branch {
                let range = format!("{upstream}..HEAD");
                return rev_list_has_commits(folder, &[&range]);
            }
        }
    }
    rev_list_has_commits(folder, &["HEAD", "--not", "--remotes"])
}

fn rev_list_has_commits(folder: &Path, args: &[&str]) -> bool {
    let mut cmd = git(folder);
    cmd.args(["rev-list", "--max-count=1"]).args(args);
    word(&mut cmd).is_ok_and(|out| !out.trim().is_empty())
}

fn same_folder(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn is_busy(folder: &Path, busy: &[std::path::PathBuf]) -> bool {
    busy.iter().any(|active| same_folder(folder, active))
}

/// Fetches `origin` (pruning deleted remote branches), returns `folder` to its trunk when it was
/// left cleanly on `unstrand`, and fast-forwards the local trunk to `origin/<trunk>` when safe.
pub(crate) async fn sync_trunk(folder: &Path, unstrand: Option<String>, busy: Vec<std::path::PathBuf>) {
    fetch(folder).await;
    let folder = folder.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        fast_forward_trunk(&folder, unstrand.as_deref(), &busy);
    })
    .await;
}

/// Returns `folder` to its trunk if it is cleanly stranded on `unstrand`, and fast-forwards the
/// local trunk to `origin/<trunk>` whenever local trunk is a clean ancestor of the remote's.
pub(crate) fn fast_forward_trunk(folder: &Path, unstrand: Option<&str>, busy: &[std::path::PathBuf]) {
    let Some(trunk) = trunk(folder) else { return };
    let (here, there) = (format!("refs/heads/{trunk}"), format!("refs/remotes/origin/{trunk}"));
    if let Some(stranded) = unstrand.filter(|b| !b.is_empty() && *b != trunk)
        && on_branch(folder).as_deref() == Some(stranded)
        && !is_busy(folder, busy)
        && is_clean(folder)
        && succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", &here]))
        && !in_a_worktree(folder, &here)
    {
        let _ = out(git(folder).args(["switch", "--quiet", "--", &trunk]));
    }
    if !succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", &here]))
        || !succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", &there]))
    {
        return;
    }
    let head_here = word(git(folder).args(["rev-parse", &here])).unwrap_or_default();
    let head_there = word(git(folder).args(["rev-parse", &there])).unwrap_or_default();
    if head_here.is_empty()
        || head_here == head_there
        || !succeeds(git(folder).args(["merge-base", "--is-ancestor", &here, &there]))
    {
        return;
    }
    match worktree_of(folder, &here) {
        Some(wt) => {
            if !is_busy(&wt, busy) && is_clean(&wt) {
                let _ = out(git(&wt).args(["merge", "--ff-only", "--quiet", &there]));
            }
        }
        None => {
            let _ = out(git(folder).args(["fetch", "--quiet", ".", &format!("{there}:{here}")]));
        }
    }
}

/// Tidies a session-made branch `name` once its work landed (in trunk or at `landed_head`):
/// removes any clean linked worktree checked out on it, returns `folder` to trunk if cleanly
/// stranded on it, fast-forwards trunk, and deletes the local branch (plus stale `origin/<name>`
/// when `remote_gone`). Returns whether `refs/heads/<name>` is now gone.
pub(crate) fn tidy_landed_branch(
    folder: &Path,
    name: &str,
    landed_head: Option<&str>,
    remote_gone: bool,
    busy: &[std::path::PathBuf],
) -> bool {
    if name.is_empty() || trunk(folder).as_deref() == Some(name) {
        return false;
    }
    let kept = format!("refs/heads/{name}");
    let _ = out(git(folder).args(["worktree", "prune"]));
    if let Ok(head) = word(git(folder).args(["rev-parse", "--verify", "--quiet", &kept])) {
        let in_merged = landed_head.is_some_and(|merged| {
            !merged.is_empty()
                && (head == merged || succeeds(git(folder).args(["merge-base", "--is-ancestor", &head, merged])))
        });
        if !in_merged && !in_its_trunk(folder, &head) {
            return false;
        }
        if let Some(wt) = worktree_of(folder, &kept)
            && wt.join(".git").is_file()
            && !is_busy(&wt, busy)
        {
            let wt_str = wt.to_string_lossy();
            let mut removed = out(git(folder).args(["worktree", "remove", "--", &wt_str]));
            if removed.is_err() && can_force_remove_landed_worktree(&wt) {
                removed = out(git(folder).args(["worktree", "remove", "--force", "--", &wt_str]));
            }
            if removed.is_ok()
                && let Some(parent) = wt.parent()
            {
                let _ = std::fs::remove_dir(parent);
            }
        }
        fast_forward_trunk(folder, Some(name), busy);
        if !in_a_worktree(folder, &kept) {
            let _ = out(git(folder).args(["branch", "--delete", "--force", "--", name]));
        }
    } else {
        fast_forward_trunk(folder, None, busy);
    }
    let remembered = format!("refs/remotes/origin/{name}");
    if remote_gone && succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", &remembered])) {
        let _ = out(git(folder).args(["update-ref", "-d", &remembered]));
    }
    git(folder)
        .args(["show-ref", "--verify", "--quiet", &kept])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.code() == Some(1))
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

/// Fetches the latest trunk from `origin` (if `origin` exists) with a hard timeout so a new
/// worktree from `Base::Trunk` starts from the latest remote trunk rather than a stale ref.
pub(super) fn fetch_trunk(folder: &Path) {
    let Some(trunk) = trunk(folder) else { return };
    if !succeeds(git(folder).args(["remote", "get-url", "origin"])) {
        return;
    }
    let refspec = format!("+refs/heads/{trunk}:refs/remotes/origin/{trunk}");
    let Ok(mut child) =
        git(folder).args(["fetch", "--quiet", "origin", &refspec]).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    else {
        return;
    };
    let deadline = std::time::Instant::now() + FETCHES_FOR;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return,
        }
    }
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
const LOOKS_FOR: Duration = Duration::from_secs(10);

/// What a project's repository says about its branches, to choose where a new session's work goes:
/// the branch checked out, the trunk, the branches to carry on and the open pull requests. The
/// remote is fetched first, so a new branch from the trunk starts from what the remote has now; one
/// that does not answer in time is left as it was.
pub(crate) async fn branches(
    project: ProjectId,
    folder: &Path,
    busy: Vec<std::path::PathBuf>,
    forge: &dyn ForgeProvider,
) -> Result<Branches> {
    let ((), pulls) = tokio::join!(fetch(folder), forge.open_pulls(folder));
    let folder = folder.to_path_buf();
    let looked = tokio::task::spawn_blocking(move || {
        fast_forward_trunk(&folder, None, &busy);
        let local = listed(&folder, "refs/heads");
        let elsewhere = |known: &KnownBranch| known.name != "HEAD" && !local.iter().any(|here| here.name == known.name);
        let remote = listed(&folder, "refs/remotes/origin").into_iter().filter(elsewhere).collect();
        Branches {
            project,
            current: checked_out(&folder),
            trunk: trunk(&folder),
            own_work: Branch::of_its_own(&folder).is_some(),
            dirty: is_dirty(&folder),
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
    fetch
        .args(["fetch", "--quiet", "--prune", "origin"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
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
        run(&["worktree", "add", "--quiet", "-b", "icebow/w7", &apart.to_string_lossy(), "main"]);
        assert_eq!(checked_out(&apart).as_deref(), Some("icebow/w7"));
        assert_eq!(on_branch(&apart).as_deref(), Some("icebow/w7"));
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

    #[tokio::test]
    async fn sync_trunk_unstrands_a_landed_branch_and_fast_forwards_local_main_checked_out_or_not() {
        let (home, repo) = repository("sync-trunk");
        let (remote, colleague) = (home.join("remote.git"), home.join("colleague"));
        let run_at = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run_at(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        run_at(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run_at(&repo, &["push", "--quiet", "-u", "origin", "main"]);
        run_at(&home, &["clone", "--quiet", remote.to_str().unwrap(), colleague.to_str().unwrap()]);

        // Simulate an in-place session leaving `repo` on `fix-quota`, whose PR squash-merged on origin.
        run_at(&repo, &["switch", "--quiet", "-c", "fix-quota"]);
        std::fs::write(repo.join("notes.txt"), "quota\n").unwrap();
        run_at(&repo, &["add", "--all"]);
        run_at(&repo, &["commit", "--quiet", "-m", "fix quota"]);
        run_at(&repo, &["push", "--quiet", "-u", "origin", "fix-quota"]);

        std::fs::write(colleague.join("notes.txt"), "quota\n").unwrap();
        run_at(&colleague, &["add", "--all"]);
        run_at(&colleague, &["commit", "--quiet", "-m", "squash fix quota (#60)"]);
        run_at(&colleague, &["push", "--quiet", "origin", "main"]);
        run_at(&colleague, &["push", "--quiet", "origin", "--delete", "fix-quota"]);
        let latest = word(git(&colleague).args(["rev-parse", "HEAD"])).unwrap();

        sync_trunk(&repo, Some("fix-quota".into()), Vec::new()).await;
        assert_eq!(on_branch(&repo).as_deref(), Some("main"), "repo returns from landed branch to main");
        assert_eq!(word(git(&repo).args(["rev-parse", "HEAD"])).unwrap(), latest, "local main is fast-forwarded");
        assert!(
            !succeeds(git(&repo).args(["rev-parse", "--verify", "--quiet", "refs/remotes/origin/fix-quota"])),
            "deleted remote branch is pruned"
        );

        // Even while `repo` works on an unmerged branch `wip`, `main` fast-forwards in the background.
        run_at(&repo, &["switch", "--quiet", "-c", "wip"]);
        run_at(&repo, &["commit", "--quiet", "--allow-empty", "-m", "work in progress"]);
        std::fs::write(colleague.join("README.md"), "# tide-tables\n\nUpdated.\n").unwrap();
        run_at(&colleague, &["commit", "--quiet", "-am", "update readme"]);
        run_at(&colleague, &["push", "--quiet", "origin", "main"]);
        let newer = word(git(&colleague).args(["rev-parse", "HEAD"])).unwrap();

        sync_trunk(&repo, None, Vec::new()).await;
        assert_eq!(on_branch(&repo).as_deref(), Some("wip"), "active unmerged branch stays checked out");
        assert_eq!(
            word(git(&repo).args(["rev-parse", "refs/heads/main"])).unwrap(),
            newer,
            "local main still fast-forwards when not checked out"
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn tidying_a_landed_session_branch_removes_clean_extra_worktrees_and_keeps_dirty_ones() {
        let (home, repo) = repository("tidy-extra-wt");
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        let extra = home.join("tmp-w57").join("repo");
        std::fs::create_dir_all(extra.parent().unwrap()).unwrap();
        run(&repo, &["worktree", "add", "--quiet", "-b", "fix-offer", &extra.to_string_lossy(), "main"]);
        run(&extra, &["commit", "--quiet", "--allow-empty", "-m", "fix offer"]);
        let head = word(git(&extra).args(["rev-parse", "HEAD"])).unwrap();

        std::fs::write(extra.join("scratch.txt"), "uncommitted\n").unwrap();
        assert!(!tidy_landed_branch(&repo, "fix-offer", Some(&head), true, &[]), "dirty extra worktree is preserved");
        assert!(extra.is_dir());

        std::fs::remove_file(extra.join("scratch.txt")).unwrap();
        std::fs::write(extra.join("Cargo.lock"), "disposable\n").unwrap();
        assert!(
            tidy_landed_branch(&repo, "fix-offer", Some(&head), true, &[]),
            "landed extra worktree with disposable lockfile and branch go"
        );
        assert!(!extra.exists(), "extra worktree directory is removed");
        assert!(!succeeds(git(&repo).args(["rev-parse", "--verify", "--quiet", "refs/heads/fix-offer"])));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn repo_refs_matches_non_trunk_local_branches_by_head_sha() {
        let (home, repo) = repository("refs-by-sha");
        let run = |args: &[&str]| {
            let done = git(&repo).args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com"]).args(args).output();
            assert!(done.unwrap().status.success(), "git {args:?}");
        };
        let main_sha = word(git(&repo).args(["rev-parse", "main"])).unwrap();
        run(&["switch", "--quiet", "-c", "feat/multi-host"]);
        run(&["commit", "--quiet", "--allow-empty", "-m", "multi-host"]);
        let feat_sha = word(git(&repo).args(["rev-parse", "HEAD"])).unwrap();
        run(&["switch", "--quiet", "main"]);

        let refs = RepoRefs::of(&repo);
        assert!(refs.local_branches_at(&main_sha).is_empty(), "trunk is excluded");
        assert_eq!(refs.local_branches_at(&feat_sha), vec!["feat/multi-host".to_owned()]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn branch_created_since_distinguishes_session_branches_from_preexisting_ones() {
        let (home, repo) = repository("branch-created-since");
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        let remote = home.join("origin.git");
        run(&repo, &["init", "--bare", "--quiet", &remote.to_string_lossy()]);
        run(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
        run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
        run(&repo, &["switch", "--quiet", "-c", "preexisting"]);
        run(&repo, &["push", "--quiet", "-u", "origin", "preexisting"]);
        run(&repo, &["switch", "--quiet", "main"]);
        run(&repo, &["branch", "-D", "--quiet", "preexisting"]);
        run(&repo, &["branch", "--quiet", "old-local", "main"]);

        let future_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            .saturating_add(10_000) as u64;
        assert!(!branch_created_since(&repo, "old-local", "w1", future_ms), "predates session");

        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let wt = home.join("wt-w1").join("repo");
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        run(&repo, &["worktree", "add", "--quiet", "-b", "w1", &wt.to_string_lossy(), "refs/remotes/origin/main"]);
        run(&wt, &["branch", "--move", "tide-fix"]);
        assert!(branch_created_since(&wt, "tide-fix", "w1", now_ms), "renamed session branch stays owned");

        run(&wt, &["checkout", "--quiet", "preexisting"]);
        assert!(!branch_created_since(&wt, "preexisting", "w1", now_ms), "tracking checkout of origin/* excluded");

        run(&wt, &["checkout", "--quiet", "-b", "feat/fresh", "refs/remotes/origin/main"]);
        assert!(branch_created_since(&wt, "feat/fresh", "w1", now_ms), "freshly created branch is owned");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn git_work_tracks_dirty_unpushed_and_clean_synced_states_across_trunk_and_worktrees() {
        let (home, repo) = repository("git-work");
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };

        // Clean local-only repo without remote has no unshipped work.
        assert_eq!(git_work(&repo, false, &[]), None);

        // Dirty file in local-only repo on main.
        std::fs::write(repo.join("draft.txt"), "hello").unwrap();
        assert_eq!(
            git_work(&repo, false, &[]),
            Some(GitWork { dirty: true, unpushed: false, on_trunk: true, has_remote: false, has_forge: false })
        );
        std::fs::remove_file(repo.join("draft.txt")).unwrap();

        // Add bare remote and push main -> clean & synced.
        let remote = home.join("origin.git");
        run(&repo, &["init", "--bare", "--quiet", &remote.to_string_lossy()]);
        run(&repo, &["remote", "add", "origin", &remote.to_string_lossy()]);
        run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
        assert_eq!(git_work(&repo, true, &[]), None);

        // Worktree branched from origin/main starts clean & synced.
        let wt = home.join("wt-w1").join("repo");
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        run(
            &repo,
            &["worktree", "add", "--quiet", "-b", "w-abc123", &wt.to_string_lossy(), "refs/remotes/origin/main"],
        );
        assert_eq!(git_work(&wt, true, &[]), None);

        // Editing a file makes it dirty on a non-trunk branch with remote & forge.
        std::fs::write(wt.join("change.txt"), "wip").unwrap();
        assert_eq!(
            git_work(&wt, true, &[]),
            Some(GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: true, has_forge: true })
        );

        // Committing locally without pushing transitions to clean + unpushed.
        run(&wt, &["add", "change.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "Add change"]);
        assert_eq!(
            git_work(&wt, true, &[]),
            Some(GitWork { dirty: false, unpushed: true, on_trunk: false, has_remote: true, has_forge: true })
        );

        // Pushing (even without -u) transitions back to clean & synced (None).
        run(&wt, &["push", "--quiet", "origin", "w-abc123"]);
        assert_eq!(git_work(&wt, true, &[]), None);

        // Follow-up commit after push is detected as unpushed again.
        std::fs::write(wt.join("change.txt"), "v2").unwrap();
        run(&wt, &["add", "change.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "Follow-up"]);
        assert_eq!(
            git_work(&wt, true, &[]),
            Some(GitWork { dirty: false, unpushed: true, on_trunk: false, has_remote: true, has_forge: true })
        );

        // Squash-merging the 2-commit branch into origin/main, deleting the remote branch, and
        // running `fetch --prune` must NOT re-offer the already-merged HEAD as unpushed when the
        // merged PR's head_sha is known (and a new commit on top DOES show as unpushed again).
        run(&wt, &["push", "--quiet", "origin", "w-abc123"]);
        let merged_head = word(git(&wt).args(["rev-parse", "HEAD"])).unwrap();
        run(&repo, &["merge", "--quiet", "--squash", "w-abc123"]);
        run(&repo, &["commit", "--quiet", "-m", "Squash w-abc123"]);
        run(&repo, &["push", "--quiet", "origin", "main"]);
        run(&repo, &["push", "--quiet", "origin", "--delete", "w-abc123"]);
        run(&wt, &["fetch", "--quiet", "--prune", "origin"]);
        assert_eq!(
            git_work(&wt, true, std::slice::from_ref(&merged_head)),
            None,
            "squash-merged branch after remote prune must not appear unpushed"
        );

        std::fs::write(wt.join("change.txt"), "v3").unwrap();
        run(&wt, &["add", "change.txt"]);
        run(&wt, &["commit", "--quiet", "-m", "Post-merge follow-up"]);
        assert_eq!(
            git_work(&wt, true, std::slice::from_ref(&merged_head)),
            Some(GitWork { dirty: false, unpushed: true, on_trunk: false, has_remote: true, has_forge: true }),
            "new commit after squash-merge should appear unpushed again"
        );

        // Regular merge into trunk + remote branch delete + fetch --prune is also not unpushed even
        // without merged_heads metadata (caught by `in_its_trunk`).
        let wt2 = home.join("wt-w2").join("repo");
        std::fs::create_dir_all(wt2.parent().unwrap()).unwrap();
        run(
            &repo,
            &["worktree", "add", "--quiet", "-b", "w-merged2", &wt2.to_string_lossy(), "refs/remotes/origin/main"],
        );
        std::fs::write(wt2.join("second.txt"), "ok").unwrap();
        run(&wt2, &["add", "second.txt"]);
        run(&wt2, &["commit", "--quiet", "-m", "Second"]);
        run(&wt2, &["push", "--quiet", "origin", "w-merged2"]);
        run(&repo, &["merge", "--quiet", "--no-ff", "w-merged2", "-m", "Merge w-merged2"]);
        run(&repo, &["push", "--quiet", "origin", "main"]);
        run(&repo, &["push", "--quiet", "origin", "--delete", "w-merged2"]);
        run(&wt2, &["fetch", "--quiet", "--prune", "origin"]);
        assert_eq!(git_work(&wt2, true, &[]), None, "merged branch in trunk must not appear unpushed");

        let _ = std::fs::remove_dir_all(home);
    }
}
