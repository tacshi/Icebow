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
    store::{Interrupted, Left},
};

/// Retries Icebow makes of a turn before it leaves the session to the person.
pub(super) const LIMIT: u32 = 2;
/// How long each retry waits, by the retries made before it: long enough for a passing outage or
/// a busy provider to pass.
const BACKOFF: [Duration; LIMIT as usize] = [Duration::from_secs(10), Duration::from_secs(60)];
/// How long a host paced at zero, as the headless tests start it, waits before each retry.
const BACKOFF_UNPACED: Duration = Duration::from_millis(200);
/// How long a turn may go without a word from its agent, and with nothing running, before it is
/// taken for stuck.
const STALL_AFTER: Duration = Duration::from_secs(15 * 60);
/// How long an idle turn goes quiet before showing an early warning.
const IDLE_WARN_AFTER: Duration = Duration::from_secs(5 * 60);
/// How long a silent foreground tool call (e.g. a hung command/test) goes quiet before warning.
pub(super) const TOOL_WARN_AFTER: Duration = Duration::from_secs(5 * 60);
/// How long a silent foreground tool call goes quiet before Icebow stops and retries the turn.
pub(super) const TOOL_STALL_AFTER: Duration = Duration::from_secs(10 * 60);
/// How long a silent subagent step goes quiet before warning.
pub(super) const SUBAGENT_WARN_AFTER: Duration = Duration::from_secs(15 * 60);
/// How long a silent subagent step goes quiet before Icebow stops and retries the turn.
pub(super) const SUBAGENT_STALL_AFTER: Duration = Duration::from_secs(30 * 60);
/// How long an unacknowledged mid-turn user steer goes without progress before warning.
pub(super) const STEER_WARN_AFTER: Duration = Duration::from_secs(45);
/// How long an unacknowledged mid-turn user steer goes without progress before auto-recovery.
pub(super) const STEER_STALL_AFTER: Duration = Duration::from_secs(2 * 60);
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

fn format_steer_stall_why(step: Option<&str>) -> String {
    match step.map(brief_step).filter(|s| !s.is_empty()) {
        Some(step) => format!("It did not respond to your message while running \u{201c}{step}\u{201d}."),
        None => "It did not respond to your message for 2 minutes.".to_owned(),
    }
}

/// What the agent of a retried turn is told.
fn retry_prompt(why: &str) -> String {
    format!(
        "This is Icebow: your previous turn stopped before it finished ({}). Continue from where you \
         stopped and carry out the person's last request. If a command hung, run it differently \
         rather than the same way again.",
        why.trim_end_matches('.')
    )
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
    Warn(StallWarning),
    Stuck { turn: u64, why: String },
}

/// What a running turn has been heard doing, to tell a stuck turn from a busy one.
#[derive(Debug)]
pub(super) struct Watch {
    turn: Option<u64>,
    heard: Instant,
    heard_ms: u64,
    /// The agent's running tool calls by step id, with their latest label and last-heard time.
    running: HashMap<String, RunningStep>,
    /// Earliest unacknowledged mid-turn user steer, cleared once the agent makes real progress.
    steered: Option<(Instant, u64)>,
}

impl Default for Watch {
    fn default() -> Self {
        Self { turn: None, heard: Instant::now(), heard_ms: now_ms(), running: HashMap::new(), steered: None }
    }
}

impl Watch {
    pub(super) fn began(&mut self, turn: u64) {
        *self = Self { turn: Some(turn), ..Self::default() };
    }

    /// Records that the person sent a mid-turn steer. Preserves the earliest unacknowledged steer
    /// timestamp so repeated nudges do not keep postponing recovery.
    pub(super) fn steered(&mut self) {
        if self.turn.is_some() && self.steered.is_none() {
            self.steered = Some((Instant::now(), now_ms()));
        }
    }

    pub(super) fn has_foreground_tool(&self) -> bool {
        self.running.values().any(|step| step.kind != Some(StepKind::Subagent))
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
            // user steer waiting for a real response from the agent.
            Did::Steers(_)
            | Did::Offers(_)
            | Did::Commands(_)
            | Did::AgentSession(_)
            | Did::Named(_)
            | Did::Forks(_)
            | Did::Replayed(_)
            | Did::Next(_)
            | Did::Allowed(_)
            | Did::ApprovedPreviewEval => {
                self.heard = now;
                self.heard_ms = ms;
                return;
            }
            _ => {}
        }

