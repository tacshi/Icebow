//! Work the host begins by itself at the times the person chose.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{
    Branching, Event, Gate, GateCheck, KeeperState, Memory, Missed, OnMiss, OnOverlap, ProjectId, RunOutcome,
    RunRecord, Saying, Schedule, SessionId, SessionSchedule, SessionState, When,
};

use super::preflight::{self, GateOutcome};
use crate::{
    host::{
        sessions::Sessions,
        shared::{Change, Shared, schedule_book::ScheduleBook},
    },
    machine::{hardware, time::now_ms},
    store::NewScheduleRun,
};

/// How often the host looks whether something is due. A timer until then would stand still while
/// the computer sleeps.
const LOOK_EVERY: Duration = Duration::from_secs(20);
/// Consecutive failures before a schedule is automatically paused.
const FAIL_STREAK_LIMIT: u8 = 3;
/// Compact recent-outcomes dots carried on each schedule in `HostSettings`.
const RECENT_DOTS: usize = 5;
/// Maximum characters stored for a reported or injected schedule run summary.
const MAX_RUN_SUMMARY_CHARS: usize = 500;

fn clip_summary(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    match collapsed.char_indices().nth(MAX_RUN_SUMMARY_CHARS) {
        Some((cut, _)) => format!("{}\u{2026}", collapsed[..cut].trim_end()),
        None => collapsed,
    }
}

/// Whether a plugin, by its id, lets its schedules run on this computer.
pub(in crate::host) type Standing = Box<dyn Fn(&str) -> KeeperState + Send + Sync>;

pub(in crate::host) struct Schedules {
    shared: Arc<Shared>,
    book: ScheduleBook,
    sessions: Arc<Sessions>,
    standing: Standing,
    /// Schedules whose preflight/start task is currently running asynchronously.
    in_flight: Arc<Mutex<HashSet<String>>>,
}

struct InFlightGuard {
    in_flight: Arc<Mutex<HashSet<String>>>,
    id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.in_flight.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.id);
    }
}

enum OutcomeUpdate {
    Started { session: SessionId, begun_ms: u64, consume_once: bool },
    Succeeded,
    RefreshRecent,
    Failed { why: String },
    Missed(Missed),
}

impl Schedules {
    pub(in crate::host) fn new(shared: Arc<Shared>, sessions: Arc<Sessions>, standing: Standing) -> Self {
        let book = ScheduleBook::new(shared.clone());
        let this = Self { shared, book, sessions, standing, in_flight: Arc::default() };
        this.reconcile_open_runs();
        this
    }

    /// Whether the plugin that keeps `schedule`, if one does, lets it run here.
    fn standing_of(&self, schedule: &Schedule) -> KeeperState {
        schedule.plugin.as_ref().map_or(KeeperState::On, |keeper| (self.standing)(&keeper.plugin))
    }

    /// The work scheduled on this computer, the next first, with how its plugins stand. What a
    /// plugin runs on another computer is left out.
    pub(in crate::host) fn all(&self) -> Result<Vec<Schedule>> {
        let mut schedules = self.book.all()?;
        schedules.retain_mut(|schedule| {
            let state = self.standing_of(schedule);
            if let Some(keeper) = &mut schedule.plugin {
                keeper.state = state;
            }
            state != KeeperState::Elsewhere
        });
        Ok(schedules)
    }

    fn recent_outcomes(&self, id: &str) -> Vec<RunOutcome> {
        self.shared.store().recent_schedule_outcomes(id, RECENT_DOTS).unwrap_or_default()
    }

    /// Returns whether the user has replied in or interacted with `session`, protecting their work
    /// from automated overlap cancellation, timeout kills, and quiet archiving.
    fn is_human_taken_over(&self, session: &SessionId) -> bool {
        let store = self.shared.store();
        store.schedule_run_for_session(session).ok().flatten().is_some_and(|r| r.taken_over)
            || store.has_human_said(session).unwrap_or(false)
    }

