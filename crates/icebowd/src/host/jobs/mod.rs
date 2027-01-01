//! Agentless command jobs run on this host for a paired computer: unpacks an optional git bundle
//! and diff, runs the command in its own process tree, captures output, and serves matched
//! artifacts through a per-job HTTP door.

mod preflight;
mod schedules;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{HandedFile, JobId, JobShell, JobState, JobStatus, JobSummary, JobSync};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{Notify, mpsc, watch},
    task::JoinHandle,
};

use super::shared::Shared;
use crate::{
    attached,
    files::bundle,
    machine::terminals::job::Tree,
    router::{self, Told},
};
pub(super) use schedules::Schedules;

const MAX_TAIL: usize = 64 * 1024;
const MAX_LOG_BYTES: usize = 16 * 1024 * 1024;
/// How often what a running command prints is told to whoever asks how it stands.
const LIVE_TAIL_EVERY: Duration = Duration::from_secs(1);
const DEFAULT_TIMEOUT_SECS: u64 = 1800;
const MAX_TIMEOUT_SECS: u64 = 14_400;
const MAX_WAIT_SECS: u64 = 600;
const MAX_ARTIFACTS: usize = 256;
const MAX_RETAINED_JOBS: usize = 64;
const MAX_COMMAND_PREVIEW_CHARS: usize = 120;

#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) struct StartRequest {
    pub command: String,
    pub folder: Option<String>,
    pub shell: JobShell,
    pub sync: JobSync,
    pub env: BTreeMap<String, String>,
    pub artifacts: Vec<String>,
    pub timeout_secs: u64,
}

struct JobEntry {
    seq: u64,
    command: String,
    folder: Option<String>,
    started_ms: u64,
    now: watch::Sender<JobStatus>,
    cancel: Notify,
}

fn command_preview(command: &str) -> String {
    let compact = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let head: String = chars.by_ref().take(MAX_COMMAND_PREVIEW_CHARS).collect();
    if chars.next().is_some() { format!("{head}\u{2026}") } else { head }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub(crate) struct Jobs {
    shared: Arc<Shared>,
    entries: Mutex<HashMap<JobId, Arc<JobEntry>>>,
    doors: Mutex<HashMap<JobId, router::Door>>,
    active_workdirs: Mutex<HashSet<PathBuf>>,
    made: AtomicU64,
}

struct WorkdirGuard {
    jobs: Arc<Jobs>,
    path: PathBuf,
}

impl Drop for WorkdirGuard {
    fn drop(&mut self) {
        self.jobs.active_workdirs.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.path);
    }
}

fn is_terminal(state: JobState) -> bool {
    matches!(state, JobState::Done | JobState::Failed | JobState::Stopped)
}

