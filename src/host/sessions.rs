//! Per-session reactive signal maps and timeline projections for [`Host`].
//! Keeping `session_by_id`, `steps`, `fleeting`, `timeline_rev`, and `unfolded` keyed per session
//! isolates streaming updates and summary changes to only the affected session's subscribers.

use icebow_proto::SessionMatch;

use super::*;

/// Where the words searched for were said, as the host found.
#[derive(Clone, Copy)]
pub(super) struct WordsSaid {
    /// Whether the host can tell.
    can: Signal<bool>,
    /// What it was asked last, while that is still wanted.
    asked: Stored<Option<String>>,
    matches: Signal<Vec<SessionMatch>>,
}

impl WordsSaid {
    pub(super) fn new() -> Self {
        Self { can: signal(false), asked: stored(None), matches: signal(Vec::new()) }
    }

    pub(super) fn hear_can(&self, can: bool) {
        self.can.set(can);
    }
}

/// The signals of `table`, one a session, that `picks` picks by what they tell.
fn picked<T: 'static>(
    table: Stored<HashMap<SessionId, Signal<T>>>,
    picks: impl Fn(&SessionId, &T) -> bool,
) -> Vec<(SessionId, Signal<T>)> {
    table.with(|all| {
        let these = all.iter().filter(|(id, sig)| sig.with_untracked(|told| picks(id, told)));
        these.map(|(id, sig)| (id.clone(), *sig)).collect()
    })
}

impl Host {
    pub(super) fn session_signal(&self, session: &SessionId) -> Signal<Option<SessionSummary>> {
        if let Some(kept) = self.session_by_id.with(|all| all.get(session).copied()) {
            return kept;
        }
        let initial = self.sessions.with_untracked(|all| all.iter().find(|known| known.id == *session).cloned());
        let made = self.owner.run(|| signal(initial));
        self.session_by_id.with(|all| all.insert(session.clone(), made));
        made
    }

    /// Drops from the tables kept by session every one `keep` says no to, and empties what they told.
    ///
    /// Signals are set only once their table is let go of: whatever follows one may look a session up
    /// in the same table, which cannot be reached while it is held.
    pub(super) fn drop_session_signals(&self, keep: impl Fn(&SessionId) -> bool) {
        let gone = |id: &SessionId| !keep(id);
        let summaries = picked(self.session_by_id, |id, told| gone(id) && told.is_some());
        let steps = picked(self.steps, |id, told| gone(id) && told.is_some());
        let fleeting = picked(self.fleeting, |id, told| gone(id) && *told != Fleeting::default());
        let revs = picked(self.timeline_rev, |id, _| gone(id));
        self.session_by_id.with(|all| all.retain(|id, _| keep(id)));
        self.steps.with(|all| all.retain(|id, _| keep(id)));
        self.fleeting.with(|all| all.retain(|id, _| keep(id)));
        self.timeline_rev.with(|all| all.retain(|id, _| keep(id)));
        batch(|| {
            summaries.into_iter().for_each(|(_, sig)| sig.set(None));
            steps.into_iter().for_each(|(_, sig)| sig.set(None));
            fleeting.into_iter().for_each(|(_, sig)| sig.set(Fleeting::default()));
            revs.into_iter().for_each(|(_, sig)| sig.update(|rev| *rev = rev.wrapping_add(1)));
        });
    }

    /// Forgets what the agents of the sessions `over` picks were saying and doing just now.
    pub(super) fn hush(&self, over: impl Fn(&SessionId) -> bool) {
        let hushed = picked(self.fleeting, |id, told| over(id) && *told != Fleeting::default());
        batch(|| {
            for (id, sig) in hushed {
                sig.set(Fleeting::default());
                self.bump_timeline_rev(&id);
            }
        });
    }

