//! Host-managed partial repository clones under `<ICEBOW_HOME>/repos/`, repo-local
//! `git-credential` helper wiring, and safe disk/worktree inspection & cleanup.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{ForgeRemote, ManagedProjectStatus, PrepareFailure, PrepareFailureKind};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use super::{
    branch::{succeeds, trunk},
    forge::auth::normalize_host,
    git, out, word,
};

static TMP_CLONE_SEQ: AtomicU64 = AtomicU64::new(1);
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const CLONE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const MAX_STDERR_TAIL: usize = 16 * 1024;

/// Serializes concurrent clone/fetch operations targeting the same canonical repository key.
#[derive(Default)]
pub(crate) struct ManagedRepoLocks {
    inner: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl ManagedRepoLocks {
    pub(crate) fn lock_for(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut guard = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.entry(key.to_owned()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ManagedCloneError {
    Auth(String),
    Network(String),
    EmptyRepo(String),
    Cancelled,
    Other(String),
}

impl ManagedCloneError {
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Auth(m) | Self::Network(m) | Self::EmptyRepo(m) | Self::Other(m) => m,
            Self::Cancelled => "Stopped while fetching the repository.",
        }
    }

    pub(crate) fn to_prepare_failure(&self, remote: &ForgeRemote) -> PrepareFailure {
        let (kind, retryable) = match self {
            Self::Auth(_) => (PrepareFailureKind::Auth, true),
            Self::Network(_) => (PrepareFailureKind::Network, true),
            Self::EmptyRepo(_) => (PrepareFailureKind::EmptyRepo, false),
            Self::Cancelled => (PrepareFailureKind::Interrupted, true),
            Self::Other(_) => (PrepareFailureKind::Other, true),
        };
        PrepareFailure {
            message: self.message().to_owned(),
            kind,
            forge: Some(remote.kind),
            forge_host: Some(remote.host.clone()),
            retryable,
        }
    }
}

impl std::fmt::Display for ManagedCloneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ManagedCloneError {}

/// Canonical lowercase `<host>/<owner/repo>` identity key (`.git` suffix stripped).
pub(crate) fn canonical_key(remote: &ForgeRemote) -> String {
    let host = remote
        .host
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    let repo = remote.repo.trim().trim_matches('/').to_ascii_lowercase();
    let repo = repo.strip_suffix(".git").unwrap_or(&repo).trim_end_matches('/');
    format!("{host}/{repo}")
}

/// Short human-facing repository name (last path segment of `remote.repo`).
pub(crate) fn repo_display_name(remote: &ForgeRemote) -> String {
    let trimmed = remote.repo.trim().trim_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    trimmed.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(trimmed).to_owned()
}

fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_lowercase().as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

fn sanitize_segment(raw: &str, fallback: &str, max_len: usize) -> String {
    let cleaned: String =
        raw.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    let cleaned = cleaned.trim_matches('.').trim_matches('_');
    let mut base = if cleaned.is_empty() { fallback.to_owned() } else { cleaned.to_owned() };
    if is_windows_reserved(&base) {
        base = format!("r_{base}");
    }
    if base.len() > max_len {
        base.truncate(max_len);
    }
    base
}

/// Stable, collision-free, cross-platform directory path under `<ICEBOW_HOME>/repos/`.
pub(crate) fn managed_repo_dir(home: &Path, remote: &ForgeRemote) -> PathBuf {
    let key = canonical_key(remote);
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    let hash8 = format!("{:02x}{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2], digest[3]);
    let host_part = sanitize_segment(&remote.host.to_ascii_lowercase(), "host", 64);
    let leaf = sanitize_segment(&repo_display_name(remote).to_ascii_lowercase(), "repo", 40);
    home.join("repos").join(host_part).join(format!("{leaf}-{hash8}"))
}

/// Validates `remote` and builds its HTTPS clone URL.
pub(crate) fn clone_url(remote: &ForgeRemote) -> Result<String> {
    let host = normalize_host(&remote.host)?;
    let repo = remote.repo.trim().trim_matches('/');
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let valid_part = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '+'))
    };
    if !repo.contains('/') || !repo.split('/').all(valid_part) {
        bail!("Invalid repository path `{}`.", remote.repo);
    }
    Ok(format!("https://{host}/{repo}.git"))
}

/// Extracts `scheme://host[:port]` from an HTTP(S) clone URL for scoped git credential config.
pub(crate) fn credential_origin_for_url(url: &str) -> Option<String> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("https", rest)
    } else {
        let rest = url.strip_prefix("http://")?;
        ("http", rest)
    };
    let authority = rest.split('/').next()?.trim();
    if authority.is_empty() || authority.contains('@') || authority.chars().any(char::is_whitespace) {
        return None;
    }
    Some(format!("{scheme}://{authority}"))
}

/// POSIX single-quote escaping for git `!` shell credential helpers (Git runs `!` helpers through
/// `/bin/sh -c` on Unix and Git's `sh.exe` on Windows).
fn sh_quote(raw: &str) -> String {
    let escaped = raw.replace('\'', "'\\''");
    format!("'{escaped}'")
}

/// Formats a valid git `credential.helper` value with a mandatory leading `!` so git executes
/// `icebowd git-credential` directly instead of looking for `git credential-…`.
pub(crate) fn credential_helper_value(exe: &Path, home: &Path) -> String {
    let normalize = |path: &Path| -> String {
        let s = path.to_string_lossy().into_owned();
        #[cfg(windows)]
        let s = s.replace('\\', "/");
        s
    };
    format!("!{} git-credential --home {}", sh_quote(&normalize(exe)), sh_quote(&normalize(home)))
}

fn current_icebowd_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("icebowd"))
}

