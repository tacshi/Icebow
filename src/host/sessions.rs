//! Per-session reactive signal maps and timeline projections for [`Host`].
//! Keeping `session_by_id`, `steps`, `fleeting`, `timeline_rev`, and `unfolded` keyed per session
//! isolates streaming updates and summary changes to only the affected session's subscribers.

use icebow_proto::{MoveStage, SessionMatch};

use super::*;

/// Lightweight active-session workload counters for fleet routing, avoiding cloning all
/// `SessionSummary` rows on every keystroke or routing preview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HostLoad {
    pub(crate) total: usize,
    pub(crate) per_agent: HashMap<String, usize>,
}

impl HostLoad {
    pub(crate) fn from_sessions(sessions: &[SessionSummary]) -> Self {
        let (total, per_agent) = icebow_proto::routing::active_session_load(sessions);
        Self { total, per_agent }
    }
}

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

    pub(super) fn forget(&self) {
        self.can.set(false);
        self.asked.replace(None);
        self.matches.set(Vec::new());
    }
}

/// Returns whether a [`SessionSummary`] change affects any input read by [`Host::timeline`].
/// Ignoring pure status-line fields (`says`, `updated_ms`, `turns`, `ci`, `changes`, etc.) avoids
/// rebuilding the full conversation timeline on every streaming tick.
pub(super) fn session_timeline_inputs_changed(prev: Option<&SessionSummary>, next: Option<&SessionSummary>) -> bool {
    match (prev, next) {
        (None, None) => false,
        (Some(_), None) | (None, Some(_)) => true,
        (Some(a), Some(b)) => {
            a.id != b.id
                || a.state != b.state
                || has_live_timeline_tasks(a) != has_live_timeline_tasks(b)
                || a.created_ms != b.created_ms
                || a.since_ms != b.since_ms
                || a.attached.as_ref().map_or(0, |at| at.files) != b.attached.as_ref().map_or(0, |at| at.files)
                || a.forks != b.forks
                || a.schedule != b.schedule
                || a.asked.as_deref().unwrap_or(&a.title) != b.asked.as_deref().unwrap_or(&b.title)
                || a.moving.as_ref().map(|moved| moved.stage) != b.moving.as_ref().map(|moved| moved.stage)
        }
    }
}

fn has_live_timeline_tasks(session: &SessionSummary) -> bool {
    session.tasks.iter().any(|task| {
        matches!(task.state, icebow_proto::TaskState::Running | icebow_proto::TaskState::Paused)
            && matches!(task.kind.as_str(), "" | "agent" | "subagent" | "local_agent")
    })
}

/// Returns whether a [`SessionSummary`] diff touches ONLY volatile streaming/detail fields on a
/// non-archived, non-settled, non-sidecar, non-plugin session (`says`, `turns`, `changes`,
/// `context_usage`, or `updated_ms` on an already-`Running` session).
///
/// Exhaustively destructures [`SessionSummary`] with no `..` wildcard so any new field added in
/// the future must be classified explicitly instead of silently bypassed.
pub(super) fn is_streaming_only_summary_change(prev: &SessionSummary, next: &SessionSummary) -> bool {
    if prev.role.is_some()
        || next.role.is_some()
        || icebow_proto::session_plugin_origin(prev).is_some()
        || icebow_proto::session_plugin_origin(next).is_some()
    {
        return false;
    }
    let SessionSummary {
        // Volatile streaming fields safe for whole-list structural subscribers to ignore:
        says: _,
        turns: _,
        changes: _,
        context_usage: _,
        updated_ms,
        // Structural, status, grouping, badge, and warning fields that MUST match:
        id,
        title,
        asked,
        projects,
        project_paths,
        state,
        settled,
        next: next_hint,
        request,
        handed,
        attached,
        chosen,
        held,
        agent,
        agents,
        since_ms,
        archived,
        created_ms,
        tasks,
        ci,
        forks,
        worktree_branch,
        claims,
        links,
        plugin_links,
        pr_watch,
        paused,
        from,
        role,
        team,
        pinned,
        draft,
        recovery,
        stall_warning,
        prepare_failure,
        git_work,
        schedule,
        moving,
    } = prev;
    if *updated_ms != next.updated_ms && (*state != SessionState::Running || *archived || *settled) {
        return false;
    }
    *id == next.id
        && *title == next.title
        && *asked == next.asked
        && *projects == next.projects
        && *project_paths == next.project_paths
        && *state == next.state
        && *settled == next.settled
        && *next_hint == next.next
        && *request == next.request
        && *handed == next.handed
        && *attached == next.attached
        && *chosen == next.chosen
        && *held == next.held
        && *agent == next.agent
        && *agents == next.agents
        && *since_ms == next.since_ms
        && *archived == next.archived
        && *created_ms == next.created_ms
        && *tasks == next.tasks
        && *ci == next.ci
        && *forks == next.forks
        && *worktree_branch == next.worktree_branch
        && *claims == next.claims
        && *links == next.links
        && *plugin_links == next.plugin_links
        && *pr_watch == next.pr_watch
        && *paused == next.paused
        && *from == next.from
        && *role == next.role
        && *team == next.team
        && *pinned == next.pinned
        && *draft == next.draft
        && *recovery == next.recovery
        && *stall_warning == next.stall_warning
        && *prepare_failure == next.prepare_failure
        && *git_work == next.git_work
        && *schedule == next.schedule
        // How much of it was sent changes as often.
        && moving.as_ref().map(|moved| (moved.stage, &moved.host)) == next.moving.as_ref().map(|moved| (moved.stage, &moved.host))
}