    pub(super) fn sync_session_signals(&self, sessions: &[SessionSummary]) {
        let ids_changed = self.session_ids.with_untracked(|prev| {
            prev.len() != sessions.len() || sessions.iter().any(|session| !prev.contains(&session.id))
        });
        if ids_changed {
            self.session_ids.set(sessions.iter().map(|session| session.id.clone()).collect());
        }
        let by_id: HashMap<&SessionId, &SessionSummary> = sessions.iter().map(|s| (&s.id, s)).collect();
        let updates: Vec<(SessionId, Signal<Option<SessionSummary>>, Option<SessionSummary>)> =
            self.session_by_id.with(|all| {
                all.iter()
                    .filter_map(|(id, sig)| {
                        let next = by_id.get(id).copied();
                        let changed = sig.with_untracked(|prev| prev.as_ref() != next);
                        changed.then(|| (id.clone(), *sig, next.cloned()))
                    })
                    .collect()
            });
        for (id, sig, next) in updates {
            sig.set(next);
            self.bump_timeline_rev(&id);
        }
    }

    pub(crate) fn has_session_id(&self, session: &SessionId) -> bool {
        if self.session_ids.with(|ids| ids.contains(session)) {
            return true;
        }
        self.starting.with(|starting| starting.as_ref().is_some_and(|p| p.summary.id == *session))
    }

    pub(super) fn steps_signal(&self, session: &SessionId) -> Signal<Option<Vec<Step>>> {
        if let Some(kept) = self.steps.with(|all| all.get(session).copied()) {
            return kept;
        }
        let made = self.owner.run(|| signal(None));
        self.steps.with(|all| all.insert(session.clone(), made));
        made
    }

    pub(super) fn fleeting_signal(&self, session: &SessionId) -> Signal<Fleeting> {
        if let Some(kept) = self.fleeting.with(|all| all.get(session).copied()) {
            return kept;
        }
        let made = self.owner.run(|| signal(Fleeting::default()));
        self.fleeting.with(|all| all.insert(session.clone(), made));
        made
    }

    /// Asks the host where the words of `query` were said, if it can tell.
    pub(crate) fn ask_where_it_was_said(&self, query: &str) {
        if self.words.can.get_untracked() && self.ask(Call::SearchSessions { query: query.to_owned() }) {
            self.words.asked.replace(Some(query.to_owned()));
        }
    }

    pub(crate) fn forget_what_was_said(&self) {
        self.words.asked.replace(None);
        if self.words.matches.with_untracked(|found| !found.is_empty()) {
            self.words.matches.set(Vec::new());
        }
    }

    /// Keeps the answer to what was asked last: until it comes, the one before stands.
    pub(super) fn hear_where_it_was_said(&self, query: &str, matches: Vec<SessionMatch>) {
        if self.words.asked.with(|asked| asked.as_deref() == Some(query)) {
            self.words.matches.set(matches);
        }
    }

    /// The message of `session` that has what is searched for, if one does.
    pub(crate) fn said_in(&self, session: &SessionId) -> Option<SessionMatch> {
        self.words.matches.with(|found| found.iter().find(|one| one.session == *session).cloned())
    }

    pub(crate) fn session_timeline_rev(&self, session: &SessionId) -> Option<u64> {
        if self.starting.with(|s| s.as_ref().is_some_and(|p| p.summary.id == *session)) {
            return None;
        }
        let rev_sig = if let Some(kept) = self.timeline_rev.with(|all| all.get(session).copied()) {
            kept
        } else {
            let made = self.owner.run(|| signal(0u64));
            self.timeline_rev.with(|all| all.insert(session.clone(), made));
            made
        };
        Some(rev_sig.get())
    }

    pub(super) fn bump_timeline_rev(&self, session: &SessionId) {
        if let Some(sig) = self.timeline_rev.with(|all| all.get(session).copied()) {
            sig.update(|rev| *rev = rev.wrapping_add(1));
        }
    }

    fn timeline_now(&self, session: &SessionSummary) -> Now {
        let fleeting = self.fleeting_signal(&session.id).get();
        let has_live_tasks = session.tasks.iter().any(|task| {
            matches!(task.state, icebow_proto::TaskState::Running | icebow_proto::TaskState::Paused)
                && matches!(task.kind.as_str(), "" | "agent" | "subagent" | "local_agent")
        });
        Now {
            live: session.state == SessionState::Running,
            waiting: session.state == SessionState::Waiting,
            stopped: session.state == SessionState::Stopped,
            has_live_tasks,
            begun_ms: session.created_ms,
            since_ms: session.since_ms,
            saying: fleeting.saying,
            busy: fleeting.busy,
            attached: self.sent_along.with(|all| all.get(&session.id).cloned()),
            pending_first: self.pending_first_attachments.with(|all| all.get(&session.id).cloned()),
            attached_count: session.attached.as_ref().map_or(0, |a| a.files),
            idle: matches!(session.state, SessionState::Done | SessionState::Stopped),
            forks: session.forks,
        }
    }

