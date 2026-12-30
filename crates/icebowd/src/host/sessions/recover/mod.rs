//! Turns that stop by themselves: the agent goes or fails partway, makes no progress for a long
//! while, or the host stops while it runs. Icebow retries such a turn where it stopped, a few times
//! and a while apart, and once retrying did not help either hands over automatically when
//! `auto_failover` is enabled or leaves the session to the person, with a notice. A failure that
//! retrying cannot mend (a missing binary, a protocol error, an over-limit prompt) is not retried,
//! and neither is a turn the person stopped. Whatever the person says or does to the session ends
//! the retrying: their word goes on instead.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use icebow_proto::{
    Changes, Item, Recovery, SessionId, SessionState, SessionSummary, StallWarning, StepKind, StepStatus,
    THIS_COMPUTER, notice,
};

use super::Sessions;
use crate::{
    agent::{Ask, Did},
    files,
    host::asking::Ended,
    store::{Interrupted, Kept, Left, LeftOver},
};

/// Retries Icebow makes of a turn before it leaves the session to the person.
pub(super) const LIMIT: u32 = 2;
/// How long each retry waits, by the retries made before it: long enough for a passing outage or
/// a busy provider to pass.
const BACKOFF: [Duration; LIMIT as usize] = [Duration::from_secs(10), Duration::from_secs(60)];
/// How long a host paced at zero, as the headless tests start it, waits before each retry.
const BACKOFF_UNPACED: Duration = Duration::from_millis(200);
/// How long a turn may go without a word from its agent before the host-wide monitor treats a
/// wedged runner as stuck.
const STALL_AFTER: Duration = Duration::from_secs(15 * 60);
/// How long an idle turn goes quiet before asking.
pub(super) const IDLE_WARN_AFTER: Duration = Duration::from_secs(5 * 60);
/// How long Icebow waits for an agent reply after "Ask agent" before showing the warning card again.
pub(super) const CHECK_IN_WAIT: Duration = Duration::from_secs(2 * 60);
/// How long "Keep waiting" snoozes the quiet-turn warning before re-checking.
pub(super) const KEEP_WAITING_SNOOZE: Duration = Duration::from_secs(15 * 60);
/// How long a silent foreground tool call (e.g. an upload, build, or test) goes quiet before asking.
pub(super) const TOOL_WARN_AFTER: Duration = Duration::from_secs(5 * 60);
/// How long a silent subagent step goes quiet before asking.
pub(super) const SUBAGENT_WARN_AFTER: Duration = Duration::from_secs(15 * 60);
/// How long an unacknowledged mid-turn user steer goes without progress before asking.
pub(super) const STEER_WARN_AFTER: Duration = Duration::from_secs(45);
/// How often a running turn is looked at for being stuck.
pub(super) const STALL_CHECK: Duration = Duration::from_secs(15);
/// How often the host-wide monitor sweeps all running sessions for orphans or wedged pre-turn hooks.
pub(super) const MONITOR_SWEEP: Duration = Duration::from_secs(30);
/// Grace period before an orphaned `Running` session (no live runner) is recovered by the sweep.
pub(super) const ORPHAN_GRACE: Duration = Duration::from_secs(60);
/// How long a `Live` runner may go without ticking `attend()` (e.g. wedged in worktree prep or a
/// pre-turn hook) before the host-wide monitor recovers it.
pub(super) const WEDGED_LIVE_AFTER: Duration = Duration::from_secs(15 * 60);
/// How recently a turn the host's stopping interrupted must have moved for it to be picked up
/// again by itself: one older than this waits for the person, who may have moved on.
const RESUME_WITHIN: Duration = Duration::from_secs(6 * 60 * 60);
/// The longest reason kept for the person and the agent.
const WHY_CHARS: usize = 240;
/// The longest step label kept inside a stall warning or recovery reason.
const STEP_CHARS: usize = 96;

/// What a turn interrupted by the host's stopping says.
pub(super) const INTERRUPTED: &str = "Interrupted: the host stopped while this was running.";

impl Sessions {
    pub(in crate::host) const fn interrupted_says() -> &'static str {
        INTERRUPTED
    }
}

fn brief(why: &str) -> String {
    let why = why.trim();
    match why.char_indices().nth(WHY_CHARS) {
        Some((cut, _)) => format!("{}\u{2026}", why[..cut].trim_end()),
        None => why.to_owned(),
    }
}

fn brief_step(label: &str) -> String {
    let label = label.trim();
    match label.char_indices().nth(STEP_CHARS) {
        Some((cut, _)) => format!("{}\u{2026}", label[..cut].trim_end()),
        None => label.to_owned(),
    }
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

fn format_stall_why(after: Duration, step: Option<&str>) -> String {
    let mins = (after.as_secs() / 60).max(1);
    let unit = if mins == 1 { "minute" } else { "minutes" };
    match step.map(brief_step).filter(|s| !s.is_empty()) {
        Some(step) => format!("It made no progress for {mins} {unit} while running \u{201c}{step}\u{201d}."),
        None => format!("It made no progress for {mins} {unit}."),
    }
}

/// Non-destructive check-in prompt sent when the person clicks "Ask agent" on a quiet-turn card.
fn manual_check_in_prompt(step: Option<&str>) -> String {
    match step.map(brief_step).filter(|s| !s.is_empty()) {
        Some(step) => format!(
            "This is Icebow: the person is checking in on \u{201c}{step}\u{201d}, which has been \
             quiet for a while. Are you still waiting on it or stuck? Reply briefly with a status \
             update or continue."
        ),
        None => "This is Icebow: the person is checking in because this turn has been quiet for a \
                 while. Are you still working or stuck? Reply briefly with a status update or \
                 continue."
            .to_owned(),
    }
}

/// Pending quiet-turn user actions queued on `Live` for `attend()`'s `Watch` loop to consume.
#[derive(Debug, Default)]
pub(super) struct QuietControl {
    /// Set by `keep_waiting`; suppresses quiet warnings until this instant.
    pub(super) snooze_until: Option<Instant>,
    /// Set by `nudge_quiet` immediately before sending `Ask::Steer` so `attend()` records a
    /// quiet check-in rather than an unacknowledged user steer.
    pub(super) pending_check_in: Option<Instant>,
    /// Set by `send_inner` immediately before sending `Ask::Steer` so `checks.tick()` never
    /// re-emits a dismissed stall warning before `attend()` consumes the steer.
    pub(super) pending_steer: Option<(Instant, u64)>,
}

/// What the agent of a retried turn is told.
fn retry_prompt(why: &str, unanswered_steers: Option<&str>) -> String {
    let why = why.trim_end_matches('.');
    match unanswered_steers {
        Some(steers) => format!(
            "This is Icebow: your previous turn stopped before it finished ({why}). While it was \
             running, the person sent the following message(s) that may not have been answered yet \
             (oldest first):\n\n{steers}\n\n\
             Address these message(s) first if you have not already, then continue from where you \
             stopped and carry out the person's request. If a command hung, run it differently \
             rather than the same way again."
        ),
        None => format!(
            "This is Icebow: your previous turn stopped before it finished ({why}). Continue from \
             where you stopped and carry out the person's last request. If a command hung, run it \
             differently rather than the same way again."
        ),
    }
}

fn resume_prompt(stopped_by_user: bool, unanswered_steers: Option<&str>) -> String {
    match (stopped_by_user, unanswered_steers) {
        (true, Some(steers)) => format!(
            "This is Icebow: your previous turn was stopped before finishing, and the person sent \
             the following message(s) while it was running that may not have been answered yet \
             (oldest first):\n\n{steers}\n\n\
             Address these message(s) directly first if you have not already. Do not automatically \
             restart the stopped work unless they ask you to."
        ),
        (false, Some(steers)) => format!(
            "This is Icebow: your previous turn was interrupted before finishing, and the person \
             sent the following message(s) while it was running that may not have been answered yet \
             (oldest first):\n\n{steers}\n\n\
             Address these message(s) first if you have not already, then continue from where you \
             stopped and carry out the person's last request."
        ),
        (true, None) => "This is Icebow: your previous turn was stopped before finishing. Continue from where \
             you stopped and carry out the person's last request."
            .to_owned(),
        (false, None) => "This is Icebow: your previous turn was interrupted before finishing. Continue from \
             where you stopped and carry out the person's last request."
            .to_owned(),
    }
}

const MOST_STEER_ENTRY_CHARS: usize = 8_000;
const MOST_STEER_TOTAL_CHARS: usize = 24_000;

fn cut_steer(text: &str, limit: usize) -> String {
    let kept: String = text.chars().take(limit).collect();
    if kept.len() < text.len() { format!("{}\n[\u{2026} the rest is left out]", kept.trim_end()) } else { kept }
}

#[derive(Debug, Clone)]
struct RunningStep {
    label: String,
    kind: Option<StepKind>,
    last_heard: Instant,
    last_heard_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WatchState {
    Active,
    /// Ask the person whether to keep waiting, check in, restart, or stop (never auto-restarts).
    Warn(StallWarning),
}

/// What a running turn has been heard doing, to tell a quiet turn from an active one.
#[derive(Debug)]
pub(super) struct Watch {
    turn: Option<u64>,
    heard: Instant,
    heard_ms: u64,
    /// The agent's running tool calls by step id, with their latest label and last-heard time.
    running: HashMap<String, RunningStep>,
    /// Earliest unacknowledged mid-turn user steer, cleared once the agent makes real progress.
    steered: Option<(Instant, u64)>,
    /// When the person's check-in ("Ask agent") was sent.
    checked_in_at: Option<Instant>,
    /// Suppresses quiet warnings until this instant after the person chooses "Keep waiting".
    snoozed_until: Option<Instant>,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            turn: None,
            heard: Instant::now(),
            heard_ms: now_ms(),
            running: HashMap::new(),
            steered: None,
            checked_in_at: None,
            snoozed_until: None,
        }
    }
}