/// Persists repo-local credential helper and `icebow.managed = true` in `<repo_dir>/.git/config`.
/// Never writes tokens into remote URLs.
pub(crate) fn write_managed_config(repo_dir: &Path, origin: &str, exe: &Path, home: &Path) -> Result<()> {
    let key = format!("credential.{origin}.helper");
    let helper = credential_helper_value(exe, home);
    let _ = git(repo_dir).args(["config", "--local", "--unset-all", &key]).output();
    out(git(repo_dir).args(["config", "--local", "--add", &key, ""]))
        .with_context(|| format!("could not reset credential helper in {}", repo_dir.display()))?;
    out(git(repo_dir).args(["config", "--local", "--add", &key, &helper]))
        .with_context(|| format!("could not configure credential helper in {}", repo_dir.display()))?;
    out(git(repo_dir).args(["config", "--local", "icebow.managed", "true"]))
        .with_context(|| format!("could not mark managed repository {}", repo_dir.display()))?;
    Ok(())
}

/// Ensures `refs/remotes/origin/HEAD` points at a real remote branch, detaches `HEAD` at that
/// commit without checking out files, and deletes any local branch `HEAD` was pointing at so the
/// origin directory never holds a locked local default branch or dirty working tree.
pub(crate) fn detach_managed_head(repo_dir: &Path) -> Result<(), ManagedCloneError> {
    if !succeeds(git(repo_dir).args(["rev-parse", "--verify", "--quiet", "refs/remotes/origin/HEAD"])) {
        let _ = git(repo_dir).env("GIT_TERMINAL_PROMPT", "0").args(["remote", "set-head", "origin", "--auto"]).output();
    }
    if !succeeds(git(repo_dir).args(["rev-parse", "--verify", "--quiet", "refs/remotes/origin/HEAD"])) {
        let refs = out(git(repo_dir).args(["for-each-ref", "--format=%(refname)", "refs/remotes/origin"]))
            .map_err(|why| ManagedCloneError::Other(format!("Could not inspect remote branches: {why:#}")))?;
        let first_remote = String::from_utf8_lossy(&refs)
            .lines()
            .map(str::trim)
            .find(|r| !r.is_empty() && *r != "refs/remotes/origin/HEAD")
            .map(str::to_owned);
        let Some(first_remote) = first_remote else {
            return Err(ManagedCloneError::EmptyRepo(
                "This repository has no commits yet. Push an initial commit before opening it in Icebow.".into(),
            ));
        };
        out(git(repo_dir).args(["symbolic-ref", "refs/remotes/origin/HEAD", &first_remote]))
            .map_err(|why| ManagedCloneError::Other(format!("Could not record default branch: {why:#}")))?;
    }

    let origin_sha = word(git(repo_dir).args(["rev-parse", "--verify", "refs/remotes/origin/HEAD"]))
        .map_err(|why| ManagedCloneError::Other(format!("Could not resolve default branch commit: {why:#}")))?;
    let current_local = word(git(repo_dir).args(["symbolic-ref", "--quiet", "--short", "HEAD"])).ok();
    out(git(repo_dir).args(["update-ref", "--no-deref", "HEAD", &origin_sha]))
        .map_err(|why| ManagedCloneError::Other(format!("Could not detach HEAD on managed clone: {why:#}")))?;
    if let Some(branch) = current_local {
        let _ = git(repo_dir).args(["branch", "-D", "--", &branch]).output();
    }
    Ok(())
}

fn push_stderr_tail(buf: &mut String, chunk: &str) {
    buf.push_str(chunk);
    if buf.len() > MAX_STDERR_TAIL {
        let mut cut = buf.len() - MAX_STDERR_TAIL;
        while cut < buf.len() && !buf.is_char_boundary(cut) {
            cut += 1;
        }
        buf.drain(..cut);
    }
}

fn classify_git_error(remote: &ForgeRemote, raw_stderr: &str) -> ManagedCloneError {
    let lower = raw_stderr.to_ascii_lowercase();
    let tail = raw_stderr
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" ");
    let detail = if tail.is_empty() { "git command failed".to_owned() } else { tail };

    if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("could not read password")
        || lower.contains("terminal prompts disabled")
        || lower.contains("invalid username or token")
        || lower.contains("returned error: 401")
        || lower.contains("returned error: 403")
        || lower.contains("http 401")
        || lower.contains("http 403")
        || lower.contains("401 unauthorized")
        || lower.contains("403 forbidden")
        || lower.contains("permission denied")
        || lower.contains("access denied")
    {
        return ManagedCloneError::Auth(format!(
            "Could not authenticate with {} for {}: {detail}",
            remote.host, remote.repo
        ));
    }
    if lower.contains("could not resolve host")
        || lower.contains("failed to connect")
        || lower.contains("connection timed out")
        || lower.contains("timed out")
        || lower.contains("network is unreachable")
        || lower.contains("temporary failure in name resolution")
        || lower.contains("unable to access")
    {
        return ManagedCloneError::Network(format!(
            "Could not reach {} to fetch {}: {detail}",
            remote.host, remote.repo
        ));
    }
    if lower.contains("appears to have cloned an empty repository") {
        return ManagedCloneError::EmptyRepo(format!(
            "{} has no commits yet. Push an initial commit before opening it in Icebow.",
            remote.repo
        ));
    }
    ManagedCloneError::Other(format!("Could not fetch {} from {}: {detail}", remote.repo, remote.host))
}

/// Refreshes the repo-local credential helper path on an existing managed clone so moving or
/// upgrading the app bundle never leaves `.git/config` pointing at a stale `icebowd` binary.
pub(crate) fn refresh_managed_config(home: &Path, repo_dir: &Path, exe_override: Option<&Path>) -> Result<()> {
    if !super::branch::is_managed_origin(repo_dir) {
        return Ok(());
    }
    let Ok(url) = word(git(repo_dir).args(["config", "--local", "--get", "remote.origin.url"])) else {
        return Ok(());
    };
    let Some(origin) = credential_origin_for_url(&url) else {
        return Ok(());
    };
    let exe = exe_override.map(Path::to_path_buf).unwrap_or_else(current_icebowd_exe);
    write_managed_config(repo_dir, &origin, &exe, home)
}

enum ProcessOutcome {
    Exited(std::process::ExitStatus, String),
    WaitError(std::io::Error),
    TimedOut,
    Cancelled,
}

