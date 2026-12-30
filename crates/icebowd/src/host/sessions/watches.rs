//! Host-managed background watches for any session (especially ACP providers like OpenCode that do
//! not emit native `async_task_*` events or autonomous turn wakeups): watches GitHub Actions
//! workflow/release runs or workspace background commands, streams status and logs into
//! `session.tasks` (keeping the session visibly Working), and automatically wakes the session when
//! the watched job finishes.

use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Choice, ChoiceKind, Request, Saying, SessionId, SessionState, SessionSummary, Task, TaskState};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::oneshot,
};

use super::{Busy, Sessions, first_repository};
use crate::{
    agent::{self, Ask},
    files::Logos,
    host::{asking::Ended, shared::Change},
};

const WORKFLOW_POLL_INTERVAL: Duration = Duration::from_secs(15);
const DEFAULT_WATCH_TIMEOUT_SECS: u64 = 7_200;
const MAX_WATCH_TIMEOUT_SECS: u64 = 14_400;
const WATCH_APPROVAL_WAIT: u64 = 60;
const MAX_LOG_BYTES: usize = 512 * 1024;
const WAKE_TAIL_LINES: usize = 40;
const KEPT_WATCHES: usize = 8;

static NEXT_WATCH_ID: AtomicU64 = AtomicU64::new(1);
static WATCH_APPROVALS: AtomicU64 = AtomicU64::new(1);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// `command`, to be run by this computer's shell.
fn in_shell(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        // `cmd` reads its line as written, so quotes must not be escaped. `/S` strips the outer pair alone.
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{command}\"")).creation_flags(0x0800_0000);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        #[cfg(unix)]
        c.process_group(0);
        c
    }
}

fn watch_log_path(home: &Path, session: &SessionId, id: &str) -> PathBuf {
    let safe_session: String =
        session.0.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    let dir = home.join("watches");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("{safe_session}-{id}.log"))
}

struct WatchEntry {
    task: Task,
    output: PathBuf,
    cancel: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub(super) struct SessionWatches {
    by_session: Mutex<HashMap<SessionId, Vec<WatchEntry>>>,
}

impl SessionWatches {
    pub(super) fn has_live(&self, session: &SessionId) -> bool {
        let map = self.by_session.lock().unwrap_or_else(|e| e.into_inner());
        map.get(session).is_some_and(|list| list.iter().any(|e| crate::agent::live(e.task.state)))
    }

    pub(super) fn tasks_for(&self, session: &SessionId) -> Vec<Task> {
        let map = self.by_session.lock().unwrap_or_else(|e| e.into_inner());
        map.get(session).map(|list| list.iter().map(|e| e.task.clone()).collect()).unwrap_or_default()
    }

    pub(super) fn output_path(&self, session: &SessionId, task_id: &str) -> Option<PathBuf> {
        let map = self.by_session.lock().unwrap_or_else(|e| e.into_inner());
        map.get(session)?.iter().find(|e| e.task.id == task_id).map(|e| e.output.clone())
    }

    fn insert(&self, session: &SessionId, entry: WatchEntry) {
        let mut map = self.by_session.lock().unwrap_or_else(|e| e.into_inner());
        let list = map.entry(session.clone()).or_default();
        list.retain(|existing| existing.task.id != entry.task.id);
        list.push(entry);
        trim_entries(list);
    }

    fn update_says(&self, session: &SessionId, id: &str, says: String) -> bool {
        let mut map = self.by_session.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(session).and_then(|list| list.iter_mut().find(|e| e.task.id == id)) else {
            return false;
        };
        if entry.task.says == says {
            return false;
        }
        entry.task.says = says;
        true
    }

    fn finish(&self, session: &SessionId, id: &str, state: TaskState, says: String) -> bool {
        let mut map = self.by_session.lock().unwrap_or_else(|e| e.into_inner());
        let Some(list) = map.get_mut(session) else {
            return false;
        };
        let Some(entry) = list.iter_mut().find(|e| e.task.id == id) else {
            return false;
        };
        if !crate::agent::live(entry.task.state) {
            return false;
        }
        entry.task.state = state;
        entry.task.says = says;
        entry.task.ended_ms = now_ms();
        entry.task.can_stop = false;
        entry.cancel = None;
        trim_entries(list);
        true
    }

    pub(super) fn stop_one(&self, session: &SessionId, task_id: &str) -> Option<Task> {
        let mut map = self.by_session.lock().unwrap_or_else(|e| e.into_inner());
        let list = map.get_mut(session)?;
        let entry = list.iter_mut().find(|e| e.task.id == task_id && crate::agent::live(e.task.state))?;
        let _ = entry.cancel.take()?.send(());
        entry.task.state = TaskState::Stopped;
        entry.task.says = "Stopped".to_owned();
        entry.task.ended_ms = now_ms();
        entry.task.can_stop = false;
        let stopped = entry.task.clone();
        trim_entries(list);
        Some(stopped)
    }