        self.heard = now;
        self.heard_ms = ms;
        self.steered = None;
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

    /// Evaluates whether the running turn is active, quietly warning, or stuck and ready for
    /// automatic recovery.
    pub(super) fn evaluate(&self, now: Instant, idle_stall_after: Duration) -> WatchState {
        let Some(turn) = self.turn else { return WatchState::Active };
        let active_step = self
            .quietest_step(false)
            .or_else(|| self.quietest_step(true))
            .map(|step| brief_step(&step.label))
            .unwrap_or_default();

        if let Some((steered_at, steered_ms)) = self.steered {
            let elapsed = now.saturating_duration_since(steered_at);
            if elapsed >= STEER_STALL_AFTER {
                let step_ref = (!active_step.is_empty()).then_some(active_step.as_str());
                return WatchState::Stuck { turn, why: format_steer_stall_why(step_ref) };
            }
            if elapsed >= STEER_WARN_AFTER {
                return WatchState::Warn(StallWarning {
                    since_ms: steered_ms,
                    retry_at_ms: steered_ms.saturating_add(STEER_STALL_AFTER.as_millis() as u64),
                    step: active_step,
                    steered: true,
                });
            }
        }

        if let Some(step) = self.quietest_step(false) {
            let silence = now.saturating_duration_since(step.last_heard);
            if silence >= TOOL_STALL_AFTER {
                return WatchState::Stuck { turn, why: format_stall_why(TOOL_STALL_AFTER, Some(&step.label)) };
            }
            if silence >= TOOL_WARN_AFTER {
                return WatchState::Warn(StallWarning {
                    since_ms: step.last_heard_ms,
                    retry_at_ms: step.last_heard_ms.saturating_add(TOOL_STALL_AFTER.as_millis() as u64),
                    step: brief_step(&step.label),
                    steered: false,
                });
            }
            return WatchState::Active;
        }

        if let Some(step) = self.quietest_step(true) {
            let silence = now.saturating_duration_since(step.last_heard);
            if silence >= SUBAGENT_STALL_AFTER {
                return WatchState::Stuck { turn, why: format_stall_why(SUBAGENT_STALL_AFTER, Some(&step.label)) };
            }
            if silence >= SUBAGENT_WARN_AFTER {
                return WatchState::Warn(StallWarning {
                    since_ms: step.last_heard_ms,
                    retry_at_ms: step.last_heard_ms.saturating_add(SUBAGENT_STALL_AFTER.as_millis() as u64),
                    step: brief_step(&step.label),
                    steered: false,
                });
            }
            return WatchState::Active;
        }

        let silence = now.saturating_duration_since(self.heard);
        if silence >= idle_stall_after {
            return WatchState::Stuck { turn, why: format_stall_why(idle_stall_after, None) };
        }
        let warn_after = IDLE_WARN_AFTER.min(idle_stall_after);
        if silence >= warn_after && warn_after < idle_stall_after {
            return WatchState::Warn(StallWarning {
                since_ms: self.heard_ms,
                retry_at_ms: self.heard_ms.saturating_add(idle_stall_after.as_millis() as u64),
                step: String::new(),
                steered: false,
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
    pub(super) fn turn_waits_or_works(&self, session: &SessionId, agent: u64, has_foreground_tool: bool) -> bool {
        let busy_live = self
            .live()
            .get(session)
            .is_some_and(|live| live.id == agent && (live.busy.has_tool() || live.compaction.is_some()));
        if busy_live {
            return true;
        }
        let store = self.store();
        let Some(summary) = store.summary(session).ok().flatten() else { return false };
        if summary.state == SessionState::Waiting || (!has_foreground_tool && notice::has_background_jobs(&summary)) {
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
        if let Err(why) = self.again(session, said, hops, None) {
            recovery.why = brief(&why.to_string());
            recovery.given_up = true;
            self.keep_recovery(session, Some(&recovery));
            return Err(why);
        }
        self.keep_recovery(session, Some(&recovery));
        self.ask(session, &retry_prompt(&recovery.why), Vec::new(), None, None)
            .or_else(|why| self.end_by_itself(session, &why.to_string(), false).map(drop))
    }

    /// Retries the turns the host's stopping interrupted while their agents worked, of those that
    /// moved lately. One that waited on the person, or moved long ago, waits for the person, who
    /// may have moved on.
    pub(super) fn recover_interrupted(self: &Arc<Self>, interrupted: Vec<Interrupted>) {
        let since = now_ms().saturating_sub(RESUME_WITHIN.as_millis() as u64);
        for Interrupted { session, moved_ms, worked } in interrupted {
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
        if self.turn_waits_or_works(session, agent, has_foreground_tool) {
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
            if old.busy.shown().is_some() {
                self.tell(super::Change::Busy { session: session.clone(), text: None });
            }
            let _ = old.asks.send(Ask::Stop);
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
            if old.busy.shown().is_some() {
                self.tell(super::Change::Busy { session: session.clone(), text: None });
            }
            let _ = old.asks.send(Ask::Stop);
        }
        let hops = self.store().hops(session)?;
        self.forget_recovery(session);
        if !matches!(self.asking.end(session, SessionState::Stopped, &why)?, Ended::Now) {
            bail!("That session is not running.");
        }
        let said = Item::Step { text: "Restarted stuck turn".to_owned(), moment: true, detail: None };
        self.again(session, said, hops, None)?;
        self.ask(session, &retry_prompt(&why), Vec::new(), None, None).inspect_err(|err| {
            let _ = self.asking.end(session, SessionState::Stopped, &err.to_string());
        })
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
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            let mut ticks = tokio::time::interval(MONITOR_SWEEP);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticks.tick().await;
            loop {
                ticks.tick().await;
                let Some(host) = host.upgrade() else { break };
                host.sweep_stuck_sessions(Instant::now(), now_ms());
            }
        });
    }

    pub(super) async fn keep_before(&self, session: &SessionId, turn: u64, continues: bool) {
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
                    let _ = self.store().keep_before(session, turn, &place);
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
        let (mut files, mut projects, mut pushes) = (0, Vec::new(), Vec::new());
        for (_, repository) in kept {
            let (scratch, folder, before) =
                (self.shared.home().join("tmp"), repository.path.clone(), repository.before.clone());
            let name = format!("refs/icebow/turns/{}/{turn}/after", session.0);
            let remotes = if ended { self.ci.remembered(session, &folder) } else { None };
            let compared = tokio::task::spawn_blocking(move || {
                let after = files::record(&scratch, &folder, &name)?;
                let files = files::changed(&folder, &before, &after)?.len() as u32;
                let own = files::Branch::of_its_own(&folder);
                let (branch, head) = own.map(|own| (own.name, own.head)).unzip();
                let pushed = remotes.map(|remotes| remotes.pushed_all_since(&folder)).unwrap_or_default();
                anyhow::Ok((Left { after, files, branch, head }, pushed))
            });
            match compared.await {
                Ok(Ok((left, pushed))) => {
                    pushes.extend(pushed.into_iter().map(|pushed| (repository.path.clone(), pushed)));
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
        }
        if files > 0
            && let Ok(Some(event)) = self.store().changes(session, &Changes { turn, files, projects })
        {
            self.tell(super::Change::Shell(event));
        }
        pushes
    }

    pub(in crate::host) fn resume(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        const RESUME_INTERRUPTED: &str = "This is Icebow: your previous turn was interrupted before finishing. \
            Continue from where you stopped and carry out the person's last request.";
        const RESUME_STOPPED: &str = "This is Icebow: your previous turn was stopped before finishing. \
            Continue from where you stopped and carry out the person's last request.";

        let Some(summary) = self.store().summary(session)? else {
            bail!("That session does not exist.");
        };
        if summary.state != SessionState::Stopped || summary.settled || summary.archived {
            bail!("That session cannot be resumed.");
        }
        if summary.retrying() {
            return self.retry_now(session);
        }
        let hops = self.store().hops(session)?;
        let prompt = if summary.says == "Stopped by you." { RESUME_STOPPED } else { RESUME_INTERRUPTED };
        self.forget_recovery(session);
        let said = Item::Step { text: "Resumed where it stopped".to_owned(), moment: true, detail: None };
        self.again(session, said, hops, None)?;
        self.ask(session, prompt, Vec::new(), None, None).inspect_err(|why| {
            let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
        })
    }
}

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
    fn idle_turn_warns_then_stalls_and_clears_on_finish() {
        let mut watch = Watch::default();
        let t0 = Instant::now();
        assert_eq!(watch.evaluate(t0, STALL_AFTER), WatchState::Active, "no turn runs");

        watch.began(3);
        let start = watch.heard;
        assert_eq!(watch.evaluate(start + Duration::from_secs(60), STALL_AFTER), WatchState::Active);
        assert!(matches!(watch.evaluate(start + IDLE_WARN_AFTER, STALL_AFTER), WatchState::Warn(w) if !w.steered));
        assert!(matches!(
            watch.evaluate(start + STALL_AFTER, STALL_AFTER),
            WatchState::Stuck { turn: 3, ref why } if why.contains("15 minutes")
        ));

        watch.heard(&Did::Finished("Done.".into()));
        assert_eq!(watch.evaluate(start + STALL_AFTER, STALL_AFTER), WatchState::Active, "turn ended");
    }

    #[test]
    fn silent_foreground_tool_warns_at_5m_and_stalls_at_10m_while_heartbeats_keep_it_alive() {
        let step = |id: &str, text: &str, kind: Option<StepKind>, status| Did::Step {
            text: text.into(),
            detail: Some(StepDetail { id: id.into(), status, kind, ..StepDetail::default() }),
            update: false,
        };
        let mut watch = Watch::default();
        watch.began(1);
        watch.heard(&step("t1", "Run single hung CI test", Some(StepKind::Command), StepStatus::Running));
        assert!(watch.has_foreground_tool());

        let t_step = watch.heard;
        assert_eq!(watch.evaluate(t_step + Duration::from_secs(4 * 60), STALL_AFTER), WatchState::Active);
        match watch.evaluate(t_step + TOOL_WARN_AFTER, STALL_AFTER) {
            WatchState::Warn(w) => {
                assert_eq!(w.step, "Run single hung CI test");
                assert!(!w.steered);
                assert!(w.retry_at_ms > w.since_ms);
            }
            other => panic!("expected tool warning at 5m, got {other:?}"),
        }
        match watch.evaluate(t_step + TOOL_STALL_AFTER, STALL_AFTER) {
            WatchState::Stuck { turn: 1, why } => {
                assert!(why.contains("10 minutes"), "{why}");
                assert!(why.contains("Run single hung CI test"), "{why}");
            }
            other => panic!("expected tool stall at 10m, got {other:?}"),
        }

        // Streaming output heartbeat resets the running tool's silence window.
        watch.heard(&Did::Heartbeat);
        assert_eq!(watch.evaluate(watch.heard + Duration::from_secs(60), STALL_AFTER), WatchState::Active);

        // Completing the step clears foreground tracking.
        watch.heard(&step("t1", "Run single hung CI test", Some(StepKind::Command), StepStatus::Done));
        assert!(!watch.has_foreground_tool());
    }

    #[test]
    fn silent_subagent_uses_longer_thresholds_than_foreground_commands() {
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
        assert_eq!(watch.evaluate(t0 + TOOL_STALL_AFTER, STALL_AFTER), WatchState::Active);
        assert!(
            matches!(watch.evaluate(t0 + SUBAGENT_WARN_AFTER, STALL_AFTER), WatchState::Warn(w) if w.step == "Researcher")
        );
        assert!(matches!(
            watch.evaluate(t0 + SUBAGENT_STALL_AFTER, STALL_AFTER),
            WatchState::Stuck { turn: 2, ref why } if why.contains("30 minutes") && why.contains("Researcher")
        ));
    }

    #[test]
    fn unresponsive_user_steer_warns_at_45s_stalls_at_2m_and_ignores_repeated_nudges_or_metadata() {
        let mut watch = Watch::default();
        watch.began(4);
        watch.heard(&Did::Step {
            text: "Run single hung CI test".into(),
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

        assert_eq!(watch.evaluate(steered_at + Duration::from_secs(30), STALL_AFTER), WatchState::Active);
        match watch.evaluate(steered_at + STEER_WARN_AFTER, STALL_AFTER) {
            WatchState::Warn(w) => {
                assert!(w.steered);
                assert_eq!(w.step, "Run single hung CI test");
            }
            other => panic!("expected steer warning at 45s, got {other:?}"),
        }
        match watch.evaluate(steered_at + STEER_STALL_AFTER, STALL_AFTER) {
            WatchState::Stuck { turn: 4, why } => {
                assert!(why.contains("did not respond to your message"), "{why}");
                assert!(why.contains("Run single hung CI test"), "{why}");
            }
            other => panic!("expected steer stall at 2m, got {other:?}"),
        }

        // Real progress clears the steer timer.
        watch.heard(&Did::Saying("Stopping that test now".into()));
        assert!(watch.steered.is_none());
        assert_eq!(watch.evaluate(watch.heard + Duration::from_secs(30), STALL_AFTER), WatchState::Active);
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
}
