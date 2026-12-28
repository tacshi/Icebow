//! Local disk cache of a paired remote host's latest sessions, projects, computer name, and
//! recent session timelines (`<host_home>/snapshot_cache.json`).
//!
//! Hydrating synchronously on cold launch lets the app show the last known sessions immediately
//! instead of blocking behind a full-screen "Connecting..." view while remote transports negotiate.
//! Every cached entry is keyed to the paired [`HostId`], bounded in count and byte size, written
//! atomically off the UI thread, and removed whenever the host is unpaired.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use icebow_client::Step;
use icebow_ground::IN_BROWSER;
use icebow_proto::{HostId, Project, SessionId, SessionSummary};
use serde::{Deserialize, Serialize};

const CACHE_FILE: &str = "snapshot_cache.json";
const CACHE_VERSION: u32 = 1;
const MAX_CACHE_READ_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CACHED_SESSIONS: usize = 200;
const MAX_CACHED_TIMELINES: usize = 24;
const MAX_SINGLE_TIMELINE_BYTES: usize = 256 * 1024;
const MAX_CACHED_TIMELINES_BYTES: usize = 2 * 1024 * 1024;

pub(super) const CACHE_WRITE_DEBOUNCE: Duration = Duration::from_secs(5);

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct HostCache {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<HostId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    #[serde(default)]
    pub sessions: Vec<SessionSummary>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub steps: HashMap<SessionId, Vec<Step>>,
}

fn cache_path(home: &Path) -> PathBuf {
    home.join(CACHE_FILE)
}

/// Loads the cached snapshot for `home` if it exists, matches `expected_host` and the current
/// schema version, and parses cleanly. Any I/O or format error is ignored so launch never fails.
pub(super) fn load(home: &Path, expected_host: Option<&HostId>) -> Option<HostCache> {
    let expected = expected_host?;
    let path = cache_path(home);
    let meta = std::fs::metadata(&path).ok()?;
    if meta.len() > MAX_CACHE_READ_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let cache: HostCache = serde_json::from_slice(&bytes).ok()?;
    if cache.version != CACHE_VERSION || cache.host_id.as_ref() != Some(expected) {
        return None;
    }
    Some(cache)
}

/// Zero-allocation writer that counts serialized JSON bytes and aborts as soon as `limit` is exceeded.
struct BoundedJsonCounter {
    written: usize,
    limit: usize,
}

impl std::io::Write for BoundedJsonCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let next = self.written.saturating_add(buf.len());
        if next > self.limit {
            return Err(std::io::Error::from(std::io::ErrorKind::WriteZero));
        }
        self.written = next;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_len_within(steps: &[Step], limit: usize) -> Option<usize> {
    let mut counter = BoundedJsonCounter { written: 0, limit };
    serde_json::to_writer(&mut counter, steps).ok()?;
    Some(counter.written)
}

pub(super) fn trim_sessions_default(
    sessions: Vec<SessionSummary>,
    open_session: Option<&SessionId>,
) -> Vec<SessionSummary> {
    trim_sessions(sessions, open_session, MAX_CACHED_SESSIONS)
}

/// Builds a bounded [`HostCache`] snapshot by moving kept timelines out of `all_steps` and bailing
/// early if `guard` advances past `expected_gen`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_snapshot_if_current(
    host_id: Option<HostId>,
    host_name: Option<String>,
    sessions: Vec<SessionSummary>,
    projects: Vec<Project>,
    open_session: Option<&SessionId>,
    all_steps: HashMap<SessionId, Vec<Step>>,
    guard: &AtomicU64,
    expected_gen: u64,
) -> Option<HostCache> {
    if guard.load(Ordering::Acquire) != expected_gen {
        return None;
    }
    let sessions = trim_sessions(sessions, open_session, MAX_CACHED_SESSIONS);
    let steps = select_timelines_owned(
        &sessions,
        open_session,
        all_steps,
        MAX_CACHED_TIMELINES,
        MAX_SINGLE_TIMELINE_BYTES,
        MAX_CACHED_TIMELINES_BYTES,
        Some((guard, expected_gen)),
    )?;
    Some(HostCache {
        version: CACHE_VERSION,
        host_id,
        host_name: host_name.filter(|name| !name.trim().is_empty()),
        sessions,
        projects,
        steps,
    })
}

