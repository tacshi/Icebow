//! The CI of what a turn pushed: which remotes a repository had before the turn, the offer to watch
//! the CI of a push, and following it until it ends.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Result, bail};
use gannet_proto::{Ci, CiState, SessionId};

use super::shared::{Change, Shared};
use crate::{
    files::{self, ci},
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

    pub(super) fn offer(&self, session: &SessionId, folder: PathBuf, pushed: files::Pushed) {
        match self.store().offer_ci(session, &ci::offered(pushed), &folder) {
            Ok(event) => self.tell(Change::Shell(event)),
            Err(why) => eprintln!("gannetd: watching the CI of {} is not offered: {why:#}", folder.display()),
        }
    }

    pub(super) fn answer(self: &Arc<Self>, session: &SessionId, watch: bool) -> Result<()> {
        let Some((offered, folder)) = self.store().ci_offered(session)? else {
            bail!("Watching that CI is no longer offered.")
        };
        let watched = watch.then(|| ci::watching(offered.clone()));
        self.heard(session, &offered.commit, watched.as_ref());
        if let Some(watched) = watched {
            self.follow(session.clone(), ci::Watch::new(watched, folder));
        }
        Ok(())
    }

    /// Takes back the offer once the person says something new to the session, as if they had said no.
    pub(super) fn pass_over(&self, session: &SessionId) {
        let offered = self.store().ci_offered(session);
        match offered {
            Ok(Some((offered, _))) => self.heard(session, &offered.commit, None),
            Ok(None) => {}
            Err(why) => eprintln!("gannetd: the offer to watch CI was not taken back: {why:#}"),
        }
    }

    pub(super) fn watch(self: &Arc<Self>) {
        for (session, watched, folder) in self.store().watching_ci().unwrap_or_default() {
            self.follow(session, ci::Watch::new(watched, folder));
        }
    }

    fn follow(self: &Arc<Self>, session: SessionId, mut watch: ci::Watch) {
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(heard) = watch.next().await {
                let Some(host) = host.upgrade() else { return };
                let watched = host.store().ci(&session).ok().flatten();
                if watched.is_none_or(|now| now.commit != watch.commit()) {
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
