//! What every part of the host shares: its folder, the store, and the changes it tells the
//! devices connected to it.

use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

use alton_proto::{Canvas, CanvasScope, Event, PreviewCommand, SessionId};
use anyhow::Result;
use tokio::sync::broadcast;

use crate::store::{Store, Timed};

pub(super) const NAME: &str = "name";

/// Where a call comes from: the host's own screen, or a device elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Screen {
    Own,
    Elsewhere,
}

#[derive(Debug, Clone)]
pub(crate) enum Change {
    Shell(Event),
    Item { session: SessionId, timed: Timed },
    Settings,
    Saying { session: SessionId, text: String },
    Busy { session: SessionId, text: Option<String> },
    Asking(bool),
    Activity,
    Simulators,
    Canvas(Box<Canvas>),
    CanvasRemoved { scope: CanvasScope, producer: String, id: String },
    PreviewCommand { request_id: String, session: SessionId, command: PreviewCommand },
}

pub(super) struct Shared {
    home: std::path::PathBuf,
    store: Mutex<Store>,
    changes: broadcast::Sender<Change>,
}

impl Shared {
    pub(super) fn open(home: &Path) -> Result<Arc<Self>> {
        let store = Store::open(&home.join("state.sqlite"))?;
        Ok(Arc::new(Self { home: home.to_path_buf(), store: Mutex::new(store), changes: broadcast::channel(256).0 }))
    }

    pub(super) fn home(&self) -> &Path {
        &self.home
    }

    pub(super) fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn tell(&self, change: Change) {
        let _ = self.changes.send(change);
    }

    pub(super) fn listen(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    /// The name this computer goes by: the one given in its settings, or else the machine's.
    pub(super) fn name(&self) -> Option<String> {
        let kept = self.store().setting(NAME).ok().flatten();
        kept.or_else(alton_link::machine_name)
    }
}
