//! Per-session Right Stage sidecar state, strict session-following resolution, and background
//! working/unread activity tracking.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use icebow_proto::{SessionId, SessionState};

use super::order::SessionKey;
use crate::prefs::SavedSidecarPane;

/// Remembered Right Stage sidecar state for a single parent session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SessionSidecarPane {
    /// Whether the sidecar pane should be open in Right Stage when this parent session is active.
    pub open: bool,
    /// The last bound sidecar focused for this parent session (preserved even when closed so
    /// reopening restores the same sidecar).
    pub focused: Option<SessionKey>,
}

impl SessionSidecarPane {
    pub(crate) fn from_saved(saved: SavedSidecarPane) -> Self {
        Self { open: saved.open, focused: saved.focused.map(|(home, id)| (home, SessionId(id))) }
    }

    pub(crate) fn to_saved(&self) -> SavedSidecarPane {
        SavedSidecarPane {
            open: self.open,
            focused: self.focused.as_ref().map(|(home, id)| (home.clone(), id.0.clone())),
        }
    }
}

/// Resolves which bound sidecar (if any) should be shown in Right Stage for the active parent
/// session, given its remembered [`SessionSidecarPane`] and its currently active (non-archived,
/// non-settled) bound sidecars.
pub(crate) fn resolve_session_sidecar_to_show(
    pane: Option<&SessionSidecarPane>,
    bound: &[SessionKey],
) -> Option<SessionKey> {
    let pane = pane?;
    if !pane.open || bound.is_empty() {
        return None;
    }
    if let Some(focused) = &pane.focused
        && bound.contains(focused)
    {
        return Some(focused.clone());
    }
    bound.first().cloned()
}

/// Returns whether a freshly received `Update::SidecarInvoked` for `invoked_parent` should
/// immediately focus the parent and open its sidecar in Right Stage, versus silently recording
/// the sidecar as open for `invoked_parent` so switching back later restores it.
///
/// Auto-focuses when the user is already viewing `invoked_parent`, or when the user is on the
/// blank New Session view (`active_session.is_none()`) and `invoked_parent` is a newly created
/// draft parent (`parent_is_draft`). Never yanks the user away from another open session.
pub(crate) fn should_auto_focus_invoked_sidecar(
    active_session: Option<&SessionKey>,
    invoked_parent: &SessionKey,
    parent_is_draft: bool,
) -> bool {
    match active_session {
        Some(active) => active == invoked_parent,
        None => parent_is_draft,
    }
}

/// Lightweight snapshot of a bound sidecar session used to detect background completions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SidecarSnapshot {
    pub key: SessionKey,
    pub state: SessionState,
    pub turns: u64,
    pub updated_ms: u64,
    pub settled: bool,
    pub archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedSidecar {
    last_state: SessionState,
    last_turns: u64,
    last_updated_ms: u64,
    unread: bool,
}

/// Tracks which bound sidecars have produced an unread reply while collapsed or while the user
/// was viewing another session.
#[derive(Debug, Default)]
pub(crate) struct SidecarActivityTracker {
    seeded_hosts: HashSet<PathBuf>,
    entries: HashMap<SessionKey, TrackedSidecar>,
}

