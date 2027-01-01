//! A repository packed up as git bundles it, with what is not committed beside it.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, bail};
use icebow_proto::MissedMirror;
use sha2::{Digest, Sha256};

use super::{
    git::{
        clone, git,
        history::is_within,
        is_object_id, objects, out,
        refs::{commit_at, git_dir},
        word,
    },
    is_repository,
    snapshot::take_in,
};

/// A packaged git repository snapshot (`HEAD` bundle + optional binary diff of uncommitted changes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Bundle {
    pub bundle: PathBuf,
    pub patch: Option<PathBuf>,
    pub head: String,
}

/// Packages `repo` into `into/repo.bundle` (all commits reachable from `HEAD`) and, if there are
/// uncommitted tracked or untracked non-ignored changes, `into/changes.patch` (a binary git diff).
/// Never mutates `repo`'s working tree or real git index.
pub(crate) fn pack(repo: &Path, into: &Path) -> Result<Bundle> {
    if !is_repository(repo) {
        bail!("{} is not a git repository.", repo.display());
    }
    let head = commit_at(repo, "HEAD").context("The repository has no HEAD commit to bundle.")?;
    std::fs::create_dir_all(into).with_context(|| format!("could not make {}", into.display()))?;

    let bundle_path = into.join("repo.bundle");
    let _ = std::fs::remove_file(&bundle_path);
    out(git(repo).args(["bundle", "create"]).arg(&bundle_path).arg("HEAD"))
        .context("Could not create git bundle for HEAD.")?;

    let diff = compute_uncommitted_patch(repo, into)?;
    let patch = if diff.is_empty() {
        None
    } else {
        let patch_path = into.join("changes.patch");
        std::fs::write(&patch_path, &diff).with_context(|| format!("could not write {}", patch_path.display()))?;
        Some(patch_path)
    };

    Ok(Bundle { bundle: bundle_path, patch, head })
}

fn repo_hash(path: &Path) -> String {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Unpacks `bundle` (and optional `patch`) on the target host and returns the prepared working dir.
///
/// - If `folder` is an existing git repository, creates or reuses a warm detached worktree under
///   `<home>/jobs/worktrees/<hash>/` so git objects and gitignored build caches (`target/`,
///   `DerivedData`) stay warm across builds.
/// - Otherwise, clones `bundle` into `<home>/jobs/<job_id>/work`.
pub(crate) fn unpack(
    home: &Path,
    job_id: &str,
    folder: Option<&Path>,
    bundle: &Path,
    patch: Option<&Path>,
    head: &str,
) -> Result<PathBuf> {
    let workdir = match folder {
        Some(repo) if is_repository(repo) => unpack_warm_worktree(home, repo, bundle)?,
        _ => unpack_fresh_clone(home, job_id, bundle, head)?,
    };

    if let Some(patch_path) = patch {
        let size = std::fs::metadata(patch_path).map(|m| m.len()).unwrap_or(0);
        if size > 0 {
            out(git(&workdir).args(["apply", "--whitespace=nowarn"]).arg(patch_path))
                .context("Could not apply uncommitted changes patch.")?;
        }
    }

    Ok(workdir)
}

pub(crate) fn warm_worktree_path(home: &Path, repo: &Path) -> PathBuf {
    home.join("jobs").join("worktrees").join(repo_hash(repo))
}

/// Whether `folder` is a checkout by itself, and a worktree of the repository at `of` where that is given.
/// Only then is what git undoes there nobody else's: a link leads to another's checkout, a `.git` that
/// is a link or a copy has git move what another has checked out, and from a folder with none, or a
/// broken one, git goes up to the repository around it.
fn is_checkout(folder: &Path, of: Option<&Path>) -> bool {
    if is_link(folder) {
        return false;
    }
    let Ok(dot_git) = folder.join(".git").symlink_metadata() else { return false };
    // Looked at before git is asked anything there, as it may take a copy for the worktree, moved.
    let own = if dot_git.is_file() { is_worktree_at(folder) } else { dot_git.is_dir() && of.is_none() };
    let told = |folder: &Path, what: &str| -> Option<PathBuf> {
        folder.join(word(git(folder).args(["rev-parse", what])).ok()?).canonicalize().ok()
    };
    let at = |folder: &Path| told(folder, "--git-common-dir");
    own && folder.canonicalize().is_ok_and(|folder| told(&folder, "--show-toplevel") == Some(folder))
        && of.is_none_or(|of| at(of).is_some() && at(of) == at(folder))
}

/// Whether the repository that `folder` says it is a worktree of has that worktree there.
fn is_worktree_at(folder: &Path) -> bool {
    let Some(kept) = git_dir(folder) else { return false };
    let Ok(there) = std::fs::read_to_string(kept.join("gitdir")) else { return false };
    let (there, here) = (kept.join(there.trim_end()).canonicalize(), folder.join(".git").canonicalize());
    there.is_ok_and(|there| here.is_ok_and(|here| here == there))
}

/// Whether `at` leads elsewhere: a symbolic link, or a junction of Windows.
fn is_link(at: &Path) -> bool {
    at.symlink_metadata().is_ok_and(|about| about.file_type().is_symlink())
}

/// Whether `path` escapes `root` or crosses any linked ancestor strictly below `root` before its
/// leaf component.
fn has_linked_ancestor(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else { return true };
    let mut cur = root.to_path_buf();
    let mut comps = rel.components().peekable();
    while let Some(comp) = comps.next() {
        match comp {
            std::path::Component::Normal(part) => {
                if comps.peek().is_none() {
                    break;
                }
                cur.push(part);
                if is_link(&cur) {
                    return true;
                }
            }
            std::path::Component::CurDir => {}
            _ => return true,
        }
    }
    false
}

/// Clears `folder` with all in it, if it is there: of a link, only that.
fn clear(folder: &Path) -> Result<()> {
    if folder.symlink_metadata().is_err() {
        return Ok(());
    }
    std::fs::remove_dir_all(folder).with_context(|| format!("could not clear {}", folder.display()))
}

fn unpack_warm_worktree(home: &Path, repo: &Path, bundle: &Path) -> Result<PathBuf> {
    let wt = warm_worktree_path(home, repo);
    if has_linked_ancestor(home, &wt) {
        bail!("Refusing to use warm worktree under a linked directory: {}", wt.display());
    }
    if let Some(worktrees) = wt.parent() {
        std::fs::create_dir_all(worktrees).with_context(|| format!("could not make {}", worktrees.display()))?;
    }

    let _ = out(git(repo).args(["worktree", "prune"]));

    // One made before its repository was cloned again still points into the one that is gone.
    if !is_checkout(&wt, Some(repo)) {
        clear(&wt)?;
        out(git(repo).args(["worktree", "add", "--detach"]).arg(&wt).arg("HEAD"))
            .context("Could not create warm build worktree.")?;
    } else {
        // Reset tracked files and remove stale untracked source files, keeping gitignored build caches.
        let _ = out(git(&wt).args(["reset", "--hard", "HEAD"]));
        let _ = out(git(&wt).args(["clean", "-fd"]));
    }

    out(git(&wt).args(["fetch", "--no-tags"]).arg(bundle).arg("HEAD"))
        .context("Could not fetch git bundle into warm worktree.")?;
    out(git(&wt).args(["checkout", "--detach", "--force", "FETCH_HEAD"]))
        .context("Could not check out bundled HEAD in warm worktree.")?;
    let _ = out(git(&wt).args(["clean", "-fd"]));

    Ok(wt)
}

fn unpack_fresh_clone(home: &Path, job_id: &str, bundle: &Path, head: &str) -> Result<PathBuf> {
    let work = home.join("jobs").join(job_id).join("work");
    clear(&work)?;
    if let Some(parent) = work.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("could not make {}", parent.display()))?;
    }
    clone(bundle, &work).context("Could not clone git bundle.")?;
    let head = head.trim();
    if !head.is_empty() {
        validate_commit_hash(head)?;
        out(git(&work).args(["checkout", "--detach", head])).context("Could not check out bundled HEAD commit.")?;
    }
    Ok(work)
}

