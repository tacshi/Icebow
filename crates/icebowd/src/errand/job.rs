use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_client::{Client, Link, SubscribeMode, Update};
use icebow_proto::{
    Call, Choice, ChoiceKind, ErrandState, Event, HandedFile, HostId, JobId, JobShell, JobState, JobStatus, JobSync,
    RemoteJob, Request, SessionId, SessionState, StepDetail, StepStatus, THIS_COMPUTER,
};
use tokio::{
    sync::{
        Notify,
        broadcast::{self, error::RecvError},
        mpsc, watch,
    },
    time::Instant,
};

use super::{ALWAYS, NO, Place, REACH, YES, door_of, over};
use crate::{
    agent::{cap_step_output, waits_for},
    files::bundle,
    host::{Change, Host, Reply, wait_user_steer},
    machine::time::now_ms,
};

const POLL_WAIT: u64 = 10;
/// How long past [`POLL_WAIT`] a computer may take to answer before it is asked again.
const ANSWERS_WITHIN: Duration = Duration::from_secs(15);
/// How soon a computer is asked again when there was no connection to ask it on.
const ASKS_AGAIN: Duration = Duration::from_secs(5);
/// How long after each time it is told to stop a job a computer is told again, while that runs on.
const STOPS_AGAIN: [Duration; 6] = [
    Duration::from_secs(7),
    Duration::from_secs(10),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
];
/// How long a computer may be out of reach before a job that runs on it is no longer followed.
const SILENT_FOR: Duration = Duration::from_secs(900);
/// How long the other computer may take to say that a job started. An older Icebow there checks
/// the repository out first.
const CONFIRMS_WITHIN: Duration = Duration::from_secs(600);
/// How long the other computer may take to list the files of a job, a dropped connection included.
const LISTS_WITHIN: Duration = Duration::from_secs(120);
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

    /// Ends once the job is called off, also when it was before this was asked.
    async fn when_cancelled(&self) {
        let notified = self.cancel.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !self.is_cancelled() {
            notified.await;
        }
    }

    fn stands(&self, state: ErrandState, says: impl Into<String>) {
        let says = says.into();
        self.now.send_modify(|job| {
            job.state = state;
            job.says = says;
        });
    }
}

pub(super) fn rule_of(place: &Place) -> HostId {
    match place {
        Place::Here => HostId(THIS_COMPUTER.to_owned()),
        Place::There(computer) => computer.id.clone(),
    }
}

pub(super) fn door_for(host: &Host, place: &Place) -> icebow_client::Host {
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
    let rule = rule_of(place);
    if host.unasked(&rule) {
        return Ok(());
    }
    let id = entry.now.borrow().id.clone();
    let req = approval_request(&id, place, computer, asked);
    let reply = tokio::select! {
        biased;
        () = entry.when_cancelled() => {
            return Err(format!("The job was stopped before running on {computer}."));
        }
        // The person has as long as they need: the job is followed in the background.
        reply = host.ask_person(&entry.session, req, Duration::MAX) => reply
            .map_err(|why| format!("The person could not be asked, so nothing was run on {computer}: {why}"))?,
    };
    match reply {
        Reply::Chose(choice) if choice == YES => Ok(()),
        Reply::Chose(choice) if choice == ALWAYS => {
            let _ = host.set_unasked(&rule, true);
            Ok(())
        }
        Reply::Chose(_) => Err(format!("The person said no: nothing was run on {computer}.")),
        Reply::Expired | Reply::Ended => {
            Err(format!("The session ended before the person answered: nothing was run on {computer}."))
        }
    }
}

/// Whether the session that asked was stopped for good, not only until Icebow retries its turn.
fn stopped(change: &Change, session: &SessionId) -> bool {
    matches!(change, Change::Shell(Event::Session { session: now, .. }) if now.id == *session && now.state == SessionState::Stopped && !now.recovering())
}

async fn wait_session_stopped(here: &mut broadcast::Receiver<Change>, host: &Host, session: &SessionId) {
    if host.was_stopped(session) {
        return;
    }
    loop {
        match here.recv().await {
            Ok(change) if stopped(&change, session) => return,
            Ok(_) => {}
            Err(RecvError::Lagged(_)) if host.was_stopped(session) => return,
            Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => std::future::pending::<()>().await,
        }
    }
}

