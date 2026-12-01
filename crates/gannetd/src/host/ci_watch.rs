//! What follows a push a turn made: which remotes a repository had before the turn, then for a
//! push to the trunk the offer to watch its CI; for a branch of its own the checks of its open pull
//! request, followed without asking, or the offer to open one; and following those checks until
//! they end or the pull request is merged.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Result, bail};
use gannet_proto::{Ci, CiState, SessionId};

use super::shared::{Change, Shared};
use crate::{
    files::{self, Branch, BranchPr, ci},
    store::{Failed, Store},
};

pub(super) struct CiWatch {
    shared: Arc<Shared>,
    remotes: Mutex<HashMap<(SessionId, PathBuf), files::Remotes>>,
}

impl CiWatch {
    pub(super) fn new(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self { shared, remotes: Mutex::new(HashMap::new()) })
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

    /// Keeps the remotes a repository had as a turn began, to see later what the turn pushed.
    pub(super) fn remember(&self, session: &SessionId, folder: &Path, remotes: files::Remotes) {
        self.remotes().insert((session.clone(), folder.to_path_buf()), remotes);
    }

    /// The remotes kept for a repository as the turn began, given back once and forgotten.
    pub(super) fn remembered(&self, session: &SessionId, folder: &Path) -> Option<files::Remotes> {
        self.remotes().remove(&(session.clone(), folder.to_path_buf()))
    }

    pub(super) fn forget(&self, session: &SessionId) {
        self.remotes().retain(|(of, _), _| of != session);
    }

    /// What follows the end of a turn: for each push it made, an offer or the checks of the pull
    /// request open for its branch; with none, the checks of the pull request its agent was asked
    /// to open.
    pub(super) fn turn_ended(self: &Arc<Self>, session: &SessionId, pushes: Vec<(PathBuf, files::Pushed)>) {
        if pushes.is_empty() {
            return self.opened(session);
        }
        for (folder, pushed) in pushes {
            self.pushed(session, folder, pushed);
        }
    }