    /// True while `session` is still working, waiting, retrying, quota-paused, or running finite
    /// background tasks (`watch_background` / async tasks).
    fn is_session_active(&self, session: &SessionId) -> bool {
        if self.sessions.has_live_background_work(session) {
            return true;
        }
        self.shared.store().summary(session).ok().flatten().is_some_and(|s| {
            matches!(s.state, SessionState::Running | SessionState::Waiting) || s.retrying() || s.paused.is_some()
        })
    }

    /// Reconciles any `schedule_runs` rows left open across a host restart whose sessions are no
    /// longer running, retrying, quota-paused, or awaiting background tasks.
    fn reconcile_open_runs(&self) {
        let open_rows = match self.shared.store().open_schedule_runs() {
            Ok(rows) => rows,
            Err(why) => {
                eprintln!("icebowd: could not inspect open schedule runs at startup: {why:#}");
                return;
            }
        };
        let now = now_ms();
        for row in open_rows {
            let Some(ref session) = row.session_id else { continue };
            if self.is_session_active(session) {
                continue;
            }
            let summary = self.shared.store().summary(session).ok().flatten();
            match summary {
                Some(s) if s.state == SessionState::Done => {
                    if self.on_session_done(session, &s.says) {
                        let _ = self.sessions.archive(session, true);
                    }
                }
                Some(s) if s.says.trim() == Sessions::interrupted_says() => {
                    let _ = self.shared.store().finish_schedule_run_by_session(
                        session,
                        now,
                        RunOutcome::Missed,
                        "Interrupted by host restart.",
                        "",
                    );
                    let _ = self.apply_outcome(&row.schedule_id, OutcomeUpdate::RefreshRecent);
                }
                Some(s) => {
                    self.on_session_stopped(session, &s.says);
                }
                None => {
                    let _ = self.shared.store().finish_schedule_run_by_session(
                        session,
                        now,
                        RunOutcome::Missed,
                        "Session no longer exists.",
                        "",
                    );
                    let _ = self.apply_outcome(&row.schedule_id, OutcomeUpdate::RefreshRecent);
                }
            }
        }
    }

    /// Keeps `asked` as the person has it.
    pub(in crate::host) fn save(&self, asked: Schedule) -> Result<()> {
        self.book.save(asked)
    }

    /// Removes a schedule of the person's. A plugin's goes with the plugin.
    pub(in crate::host) fn remove(&self, id: &str) -> Result<()> {
        if let Ok(schedule) = self.book.one(id)
            && let Some(keeper) = &schedule.plugin
            && self.standing_of(&schedule) != KeeperState::Gone
        {
            bail!("{} manages this schedule, so it is removed with the plugin. Turn it off instead.", keeper.name)
        }
        self.book.remove(id)
    }

    /// Evaluates a schedule gate once without starting a session (used by the UI's `Test` button).
    pub(in crate::host) fn test_gate(
        &self,
        id: Option<&str>,
        projects: &[ProjectId],
        branching: Option<&Branching>,
        gate: &Gate,
    ) -> GateCheck {
        preflight::check_gate(&self.shared, id, projects, branching, gate)
    }

    /// Returns recent run history rows for schedule `id`.
    pub(in crate::host) fn runs(&self, id: &str, limit: Option<u16>) -> Result<Vec<RunRecord>> {
        self.book.runs(id, limit)
    }

    /// Begins its session now, whenever it is next due (bypasses pre-flight gates and late policy).
    pub(in crate::host) fn begin(&self, id: &str) -> Result<SessionId> {
        let schedule = self.book.one(id)?;
        if let Some(keeper) = &schedule.plugin {
            match self.standing_of(&schedule) {
                KeeperState::On => {}
                KeeperState::Elsewhere => bail!("{} runs its schedules on another computer.", keeper.name),
                _ => bail!("{} is off. Turn the plugin on first.", keeper.name),
            }
        }
        let (update, why) = self.begin_session(&schedule, None, false);
        self.apply_outcome(id, update)?;
        why
    }

