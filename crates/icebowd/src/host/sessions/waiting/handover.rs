//! A session going on with another agent: the person switches its agent, as when theirs cannot
//! work or in the middle of a turn, or its own agent could not pick up its earlier session. The
//! agent that takes it over starts afresh in its folders, told what came before.

use std::sync::Arc;

use anyhow::{Result, bail};
use icebow_proto::{Chosen, CompactionStatus, Item, Recovery, SessionId, SessionState, SessionSummary};

use super::{super::Sessions, now_ms};
use crate::host::{asking::Ended, shared::Change};

/// What the new agent is told when it goes on at once: after a tap on a paused session's continue,
/// or in place of the agent whose turn was stopped for it.
const HANDOVER_GO_ON: &str = "Continue where the previous agent stopped, carrying out the person's last request.";

/// How long the stop between two agents counts as Icebow's own, not the session's end: the new agent
/// takes over well within it.
const TAKING_OVER_MS: u64 = 60_000;

impl Sessions {
    /// Goes on with the host's agent `asked`, by its id or name, in a session that is not working.
    /// The agent before it is let go, and the earlier messages, which only it could go back to, can
    /// no longer be gone back to or forked from. When `resume` is true, starts a turn on the new
    /// agent immediately so the session continues where the previous agent stopped. The new agent
    /// begins with its options as `chosen`.
    pub(crate) fn switch_agent(
        self: &Arc<Self>,
        session: &SessionId,
        asked: &str,
        resume: bool,
        chosen: &[Chosen],
    ) -> Result<()> {
        self.switch_agent_inner(session, asked, chosen, resume, None, None)
    }

    /// Goes on with the host's agent `asked` even in the middle of a turn: the turn is stopped, and
    /// the new agent goes on with it at once. A session at rest, or whose plan waits for the person's
    /// word, only switches, as [`Self::switch_agent`] does. Whatever would refuse the switch does so
    /// before the turn stops.
    pub(crate) fn interrupt_with_agent(
        self: &Arc<Self>,
        session: &SessionId,
        asked: &str,
        resume: bool,
        chosen: &[Chosen],
    ) -> Result<()> {
        self.store().stays_here(session)?;
        let summary = self.store().summary(session)?;
        let working = summary.filter(|known| matches!(known.state, SessionState::Running | SessionState::Waiting));
        let (name, _) = self.agent_asked(asked)?;
        let Some(working) = working.filter(|_| !self.has_agent(session, &name)) else {
            return self.switch_agent(session, asked, resume, chosen);
        };
        for option in chosen {
            self.setup.offered(&name, &option.id, &option.value)?;
        }
        if self.store().pending_prepare(session)?.is_some() {
            bail!("Its folders are still being prepared: switch its agent once they are ready.")
        }
        self.agent_leaves(session)?;
        let recovery = self.end_for(session, &working, &name)?;
        let goes_on = recovery.is_some();
        self.switch_agent_inner(session, asked, chosen, resume || goes_on, None, recovery).inspect_err(|why| {
            if goes_on {
                let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
                self.forget_recovery(session);
            }
        })?;
        if !resume && !goes_on {
            // What was said meanwhile waited for the turn that ended here.
            let _ = self.release(session);
        }
        Ok(())
    }

    /// Lets go of the agent of `session`, if one is there, in the middle of its turn or not. It goes
    /// before the turn ends, so that nothing it still reports ends the turn itself and lets a queued
    /// message begin the next one with it.
    pub(in crate::host::sessions) fn agent_leaves(&self, session: &SessionId) -> Result<()> {
        if self.rewinds.all().contains_key(session) {
            bail!("This session is going back to a message. Wait for it to finish.")
        }
        let old = {
            let mut live = self.live();
            let compacting = live.get(session).and_then(|agent| agent.compaction.as_ref());
            if compacting.is_some_and(|compaction| compaction.status == CompactionStatus::InProgress) {
                bail!("It is compacting. Wait until that is done, or stop it first.")
            }
            live.remove(session)
        };
        if let Some(old) = old {
            if let Some(note) = self.unfinished(session, &old.words) {
                let _ = self.record(session, note, None);
            }
            self.let_go(session, old);
        }
        Ok(())
    }

