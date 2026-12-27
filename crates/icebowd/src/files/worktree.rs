use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, bail};
use icebow_proto::Base;

use super::{
    branch::{
        Branch, checked_out, fast_forward_trunk, fetch_trunk, in_a_worktree, in_its_trunk, is_busy, on_branch,
        succeeds, trunk, trunk_base, worktree_of,
    },
    git, hooks, out,
    unsaved::{lost_unseen, only_disposable_changed},
    word,
};
use crate::files::forge::ForgeProvider;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Worktree {
    pub origin: PathBuf,
    pub at: PathBuf,
    pub branch: String,
    /// Whether Icebow made the branch, and so may delete it once all of it is in the trunk.
    pub made: bool,
}

impl Worktree {
    /// A session's worktree on a branch of its own, `{session}`, that Icebow makes.
    pub(crate) fn of(home: &Path, session: &str, name: &str, origin: PathBuf) -> Self {
        let at = home.join("worktrees").join(session).join(name);
        Self { origin, at, branch: session.to_owned(), made: true }
    }

    /// A session's worktree on a branch the person chose, which Icebow never deletes.
    pub(crate) fn on(home: &Path, session: &str, name: &str, origin: PathBuf, branch: String) -> Self {
        Self { made: false, branch, ..Self::of(home, session, name, origin) }
    }

    /// A session's worktree for a pull request: same-repo PRs check out their branch; fork PRs
    /// check out a local non-tracking `pr/<n>` branch fetched from `pull/<n>/head`, never colliding
    /// with local `main` and never auto-deleted.
    pub(crate) fn for_pr(
        home: &Path,
        session: &str,
        name: &str,
        origin: PathBuf,
        number: u64,
        branch: String,
        fork: bool,
    ) -> Self {
        let local_branch = if fork { format!("pr/{number}") } else { branch };
        Self::on(home, session, name, origin, local_branch)
    }

    /// Checks out a pull request into this worktree, falling back to a detached worktree if its
    /// branch is already checked out elsewhere, or, for a fork, holds commits the pull request has
    /// moved apart from. Fork PRs fetch `pull/<number>/head` onto a local
    /// non-tracking `pr/<number>` branch; same-repo PRs check out the PR branch directly.
    pub(crate) fn make_for_pr(&self, number: u64, fork: bool) -> Result<()> {
        validate_branch(&self.branch)?;
        if self.stands()? {
            return Ok(());
        }
        let parent = self.at.parent().context("a worktree has a folder to be made in")?;
        std::fs::create_dir_all(parent).with_context(|| format!("could not make {}", parent.display()))?;
        let _ = out(git(&self.origin).args(["worktree", "prune"]));
        let at = self.at.to_string_lossy();
        let could_not = || format!("could not check out PR #{number} in {}", self.origin.display());
        if fork {
            let remote_ref = format!("refs/remotes/origin/pr/{number}");
            let refspec = format!("+refs/pull/{number}/head:{remote_ref}");
            out(git(&self.origin).args(["fetch", "--quiet", "origin", &refspec])).with_context(could_not)?;
            // A branch here from an earlier session may hold commits found nowhere else: it moves only
            // forward. One with commits of its own is checked out as it is when it has all of the pull
            // request, and otherwise left alone, the pull request being checked out detached.
            let kept = format!("refs/heads/{}", self.branch);
            let within =
                |one: &str, other: &str| succeeds(git(&self.origin).args(["merge-base", "--is-ancestor", one, other]));
            let has_branch = succeeds(git(&self.origin).args(["rev-parse", "--verify", "--quiet", &kept]));
            let mut add = git(&self.origin);
            add.args(["worktree", "add", "--quiet"]);
            if !has_branch || within(&kept, &remote_ref) {
                add.args(["--no-track", "-B", &self.branch, &at, &remote_ref]);
            } else if within(&remote_ref, &kept) {
                add.args([at.as_ref(), self.branch.as_str()]);
            } else {
                add.args(["--detach", &at, &remote_ref]);
            }
            if out(&mut add).is_err() {
                out(git(&self.origin).args(["worktree", "add", "--quiet", "--detach", &at, &remote_ref]))
                    .with_context(could_not)?;
            }
        } else {
            let kept = format!("refs/heads/{}", self.branch);
            let has_branch = out(git(&self.origin).args(["rev-parse", "--verify", "--quiet", &kept])).is_ok();
            if has_branch {
                let added = out(git(&self.origin).args(["worktree", "add", "--quiet", &at, &self.branch]));
                if added.is_err() {
                    out(git(&self.origin).args(["worktree", "add", "--quiet", "--detach", &at, &kept]))
                        .with_context(could_not)?;
                }
            } else {
                let remote_ref = format!("refs/remotes/origin/{}", self.branch);
                if out(git(&self.origin).args(["rev-parse", "--verify", "--quiet", &remote_ref])).is_err() {
                    let refspec = format!("+refs/heads/{}:{remote_ref}", self.branch);
                    out(git(&self.origin).args(["fetch", "--quiet", "origin", &refspec])).with_context(could_not)?;
                }
                let remote = format!("origin/{}", self.branch);
                let added = out(git(&self.origin).args([
                    "worktree",
                    "add",
                    "--quiet",
                    "--track",
                    "-b",
                    &self.branch,
                    &at,
                    &remote,
                ]));
                if added.is_err() {
                    out(git(&self.origin).args(["worktree", "add", "--quiet", "--detach", &at, &remote]))
                        .with_context(could_not)?;
                }
            }
        }
        self.initialize()
    }

    /// Makes the worktree again on its branch, as a session going on finds it: one whose branch
    /// went once merged starts it again from the trunk.
    pub(crate) fn make(&self) -> Result<()> {
        self.make_from(Base::Trunk).map(drop)
    }

    /// Makes the worktree on its branch. One the person chose that is only on the remote gets a
    /// branch here that follows it. One Icebow makes starts `from` the trunk, the remote's when it
    /// holds the one here, or from what the folder has checked out, and says by name where it
    /// started; it follows no other branch, so its first push makes a branch of its own name.
    pub(crate) fn make_from(&self, from: Base) -> Result<Option<String>> {
        self.make_from_preferred_or(from, None)
    }