    /// Applies a lifecycle update to schedule `id`, maintaining `fail_streak`, 3-failure auto-pause,
    /// and the compact `recent` outcomes strip.
    fn apply_outcome(&self, id: &str, update: OutcomeUpdate) -> Result<()> {
        let recent = self.recent_outcomes(id);
        self.book.change(id, |schedule| {
            match update {
                OutcomeUpdate::Started { session, begun_ms, consume_once } => {
                    schedule.session = Some(session);
                    schedule.begun_ms = Some(begun_ms);
                    schedule.missed = None;
                    if consume_once && matches!(schedule.when, When::Once { .. }) {
                        schedule.paused = true;
                        schedule.next_ms = None;
                    }
                }
                OutcomeUpdate::Succeeded => {
                    schedule.fail_streak = 0;
                    if matches!(schedule.missed, Some(Missed::Failed { .. } | Missed::PausedAfterFailures)) {
                        schedule.missed = None;
                    }
                }
                OutcomeUpdate::RefreshRecent => {}
                OutcomeUpdate::Failed { why } => {
                    schedule.fail_streak = schedule.fail_streak.saturating_add(1);
                    if schedule.fail_streak >= FAIL_STREAK_LIMIT {
                        schedule.paused = true;
                        schedule.next_ms = None;
                        schedule.missed = Some(Missed::PausedAfterFailures);
                    } else {
                        schedule.missed = Some(Missed::Failed { why });
                    }
                }
                OutcomeUpdate::Missed(missed) => {
                    if matches!(schedule.when, When::Once { .. }) && matches!(missed, Missed::Late) {
                        schedule.paused = true;
                        schedule.next_ms = None;
                    }
                    schedule.missed = Some(missed);
                }
            }
            schedule.recent = recent;
        })?;
        Ok(())
    }

    /// Records an agent's self-reported outcome for the active scheduled run of `session`.
    /// Returns `false` when `session` is not an active scheduled run.
    pub(in crate::host) fn report_outcome(&self, session: &SessionId, quiet: bool, summary: &str) -> Result<bool> {
        let summary = clip_summary(summary);
        self.shared.store().report_schedule_quiet(session, quiet, &summary)
    }

    /// Invoked right before `asking.end(session, Done, says)` (and idempotently on `Event::Session`
    /// transitions). Returns `true` when the session should be archived quietly before notifying.
    pub(in crate::host) fn on_session_done(&self, session: &SessionId, says: &str) -> bool {
        if self.sessions.has_live_background_work(session) {
            return false;
        }
        let open_row = self.shared.store().schedule_run_for_session(session).ok().flatten();
        let Some(row) = open_row.filter(|r| r.ended_ms.is_none()) else {
            return false;
        };
        let schedule = self.book.one(&row.schedule_id).ok();
        let quiet = schedule.as_ref().is_some_and(|s| s.policy.quiet_when_clear)
            && row.quiet_reported == Some(true)
            && !self.is_human_taken_over(session);
        let outcome = if quiet { RunOutcome::Quiet } else { RunOutcome::Attention };
        let summary = if row.summary.trim().is_empty() { clip_summary(says) } else { row.summary.clone() };
        let ended = now_ms();
        let finished = self.shared.store().finish_schedule_run_by_session(session, ended, outcome, "", &summary);
        if let Ok(Some(schedule_id)) = finished
            && let Err(why) = self.apply_outcome(&schedule_id, OutcomeUpdate::Succeeded)
        {
            eprintln!("icebowd: could not record finished schedule {schedule_id}: {why:#}");
        }
        quiet
    }

    /// Invoked when a session transitions to `Stopped`. Ignores sessions that are retrying,
    /// quota-paused (`paused.is_some()`), or still running background tasks, and treats
    /// user-initiated stops as non-failures so they never trigger 3-strike auto-pause.
    pub(in crate::host) fn on_session_stopped(&self, session: &SessionId, says: &str) {
        if self.is_session_active(session) {
            return;
        }
        let open_row = self.shared.store().schedule_run_for_session(session).ok().flatten();
        let Some(_row) = open_row.filter(|r| r.ended_ms.is_none()) else {
            return;
        };
        let ended = now_ms();
        if says.trim() == "Stopped by you." {
            let finished = self.shared.store().finish_schedule_run_by_session(
                session,
                ended,
                RunOutcome::Skipped,
                "Stopped by you.",
                "",
            );
            if let Ok(Some(schedule_id)) = finished {
                let _ = self.apply_outcome(&schedule_id, OutcomeUpdate::RefreshRecent);
            }
            return;
        }
        if self.is_human_taken_over(session) {
            let finished =
                self.shared.store().finish_schedule_run_by_session(session, ended, RunOutcome::Attention, "", says);
            if let Ok(Some(schedule_id)) = finished {
                let _ = self.apply_outcome(&schedule_id, OutcomeUpdate::RefreshRecent);
            }
            return;
        }
        let detail = if says.trim().is_empty() { "Session stopped unexpectedly." } else { says.trim() };
        let finished =
            self.shared.store().finish_schedule_run_by_session(session, ended, RunOutcome::Failed, detail, "");
        if let Ok(Some(schedule_id)) = finished {
            let _ = self.apply_outcome(&schedule_id, OutcomeUpdate::Failed { why: detail.to_owned() });
        }
    }

