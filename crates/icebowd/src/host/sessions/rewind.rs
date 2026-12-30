//! Going back to a message: the agent forgets what came after it, the conversation is taken back to
//! it, and, when asked for, so are the files the turns taken out changed.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, atomic::Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{Saying, SessionId, SessionState};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::Sessions;
use crate::{
    agent::Ask,
    files,
    host::shared::{Change, Screen},
};

const REWINDING: Duration = Duration::from_secs(120);

type Outcome = oneshot::Sender<Result<(), String>>;

/// A session on its way back to a message, kept until its files are back too: it takes nothing else
/// meanwhile.
pub(super) struct PendingRewind {
    operation: u64,
    to: u64,
    /// Taken as the agent answers.
    done: Option<Outcome>,
}

/// The sessions on their way back to a message.
#[derive(Clone, Default)]
pub(super) struct Rewinds(Arc<Mutex<HashMap<SessionId, PendingRewind>>>);

impl Rewinds {
    pub(super) fn all(&self) -> MutexGuard<'_, HashMap<SessionId, PendingRewind>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Hands over who to tell that the agent answered the rewind `operation`, and the message it went
    /// back to: none when that is not the one going on, or it was answered before.
    pub(super) fn answered(&self, session: &SessionId, operation: u64) -> Option<(u64, Outcome)> {
        let mut all = self.all();
        let rewind = all.get_mut(session).filter(|rewind| rewind.operation == operation)?;
        Some((rewind.to, rewind.done.take()?))
    }

    /// Lets the session go on once the rewind `operation` is over, if that one is still going.
    pub(super) fn over(&self, session: &SessionId, operation: u64) {
        let mut all = self.all();
        if all.get(session).is_some_and(|rewind| rewind.operation == operation) {
            all.remove(session);
        }
    }
}

/// The folders whose files Icebow is changing for a person, as it commits, discards or goes back.
#[derive(Clone, Default)]
pub(super) struct FileLocks(Arc<Mutex<Vec<PathBuf>>>);

impl FileLocks {
    pub(super) fn all(&self) -> MutexGuard<'_, Vec<PathBuf>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Keeps folders from being changed by anyone else through Icebow, or tidied away, until dropped.
pub(in crate::host) struct FileLock {
    locks: FileLocks,
    folders: Vec<PathBuf>,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let mut all = self.locks.all();
        for folder in &self.folders {
            if let Some(at) = all.iter().position(|locked| locked == folder) {
                all.swap_remove(at);
            }
        }
    }
}

/// The files a rewind puts back: in each repository, what each turn taken out did there.
struct FilesBack {
    repositories: Vec<files::Repository>,
    _lock: FileLock,
}

impl Sessions {
    /// Goes back to the message `to`, with the files too for `files`, and goes on with `then`, once
    /// for each `once` key it carries.
    pub(in crate::host) async fn rewind(
        self: &Arc<Self>,
        session: &SessionId,
        to: u64,
        then: Option<Saying>,
        files: bool,
        screen: Screen,
    ) -> Result<Value> {
        let once = then.as_ref().and_then(|then| then.once.clone());
        let sessions = Arc::clone(self);
        let session = session.clone();
        self.said_once
            .take(once.as_deref(), async move { sessions.rewind_now(&session, to, then, files, screen).await })
            .await
    }

