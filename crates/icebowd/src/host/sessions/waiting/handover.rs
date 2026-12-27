//! A session going on with another agent: the person switches its agent, as when theirs cannot
//! work, or its own agent could not pick up its earlier session. The agent that takes it over
//! starts afresh in its folders, told what came before.

use std::sync::Arc;

use anyhow::{Result, bail};
use icebow_proto::{Item, Recovery, SessionId};

use super::super::{Ask, Sessions};
use crate::host::shared::Change;

/// What the new agent is told when the person taps one-tap continue from a paused session.
const HANDOVER_GO_ON: &str = "Continue where the previous agent stopped, carrying out the person's last request.";

impl Sessions {
    /// Goes on with the host's agent `asked`, by its id or name, in a session that is not working.
    /// The agent before it is let go, and the earlier messages, which only it could go back to, can
    /// no longer be gone back to or forked from. When `resume` is true, starts a turn on the new
    /// agent immediately so the session continues where the previous agent stopped.
    pub(crate) fn switch_agent(self: &Arc<Self>, session: &SessionId, asked: &str, resume: bool) -> Result<()> {
        self.switch_agent_inner(session, asked, resume, None, None)
    }

    pub(in crate::host::sessions) fn switch_agent_for_failover(
        self: &Arc<Self>,
        session: &SessionId,
        asked: &str,
        moment: String,
        recovery: Recovery,
    ) -> Result<()> {
        self.switch_agent_inner(session, asked, true, Some(moment), Some(recovery))
    }

    fn switch_agent_inner(
        self: &Arc<Self>,
        session: &SessionId,
        asked: &str,
        resume: bool,
        moment: Option<String>,
        failover_recovery: Option<Recovery>,
    ) -> Result<()> {
        let choice = self.setup.pin(Some(asked))?;
        let Some((name, _)) = self.setup.taking_by(&choice) else { bail!("That agent would not start on this host.") };
        let before = self.setup.taking_for(session).map(|(name, _)| name).unwrap_or_default();
        if before == name {
            return Ok(());
        }
        let hops = self.store().hops(session)?;
        if !self.store().switch_resting_agent(session, &name, &choice)? {
            bail!("It is working: switch its agent once it is done, or stop it first.")
        }
        if failover_recovery.is_none() {
            self.forget_recovery(session);
        }
        let old_live = self.live().remove(session);
        if let Some(old) = old_live {
            let _ = old.asks.send(Ask::Stop);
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
        self.clear_points(session)?;
        if resume {
            if let Some(mut rec) = failover_recovery {
                rec.retry_ms = 0;
                rec.given_up = false;
                let _ = self.store().set_recovery(session, Some(&rec));
            }
            let text = moment.unwrap_or_else(|| format!("Continued with {name}, told what came before"));
            let said = Item::Step { text, moment: true, detail: None };
            self.again(session, said, hops, None, false)?;
            self.ask(session, HANDOVER_GO_ON, Vec::new(), None, None)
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
            let outcome = switching.switch_agent(&target, "Ink", false);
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
        sessions.switch_agent(&id, "Quill", false).unwrap();
        let summary = shared.store().summary(&id).unwrap().unwrap();
        assert_eq!(summary.agent, "Quill");
        assert_eq!(summary.agents, vec!["Quill"]);
        let _ = std::fs::remove_dir_all(&home);
    }
}