    /// Enforces `policy.max_mins` on unattended active schedule sessions (including runs waiting on
    /// `watch_background` or quota pause).
    pub(in crate::host) fn enforce_time_limits(&self, now: u64) -> Result<()> {
        for schedule in self.book.all()? {
            let Some(max_mins) = schedule.policy.max_mins else { continue };
            let (Some(session), Some(begun_ms)) = (schedule.session.as_ref(), schedule.begun_ms) else { continue };
            if now.saturating_sub(begun_ms) < u64::from(max_mins) * 60_000 {
                continue;
            }
            if !self.is_session_active(session) {
                continue;
            }
            let open_run = self
                .shared
                .store()
                .schedule_run_for_session(session)
                .ok()
                .flatten()
                .is_some_and(|r| r.ended_ms.is_none());
            if !open_run || self.is_human_taken_over(session) {
                continue;
            }
            let why = format!("Timed out after {max_mins} minutes.");
            let _ = self.shared.store().finish_schedule_run_by_session(session, now, RunOutcome::Failed, &why, "");
            self.sessions.stop_automated(session, &why);
            let _ = self.apply_outcome(&schedule.id, OutcomeUpdate::Failed { why });
        }
        Ok(())
    }

    fn record_run(&self, run: NewScheduleRun<'_>) {
        if let Err(why) = self.shared.store().record_schedule_run(&run) {
            eprintln!("icebowd: could not record schedule run for {}: {why:#}", run.schedule_id);
        }
    }

    fn record_instant_run(&self, schedule_id: &str, now: u64, outcome: RunOutcome, detail: &str) {
        self.record_run(NewScheduleRun {
            schedule_id,
            session_id: None,
            begun_ms: now,
            ended_ms: Some(now),
            outcome,
            detail,
            summary: "",
            commit_sha: "",
        });
    }

    pub(in crate::host) fn build_prompt(&self, schedule: &Schedule, now: u64) -> String {
        let mut text = schedule.text.clone();
        if schedule.policy.memory == Memory::LastSummary
            && let Ok(Some((prev_ms, prev_summary))) = self.shared.store().last_schedule_summary(&schedule.id)
        {
            let prev_summary = clip_summary(&prev_summary);
            if !prev_summary.is_empty() {
                let ago = crate::agent::format_elapsed(now, prev_ms).map(|e| format!(" ({e} ago)")).unwrap_or_default();
                text = format!("[Previous scheduled run{ago}: {prev_summary}]\n\n{text}");
            }
        }
        if schedule.policy.quiet_when_clear {
            text.push_str(
                "\n\n[Scheduled check: if everything is clear and needs no attention, call `schedule_status` with \
                 `quiet: true` and a one-sentence `summary` before finishing so Icebow skips notifications and \
                 archives this session quietly.]",
            );
        }
        text
    }