fn valid_job_id(id: &JobId) -> bool {
    id.0.strip_prefix('j')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

impl Jobs {
    pub(crate) fn new(shared: Arc<Shared>) -> Arc<Self> {
        clear_left_over(&shared.home().join("jobs"));
        Arc::new(Self {
            shared,
            entries: Mutex::new(HashMap::new()),
            doors: Mutex::new(HashMap::new()),
            active_workdirs: Mutex::new(HashSet::new()),
            made: AtomicU64::new(0),
        })
    }

    fn evict_old(&self) {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        if entries.len() <= MAX_RETAINED_JOBS {
            return;
        }
        let mut terminal: Vec<(u64, JobId)> = entries
            .iter()
            .filter(|(_, entry)| is_terminal(entry.now.borrow().state))
            .map(|(id, entry)| (entry.seq, id.clone()))
            .collect();
        terminal.sort_by_key(|(seq, _)| *seq);
        let to_drop = entries.len().saturating_sub(MAX_RETAINED_JOBS);
        let mut doors = self.doors.lock().unwrap_or_else(|p| p.into_inner());
        let mut evicted_dirs = Vec::new();
        for (_, id) in terminal.into_iter().take(to_drop) {
            entries.remove(&id);
            doors.remove(&id);
            evicted_dirs.push(self.job_dir(&id));
        }
        drop(doors);
        drop(entries);
        if !evicted_dirs.is_empty() {
            tokio::task::spawn_blocking(move || {
                for dir in evicted_dirs {
                    let _ = std::fs::remove_dir_all(dir);
                }
            });
        }
    }

    pub(crate) fn serves(&self, port: u16) -> bool {
        let doors = self.doors.lock().unwrap_or_else(|p| p.into_inner());
        doors.values().any(|door| door.port() == port)
    }

    pub(crate) fn running_summaries(&self) -> Vec<JobSummary> {
        let entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let mut active: Vec<(u64, JobSummary)> = entries
            .iter()
            .filter_map(|(id, entry)| {
                let state = entry.now.borrow().state;
                (state == JobState::Running).then(|| {
                    (
                        entry.seq,
                        JobSummary {
                            id: id.clone(),
                            state,
                            command: entry.command.clone(),
                            folder: entry.folder.clone(),
                            started_ms: entry.started_ms,
                        },
                    )
                })
            })
            .collect();
        active.sort_by_key(|(seq, _)| *seq);
        active.into_iter().map(|(_, summary)| summary).collect()
    }

    fn job_dir(&self, id: &JobId) -> PathBuf {
        self.shared.home().join("jobs").join(&id.0)
    }

    fn out_dir(&self, id: &JobId) -> PathBuf {
        self.job_dir(id).join("out")
    }

    pub(crate) async fn start(self: &Arc<Self>, req: StartRequest) -> Result<JobId> {
        let command = req.command.trim().to_owned();
        if command.is_empty() {
            bail!("There was no command to run.");
        }
        for pattern in &req.artifacts {
            validate_glob(pattern)?;
        }

        let seq = self.made.fetch_add(1, Ordering::Relaxed) + 1;
        let mut salt = [0_u8; 4];
        let _ = getrandom::fill(&mut salt);
        let id = JobId(format!("j{seq}-{:02x}{:02x}{:02x}{:02x}", salt[0], salt[1], salt[2], salt[3]));

        let home = self.shared.home().to_path_buf();
        let job_dir = self.job_dir(&id);
        let out_dir = self.out_dir(&id);
        std::fs::create_dir_all(&out_dir).with_context(|| format!("could not make {}", out_dir.display()))?;

        // Prepare working directory (blocking git unpack if requested).
        let folder = req.folder.as_deref().map(str::trim).filter(|f| !f.is_empty()).map(str::to_owned);
        let sync = req.sync;
        let id_str = id.0.clone();

        // Guard against two concurrent jobs clobbering the same warm worktree.
        let warm_guard = if matches!(sync, JobSync::GitBundle { .. })
            && let Some(ref dir) = folder
            && crate::files::is_repository(Path::new(dir.trim()))
        {
            let wt = bundle::warm_worktree_path(&home, Path::new(dir.trim()));
            let mut active = self.active_workdirs.lock().unwrap_or_else(|p| p.into_inner());
            if !active.insert(wt.clone()) {
                bail!(
                    "Another remote job is already running in the warm worktree for {dir}. Wait for it to finish, or \
                     omit `folder` to use an isolated clone."
                );
            }
            Some(WorkdirGuard { jobs: self.clone(), path: wt })
        } else {
            None
        };

        let summary_folder = folder.clone();
        // A repository may take minutes to check out, so its job is named first. A folder that is
        // not here is still said at once.
        let ready = matches!(sync, JobSync::None);
        let mut preparing =
            tokio::task::spawn_blocking(move || prepare_workdir(&home, &id_str, folder.as_deref(), &sync));
        let workdir = if ready { Some(prepared((&mut preparing).await)?) } else { None };

        let initial = JobStatus {
            id: id.clone(),
            state: JobState::Running,
            exit_code: None,
            tail: String::new(),
            cut: false,
            files: Vec::new(),
            error: None,
        };
        let entry = Arc::new(JobEntry {
            seq,
            command: command_preview(&command),
            folder: summary_folder,
            started_ms: now_ms(),
            now: watch::channel(initial).0,
            cancel: Notify::new(),
        });
        self.entries.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), entry.clone());
        self.evict_old();

        let timeout_secs = match req.timeout_secs {
            0 => DEFAULT_TIMEOUT_SECS,
            n => n.min(MAX_TIMEOUT_SECS),
        };

        let id_out = id.clone();
        tokio::spawn(async move {
            let _guard = warm_guard;
            let workdir = match workdir {
                Some(workdir) => workdir,
                None => match checked_out(&entry, preparing).await {
                    Some(workdir) => workdir,
                    None => return clear_own_work(&job_dir.join("work"), &job_dir),
                },
            };
            run_job(
                entry,
                id,
                workdir,
                job_dir,
                out_dir,
                command,
                req.shell,
                req.env,
                req.artifacts,
                Duration::from_secs(timeout_secs),
            )
            .await;
        });

        Ok(id_out)
    }

    pub(crate) async fn status(&self, id: &JobId, wait: u64) -> Result<JobStatus> {
        let entry = self
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .with_context(|| format!("There is no job {} on this host.", id.0))?;
        let wait = wait.min(MAX_WAIT_SECS);
        if wait > 0 {
            let mut rx = entry.now.subscribe();
            let done = rx.wait_for(|status| is_terminal(status.state));
            let _ = tokio::time::timeout(Duration::from_secs(wait), done).await;
        }
        Ok(entry.now.borrow().clone())
    }

    pub(crate) async fn stop(&self, id: &JobId) -> Result<JobStatus> {
        let entry = self
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .with_context(|| format!("There is no job {} on this host.", id.0))?;
        entry.cancel.notify_one();
        let mut rx = entry.now.subscribe();
        let done = rx.wait_for(|status| is_terminal(status.state));
        let _ = tokio::time::timeout(Duration::from_secs(5), done).await;
        Ok(entry.now.borrow().clone())
    }

    pub(crate) fn files(&self, id: &JobId) -> Vec<HandedFile> {
        if !valid_job_id(id) {
            return Vec::new();
        }
        list_out_files(&self.out_dir(id))
    }

    pub(crate) fn open_files(self: &Arc<Self>, id: &JobId) -> Result<(String, Vec<HandedFile>)> {
        if !valid_job_id(id) || !self.entries.lock().unwrap_or_else(|p| p.into_inner()).contains_key(id) {
            bail!("That job is no longer on this host.");
        }
        let files = self.files(id);
        if files.is_empty() {
            bail!("That job produced no files.");
        }
        let mut doors = self.doors.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(door) = doors.get(id) {
            return Ok((door.files(), files));
        }
        let out_dir = self.out_dir(id);
        let told = move |path: &str, asked: &HashMap<String, String>| {
            let name = asked.get("name").filter(|_| path == router::GET)?;
            if Path::new(name).file_name().is_none_or(|only| only != name.as_str()) {
                return None;
            }
            let file = out_dir.join(name);
            std::fs::symlink_metadata(&file).ok().filter(std::fs::Metadata::is_file)?;
            Some(Told::File(file))
        };
        let door = router::open("", Arc::new(told))?;
        let base = door.files();
        doors.insert(id.clone(), door);
        Ok((base, files))
    }
}

/// Clears the folders of jobs an earlier run of this host kept, and what it was packing for other
/// computers: nothing can ask for them any more. The warm worktrees beside them stay.
fn clear_left_over(jobs: &Path) {
    let _ = std::fs::remove_dir_all(jobs.join("stage"));
    let Ok(all) = std::fs::read_dir(jobs) else { return };
    let left: Vec<PathBuf> = all
        .flatten()
        .filter(|entry| valid_job_id(&JobId(entry.file_name().to_string_lossy().into_owned())))
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    if !left.is_empty() {
        std::thread::spawn(move || left.iter().for_each(|dir| drop(std::fs::remove_dir_all(dir))));
    }
}