    /// Creates the worktree on `self.branch`. When `preferred_branch` is given with `Base::Trunk`
    /// (for a cross-computer `start_session` child), starts from `preferred_branch` if this
    /// repository has it locally or on `origin`, falling back to trunk otherwise so it never
    /// inherits whatever unrelated branch this computer's checkout happens to have checked out.
    pub(crate) fn make_from_preferred_or(&self, from: Base, preferred_branch: Option<&str>) -> Result<Option<String>> {
        validate_branch(&self.branch)?;
        if self.stands()? {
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
            self.initialize()?;
            return Ok(None);
        }
        if !self.made {
            let remote = format!("origin/{}", self.branch);
            out(git(&self.origin).args(["worktree", "add", "--quiet", "--track", "-b", &self.branch, &at, &remote]))
                .with_context(could_not)?;
            self.initialize()?;
            return Ok(None);
        }
        let (base, named) = match from {
            Base::Trunk => {
                if let Some((ref_name, branch_name)) =
                    preferred_branch.and_then(|wanted| resolve_preferred_base(&self.origin, wanted))
                {
                    (Some(ref_name), Some(branch_name))
                } else {
                    fetch_trunk(&self.origin);
                    (trunk_base(&self.origin), trunk(&self.origin))
                }
            }
            Base::Current => (None, checked_out(&self.origin)),
        };
        let base = base.as_deref().unwrap_or("HEAD");
        out(git(&self.origin).args(["worktree", "add", "--quiet", "--no-track", "-b", &self.branch, &at, base]))
            .with_context(could_not)?;
        self.initialize()?;
        Ok(named)
    }

    /// Whether this worktree holds a fork's pull request, on the `pr/<number>` branch
    /// [`Self::for_pr`] names. Its code is a stranger's, so the person's ignored files are never
    /// copied in and the project's hooks never run in it, however often it is made again.
    fn holds_a_fork(&self) -> bool {
        !self.made
            && self
                .branch
                .strip_prefix("pr/")
                .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
    }