    fn begin_session(
        &self,
        schedule: &Schedule,
        commit_sha: Option<&str>,
        consume_once: bool,
    ) -> (OutcomeUpdate, Result<SessionId>) {
        let started_ms = now_ms();
        let said = Saying {
            text: self.build_prompt(schedule, started_ms),
            projects: schedule.projects.clone(),
            agent: schedule.agent.clone(),
            chosen: schedule.chosen.clone(),
            // Explicitly pass `Branching::Here` for share mode so `Sessions::branching` does not
            // default `None` to creating a new worktree. A worktree is of a project: one can be asked
            // for before a project is chosen.
            branching: Some(
                schedule.branching.clone().filter(|_| !schedule.projects.is_empty()).unwrap_or(Branching::Here),
            ),
            ..Saying::default()
        };
        let clean_title = if !schedule.title.trim().is_empty() { schedule.title.trim() } else { schedule.text.trim() };
        let schedule_origin = SessionSchedule {
            id: schedule.id.clone(),
            title: clean_title.to_owned(),
            when: Some(schedule.when.clone()),
            plugin: schedule.plugin.as_ref().map(|keeper| keeper.plugin.clone()),
        };
        match self.sessions.send_scheduled(&said, clean_title, &schedule_origin) {
            Ok(sent) => {
                self.record_run(NewScheduleRun {
                    schedule_id: &schedule.id,
                    session_id: Some(&sent.session),
                    begun_ms: started_ms,
                    ended_ms: None,
                    outcome: RunOutcome::Running,
                    detail: "",
                    summary: "",
                    commit_sha: commit_sha.unwrap_or(""),
                });
                let session = sent.session.clone();
                (OutcomeUpdate::Started { session, begun_ms: started_ms, consume_once }, Ok(sent.session))
            }
            Err(why) => {
                let message = format!("{why:#}");
                self.record_instant_run(&schedule.id, started_ms, RunOutcome::Failed, &message);
                (OutcomeUpdate::Failed { why: message }, Err(why))
            }
        }
    }

    /// `scheduled` as it is now, together with the due timestamp that fired, once it is
    /// kept with its next time: a host that stops just then does not begin it again.
    fn taken_up(&self, scheduled: &Schedule, now: u64) -> Result<Option<(Schedule, u64)>> {
        let id = scheduled.id.as_str();
        if self.in_flight.lock().unwrap_or_else(|p| p.into_inner()).contains(id) {
            return Ok(None);
        }
        self.book.take_up(id, now, self.standing_of(scheduled) != KeeperState::On)
    }

    fn run_due_one(&self, schedule: Schedule, due_ms: u64, now: u64, on_battery: bool) {
        let id = schedule.id.clone();
        let update = match schedule.policy.on_miss {
            OnMiss::SkipIfLate { mins } if now.saturating_sub(due_ms) > u64::from(mins) * 60_000 => {
                self.record_instant_run(&id, now, RunOutcome::Missed, "Missed late window");
                OutcomeUpdate::Missed(Missed::Late)
            }
            OnMiss::Unknown => {
                let why = "Update Icebow on this computer to run this schedule.".to_owned();
                self.record_instant_run(&id, now, RunOutcome::Failed, &why);
                OutcomeUpdate::Failed { why }
            }
            _ if schedule.policy.on_ac_power && on_battery => OutcomeUpdate::Missed(Missed::OnBattery),
            _ => {
                let prev_active = schedule.session.as_ref().filter(|session| self.is_session_active(session));
                let blocked_by_overlap = match prev_active {
                    Some(prev)
                        if schedule.policy.on_overlap == OnOverlap::CancelPrevious
                            && !self.is_human_taken_over(prev) =>
                    {
                        let reason = "Stopped for next scheduled run.";
                        let _ = self.shared.store().finish_schedule_run_by_session(
                            prev,
                            now,
                            RunOutcome::Missed,
                            reason,
                            "",
                        );
                        self.sessions.stop_automated(prev, reason);
                        false
                    }
                    Some(_) => true,
                    None => false,
                };
                if blocked_by_overlap {
                    self.record_instant_run(&id, now, RunOutcome::Missed, "Previous session still going");
                    OutcomeUpdate::Missed(Missed::StillGoing)
                } else {
                    let gate_result = schedule.gate.as_ref().map(|gate| {
                        preflight::evaluate_gate(
                            &self.shared,
                            Some(&schedule.id),
                            &schedule.projects,
                            schedule.branching.as_ref(),
                            gate,
                        )
                        .0
                    });
                    match gate_result {
                        Some(GateOutcome::Skip { .. }) => OutcomeUpdate::Missed(Missed::SkippedGate),
                        Some(GateOutcome::Fail { why }) => {
                            self.record_instant_run(&id, now, RunOutcome::Failed, &why);
                            OutcomeUpdate::Failed { why }
                        }
                        Some(GateOutcome::Run { commit_sha, .. }) => {
                            let (upd, why) = self.begin_session(&schedule, commit_sha.as_deref(), true);
                            if let Err(why) = why {
                                eprintln!("icebowd: scheduled work did not begin: {why:#}");
                            }
                            upd
                        }
                        None => {
                            let (upd, why) = self.begin_session(&schedule, None, true);
                            if let Err(why) = why {
                                eprintln!("icebowd: scheduled work did not begin: {why:#}");
                            }
                            upd
                        }
                    }
                }
            }
        };
        if let Err(why) = self.apply_outcome(&id, update) {
            eprintln!("icebowd: could not save schedule outcome for {id}: {why:#}");
        }
    }

