//! Shared inbox bucket classification, parent-child thread grouping, and visual top-to-bottom
//! ordering used by both the sidebar list and session stepping (`SessionPrev` / `SessionNext`).

use crate::i18n::tr_args_string;
use crate::i18n::tr_string;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    hash::Hash,
    path::PathBuf,
};

use icebow_proto::{Asker, SessionId, SessionSidecar, SessionState, SessionSummary, SessionTeam};

use crate::{
    host::Host,
    timeline::{on_its_way, shown_state},
};

pub(crate) type SessionKey = (PathBuf, SessionId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum InboxBucket {
    NeedsYou,
    Pinned,
    Working,
    Done,
    Settled,
}

/// Whether a session is listed under Needs you.
pub(crate) fn needs_you(session: &SessionSummary) -> bool {
    shown_state(session) == SessionState::Waiting
}

/// Whether a session is working (used by Glance and the inbox).
pub(crate) fn at_work(session: &SessionSummary) -> bool {
    shown_state(session) == SessionState::Running && !session.archived
}

pub(crate) fn ended(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Done | SessionState::Stopped) && !session.retrying() && !on_its_way(session)
}

/// Whether a session rests in the list: its turn ended, nothing its agent started runs on, and it
/// offers the person nothing to answer.
pub(crate) fn resting(session: &SessionSummary) -> bool {
    matches!(shown_state(session), SessionState::Done | SessionState::Stopped)
}

/// Whether a session is listed under Pinned (above Working; Needs you still promotes it).
pub(crate) fn in_pinned(session: &SessionSummary) -> bool {
    session.pinned && !session.archived && !needs_you(session)
}

/// Whether a session is listed under Working in the inbox.
pub(crate) fn in_working(session: &SessionSummary) -> bool {
    at_work(session) && !session.pinned
}

/// Whether a session is listed under Done in the inbox.
pub(crate) fn in_done(session: &SessionSummary) -> bool {
    resting(session) && !session.settled && !session.archived && !session.pinned
}

/// Whether a session is listed under Settled in the inbox.
pub(crate) fn in_settled(session: &SessionSummary) -> bool {
    resting(session) && session.settled && !session.archived && !session.pinned
}

/// The team `session` leads. One session started by it is not one yet, but a session of its own beside
/// it; from the second, once tasks are planned, or when explicitly started as a team, they are its team.
pub(crate) fn led_team(session: &SessionSummary) -> Option<&SessionTeam> {
    session.team.as_ref().filter(|team| team.is_root && (team.total_members > 1 || team.has_tasks || team.planned))
}

/// Whether `root` on `host` leads a team, which has a panel of its own.
pub(crate) fn leads_team(host: Host, root: &SessionId) -> bool {
    host.session(root).is_some_and(|lead| led_team(&lead).is_some())
}

/// Formats a compact team activity summary for a single collapsed Inbox row, such as
/// `"2 working · 1 needs you"`, `"1 needs you"`, or `"2 working"`.
pub(crate) fn team_inbox_summary(team: &SessionTeam) -> Option<(String, bool, bool)> {
    if team.total_members == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if team.working > 0 {
        parts.push(tr_args_string("app.desk_order.count_working", &[("count", &team.working)]));
    }
    if team.needs_you > 0 {
        parts.push(tr_args_string("app.desk_order.count_needs_you", &[("count", &team.needs_you)]));
    }
    if parts.is_empty() {
        parts.push(tr_args_string("app.desk_order.count_in_team", &[("count", &team.total_members)]));
    }
    Some((parts.join(" \u{00b7} "), team.needs_you > 0, team.working > 0))
}

fn own_bucket(session: &SessionSummary) -> Option<InboxBucket> {
    if session.archived || session.role.is_some() {
        return None;
    }
    let team_root = led_team(session);
    if needs_you(session) || team_root.is_some_and(|t| t.needs_you > 0) {
        Some(InboxBucket::NeedsYou)
    } else if in_pinned(session) {
        Some(InboxBucket::Pinned)
    } else if in_working(session) || team_root.is_some_and(|t| t.working > 0) {
        Some(InboxBucket::Working)
    } else if in_done(session) {
        Some(InboxBucket::Done)
    } else if in_settled(session) {
        Some(InboxBucket::Settled)
    } else {
        None
    }
}

/// Active (`Waiting` / `Running`) non-archived sidecar activity rolled up onto a parent session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SidecarActivity {
    /// Handles of non-archived sidecars waiting on the person (`needs_you`), sorted.
    pub(crate) waiting: Vec<String>,
    /// Handles of non-archived sidecars currently working (`at_work`), sorted.
    pub(crate) working: Vec<String>,
    /// Latest `begun` timestamp among working sidecars, used for Working bucket ordering.
    pub(crate) working_begun: u64,
}

impl SidecarActivity {
    pub(crate) fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    pub(crate) fn has_working(&self) -> bool {
        !self.working.is_empty()
    }