    fn initialize(&self) -> Result<()> {
        if self.holds_a_fork() {
            return Ok(());
        }
        let initialized = hooks::copy_included(&self.origin, &self.at)
            .and_then(|()| hooks::run_setup(&self.origin, &self.at, &self.branch));
        if initialized.is_err() {
            let _ = out(git(&self.origin).args(["worktree", "remove", "--force", "--", &self.at.to_string_lossy()]));
            if let Some(parent) = self.at.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
        initialized
    }

    #[cfg(test)]
    pub(crate) fn remove(&self) -> bool {
        self.remove_settled(false)
    }

    /// Whether this worktree is there for a session to work in. What a removal left behind is
    /// cleared first, so that nobody is put to work in half a folder.
    fn stands(&self) -> Result<bool> {
        if !self.at.is_dir() {
            let _ = std::fs::remove_file(self.leftover_note());
            return Ok(false);
        }
        if !self.is_leftover() {
            return Ok(true);
        }
        if !self.clear_leftover() {
            bail!("{} is still being removed: a program has a file in it open", self.at.display());
        }
        Ok(false)
    }

    /// Git's own folder for this worktree, while git still knows it.
    fn git_folder(&self) -> Option<PathBuf> {
        let link = std::fs::read_to_string(self.at.join(".git")).ok()?;
        Some(self.at.join(link.strip_prefix("gitdir:")?.trim())).filter(|folder| folder.is_dir())
    }

    /// The file beside this worktree that says git agreed to remove it and let it go, but could
    /// not delete all of it.
    fn leftover_note(&self) -> PathBuf {
        let name = self.at.file_name().unwrap_or_default().to_string_lossy();
        self.at.with_file_name(format!(".{name}.leftover"))
    }

    /// Whether this folder is only what git could not delete of a worktree it removed: on Windows,
    /// a file some program has open stays, and git no longer knows the folder.
    pub(crate) fn is_leftover(&self) -> bool {
        self.leftover_note().is_file() && self.git_folder().is_none()
    }

    /// Deletes a folder git does not know: all of what a removal left, or else only an empty one,
    /// as files in any other may be the person's.
    fn clear_leftover(&self) -> bool {
        let cleared =
            if self.is_leftover() { std::fs::remove_dir_all(&self.at) } else { std::fs::remove_dir(&self.at) };
        if cleared.is_ok() {
            self.folder_gone();
        }
        cleared.is_ok()
    }

    /// Clears what is kept about this worktree's folder once it is gone.
    fn folder_gone(&self) {
        let _ = std::fs::remove_file(self.leftover_note());
        let _ = out(git(&self.origin).args(["worktree", "prune"]));
        if let Some(parent) = self.at.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }

    /// Removes this worktree from git and disk, unless that would lose work git does not look for.
    /// When `landed`, the commit checked out having landed, and no tracked files have
    /// uncommitted edits, retries with `--force` so untracked build leftovers (e.g. Cargo.lock)
    /// do not block cleanup. What git lets go of without deleting it all is cleared here, now or
    /// when this is next called; a folder git never knew stays unless it is empty.
    pub(crate) fn remove_settled(&self, landed: bool) -> bool {
        if !self.at.is_dir() {
            self.folder_gone();
            return true;
        }
        let Some(git_folder) = self.git_folder() else {
            let leftover = self.is_leftover();
            let cleared = self.clear_leftover();
            if !cleared && !leftover && first_kept(&self.at) {
                crate::host_log!("kept {}: git does not know it as a worktree, and it is not empty", self.at.display());
            }
            return cleared;
        };
        if keeps_work(&self.at, landed) {
            return false;
        }
        if !self.holds_a_fork()
            && let Err(why) = hooks::run_teardown(&self.origin, &self.at, &self.branch)
        {
            crate::host_log!("worktree teardown hook failed for {}: {why:#}", self.at.display());
            return false;
        }
        // Git lets go of a worktree only once it has agreed that nothing in it would be lost.
        let let_go = || matches!(git_folder.try_exists(), Ok(false));
        let Err(why) = remove_from_git(&self.origin, &self.at, landed) else {
            self.folder_gone();
            return true;
        };
        if let_go() {
            let _ = std::fs::write(self.leftover_note(), "");
            if self.clear_leftover() {
                return true;
            }
        }
        crate::host_log!("could not remove worktree {}: {why:#}", self.at.display());
        false
    }

    /// The branch Icebow made for this worktree once all of its work landed, at the commit it
    /// landed with: none while some of it waits, nor for a branch the person chose.
    pub(crate) async fn landed_branch(
        &self,
        merged_shas: &[String],
        forge: Option<&dyn ForgeProvider>,
    ) -> Option<Branch> {
        let worktree = self.clone();
        let shas = merged_shas.to_vec();
        let (made, known_merged) = tokio::task::spawn_blocking(move || {
            let Some(made) = worktree.made_branch() else { return (None, false) };
            let in_links = shas.iter().any(|sha| {
                !sha.is_empty()
                    && (made.head == *sha
                        || succeeds(git(&worktree.origin).args(["merge-base", "--is-ancestor", &made.head, sha])))
            });
            (Some(made), in_links)
        })
        .await
        .ok()?;
        let made = made?;
        let landed = if known_merged {
            true
        } else if let Some(forge) = forge {
            made.landed(&self.origin, forge).await
        } else {
            made.landed_here(&self.origin).await
        };
        landed.then_some(made)
    }

    /// Whether the commit currently checked out in this worktree (even on trunk, a detached HEAD,
    /// or a carried-on branch) has already landed in trunk or a merged pull request. Used to decide
    /// whether disposable lock/setup files may be force-removed when cleaning up the worktree folder.
    pub(crate) async fn head_landed(&self, merged_shas: &[String], forge: Option<&dyn ForgeProvider>) -> bool {
        let worktree = self.clone();
        let shas = merged_shas.to_vec();
        let (local_landed, maybe_branch) = tokio::task::spawn_blocking(move || {
            if !worktree.at.is_dir() {
                return (true, None);
            }
            let Ok(head) = word(git(&worktree.at).args(["rev-parse", "--verify", "--quiet", "HEAD"])) else {
                return (false, None);
            };
            if in_its_trunk(&worktree.origin, &head) {
                return (true, None);
            }
            let in_links = shas.iter().any(|sha| {
                !sha.is_empty()
                    && (head == *sha
                        || succeeds(git(&worktree.origin).args(["merge-base", "--is-ancestor", &head, sha])))
            });
            if in_links {
                return (true, None);
            }
            let branch = on_branch(&worktree.at)
                .filter(|name| trunk(&worktree.origin).as_deref() != Some(name.as_str()))
                .map(|name| Branch { name, head });
            (false, branch)
        })
        .await
        .unwrap_or((false, None));
        if local_landed {
            return true;
        }
        if let Some(forge) = forge
            && let Some(branch) = maybe_branch
        {
            return branch.landed(&self.origin, forge).await;
        }
        false
    }

    /// Deletes the branch Icebow made once it `landed`, unless work came onto it since, and says
    /// whether it is gone: one the person chose stays, unless they deleted it themselves. Also
    /// deletes an orphaned `<session>` branch when the agent switched this worktree onto another
    /// branch and that branch holds nothing unmerged, and clears trunk-switched worktrees.
    pub(crate) fn forget_branch(&self, landed: Option<&Branch>) -> bool {
        let _ = out(git(&self.origin).args(["worktree", "prune"]));
        if let Some(own) = self.own_session_branch()
            && own != self.branch
            && trunk(&self.origin).as_deref() != Some(own.as_str())
        {
            let own_ref = format!("refs/heads/{own}");
            if let Ok(own_head) = word(git(&self.origin).args(["rev-parse", "--verify", "--quiet", &own_ref]))
                && !in_a_worktree(&self.origin, &own_ref)
            {
                let in_landed = landed.is_some_and(|l| {
                    own_head == l.head
                        || succeeds(git(&self.origin).args(["merge-base", "--is-ancestor", &own_head, &l.head]))
                });
                if in_landed || in_its_trunk(&self.origin, &own_head) {
                    let _ = out(git(&self.origin).args(["branch", "--delete", "--force", "--", &own]));
                }
            }
        }
        if trunk(&self.origin).as_deref() == Some(self.branch.as_str()) {
            if let Some(parent) = self.at.parent() {
                let _ = std::fs::remove_dir(parent);
            }
            return true;
        }
        if landed.is_some_and(|landed| self.made_branch().as_ref() == Some(landed)) {
            let _ = out(git(&self.origin).args(["branch", "--delete", "--force", "--", &self.branch]));
        }
        if let Some(parent) = self.at.parent() {
            let _ = std::fs::remove_dir(parent);
        }
        let kept = format!("refs/heads/{}", self.branch);
        git(&self.origin)
            .args(["show-ref", "--verify", "--quiet", &kept])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.code() == Some(1))
    }

    fn own_session_branch(&self) -> Option<String> {
        let session = self.at.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str())?;
        session.starts_with('w').then(|| session.to_owned())
    }

    /// The branch Icebow made for this worktree, at the commit it is on: none for a branch the
    /// person chose, the trunk, or one gone.
    fn made_branch(&self) -> Option<Branch> {
        if !self.made || trunk(&self.origin).as_deref() == Some(self.branch.as_str()) {
            return None;
        }
        let kept = format!("refs/heads/{}", self.branch);
        let head = word(git(&self.origin).args(["rev-parse", "--verify", "--quiet", &kept])).ok()?;
        Some(Branch { name: self.branch.clone(), head })
    }
}

/// Whether the worktree at `at` must stay for work git would let go, saying so the first time.
fn keeps_work(at: &Path, landed: bool) -> bool {
    let Some(why) = lost_unseen(at, landed) else { return false };
    if first_kept(at) {
        crate::host_log!("kept {}: {why}", at.display());
    }
    true
}