    /// Ends the turn that `working` is in for the agent `name` to take over. Gives back the recovery
    /// the new agent goes on with that turn under, so that who follows the session waits for it; none
    /// when there is nothing to go on with yet: the turn had ended, or proposed a plan that no one has
    /// approved, which is kept for the person to answer to the new agent.
    fn end_for(&self, session: &SessionId, working: &SessionSummary, name: &str) -> Result<Option<Recovery>> {
        let why = format!("Stopped to go on with {name}.");
        let recovery = Recovery {
            turn: working.recovery.as_ref().map_or(working.turns, |earlier| earlier.turn),
            attempts: 0,
            limit: 1,
            why: why.clone(),
            retry_ms: now_ms().saturating_add(TAKING_OVER_MS),
            given_up: false,
        };
        Ok(self.end_turn_for(session, &why, Some(&recovery))?.then_some(recovery))
    }

    /// Ends the turn of `session`, whose agent is gone, for it to go on elsewhere: `why` says where, and
    /// `recovery` is what it is kept under until then. Says whether there is a turn to go on with.
    pub(in crate::host::sessions) fn end_turn_for(
        &self,
        session: &SessionId,
        why: &str,
        recovery: Option<&Recovery>,
    ) -> Result<bool> {
        let asked = self.asking.call_off(session);
        let planned = !asked.plans.is_empty();
        for text in asked.plans {
            self.record(session, Item::Proposal { text }, None)?;
        }
        if let Some(says) = asked.rests {
            self.asking.end(session, SessionState::Done, &says)?;
            return Ok(false);
        }
        if planned {
            self.asking.end(session, SessionState::Stopped, why)?;
            return Ok(false);
        }
        Ok(matches!(self.asking.end_by_itself(session, why, recovery)?, Ended::Now))
    }

    /// The name of the host's agent `asked`, by its id or name, and what a session keeps to have it.
    fn agent_asked(&self, asked: &str) -> Result<(String, String)> {
        let choice = self.setup.pin(Some(asked))?;
        let Some((name, _)) = self.setup.taking_by(&choice) else { bail!("That agent would not start on this host.") };
        Ok((name, choice))
    }

    fn has_agent(&self, session: &SessionId, name: &str) -> bool {
        self.setup.taking_for(session).is_some_and(|(before, _)| before == name)
    }

    pub(in crate::host::sessions) fn switch_agent_for_failover(
        self: &Arc<Self>,
        session: &SessionId,
        asked: &str,
        moment: String,
        recovery: Recovery,
    ) -> Result<()> {
        self.switch_agent_inner(session, asked, &[], true, Some(moment), Some(recovery))
    }

