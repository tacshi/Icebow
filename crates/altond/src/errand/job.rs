use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use alton_client::{Client, Link, SubscribeMode, Update};
use alton_proto::{
    Call, Choice, ChoiceKind, ErrandState, Event, HostId, JobId, JobShell, JobState, JobStatus, JobSync, RemoteJob,
    Request, SessionId, SessionState, THIS_COMPUTER,
};
use anyhow::{Context, Result, anyhow, bail};
use tokio::sync::{
    Notify,
    broadcast::{self, error::RecvError},
    mpsc, watch,
};

use super::{ALWAYS, LONGEST, NO, Place, REACH, USUAL, YES, brief, door_of, over};
use crate::{
    files::bundle,
    host::{Change, Host},
};

const POLL_WAIT: u64 = 30;

#[derive(Debug, Clone)]
pub(crate) struct AskedJob {
    pub computer: String,
    pub command: String,
    pub folder: Option<String>,
    pub shell: JobShell,
    pub sync: bool,
    pub artifacts: Vec<String>,
    pub timeout_secs: u64,
}

pub(super) struct JobEntry {
    pub session: SessionId,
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

fn door_for(host: &Host, place: &Place) -> alton_client::Host {
    match place {
        Place::Here => alton_client::Host::Here(host.home().to_path_buf()),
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

fn stopped(change: &Change, session: &SessionId) -> bool {
    matches!(change, Change::Shell(Event::Session { session: now, .. }) if now.id == *session && now.state == SessionState::Stopped)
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
        bail!("{computer} does not support agentless remote jobs yet. Update Alton on {computer}.");
    }
    Ok(())
}

async fn prepare_sync(host: &Host, session: &SessionId, door: &alton_client::Host, job_id: &str) -> Result<JobSync> {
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
        let uploaded = alton_client::attach_ids(&door, &to_upload).map_err(anyhow::Error::msg);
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

async fn poll_until_done(
    host: &Host,
    entry: &JobEntry,
    computer: &str,
    there: &Client,
    job: &JobId,
    updates: &mut mpsc::UnboundedReceiver<Update>,
    here: &mut broadcast::Receiver<Change>,
) -> Result<JobStatus> {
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
        entry.now.send_modify(|r| {
            r.tail = status.tail.clone();
            r.cut = status.cut;
            r.exit_code = status.exit_code;
        });
        if matches!(status.state, JobState::Done | JobState::Failed | JobState::Stopped) {
            return Ok(status);
        }
    }
}

async fn fetch_job_files(
    host: &Host,
    session: &SessionId,
    computer: &str,
    there: &Client,
    job: &JobId,
    updates: &mut mpsc::UnboundedReceiver<Update>,
) -> Result<Vec<String>> {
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
        let saved = tokio::task::spawn_blocking(move || alton_client::save(&from, &file.name, &folder)).await?;
        kept.push(saved.map_err(anyhow::Error::msg)?.to_string_lossy().into_owned());
    }
    Ok(kept)
}

pub(super) async fn run(host: Arc<Host>, entry: Arc<JobEntry>, place: Place, computer: String, asked: AskedJob) {
    let failed = |why: anyhow::Error| {
        let why = format!("{why:#}");
        host.step(&entry.session, &brief(&why));
        entry.stands(ErrandState::Failed, why);
    };

    entry.stands(ErrandState::Asking, String::new());
    if let Err(why) = allowed(&host, &entry, &place, &computer, &asked).await {
        return entry.stands(ErrandState::Refused, why);
    }

    let mut here = host.listen();
    if entry.is_cancelled() {
        return failed(anyhow!("The job was stopped."));
    }
    if host.was_stopped(&entry.session) {
        return entry.stands(
            ErrandState::Refused,
            format!("The session that asked was stopped: nothing was run on {computer}."),
        );
    }

    entry.stands(ErrandState::Reaching, format!("Reaching {computer}."));
    let door = door_for(&host, &place);
    let (heard, mut updates) = mpsc::unbounded_channel();
    let there = Client::connect_with(door.clone(), SubscribeMode::None, move |update| drop(heard.send(update)));
    let connect_outcome = tokio::select! {
        biased;
        () = entry.cancel.notified() => Err(anyhow!("The job was stopped.")),
        res = connect_and_check(&computer, &mut updates) => res,
    };
    if let Err(why) = connect_outcome {
        return failed(why);
    }
    if entry.is_cancelled() || host.was_stopped(&entry.session) {
        return failed(anyhow!("The job was stopped."));
    }

    let job_errand_id = entry.now.borrow().id.clone();
    let sync = if asked.sync {
        entry.stands(ErrandState::Working, format!("Syncing repository to {computer}."));
        let sync_outcome = tokio::select! {
            biased;
            () = entry.cancel.notified() => Err(anyhow!("The job was stopped.")),
            res = prepare_sync(&host, &entry.session, &door, &job_errand_id) => res,
        };
        match sync_outcome {
            Ok(sync) => sync,
            Err(why) => return failed(why),
        }
    } else {
        JobSync::None
    };

    if entry.is_cancelled() || host.was_stopped(&entry.session) {
        return failed(anyhow!("The job was stopped."));
    }

    host.step(&entry.session, &format!("Running on {computer}: {}", brief(&asked.command)));
    entry.stands(ErrandState::Working, format!("Running on {computer}: {}", brief(&asked.command)));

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
        return failed(anyhow!("The connection to {computer} went."));
    }

    let remote_job = match wait_started(&computer, &mut updates).await {
        Ok(id) => id,
        Err(why) => return failed(why),
    };
    entry.now.send_modify(|r| r.job = Some(remote_job.clone()));
    if entry.is_cancelled() || host.was_stopped(&entry.session) {
        deliver_stop_job(&there, &remote_job).await;
        return failed(anyhow!("The job was stopped."));
    }

    let status = match poll_until_done(&host, &entry, &computer, &there, &remote_job, &mut updates, &mut here).await {
        Ok(status) => status,
        Err(why) => return failed(why),
    };

    let files = if !status.files.is_empty() {
        match fetch_job_files(&host, &entry.session, &computer, &there, &remote_job, &mut updates).await {
            Ok(files) => files,
            Err(why) => {
                host.step(
                    &entry.session,
                    &format!("Job finished on {computer}, but files could not be fetched: {why}"),
                );
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };

    if !files.is_empty() {
        let what = if files.len() == 1 { "a file".to_owned() } else { format!("{} files", files.len()) };
        host.step(&entry.session, &format!("Brought {what} back from {computer}"));
    }

    let (final_state, says) = match status.state {
        JobState::Done => {
            (ErrandState::Done, format!("Finished on {computer} with exit code {}.", status.exit_code.unwrap_or(0)))
        }
        JobState::Stopped => (ErrandState::Failed, format!("Stopped on {computer}.")),
        _ => (
            ErrandState::Failed,
            status.error.unwrap_or_else(|| format!("Failed on {computer} with exit code {:?}.", status.exit_code)),
        ),
    };
    host.step(&entry.session, &says);
    entry.now.send_modify(|r| {
        r.state = final_state;
        r.exit_code = status.exit_code;
        r.tail = status.tail;
        r.cut = status.cut;
        r.files = files;
        r.says = says;
    });
}

pub(super) async fn wait_for(entry: Arc<JobEntry>, wait: u64) -> RemoteJob {
    let wait = Duration::from_secs(if wait == 0 { USUAL } else { wait.min(LONGEST) });
    let mut now = entry.now.subscribe();
    let done = now.wait_for(|job| over(job.state));
    drop(tokio::time::timeout(wait, done).await);
    entry.now.borrow().clone()
}