    pub(super) fn stop_all(&self, session: &SessionId) -> usize {
        let mut map = self.by_session.lock().unwrap_or_else(|e| e.into_inner());
        let Some(list) = map.get_mut(session) else {
            return 0;
        };
        let mut stopped = 0usize;
        for entry in list.iter_mut() {
            let was_live = crate::agent::live(entry.task.state);
            if let Some(cancel) = entry.cancel.take() {
                let _ = cancel.send(());
            }
            if was_live {
                entry.task.state = TaskState::Stopped;
                entry.task.says = "Stopped".to_owned();
                entry.task.ended_ms = now_ms();
                entry.task.can_stop = false;
                stopped += 1;
            }
        }
        trim_entries(list);
        stopped
    }
}

fn trim_entries(list: &mut Vec<WatchEntry>) {
    list.sort_by_key(|e| (!crate::agent::live(e.task.state), std::cmp::Reverse(e.task.since_ms)));
    let live = list.iter().filter(|e| crate::agent::live(e.task.state)).count();
    list.truncate(live.max(KEPT_WATCHES));
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkflowRunSnapshot {
    id: u64,
    title: String,
    workflow: String,
    branch: String,
    status: String,
    conclusion: String,
    url: String,
    jobs: Vec<(String, String, String)>,
}

impl WorkflowRunSnapshot {
    fn is_completed(&self) -> bool {
        self.status.eq_ignore_ascii_case("completed")
    }

    fn succeeded(&self) -> bool {
        matches!(self.conclusion.to_ascii_lowercase().as_str(), "success" | "neutral" | "skipped")
    }

    fn summary_line(&self) -> String {
        if self.is_completed() {
            let result = if self.conclusion.is_empty() { "completed" } else { self.conclusion.as_str() };
            return format!("Finished ({result})");
        }
        if !self.jobs.is_empty() {
            let done = self.jobs.iter().filter(|(_, status, _)| status.eq_ignore_ascii_case("completed")).count();
            let total = self.jobs.len();
            return format!("{} \u{00b7} {done}/{total} jobs", self.status.replace('_', " "));
        }
        self.status.replace('_', " ")
    }

    fn render_log(&self) -> String {
        let mut out = String::new();
        if !self.workflow.is_empty() {
            out.push_str(&format!("Workflow: {}\n", self.workflow));
        }
        if !self.title.is_empty() {
            out.push_str(&format!("Run: {} (#{})\n", self.title, self.id));
        } else {
            out.push_str(&format!("Run: #{}\n", self.id));
        }
        if !self.branch.is_empty() {
            out.push_str(&format!("Branch/Tag: {}\n", self.branch));
        }
        if !self.url.is_empty() {
            out.push_str(&format!("URL: {}\n", self.url));
        }
        let status_line = if self.conclusion.is_empty() {
            self.status.clone()
        } else {
            format!("{} ({})", self.status, self.conclusion)
        };
        out.push_str(&format!("Status: {status_line}\n"));
        if !self.jobs.is_empty() {
            out.push_str("\nJobs:\n");
            for (name, status, conclusion) in &self.jobs {
                if conclusion.is_empty() {
                    out.push_str(&format!("- {name}: {status}\n"));
                } else {
                    out.push_str(&format!("- {name}: {status} ({conclusion})\n"));
                }
            }
        }
        out
    }
}

fn parse_workflow_run(val: &Value) -> Option<WorkflowRunSnapshot> {
    let id = val["databaseId"].as_u64().or_else(|| val["id"].as_u64())?;
    let title = val["displayTitle"].as_str().or_else(|| val["name"].as_str()).unwrap_or_default().trim().to_owned();
    let workflow = val["workflowName"].as_str().unwrap_or_default().trim().to_owned();
    let branch = val["headBranch"].as_str().unwrap_or_default().trim().to_owned();
    let status = val["status"].as_str().unwrap_or("unknown").trim().to_owned();
    let conclusion = val["conclusion"].as_str().unwrap_or_default().trim().to_owned();
    let url = val["url"].as_str().unwrap_or_default().trim().to_owned();
    let jobs = val["jobs"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|job| {
                    let name = job["name"].as_str()?.trim().to_owned();
                    let status = job["status"].as_str().unwrap_or("unknown").trim().to_owned();
                    let conclusion = job["conclusion"].as_str().unwrap_or_default().trim().to_owned();
                    Some((name, status, conclusion))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(WorkflowRunSnapshot { id, title, workflow, branch, status, conclusion, url, jobs })
}

async fn run_gh(cwd: &Path, args: &[String]) -> Result<String> {
    let output = Command::new("gh")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .context("Failed to execute `gh` CLI; ensure GitHub CLI (`gh`) is installed and authenticated.")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        bail!("`gh {}` failed: {detail}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn fetch_workflow_run_by_id(cwd: &Path, repo: Option<&str>, run_id: u64) -> Result<WorkflowRunSnapshot> {
    let mut args = vec![
        "run".to_owned(),
        "view".to_owned(),
        run_id.to_string(),
        "--json".to_owned(),
        "databaseId,displayTitle,workflowName,headBranch,status,conclusion,url,jobs".to_owned(),
    ];
    if let Some(repo) = repo.map(str::trim).filter(|r| !r.is_empty()) {
        args.push("--repo".to_owned());
        args.push(repo.to_owned());
    }
    let raw = run_gh(cwd, &args).await?;
    let parsed: Value = serde_json::from_str(&raw).context("Could not parse `gh run view` JSON output.")?;
    parse_workflow_run(&parsed).context("`gh run view` returned no workflow run id.")
}

async fn find_latest_workflow_run(
    cwd: &Path,
    repo: Option<&str>,
    workflow: Option<&str>,
    branch: Option<&str>,
) -> Result<WorkflowRunSnapshot> {
    let mut args = vec![
        "run".to_owned(),
        "list".to_owned(),
        "--limit".to_owned(),
        "5".to_owned(),
        "--json".to_owned(),
        "databaseId,displayTitle,workflowName,headBranch,status,conclusion,url".to_owned(),
    ];
    if let Some(repo) = repo.map(str::trim).filter(|r| !r.is_empty()) {
        args.push("--repo".to_owned());
        args.push(repo.to_owned());
    }
    if let Some(wf) = workflow.map(str::trim).filter(|w| !w.is_empty()) {
        args.push("--workflow".to_owned());
        args.push(wf.to_owned());
    }
    if let Some(branch) = branch.map(str::trim).filter(|b| !b.is_empty()) {
        args.push("--branch".to_owned());
        args.push(branch.to_owned());
    }
    let raw = run_gh(cwd, &args).await?;
    let runs: Vec<Value> = serde_json::from_str(&raw).context("Could not parse `gh run list` JSON output.")?;
    let picked = runs
        .iter()
        .filter_map(parse_workflow_run)
        .find(|run| !run.is_completed())
        .or_else(|| runs.iter().filter_map(parse_workflow_run).next())
        .context("No matching GitHub Actions workflow runs found.")?;
    fetch_workflow_run_by_id(cwd, repo, picked.id).await
}

fn format_workflow_wakeup(name: &str, snap: &WorkflowRunSnapshot, on_done: Option<&str>) -> String {
    let outcome = if snap.conclusion.is_empty() { snap.status.as_str() } else { snap.conclusion.as_str() };
    let mut msg = format!("Background watch finished: {name} ({outcome}).");
    if !snap.url.is_empty() {
        msg.push_str(&format!("\nRun #{}: {}", snap.id, snap.url));
    }
    if !snap.jobs.is_empty() {
        let failed: Vec<&str> = snap
            .jobs
            .iter()
            .filter(|(_, _, c)| {
                !c.is_empty()
                    && !matches!(
                        c.to_ascii_lowercase().as_str(),
                        "success" | "neutral" | "skipped" | "cancelled" | "canceled"
                    )
            })
            .map(|(n, _, _)| n.as_str())
            .collect();
        if !failed.is_empty() {
            msg.push_str(&format!("\nFailed jobs: {}", failed.join(", ")));
        } else if snap.succeeded() {
            msg.push_str(&format!("\nAll {} jobs finished cleanly.", snap.jobs.len()));
        }
    }
    if let Some(note) = on_done.map(str::trim).filter(|n| !n.is_empty()) {
        msg.push_str(&format!("\n\nNext step you noted: {note}"));
    }
    msg
}

fn format_command_wakeup(
    name: &str,
    exit_code: Option<i32>,
    timed_out_secs: Option<u64>,
    tail: &str,
    on_done: Option<&str>,
) -> String {
    let mut msg = if let Some(secs) = timed_out_secs {
        format!("Background command timed out after {secs}s: {name}.")
    } else {
        let status = match exit_code {
            Some(0) => "succeeded (exit 0)".to_owned(),
            Some(code) => format!("failed (exit {code})"),
            None => "ended".to_owned(),
        };
        format!("Background command finished: {name} {status}.")
    };
    let tail = tail.trim();
    if !tail.is_empty() {
        msg.push_str("\n\nRecent output:\n```\n");
        msg.push_str(tail);
        msg.push_str("\n```");
    }
    if let Some(note) = on_done.map(str::trim).filter(|n| !n.is_empty()) {
        msg.push_str(&format!("\n\nNext step you noted: {note}"));
    }
    msg
}

fn read_tail_lines(path: &Path, max_lines: usize) -> String {
    let Ok((text, _)) = crate::agent::printed(path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

fn write_log_overwrite(path: &Path, text: &str) {
    let _ = std::fs::write(path, text);
}

fn append_bounded_log(file: &mut std::fs::File, written: &mut usize, line: &str) {
    let bytes = line.as_bytes();
    if *written + bytes.len() + 1 > MAX_LOG_BYTES {
        return;
    }
    if file.write_all(bytes).is_ok() && file.write_all(b"\n").is_ok() {
        let _ = file.flush();
        *written += bytes.len() + 1;
    }
}

pub(in crate::host) struct WatchRequest {
    pub name: String,
    pub kind: String,
    pub run_id: Option<u64>,
    pub workflow: Option<String>,
    pub branch: Option<String>,
    pub repo: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub on_done: Option<String>,
    pub wake_on_done: bool,
    pub timeout_seconds: Option<u64>,
    pub stop: bool,
    pub task: Option<String>,
}

impl Sessions {
    pub(in crate::host) async fn watch_background(
        self: &Arc<Self>,
        session: &SessionId,
        req: WatchRequest,
    ) -> Result<Value> {
        if req.stop {
            if let Some(task_id) = req.task.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                if self.watches.stop_one(session, task_id).is_none() {
                    bail!("No active background watch `{task_id}` found in this session.");
                }
                let _ = self.sync_tasks(session);
                return Ok(json!({ "told": format!("Stopped background watch `{task_id}`."), "stopped": 1 }));
            }
            let count = self.watches.stop_all(session);
            let _ = self.sync_tasks(session);
            let msg = if count == 0 {
                "No active background watches were running in this session.".to_owned()
            } else {
                format!("Stopped {count} background watch{}.", if count == 1 { "" } else { "es" })
            };
            return Ok(json!({ "told": msg, "stopped": count }));
        }

        let effective_kind = match req.kind.trim().to_ascii_lowercase().as_str() {
            "workflow" | "release" | "ci" | "actions" => "workflow",
            "command" | "shell" | "cmd" => "command",
            "" if req.command.as_deref().is_some_and(|c| !c.trim().is_empty()) => "command",
            "" => "workflow",
            other => bail!("Unknown watch kind `{other}` (use \"workflow\" or \"command\")."),
        };
        let timeout_secs = req.timeout_seconds.unwrap_or(DEFAULT_WATCH_TIMEOUT_SECS).clamp(30, MAX_WATCH_TIMEOUT_SECS);
        match effective_kind {
            "workflow" => self.start_workflow_watch(session, req, timeout_secs).await,
            "command" => self.start_command_watch(session, req, timeout_secs).await,
            _ => unreachable!(),
        }
    }

    async fn start_workflow_watch(
        self: &Arc<Self>,
        session: &SessionId,
        req: WatchRequest,
        timeout_secs: u64,
    ) -> Result<Value> {
        let folders = self.folders(session)?;
        let cwd = first_repository(folders, |folder| folder.join(".git").exists());
        let repo = req.repo.clone().or_else(|| crate::files::repo_slug(&cwd));
        let initial = match req.run_id {
            Some(run_id) => fetch_workflow_run_by_id(&cwd, repo.as_deref(), run_id).await?,
            None => {
                find_latest_workflow_run(&cwd, repo.as_deref(), req.workflow.as_deref(), req.branch.as_deref()).await?
            }
        };
        let name = if !req.name.trim().is_empty() {
            req.name.trim().to_owned()
        } else if !initial.title.is_empty() {
            initial.title.clone()
        } else if !initial.workflow.is_empty() {
            initial.workflow.clone()
        } else {
            format!("Workflow run #{}", initial.id)
        };
        let id = format!("watch-{}", NEXT_WATCH_ID.fetch_add(1, Ordering::Relaxed));
        let log_path = watch_log_path(self.shared.home(), session, &id);
        write_log_overwrite(&log_path, &initial.render_log());

        if initial.is_completed() {
            let state = if initial.succeeded() { TaskState::Completed } else { TaskState::Failed };
            let now = now_ms();
            let task = Task {
                id: id.clone(),
                name: name.clone(),
                kind: "monitor".to_owned(),
                state,
                says: initial.summary_line(),
                since_ms: now,
                ended_ms: now,
                can_stop: false,
            };
            self.watches.insert(session, WatchEntry { task, output: log_path, cancel: None });
            let _ = self.sync_tasks(session);
            let outcome = if initial.conclusion.is_empty() { &initial.status } else { &initial.conclusion };
            return Ok(json!({
                "task_id": id,
                "run_id": initial.id,
                "status": initial.status,
                "conclusion": initial.conclusion,
                "url": initial.url,
                "told": format!("Workflow run #{} ({name}) already completed ({outcome}). {}", initial.id, initial.url),
            }));
        }

        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        let task = Task {
            id: id.clone(),
            name: name.clone(),
            kind: "monitor".to_owned(),
            state: TaskState::Running,
            says: initial.summary_line(),
            since_ms: now_ms(),
            ended_ms: 0,
            can_stop: true,
        };
        self.watches.insert(session, WatchEntry { task, output: log_path.clone(), cancel: Some(cancel_tx) });
        let _ = self.sync_tasks(session);

        let weak = Arc::downgrade(self);
        let sid = session.clone();
        let task_id = id.clone();
        let watch_name = name.clone();
        let run_id = initial.id;
        let on_done = req.on_done.clone();
        let wake_on_done = req.wake_on_done;
        tokio::spawn(async move {
            let deadline = Instant::now() + Duration::from_secs(timeout_secs);
            loop {
                tokio::select! {
                    _ = &mut cancel_rx => return,
                    _ = tokio::time::sleep(WORKFLOW_POLL_INTERVAL) => {}
                }
                let Some(sessions) = weak.upgrade() else { return };
                if Instant::now() >= deadline {
                    if sessions.watches.finish(&sid, &task_id, TaskState::Failed, "Timed out".to_owned()) {
                        let _ = sessions.sync_tasks(&sid);
                        if wake_on_done {
                            let prompt = format!(
                                "Background watch timed out after {timeout_secs}s: {watch_name} (run #{run_id})."
                            );
                            let _ = sessions.send_automated(&Saying {
                                text: prompt,
                                session: Some(sid.clone()),
                                ..Saying::default()
                            });
                        }
                    }
                    return;
                }
                match fetch_workflow_run_by_id(&cwd, repo.as_deref(), run_id).await {
                    Ok(snap) => {
                        write_log_overwrite(&log_path, &snap.render_log());
                        if snap.is_completed() {
                            let state = if snap.succeeded() { TaskState::Completed } else { TaskState::Failed };
                            if sessions.watches.finish(&sid, &task_id, state, snap.summary_line()) {
                                let _ = sessions.sync_tasks(&sid);
                                if wake_on_done {
                                    let prompt = format_workflow_wakeup(&watch_name, &snap, on_done.as_deref());
                                    let _ = sessions.send_automated(&Saying {
                                        text: prompt,
                                        session: Some(sid.clone()),
                                        ..Saying::default()
                                    });
                                }
                            }
                            return;
                        }
                        if sessions.watches.update_says(&sid, &task_id, snap.summary_line()) {
                            let _ = sessions.sync_tasks(&sid);
                        }
                    }
                    Err(why) => {
                        let note = format!("Poll retry: {why}");
                        if sessions.watches.update_says(&sid, &task_id, note) {
                            let _ = sessions.sync_tasks(&sid);
                        }
                    }
                }
            }
        });

        let wake_note =
            if wake_on_done { " Icebow will wake this session automatically when it finishes." } else { "" };
        Ok(json!({
            "task_id": id,
            "run_id": initial.id,
            "status": initial.status,
            "url": initial.url,
            "told": format!("Watching workflow run #{} ({name}) as `{id}`.{wake_note}", initial.id),
        }))
    }

    async fn start_command_watch(
        self: &Arc<Self>,
        session: &SessionId,
        req: WatchRequest,
        timeout_secs: u64,
    ) -> Result<Value> {
        let command = req
            .command
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .context("watch_background with kind `command` needs `command`.")?
            .to_owned();
        let dir = self.dev_server_folder(session, req.cwd.as_deref())?;
        let roots = self.folders(session)?;
        let planning = self.is_session_planning(session);
        let safe_under_guardian =
            !planning && self.setup.guardian() && crate::agent::is_safe_watch_command(&command, &roots);
        if !safe_under_guardian {
            let req_id = format!("watch-perm-{}", WATCH_APPROVALS.fetch_add(1, Ordering::Relaxed));
            let label = if !req.name.trim().is_empty() { req.name.trim() } else { "background command" };
            let request = Request {
                id: req_id.clone(),
                title: format!("Watch {label} in the background?"),
                what: Some(format!("{command}\n\nFolder: {}", dir.display())),
                choices: vec![
                    Choice { id: "allow".into(), name: "Start watch".into(), kind: ChoiceKind::AllowOnce },
                    Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
                ],
                plan: None,
                questions: Vec::new(),
                details: Vec::new(),
                errand: None,
                url: None,
            };
            struct OnDrop<F: FnOnce()>(Option<F>);
            impl<F: FnOnce()> Drop for OnDrop<F> {
                fn drop(&mut self) {
                    if let Some(f) = self.0.take() {
                        f();
                    }
                }
            }
            let expire_id = req_id.clone();
            let pending = OnDrop(Some(|| {
                let _ = self.expire_approval(session, &expire_id);
            }));
            let mut answered = self.raise(session, request)?;
            let choice = match tokio::time::timeout(Duration::from_secs(WATCH_APPROVAL_WAIT), &mut answered).await {
                Ok(Ok(choice)) => choice,
                Ok(Err(_)) => bail!("Background watch approval was cancelled."),
                Err(_) => {
                    if self.expire_approval(session, &req_id)? {
                        bail!("Background watch approval expired after {WATCH_APPROVAL_WAIT}s.");
                    }
                    answered.await.context("Background watch approval was cancelled.")?
                }
            };
            drop(pending);
            if choice != "allow" {
                bail!("The person declined starting background watch `{command}`.");
            }
        }

        let id = format!("watch-{}", NEXT_WATCH_ID.fetch_add(1, Ordering::Relaxed));
        // Without a name, the task is listed by its whole command, and the agent told how it begins.
        let given = req.name.trim();
        let (listed_as, name) = if given.is_empty() {
            (command.clone(), command.chars().take(64).collect())
        } else {
            (given.to_owned(), given.to_owned())
        };
        let log_path = watch_log_path(self.shared.home(), session, &id);
        let mut log_file = std::fs::File::create(&log_path).context("Could not create watch log file.")?;
        let mut written = 0usize;
        append_bounded_log(&mut log_file, &mut written, &format!("$ {command}"));

        let mut cmd = in_shell(&command);
        cmd.current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().with_context(|| format!("Could not start `{command}`."))?;
        let tree = crate::machine::terminals::Tree::of(child.id());

        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        let task = Task {
            id: id.clone(),
            name: listed_as,
            kind: "shell".to_owned(),
            state: TaskState::Running,
            says: "Running".to_owned(),
            since_ms: now_ms(),
            ended_ms: 0,
            can_stop: true,
        };
        self.watches.insert(session, WatchEntry { task, output: log_path.clone(), cancel: Some(cancel_tx) });
        let _ = self.sync_tasks(session);

        let weak = Arc::downgrade(self);
        let sid = session.clone();
        let task_id = id.clone();
        let watch_name = name.clone();
        let on_done = req.on_done.clone();
        let wake_on_done = req.wake_on_done;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        tokio::spawn(async move {
            let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            if let Some(out) = stdout {
                let tx = line_tx.clone();
                tokio::spawn(async move {
                    let mut lines = BufReader::new(out).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let _ = tx.send(line);
                    }
                });
            }
            if let Some(err) = stderr {
                let tx = line_tx.clone();
                tokio::spawn(async move {
                    let mut lines = BufReader::new(err).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let _ = tx.send(line);
                    }
                });
            }
            drop(line_tx);

            let deadline = tokio::time::sleep(Duration::from_secs(timeout_secs));
            tokio::pin!(deadline);
            let mut last_sync = Instant::now();
            let mut cancelled = false;
            let mut timed_out = false;

            let exit_status = loop {
                tokio::select! {
                    _ = &mut cancel_rx => {
                        cancelled = true;
                        if let Some(tree) = &tree {
                            tree.end();
                        }
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        break None;
                    }
                    _ = &mut deadline => {
                        timed_out = true;
                        if let Some(tree) = &tree {
                            tree.end();
                        }
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        break None;
                    }
                    maybe_line = line_rx.recv() => {
                        if let Some(line) = maybe_line {
                            append_bounded_log(&mut log_file, &mut written, &line);
                            let trimmed = line.trim();
                            if !trimmed.is_empty() && last_sync.elapsed() >= Duration::from_secs(2) {
                                last_sync = Instant::now();
                                if let Some(sessions) = weak.upgrade()
                                    && sessions.watches.update_says(&sid, &task_id, trimmed.chars().take(80).collect())
                                {
                                    let _ = sessions.sync_tasks(&sid);
                                }
                            }
                        } else if let Ok(status) = child.wait().await {
                            if let Some(tree) = &tree {
                                tree.end_after_reap();
                            }
                            break Some(status);
                        } else {
                            if let Some(tree) = &tree {
                                tree.end();
                            }
                            break None;
                        }
                    }
                    status = child.wait() => {
                        while let Ok(line) = line_rx.try_recv() {
                            append_bounded_log(&mut log_file, &mut written, &line);
                        }
                        if let Some(tree) = &tree {
                            tree.end_after_reap();
                        }
                        break status.ok();
                    }
                }
            };

            if cancelled {
                return;
            }
            let Some(sessions) = weak.upgrade() else { return };
            let (state, says, code) = if timed_out {
                (TaskState::Failed, format!("Timed out after {timeout_secs}s"), None)
            } else {
                let code = exit_status.and_then(|s| s.code());
                if code == Some(0) {
                    (TaskState::Completed, "Exited 0".to_owned(), code)
                } else {
                    let msg = code.map_or_else(|| "Ended".to_owned(), |c| format!("Exited {c}"));
                    (TaskState::Failed, msg, code)
                }
            };
            if sessions.watches.finish(&sid, &task_id, state, says) {
                let _ = sessions.sync_tasks(&sid);
                if wake_on_done {
                    let tail = read_tail_lines(&log_path, WAKE_TAIL_LINES);
                    let prompt = format_command_wakeup(
                        &watch_name,
                        code,
                        timed_out.then_some(timeout_secs),
                        &tail,
                        on_done.as_deref(),
                    );
                    let _ = sessions.send_automated(&Saying {
                        text: prompt,
                        session: Some(sid.clone()),
                        ..Saying::default()
                    });
                }
            }
        });

        let wake_note =
            if wake_on_done { " Icebow will wake this session automatically when it finishes." } else { "" };
        Ok(json!({
            "task_id": id,
            "status": "running",
            "told": format!("Running `{name}` in the background as `{id}`.{wake_note}"),
        }))
    }

    pub(super) fn sync_tasks(&self, session: &SessionId) -> Result<()> {
        let mut merged = self.live().get(session).map(|live| live.agent_tasks.clone()).unwrap_or_default();
        for task in self.watches.tasks_for(session) {
            merged.retain(|existing| existing.id != task.id);
            merged.push(task);
        }
        merged.sort_by_key(|task| (!agent::live(task.state), std::cmp::Reverse(task.since_ms)));
        self.keep_tasks(session, &merged)
    }

    pub(super) fn keep_tasks(&self, session: &SessionId, tasks: &[Task]) -> Result<()> {
        if let Some(event) = self.store().keep_tasks(session, tasks)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    pub(in crate::host) fn task_output(&self, session: &SessionId, task: &str) -> Result<Value> {
        if let Some(path) = self.watches.output_path(session, task) {
            let (text, cut) = agent::printed(&path)?;
            return Ok(json!({ "printed": { "session": session, "task": task, "text": text, "cut": cut } }));
        }
        let kept = self.live().get(session).map(|live| live.outputs.get(task).cloned());
        let kept = kept.context("What that task printed is no longer kept: its agent has stopped.")?;
        let Some(kept) = kept.context("That task is no longer listed.")? else {
            return Ok(json!({ "printed": { "session": session, "task": task, "text": "", "unseen": true } }));
        };
        let (text, cut) = agent::printed(&kept)?;
        Ok(json!({ "printed": { "session": session, "task": task, "text": text, "cut": cut } }))
    }

    pub(in crate::host) fn stop_task(self: &Arc<Self>, session: &SessionId, task: &str) -> Result<()> {
        if let Some(stopped) = self.watches.stop_one(session, task) {
            let _ = self.sync_tasks(session);
            return self.notify_task_stop(session, &stopped);
        }
        let mut agents = self.live();
        let live = agents.get_mut(session).context("That task's agent is no longer running.")?;
        if !live.agent_tasks.iter().any(|t| t.id == task && t.can_stop && agent::live(t.state)) {
            bail!("That task is no longer running or cannot be stopped.")
        }
        live.asks
            .send(Ask::StopTask(task.to_owned()))
            .map_err(|_| anyhow::anyhow!("That task's agent is no longer running."))?;
        live.user_stops.insert(task.to_owned());
        Ok(())
    }

    pub(super) fn notify_task_stop(self: &Arc<Self>, session: &SessionId, task: &Task) -> Result<()> {
        let text =
            format!("The user stopped background task {:?} ({}). Do not restart it unless asked.", task.name, task.id);
        let said = Saying { text, session: Some(session.clone()), ..Saying::default() };
        // A task notification must leave the user's draft intact and not count as a user turn.
        self.send_automated(&said).map(drop)
    }

    pub(in crate::host) fn on_session_done(&self, hook: impl Fn(&SessionId, &str) -> bool + Send + Sync + 'static) {
        let _ = self.on_done_hook.set(Box::new(hook));
    }

    pub(super) fn on_schedule_done(&self, session: &SessionId, says: &str) -> bool {
        self.on_done_hook.get().is_some_and(|hook| hook(session, says))
    }

    /// True while `session` still has active `watch_background` tasks or finite ACP background
    /// tasks running, meaning a scheduled run is not finished yet even if a turn ended.
    pub(in crate::host) fn has_live_background_work(&self, session: &SessionId) -> bool {
        if self.watches.has_live(session) {
            return true;
        }
        self.store().summary(session).ok().flatten().is_some_and(|summary| {
            summary.state != SessionState::Stopped
                && summary
                    .tasks
                    .iter()
                    .any(|task| crate::agent::live(task.state) && !task.kind.eq_ignore_ascii_case("daemon"))
        })
    }

    pub(in crate::host) fn stop(&self, session: &SessionId) -> Result<()> {
        let _ = self.store().mark_schedule_run_taken_over(session);
        let retrying_recovery =
            self.store().summary(session)?.filter(SessionSummary::retrying).and_then(|summary| summary.recovery);
        if let Some(mut recovery) = retrying_recovery {
            recovery.retry_ms = 0;
            recovery.given_up = true;
            self.keep_recovery(session, Some(&recovery));
            return Ok(());
        }
        let stopped_watches = self.watches.stop_all(session);
        if stopped_watches > 0 {
            let _ = self.sync_tasks(session);
        }
        let cancelled_rewind = self.rewinds.all().remove(session).is_some();
        let ended_turn = matches!(self.asking.end(session, SessionState::Stopped, "Stopped by you.")?, Ended::Now);
        if !ended_turn && !cancelled_rewind && stopped_watches == 0 {
            bail!("That session is not running.")
        }
        if !ended_turn
            && stopped_watches > 0
            && let Ok(Some(ev)) = self.store().force_stop(session, "Stopped by you.")
        {
            self.tell(Change::Shell(ev));
        }
        self.finish_stopping(session);
        Ok(())
    }

    /// Stops an unattended scheduled session due to `max_mins` or `OnOverlap::CancelPrevious` with
    /// an explicit system `reason` (never attributing it to `"Stopped by you."` or marking human
    /// takeover), including cancelling any active `watch_background` jobs or quota pauses.
    pub(in crate::host) fn stop_automated(&self, session: &SessionId, reason: &str) {
        if self.watches.stop_all(session) > 0 {
            let _ = self.sync_tasks(session);
        }
        let _ = self.rewinds.all().remove(session);
        let ended_turn = matches!(self.asking.end(session, SessionState::Stopped, reason), Ok(Ended::Now));
        if !ended_turn && let Ok(Some(ev)) = self.store().force_stop(session, reason) {
            self.tell(Change::Shell(ev));
        }
        self.finish_stopping(session);
    }

    fn finish_stopping(&self, session: &SessionId) {
        self.busy(session, |busy| *busy = Busy::default());
        self.forget_recovery(session);
        if self.store().summary(session).ok().flatten().is_some_and(|s| s.paused.is_some()) {
            let _ = self.keep_paused(session, None);
        }
        self.results.look_handed(session);
        self.ci.nudge_pr_watch();
        if let Some(cancel_tx) = self.preparing_cancels.lock().unwrap_or_else(|p| p.into_inner()).remove(session) {
            let _ = cancel_tx.send(());
        }
        let cut_off = self.store().cut_off_prepare(session, "Stopped while preparing the repository.");
        if let Ok(Some(event)) = cut_off {
            self.tell(Change::Shell(event));
        }
        if let Some(agent) = self.live().get_mut(session) {
            for task in &mut agent.agent_tasks {
                if crate::agent::live(task.state) {
                    task.state = TaskState::Stopped;
                    task.can_stop = false;
                }
            }
            agent.user_stops.clear();
            let _ = agent.asks.send(Ask::Stop);
        }
        // The store is let go of first: keeping the tasks asks for it again.
        let known = self.store().summary(session);
        if let Ok(Some(mut summary)) = known
            && summary.tasks.iter().any(|t| crate::agent::live(t.state))
        {
            for task in &mut summary.tasks {
                if crate::agent::live(task.state) {
                    task.state = TaskState::Stopped;
                    task.can_stop = false;
                }
            }
            let _ = self.keep_tasks(session, &summary.tasks);
        }
    }

    /// Watches project folders for added, changed, or removed logos and keeps them in the store.
    /// Reacts to shell/project updates immediately and refreshes file mtimes on a coarse interval
    /// rather than polling SQLite every few seconds while idle.
    pub(in crate::host) fn watch_logos(self: &Arc<Self>) {
        const AGAIN: Duration = Duration::from_secs(5 * 60);
        let sessions = Arc::downgrade(self);
        let mut heard = self.shared.listen();
        tokio::spawn(async move {
            let mut logos = Logos::default();
            let mut looked: Vec<String> = Vec::new();
            let mut force_refresh = true;
            loop {
                let Some(now) = sessions.upgrade() else { return };
                let paths = now.store().projects().map(|all| all.into_iter().map(|p| p.path).collect::<Vec<_>>());
                if let Ok(paths) = paths
                    && (force_refresh || paths != looked)
                {
                    looked.clone_from(&paths);
                    force_refresh = false;
                    logos = tokio::task::spawn_blocking(move || {
                        logos.retain_folders(&paths);
                        now.logos_seen(&mut logos, paths);
                        logos
                    })
                    .await
                    .unwrap_or_default();
                } else {
                    drop(now);
                }
                let deadline = tokio::time::Instant::now() + AGAIN;
                loop {
                    tokio::select! {
                        () = tokio::time::sleep_until(deadline) => {
                            force_refresh = true;
                            break;
                        }
                        res = heard.recv() => match res {
                            Ok(Change::Shell(_)) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                            Ok(_) => {}
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        }
                    }
                }
            }
        });
    }

    fn logos_seen(&self, logos: &mut Logos, paths: Vec<String>) {
        let seen: HashMap<String, String> =
            paths.into_iter().filter_map(|path| logos.of(Path::new(&path)).map(|logo| (path, logo))).collect();
        match self.store().logos_seen(seen) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => crate::host_log!("a project's logo changed, and the projects were not told again: {why:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_snapshot_formats_progress_log_and_wakeup() {
        let raw = json!({
            "databaseId": 987654,
            "displayTitle": "Release v2026.12.1",
            "workflowName": "Release",
            "headBranch": "v2026.12.1",
            "status": "in_progress",
            "conclusion": "",
            "url": "https://github.com/tacshi/Leaflet/actions/runs/987654",
            "jobs": [
                { "name": "build-macos", "status": "completed", "conclusion": "success" },
                { "name": "build-windows", "status": "in_progress", "conclusion": "" }
            ]
        });
        let snap = parse_workflow_run(&raw).expect("parses workflow run");
        assert!(!snap.is_completed());
        assert_eq!(snap.summary_line(), "in progress \u{00b7} 1/2 jobs");
        let log = snap.render_log();
        assert!(log.contains("Workflow: Release"));
        assert!(log.contains("- build-macos: completed (success)"));
        assert!(log.contains("- build-windows: in_progress"));

        let done = WorkflowRunSnapshot {
            status: "completed".into(),
            conclusion: "success".into(),
            jobs: vec![
                ("build-macos".into(), "completed".into(), "success".into()),
                ("build-windows".into(), "completed".into(), "success".into()),
            ],
            ..snap
        };
        assert!(done.is_completed() && done.succeeded());
        assert_eq!(done.summary_line(), "Finished (success)");
        let wake = format_workflow_wakeup("Release v2026.12.1", &done, Some("Upload iOS build to App Store"));
        assert!(wake.contains("Background watch finished: Release v2026.12.1 (success)."));
        assert!(wake.contains("All 2 jobs finished cleanly."));
        assert!(wake.contains("Next step you noted: Upload iOS build to App Store"));

        let cancelled = WorkflowRunSnapshot {
            status: "completed".into(),
            conclusion: "cancelled".into(),
            jobs: vec![
                ("build-macos".into(), "completed".into(), "cancelled".into()),
                ("build-windows".into(), "completed".into(), "cancelled".into()),
            ],
            ..done
        };
        let cancelled_wake = format_workflow_wakeup("Release v2026.12.1", &cancelled, None);
        assert!(cancelled_wake.contains("Background watch finished: Release v2026.12.1 (cancelled)."));
        assert!(!cancelled_wake.contains("Failed jobs:"));
        assert!(!cancelled_wake.contains("finished cleanly"));
    }

    #[test]
    fn command_wakeup_distinguishes_timeout_from_normal_exit() {
        let timed_out = format_command_wakeup("cargo test", None, Some(1800), "running 1 test", Some("Check hang"));
        assert!(timed_out.starts_with("Background command timed out after 1800s: cargo test."));
        assert!(timed_out.contains("Recent output:\n```\nrunning 1 test\n```"));
        assert!(timed_out.contains("Next step you noted: Check hang"));

        let failed = format_command_wakeup("cargo test", Some(101), None, "boom", None);
        assert!(failed.starts_with("Background command finished: cargo test failed (exit 101)."));
    }

    #[tokio::test]
    async fn a_watched_command_keeps_its_quotes() {
        let line = if cfg!(windows) { r#"echo "two words""# } else { r#"echo '"two words"'"# };
        let output = in_shell(line).output().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), r#""two words""#);
    }

    #[test]
    fn session_watches_track_and_stop_tasks_cleanly() {
        let watches = SessionWatches::default();
        let sid = SessionId("w-opencode".into());
        let (tx, mut rx) = oneshot::channel();
        watches.insert(
            &sid,
            WatchEntry {
                task: Task {
                    id: "watch-1".into(),
                    name: "Release v2026.12.1".into(),
                    kind: "monitor".into(),
                    state: TaskState::Running,
                    says: "in progress".into(),
                    since_ms: 100,
                    ended_ms: 0,
                    can_stop: true,
                },
                output: PathBuf::from("/tmp/watch-1.log"),
                cancel: Some(tx),
            },
        );
        assert_eq!(watches.tasks_for(&sid).len(), 1);
        assert_eq!(watches.output_path(&sid, "watch-1"), Some(PathBuf::from("/tmp/watch-1.log")));
        assert_eq!(watches.stop_one(&sid, "watch-1").unwrap().state, TaskState::Stopped);
        assert!(watches.stop_one(&sid, "watch-1").is_none());
        assert!(rx.try_recv().is_ok(), "cancel channel fires on stop");
        let after = watches.tasks_for(&sid);
        assert_eq!(after[0].state, TaskState::Stopped);
        assert!(!after[0].can_stop);
    }
}