impl Watch {
    pub(super) fn is_active(&self) -> bool {
        self.turn.is_some()
    }

    pub(super) fn began(&mut self, turn: u64) {
        *self = Self { turn: Some(turn), ..Self::default() };
    }

    /// Records that the person sent a mid-turn steer. Preserves an active unacknowledged steer
    /// timestamp while still inside the `STEER_WARN_AFTER` grace window so rapid follow-ups do not
    /// keep postponing the warning; once that window has elapsed, a new message starts a fresh
    /// grace window so the dismissed warning card stays hidden until the agent fails to respond to
    /// the new message too.
    pub(super) fn steered(&mut self) {
        self.steered_at(Instant::now(), now_ms());
    }

    pub(super) fn steered_at(&mut self, now: Instant, ms: u64) {
        if self.turn.is_some() {
            self.snoozed_until = None;
            self.checked_in_at = None;
            let keep_earlier =
                self.steered.is_some_and(|(earlier, _)| now.saturating_duration_since(earlier) < STEER_WARN_AFTER);
            if !keep_earlier {
                self.steered = Some((now, ms));
            }
        }
    }

    /// Records that the person checked in with the agent ("Ask agent").
    pub(super) fn mark_check_in(&mut self, at: Instant) {
        self.checked_in_at = Some(at);
        self.snoozed_until = None;
        self.steered = None;
    }

    /// Snoozes quiet warnings until `until`.
    pub(super) fn snooze_until(&mut self, until: Instant) {
        self.snoozed_until = Some(until);
        self.checked_in_at = None;
        self.steered = None;
    }

    pub(super) fn has_foreground_tool(&self) -> bool {
        self.running.values().any(|step| step.kind != Some(StepKind::Subagent))
    }

    pub(super) fn has_pending_steer(&self) -> bool {
        self.steered.is_some()
    }

    pub(super) fn heard(&mut self, did: &Did) {
        let now = Instant::now();
        let ms = now_ms();
        match did {
            Did::Finished(_) | Did::Stopped | Did::Out { .. } | Did::Failed { .. } => {
                *self = Self::default();
                return;
            }
            // Session metadata / capability notices keep startup warm without clearing an active
            // user steer or quiet check-in waiting for a real response from the agent.
            Did::Steers(_)
            | Did::Offers(_)
            | Did::Commands(_)
            | Did::AgentSession(_)
            | Did::BeforeWaits(_)
            | Did::Named(_)
            | Did::Forks(_)
            | Did::Replayed(_)
            | Did::Next(_)
            | Did::Allowed(_)
            | Did::AllowPluginTool { .. }
            | Did::AllowedWhilePlanning
            | Did::ApprovedPreviewEval
            | Did::Used(_) => {
                self.heard = now;
                self.heard_ms = ms;
                return;
            }
            _ => {}
        }

        self.heard = now;
        self.heard_ms = ms;
        self.steered = None;
        self.checked_in_at = None;
        if self.snoozed_until.is_some_and(|until| now >= until) {
            self.snoozed_until = None;
        }
        for step in self.running.values_mut() {
            step.last_heard = now;
            step.last_heard_ms = ms;
        }
        if let Did::Step { text, detail: Some(detail), .. } = did
            && !detail.id.is_empty()
        {
            if detail.status == StepStatus::Running {
                self.running.insert(
                    detail.id.clone(),
                    RunningStep { label: text.clone(), kind: detail.kind, last_heard: now, last_heard_ms: ms },
                );
            } else {
                self.running.remove(&detail.id);
            }
        }
    }

    /// Counts the time from now, as when the turn waited on the person or a delegated tool rather
    /// than its agent.
    pub(super) fn touch(&mut self) {
        let now = Instant::now();
        let ms = now_ms();
        self.heard = now;
        self.heard_ms = ms;
        self.steered = None;
        self.checked_in_at = None;
        self.snoozed_until = None;
        for step in self.running.values_mut() {
            step.last_heard = now;
            step.last_heard_ms = ms;
        }
    }

    fn quietest_step(&self, subagent_only: bool) -> Option<&RunningStep> {
        self.running
            .values()
            .filter(|step| {
                if subagent_only {
                    step.kind == Some(StepKind::Subagent)
                } else {
                    step.kind != Some(StepKind::Subagent)
                }
            })
            .min_by_key(|step| step.last_heard)
    }

