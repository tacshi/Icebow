//! Work the host begins by itself at the times the person chose.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeDelta, TimeZone};
use icebow_proto::{
    Branching, Chosen, Event, Gate, GateCheck, HourRange, Memory, Missed, OnMiss, OnOverlap, ProjectId, RunOutcome,
    RunRecord, Saying, Schedule, SchedulePolicy, SessionId, SessionState, When,
};

use super::preflight::{self, GateOutcome, MAX_GATE_COMMAND};
use crate::{
    host::{
        sessions::Sessions,
        shared::{Change, Settings, Shared},
    },
    machine::{hardware, time::now_ms},
    store::NewScheduleRun,
};

const SCHEDULE: &str = "schedule/";
/// How often the host looks whether something is due. A timer until then would stand still while
/// the computer sleeps.
const LOOK_EVERY: Duration = Duration::from_secs(20);
/// The most the person can have.
const MOST: usize = 100;
/// How long what one says may be, in characters.
const LONGEST: usize = 20_000;
/// How long a schedule's optional short title may be, in characters.
const LONGEST_TITLE: usize = 120;
/// Maximum late-skip or runtime timeout window (24 hours), in minutes.
const MAX_POLICY_MINS: u16 = 1440;
/// Consecutive failures before a schedule is automatically paused.
const FAIL_STREAK_LIMIT: u8 = 3;
/// Compact recent-outcomes dots carried on each schedule in `HostSettings`.
const RECENT_DOTS: usize = 5;
/// Retry backoff when a one-shot (`When::Once`) schedule is temporarily skipped by battery,
/// overlap, or a pre-flight gate so a transient condition does not permanently consume it.
const ONCE_RETRY_MS: u64 = 5 * 60_000;
const DEFAULT_HISTORY_LIMIT: usize = 20;
const MAX_HISTORY_LIMIT: usize = 100;
/// Maximum characters stored for a reported or injected schedule run summary.
const MAX_RUN_SUMMARY_CHARS: usize = 500;

fn clip_summary(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.char_indices().nth(MAX_RUN_SUMMARY_CHARS) {
        Some((cut, _)) => format!("{}\u{2026}", trimmed[..cut].trim_end()),
        None => trimmed.to_owned(),
    }
}

fn matches_hour(hour: Option<u8>, every_hours: Option<u8>, between: Option<HourRange>, candidate: u8) -> bool {
    if let Some(fixed) = hour {
        return candidate == fixed;
    }
    if !between.is_none_or(|range| range.contains(candidate)) {
        return false;
    }
    let anchor = between.map_or(0, |range| range.start);
    let step = every_hours.unwrap_or(1);
    ((candidate + 24 - anchor) % 24).is_multiple_of(step)
}

/// Whether a clock ever shows `when`.
fn are_real(when: &When) -> bool {
    match when {
        When::Clock { days, hour, minute, every_hours, between } => {
            days.iter().all(|day| *day < 7)
                && hour.is_none_or(|h| h < 24)
                && *minute < 60
                && every_hours.is_none_or(|step| hour.is_none() && (1..=12).contains(&step))
                && between.is_none_or(|range| hour.is_none() && range.is_valid())
        }
        When::Once { year, month, day, hour, minute } => {
            NaiveDate::from_ymd_opt(*year, u32::from(*month), u32::from(*day)).is_some() && *hour < 24 && *minute < 60
        }
        When::Unknown => false,
    }
}

fn normalize_when(when: &When) -> Result<When> {
    if !are_real(when) {
        bail!("There is no such time.");
    }
    match when {
        When::Clock { days, hour, minute, every_hours, between } => {
            let mut days = days.clone();
            days.sort_unstable();
            days.dedup();
            Ok(When::Clock {
                days,
                hour: *hour,
                minute: *minute,
                every_hours: every_hours.filter(|&step| step > 1),
                between: between.filter(|range| !range.is_all_day()),
            })
        }
        When::Once { year, month, day, hour, minute } => {
            Ok(When::Once { year: *year, month: *month, day: *day, hour: *hour, minute: *minute })
        }
        When::Unknown => bail!("Update Icebow on this computer to use this schedule."),
    }
}

