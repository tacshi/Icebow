//! Sessions whose agent could not work: signed out, or its account turning the work down, its plan
//! ended or its usage spent. Each waits, saying why, and goes on by itself once its agent can work
//! again, as a short try outside the sessions finds: every few minutes, when a limit the agent named
//! resets, after a sign-in, and at once when a turn of that agent ends well.

use std::{
    path::Path,
    sync::{Arc, MutexGuard},
    time::Duration,
};

use alton_proto::{Item, Paused, SessionId, SessionState};
use anyhow::{Context, Result};
use rusqlite::{Connection, params};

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
const GO_ON: &str = "This is Alton: your last turn stopped because you could not work then. You can work again \
now, so go on where you stopped.";

/// The host's own way into its store, for what sessions wait on, beside the store's.
pub(super) fn kept(home: &Path) -> Result<Connection> {
    let db = Connection::open(home.join("state.sqlite"))?;
    db.pragma_update(None, "busy_timeout", 5000)?;
    Ok(db)
}

pub(super) fn row(session: &SessionId) -> Result<i64> {
    session.0.strip_prefix('w').and_then(|n| n.parse().ok()).with_context(|| format!("no session {}", session.0))
}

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

impl Sessions {
    fn waiting(&self) -> MutexGuard<'_, std::collections::HashSet<String>> {
        self.waiting.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn clear_failover_tried(&self, session: &SessionId) {
        self.failover_tried.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(session);
    }

    fn record_failover_tried(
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
    pub(super) fn out(self: &Arc<Self>, session: &SessionId, out: Out, said: String) {
        let choice = self.setup.choice_for(session);
        let live = self.live().get(session).map(|live| live.name.clone()).filter(|name| !name.is_empty());
        let name = live.or_else(|| self.setup.taking_by(&choice).map(|(name, _)| name)).unwrap_or_default();
        let (host, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let until_ms = match out {
                Out::Spent { until_ms } => {
                    host.setup.mark_agent_spent(&choice, until_ms);
                    until_ms
                }
                Out::Refused => 0,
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
                    let _ = host.asking.end(&session, SessionState::Stopped, &moment);
                    match host.switch_agent_with_moment(&session, &next_id, true, Some(moment)) {
                        Ok(()) => return,
                        Err(why) => {
                            crate::host_log!("{} auto-failover to {next_name} failed: {why:#}", session.0);
                        }
                    }
                }
            }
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
        });
    }

    /// Keeps what the session waits on, or that it waits no more, and says so.
    pub(super) fn keep_paused(&self, session: &SessionId, paused: Option<&Paused>) -> Result<()> {
        let paused = paused.map(serde_json::to_string).transpose()?;
        kept(self.shared.home())?
            .execute("UPDATE sessions SET paused = ?2 WHERE id = ?1", params![row(session)?, paused])?;
        let event = self.store().session_changed(session)?;
        self.tell(Change::Shell(event));
        Ok(())
    }

    /// The sessions that wait for their agent, oldest first: those of `name` only, when named.
    fn paused(&self, name: Option<&str>) -> Vec<(SessionId, Paused)> {
        let read = || -> Result<Vec<(SessionId, Paused)>> {
            let db = kept(self.shared.home())?;
            let mut asked = db.prepare(
                "SELECT id, paused FROM sessions WHERE paused IS NOT NULL AND archived = 0 ORDER BY updated_ms",
            )?;
            let rows = asked.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
            let read = rows.filter_map(|row| {
                let (id, paused) = row.ok()?;
                Some((SessionId(format!("w{id}")), serde_json::from_str::<Paused>(&paused).ok()?))
            });
            Ok(read.filter(|(_, paused)| name.is_none_or(|name| paused.name == name)).collect())
        };
        read().unwrap_or_default()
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
    /// once it works.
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
                let until = waiting.iter().map(|(_, paused)| paused.until_ms).max().unwrap_or_default();
                let wait = match until.checked_sub(now_ms()) {
                    Some(left) if left > 0 => Duration::from_millis(left) + AFTER_RESET,
                    _ => TRY_EVERY,
                };
                let (setup, choice) = (sessions.setup.clone(), first.agent.clone());
                drop(sessions);
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = setup.signed_in_again() => {}
                }
                let Some((_, command)) = setup.taking_by(&choice) else { continue };
                let Some(sessions) = host.upgrade() else { return };
                let folder = sessions.shared.home().join("probe");
                drop(sessions);
                let _ = tokio::fs::create_dir_all(&folder).await;
                match agent::works(&command, &folder).await {
                    Ok(None) => {
                        if let Some(sessions) = host.upgrade() {
                            sessions.go_on_with(&name);
                        }
                    }
                    Ok(Some(_)) => {}
                    Err(why) => crate::host_log!("{name} could not be tried: {why:#}"),
                }
            }
        });
    }

    /// The agent called `name` worked: each session that waited for it goes on where it stopped.
    pub(super) fn go_on_with(self: &Arc<Self>, name: &str) {
        if !self.waiting().contains(name) {
            return;
        }
        for (session, _) in self.paused(Some(name)) {
            if let Err(why) = self.go_on(&session, name) {
                crate::host_log!("{} did not go on once {name} could work: {why:#}", session.0);
            }
        }
    }

    fn go_on(self: &Arc<Self>, session: &SessionId, name: &str) -> Result<()> {
        let said =
            Item::Step { text: format!("{name} can work again, so this goes on where it stopped"), moment: true };
        match self.again(session, said, 0, None) {
            Ok(_) => self.ask(session, GO_ON, Vec::new(), None),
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
}