    pub(crate) fn is_active(&self) -> bool {
        self.has_waiting() || self.has_working()
    }

    fn promoted_bucket(&self) -> Option<InboxBucket> {
        if self.has_waiting() {
            Some(InboxBucket::NeedsYou)
        } else if self.has_working() {
            Some(InboxBucket::Working)
        } else {
            None
        }
    }

    /// Effective display state of a parent session taking its active sidecars into account.
    pub(crate) fn effective_state(&self, own: SessionState) -> SessionState {
        if own == SessionState::Waiting || self.has_waiting() {
            SessionState::Waiting
        } else if own == SessionState::Running || self.has_working() {
            SessionState::Running
        } else {
            own
        }
    }

    /// Compact right-line status text surfaced on a parent row when its sidecar(s) promote it
    /// (e.g. `"@codex needs you"`, `"2 need you"`, `"@codex working"`, `"2 working"`).
    pub(crate) fn summary(&self, own_state: SessionState) -> Option<String> {
        const MAX_HANDLE_DISPLAY: usize = 16;
        if own_state != SessionState::Waiting && self.has_waiting() {
            return Some(match self.waiting.as_slice() {
                [only] if !only.is_empty() && only.len() <= MAX_HANDLE_DISPLAY => {
                    tr_args_string("app.desk_order.who_needs_you", &[("who", &only)])
                }
                [_] => tr_string("app.desk_order.sidecar_needs_you"),
                many => tr_args_string("app.desk_order.count_need_you", &[("count", &many.len())]),
            });
        }
        if matches!(own_state, SessionState::Done | SessionState::Stopped) && self.has_working() {
            return Some(match self.working.as_slice() {
                [only] if !only.is_empty() && only.len() <= MAX_HANDLE_DISPLAY => {
                    tr_args_string("app.desk_order.who_working", &[("who", &only)])
                }
                [_] => tr_string("app.desk_order.sidecar_working"),
                many => tr_args_string("app.desk_order.count_working", &[("count", &many.len())]),
            });
        }
        None
    }
}

/// Resolves the parent session key for a bound sidecar (supporting both same-host and cross-host
/// sidecars via `sidecar.parent_host`).
pub(crate) fn resolve_sidecar_parent(
    child_key: &SessionKey,
    sidecar: &SessionSidecar,
    hosts: &[Host],
) -> Option<SessionKey> {
    match sidecar.parent_host.as_ref() {
        Some(host_id) => {
            let host = hosts.iter().find(|host| host.stable_host_id().as_ref() == Some(host_id))?;
            Some((host.place().home().clone(), sidecar.parent.clone()))
        }
        None => Some((child_key.0.clone(), sidecar.parent.clone())),
    }
}

/// Aggregates active (`Waiting` / `Running`) non-archived sidecars onto their parent session keys.
/// Only parents with at least one active sidecar appear in the returned map.
pub(crate) fn collect_sidecar_activity<K, S>(
    items: &[(K, &SessionSummary)],
    resolve_sidecar: S,
) -> HashMap<K, SidecarActivity>
where
    K: Clone + Eq + Hash,
    S: Fn(&K, &SessionSidecar) -> Option<K>,
{
    let mut map: HashMap<K, SidecarActivity> = HashMap::new();
    for (key, session) in items {
        if session.archived {
            continue;
        }
        let Some(role) = session.role.as_ref() else {
            continue;
        };
        let waiting = needs_you(session);
        let working = !waiting && at_work(session);
        if !waiting && !working {
            continue;
        }
        let Some(parent_key) = resolve_sidecar(key, role) else {
            continue;
        };
        let entry = map.entry(parent_key).or_default();
        let handle = role.handle.trim().to_owned();
        if waiting {
            entry.waiting.push(handle);
        } else if working {
            entry.working.push(handle);
            entry.working_begun = entry.working_begun.max(crate::desk::begun(session));
        }
    }
    for entry in map.values_mut() {
        entry.waiting.sort();
        entry.working.sort();
    }
    map
}