/// Returns whether a [`SessionSummary`] diff can affect sidecar activity, badges, or pane cleanup.
pub(super) fn is_sidecar_relevant_change(prev: &SessionSummary, next: &SessionSummary) -> bool {
    prev.role.is_some() || next.role.is_some() || prev.archived != next.archived
}

enum HostSlices<'a> {
    End,
    Cons(&'a Host, &'a [SessionSummary], &'a HostSlices<'a>),
}

#[derive(Clone, Copy)]
enum SessionSubscription {
    All,
    Structural,
    Sidecars,
}

fn with_all_sessions_mode<R>(
    hosts: &[Host],
    mode: SessionSubscription,
    f: impl FnOnce(&[(Host, &[SessionSummary])]) -> R,
) -> R {
    fn walk<R>(
        remaining: &[Host],
        mode: SessionSubscription,
        seen: &mut Vec<Host>,
        tail: &HostSlices<'_>,
        f: impl FnOnce(&[(Host, &[SessionSummary])]) -> R,
    ) -> R {
        let Some((host, rest)) = remaining.split_first() else {
            let mut ordered = Vec::with_capacity(seen.len());
            let mut cur = tail;
            while let HostSlices::Cons(h, slice, next) = cur {
                ordered.push((**h, *slice));
                cur = next;
            }
            ordered.reverse();
            return f(&ordered);
        };
        if seen.contains(host) {
            return walk(rest, mode, seen, tail, f);
        }
        seen.push(*host);
        let run = |slice: &[SessionSummary]| {
            let node = HostSlices::Cons(host, slice, tail);
            walk(rest, mode, seen, &node, f)
        };
        match mode {
            SessionSubscription::All => host.with_sessions(run),
            SessionSubscription::Structural => host.with_sessions_structural(run),
            SessionSubscription::Sidecars => host.with_sessions_sidecars(run),
        }
    }
    let mut seen = Vec::with_capacity(hosts.len());
    walk(hosts, mode, &mut seen, &HostSlices::End, f)
}

/// Borrows every unique host's session slice simultaneously without cloning [`SessionSummary`],
/// subscribing to each host's full `sessions` signal.
pub(crate) fn with_all_sessions<R>(hosts: &[Host], f: impl FnOnce(&[(Host, &[SessionSummary])]) -> R) -> R {
    with_all_sessions_mode(hosts, SessionSubscription::All, f)
}

