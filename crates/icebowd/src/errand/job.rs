use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_client::{Client, Link, SubscribeMode, Update};
use icebow_proto::{
    Call, Choice, ChoiceKind, ErrandState, Event, HostId, JobId, JobShell, JobState, JobStatus, JobSync, RemoteJob,
    Request, SessionId, SessionState, StepDetail, StepStatus, THIS_COMPUTER,
};
use tokio::sync::{
    Notify,
    broadcast::{self, error::RecvError},
    mpsc, watch,
};

use super::{ALWAYS, LONGEST, NO, Place, REACH, USUAL, YES, door_of, over};
use crate::{
    agent::cap_step_output,
    files::bundle,
    host::{Change, Host, wait_user_steer},
    machine::time::now_ms,
};

const POLL_WAIT: u64 = 10;
/// How much of the end of what a command printed its step shows, and a waiting agent reads, while
/// it runs. Each change is kept in the timeline, so this stays small.
const LIVE_TAIL: usize = 2 * 1024;
const SUMMARY_MAX_CHARS: usize = 96;
const COMMAND_LABEL_MAX_CHARS: usize = 68;

#[derive(Debug, Clone)]
pub(crate) struct AskedJob {
    pub computer: String,
    pub command: String,
    pub summary: Option<String>,
    pub folder: Option<String>,
    pub shell: JobShell,
    pub sync: bool,
    pub artifacts: Vec<String>,
    pub timeout_secs: u64,
}

fn compact_text(raw: &str, max_chars: usize) -> String {
    let one = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = one.trim().trim_end_matches('.');
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let cut: String = trimmed.chars().take(max_chars).collect();
    let kept = cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept);
    format!("{}\u{2026}", kept.trim_end_matches([',', ';', ':', '.', '|']))
}

fn script_interpreter(command: &str, shell: JobShell) -> &'static str {
    let lower = command.to_ascii_lowercase();
    if lower.contains("python3")
        || lower.contains("python ")
        || lower.contains("python\t")
        || lower.contains("python\n")
        || lower.ends_with("python")
        || lower.contains("python -")
        || lower.contains("import ")
    {
        return "Python";
    }
    if lower.contains("node ") || lower.contains("node -") || lower.contains("| node") {
        return "Node";
    }
    if lower.contains("ruby ") || lower.contains("| ruby") {
        return "Ruby";
    }
    if lower.contains("pwsh")
        || lower.contains("powershell")
        || command.trim_start().starts_with("@'")
        || command.trim_start().starts_with("@\"")
    {
        return "PowerShell";
    }
    match shell {
        JobShell::Powershell => "PowerShell",
        JobShell::Cmd => "batch",
        JobShell::Sh => "shell",
        JobShell::Default => "shell",
    }
}

fn is_inline_script(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.starts_with("@'") || trimmed.starts_with("@\"") || trimmed.contains("\n@'") || trimmed.contains("\n@\"")
    {
        return true;
    }
    if trimmed.contains("<<'") || trimmed.contains("<<\"") || trimmed.contains("<<EOF") || trimmed.contains("<<-") {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    trimmed.contains('\n')
        && (lower.contains("python -c")
            || lower.contains("python3 -c")
            || lower.contains("node -e")
            || lower.starts_with("import ")
            || lower.starts_with("from "))
}

fn is_header_echo(segment: &str) -> bool {
    let lower = segment.trim_start().to_ascii_lowercase();
    lower.starts_with("write-output ") || lower.starts_with("echo ") || lower.starts_with("printf ")
}

fn first_meaningful_segment(command: &str) -> (&str, bool) {
    let mut non_comment_lines = command.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
    let Some(first_line) = non_comment_lines.next() else {
        return ("", false);
    };
    let has_more_lines = non_comment_lines.next().is_some();
    let parts: Vec<&str> = first_line
        .split([';'])
        .flat_map(|p| p.split("&&"))
        .flat_map(|p| p.split("||"))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return (first_line, has_more_lines);
    }
    let chosen_idx = parts.iter().position(|p| !is_header_echo(p)).unwrap_or(0);
    let chosen = parts[chosen_idx];
    let has_more = has_more_lines || chosen_idx + 1 < parts.len();
    if chosen.chars().count() > COMMAND_LABEL_MAX_CHARS
        && let Some((head, _)) = chosen.split_once(" | ")
        && !head.trim().is_empty()
    {
        return (head.trim(), true);
    }
    (chosen, has_more)
}

