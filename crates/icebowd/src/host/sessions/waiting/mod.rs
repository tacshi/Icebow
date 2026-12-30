//! Sessions whose agent could not work: signed out, or its account turning the work down, its plan
//! ended or its usage spent. Each waits, saying why, and goes on by itself once its agent can work
//! again, as a short try outside the sessions finds: every few minutes, when a limit the agent named
//! resets, after a sign-in, and at once when a turn of that agent ends well.

mod handover;

use std::{
    sync::{Arc, MutexGuard},
    time::Duration,
};

use anyhow::Result;
use icebow_proto::{AgentQuota, Item, Paused, SessionId, SessionState};

use super::Sessions;
use crate::{
    agent::{self, Account, Out},
    host::shared::Change,
};

/// How long a waiting session's agent is left before it is tried again.
const TRY_EVERY: Duration = Duration::from_secs(10 * 60);
/// How long after a limit resets its agent is tried, so that the reset has passed.
const AFTER_RESET: Duration = Duration::from_secs(30);
/// If a rate-limit reset is at most this far away, wait for the same agent instead of handing over
/// so we keep its full context and prompt cache.
const SHORT_RESET_MS: u64 = 5 * 60 * 1000;

/// What the agent of a session that waited is told as it goes on.
const GO_ON: &str = "This is Icebow: your last turn stopped because you could not work then. You can work again \
now, so go on where you stopped.";