/// Like [`with_all_sessions`], but subscribes only to `sessions_structure_rev` so callers do not
/// rerun on volatile streaming updates (`says`, `turns`, `updated_ms` on running sessions).
pub(crate) fn with_all_sessions_structural<R>(hosts: &[Host], f: impl FnOnce(&[(Host, &[SessionSummary])]) -> R) -> R {
    with_all_sessions_mode(hosts, SessionSubscription::Structural, f)
}

/// Like [`with_all_sessions`], but subscribes only to `sidecars_rev` so callers rerun only when
/// session membership, sidecars, or archived status changes.
pub(crate) fn with_all_sessions_sidecars<R>(hosts: &[Host], f: impl FnOnce(&[(Host, &[SessionSummary])]) -> R) -> R {
    with_all_sessions_mode(hosts, SessionSubscription::Sidecars, f)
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
    /// Borrows this host's session slice while subscribing only to structural/status changes
    /// (`sessions_structure_rev`).
    pub(crate) fn with_sessions_structural<R>(&self, f: impl FnOnce(&[SessionSummary]) -> R) -> R {
        let _ = self.sessions_structure_rev.get();
        self.sessions.with_untracked(|sessions| f(sessions))
    }

    /// Borrows this host's session slice while subscribing only to sidecar/membership/archive
    /// changes (`sidecars_rev`).
    pub(crate) fn with_sessions_sidecars<R>(&self, f: impl FnOnce(&[SessionSummary]) -> R) -> R {
        let _ = self.sidecars_rev.get();
        self.sessions.with_untracked(|sessions| f(sessions))
    }

    /// Clears a pending PR Watch offer optimistically on `session` and bumps the structural revs
    /// so Inbox grouping, Glance, and Dock update immediately even when the host reply matches.
    pub(super) fn clear_pr_offer_optimistically(&self, session: &SessionId) {
        if self.sessions.with_untracked(|all| {
            all.iter().any(|s| s.id == *session && s.pr_watch.as_ref().is_some_and(|w| w.pending_offer.is_some()))
        }) {
            batch(|| {
                self.sessions.update(|all| {
                    if let Some(summary) = all.iter_mut().find(|s| s.id == *session)
                        && let Some(watch) = summary.pr_watch.as_mut()
                    {
                        watch.pending_offer = None;
                    }
                });
                let updated = self.sessions.with_untracked(|all| all.iter().find(|s| s.id == *session).cloned());
                let is_sidecar = updated.as_ref().is_some_and(|s| s.role.is_some());
                if let Some(sig) = self.session_by_id.with(|all| all.get(session).copied()) {
                    sig.set(updated);
                }
                self.sessions_structure_rev.update(|v| *v = v.wrapping_add(1));
                if is_sidecar {
                    self.sidecars_rev.update(|v| *v = v.wrapping_add(1));
                }
                self.bump_timeline_rev(session);
            });
        }
    }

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

    /// Fast-path signal sync when `sessions` kept the exact same IDs in order and only `changed`
    /// indices differ from the previous snapshot.
    pub(super) fn sync_changed_session_signals(&self, sessions: &[SessionSummary], changed: &[usize]) {
        let updates: Vec<(SessionId, Signal<Option<SessionSummary>>, SessionSummary, bool)> =
            self.session_by_id.with(|all| {
                changed
                    .iter()
                    .filter_map(|&idx| {
                        let next = &sessions[idx];
                        let &sig = all.get(&next.id)?;
                        let timeline_changed =
                            sig.with_untracked(|prev| session_timeline_inputs_changed(prev.as_ref(), Some(next)));
                        Some((next.id.clone(), sig, next.clone(), timeline_changed))
                    })
                    .collect()
            });
        for (id, sig, next, timeline_changed) in updates {
            sig.set(Some(next));
            if timeline_changed {
                self.bump_timeline_rev(&id);
            }
        }
    }

    pub(super) fn sync_session_signals(&self, sessions: &[SessionSummary]) {
        let ids_changed = self.session_ids.with_untracked(|prev| {
            prev.len() != sessions.len() || sessions.iter().any(|session| !prev.contains(&session.id))
        });
        if ids_changed {
            self.session_ids.set(sessions.iter().map(|session| session.id.clone()).collect());
        }
        let by_id: HashMap<&SessionId, &SessionSummary> = sessions.iter().map(|s| (&s.id, s)).collect();
        type SignalUpdate = (SessionId, Signal<Option<SessionSummary>>, Option<SessionSummary>, bool);
        let updates: Vec<SignalUpdate> = self.session_by_id.with(|all| {
            all.iter()
                .filter_map(|(id, sig)| {
                    let next = by_id.get(id).copied();
                    let (changed, timeline_changed) = sig.with_untracked(|prev| {
                        let prev_ref = prev.as_ref();
                        if prev_ref == next {
                            (false, false)
                        } else {
                            (true, session_timeline_inputs_changed(prev_ref, next))
                        }
                    });
                    changed.then(|| (id.clone(), *sig, next.cloned(), timeline_changed))
                })
                .collect()
        });
        for (id, sig, next, timeline_changed) in updates {
            sig.set(next);
            if timeline_changed {
                self.bump_timeline_rev(&id);
            }
        }
    }

    pub(crate) fn has_session_id(&self, session: &SessionId) -> bool {
        if self.session_ids.with(|ids| ids.contains(session)) {
            return true;
        }
        self.starting.with(|starting| starting.as_ref().is_some_and(|p| p.summary.id == *session))
    }

    pub(super) fn steps_signal(&self, session: &SessionId) -> Signal<Option<Arc<Vec<Step>>>> {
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

    /// Has every conversation shown again, as what it calls this computer changed.
    pub(super) fn bump_timelines(&self) {
        let all: Vec<_> = self.timeline_rev.with(|all| all.values().copied().collect());
        all.into_iter().for_each(|rev| rev.update(|rev| *rev = rev.wrapping_add(1)));
    }

    fn timeline_now(&self, session: &SessionSummary) -> Now {
        let fleeting = self.fleeting_signal(&session.id).get();
        let has_live_tasks = has_live_timeline_tasks(session);
        Now {
            live: session.state == SessionState::Running,
            waiting: session.state == SessionState::Waiting,
            stopped: session.state == SessionState::Stopped,
            has_live_tasks,
            begun_ms: session.created_ms,
            since_ms: session.since_ms,
            saying: fleeting.saying,
            busy: fleeting.busy,
            busy_since_ms: fleeting.busy_since_ms,
            attached: self.sent_along.with(|all| all.get(&session.id).cloned()),
            pending_first: self.pending_first_attachments.with(|all| all.get(&session.id).cloned()),
            attached_count: session.attached.as_ref().map_or(0, |a| a.files),
            idle: matches!(session.state, SessionState::Done | SessionState::Stopped),
            forks: session.forks,
            computer: self.computer_name(),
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

    /// Whether nothing was said or done in `session` since it came here from another computer.
    pub(crate) fn just_came(&self, session: &SessionSummary) -> bool {
        let came = session.moving.as_ref().is_some_and(|moved| moved.stage == MoveStage::Came);
        let sends =
            || self.pending_follow_up_messages.with(|all| all.get(&session.id).is_some_and(|sent| !sent.is_empty()));
        let is_last = || {
            self.steps_signal(&session.id).with(|steps| {
                let last = steps.as_ref().and_then(|steps| steps.last());
                last.is_some_and(|step| timeline::moved_from(step).is_some())
            })
        };
        came && session.state != SessionState::Running && is_last() && !sends()
    }

    pub(crate) fn timeline(&self, session: &SessionSummary) -> Vec<Block> {
        let now = self.timeline_now(session);
        let live = now.live;
        let first = Self::initial_said(session);
        let mut blocks = self
            .steps_signal(&session.id)
            .with(|steps| timeline::build(steps.as_deref().map(Vec::as_slice).unwrap_or_default(), now, Some(first)));
        // The line under the conversation says it then, with the way back.
        if self.just_came(session) {
            blocks.pop_if(|last| matches!(last, Block::Moved(_)));
        }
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
                        busy_since_ms: None,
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
                        busy_since_ms: None,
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
        self.steps_signal(session)
            .with(|steps| timeline::pinned_todos(steps.as_deref().map(Vec::as_slice).unwrap_or_default(), turn))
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
            let steps = steps.as_deref().map(Vec::as_slice).unwrap_or_default();
            timeline::glimpse(steps, live, busy.as_deref())
        })
    }

    /// Follows the steps of `session` as they come, without opening it, as Glance's tiles do. One
    /// followed stays followed, as one opened does.
    pub(crate) fn follow(&self, session: &SessionId) {
        self.ask(Call::Watch { session: session.clone(), cursor: None });
    }

    pub(crate) fn shows_pictures(&self, session: &SessionId) -> bool {
        self.steps_signal(session).with(|steps| steps.as_deref().is_some_and(|list| timeline::shows_pictures(list)))
    }

    /// Read-only permission blocks recorded in `session`'s latest turn (since the most recent
    /// person message), if any.
    pub(crate) fn read_only_blocks(&self, session: &SessionId) -> Option<ReadOnlyBlocks> {
        self.steps_signal(session)
            .with(|steps| latest_read_only_blocks(steps.as_deref().map(Vec::as_slice).unwrap_or_default()))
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
            turn: None,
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

    fn summary(id: &str, state: SessionState, turns: u64) -> SessionSummary {
        SessionSummary {
            id: SessionId(id.into()),
            title: format!("Session {id}"),
            asked: None,
            projects: Vec::new(),
            state,
            says: String::new(),
            updated_ms: 1_000,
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
            since_ms: 1_000,
            turns,
            archived: false,
            created_ms: 1_000,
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

    #[test]
    fn coalesce_updates_collapses_superseded_snapshots_without_crossing_barriers() {
        let w1 = SessionId("w1".into());
        let w2 = SessionId("w2".into());
        let updates = vec![
            Update::Sessions(vec![summary("w1", SessionState::Running, 1)]),
            Update::Saying { session: w1.clone(), text: "a".into() },
            Update::Saying { session: w1.clone(), text: "b".into() },
            Update::Sessions(vec![summary("w1", SessionState::Running, 2)]),
            Update::Steps { session: w1.clone(), steps: Vec::new() },
            Update::Steps { session: w2.clone(), steps: Vec::new() },
            Update::Steps { session: w1.clone(), steps: Vec::new() },
            Update::Link(Link::Connected),
            Update::Sessions(vec![summary("w1", SessionState::Done, 3)]),
            Update::Saying { session: w1.clone(), text: "after-link".into() },
        ];
        let coalesced = hear::coalesce_updates(updates);
        assert_eq!(coalesced.len(), 7, "earlier Saying(w1), Sessions, and Steps(w1) before Link must collapse");
        assert!(matches!(&coalesced[0], Update::Saying { session, text } if *session == w1 && text == "b"));
        assert!(matches!(&coalesced[1], Update::Sessions(list) if list[0].turns == 2));
        assert!(matches!(&coalesced[2], Update::Steps { session, .. } if *session == w2));
        assert!(matches!(&coalesced[3], Update::Steps { session, .. } if *session == w1));
        assert!(matches!(&coalesced[4], Update::Link(Link::Connected)));
        assert!(matches!(&coalesced[5], Update::Sessions(list) if list[0].turns == 3));
        assert!(matches!(&coalesced[6], Update::Saying { session, text } if *session == w1 && text == "after-link"));
    }

    #[test]
    fn streaming_only_summary_updates_skip_structure_sidecars_and_timeline_revs() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn StreamingIsolationHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-streaming-iso-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let shared = Shared::new(signal(home.clone()));
            let host = Host::start_test(Place::Here(home.clone()), shared);

            let mut running = summary("w1", SessionState::Running, 1);
            running.says = "Reading file A".into();
            running.updated_ms = 1_000;
            let done = summary("w2", SessionState::Done, 2);
            host.hear_for_test(Update::Sessions(vec![running.clone(), done.clone()]));

            let _ = untracked(|| host.session(&SessionId("w1".into())));
            let struct_before = host.sessions_structure_rev.get_untracked();
            let sidecar_before = host.sidecars_rev.get_untracked();
            let tl_before = untracked(|| host.session_timeline_rev(&SessionId("w1".into())));

            let mut streamed = running.clone();
            streamed.says = "Editing file B".into();
            streamed.updated_ms = 2_000;
            streamed.turns = 3;
            host.hear_for_test(Update::Sessions(vec![streamed.clone(), done.clone()]));

            assert_eq!(host.sessions_structure_rev.get_untracked(), struct_before, "skips structure_rev");
            assert_eq!(host.sidecars_rev.get_untracked(), sidecar_before, "skips sidecars_rev");
            assert_eq!(untracked(|| host.session_timeline_rev(&SessionId("w1".into()))), tl_before, "skips timeline");
            assert_eq!(
                untracked(|| host.session(&SessionId("w1".into()))).map(|s| s.says),
                Some("Editing file B".to_owned()),
                "per-session signal still receives streaming update immediately"
            );

            let mut finished = streamed;
            finished.state = SessionState::Done;
            host.hear_for_test(Update::Sessions(vec![finished.clone(), done.clone()]));
            assert_ne!(host.sessions_structure_rev.get_untracked(), struct_before, "state change bumps structure_rev");
            assert_ne!(untracked(|| host.session_timeline_rev(&SessionId("w1".into()))), tl_before, "bumps timeline");
            assert_eq!(host.sidecars_rev.get_untracked(), sidecar_before, "non-sidecar completion skips sidecars_rev");

            // Spec #2: stall_warning changes must bump sessions_structure_rev for Dock and tray.
            let mut stalled = running.clone();
            stalled.stall_warning = Some(icebow_proto::StallWarning {
                since_ms: 1_000,
                step: "Wait for CI".into(),
                steered: false,
                checked_in: false,
                can_nudge: true,
            });
            host.hear_for_test(Update::Sessions(vec![running.clone(), done.clone()]));
            let before_stall = host.sessions_structure_rev.get_untracked();
            host.hear_for_test(Update::Sessions(vec![stalled, done.clone()]));
            assert_ne!(
                host.sessions_structure_rev.get_untracked(),
                before_stall,
                "stall_warning change must bump sessions_structure_rev"
            );

            // Spec #1: dismiss_pr_offer must bump sessions_structure_rev even when the host's
            // follow-up snapshot matches the optimistically updated local copy.
            let mut with_offer = done.clone();
            with_offer.pr_watch = Some(icebow_proto::PrWatchState {
                number: 825,
                pending_offer: Some(icebow_proto::PrOffer::ReadyToMerge { pr: 825, head_sha: String::new() }),
                ..Default::default()
            });
            host.hear_for_test(Update::Sessions(vec![running.clone(), with_offer]));
            let before_dismiss = host.sessions_structure_rev.get_untracked();
            host.clear_pr_offer_optimistically(&SessionId("w2".into()));
            assert_ne!(
                host.sessions_structure_rev.get_untracked(),
                before_dismiss,
                "dismiss_pr_offer must bump sessions_structure_rev"
            );
            assert!(
                host.sessions.with_untracked(|all| {
                    all.iter()
                        .find(|s| s.id == SessionId("w2".into()))
                        .and_then(|s| s.pr_watch.as_ref())
                        .is_some_and(|w| w.pending_offer.is_none())
                }),
                "pending_offer must be cleared locally"
            );

            // Spec #4: unchanged snapshot after reconnect must still clear flush_drafts_after_snapshot.
            host.hear_for_test(Update::Link(Link::Lost("sleep".into())));
            host.hear_for_test(Update::Link(Link::Connected));
            assert!(host.flush_drafts_after_snapshot.get(), "reconnect arms draft flush");
            let current = host.sessions.get_untracked();
            host.hear_for_test(Update::Sessions(current));
            assert!(
                !host.flush_drafts_after_snapshot.get(),
                "identical reconnect snapshot must still flush dirty drafts"
            );

            host.end();
            let _ = std::fs::remove_dir_all(&home);
            view().child(text("streaming-isolation-ok"))
        }

        let mut cfg = EngineConfig::new(Root::of::<StreamingIsolationHarness>());
        cfg.environment.reduce_motion = true;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("text:streaming-isolation-ok")?;
        Ok(())
    }
}
