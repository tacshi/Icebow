//! A session going on with another agent: the person switches its agent, as when theirs cannot
//! work, or its own agent could not pick up its earlier session. The agent that takes it over
//! starts afresh in its folders, told what came before.

use std::sync::Arc;

use anyhow::{Result, bail};
use gannet_proto::{Item, Point, SessionId};
use rusqlite::params;

use super::{
    Sessions,
    waiting::{kept, row},
};
use crate::{host::shared::Change, store::Timed};

/// The most of what came before an agent taking a session over is told, the latest kept.
const MOST: usize = 24_000;
/// The most of one message of the agent's it is told.
const MOST_SAID: usize = 4_000;

/// What came before in a session, for an agent that takes it over: what the person said and the
/// agent answered, oldest first, but for `now`, what the person says as it takes over. `None` when
/// nothing came before.
pub(super) fn told(conversation: Vec<Timed>, now: Option<u64>) -> Option<String> {
    let cut = |text: &str, most: usize| -> String {
        let kept: String = text.chars().take(most).collect();
        if kept.len() < text.len() { format!("{}\n[\u{2026} the rest is left out]", kept.trim_end()) } else { kept }
    };
    let mut said: Vec<String> = Vec::new();
    for timed in conversation.into_iter().filter(|timed| Some(timed.seq.0) != now) {
        match timed.item {
            Item::Said { text, .. } if !text.trim().is_empty() => {
                said.push(format!("The person said:\n{}", text.trim()))
            }
            Item::Message { text, .. } => said.push(format!("Its agent answered:\n{}", cut(text.trim(), MOST_SAID))),
            Item::Proposal { text } => {
                said.push(format!("Its agent proposed this plan:\n{}", cut(text.trim(), MOST_SAID)))
            }
            _ => {}
        }
    }
    let mut size = 0;
    let latest: Vec<String> = said
        .into_iter()
        .rev()
        .take_while(|one| {
            size += one.len() + 2;
            size <= MOST
        })
        .collect();
    if latest.is_empty() {
        return None;
    }
    let mut told = String::from(
        "This is Gannet: you are taking over a session the person began with another agent, or in an earlier \
         session of yours that you cannot see. Its work so far is in the folders you are in. What came before, \
         oldest first:",
    );
    for one in latest.into_iter().rev() {
        told.push_str("\n\n");
        told.push_str(&one);
    }
    told.push_str("\n\nGo on from there with what the person says now:");
    Some(told)
}