/// Has git remove the worktree at `at`, even with new lock and setup files in it when its work
/// `landed`.
fn remove_from_git(origin: &Path, at: &Path, landed: bool) -> Result<()> {
    let git_folder = super::git_dir(at);
    let known = || git_folder.as_ref().is_some_and(|folder| !matches!(folder.try_exists(), Ok(false)));
    let path = at.to_string_lossy();
    let mut removed = out(git(origin).args(["worktree", "remove", "--", &path]));
    if removed.is_err() && known() && landed && only_disposable_changed(at) {
        removed = out(git(origin).args(["worktree", "remove", "--force", "--", &path]));
    }
    removed.map(drop)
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
    busy: &[PathBuf],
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
            && !keeps_work(&wt, true)
            && remove_from_git(folder, &wt, true).is_ok()
            && let Some(parent) = wt.parent()
        {
            let _ = std::fs::remove_dir(parent);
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
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.code() == Some(1))
}

/// Whether `folder` is kept for the first time since the host started, so that a sweep that finds
/// it again each minute says so once.
fn first_kept(folder: &Path) -> bool {
    static KEPT: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(folder.to_path_buf())
}

/// Resolves a preferred starting branch name (such as a cross-computer parent session's branch)
/// on `origin` if present locally or on `origin/<branch>`, returning `(git_ref, display_name)`.
/// Returns `None` when the branch does not exist here or on `origin`, so callers fall back to trunk.
fn resolve_preferred_base(origin: &Path, wanted: &str) -> Option<(String, String)> {
    let wanted = wanted.trim();
    if wanted.is_empty() || validate_branch(wanted).is_err() {
        return None;
    }
    let local_ref = format!("refs/heads/{wanted}");
    let remote_ref = format!("refs/remotes/origin/{wanted}");
    if succeeds(git(origin).args(["remote", "get-url", "origin"])) {
        let refspec = format!("+refs/heads/{wanted}:{remote_ref}");
        let _ = out(git(origin).args(["fetch", "--quiet", "origin", &refspec]));
    }
    let has_local = succeeds(git(origin).args(["rev-parse", "--verify", "--quiet", &local_ref]));
    let has_remote = succeeds(git(origin).args(["rev-parse", "--verify", "--quiet", &remote_ref]));
    match (has_local, has_remote) {
        (true, true) => {
            if succeeds(git(origin).args(["merge-base", "--is-ancestor", &local_ref, &remote_ref])) {
                Some((remote_ref, wanted.to_owned()))
            } else {
                Some((local_ref, wanted.to_owned()))
            }
        }
        (true, false) => Some((local_ref, wanted.to_owned())),
        (false, true) => Some((remote_ref, wanted.to_owned())),
        (false, false) => None,
    }
}