    fn switch_agent_inner(
        self: &Arc<Self>,
        session: &SessionId,
        asked: &str,
        chosen: &[Chosen],
        resume: bool,
        moment: Option<String>,
        recovery: Option<Recovery>,
    ) -> Result<()> {
        self.store().stays_here(session)?;
        let (name, choice) = self.agent_asked(asked)?;
        if self.has_agent(session, &name) {
            return chosen.iter().try_for_each(|option| self.prefer(session, &option.id, &option.value));
        }
        for option in chosen {
            self.setup.offered(&name, &option.id, &option.value)?;
        }
        let hops = self.store().hops(session)?;
        if !self.store().switch_resting_agent(session, &name, &choice, recovery.as_ref())? {
            bail!("It is working: switch its agent once it is done, or stop it first.")
        }
        let old = self.live().remove(session);
        if let Some(old) = old {
            self.let_go(session, old);
        }
        let offered = self.setup.options_of(&name);
        let preferred = self.store().preferred(session)?;
        for chosen in preferred {
            let offers = offered.iter().any(|option| {
                option.id == chosen.id && option.choices.iter().any(|choice| choice.value == chosen.value)
            });
            if !offers {
                let event = self.store().prefer(session, &chosen.id, None)?;
                if let Some(event) = event {
                    self.tell(Change::Shell(event));
                }
            }
        }
        for option in chosen {
            self.prefer(session, &option.id, &option.value)?;
        }
        self.clear_points(session)?;
        if resume {
            if let Some(mut rec) = recovery {
                rec.retry_ms = 0;
                rec.given_up = false;
                let _ = self.store().set_recovery(session, Some(&rec));
            }
            let text = moment.unwrap_or_else(|| format!("Continued with {name}, told what came before"));
            let said = Item::Step { text, moment: true, detail: None };
            self.again(session, said, hops, None, false)?;
            self.ask(session, HANDOVER_GO_ON, Vec::new(), None, None, None)
        } else {
            let event = self.store().session_changed(session)?;
            self.tell(Change::Shell(event));
            let text = moment.unwrap_or_else(|| format!("Went on with {name}, told what came before"));
            self.moment(session, &text);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_agent_clears_incompatible_preferred_options_without_deadlocking() {
        use std::{sync::mpsc, time::Duration};

        use icebow_proto::{AgentOption, OptionChoice, SessionState};

        use crate::{
            agent::{Agents, KnownAgent},
            files::forge::{ForgeConnectors, ForgeRegistry},
            host::{
                devices::Pairing, git::ci_watch::CiWatch, plugins::HostConnectors, results::Results, setup::Setup,
                shared::Shared,
            },
            machine::terminals::Terminals,
            store::Taken,
        };

        let home = std::env::temp_dir().join(format!("mf-handover-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();

        let shared = Shared::open(&home).unwrap();
        let pairing = Pairing::new(shared.clone());
        let known = |id: &str, name: &str| KnownAgent {
            id: id.into(),
            name: name.into(),
            command: vec![id.into()],
            found: true,
            listed: None,
        };
        let agents = Agents::open(&home, vec![known("quill-acp", "Quill"), known("ink-acp", "Ink")]);
        let terminals = Arc::new(Terminals::default());
        let setup = Setup::new(
            shared.clone(),
            ForgeConnectors::open(&home).unwrap(),
            HostConnectors::open(&home).unwrap(),
            pairing,
            None,
            agents,
            terminals.clone(),
        );
        let results = Results::new(shared.clone(), Vec::new());
        let ci = CiWatch::new(shared.clone(), ForgeRegistry::open(&home));
        let plugins = crate::host::open_plugins(&home, &shared).unwrap();
        let activity = crate::host::activity::Activity::new(shared.clone());
        let sessions = Sessions::open(
            shared.clone(),
            ForgeRegistry::open(&home),
            setup.clone(),
            results,
            ci,
            plugins,
            activity,
            Duration::ZERO,
            None,
            terminals,
        )
        .unwrap();

        let option = AgentOption {
            id: "model".into(),
            name: "Model".into(),
            about: String::new(),
            category: "model".into(),
            current: "large".into(),
            chosen: String::new(),
            choices: vec![OptionChoice { value: "large".into(), name: "Large".into(), about: String::new() }],
        };
        setup.keep_options("Quill", &[option]).unwrap();

        let started = shared
            .store()
            .start("Switch test", "Starting", &[], Taken { agent: "Quill", choice: "quill-acp", hops: 0 }, None)
            .unwrap();
        let icebow_proto::Event::Session { session, .. } = started else { panic!("expected session") };
        let id = session.id;
        shared.store().settle(&id, SessionState::Done, "Done.").unwrap();
        sessions.prefer(&id, "model", "large").unwrap();
        assert_eq!(shared.store().preferred(&id).unwrap().len(), 1);

        let (done, heard) = mpsc::channel();
        let switching = sessions.clone();
        let target = id.clone();
        std::thread::spawn(move || {
            let outcome = switching.switch_agent(&target, "Ink", false, &[]);
            let _ = done.send(outcome);
        });
        let outcome = heard
            .recv_timeout(Duration::from_secs(2))
            .expect("switch_agent deadlocked while clearing incompatible preferred options");
        outcome.unwrap();

        let summary = shared.store().summary(&id).unwrap().unwrap();
        assert_eq!(summary.agent, "Ink");
        assert_eq!(summary.agents, vec!["Quill", "Ink"]);
        assert!(summary.chosen.is_empty());
        assert!(shared.store().preferred(&id).unwrap().is_empty());

        // Switching back before Ink runs a turn leaves no ghost entry for Ink.
        sessions.switch_agent(&id, "Quill", false, &[]).unwrap();
        let summary = shared.store().summary(&id).unwrap().unwrap();
        assert_eq!(summary.agent, "Quill");
        assert_eq!(summary.agents, vec!["Quill"]);
        let _ = std::fs::remove_dir_all(&home);
    }
}