impl Sessions {
    /// Goes on with the host's agent `asked`, by its id or name, in a session that is not working.
    /// The agent before it is let go, and the earlier messages, which only it could go back to, can
    /// no longer be gone back to or forked from.
    pub(crate) fn switch_agent(self: &Arc<Self>, session: &SessionId, asked: &str) -> Result<()> {
        let choice = self.setup.pin(Some(asked))?;
        let Some((name, _)) = self.setup.taking_by(&choice) else { bail!("That agent would not start on this host.") };
        let before = self.setup.taking_for(session).map(|(name, _)| name).unwrap_or_default();
        if before == name {
            return Ok(());
        }
        let switched = kept(self.shared.home())?.execute(
            "UPDATE sessions SET agent = ?2, agent_choice = ?3, agent_session = NULL, forks = 0, paused = NULL
             WHERE id = ?1 AND state IN ('done', 'stopped')",
            params![row(session)?, name, choice],
        )?;
        if switched == 0 {
            bail!("It is working: switch its agent once it is done, or stop it first.")
        }
        drop(self.live().remove(session));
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
        let gone = Point { cursor: String::new(), fork: false, rewind: false };
        let points: Vec<u64> = self
            .store()
            .items_after(session, None)?
            .into_iter()
            .filter_map(|timed| match timed.item {
                Item::Point { of, point } if point.fork || point.rewind => Some(of),
                _ => None,
            })
            .collect();
        for of in points {
            let marked = self.store().mark_point(session, of, &gone)?;
            if let Some((timed, event)) = marked {
                self.tell(Change::Item { session: session.clone(), timed });
                self.tell(Change::Shell(event));
            }
        }
        self.moment(session, &format!("Went on with {name}, told what came before"));
        let event = self.store().session_changed(session)?;
        self.tell(Change::Shell(event));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use gannet_proto::Seq;

    use super::*;

    fn timed(seq: u64, item: Item) -> Timed {
        Timed { seq: Seq(seq), at: 0, item }
    }

    fn said(text: &str) -> Item {
        Item::Said { delivery: None, text: text.to_owned(), about: Vec::new(), from: None, files: Vec::new() }
    }

    #[test]
    fn an_agent_taking_a_session_over_is_told_what_was_said_and_answered_but_not_what_is_said_now() {
        let conversation = vec![
            timed(1, said("Fix the flaky test")),
            timed(2, Item::Step { text: "Ran the tests".into(), moment: false }),
            timed(3, Item::Message { text: "It was a race; fixed.".into(), turn: 1 }),
            timed(4, said("Now open a PR")),
        ];
        let brief = told(conversation.clone(), Some(4)).unwrap();
        assert!(
            brief.contains("The person said:\nFix the flaky test\n\nIts agent answered:\nIt was a race; fixed."),
            "{brief}"
        );
        assert!(!brief.contains("Now open a PR") && !brief.contains("Ran the tests"), "{brief}");
        assert!(told(conversation, None).unwrap().contains("Now open a PR"), "a request it stopped on is told");
        assert_eq!(told(vec![timed(1, said("Only this"))], Some(1)), None, "nothing came before a first request");
    }

    #[test]
    fn a_long_session_is_told_from_its_latest_messages() {
        let long = "word ".repeat(1_000);
        let conversation: Vec<Timed> =
            (1..=40).map(|seq| timed(seq, Item::Message { text: format!("{seq} {long}"), turn: seq })).collect();
        let brief = told(conversation, None).unwrap();
        assert!(brief.len() < MOST + 1_000, "{}", brief.len());
        assert!(brief.contains("40 word") && !brief.contains("\n1 word"), "the latest are kept");
    }

    #[test]
    fn switch_agent_clears_incompatible_preferred_options_without_deadlocking() {
        use std::{sync::mpsc, time::Duration};

        use gannet_proto::{AgentOption, OptionChoice, SessionState};

        use crate::{
            agent::{Agents, KnownAgent},
            host::{ci_watch::CiWatch, pairing::Pairing, results::Results, setup::Setup, shared::Shared},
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
        let setup = Setup::new(shared.clone(), pairing, None, agents, terminals.clone());
        let results = Results::new(shared.clone(), Vec::new());
        let ci = CiWatch::new(shared.clone());
        let sessions =
            Sessions::open(shared.clone(), setup.clone(), results, ci, Duration::ZERO, None, terminals).unwrap();

        let option = AgentOption {
            id: "model".into(),
            name: "Model".into(),
            about: String::new(),
            current: "large".into(),
            chosen: String::new(),
            choices: vec![OptionChoice { value: "large".into(), name: "Large".into(), about: String::new() }],
        };
        setup.keep_options("Quill", &[option]).unwrap();

        let started = shared
            .store()
            .start("Switch test", "Starting", &[], Taken { agent: "Quill", choice: "quill-acp", hops: 0 })
            .unwrap();
        let gannet_proto::Event::Session { session, .. } = started else { panic!("expected session") };
        let id = session.id;
        shared.store().settle(&id, SessionState::Done, "Done.").unwrap();
        sessions.prefer(&id, "model", "large").unwrap();
        assert_eq!(shared.store().preferred(&id).unwrap().len(), 1);

        let (done, heard) = mpsc::channel();
        let switching = sessions.clone();
        let target = id.clone();
        std::thread::spawn(move || {
            let outcome = switching.switch_agent(&target, "Ink");
            let _ = done.send(outcome);
        });
        let outcome = heard
            .recv_timeout(Duration::from_secs(2))
            .expect("switch_agent deadlocked while clearing incompatible preferred options");
        outcome.unwrap();

        let summary = shared.store().summary(&id).unwrap().unwrap();
        assert_eq!(summary.agent, "Ink");
        assert!(summary.chosen.is_empty());
        assert!(shared.store().preferred(&id).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