fn prepared(done: Result<Result<PathBuf>, tokio::task::JoinError>) -> Result<PathBuf> {
    done.context("job setup task failed")?
}

/// The folder a job runs in once git has checked it out, or nothing when that failed or the job was
/// stopped meanwhile. Git is done with the folder either way.
async fn checked_out(entry: &JobEntry, mut preparing: JoinHandle<Result<PathBuf>>) -> Option<PathBuf> {
    let done = tokio::select! {
        biased;
        () = entry.cancel.notified() => {
            entry.now.send_modify(|s| s.state = JobState::Stopped);
            let _ = preparing.await;
            return None;
        }
        done = &mut preparing => done,
    };
    match prepared(done) {
        Ok(workdir) => Some(workdir),
        Err(why) => {
            entry.now.send_modify(|s| {
                s.state = JobState::Failed;
                s.error = Some(format!("{why:#}"));
            });
            None
        }
    }
}

fn prepare_workdir(home: &Path, job_id: &str, folder: Option<&str>, sync: &JobSync) -> Result<PathBuf> {
    match sync {
        JobSync::None => match folder {
            Some(dir) => {
                let path = PathBuf::from(dir.trim());
                if !path.is_dir() {
                    bail!("{} is not a folder on this computer.", path.display());
                }
                Ok(path)
            }
            None => {
                let work = home.join("jobs").join(job_id).join("work");
                std::fs::create_dir_all(&work).with_context(|| format!("could not make {}", work.display()))?;
                Ok(work)
            }
        },
        JobSync::GitBundle { bundle_id, bundle_name, patch_id, patch_name, head } => {
            let bundle_path = attached::kept_file(home, bundle_id, bundle_name)
                .with_context(|| format!("Uploaded git bundle {bundle_id}/{bundle_name} was not found."))?;
            let patch_path = match (patch_id, patch_name) {
                (Some(id), Some(name)) => Some(
                    attached::kept_file(home, id, name)
                        .with_context(|| format!("Uploaded diff patch {id}/{name} was not found."))?,
                ),
                _ => None,
            };
            let target_folder = folder.map(Path::new);
            let result = bundle::unpack(home, job_id, target_folder, &bundle_path, patch_path.as_deref(), head);
            // Best-effort cleanup of uploaded temporary bundle/patch files and their now-empty folders.
            let _ = std::fs::remove_file(&bundle_path);
            if let Some(parent) = bundle_path.parent() {
                let _ = std::fs::remove_dir(parent);
            }
            if let Some(p) = &patch_path {
                let _ = std::fs::remove_file(p);
                if let Some(parent) = p.parent() {
                    let _ = std::fs::remove_dir(parent);
                }
            }
            result
        }
    }
}

#[cfg(any(windows, test))]
fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else { return false };
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parses optional leading `NAME=value` assignments and returns `(start, end, unquoted)` for the
/// first executable token in `command`.
#[cfg(any(windows, test))]
fn first_command_token(command: &str) -> Option<(usize, usize, String)> {
    let bytes = command.as_bytes();
    let mut i = 0;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let start = i;
        let mut unquoted = String::new();
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                    i += 1;
                } else if q == b'"' && b == b'\\' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'"' | b'\\') {
                    unquoted.push(bytes[i + 1] as char);
                    i += 2;
                } else {
                    let ch = command[i..].chars().next()?;
                    unquoted.push(ch);
                    i += ch.len_utf8();
                }
            } else if b == b'\'' || b == b'"' {
                quote = Some(b);
                i += 1;
            } else if b.is_ascii_whitespace() {
                break;
            } else {
                let ch = command[i..].chars().next()?;
                unquoted.push(ch);
                i += ch.len_utf8();
            }
        }
        let end = i;
        if is_env_assignment(&unquoted) && !command[start..end].starts_with(['\'', '"']) {
            continue;
        }
        return Some((start, end, unquoted));
    }
}

#[cfg(any(windows, test))]
fn has_posix_script_extension(token: &str) -> bool {
    let file_name = token.rsplit(['/', '\\']).next().unwrap_or(token);
    let lower = file_name.to_ascii_lowercase();
    for ext in [".sh", ".bash", ".zsh", ".ksh"] {
        if let Some(stem) = lower.strip_suffix(ext) {
            return !stem.is_empty();
        }
    }
    false
}

#[cfg(any(windows, test))]
fn has_shebang(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut magic = [0_u8; 2];
    std::io::Read::read_exact(&mut f, &mut magic).is_ok() && &magic == b"#!"
}

#[cfg(any(windows, test))]
fn has_windows_executable_sibling(path: &Path) -> bool {
    let base = path.as_os_str();
    for ext in [".exe", ".com", ".bat", ".cmd", ".ps1"] {
        let mut candidate = base.to_os_string();
        candidate.push(ext);
        if Path::new(&candidate).is_file() {
            return true;
        }
    }
    false
}

/// Detects commands whose leading executable is a POSIX shell script (`.sh`/`.bash`/`.zsh`/`.ksh`,
/// or a `#!` extensionless script with no Windows executable sibling). On Windows, passing such a
/// command directly to `powershell -Command` causes PowerShell to invoke `ShellExecute` on the
/// script's file association, detaching it with empty output and exit code 0.
#[cfg(any(windows, test))]
fn extract_posix_script_command(command: &str, workdir: Option<&Path>) -> Option<(String, String)> {
    let (start, end, token) = first_command_token(command)?;
    let is_posix = if has_posix_script_extension(&token) {
        true
    } else if let Some(dir) = workdir
        && (token.contains('/') || token.contains('\\'))
    {
        let file_name = token.rsplit(['/', '\\']).next().unwrap_or(&token);
        let no_ext = !file_name.trim_start_matches('.').contains('.');
        let candidate = dir.join(&token);
        no_ext && candidate.is_file() && has_shebang(&candidate) && !has_windows_executable_sibling(&candidate)
    } else {
        false
    };
    if !is_posix {
        return None;
    }

    let raw_token = &command[start..end];
    let mut rewritten = raw_token.replace('\\', "/");
    let unquoted_norm = token.replace('\\', "/");
    if !unquoted_norm.contains('/') && workdir.is_some_and(|dir| dir.join(&token).is_file()) {
        if let Some(first) = rewritten.chars().next()
            && matches!(first, '\'' | '"')
        {
            rewritten.insert_str(1, "./");
        } else {
            rewritten.insert_str(0, "./");
        }
    }
    let mut posix_command = String::with_capacity(command.len() + 2);
    posix_command.push_str(&command[..start]);
    posix_command.push_str(&rewritten);
    posix_command.push_str(&command[end..]);
    Some((token, posix_command))
}