async fn kill_child_tree(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: `pid` is still unwaited (owned by `child`) and was spawned in its own process
        // group via `process_group(0)`, so signalling `-pid` terminates helper subprocesses too.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

async fn run_child_with_progress(
    mut child: tokio::process::Child,
    timeout: Duration,
    cancel: Option<tokio::sync::oneshot::Receiver<()>>,
    remote_label: String,
    host_label: String,
    on_progress: impl Fn(String) + Send + Sync + 'static,
) -> ProcessOutcome {
    let mut stderr_pipe = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        let mut collected = String::new();
        let Some(mut pipe) = stderr_pipe.take() else {
            return collected;
        };
        let mut buf = [0_u8; 1024];
        let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]);
                    push_stderr_tail(&mut collected, &text);
                    if last_emit.elapsed() >= PROGRESS_INTERVAL
                        && let Some(pct) = extract_progress_percent(&text)
                    {
                        last_emit = Instant::now();
                        on_progress(format!("Fetching {remote_label} from {host_label} ({pct}%)\u{2026}"));
                    }
                }
            }
        }
        collected
    });

    let cancel_fut = async move {
        if let Some(rx) = cancel {
            let _ = rx.await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::pin!(cancel_fut);
    let sleep = tokio::time::sleep(timeout);
    tokio::pin!(sleep);

    enum WaitKind {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let kind = tokio::select! {
        res = child.wait() => WaitKind::Exited(res),
        _ = &mut sleep => WaitKind::TimedOut,
        _ = &mut cancel_fut => WaitKind::Cancelled,
    };

    match kind {
        WaitKind::Exited(Ok(status)) => {
            let stderr = stderr_task.await.unwrap_or_default();
            ProcessOutcome::Exited(status, stderr)
        }
        WaitKind::Exited(Err(why)) => {
            kill_child_tree(&mut child).await;
            stderr_task.abort();
            ProcessOutcome::WaitError(why)
        }
        WaitKind::TimedOut => {
            // Kill the process group FIRST and abort the stderr reader so grandchildren holding
            // stderr open can never stall timeout recovery or hold the repo lock.
            kill_child_tree(&mut child).await;
            stderr_task.abort();
            ProcessOutcome::TimedOut
        }
        WaitKind::Cancelled => {
            kill_child_tree(&mut child).await;
            stderr_task.abort();
            ProcessOutcome::Cancelled
        }
    }
}

fn extract_progress_percent(chunk: &str) -> Option<u8> {
    for part in chunk.rsplit(['\r', '\n']) {
        let trimmed = part.trim();
        if let Some(pct_idx) = trimmed.find('%') {
            let prefix = trimmed[..pct_idx].trim_end();
            let digits: String = prefix.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
            let digits: String = digits.chars().rev().collect();
            if let Ok(pct) = digits.parse::<u8>() {
                return Some(pct.min(100));
            }
        }
    }
    None
}

/// Ensures `remote` is cloned as a managed partial `--no-checkout` repository under
/// `<ICEBOW_HOME>/repos/`, authenticating via `icebowd git-credential` from the very first clone.
pub(crate) async fn ensure_cloned(
    home: &Path,
    remote: &ForgeRemote,
    locks: &ManagedRepoLocks,
    exe_override: Option<&Path>,
    url_override: Option<&str>,
    cancel: Option<tokio::sync::oneshot::Receiver<()>>,
    on_progress: impl Fn(String) + Send + Sync + 'static,
) -> Result<PathBuf, ManagedCloneError> {
    let key = canonical_key(remote);
    let url = match url_override {
        Some(url) => url.to_owned(),
        None => clone_url(remote).map_err(|why| ManagedCloneError::Other(format!("{why:#}")))?,
    };
    let origin = credential_origin_for_url(&url);
    let exe = exe_override.map(Path::to_path_buf).unwrap_or_else(current_icebowd_exe);
    let target = managed_repo_dir(home, remote);

    let repo_lock = locks.lock_for(&key);
    let _guard = repo_lock.lock().await;

    if target.join(".git").is_dir() {
        on_progress(format!("Updating {} from {}\u{2026}", remote.repo, remote.host));
        if let Some(origin) = origin.as_deref() {
            write_managed_config(&target, origin, &exe, home)
                .map_err(|why| ManagedCloneError::Other(format!("{why:#}")))?;
        }
        let target_bg = target.clone();
        tokio::task::spawn_blocking(move || detach_managed_head(&target_bg))
            .await
            .map_err(|why| ManagedCloneError::Other(format!("{why}")))??;

        let mut fetch = tokio::process::Command::from(git(&target));
        fetch
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["fetch", "--quiet", "--prune", "origin"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        fetch.process_group(0);
        match fetch.spawn() {
            Ok(child) => match run_child_with_progress(
                child,
                FETCH_TIMEOUT,
                cancel,
                remote.repo.clone(),
                remote.host.clone(),
                |_| {},
            )
            .await
            {
                ProcessOutcome::Exited(status, _) if status.success() => {}
                ProcessOutcome::Exited(_, stderr) => {
                    if !succeeds(git(&target).args(["rev-parse", "--verify", "--quiet", "refs/remotes/origin/HEAD"])) {
                        return Err(classify_git_error(remote, &stderr));
                    }
                    crate::host_log!("managed repo fetch warning for {}: {}", remote.repo, stderr.trim());
                }
                ProcessOutcome::Cancelled => return Err(ManagedCloneError::Cancelled),
                ProcessOutcome::TimedOut => {
                    crate::host_log!("managed repo fetch timed out for {}", remote.repo);
                }
                ProcessOutcome::WaitError(why) => {
                    crate::host_log!("managed repo fetch wait warning for {}: {why}", remote.repo);
                }
            },
            Err(why) => {
                crate::host_log!("managed repo fetch spawn warning for {}: {why}", remote.repo);
            }
        }
        return Ok(target);
    }

    let tmp_root = home.join("repos").join(".tmp");
    std::fs::create_dir_all(&tmp_root)
        .map_err(|why| ManagedCloneError::Other(format!("Could not create {}: {why}", tmp_root.display())))?;
    let seq = TMP_CLONE_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging = tmp_root.join(format!("clone-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);

    on_progress(format!("Fetching {} from {}\u{2026}", remote.repo, remote.host));

    let mut cmd = tokio::process::Command::from(git(&tmp_root));
    cmd.env("GIT_TERMINAL_PROMPT", "0").arg("clone").arg("--filter=blob:none").arg("--no-checkout").arg("--progress");
    if let Some(origin) = origin.as_deref() {
        let cred_key = format!("credential.{origin}.helper");
        let helper = credential_helper_value(&exe, home);
        cmd.arg("-c").arg(format!("{cred_key}=")).arg("-c").arg(format!("{cred_key}={helper}"));
    }
    cmd.arg("--").arg(&url).arg(&staging).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let child = cmd.spawn().map_err(|why| ManagedCloneError::Other(format!("Could not start git clone: {why}")))?;
    match run_child_with_progress(child, CLONE_TIMEOUT, cancel, remote.repo.clone(), remote.host.clone(), on_progress)
        .await
    {
        ProcessOutcome::Exited(status, _) if status.success() => {}
        ProcessOutcome::Exited(_, stderr_text) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(classify_git_error(remote, &stderr_text));
        }
        ProcessOutcome::WaitError(why) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(ManagedCloneError::Other(format!("git clone failed: {why}")));
        }
        ProcessOutcome::TimedOut => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(ManagedCloneError::Network(format!(
                "Timed out fetching {} from {}.",
                remote.repo, remote.host
            )));
        }
        ProcessOutcome::Cancelled => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(ManagedCloneError::Cancelled);
        }
    }

    let staging_bg = staging.clone();
    let origin_bg = origin.clone();
    let exe_bg = exe.clone();
    let home_bg = home.to_path_buf();
    let normalized = tokio::task::spawn_blocking(move || -> Result<(), ManagedCloneError> {
        detach_managed_head(&staging_bg)?;
        if let Some(origin) = origin_bg.as_deref() {
            write_managed_config(&staging_bg, origin, &exe_bg, &home_bg)
                .map_err(|why| ManagedCloneError::Other(format!("{why:#}")))?;
        } else {
            out(git(&staging_bg).args(["config", "--local", "icebow.managed", "true"]))
                .map_err(|why| ManagedCloneError::Other(format!("{why:#}")))?;
        }
        Ok(())
    })
    .await
    .map_err(|why| ManagedCloneError::Other(format!("{why}")))?;

    if let Err(err) = normalized {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|why| ManagedCloneError::Other(format!("Could not create {}: {why}", parent.display())))?;
    }
    if target.join(".git").is_dir() {
        let _ = std::fs::remove_dir_all(&staging);
        return Ok(target);
    }
    if let Err(why) = std::fs::rename(&staging, &target) {
        let _ = std::fs::remove_dir_all(&staging);
        if target.join(".git").is_dir() {
            return Ok(target);
        }
        return Err(ManagedCloneError::Other(format!(
            "Could not finalize managed clone at {}: {why}",
            target.display()
        )));
    }
    Ok(target)
}