    async fn rewind_now(
        self: &Arc<Self>,
        session: &SessionId,
        to: u64,
        then: Option<Saying>,
        files: bool,
        screen: Screen,
    ) -> Result<Value> {
        self.store().stays_here(session)?;
        let back = if files { Some(self.files_back(session, to).await?) } else { None };
        let (done, outcome) = oneshot::channel();
        let operation = self.starts.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = self.rewinds.all();
            if pending.contains_key(session) {
                bail!("This session is already going back to a message.")
            }
            let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
            if matches!(known.state, SessionState::Running | SessionState::Waiting) {
                bail!("It is still working. Stop it first, or wait for it to finish.")
            }
            if known.archived {
                bail!("This session is archived. Bring it back first.")
            }
            self.forget_recovery(session);
            let point = self.store().point(session, to)?.filter(|point| point.rewind);
            let cursor = point.context("Its agent cannot go back to that message.")?.cursor;
            let told = self.store().told_projects(session, Some(to))?;
            let turn = known.turns;
            pending.insert(session.clone(), PendingRewind { operation, to, done: Some(done) });
            if let Err(why) = self.hand(session, turn, Ask::Rewind { turn, operation, cursor, told }, None) {
                pending.remove(session);
                return Err(why);
            }
        }
        // Followed to its end whoever waits: an agent that answers late still gets its files back.
        let (sessions, rewound) = (Arc::clone(self), session.clone());
        let mut following = tokio::spawn(async move {
            let _over = Over { rewinds: sessions.rewinds.clone(), session: rewound.clone(), operation };
            let Ok(answered) = outcome.await else { bail!("The agent stopped before it confirmed the rewind.") };
            answered.map_err(|why| anyhow!(why))?;
            match back {
                Some(back) => sessions.put_files_back(&rewound, to, operation, back).await.map(Some),
                None => Ok(None),
            }
        });
        let Ok(followed) = tokio::time::timeout(REWINDING, &mut following).await else {
            let session = session.clone();
            tokio::spawn(async move {
                if let Ok(Err(why)) = following.await {
                    crate::host_log!("the late rewind of {} failed: {why:#}", session.0);
                }
            });
            bail!("The agent has not confirmed the rewind yet. It goes back as soon as it does.")
        };
        let count = followed??;
        match then {
            Some(said) => Ok(self.send(&Saying { session: Some(session.clone()), ..said }, screen)?.answer()),
            None => Ok(count.map_or(Value::Null, |files| json!({ "files": files }))),
        }
    }

    /// What going back to the message `to` puts back, looked for before the agent forgets anything:
    /// it refuses when no snapshot is left from then, or another session is working in those folders,
    /// which are locked from then on.
    async fn files_back(&self, session: &SessionId, to: u64) -> Result<FilesBack> {
        let kept = self.store().kept_from(session, to)?;
        let mut repositories: Vec<files::Repository> = Vec::new();
        for turn in kept {
            let span = files::Span { before: turn.before, after: turn.after };
            match repositories.iter_mut().find(|repository| repository.folder == turn.path) {
                Some(repository) => repository.spans.push(span),
                None => repositories.push(files::Repository { folder: turn.path, spans: vec![span] }),
            }
        }
        let (repositories, all_there) = tokio::task::spawn_blocking(move || {
            let there = |repository: &files::Repository| {
                let mut snapshots = repository.spans.iter().flat_map(|span| [Some(&span.before), span.after.as_ref()]);
                snapshots.all(|kept| kept.is_none_or(|kept| files::has_snapshot(&repository.folder, kept)))
            };
            let all_there = !repositories.is_empty() && repositories.iter().all(there);
            (repositories, all_there)
        })
        .await?;
        if !all_there {
            bail!("Icebow has no copy of the files from that message. You can still take only the conversation back.")
        }
        let lock = self.lock_files(repositories.iter().map(|repository| repository.folder.clone()).collect())?;
        Ok(FilesBack { repositories, _lock: lock })
    }

    /// Locks `folders` for a change of their files, unless a session is working in one, as they would
    /// change under it, or they are locked already.
    pub(in crate::host) fn lock_files(&self, folders: Vec<PathBuf>) -> Result<FileLock> {
        self.no_one_works_in(&folders)?;
        let mut locked = self.file_locks.all();
        if let Some(folder) = folders.iter().find(|folder| overlaps(folder, &locked)) {
            bail!("Icebow is still changing files in {}. Try again in a moment.", folder.display())
        }
        locked.extend(folders.iter().cloned());
        drop(locked);
        Ok(FileLock { locks: self.file_locks.clone(), folders })
    }

    fn no_one_works_in(&self, folders: &[PathBuf]) -> Result<()> {
        let busy = self.store().active_folders()?;
        if let Some(folder) = folders.iter().find(|folder| overlaps(folder, &busy)) {
            bail!("Another session is working in {}. Wait for it to finish first.", folder.display())
        }
        Ok(())
    }

    async fn put_files_back(&self, session: &SessionId, to: u64, operation: u64, back: FilesBack) -> Result<u32> {
        let half = |why: anyhow::Error| anyhow!("The conversation went back, but the files did not: {why:#}");
        // One may have begun while the agent was answering.
        let folders: Vec<PathBuf> = back.repositories.iter().map(|repository| repository.folder.clone()).collect();
        self.no_one_works_in(&folders).map_err(half)?;
        let scratch = self.shared.home().join("tmp");
        let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        let name = format!("refs/icebow/turns/{}/rewound/{at}-{operation}", session.0);
        let forge = Arc::clone(&self.forge);
        let merged = self.store().merged_pr_heads(session).unwrap_or_default();
        let (count, work) = tokio::task::spawn_blocking(move || {
            let count = files::put_back(&scratch, &back.repositories, &name)?;
            let work = |folder: &PathBuf| files::git_work(folder, forge.detect_remote(folder).is_some(), &merged);
            anyhow::Ok((count, folders.iter().filter_map(work).collect::<Vec<_>>()))
        })
        .await?
        .map_err(half)?;
        let mut store = self.store();
        let events = [store.took_back(session, to)?, store.set_git_work(session, &work)?];
        drop(store);
        events.into_iter().flatten().for_each(|event| self.tell(Change::Shell(event)));
        Ok(count)
    }
}

/// Whether `folder` is one of `others`, in one, or holds one.
fn overlaps(folder: &Path, others: &[PathBuf]) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let here = real(folder);
    others.iter().map(|other| real(other)).any(|there| there.starts_with(&here) || here.starts_with(&there))
}

/// Ends the rewind when dropped, however it went.
struct Over {
    rewinds: Rewinds,
    session: SessionId,
    operation: u64,
}

impl Drop for Over {
    fn drop(&mut self) {
        self.rewinds.over(&self.session, self.operation);
    }
}
