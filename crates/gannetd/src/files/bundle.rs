use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use super::{git, is_repository, out, word};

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
    static MADE: AtomicU64 = AtomicU64::new(0);
    if !is_repository(repo) {
        bail!("{} is not a git repository.", repo.display());
    }
    let head = word(git(repo).args(["rev-parse", "--verify", "HEAD"]))
        .context("The repository has no HEAD commit to bundle.")?;
    std::fs::create_dir_all(into).with_context(|| format!("could not make {}", into.display()))?;

    let bundle_path = into.join("repo.bundle");
    let _ = std::fs::remove_file(&bundle_path);
    out(git(repo).args(["bundle", "create"]).arg(&bundle_path).arg("HEAD"))
        .context("Could not create git bundle for HEAD.")?;

    // Build a temporary index containing all tracked + untracked non-ignored files so
    // `git diff --cached --binary HEAD` captures every uncommitted edit without touching `.git/index`.
    let git_dir = PathBuf::from(word(git(repo).args(["rev-parse", "--absolute-git-dir"]))?);
    let temp_index = into.join(format!("index-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::copy(git_dir.join("index"), &temp_index);
    let diff = (|| -> Result<Vec<u8>> {
        out(git(repo).env("GIT_INDEX_FILE", &temp_index).args(["add", "--all", "--", "."]))?;
        out(git(repo).env("GIT_INDEX_FILE", &temp_index).args(["diff", "--cached", "--binary", "HEAD"]))
    })();
    let _ = std::fs::remove_file(&temp_index);
    let diff = diff.context("Could not compute uncommitted diff.")?;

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

fn unpack_warm_worktree(home: &Path, repo: &Path, bundle: &Path) -> Result<PathBuf> {
    let wt = warm_worktree_path(home, repo);
    if let Some(worktrees) = wt.parent() {
        std::fs::create_dir_all(worktrees).with_context(|| format!("could not make {}", worktrees.display()))?;
    }

    let _ = out(git(repo).args(["worktree", "prune"]));

    if !is_repository(&wt) {
        if wt.exists() {
            std::fs::remove_dir_all(&wt).with_context(|| format!("could not clear {}", wt.display()))?;
        }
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
    if work.exists() {
        std::fs::remove_dir_all(&work).with_context(|| format!("could not clear {}", work.display()))?;
    }
    if let Some(parent) = work.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("could not make {}", parent.display()))?;
    }
    let mut clone = std::process::Command::new("git");
    clone
        .args(["clone", "--quiet"])
        .arg(bundle)
        .arg(&work)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null());
    out(&mut clone).context("Could not clone git bundle.")?;
    let head = head.trim();
    if !head.is_empty() {
        if !((head.len() == 40 || head.len() == 64) && head.bytes().all(|b| b.is_ascii_hexdigit())) {
            bail!("Invalid git commit hash: {head:?}");
        }
        out(git(&work).args(["checkout", "--detach", head])).context("Could not check out bundled HEAD commit.")?;
    }
    Ok(work)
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
        std::fs::write(dir.join("hello.txt"), "v1\n").unwrap();
        out(git(dir).args(["add", "."])).unwrap();
        out(git(dir).args(["commit", "-m", "initial"])).unwrap();
    }

    fn temp_dir(name: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "gannet-bundle-{name}-{}-{}",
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
}