/// Maximum size for a single sidecar mirror git bundle or patch upload (24 MB).
pub(crate) const MAX_MIRROR_BUNDLE_BYTES: u64 = 24 * 1024 * 1024;
/// Maximum size for a single sidecar mirror uncommitted/untracked patch upload (16 MB).
pub(crate) const MAX_MIRROR_PATCH_BYTES: u64 = 16 * 1024 * 1024;

/// Result of packing an incremental (or full) git snapshot for a cross-host read-only sidecar mirror.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IncrementalBundle {
    /// Bundle file when the peer does not yet have `head` (omitted when peer already has `head`).
    pub bundle: Option<PathBuf>,
    /// Binary patch of uncommitted tracked + untracked non-ignored files (`None` when clean).
    pub patch: Option<PathBuf>,
    /// Full SHA of `HEAD`.
    pub head: String,
    /// True when the bundle or patch exceeded the transfer size cap and mirroring was skipped.
    pub skipped_too_large: bool,
}

fn validate_commit_hash(sha: &str) -> Result<()> {
    if !is_object_id(sha) {
        bail!("Invalid git commit hash: {sha:?}");
    }
    Ok(())
}

/// Returns the root directory under `home` that holds ephemeral read-only sidecar mirror worktrees.
pub(crate) fn sidecar_mirrors_root(home: &Path) -> PathBuf {
    home.join("mirrors")
}

/// Sanitizes a single directory path component for mirror folder names.
pub(crate) fn safe_mirror_segment(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('.').trim_matches('_');
    if trimmed.is_empty() { "repo".to_owned() } else { trimmed.chars().take(64).collect() }
}

/// Allocates a unique mirror path `<home>/mirrors/<parent>-<n>/<repo_name>` for a new sidecar.
pub(crate) fn allocate_sidecar_mirror_path(home: &Path, parent_id: &str, repo_name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let bucket = format!("{}-{:x}-{seq}", safe_mirror_segment(parent_id), now_ms & 0xffff_ffff);
    sidecar_mirrors_root(home).join(bucket).join(safe_mirror_segment(repo_name))
}

/// Allocates the folder one consult stages its outgoing bundles in. Each call gets its own, so
/// sidecars consulted at the same time never clear each other's files.
pub(crate) fn allocate_mirror_stage(home: &Path, parent_id: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let folder = format!("{}-{}-{seq}", safe_mirror_segment(parent_id), std::process::id());
    sidecar_mirrors_root(home).join("stage").join(folder)
}

