//! Shared test harness helpers for unit and headless UI tests.
//!
//! Provides race-free temporary home directories ([`TempHome`]) that clean up automatically on
//! drop, plus compact builders for protocol fixtures (`SessionSummary`, `Step`).

use std::{
    ops::Deref,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use icebow_client::{By, Step};
use icebow_proto::{SessionId, SessionState, SessionSummary};

static TEMP_HOME_SEQ: AtomicU64 = AtomicU64::new(1);

/// Isolated temporary directory cleaned up automatically when dropped.
///
/// Uses a process-wide atomic counter alongside `process::id()` so parallel tests with the same
/// tag never collide on disk.
pub(crate) struct TempHome {
    path: PathBuf,
}

impl TempHome {
    pub(crate) fn new(tag: &str) -> Self {
        let seq = TEMP_HOME_SEQ.fetch_add(1, Ordering::Relaxed);
        let safe_tag: String =
            tag.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let path = std::env::temp_dir().join(format!("icebow-test-{safe_tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp test home");
        Self { path }
    }

    pub(crate) fn to_path_buf(&self) -> PathBuf {
        self.path.clone()
    }
}

impl AsRef<Path> for TempHome {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Deref for TempHome {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        &self.path
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Compact builder for a `SessionSummary` test fixture with sensible defaults.
pub(crate) fn session_summary(id: &str) -> SessionSummary {
    SessionSummary {
        id: SessionId(id.into()),
        title: format!("Session {id}"),
        asked: None,
        projects: vec!["Icebow".into()],
        state: SessionState::Done,
        says: String::new(),
        updated_ms: 100,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: "Claude Code".into(),
        agents: vec!["Claude Code".into()],
        since_ms: 100,
        turns: 1,
        archived: false,
        created_ms: 100,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
    }
}

/// Compact builder for a timeline [`Step`] test fixture.
pub(crate) fn step(text: &str, by: By, seq: u64) -> Step {
    Step {
        text: text.into(),
        by,
        about: Vec::new(),
        from: None,
        drawn: None,
        canvas: None,
        plugin_card: None,
        role: None,
        spawned: None,
        compacted: None,
        detail: None,
        files: Vec::new(),
        mentions: Vec::new(),
        todos: Vec::new(),
        at: seq.saturating_mul(100),
        seq,
        point: None,
        turn: None,
    }
}
