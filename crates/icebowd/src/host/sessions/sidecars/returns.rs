//! Automatic return of agent-assigned `@provider` sidecar consults to their parent session.
//!
//! When an agent calls MCP `consult` (`report: true`, the default) and the sidecar does not finish
//! within `wait_seconds` (or pauses on user input / recovery), Icebow tracks `(parent, role, turn)`
//! in `session_roles.report_turn` and automatically brings the finished (or failed) review back
//! into the parent chat as a quoted `@handle` reply — waking, steering, or queueing it cleanly.
//! Manual human `@provider` side chats (`report: false`) and subsequent human replies in a sidecar
//! never wake the main session.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use icebow_client::{Client, Link, SubscribeMode, Update};
use icebow_proto::{
    Call, HostId, Item, Quote, Saying, SessionId, SessionState, SessionSummary, session_error::parse_stopped_error,
};
use rusqlite::{OptionalExtension, params};
use tokio::sync::mpsc;

use super::{super::Sessions, MAX_SIDECAR_INJECT_CHARS, truncate_chars};
use crate::host::shared::{OneEach, Settings, Shared};

const REMOTE_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const DELIVERY_RETRY_DELAYS: [Duration; 4] =
    [Duration::from_millis(50), Duration::from_millis(250), Duration::from_secs(1), Duration::from_secs(2)];
const REMOTE_FETCH_RETRY_DELAYS: [Duration; 4] =
    [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(15), Duration::from_secs(30)];

#[derive(Default)]
struct ReturnState {
    /// Local sidecars currently awaited synchronously inside `consult_sidecar_wait`.
    waiting: HashMap<SessionId, u64>,
    /// Local sidecars that have a non-zero `report_turn` persisted in `session_roles`.
    pending_children: HashSet<SessionId>,
    /// Parent sessions that had a sidecar finish while they were stopped on an error or retrying.
    parents_waiting: HashSet<SessionId>,
    /// Active remote sidecar watchers keyed by `(parent, role)` -> watched `report_turn`.
    watching_remote: HashMap<(SessionId, String), u64>,
    /// Per-parent count of consecutive automated sidecar returns without user input.
    auto_wakes: HashMap<SessionId, u32>,
}

#[derive(Default)]
pub(in crate::host::sessions) struct SidecarReturns {
    state: Mutex<ReturnState>,
    /// Serializes return checks and deliveries per sidecar child session.
    delivering: OneEach,
}

