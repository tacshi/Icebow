//! What every part of the host shares: its folder, the store, its key-value settings, and the
//! changes it tells the devices connected to it.

mod busy;
mod going;
mod one_each;
mod recent_shell;
mod returns;
mod said_once;
pub(super) mod schedule_book;
mod settings;

use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::Result;
use icebow_proto::{
    AppAct, BoardPost, Canvas, CanvasScope, Event, PluginAudioCommand, PluginHapticCommand, PluginNoticeCommand,
    PreviewCommand, RexListSnapshot, Seq, SessionId, SpeechNews, TeamSnapshot,
};
use tokio::sync::broadcast;

pub(super) use busy::Busy;
pub(super) use going::{Going, Stands};
pub(super) use one_each::OneEach;
use recent_shell::RecentShell;
pub(crate) use returns::Awaited;
pub(super) use returns::Returns;
pub(super) use said_once::SaidOnce;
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
    Item {
        session: SessionId,
        timed: Timed,
    },
    Settings,
    Saying {
        session: SessionId,
        text: String,
    },
    Busy {
        session: SessionId,
        text: Option<String>,
    },
    Asking(screen::Asking),
    PasswordAsk,
    Activity,
    Simulators,
    Canvas(Box<Canvas>),
    CanvasRemoved {
        scope: CanvasScope,
        producer: String,
        id: String,
    },
    PreviewCommand {
        request_id: String,
        session: SessionId,
        command: PreviewCommand,
    },
    /// For the app of one connection alone.
    App {
        connection: u64,
        request: String,
        act: AppAct,
    },
    RexList(Box<RexListSnapshot>),
    Team(Box<TeamSnapshot>),
    BoardPost {
        root: SessionId,
        post: BoardPost,
    },
    PluginHaptic(PluginHapticCommand),
    PluginNotice(PluginNoticeCommand),
    /// For the app of one connection alone.
    PluginAudio {
        connection: u64,
        command: PluginAudioCommand,
    },
    /// For the app of one connection alone: what came of its `dictation`.
    Speech {
        connection: u64,
        dictation: String,
        news: SpeechNews,
    },
    /// Internal signal emitted when the person sends a mid-turn steer to a running session, so
    /// blocking wait tools (`run_on_computer`, `wait_for_session`, `consult`, `claim`) yield back
    /// to the agent immediately without cancelling the underlying background work.
    UserSteered {
        session: SessionId,
    },
}

/// Waits until the person sends a mid-turn steer to `session`. Never resolves if the channel
/// closes (leaving callers to finish via their normal completion or timeout branch).
pub(crate) async fn wait_user_steer(changes: &mut broadcast::Receiver<Change>, session: &SessionId) {
    loop {
        match changes.recv().await {
            Ok(Change::UserSteered { session: of }) if of == *session => return,
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
        }
    }
}

pub(super) struct Shared {
    home: std::path::PathBuf,
    store: Mutex<Store>,
    changes: broadcast::Sender<Change>,
    recent_shell: RecentShell,
}

fn database(home: &Path) -> std::path::PathBuf {
    home.join("state.sqlite")
}

impl Shared {
    pub(super) fn open(home: &Path) -> Result<Arc<Self>> {
        let store = Store::open(&database(home))?;
        Ok(Arc::new(Self {
            home: home.to_path_buf(),
            store: Mutex::new(store),
            changes: broadcast::channel(256).0,
            recent_shell: RecentShell::default(),
        }))
    }

    pub(super) fn home(&self) -> &Path {
        &self.home
    }

    pub(super) fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Reads the database on its own connection and thread, so that a long history holds nothing up.
    pub(super) async fn read_apart<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Path) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let database = database(&self.home);
        tokio::task::spawn_blocking(move || read(&database)).await?
    }

    /// Runs a synchronous SQLite closure on Tokio's blocking thread pool so heavy queries (full
    /// snapshots, timeline replays) do not starve async worker threads.
    pub(super) async fn with_store<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let shared = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let mut store = shared.store();
            f(&mut store)
        })
        .await
        .map_err(|err| anyhow::anyhow!("store worker panicked: {err}"))?
    }

    pub(super) fn tell(&self, change: Change) {
        if let Change::Shell(event) = &change {
            self.recent_shell.keep(event);
        }
        let _ = self.changes.send(change);
    }

    /// The shell events after `cursor` up to the latest, with the latest's sequence number, when
    /// none of them is missing from those told lately; none when a whole snapshot is needed.
    pub(super) fn shell_since(&self, cursor: Seq) -> Result<Option<(Seq, Vec<Event>)>> {
        let top = self.store().light_snapshot(None)?.seq();
        Ok(self.recent_shell.since(cursor, top).map(|events| (top, events)))
    }

    pub(super) async fn shell_since_async(self: &Arc<Self>, cursor: Seq) -> Result<Option<(Seq, Vec<Event>)>> {
        let shared = Arc::clone(self);
        tokio::task::spawn_blocking(move || shared.shell_since(cursor))
            .await
            .map_err(|err| anyhow::anyhow!("store worker panicked: {err}"))?
    }

    pub(super) fn listen(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }
}