    /// Evaluates whether the running turn is active, or quiet enough to ask the person whether to
    /// keep waiting, check in, or restart.
    pub(super) fn evaluate(&self, now: Instant, can_nudge: bool) -> WatchState {
        if self.turn.is_none() || self.snoozed_until.is_some_and(|until| now < until) {
            return WatchState::Active;
        }
        let active_step = self
            .quietest_step(false)
            .or_else(|| self.quietest_step(true))
            .map(|step| brief_step(&step.label))
            .unwrap_or_default();

        if let Some(checked_at) = self.checked_in_at {
            if now.saturating_duration_since(checked_at) < CHECK_IN_WAIT {
                return WatchState::Active;
            }
            let since_ms = self
                .quietest_step(false)
                .or_else(|| self.quietest_step(true))
                .map_or(self.heard_ms, |step| step.last_heard_ms);
            return WatchState::Warn(StallWarning {
                since_ms,
                retry_at_ms: 0,
                step: active_step,
                steered: false,
                checked_in: true,
                can_nudge,
            });
        }

        if let Some((steered_at, steered_ms)) = self.steered {
            if now.saturating_duration_since(steered_at) < STEER_WARN_AFTER {
                return WatchState::Active;
            }
            return WatchState::Warn(StallWarning {
                since_ms: steered_ms,
                retry_at_ms: 0,
                step: active_step,
                steered: true,
                checked_in: false,
                can_nudge,
            });
        }

        if let Some(step) = self.quietest_step(false) {
            if now.saturating_duration_since(step.last_heard) >= TOOL_WARN_AFTER {
                return WatchState::Warn(StallWarning {
                    since_ms: step.last_heard_ms,
                    retry_at_ms: 0,
                    step: brief_step(&step.label),
                    steered: false,
                    checked_in: false,
                    can_nudge,
                });
            }
            return WatchState::Active;
        }

        if let Some(step) = self.quietest_step(true) {
            if now.saturating_duration_since(step.last_heard) >= SUBAGENT_WARN_AFTER {
                return WatchState::Warn(StallWarning {
                    since_ms: step.last_heard_ms,
                    retry_at_ms: 0,
                    step: brief_step(&step.label),
                    steered: false,
                    checked_in: false,
                    can_nudge,
                });
            }
            return WatchState::Active;
        }

        if now.saturating_duration_since(self.heard) >= IDLE_WARN_AFTER {
            return WatchState::Warn(StallWarning {
                since_ms: self.heard_ms,
                retry_at_ms: 0,
                step: String::new(),
                steered: false,
                checked_in: false,
                can_nudge,
            });
        }
        WatchState::Active
    }
}

impl Sessions {
    fn retry_delay(&self, attempts: u32) -> Duration {
        if self.pace.is_zero() {
            return BACKOFF_UNPACED;
        }
        BACKOFF[(attempts as usize).min(BACKOFF.len() - 1)]
    }

    /// How long a turn goes unheard before it is taken for stuck: never on a host paced at zero,
    /// whose stand-in and test agents may hold a turn as long as a test needs.
    pub(super) fn stall_after(&self) -> Option<Duration> {
        (!self.pace.is_zero()).then_some(STALL_AFTER)
    }

    /// Whether `agent` in `session` is legitimately waiting rather than stuck: it waits on the
    /// person, compacts context, runs one of Icebow's own tools, waits on background jobs (when no
    /// foreground tool call is currently hung), or has an active child or role sidecar session.
    /// When `has_pending_steer` is true, only waiting on the person or active compaction suppresses
    /// the unresponsive-steer warning; busy tools, background jobs, and child sessions must not
    /// silently clear the person's unanswered message timer.
    pub(super) fn turn_waits_or_works(
        &self,
        session: &SessionId,
        agent: u64,
        has_foreground_tool: bool,
        has_pending_steer: bool,
    ) -> bool {
        let (compacting, has_tool) = self
            .live()
            .get(session)
            .filter(|live| live.id == agent)
            .map(|live| (live.compaction.is_some(), live.busy.has_tool()))
            .unwrap_or((false, false));
        if compacting || (!has_pending_steer && has_tool) {
            return true;
        }
        let store = self.store();
        let Some(summary) = store.summary(session).ok().flatten() else { return false };
        if summary.state == SessionState::Waiting {
            return true;
        }
        if has_pending_steer {
            return false;
        }
        if !has_foreground_tool && notice::has_background_jobs(&summary) {
            return true;
        }
        self.has_active_child_session(&store, session)
    }

    fn has_active_child_session(&self, store: &crate::store::Store, session: &SessionId) -> bool {
        let local_children = store
            .children(session)
            .unwrap_or_default()
            .into_iter()
            .filter(|(host, _)| host.0 == THIS_COMPUTER)
            .map(|(_, child)| child);
        let role_children = store.role_children(session).unwrap_or_default();
        for child in local_children.chain(role_children) {
            if store.summary(&child).ok().flatten().is_some_and(|s| {
                !s.archived
                    && (matches!(s.state, SessionState::Running | SessionState::Waiting)
                        || s.recovering()
                        || notice::has_background_jobs(&s))
            }) {
                return true;
            }
        }
        false
    }

    /// What Icebow does about the session's turn that stopped by itself, saying `why`: retries it
    /// after a while when `retryable` and it has retried less than it does, and otherwise leaves it
    /// to the person, ending a recovery that went on. Queued follow-up messages stay held until the
    /// interrupted turn finishes or the person sends them.
    fn plan(&self, summary: &SessionSummary, why: &str, retryable: bool) -> Option<(Recovery, Duration)> {
        if summary.settled || summary.archived {
            return None;
        }
        let earlier = summary.recovery.as_ref();
        if !retryable && earlier.is_none() {
            return None;
        }
        let (turn, attempts) = earlier.map_or((summary.turns, 0), |earlier| (earlier.turn, earlier.attempts));
        let waits = retryable && attempts < LIMIT;
        let delay = self.retry_delay(attempts);
        let retry_ms = if waits { now_ms() + delay.as_millis() as u64 } else { 0 };
        Some((Recovery { turn, attempts, limit: LIMIT, why: brief(why), retry_ms, given_up: !waits }, delay))
    }

    /// Waits `delay`, then begins the retry the session waits for.
    fn retry_after(self: &Arc<Self>, session: &SessionId, turns: u64, recovery: &Recovery, delay: Duration) {
        if !recovery.waits() {
            return;
        }
        let (host, retried, retry_ms) = (Arc::downgrade(self), session.clone(), recovery.retry_ms);
        let spawned = tokio::runtime::Handle::try_current().map(|runtime| {
            runtime.spawn(async move {
                tokio::time::sleep(delay).await;
                if let Some(host) = host.upgrade()
                    && let Err(why) = host.retry(&retried, turns, retry_ms)
                {
                    crate::host_log!("{} was not retried: {why:#}", retried.0);
                }
            })
        });
        if spawned.is_err() {
            crate::host_log!("{} cannot be retried without a runtime", session.0);
        }
    }

    /// When `auto_failover` is enabled and retries on the current agent are spent, hands the
    /// session over to the next healthy agent in `failover_order` without looping back to agents
    /// already tried in this recovery chain.
    fn try_auto_failover(
        self: &Arc<Self>,
        session: &SessionId,
        why: &str,
        given_up_recovery: &Recovery,
    ) -> Result<Option<Ended>> {
        if !self.setup.auto_failover() {
            return Ok(None);
        }
        let choice = self.setup.choice_for(session);
        let live = self.live().get(session).map(|live| live.name.clone()).filter(|name| !name.is_empty());
        let name = live.or_else(|| self.setup.taking_by(&choice).map(|(name, _)| name)).unwrap_or_default();
        let tried = self.record_failover_tried(session, &choice, &name);
        let Some((next_id, next_name)) = self.setup.next_failover_agent(&choice, &name, &tried) else {
            return Ok(None);
        };
        // Keep `recovering() == true` across the intermediate `Stopped` state so errand watchers
        // never mistake the handover for a terminal stop.
        let mut active_recovery = given_up_recovery.clone();
        active_recovery.given_up = false;
        active_recovery.retry_ms = now_ms().saturating_add(60_000);
        let ended = self.asking.end_by_itself(session, why, Some(&active_recovery))?;
        if !matches!(ended, Ended::Now) {
            return Ok(Some(ended));
        }
        let called = if name.is_empty() { "its agent" } else { &name };
        let moment =
            format!("Retrying {called} did not help; automatically continued with {next_name}, told what came before");
        match self.switch_agent_for_failover(session, &next_id, moment, active_recovery) {
            Ok(()) => Ok(Some(Ended::Now)),
            Err(err) => {
                crate::host_log!("{} auto-failover to {next_name} failed: {err:#}", session.0);
                self.keep_recovery(session, Some(given_up_recovery));
                Ok(Some(Ended::Now))
            }
        }
    }