fn normalize_gate(gate: Option<&Gate>, projects: &[ProjectId]) -> Result<Option<Gate>> {
    match gate {
        None => Ok(None),
        Some(Gate::NewCommits) => {
            if projects.is_empty() {
                bail!("Choose a project to watch for new commits.");
            }
            Ok(Some(Gate::NewCommits))
        }
        Some(Gate::Command { run }) => {
            let trimmed = run.trim();
            if trimmed.is_empty() {
                bail!("Say what command to run for the check.");
            }
            if trimmed.chars().count() > MAX_GATE_COMMAND {
                bail!("That check command is too long: {MAX_GATE_COMMAND} characters at most.");
            }
            Ok(Some(Gate::Command { run: trimmed.to_owned() }))
        }
        Some(Gate::Unknown) => bail!("Update Icebow on this computer to use this schedule check."),
    }
}

fn validate_policy(policy: &SchedulePolicy) -> Result<()> {
    match policy.on_miss {
        OnMiss::RunOnce => {}
        OnMiss::SkipIfLate { mins } if (1..=MAX_POLICY_MINS).contains(&mins) => {}
        OnMiss::SkipIfLate { .. } => {
            bail!("Late skip window must be between 1 and {MAX_POLICY_MINS} minutes.")
        }
        OnMiss::Unknown => bail!("Update Icebow on this computer to use this schedule policy."),
    }
    if matches!(policy.on_overlap, OnOverlap::Unknown) {
        bail!("Update Icebow on this computer to use this overlap policy.");
    }
    if let Some(mins) = policy.max_mins
        && !(1..=MAX_POLICY_MINS).contains(&mins)
    {
        bail!("Time limit must be between 1 and {MAX_POLICY_MINS} minutes.");
    }
    if matches!(policy.memory, Memory::Unknown) {
        bail!("Update Icebow on this computer to use this schedule memory mode.");
    }
    Ok(())
}

fn normalize_chosen(agent: Option<&str>, chosen: &[Chosen]) -> Result<Vec<Chosen>> {
    if chosen.is_empty() {
        return Ok(Vec::new());
    }
    if agent.is_none() {
        bail!("Choose a specific agent to set model or effort options.");
    }
    let mut kept: Vec<Chosen> = Vec::with_capacity(chosen.len());
    for item in chosen {
        let id = item.id.trim();
        let value = item.value.trim();
        if id.is_empty() || value.is_empty() {
            bail!("Agent options need both an option id and a value.");
        }
        kept.retain(|existing| existing.id != id);
        kept.push(Chosen { id: id.to_owned(), value: value.to_owned() });
    }
    Ok(kept)
}

fn is_on(days: &[u8], day: &impl Datelike) -> bool {
    days.is_empty() || days.iter().any(|on| u32::from(*on) == day.weekday().num_days_from_monday())
}

fn resolve_local<Z: TimeZone>(zone: &Z, day: NaiveDate, hour: u8, minute: u8) -> Option<DateTime<Z>> {
    let time = NaiveTime::from_hms_opt(u32::from(hour), u32::from(minute), 0)?;
    let naive = day.and_time(time);
    zone.from_local_datetime(&naive)
        .earliest()
        .or_else(|| zone.from_local_datetime(&(naive + TimeDelta::hours(1))).earliest())
}