pub(crate) fn job_label(asked: &AskedJob) -> String {
    if let Some(summary) = asked.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return compact_text(summary, SUMMARY_MAX_CHARS);
    }
    summarize_command(&asked.command, asked.shell)
}

pub(crate) fn summarize_command(command: &str, shell: JobShell) -> String {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return "Run command".to_owned();
    }
    if is_inline_script(trimmed) {
        return format!("Run {} script", script_interpreter(trimmed, shell));
    }
    let (segment, has_more) = first_meaningful_segment(trimmed);
    if segment.is_empty() {
        return "Run command".to_owned();
    }
    let prefix = format!("Run {segment}");
    let compact = compact_text(&prefix, COMMAND_LABEL_MAX_CHARS);
    if has_more && !compact.ends_with('\u{2026}') { format!("{compact}\u{2026}") } else { compact }
}

/// The last whole lines of what a running command printed.
fn latest(tail: &str) -> (String, bool) {
    let (text, cut) = cap_step_output(tail);
    let from = text.ceil_char_boundary(text.len().saturating_sub(LIVE_TAIL));
    if from == 0 {
        return (text, cut);
    }
    let from = text[from..].find('\n').map_or(from, |end| from + end + 1);
    (text[from..].to_owned(), true)
}

pub(super) struct JobEntry {
    pub session: SessionId,
    /// What its step in the timeline says it does.
    pub label: String,
    pub now: watch::Sender<RemoteJob>,
    pub cancel: Notify,
    pub cancelled: AtomicBool,
}

impl JobEntry {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn stands(&self, state: ErrandState, says: impl Into<String>) {
        let says = says.into();
        self.now.send_modify(|job| {
            job.state = state;
            job.says = says;
        });
    }
}

fn rule_of(place: &Place) -> HostId {
    match place {
        Place::Here => HostId(THIS_COMPUTER.to_owned()),
        Place::There(computer) => computer.id.clone(),
    }
}

fn door_for(host: &Host, place: &Place) -> icebow_client::Host {
    match place {
        Place::Here => icebow_client::Host::Here(host.home().to_path_buf()),
        Place::There(computer) => door_of(host, computer),
    }
}

fn approval_request(id: &str, place: &Place, computer: &str, asked: &AskedJob) -> Request {
    let choice = |id: &str, name: String, kind| Choice { id: id.to_owned(), name, kind };
    let title = match place {
        Place::Here => "Run a command on this computer?".to_owned(),
        Place::There(_) => format!("Run a command on {computer}?"),
    };
    let always = match place {
        Place::Here => "Yes, and let agents here run commands on this computer without asking you".to_owned(),
        Place::There(_) => format!("Yes, and let agents on this computer ask {computer} without asking you first"),
    };
    let mut details = asked.command.clone();
    if let Some(folder) = &asked.folder {
        details.push_str(&format!("\n\nFolder: {folder}"));
    }
    if asked.sync {
        details.push_str("\nSync: git bundle + uncommitted changes");
    }
    Request {
        id: format!("job-{id}"),
        title,
        what: Some(details),
        choices: vec![
            choice(YES, "Yes".to_owned(), ChoiceKind::AllowOnce),
            choice(ALWAYS, always, ChoiceKind::AllowAlways),
            choice(NO, "No".to_owned(), ChoiceKind::RejectOnce),
        ],
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    }
}