    fn initial_said(session: &SessionSummary) -> timeline::Said {
        let asked = session.asked.as_ref().unwrap_or(&session.title);
        timeline::Said {
            text: asked.clone().into(),
            at: session.created_ms,
            sending: session.id.0 == STARTING_ID,
            ..timeline::Said::default()
        }
    }

    /// Whether `session`'s timeline steps are still on their way from the host, so the feed should
    /// wait for the initial sync instead of flashing only the first prompt with an empty response.
    pub(crate) fn is_syncing_steps(&self, session: &SessionSummary) -> bool {
        let has_steps = self.steps_signal(&session.id).with(Option::is_some);
        let started_here = self.started_view.with(|view| view.as_ref().is_some_and(|(id, _)| *id == session.id));
        is_syncing_session_steps(session, has_steps, started_here)
    }

    pub(crate) fn timeline(&self, session: &SessionSummary) -> Vec<Block> {
        let now = self.timeline_now(session);
        let live = now.live;
        let first = Self::initial_said(session);
        let mut blocks = self
            .steps_signal(&session.id)
            .with(|steps| timeline::build(steps.as_deref().unwrap_or_default(), now, Some(first)));
        self.pending_follow_up_messages.with(|pending| {
            if let Some(entries) = pending.get(&session.id) {
                for entry in entries {
                    blocks.push(Block::Said(entry.to_said()));
                }
                if !live && let Some(last) = entries.last() {
                    let busy = if last.uploading {
                        if last.items.len() == 1 {
                            tr("app.host_send.sending_the_file")
                        } else {
                            tr("app.host_send.sending_the_files")
                        }
                    } else {
                        tr("app.host.sending")
                    };
                    blocks.push(Block::Work(timeline::Work {
                        entries: Vec::new(),
                        from_ms: last.at_ms,
                        to_ms: 0,
                        stands: timeline::Stands::Live,
                        busy: Some(busy),
                        keep_open: true,
                        subagents_live: false,
                    }));
                }
            }
        });
        self.pending_roles.with(|pending| {
            if let Some(entries) = pending.get(&session.id) {
                for entry in entries {
                    blocks.push(Block::Role(entry.to_role_card()));
                }
            }
        });
        self.pending_sidecar_messages.with(|pending| {
            if let Some(entries) = pending.get(&session.id) {
                for entry in entries {
                    blocks.push(Block::Said(timeline::Said {
                        text: entry.text.clone(),
                        at: entry.at_ms,
                        sending: true,
                        ..timeline::Said::default()
                    }));
                }
                if !live && let Some(last) = entries.last() {
                    blocks.push(Block::Work(timeline::Work {
                        entries: Vec::new(),
                        from_ms: last.at_ms,
                        to_ms: 0,
                        stands: timeline::Stands::Live,
                        busy: Some(last.busy.clone()),
                        keep_open: true,
                        subagents_live: false,
                    }));
                }
            }
        });
        blocks
    }

    /// The to-dos pinned over the Line, as `timeline::pinned_todos` chooses them.
    pub(crate) fn todos_of(&self, session: &SessionId, turn: bool) -> Vec<icebow_proto::Todo> {
        self.steps_signal(session).with(|steps| timeline::pinned_todos(steps.as_deref().unwrap_or_default(), turn))
    }

    /// Number of completed context compactions recorded in `session`'s timeline.
    pub(crate) fn compactions_of(&self, session: &SessionId) -> usize {
        self.steps_signal(session).with(|steps| {
            steps
                .as_deref()
                .map(|steps| {
                    steps
                        .iter()
                        .filter(|s| {
                            s.by == icebow_client::By::Compacted
                                && s.compacted
                                    .as_ref()
                                    .is_some_and(|c| c.status == icebow_proto::CompactionStatus::Completed)
                        })
                        .count()
                })
                .unwrap_or(0)
        })
    }