#[cfg(any(windows, test))]
fn is_wsl_bash_stub(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    lower.contains("\\windows\\system32\\")
        || lower.contains("\\windows\\sysnative\\")
        || lower.contains("\\microsoft\\windowsapps\\")
}

#[cfg(windows)]
fn find_windows_posix_shell() -> Option<PathBuf> {
    let mut candidates = Vec::<PathBuf>::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for exe in ["bash.exe", "sh.exe"] {
                let candidate = dir.join(exe);
                if candidate.is_file() && !is_wsl_bash_stub(&candidate) {
                    candidates.push(candidate);
                }
            }
            let git_exe = dir.join("git.exe");
            if git_exe.is_file()
                && let Some(root) = dir.parent()
            {
                for rel in [r"bin\bash.exe", r"usr\bin\bash.exe", r"bin\sh.exe", r"usr\bin\sh.exe"] {
                    let candidate = root.join(rel);
                    if candidate.is_file() {
                        candidates.push(candidate);
                    }
                }
            }
        }
    }
    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(env_key) {
            let git_root = PathBuf::from(base).join("Git");
            for rel in [r"bin\bash.exe", r"usr\bin\bash.exe", r"bin\sh.exe", r"usr\bin\sh.exe"] {
                let candidate = git_root.join(rel);
                if candidate.is_file() {
                    candidates.push(candidate);
                }
            }
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let git_root = PathBuf::from(local).join("Programs").join("Git");
        for rel in [r"bin\bash.exe", r"usr\bin\bash.exe", r"bin\sh.exe", r"usr\bin\sh.exe"] {
            let candidate = git_root.join(rel);
            if candidate.is_file() {
                candidates.push(candidate);
            }
        }
    }
    candidates
        .iter()
        .find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bash.exe")))
        .or_else(|| candidates.first())
        .cloned()
}

fn shell_command(shell: JobShell, command: &str, workdir: Option<&Path>) -> Result<Command> {
    let mut cmd = match shell {
        JobShell::Default => {
            #[cfg(windows)]
            {
                if let Some((script, posix_command)) = extract_posix_script_command(command, workdir) {
                    let Some(posix_shell) = find_windows_posix_shell() else {
                        bail!(
                            "Cannot run shell script `{script}` on Windows because no bash/sh interpreter (such as Git Bash) was found. Install Git for Windows or configure a PowerShell/batch command."
                        );
                    };
                    let mut c = Command::new(posix_shell);
                    c.args(["-c", &posix_command]);
                    c
                } else {
                    let mut c = Command::new("powershell");
                    c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                    c
                }
            }
            #[cfg(not(windows))]
            {
                let _ = workdir;
                let mut c = Command::new("sh");
                c.args(["-c", command]);
                c
            }
        }
        JobShell::Powershell => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        }
        JobShell::Cmd => {
            let mut c = Command::new("cmd");
            // `cmd` reads its line as written: quotes escaped the usual way would reach the command
            // as part of its words. `/S` strips the outer pair alone.
            #[cfg(windows)]
            c.raw_arg(format!("/D /S /C \"{command}\""));
            #[cfg(not(windows))]
            c.args(["/C", command]);
            c
        }
        JobShell::Sh => {
            #[cfg(windows)]
            let sh_bin = find_windows_posix_shell().unwrap_or_else(|| PathBuf::from("sh"));
            #[cfg(not(windows))]
            let sh_bin = PathBuf::from("sh");
            let mut c = Command::new(sh_bin);
            c.args(["-c", command]);
            c
        }
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    Ok(cmd)
}

fn safe_job_env_key(key: &str) -> bool {
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return false;
    }
    let upper = key.to_ascii_uppercase();
    if upper.starts_with("LD_") || upper.starts_with("DYLD_") || upper.starts_with("ICEBOW_") {
        return false;
    }
    !matches!(
        upper.as_str(),
        "BASH_ENV"
            | "ENV"
            | "ZDOTDIR"
            | "GIT_SSH_COMMAND"
            | "GIT_EXEC_PATH"
            | "NODE_OPTIONS"
            | "PYTHONSTARTUP"
            | "PYTHONPATH"
            | "RUBYOPT"
            | "PERL5OPT"
            | "IFS"
            | "CDPATH"
            | "PROMPT_COMMAND"
    )
}

#[cfg(unix)]
async fn terminate_tree(pid: Option<u32>, _tree: &Option<Tree>) {
    let Some(pid) = pid.and_then(|p| i32::try_from(p).ok()).filter(|&p| p > 1) else { return };
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    const SIGKILL: i32 = 9;
    if unsafe { kill(-pid, 0) } != 0 {
        return;
    }
    unsafe {
        let _ = kill(-pid, SIGTERM);
    }
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if unsafe { kill(-pid, 0) } != 0 {
            return;
        }
    }
    unsafe {
        let _ = kill(-pid, SIGKILL);
    }
}

#[cfg(windows)]
async fn terminate_tree(_pid: Option<u32>, tree: &Option<Tree>) {
    if let Some(tree) = tree {
        tree.end();
    }
}

#[cfg(not(any(unix, windows)))]
async fn terminate_tree(_pid: Option<u32>, _tree: &Option<Tree>) {}