    /// Stops the session's running turn, which stopped by itself saying `why`, and recovers it as
    /// [`Self::plan`] says, the stop and the recovery kept as one.
    pub(super) fn end_by_itself(self: &Arc<Self>, session: &SessionId, why: &str, retryable: bool) -> Result<Ended> {
        let Some(summary) = self.store().summary(session)? else { return Ok(Ended::Before) };
        let plan = self.plan(&summary, why, retryable);
        if retryable
            && let Some((recovery, _)) = plan.as_ref().filter(|(r, _)| r.given_up)
            && let Some(ended) = self.try_auto_failover(session, why, recovery)?
        {
            return Ok(ended);
        }
        let ended = self.asking.end_by_itself(session, why, plan.as_ref().map(|(recovery, _)| recovery))?;
        if !matches!(ended, Ended::Now) {
            return Ok(ended);
        }
        if let Some((recovery, delay)) = plan {
            self.retry_after(session, summary.turns, &recovery, delay);
        }
        Ok(ended)
    }

    /// Recovers the turn of a session that is stopped already, as the host's stopping left it.
    fn recover_stopped(self: &Arc<Self>, session: &SessionId, why: &str, retryable: bool) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else { return Ok(()) };
        if summary.state != SessionState::Stopped {
            return Ok(());
        }
        if let Some((recovery, delay)) = self.plan(&summary, why, retryable) {
            self.keep_recovery(session, Some(&recovery));
            self.retry_after(session, summary.turns, &recovery, delay);
        }
        Ok(())
    }

    /// Begins the retry the session waited for, unless anything happened to it since: it went on,
    /// was put away, or the retry was called off.
    fn retry(self: &Arc<Self>, session: &SessionId, turns: u64, retry_ms: u64) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else { return Ok(()) };
        let Some(recovery) = summary.recovery.clone().filter(|recovery| recovery.retry_ms == retry_ms) else {
            return Ok(());
        };
        if summary.state != SessionState::Stopped || summary.turns != turns || summary.settled || summary.archived {
            return Ok(());
        }
        self.begin_retry(session, recovery)
    }

    /// Immediately runs the waiting retry for `session`, preserving its attempt count, delegation
    /// hop budget, and specific failure context while disarming the background timer.
    pub(super) fn retry_now(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else {
            bail!("That session does not exist.");
        };
        let Some(recovery) = summary.recovery.clone().filter(Recovery::waits) else {
            bail!("That session is not waiting to retry.");
        };
        if summary.state != SessionState::Stopped || summary.settled || summary.archived {
            bail!("That session cannot be resumed.");
        }
        self.begin_retry(session, recovery)
    }

    fn begin_retry(self: &Arc<Self>, session: &SessionId, mut recovery: Recovery) -> Result<()> {
        let hops = self.store().hops(session)?;
        recovery.attempts += 1;
        recovery.retry_ms = 0;
        let said = Item::Step {
            text: format!("Retrying where it stopped ({} of {})", recovery.attempts, recovery.limit),
            moment: true,
            detail: None,
        };
        // The retry begins before it is kept as running: a session stopped with no retry waiting
        // reads as one Icebow gave up on.
        if let Err(why) = self.again(session, said, hops, None, false) {
            recovery.why = brief(&why.to_string());
            recovery.given_up = true;
            self.keep_recovery(session, Some(&recovery));
            return Err(why);
        }
        self.keep_recovery(session, Some(&recovery));
        let (steers, files) = self.unanswered_user_steers(session).unwrap_or(None).unzip();
        let prompt = retry_prompt(&recovery.why, steers.as_deref());
        self.ask(session, &prompt, files.unwrap_or_default(), None, None, None)
            .or_else(|why| self.end_by_itself(session, &why.to_string(), false).map(drop))
    }

    /// Retries the turns the host's stopping interrupted while their agents worked, of those that
    /// moved lately. One that waited on the person, or moved long ago, waits for the person, who
    /// may have moved on.
    pub(super) fn recover_interrupted(self: &Arc<Self>, interrupted: Vec<Interrupted>) {
        let since = now_ms().saturating_sub(RESUME_WITHIN.as_millis() as u64);
        for Interrupted { session, moved_ms, worked } in interrupted {
            let cut_off = self.store().cut_off_prepare(&session, "Icebow restarted while preparing this repository.");
            if let Ok(Some(event)) = cut_off {
                self.tell(crate::host::shared::Change::Shell(event));
                continue;
            }
            if let Err(why) = self.recover_stopped(&session, INTERRUPTED, worked && moved_ms >= since) {
                crate::host_log!("{} was not picked up after the host started: {why:#}", session.0);
            }
        }
    }

    /// Stops the stalled turn of `agent`, evicting the stalled runner so retries/failovers spawn a
    /// fresh process while the old runner unwinds or kills its process group.
    #[cfg(test)]
    pub(super) fn stalled(self: &Arc<Self>, session: &SessionId, agent: u64, turn: u64, after: Duration) {
        self.stalled_with_why(session, agent, turn, format_stall_why(after, None), false);
    }

    pub(super) fn stalled_with_why(
        self: &Arc<Self>,
        session: &SessionId,
        agent: u64,
        turn: u64,
        why: String,
        has_foreground_tool: bool,
    ) {
        if self.turn_waits_or_works(session, agent, has_foreground_tool, false) {
            return;
        }
        let current = self.live().get(session).is_some_and(|live| live.id == agent && live.turn == turn);
        let running = self.store().summary(session).ok().flatten().is_some_and(|s| s.state == SessionState::Running);
        if !current || !running {
            return;
        }
        // Evict and stop the stalled runner before `end_by_itself` may spawn a failover replacement
        // or schedule a retry, so nothing can queue onto a wedged runner.
        let evicted = {
            let mut live = self.live();
            if live.get(session).is_some_and(|l| l.id == agent) { live.remove(session) } else { None }
        };
        if let Some(old) = evicted {
            self.let_go(session, old);
        }
        match self.end_by_itself(session, &why, true) {
            Ok(Ended::Now) => {}
            Ok(_) => {}
            Err(why) => crate::host_log!("{} was not retried after it stalled: {why:#}", session.0),
        }
    }

    /// Immediately stops a quiet/stuck running turn (or triggers a waiting retry) and restarts it
    /// on a fresh agent runner without waiting for the auto-retry deadline.
    pub(in crate::host) fn recover_now(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else {
            bail!("That session does not exist.");
        };
        if summary.retrying() {
            return self.retry_now(session);
        }
        if summary.state != SessionState::Running || summary.settled || summary.archived {
            bail!("That session is not running.");
        }
        let why = match summary.stall_warning.as_ref() {
            Some(warn) if warn.steered && !warn.step.is_empty() => {
                format!("Restarted after no response while running \u{201c}{}\u{201d}.", brief_step(&warn.step))
            }
            Some(warn) if warn.steered => "Restarted after no response to your message.".to_owned(),
            Some(warn) if !warn.step.is_empty() => {
                format!("Restarted while \u{201c}{}\u{201d} was stuck.", brief_step(&warn.step))
            }
            _ => "Restarted after the turn stopped making progress.".to_owned(),
        };
        let evicted = self.live().remove(session);
        if let Some(old) = evicted {
            self.let_go(session, old);
        }
        let hops = self.store().hops(session)?;
        self.forget_recovery(session);
        if !matches!(self.asking.end(session, SessionState::Stopped, &why)?, Ended::Now) {
            bail!("That session is not running.");
        }
        let said = Item::Step { text: "Restarted stuck turn".to_owned(), moment: true, detail: None };
        let (steers, files) = self.unanswered_user_steers(session)?.unzip();
        let prompt = retry_prompt(&why, steers.as_deref());
        self.again(session, said, hops, None, false)?;
        self.ask(session, &prompt, files.unwrap_or_default(), None, None, None).inspect_err(|err| {
            let _ = self.asking.end(session, SessionState::Stopped, &err.to_string());
        })
    }

    /// Snoozes an active quiet-turn warning so a long-running upload, build, or wait continues
    /// without interruption.
    pub(in crate::host) fn keep_waiting(&self, session: &SessionId) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else {
            bail!("That session does not exist.");
        };
        if summary.state != SessionState::Running || summary.settled || summary.archived {
            bail!("That session is not running.");
        }
        let until = Instant::now() + KEEP_WAITING_SNOOZE;
        if let Some(live) = self.live().get_mut(session) {
            live.quiet.snooze_until = Some(until);
            live.quiet.pending_check_in = None;
            live.last_progress = Instant::now();
        }
        self.keep_stall_warning(session, None);
        Ok(())
    }

    /// Sends a non-destructive mid-turn status check to a quiet running agent without stopping or
    /// restarting its turn.
    pub(in crate::host) fn nudge_quiet(&self, session: &SessionId) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else {
            bail!("That session does not exist.");
        };
        if summary.state != SessionState::Running || summary.settled || summary.archived {
            bail!("That session is not running.");
        }
        let step = summary.stall_warning.as_ref().map(|w| w.step.as_str()).filter(|s| !s.is_empty());
        let prompt = manual_check_in_prompt(step);
        let sent = {
            let mut live_map = self.live();
            let Some(live) = live_map.get_mut(session) else {
                bail!("That session has no active agent.");
            };
            if !live.steers || live.asks.is_closed() {
                bail!("This agent does not accept mid-turn check-ins.");
            }
            let now = Instant::now();
            live.quiet.snooze_until = None;
            live.quiet.pending_check_in = Some(now);
            live.last_progress = now;
            let turn = live.turn;
            if live.asks.send(Ask::Steer { turn, text: prompt, files: Vec::new() }).is_err() {
                live.quiet.pending_check_in = None;
                false
            } else {
                true
            }
        };
        if !sent {
            bail!("That session has no active agent.");
        }
        self.keep_stall_warning(session, None);
        self.moment(session, "Asked agent for a status update");
        Ok(())
    }

    /// Host-wide sweep over all `Running` sessions to catch orphaned sessions (missing or closed
    /// live runner) and turns wedged before `attend()`'s event loop ticks.
    pub(super) fn sweep_stuck_sessions(self: &Arc<Self>, now: Instant, now_epoch_ms: u64) {
        let running = match self.store().running_sessions_for_monitor() {
            Ok(rows) => rows,
            Err(_) => return,
        };
        let orphan_grace_ms = ORPHAN_GRACE.as_millis() as u64;
        for (session, updated_ms) in running {
            let live_info = self.live().get(&session).map(|live| {
                (
                    live.id,
                    live.turn,
                    live.asks.is_closed(),
                    live.last_progress,
                    live.busy.has_tool() || live.compaction.is_some(),
                )
            });
            match live_info {
                None => {
                    if now_epoch_ms.saturating_sub(updated_ms) < orphan_grace_ms {
                        continue;
                    }
                    let waits = {
                        let store = self.store();
                        store
                            .summary(&session)
                            .ok()
                            .flatten()
                            .is_some_and(|s| s.state != SessionState::Running || notice::has_background_jobs(&s))
                            || self.has_active_child_session(&store, &session)
                    };
                    if waits {
                        continue;
                    }
                    crate::host_log!("{} was still Running with no live agent; recovering", session.0);
                    let _ = self.end_by_itself(&session, "The agent stopped unexpectedly.", true);
                }
                Some((id, _turn, true, _, _)) => {
                    if now_epoch_ms.saturating_sub(updated_ms) < orphan_grace_ms {
                        continue;
                    }
                    let evicted = {
                        let mut live = self.live();
                        if live.get(&session).is_some_and(|l| l.id == id && l.asks.is_closed()) {
                            live.remove(&session)
                        } else {
                            None
                        }
                    };
                    if let Some(old) = evicted
                        && old.busy.shown().is_some()
                    {
                        self.tell(super::Change::Busy { session: session.clone(), text: None });
                    }
                    crate::host_log!("{} had a closed live agent channel; recovering", session.0);
                    let _ = self.end_by_itself(&session, "The agent stopped unexpectedly.", true);
                }
                Some((id, turn, false, last_progress, busy_or_compacting)) => {
                    if !busy_or_compacting && now.saturating_duration_since(last_progress) >= WEDGED_LIVE_AFTER {
                        crate::host_log!("{} stopped ticking its turn monitor; recovering", session.0);
                        self.stalled_with_why(&session, id, turn, format_stall_why(WEDGED_LIVE_AFTER, None), true);
                    }
                }
            }
        }
    }

    pub(super) fn start_health_monitor(self: &Arc<Self>) {
        if self.pace.is_zero() {
            return;
        }
        let host = Arc::downgrade(self);
        let mut heard = self.shared.listen();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            loop {
                let busy = {
                    let Some(host) = host.upgrade() else { break };
                    let has_live = !host.live().is_empty();
                    let has_running =
                        has_live || host.store().running_sessions_for_monitor().map(|r| !r.is_empty()).unwrap_or(false);
                    if has_running {
                        host.sweep_stuck_sessions(Instant::now(), now_ms());
                    }
                    has_running
                };
                if busy {
                    tokio::time::sleep(MONITOR_SWEEP).await;
                } else {
                    loop {
                        match heard.recv().await {
                            Ok(super::Change::Shell(_) | super::Change::Busy { .. })
                            | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                            Ok(_) => {}
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                        }
                    }
                }
            }
        });
    }

    /// Keeps how each repository is as `turn` begins, with the message `said` that began it.
    pub(super) async fn keep_before(&self, session: &SessionId, turn: u64, said: Option<u64>, continues: bool) {
        let (places, inherited) = {
            let store = self.store();
            let places = store.places(session).unwrap_or_default();
            let inherited: HashMap<u32, String> = if continues {
                store
                    .kept(session, Some(turn - 1))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, k)| (k.position, k.before))
                    .collect()
            } else {
                HashMap::new()
            };
            (places, inherited)
        };
        let mut direct_repos = Vec::new();
        let mut non_repo_roots = Vec::new();
        for place in places {
            if files::is_repository(&place.path) {
                direct_repos.push(place);
            } else {
                non_repo_roots.push(place.path);
            }
        }
        for mut place in direct_repos {
            let prior = inherited.get(&place.position).filter(|sha| !sha.is_empty()).cloned();
            let (scratch, folder) = (self.shared.home().join("tmp"), place.path.clone());
            let name = format!("refs/icebow/turns/{}/{turn}/before", session.0);
            let kept = tokio::task::spawn_blocking(move || match prior {
                Some(commit) => Ok((commit, files::Remotes::of(&folder))),
                None => files::record(&scratch, &folder, &name).map(|commit| (commit, files::Remotes::of(&folder))),
            });
            match kept.await {
                Ok(Ok((commit, remotes))) => {
                    place.before = commit;
                    self.ci.remember(session, &place.path, remotes);
                    let _ = self.store().keep_before(session, turn, said, &place);
                }
                Ok(Err(why)) => crate::host_log!("{} was not kept before a turn: {why:#}", place.path.display()),
                Err(_) => {}
            }
        }
        if !non_repo_roots.is_empty() {
            let nested = tokio::task::spawn_blocking(move || {
                files::repositories_in(&non_repo_roots)
                    .into_iter()
                    .map(|folder| {
                        let remotes = files::Remotes::of(&folder);
                        (folder, remotes)
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            for (folder, remotes) in nested {
                self.ci.remember(session, &folder, remotes);
            }
        }
    }

    /// Compares each project with how it was as `turn` began and keeps what changed, so the session's
    /// Results list it. As the turn ends, it also says what was pushed meanwhile; while the turn goes
    /// on (`ended` false) it only looks, keeping the remotes for the end.
    pub(super) async fn keep_after(
        &self,
        session: &SessionId,
        turn: u64,
        ended: bool,
    ) -> Vec<(PathBuf, files::Pushed)> {
        let kept = self.store().kept(session, Some(turn)).unwrap_or_default();
        let (eligible_paths, merged_heads, had_git_work) = if ended {
            let store = self.store();
            let eligible = store.git_work_eligible_paths(session).unwrap_or_default();
            let merged = store.merged_pr_heads(session).unwrap_or_default();
            let had = store.summary(session).ok().flatten().is_some_and(|s| s.git_work.is_some());
            (eligible, merged, had)
        } else {
            (std::collections::HashSet::new(), Vec::new(), false)
        };
        let single_repo = kept.len() == 1;
        let (mut files, mut projects, mut pushes) = (0, Vec::new(), Vec::new());
        let mut work_states = Vec::new();
        for (_, repository) in kept {
            let (scratch, folder, before) =
                (self.shared.home().join("tmp"), repository.path.clone(), repository.before.clone());
            let name = format!("refs/icebow/turns/{}/{turn}/after", session.0);
            let remotes = if ended { self.ci.remembered(session, &folder) } else { None };
            let forge = ended.then(|| self.forge.clone());
            let eligible_before = eligible_paths.contains(&repository.path);
            let merged_heads = if ended { merged_heads.clone() } else { Vec::new() };
            let compared = tokio::task::spawn_blocking(move || {
                let after = files::record(&scratch, &folder, &name)?;
                let files = files::changed(&folder, &before, &after)?.len() as u32;
                let own = files::Branch::of_its_own(&folder);
                let (branch, head) = own.map(|own| (own.name, own.head)).unzip();
                let head_moved = remotes.as_ref().is_some_and(|remotes| remotes.head_moved(&folder));
                let pushed = remotes.map(|remotes| remotes.pushed_all_since(&folder)).unwrap_or_default();
                let session_touched = eligible_before || files > 0 || head_moved || (single_repo && had_git_work);
                let work = if session_touched {
                    forge.and_then(|forge| {
                        let has_forge = forge.detect_remote(&folder).is_some();
                        files::git_work(&folder, has_forge, &merged_heads)
                    })
                } else {
                    None
                };
                anyhow::Ok((Left { after, files, branch, head }, pushed, work))
            });
            match compared.await {
                Ok(Ok((left, pushed, work))) => {
                    pushes.extend(pushed.into_iter().map(|pushed| (repository.path.clone(), pushed)));
                    if let Some(work) = work {
                        work_states.push(work);
                    }
                    let differ = left.files;
                    let _ = self.store().keep_after(session, turn, repository.position, &left);
                    if differ > 0 {
                        files += differ;
                        projects.push(repository.name);
                    }
                }
                Ok(Err(why)) => crate::host_log!("{} was not kept after a turn: {why:#}", repository.path.display()),
                Err(_) => {}
            }
        }
        if ended {
            let extra = self.ci.take_remembered(session);
            if !extra.is_empty() {
                let extra_pushes = tokio::task::spawn_blocking(move || {
                    let mut found = Vec::new();
                    for (folder, remotes) in extra {
                        for pushed in remotes.pushed_all_since(&folder) {
                            found.push((folder.clone(), pushed));
                        }
                    }
                    found
                })
                .await
                .unwrap_or_default();
                pushes.extend(extra_pushes);
            }
            if let Ok(Some(event)) = self.store().set_git_work(session, &work_states) {
                self.tell(super::Change::Shell(event));
            }
        }
        if files > 0
            && let Ok(Some(event)) = self.store().changes(session, &Changes { turn, files, projects })
        {
            self.tell(super::Change::Shell(event));
        }
        pushes
    }

    /// Looks again at the repositories of a resting session after a person did something to the one at
    /// `position` themselves, so what is told of its work, and of what waits to be committed or
    /// pushed, is still so. For `files` they took some of the work away there, or brought it back.
    pub(in crate::host) async fn work_changed(
        &self,
        session: &SessionId,
        position: u32,
        files: bool,
        checkouts: &[icebow_proto::Checkout],
    ) {
        if let Err(why) = self.look_at_what_is_left(session, position, files).await {
            crate::host_log!("what is left of the work of {} was not kept: {why:#}", session.0);
        }
        let work: Vec<_> = checkouts.iter().map(|checkout| checkout.work).collect();
        if let Ok(Some(event)) = self.store().set_git_work(session, &work) {
            self.tell(super::Change::Shell(event));
        }
    }

    async fn look_at_what_is_left(&self, session: &SessionId, position: u32, files: bool) -> Result<()> {
        let mut kept = self.store().kept_at(session, position)?;
        let Some((turn, last)) = kept.first().cloned() else { return Ok(()) };
        kept.reverse();
        let scratch = self.shared.home().join("tmp");
        let name = format!("refs/icebow/turns/{}/{turn}/shown", session.0);
        let (own, left) = files::aside(&last.path.clone(), move |folder| {
            let own = files::Branch::of_its_own(folder);
            if !files || last.after.is_none() {
                return Ok((own, None));
            }
            let first = kept.first().map(|(_, first)| first.before.clone()).unwrap_or_default();
            let span = |(_, kept): (u64, Kept)| files::Span { before: kept.before, after: kept.after };
            let spans: Vec<files::Span> = kept.into_iter().map(span).collect();
            let shown = files::what_is_left(&scratch, folder, &spans, &name)?;
            let left = Kept { shown, ..last };
            let changed = |from: &str, to: Option<String>| -> Result<u32> {
                to.map_or(Ok(0), |to| Ok(files::changed(folder, from, &to)?.len() as u32))
            };
            let of_turn = changed(&left.before, left.stands(&scratch, false))?;
            let in_all = changed(&first, left.stands(&scratch, true))?;
            Ok((own, Some(LeftOver { shown: left.shown, of_turn, in_all })))
        })
        .await?;
        let mut store = self.store();
        store.moved_on(session, turn, position, own.map(|own| (own.name, own.head)))?;
        let event = left.map(|left| store.keep_left(session, turn, position, &left)).transpose()?.flatten();
        drop(store);
        event.into_iter().for_each(|event| self.tell(super::Change::Shell(event)));
        Ok(())
    }

    /// Formats unanswered mid-turn user messages (`from: None`) steered into an unfinished turn,
    /// oldest first, together with any attached or quoted files.
    pub(super) fn unanswered_user_steers(&self, session: &SessionId) -> Result<Option<(String, Vec<PathBuf>)>> {
        let steers = self.store().unanswered_steers(session)?;
        if steers.is_empty() {
            return Ok(None);
        }
        let home = self.shared.home();
        let mut entries: Vec<(String, Vec<PathBuf>)> = Vec::new();
        for timed in steers {
            let Item::Said { text, about, from: None, files, .. } = timed.item else { continue };
            let (told_about, quoted) = self.quoted_pictures(Some(session), &about);
            let mut paths: Vec<PathBuf> = files
                .iter()
                .filter_map(|file| {
                    if !file.place.is_empty() {
                        let p = PathBuf::from(&file.place);
                        return p.exists().then_some(p);
                    }
                    crate::attached::kept_file(home, &file.at, &file.name)
                })
                .collect();
            for path in quoted {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            let asked = crate::attached::asked_about(&told_about, text.trim());
            let body = cut_steer(asked.trim(), MOST_STEER_ENTRY_CHARS);
            if body.is_empty() && paths.is_empty() {
                continue;
            }
            let mut entry = if body.is_empty() { String::from("The person attached:") } else { body };
            for path in &paths {
                entry.push_str("\nAttached: ");
                entry.push_str(&path.to_string_lossy());
            }
            entries.push((entry, paths));
        }
        if entries.is_empty() {
            return Ok(None);
        }
        let mut size = 0;
        let mut kept: Vec<(String, Vec<PathBuf>)> = Vec::new();
        for one in entries.into_iter().rev() {
            size += one.0.len() + 2;
            if size > MOST_STEER_TOTAL_CHARS && !kept.is_empty() {
                break;
            }
            kept.push(one);
        }
        let mut texts = Vec::with_capacity(kept.len());
        let mut all_files = Vec::new();
        for (text, paths) in kept.into_iter().rev() {
            texts.push(text);
            for path in paths {
                if !all_files.contains(&path) {
                    all_files.push(path);
                }
            }
        }
        Ok(Some((texts.join("\n\n---\n\n"), all_files)))
    }

    pub(in crate::host) fn resume(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else {
            bail!("That session does not exist.");
        };
        self.store().stays_here(session)?;
        if summary.state != SessionState::Stopped || summary.settled || summary.archived {
            bail!("That session cannot be resumed.");
        }
        if summary.retrying() {
            return self.retry_now(session);
        }
        if self.store().pending_prepare(session)?.is_some() {
            return self.retry_prepare(session);
        }
        let hops = self.store().hops(session)?;
        let (steers, files) = self.unanswered_user_steers(session)?.unzip();
        let prompt = resume_prompt(summary.says == "Stopped by you.", steers.as_deref());
        self.forget_recovery(session);
        let said = Item::Step { text: "Resumed where it stopped".to_owned(), moment: true, detail: None };
        self.again(session, said, hops, None, false)?;
        self.ask(session, &prompt, files.unwrap_or_default(), None, None, None).inspect_err(|why| {
            let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
        })
    }
}

#[cfg(test)]
mod exit_tests;
#[cfg(test)]
mod tests {
    use icebow_proto::StepDetail;

    use super::*;
    use crate::host::sessions::Busy;

    #[test]
    fn a_long_reason_is_cut_where_a_character_ends() {
        let long = "é".repeat(WHY_CHARS + 10);
        let cut = brief(&long);
        assert_eq!(cut.chars().count(), WHY_CHARS + 1);
        assert!(cut.ends_with('\u{2026}'));
        assert_eq!(brief("  Overloaded. "), "Overloaded.");
    }

    #[test]
    fn idle_turn_asks_the_person_and_never_prompts_or_kills_by_itself() {
        let mut watch = Watch::default();
        let t0 = Instant::now();
        assert_eq!(watch.evaluate(t0, true), WatchState::Active, "no turn runs");

        watch.began(3);
        let start = watch.heard;
        assert_eq!(watch.evaluate(start + Duration::from_secs(60), true), WatchState::Active);

        // An idle turn warns at 5m, offering "Ask agent" when its agent hears mid-turn messages.
        for can_nudge in [true, false] {
            match watch.evaluate(start + IDLE_WARN_AFTER, can_nudge) {
                WatchState::Warn(w) => {
                    assert_eq!((w.checked_in, w.can_nudge, w.retry_at_ms), (false, can_nudge, 0));
                }
                other => panic!("expected a warning for an idle turn, got {other:?}"),
            }
        }

        // Once the person asks the agent, the banner stays hidden while waiting for its reply.
        let check_at = start + IDLE_WARN_AFTER;
        watch.mark_check_in(check_at);
        assert_eq!(watch.evaluate(check_at + Duration::from_secs(60), true), WatchState::Active);

        // Once CHECK_IN_WAIT elapses with no reply, warn with checked_in=true and never auto-kill.
        match watch.evaluate(check_at + CHECK_IN_WAIT, true) {
            WatchState::Warn(w) => {
                assert!(w.checked_in);
                assert!(w.can_nudge);
                assert!(!w.steered);
                assert_eq!(w.retry_at_ms, 0);
            }
            other => panic!("expected checked-in warning after grace period, got {other:?}"),
        }
        assert!(matches!(watch.evaluate(start + Duration::from_secs(60 * 60), true), WatchState::Warn(_)));

        // Snoozing hides the banner, and after it the person may ask the agent again.
        let snooze_until = check_at + CHECK_IN_WAIT + KEEP_WAITING_SNOOZE;
        watch.snooze_until(snooze_until);
        assert_eq!(watch.evaluate(snooze_until - Duration::from_secs(1), true), WatchState::Active);
        match watch.evaluate(snooze_until, true) {
            WatchState::Warn(w) => assert!(!w.checked_in && w.can_nudge),
            other => panic!("expected warning after snooze, got {other:?}"),
        }

        watch.heard(&Did::Finished("Done.".into()));
        assert_eq!(watch.evaluate(start + Duration::from_secs(60 * 60), true), WatchState::Active, "turn ended");
    }

    #[test]
    fn silent_foreground_tool_never_auto_nudges_or_restarts_and_supports_snooze_and_check_in() {
        let step = |id: &str, text: &str, kind: Option<StepKind>, status| Did::Step {
            text: text.into(),
            detail: Some(StepDetail { id: id.into(), status, kind, ..StepDetail::default() }),
            update: false,
        };
        let mut watch = Watch::default();
        watch.began(1);
        watch.heard(&step("t1", "Upload universal Mac archive", Some(StepKind::Command), StepStatus::Running));
        assert!(watch.has_foreground_tool());

        let t_step = watch.heard;
        assert_eq!(watch.evaluate(t_step + Duration::from_secs(4 * 60), true), WatchState::Active);
        match watch.evaluate(t_step + TOOL_WARN_AFTER, true) {
            WatchState::Warn(w) => {
                assert_eq!(w.step, "Upload universal Mac archive");
                assert!(!w.steered);
                assert!(!w.checked_in);
                assert!(w.can_nudge);
                assert_eq!(w.retry_at_ms, 0);
            }
            other => panic!("expected tool warning at 5m without auto check-in, got {other:?}"),
        }
        // Even 30m later, a long-running foreground upload must never be forcibly killed.
        assert!(matches!(watch.evaluate(t_step + Duration::from_secs(30 * 60), true), WatchState::Warn(_)));

        // Manual check-in ("Ask agent") suppresses banner during CHECK_IN_WAIT, then marks checked_in.
        let ask_at = t_step + TOOL_WARN_AFTER;
        watch.mark_check_in(ask_at);
        assert_eq!(watch.evaluate(ask_at + Duration::from_secs(30), true), WatchState::Active);
        match watch.evaluate(ask_at + CHECK_IN_WAIT, true) {
            WatchState::Warn(w) => {
                assert!(w.checked_in);
                assert_eq!(w.step, "Upload universal Mac archive");
            }
            other => panic!("expected checked-in tool warning after grace, got {other:?}"),
        }

        // Streaming output heartbeat resets the running tool's silence window and check-in state.
        watch.heard(&Did::Heartbeat);
        assert_eq!(watch.evaluate(watch.heard + Duration::from_secs(60), true), WatchState::Active);

        // Completing the step clears foreground tracking.
        watch.heard(&step("t1", "Upload universal Mac archive", Some(StepKind::Command), StepStatus::Done));
        assert!(!watch.has_foreground_tool());
    }

    #[test]
    fn silent_subagent_uses_longer_thresholds_and_never_auto_restarts() {
        let mut watch = Watch::default();
        watch.began(2);
        watch.heard(&Did::Step {
            text: "Researcher".into(),
            detail: Some(StepDetail {
                id: "sub_1".into(),
                status: StepStatus::Running,
                kind: Some(StepKind::Subagent),
                ..StepDetail::default()
            }),
            update: false,
        });
        assert!(!watch.has_foreground_tool());
        let t0 = watch.heard;
        assert_eq!(watch.evaluate(t0 + Duration::from_secs(10 * 60), true), WatchState::Active);
        assert!(matches!(
            watch.evaluate(t0 + SUBAGENT_WARN_AFTER, true),
            WatchState::Warn(w) if w.step == "Researcher" && !w.checked_in && w.retry_at_ms == 0
        ));
        assert!(matches!(
            watch.evaluate(t0 + Duration::from_secs(45 * 60), true),
            WatchState::Warn(w) if w.step == "Researcher"
        ));
    }

    #[test]
    fn unresponsive_user_steer_warns_at_45s_without_auto_killing_and_ignores_metadata() {
        let mut watch = Watch::default();
        watch.began(4);
        watch.heard(&Did::Step {
            text: "Upload universal Mac archive".into(),
            detail: Some(StepDetail {
                id: "cmd_1".into(),
                status: StepStatus::Running,
                kind: Some(StepKind::Command),
                ..StepDetail::default()
            }),
            update: false,
        });
        watch.steered();
        let steered_at = watch.steered.expect("steer recorded").0;

        // Metadata updates and repeated nudges must not clear or reset the steer timer.
        watch.heard(&Did::Steers(true));
        watch.steered();
        assert_eq!(watch.steered.expect("steer preserved").0, steered_at);

        assert_eq!(watch.evaluate(steered_at + Duration::from_secs(30), true), WatchState::Active);
        match watch.evaluate(steered_at + STEER_WARN_AFTER, true) {
            WatchState::Warn(w) => {
                assert!(w.steered);
                assert_eq!(w.retry_at_ms, 0);
                assert_eq!(w.step, "Upload universal Mac archive");
            }
            other => panic!("expected steer warning at 45s, got {other:?}"),
        }
        // Still warns without killing the active upload past 2 minutes.
        assert!(matches!(
            watch.evaluate(steered_at + Duration::from_secs(10 * 60), true),
            WatchState::Warn(w) if w.steered
        ));

        // Real progress clears the steer timer.
        watch.heard(&Did::Saying("Still uploading".into()));
        assert!(watch.steered.is_none());
        assert_eq!(watch.evaluate(watch.heard + Duration::from_secs(30), true), WatchState::Active);
    }

    #[test]
    fn sending_a_message_during_a_quiet_turn_suppresses_the_stale_warning_until_steer_grace_elapses() {
        let mut watch = Watch::default();
        watch.began(1);
        watch.heard(&Did::Step {
            text: "Run remote screen UI test".into(),
            detail: Some(StepDetail {
                id: "cmd_1".into(),
                status: StepStatus::Running,
                kind: Some(StepKind::Command),
                ..StepDetail::default()
            }),
            update: false,
        });

        // After 5m quiet, the tool stall warning is active.
        let warned_at = watch.heard + TOOL_WARN_AFTER;
        assert!(matches!(
            watch.evaluate(warned_at, true),
            WatchState::Warn(w) if !w.steered && w.step == "Run remote screen UI test"
        ));

        // User sends a new message ("stop the tests"): the old 5m warning must stay dismissed
        // during the STEER_WARN_AFTER grace window rather than falling through on the next tick.
        let sent_1 = warned_at + Duration::from_secs(5);
        watch.steered_at(sent_1, 500_000);
        assert_eq!(watch.evaluate(sent_1 + Duration::from_secs(15), true), WatchState::Active);
        assert_eq!(watch.evaluate(sent_1 + Duration::from_secs(44), true), WatchState::Active);

        // Once STEER_WARN_AFTER elapses without a reply, the steered warning appears.
        let steer_warned_at = sent_1 + STEER_WARN_AFTER;
        assert!(matches!(
            watch.evaluate(steer_warned_at, true),
            WatchState::Warn(w) if w.steered && w.since_ms == 500_000 && w.step == "Run remote screen UI test"
        ));

        // Sending another message after the steer warning already fired starts a fresh grace window.
        let sent_2 = steer_warned_at + Duration::from_secs(10);
        watch.steered_at(sent_2, 555_000);
        assert_eq!(watch.evaluate(sent_2 + Duration::from_secs(15), true), WatchState::Active);
        assert!(matches!(
            watch.evaluate(sent_2 + STEER_WARN_AFTER, true),
            WatchState::Warn(w) if w.steered && w.since_ms == 555_000
        ));
    }

    #[test]
    fn concurrent_icebow_tool_calls_keep_session_busy_until_all_finish() {
        let mut busy = Busy::default();
        assert!(!busy.has_tool());
        busy.set_tool(Some("Running worker A\u{2026}".into()), Some("icebow-anon-1-1".into()));
        busy.set_tool(Some("Running worker B\u{2026}".into()), Some("icebow-anon-1-2".into()));
        assert!(busy.has_tool());
        assert_eq!(busy.shown().as_deref(), Some("Running worker B\u{2026}"));
        // Fast worker A finishes while long worker B is still running.
        busy.set_tool(None, Some("icebow-anon-1-1".into()));
        assert!(busy.has_tool(), "worker B is still running");
        assert_eq!(busy.shown().as_deref(), Some("Running worker B\u{2026}"));
        busy.set_tool(None, Some("icebow-anon-1-2".into()));
        assert!(!busy.has_tool());
        assert_eq!(busy.shown(), None);
    }

    #[test]
    fn retry_and_resume_prompts_distinguish_user_stop_from_automatic_retry() {
        let auto_retry = retry_prompt("Overloaded.", Some("also fix the typo"));
        assert!(auto_retry.contains("may not have been answered yet"), "{auto_retry}");
        assert!(auto_retry.contains("continue from where you stopped"), "{auto_retry}");
        assert!(
            !auto_retry.contains("Do not automatically restart"),
            "automatic retry must not drop unattended work: {auto_retry}"
        );

        let interrupted_resume = resume_prompt(false, Some("also fix the typo"));
        assert!(interrupted_resume.contains("may not have been answered yet"), "{interrupted_resume}");
        assert!(interrupted_resume.contains("continue from where you stopped"), "{interrupted_resume}");
        assert!(!interrupted_resume.contains("Do not automatically restart"), "{interrupted_resume}");

        let user_stopped_resume = resume_prompt(true, Some("why do you sleep so long?"));
        assert!(user_stopped_resume.contains("may not have been answered yet"), "{user_stopped_resume}");
        assert!(
            user_stopped_resume.contains("Do not automatically restart the stopped work unless they ask you to."),
            "{user_stopped_resume}"
        );
    }
}