/// Makes repository folder names distinct (`api`, `api-2`), keeping the first of each as it is, so
/// a name alone identifies one mirror of a sidecar.
pub(crate) fn distinct_mirror_names(names: &[String]) -> Vec<String> {
    let mut distinct: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        let mut candidate = name.clone();
        let mut copy = 2;
        while distinct.contains(&candidate) {
            candidate = format!("{name}-{copy}");
            copy += 1;
        }
        distinct.push(candidate);
    }
    distinct
}

/// What a sidecar on another computer is told of a repository it has no current copy of.
pub(crate) fn told_missed(missed: &MissedMirror) -> String {
    let MissedMirror { name, why } = missed;
    format!(
        "The parent's workspace \"{name}\" was not copied here for this request: {why}. A copy of it here, if any, \
         may be out of date: say so when your answer depends on it."
    )
}

/// What the person is told of it, when the sidecar was asked a command and cannot be.
pub(crate) fn shown_missed(missed: &MissedMirror) -> String {
    let MissedMirror { name, why } = missed;
    format!("{name} was not copied here for this command, so the answer may be out of date: {why}.")
}

/// Collects known commit SHAs in `repo` (`HEAD`, `origin/HEAD`, trunk refs) so a parent host can
/// exclude commits this peer already has when building an incremental git bundle.
pub(crate) fn collect_repo_have_tips(repo: &Path) -> Vec<String> {
    if !is_repository(repo) {
        return Vec::new();
    }
    commits_at(repo, &TIPS)
}

/// Where `HEAD` and the trunk of a repository are named.
pub(super) const TIPS: [&str; 6] = [
    "HEAD",
    "refs/remotes/origin/HEAD",
    "refs/remotes/origin/main",
    "refs/remotes/origin/master",
    "refs/heads/main",
    "refs/heads/master",
];

/// The commits `repo` has at `names`, each once.
pub(super) fn commits_at(repo: &Path, names: &[&str]) -> Vec<String> {
    let asked: Vec<String> = names.iter().map(|name| format!("{name}^{{commit}}")).collect();
    let mut commits = Vec::new();
    for commit in objects(repo, &asked).unwrap_or_default().into_iter().flatten() {
        if !commits.contains(&commit) {
            commits.push(commit);
        }
    }
    commits
}

