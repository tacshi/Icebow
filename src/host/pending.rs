//! What was asked of the host and is shown before it answers: a new session, a follow-up, a message
//! to another agent. Each goes once the host shows the same itself, or is put back if it was not sent.

use crate::drafts::{DraftAttachment, Unsent};
use crate::host::{Host, STARTING_ID};
use crate::timeline;
use icebow_client::Step;
use icebow_ground::files as device_files;
use icebow_proto::{HostId, Quote, SessionId, SessionState, SessionSummary};
use nsh_core::prelude::*;
use std::{collections::HashMap, time::Duration};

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

/// Optimistic follow-up user message (with text, quotes, and picture/file placeholders) shown in
/// an existing session's timeline immediately when Send is pressed, until `icebowd` echoes the
/// confirmed `By::Person` (or `By::Compacted`) step or queues the message into `session.held`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingFollowUpMessage {
    pub seq: u64,
    pub text: SharedString,
    pub about: Vec<Quote>,
    pub items: Vec<timeline::LocalAttachment>,
    pub uploading: bool,
    pub at_ms: u64,
    pub person_steps_before: Option<usize>,
    pub compacted_steps_before: Option<usize>,
    pub held_ids_before: Vec<String>,
}

impl PendingFollowUpMessage {
    pub(super) fn to_said(&self) -> timeline::Said {
        let (pictures, files) = timeline::local_attachment_slots(&self.items, true);
        timeline::Said {
            text: self.text.clone(),
            about: self.about.clone(),
            pictures,
            files,
            at: self.at_ms,
            sending: true,
            ..timeline::Said::default()
        }
    }
}

pub(super) fn reconcile_pending_follow_up_messages_with_steps(
    entries: &mut Vec<PendingFollowUpMessage>,
    steps: &[Step],
) -> bool {
    let person_steps: Vec<&Step> = steps.iter().filter(|s| s.by == icebow_client::By::Person).collect();
    let compacted_count = steps.iter().filter(|s| s.by == icebow_client::By::Compacted).count();
    let before = entries.len();
    let mut consumed_person = 0usize;
    let mut consumed_compacted = 0usize;
    entries.retain(|pending| {
        let person_matched = match pending.person_steps_before {
            Some(count) => person_steps.len() > count.saturating_add(consumed_person),
            None => person_steps.iter().rev().any(|step| {
                (!pending.text.trim().is_empty() && step.text.trim() == pending.text.trim())
                    || (!pending.items.is_empty() && step.files.len() == pending.items.len())
            }),
        };
        if person_matched {
            consumed_person += 1;
            return false;
        }
        let compact_matched = pending
            .compacted_steps_before
            .is_some_and(|count| compacted_count > count.saturating_add(consumed_compacted));
        if compact_matched {
            consumed_compacted += 1;
            return false;
        }
        true
    });
    entries.len() != before
}