/// Ends once the job is to stop, with why.
async fn called_off(entry: &JobEntry, host: &Host, here: &mut broadcast::Receiver<Change>) -> anyhow::Error {
    tokio::select! {
        biased;
        () = entry.when_cancelled() => anyhow!("The job was stopped."),
        () = wait_session_stopped(here, host, &entry.session) => {
            anyhow!("The job was stopped with the session that asked.")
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
    tokio::task::spawn_blocking(move || pack_and_upload(&repo, &stage, &door))
        .await
        .context("git bundle task failed")?
}

/// A folder the files of one upload are made in, which goes with them.
struct Stage<'a>(&'a Path);

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0);
    }
}

fn pack_and_upload(repo: &Path, stage: &Path, door: &icebow_client::Host) -> Result<JobSync> {
    let stage = Stage(stage);
    let packed = bundle::pack(repo, stage.0)?;
    let mut to_upload: Vec<PathBuf> = vec![packed.bundle.clone()];
    if let Some(patch) = &packed.patch {
        to_upload.push(patch.clone());
    }
    let uploaded = icebow_client::attach_ids(door, &to_upload)
        .map_err(anyhow::Error::msg)
        .context("Could not upload git bundle to the target computer.")?;
    let (bundle_id, bundle_name) = uploaded[0].clone();
    let (patch_id, patch_name) = match uploaded.get(1) {
        Some((id, name)) => (Some(id.clone()), Some(name.clone())),
        None => (None, None),
    };
    Ok(JobSync::GitBundle { bundle_id, bundle_name, patch_id, patch_name, head: packed.head })
}

