//! What a session leaves to look at: the files its agent handed over or was given, and its changes,
//! each behind a door of its own, and opened in the person's editor. Also what was said and done in it,
//! where it is found by its words (`words`), and the door that files for the agents come in by (`intake`).

use std::sync::{Arc, MutexGuard, OnceLock};

use anyhow::{Result, ensure};
use icebow_proto::{FileTaking, HandedFile, SessionId};

mod artifacts;
mod diffs;
mod doors;
mod edits;
mod intake;
mod kinds;
mod openers;
mod readable;
mod showing;
mod words;

pub(super) use self::readable::{extra_readable_roots_scoped, session_attached_roots, session_viewed_images};
use self::{artifacts::Handed, doors::Doors, intake::Intake};
use super::{
    plugins::PluginManager,
    shared::{Change, Shared},
};
use crate::{attached, machine::editors::Editor, store::Store};

pub(super) struct Results {
    shared: Arc<Shared>,
    editors: Vec<Editor>,
    doors: Doors,
    handed: Handed,
    plugins: OnceLock<Arc<PluginManager>>,
    intake: Intake,
}

impl Results {
    pub(super) fn new(shared: Arc<Shared>, editors: Vec<Editor>) -> Arc<Self> {
        Arc::new(Self {
            shared,
            editors,
            doors: Doors::default(),
            handed: Handed::default(),
            plugins: OnceLock::new(),
            intake: Intake::default(),
        })
    }

    pub(super) fn attach_plugins(&self, plugins: Arc<PluginManager>) {
        let _ = self.plugins.set(plugins);
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn ensure_here(&self, session: &SessionId) -> Result<()> {
        let here = attached::valid_session(session) && self.store().summary(session)?.is_some();
        ensure!(here, "That session is no longer on this host.");
        Ok(())
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    /// Gives the address that takes the file `name`, of `bytes` bytes, for an agent.
    pub(super) fn take(&self, name: &str, bytes: u64) -> Result<FileTaking> {
        self.intake.expect(self.shared.home(), name, bytes)
    }

    pub(super) fn attached_files(&self, session: &SessionId) -> Vec<HandedFile> {
        self.store().attached(session).unwrap_or_default()
    }
}