/// Builds a bounded [`HostCache`] snapshot prioritizing active/non-archived sessions and the most
/// recently updated timelines within strict count and serialized byte budgets.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn build_snapshot(
    host_id: Option<HostId>,
    host_name: Option<String>,
    sessions: Vec<SessionSummary>,
    projects: Vec<Project>,
    open_session: Option<&SessionId>,
    all_steps: &HashMap<SessionId, Vec<Step>>,
) -> HostCache {
    build_snapshot_with_limits(
        host_id,
        host_name,
        sessions,
        projects,
        open_session,
        all_steps,
        MAX_CACHED_SESSIONS,
        MAX_CACHED_TIMELINES,
        MAX_SINGLE_TIMELINE_BYTES,
        MAX_CACHED_TIMELINES_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn build_snapshot_with_limits(
    host_id: Option<HostId>,
    host_name: Option<String>,
    sessions: Vec<SessionSummary>,
    projects: Vec<Project>,
    open_session: Option<&SessionId>,
    all_steps: &HashMap<SessionId, Vec<Step>>,
    max_sessions: usize,
    max_timelines: usize,
    max_single_timeline_bytes: usize,
    max_timelines_bytes: usize,
) -> HostCache {
    let sessions = trim_sessions(sessions, open_session, max_sessions);
    let steps = select_timelines(
        &sessions,
        open_session,
        all_steps,
        max_timelines,
        max_single_timeline_bytes,
        max_timelines_bytes,
    );
    HostCache {
        version: CACHE_VERSION,
        host_id,
        host_name: host_name.filter(|name| !name.trim().is_empty()),
        sessions,
        projects,
        steps,
    }
}

fn trim_sessions(
    sessions: Vec<SessionSummary>,
    open_session: Option<&SessionId>,
    max_sessions: usize,
) -> Vec<SessionSummary> {
    if sessions.len() <= max_sessions {
        return sessions;
    }
    let mut ranked: Vec<usize> = (0..sessions.len()).collect();
    ranked.sort_by_key(|&idx| {
        let s = &sessions[idx];
        let is_open = open_session == Some(&s.id);
        (!is_open, s.archived, std::cmp::Reverse(s.updated_ms), idx)
    });
    let keep: HashSet<usize> = ranked.into_iter().take(max_sessions).collect();
    sessions.into_iter().enumerate().filter_map(|(idx, session)| keep.contains(&idx).then_some(session)).collect()
}

#[cfg_attr(not(test), allow(dead_code))]
fn select_timelines(
    sessions: &[SessionSummary],
    open_session: Option<&SessionId>,
    all_steps: &HashMap<SessionId, Vec<Step>>,
    max_timelines: usize,
    max_single_timeline_bytes: usize,
    max_timelines_bytes: usize,
) -> HashMap<SessionId, Vec<Step>> {
    if max_timelines == 0 || max_timelines_bytes == 0 || all_steps.is_empty() {
        return HashMap::new();
    }
    let mut candidates: Vec<&SessionSummary> = sessions.iter().filter(|s| all_steps.contains_key(&s.id)).collect();
    candidates.sort_by_key(|s| {
        let is_open = open_session == Some(&s.id);
        (!is_open, s.archived, std::cmp::Reverse(s.updated_ms))
    });
    let mut kept = HashMap::new();
    let mut total_bytes = 0usize;
    for session in candidates {
        if kept.len() >= max_timelines {
            break;
        }
        let Some(steps) = all_steps.get(&session.id) else { continue };
        let remaining = max_timelines_bytes.saturating_sub(total_bytes);
        let cap = max_single_timeline_bytes.min(remaining);
        let Some(size) = json_len_within(steps, cap) else { continue };
        total_bytes += size;
        kept.insert(session.id.clone(), steps.clone());
    }
    kept
}

fn select_timelines_owned(
    sessions: &[SessionSummary],
    open_session: Option<&SessionId>,
    mut all_steps: HashMap<SessionId, Vec<Step>>,
    max_timelines: usize,
    max_single_timeline_bytes: usize,
    max_timelines_bytes: usize,
    cancel: Option<(&AtomicU64, u64)>,
) -> Option<HashMap<SessionId, Vec<Step>>> {
    if max_timelines == 0 || max_timelines_bytes == 0 || all_steps.is_empty() {
        return Some(HashMap::new());
    }
    let mut candidates: Vec<&SessionSummary> = sessions.iter().filter(|s| all_steps.contains_key(&s.id)).collect();
    candidates.sort_by_key(|s| {
        let is_open = open_session == Some(&s.id);
        (!is_open, s.archived, std::cmp::Reverse(s.updated_ms))
    });
    let mut kept = HashMap::new();
    let mut total_bytes = 0usize;
    for session in candidates {
        if let Some((guard, expected)) = cancel
            && guard.load(Ordering::Acquire) != expected
        {
            return None;
        }
        if kept.len() >= max_timelines {
            break;
        }
        let Some(steps) = all_steps.remove(&session.id) else { continue };
        let remaining = max_timelines_bytes.saturating_sub(total_bytes);
        let cap = max_single_timeline_bytes.min(remaining);
        let Some(size) = json_len_within(&steps, cap) else { continue };
        total_bytes += size;
        kept.insert(session.id.clone(), steps);
    }
    Some(kept)
}

/// Atomically persists `cache` to `<home>/snapshot_cache.json` unless `guard` has advanced past
/// `expected_gen` (meaning a newer write or a cache clear has superseded this save).
pub(super) fn save_if_current(home: &Path, cache: &HostCache, guard: &AtomicU64, expected_gen: u64) {
    // A page comes from its host, so it is never shown without it.
    if IN_BROWSER || guard.load(Ordering::Acquire) != expected_gen {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(cache) else { return };
    if guard.load(Ordering::Acquire) != expected_gen {
        return;
    }
    let _ = std::fs::create_dir_all(home);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = home.join(format!("{CACHE_FILE}.{}.{seq}.tmp", std::process::id()));
    if std::fs::write(&tmp, bytes).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if guard.load(Ordering::Acquire) != expected_gen {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    let target = cache_path(home);
    if std::fs::rename(&tmp, &target).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Removes any cached snapshot file in `home`.
pub(super) fn clear(home: &Path) {
    let _ = std::fs::remove_file(cache_path(home));
}

#[cfg(test)]
mod tests {
    use icebow_client::By;
    use icebow_proto::{ProjectId, SessionState};

    use super::*;

    fn temp_home(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "icebow-host-cache-{label}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn summary(id: &str, updated_ms: u64, archived: bool) -> SessionSummary {
        SessionSummary {
            id: SessionId(id.into()),
            title: format!("Session {id}"),
            asked: None,
            projects: vec!["Icebow".into()],
            state: SessionState::Done,
            says: "Done.".into(),
            updated_ms,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: "Antigravity".into(),
            agents: Vec::new(),
            since_ms: updated_ms,
            turns: 2,
            archived,
            created_ms: updated_ms.saturating_sub(100),
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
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
            project_paths: Vec::new(),
        }
    }

    fn project(id: &str) -> Project {
        Project {
            id: ProjectId(id.into()),
            name: id.into(),
            path: format!("/code/{id}"),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 10,
            logo: None,
            managed: false,
        }
    }

    fn step(text: &str, seq: u64) -> Step {
        Step {
            text: text.into(),
            by: By::AgentSaid,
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
            at: 1_000 + seq,
            seq,
            point: None,
        }
    }

    #[test]
    fn round_trip_persists_and_loads_matching_host_only() {
        let home = temp_home("roundtrip");
        let host_a = HostId("a".repeat(64));
        let host_b = HostId("b".repeat(64));
        let guard = AtomicU64::new(1);

        let mut steps = HashMap::new();
        steps.insert(SessionId("w1".into()), vec![step("Hello world", 1)]);
        let snap = build_snapshot(
            Some(host_a.clone()),
            Some("RockyMac".into()),
            vec![summary("w1", 5_000, false)],
            vec![project("Icebow")],
            None,
            &steps,
        );
        save_if_current(&home, &snap, &guard, 1);

        let loaded = load(&home, Some(&host_a)).expect("matching host should load cache");
        assert_eq!(loaded, snap);
        assert_eq!(load(&home, Some(&host_b)), None, "mismatched host must ignore cache");
        assert_eq!(load(&home, None), None, "unpaired host must ignore cache");

        clear(&home);
        assert_eq!(load(&home, Some(&host_a)), None, "clear must remove cache file");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn corrupt_or_wrong_version_cache_is_safely_ignored() {
        let home = temp_home("corrupt");
        let host = HostId("a".repeat(64));
        std::fs::write(cache_path(&home), b"{not valid json").unwrap();
        assert_eq!(load(&home, Some(&host)), None);

        let wrong_version = serde_json::json!({
            "version": 999,
            "host_id": host,
            "sessions": [],
            "projects": [],
            "steps": {}
        });
        std::fs::write(cache_path(&home), serde_json::to_vec(&wrong_version).unwrap()).unwrap();
        assert_eq!(load(&home, Some(&host)), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn stale_generation_guard_aborts_write() {
        let home = temp_home("guard");
        let host = HostId("a".repeat(64));
        let guard = AtomicU64::new(2);
        let snap = build_snapshot(
            Some(host.clone()),
            Some("Mac".into()),
            vec![summary("w1", 10, false)],
            vec![],
            None,
            &HashMap::new(),
        );
        save_if_current(&home, &snap, &guard, 1);
        assert_eq!(load(&home, Some(&host)), None, "stale gen write must not touch disk");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn build_snapshot_enforces_session_count_and_timeline_budgets() {
        let host = HostId("a".repeat(64));
        let sessions = vec![
            summary("old_active", 100, false),
            summary("archived_new", 900, true),
            summary("open_old", 50, false),
            summary("recent_active", 800, false),
            summary("huge_active", 700, false),
        ];
        let mut all_steps = HashMap::new();
        all_steps.insert(SessionId("open_old".into()), vec![step("open", 1)]);
        all_steps.insert(SessionId("recent_active".into()), vec![step("recent", 1)]);
        all_steps.insert(SessionId("huge_active".into()), vec![step(&"x".repeat(4_000), 1)]);
        all_steps.insert(SessionId("old_active".into()), vec![step("old", 1)]);
        all_steps.insert(SessionId("archived_new".into()), vec![step("archived", 1)]);
        all_steps.insert(SessionId("orphan".into()), vec![step("orphan", 1)]);

        let open_id = SessionId("open_old".into());
        let snap = build_snapshot_with_limits(
            Some(host),
            Some("RockyMac".into()),
            sessions,
            vec![],
            Some(&open_id),
            &all_steps,
            4,
            2,
            1_024,
            4_096,
        );

        let kept_ids: Vec<&str> = snap.sessions.iter().map(|s| s.id.0.as_str()).collect();
        // Open session + all non-archived sessions kept; archived dropped when capped at 4.
        assert_eq!(kept_ids, vec!["old_active", "open_old", "recent_active", "huge_active"]);
        // Open session prioritized first, then recent_active (huge_active skipped for exceeding single cap, max 2 timelines).
        assert_eq!(snap.steps.len(), 2);
        assert!(snap.steps.contains_key(&SessionId("open_old".into())));
        assert!(snap.steps.contains_key(&SessionId("recent_active".into())));
        assert!(!snap.steps.contains_key(&SessionId("huge_active".into())));
        assert!(!snap.steps.contains_key(&SessionId("orphan".into())));
    }

    #[test]
    fn build_snapshot_if_current_bails_when_generation_advances_and_matches_limits() {
        let host = HostId("a".repeat(64));
        let mut steps = HashMap::new();
        steps.insert(SessionId("w1".into()), vec![step("Hello world", 1)]);
        let guard = AtomicU64::new(5);

        assert_eq!(
            build_snapshot_if_current(
                Some(host.clone()),
                Some("RockyMac".into()),
                vec![summary("w1", 100, false)],
                vec![],
                None,
                steps.clone(),
                &guard,
                4,
            ),
            None,
            "stale generation must skip snapshot building"
        );

        let snap = build_snapshot_if_current(
            Some(host.clone()),
            Some("RockyMac".into()),
            vec![summary("w1", 100, false)],
            vec![],
            None,
            steps,
            &guard,
            5,
        )
        .expect("current generation builds snapshot");
        assert_eq!(snap.steps.len(), 1);
        assert!(snap.steps.contains_key(&SessionId("w1".into())));
    }
}