    fn pushed(self: &Arc<Self>, session: &SessionId, folder: PathBuf, pushed: files::Pushed) {
        if pushed.trunk {
            return self.keep(session, &ci::offered(CiState::Offered, pushed), &folder);
        }
        let (watch, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let branch = Branch { name: pushed.branch.clone(), head: pushed.commit.clone() };
            match BranchPr::of(&folder, &pushed.branch).await {
                Some(BranchPr::Open { pr, head }) => {
                    watch.start(&session, ci::following(&pushed.branch, pr, head), folder)
                }
                Some(merged) if branch.merged_in(&folder, &merged).await => {}
                Some(_) => watch.keep(&session, &ci::offered(CiState::PrOffered, pushed), &folder),
                None => watch.keep(&session, &ci::offered(CiState::Offered, pushed), &folder),
            }
        });
    }

    /// Once the turn its agent was asked to open a pull request in ends, follows its checks; with
    /// none open, lets it go, as the agent says why.
    fn opened(self: &Arc<Self>, session: &SessionId) {
        let pending = self.store().ci_pending(session).ok().flatten();
        let Some((opening, folder)) = pending.filter(|(ci, _)| ci.state == CiState::PrOpening) else { return };
        let (watch, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            match BranchPr::of(&folder, &opening.branch).await {
                Some(BranchPr::Open { pr, head }) => {
                    watch.start(&session, ci::following(&opening.branch, pr, head), folder)
                }
                _ => watch.heard(&session, &opening.commit, None),
            }
        });
    }

    fn keep(&self, session: &SessionId, ci: &Ci, folder: &Path) {
        match self.store().keep_ci(session, ci, folder) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => eprintln!("gannetd: what followed the push to {} was not kept: {why:#}", folder.display()),
        }
    }

    fn start(self: &Arc<Self>, session: &SessionId, followed: Ci, folder: PathBuf) {
        self.keep(session, &followed, &folder);
        self.follow(session.clone(), ci::Watch::new(followed, folder));
    }

    /// The person's answer to the offer to watch the CI of a push to the trunk.
    pub(super) fn answer(self: &Arc<Self>, session: &SessionId, watch: bool) -> Result<()> {
        let (watched, folder, event) = {
            let mut store = self.store();
            let pending = store.ci_pending(session)?;
            let Some((offered, folder)) = pending.filter(|(ci, _)| ci.state == CiState::Offered) else {
                bail!("Watching that CI is no longer offered.")
            };
            let watched = watch.then(|| ci::watching(offered.clone()));
            let event = store.ci_heard(session, &offered.commit, watched.as_ref(), None)?;
            (watched, folder, event)
        };
        if let Some(event) = event {
            self.tell(Change::Shell(event));
        }
        if let Some(watched) = watched {
            self.follow(session.clone(), ci::Watch::new(watched, folder));
        }
        Ok(())
    }

    /// The person's answer to the offer to open a pull request: no forgets it; yes has the session
    /// wait for it, and gives the words its agent is asked to open it with.
    pub(super) fn open_pr(&self, session: &SessionId, open: bool) -> Result<Option<(String, Ci)>> {
        let (offered, opening, event) = {
            let mut store = self.store();
            let pending = store.ci_pending(session)?;
            let Some((offered, _)) = pending.filter(|(ci, _)| ci.state == CiState::PrOffered) else {
                bail!("Opening a pull request is no longer offered.")
            };
            let opening = open.then(|| Ci { state: CiState::PrOpening, ..offered.clone() });
            let event = store.ci_heard(session, &offered.commit, opening.as_ref(), None)?;
            (offered, opening, event)
        };
        if let Some(event) = event {
            self.tell(Change::Shell(event));
        }
        Ok(opening.as_ref().map(|opening| (ci::open_pr(opening), offered)))
    }

    pub(super) fn restore_pr(&self, session: &SessionId, offered: &Ci) {
        self.heard(session, &offered.commit, Some(offered));
    }

    /// Takes back an offer once the person says something new to the session, as if they had said no.
    pub(super) fn pass_over(&self, session: &SessionId) {
        let pending = self.store().ci_pending(session);
        match pending {
            Ok(Some((offered, _))) if offered.state != CiState::PrOpening => self.heard(session, &offered.commit, None),
            Ok(_) => {}
            Err(why) => eprintln!("gannetd: the offer that followed a push was not taken back: {why:#}"),
        }
    }

    pub(super) fn watch(self: &Arc<Self>) {
        for (session, watched, folder) in self.store().watching_ci().unwrap_or_default() {
            self.follow(session, ci::Watch::new(watched, folder));
        }
    }

    /// The session's work landed: the pull request whose checks it followed is merged, and they
    /// are followed no more.
    pub(super) fn landed(&self, session: &SessionId) {
        let landed = self.store().ci_landed(session);
        match landed {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => eprintln!("gannetd: the merged pull request's checks were not let go: {why:#}"),
        }
    }

    fn follow(self: &Arc<Self>, session: SessionId, mut watch: ci::Watch) {
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(heard) = watch.next().await {
                let Some(host) = host.upgrade() else { return };
                let watched = host.store().ci(&session).ok().flatten();
                if watched.is_none_or(|now| now.commit != watch.commit() || now.state != CiState::Running) {
                    return;
                }
                host.heard(&session, watch.commit(), heard.as_ref());
            }
        });
    }

    fn heard(&self, session: &SessionId, commit: &str, heard: Option<&Ci>) {
        let says = heard.filter(|heard| heard.state == CiState::Failed).map(ci::says);
        let failed = says.as_deref().map(|says| Failed { says, next: ci::FIX });
        match self.store().ci_heard(session, commit, heard, failed) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => eprintln!("gannetd: what CI said was not kept: {why:#}"),
        }
    }
}