#[allow(clippy::too_many_arguments)]
async fn run_job(
    entry: Arc<JobEntry>,
    id: JobId,
    workdir: PathBuf,
    job_dir: PathBuf,
    out_dir: PathBuf,
    command: String,
    shell: JobShell,
    env: BTreeMap<String, String>,
    artifacts: Vec<String>,
    timeout: Duration,
) {
    let mut cmd = match shell_command(shell, &command, Some(&workdir)) {
        Ok(cmd) => cmd,
        Err(why) => {
            entry.now.send_modify(|s| {
                s.state = JobState::Failed;
                s.error = Some(format!("{why:#}"));
            });
            clear_own_work(&workdir, &job_dir);
            return;
        }
    };
    cmd.current_dir(&workdir);
    for (k, v) in env {
        if safe_job_env_key(&k) {
            cmd.env(k, v);
        }
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(why) => {
            entry.now.send_modify(|s| {
                s.state = JobState::Failed;
                s.error = Some(format!("Could not start command: {why}"));
            });
            clear_own_work(&workdir, &job_dir);
            return;
        }
    };

    let pid = child.id();
    let tree = Tree::of(pid);

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    let mut readers = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let tx = tx.clone();
        readers.push(tokio::spawn(async move {
            let mut buf = [0_u8; 8192];
            while let Ok(n) = stdout.read(&mut buf).await {
                if n == 0 || tx.send(buf[..n].to_vec()).await.is_err() {
                    break;
                }
            }
        }));
    }
    if let Some(mut stderr) = child.stderr.take() {
        let tx = tx.clone();
        readers.push(tokio::spawn(async move {
            let mut buf = [0_u8; 8192];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 || tx.send(buf[..n].to_vec()).await.is_err() {
                    break;
                }
            }
        }));
    }
    drop(tx);

    let log_path = job_dir.join("output.log");
    let mut log_handle = tokio::spawn({
        let (log_path, entry) = (log_path.clone(), entry.clone());
        async move {
            let mut file = tokio::fs::File::create(&log_path).await.ok();
            let mut written: usize = 0;
            let mut tail = Vec::<u8>::new();
            let mut cut = false;
            let mut untold = false;
            let mut tells = tokio::time::interval(LIVE_TAIL_EVERY);
            tells.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                let chunk = tokio::select! {
                    chunk = rx.recv() => chunk,
                    _ = tells.tick(), if untold => {
                        untold = false;
                        entry.now.send_modify(|s| {
                            s.tail = String::from_utf8_lossy(&tail).into_owned();
                            s.cut = cut;
                        });
                        continue;
                    }
                };
                let Some(chunk) = chunk else { break };
                if let Some(f) = file.as_mut()
                    && written < MAX_LOG_BYTES
                {
                    let room = (MAX_LOG_BYTES - written).min(chunk.len());
                    let _ = f.write_all(&chunk[..room]).await;
                    written += room;
                }
                append_tail(&mut tail, &chunk, &mut cut);
                untold = true;
            }
            if let Some(mut f) = file {
                let _ = f.flush().await;
            }
            (String::from_utf8_lossy(&tail).into_owned(), cut)
        }
    });

    enum Outcome {
        Exited(std::io::Result<std::process::ExitStatus>),
        Stopped,
        TimedOut,
    }

    let outcome = tokio::select! {
        status = child.wait() => {
            // `child.wait()` has already reaped `pid`; only close handle-backed job objects (Windows)
            // rather than signalling `-pid` on Unix after PID `pid` is eligible for OS reuse.
            #[cfg(windows)]
            if let Some(tree) = &tree {
                tree.end();
            }
            #[cfg(not(windows))]
            let _ = &tree;
            Outcome::Exited(status)
        }
        () = entry.cancel.notified() => {
            terminate_tree(pid, &tree).await;
            let _ = child.kill().await;
            let _ = child.wait().await;
            Outcome::Stopped
        }
        () = tokio::time::sleep(timeout) => {
            terminate_tree(pid, &tree).await;
            let _ = child.kill().await;
            let _ = child.wait().await;
            Outcome::TimedOut
        }
    };

    for mut reader in readers {
        if tokio::time::timeout(Duration::from_secs(2), &mut reader).await.is_err() {
            reader.abort();
        }
    }
    let (tail, cut) = match tokio::time::timeout(Duration::from_secs(2), &mut log_handle).await {
        Ok(Ok(pair)) => pair,
        _ => {
            log_handle.abort();
            let told = entry.now.borrow();
            (told.tail.clone(), told.cut)
        }
    };

    // Collect matched artifacts (and output.log only when tail output was truncated) into out_dir.
    let files = tokio::task::spawn_blocking({
        let workdir = workdir.clone();
        let out_dir = out_dir.clone();
        let log_path = log_path.clone();
        move || collect_artifacts(&workdir, &out_dir, &artifacts, &log_path, cut)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default();

    entry.now.send_modify(|s| {
        s.id = id;
        s.tail = tail;
        s.cut = cut;
        s.files = files;
        match outcome {
            Outcome::Exited(Ok(status)) => {
                s.exit_code = status.code();
                s.state = if status.success() { JobState::Done } else { JobState::Failed };
                if !status.success() {
                    s.error = Some(match status.code() {
                        Some(code) => format!("Command exited with status {code}."),
                        None => "Command was terminated by a signal.".to_owned(),
                    });
                }
            }
            Outcome::Exited(Err(why)) => {
                s.state = JobState::Failed;
                s.error = Some(format!("Could not wait for command: {why}"));
            }
            Outcome::Stopped => {
                s.state = JobState::Stopped;
                s.error = Some("Job was stopped.".to_owned());
            }
            Outcome::TimedOut => {
                s.state = JobState::Failed;
                s.error = Some(format!("Job timed out after {} seconds.", timeout.as_secs()));
            }
        }
    });
    clear_own_work(&workdir, &job_dir);
}

/// Clears the empty folder made for a job that named none, once what it built is collected. A
/// folder the person chose, or a warm worktree, is never this one.
fn clear_own_work(workdir: &Path, job_dir: &Path) {
    if workdir == job_dir.join("work") {
        let work = workdir.to_path_buf();
        tokio::task::spawn_blocking(move || drop(std::fs::remove_dir_all(work)));
    }
}

fn append_tail(buf: &mut Vec<u8>, chunk: &[u8], cut: &mut bool) {
    buf.extend_from_slice(chunk);
    if buf.len() > MAX_TAIL {
        let drop_n = buf.len() - MAX_TAIL;
        // Advance to a UTF-8 char boundary so we don't split multi-byte characters.
        let mut start = drop_n;
        while start < buf.len() && (buf[start] & 0b1100_0000) == 0b1000_0000 {
            start += 1;
        }
        buf.drain(..start);
        *cut = true;
    }
}

fn normalize_glob(raw: &str) -> String {
    raw.trim().replace('\\', "/")
}

fn validate_glob(raw: &str) -> Result<()> {
    let norm = normalize_glob(raw);
    if norm.is_empty() {
        bail!("An artifact pattern cannot be empty.");
    }
    if norm.starts_with('/') || norm.as_bytes().get(1) == Some(&b':') {
        bail!("Artifact pattern `{raw}` must be relative to the working folder.");
    }
    for part in norm.split('/') {
        if part == ".." {
            bail!("Artifact pattern `{raw}` cannot escape the working folder.");
        }
    }
    Ok(())
}

/// Matches a normalized relative path (`a/b/c.dmg`) against a normalized glob (`build/**/*.dmg`).
fn glob_matches(pattern: &str, path: &str) -> bool {
    let mut pat = Vec::new();
    for part in pattern.split('/').filter(|s| !s.is_empty()) {
        if part == "**" && pat.last() == Some(&"**") {
            continue;
        }
        pat.push(part);
    }
    let seg: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match_segments(&pat, &seg)
}

fn match_segments(pat: &[&str], seg: &[&str]) -> bool {
    let mut dp = vec![false; seg.len() + 1];
    dp[0] = true;
    for &p in pat {
        if p == "**" {
            for j in 1..=seg.len() {
                if dp[j - 1] {
                    dp[j] = true;
                }
            }
        } else {
            let mut next = vec![false; seg.len() + 1];
            for (j, &s) in seg.iter().enumerate() {
                if dp[j] && wildcard_match(p.as_bytes(), s.as_bytes()) {
                    next[j + 1] = true;
                }
            }
            dp = next;
        }
    }
    dp[seg.len()]
}

fn wildcard_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut star_text) = (None, 0);
    while ti < text.len() {
        if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == b'*' {
            star = Some(pi);
            pi += 1;
            star_text = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            star_text += 1;
            ti = star_text;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

fn collect_artifacts(
    workdir: &Path,
    out_dir: &Path,
    patterns: &[String],
    log_path: &Path,
    include_log: bool,
) -> Result<Vec<HandedFile>> {
    std::fs::create_dir_all(out_dir)?;
    let normalized: Vec<String> = patterns.iter().map(|p| normalize_glob(p)).collect();
    let mut used = HashSet::new();
    if !normalized.is_empty() {
        let canonical_root = workdir.canonicalize().unwrap_or_else(|_| workdir.to_path_buf());
        let mut matched = Vec::new();
        walk_files(workdir, workdir, &normalized, &canonical_root, &mut matched);
        matched.sort();
        matched.dedup();
        for src in matched.into_iter().take(MAX_ARTIFACTS) {
            let Some(raw_name) = src.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let dest_name = unique_name(&raw_name, &mut used);
            let _ = std::fs::copy(&src, out_dir.join(dest_name));
        }
    }
    if include_log && std::fs::metadata(log_path).is_ok_and(|m| m.is_file() && m.len() > 0) {
        let log_name = unique_name("output.log", &mut used);
        let _ = std::fs::copy(log_path, out_dir.join(log_name));
    }
    Ok(list_out_files(out_dir))
}

fn unique_name(name: &str, used: &mut HashSet<String>) -> String {
    if used.insert(name.to_owned()) {
        return name.to_owned();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    for n in 2.. {
        let candidate = format!("{stem} ({n}){ext}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

fn walk_files(root: &Path, dir: &Path, patterns: &[String], canonical_root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if out.len() >= MAX_ARTIFACTS {
            return;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            if entry.file_name() == ".git" {
                continue;
            }
            walk_files(root, &path, patterns, canonical_root, out);
        } else if ft.is_file() {
            let Ok(rel) = path.strip_prefix(root) else { continue };
            let rel_str = rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            if patterns.iter().any(|pat| glob_matches(pat, &rel_str))
                && let Ok(canon) = path.canonicalize()
                && canon.starts_with(canonical_root)
            {
                out.push(canon);
            }
        }
    }
}

fn list_out_files(out_dir: &Path) -> Vec<HandedFile> {
    let Ok(entries) = std::fs::read_dir(out_dir) else { return Vec::new() };
    let mut files: Vec<HandedFile> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = std::fs::symlink_metadata(entry.path()).ok().filter(std::fs::Metadata::is_file)?;
            Some(HandedFile {
                name: entry.file_name().to_string_lossy().into_owned(),
                bytes: meta.len(),
                at: String::new(),
                place: String::new(),
            })
        })
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matching_handles_wildcards_double_star_and_rejects_traversal() {
        assert!(glob_matches("build/*.dmg", "build/Icebow-1.0.dmg"));
        assert!(!glob_matches("build/*.dmg", "build/sub/Icebow-1.0.dmg"));
        assert!(glob_matches("build/**/*.dmg", "build/Icebow-1.0.dmg"));
        assert!(glob_matches("build/**/*.dmg", "build/a/b/Icebow-1.0.dmg"));
        assert!(glob_matches("*.txt", "notes.txt"));
        assert!(glob_matches("a?c.bin", "abc.bin"));
        assert!(!glob_matches(
            "a/**/b/**/c/**/d/**/e/**/f/**/g/*.dmg",
            "a/b/x/b/x/c/x/d/x/e/x/f/x/b/c/d/e/f/x/b/c/d/e/f/nope.txt"
        ));

        assert!(validate_glob("build/*.dmg").is_ok());
        assert!(validate_glob("../secret").is_err());
        assert!(validate_glob("/etc/passwd").is_err());
        assert!(validate_glob("C:\\Windows\\System32").is_err());
        assert!(validate_glob("").is_err());
    }

    #[tokio::test]
    async fn a_running_job_tells_what_it_printed_so_far() {
        let dir = std::env::temp_dir().join(format!("icebow-jobs-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let jobs = Jobs::new(Shared::open(&dir).unwrap());
        let command = if cfg!(windows) {
            "Write-Output 'phase one'; Start-Sleep -Seconds 60"
        } else {
            "echo 'phase one'; sleep 60"
        };
        let id = jobs
            .start(StartRequest {
                command: command.into(),
                folder: None,
                shell: JobShell::Default,
                sync: JobSync::None,
                env: BTreeMap::new(),
                artifacts: Vec::new(),
                timeout_secs: 60,
            })
            .await
            .unwrap();
        let mut now = jobs.entries.lock().unwrap().get(&id).unwrap().now.subscribe();
        let told = tokio::time::timeout(Duration::from_secs(30), now.wait_for(|s| s.tail.contains("phase one")))
            .await
            .expect("the output shows while the command runs")
            .unwrap()
            .state;
        assert_eq!(told, JobState::Running);
        let stopped = jobs.stop(&id).await.unwrap();
        assert_eq!(stopped.state, JobState::Stopped);
        assert!(stopped.tail.contains("phase one"), "tail: {:?}", stopped.tail);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_job_captures_output_collects_artifacts_and_serves_door() {
        let dir = std::env::temp_dir().join(format!("icebow-jobs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Shared::open(&dir).unwrap();
        let jobs = Jobs::new(shared);

        let cmd = if cfg!(windows) {
            "New-Item -ItemType Directory -Force build | Out-Null; Set-Content build\\app.txt 'hello-artifact'; Write-Output 'build-ok'"
        } else {
            "mkdir -p build && printf 'hello-artifact' > build/app.txt && echo build-ok"
        };

        let id = jobs
            .start(StartRequest {
                command: cmd.into(),
                folder: None,
                shell: JobShell::Default,
                sync: JobSync::None,
                env: BTreeMap::new(),
                artifacts: vec!["build/*.txt".into()],
                timeout_secs: 30,
            })
            .await
            .unwrap();

        let status = jobs.status(&id, 30).await.unwrap();
        assert_eq!(status.state, JobState::Done, "status: {status:?}");
        assert_eq!(status.exit_code, Some(0));
        assert!(status.tail.contains("build-ok"), "tail: {:?}", status.tail);
        assert!(status.files.iter().any(|f| f.name == "app.txt"));
        assert!(!status.files.iter().any(|f| f.name == "output.log"), "uncut output should not add output.log");

        let (base, served) = jobs.open_files(&id).unwrap();
        assert!(base.starts_with("http://127.0.0.1:"));
        assert!(served.iter().any(|f| f.name == "app.txt"));

        let saved_dir = dir.join("downloaded");
        let saved = tokio::task::spawn_blocking(move || icebow_client::save(&base, "app.txt", &saved_dir))
            .await
            .unwrap()
            .unwrap();
        assert!(std::fs::read_to_string(saved).unwrap().contains("hello-artifact"));

        let work = dir.join("jobs").join(&id.0).join("work");
        for _ in 0..100 {
            if !work.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!work.exists(), "the folder made for the job goes once its files are collected");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cmd_hears_quotes_as_they_were_written() {
        let out =
            shell_command(JobShell::Cmd, r#"echo "two words" & echo done"#, None).unwrap().output().await.unwrap();
        let said = String::from_utf8_lossy(&out.stdout).replace('\r', "");
        assert_eq!(said.lines().map(str::trim_end).collect::<Vec<_>>(), [r#""two words""#, "done"]);
    }

    #[test]
    fn detects_posix_script_commands_and_normalizes_windows_separators() {
        let dir = std::env::temp_dir().join(format!("icebow-jobs-posix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("build.sh"), "#!/bin/sh\necho hi\n").unwrap();
        std::fs::write(dir.join("gradlew"), "#!/bin/sh\necho gradle\n").unwrap();
        std::fs::write(dir.join("gradlew.bat"), "@echo off\r\n").unwrap();
        std::fs::write(dir.join("scripts/custom-runner"), "#!/usr/bin/env bash\necho custom\n").unwrap();

        assert_eq!(
            extract_posix_script_command("scripts/run-ios.sh --ipa", Some(&dir)),
            Some(("scripts/run-ios.sh".into(), "scripts/run-ios.sh --ipa".into()))
        );
        assert_eq!(
            extract_posix_script_command(r"scripts\run-apk.sh --apk", Some(&dir)),
            Some((r"scripts\run-apk.sh".into(), "scripts/run-apk.sh --apk".into()))
        );
        assert_eq!(
            extract_posix_script_command(r#"FOO=1 "scripts\my build.sh" --release"#, Some(&dir)),
            Some((r"scripts\my build.sh".into(), r#"FOO=1 "scripts/my build.sh" --release"#.into()))
        );
        assert_eq!(
            extract_posix_script_command("build.sh --flag", Some(&dir)),
            Some(("build.sh".into(), "./build.sh --flag".into()))
        );
        assert_eq!(
            extract_posix_script_command("scripts/custom-runner --ipa", Some(&dir)),
            Some(("scripts/custom-runner".into(), "scripts/custom-runner --ipa".into()))
        );
        // Extensionless `gradlew` has a `gradlew.bat` sibling, so Windows PowerShell should handle it.
        assert_eq!(extract_posix_script_command("./gradlew assembleDebug", Some(&dir)), None);
        // Non-POSIX commands stay on PowerShell.
        assert_eq!(extract_posix_script_command("node make-ipa.mjs", Some(&dir)), None);
        assert_eq!(extract_posix_script_command(r".\scripts\build-windows.ps1", Some(&dir)), None);
        assert_eq!(extract_posix_script_command("gradlew.bat assembleDebug", Some(&dir)), None);

        assert!(is_wsl_bash_stub(Path::new(r"C:\Windows\System32\bash.exe")));
        assert!(is_wsl_bash_stub(Path::new(r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\bash.exe")));
        assert!(!is_wsl_bash_stub(Path::new(r"C:\Program Files\Git\bin\bash.exe")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jobs_of_an_earlier_run_are_cleared_and_warm_worktrees_stay() {
        let jobs = std::env::temp_dir().join(format!("icebow-jobs-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&jobs);
        for kept in ["j1-0a0b0c0d", "stage/j1", "worktrees"] {
            std::fs::create_dir_all(jobs.join(kept).join("work")).unwrap();
        }
        clear_left_over(&jobs);
        for _ in 0..100 {
            if !jobs.join("j1-0a0b0c0d").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!jobs.join("j1-0a0b0c0d").exists());
        assert!(!jobs.join("stage").exists());
        assert!(jobs.join("worktrees").join("work").exists());
        let _ = std::fs::remove_dir_all(&jobs);
    }

    /// A repository whose checkouts each take a few seconds, and a bundle of it kept as an upload is.
    fn slow_repository(home: &Path) -> (PathBuf, JobSync) {
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        git(&["add", "."]);
        git(&["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-q", "-m", "one"]);
        let (at, name) = ("00000000000000aa", "repo.bundle");
        let kept = attached::folder(home).join(at);
        std::fs::create_dir_all(&kept).unwrap();
        git(&["bundle", "create", kept.join(name).to_str().unwrap(), "HEAD"]);
        let hook = repo.join(".git/hooks/post-checkout");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nsleep 3\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let sync = JobSync::GitBundle {
            bundle_id: at.into(),
            bundle_name: name.into(),
            patch_id: None,
            patch_name: None,
            head: git(&["rev-parse", "HEAD"]),
        };
        (repo, sync)
    }

    fn in_repository(repo: &Path, sync: JobSync) -> StartRequest {
        StartRequest {
            command: "git status --short --branch".into(),
            folder: Some(repo.display().to_string()),
            shell: JobShell::Default,
            sync,
            env: BTreeMap::new(),
            artifacts: Vec::new(),
            timeout_secs: 60,
        }
    }

    #[tokio::test]
    async fn a_job_is_named_before_its_repository_is_checked_out() {
        let dir = std::env::temp_dir().join(format!("icebow-jobs-slow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (repo, sync) = slow_repository(&dir);
        let jobs = Jobs::new(Shared::open(&dir).unwrap());

        let began = std::time::Instant::now();
        let id = jobs.start(in_repository(&repo, sync.clone())).await.unwrap();
        let took = began.elapsed();
        assert!(took < Duration::from_secs(2), "the job was named only after {took:?}");
        assert_eq!(jobs.status(&id, 0).await.unwrap().state, JobState::Running);
        let second = jobs.start(in_repository(&repo, sync)).await.unwrap_err();
        assert!(second.to_string().contains("already running"), "{second:#}");

        let status = jobs.status(&id, 60).await.unwrap();
        assert_eq!((status.state, status.exit_code), (JobState::Done, Some(0)), "{status:?}");
        assert!(status.tail.contains("HEAD (no branch)"), "{status:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_job_stopped_while_its_repository_is_checked_out_keeps_the_folder_until_git_is_done() {
        let dir = std::env::temp_dir().join(format!("icebow-jobs-slow-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (repo, sync) = slow_repository(&dir);
        let jobs = Jobs::new(Shared::open(&dir).unwrap());

        let id = jobs.start(in_repository(&repo, sync)).await.unwrap();
        let began = std::time::Instant::now();
        assert_eq!(jobs.stop(&id).await.unwrap().state, JobState::Stopped);
        assert!(began.elapsed() < Duration::from_secs(2), "stopped only after {:?}", began.elapsed());
        assert_eq!(jobs.active_workdirs.lock().unwrap().len(), 1, "git still writes into the folder");
        for _ in 0..200 {
            if jobs.active_workdirs.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(jobs.active_workdirs.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_repository_that_cannot_be_checked_out_fails_its_job() {
        let dir = std::env::temp_dir().join(format!("icebow-jobs-lost-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (repo, sync) = slow_repository(&dir);
        std::fs::remove_dir_all(attached::folder(&dir)).unwrap();
        let jobs = Jobs::new(Shared::open(&dir).unwrap());

        let id = jobs.start(in_repository(&repo, sync)).await.unwrap();
        let status = jobs.status(&id, 30).await.unwrap();
        assert_eq!(status.state, JobState::Failed);
        assert!(status.error.as_deref().is_some_and(|why| why.contains("was not found")), "{status:?}");
        assert!(jobs.active_workdirs.lock().unwrap().is_empty(), "the folder is free for the next job");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stop_job_terminates_running_command() {
        let dir = std::env::temp_dir().join(format!("icebow-jobs-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Shared::open(&dir).unwrap();
        let jobs = Jobs::new(shared);

        let cmd = if cfg!(windows) { "Start-Sleep -Seconds 30" } else { "sleep 30" };
        let id = jobs
            .start(StartRequest {
                command: cmd.into(),
                folder: None,
                shell: JobShell::Default,
                sync: JobSync::None,
                env: BTreeMap::new(),
                artifacts: Vec::new(),
                timeout_secs: 60,
            })
            .await
            .unwrap();

        let running = jobs.running_summaries();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].id, id);
        assert_eq!(running[0].state, JobState::Running);
        assert_eq!(running[0].command, cmd);
        assert!(running[0].started_ms > 0);

        let stopped = jobs.stop(&id).await.unwrap();
        assert_eq!(stopped.state, JobState::Stopped);
        assert!(jobs.running_summaries().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