impl SidecarActivityTracker {
    /// Reconciles live sidecar snapshots against previously observed states.
    ///
    /// - Initial snapshots for a host seed baseline state without marking historical completed
    ///   sidecars unread.
    /// - Subsequent transitions from `Running`/`Waiting` to `Done`, or new completed turns on a
    ///   `Done` sidecar while `viewed_sidecar != Some(&snap.key)`, mark that sidecar unread.
    /// - Viewing a sidecar (`viewed_sidecar == Some(&snap.key)`) clears its unread flag.
    /// - Archived, settled, or removed sidecars are cleaned up.
    ///
    /// Returns `true` if any unread flag changed.
    pub(crate) fn reconcile(
        &mut self,
        synced_hosts: &[PathBuf],
        snapshots: &[SidecarSnapshot],
        viewed_sidecar: Option<&SessionKey>,
    ) -> bool {
        let mut changed = false;
        let synced_set: HashSet<&PathBuf> = synced_hosts.iter().collect();
        let mut live_keys: HashSet<SessionKey> = HashSet::with_capacity(snapshots.len());

        for snap in snapshots {
            let host_seeded = self.seeded_hosts.contains(&snap.key.0);
            if snap.archived || snap.settled {
                if let Some(prev) = self.entries.remove(&snap.key)
                    && prev.unread
                {
                    changed = true;
                }
                continue;
            }
            live_keys.insert(snap.key.clone());
            let is_viewed = viewed_sidecar == Some(&snap.key);

            if let Some(entry) = self.entries.get_mut(&snap.key) {
                let prev_unread = entry.unread;
                if is_viewed {
                    entry.unread = false;
                } else {
                    let was_active = matches!(entry.last_state, SessionState::Running | SessionState::Waiting);
                    let became_done = was_active && snap.state == SessionState::Done;
                    let new_done_turn = snap.state == SessionState::Done
                        && (snap.turns > entry.last_turns
                            || (snap.turns > 0 && snap.updated_ms > entry.last_updated_ms));
                    if became_done || new_done_turn {
                        entry.unread = true;
                    } else if snap.state == SessionState::Running {
                        entry.unread = false;
                    }
                }
                entry.last_state = snap.state;
                entry.last_turns = snap.turns;
                entry.last_updated_ms = snap.updated_ms;
                if entry.unread != prev_unread {
                    changed = true;
                }
            } else {
                // First time seeing this sidecar: only mark unread if its host was already seeded
                // (meaning it was spawned during this app run) and it already finished off-screen.
                let unread = host_seeded && !is_viewed && snap.state == SessionState::Done && snap.turns > 0;
                if unread {
                    changed = true;
                }
                self.entries.insert(
                    snap.key.clone(),
                    TrackedSidecar {
                        last_state: snap.state,
                        last_turns: snap.turns,
                        last_updated_ms: snap.updated_ms,
                        unread,
                    },
                );
            }
        }

        for host in synced_hosts {
            self.seeded_hosts.insert(host.clone());
        }

        self.entries.retain(|key, entry| {
            if !synced_set.contains(&key.0) || live_keys.contains(key) {
                true
            } else {
                if entry.unread {
                    changed = true;
                }
                false
            }
        });

        changed
    }

    pub(crate) fn mark_viewed(&mut self, key: &SessionKey) -> bool {
        if let Some(entry) = self.entries.get_mut(key)
            && entry.unread
        {
            entry.unread = false;
            return true;
        }
        false
    }

    #[cfg(test)]
    pub(crate) fn forget(&mut self, key: &SessionKey) -> bool {
        self.entries.remove(key).is_some_and(|entry| entry.unread)
    }

    pub(crate) fn is_unread(&self, key: &SessionKey) -> bool {
        self.entries.get(key).is_some_and(|entry| entry.unread)
    }

    pub(crate) fn is_unread_parts(&self, home: &std::path::Path, id: &SessionId) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        self.entries.iter().any(|((k_home, k_id), entry)| entry.unread && k_id == id && k_home.as_path() == home)
    }
}

/// Summary status for the subtle sidecar activity indicator on a parent session row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SidecarActivityKind {
    Attention,
    Working,
    Unread,
}

