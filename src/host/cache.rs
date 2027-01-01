//! Local disk cache of a paired remote host's latest sessions, projects, computer name, and
//! recent session timelines (`<host_home>/snapshot_cache.json`).
//!
//! Hydrating asynchronously off the UI thread on cold launch lets the app show the last known
//! sessions quickly without blocking cold startup behind synchronous disk I/O or full-screen
//! "Connecting..." waits while remote transports negotiate.
//! Every cached entry is keyed to the paired [`HostId`], bounded in count and byte size, written
//! atomically off the UI thread, and removed whenever the host is unpaired.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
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

/// Conservative lower bound on serialized JSON bytes for `steps`, guaranteed `<= actual_json_len`
/// so obviously oversized timelines can be rejected in microseconds without invoking `serde_json`.
fn min_timeline_json_bytes(steps: &[Step]) -> usize {
    // At minimum `[]` plus `"text":"","by":"","at":0,"seq":0` (~34 bytes) per step plus raw
    // unescaped text/detail string bytes (JSON escaping can only increase length).
    const MIN_STEP_OVERHEAD: usize = 34;
    let mut total = 2usize;
    for step in steps {
        total = total.saturating_add(MIN_STEP_OVERHEAD).saturating_add(step.text.len());
        if let Some(detail) = &step.detail {
            total = total
                .saturating_add(detail.command.as_deref().map_or(0, str::len))
                .saturating_add(detail.output.as_deref().map_or(0, str::len))
                .saturating_add(detail.cwd.as_deref().map_or(0, str::len));
        }
    }
    total
}

/// Bounded JSON serializer that collects serialized bytes up to `limit` and aborts immediately once
/// exceeded, so kept timelines are serialized only once instead of twice.
struct BoundedJsonVec {
    buf: Vec<u8>,
    limit: usize,
}

impl std::io::Write for BoundedJsonVec {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let next = self.buf.len().saturating_add(buf.len());
        if next > self.limit {
            return Err(std::io::Error::from(std::io::ErrorKind::WriteZero));
        }
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

enum CachedStepJson {
    Fits(Arc<[u8]>),
    /// Known to exceed at least `exceeded_cap` bytes.
    Exceeds(usize),
}

type StepJsonEntry = (Weak<Vec<Step>>, CachedStepJson);

/// Per-host cache of pre-serialized step arrays keyed by `Arc<Vec<Step>>` address (verified via
/// `Weak::upgrade` + `Arc::ptr_eq`), cleared when the host clears or resets its cache.
#[derive(Default)]
pub(super) struct StepJsonCache {
    entries: Mutex<HashMap<usize, StepJsonEntry>>,
}

impl StepJsonCache {
    pub(super) fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }
}

/// Serializes `steps` to JSON if it fits within `limit` bytes, reusing cached bytes for unchanged
/// immutable `Arc<Vec<Step>>` snapshots across periodic flushes.
fn serialize_steps_within_cached(cache: &StepJsonCache, steps: &Arc<Vec<Step>>, limit: usize) -> Option<Arc<[u8]>> {
    if min_timeline_json_bytes(steps) > limit {
        return None;
    }
    let key = Arc::as_ptr(steps) as usize;
    if let Ok(entries) = cache.entries.lock()
        && let Some((weak, entry)) = entries.get(&key)
        && weak.upgrade().is_some_and(|alive| Arc::ptr_eq(&alive, steps))
    {
        match entry {
            CachedStepJson::Fits(bytes) => return (bytes.len() <= limit).then(|| Arc::clone(bytes)),
            CachedStepJson::Exceeds(exceeded) if limit <= *exceeded => return None,
            CachedStepJson::Exceeds(_) => {}
        }
    }
    let mut writer = BoundedJsonVec { buf: Vec::with_capacity(min_timeline_json_bytes(steps).min(limit)), limit };
    let result = match serde_json::to_writer(&mut writer, steps.as_slice()) {
        Ok(()) => {
            let bytes: Arc<[u8]> = Arc::from(writer.buf);
            Some(bytes)
        }
        Err(_) => None,
    };
    if let Ok(mut entries) = cache.entries.lock() {
        if entries.len() > 128 {
            entries.retain(|_, (weak, _)| weak.strong_count() > 0);
        }
        let entry = match &result {
            Some(bytes) => CachedStepJson::Fits(Arc::clone(bytes)),
            None => CachedStepJson::Exceeds(limit),
        };
        entries.insert(key, (Arc::downgrade(steps), entry));
    }
    result
}