/// Computes a binary git diff capturing all uncommitted tracked edits and untracked non-ignored
/// files relative to `HEAD` without mutating `repo`'s working tree or `.git/index`. The person's own
/// diff settings (colours, prefixes, an external tool) are set aside, for `git apply` to read it.
fn compute_uncommitted_patch(repo: &Path, scratch: &Path) -> Result<Vec<u8>> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let kept = git_dir(repo).context("It is no repository.")?;
    let temp_index = scratch.join(format!("index-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::copy(kept.join("index"), &temp_index);
    let diff = (|| -> Result<Vec<u8>> {
        take_in(repo, &temp_index)?;
        out(git(repo).env("GIT_INDEX_FILE", &temp_index).args([
            "diff",
            "--cached",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "HEAD",
        ]))
    })();
    let _ = std::fs::remove_file(&temp_index);
    diff.context("Could not compute uncommitted diff.")
}

/// Packs an incremental (when `have` shares commits with `repo`) or full git bundle for `HEAD`,
/// plus a binary patch of uncommitted/untracked changes.
///
/// - When `HEAD` is already an ancestor of (or equal to) any commit in `have`, `bundle` is `None`
///   so zero git objects need to be transferred.
/// - When `have` contains commits present in `repo`, passes `^<sha>` exclusions to `git bundle`
///   so only the delta commits are packaged.
/// - If the resulting bundle or patch exceeds the size cap, cleans up and returns
///   `skipped_too_large: true` instead of failing.
pub(crate) fn pack_incremental(
    repo: &Path,
    into: &Path,
    have: &[String],
    max_bundle_bytes: u64,
) -> Result<IncrementalBundle> {
    if !is_repository(repo) {
        bail!("{} is not a git repository.", repo.display());
    }
    let head = commit_at(repo, "HEAD").context("The repository has no HEAD commit to bundle.")?;
    std::fs::create_dir_all(into).with_context(|| format!("could not make {}", into.display()))?;

    let mut valid_have: Vec<String> = Vec::new();
    for candidate in have {
        let sha = candidate.trim();
        if !is_object_id(sha) || valid_have.iter().any(|s| s == sha) {
            continue;
        }
        if out(git(repo).args(["cat-file", "-e", &format!("{sha}^{{commit}}")])).is_ok() {
            valid_have.push(sha.to_owned());
        }
    }

    let peer_already_has_head = valid_have.iter().any(|known| is_within(repo, &head, known));

    let bundle = if peer_already_has_head {
        None
    } else {
        let bundle_path = into.join("repo.bundle");
        let _ = std::fs::remove_file(&bundle_path);
        let mut cmd = git(repo);
        cmd.args(["bundle", "create"]).arg(&bundle_path).arg("HEAD");
        for sha in &valid_have {
            cmd.arg(format!("^{sha}"));
        }
        if out(&mut cmd).is_err() {
            // Fallback to full bundle if exclusion produced an unexpected edge case.
            let _ = std::fs::remove_file(&bundle_path);
            out(git(repo).args(["bundle", "create"]).arg(&bundle_path).arg("HEAD"))
                .context("Could not create git bundle for HEAD.")?;
        }
        let size = std::fs::metadata(&bundle_path).map(|m| m.len()).unwrap_or(0);
        if size > max_bundle_bytes {
            let _ = std::fs::remove_file(&bundle_path);
            return Ok(IncrementalBundle { bundle: None, patch: None, head, skipped_too_large: true });
        }
        Some(bundle_path)
    };

    let diff = compute_uncommitted_patch(repo, into)?;
    if diff.len() as u64 > MAX_MIRROR_PATCH_BYTES {
        if let Some(ref b) = bundle {
            let _ = std::fs::remove_file(b);
        }
        return Ok(IncrementalBundle { bundle: None, patch: None, head, skipped_too_large: true });
    }
    let patch = if diff.is_empty() {
        None
    } else {
        let patch_path = into.join("changes.patch");
        std::fs::write(&patch_path, &diff).with_context(|| format!("could not write {}", patch_path.display()))?;
        Some(patch_path)
    };

    Ok(IncrementalBundle { bundle, patch, head, skipped_too_large: false })
}

/// Creates or refreshes an ephemeral read-only sidecar mirror worktree at `mirror_dir` so it
/// matches `head` (fetched from `bundle` when provided, or directly from `base_repo`'s object
/// store when the peer already has `head`) plus any uncommitted `patch`.
pub(crate) fn unpack_sidecar_mirror(
    mirror_dir: &Path,
    base_repo: Option<&Path>,
    bundle: Option<&Path>,
    patch: Option<&Path>,
    head: &str,
) -> Result<PathBuf> {
    let head = head.trim();
    validate_commit_hash(head)?;

    let parent_dir = mirror_dir.parent().context("mirror directory has no parent")?;
    if is_link(parent_dir)
        || parent_dir.parent().is_some_and(|p| p.file_name().is_some_and(|n| n == "mirrors") && is_link(p))
    {
        bail!("Refusing to use sidecar mirror under a linked directory: {}", mirror_dir.display());
    }
    std::fs::create_dir_all(parent_dir).with_context(|| format!("could not make {}", parent_dir.display()))?;

    let base_repo = base_repo.filter(|repo| is_repository(repo));
    if is_checkout(mirror_dir, base_repo) {
        let _ = out(git(mirror_dir).args(["reset", "--hard", "HEAD"]));
        let _ = out(git(mirror_dir).args(["clean", "-fd"]));
        if let Some(bundle_path) = bundle {
            out(git(mirror_dir).args(["fetch", "--no-tags"]).arg(bundle_path).arg("HEAD"))
                .context("Could not fetch incremental bundle into sidecar mirror.")?;
        }
        out(git(mirror_dir).args(["checkout", "--detach", "--force", head]))
            .context("Could not check out mirrored HEAD commit.")?;
        let _ = out(git(mirror_dir).args(["clean", "-fd"]));
    } else if let Some(repo) = base_repo {
        let _ = out(git(repo).args(["worktree", "prune"]));
        clear(mirror_dir)?;
        out(git(repo).args(["worktree", "add", "--quiet", "--detach"]).arg(mirror_dir).arg("HEAD"))
            .context("Could not create sidecar mirror worktree.")?;
        if let Some(bundle_path) = bundle {
            out(git(mirror_dir).args(["fetch", "--no-tags"]).arg(bundle_path).arg("HEAD"))
                .context("Could not fetch git bundle into sidecar mirror worktree.")?;
        }
        out(git(mirror_dir).args(["checkout", "--detach", "--force", head]))
            .context("Could not check out mirrored HEAD in worktree.")?;
        let _ = out(git(mirror_dir).args(["clean", "-fd"]));
    } else if let Some(bundle_path) = bundle {
        clear(mirror_dir)?;
        clone(bundle_path, mirror_dir).context("Could not clone git bundle into sidecar mirror.")?;
        out(git(mirror_dir).args(["checkout", "--detach", "--force", head]))
            .context("Could not check out mirrored HEAD commit.")?;
    } else {
        bail!("Cannot create sidecar mirror without a local base repository or git bundle.");
    }

    if let Some(patch_path) = patch {
        let size = std::fs::metadata(patch_path).map(|m| m.len()).unwrap_or(0);
        if size > 0 {
            out(git(mirror_dir).args(["apply", "--whitespace=nowarn"]).arg(patch_path))
                .context("Could not apply uncommitted changes patch to sidecar mirror.")?;
        }
    }

    Ok(mirror_dir.to_path_buf())
}

/// Removes an ephemeral sidecar mirror worktree (unregistering it from its parent git repo if it
/// is a linked worktree) and cleans up its empty parent bucket folder under `<home>/mirrors/`.
pub(crate) fn remove_sidecar_mirror(home: &Path, mirror_dir: &Path) {
    let mirrors_root = sidecar_mirrors_root(home);
    if !mirror_dir.starts_with(&mirrors_root) || has_linked_ancestor(home, mirror_dir) {
        return;
    }
    if !is_link(mirror_dir) && is_worktree_at(mirror_dir) {
        // Linked git worktree: unregister from its common git dir before deleting.
        if let Ok(common_git_dir) = word(git(mirror_dir).args(["rev-parse", "--git-common-dir"])) {
            let common = PathBuf::from(common_git_dir);
            let origin = if common.is_absolute() { common } else { mirror_dir.join(common) };
            let _ = out(git(&origin).args(["worktree", "remove", "--force", "--", &mirror_dir.to_string_lossy()]));
            let _ = out(git(&origin).args(["worktree", "prune"]));
        }
    }
    let _ = clear(mirror_dir);
    if let Some(bucket) = mirror_dir.parent()
        && bucket.starts_with(&mirrors_root)
        && bucket != mirrors_root
    {
        let _ = std::fs::remove_dir(bucket);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        out(git(dir).arg("init")).unwrap();
        out(git(dir).args(["config", "user.name", "Test"])).unwrap();
        out(git(dir).args(["config", "user.email", "test@example.com"])).unwrap();
        std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(dir.join(".gitattributes"), crate::files::EXACT_BYTES).unwrap();
        std::fs::write(dir.join("hello.txt"), "v1\n").unwrap();
        out(git(dir).args(["add", "."])).unwrap();
        out(git(dir).args(["commit", "-m", "initial"])).unwrap();
    }

    fn temp_dir(name: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "icebow-bundle-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pack_and_unpack_fresh_clone_preserves_commits_edits_and_untracked_files_without_ignored() {
        let root = temp_dir("fresh");
        let src = root.join("src");
        let staged = root.join("staged");
        let home = root.join("home");
        init_repo(&src);

        // Make tracked edit, untracked source file, and gitignored cache file.
        std::fs::write(src.join("hello.txt"), "v2-uncommitted\n").unwrap();
        std::fs::write(src.join("new_file.txt"), "brand new\n").unwrap();
        std::fs::create_dir_all(src.join("target")).unwrap();
        std::fs::write(src.join("target").join("cache.bin"), b"ignored").unwrap();

        let packed = pack(&src, &staged).unwrap();
        assert!(packed.bundle.is_file());
        assert!(packed.patch.as_ref().is_some_and(|p| p.is_file()));

        let unpacked = unpack(&home, "j1", None, &packed.bundle, packed.patch.as_deref(), &packed.head).unwrap();
        assert_eq!(std::fs::read_to_string(unpacked.join("hello.txt")).unwrap(), "v2-uncommitted\n");
        assert_eq!(std::fs::read_to_string(unpacked.join("new_file.txt")).unwrap(), "brand new\n");
        assert!(!unpacked.join("target").join("cache.bin").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unpack_into_warm_worktree_keeps_gitignored_build_cache_across_runs() {
        let root = temp_dir("warm");
        let src = root.join("src");
        let target_repo = root.join("target_repo");
        let staged = root.join("staged");
        let home = root.join("home");
        init_repo(&src);
        init_repo(&target_repo);

        // First bundle with a new commit on src.
        std::fs::write(src.join("hello.txt"), "v2\n").unwrap();
        out(git(&src).args(["add", "hello.txt"])).unwrap();
        out(git(&src).args(["commit", "-m", "v2"])).unwrap();
        let first = pack(&src, &staged.join("1")).unwrap();

        let wt = unpack(&home, "j1", Some(&target_repo), &first.bundle, first.patch.as_deref(), &first.head).unwrap();
        assert_eq!(std::fs::read_to_string(wt.join("hello.txt")).unwrap(), "v2\n");

        // Simulate a build writing a gitignored cache artifact into the warm worktree.
        std::fs::create_dir_all(wt.join("target")).unwrap();
        std::fs::write(wt.join("target").join("warm.o"), b"cached-object").unwrap();

        // Second bundle with uncommitted change.
        std::fs::write(src.join("hello.txt"), "v3-dirty\n").unwrap();
        let second = pack(&src, &staged.join("2")).unwrap();

        let wt2 =
            unpack(&home, "j2", Some(&target_repo), &second.bundle, second.patch.as_deref(), &second.head).unwrap();
        assert_eq!(wt, wt2);
        assert_eq!(std::fs::read_to_string(wt2.join("hello.txt")).unwrap(), "v3-dirty\n");
        assert_eq!(std::fs::read(wt2.join("target").join("warm.o")).unwrap(), b"cached-object");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_warm_folder_is_made_again_once_its_repository_was_cloned_again() {
        let root = temp_dir("re-cloned");
        let (src, repo, home) = (root.join("src"), root.join("repo"), root.join("home"));
        init_repo(&src);
        init_repo(&repo);
        let packed = pack(&src, &root.join("staged")).unwrap();
        let unpacked = || unpack(&home, "j1", Some(&repo), &packed.bundle, None, &packed.head).unwrap();
        unpacked();
        std::fs::remove_dir_all(&repo).unwrap();
        init_repo(&repo);
        assert_eq!(std::fs::read_to_string(unpacked().join("hello.txt")).unwrap(), "v1\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mirror_is_made_again_once_its_repository_was_cloned_again() {
        let root = temp_dir("mirror-re-cloned");
        let (src, repo, mirror) = (root.join("src"), root.join("repo"), root.join("mirrors/w1/web"));
        init_repo(&src);
        init_repo(&repo);
        let packed = pack(&src, &root.join("staged")).unwrap();
        let unpacked =
            || unpack_sidecar_mirror(&mirror, Some(&repo), Some(&packed.bundle), None, &packed.head).unwrap();
        unpacked();
        std::fs::remove_dir_all(&repo).unwrap();
        init_repo(&repo);
        assert_eq!(std::fs::read_to_string(unpacked().join("hello.txt")).unwrap(), "v1\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_that_is_no_checkout_of_its_own_never_has_the_repository_around_it_reset() {
        let root = temp_dir("inside-another");
        let (src, repo, around) = (root.join("src"), root.join("repo"), root.join("around"));
        [&src, &repo, &around].into_iter().for_each(|at| init_repo(at));
        std::fs::write(around.join("hello.txt"), "not committed\n").unwrap();
        std::fs::write(around.join("new.txt"), "found nowhere else\n").unwrap();
        let packed = pack(&src, &root.join("staged")).unwrap();
        let home = around.join("home");
        let (warm, mirror) = (warm_worktree_path(&home, &repo), sidecar_mirrors_root(&home).join("w1/web"));
        let unspoiled = |of: &str| {
            assert_eq!(std::fs::read_to_string(around.join("hello.txt")).unwrap(), "not committed\n", "{of}");
            assert!(around.join("new.txt").is_file(), "{of}");
        };

        std::fs::create_dir_all(&warm).unwrap();
        std::fs::write(warm.join("left.txt"), "left behind\n").unwrap();
        let _ = unpack(&home, "j1", Some(&repo), &packed.bundle, None, &packed.head);
        unspoiled("a warm folder");
        assert_eq!(std::fs::read_to_string(warm.join("hello.txt")).unwrap(), "v1\n");

        // Git looks further up from a `.git` with nothing in it.
        std::fs::create_dir_all(mirror.join(".git")).unwrap();
        for base in [None, Some(repo.as_path())] {
            let _ = unpack_sidecar_mirror(&mirror, base, Some(&packed.bundle), None, &packed.head);
            unspoiled("a mirror");
            assert_eq!(std::fs::read_to_string(mirror.join("hello.txt")).unwrap(), "v1\n");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_warm_folder_that_is_a_checkout_of_another_repository_is_made_again() {
        let root = temp_dir("of-another");
        let (src, repo, other, home) = (root.join("src"), root.join("repo"), root.join("other"), root.join("home"));
        [&src, &repo, &other].into_iter().for_each(|at| init_repo(at));
        let warm = warm_worktree_path(&home, &repo);
        std::fs::create_dir_all(warm.parent().unwrap()).unwrap();
        out(git(&other).args(["worktree", "add", "--quiet", "--detach"]).arg(&warm)).unwrap();
        let packed = pack(&src, &root.join("staged")).unwrap();
        unpack(&home, "j1", Some(&repo), &packed.bundle, None, &packed.head).unwrap();
        let of = PathBuf::from(word(git(&warm).args(["rev-parse", "--git-common-dir"])).unwrap());
        assert_eq!(of.canonicalize().unwrap(), repo.join(".git").canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Makes `at` lead to the folder `to`, in the way that needs no leave on any system.
    fn link(to: &Path, at: &Path) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        {
            // `cmd` takes what follows a `/` for a switch.
            let [at, to] = [at, to].map(|path| path.to_string_lossy().replace('/', "\\"));
            let mut make = std::process::Command::new("cmd");
            let made = make.args(["/C", "mklink", "/J", &at, &to]).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
    }

    /// What a person has in a repository: its branch, and two files not committed.
    fn at_work(repo: &Path) -> impl Fn(&str) {
        std::fs::write(repo.join("hello.txt"), "not committed\n").unwrap();
        std::fs::write(repo.join("new.txt"), "found nowhere else\n").unwrap();
        let (repo, head) = (repo.to_path_buf(), std::fs::read_to_string(repo.join(".git/HEAD")).unwrap());
        move |of: &str| {
            assert_eq!(std::fs::read_to_string(repo.join("hello.txt")).unwrap(), "not committed\n", "{of}");
            assert!(repo.join("new.txt").is_file(), "{of}");
            assert_eq!(std::fs::read_to_string(repo.join(".git/HEAD")).unwrap(), head, "{of}");
        }
    }

    #[test]
    fn a_folder_that_leads_to_a_persons_repository_is_let_go_of_and_the_repository_left_alone() {
        let root = temp_dir("linked");
        let (src, repo, home) = (root.join("src"), root.join("repo"), root.join("home"));
        [&src, &repo].into_iter().for_each(|at| init_repo(at));
        let unspoiled = at_work(&repo);
        let packed = pack(&src, &root.join("staged")).unwrap();
        let (warm, mirror) = (warm_worktree_path(&home, &repo), sidecar_mirrors_root(&home).join("w1/web"));
        let made_anew = |at: &Path, of: &str| {
            unspoiled(of);
            assert!(!at.symlink_metadata().unwrap().file_type().is_symlink(), "{of}");
            assert_eq!(std::fs::read_to_string(at.join("hello.txt")).unwrap(), "v1\n", "{of}");
        };

        link(&repo, &warm);
        unpack(&home, "j1", Some(&repo), &packed.bundle, None, &packed.head).unwrap();
        made_anew(&warm, "a warm folder");
        for base in [Some(repo.as_path()), None] {
            let _ = std::fs::remove_dir_all(&mirror);
            link(&repo, &mirror);
            unpack_sidecar_mirror(&mirror, base, Some(&packed.bundle), None, &packed.head).unwrap();
            made_anew(&mirror, "a mirror");
        }
        // One that leads nowhere any more is in the way as well.
        let gone = root.join("gone");
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::remove_dir_all(&mirror).unwrap();
        link(&gone, &mirror);
        std::fs::remove_dir(&gone).unwrap();
        unpack_sidecar_mirror(&mirror, None, Some(&packed.bundle), None, &packed.head).unwrap();
        made_anew(&mirror, "a mirror that led nowhere");
        assert!(!gone.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_with_the_git_folder_of_another_checkout_never_has_that_one_moved() {
        let root = temp_dir("borrowed");
        let (src, repo, home) = (root.join("src"), root.join("repo"), root.join("home"));
        [&src, &repo].into_iter().for_each(|at| init_repo(at));
        let unspoiled = at_work(&repo);
        let theirs = root.join("theirs");
        out(git(&repo).args(["worktree", "add", "--quiet", "-b", "theirs"]).arg(&theirs)).unwrap();
        let packed = pack(&src, &root.join("staged")).unwrap();
        let (warm, mirror) = (warm_worktree_path(&home, &repo), sidecar_mirrors_root(&home).join("w1/web"));

        // A copy of a worktree is taken by git for that worktree.
        for at in [&warm, &mirror] {
            std::fs::create_dir_all(at).unwrap();
            std::fs::copy(theirs.join(".git"), at.join(".git")).unwrap();
        }
        unpack(&home, "j1", Some(&repo), &packed.bundle, None, &packed.head).unwrap();
        unpack_sidecar_mirror(&mirror, None, Some(&packed.bundle), None, &packed.head).unwrap();
        assert_eq!(word(git(&theirs).args(["branch", "--show-current"])).unwrap(), "theirs");
        for at in [&warm, &mirror] {
            assert_eq!(std::fs::read_to_string(at.join("hello.txt")).unwrap(), "v1\n");
        }

        std::fs::remove_dir_all(&mirror).unwrap();
        link(&repo.join(".git"), &mirror.join(".git"));
        unpack_sidecar_mirror(&mirror, None, Some(&packed.bundle), None, &packed.head).unwrap();
        unspoiled("a folder whose `.git` leads there");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mirror_that_leads_to_a_persons_worktree_is_removed_without_it() {
        let root = temp_dir("linked-gone");
        let (repo, home, theirs) = (root.join("repo"), root.join("home"), root.join("theirs"));
        init_repo(&repo);
        out(git(&repo).args(["worktree", "add", "--quiet", "-b", "theirs"]).arg(&theirs)).unwrap();
        std::fs::write(theirs.join("new.txt"), "found nowhere else\n").unwrap();
        let mirror = sidecar_mirrors_root(&home).join("w1/web");
        link(&theirs, &mirror);
        remove_sidecar_mirror(&home, &mirror);
        assert!(mirror.symlink_metadata().is_err(), "the link goes");
        assert!(theirs.join("new.txt").is_file());
        assert_eq!(word(git(&theirs).args(["branch", "--show-current"])).unwrap(), "theirs");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn linked_ancestor_under_managed_root_is_rejected_before_cleanup_or_reuse() {
        let root = temp_dir("linked-ancestor");
        let (src, home, other) = (root.join("src"), root.join("home"), root.join("other"));
        init_repo(&src);
        let victim = other.join("web");
        init_repo(&victim);
        let unspoiled = at_work(&victim);
        let packed = pack(&src, &root.join("staged")).unwrap();

        // Linked parent bucket: mirrors/w1 -> other
        let bucket = sidecar_mirrors_root(&home).join("w1");
        link(&other, &bucket);
        let mirror = bucket.join("web");
        assert!(unpack_sidecar_mirror(&mirror, None, Some(&packed.bundle), None, &packed.head).is_err());
        unspoiled("unpack_sidecar_mirror must not touch repo under linked bucket");
        remove_sidecar_mirror(&home, &mirror);
        unspoiled("remove_sidecar_mirror must not delete repo under linked bucket");
        assert!(bucket.symlink_metadata().is_ok(), "linked bucket left untouched");

        // Linked warm ancestor: home/jobs/worktrees -> other
        let worktrees = home.join("jobs").join("worktrees");
        link(&other, &worktrees);
        assert!(unpack(&home, "j1", Some(&src), &packed.bundle, None, &packed.head).is_err());
        unspoiled("unpack_warm_worktree must not touch target under linked ancestor");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unpack_rejects_non_hex_head_ref() {
        let root = temp_dir("bad-head");
        let src = root.join("src");
        let staged = root.join("staged");
        let home = root.join("home");
        init_repo(&src);
        let packed = pack(&src, &staged).unwrap();
        let err = unpack(&home, "j-bad", None, &packed.bundle, None, "--force").unwrap_err();
        assert!(format!("{err:#}").contains("Invalid git commit hash"), "{err:#}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_incremental_skips_bundle_when_peer_has_head_and_refreshes_mirror_in_place() {
        let root = temp_dir("inc-mirror");
        let src = root.join("src");
        let peer_repo = root.join("peer_repo");
        let home = root.join("home");
        let staged1 = root.join("staged1");
        let staged2 = root.join("staged2");
        init_repo(&src);

        // Clone src into peer_repo so both share commit c1.
        clone(&src, &peer_repo).unwrap();

        let have = collect_repo_have_tips(&peer_repo);
        assert!(!have.is_empty());
        let c1 = have[0].clone();

        // Dirty edit + untracked file on src at same HEAD c1 -> bundle is None, patch is Some.
        std::fs::write(src.join("hello.txt"), "v1-dirty\n").unwrap();
        std::fs::write(src.join("untracked.rs"), "pub fn extra() {}\n").unwrap();
        let first = pack_incremental(&src, &staged1, &have, MAX_MIRROR_BUNDLE_BYTES).unwrap();
        assert!(!first.skipped_too_large);
        assert!(first.bundle.is_none(), "peer already has HEAD c1 so no git bundle should be packed");
        assert!(first.patch.is_some());
        assert_eq!(first.head, c1);

        let mirror_dir = allocate_sidecar_mirror_path(&home, "w-parent1", "Icebow");
        unpack_sidecar_mirror(
            &mirror_dir,
            Some(&peer_repo),
            first.bundle.as_deref(),
            first.patch.as_deref(),
            &first.head,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(mirror_dir.join("hello.txt")).unwrap(), "v1-dirty\n");
        assert_eq!(std::fs::read_to_string(mirror_dir.join("untracked.rs")).unwrap(), "pub fn extra() {}\n");
        // Peer's own checkout stays completely untouched.
        assert_eq!(std::fs::read_to_string(peer_repo.join("hello.txt")).unwrap(), "v1\n");
        assert!(!peer_repo.join("untracked.rs").exists());

        // Now commit c2 on src and add another dirty edit -> incremental bundle + patch refreshes in-place.
        out(git(&src).args(["add", "hello.txt", "untracked.rs"])).unwrap();
        out(git(&src).args(["commit", "-m", "c2"])).unwrap();
        std::fs::write(src.join("hello.txt"), "v2-after-commit\n").unwrap();

        let second = pack_incremental(&src, &staged2, &have, MAX_MIRROR_BUNDLE_BYTES).unwrap();
        assert!(!second.skipped_too_large);
        assert!(second.bundle.is_some(), "new commit c2 requires incremental bundle");
        assert!(second.patch.is_some());
        assert_ne!(second.head, c1);

        unpack_sidecar_mirror(
            &mirror_dir,
            Some(&peer_repo),
            second.bundle.as_deref(),
            second.patch.as_deref(),
            &second.head,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(mirror_dir.join("hello.txt")).unwrap(), "v2-after-commit\n");
        // Native `git diff c1` works directly inside the mirror worktree.
        let diff = crate::files::git_output(&mirror_dir, &["diff", &c1]).unwrap();
        assert!(diff.contains("v2-after-commit"), "{diff}");

        // Removing the mirror unregisters the linked worktree and clears empty bucket directory.
        let bucket = mirror_dir.parent().unwrap().to_path_buf();
        remove_sidecar_mirror(&home, &mirror_dir);
        assert!(!mirror_dir.exists());
        assert!(!bucket.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_patch_applies_whatever_the_persons_diff_settings_are() {
        let root = temp_dir("diff-settings");
        let src = root.join("src");
        init_repo(&src);
        for (key, value) in [
            ("diff.noprefix", "true"),
            ("diff.mnemonicPrefix", "true"),
            ("color.ui", "always"),
            ("color.diff", "always"),
            ("diff.external", "false"),
        ] {
            out(git(&src).args(["config", key, value])).unwrap();
        }
        std::fs::write(src.join("hello.txt"), "changed\n").unwrap();
        let packed = pack(&src, &root.join("staged")).unwrap();
        let mirror = root.join("mirror");
        unpack_sidecar_mirror(&mirror, None, Some(&packed.bundle), packed.patch.as_deref(), &packed.head).unwrap();
        assert_eq!(std::fs::read_to_string(mirror.join("hello.txt")).unwrap().trim_end(), "changed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mirror_names_and_stages_are_never_shared() {
        let names = ["api", "web", "api", "api-2"].map(str::to_owned);
        assert_eq!(distinct_mirror_names(&names), ["api", "web", "api-2", "api-2-2"]);

        let home = Path::new("home");
        assert_ne!(allocate_mirror_stage(home, "w-1"), allocate_mirror_stage(home, "w-1"));
    }

    #[test]
    fn pack_incremental_skips_when_bundle_exceeds_size_cap() {
        let root = temp_dir("inc-cap");
        let src = root.join("src");
        let staged = root.join("staged");
        init_repo(&src);
        let packed = pack_incremental(&src, &staged, &[], 1).unwrap();
        assert!(packed.skipped_too_large);
        assert!(packed.bundle.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
