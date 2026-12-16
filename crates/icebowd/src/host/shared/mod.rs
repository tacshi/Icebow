//! What every part of the host shares: its folder, the store, its key-value settings, and the
//! changes it tells the devices connected to it.

mod settings;

use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::Result;
use icebow_proto::{Canvas, CanvasScope, Event, PreviewCommand, RexListSnapshot, SessionId};
use tokio::sync::broadcast;

pub(super) use settings::{NAME, Settings};

use crate::{
    machine::screen,
    store::{Store, Timed},
};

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
    Asking(screen::Asking),
    Activity,
    Simulators,
    Canvas(Box<Canvas>),
    CanvasRemoved { scope: CanvasScope, producer: String, id: String },
    PreviewCommand { request_id: String, session: SessionId, command: PreviewCommand },
    RexList(Box<RexListSnapshot>),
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
}