    #[cfg(test)]
    pub(in crate::host) fn begin_due_with_power(&self, now: u64, on_battery: bool) -> Result<()> {
        let _ = self.enforce_time_limits(now);
        for scheduled in self.book.all()? {
            let Some((schedule, due_ms)) = self.taken_up(&scheduled, now)? else { continue };
            self.run_due_one(schedule, due_ms, now, on_battery);
        }
        Ok(())
    }

    /// Collects due schedules and runs each one's preflight & launch on its own worker task so a
    /// slow git fetch or shell check never stalls other schedules.
    fn spawn_due(self: &Arc<Self>, now: u64) -> Result<()> {
        let _ = self.enforce_time_limits(now);
        let mut due_list = Vec::new();
        for scheduled in self.book.all()? {
            if let Some(pair) = self.taken_up(&scheduled, now)? {
                due_list.push(pair);
            }
        }
        if due_list.is_empty() {
            return Ok(());
        }
        let on_battery = due_list.iter().any(|(s, _)| s.policy.on_ac_power) && hardware::on_battery();
        for (schedule, due_ms) in due_list {
            let id = schedule.id.clone();
            let inserted = self.in_flight.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone());
            if !inserted {
                let _ = self.apply_outcome(&id, OutcomeUpdate::Missed(Missed::StillGoing));
                continue;
            }
            let schedules = Arc::clone(self);
            let in_flight = Arc::clone(&self.in_flight);
            tokio::task::spawn_blocking(move || {
                let _guard = InFlightGuard { in_flight, id };
                schedules.run_due_one(schedule, due_ms, now, on_battery);
            });
        }
        Ok(())
    }

    pub(in crate::host) fn watch(self: &Arc<Self>) {
        let schedules = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(schedules) = schedules.upgrade() else { return };
                let looked = tokio::task::spawn_blocking(move || schedules.spawn_due(now_ms())).await;
                if let Ok(Err(why)) = looked {
                    eprintln!("icebowd: could not look for scheduled work: {why:#}");
                }
                tokio::time::sleep(LOOK_EVERY).await;
            }
        });

        let observer = Arc::downgrade(self);
        let mut changes = self.shared.listen();
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(Change::Shell(Event::Session { session, .. })) => {
                        let Some(schedules) = observer.upgrade() else { return };
                        match session.state {
                            SessionState::Done => {
                                if schedules.on_session_done(&session.id, &session.says) {
                                    let _ = schedules.sessions.archive(&session.id, true);
                                }
                            }
                            SessionState::Stopped if !session.retrying() && session.paused.is_none() => {
                                schedules.on_session_stopped(&session.id, &session.says);
                            }
                            _ => {}
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_summary_collapses_multiline_whitespace_and_truncates() {
        let multi = "  Opened a fix in [PR #813]\n\nWindows   is still red.  ";
        assert_eq!(clip_summary(multi), "Opened a fix in [PR #813] Windows is still red.");

        let long = "a".repeat(MAX_RUN_SUMMARY_CHARS + 20);
        let clipped = clip_summary(&long);
        assert!(clipped.ends_with('\u{2026}'));
        assert_eq!(clipped.chars().count(), MAX_RUN_SUMMARY_CHARS + 1);
    }
}