pub(super) fn reconcile_pending_follow_up_messages_with_sessions(
    all: &mut HashMap<SessionId, Vec<PendingFollowUpMessage>>,
    sessions: &[SessionSummary],
) -> Vec<SessionId> {
    let mut changed = Vec::new();
    all.retain(|id, entries| {
        let Some(summary) = sessions.iter().find(|s| s.id == *id) else {
            return true;
        };
        let before = entries.len();
        let mut newly_held: Vec<&str> = Vec::new();
        entries.retain(|pending| {
            let new_held = summary.held.iter().find(|h| {
                !pending.held_ids_before.iter().any(|old| old == &h.id) && !newly_held.contains(&h.id.as_str())
            });
            if let Some(held) = new_held {
                newly_held.push(held.id.as_str());
                false
            } else {
                true
            }
        });
        if entries.len() != before {
            changed.push(id.clone());
        }
        !entries.is_empty()
    });
    changed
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

/// Checks whether an incremental update for `summary.id` settles that session's pending send,
/// without touching pending sends belonging to any other session.
pub(super) fn has_settled_pending_send_for(
    pending: &HashMap<SessionId, PendingFollowUp>,
    summary: &SessionSummary,
) -> bool {
    pending.get(&summary.id).is_some_and(|entry| !pending_send_remains(entry, summary))
}

/// Reconciles only `summary.id`'s pending send during an incremental update, preserving all other
/// sessions' pending sends.
pub(super) fn reconcile_pending_send_for(pending: &mut HashMap<SessionId, PendingFollowUp>, summary: &SessionSummary) {
    if pending.get(&summary.id).is_some_and(|entry| !pending_send_remains(entry, summary)) {
        pending.remove(&summary.id);
    }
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

impl Host {
    pub(super) fn remove_pending_role(&self, parent: &SessionId, seq: u64) {
        let mut changed = false;
        self.pending_roles.update(|all| {
            if let Some(entries) = all.get_mut(parent) {
                let before = entries.len();
                entries.retain(|entry| entry.seq != seq);
                if entries.len() != before {
                    changed = true;
                }
                if entries.is_empty() {
                    all.remove(parent);
                }
            }
        });
        if changed {
            self.bump_timeline_rev(parent);
        }
    }

    pub(super) fn mark_pending_role_taken(&self, parent: SessionId, seq: u64) {
        let exists = self
            .pending_roles
            .with_untracked(|all| all.get(&parent).is_some_and(|entries| entries.iter().any(|entry| entry.seq == seq)));
        if !exists {
            return;
        }
        // New sidecar thread: keep the optimistic card briefly so `hear_steps` can morph it into
        // the real `By::Role` block in place without a 1-frame gap, then clean up as a safety net.
        let host = *self;
        self.task(async move {
            timer(Duration::from_millis(600)).await;
            host.remove_pending_role(&parent, seq);
        });
    }

    pub(super) fn add_pending_sidecar_message(&self, session: &SessionId, text: String, busy: SharedString) -> u64 {
        let seq = self.pending_role_seq.with(|s| {
            *s += 1;
            *s
        });
        let person_steps_before = self.steps_signal(session).with_untracked(|steps| {
            steps.as_ref().map(|all| all.iter().filter(|s| s.by == icebow_client::By::Person).count())
        });
        let entry = PendingSidecarMessage {
            seq,
            text: SharedString::from(text),
            at_ms: self.clock().now_ms() as u64,
            busy,
            person_steps_before,
        };
        batch(|| {
            self.pending_sidecar_messages.update(|all| {
                all.entry(session.clone()).or_default().push(entry);
            });
            self.bump_timeline_rev(session);
        });
        seq
    }

    pub(super) fn remove_pending_sidecar_message(&self, session: &SessionId, seq: u64) {
        let mut changed = false;
        self.pending_sidecar_messages.update(|all| {
            if let Some(entries) = all.get_mut(session) {
                let before = entries.len();
                entries.retain(|entry| entry.seq != seq);
                if entries.len() != before {
                    changed = true;
                }
                if entries.is_empty() {
                    all.remove(session);
                }
            }
        });
        if changed {
            self.bump_timeline_rev(session);
        }
    }

    pub(super) fn mark_pending_sidecar_message_taken(&self, session: SessionId, seq: u64) {
        let exists = self.pending_sidecar_messages.with_untracked(|all| {
            all.get(&session).is_some_and(|entries| entries.iter().any(|entry| entry.seq == seq))
        });
        if !exists {
            return;
        }
        // Keep the optimistic message until `hear_steps` delivers the real `By::Person` step,
        // with a generous safety net in case the remote sidecar was stale and replaced.
        let host = *self;
        self.task(async move {
            timer(Duration::from_millis(2_500)).await;
            host.remove_pending_sidecar_message(&session, seq);
        });
    }

    pub(super) fn local_attachments(files: &[DraftAttachment]) -> Vec<timeline::LocalAttachment> {
        files
            .iter()
            .map(|item| match item {
                DraftAttachment::Local(path) => {
                    let name = item.name();
                    let about = device_files::about(path);
                    let is_dir = about.as_ref().is_some_and(|about| about.folder);
                    let bytes = about.as_ref().filter(|about| !about.folder).map(|about| about.bytes);
                    let is_picture = !is_dir && timeline::is_picture(&name);
                    timeline::LocalAttachment {
                        name,
                        local_path: about.map(|about| about.shown).unwrap_or_default().into(),
                        bytes,
                        is_dir,
                        is_picture,
                    }
                }
                DraftAttachment::Remote(remote) => {
                    let is_picture = !remote.is_dir && timeline::is_picture(&remote.name);
                    timeline::LocalAttachment {
                        name: remote.name.clone(),
                        local_path: SharedString::default(),
                        bytes: remote.bytes,
                        is_dir: remote.is_dir,
                        is_picture,
                    }
                }
            })
            .collect()
    }

    pub(super) fn add_pending_follow_up_message(
        &self,
        session: &SessionId,
        taken: &Unsent,
        uploading: bool,
    ) -> Option<u64> {
        if taken.editing.is_some()
            || (taken.draft.trim().is_empty() && taken.quotes.is_empty() && taken.attached.is_empty())
        {
            return None;
        }
        let seq = self.pending_role_seq.with(|s| {
            *s += 1;
            *s
        });
        let (person_steps_before, compacted_steps_before) =
            self.steps_signal(session).with_untracked(|steps| match steps.as_ref() {
                Some(all) => (
                    Some(all.iter().filter(|s| s.by == icebow_client::By::Person).count()),
                    Some(all.iter().filter(|s| s.by == icebow_client::By::Compacted).count()),
                ),
                None => (None, None),
            });
        let held_ids_before = self.sessions.with_untracked(|all| {
            all.iter()
                .find(|s| s.id == *session)
                .map(|s| s.held.iter().map(|h| h.id.clone()).collect())
                .unwrap_or_default()
        });
        let items = Self::local_attachments(&taken.attached);
        let entry = PendingFollowUpMessage {
            seq,
            text: SharedString::from(taken.draft.clone()),
            about: taken.quotes.clone(),
            items,
            uploading,
            at_ms: self.clock().now_ms() as u64,
            person_steps_before,
            compacted_steps_before,
            held_ids_before,
        };
        batch(|| {
            self.pending_follow_up_messages.update(|all| {
                all.entry(session.clone()).or_default().push(entry);
            });
            self.bump_timeline_rev(session);
        });
        Some(seq)
    }

    pub(super) fn finish_pending_follow_up_upload(&self, session: &SessionId, seq: u64) {
        let mut changed = false;
        self.pending_follow_up_messages.update(|all| {
            if let Some(entries) = all.get_mut(session)
                && let Some(entry) = entries.iter_mut().find(|entry| entry.seq == seq && entry.uploading)
            {
                entry.uploading = false;
                changed = true;
            }
        });
        if changed {
            self.bump_timeline_rev(session);
        }
    }

    pub(super) fn remove_pending_follow_up_message(&self, session: &SessionId, seq: u64) {
        let mut changed = false;
        self.pending_follow_up_messages.update(|all| {
            if let Some(entries) = all.get_mut(session) {
                let before = entries.len();
                entries.retain(|entry| entry.seq != seq);
                if entries.len() != before {
                    changed = true;
                }
                if entries.is_empty() {
                    all.remove(session);
                }
            }
        });
        if changed {
            self.bump_timeline_rev(session);
        }
    }

    pub(super) fn mark_pending_follow_up_message_taken(&self, session: SessionId, seq: u64) {
        let exists = self.pending_follow_up_messages.with_untracked(|all| {
            all.get(&session).is_some_and(|entries| entries.iter().any(|entry| entry.seq == seq))
        });
        if !exists {
            return;
        }
        // Keep the optimistic message until `hear_steps` or `hear_sessions` reconciles it, with a
        // safety-net timeout so an unrecognized slash command never leaves a stale bubble behind.
        let host = *self;
        self.task(async move {
            timer(Duration::from_millis(8_000)).await;
            host.remove_pending_follow_up_message(&session, seq);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use icebow_client::By;

    fn step(by: By, text: &str) -> Step {
        Step {
            seq: 1,
            turn: None,
            by,
            text: text.to_owned(),
            files: Vec::new(),
            about: Vec::new(),
            from: None,
            role: None,
            spawned: None,
            compacted: None,
            canvas: None,
            plugin_card: None,
            detail: None,
            todos: Vec::new(),
            point: None,
            drawn: None,
            mentions: Vec::new(),
            at: 1_000,
        }
    }

    #[test]
    fn pending_follow_up_message_builds_sending_slots_and_reconciles_on_person_or_held() {
        let entry = PendingFollowUpMessage {
            seq: 1,
            text: "Check screenshot".into(),
            about: Vec::new(),
            items: vec![
                timeline::LocalAttachment {
                    name: "shot.png".into(),
                    local_path: "/tmp/shot.png".into(),
                    bytes: Some(1024),
                    is_dir: false,
                    is_picture: true,
                },
                timeline::LocalAttachment {
                    name: "notes.txt".into(),
                    local_path: "/tmp/notes.txt".into(),
                    bytes: Some(64),
                    is_dir: false,
                    is_picture: false,
                },
            ],
            uploading: true,
            at_ms: 5_000,
            person_steps_before: Some(1),
            compacted_steps_before: Some(0),
            held_ids_before: vec!["h0".into()],
        };
        let said = entry.to_said();
        assert!(said.sending);
        assert_eq!(said.pictures.len(), 1);
        assert_eq!(said.files.len(), 1);
        assert!(matches!(said.pictures[0].load, timeline::PictureLoad::Uploading { uploading: true, .. }));
        assert!(matches!(said.files[0], timeline::SentFile::Uploading { uploading: true, .. }));

        let mut list = vec![entry.clone()];
        assert!(!reconcile_pending_follow_up_messages_with_steps(&mut list, &[step(By::Person, "First")]));
        assert_eq!(list.len(), 1);
        assert!(reconcile_pending_follow_up_messages_with_steps(
            &mut list,
            &[step(By::Person, "First"), step(By::Person, "Check screenshot")],
        ));
        assert!(list.is_empty());

        let mut by_session = HashMap::from([(SessionId("w1".into()), vec![entry])]);
        let mut summary = SessionSummary {
            id: SessionId("w1".into()),
            title: String::new(),
            asked: None,
            projects: Vec::new(),
            state: SessionState::Running,
            says: String::new(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: vec![
                icebow_proto::Held { id: "h0".into(), text: "Earlier".into(), error: None },
                icebow_proto::Held { id: "h1".into(), text: "Check screenshot".into(), error: None },
            ],
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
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
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            project_paths: Vec::new(),
        };
        let changed = reconcile_pending_follow_up_messages_with_sessions(&mut by_session, &[summary.clone()]);
        assert_eq!(changed, vec![SessionId("w1".into())]);
        assert!(by_session.is_empty());
        summary.held.clear();
    }
}