async fn allowed(host: &Host, entry: &JobEntry, place: &Place, computer: &str, asked: &AskedJob) -> Result<(), String> {
    if entry.is_cancelled() {
        return Err(format!("The job was stopped before asking to run on {computer}."));
    }
    let rule = rule_of(place);
    if host.unasked(&rule) {
        return Ok(());
    }
    let id = entry.now.borrow().id.clone();
    let req = approval_request(&id, place, computer, asked);
    let req_id = req.id.clone();
    struct PendingJobApproval<'a>(&'a Host, &'a SessionId, String);
    impl Drop for PendingJobApproval<'_> {
        fn drop(&mut self) {
            let _ = self.0.expire_approval(self.1, &self.2);
        }
    }
    let _guard = PendingJobApproval(host, &entry.session, req_id);
    let mut answered = host
        .raise(&entry.session, req)
        .map_err(|why| format!("The person could not be asked, so nothing was run on {computer}: {why}"))?;
    let outcome = tokio::select! {
        biased;
        () = entry.cancel.notified() => {
            return Err(format!("The job was stopped before running on {computer}."));
        }
        res = &mut answered => res,
    };
    match outcome.as_deref() {
        Ok(YES) => Ok(()),
        Ok(ALWAYS) => {
            let _ = host.set_unasked(&rule, true);
            Ok(())
        }
        Ok(_) => Err(format!("The person said no: nothing was run on {computer}.")),
        Err(_) => Err(format!("The session ended before the person answered: nothing was run on {computer}.")),
    }
}

/// Whether the session that asked was stopped for good, not only until Icebow retries its turn.
fn stopped(change: &Change, session: &SessionId) -> bool {
    matches!(change, Change::Shell(Event::Session { session: now, .. }) if now.id == *session && now.state == SessionState::Stopped && !now.recovering())
}

async fn wait_session_stopped(here: &mut broadcast::Receiver<Change>, host: &Host, session: &SessionId) {
    loop {
        if host.was_stopped(session) {
            return;
        }
        match here.recv().await {
            Ok(change) if stopped(&change, session) => return,
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => std::future::pending::<()>().await,
        }
    }
}

async fn connect_and_check(computer: &str, updates: &mut mpsc::UnboundedReceiver<Update>) -> Result<()> {
    let mut runs_jobs = false;
    let reached = async {
        loop {
            match updates.recv().await.context("The connection to it went.")? {
                Update::RunsJobs(runs) => runs_jobs = runs,
                Update::Link(Link::Connected) => return Ok(runs_jobs),
                Update::Link(Link::Unpaired) => {
                    bail!("{computer} no longer shares its sessions with this computer.")
                }
                _ => {}
            }
        }
    };
    let late = || anyhow!("{computer} did not answer. It may be asleep, switched off, or on another network.");
    let supported = tokio::time::timeout(REACH, reached).await.unwrap_or_else(|_| Err(late()))?;
    if !supported {
        bail!("{computer} does not support agentless remote jobs yet. Update Icebow on {computer}.");
    }
    Ok(())
}

async fn prepare_sync(host: &Host, session: &SessionId, door: &icebow_client::Host, job_id: &str) -> Result<JobSync> {
    let repo =
        host.shell_folder(Some(session), &[]).context("Could not find the session's working folder to bundle.")?;
    let stage = host.home().join("jobs").join("stage").join(job_id);
    let door = door.clone();
    tokio::task::spawn_blocking(move || -> Result<JobSync> {
        let packed = bundle::pack(&repo, &stage)?;
        let mut to_upload: Vec<PathBuf> = vec![packed.bundle.clone()];
        if let Some(patch) = &packed.patch {
            to_upload.push(patch.clone());
        }
        let uploaded = icebow_client::attach_ids(&door, &to_upload).map_err(anyhow::Error::msg);
        let _ = std::fs::remove_dir_all(&stage);
        let uploaded = uploaded.context("Could not upload git bundle to the target computer.")?;
        let (bundle_id, bundle_name) = uploaded[0].clone();
        let (patch_id, patch_name) = match uploaded.get(1) {
            Some((id, name)) => (Some(id.clone()), Some(name.clone())),
            None => (None, None),
        };
        Ok(JobSync::GitBundle { bundle_id, bundle_name, patch_id, patch_name, head: packed.head })
    })
    .await
    .context("git bundle task failed")?
}