impl SidecarReturns {
    fn state(&self) -> std::sync::MutexGuard<'_, ReturnState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn lock_delivery(&self, child: &SessionId) -> tokio::sync::OwnedMutexGuard<()> {
        self.delivering.turn(child).await
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingLocalReturn {
    parent: SessionId,
    role: String,
    child: SessionId,
    report_turn: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RemoteReturnWatch {
    pub(super) parent: SessionId,
    pub(super) role: String,
    pub(super) handle: String,
    pub(super) peer_id: HostId,
    pub(super) peer_computer: String,
    pub(super) child: SessionId,
    pub(super) report_turn: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SidecarOutcome {
    Pending,
    Drop,
    Ready { handle: String, body: String },
    RetryFetch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliveryOutcome {
    Delivered,
    Dropped,
    WaitingParent,
    Retry,
}

impl Sessions {
    fn count_sidecar_auto_wake(
        auto_wakes: &mut HashMap<SessionId, u32>,
        parent: &SessionId,
        max_wakes: u32,
    ) -> (bool, bool) {
        let entry = auto_wakes.entry(parent.clone()).or_insert(0);
        *entry = entry.saturating_add(1);
        (*entry <= max_wakes, *entry == max_wakes.saturating_add(1))
    }

    fn uncount_sidecar_auto_wake(auto_wakes: &mut HashMap<SessionId, u32>, parent: &SessionId) {
        if let Some(count) = auto_wakes.get_mut(parent) {
            *count = count.saturating_sub(1);
        }
    }

    /// Whether `summary` is still in progress (running, waiting for approval, recovering, or has a
    /// queued follow-up such as a typed reply waiting to release into the next turn).
    fn is_sidecar_in_progress(summary: &SessionSummary) -> bool {
        matches!(summary.state, SessionState::Running | SessionState::Waiting)
            || (summary.state == SessionState::Stopped && summary.recovering())
            || summary.held.iter().any(|h| h.error.is_none())
    }

    fn failed_sidecar_review_body(says: &str, peer_computer: Option<&str>) -> String {
        let why = says.trim();
        if !why.is_empty() {
            return format!("Could not finish: {why}");
        }
        match peer_computer {
            Some(computer) if !computer.is_empty() => format!("Could not finish the review on {computer}."),
            _ => "Could not finish the review.".to_owned(),
        }
    }

    fn remote_read_sidecar_call(watch: &RemoteReturnWatch) -> Call {
        Call::ReadSidecar {
            session: watch.parent.clone(),
            agent: watch.role.clone(),
            include_history: false,
            child: Some(watch.child.clone()),
        }
    }

    fn outcome_for_local_sidecar(
        summary: &SessionSummary,
        role_key: &str,
        report_turn: u64,
        reply: Option<String>,
    ) -> SidecarOutcome {
        if summary.archived || summary.settled {
            return SidecarOutcome::Drop;
        }
        if Self::is_sidecar_in_progress(summary) {
            return SidecarOutcome::Pending;
        }
        let handle = summary.role.as_ref().map(|r| r.handle.as_str()).filter(|h| !h.is_empty()).unwrap_or(role_key);
        match summary.state {
            SessionState::Done if summary.turns < report_turn => SidecarOutcome::Pending,
            SessionState::Done => match reply.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty()) {
                Some(text) => SidecarOutcome::Ready {
                    handle: handle.to_owned(),
                    body: truncate_chars(&text, MAX_SIDECAR_INJECT_CHARS),
                },
                None => SidecarOutcome::Drop,
            },
            SessionState::Stopped => {
                if parse_stopped_error(&summary.says).is_some() {
                    SidecarOutcome::Ready {
                        handle: handle.to_owned(),
                        body: Self::failed_sidecar_review_body(&summary.says, None),
                    }
                } else {
                    // Explicitly stopped by the person: leave Main alone.
                    SidecarOutcome::Drop
                }
            }
            SessionState::Running | SessionState::Waiting => SidecarOutcome::Pending,
        }
    }

    /// Concise tool-response note explaining that an unfinished `consult` will report back on its own.
    pub(super) fn auto_return_note(handle: &str, state: SessionState) -> String {
        match state {
            SessionState::Waiting => format!(
                "Waiting for the person in the right pane; Icebow will automatically bring @{handle}'s reply back to \
                 this session once it finishes."
            ),
            _ => format!(
                "Still running in the right pane; Icebow will automatically bring @{handle}'s reply back to this \
                 session once it finishes \u{2014} no need to poll."
            ),
        }
    }

    /// Whether a consulted sidecar turn has not yet reached a terminal state.
    pub(super) fn sidecar_turn_still_pending(summary: &SessionSummary, target_turn: u64) -> bool {
        Self::is_sidecar_in_progress(summary) || (summary.state == SessionState::Done && summary.turns < target_turn)
    }

    /// Short preview for a Main session title or queued-message row carrying a quoted sidecar reply.
    pub(in crate::host::sessions) fn quoted_sidecar_preview(about: &[Quote], prefix_handle: bool) -> Option<String> {
        about.iter().find_map(|quote| {
            quote.quoted_sidecar().map(|(handle, body)| {
                let lead = crate::agent::opening(body);
                if lead.is_empty() {
                    format!("@{handle}")
                } else if prefix_handle {
                    format!("@{handle}: {lead}")
                } else {
                    lead
                }
            })
        })
    }

    pub(super) fn set_sidecar_report_turn(
        shared: &Shared,
        parent: &SessionId,
        role: &str,
        report_turn: u64,
    ) -> Result<()> {
        let turn = i64::try_from(report_turn).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let Some(p) = crate::store::lookup_row(tx, parent)? else { return Ok(()) };
            tx.execute(
                "UPDATE session_roles SET report_turn = ?3 WHERE parent_session_id = ?1 AND role = ?2",
                params![p, role, turn],
            )?;
            Ok(())
        })
    }

    pub(super) fn claim_sidecar_report_turn(
        shared: &Shared,
        parent: &SessionId,
        role: &str,
        expected_turn: u64,
    ) -> Result<bool> {
        let turn = i64::try_from(expected_turn).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let Some(p) = crate::store::lookup_row(tx, parent)? else { return Ok(false) };
            let updated = tx.execute(
                "UPDATE session_roles
                 SET report_turn = 0
                 WHERE parent_session_id = ?1 AND role = ?2 AND report_turn = ?3",
                params![p, role, turn],
            )?;
            Ok(updated > 0)
        })
    }

    fn rearm_sidecar_report_turn(shared: &Shared, parent: &SessionId, role: &str, report_turn: u64) -> Result<bool> {
        let turn = i64::try_from(report_turn).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let Some(p) = crate::store::lookup_row(tx, parent)? else { return Ok(false) };
            let updated = tx.execute(
                "UPDATE session_roles
                 SET report_turn = ?3
                 WHERE parent_session_id = ?1 AND role = ?2 AND report_turn = 0",
                params![p, role, turn],
            )?;
            Ok(updated > 0)
        })
    }

    /// Arms automatic return for a newly started local sidecar turn before its agent task runs.
    pub(super) fn arm_local_sidecar_return(
        &self,
        parent: &SessionId,
        role: &str,
        child: &SessionId,
        turn: u64,
        wait_in_flight: bool,
    ) -> Result<()> {
        {
            let mut state = self.sidecar_returns.state();
            if wait_in_flight {
                state.waiting.insert(child.clone(), turn);
            }
            state.pending_children.insert(child.clone());
        }
        Self::set_sidecar_report_turn(&self.shared, parent, role, turn)
    }

    /// Disarms automatic return for a local sidecar (e.g. human consult, failed dispatch, or sync return).
    pub(super) fn disarm_local_sidecar_return(&self, parent: &SessionId, role: &str, child: &SessionId, turn: u64) {
        {
            let mut state = self.sidecar_returns.state();
            if state.waiting.get(child).copied() == Some(turn) {
                state.waiting.remove(child);
            }
            state.pending_children.remove(child);
        }
        let _ = Self::set_sidecar_report_turn(&self.shared, parent, role, 0);
    }

    /// Releases the synchronous `consult_sidecar_wait` lock for `(child, turn)`. When `completed` is
    /// false (timeout, `Waiting`, or caller cancellation), immediately checks whether `child`
    /// already finished so no completion slips between the wait loop and the background listener.
    pub(super) fn finish_consult_wait(self: &Arc<Self>, child: &SessionId, turn: u64, completed: bool) {
        {
            let mut state = self.sidecar_returns.state();
            if state.waiting.get(child).copied() == Some(turn) {
                state.waiting.remove(child);
            }
        }
        if !completed && let Ok(handle) = tokio::runtime::Handle::try_current() {
            let sessions = Arc::clone(self);
            let child = child.clone();
            handle.spawn(async move {
                sessions.check_local_sidecar_return(&child).await;
            });
        }
    }

    pub(super) fn forget_pending_sidecar(&self, child: &SessionId) {
        self.sidecar_returns.state().pending_children.remove(child);
    }

    pub(super) fn cancel_remote_sidecar_watch(&self, parent: &SessionId, role: &str) {
        self.sidecar_returns.state().watching_remote.remove(&(parent.clone(), role.to_owned()));
    }

    /// Whether `child` has a pending auto-return whose assigned review is still unfinished (e.g. a
    /// queued reply typed while the sidecar was waiting on a card or recovering), meaning the next
    /// user turn should carry `report_turn` forward instead of cancelling it.
    pub(in crate::host::sessions) fn sidecar_report_still_unfinished(
        &self,
        child: &SessionId,
        is_release: bool,
    ) -> bool {
        if !self.sidecar_returns.state().pending_children.contains(child) {
            return false;
        }
        if is_release {
            return true;
        }
        let Ok(Some(pending)) = Self::pending_local_return_by_child(&self.shared, child) else {
            return false;
        };
        let Ok(Some(summary)) = self.store().summary(child) else {
            return false;
        };
        Self::is_sidecar_in_progress(&summary) || summary.turns < pending.report_turn
    }

    /// Updates or clears a local sidecar's pending `report_turn` right after a user turn starts via
    /// `again()`: advances `report_turn` to the new turn when continuing an unfinished assigned
    /// review (so typing an answer to a waiting reviewer still brings back the final review), and
    /// clears it for private follow-ups after delivery.
    pub(in crate::host::sessions) fn reconcile_sidecar_report_on_child_turn(
        &self,
        child: &SessionId,
        keep_report: bool,
    ) {
        if !self.sidecar_returns.state().pending_children.contains(child) {
            return;
        }
        if keep_report {
            let Ok(new_turn) = self.store().turn(child) else { return };
            let turn = i64::try_from(new_turn).unwrap_or(i64::MAX);
            let _ = self.shared.store().write(|tx| {
                let Some(c) = crate::store::lookup_row(tx, child)? else { return Ok(()) };
                tx.execute(
                    "UPDATE session_roles SET report_turn = ?2
                     WHERE child_session_id = ?1 AND remote_host = '' AND report_turn > 0",
                    params![c, turn],
                )?;
                Ok(())
            });
            return;
        }
        self.sidecar_returns.state().pending_children.remove(child);
        let _ = self.shared.store().write(|tx| {
            let Some(c) = crate::store::lookup_row(tx, child)? else { return Ok(()) };
            tx.execute(
                "UPDATE session_roles SET report_turn = 0
                 WHERE child_session_id = ?1 AND remote_host = '' AND report_turn != 0",
                params![c],
            )?;
            Ok(())
        });
    }

    /// Disarms a pending auto-return if the parent agent explicitly read the finished turn via
    /// `read_sidecar`, preventing a redundant wake for an answer the agent already fetched.
    pub(super) fn disarm_sidecar_return_if_read(
        &self,
        parent: &SessionId,
        role: &str,
        child: Option<&SessionId>,
        read_turns: u64,
    ) {
        let cleared = self
            .shared
            .store()
            .write(|tx| {
                let Some(p) = crate::store::lookup_row(tx, parent)? else { return Ok(false) };
                let updated = tx.execute(
                    "UPDATE session_roles SET report_turn = 0
                     WHERE parent_session_id = ?1 AND role = ?2 AND report_turn > 0 AND report_turn <= ?3",
                    params![p, role, i64::try_from(read_turns).unwrap_or(i64::MAX)],
                )?;
                Ok(updated > 0)
            })
            .unwrap_or(false);
        if cleared {
            let mut state = self.sidecar_returns.state();
            if let Some(child) = child {
                state.pending_children.remove(child);
            }
            state.watching_remote.remove(&(parent.clone(), role.to_owned()));
        }
    }

    /// Handles human input to a parent session: resets its auto-return wake counter and disarms any
    /// already-finished pending return whose `@handle` the person manually quoted into `parent`.
    pub(in crate::host::sessions) fn on_user_message_sidecar_returns(&self, parent: &SessionId, about: &[Quote]) {
        self.sidecar_returns.state().auto_wakes.remove(parent);
        let handles: Vec<&str> = about.iter().filter_map(|q| q.quoted_sidecar().map(|(h, _)| h)).collect();
        if handles.is_empty() {
            return;
        }
        let Ok(pending) = Self::pending_local_returns_for_parent(&self.shared, parent) else { return };
        for entry in pending {
            let Ok(Some(summary)) = self.store().summary(&entry.child) else { continue };
            if Self::is_sidecar_in_progress(&summary) || summary.turns < entry.report_turn {
                continue;
            }
            let handle =
                summary.role.as_ref().map(|r| r.handle.as_str()).filter(|h| !h.is_empty()).unwrap_or(&entry.role);
            if handles.iter().any(|quoted| quoted.eq_ignore_ascii_case(handle)) {
                let _ = Self::claim_sidecar_report_turn(&self.shared, parent, &entry.role, entry.report_turn);
                self.forget_pending_sidecar(&entry.child);
            }
        }
    }

    /// Extracts the latest reply produced by `child` in turns `from_turn..=to_turn` (ignoring stale
    /// messages from earlier turns when a follow-up turn is still in progress).
    pub(super) fn sidecar_turn_reply(&self, child: &SessionId, from_turn: u64, to_turn: u64) -> Result<Option<String>> {
        let conversation = self.store().conversation(child)?;
        let message = conversation.iter().rev().find_map(|timed| match &timed.item {
            Item::Message { text, turn } if *turn >= from_turn && *turn <= to_turn && !text.trim().is_empty() => {
                Some(text.trim().to_owned())
            }
            _ => None,
        });
        if message.is_some() {
            return Ok(message);
        }
        // Fallback when an agent ended its turn with a standalone proposal item after the last user input.
        let proposal = conversation.iter().rev().take_while(|t| !matches!(t.item, Item::Said { .. })).find_map(
            |timed| match &timed.item {
                Item::Proposal { text } if !text.trim().is_empty() => Some(text.trim().to_owned()),
                _ => None,
            },
        );
        Ok(proposal)
    }

    fn pending_local_return_by_child(shared: &Shared, child: &SessionId) -> Result<Option<PendingLocalReturn>> {
        shared.store().read(|db| {
            let Some(c) = crate::store::lookup_row(db, child)? else { return Ok(None) };
            db.query_row(
                "SELECT COALESCE(p.public_id, 'w' || r.parent_session_id),
                        r.role,
                        COALESCE(c.public_id, 'w' || r.child_session_id),
                        r.report_turn
                 FROM session_roles r
                 LEFT JOIN sessions p ON p.id = r.parent_session_id
                 LEFT JOIN sessions c ON c.id = r.child_session_id
                 WHERE r.child_session_id = ?1 AND r.remote_host = '' AND r.report_turn > 0
                 LIMIT 1",
                params![c],
                |r| {
                    Ok(PendingLocalReturn {
                        parent: SessionId(r.get(0)?),
                        role: r.get(1)?,
                        child: SessionId(r.get(2)?),
                        report_turn: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    fn pending_local_returns_for_parent(shared: &Shared, parent: &SessionId) -> Result<Vec<PendingLocalReturn>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(Vec::new()) };
            let mut stmt = db.prepare(
                "SELECT COALESCE(p.public_id, 'w' || r.parent_session_id),
                        r.role,
                        COALESCE(c.public_id, 'w' || r.child_session_id),
                        r.report_turn
                 FROM session_roles r
                 LEFT JOIN sessions p ON p.id = r.parent_session_id
                 LEFT JOIN sessions c ON c.id = r.child_session_id
                 WHERE r.parent_session_id = ?1 AND r.remote_host = '' AND r.report_turn > 0",
            )?;
            let rows = stmt.query_map([p], |r| {
                Ok(PendingLocalReturn {
                    parent: SessionId(r.get(0)?),
                    role: r.get(1)?,
                    child: SessionId(r.get(2)?),
                    report_turn: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    fn all_pending_sidecar_returns(shared: &Shared) -> Result<(Vec<PendingLocalReturn>, Vec<RemoteReturnWatch>)> {
        shared.store().read(|db| {
            let mut stmt = db.prepare(
                "SELECT COALESCE(p.public_id, 'w' || r.parent_session_id),
                        r.role,
                        COALESCE(c.public_id, 'w' || r.child_session_id),
                        r.remote_host,
                        r.remote_child_id,
                        r.remote_computer,
                        r.report_turn
                 FROM session_roles r
                 LEFT JOIN sessions p ON p.id = r.parent_session_id
                 LEFT JOIN sessions c ON c.id = r.child_session_id
                 WHERE r.report_turn > 0",
            )?;
            let mut local = Vec::new();
            let mut remote = Vec::new();
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let parent = SessionId(r.get(0)?);
                let role: String = r.get(1)?;
                let local_child: String = r.get(2)?;
                let remote_host: String = r.get(3)?;
                let remote_child: String = r.get(4)?;
                let remote_computer: String = r.get(5)?;
                let report_turn = u64::try_from(r.get::<_, i64>(6)?).unwrap_or(0);
                if report_turn == 0 {
                    continue;
                }
                if !remote_host.is_empty() && !remote_child.is_empty() {
                    remote.push(RemoteReturnWatch {
                        parent,
                        handle: role.clone(),
                        role,
                        peer_id: HostId(remote_host),
                        peer_computer: remote_computer,
                        child: SessionId(remote_child),
                        report_turn,
                    });
                } else {
                    local.push(PendingLocalReturn { parent, role, child: SessionId(local_child), report_turn });
                }
            }
            Ok((local, remote))
        })
    }

    /// Reconciles all persisted pending local and remote sidecar returns on startup or after
    /// broadcast lag.
    pub(in crate::host::sessions) fn reconcile_pending_sidecar_returns(self: &Arc<Self>) {
        let Ok((local, remote)) = Self::all_pending_sidecar_returns(&self.shared) else { return };
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        for entry in local {
            self.sidecar_returns.state().pending_children.insert(entry.child.clone());
            let this = Arc::clone(self);
            handle.spawn(async move {
                this.check_local_sidecar_return(&entry.child).await;
            });
        }
        for watch in remote {
            self.arm_remote_sidecar_return(watch);
        }
    }

    /// Fast hot-path hook called from the session event listener whenever a sidecar session updates.
    pub(super) fn on_sidecar_session_changed(self: &Arc<Self>, summary: &SessionSummary) {
        {
            let state = self.sidecar_returns.state();
            if !state.pending_children.contains(&summary.id) || state.waiting.contains_key(&summary.id) {
                return;
            }
        }
        if Self::is_sidecar_in_progress(summary) && !summary.archived && !summary.settled {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let this = Arc::clone(self);
        let child = summary.id.clone();
        handle.spawn(async move {
            this.check_local_sidecar_return(&child).await;
        });
    }

    /// Fast hot-path hook called from the session event listener whenever a non-sidecar session
    /// updates, delivering any sidecar returns that waited while the parent was stopped on an error
    /// or mid-recovery.
    pub(super) fn on_parent_session_changed(self: &Arc<Self>, summary: &SessionSummary) {
        if summary.state == SessionState::Stopped && !summary.archived && !summary.settled {
            return;
        }
        if !self.sidecar_returns.state().parents_waiting.remove(&summary.id) {
            return;
        }
        let Ok(pending) = Self::pending_local_returns_for_parent(&self.shared, &summary.id) else { return };
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        for entry in pending {
            let this = Arc::clone(self);
            handle.spawn(async move {
                this.check_local_sidecar_return(&entry.child).await;
            });
        }
    }

    pub(super) async fn check_local_sidecar_return(self: &Arc<Self>, child: &SessionId) {
        for attempt in 0..=DELIVERY_RETRY_DELAYS.len() {
            if self.sidecar_returns.state().waiting.contains_key(child) {
                return;
            }
            let retry_delay = {
                let _alone = self.sidecar_returns.lock_delivery(child).await;
                if self.sidecar_returns.state().waiting.contains_key(child) {
                    return;
                }
                let Ok(Some(pending)) = Self::pending_local_return_by_child(&self.shared, child) else {
                    self.forget_pending_sidecar(child);
                    return;
                };
                let Ok(summary) = self.store().summary(child) else { return };
                let Some(summary) = summary else {
                    let _ = Self::claim_sidecar_report_turn(
                        &self.shared,
                        &pending.parent,
                        &pending.role,
                        pending.report_turn,
                    );
                    self.forget_pending_sidecar(child);
                    return;
                };
                let reply = if summary.state == SessionState::Done && summary.turns >= pending.report_turn {
                    self.sidecar_turn_reply(child, pending.report_turn, summary.turns).ok().flatten()
                } else {
                    None
                };
                match Self::outcome_for_local_sidecar(&summary, &pending.role, pending.report_turn, reply) {
                    SidecarOutcome::Pending | SidecarOutcome::RetryFetch => return,
                    SidecarOutcome::Drop => {
                        let _ = Self::claim_sidecar_report_turn(
                            &self.shared,
                            &pending.parent,
                            &pending.role,
                            pending.report_turn,
                        );
                        self.forget_pending_sidecar(child);
                        return;
                    }
                    SidecarOutcome::Ready { handle, body } => match self.deliver_sidecar_outcome(
                        &pending.parent,
                        &pending.role,
                        pending.report_turn,
                        &handle,
                        &body,
                    ) {
                        DeliveryOutcome::Delivered | DeliveryOutcome::Dropped => {
                            self.forget_pending_sidecar(child);
                            return;
                        }
                        DeliveryOutcome::WaitingParent => return,
                        DeliveryOutcome::Retry => {
                            if let Some(&delay) = DELIVERY_RETRY_DELAYS.get(attempt) {
                                self.sidecar_returns.state().parents_waiting.insert(pending.parent.clone());
                                Some(delay)
                            } else {
                                let _ = Self::claim_sidecar_report_turn(
                                    &self.shared,
                                    &pending.parent,
                                    &pending.role,
                                    pending.report_turn,
                                );
                                self.forget_pending_sidecar(child);
                                None
                            }
                        }
                    },
                }
            };
            let Some(delay) = retry_delay else { return };
            tokio::time::sleep(delay).await;
        }
    }

    fn deliver_sidecar_outcome(
        self: &Arc<Self>,
        parent: &SessionId,
        role: &str,
        report_turn: u64,
        handle: &str,
        body: &str,
    ) -> DeliveryOutcome {
        let Ok(parent_summary) = self.store().summary(parent) else { return DeliveryOutcome::Dropped };
        let Some(parent_summary) = parent_summary else {
            let _ = Self::claim_sidecar_report_turn(&self.shared, parent, role, report_turn);
            return DeliveryOutcome::Dropped;
        };
        if parent_summary.archived || parent_summary.settled {
            let _ = Self::claim_sidecar_report_turn(&self.shared, parent, role, report_turn);
            return DeliveryOutcome::Dropped;
        }
        if parent_summary.state == SessionState::Stopped {
            if parent_summary.recovering() || parse_stopped_error(&parent_summary.says).is_some() {
                self.sidecar_returns.state().parents_waiting.insert(parent.clone());
                return DeliveryOutcome::WaitingParent;
            }
            let _ = Self::claim_sidecar_report_turn(&self.shared, parent, role, report_turn);
            return DeliveryOutcome::Dropped;
        }

        let max_wakes = self.setup.team_max_wakes();
        let (allowed, just_hit) =
            Self::count_sidecar_auto_wake(&mut self.sidecar_returns.state().auto_wakes, parent, max_wakes);
        if !allowed {
            let claimed = Self::claim_sidecar_report_turn(&self.shared, parent, role, report_turn).unwrap_or(false);
            if claimed && just_hit {
                self.moment(
                    parent,
                    &format!(
                        "Paused automatic side chat returns after {max_wakes} without your input — quote a reply or \
                         message this session to resume."
                    ),
                );
            }
            return DeliveryOutcome::Dropped;
        }

        let claimed = match Self::claim_sidecar_report_turn(&self.shared, parent, role, report_turn) {
            Ok(claimed) => claimed,
            Err(why) => {
                Self::uncount_sidecar_auto_wake(&mut self.sidecar_returns.state().auto_wakes, parent);
                crate::host_log!("could not claim sidecar return for {} ({role}): {why:#}", parent.0);
                return DeliveryOutcome::Dropped;
            }
        };
        if !claimed {
            Self::uncount_sidecar_auto_wake(&mut self.sidecar_returns.state().auto_wakes, parent);
            return DeliveryOutcome::Dropped;
        }

        let said =
            Saying { session: Some(parent.clone()), about: vec![Quote::sidecar(handle, body)], ..Saying::default() };
        if let Err(why) = self.send_automated(&said) {
            Self::uncount_sidecar_auto_wake(&mut self.sidecar_returns.state().auto_wakes, parent);
            let _ = Self::rearm_sidecar_report_turn(&self.shared, parent, role, report_turn);
            crate::host_log!("automatic return from @{handle} to {} failed (will retry): {why:#}", parent.0);
            return DeliveryOutcome::Retry;
        }
        DeliveryOutcome::Delivered
    }

    /// Arms and spawns a lightweight watcher on a paired peer for an unfinished remote sidecar
    /// consult, delivering its reply back into `watch.parent` once the remote turn ends.
    pub(super) fn arm_remote_sidecar_return(self: &Arc<Self>, watch: RemoteReturnWatch) {
        if let Err(why) = Self::set_sidecar_report_turn(&self.shared, &watch.parent, &watch.role, watch.report_turn) {
            crate::host_log!(
                "could not persist remote sidecar return for {} ({}): {why:#}",
                watch.parent.0,
                watch.role
            );
            return;
        }
        {
            let mut state = self.sidecar_returns.state();
            let key = (watch.parent.clone(), watch.role.clone());
            if state.watching_remote.get(&key).copied() == Some(watch.report_turn) {
                return;
            }
            state.watching_remote.insert(key, watch.report_turn);
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let this = Arc::clone(self);
        rt.spawn(async move {
            this.watch_remote_sidecar_return(watch).await;
        });
    }

    async fn watch_remote_sidecar_return(self: &Arc<Self>, watch: RemoteReturnWatch) {
        let key = (watch.parent.clone(), watch.role.clone());
        let is_current = || self.sidecar_returns.state().watching_remote.get(&key).copied() == Some(watch.report_turn);
        let clear_and_exit = || {
            let _ = Self::claim_sidecar_report_turn(&self.shared, &watch.parent, &watch.role, watch.report_turn);
            let mut state = self.sidecar_returns.state();
            if state.watching_remote.get(&key).copied() == Some(watch.report_turn) {
                state.watching_remote.remove(&key);
            }
        };

        let home = self.shared.home().to_path_buf();
        let peer_folder = icebow_link::other(&home, &watch.peer_id);
        if !icebow_link::paired(&peer_folder) {
            clear_and_exit();
            return;
        }
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        let door = icebow_client::Host::Linked { home: peer_folder, code: None, name: own_name.clone() };
        let (tx, mut updates) = mpsc::unbounded_channel();
        let client =
            Client::connect_with(door, SubscribeMode::Light { session: Some(watch.child.clone()) }, move |u| {
                drop(tx.send(u))
            });
        let _ = client.ask(Call::Watch { session: watch.child.clone(), cursor: None });
        let mut local_events = self.shared.listen();
        let mut messages: BTreeMap<u64, String> = BTreeMap::new();
        let mut pending_outcome: Option<(String, String)> = None;
        let mut delivery_attempt: usize = 0;
        let mut delivery_retry_at: Option<tokio::time::Instant> = None;
        let mut fetch_retry: Option<(Option<SessionSummary>, tokio::time::Instant, usize)> = None;

        loop {
            if !is_current() {
                break;
            }
            if delivery_retry_at.is_none()
                && let Some((ref handle, ref body)) = pending_outcome
            {
                match self.deliver_sidecar_outcome(&watch.parent, &watch.role, watch.report_turn, handle, body) {
                    DeliveryOutcome::Delivered | DeliveryOutcome::Dropped => break,
                    DeliveryOutcome::WaitingParent => {}
                    DeliveryOutcome::Retry => {
                        if let Some(&delay) = DELIVERY_RETRY_DELAYS.get(delivery_attempt) {
                            delivery_attempt += 1;
                            delivery_retry_at = Some(tokio::time::Instant::now() + delay);
                        } else {
                            clear_and_exit();
                            break;
                        }
                    }
                }
            }
            let retry_delivery_sleep = async {
                match delivery_retry_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            let retry_fetch_sleep = async {
                match fetch_retry.as_ref().filter(|_| pending_outcome.is_none()) {
                    Some((_, at, _)) => tokio::time::sleep_until(*at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                ev = local_events.recv() => {
                    match ev {
                        Ok(crate::host::shared::Change::Shell(icebow_proto::Event::Session { session, .. }))
                            if session.id == watch.parent =>
                        {
                            if session.archived || session.settled {
                                clear_and_exit();
                                break;
                            }
                            if pending_outcome.is_some() && session.state != SessionState::Stopped {
                                delivery_retry_at = None;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        _ => {}
                    }
                }
                () = retry_delivery_sleep => {
                    delivery_retry_at = None;
                }
                () = retry_fetch_sleep => {
                    let Some((summary_opt, _, attempt)) = fetch_retry.take() else { continue };
                    let outcome = match summary_opt.as_ref() {
                        Some(summary) => {
                            self.evaluate_remote_summary(summary, &watch, &home, &own_name, &messages).await
                        }
                        None => match self.remote_sidecar_exists(&home, &watch, &own_name).await {
                            Ok(true) => SidecarOutcome::Pending,
                            Ok(false) => SidecarOutcome::Drop,
                            Err(_) => SidecarOutcome::RetryFetch,
                        },
                    };
                    match outcome {
                        SidecarOutcome::Pending => {}
                        SidecarOutcome::Drop => {
                            clear_and_exit();
                            break;
                        }
                        SidecarOutcome::Ready { handle, body } => {
                            pending_outcome = Some((handle, body));
                        }
                        SidecarOutcome::RetryFetch => {
                            let delay = REMOTE_FETCH_RETRY_DELAYS[attempt.min(REMOTE_FETCH_RETRY_DELAYS.len() - 1)];
                            fetch_retry = Some((summary_opt, tokio::time::Instant::now() + delay, attempt + 1));
                        }
                    }
                }
                maybe = updates.recv(), if pending_outcome.is_none() => {
                    let Some(update) = maybe else { break };
                    if matches!(update, Update::Link(Link::Connected)) {
                        let _ = client.ask(Call::Watch { session: watch.child.clone(), cursor: None });
                        if let Some((summary_opt, _, attempt)) = fetch_retry.take() {
                            fetch_retry = Some((summary_opt, tokio::time::Instant::now(), attempt));
                        }
                        continue;
                    }
                    let is_sessions = matches!(update, Update::Sessions(_));
                    let (outcome, retry_summary) =
                        self.handle_remote_update(update, &watch, &home, &own_name, &mut messages).await;
                    match outcome {
                        SidecarOutcome::Pending => {
                            if is_sessions {
                                fetch_retry = None;
                            }
                        }
                        SidecarOutcome::Drop => {
                            clear_and_exit();
                            break;
                        }
                        SidecarOutcome::Ready { handle, body } => {
                            fetch_retry = None;
                            pending_outcome = Some((handle, body));
                        }
                        SidecarOutcome::RetryFetch => {
                            let delay = REMOTE_FETCH_RETRY_DELAYS[0];
                            fetch_retry = Some((retry_summary, tokio::time::Instant::now() + delay, 1));
                        }
                    }
                }
            }
        }
        drop(client);
        let mut state = self.sidecar_returns.state();
        if state.watching_remote.get(&key).copied() == Some(watch.report_turn) {
            state.watching_remote.remove(&key);
        }
    }

    async fn handle_remote_update(
        &self,
        update: Update,
        watch: &RemoteReturnWatch,
        home: &std::path::Path,
        own_name: &str,
        messages: &mut BTreeMap<u64, String>,
    ) -> (SidecarOutcome, Option<SessionSummary>) {
        match update {
            Update::Link(Link::Unpaired) => (SidecarOutcome::Drop, None),
            Update::Message { session, text, turn } if session == watch.child && !text.trim().is_empty() => {
                messages.insert(turn, text);
                (SidecarOutcome::Pending, None)
            }
            Update::Sessions(list) => {
                let Some(summary) = list.into_iter().find(|s| s.id == watch.child) else {
                    return match self.remote_sidecar_exists(home, watch, own_name).await {
                        Ok(true) => (SidecarOutcome::Pending, None),
                        Ok(false) => (SidecarOutcome::Drop, None),
                        Err(_) => (SidecarOutcome::RetryFetch, None),
                    };
                };
                let outcome = self.evaluate_remote_summary(&summary, watch, home, own_name, messages).await;
                let retry_summary = matches!(outcome, SidecarOutcome::RetryFetch).then_some(summary);
                (outcome, retry_summary)
            }
            _ => (SidecarOutcome::Pending, None),
        }
    }

    async fn evaluate_remote_summary(
        &self,
        summary: &SessionSummary,
        watch: &RemoteReturnWatch,
        home: &std::path::Path,
        own_name: &str,
        messages: &BTreeMap<u64, String>,
    ) -> SidecarOutcome {
        if summary.archived || summary.settled {
            return SidecarOutcome::Drop;
        }
        if Self::is_sidecar_in_progress(summary) {
            return SidecarOutcome::Pending;
        }
        let resolved_handle = summary
            .role
            .as_ref()
            .map(|r| r.handle.as_str())
            .filter(|h| !h.is_empty())
            .unwrap_or(&watch.handle)
            .to_owned();
        match summary.state {
            SessionState::Done if summary.turns < watch.report_turn => SidecarOutcome::Pending,
            SessionState::Done => {
                let cached =
                    messages.range(watch.report_turn..=summary.turns).next_back().map(|(_, text)| text.clone());
                let reply = match cached {
                    Some(text) => Ok(Some(text)),
                    None => self.fetch_remote_sidecar_latest(home, watch, own_name).await,
                };
                match reply {
                    Ok(Some(text)) if !text.trim().is_empty() => SidecarOutcome::Ready {
                        handle: resolved_handle,
                        body: truncate_chars(text.trim(), MAX_SIDECAR_INJECT_CHARS),
                    },
                    Ok(_) => SidecarOutcome::Drop,
                    // Transient network failure: schedule a fetch retry rather than waiting forever.
                    Err(_) => SidecarOutcome::RetryFetch,
                }
            }
            SessionState::Stopped if parse_stopped_error(&summary.says).is_some() => SidecarOutcome::Ready {
                handle: resolved_handle,
                body: Self::failed_sidecar_review_body(&summary.says, Some(&watch.peer_computer)),
            },
            SessionState::Stopped => SidecarOutcome::Drop,
            SessionState::Running | SessionState::Waiting => SidecarOutcome::Pending,
        }
    }

    async fn remote_sidecar_exists(
        &self,
        home: &std::path::Path,
        watch: &RemoteReturnWatch,
        own_name: &str,
    ) -> Result<bool> {
        let call = Self::remote_read_sidecar_call(watch);
        let val =
            crate::vouch::ask_timeout(home, &watch.peer_id, own_name.to_owned(), call, REMOTE_FETCH_TIMEOUT).await?;
        Ok(val["found"].as_bool() == Some(true))
    }

    async fn fetch_remote_sidecar_latest(
        &self,
        home: &std::path::Path,
        watch: &RemoteReturnWatch,
        own_name: &str,
    ) -> Result<Option<String>> {
        let call = Self::remote_read_sidecar_call(watch);
        let val =
            crate::vouch::ask_timeout(home, &watch.peer_id, own_name.to_owned(), call, REMOTE_FETCH_TIMEOUT).await?;
        if val["found"].as_bool() != Some(true) {
            return Ok(None);
        }
        if val["turns"].as_u64().is_some_and(|turns| turns < watch.report_turn) {
            return Ok(None);
        }
        if val["latest_turn"].as_u64().is_some_and(|turn| turn < watch.report_turn) {
            return Ok(None);
        }
        Ok(val["latest"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Recovery, SessionSidecar, SidecarAccess};

    use super::*;

    fn summary(state: SessionState, turns: u64, says: &str) -> SessionSummary {
        let mut s: SessionSummary = serde_json::from_value(serde_json::json!({
            "id": "w-side",
            "title": "Codex (@codex)",
            "state": state,
            "says": says,
            "updated_ms": 100,
            "turns": turns,
        }))
        .unwrap();
        s.role = Some(SessionSidecar {
            agent_id: "codex-acp".into(),
            handle: "codex".into(),
            label: "Codex".into(),
            parent: SessionId("w-main".into()),
            parent_host: None,
            access: SidecarAccess::ReadOnly,
            model: None,
            effort: None,
        });
        s
    }

    #[test]
    fn outcome_for_local_distinguishes_pending_done_failed_and_user_stopped() {
        assert_eq!(
            Sessions::outcome_for_local_sidecar(&summary(SessionState::Running, 1, "Working"), "codex", 1, None),
            SidecarOutcome::Pending
        );
        assert_eq!(
            Sessions::outcome_for_local_sidecar(&summary(SessionState::Waiting, 1, "Allow?"), "codex", 1, None),
            SidecarOutcome::Pending
        );

        let mut recovering = summary(SessionState::Stopped, 1, "Retrying");
        recovering.recovery =
            Some(Recovery { turn: 1, attempts: 1, limit: 3, why: "crash".into(), retry_ms: 0, given_up: false });
        assert_eq!(Sessions::outcome_for_local_sidecar(&recovering, "codex", 1, None), SidecarOutcome::Pending);

        assert_eq!(
            Sessions::outcome_for_local_sidecar(
                &summary(SessionState::Stopped, 1, "Stopped by you."),
                "codex",
                1,
                None
            ),
            SidecarOutcome::Drop
        );
        assert_eq!(
            Sessions::outcome_for_local_sidecar(
                &summary(SessionState::Stopped, 1, "Codex stopped with an error: timeout"),
                "codex",
                1,
                None
            ),
            SidecarOutcome::Ready {
                handle: "codex".into(),
                body: "Could not finish: Codex stopped with an error: timeout".into(),
            }
        );
        assert_eq!(
            Sessions::outcome_for_local_sidecar(
                &summary(SessionState::Done, 1, "Looks good"),
                "codex",
                2,
                Some("old".into())
            ),
            SidecarOutcome::Pending
        );
        assert_eq!(
            Sessions::outcome_for_local_sidecar(
                &summary(SessionState::Done, 2, "Looks good"),
                "codex",
                2,
                Some("Found 1 bug.".into())
            ),
            SidecarOutcome::Ready { handle: "codex".into(), body: "Found 1 bug.".into() }
        );
        let mut archived = summary(SessionState::Done, 1, "Looks good");
        archived.archived = true;
        assert_eq!(Sessions::outcome_for_local_sidecar(&archived, "codex", 1, Some("hi".into())), SidecarOutcome::Drop);

        let mut held_active = summary(SessionState::Done, 1, "Dismissed");
        held_active.held.push(icebow_proto::Held { id: "h1".into(), text: "Typed reply".into(), error: None });
        assert_eq!(
            Sessions::outcome_for_local_sidecar(&held_active, "codex", 1, Some("I was told no.".into())),
            SidecarOutcome::Pending
        );

        let mut held_failed = summary(SessionState::Done, 1, "Done");
        held_failed.held.push(icebow_proto::Held {
            id: "h2".into(),
            text: "Failed queued".into(),
            error: Some("could not run".into()),
        });
        assert_eq!(
            Sessions::outcome_for_local_sidecar(&held_failed, "codex", 1, Some("Final answer.".into())),
            SidecarOutcome::Ready { handle: "codex".into(), body: "Final answer.".into() }
        );
    }

    #[test]
    fn rearm_sidecar_report_turn_restores_zero_without_clobbering_newer_turn() {
        let dir = std::env::temp_dir().join(format!("icebow-rearm-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shared = crate::host::shared::Shared::open(&dir).unwrap();
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let parent = {
            let ev = shared.store().start("Main", "Working", &[], taken, None).unwrap();
            let icebow_proto::Event::Session { session, .. } = ev else { panic!("expected session") };
            session.id
        };
        let child = {
            let role = SessionSidecar {
                agent_id: "codex-acp".into(),
                handle: "codex".into(),
                label: "Codex".into(),
                parent: parent.clone(),
                parent_host: None,
                access: SidecarAccess::ReadOnly,
                model: None,
                effort: None,
            };
            let ev = shared.store().begin_role("Review", "Working", &[], taken, &role).unwrap();
            let icebow_proto::Event::Session { session, .. } = ev else { panic!("expected session") };
            session.id
        };
        Sessions::bind_sidecar_child(
            &shared,
            &parent,
            "codex-acp",
            &child,
            icebow_proto::SidecarContextMode::Auto,
            0,
            "",
        )
        .unwrap();
        Sessions::set_sidecar_report_turn(&shared, &parent, "codex-acp", 1).unwrap();
        assert!(Sessions::claim_sidecar_report_turn(&shared, &parent, "codex-acp", 1).unwrap());
        assert!(!Sessions::claim_sidecar_report_turn(&shared, &parent, "codex-acp", 1).unwrap());
        assert!(Sessions::rearm_sidecar_report_turn(&shared, &parent, "codex-acp", 1).unwrap());
        // If a newer turn (2) already armed, rearming turn 1 must NOT overwrite it.
        Sessions::set_sidecar_report_turn(&shared, &parent, "codex-acp", 2).unwrap();
        assert!(!Sessions::rearm_sidecar_report_turn(&shared, &parent, "codex-acp", 1).unwrap());
        assert!(Sessions::claim_sidecar_report_turn(&shared, &parent, "codex-acp", 2).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_wake_counter_caps_and_resets_on_user_input() {
        let mut wakes = HashMap::new();
        let parent = SessionId("w-main".into());
        assert_eq!(Sessions::count_sidecar_auto_wake(&mut wakes, &parent, 2), (true, false));
        assert_eq!(Sessions::count_sidecar_auto_wake(&mut wakes, &parent, 2), (true, false));
        assert_eq!(Sessions::count_sidecar_auto_wake(&mut wakes, &parent, 2), (false, true));
        assert_eq!(Sessions::count_sidecar_auto_wake(&mut wakes, &parent, 2), (false, false));
        wakes.remove(&parent);
        assert_eq!(Sessions::count_sidecar_auto_wake(&mut wakes, &parent, 2), (true, false));
    }
}