/// The next time the clock shows `when` after `after`. One that the clocks skip as they go forward
/// comes an hour later, and one they show twice comes the first time alone.
fn next<Z: TimeZone>(when: &When, after: &DateTime<Z>) -> Option<DateTime<Z>> {
    if !are_real(when) {
        return None;
    }
    let zone = after.timezone();
    match when {
        When::Clock { days, hour, minute, every_hours, between } => {
            for day_offset in 0..=8 {
                let day = after.date_naive().checked_add_days(Days::new(day_offset))?;
                if !is_on(days, &day) {
                    continue;
                }
                for candidate_hour in 0..24u8 {
                    if !matches_hour(*hour, *every_hours, *between, candidate_hour) {
                        continue;
                    }
                    let at = resolve_local(&zone, day, candidate_hour, *minute)?;
                    if at > *after {
                        return Some(at);
                    }
                }
            }
            None
        }
        When::Once { year, month, day, hour, minute } => {
            let date = NaiveDate::from_ymd_opt(*year, u32::from(*month), u32::from(*day))?;
            let at = resolve_local(&zone, date, *hour, *minute)?;
            (at > *after).then_some(at)
        }
        When::Unknown => None,
    }
}

fn next_ms(when: &When, after_ms: u64) -> Option<u64> {
    let after = Local.timestamp_millis_opt(i64::try_from(after_ms).ok()?).single()?;
    u64::try_from(next(when, &after)?.timestamp_millis()).ok()
}

fn once_target_ms(when: &When) -> Option<u64> {
    let When::Once { year, month, day, hour, minute } = when else { return None };
    let date = NaiveDate::from_ymd_opt(*year, u32::from(*month), u32::from(*day))?;
    let at = resolve_local(&Local, date, *hour, *minute)?;
    u64::try_from(at.timestamp_millis()).ok()
}

pub(in crate::host) struct Schedules {
    shared: Arc<Shared>,
    sessions: Arc<Sessions>,
    /// Held from reading a schedule until it is kept as changed.
    changing: Mutex<()>,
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
    pub(in crate::host) fn new(shared: Arc<Shared>, sessions: Arc<Sessions>) -> Self {
        let this = Self { shared, sessions, changing: Mutex::default(), in_flight: Arc::default() };
        this.reconcile_open_runs();
        this
    }

    fn changing(&self) -> MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The work the person scheduled, the next first.
    pub(in crate::host) fn all(&self) -> Result<Vec<Schedule>> {
        let kept = Settings::read(&self.shared, |s| s.under(SCHEDULE))?;
        let mut schedules: Vec<Schedule> =
            kept.iter().filter_map(|(_, kept)| serde_json::from_str(kept).ok()).collect();
        schedules.sort_by_key(|one| (one.next_ms.unwrap_or(u64::MAX), one.id.clone()));
        Ok(schedules)
    }

    fn one(&self, id: &str) -> Result<Schedule> {
        let kept = Settings::read(&self.shared, |s| s.get(&format!("{SCHEDULE}{id}")))?;
        serde_json::from_str(&kept.context("That schedule is not there anymore.")?).context("it could not be read")
    }

    fn keep(&self, schedule: &Schedule) -> Result<()> {
        let kept = serde_json::to_string(schedule)?;
        Settings::write(&self.shared, |s| s.set(&format!("{SCHEDULE}{}", schedule.id), &kept))?;
        self.shared.tell(Change::Settings);
        Ok(())
    }

    fn recent_outcomes(&self, id: &str) -> Vec<RunOutcome> {
        self.shared.store().recent_schedule_outcomes(id, RECENT_DOTS).unwrap_or_default()
    }