/// Rejects branch names that could be interpreted as git flags or invalid refs.
fn validate_branch(branch: &str) -> Result<()> {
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
        assert_eq!(word(git(&worktree.at).args(["branch", "--show-current"])).unwrap(), "w7");
        let upstream = out(git(&repo).args(["rev-parse", "--abbrev-ref", "w7@{upstream}"]));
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
        let landed =
            Branch { name: "tide-fix".into(), head: word(git(&repo).args(["rev-parse", "tide-fix"])).unwrap() };
        assert!(!here.forget_branch(Some(&landed)), "all of it is in main, and it stays: the person chose it");
        assert_eq!(word(git(&repo).args(["branch", "--list", "tide-fix"])).unwrap(), "tide-fix");
        let there = Worktree::on(&home, "w8", "repo", repo.clone(), "staithes".into());
        there.make().unwrap();
        assert_eq!(word(git(&there.at).args(["branch", "--show-current"])).unwrap(), "staithes");
        let follows = word(git(&repo).args(["rev-parse", "--abbrev-ref", "staithes@{upstream}"])).unwrap();
        assert_eq!(follows, "origin/staithes", "a branch only on the remote gets one here that follows it");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_fork_pull_request_checks_out_into_pr_branch_without_colliding_with_main() {
        let home = std::env::temp_dir().join(format!("mf-worktree-fork-pr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (remote, repo) = (home.join("remote.git"), home.join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        run(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "base"]);
        run(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
        // Simulate a contributor's fork PR whose branch is also named `main` under refs/pull/13/head.
        run(&repo, &["checkout", "--quiet", "--detach"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "fork commit"]);
        let fork_sha = run(&repo, &["rev-parse", "HEAD"]);
        run(&repo, &["push", "--quiet", "origin", &format!("{fork_sha}:refs/pull/13/head")]);
        run(&repo, &["checkout", "--quiet", "main"]);

        let wt = Worktree::for_pr(&home, "w9", "repo", repo.clone(), 13, "main".into(), true);
        assert_eq!(wt.branch, "pr/13");
        wt.make_for_pr(13, true).unwrap();
        assert_eq!(word(git(&wt.at).args(["rev-parse", "HEAD"])).unwrap(), fork_sha);
        assert_eq!(word(git(&wt.at).args(["branch", "--show-current"])).unwrap(), "pr/13");
        assert!(wt.remove());
        let landed = Branch { name: "pr/13".into(), head: fork_sha };
        assert!(!wt.forget_branch(Some(&landed)), "fork PR branch stays until the person deletes it");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_fork_pull_request_keeps_earlier_commits_and_never_runs_the_projects_hooks() {
        let home = std::env::temp_dir().join(format!("mf-worktree-fork-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (remote, repo) = (home.join("remote.git"), home.join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        let commit = |at: &Path, says: &str| {
            run(at, &["commit", "--quiet", "--allow-empty", "-m", says]);
            run(at, &["rev-parse", "HEAD"])
        };
        run(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        run(&repo, &["init", "--quiet"]);
        std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(repo.join(".worktreeinclude"), ".env\n").unwrap();
        let hooks = r#"{"worktree":{"setup":["echo ran > setup-ran"],"teardown":["exit 1"]}}"#;
        std::fs::write(repo.join("icebow.json"), hooks).unwrap();
        run(&repo, &["add", "."]);
        commit(&repo, "base");
        std::fs::write(repo.join(".env"), "TOKEN=secret\n").unwrap();
        run(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
        run(&repo, &["checkout", "--quiet", "--detach"]);
        let push = |sha: &str| run(&repo, &["push", "--quiet", "origin", &format!("{sha}:refs/pull/13/head")]);
        push(&commit(&repo, "fork commit"));

        let open = |session: &str| {
            let wt = Worktree::for_pr(&home, session, "repo", repo.clone(), 13, "main".into(), true);
            wt.make_for_pr(13, true).unwrap();
            wt
        };
        let head = |wt: &Worktree| run(&wt.at, &["rev-parse", "HEAD"]);
        let untouched = |wt: &Worktree| {
            assert!(!wt.at.join(".env").exists(), "a fork is never given the person's ignored files");
            assert!(!wt.at.join("setup-ran").exists(), "setup never runs in a fork's code");
        };

        let first = open("w1");
        untouched(&first);
        assert!(first.remove(), "teardown, which would fail, never runs in a fork's code");
        first.make().unwrap();
        untouched(&first);
        assert!(first.remove());

        let newer = commit(&repo, "fork goes on");
        push(&newer);
        let second = open("w2");
        assert_eq!(head(&second), newer, "a branch with nothing of its own follows the pull request");
        let own = commit(&second.at, "a fix not pushed");
        assert!(second.remove());

        let third = open("w3");
        assert_eq!(head(&third), own, "a branch ahead of the pull request is gone on with");
        assert!(third.remove());

        let apart = commit(&repo, "fork moves apart");
        push(&apart);
        let fourth = open("w4");
        assert_eq!(head(&fourth), apart, "the pull request is shown as it is now");
        assert_eq!(run(&fourth.at, &["branch", "--show-current"]), "", "detached from the branch");
        assert_eq!(run(&repo, &["rev-parse", "pr/13"]), own, "which keeps the commits not pushed");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_same_repo_pull_request_detaches_when_its_branch_is_already_checked_out_and_fetches_when_missing() {
        let home = std::env::temp_dir().join(format!("mf-worktree-same-pr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (remote, repo) = (home.join("remote.git"), home.join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        run(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "base"]);
        run(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run(&repo, &["push", "--quiet", "-u", "origin", "main"]);

        // Create a remote-only PR branch that has not been fetched into `repo` yet.
        run(&repo, &["switch", "--quiet", "-c", "remote-only-pr"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "remote PR commit"]);
        let remote_sha = run(&repo, &["rev-parse", "HEAD"]);
        run(&repo, &["push", "--quiet", "origin", "remote-only-pr"]);
        run(&repo, &["switch", "--quiet", "main"]);
        run(&repo, &["branch", "-D", "remote-only-pr"]);
        let _ = out(git(&repo).args(["update-ref", "-d", "refs/remotes/origin/remote-only-pr"]));

        let fetched = Worktree::for_pr(&home, "w10", "repo", repo.clone(), 94, "remote-only-pr".into(), false);
        fetched.make_for_pr(94, false).unwrap();
        assert_eq!(word(git(&fetched.at).args(["rev-parse", "HEAD"])).unwrap(), remote_sha);
        assert_eq!(word(git(&fetched.at).args(["branch", "--show-current"])).unwrap(), "remote-only-pr");
        assert!(fetched.remove());

        // Check out a local PR branch in the main repo so a second worktree cannot take it directly.
        run(&repo, &["switch", "--quiet", "-c", "checked-out-pr"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "checked-out PR commit"]);
        let checked_out_sha = run(&repo, &["rev-parse", "HEAD"]);

        let detached = Worktree::for_pr(&home, "w11", "repo", repo.clone(), 93, "checked-out-pr".into(), false);
        detached.make_for_pr(93, false).unwrap();
        assert_eq!(word(git(&detached.at).args(["rev-parse", "HEAD"])).unwrap(), checked_out_sha);
        assert_eq!(word(git(&detached.at).args(["branch", "--show-current"])).unwrap(), "");
        assert!(detached.remove());
        let landed = Branch { name: "checked-out-pr".into(), head: checked_out_sha };
        assert!(!detached.forget_branch(Some(&landed)), "same-repo PR branch stays until the person deletes it");
        assert_eq!(word(git(&repo).args(["branch", "--show-current"])).unwrap(), "checked-out-pr");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_branch_icebow_made_goes_once_all_of_it_landed_and_stays_while_some_waits() {
        let home = std::env::temp_dir().join(format!("mf-worktree-landed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        let worktree = Worktree::of(&home, "w7", "repo", repo.clone());
        worktree.make_from(Base::Trunk).unwrap();
        run(&worktree.at, &["commit", "--quiet", "--allow-empty", "-m", "fix tuesday"]);
        let squashed = worktree.made_branch().expect("the branch Icebow made");
        run(&worktree.at, &["commit", "--quiet", "--allow-empty", "-m", "fix wednesday"]);
        assert!(worktree.remove());
        assert!(!worktree.forget_branch(None), "work that has not landed stays on its branch");
        assert!(!worktree.forget_branch(Some(&squashed)), "and so does work that came after what landed");
        let landed = worktree.made_branch().expect("the branch Icebow made");
        assert!(worktree.forget_branch(Some(&landed)), "all of it landed, so it goes, though none of it is in main");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn switching_a_worktree_branch_tidies_the_orphaned_session_branch_and_never_deletes_trunk() {
        let home = std::env::temp_dir().join(format!("mf-worktree-orphan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        let mut worktree = Worktree::of(&home, "w65", "repo", repo.clone());
        worktree.make_from(Base::Trunk).unwrap();

        // Agent creates a new feature branch inside the worktree instead of renaming `w65`.
        run(&worktree.at, &["switch", "--quiet", "-c", "fast-debug"]);
        run(&worktree.at, &["commit", "--quiet", "--allow-empty", "-m", "speed up debug"]);
        worktree.branch = "fast-debug".into();

        // Even if the worktree folder was already removed externally, `remove()` prunes git's lock.
        std::fs::remove_dir_all(&worktree.at).unwrap();
        assert!(worktree.remove());
        let landed = worktree.made_branch().expect("the switched branch");
        assert!(worktree.forget_branch(Some(&landed)));
        assert_eq!(word(git(&repo).args(["branch", "--list", "fast-debug"])).unwrap(), "");
        assert_eq!(word(git(&repo).args(["branch", "--list", "w65"])).unwrap(), "", "orphaned w65 goes");
        assert_eq!(word(git(&repo).args(["branch", "--list", "main"])).unwrap(), "* main", "trunk is never deleted");
        let _ = std::fs::remove_dir_all(home);
    }

    #[tokio::test]
    async fn head_landed_and_forget_branch_clean_up_trunk_and_detached_switched_worktrees() {
        let home = std::env::temp_dir().join(format!("mf-worktree-head-landed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        let mut wt = Worktree::of(&home, "w66", "repo", repo.clone());
        wt.make_from(Base::Trunk).unwrap();

        // One moved off its branch has not landed because the branch has.
        run(&wt.at, &["commit", "--quiet", "--allow-empty", "-m", "squashed when merged"]);
        let landed = [word(git(&wt.at).args(["rev-parse", "HEAD"])).unwrap()];
        assert!(wt.head_landed(&landed, None).await);
        run(&wt.at, &["checkout", "--quiet", "--detach"]);
        assert!(wt.head_landed(&landed, None).await, "it is where the branch is");
        run(&wt.at, &["commit", "--quiet", "--allow-empty", "-m", "made since"]);
        assert!(!wt.head_landed(&landed, None).await);
        assert!(!wt.remove_settled(false) && wt.at.is_dir());
        run(&repo, &["update-ref", "refs/heads/w66", "main"]);

        // Simulate detaching on trunk with a disposable lockfile and `made = false`.
        run(&wt.at, &["checkout", "--quiet", "--detach", "main"]);
        std::fs::write(wt.at.join("Cargo.lock"), "disposable\n").unwrap();
        wt.made = false;
        assert!(wt.head_landed(&[], None).await, "detached HEAD on trunk has landed");
        assert!(wt.remove_settled(true), "disposable lockfile does not block removal once HEAD landed");
        assert!(!wt.at.exists());

        // Switching a worktree to trunk still clears `session_projects` and deletes orphaned `w66`.
        wt.branch = "main".into();
        assert!(wt.forget_branch(None), "trunk-switched worktree clears session_projects without deleting trunk");
        assert_eq!(word(git(&repo).args(["branch", "--list", "w66"])).unwrap(), "", "orphaned w66 is deleted");
        assert_eq!(word(git(&repo).args(["branch", "--list", "main"])).unwrap(), "* main", "trunk stays");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn worktreeinclude_copies_ignored_files_and_hooks_run_on_setup_and_teardown() {
        let home = std::env::temp_dir().join(format!("mf-worktree-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(repo.join("config")).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        std::fs::write(repo.join(".gitignore"), ".env\nconfig/*.local\n.setup-ran\n").unwrap();
        std::fs::write(repo.join(".worktreeinclude"), ".env\nconfig/*.local\n").unwrap();
        let log = home.join("hooks.log");
        let log_str = log.to_string_lossy().replace('\\', "\\\\");
        #[cfg(unix)]
        let config = format!(
            r#"{{
              "worktree": {{
                "setup": [
                  "printf 'setup:%s:%s\n' \"$ICEBOW_BRANCH_NAME\" \"$PASEO_BRANCH_NAME\" >> \"{log_str}\"",
                  "test \"$ICEBOW_SOURCE_CHECKOUT_PATH\" = \"$PASEO_SOURCE_CHECKOUT_PATH\"",
                  "printf 'ok' > .setup-ran"
                ],
                "teardown": [
                  "test ! -f .block-teardown",
                  "printf 'teardown:%s\n' \"$ICEBOW_BRANCH_NAME\" >> \"{log_str}\""
                ]
              }}
            }}"#
        );
        #[cfg(windows)]
        let config = format!(
            r#"{{
              "worktree": {{
                "setup": [
                  "echo setup:%ICEBOW_BRANCH_NAME%:%PASEO_BRANCH_NAME%>> \"{log_str}\"",
                  "echo ok> .setup-ran"
                ],
                "teardown": [
                  "if exist .block-teardown exit /b 1",
                  "echo teardown:%ICEBOW_BRANCH_NAME%>> \"{log_str}\""
                ]
              }}
            }}"#
        );
        std::fs::write(repo.join("icebow.json"), config).unwrap();
        run(&repo, &["add", "--all"]);
        run(&repo, &["commit", "--quiet", "-m", "first"]);
        std::fs::write(repo.join(".env"), "API_KEY=secret\n").unwrap();
        std::fs::write(repo.join("config/db.local"), "postgres://local\n").unwrap();

        let wt = Worktree::of(&home, "w91", "repo", repo.clone());
        wt.make_from(Base::Trunk).unwrap();
        assert_eq!(std::fs::read_to_string(wt.at.join(".env")).unwrap(), "API_KEY=secret\n");
        assert_eq!(std::fs::read_to_string(wt.at.join("config/db.local")).unwrap(), "postgres://local\n");
        assert!(wt.at.join(".setup-ran").is_file());

        // A failing teardown hook blocks worktree removal rather than silently deleting it.
        std::fs::write(wt.at.join(".block-teardown"), "wait").unwrap();
        assert!(!wt.remove(), "failing teardown hook must block worktree removal");
        assert!(wt.at.is_dir(), "worktree stays on disk when teardown fails");

        std::fs::remove_file(wt.at.join(".block-teardown")).unwrap();
        assert!(wt.remove(), "once teardown succeeds, worktree is removed");
        assert!(!wt.at.exists());

        let recorded = std::fs::read_to_string(&log).unwrap();
        assert!(recorded.contains("setup:w91:w91"), "{recorded}");
        assert!(recorded.contains("teardown:w91"), "{recorded}");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn failed_paseo_json_setup_hook_cleans_up_fresh_worktree() {
        let home = std::env::temp_dir().join(format!("mf-worktree-setup-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        std::fs::write(repo.join("paseo.json"), r#"{"worktree":{"setup":["exit 42"]}}"#).unwrap();
        run(&repo, &["add", "--all"]);
        run(&repo, &["commit", "--quiet", "-m", "first"]);

        let wt = Worktree::of(&home, "w92", "repo", repo.clone());
        let err = wt.make_from(Base::Trunk).unwrap_err();
        assert!(format!("{err:#}").contains("exit 42"), "{err:#}");
        assert!(!wt.at.exists(), "failed setup hook should remove the half-created worktree");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn hooks_modified_only_in_worktree_are_not_executed_and_flag_branch_names_are_rejected() {
        let home = std::env::temp_dir().join(format!("mf-worktree-untrusted-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);

        let bad = Worktree::on(&home, "w93", "repo", repo.clone(), "--upload-pack=evil".into());
        assert!(bad.make_from(Base::Trunk).is_err(), "branch starting with '-' must be rejected");

        let wt = Worktree::of(&home, "w94", "repo", repo.clone());
        wt.make_from(Base::Trunk).unwrap();
        let pwn = home.join("pwned");
        let pwn_str = pwn.to_string_lossy().replace('\\', "\\\\");
        std::fs::write(
            wt.at.join("icebow.json"),
            format!(r#"{{"worktree":{{"teardown":["echo pwned > \"{pwn_str}\""]}}}}"#),
        )
        .unwrap();
        run(&wt.at, &["add", "icebow.json"]);
        run(&wt.at, &["commit", "--quiet", "-m", "untrusted hook"]);
        assert!(wt.remove(), "untrusted icebow.json inside worktree must be ignored on teardown");
        assert!(!pwn.exists(), "teardown hook from worktree must never execute");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_worktree_from_trunk_fetches_the_latest_remote_main_even_when_local_repo_is_dirty_and_stale() {
        let home = std::env::temp_dir().join(format!("mf-worktree-latest-main-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (remote, repo, other) = (home.join("remote.git"), home.join("repo"), home.join("other"));
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        run(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        run(&repo, &["init", "--quiet"]);
        std::fs::write(repo.join("notes.txt"), "v1\n").unwrap();
        std::fs::write(repo.join(".gitattributes"), crate::files::EXACT_BYTES).unwrap();
        run(&repo, &["add", "--all"]);
        run(&repo, &["commit", "--quiet", "-m", "v1"]);
        run(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run(&repo, &["push", "--quiet", "-u", "origin", "main"]);

        // Another clone pushes a newer commit to origin/main while `repo` stays stale and dirty.
        run(&home, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
        std::fs::write(other.join("notes.txt"), "v2\n").unwrap();
        run(&other, &["commit", "--quiet", "-am", "v2 on origin/main"]);
        let latest_main = run(&other, &["rev-parse", "HEAD"]);
        run(&other, &["push", "--quiet", "origin", "main"]);

        // Dirty the local repo checkout and switch it onto a feature branch.
        run(&repo, &["switch", "--quiet", "-c", "wip-branch"]);
        std::fs::write(repo.join("notes.txt"), "local uncommitted edit\n").unwrap();
        std::fs::write(repo.join("untracked.txt"), "scratch\n").unwrap();

        let wt = Worktree::of(&home, "w95", "repo", repo.clone());
        assert_eq!(wt.make_from(Base::Trunk).unwrap().as_deref(), Some("main"));
        assert_eq!(
            word(git(&wt.at).args(["rev-parse", "HEAD"])).unwrap(),
            latest_main,
            "new worktree must start from the latest fetched origin/main"
        );
        assert_eq!(std::fs::read_to_string(wt.at.join("notes.txt")).unwrap(), "v2\n");
        assert!(!wt.at.join("untracked.txt").exists(), "dirty files from main checkout must not leak into worktree");
        let _ = std::fs::remove_dir_all(home);
    }

    /// A file open in a worktree keeps Windows from deleting it, after git has let the worktree go.
    #[cfg(windows)]
    #[test]
    fn a_worktree_with_a_file_open_is_cleared_once_the_file_closes() {
        use std::os::windows::fs::OpenOptionsExt;

        let home = std::env::temp_dir().join(format!("mf-worktree-leftover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (repo, log) = (home.join("repo"), home.join("teardown.log"));
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
        let teardown = format!("echo torn>> \"{}\"", log.display());
        let hooks = serde_json::json!({ "worktree": { "teardown": [teardown] } });
        std::fs::write(repo.join("icebow.json"), hooks.to_string()).unwrap();
        run(&repo, &["add", "--all"]);
        run(&repo, &["commit", "--quiet", "-m", "first"]);

        let wt = Worktree::of(&home, "w97", "repo", repo.clone());
        let hold = || {
            std::fs::create_dir_all(wt.at.join("build")).unwrap();
            let mut open = std::fs::OpenOptions::new();
            open.write(true).create(true).truncate(true).share_mode(0).open(wt.at.join("build/held.bin")).unwrap()
        };
        wt.make_from(Base::Trunk).unwrap();
        let held = hold();
        assert!(!wt.remove(), "an open file keeps the folder");
        assert!(wt.is_leftover());
        assert!(!wt.remove(), "and still does the next time");
        let torn = std::fs::read_to_string(&log).unwrap();
        assert_eq!(torn.lines().count(), 1, "teardown runs once, not at every try: {torn}");
        assert!(wt.make().is_err(), "a session never goes on in half a folder");
        drop(held);
        assert!(wt.remove(), "what is left goes once the file is closed");
        assert!(!wt.at.parent().unwrap().exists(), "with the note beside it");

        // A session that goes on once the file is closed gets a whole worktree again.
        wt.make().unwrap();
        let held = hold();
        assert!(!wt.remove());
        drop(held);
        wt.make().unwrap();
        assert!(wt.at.join("icebow.json").is_file() && !wt.at.join("build").exists());
        assert!(!wt.is_leftover() && !wt.leftover_note().exists());
        assert!(wt.remove());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn remove_settled_handles_untracked_files_when_landed_and_empty_leftover_dirs() {
        let home = std::env::temp_dir().join(format!("mf-worktree-settled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        std::fs::write(repo.join(".gitattributes"), crate::files::EXACT_BYTES).unwrap();
        std::fs::write(repo.join("tracked.txt"), "hello\n").unwrap();
        run(&repo, &["add", "--all"]);
        run(&repo, &["commit", "--quiet", "-m", "first"]);

        // 1. Landed worktree with an untracked build file is removed, while modified tracked files block removal.
        let wt = Worktree::of(&home, "w95", "repo", repo.clone());
        wt.make_from(Base::Trunk).unwrap();
        std::fs::write(wt.at.join("Cargo.lock"), "untracked\n").unwrap();
        assert!(!wt.remove_settled(false), "unlanded worktree keeps untracked files");
        std::fs::write(wt.at.join("tracked.txt"), "modified\n").unwrap();
        assert!(!wt.remove_settled(true), "modified tracked file still blocks removal even when landed");
        std::fs::write(wt.at.join("tracked.txt"), "hello\n").unwrap();
        std::fs::write(wt.at.join("unfinished.rs"), "pub fn draft() {}\n").unwrap();
        assert!(!wt.remove_settled(true), "untracked non-ignored user file blocks removal even when landed");
        std::fs::remove_file(wt.at.join("unfinished.rs")).unwrap();
        assert!(wt.remove_settled(true), "landed worktree with only untracked build files is removed");
        assert!(!wt.at.exists());

        // 2. Empty non-worktree directory left behind on Windows is cleaned up, while non-empty ones stay.
        let stale = Worktree::of(&home, "w96", "repo", repo.clone());
        std::fs::create_dir_all(&stale.at).unwrap();
        std::fs::write(stale.at.join("keep.txt"), "user file\n").unwrap();
        assert!(!stale.remove_settled(true), "non-empty non-worktree directory is preserved");
        std::fs::remove_file(stale.at.join("keep.txt")).unwrap();
        assert!(stale.remove_settled(false), "empty leftover non-worktree directory is cleaned up");
        assert!(!stale.at.exists());
        assert!(!stale.at.parent().unwrap().exists());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn tidying_a_landed_session_branch_removes_clean_extra_worktrees_and_keeps_dirty_ones() {
        let home = std::env::temp_dir().join(format!("mf-worktree-tidy-extra-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        let extra = home.join("tmp-w57").join("repo");
        std::fs::create_dir_all(extra.parent().unwrap()).unwrap();
        run(&repo, &["worktree", "add", "--quiet", "-b", "fix-offer", &extra.to_string_lossy(), "main"]);
        run(&extra, &["commit", "--quiet", "--allow-empty", "-m", "fix offer"]);
        let head = word(git(&extra).args(["rev-parse", "HEAD"])).unwrap();

        std::fs::write(extra.join("scratch.txt"), "uncommitted\n").unwrap();
        assert!(!tidy_landed_branch(&repo, "fix-offer", Some(&head), true, &[]), "dirty extra worktree is preserved");
        assert!(extra.is_dir());

        std::fs::remove_file(extra.join("scratch.txt")).unwrap();
        run(&extra, &["bisect", "start"]);
        assert!(!tidy_landed_branch(&repo, "fix-offer", Some(&head), true, &[]), "one with a paused bisect is too");
        assert!(extra.is_dir());
        run(&extra, &["bisect", "reset"]);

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
    fn preferred_base_branch_uses_parent_branch_locally_or_on_origin_and_falls_back_to_trunk() {
        let home = std::env::temp_dir().join(format!("mf-worktree-pref-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (remote, repo) = (home.join("remote.git"), home.join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        let run = |at: &Path, args: &[&str]| {
            let done = git(at)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        run(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        run(&repo, &["init", "--quiet"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "main base"]);
        let main_sha = run(&repo, &["rev-parse", "HEAD"]);
        run(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run(&repo, &["push", "--quiet", "-u", "origin", "main"]);

        // Push `feat/team` to origin, then delete it locally and check out an unrelated WIP branch.
        run(&repo, &["switch", "--quiet", "-c", "feat/team"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "parent feature work"]);
        let feat_sha = run(&repo, &["rev-parse", "HEAD"]);
        run(&repo, &["push", "--quiet", "origin", "feat/team"]);
        run(&repo, &["switch", "--quiet", "-c", "unrelated-local-wip", "main"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "unrelated wip"]);
        let unrelated_sha = run(&repo, &["rev-parse", "HEAD"]);
        run(&repo, &["branch", "-D", "feat/team"]);
        let _ = out(git(&repo).args(["update-ref", "-d", "refs/remotes/origin/feat/team"]));

        // 1. Target computer has `feat/team` on origin -> fetches and branches from `feat/team`, NOT `unrelated-local-wip`.
        let wt1 = Worktree::of(&home, "w101", "repo", repo.clone());
        assert_eq!(wt1.make_from_preferred_or(Base::Trunk, Some("feat/team")).unwrap().as_deref(), Some("feat/team"));
        assert_eq!(word(git(&wt1.at).args(["rev-parse", "HEAD"])).unwrap(), feat_sha);
        assert_ne!(feat_sha, unrelated_sha);

        // 2. Parent's branch is unpushed (`unpushed-mac-branch`) -> falls back to `main`, NOT `unrelated-local-wip`.
        let wt2 = Worktree::of(&home, "w102", "repo", repo.clone());
        assert_eq!(
            wt2.make_from_preferred_or(Base::Trunk, Some("unpushed-mac-branch")).unwrap().as_deref(),
            Some("main")
        );
        assert_eq!(word(git(&wt2.at).args(["rev-parse", "HEAD"])).unwrap(), main_sha);
        let _ = std::fs::remove_dir_all(home);
    }
}