#[derive(Serialize)]
struct HostCacheHeader<'a> {
    version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_id: Option<&'a HostId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_name: Option<&'a str>,
    sessions: &'a [SessionSummary],
    projects: &'a [Project],
}

/// Selects bounded timelines and encodes the complete [`HostCache`] JSON in a single pass,
/// reusing cached serialized step slices for unchanged `Arc<Vec<Step>>` snapshots.
#[allow(clippy::too_many_arguments)]
pub(super) fn serialize_snapshot_if_current(
    step_cache: &StepJsonCache,
    host_id: Option<HostId>,
    host_name: Option<String>,
    sessions: Vec<SessionSummary>,
    projects: Vec<Project>,
    open_session: Option<&SessionId>,
    all_steps: HashMap<SessionId, Arc<Vec<Step>>>,
    guard: &AtomicU64,
    expected_gen: u64,
) -> Option<Vec<u8>> {
    serialize_snapshot_with_limits(
        step_cache,
        host_id,
        host_name,
        sessions,
        projects,
        open_session,
        all_steps,
        guard,
        expected_gen,
        MAX_CACHED_SESSIONS,
        MAX_CACHED_TIMELINES,
        MAX_SINGLE_TIMELINE_BYTES,
        MAX_CACHED_TIMELINES_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
fn serialize_snapshot_with_limits(
    step_cache: &StepJsonCache,
    host_id: Option<HostId>,
    host_name: Option<String>,
    sessions: Vec<SessionSummary>,
    projects: Vec<Project>,
    open_session: Option<&SessionId>,
    all_steps: HashMap<SessionId, Arc<Vec<Step>>>,
    guard: &AtomicU64,
    expected_gen: u64,
    max_sessions: usize,
    max_timelines: usize,
    max_single_timeline_bytes: usize,
    max_timelines_bytes: usize,
) -> Option<Vec<u8>> {
    if guard.load(Ordering::Acquire) != expected_gen {
        return None;
    }
    let sessions = trim_sessions(sessions, open_session, max_sessions);
    let mut kept_steps: Vec<(SessionId, Arc<[u8]>)> = Vec::new();
    let mut total_bytes = 0usize;
    if !all_steps.is_empty() && max_timelines > 0 && max_timelines_bytes > 0 {
        let mut candidates: Vec<&SessionSummary> = sessions.iter().filter(|s| all_steps.contains_key(&s.id)).collect();
        candidates.sort_by_key(|s| {
            let is_open = open_session == Some(&s.id);
            (!is_open, s.archived, std::cmp::Reverse(s.updated_ms))
        });
        for session in candidates {
            if guard.load(Ordering::Acquire) != expected_gen {
                return None;
            }
            if kept_steps.len() >= max_timelines {
                break;
            }
            let Some(steps) = all_steps.get(&session.id) else { continue };
            let remaining = max_timelines_bytes.saturating_sub(total_bytes);
            let cap = max_single_timeline_bytes.min(remaining);
            let Some(raw_json) = serialize_steps_within_cached(step_cache, steps, cap) else { continue };
            total_bytes += raw_json.len();
            kept_steps.push((session.id.clone(), raw_json));
        }
    }
    if guard.load(Ordering::Acquire) != expected_gen {
        return None;
    }
    let host_name = host_name.filter(|name| !name.trim().is_empty());
    let header = HostCacheHeader {
        version: CACHE_VERSION,
        host_id: host_id.as_ref(),
        host_name: host_name.as_deref(),
        sessions: &sessions,
        projects: &projects,
    };
    let mut out = Vec::with_capacity(total_bytes + sessions.len() * 512 + 256);
    serde_json::to_writer(&mut out, &header).ok()?;
    if out.pop() != Some(b'}') {
        return None;
    }
    out.extend_from_slice(br#","steps":{"#);
    for (idx, (id, raw_steps)) in kept_steps.iter().enumerate() {
        if idx > 0 {
            out.push(b',');
        }
        serde_json::to_writer(&mut out, id).ok()?;
        out.push(b':');
        out.extend_from_slice(raw_steps);
    }
    out.extend_from_slice(b"}}");
    Some(out)
}

/// Builds and atomically persists `<home>/snapshot_cache.json` unless `guard` advances past
/// `expected_gen`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_and_save_if_current(
    step_cache: &StepJsonCache,
    home: &Path,
    host_id: Option<HostId>,
    host_name: Option<String>,
    sessions: Vec<SessionSummary>,
    projects: Vec<Project>,
    open_session: Option<&SessionId>,
    all_steps: HashMap<SessionId, Arc<Vec<Step>>>,
    guard: &AtomicU64,
    expected_gen: u64,
) {
    if IN_BROWSER || guard.load(Ordering::Acquire) != expected_gen {
        return;
    }
    let Some(bytes) = serialize_snapshot_if_current(
        step_cache,
        host_id,
        host_name,
        sessions,
        projects,
        open_session,
        all_steps,
        guard,
        expected_gen,
    ) else {
        return;
    };
    write_atomic_if_current(home, &bytes, guard, expected_gen);
}

fn write_atomic_if_current(home: &Path, bytes: &[u8], guard: &AtomicU64, expected_gen: u64) {
    if IN_BROWSER || guard.load(Ordering::Acquire) != expected_gen {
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

pub(super) fn trim_sessions_default(
    sessions: Vec<SessionSummary>,
    open_session: Option<&SessionId>,
) -> Vec<SessionSummary> {
    trim_sessions(sessions, open_session, MAX_CACHED_SESSIONS)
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

/// Removes any cached snapshot file in `home`.
pub(super) fn clear(home: &Path) {
    let _ = std::fs::remove_file(cache_path(home));
}

impl super::Host {
    pub(super) fn hydrate_cached_snapshot(self, cached: HostCache, expected_gen: u64, expected_host: &HostId) {
        use icebow_proto::ProjectId;
        use nsh_core::prelude::*;

        if self.ended.get_untracked()
            || self.sessions_heard.get_untracked()
            || matches!(self.link.get_untracked(), icebow_client::Link::Unpaired)
            || self.cache_gen.with(|g| g.load(Ordering::Acquire)) != expected_gen
            || icebow_link::host_of(self.place().home()).as_ref() != Some(expected_host)
        {
            return;
        }
        let HostCache { host_name, sessions, projects, steps, .. } = cached;
        let session_ids: HashSet<SessionId> = sessions.iter().map(|s| s.id.clone()).collect();
        let chosen: Vec<ProjectId> = projects
            .iter()
            .max_by_key(|project| {
                sessions
                    .iter()
                    .filter(|session| session.projects.contains(&project.name))
                    .map(|session| session.updated_ms)
                    .fold(project.added_ms, u64::max)
            })
            .map(|project| vec![project.id.clone()])
            .unwrap_or_default();
        batch(|| {
            if let Some(name) = host_name
                && self.host_name.with_untracked(|cur| cur.is_none())
            {
                self.host_name.set(Some(SharedString::from(name)));
            }
            for (id, step_list) in steps {
                let sig = self.steps_signal(&id);
                if sig.with_untracked(Option::is_none) {
                    sig.set(Some(Arc::new(step_list)));
                }
            }
            if !projects.is_empty() && self.projects.with_untracked(Vec::is_empty) {
                self.projects.set(projects);
                if self.chosen.with_untracked(Vec::is_empty) && !self.chose_none_explicit.get_untracked() {
                    self.chosen.set(chosen);
                }
            }
            if !sessions.is_empty() && self.sessions.with_untracked(Vec::is_empty) {
                self.sync_session_signals(&sessions);
                self.session_ids.set(session_ids);
                self.sessions.set(sessions);
                self.sessions_structure_rev.update(|v| *v = v.wrapping_add(1));
                self.sidecars_rev.update(|v| *v = v.wrapping_add(1));
            }
        });
    }

    pub(super) fn mark_cache_dirty(self) {
        use nsh_core::prelude::*;

        if !self.cache_enabled || self.ended.get_untracked() || !self.sessions_heard.get_untracked() {
            return;
        }
        self.cache_dirty.replace(true);
        let next_gen = self.cache_gen.with(|g| g.fetch_add(1, Ordering::AcqRel).wrapping_add(1));
        self.owner.run(|| {
            set_timeout(CACHE_WRITE_DEBOUNCE, move || {
                self.flush_cache_if_current(next_gen);
            });
        });
    }

    fn flush_cache_if_current(self, expected_gen: u64) {
        if !self.cache_enabled || self.cache_dirty.try_with(|d| *d) != Some(true) {
            return;
        }
        let still_current = self.cache_gen.try_with(|g| g.load(Ordering::Acquire) == expected_gen) == Some(true);
        if still_current && !self.ended.get_untracked() {
            self.write_cache_async(expected_gen);
        }
    }

    pub(crate) fn flush_cache_now(self) {
        if !self.cache_enabled || self.ended.get_untracked() || !self.cache_dirty.get() {
            return;
        }
        let next_gen = self.cache_gen.with(|g| g.fetch_add(1, Ordering::AcqRel).wrapping_add(1));
        self.write_cache_async(next_gen);
    }

    fn write_cache_async(self, write_gen: u64) {
        self.cache_dirty.replace(false);
        let home = self.place().home().clone();
        let host_name = self.host_name.get_untracked().map(|s| s.to_string());
        let sessions = self.sessions.get_untracked();
        let projects = self.projects.get_untracked();
        let open_session = self.open.get_untracked();
        let trimmed = trim_sessions_default(sessions, open_session.as_ref());
        // Clone only the `Arc` handles on the UI thread (O(1) per timeline, zero deep copy).
        let steps: HashMap<SessionId, Arc<Vec<Step>>> = self.steps.with(|all| {
            trimmed
                .iter()
                .filter_map(|s| {
                    let sig = all.get(&s.id)?;
                    let list = sig.with_untracked(|steps| steps.as_ref().map(Arc::clone))?;
                    Some((s.id.clone(), list))
                })
                .collect()
        });
        let guard = self.cache_gen.with(|g| Arc::clone(g));
        let step_cache = self.step_json_cache.with(|c| Arc::clone(c));
        self.task(async move {
            let _ = icebow_ground::off_thread(move || {
                if guard.load(Ordering::Acquire) != write_gen {
                    return;
                }
                let Some(host_id) = icebow_link::host_of(&home) else { return };
                build_and_save_if_current(
                    &step_cache,
                    &home,
                    Some(host_id),
                    host_name,
                    trimmed,
                    projects,
                    open_session.as_ref(),
                    steps,
                    &guard,
                    write_gen,
                );
            })
            .await;
        });
    }

    pub(super) fn clear_cache(self) {
        self.cache_dirty.replace(false);
        self.cache_gen.with(|g| g.fetch_add(1, Ordering::AcqRel));
        self.step_json_cache.with(|c| c.clear());
        if self.elsewhere {
            clear(self.place().home());
        }
    }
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
            turn: None,
            point: None,
        }
    }

    #[test]
    fn round_trip_persists_and_loads_matching_host_only() {
        let home = temp_home("roundtrip");
        let host_a = HostId("a".repeat(64));
        let host_b = HostId("b".repeat(64));
        let guard = AtomicU64::new(1);
        let step_cache = StepJsonCache::default();

        let mut steps = HashMap::new();
        steps.insert(SessionId("w1".into()), Arc::new(vec![step("Hello world", 1)]));
        let sessions = vec![summary("w1", 5_000, false)];
        let projects = vec![project("Icebow")];
        build_and_save_if_current(
            &step_cache,
            &home,
            Some(host_a.clone()),
            Some("RockyMac".into()),
            sessions.clone(),
            projects.clone(),
            None,
            steps,
            &guard,
            1,
        );

        let loaded = load(&home, Some(&host_a)).expect("matching host should load cache");
        assert_eq!(loaded.host_id, Some(host_a.clone()));
        assert_eq!(loaded.host_name.as_deref(), Some("RockyMac"));
        assert_eq!(loaded.sessions, sessions);
        assert_eq!(loaded.projects, projects);
        assert_eq!(loaded.steps.get(&SessionId("w1".into())).map(Vec::len), Some(1));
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
        let step_cache = StepJsonCache::default();
        build_and_save_if_current(
            &step_cache,
            &home,
            Some(host.clone()),
            Some("Mac".into()),
            vec![summary("w1", 10, false)],
            vec![],
            None,
            HashMap::new(),
            &guard,
            1,
        );
        assert_eq!(load(&home, Some(&host)), None, "stale gen write must not touch disk");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn serialize_snapshot_enforces_session_count_and_timeline_budgets() {
        let host = HostId("a".repeat(64));
        let guard = AtomicU64::new(1);
        let step_cache = StepJsonCache::default();
        let sessions = vec![
            summary("old_active", 100, false),
            summary("archived_new", 900, true),
            summary("open_old", 50, false),
            summary("recent_active", 800, false),
            summary("huge_active", 700, false),
        ];
        let mut all_steps = HashMap::new();
        all_steps.insert(SessionId("open_old".into()), Arc::new(vec![step("open", 1)]));
        all_steps.insert(SessionId("recent_active".into()), Arc::new(vec![step("recent", 1)]));
        all_steps.insert(SessionId("huge_active".into()), Arc::new(vec![step(&"x".repeat(4_000), 1)]));
        all_steps.insert(SessionId("old_active".into()), Arc::new(vec![step("old", 1)]));
        all_steps.insert(SessionId("archived_new".into()), Arc::new(vec![step("archived", 1)]));
        all_steps.insert(SessionId("orphan".into()), Arc::new(vec![step("orphan", 1)]));

        let open_id = SessionId("open_old".into());
        let bytes = serialize_snapshot_with_limits(
            &step_cache,
            Some(host),
            Some("RockyMac".into()),
            sessions,
            vec![],
            Some(&open_id),
            all_steps,
            &guard,
            1,
            4,
            2,
            1_024,
            4_096,
        )
        .expect("serialize succeeds");
        let snap: HostCache = serde_json::from_slice(&bytes).expect("valid HostCache json");

        let kept_ids: Vec<&str> = snap.sessions.iter().map(|s| s.id.0.as_str()).collect();
        assert_eq!(kept_ids, vec!["old_active", "open_old", "recent_active", "huge_active"]);
        assert_eq!(snap.steps.len(), 2);
        assert!(snap.steps.contains_key(&SessionId("open_old".into())));
        assert!(snap.steps.contains_key(&SessionId("recent_active".into())));
        assert!(!snap.steps.contains_key(&SessionId("huge_active".into())));
        assert!(!snap.steps.contains_key(&SessionId("orphan".into())));
    }

    #[test]
    fn serialize_snapshot_if_current_bails_when_generation_advances() {
        let host = HostId("a".repeat(64));
        let mut steps = HashMap::new();
        steps.insert(SessionId("w1".into()), Arc::new(vec![step("Hello world", 1)]));
        let guard = AtomicU64::new(5);
        let step_cache = StepJsonCache::default();

        assert_eq!(
            serialize_snapshot_if_current(
                &step_cache,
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

        let bytes = serialize_snapshot_if_current(
            &step_cache,
            Some(host),
            Some("RockyMac".into()),
            vec![summary("w1", 100, false)],
            vec![],
            None,
            steps,
            &guard,
            5,
        )
        .expect("current generation builds snapshot");
        let snap: HostCache = serde_json::from_slice(&bytes).expect("valid HostCache json");
        assert_eq!(snap.steps.len(), 1);
        assert!(snap.steps.contains_key(&SessionId("w1".into())));
    }

    #[test]
    fn serialize_snapshot_if_current_round_trips_and_caches_unchanged_timelines() {
        let home = temp_home("serialize-cached");
        let host = HostId("c".repeat(64));
        let guard = AtomicU64::new(7);
        let kept_steps = Arc::new(vec![step("Kept timeline step", 1), step("Second step", 2)]);
        let oversized_steps = Arc::new(vec![step(&"x".repeat(MAX_SINGLE_TIMELINE_BYTES + 1024), 1)]);
        let mut all_steps = HashMap::new();
        all_steps.insert(SessionId("w1".into()), Arc::clone(&kept_steps));
        all_steps.insert(SessionId("huge".into()), Arc::clone(&oversized_steps));
        let sessions = vec![summary("w1", 500, false), summary("huge", 900, false)];

        let step_cache = StepJsonCache::default();
        build_and_save_if_current(
            &step_cache,
            &home,
            Some(host.clone()),
            Some("RockyMac".into()),
            sessions.clone(),
            vec![project("Icebow")],
            Some(&SessionId("w1".into())),
            all_steps.clone(),
            &guard,
            7,
        );
        let loaded_first = load(&home, Some(&host)).expect("first cached save loads cleanly");
        assert_eq!(loaded_first.steps.len(), 1);
        assert_eq!(loaded_first.steps.get(&SessionId("w1".into())), Some(kept_steps.as_ref()));
        assert!(!loaded_first.steps.contains_key(&SessionId("huge".into())));
        assert!(!step_cache.entries.lock().unwrap().is_empty());

        // Second flush reuses cached serialized bytes for the same Arc<Vec<Step>> pointer.
        let bytes_second = serialize_snapshot_if_current(
            &step_cache,
            Some(host.clone()),
            Some("RockyMac".into()),
            sessions,
            vec![project("Icebow")],
            Some(&SessionId("w1".into())),
            all_steps,
            &guard,
            7,
        )
        .expect("second serialize succeeds");
        let decoded_second: HostCache = serde_json::from_slice(&bytes_second).expect("valid HostCache json");
        assert_eq!(decoded_second, loaded_first);
        step_cache.clear();
        assert!(step_cache.entries.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