    /// Returns whether the user has replied in or interacted with `session`, protecting their work
    /// from automated overlap cancellation, timeout kills, and quiet archiving.
    fn is_human_taken_over(&self, session: &SessionId) -> bool {
        let store = self.shared.store();
        store.is_schedule_run_taken_over(session).unwrap_or(false) || store.has_human_said(session).unwrap_or(false)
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
            let Some(ref session) = row.session_id else {
                let _ = self.shared.store().finish_schedule_run_by_id(
                    row.id,
                    now,
                    RunOutcome::Missed,
                    "Host restarted before session began.",
                    "",
                );
                let _ = self.apply_outcome(&row.schedule_id, OutcomeUpdate::RefreshRecent);
                continue;
            };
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
                    let _ = self.shared.store().finish_schedule_run_by_id(
                        row.id,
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
                    let _ = self.shared.store().finish_schedule_run_by_id(
                        row.id,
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

    /// Keeps `asked` as the person wrote it: a new one, or in place of the one of its id.
    pub(in crate::host) fn save(&self, asked: Schedule) -> Result<()> {
        let title = asked.title.trim().to_owned();
        if title.chars().count() > LONGEST_TITLE {
            bail!("That name is too long: a schedule name is {LONGEST_TITLE} characters at most.")
        }
        let text = asked.text.trim().to_owned();
        if text.is_empty() {
            bail!("Say what the agent should do.")
        }
        if text.chars().count() > LONGEST {
            bail!("That is too long: what a schedule says is {LONGEST} characters at most.")
        }
        let when = normalize_when(&asked.when)?;
        let gate = normalize_gate(asked.gate.as_ref(), &asked.projects)?;
        validate_policy(&asked.policy)?;
        let agent = asked.agent.map(|it| it.trim().to_owned()).filter(|it| !it.is_empty());
        let chosen = normalize_chosen(agent.as_deref(), &asked.chosen)?;
        let next_ms = if asked.paused {
            None
        } else {
            let computed = next_ms(&when, now_ms());
            if computed.is_none() && matches!(when, When::Once { .. }) {
                bail!("That date and time has already passed. Pick a future time.");
            }
            computed
        };
        let _changing = self.changing();
        let before = if asked.id.is_empty() {
            if self.all()?.len() >= MOST {
                bail!("There are {MOST} schedules already. Remove one first.")
            }
            let mut id = [0u8; 8];
            getrandom::fill(&mut id).map_err(|why| anyhow::anyhow!("the host could not make a name: {why}"))?;
            Schedule { id: id.iter().map(|byte| format!("{byte:02x}")).collect(), ..Schedule::default() }
        } else {
            self.one(&asked.id)?
        };
        let fail_streak = if asked.paused { before.fail_streak } else { 0 };
        let missed =
            if asked.paused { None } else { before.missed.filter(|m| !matches!(m, Missed::PausedAfterFailures)) };
        let recent = self.recent_outcomes(&before.id);
        self.keep(&Schedule {
            id: before.id,
            title,
            text,
            agent,
            chosen,
            when,
            gate,
            next_ms,
            begun_ms: before.begun_ms,
            session: before.session,
            missed,
            recent,
            fail_streak,
            ..asked
        })
    }

    pub(in crate::host) fn remove(&self, id: &str) -> Result<()> {
        let _changing = self.changing();
        Settings::write(&self.shared, |s| s.unset(&format!("{SCHEDULE}{id}")))?;
        let _ = self.shared.store().delete_schedule_runs(id);
        self.shared.tell(Change::Settings);
        Ok(())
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
        let limit = limit.map_or(DEFAULT_HISTORY_LIMIT, usize::from).clamp(1, MAX_HISTORY_LIMIT);
        let rows = self.shared.store().schedule_runs(id, limit)?;
        Ok(rows
            .into_iter()
            .map(|row| RunRecord {
                id: row.id,
                session: row.session_id,
                begun_ms: row.begun_ms,
                ended_ms: row.ended_ms,
                outcome: row.outcome,
                detail: row.detail,
                summary: row.summary,
            })
            .collect())
    }

    /// Begins its session now, whenever it is next due (bypasses pre-flight gates and late policy).
    pub(in crate::host) fn begin(&self, id: &str) -> Result<()> {
        let schedule = self.one(id)?;
        let (update, why) = self.begin_session(&schedule, None, false);
        self.apply_outcome(id, update)?;
        why
    }

    /// Applies a lifecycle update to schedule `id`, maintaining `fail_streak`, 3-failure auto-pause,
    /// and the compact `recent` outcomes strip.
    fn apply_outcome(&self, id: &str, update: OutcomeUpdate) -> Result<()> {
        let _changing = self.changing();
        let Ok(mut schedule) = self.one(id) else { return Ok(()) };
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
        schedule.recent = self.recent_outcomes(id);
        self.keep(&schedule)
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
        let schedule = self.one(&row.schedule_id).ok();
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
        for schedule in self.all()? {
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
    ) -> (OutcomeUpdate, Result<()>) {
        let started_ms = now_ms();
        let said = Saying {
            text: self.build_prompt(schedule, started_ms),
            projects: schedule.projects.clone(),
            agent: schedule.agent.clone(),
            chosen: schedule.chosen.clone(),
            // Explicitly pass `Branching::Here` for share mode so `Sessions::branching` does not
            // default `None` to creating a new worktree.
            branching: Some(schedule.branching.clone().unwrap_or(Branching::Here)),
            ..Saying::default()
        };
        let clean_title = if !schedule.title.trim().is_empty() { schedule.title.trim() } else { schedule.text.trim() };
        match self.sessions.send_scheduled(&said, clean_title) {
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
                (OutcomeUpdate::Started { session: sent.session, begun_ms: started_ms, consume_once }, Ok(()))
            }
            Err(why) => {
                let message = format!("{why:#}");
                self.record_instant_run(&schedule.id, started_ms, RunOutcome::Failed, &message);
                (OutcomeUpdate::Failed { why: message }, Err(why))
            }
        }
    }

    /// The schedule of `id` as it is now, together with the due timestamp that fired, once it is
    /// kept with its next time: a host that stops just then does not begin it again.
    fn taken_up(&self, id: &str, now: u64) -> Result<Option<(Schedule, u64)>> {
        if self.in_flight.lock().unwrap_or_else(|p| p.into_inner()).contains(id) {
            return Ok(None);
        }
        let _changing = self.changing();
        let Ok(mut schedule) = self.one(id) else { return Ok(None) };
        let Some(scheduled_next) = schedule.next_ms.filter(|next| *next <= now) else {
            return Ok(None);
        };
        if schedule.paused {
            return Ok(None);
        }
        let due_ms = if matches!(schedule.when, When::Once { .. }) {
            // Keep `Once` armed with a retry backoff while evaluating gates/power/overlap so a
            // transient skip does not permanently consume it; `apply_outcome` pauses it once it
            // actually starts or passes `SkipIfLate`.
            schedule.next_ms = Some(now.saturating_add(ONCE_RETRY_MS));
            once_target_ms(&schedule.when).unwrap_or(scheduled_next)
        } else {
            schedule.next_ms = next_ms(&schedule.when, now);
            scheduled_next
        };
        self.keep(&schedule)?;
        Ok(Some((schedule, due_ms)))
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
        for Schedule { id, .. } in self.all()? {
            let Some((schedule, due_ms)) = self.taken_up(&id, now)? else { continue };
            self.run_due_one(schedule, due_ms, now, on_battery);
        }
        Ok(())
    }

    /// Collects due schedules and runs each one's preflight & launch on its own worker task so a
    /// slow git fetch or shell check never stalls other schedules.
    fn spawn_due(self: &Arc<Self>, now: u64) -> Result<()> {
        let _ = self.enforce_time_limits(now);
        let mut due_list = Vec::new();
        for Schedule { id, .. } in self.all()? {
            if let Some(pair) = self.taken_up(&id, now)? {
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
    use chrono::Utc;

    use super::*;

    fn clock(days: Vec<u8>, hour: Option<u8>, minute: u8, every_hours: Option<u8>, between: Option<HourRange>) -> When {
        When::Clock { days, hour, minute, every_hours, between }
    }

    fn after(when: &When, from: &str) -> String {
        let from = DateTime::parse_from_rfc3339(from).unwrap().with_timezone(&Utc);
        next(when, &from).unwrap().format("%a %F %R").to_string()
    }

    #[test]
    fn the_next_time_is_the_first_the_clock_shows_after_now() {
        let daily = clock(vec![], Some(9), 30, None, None);
        assert_eq!(after(&daily, "2026-12-28T09:29:59Z"), "Mon 2026-12-28 09:30");
        assert_eq!(after(&daily, "2026-12-28T09:30:00Z"), "Tue 2026-12-29 09:30");
        let weekdays = clock(vec![0, 1, 2, 3, 4], Some(9), 30, None, None);
        assert_eq!(after(&weekdays, "2027-01-01T10:00:00Z"), "Mon 2027-01-04 09:30");
        let sundays = clock(vec![6], Some(9), 30, None, None);
        assert_eq!(after(&sundays, "2026-12-27T09:30:00Z"), "Sun 2027-01-03 09:30");
        let hourly = clock(vec![], None, 15, None, None);
        assert_eq!(after(&hourly, "2026-12-28T09:15:20Z"), "Mon 2026-12-28 10:15");
        let within = DateTime::parse_from_rfc3339("2026-12-28T09:14:59.700Z").unwrap();
        assert_eq!(next(&hourly, &within).unwrap().to_rfc3339(), "2026-12-28T09:15:00+00:00");
        assert_eq!(after(&hourly, "2026-12-28T23:50:00Z"), "Tue 2026-12-29 00:15");
        let hourly_on_sundays = clock(vec![6], None, 15, None, None);
        assert_eq!(after(&hourly_on_sundays, "2026-12-28T09:00:00Z"), "Sun 2027-01-03 00:15");
        assert_eq!(after(&hourly_on_sundays, "2027-01-03T23:20:00Z"), "Sun 2027-01-10 00:15");
        assert_eq!(next(&clock(vec![], Some(24), 0, None, None), &Utc::now()), None);
    }

    #[test]
    fn active_hours_multi_hour_steps_and_once_pick_the_right_slots() {
        let work_hours = Some(HourRange { start: 9, end: 18 });
        let hourly_work = clock(vec![0, 1, 2, 3, 4], None, 15, None, work_hours);
        assert_eq!(after(&hourly_work, "2026-12-28T08:30:00Z"), "Mon 2026-12-28 09:15");
        assert_eq!(after(&hourly_work, "2026-12-28T17:15:00Z"), "Tue 2026-12-29 09:15");
        assert_eq!(after(&hourly_work, "2027-01-01T17:30:00Z"), "Mon 2027-01-04 09:15");

        let every_3h_work = clock(vec![], None, 0, Some(3), work_hours);
        assert_eq!(after(&every_3h_work, "2026-12-28T08:00:00Z"), "Mon 2026-12-28 09:00");
        assert_eq!(after(&every_3h_work, "2026-12-28T09:00:00Z"), "Mon 2026-12-28 12:00");
        assert_eq!(after(&every_3h_work, "2026-12-28T12:00:00Z"), "Mon 2026-12-28 15:00");
        assert_eq!(after(&every_3h_work, "2026-12-28T15:00:00Z"), "Tue 2026-12-29 09:00");

        let every_4h = clock(vec![], None, 30, Some(4), None);
        assert_eq!(after(&every_4h, "2026-12-28T01:00:00Z"), "Mon 2026-12-28 04:30");
        assert_eq!(after(&every_4h, "2026-12-28T20:30:00Z"), "Tue 2026-12-29 00:30");

        let night = clock(vec![], None, 0, Some(2), Some(HourRange { start: 22, end: 6 }));
        assert_eq!(after(&night, "2026-12-28T21:30:00Z"), "Mon 2026-12-28 22:00");
        assert_eq!(after(&night, "2026-12-28T22:00:00Z"), "Tue 2026-12-29 00:00");
        assert_eq!(after(&night, "2026-12-29T04:00:00Z"), "Tue 2026-12-29 22:00");

        let once = When::Once { year: 2026, month: 12, day: 30, hour: 2, minute: 15 };
        assert_eq!(after(&once, "2026-12-29T23:00:00Z"), "Wed 2026-12-30 02:15");
        let past = DateTime::parse_from_rfc3339("2026-12-30T02:15:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(next(&once, &past), None);
        assert_eq!(
            next(&When::Once { year: 2026, month: 2, day: 30, hour: 9, minute: 0 }, &Utc::now()),
            None,
            "invalid calendar date is rejected"
        );

        assert_eq!(next(&clock(vec![], Some(9), 0, Some(2), None), &Utc::now()), None);
        assert_eq!(next(&clock(vec![], Some(9), 0, None, work_hours), &Utc::now()), None);
        assert_eq!(next(&clock(vec![], None, 0, Some(0), None), &Utc::now()), None);
        assert_eq!(next(&clock(vec![], None, 0, Some(13), None), &Utc::now()), None);
        assert_eq!(next(&When::Unknown, &Utc::now()), None);
    }

    #[test]
    fn normalization_and_validation_enforce_schedule_invariants() {
        let normalized =
            normalize_when(&clock(vec![4, 1, 4], None, 15, Some(1), Some(HourRange { start: 0, end: 24 }))).unwrap();
        assert_eq!(normalized, clock(vec![1, 4], None, 15, None, None));

        assert!(normalize_chosen(None, &[Chosen { id: "model".into(), value: "opus".into() }]).is_err());
        let deduped = normalize_chosen(
            Some("claude"),
            &[
                Chosen { id: "model".into(), value: "sonnet".into() },
                Chosen { id: " model ".into(), value: " opus ".into() },
            ],
        )
        .unwrap();
        assert_eq!(deduped, vec![Chosen { id: "model".into(), value: "opus".into() }]);

        assert!(normalize_gate(Some(&Gate::NewCommits), &[]).is_err());
        assert!(normalize_gate(Some(&Gate::NewCommits), &[ProjectId("p1".into())]).is_ok());
        assert!(normalize_gate(Some(&Gate::Command { run: "  ".into() }), &[]).is_err());
        assert!(normalize_gate(Some(&Gate::Command { run: "true".into() }), &[]).is_ok());
        assert!(normalize_gate(Some(&Gate::Unknown), &[]).is_err());

        assert!(
            validate_policy(&SchedulePolicy { on_miss: OnMiss::SkipIfLate { mins: 0 }, ..Default::default() }).is_err()
        );
        assert!(
            validate_policy(&SchedulePolicy { on_miss: OnMiss::SkipIfLate { mins: 1441 }, ..Default::default() })
                .is_err()
        );
        assert!(
            validate_policy(&SchedulePolicy {
                on_ac_power: true,
                on_miss: OnMiss::SkipIfLate { mins: 30 },
                ..Default::default()
            })
            .is_ok()
        );
        assert!(validate_policy(&SchedulePolicy { on_miss: OnMiss::Unknown, ..Default::default() }).is_err());
        assert!(validate_policy(&SchedulePolicy { on_overlap: OnOverlap::Unknown, ..Default::default() }).is_err());
        assert!(validate_policy(&SchedulePolicy { max_mins: Some(0), ..Default::default() }).is_err());
        assert!(validate_policy(&SchedulePolicy { max_mins: Some(60), ..Default::default() }).is_ok());
        assert!(validate_policy(&SchedulePolicy { memory: Memory::Unknown, ..Default::default() }).is_err());
        assert!(
            validate_policy(&SchedulePolicy {
                quiet_when_clear: true,
                memory: Memory::LastSummary,
                ..Default::default()
            })
            .is_ok()
        );
    }
}