/// Why the session waits, in the words the person reads: what the agent said, and, when it asked
/// to be signed in, whether it is, since an account whose plan ended asks the same.
fn worded(out: Out, said: &str, name: &str, account: Option<&Account>) -> String {
    let said = said.trim().trim_end_matches('.');
    let first = match (out, account.and_then(|account| account.signed_in)) {
        (Out::Refused, Some(false)) => {
            format!("{name} is signed out on this computer. Sign in to it in Settings, under Agents.")
        }
        (Out::Refused, Some(true)) => {
            let who = account.map(|account| account.who.as_str()).filter(|who| !who.is_empty());
            let who = who.map(|who| format!(" as {who}")).unwrap_or_default();
            format!(
                "{name} turned this down (\u{201c}{said}\u{201d}), though it is signed in{who}: its plan may have \
                 ended, or no longer cover it."
            )
        }
        (Out::Refused, None) => format!(
            "{name} turned this down (\u{201c}{said}\u{201d}): it may be signed out, or its plan may have ended."
        ),
        (Out::Spent { .. }, _) => format!("{name} cannot work now: \u{201c}{said}.\u{201d}"),
    };
    format!(
        "{first} This goes on by itself once {name} can work again, or go on with another agent from the agent menu."
    )
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

/// Whether `out` warrants automatic failover (assuming the user opted in): short rate-limit resets
/// (<= 5 minutes) wait for the same agent rather than paying a lossy handover.
fn should_auto_failover(out: Out, now: u64) -> bool {
    match out {
        Out::Spent { until_ms } if until_ms > now && until_ms.saturating_sub(now) <= SHORT_RESET_MS => false,
        Out::Spent { .. } | Out::Refused => true,
    }
}

/// Checks whether a live `quota` snapshot has headroom for a paused session running `model`.
/// Returns `(can_resume, resets_at_ms)` for that model's quota pool (or overall quota when no
/// pools are reported).
fn quota_allows_model(quota: &AgentQuota, model: Option<&str>) -> (bool, u64) {
    if let Some(window) = quota.glance_window(model) {
        if window.remaining_pct == 0 || quota.spent {
            return (false, window.resets_at_ms);
        }
        return (true, 0);
    }
    if quota.is_spent() {
        return (false, quota.binding_window().map_or(0, |w| w.resets_at_ms));
    }
    (true, 0)
}

/// How long `wait_for` should sleep before checking `waiting` sessions again.
/// When every waiting session has a known future reset time, sleep until the earliest reset plus
/// `AFTER_RESET`; if any waiting session has an unknown or already-elapsed reset time, cap at
/// `TRY_EVERY` so it is not starved behind a longer-resetting pool.
fn next_wait(waiting: &[(SessionId, Paused)], now: u64) -> Duration {
    let mut earliest_future: Option<u64> = None;
    let mut has_unknown_or_due = false;
    for (_, paused) in waiting {
        match paused.until_ms.checked_sub(now) {
            Some(left) if left > 0 => {
                earliest_future = Some(earliest_future.map_or(left, |cur| cur.min(left)));
            }
            _ => has_unknown_or_due = true,
        }
    }
    match (earliest_future, has_unknown_or_due) {
        (Some(left), false) => Duration::from_millis(left) + AFTER_RESET,
        (Some(left), true) => (Duration::from_millis(left) + AFTER_RESET).min(TRY_EVERY),
        (None, _) => TRY_EVERY,
    }
}

impl Sessions {
    fn waiting(&self) -> MutexGuard<'_, std::collections::HashSet<String>> {
        self.waiting.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn clear_failover_tried(&self, session: &SessionId) {
        self.failover_tried.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(session);
    }

    fn doubting(&self) -> MutexGuard<'_, std::collections::HashSet<SessionId>> {
        self.quota_doubted.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The session's agent did finish a turn, so what its quota says can be trusted again.
    pub(super) fn trust_quota(&self, session: &SessionId) {
        self.doubting().remove(session);
    }

    pub(super) fn record_failover_tried(
        &self,
        session: &SessionId,
        choice: &str,
        name: &str,
    ) -> std::collections::HashSet<String> {
        let mut guard = self.failover_tried.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let tried = guard.entry(session.clone()).or_default();
        if !choice.is_empty() {
            tried.insert(choice.to_owned());
        }
        if !name.is_empty() {
            tried.insert(name.to_owned());
        }
        tried.clone()
    }

    /// Ends the session's turn because its agent could not work, saying why, and either hands over
    /// automatically when `auto_failover` is enabled and a healthy fallback exists, or waits for
    /// the agent to work again.
    pub(super) fn out(self: &Arc<Self>, session: &SessionId, out: Out, said: String) -> tokio::task::JoinHandle<()> {
        let origin_turn = self
            .store()
            .summary(session)
            .ok()
            .flatten()
            .map_or(1, |s| s.recovery.as_ref().map_or(s.turns.max(1), |r| r.turn));
        let choice = self.setup.choice_for(session);
        let live = self.live().get(session).map(|live| live.name.clone()).filter(|name| !name.is_empty());
        let name = live.or_else(|| self.setup.taking_by(&choice).map(|(name, _)| name)).unwrap_or_default();
        let (host, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let until_ms = match out {
                Out::Spent { until_ms } => {
                    let model = host.session_model_name(&session, &name);
                    host.setup.mark_agent_spent(&choice, model.as_deref(), until_ms);
                    until_ms
                }
                Out::Refused => {
                    // An account can have quota left and still be turned down.
                    host.doubting().insert(session.clone());
                    0
                }
            };
            let now = now_ms();
            if host.setup.auto_failover() && should_auto_failover(out, now) {
                let tried = host.record_failover_tried(&session, &choice, &name);
                if let Some((next_id, next_name)) = host.setup.next_failover_agent(&choice, &name, &tried) {
                    let moment = match out {
                        Out::Spent { .. } => format!(
                            "{name} hit its limit; automatically continued with {next_name}, told what came before"
                        ),
                        Out::Refused => format!(
                            "{name} could not work; automatically continued with {next_name}, told what came before"
                        ),
                    };
                    let active_recovery = icebow_proto::Recovery {
                        turn: origin_turn,
                        attempts: 1,
                        limit: 1,
                        why: moment.clone(),
                        retry_ms: now.saturating_add(60_000),
                        given_up: false,
                    };
                    let _ = host.asking.end_by_itself(&session, &moment, Some(&active_recovery));
                    match host.switch_agent_for_failover(&session, &next_id, moment, active_recovery) {
                        Ok(()) => return,
                        Err(why) => {
                            crate::host_log!("{} auto-failover to {next_name} failed: {why:#}", session.0);
                        }
                    }
                }
            }
            host.forget_recovery(&session);
            let account = match out {
                Out::Refused => host.setup.account(&choice).await,
                Out::Spent { .. } => None,
            };
            let why = worded(out, &said, &name, account.as_ref());
            let paused =
                Paused { agent: choice.clone(), name: name.clone(), why: why.clone(), since_ms: now, until_ms };
            if let Err(why) = host.keep_paused(&session, Some(&paused)) {
                crate::host_log!("{} was not kept as waiting for its agent: {why:#}", session.0);
            }
            let _ = host.asking.end(&session, SessionState::Stopped, &why);
            host.wait_for(name);
        })
    }

    /// Keeps what the session waits on, or that it waits no more, and says so.
    pub(super) fn keep_paused(&self, session: &SessionId, paused: Option<&Paused>) -> Result<()> {
        let event = self.store().set_paused(session, paused)?;
        self.tell(Change::Shell(event));
        Ok(())
    }

    /// The sessions that wait for their agent, oldest first: those of `name` only, when named.
    fn paused(&self, name: Option<&str>) -> Vec<(SessionId, Paused)> {
        self.store().paused_sessions(name).unwrap_or_default()
    }

    /// Waits for each agent sessions wait on, as when the host starts.
    pub(crate) fn watch_waiting(self: &Arc<Self>) {
        let mut names: Vec<String> = self.paused(None).into_iter().map(|(_, paused)| paused.name).collect();
        names.dedup();
        for name in names {
            self.wait_for(name);
        }
    }

    /// Tries the agent called `name` now and then, while sessions wait for it, and goes on with them
    /// once it works. An agent that tells its quota is asked that first, which costs no tokens: it is
    /// tried with a prompt only once it has quota left for a session that its quota alone does not
    /// answer for.
    fn wait_for(self: &Arc<Self>, name: String) {
        if !self.waiting().insert(name.clone()) {
            return;
        }
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(sessions) = host.upgrade() else { return };
                let waiting = sessions.paused(Some(&name));
                let Some((_, first)) = waiting.first() else {
                    sessions.waiting().remove(&name);
                    return;
                };
                let wait = next_wait(&waiting, now_ms());
                let (setup, choice) = (sessions.setup.clone(), first.agent.clone());
                drop(sessions);
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = setup.signed_in_again() => {}
                }
                let mut unsure = None;
                match setup.check_agent_quota(&choice).await {
                    Some(agent::QuotaOutcome::Available(quota)) => {
                        let Some(sessions) = host.upgrade() else { return };
                        let doubted = sessions.resume_from_quota(&name, &quota);
                        if doubted.is_empty() {
                            continue;
                        }
                        unsure = Some(doubted);
                    }
                    Some(agent::QuotaOutcome::SignedOut | agent::QuotaOutcome::Unavailable) => {
                        // Agent supports live quota polling; never burn real LLM tokens via
                        // `agent::works()` while signed out or transiently unreachable.
                        continue;
                    }
                    None | Some(agent::QuotaOutcome::Unsupported) => {}
                }
                let Some((_, command)) = setup.taking_by(&choice) else { continue };
                let env = setup.effective_agent_env_by(&choice);
                let Some(sessions) = host.upgrade() else { return };
                let folder = sessions.shared.home().join("probe");
                drop(sessions);
                let _ = tokio::fs::create_dir_all(&folder).await;
                match agent::works(&command, &folder, &env).await {
                    Ok(None) => {
                        if let Some(sessions) = host.upgrade() {
                            match unsure {
                                Some(mut doubted) => {
                                    let still = sessions.paused(Some(&name));
                                    doubted.retain(|session| still.iter().any(|(paused, _)| paused == session));
                                    sessions.go_on_all(&name, doubted);
                                }
                                None => sessions.go_on_with(&name),
                            }
                        }
                    }
                    Ok(Some(_)) => {}
                    Err(why) => crate::host_log!("{name} could not be tried: {why:#}"),
                }
            }
        });
    }

    fn session_model_name(&self, session: &SessionId, agent_name: &str) -> Option<String> {
        let options = self.setup.options_of(agent_name);
        let model_opt = options.iter().find(|opt| opt.category == "model" || opt.id == "model");
        let chosen = self.chosen(session, agent_name).ok().unwrap_or_default();
        let value = model_opt
            .and_then(|opt| chosen.iter().find(|(id, _)| id == &opt.id).map(|(_, val)| val.as_str()))
            .or_else(|| chosen.iter().find(|(id, _)| id == "model").map(|(_, val)| val.as_str()))
            .or_else(|| model_opt.map(|opt| opt.current.as_str()).filter(|v| !v.is_empty()))?;
        if let Some(opt) = model_opt
            && let Some(choice) = opt.choices.iter().find(|c| c.value == value)
            && !choice.name.is_empty()
        {
            return Some(choice.name.clone());
        }
        Some(value.to_owned())
    }

    /// Resumes only paused sessions whose model's quota pool actually has headroom, and updates
    /// `until_ms` for still-exhausted sessions so `wait_for` sleeps until their pool resets. A
    /// session goes on so once: if it stops again before a turn of it ends well, or its account was
    /// turned down, quota left is no sign that it can work. Gives back such sessions, for the agent
    /// itself to be tried.
    fn resume_from_quota(self: &Arc<Self>, name: &str, quota: &AgentQuota) -> Vec<SessionId> {
        let mut doubted = Vec::new();
        for (session, mut paused) in self.paused(Some(name)) {
            let model = self.session_model_name(&session, name);
            let (can_resume, resets_at_ms) = quota_allows_model(quota, model.as_deref());
            if can_resume {
                if !self.doubting().insert(session.clone()) {
                    doubted.push(session);
                    continue;
                }
                if let Err(why) = self.go_on(&session, name) {
                    crate::host_log!("{} did not go on once {name} quota recovered: {why:#}", session.0);
                }
            } else if resets_at_ms > 0 && resets_at_ms != paused.until_ms {
                paused.until_ms = resets_at_ms;
                let _ = self.keep_paused(&session, Some(&paused));
            }
        }
        doubted
    }

    /// The agent called `name` worked: each session that waited for it goes on where it stopped.
    pub(super) fn go_on_with(self: &Arc<Self>, name: &str) {
        if !self.waiting().contains(name) {
            return;
        }
        self.go_on_all(name, self.paused(Some(name)).into_iter().map(|(session, _)| session).collect());
    }

    fn go_on_all(self: &Arc<Self>, name: &str, sessions: Vec<SessionId>) {
        for session in sessions {
            if let Err(why) = self.go_on(&session, name) {
                crate::host_log!("{} did not go on once {name} could work: {why:#}", session.0);
            }
        }
    }

    /// Called when `finished_session` completed a turn on `name`: wakes paused sessions on the
    /// same agent, except when the agent exposes multiple independent model pools (e.g. Antigravity
    /// Gemini vs Claude/GPT) and a paused session belongs to a different pool that is still spent.
    pub(super) fn go_on_with_after(self: &Arc<Self>, name: &str, finished_session: &SessionId) {
        if !self.waiting().contains(name) {
            return;
        }
        let finished_model = self.session_model_name(finished_session, name);
        for (session, paused) in self.paused(Some(name)) {
            if let Some(quota) = self.setup.cached_agent_quota(&paused.agent)
                && quota.has_pools()
            {
                let paused_model = self.session_model_name(&session, name);
                let finished_pool = quota.glance_window(finished_model.as_deref()).map(|w| w.pool.as_str());
                let paused_pool = quota.glance_window(paused_model.as_deref()).map(|w| w.pool.as_str());
                if finished_pool != paused_pool && !quota_allows_model(&quota, paused_model.as_deref()).0 {
                    continue;
                }
            }
            if let Err(why) = self.go_on(&session, name) {
                crate::host_log!("{} did not go on once {name} could work: {why:#}", session.0);
            }
        }
    }

    fn go_on(self: &Arc<Self>, session: &SessionId, name: &str) -> Result<()> {
        let hops = self.store().hops(session).unwrap_or(0);
        let said = Item::Step {
            text: format!("{name} can work again, so this goes on where it stopped"),
            moment: true,
            detail: None,
        };
        match self.again(session, said, hops, None, false) {
            Ok(_) => self.ask(session, GO_ON, Vec::new(), None, None, None),
            Err(_) => self.keep_paused(session, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_waits_saying_whether_its_agent_is_signed_out_or_its_account_turned_the_work_down() {
        let signed = |signed_in, who: &str| Account { signed_in, who: who.to_owned() };
        let refused =
            |account: Option<&Account>| worded(Out::Refused, "Authentication required", "Claude Code", account);
        let out = refused(Some(&signed(Some(false), "")));
        assert!(out.starts_with("Claude Code is signed out on this computer. Sign in to it in Settings"), "{out}");
        let expired = refused(Some(&signed(Some(true), "ada@example.com \u{b7} Pro")));
        assert!(
            expired.starts_with(
                "Claude Code turned this down (\u{201c}Authentication required\u{201d}), though it is signed in as \
                 ada@example.com \u{b7} Pro: its plan may have ended"
            ),
            "{expired}"
        );
        assert!(!expired.contains("Sign in"), "a signed-in agent is not sent to sign in");
        assert!(refused(None).contains("it may be signed out, or its plan may have ended"));
        let spent = worded(Out::Spent { until_ms: 0 }, "You've hit your usage limit.", "Claude Code", None);
        assert!(
            spent.starts_with("Claude Code cannot work now: \u{201c}You've hit your usage limit.\u{201d}"),
            "{spent}"
        );
        assert!(spent.ends_with(
            "This goes on by itself once Claude Code can work again, or go on with another agent from the agent menu."
        ));
    }

    #[test]
    fn auto_failover_waits_on_short_resets_and_triggers_on_long_resets_or_refusal() {
        let now = 1_000_000_000;
        assert!(!should_auto_failover(Out::Spent { until_ms: now + 2 * 60 * 1000 }, now));
        assert!(!should_auto_failover(Out::Spent { until_ms: now + SHORT_RESET_MS }, now));
        assert!(should_auto_failover(Out::Spent { until_ms: now + SHORT_RESET_MS + 1 }, now));
        assert!(should_auto_failover(Out::Spent { until_ms: 0 }, now));
        assert!(should_auto_failover(Out::Refused, now));
    }

    #[test]
    fn quota_allows_model_separates_antigravity_model_pools() {
        let quota = AgentQuota {
            checked_ms: 1_000,
            spent: false,
            windows: vec![
                icebow_proto::QuotaWindow {
                    id: "gemini-5h".into(),
                    label: "Gemini 5h".into(),
                    remaining_pct: 80,
                    window_mins: 300,
                    resets_at_ms: 2_000_000,
                    pool: "gemini".into(),
                    models: vec!["Gemini 3.1 Pro".into(), "Gemini 3 Flash".into()],
                },
                icebow_proto::QuotaWindow {
                    id: "claude-5h".into(),
                    label: "Claude/GPT 5h".into(),
                    remaining_pct: 0,
                    window_mins: 300,
                    resets_at_ms: 5_000_000,
                    pool: "claude_gpt".into(),
                    models: vec!["Claude Opus 4.6".into(), "Claude Sonnet 4.6".into()],
                },
            ],
            ..Default::default()
        };
        assert!(quota.has_pools());
        assert_eq!(quota_allows_model(&quota, Some("Gemini 3.1 Pro (High)")), (true, 0));
        assert_eq!(quota_allows_model(&quota, Some("Claude Opus 4.6 (Thinking)")), (false, 5_000_000));
    }

    #[test]
    fn next_wait_uses_earliest_future_reset_and_caps_when_unknown() {
        let now = 1_000_000;
        let paused = |id: &str, until_ms: u64| {
            (
                SessionId(id.into()),
                Paused { agent: "agy".into(), name: "Antigravity".into(), why: String::new(), since_ms: now, until_ms },
            )
        };
        // Two known resets -> wait for the earlier one, not the later one.
        let both_known = vec![paused("a", now + 20 * 60_000), paused("b", now + 4 * 3_600_000)];
        assert_eq!(next_wait(&both_known, now), Duration::from_secs(20 * 60) + AFTER_RESET);

        // One unknown reset + one long reset -> cap at TRY_EVERY so the unknown one isn't starved.
        let mixed = vec![paused("a", 0), paused("b", now + 4 * 3_600_000)];
        assert_eq!(next_wait(&mixed, now), TRY_EVERY);

        // Only unknown reset -> TRY_EVERY.
        let unknown = vec![paused("a", 0)];
        assert_eq!(next_wait(&unknown, now), TRY_EVERY);
    }

    #[tokio::test]
    async fn a_session_goes_on_by_quota_alone_once_until_a_turn_ends_well() {
        let home = std::env::temp_dir().join(format!("icebow-quota-doubted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let terminals = Arc::new(crate::machine::terminals::Terminals::default());
        let host = crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, terminals).unwrap();
        let sessions = &host.sessions;
        let session = sessions.begin("Quota", "", &[], "agy", 0, &icebow_proto::Saying::default()).unwrap();
        let name = "Antigravity";
        let pause = || {
            let paused =
                Paused { agent: "agy".into(), name: name.into(), why: String::new(), since_ms: 1, until_ms: 0 };
            sessions.keep_paused(&session, Some(&paused)).unwrap();
        };
        let left = AgentQuota::default();

        pause();
        assert!(sessions.resume_from_quota(name, &left).is_empty(), "quota left is trusted at first");
        pause();
        assert_eq!(
            sessions.resume_from_quota(name, &left),
            std::slice::from_ref(&session),
            "it stopped again, so it is doubted"
        );
        assert_eq!(sessions.paused(Some(name)).len(), 1, "a doubted session keeps waiting");
        let spent = AgentQuota { spent: true, ..Default::default() };
        assert!(sessions.resume_from_quota(name, &spent).is_empty(), "nothing is tried while the quota is spent");
        sessions.trust_quota(&session);
        assert!(sessions.resume_from_quota(name, &left).is_empty());
        drop(host);
        let _ = std::fs::remove_dir_all(&home);
    }
}
