//! Host-managed background watches for any session (especially ACP providers like OpenCode that do
//! not emit native `async_task_*` events or autonomous turn wakeups): watches GitHub Actions
//! workflow/release runs and processes that already run, which the person is never asked about, or
//! runs workspace background commands, which they may be. Streams status and logs into
//! `session.tasks` (keeping the session visibly Working), and automatically wakes the session when
//! the watched job finishes.

mod command;
mod dev_servers;
mod process;
mod under_way;
mod workflow;

use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use icebow_proto::{Saying, SessionId, SessionState, SessionSummary, Task, TaskState};
use serde_json::{Value, json};

pub(super) use self::under_way::SessionWatches;
use self::{
    command::CommandRun,
    process::ProcessRun,
    under_way::{Listed, Watching},
    workflow::WorkflowRun,
};
use super::{
    Busy, Sessions, first_repository,
    gates::{Started, ToRun},
};
use crate::{
    agent::{self, Ask, HostCommand, WatchKind},
    files::Logos,
    host::{asking::Ended, shared::Change},
};

const DEFAULT_WATCH_TIMEOUT_SECS: u64 = 7_200;
const MAX_WATCH_TIMEOUT_SECS: u64 = 14_400;

/// What the agent is woken with once a command or a process it waited for has ended.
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

pub(in crate::host) struct WatchRequest {
    pub name: String,
    pub kind: String,
    pub run_id: Option<u64>,
    pub pid: Option<u64>,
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

impl WatchRequest {
    fn named(&self) -> Option<&str> {
        Some(self.name.trim()).filter(|name| !name.is_empty())
    }

    fn timeout(&self) -> Duration {
        let secs = self.timeout_seconds.unwrap_or(DEFAULT_WATCH_TIMEOUT_SECS);
        Duration::from_secs(secs.clamp(30, MAX_WATCH_TIMEOUT_SECS))
    }

    /// What the agent is told of being woken, to go after what else it is told.
    fn told_of_waking(&self) -> &'static str {
        if self.wake_on_done { " Icebow will wake this session automatically when it finishes." } else { "" }
    }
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

        let kind = WatchKind::of(&req.kind, req.command.as_deref(), req.pid).with_context(|| {
            format!("Unknown watch kind `{}` (use \"workflow\", \"process\" or \"command\").", req.kind.trim())
        })?;
        match kind {
            WatchKind::Workflow => self.watch_workflow(session, req).await,
            WatchKind::Process => self.watch_process(session, req),
            WatchKind::Command => self.run_watched(session, req).await,
        }
    }

    async fn watch_workflow(self: &Arc<Self>, session: &SessionId, req: WatchRequest) -> Result<Value> {
        let folder = first_repository(self.folders(session)?, |folder| folder.join(".git").exists());
        let run = WorkflowRun::find(folder, &req).await?;
        let name = req.named().map_or_else(|| run.name(), str::to_owned);
        let mut answer = run.told(&name);
        let listed = Listed { name: name.clone(), kind: "monitor", says: run.says() };
        let (timeout, on_done, wake_note) = (req.timeout(), req.on_done.clone(), req.told_of_waking());
        let told = format!("Watching workflow run #{} ({name})", answer["run_id"]);
        let id = self
            .begin_watch(session, listed, req.wake_on_done, |watching| run.follow(watching, name, timeout, on_done));
        if answer["told"].is_null() {
            answer["told"] = json!(format!("{told} as `{id}`.{wake_note}"));
        }
        answer["task_id"] = json!(id);
        Ok(answer)
    }

    fn watch_process(self: &Arc<Self>, session: &SessionId, req: WatchRequest) -> Result<Value> {
        let run = ProcessRun::find(req.pid.context("watch_background with kind `process` needs `pid`.")?)?;
        let what = run.what();
        let name = req.named().unwrap_or(&what).to_owned();
        let listed = Listed { name: name.clone(), kind: "monitor", says: what.clone() };
        let (timeout, on_done, wake_note) = (req.timeout(), req.on_done.clone(), req.told_of_waking());
        let id = self
            .begin_watch(session, listed, req.wake_on_done, |watching| run.follow(watching, name, timeout, on_done));
        let told = format!(
            "Watching {what} as `{id}`.{wake_note} Neither its output nor its exit code is seen, so look at what it \
             leaves."
        );
        Ok(json!({ "task_id": id, "status": "running", "told": told }))
    }

    /// Runs a command and watches it, once it may run.
    async fn run_watched(self: &Arc<Self>, session: &SessionId, req: WatchRequest) -> Result<Value> {
        let line = req.command.as_deref().map(str::trim).filter(|line| !line.is_empty());
        let line = line.context("watch_background with kind `command` needs `command`.")?.to_owned();
        let folder = self.dev_server_folder(session, req.cwd.as_deref())?;
        let to_run = ToRun {
            title: format!("Run {} in the background?", req.named().unwrap_or("a command")),
            yes: "Run",
            command: HostCommand { line: line.clone(), folder: folder.clone(), serves: false },
        };
        let of = session.clone();
        self.run_command(session, to_run, move |host| async move {
            let run = CommandRun::start(&line, &folder)?;
            // Without a name, the task is listed by its whole command, and the agent told how it begins.
            let name = req.named().map_or_else(|| line.chars().take(64).collect(), str::to_owned);
            let listed =
                Listed { name: req.named().unwrap_or(&line).to_owned(), kind: "shell", says: "Running".to_owned() };
            let (timeout, on_done, called) = (req.timeout(), req.on_done.clone(), name.clone());
            let id = host
                .begin_watch(&of, listed, req.wake_on_done, |watching| run.follow(watching, called, timeout, on_done));
            let told = format!("Running `{name}` in the background as `{id}`.{}", req.told_of_waking());
            // An agent that is woken when the command ends hears of it soon enough.
            let news = (!req.wake_on_done).then(|| told.clone());
            Ok(Started { answer: json!({ "task_id": id, "status": "running", "told": told }), news })
        })
        .await
    }

    /// Lists a watch among the background tasks of `session` and has `follow` see it to its end, which
    /// wakes the session when it `wakes`: the watch's id.
    fn begin_watch<Following>(
        self: &Arc<Self>,
        session: &SessionId,
        listed: Listed,
        wakes: bool,
        follow: impl FnOnce(Watching) -> Following,
    ) -> String
    where
        Following: Future<Output = ()> + Send + 'static,
    {
        let (host, of) = (Arc::downgrade(self), session.clone());
        let watching = self.watches.begin(session, listed, move |news| {
            let Some(host) = host.upgrade() else { return };
            let _ = host.sync_tasks(&of);
            if let Some(text) = news.filter(|_| wakes) {
                let _ = host.send_automated(&Saying { text, session: Some(of.clone()), ..Saying::default() });
            }
        });
        let id = watching.id().to_owned();
        tokio::spawn(follow(watching));
        id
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
            let path = path.context("What that task printed could not be kept.")?;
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
    fn command_wakeup_distinguishes_timeout_from_normal_exit() {
        let timed_out = format_command_wakeup("cargo test", None, Some(1800), "running 1 test", Some("Check hang"));
        assert!(timed_out.starts_with("Background command timed out after 1800s: cargo test."));
        assert!(timed_out.contains("Recent output:\n```\nrunning 1 test\n```"));
        assert!(timed_out.contains("Next step you noted: Check hang"));

        let failed = format_command_wakeup("cargo test", Some(101), None, "boom", None);
        assert!(failed.starts_with("Background command finished: cargo test failed (exit 101)."));
    }
}