/// Starts the job `call` describes on `computer`, and gives its id there. Once `is_asked` is set, it may
/// run there even if this never says so.
async fn start_there(
    computer: &str,
    there: &Client,
    call: Call,
    updates: &mut mpsc::UnboundedReceiver<Update>,
    is_asked: &AtomicBool,
) -> Result<JobId> {
    loop {
        // What became of the connection while the repository was sent says nothing of the job.
        while updates.try_recv().is_ok() {}
        if there.ask(call.clone()) {
            is_asked.store(true, Ordering::Relaxed);
            return wait_started(computer, updates).await;
        }
        let back = async {
            while let Some(update) = updates.recv().await {
                if matches!(update, Update::Link(Link::Connected)) {
                    return true;
                }
            }
            false
        };
        if !tokio::time::timeout(REACH, back).await.unwrap_or(false) {
            bail!("The connection to {computer} went before the job could be started.");
        }
    }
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
                Update::Link(_) => {
                    bail!("The connection to {computer} went before it said whether the job started. It may run there.")
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(CONFIRMS_WITHIN, said)
        .await
        .unwrap_or_else(|_| Err(anyhow!("{computer} did not confirm that the job started.")))
}

/// Stops a job on the computer it was given to: now, once it says which job it started, or once it
/// can be reached again.
async fn stop_there(there: Client, job: Option<JobId>, updates: mpsc::UnboundedReceiver<Update>) {
    let stop = |job: &JobId| {
        there.ask(Call::StopJob { job: job.clone() });
    };
    let _ = tokio::time::timeout(SILENT_FOR, until_stopped(stop, job, updates)).await;
}

/// Says to `stop` the job until it ended. One that is named already was told to once.
async fn until_stopped(stop: impl Fn(&JobId), mut job: Option<JobId>, mut updates: mpsc::UnboundedReceiver<Update>) {
    let mut waits = STOPS_AGAIN.iter().chain(STOPS_AGAIN.last().into_iter().cycle());
    let mut next = || Instant::now() + *waits.next().expect("the last one goes on");
    let mut again = job.is_some().then(&mut next);
    loop {
        let runs_on = async {
            match again {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            update = updates.recv() => match update {
                Some(Update::JobStarted(id)) => job = Some(id),
                Some(Update::Link(Link::Connected)) => {}
                Some(Update::JobStatus(status)) if Some(&status.id) == job.as_ref() && ended(status.state) => return,
                Some(Update::Refused(_) | Update::Link(Link::Unpaired)) | None => return,
                _ => continue,
            },
            () = runs_on => {}
        }
        // Where the connection went before the job was named, nothing can name it now.
        let Some(job) = &job else { return };
        stop(job);
        again = Some(next());
    }
}

fn ended(state: JobState) -> bool {
    matches!(state, JobState::Done | JobState::Failed | JobState::Stopped)
}

/// A job started on another computer, as this host reaches it: the computer's name, the
/// connection to it, the job's id there, and what the connection hears.
struct Reached<'a> {
    computer: &'a str,
    there: &'a Client,
    job: &'a JobId,
    updates: &'a mut mpsc::UnboundedReceiver<Update>,
}

impl Reached<'_> {
    /// How the job stands, or nothing when the computer has to be asked again. `lost` is called when
    /// the connection goes, which the client opens again by itself.
    async fn status(&mut self, lost: impl Fn()) -> Result<Option<JobStatus>> {
        let computer = self.computer;
        let asked = self.there.ask(Call::JobStatus { job: self.job.clone(), wait: POLL_WAIT });
        let patience = if asked { Duration::from_secs(POLL_WAIT) + ANSWERS_WITHIN } else { ASKS_AGAIN };
        let said = async {
            loop {
                match self.updates.recv().await.with_context(|| format!("The connection to {computer} went."))? {
                    Update::JobStatus(status) if status.id == *self.job => return Ok(Some(*status)),
                    Update::Refused(why) => bail!("{computer} refused status check: {why}"),
                    Update::Link(Link::Unpaired) => {
                        bail!("{computer} no longer shares its sessions with this computer.")
                    }
                    // What was asked on the connection before this one gets no answer.
                    Update::Link(Link::Connected) => return Ok(None),
                    Update::Link(_) => lost(),
                    _ => {}
                }
            }
        };
        tokio::time::timeout(patience, said).await.unwrap_or(Ok(None))
    }

    async fn files(&mut self) -> Result<(String, Vec<HandedFile>)> {
        let computer = self.computer;
        let call = || Call::JobFiles { job: self.job.clone() };
        self.there.ask(call());
        let said = async {
            loop {
                match self.updates.recv().await.with_context(|| format!("The connection to {computer} went."))? {
                    Update::JobFiles { job: of, from, files } if of == *self.job => return Ok((from, files)),
                    Update::Refused(why) => bail!("{why}"),
                    Update::Link(Link::Unpaired) => {
                        bail!("{computer} no longer shares its sessions with this computer.")
                    }
                    Update::Link(Link::Connected) => drop(self.there.ask(call())),
                    _ => {}
                }
            }
        };
        tokio::time::timeout(LISTS_WITHIN, said).await.context("It did not say which files the job produced.")?
    }
}