    /// What Glance's tile of `session` shows of its work, from the steps followed so far.
    pub(crate) fn glimpse(&self, session: &SessionSummary) -> timeline::Glimpse {
        let live = session.state == SessionState::Running;
        let busy = self.fleeting_signal(&session.id).with(|now| now.busy.clone());
        self.steps_signal(&session.id).with(|steps| {
            let steps = steps.as_deref().unwrap_or_default();
            timeline::glimpse(steps, live, busy.as_deref())
        })
    }

    /// Follows the steps of `session` as they come, without opening it, as Glance's tiles do. One
    /// followed stays followed, as one opened does.
    pub(crate) fn follow(&self, session: &SessionId) {
        self.ask(Call::Watch { session: session.clone(), cursor: None });
    }

    pub(crate) fn shows_pictures(&self, session: &SessionId) -> bool {
        self.steps_signal(session).with(|steps| steps.as_deref().is_some_and(timeline::shows_pictures))
    }

    /// Read-only permission blocks recorded in `session`'s latest turn (since the most recent
    /// person message), if any.
    pub(crate) fn read_only_blocks(&self, session: &SessionId) -> Option<ReadOnlyBlocks> {
        self.steps_signal(session).with(|steps| latest_read_only_blocks(steps.as_deref().unwrap_or_default()))
    }

    /// The stretches of the session's work the person opened to their steps or folded, by their
    /// place in its conversation: kept while other sessions are shown, so that it shows again as
    /// they left it.
    pub(crate) fn unfolded(&self, session: &SessionId) -> Signal<Folds> {
        if let Some(kept) = self.unfolded.with(|all| all.get(session).copied()) {
            return kept;
        }
        let made = self.owner.run(|| signal(Folds::default()));
        self.unfolded.with(|all| all.insert(session.clone(), made));
        made
    }
}

/// Summary of read-only permission denials recorded in a sidecar session's latest turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadOnlyBlocks {
    pub count: usize,
    pub latest_seq: u64,
    pub latest_reason: SharedString,
}

fn latest_read_only_blocks(steps: &[icebow_client::Step]) -> Option<ReadOnlyBlocks> {
    let mut count = 0usize;
    let mut latest_seq = 0u64;
    let mut latest_reason = String::new();
    for step in steps.iter().rev() {
        if step.by == icebow_client::By::Person {
            break;
        }
        let Some(rest) = step.text.trim().strip_prefix("Read-only blocked:") else {
            continue;
        };
        if count == 0 {
            latest_seq = step.seq;
            let trimmed = rest.trim();
            let concise = trimmed
                .strip_prefix("This role runs read-only;")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(trimmed);
            latest_reason = concise.to_owned();
        }
        count += 1;
    }
    (count > 0).then(|| ReadOnlyBlocks { count, latest_seq, latest_reason: SharedString::from(latest_reason) })
}

#[cfg(test)]
mod read_only_block_tests {
    use icebow_client::{By, Step};

    use super::*;

    fn step(by: By, text: &str, seq: u64) -> Step {
        Step {
            text: text.to_owned(),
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
            at: 0,
            seq,
            point: None,
        }
    }

    #[test]
    fn counts_only_read_only_blocks_from_the_latest_turn() {
        let steps = vec![
            step(By::Person, "First prompt", 1),
            step(By::Agent, "Read-only blocked: old block", 2),
            step(By::Person, "Retry prompt", 3),
            step(By::Agent, "Read-only blocked: This role runs read-only; edit is blocked.", 4),
            step(By::Agent, "Read-only blocked: This role runs read-only; git push is blocked.", 5),
        ];
        let found = latest_read_only_blocks(&steps).unwrap();
        assert_eq!(found.count, 2);
        assert_eq!(found.latest_seq, 5);
        assert_eq!(found.latest_reason.as_ref(), "git push is blocked.");

        // A newer person message clears earlier blocked counts.
        let mut after_reply = steps;
        after_reply.push(step(By::Person, "Try again", 6));
        assert_eq!(latest_read_only_blocks(&after_reply), None);
    }
}
