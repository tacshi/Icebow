//! Proactive session watching priority for visible inbox items.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
};

use icebow_proto::{SessionId, SessionSummary};

use crate::desk::{
    begun as session_begun,
    order::{SidecarActivity, at_work, in_done, in_pinned, in_settled, in_working, needs_you},
};

pub(super) const INBOX_PAGE_CAP: usize = 60;
/// Maximum number of search matches proactively synced per host after the user pauses typing.
const SEARCH_SYNC_CAP: usize = 16;

/// Selects the ordered list of `(host, session_id)` pairs that should be proactively watched so
/// every visible session in the sidebar is already synced before the user opens it.
///
/// Priority per host (up to `per_host_cap` per host):
/// 1. Currently open and Beside sessions, plus their non-archived sidecars
/// 2. Needs you
/// 3. Working (newest begun first, matching the UI)
/// 4. Pinned
/// 5. Search results (when searching, up to `SEARCH_SYNC_CAP` per host)
/// 6. Visible Done sessions
/// 7. Visible Settled sessions (only when the Settled fold is expanded and not searching)
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(super) fn visible_sessions_to_sync<K: Clone + Eq + Hash>(
    sessions: &[(K, &SessionSummary)],
    sidecars: &HashMap<(K, SessionId), SidecarActivity>,
    open_ids: &[(K, SessionId)],
    settled_visible: bool,
    show_all_done: bool,
    show_all_settled: bool,
    found: Option<&[(K, SessionId)]>,
    per_host_cap: usize,
) -> Vec<(K, SessionId)> {
    visible_sessions_to_sync_with(
        sessions,
        |host, id| {
            if sidecars.is_empty() {
                return None;
            }
            sidecars.get(&(host.clone(), id.clone()))
        },
        open_ids,
        settled_visible,
        show_all_done,
        show_all_settled,
        found,
        per_host_cap,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn visible_sessions_to_sync_with<'a, K: Clone + Eq + Hash>(
    sessions: &[(K, &SessionSummary)],
    sidecar_of: impl Fn(&K, &SessionId) -> Option<&'a SidecarActivity>,
    open_ids: &[(K, SessionId)],
    settled_visible: bool,
    show_all_done: bool,
    show_all_settled: bool,
    found: Option<&[(K, SessionId)]>,
    per_host_cap: usize,
) -> Vec<(K, SessionId)> {
    let mut out: Vec<(K, SessionId)> = Vec::new();
    let mut seen: HashSet<(K, SessionId)> = HashSet::new();
    let mut per_host: HashMap<K, usize> = HashMap::new();
    let mut push = |host: &K, id: &SessionId| -> bool {
        let count = per_host.entry(host.clone()).or_insert(0);
        if *count >= per_host_cap {
            return false;
        }
        let key = (host.clone(), id.clone());
        if seen.insert(key.clone()) {
            *count += 1;
            out.push(key);
            true
        } else {
            false
        }
    };

    // 1. Open and Beside sessions + their non-archived sidecars.
    for (host, id) in open_ids {
        push(host, id);
    }
    for (host, session) in sessions {
        if !session.archived
            && let Some(role) = &session.role
            && open_ids.iter().any(|(open_host, open_id)| open_host == host && *open_id == role.parent)
        {
            push(host, &session.id);
        }
    }

    // 2. Needs you (including parents promoted by waiting sidecars, plus those waiting sidecars).
    for (host, session) in sessions {
        if session.role.is_none()
            && !session.archived
            && (needs_you(session) || sidecar_of(host, &session.id).is_some_and(SidecarActivity::has_waiting))
        {
            push(host, &session.id);
        }
    }
    for (host, session) in sessions {
        if session.role.is_some() && !session.archived && needs_you(session) {
            push(host, &session.id);
        }
    }

    // 3. Working (newest begun first, including parents promoted by working sidecars, plus active sidecars).
    let mut working: Vec<(&(K, &SessionSummary), u64)> = sessions
        .iter()
        .filter_map(|entry @ (host, session)| {
            if session.role.is_some() || session.archived || session.pinned {
                return None;
            }
            let sc = sidecar_of(host, &session.id);
            let promoted_working = sc.is_some_and(SidecarActivity::has_working);
            if in_working(session) || promoted_working {
                let begun_ms = if in_working(session) {
                    session_begun(session).max(sc.map_or(0, |s| s.working_begun))
                } else {
                    sc.map_or(0, |s| s.working_begun).max(session_begun(session))
                };
                Some((entry, begun_ms))
            } else {
                None
            }
        })
        .collect();
    working.sort_by_key(|(_, begun_ms)| std::cmp::Reverse(*begun_ms));
    for ((host, session), _) in working {
        push(host, &session.id);
    }
    for (host, session) in sessions {
        if session.role.is_some() && !session.archived && at_work(session) {
            push(host, &session.id);
        }
    }

    // 4. Pinned.
    for (host, session) in sessions {
        if session.role.is_none() && in_pinned(session) {
            push(host, &session.id);
        }
    }

    // 5. Search results (when searching), capped per host.
    if let Some(matches) = found {
        let mut search_per_host: HashMap<K, usize> = HashMap::new();
        for (host, id) in matches {
            let used = search_per_host.entry(host.clone()).or_insert(0);
            if *used >= SEARCH_SYNC_CAP {
                continue;
            }
            if push(host, id) {
                *used += 1;
            }
        }
    }

    // 6. Visible Done sessions.
    let done_limit = if show_all_done { usize::MAX } else { INBOX_PAGE_CAP };
    for (host, session) in sessions.iter().filter(|(_, s)| s.role.is_none() && in_done(s)).take(done_limit) {
        push(host, &session.id);
    }

    // 7. Visible Settled sessions (only when expanded and not searching).
    if settled_visible && found.is_none() {
        let settled_limit = if show_all_settled { usize::MAX } else { INBOX_PAGE_CAP };
        for (host, session) in sessions.iter().filter(|(_, s)| s.role.is_none() && in_settled(s)).take(settled_limit) {
            push(host, &session.id);
        }
    }

    out
}