fn child_urgency_rank(session: &SessionSummary, sidecars: Option<&SidecarActivity>) -> u8 {
    let own = shown_state(session);
    let effective = sidecars.map_or(own, |s| s.effective_state(own));
    match effective {
        SessionState::Waiting => 0,
        SessionState::Running => 1,
        SessionState::Done | SessionState::Stopped if !session.settled => 2,
        SessionState::Done | SessionState::Stopped => 3,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThreadSpec<K> {
    pub(crate) root: K,
    pub(crate) bucket: InboxBucket,
    /// Whether this thread can be settled as a unit: its root and every nested child have finished
    /// working (including finite background jobs) without active sidecars, no remote team member
    /// is live or blocked, and at least one visible session in the thread is not yet settled.
    pub(crate) can_settle: bool,
    /// Whether the root and every nested child in the thread are already settled.
    pub(crate) settled: bool,
    /// Whether this thread was formed by folding same-host bot-plugin chats into one row.
    pub(crate) plugin_grouped: bool,
    /// `(child_key, via_parent_id_when_flattened_from_depth_ge_2)`
    pub(crate) children: Vec<(K, Option<String>)>,
}

/// Groups flat inbox sessions into 1-level collapsible parent-child threads based on
/// `SessionSummary.from` and optional per-host bot-plugin grouping.
///
/// - Each visible child attaches to its highest visible root ancestor (flattening chains of depth
///   >= 2 to one visual level while preserving `via_parent` for grandchildren).
/// - One child alone is no team: it is a thread of its own, right after its parent's.
/// - Cycles are broken deterministically so no session is ever dropped.
/// - Threads promote to the highest-priority bucket among parent and descendants
///   (`NeedsYou > Pinned > Working > Done > Settled`).
/// - They come as they are listed: bucket by bucket, under Working by when their work began, the
///   newest first, and elsewhere in the order given.
/// - Children with archived or offline parents remain top-level roots.
pub(crate) fn group_session_threads<'a, K, F, P>(
    items: &[(K, &'a SessionSummary)],
    sidecars: &HashMap<K, SidecarActivity>,
    resolve_parent: F,
    plugin_group: P,
) -> Vec<ThreadSpec<K>>
where
    K: Clone + Eq + Hash,
    F: Fn(&K, &'a Asker) -> Option<K>,
    P: Fn(&K, &'a SessionSummary) -> Option<String>,
{
    group_session_threads_with(items, |k| sidecars.get(k), resolve_parent, plugin_group)
}

/// Like [`group_session_threads`], but accepts a sidecar lookup closure so callers can key
/// sessions by lightweight `(host_idx, &str)` tuples without cloning `PathBuf` or `SessionId`.
pub(crate) fn group_session_threads_with<'a, 'b, K, S, F, P>(
    items: &[(K, &'a SessionSummary)],
    sidecar_of: S,
    resolve_parent: F,
    plugin_group: P,
) -> Vec<ThreadSpec<K>>
where
    K: Clone + Eq + Hash,
    S: Fn(&K) -> Option<&'b SidecarActivity>,
    F: Fn(&K, &'a Asker) -> Option<K>,
    P: Fn(&K, &'a SessionSummary) -> Option<String>,
{
    let visible: Vec<(K, &'a SessionSummary, InboxBucket)> = items
        .iter()
        .filter_map(|(key, session)| {
            let mut bucket = own_bucket(session)?;
            if let Some(promoted) = sidecar_of(key).and_then(SidecarActivity::promoted_bucket) {
                bucket = bucket.min(promoted);
            }
            Some((key.clone(), *session, bucket))
        })
        .collect();

    let mut index_by_key: HashMap<K, usize> = HashMap::with_capacity(visible.len());
    for (idx, (key, _, _)) in visible.iter().enumerate() {
        index_by_key.entry(key.clone()).or_insert(idx);
    }

    let imm_parent: Vec<Option<usize>> = visible
        .iter()
        .enumerate()
        .map(|(idx, (key, session, _))| {
            let asker = session.from.as_ref()?;
            let parent_key = resolve_parent(key, asker)?;
            let parent_idx = *index_by_key.get(&parent_key)?;
            (parent_idx != idx).then_some(parent_idx)
        })
        .collect();

    let mut root_of: Vec<Option<usize>> = vec![None; visible.len()];
    for i in 0..visible.len() {
        if imm_parent[i].is_none() {
            continue;
        }
        let mut cur = i;
        let mut seen = HashSet::from([i]);
        while let Some(p) = imm_parent[cur] {
            if !seen.insert(p) {
                cur = *seen.iter().min().unwrap_or(&i);
                break;
            }
            cur = p;
        }
        if cur != i {
            root_of[i] = Some(cur);
        }
    }

    let mut children_by_root: HashMap<usize, Vec<(usize, Option<String>)>> = HashMap::new();
    for (i, root_idx) in root_of.iter().enumerate() {
        if let Some(root_idx) = root_idx {
            let via = imm_parent[i].filter(|&p| p != *root_idx).map(|p| visible[p].1.id.0.clone());
            children_by_root.entry(*root_idx).or_default().push((i, via));
        }
    }

    // Group top-level non-team sessions sharing the same caller-defined bot-plugin group key
    // (partitioned by settled state so settled history never pops back into active buckets) into
    // one collapsible thread: prefer a general no-project chat as the root (Muse main chat), with
    // project side-chats, older chats, and any spawned sub-sessions folded underneath.
    let mut plugin_buckets: HashMap<(String, bool), Vec<usize>> = HashMap::new();
    for (i, (key, session, _)) in visible.iter().enumerate() {
        if root_of[i].is_some() || led_team(session).is_some() {
            continue;
        }
        if let Some(group_key) = plugin_group(key, session) {
            plugin_buckets.entry((group_key, session.settled)).or_default().push(i);
        }
    }
    let mut plugin_grouped_roots: HashSet<usize> = HashSet::new();
    for members in plugin_buckets.into_values() {
        if members.len() < 2 {
            continue;
        }
        let Some(&root_idx) = members.iter().min_by_key(|&&idx| {
            let session = visible[idx].1;
            let has_project = !session.projects.is_empty();
            let has_children = children_by_root.get(&idx).is_some_and(|kids| !kids.is_empty());
            let recent = session.updated_ms.max(session.created_ms);
            (has_project, !has_children, visible[idx].2, Reverse(recent), idx)
        }) else {
            continue;
        };
        plugin_grouped_roots.insert(root_idx);
        let mut extra_children: Vec<(usize, Option<String>)> = Vec::new();
        for member_idx in members {
            if member_idx == root_idx {
                continue;
            }
            root_of[member_idx] = Some(root_idx);
            extra_children.push((member_idx, None));
            if let Some(grandchildren) = children_by_root.remove(&member_idx) {
                let via_member = visible[member_idx].1.id.0.clone();
                for (gc_idx, existing_via) in grandchildren {
                    root_of[gc_idx] = Some(root_idx);
                    extra_children.push((gc_idx, existing_via.or_else(|| Some(via_member.clone()))));
                }
            }
        }
        children_by_root.entry(root_idx).or_default().extend(extra_children);
    }

    let activity = |i: usize| sidecar_of(&visible[i].0);
    let standing = |root: usize, kids: &[(usize, Option<String>)]| {
        let root_session = visible[root].1;
        let mut can_finish = !root_session.archived
            && ended(root_session)
            && (kids.is_empty() || shown_state(root_session) != SessionState::Running)
            && !activity(root).is_some_and(SidecarActivity::is_active)
            && !led_team(root_session).is_some_and(|team| team.working > 0 || team.needs_you > 0);
        let mut settled = root_session.settled;
        for (kid, _) in kids {
            let child = visible[*kid].1;
            can_finish &= ended(child)
                && shown_state(child) != SessionState::Running
                && !activity(*kid).is_some_and(SidecarActivity::is_active);
            settled &= child.settled;
        }
        (can_finish && !settled, settled)
    };
    let begun = |root: usize, kids: &[(usize, Option<String>)]| {
        let sidecar_begun = std::iter::once(root)
            .chain(kids.iter().map(|(kid, _)| *kid))
            .filter_map(activity)
            .fold(0, |latest, sidecars| latest.max(sidecars.working_begun));
        thread_begun(visible[root].1, kids.iter().map(|(kid, _)| visible[*kid].1), sidecar_begun)
    };
    let mut out: Vec<(u64, ThreadSpec<K>)> = Vec::new();
    for (i, (key, session, own)) in visible.iter().enumerate() {
        if root_of[i].is_some() {
            continue;
        }
        let mut kids = children_by_root.remove(&i).unwrap_or_default();
        if let [(only, _)] = kids[..]
            && led_team(session).is_none()
            && !plugin_grouped_roots.contains(&i)
        {
            let (child, _, childs) = &visible[only];
            let (root_settle, root_settled) = standing(i, &[]);
            let (child_settle, child_settled) = standing(only, &[]);
            // Side by side they hold one place, the newer one's, as a team does.
            let together = if own == childs { begun(i, &kids) } else { begun(i, &[]) };
            let childs_place = if own == childs { together } else { begun(only, &[]) };
            out.push((
                together,
                ThreadSpec {
                    root: key.clone(),
                    bucket: *own,
                    can_settle: root_settle,
                    settled: root_settled,
                    plugin_grouped: false,
                    children: Vec::new(),
                },
            ));
            out.push((
                childs_place,
                ThreadSpec {
                    root: child.clone(),
                    bucket: *childs,
                    can_settle: child_settle,
                    settled: child_settled,
                    plugin_grouped: false,
                    children: Vec::new(),
                },
            ));
            continue;
        }
        kids.sort_by_key(|(child_idx, _)| child_urgency_rank(visible[*child_idx].1, activity(*child_idx)));
        let bucket = kids.iter().map(|(child_idx, _)| visible[*child_idx].2).fold(*own, InboxBucket::min);
        let (can_settle, settled) = standing(i, &kids);
        let placed = begun(i, &kids);
        let children = kids.into_iter().map(|(child_idx, via)| (visible[child_idx].0.clone(), via)).collect();
        let plugin_grouped = plugin_grouped_roots.contains(&i);
        out.push((placed, ThreadSpec { root: key.clone(), bucket, can_settle, settled, plugin_grouped, children }));
    }
    // Stable, so the other buckets keep the order given, and a pair that shares a place stays a pair.
    out.sort_by_key(|(begun, spec)| {
        (spec.bucket, Reverse(if spec.bucket == InboxBucket::Working { *begun } else { 0 }))
    });
    out.into_iter().map(|(_, spec)| spec).collect()
}

/// Whether `plugin_id` on `host` is a persistent chat-bridge bot plugin (such as Discord or Slack)
/// whose sessions should fold into one collapsible thread in the sidebar.
pub(crate) fn is_bot_chat_plugin(host: Host, plugin_id: &str) -> bool {
    let id = plugin_id.trim();
    if id.is_empty() {
        return false;
    }
    host.with_plugin(id, |p| {
        p.single_host
            && p.inject.iter().any(|cap| cap == "sessions.wake")
            && p.hooks.iter().any(|h| h == "session.turn.after")
    })
    .unwrap_or_else(|| matches!(id.to_ascii_lowercase().as_str(), "discord" | "slack"))
}

/// Per-host sidebar folding key for chat-bridge bot plugin sessions (`None` for ordinary sessions,
/// non-bot plugins such as Linear/Mobile OTA, or offline/unmatched hosts).
pub(crate) fn resolve_bot_plugin_group(key: &SessionKey, session: &SessionSummary, hosts: &[Host]) -> Option<String> {
    if session.is_scheduled() {
        return None;
    }
    let plugin_id = icebow_proto::session_plugin_origin(session)?;
    let host = hosts.iter().find(|h| *h.place().home() == key.0)?;
    is_bot_chat_plugin(*host, plugin_id).then(|| format!("{}\0{}", key.0.display(), plugin_id.to_ascii_lowercase()))
}

/// Precomputed host metadata table for a single pass over sessions, avoiding repeated per-session
/// `Host::answers_to`, `Host::place`, and `Host::stable_host_id` reactive reads and clones.
pub(crate) struct HostIndex {
    entries: Vec<HostIndexEntry>,
}

struct HostIndexEntry {
    host: Host,
    home: PathBuf,
    computer_name: String,
    called: String,
    stable_host_id: Option<icebow_proto::HostId>,
}

fn names_match(candidate: &str, query: &str) -> bool {
    if candidate.is_empty() {
        return false;
    }
    if candidate.is_ascii() && query.is_ascii() {
        candidate.eq_ignore_ascii_case(query)
    } else {
        candidate.to_lowercase() == query.to_lowercase()
    }
}

impl HostIndex {
    pub(crate) fn new(hosts: &[Host]) -> Self {
        let entries = hosts
            .iter()
            .map(|&host| HostIndexEntry {
                host,
                home: host.with_home(std::path::Path::to_path_buf),
                computer_name: host.computer_name().trim().to_owned(),
                called: host.called().trim().to_owned(),
                stable_host_id: host.stable_host_id(),
            })
            .collect();
        Self { entries }
    }

    pub(crate) fn host(&self, idx: usize) -> Host {
        self.entries[idx].host
    }

    pub(crate) fn home(&self, idx: usize) -> &std::path::Path {
        self.entries[idx].home.as_path()
    }

    pub(crate) fn home_buf(&self, idx: usize) -> PathBuf {
        self.entries[idx].home.clone()
    }

    pub(crate) fn index_of_home(&self, home: &std::path::Path) -> Option<usize> {
        self.entries.iter().position(|entry| entry.home.as_path() == home)
    }

    pub(crate) fn resolve_asker_host(&self, child_host_idx: usize, asker: &Asker) -> Option<usize> {
        let on = asker.on.trim();
        if on.is_empty() {
            return Some(child_host_idx);
        }
        self.entries.iter().position(|entry| names_match(&entry.computer_name, on) || names_match(&entry.called, on))
    }

    pub(crate) fn resolve_sidecar_host(&self, child_host_idx: usize, sidecar: &SessionSidecar) -> Option<usize> {
        match sidecar.parent_host.as_ref() {
            Some(host_id) => self.entries.iter().position(|entry| entry.stable_host_id.as_ref() == Some(host_id)),
            None => Some(child_host_idx),
        }
    }

    pub(crate) fn resolve_bot_plugin_group(&self, host_idx: usize, session: &SessionSummary) -> Option<String> {
        if session.is_scheduled() {
            return None;
        }
        let plugin_id = icebow_proto::session_plugin_origin(session)?;
        let entry = &self.entries[host_idx];
        is_bot_chat_plugin(entry.host, plugin_id)
            .then(|| format!("{}\0{}", entry.home.display(), plugin_id.to_ascii_lowercase()))
    }
}

pub(crate) fn resolve_asker_parent(child_key: &SessionKey, asker: &Asker, hosts: &[Host]) -> Option<SessionKey> {
    let on = asker.on.trim();
    if on.is_empty() {
        return Some((child_key.0.clone(), asker.session.clone()));
    }
    let host = hosts.iter().find(|host| host.answers_to(on))?;
    Some((host.place().home().clone(), asker.session.clone()))
}

/// When the work of a thread began: that of the newest of its sessions at work.
fn thread_begun<'a>(
    root: &SessionSummary,
    children: impl IntoIterator<Item = &'a SessionSummary>,
    sidecar_working_begun: u64,
) -> u64 {
    let mut best = if at_work(root) { crate::desk::begun(root) } else { 0 };
    for child in children {
        if at_work(child) {
            best = best.max(crate::desk::begun(child));
        }
    }
    best = best.max(sidecar_working_begun);
    if best == 0 { crate::desk::begun(root) } else { best }
}

/// Steps by `dir` (`-1` = up/previous, `+1` = down/next) inside an already-ordered top-to-bottom
/// list, wrapping cleanly at the ends. When `current` is absent from `list`, stepping down (`dir >=
/// 0`) selects the top item and stepping up (`dir < 0`) selects the bottom item.
pub(crate) fn pick_from_ordered<'a, T, K: PartialEq>(
    list: &[&'a T],
    current: Option<&K>,
    dir: isize,
    key: impl Fn(&T) -> K,
) -> Option<&'a T> {
    if list.is_empty() {
        return None;
    }
    let next_idx = match current.and_then(|cur| list.iter().position(|item| key(item) == *cur)) {
        Some(pos) => (pos as isize + dir).rem_euclid(list.len() as isize) as usize,
        None if dir >= 0 => 0,
        None => list.len() - 1,
    };
    Some(list[next_idx])
}

/// Picks the next (`dir = 1`, moving down) or previous (`dir = -1`, moving up) session in the exact
/// visual top-to-bottom order shown in the sidebar (`Needs you -> Pinned -> Working by begun -> Done`,
/// plus `Settled` when expanded or when no active sessions exist), respecting expanded/collapsed
/// thread children.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn pick_step_session<'a, T, K, P, S, E>(
    sessions: &'a [T],
    current: Option<&K>,
    dir: isize,
    include_settled: bool,
    key: impl Fn(&T) -> K,
    summary: impl Fn(&T) -> &SessionSummary,
    resolve_parent: P,
    resolve_sidecar: S,
    is_expanded: E,
) -> Option<&'a T>
where
    K: Clone + Eq + Hash,
    P: Fn(&K, &Asker) -> Option<K>,
    S: Fn(&K, &SessionSidecar) -> Option<K>,
    E: Fn(&K, &[&'a T]) -> bool,
{
    pick_step_session_with_plugins(
        sessions,
        current,
        dir,
        include_settled,
        key,
        summary,
        resolve_parent,
        resolve_sidecar,
        |_, _| None,
        is_expanded,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn pick_step_session_with_plugins<'a, T, K, P, S, G, E>(
    sessions: &'a [T],
    current: Option<&K>,
    dir: isize,
    include_settled: bool,
    key: impl Fn(&T) -> K,
    summary: impl Fn(&T) -> &SessionSummary,
    resolve_parent: P,
    resolve_sidecar: S,
    plugin_group: G,
    is_expanded: E,
) -> Option<&'a T>
where
    K: Clone + Eq + Hash,
    P: Fn(&K, &Asker) -> Option<K>,
    S: Fn(&K, &SessionSidecar) -> Option<K>,
    G: Fn(&K, &SessionSummary) -> Option<String>,
    E: Fn(&K, &[&'a T]) -> bool,
{
    let mut by_key: HashMap<K, &'a T> = HashMap::with_capacity(sessions.len());
    let mut all_pairs: Vec<(K, &SessionSummary)> = Vec::with_capacity(sessions.len());
    for item in sessions {
        let s = summary(item);
        let k = key(item);
        if s.role.is_none() {
            by_key.entry(k.clone()).or_insert(item);
        }
        all_pairs.push((k, s));
    }

    let sidecars = collect_sidecar_activity(&all_pairs, resolve_sidecar);
    let threads = group_session_threads(&all_pairs, &sidecars, resolve_parent, plugin_group);
    let push_threads = |specs: Vec<&ThreadSpec<K>>, dst: &mut Vec<&'a T>| {
        for spec in specs {
            let Some(&root_item) = by_key.get(&spec.root) else { continue };
            dst.push(root_item);
            if !spec.children.is_empty() {
                let child_items: Vec<&'a T> =
                    spec.children.iter().filter_map(|(ck, _)| by_key.get(ck).copied()).collect();
                if is_expanded(&spec.root, &child_items) {
                    dst.extend(child_items);
                }
            }
        }
    };

    let bucket_specs =
        |bucket: InboxBucket| -> Vec<&ThreadSpec<K>> { threads.iter().filter(|t| t.bucket == bucket).collect() };

    let mut active: Vec<&'a T> = Vec::new();
    push_threads(bucket_specs(InboxBucket::NeedsYou), &mut active);
    push_threads(bucket_specs(InboxBucket::Pinned), &mut active);
    push_threads(bucket_specs(InboxBucket::Working), &mut active);
    push_threads(bucket_specs(InboxBucket::Done), &mut active);

    let mut settled: Vec<&'a T> = Vec::new();
    push_threads(bucket_specs(InboxBucket::Settled), &mut settled);

    let ordered = if include_settled {
        active.extend(settled);
        active
    } else if !active.is_empty() {
        active
    } else {
        settled
    };

    pick_from_ordered(&ordered, current, dir, key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(state: SessionState, settled: bool, pinned: bool, archived: bool) -> SessionSummary {
        SessionSummary {
            pinned,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            project_paths: Vec::new(),
            id: SessionId("w1".into()),
            title: String::new(),
            asked: None,
            projects: Vec::new(),
            state,
            says: String::new(),
            updated_ms: 0,
            settled,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived,
            created_ms: 0,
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
        }
    }

    #[test]
    fn pinned_sessions_stay_in_pinned_unless_waiting_or_archived() {
        let pinned_running = summary(SessionState::Running, false, true, false);
        assert!(in_pinned(&pinned_running));
        assert!(!in_working(&pinned_running));
        assert!(at_work(&pinned_running), "Glance still sees pinned running sessions as working");

        let pinned_done = summary(SessionState::Done, false, true, false);
        assert!(in_pinned(&pinned_done));
        assert!(!in_done(&pinned_done));

        let pinned_settled = summary(SessionState::Done, true, true, false);
        assert!(in_pinned(&pinned_settled));
        assert!(!in_settled(&pinned_settled));

        let pinned_waiting = summary(SessionState::Waiting, false, true, false);
        assert!(needs_you(&pinned_waiting), "a waiting pinned session promotes to Needs you");
        assert!(!in_pinned(&pinned_waiting));

        let archived_pinned = summary(SessionState::Done, false, true, true);
        assert!(!in_pinned(&archived_pinned));
    }

    fn bot_plugin_group(host: &str, session: &SessionSummary) -> Option<String> {
        let plugin = icebow_proto::session_plugin_origin(session)?;
        matches!(plugin, "discord" | "slack").then(|| format!("{host}\0{plugin}"))
    }

    #[test]
    fn same_plugin_sessions_fold_into_one_thread_preferring_general_main_chat() {
        let mut renamed_discord = summary(SessionState::Done, false, false, false);
        renamed_discord.id = SessionId("w-y4btaz".into());
        renamed_discord.title = "Fix Discord plugin mention bug fixing".into();
        renamed_discord.asked = Some("[Plugin `discord`]\n\nCan you fix bugs directly from my mention?".into());
        renamed_discord.updated_ms = 200;

        let mut unrenamed_discord = summary(SessionState::Done, false, false, false);
        unrenamed_discord.id = SessionId("w-0j925y".into());
        unrenamed_discord.title = "[Plugin `discord`]\n\nCan you hear me?".into();
        unrenamed_discord.updated_ms = 100;

        let mut project_discord = summary(SessionState::Running, false, false, false);
        project_discord.id = SessionId("w-proj01".into());
        project_discord.title = "Fix Safari OAuth".into();
        project_discord.asked = Some("[Plugin `discord`]\n\nFix Safari OAuth".into());
        project_discord.projects = vec!["Icebow".into()];
        project_discord.updated_ms = 300;
        project_discord.since_ms = 300;

        let mut settled_discord = summary(SessionState::Done, true, false, false);
        settled_discord.id = SessionId("w-old001".into());
        settled_discord.title = "[Plugin `discord`]\n\nYesterday chat".into();
        settled_discord.updated_ms = 50;

        let mut local = summary(SessionState::Done, false, false, false);
        local.id = SessionId("w-local1".into());
        local.title = "Regular coding session".into();
        local.updated_ms = 250;

        let items = vec![
            (("Mac", "w-proj01"), &project_discord),
            (("Mac", "w-y4btaz"), &renamed_discord),
            (("Mac", "w-0j925y"), &unrenamed_discord),
            (("Mac", "w-local1"), &local),
            (("Mac", "w-old001"), &settled_discord),
        ];
        let threads =
            group_session_threads(&items, &HashMap::new(), |_, _| None, |(host, _), s| bot_plugin_group(host, s));

        // Active Discord chats fold into ONE thread rooted at the newest general (no-project) chat,
        // promoted to Working because its Icebow side-chat is running.
        let discord_active = threads.iter().find(|t| t.root == ("Mac", "w-y4btaz")).expect("general chat is root");
        assert!(discord_active.plugin_grouped);
        assert_eq!(discord_active.bucket, InboxBucket::Working);
        let child_ids: Vec<&str> = discord_active.children.iter().map(|((_, id), _)| *id).collect();
        assert_eq!(child_ids, vec!["w-proj01", "w-0j925y"]);
        assert!(!discord_active.can_settle, "running child prevents settling the group");

        // Settled Discord chat stays in Settled and is never pulled into active Working/Done.
        let discord_settled = threads.iter().find(|t| t.root == ("Mac", "w-old001")).expect("settled stays separate");
        assert_eq!(discord_settled.bucket, InboxBucket::Settled);
        assert!(discord_settled.children.is_empty());

        // Local chat stays untouched in Done.
        let local_thread = threads.iter().find(|t| t.root == ("Mac", "w-local1")).expect("local unaffected");
        assert_eq!(local_thread.bucket, InboxBucket::Done);
        assert!(local_thread.children.is_empty());
    }

    #[test]
    fn two_done_plugin_sessions_still_fold_into_a_single_collapsible_thread() {
        let mut newer = summary(SessionState::Done, false, false, false);
        newer.id = SessionId("w-y4btaz".into());
        newer.title = "Fix Discord plugin mention bug fixing".into();
        newer.asked = Some("[Plugin `discord`]\n\nCan you fix bugs?".into());
        newer.updated_ms = 200;

        let mut older = summary(SessionState::Done, false, false, false);
        older.id = SessionId("w-0j925y".into());
        older.title = "[Plugin `discord`]\n\nCan you hear me?".into();
        older.updated_ms = 100;

        let items = vec![(("Mac", "w-y4btaz"), &newer), (("Mac", "w-0j925y"), &older)];
        let threads =
            group_session_threads(&items, &HashMap::new(), |_, _| None, |(host, _), s| bot_plugin_group(host, s));
        assert_eq!(threads.len(), 1, "two chats from the same plugin collapse into one sidebar thread");
        assert_eq!(threads[0].root, ("Mac", "w-y4btaz"));
        assert!(threads[0].plugin_grouped);
        assert_eq!(threads[0].children, vec![(("Mac", "w-0j925y"), None)]);
        assert!(threads[0].can_settle);
    }

    #[test]
    fn plugin_folding_keeps_main_chat_with_spawned_child_folded_and_scopes_per_host_and_bot_plugins() {
        // Main Discord chat on Mac spawns a child session AND there is a Discord project chat on Mac.
        let mut main_chat = summary(SessionState::Done, false, false, false);
        main_chat.id = SessionId("w-main".into());
        main_chat.title = "Discord main chat".into();
        main_chat.asked = Some("[Plugin `discord`]\n\nHello".into());
        main_chat.updated_ms = 200;

        let mut spawned = summary(SessionState::Done, false, false, false);
        spawned.id = SessionId("w-sub".into());
        spawned.title = "Subtask spawned by main".into();
        spawned.from = Some(Asker {
            session: SessionId("w-main".into()),
            title: String::new(),
            on: String::new(),
            hops: 1,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        });
        spawned.updated_ms = 210;

        let mut proj_chat = summary(SessionState::Done, false, false, false);
        proj_chat.id = SessionId("w-proj".into());
        proj_chat.title = "Fix OAuth".into();
        proj_chat.asked = Some("[Plugin `discord`]\n\nFix OAuth".into());
        proj_chat.projects = vec!["Icebow".into()];
        proj_chat.updated_ms = 220;

        // A Discord chat on a DIFFERENT computer (ROCKYPC) must stay in its own row, not fold into Mac.
        let mut pc_discord = summary(SessionState::Done, false, false, false);
        pc_discord.id = SessionId("w-pc".into());
        pc_discord.title = "PC Discord chat".into();
        pc_discord.asked = Some("[Plugin `discord`]\n\nCheck GPU".into());
        pc_discord.updated_ms = 230;

        // Two non-bot plugin sessions (Linear) must NOT fold together.
        let mut lin_a = summary(SessionState::Done, false, false, false);
        lin_a.id = SessionId("w-lin1".into());
        lin_a.title = "[Plugin `linear`]\n\nENG-1".into();
        let mut lin_b = summary(SessionState::Done, false, false, false);
        lin_b.id = SessionId("w-lin2".into());
        lin_b.title = "[Plugin `linear`]\n\nENG-2".into();

        let items = vec![
            (("Mac", "w-main"), &main_chat),
            (("Mac", "w-sub"), &spawned),
            (("Mac", "w-proj"), &proj_chat),
            (("PC", "w-pc"), &pc_discord),
            (("Mac", "w-lin1"), &lin_a),
            (("Mac", "w-lin2"), &lin_b),
        ];
        let threads = group_session_threads(
            &items,
            &HashMap::new(),
            |(host, _), asker| {
                Some((*host, items.iter().find(|((h, id), _)| h == host && *id == asker.session.0.as_str())?.0.1))
            },
            |(host, _), s| bot_plugin_group(host, s),
        );

        let mac_discord = threads.iter().find(|t| t.root == ("Mac", "w-main")).expect("main stays folded root");
        assert!(mac_discord.plugin_grouped);
        let child_ids: Vec<&str> = mac_discord.children.iter().map(|((_, id), _)| *id).collect();
        assert!(child_ids.contains(&"w-sub") && child_ids.contains(&"w-proj"), "got {child_ids:?}");
        assert_eq!(child_ids.len(), 2);

        let pc_thread = threads.iter().find(|t| t.root == ("PC", "w-pc")).expect("other computer stays separate");
        assert!(!pc_thread.plugin_grouped);
        assert!(pc_thread.children.is_empty());

        assert!(threads.iter().any(|t| t.root == ("Mac", "w-lin1") && t.children.is_empty()));
        assert!(threads.iter().any(|t| t.root == ("Mac", "w-lin2") && t.children.is_empty()));
    }
}