/// Parses linked worktree paths from `git worktree list --porcelain`, excluding `origin` itself.
pub(super) fn linked_worktrees(origin: &Path) -> Result<Vec<PathBuf>> {
    let raw = out(git(origin).args(["worktree", "list", "--porcelain"]))
        .with_context(|| format!("could not list worktrees in {}", origin.display()))?;
    let canon_origin = std::fs::canonicalize(origin).unwrap_or_else(|_| origin.to_path_buf());
    let mut result = Vec::new();
    for line in String::from_utf8_lossy(&raw).lines() {
        if let Some(path_str) = line.strip_prefix("worktree ") {
            let path = PathBuf::from(path_str.trim());
            let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if canon != canon_origin {
                result.push(path);
            }
        }
    }
    Ok(result)
}

fn dir_bytes(root: &Path) -> u64 {
    let mut total = 0_u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Inspects a managed repository for disk usage, linked worktrees, uncommitted/untracked edits,
/// stashes, and unpushed commits (across all local branches and worktree HEADs, excluding tags).
pub(crate) fn inspect_managed_repo(
    repo_dir: &Path,
    active_sessions: u32,
    archived_sessions: u32,
) -> Result<ManagedProjectStatus> {
    if !repo_dir.exists() {
        return Ok(ManagedProjectStatus { active_sessions, archived_sessions, ..ManagedProjectStatus::default() });
    }

    let worktrees = linked_worktrees(repo_dir)?;
    let mut bytes = dir_bytes(repo_dir);
    let mut dirty_worktrees = 0_u32;
    let mut unpushed_shas: HashSet<String> = HashSet::new();

    for wt in &worktrees {
        if wt.exists() {
            bytes = bytes.saturating_add(dir_bytes(wt));
            let status = out(git(wt).args(["status", "--porcelain", "--untracked-files=normal"]))
                .with_context(|| format!("could not inspect worktree status in {}", wt.display()))?;
            if !status.trim_ascii().is_empty() {
                dirty_worktrees = dirty_worktrees.saturating_add(1);
            }
            let revs = out(git(wt).args(["rev-list", "HEAD", "--not", "--remotes"]))
                .with_context(|| format!("could not inspect unpushed commits in {}", wt.display()))?;
            for sha in String::from_utf8_lossy(&revs).lines().map(str::trim).filter(|s| !s.is_empty()) {
                unpushed_shas.insert(sha.to_owned());
            }
        }
    }

    let branch_revs = out(git(repo_dir).args(["rev-list", "--branches", "--not", "--remotes"]))
        .with_context(|| format!("could not inspect local branch commits in {}", repo_dir.display()))?;
    for sha in String::from_utf8_lossy(&branch_revs).lines().map(str::trim).filter(|s| !s.is_empty()) {
        unpushed_shas.insert(sha.to_owned());
    }

    let mut unpushed_branches = Vec::new();
    let branches_raw = out(git(repo_dir).args(["for-each-ref", "--format=%(refname:short)", "refs/heads"]))
        .with_context(|| format!("could not list local branches in {}", repo_dir.display()))?;
    for branch in String::from_utf8_lossy(&branches_raw).lines().map(str::trim).filter(|s| !s.is_empty()) {
        let revs = out(git(repo_dir).args(["rev-list", "--max-count=1", branch, "--not", "--remotes"]))
            .with_context(|| format!("could not check unpushed branch {branch} in {}", repo_dir.display()))?;
        if !revs.trim_ascii().is_empty() {
            unpushed_branches.push(branch.to_owned());
        }
    }

    let stash_raw = out(git(repo_dir).args(["stash", "list"]))
        .with_context(|| format!("could not list stashes in {}", repo_dir.display()))?;
    let stashes = String::from_utf8_lossy(&stash_raw).lines().filter(|l| !l.trim().is_empty()).count() as u32;

    Ok(ManagedProjectStatus {
        bytes,
        active_sessions,
        archived_sessions,
        worktrees: worktrees.len() as u32,
        dirty_worktrees,
        unpushed_commits: unpushed_shas.len() as u32,
        stashes,
        unpushed_branches,
    })
}

/// Removes all linked worktrees of a managed repo and deletes the managed clone directory.
/// Callers must enforce `active_sessions == 0` and unsaved-work confirmation before invoking this.
pub(crate) fn remove_managed_repo(repo_dir: &Path) -> Result<()> {
    if !repo_dir.exists() {
        return Ok(());
    }
    for wt in linked_worktrees(repo_dir).unwrap_or_default() {
        let wt_str = wt.to_string_lossy().into_owned();
        let _ = git(repo_dir).args(["worktree", "remove", "--force", "--", &wt_str]).output();
        if wt.exists() {
            let _ = std::fs::remove_dir_all(&wt);
        }
        if let Some(parent) = wt.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
    std::fs::remove_dir_all(repo_dir)
        .with_context(|| format!("could not delete managed repository {}", repo_dir.display()))?;
    if let Some(host_dir) = repo_dir.parent() {
        let _ = std::fs::remove_dir(host_dir);
    }
    Ok(())
}

/// Checks whether a newly created worktree contains non-empty `worktree.setup` commands in
/// `icebow.json` or `paseo.json`, so sessions on managed repos can explain why setup hooks were
/// intentionally skipped in Phase 1.
pub(crate) fn worktree_has_skipped_setup_hooks(worktree_at: &Path) -> Option<&'static str> {
    #[derive(serde::Deserialize, Default)]
    struct Cfg {
        #[serde(default)]
        worktree: Wt,
    }
    #[derive(serde::Deserialize, Default)]
    struct Wt {
        #[serde(default)]
        setup: Vec<String>,
    }
    for filename in ["icebow.json", "paseo.json"] {
        let path = worktree_at.join(filename);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(parsed) = serde_json::from_str::<Cfg>(&text) else { continue };
        if parsed.worktree.setup.iter().any(|cmd| !cmd.trim().is_empty()) {
            return Some(filename);
        }
    }
    None
}

/// Default branch name recorded on a managed repo (`trunk` fallback helper).
pub(crate) fn managed_default_branch(repo_dir: &Path) -> Option<String> {
    trunk(repo_dir)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::io::Write;

    use super::*;
    use crate::files::{Worktree, branch, is_managed_origin};
    use icebow_proto::{Base, ForgeKind};

    fn temp_dir(name: &str) -> PathBuf {
        let seq = TMP_CLONE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("icebow-managed-{name}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_bare_upstream(root: &Path, default_branch: &str, with_icebow_hook: bool) -> PathBuf {
        let bare = root.join("upstream.git");
        let seed = root.join("seed");
        out(git(root).args(["init", "--bare", "--initial-branch", default_branch, bare.to_str().unwrap()])).unwrap();
        out(git(root).args(["init", "--initial-branch", default_branch, seed.to_str().unwrap()])).unwrap();
        out(git(&seed).args(["config", "user.name", "Test"])).unwrap();
        out(git(&seed).args(["config", "user.email", "test@example.com"])).unwrap();
        std::fs::write(seed.join("README.md"), "# Demo\n").unwrap();
        if with_icebow_hook {
            std::fs::write(seed.join("icebow.json"), r#"{"worktree":{"setup":["echo hi"]}}"#).unwrap();
        }
        out(git(&seed).args(["add", "."])).unwrap();
        out(git(&seed).args(["commit", "-m", "initial"])).unwrap();
        out(git(&seed).args(["remote", "add", "origin", bare.to_str().unwrap()])).unwrap();
        out(git(&seed).args(["push", "-u", "origin", default_branch])).unwrap();
        let _ = std::fs::remove_dir_all(&seed);
        bare
    }

    #[test]
    fn managed_repo_dir_handles_nested_groups_case_and_reserved_names() {
        let home = PathBuf::from("/tmp/icebow-home");
        let a = ForgeRemote { kind: ForgeKind::GitLab, host: "GitLab.com".into(), repo: "Org/SubGroup/App".into() };
        let b = ForgeRemote { kind: ForgeKind::GitLab, host: "gitlab.com".into(), repo: "org/subgroup/app.git".into() };
        assert_eq!(managed_repo_dir(&home, &a), managed_repo_dir(&home, &b));

        let reserved = ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "acme/CON".into() };
        let leaf = managed_repo_dir(&home, &reserved).file_name().unwrap().to_string_lossy().into_owned();
        assert!(leaf.starts_with("r_con-"), "Windows reserved name must be prefixed: {leaf}");
    }

    #[test]
    fn credential_helper_value_prefixes_bang_and_escapes_spaces_and_quotes() {
        let val = credential_helper_value(
            Path::new("/Applications/Icebow App/Contents/MacOS/icebowd"),
            Path::new("/Users/o'reilly/.icebow"),
        );
        assert!(val.starts_with('!'), "git credential helper must start with `!`: {val}");
        assert!(val.contains("'/Applications/Icebow App/Contents/MacOS/icebowd'"), "{val}");
        assert!(val.contains("'/Users/o'\\''reilly/.icebow'"), "{val}");
    }

    #[cfg(unix)]
    #[test]
    fn git_credential_fill_executes_written_repo_config_end_to_end() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("cred-fill");
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        out(git(&repo).args(["init"])).unwrap();

        // Write a tiny fake `icebowd` executable script with a space in its path to verify shell
        // quoting and the leading `!` prefix through real `git credential fill`.
        let bin_dir = dir.join("Icebow App");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let fake_exe = bin_dir.join("icebowd");
        std::fs::write(
            &fake_exe,
            "#!/bin/sh\nif [ \"$1\" = \"git-credential\" ] && [ \"$2\" = \"--home\" ] && [ \"$4\" = \"get\" ]; then\n  printf 'username=oauth2\\npassword=secret-token-42\\n\\n'\nfi\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fake_exe).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_exe, perms).unwrap();

        write_managed_config(&repo, "https://gitlab.example.test", &fake_exe, &dir).unwrap();
        assert!(is_managed_origin(&repo));

        let mut fill = git(&repo);
        fill.env("GIT_TERMINAL_PROMPT", "0")
            .args(["credential", "fill"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = fill.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(b"protocol=https\nhost=gitlab.example.test\n\n").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "git credential fill failed: {}", String::from_utf8_lossy(&output.stderr));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("username=oauth2"), "unexpected stdout: {stdout}");
        assert!(stdout.contains("password=secret-token-42"), "unexpected stdout: {stdout}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn managed_clone_detaches_head_handles_develop_trunk_and_allows_existing_branch_worktree() {
        let dir = temp_dir("develop-trunk");
        let home = dir.join("home");
        let bare = init_bare_upstream(&dir, "develop", true);
        let remote = ForgeRemote { kind: ForgeKind::GitLab, host: "gitlab.com".into(), repo: "acme/widget".into() };
        let locks = ManagedRepoLocks::default();
        let url = format!("file://{}", bare.display());
        let repo_dir = ensure_cloned(&home, &remote, &locks, None, Some(&url), None, |_| {}).await.unwrap();

        assert!(is_managed_origin(&repo_dir));
        assert!(branch::has_commits(&repo_dir));
        assert!(!branch::is_dirty(&repo_dir), "managed --no-checkout origin must not report dirty");
        assert_eq!(managed_default_branch(&repo_dir).as_deref(), Some("develop"));
        assert_eq!(branch::on_branch(&repo_dir), None, "HEAD must be detached after managed clone");

        // Creating a worktree on a new branch from trunk succeeds.
        let wt_new = Worktree::of(&home, "w1", "widget", repo_dir.clone());
        wt_new.make_from(Base::Trunk).unwrap();
        assert!(wt_new.at.join("README.md").is_file());
        assert_eq!(worktree_has_skipped_setup_hooks(&wt_new.at), Some("icebow.json"));

        // Checking out `develop` as an existing branch succeeds because origin did not keep `refs/heads/develop` locked.
        let wt_existing = Worktree::on(&home, "w2", "widget", repo_dir.clone(), "develop".into());
        wt_existing.make_from(Base::Trunk).unwrap();
        assert!(wt_existing.at.join("README.md").is_file());
        assert_eq!(branch::on_branch(&wt_existing.at).as_deref(), Some("develop"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn empty_remote_repository_is_rejected_cleanly() {
        let dir = temp_dir("empty-remote");
        let home = dir.join("home");
        let bare = dir.join("empty.git");
        out(git(&dir).args(["init", "--bare", bare.to_str().unwrap()])).unwrap();

        let remote = ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "acme/empty".into() };
        let locks = ManagedRepoLocks::default();
        let url = format!("file://{}", bare.display());
        let err = ensure_cloned(&home, &remote, &locks, None, Some(&url), None, |_| {}).await.unwrap_err();
        assert!(matches!(err, ManagedCloneError::EmptyRepo(_)), "expected EmptyRepo, got {err:?}");
        assert!(!managed_repo_dir(&home, &remote).exists(), "failed empty clone must leave no directory");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn inspect_managed_repo_detects_worktrees_dirty_files_stashes_and_detached_unpushed_commits() {
        let dir = temp_dir("inspect");
        let home = dir.join("home");
        let bare = init_bare_upstream(&dir, "main", false);
        let remote = ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "acme/app".into() };
        let locks = ManagedRepoLocks::default();
        let url = format!("file://{}", bare.display());
        let repo_dir = ensure_cloned(&home, &remote, &locks, None, Some(&url), None, |_| {}).await.unwrap();

        let clean = inspect_managed_repo(&repo_dir, 0, 0).unwrap();
        assert!(!clean.has_unsaved_work());
        assert!(clean.bytes > 0);

        // Create a worktree with an untracked file, an unpushed commit on a detached HEAD, and a stash.
        let wt = Worktree::of(&home, "w1", "app", repo_dir.clone());
        wt.make_from(Base::Trunk).unwrap();
        out(git(&wt.at).args(["config", "user.name", "Test"])).unwrap();
        out(git(&wt.at).args(["config", "user.email", "test@example.com"])).unwrap();
        std::fs::write(wt.at.join("stashed.txt"), "wip").unwrap();
        out(git(&wt.at).args(["add", "stashed.txt"])).unwrap();
        out(git(&wt.at).args(["stash", "push", "-m", "saved"])).unwrap();
        out(git(&wt.at).args(["checkout", "--detach", "HEAD"])).unwrap();
        std::fs::write(wt.at.join("detached.txt"), "unpushed detached commit").unwrap();
        out(git(&wt.at).args(["add", "detached.txt"])).unwrap();
        out(git(&wt.at).args(["commit", "-m", "detached work"])).unwrap();
        std::fs::write(wt.at.join("untracked.txt"), "dirty").unwrap();

        let status = inspect_managed_repo(&repo_dir, 0, 1).unwrap();
        assert!(status.has_unsaved_work());
        assert_eq!(status.worktrees, 1);
        assert_eq!(status.dirty_worktrees, 1);
        assert_eq!(status.unpushed_commits, 1);
        assert_eq!(status.stashes, 1);

        remove_managed_repo(&repo_dir).unwrap();
        assert!(!repo_dir.exists());
        assert!(!wt.at.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn authenticated_http_clone_fetch_and_push_work_end_to_end() {
        use base64::Engine;
        use std::os::unix::fs::PermissionsExt;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let dir = temp_dir("auth-http");
        let home = dir.join("home");
        let bare = init_bare_upstream(&dir, "main", false);
        // Enable http-backend receivepack so authenticated `git push` works over Smart HTTP.
        out(git(&bare).args(["config", "http.receivepack", "true"])).unwrap();

        // Locate git-http-backend; skip gracefully only if the platform lacks it.
        let exec_path = word(git(&dir).args(["--exec-path"])).unwrap();
        let http_backend = PathBuf::from(exec_path).join("git-http-backend");
        if !http_backend.is_file() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let expected_auth =
            format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("oauth2:test-secret-token"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let root_for_server = dir.clone();
        let backend_bin = http_backend.clone();
        let expected_auth_srv = expected_auth.clone();
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let root = root_for_server.clone();
                let backend = backend_bin.clone();
                let expected = expected_auth_srv.clone();
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut reader = BufReader::new(read_half);
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET").to_owned();
                    let target = parts.next().unwrap_or("/").to_owned();
                    let mut content_length: usize = 0;
                    let mut chunked = false;
                    let mut expect_continue = false;
                    let mut content_type = String::new();
                    let mut auth_header = String::new();
                    let mut git_protocol = String::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let trimmed = line.trim_end_matches(['\r', '\n']);
                        if trimmed.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = trimmed.split_once(':') {
                            let val = v.trim();
                            if k.eq_ignore_ascii_case("content-length") {
                                content_length = val.parse().unwrap_or(0);
                            } else if k.eq_ignore_ascii_case("transfer-encoding")
                                && val.to_ascii_lowercase().contains("chunked")
                            {
                                chunked = true;
                            } else if k.eq_ignore_ascii_case("expect")
                                && val.to_ascii_lowercase().contains("100-continue")
                            {
                                expect_continue = true;
                            } else if k.eq_ignore_ascii_case("content-type") {
                                content_type = val.to_owned();
                            } else if k.eq_ignore_ascii_case("authorization") {
                                auth_header = val.to_owned();
                            } else if k.eq_ignore_ascii_case("git-protocol") {
                                git_protocol = val.to_owned();
                            }
                        }
                    }
                    if auth_header != expected {
                        let _ = write_half
                            .write_all(
                                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"test\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                        let _ = write_half.shutdown().await;
                        return;
                    }
                    if expect_continue {
                        let _ = write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
                    }
                    let mut body = Vec::new();
                    if chunked {
                        loop {
                            let mut size_line = String::new();
                            if reader.read_line(&mut size_line).await.unwrap_or(0) == 0 {
                                break;
                            }
                            let size_hex = size_line.trim().split(';').next().unwrap_or("").trim();
                            let chunk_len = usize::from_str_radix(size_hex, 16).unwrap_or(0);
                            if chunk_len == 0 {
                                let mut trailer = String::new();
                                let _ = reader.read_line(&mut trailer).await;
                                break;
                            }
                            let start = body.len();
                            body.resize(start + chunk_len, 0);
                            if reader.read_exact(&mut body[start..]).await.is_err() {
                                break;
                            }
                            let mut crlf = [0_u8; 2];
                            let _ = reader.read_exact(&mut crlf).await;
                        }
                    } else if content_length > 0 {
                        body.resize(content_length, 0);
                        let _ = reader.read_exact(&mut body).await;
                    }
                    let (path_info, query_string) = target.split_once('?').unwrap_or((&target, ""));
                    let mut cgi = tokio::process::Command::new(&backend);
                    cgi.env("GIT_PROJECT_ROOT", &root)
                        .env("GIT_HTTP_EXPORT_ALL", "1")
                        .env("REQUEST_METHOD", &method)
                        .env("SERVER_PROTOCOL", "HTTP/1.1")
                        .env("PATH_INFO", path_info)
                        .env("QUERY_STRING", query_string)
                        .env("CONTENT_LENGTH", body.len().to_string())
                        .env("REMOTE_USER", "oauth2")
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null());
                    if !content_type.is_empty() {
                        cgi.env("CONTENT_TYPE", &content_type);
                    }
                    if !git_protocol.is_empty() {
                        cgi.env("HTTP_GIT_PROTOCOL", &git_protocol);
                    }
                    let Ok(mut child) = cgi.spawn() else { return };
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(&body).await;
                        let _ = stdin.shutdown().await;
                    }
                    let Ok(out) = child.wait_with_output().await else { return };
                    let raw = out.stdout;
                    let split = raw
                        .windows(4)
                        .position(|w| w == b"\r\n\r\n")
                        .map(|p| (p, 4))
                        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|p| (p, 2)));
                    let Some((hdr_end, sep_len)) = split else { return };
                    let hdrs = String::from_utf8_lossy(&raw[..hdr_end]);
                    let payload = &raw[hdr_end + sep_len..];
                    let mut status = "200 OK".to_owned();
                    let mut out_hdrs = String::new();
                    for line in hdrs.lines() {
                        if let Some(st) = line.strip_prefix("Status:") {
                            status = st.trim().to_owned();
                        } else if !line.trim().is_empty() {
                            out_hdrs.push_str(line.trim());
                            out_hdrs.push_str("\r\n");
                        }
                    }
                    let head = format!(
                        "HTTP/1.1 {status}\r\n{out_hdrs}Content-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = write_half.write_all(head.as_bytes()).await;
                    let _ = write_half.write_all(payload).await;
                    let _ = write_half.shutdown().await;
                });
            }
        });

        // Script mimicking `icebowd git-credential --home <home> get` returning our Basic auth token.
        let fake_exe = dir.join("icebowd-cred-helper");
        std::fs::write(
            &fake_exe,
            "#!/bin/sh\nif [ \"$1\" = \"git-credential\" ] && [ \"$4\" = \"get\" ]; then\n  printf 'username=oauth2\\npassword=test-secret-token\\n\\n'\nfi\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fake_exe).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_exe, perms).unwrap();

        let host_str = format!("127.0.0.1:{}", addr.port());
        let url = format!("http://{host_str}/upstream.git");
        let remote = ForgeRemote { kind: ForgeKind::GitLab, host: host_str, repo: "acme/upstream".into() };
        let locks = ManagedRepoLocks::default();

        // 1. Initial clone authenticates via `-c credential.<origin>.helper=!...`.
        let repo_dir = ensure_cloned(&home, &remote, &locks, Some(&fake_exe), Some(&url), None, |_| {}).await.unwrap();

        // 2. Subsequent `git fetch` authenticates via persisted repo-local `.git/config`.
        out(git(&repo_dir).env("GIT_TERMINAL_PROMPT", "0").args(["fetch", "origin"])).unwrap();

        // 3. Worktree commit + `git push` authenticates via the same repo-local helper.
        let wt = Worktree::of(&home, "w9", "upstream", repo_dir.clone());
        wt.make_from(Base::Trunk).unwrap();
        out(git(&wt.at).args(["config", "user.name", "Test"])).unwrap();
        out(git(&wt.at).args(["config", "user.email", "test@example.com"])).unwrap();
        std::fs::write(wt.at.join("pushed.txt"), "hello authenticated remote").unwrap();
        out(git(&wt.at).args(["add", "pushed.txt"])).unwrap();
        out(git(&wt.at).args(["commit", "-m", "push over auth http"])).unwrap();
        out(git(&wt.at).env("GIT_TERMINAL_PROMPT", "0").args(["push", "-u", "origin", "w9"])).unwrap();

        // Verify the pushed branch landed in the bare upstream repo.
        assert!(succeeds(git(&bare).args(["rev-parse", "--verify", "--quiet", "refs/heads/w9"])));

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_and_cancel_kill_stalled_child_without_hanging() {
        let mut stalled = tokio::process::Command::new("/bin/sh");
        stalled
            .args(["-c", "echo 'Receiving objects: 10%' >&2; sleep 30"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0);
        let child = stalled.spawn().unwrap();
        let started = Instant::now();
        let outcome = run_child_with_progress(
            child,
            Duration::from_millis(120),
            None,
            "acme/slow".into(),
            "github.com".into(),
            |_| {},
        )
        .await;
        assert!(matches!(outcome, ProcessOutcome::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(3), "timeout must kill child before awaiting stderr");

        let mut cancelled_cmd = tokio::process::Command::new("/bin/sh");
        cancelled_cmd
            .args(["-c", "echo 'Receiving objects: 20%' >&2; sleep 30"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0);
        let child2 = cancelled_cmd.spawn().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let _ = tx.send(());
        });
        let started2 = Instant::now();
        let outcome2 = run_child_with_progress(
            child2,
            Duration::from_secs(30),
            Some(rx),
            "acme/slow".into(),
            "github.com".into(),
            |_| {},
        )
        .await;
        assert!(matches!(outcome2, ProcessOutcome::Cancelled));
        assert!(started2.elapsed() < Duration::from_secs(3), "cancel must kill child promptly");
    }

    #[test]
    fn stderr_tail_keeps_trailing_fatal_and_ignores_progress_digits() {
        let mut buf = String::new();
        for i in 0..600 {
            push_stderr_tail(&mut buf, &format!("Receiving objects: 40% ({}/1000)\r", 401 + (i % 5)));
        }
        push_stderr_tail(&mut buf, "fatal: unable to access 'https://github.com/acme/web.git/': Failed to connect\n");
        assert!(buf.len() <= MAX_STDERR_TAIL);
        assert!(buf.contains("Failed to connect"));

        let remote = ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "acme/web".into() };
        let classified = classify_git_error(&remote, &buf);
        assert!(
            matches!(classified, ManagedCloneError::Network(_)),
            "progress '(401/1000)' must not misclassify as Auth: {classified:?}"
        );

        let auth = classify_git_error(
            &remote,
            "remote: Invalid username or token.\nfatal: The requested URL returned error: 403\n",
        );
        assert!(matches!(auth, ManagedCloneError::Auth(_)), "explicit HTTP 403 should classify as Auth: {auth:?}");
    }

    #[tokio::test]
    async fn fresh_clone_with_unreferenced_tag_reports_no_unsaved_work_and_refreshes_helper() {
        let dir = temp_dir("tag-and-refresh");
        let home = dir.join("home");
        let bare = init_bare_upstream(&dir, "main", false);
        // Create an orphan tagged commit in bare upstream that is not reachable from any branch.
        let orphan = dir.join("orphan");
        out(git(&dir).args(["clone", bare.to_str().unwrap(), orphan.to_str().unwrap()])).unwrap();
        out(git(&orphan).args(["config", "user.name", "Test"])).unwrap();
        out(git(&orphan).args(["config", "user.email", "test@example.com"])).unwrap();
        out(git(&orphan).args(["checkout", "--orphan", "temp-tag-branch"])).unwrap();
        std::fs::write(orphan.join("tag.txt"), "tagged release").unwrap();
        out(git(&orphan).args(["add", "tag.txt"])).unwrap();
        out(git(&orphan).args(["commit", "-m", "orphan tagged commit"])).unwrap();
        out(git(&orphan).args(["tag", "v0.1.0-orphan"])).unwrap();
        out(git(&orphan).args(["push", "origin", "refs/tags/v0.1.0-orphan"])).unwrap();

        let remote = ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "acme/tagged".into() };
        let url = format!("file://{}", bare.display());
        let locks = ManagedRepoLocks::default();
        let repo_dir = ensure_cloned(&home, &remote, &locks, None, Some(&url), None, |_| {}).await.unwrap();

        let status = inspect_managed_repo(&repo_dir, 0, 0).unwrap();
        assert_eq!(status.unpushed_commits, 0, "remote tags must not count as unsaved local work");
        assert!(!status.has_unsaved_work());

        // Switching remote.origin.url to https and calling refresh_managed_config updates helper path.
        out(git(&repo_dir).args(["remote", "set-url", "origin", "https://github.com/acme/tagged.git"])).unwrap();
        let new_exe = PathBuf::from("/Applications/Icebow.app/Contents/MacOS/icebowd");
        refresh_managed_config(&home, &repo_dir, Some(&new_exe)).unwrap();
        let configured =
            word(git(&repo_dir).args(["config", "--local", "--get", "credential.https://github.com.helper"])).unwrap();
        assert!(configured.contains("/Applications/Icebow.app/Contents/MacOS/icebowd"), "{configured}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