async fn poll_until_done(
    entry: &JobEntry,
    reached: &mut Reached<'_>,
    mut on_tail: impl FnMut(&str, bool),
) -> Result<JobStatus> {
    let computer = reached.computer;
    let running = entry.now.borrow().says.clone();
    let mut last_tail = String::new();
    let mut heard = Instant::now();
    loop {
        let lost = || {
            entry.stands(ErrandState::Working, format!("The connection to {computer} went. Trying to reach it again."))
        };
        let Some(status) = reached.status(lost).await? else {
            if heard.elapsed() >= SILENT_FOR {
                bail!(
                    "{computer} has not answered for {} minutes, so the job is no longer followed. It may still run \
                     there, as {}.",
                    SILENT_FOR.as_secs() / 60,
                    reached.job.0
                );
            }
            continue;
        };
        heard = Instant::now();
        if ended(status.state) {
            return Ok(status);
        }
        if entry.now.borrow().says != running {
            entry.stands(ErrandState::Working, running.clone());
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
    let (from, files) = reached.files().await?;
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
    let prepared = async {
        connect_and_check(&computer, &mut updates).await?;
        if !asked.sync {
            return Ok(JobSync::None);
        }
        entry.stands(ErrandState::Working, format!("Syncing repository to {computer}."));
        host.set_job_busy(&entry.session, Some(format!("Syncing repository to {computer}\u{2026}")));
        prepare_sync(&host, &entry.session, &door, &job_errand_id).await
    };
    let prepared = tokio::select! {
        biased;
        why = called_off(&entry, &host, &mut here) => Err(why),
        prepared = prepared => prepared,
    };
    let sync = match prepared {
        Ok(sync) => sync,
        Err(why) => return fail(why, false),
    };

    started_ms.store(now_ms(), Ordering::Relaxed);
    host.step_detail(&entry.session, &label, Some(make_detail(StepStatus::Running, None, false, None)), false);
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
    let is_asked = AtomicBool::new(false);
    let followed = async {
        let job = start_there(&computer, &there, start_call, &mut updates, &is_asked).await?;
        entry.now.send_modify(|r| r.job = Some(job.clone()));
        let mut reached = Reached { computer: &computer, there: &there, job: &job, updates: &mut updates };
        let status = poll_until_done(&entry, &mut reached, |tail, cut| {
            let detail = make_detail(StepStatus::Running, Some(tail.to_owned()), cut, None);
            host.step_detail(&entry.session, &label, Some(detail), true);
        })
        .await?;
        anyhow::Ok((job, status))
    };
    let (remote_job, status) = tokio::select! {
        biased;
        why = called_off(&entry, &host, &mut here) => {
            let job = entry.now.borrow().job.clone();
            let told = job.as_ref().is_none_or(|job| there.ask(Call::StopJob { job: job.clone() }));
            if job.is_some() || is_asked.load(Ordering::Relaxed) {
                tokio::spawn(stop_there(there, job, updates));
            }
            let why = if told {
                why
            } else {
                anyhow!("{why} {computer} cannot be reached now, so it stops the job once it can be.")
            };
            return fail(why, true);
        }
        followed = followed => match followed {
            Ok(followed) => followed,
            Err(why) => return fail(why, true),
        },
    };

    let mut reached = Reached { computer: &computer, there: &there, job: &remote_job, updates: &mut updates };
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
    let wait = waits_for(wait);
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

    /// A job that runs on "Studio PC" for a session here, with a client that has no connection: what
    /// that computer says is put into `updates` by the test.
    struct Played {
        home: PathBuf,
        entry: JobEntry,
        there: Client,
        says: mpsc::UnboundedSender<Update>,
        updates: mpsc::UnboundedReceiver<Update>,
    }

    fn played(name: &str) -> Played {
        let home = std::env::temp_dir().join(format!("icebow-far-job-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let unused = home.join("unused-client-home");
        std::fs::create_dir_all(&unused).unwrap();
        let first = RemoteJob {
            id: "j1".into(),
            computer: "Studio PC".into(),
            job: None,
            state: ErrandState::Working,
            exit_code: None,
            says: "Running on Studio PC.".into(),
            tail: String::new(),
            cut: false,
            files: Vec::new(),
        };
        let entry = JobEntry {
            label: "Run cargo test".into(),
            session: SessionId("w-far-job".into()),
            now: watch::channel(first).0,
            cancel: Notify::new(),
            cancelled: AtomicBool::new(false),
        };
        let there = Client::connect_with(icebow_client::Host::Here(unused), SubscribeMode::None, |_| {});
        let (says, updates) = mpsc::unbounded_channel();
        Played { home, entry, there, says, updates }
    }

    impl Played {
        async fn polled(&mut self) -> Result<JobStatus> {
            let job = JobId("j7-00000000".into());
            let mut reached =
                Reached { computer: "Studio PC", there: &self.there, job: &job, updates: &mut self.updates };
            poll_until_done(&self.entry, &mut reached, |_, _| {}).await
        }
    }

    impl Drop for Played {
        fn drop(&mut self) {
            self.there.close();
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    fn stands(state: JobState) -> Update {
        Update::JobStatus(Box::new(JobStatus {
            id: JobId("j7-00000000".into()),
            state,
            exit_code: (state == JobState::Done).then_some(0),
            tail: String::new(),
            cut: false,
            files: Vec::new(),
            error: None,
        }))
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_that_drops_while_a_job_runs_is_waited_for() {
        let mut played = played("drop");
        let says = played.says.clone();
        let mut now = played.entry.now.subscribe();
        let plays = tokio::spawn(async move {
            says.send(stands(JobState::Running)).unwrap();
            says.send(Update::Link(Link::Lost("The network changed.".into()))).unwrap();
            let told = now.wait_for(|job| job.says.contains("again")).await.unwrap().clone();
            tokio::time::sleep(Duration::from_secs(120)).await;
            says.send(Update::Link(Link::Connecting)).unwrap();
            says.send(Update::Link(Link::Connected)).unwrap();
            says.send(stands(JobState::Done)).unwrap();
            told
        });
        let status = played.polled().await.expect("the job went on there while the link was down");
        assert_eq!((status.state, status.exit_code), (JobState::Done, Some(0)));
        let told = plays.await.unwrap();
        assert_eq!(told.state, ErrandState::Working);
        assert!(told.says.contains("Studio PC"), "{}", told.says);
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_on_a_computer_that_stays_silent_is_given_up_with_its_name() {
        let mut played = played("silent");
        let began = tokio::time::Instant::now();
        let why = format!("{:#}", played.polled().await.unwrap_err());
        assert!(began.elapsed() >= Duration::from_secs(600), "given up after {:?}: {why}", began.elapsed());
        assert!(why.contains("Studio PC") && why.contains("j7-00000000"), "{why}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_files_of_a_job_are_not_waited_for_from_a_computer_that_is_no_longer_paired() {
        let mut played = played("unpaired");
        played.says.send(Update::Link(Link::Unpaired)).unwrap();
        let job = JobId("j7-00000000".into());
        let mut reached =
            Reached { computer: "Studio PC", there: &played.there, job: &job, updates: &mut played.updates };
        let why = format!("{:#}", reached.files().await.unwrap_err());
        assert!(why.contains("Studio PC no longer shares"), "{why}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_that_runs_on_after_it_was_told_to_stop_is_told_again() {
        let Played { says, updates, .. } = &mut played("stop");
        let (told, mut tellings) = mpsc::unbounded_channel();
        let (_, unused) = mpsc::unbounded_channel();
        let job = JobId("j7-00000000".into());
        let updates = std::mem::replace(updates, unused);
        let stop = move |job: &JobId| told.send((job.clone(), Instant::now())).unwrap();
        let stops = tokio::spawn(until_stopped(stop, Some(job.clone()), updates));
        says.send(stands(JobState::Running)).unwrap();
        let mut last = Instant::now();
        for wait in STOPS_AGAIN {
            let told = tokio::time::timeout(2 * wait, tellings.recv()).await;
            let (of, at) = told.expect("it runs on, so it is told again").unwrap();
            assert_eq!((of, at - last), (job.clone(), wait));
            last = at;
            says.send(stands(JobState::Running)).unwrap();
        }
        says.send(stands(JobState::Stopped)).unwrap();
        stops.await.unwrap();
        assert!(tellings.recv().await.is_none(), "it ended");
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_that_was_never_asked_for_is_told_from_one_that_may_run() {
        let mut played = played("unasked");
        let is_asked = AtomicBool::new(false);
        let call = Call::JobStatus { job: JobId("j7-00000000".into()), wait: 0 };
        let started = start_there("Studio PC", &played.there, call, &mut played.updates, &is_asked).await;
        assert!(started.is_err() && !is_asked.load(Ordering::Relaxed));
    }

    #[tokio::test(start_paused = true)]
    async fn a_computer_that_checks_out_a_large_repository_first_may_take_its_time() {
        let (says, mut updates) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(90)).await;
            let _ = says.send(Update::JobStarted(JobId("j7-00000000".into())));
            std::future::pending::<()>().await;
        });
        assert_eq!(wait_started("Studio PC", &mut updates).await.unwrap(), JobId("j7-00000000".into()));
    }

    #[tokio::test]
    async fn a_repository_that_cannot_be_packed_leaves_nothing_behind() {
        let home = std::env::temp_dir().join(format!("icebow-far-job-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        git(&["add", "."]);
        git(&["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-q", "-m", "one"]);
        std::fs::write(repo.join("b.txt"), "two").unwrap();

        let stage = home.join("stage").join("j1");
        // The patch cannot be written where a folder stands, after the whole bundle was.
        std::fs::create_dir_all(stage.join("changes.patch")).unwrap();
        let nowhere = icebow_client::Host::Here(home.join("unused-client-home"));
        pack_and_upload(&repo, &stage, &nowhere).unwrap_err();
        assert!(!stage.exists(), "the bundle stays in {}", stage.display());
        let _ = std::fs::remove_dir_all(&home);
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
