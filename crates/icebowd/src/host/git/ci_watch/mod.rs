//! What follows a push a turn made, and rich pull request watching:
//! - For pushes to trunk: offers to watch CI.
//! - For feature branches: follows open PR checks or offers to open a PR.
//! - For watched PRs: polls a single batched GraphQL snapshot for CI failures, checks awaiting
//!   approval, merge conflicts, new review comments, and ready-to-merge state. On PRs authored by
//!   the viewer or created/pushed by the session, merge conflicts auto-wake automatically and CI
//!   failures auto-wake up to [`PR_WATCH_CI_FIX_WAKE_LIMIT`] attempts (or [`PR_WATCH_WAKE_LIMIT`]
//!   when `auto_wake` is opted in) before falling back to a one-tap Fix CI offer card; PRs linked
//!   for review and review comments surface offer cards by default unless `auto_wake` is opted in.
//! - For a watched PR the person agreed to merge once checks pass: merges it then ([`auto_merge`]).

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use icebow_proto::SessionId;
use tokio::sync::Notify;

mod auto_merge;
mod badge;
mod evaluate;
mod linking;
mod poll;

pub(in crate::host) use self::auto_merge::Merge;
pub(crate) use self::evaluate::PR_WATCH_PROMPT_PREFIX;
use crate::{
    files::{
        self,
        forge::{ForgeRegistry, PullRef},
    },
    host::shared::{Change, Shared},
    store::Store,
};

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub(in crate::host) enum CiHook {
    Failed { session: SessionId, pr: Option<u64>, failed: Vec<String>, url: String, head_sha: String },
    Passed { session: SessionId, pr: Option<u64>, branch: String, head_sha: String },
    PrMerged { session: SessionId, pr: u64, head_sha: String },
    PrClosed { session: SessionId, pr: u64 },
}

pub(in crate::host) struct CiWatch {
    shared: Arc<Shared>,
    forge: Arc<ForgeRegistry>,
    remotes: Mutex<HashMap<(SessionId, PathBuf), files::Remotes>>,
    following: Mutex<HashMap<SessionId, String>>,
    auto_merges: Mutex<HashMap<SessionId, auto_merge::Progress>>,
    wake: Arc<Notify>,
    on_hook: OnceLock<Arc<dyn Fn(CiHook) + Send + Sync>>,
}

impl CiWatch {
    pub(in crate::host) fn new(shared: Arc<Shared>, forge: Arc<ForgeRegistry>) -> Arc<Self> {
        Arc::new(Self {
            shared,
            forge,
            remotes: Mutex::new(HashMap::new()),
            following: Mutex::new(HashMap::new()),
            auto_merges: Mutex::new(HashMap::new()),
            wake: Arc::new(Notify::new()),
            on_hook: OnceLock::new(),
        })
    }

    pub(in crate::host) fn emit_hook(&self, hook: CiHook) {
        if let Some(cb) = self.on_hook.get() {
            cb(hook);
        }
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    fn remotes(&self) -> MutexGuard<'_, HashMap<(SessionId, PathBuf), files::Remotes>> {
        self.remotes.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn following(&self) -> MutexGuard<'_, HashMap<SessionId, String>> {
        self.following.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Keeps the remotes a repository had as a turn began, to see later what the turn pushed.
    pub(in crate::host) fn remember(&self, session: &SessionId, folder: &Path, remotes: files::Remotes) {
        self.remotes().insert((session.clone(), folder.to_path_buf()), remotes);
    }

    /// The remotes kept for a repository as the turn began, given back once and forgotten.
    pub(in crate::host) fn remembered(&self, session: &SessionId, folder: &Path) -> Option<files::Remotes> {
        self.remotes().remove(&(session.clone(), folder.to_path_buf()))
    }

    /// Drains all remaining remembered repositories for `session` (such as nested repos inside
    /// non-repository session folders).
    pub(in crate::host) fn take_remembered(&self, session: &SessionId) -> Vec<(PathBuf, files::Remotes)> {
        let mut remotes = self.remotes();
        let keys: Vec<(SessionId, PathBuf)> = remotes.keys().filter(|(of, _)| of == session).cloned().collect();
        keys.into_iter().filter_map(|key| remotes.remove(&key).map(|r| (key.1, r))).collect()
    }

    pub(in crate::host) fn forget(&self, session: &SessionId) {
        self.remotes().retain(|(of, _), _| of != session);
        self.following().remove(session);
    }

    /// Wakes the PR watch loop immediately (e.g. when the person comes to Icebow or a turn ends).
    pub(in crate::host) fn nudge_pr_watch(&self) {
        self.wake.notify_one();
    }

    /// What follows the end of a turn: for each push it made, an offer or the checks of the pull
    /// request open for its branch; with none, the checks of the pull request its agent was asked
    /// to open; plus any pull request created during the turn or matching a local repo branch
    /// mentioned in the turn's replies or step outputs.
    pub(in crate::host) fn turn_ended(
        self: &Arc<Self>,
        session: &SessionId,
        pushes: Vec<(PathBuf, files::Pushed)>,
        mentioned_prs: Vec<PullRef>,
        step_cwds: Vec<PathBuf>,
        turn_started_ms: u64,
    ) {
        if !crate::host::setup::github_enabled(&self.shared) {
            return;
        }
        self.nudge_pr_watch();
        let follow_new = pushes.is_empty();
        if pushes.is_empty() {
            self.opened(session);
        } else {
            for (folder, pushed) in pushes {
                self.pushed(session, folder, pushed);
            }
        }
        if !mentioned_prs.is_empty() {
            self.check_mentioned_prs(session, mentioned_prs, step_cwds, turn_started_ms, follow_new);
        }
    }
}

#[cfg(test)]
mod tests;