/// Picks the highest-priority background sidecar activity for a parent session row.
/// Returns `None` when all bound sidecars are idle and read so idle sessions stay clean.
pub(crate) fn summarize_row_activity<'a>(
    sidecars: impl IntoIterator<Item = (&'a str, SessionState, bool, bool)>,
) -> Option<(String, SidecarActivityKind, usize)> {
    let mut attention: Option<String> = None;
    let mut attention_count = 0usize;
    let mut working: Option<String> = None;
    let mut working_count = 0usize;
    let mut unread: Option<String> = None;
    let mut unread_count = 0usize;

    for (handle, state, has_request, is_unread) in sidecars {
        if state == SessionState::Waiting || has_request {
            attention_count += 1;
            if attention.is_none() {
                attention = Some(handle.to_owned());
            }
        } else if state == SessionState::Running {
            working_count += 1;
            if working.is_none() {
                working = Some(handle.to_owned());
            }
        } else if is_unread {
            unread_count += 1;
            if unread.is_none() {
                unread = Some(handle.to_owned());
            }
        }
    }

    if let Some(handle) = attention {
        Some((handle, SidecarActivityKind::Attention, attention_count))
    } else if let Some(handle) = working {
        Some((handle, SidecarActivityKind::Working, working_count))
    } else {
        unread.map(|handle| (handle, SidecarActivityKind::Unread, unread_count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(host: &str, id: &str) -> SessionKey {
        (PathBuf::from(host), SessionId(id.to_owned()))
    }

    #[test]
    fn resolve_session_sidecar_follows_open_and_focused_state() {
        let s1 = key("/local", "w-side1");
        let s2 = key("/local", "w-side2");
        let bound = vec![s1.clone(), s2.clone()];

        // Never opened -> None.
        assert_eq!(resolve_session_sidecar_to_show(None, &bound), None);

        // Explicitly closed -> stays collapsed even though focused is remembered.
        let closed = SessionSidecarPane { open: false, focused: Some(s2.clone()) };
        assert_eq!(resolve_session_sidecar_to_show(Some(&closed), &bound), None);

        // Open with focused s2 -> restores s2.
        let open_s2 = SessionSidecarPane { open: true, focused: Some(s2.clone()) };
        assert_eq!(resolve_session_sidecar_to_show(Some(&open_s2), &bound), Some(s2.clone()));

        // Open with stale focused id -> falls back to first live bound sidecar.
        let open_stale = SessionSidecarPane { open: true, focused: Some(key("/local", "w-gone")) };
        assert_eq!(resolve_session_sidecar_to_show(Some(&open_stale), &bound), Some(s1));

        // Open with no live bound sidecars -> None.
        assert_eq!(resolve_session_sidecar_to_show(Some(&open_s2), &[]), None);
    }

    #[test]
    fn sidecar_invocation_auto_focuses_only_active_session_or_new_draft() {
        let a = key("/local", "w-sessA");
        let b = key("/local", "w-sessB");

        // Invoked on active session A -> focus immediately.
        assert!(should_auto_focus_invoked_sidecar(Some(&a), &a, false));

        // User already switched to B while A's invocation was in flight -> do NOT yank user back to A.
        assert!(!should_auto_focus_invoked_sidecar(Some(&b), &a, false));
        assert!(!should_auto_focus_invoked_sidecar(Some(&b), &a, true));

        // User started a sidecar from blank New Session -> focus the newly created draft parent.
        assert!(should_auto_focus_invoked_sidecar(None, &a, true));

        // User navigated to Home while an existing non-draft session's invocation arrived -> don't yank.
        assert!(!should_auto_focus_invoked_sidecar(None, &a, false));
    }

    #[test]
    fn activity_tracker_ignores_initial_done_and_marks_background_completions_unread() {
        let host = PathBuf::from("/local");
        let s_hist = key("/local", "w-hist");
        let s_live = key("/local", "w-live");
        let mut tracker = SidecarActivityTracker::default();

        // Initial seed: s_hist is already Done, s_live is Running. Neither should be unread.
        let changed = tracker.reconcile(
            std::slice::from_ref(&host),
            &[
                SidecarSnapshot {
                    key: s_hist.clone(),
                    state: SessionState::Done,
                    turns: 2,
                    updated_ms: 100,
                    settled: false,
                    archived: false,
                },
                SidecarSnapshot {
                    key: s_live.clone(),
                    state: SessionState::Running,
                    turns: 1,
                    updated_ms: 200,
                    settled: false,
                    archived: false,
                },
            ],
            None,
        );
        assert!(!changed);
        assert!(!tracker.is_unread(&s_hist));
        assert!(!tracker.is_unread(&s_live));

        // s_live finishes while user is viewing another session -> becomes unread!
        let changed = tracker.reconcile(
            std::slice::from_ref(&host),
            &[
                SidecarSnapshot {
                    key: s_hist.clone(),
                    state: SessionState::Done,
                    turns: 2,
                    updated_ms: 100,
                    settled: false,
                    archived: false,
                },
                SidecarSnapshot {
                    key: s_live.clone(),
                    state: SessionState::Done,
                    turns: 1,
                    updated_ms: 300,
                    settled: false,
                    archived: false,
                },
            ],
            None,
        );
        assert!(changed);
        assert!(!tracker.is_unread(&s_hist));
        assert!(tracker.is_unread(&s_live));

        // Opening / viewing s_live clears its unread indicator.
        let changed = tracker.reconcile(
            std::slice::from_ref(&host),
            &[
                SidecarSnapshot {
                    key: s_hist.clone(),
                    state: SessionState::Done,
                    turns: 2,
                    updated_ms: 100,
                    settled: false,
                    archived: false,
                },
                SidecarSnapshot {
                    key: s_live.clone(),
                    state: SessionState::Done,
                    turns: 1,
                    updated_ms: 300,
                    settled: false,
                    archived: false,
                },
            ],
            Some(&s_live),
        );
        assert!(changed);
        assert!(!tracker.is_unread(&s_live));

        // A reply finishing while actively viewed is never marked unread.
        tracker.reconcile(
            std::slice::from_ref(&host),
            &[SidecarSnapshot {
                key: s_live.clone(),
                state: SessionState::Running,
                turns: 2,
                updated_ms: 400,
                settled: false,
                archived: false,
            }],
            Some(&s_live),
        );
        let changed = tracker.reconcile(
            std::slice::from_ref(&host),
            &[SidecarSnapshot {
                key: s_live.clone(),
                state: SessionState::Done,
                turns: 2,
                updated_ms: 500,
                settled: false,
                archived: false,
            }],
            Some(&s_live),
        );
        assert!(!changed);
        assert!(!tracker.is_unread(&s_live));
    }

    #[test]
    fn activity_tracker_clears_unread_on_archive_or_reset() {
        let host = PathBuf::from("/local");
        let s = key("/local", "w-side");
        let mut tracker = SidecarActivityTracker::default();
        tracker.reconcile(
            std::slice::from_ref(&host),
            &[SidecarSnapshot {
                key: s.clone(),
                state: SessionState::Running,
                turns: 1,
                updated_ms: 10,
                settled: false,
                archived: false,
            }],
            None,
        );
        tracker.reconcile(
            std::slice::from_ref(&host),
            &[SidecarSnapshot {
                key: s.clone(),
                state: SessionState::Done,
                turns: 1,
                updated_ms: 20,
                settled: false,
                archived: false,
            }],
            None,
        );
        assert!(tracker.is_unread(&s));
        assert!(tracker.forget(&s));
        assert!(!tracker.is_unread(&s));
    }

    #[test]
    fn summarize_row_activity_prioritizes_attention_then_working_then_unread() {
        assert_eq!(summarize_row_activity([("claude", SessionState::Done, false, false)]), None);
        assert_eq!(
            summarize_row_activity([
                ("claude", SessionState::Done, false, true),
                ("codex", SessionState::Running, false, false),
            ]),
            Some(("codex".to_owned(), SidecarActivityKind::Working, 1))
        );
        assert_eq!(
            summarize_row_activity([
                ("claude", SessionState::Running, false, false),
                ("codex", SessionState::Waiting, false, false),
            ]),
            Some(("codex".to_owned(), SidecarActivityKind::Attention, 1))
        );
        assert_eq!(
            summarize_row_activity([
                ("claude", SessionState::Done, false, true),
                ("codex", SessionState::Done, false, true),
            ]),
            Some(("claude".to_owned(), SidecarActivityKind::Unread, 2))
        );
    }
}
