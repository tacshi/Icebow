//! What was asked of the host and is shown before it answers: a new session, a follow-up, a message
//! to another agent. Each goes once the host shows the same itself, or is put back if it was not sent.

use crate::host::STARTING_ID;
use crate::timeline::{self};
use icebow_client::Step;
use icebow_proto::{HostId, SessionId, SessionState, SessionSummary};
use nsh_core::prelude::*;
use std::collections::HashMap;

/// Optimistic `@provider` sidecar card shown in the timeline immediately after sending, while
/// `Call::Consult` is still on the wire or packing context before the host acknowledges it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingRole {
    pub seq: u64,
    pub handle: SharedString,
    pub agent: SharedString,
    pub asked: SharedString,
    pub read_only: bool,
    pub host: Option<HostId>,
    pub computer: Option<SharedString>,
    pub role_steps_before: usize,
    pub sending_since_ms: u64,
}

impl PendingRole {
    pub(super) fn to_role_card(&self) -> timeline::RoleCard {
        timeline::RoleCard {
            handle: self.handle.clone(),
            label: self.agent.clone(),
            agent: self.agent.clone(),
            child: SessionId(String::new()),
            asked: self.asked.clone(),
            host: self.host.clone(),
            computer: self.computer.clone(),
            sending: true,
            read_only: self.read_only,
            sending_since_ms: Some(self.sending_since_ms),
        }
    }
}

pub(super) fn reconcile_pending_roles_with_steps(entries: &mut Vec<PendingRole>, steps: &[Step]) -> bool {
    let role_steps: Vec<&icebow_client::RoleRef> =
        steps.iter().filter(|s| s.by == icebow_client::By::Role).filter_map(|s| s.role.as_ref()).collect();
    let before = entries.len();
    entries.retain(|pending| {
        let matched = role_steps
            .iter()
            .skip(pending.role_steps_before)
            .any(|role| role.handle.eq_ignore_ascii_case(&pending.handle) && role.host == pending.host);
        !matched
    });
    entries.len() != before
}

/// Optimistic follow-up prompt shown directly inside an already-bound sidecar's timeline while
/// `Call::Consult` is in flight, so Main never flashes a temporary role card that vanishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingSidecarMessage {
    pub seq: u64,
    pub text: SharedString,
    pub at_ms: u64,
    pub busy: SharedString,
    pub person_steps_before: Option<usize>,
}

pub(super) fn reconcile_pending_sidecar_messages_with_steps(
    entries: &mut Vec<PendingSidecarMessage>,
    steps: &[Step],
) -> bool {
    let person_steps: Vec<&Step> = steps.iter().filter(|s| s.by == icebow_client::By::Person).collect();
    let before = entries.len();
    entries.retain(|pending| {
        let matched = match pending.person_steps_before {
            Some(count) => person_steps.len() > count,
            None => person_steps.last().is_some_and(|step| step.text.trim() == pending.text.trim()),
        };
        !matched
    });
    entries.len() != before
}

/// Optimistic follow-up send in flight for a resting existing session, kept until the host reports
/// the session active or on a new turn (or the send fails and is put back).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PendingFollowUp {
    pub(super) turns_before: u64,
    pub(super) in_flight: usize,
}

fn pending_send_remains(entry: &PendingFollowUp, summary: &SessionSummary) -> bool {
    !matches!(summary.state, SessionState::Running | SessionState::Waiting) && summary.turns == entry.turns_before
}

pub(super) fn record_pending_send(pending: &mut HashMap<SessionId, PendingFollowUp>, session: &SessionSummary) -> bool {
    if matches!(session.state, SessionState::Running | SessionState::Waiting) {
        return false;
    }
    pending
        .entry(session.id.clone())
        .and_modify(|entry| entry.in_flight += 1)
        .or_insert(PendingFollowUp { turns_before: session.turns, in_flight: 1 });
    true
}

pub(super) fn rollback_pending_send(pending: &mut HashMap<SessionId, PendingFollowUp>, session: &SessionId) {
    if let Some(entry) = pending.get_mut(session) {
        entry.in_flight = entry.in_flight.saturating_sub(1);
        if entry.in_flight == 0 {
            pending.remove(session);
        }
    }
}

pub(super) fn has_settled_pending_sends(
    pending: &HashMap<SessionId, PendingFollowUp>,
    sessions: &[SessionSummary],
) -> bool {
    pending.iter().any(|(id, entry)| {
        !sessions.iter().find(|s| s.id == *id).is_some_and(|summary| pending_send_remains(entry, summary))
    })
}

pub(super) fn reconcile_pending_sends(pending: &mut HashMap<SessionId, PendingFollowUp>, sessions: &[SessionSummary]) {
    pending.retain(|id, entry| {
        sessions.iter().find(|s| s.id == *id).is_some_and(|summary| pending_send_remains(entry, summary))
    });
}

#[derive(Clone, PartialEq)]
pub(super) struct PendingStart {
    /// Monotonic sequence identifying this optimistic start's page so it keeps the same
    /// `NavPage` / pane identity once the host assigns the real `SessionId`.
    pub(super) seq: u64,
    /// Set once the host answers with `Update::Started(id)`, until `Update::Sessions` includes `id`.
    pub(super) session: Option<SessionId>,
    pub(super) summary: SessionSummary,
    /// False once the person left it before the host answered: it is no longer drawn, another
    /// session still cannot start until it is answered, and once answered it does not pull them
    /// back to it.
    pub(super) shown: bool,
}

/// Applies `Update::Started(session)` to any pending optimistic start, returning whether the UI
/// should open `session` and, when the optimistic start was still shown, the page sequence that
/// should remain attached to `session`.
///
/// When the person already left the starting session (`shown == false`), the pending start is
/// cleared without pulling them back to `session`.
pub(super) fn resolve_started(
    starting: &mut Option<PendingStart>,
    session: &SessionId,
    known: bool,
) -> (bool, Option<u64>) {
    let promoted = starting.as_ref().filter(|pending| pending.shown).map(|pending| pending.seq);
    let follow = starting.as_ref().is_none_or(|pending| pending.shown);
    if !follow || known {
        *starting = None;
    } else if let Some(pending) = starting {
        pending.session = Some(session.clone());
        pending.summary.id = session.clone();
    }
    (follow, promoted)
}

pub(super) fn promote_pending_attachments(
    pending: &mut HashMap<SessionId, timeline::PendingFirstAttachments>,
    session: &SessionId,
    has_attached: bool,
) -> bool {
    let Some(mut entry) = pending.remove(&SessionId(STARTING_ID.to_owned())) else {
        return false;
    };
    if has_attached {
        return false;
    }
    entry.uploading = false;
    pending.insert(session.clone(), entry);
    true
}