async fn wait_started(computer: &str, updates: &mut mpsc::UnboundedReceiver<Update>) -> Result<JobId> {
    let said = async {
        loop {
            match updates.recv().await.with_context(|| format!("The connection to {computer} went."))? {
                Update::JobStarted(id) => return Ok(id),
                Update::Refused(why) => bail!("{computer} would not start the job: {why}"),
                Update::Link(Link::Unpaired) => {
                    bail!("{computer} no longer shares its sessions with this computer.")
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(REACH, said)
        .await
        .unwrap_or_else(|_| Err(anyhow!("{computer} did not confirm that the job started.")))
}

async fn deliver_stop_job(there: &Client, job: &JobId) {
    let asker = there.asker();
    let call = Call::StopJob { job: job.clone() };
    let _ = tokio::task::spawn_blocking(move || asker.ask(call, Duration::from_secs(3))).await;
}

/// A job started on another computer, as this host reaches it: the computer's name, the
/// connection to it, the job's id there, and what the connection hears.
struct Reached<'a> {
    computer: &'a str,
    there: &'a Client,
    job: &'a JobId,
    updates: &'a mut mpsc::UnboundedReceiver<Update>,
}

async fn poll_until_done(
    host: &Host,
    entry: &JobEntry,
    reached: &mut Reached<'_>,
    here: &mut broadcast::Receiver<Change>,
    mut on_tail: impl FnMut(&str, bool),
) -> Result<JobStatus> {
    let Reached { computer, there, job, updates } = reached;
    let (computer, there, job) = (*computer, *there, *job);
    let mut last_tail = String::new();
    loop {
        if entry.is_cancelled() {
            deliver_stop_job(there, job).await;
            bail!("The job was stopped.");
        }
        if host.was_stopped(&entry.session) {
            deliver_stop_job(there, job).await;
            bail!("The job was stopped with the session that asked.");
        }
        if !there.ask(Call::JobStatus { job: job.clone(), wait: POLL_WAIT }) {
            bail!("The connection to {computer} went.");
        }
        let poll_timeout = tokio::time::sleep(Duration::from_secs(POLL_WAIT + 15));
        tokio::pin!(poll_timeout);
        let status = loop {
            tokio::select! {
                biased;
                () = entry.cancel.notified() => {
                    deliver_stop_job(there, job).await;
                    bail!("The job was stopped.");
                }
                change = here.recv() => {
                    let called_off = match change {
                        Ok(change) => stopped(&change, &entry.session),
                        Err(RecvError::Lagged(_)) => host.was_stopped(&entry.session),
                        Err(RecvError::Closed) => bail!("This computer\u{2019}s host is stopping."),
                    };
                    if called_off {
                        deliver_stop_job(there, job).await;
                        bail!("The job was stopped with the session that asked.");
                    }
                }
                update = updates.recv() => match update.with_context(|| format!("The connection to {computer} went."))? {
                    Update::JobStatus(status) if status.id == *job => break *status,
                    Update::Refused(why) => bail!("{computer} refused status check: {why}"),
                    Update::Link(Link::Unpaired) => {
                        bail!("{computer} no longer shares its sessions with this computer.")
                    }
                    _ => {}
                },
                () = &mut poll_timeout => bail!("{computer} did not answer while running the job."),
            }
        };
        if matches!(status.state, JobState::Done | JobState::Failed | JobState::Stopped) {
            return Ok(status);
        }
        let (tail, cut) = latest(&status.tail);
        let cut = cut || status.cut;
        if !tail.trim().is_empty() && tail != last_tail {
            last_tail.clone_from(&tail);
            on_tail(&tail, cut);
            entry.now.send_modify(|r| {
                r.tail = tail;
                r.cut = cut;
            });
        }
    }
}

async fn fetch_job_files(host: &Host, session: &SessionId, reached: &mut Reached<'_>) -> Result<Vec<String>> {
    let Reached { computer, there, job, updates } = reached;
    let (computer, there, job) = (*computer, *there, *job);
    if !there.ask(Call::JobFiles { job: job.clone() }) {
        bail!("The connection to {computer} went.");
    }
    let said = async {
        loop {
            match updates.recv().await {
                Some(Update::JobFiles { job: of, from, files }) if of == *job => return Ok((from, files)),
                Some(Update::Refused(why)) => bail!("{why}"),
                Some(_) => {}
                None => bail!("The connection to {computer} went."),
            }
        }
    };
    let (from, files) =
        tokio::time::timeout(REACH, said).await.context("It did not say which files the job produced.")??;
    let inbox = host.inbox(session)?;
    let mut kept = Vec::new();
    for file in files {
        let (from, folder) = (from.clone(), inbox.clone());
        let saved = tokio::task::spawn_blocking(move || icebow_client::save(&from, &file.name, &folder)).await?;
        kept.push(saved.map_err(anyhow::Error::msg)?.to_string_lossy().into_owned());
    }
    Ok(kept)
}

pub(super) async fn run(host: Arc<Host>, entry: Arc<JobEntry>, place: Place, computer: String, asked: AskedJob) {
    let job_errand_id = entry.now.borrow().id.clone();
    let step_id = format!("job-{job_errand_id}");
    let label = entry.label.clone();
    let started_ms = AtomicU64::new(0);
    let make_detail = |status: StepStatus, output: Option<String>, cut: bool, exit_code: Option<i32>| StepDetail {
        id: step_id.clone(),
        status,
        kind: Some(icebow_proto::StepKind::Command),
        computer: Some(computer.clone()),
        command: Some(asked.command.clone()),
        cwd: asked.folder.clone(),
        output,
        cut,
        exit_code,
        file: None,
        subagent: None,
        prompt: None,
        tool: None,
        started_ms: Some(started_ms.load(Ordering::Relaxed)).filter(|ms| *ms > 0),
        finished_ms: (status != StepStatus::Running).then(now_ms),
    };
    let mut step_emitted = false;
    let fail = |why: anyhow::Error, emitted: bool| {
        let why = format!("{why:#}");
        let (capped, was_cut) = cap_step_output(&why);
        let detail = make_detail(StepStatus::Failed, (!capped.is_empty()).then_some(capped), was_cut, None);
        host.step_detail(&entry.session, &label, Some(detail), emitted);
        host.set_job_busy(&entry.session, None);
        entry.stands(ErrandState::Failed, why);
    };

    entry.stands(ErrandState::Asking, String::new());
    if let Err(why) = allowed(&host, &entry, &place, &computer, &asked).await {
        return entry.stands(ErrandState::Refused, why);
    }

    let mut here = host.listen();
    if entry.is_cancelled() {
        return fail(anyhow!("The job was stopped."), step_emitted);
    }
    if host.was_stopped(&entry.session) {
        return entry.stands(
            ErrandState::Refused,
            format!("The session that asked was stopped: nothing was run on {computer}."),
        );
    }

    entry.stands(ErrandState::Reaching, format!("Reaching {computer}."));
    host.set_job_busy(&entry.session, Some(format!("Connecting to {computer}\u{2026}")));
    let door = door_for(&host, &place);
    let (heard, mut updates) = mpsc::unbounded_channel();
    let there = Client::connect_with(door.clone(), SubscribeMode::None, move |update| drop(heard.send(update)));
    let connect_outcome = tokio::select! {
        biased;
        () = entry.cancel.notified() => Err(anyhow!("The job was stopped.")),
        () = wait_session_stopped(&mut here, &host, &entry.session) => {
            Err(anyhow!("The job was stopped with the session that asked."))
        }
        res = connect_and_check(&computer, &mut updates) => res,
    };
    if let Err(why) = connect_outcome {
        return fail(why, step_emitted);
    }
    if entry.is_cancelled() || host.was_stopped(&entry.session) {
        return fail(anyhow!("The job was stopped."), step_emitted);
    }

    let sync = if asked.sync {
        entry.stands(ErrandState::Working, format!("Syncing repository to {computer}."));
        host.set_job_busy(&entry.session, Some(format!("Syncing repository to {computer}\u{2026}")));
        let sync_outcome = tokio::select! {
            biased;
            () = entry.cancel.notified() => Err(anyhow!("The job was stopped.")),
            () = wait_session_stopped(&mut here, &host, &entry.session) => {
                Err(anyhow!("The job was stopped with the session that asked."))
            }
            res = prepare_sync(&host, &entry.session, &door, &job_errand_id) => res,
        };
        match sync_outcome {
            Ok(sync) => sync,
            Err(why) => return fail(why, step_emitted),
        }
    } else {
        JobSync::None
    };

    if entry.is_cancelled() || host.was_stopped(&entry.session) {
        return fail(anyhow!("The job was stopped."), step_emitted);
    }

    started_ms.store(now_ms(), Ordering::Relaxed);
    host.step_detail(&entry.session, &label, Some(make_detail(StepStatus::Running, None, false, None)), false);
    step_emitted = true;
    host.set_job_busy(&entry.session, None);
    entry.stands(ErrandState::Working, format!("Running on {computer}: {label}"));

    let start_call = Call::StartJob {
        command: asked.command.clone(),
        folder: asked.folder.clone(),
        shell: asked.shell,
        sync,
        env: BTreeMap::new(),
        artifacts: asked.artifacts.clone(),
        timeout_secs: asked.timeout_secs,
    };
    if !there.ask(start_call) {
        return fail(anyhow!("The connection to {computer} went."), step_emitted);
    }

    let remote_job = match wait_started(&computer, &mut updates).await {
        Ok(id) => id,
        Err(why) => return fail(why, step_emitted),
    };
    entry.now.send_modify(|r| r.job = Some(remote_job.clone()));
    if entry.is_cancelled() || host.was_stopped(&entry.session) {
        deliver_stop_job(&there, &remote_job).await;
        return fail(anyhow!("The job was stopped."), step_emitted);
    }

    let mut reached = Reached { computer: &computer, there: &there, job: &remote_job, updates: &mut updates };
    let status = match poll_until_done(&host, &entry, &mut reached, &mut here, |tail, cut| {
        let detail = make_detail(StepStatus::Running, Some(tail.to_owned()), cut, None);
        host.step_detail(&entry.session, &label, Some(detail), true);
    })
    .await
    {
        Ok(status) => status,
        Err(why) => return fail(why, step_emitted),
    };

    let need_fetch = !status.files.is_empty() && (!asked.artifacts.is_empty() || status.cut);
    let mut fetch_error: Option<String> = None;
    let files = if need_fetch {
        match fetch_job_files(&host, &entry.session, &mut reached).await {
            Ok(files) => files,
            Err(why) => {
                fetch_error = Some(format!("Files could not be fetched from {computer}: {why}"));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };

    let requested_log = asked.artifacts.iter().any(|pat| pat.contains("output.log"));
    let user_artifacts: Vec<String> = if asked.artifacts.is_empty() {
        Vec::new()
    } else {
        files
            .iter()
            .filter_map(|path| std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|name| requested_log || name != "output.log")
            .collect()
    };

    let (final_state, step_status, says) = match status.state {
        JobState::Done => {
            let code = status.exit_code.unwrap_or(0);
            let step_status = if code == 0 { StepStatus::Done } else { StepStatus::Failed };
            (ErrandState::Done, step_status, format!("Finished on {computer} with exit code {code}."))
        }
        JobState::Stopped => (ErrandState::Failed, StepStatus::Failed, format!("Stopped on {computer}.")),
        _ => (
            ErrandState::Failed,
            StepStatus::Failed,
            status
                .error
                .clone()
                .unwrap_or_else(|| format!("Failed on {computer} with exit code {:?}.", status.exit_code)),
        ),
    };

    let (mut output, mut was_cut) = if status.tail.trim().is_empty() {
        (None, false)
    } else {
        let (capped, cut) = cap_step_output(&status.tail);
        ((!capped.is_empty()).then_some(capped), cut)
    };
    if output.is_none() && step_status == StepStatus::Failed {
        let fallback = status.error.as_deref().unwrap_or(&says);
        let (capped, cut) = cap_step_output(fallback);
        output = (!capped.is_empty()).then_some(capped);
        was_cut |= cut;
    }
    if let Some(err) = fetch_error {
        match &mut output {
            Some(existing) => {
                existing.push_str("\n\n");
                existing.push_str(&err);
            }
            None => output = Some(err),
        }
    }

    let detail = make_detail(step_status, output, status.cut || was_cut, status.exit_code);
    host.step_detail(&entry.session, &label, Some(detail), true);

    if !user_artifacts.is_empty() {
        let what = if user_artifacts.len() == 1 {
            user_artifacts[0].clone()
        } else {
            format!("{} files", user_artifacts.len())
        };
        host.step(&entry.session, &format!("Brought {what} back from {computer}"));
    }

    entry.now.send_modify(|r| {
        r.state = final_state;
        r.exit_code = status.exit_code;
        r.tail = status.tail;
        r.cut = status.cut;
        r.files = files;
        r.says = says;
    });
}

pub(super) async fn wait_for(
    entry: Arc<JobEntry>,
    wait: u64,
    mut changes: Option<broadcast::Receiver<Change>>,
    pending_steer: bool,
) -> (RemoteJob, bool) {
    let wait = Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
    let mut now = entry.now.subscribe();
    {
        let job = entry.now.borrow().clone();
        if over(job.state) {
            return (job, false);
        }
        if pending_steer {
            return (job, true);
        }
    }
    let mut interrupted_by_user = false;
    let sleep = tokio::time::sleep(wait);
    tokio::pin!(sleep);
    tokio::select! {
        biased;
        _ = now.wait_for(|job| over(job.state)) => {}
        () = async {
            if let Some(rx) = changes.as_mut() {
                wait_user_steer(rx, &entry.session).await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {
            interrupted_by_user = true;
        }
        () = &mut sleep => {}
    }
    let job = entry.now.borrow().clone();
    (job, interrupted_by_user && !over(entry.now.borrow().state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(command: &str, summary: Option<&str>, shell: JobShell) -> AskedJob {
        AskedJob {
            computer: "ROCKYPC".into(),
            command: command.into(),
            summary: summary.map(str::to_owned),
            folder: None,
            shell,
            sync: false,
            artifacts: Vec::new(),
            timeout_secs: 60,
        }
    }

    #[test]
    fn job_label_prefers_explicit_summary_and_cleans_whitespace() {
        let req = asked("Get-ChildItem ...", Some("  Inspect host logs.  "), JobShell::Powershell);
        assert_eq!(job_label(&req), "Inspect host logs");
    }

    #[test]
    fn summarize_command_condenses_inline_scripts_and_chained_commands() {
        let py_herestring = "@'\nimport sqlite3, os, json\ndb = sqlite3.connect('state.sqlite')\n'@ | python -";
        assert_eq!(summarize_command(py_herestring, JobShell::Powershell), "Run Python script");

        let bash_heredoc = "python3 - <<'EOF'\nprint('hi')\nEOF";
        assert_eq!(summarize_command(bash_heredoc, JobShell::Sh), "Run Python script");

        let header_then_cmd = r#"Write-Output "=== host.log ==="; Get-Content "$env:USERPROFILE\.icebow\host.log" -Tail 100; python -c "x""#;
        let label = summarize_command(header_then_cmd, JobShell::Powershell);
        assert!(label.starts_with("Run Get-Content"), "label: {label}");
        assert!(label.ends_with('\u{2026}'), "label: {label}");
        assert!(label.chars().count() <= COMMAND_LABEL_MAX_CHARS + 2, "label: {label}");

        let piped = r#"Get-ChildItem "$env:USERPROFILE\.icebow" -ErrorAction SilentlyContinue | Select-Object Name, LastWriteTime; Get-Content foo"#;
        let piped_label = summarize_command(piped, JobShell::Powershell);
        assert!(piped_label.starts_with("Run Get-ChildItem"), "label: {piped_label}");
        assert!(!piped_label.contains("Select-Object"), "label: {piped_label}");

        assert_eq!(summarize_command("cargo test -p icebowd", JobShell::Default), "Run cargo test -p icebowd");
    }

    #[test]
    fn a_running_commands_output_is_cut_to_its_last_whole_lines() {
        assert_eq!(latest("Compiling icebow\n"), ("Compiling icebow".to_owned(), false));
        let long: String = (0..1_000).map(|n| format!("Compiling crate-{n:04}\n")).collect();
        let (tail, cut) = latest(&long);
        assert!(cut && tail.len() <= LIVE_TAIL, "{} bytes", tail.len());
        assert!(tail.starts_with("Compiling crate-") && tail.ends_with("Compiling crate-0999"), "{tail}");
    }

    #[tokio::test]
    async fn wait_for_yields_immediately_when_the_person_steers_the_session() {
        let session = SessionId("w-steer-job".into());
        let initial = RemoteJob {
            id: "j1".into(),
            computer: "ROCKYPC".into(),
            job: None,
            state: ErrandState::Reaching,
            exit_code: None,
            says: "Reaching ROCKYPC.".into(),
            tail: String::new(),
            cut: false,
            files: Vec::new(),
        };
        let entry = Arc::new(JobEntry {
            label: "Run cargo test".into(),
            session: session.clone(),
            now: watch::channel(initial).0,
            cancel: Notify::new(),
            cancelled: AtomicBool::new(false),
        });
        let (tx, rx) = broadcast::channel::<Change>(8);
        let waiter = tokio::spawn(wait_for(Arc::clone(&entry), 30, Some(rx), false));
        tokio::task::yield_now().await;
        // Steering another session must not interrupt this wait.
        let _ = tx.send(Change::UserSteered { session: SessionId("w-other".into()) });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished(), "steer on another session must not wake this job wait");

        let _ = tx.send(Change::UserSteered { session });
        let (job, interrupted) = tokio::time::timeout(Duration::from_secs(1), waiter).await.unwrap().unwrap();
        assert!(interrupted, "user steer on owning session must wake wait_for immediately");
        assert_eq!(job.state, ErrandState::Reaching, "job itself must stay alive and not be cancelled");
        assert!(!entry.is_cancelled());
    }

    #[tokio::test]
    async fn wait_for_yields_immediately_when_steer_was_already_pending_on_entry() {
        let session = SessionId("w-steer-entry".into());
        let initial = RemoteJob {
            id: "j2".into(),
            computer: "ROCKYPC".into(),
            job: None,
            state: ErrandState::Working,
            exit_code: None,
            says: "Running on ROCKYPC.".into(),
            tail: String::new(),
            cut: false,
            files: Vec::new(),
        };
        let entry = Arc::new(JobEntry {
            label: "Run cargo test".into(),
            session,
            now: watch::channel(initial).0,
            cancel: Notify::new(),
            cancelled: AtomicBool::new(false),
        });
        let (_tx, rx) = broadcast::channel::<Change>(8);
        let (job, interrupted) =
            tokio::time::timeout(Duration::from_secs(1), wait_for(Arc::clone(&entry), 30, Some(rx), true))
                .await
                .expect("pending steer on entry must return immediately");
        assert!(interrupted, "must report interrupted_by_user when steer was already pending");
        assert_eq!(job.state, ErrandState::Working);
        assert!(!entry.is_cancelled());

        // If the job is already finished on entry, return the result instead of interrupted_by_user.
        entry.stands(ErrandState::Done, "Finished.");
        let (done_job, done_interrupted) =
            tokio::time::timeout(Duration::from_secs(1), wait_for(Arc::clone(&entry), 30, None, true))
                .await
                .expect("completed job must return immediately");
        assert!(!done_interrupted);
        assert_eq!(done_job.state, ErrandState::Done);
    }
}
