//! A session going on with another agent: the person switches its agent, as when theirs cannot
//! work, or its own agent could not pick up its earlier session. The agent that takes it over
//! starts afresh in its folders, told what came before.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use alton_proto::{CompactionStatus, HandedFile, Item, SessionId};
use anyhow::{Result, bail};

use super::Sessions;
use crate::{agent::Before, attached, host::shared::Change, store::Timed};

/// The most of what came before an agent taking a session over is told, the latest kept.
const MOST: usize = 24_000;
/// The most of a compaction summary carried into a handover prompt.
const MOST_SUMMARY: usize = 12_000;
/// The most of one message of the agent's it is told.
const MOST_SAID: usize = 4_000;
/// The most of one message of the person's it is told.
const MOST_ASKED: usize = 8_000;
/// The most prior attached files carried along with the handover prompt, the latest kept.
const MOST_FILES: usize = 8;
/// What the new agent is told when the person taps one-tap continue from a paused session.
const HANDOVER_GO_ON: &str = "Continue where the previous agent stopped, carrying out the person's last request.";

/// The session's first request, kept on the session row rather than in `items`.
pub(super) struct Opening {
    pub text: String,
    pub files: Vec<HandedFile>,
}

fn cut(text: &str, most: usize) -> String {
    let kept: String = text.chars().take(most).collect();
    if kept.len() < text.len() { format!("{}\n[\u{2026} the rest is left out]", kept.trim_end()) } else { kept }
}

fn resolve_file(home: &Path, file: &HandedFile) -> Option<PathBuf> {
    if !file.place.is_empty() {
        let path = PathBuf::from(&file.place);
        return path.exists().then_some(path);
    }
    attached::kept_file(home, &file.at, &file.name)
}

fn person_entry(home: &Path, text: &str, files: &[HandedFile]) -> Option<(String, Vec<PathBuf>)> {
    let paths: Vec<PathBuf> = files.iter().filter_map(|file| resolve_file(home, file)).collect();
    let body = cut(text.trim(), MOST_ASKED);
    if body.is_empty() && paths.is_empty() {
        return None;
    }
    let mut entry =
        if body.is_empty() { String::from("The person attached:") } else { format!("The person said:\n{body}") };
    for path in &paths {
        entry.push_str("\nAttached: ");
        entry.push_str(&path.to_string_lossy());
    }
    Some((entry, paths))
}

/// What came before in a session, for an agent that takes it over: when the session has a
/// completed compaction with a non-empty summary, anchors on that summary and includes only the
/// conversation after it; otherwise includes the opening request and prior messages, oldest first,
/// excluding `now` (what the person says as it takes over). `None` when nothing came before.
pub(super) fn told(
    home: &Path,
    opening: Option<Opening>,
    conversation: Vec<Timed>,
    now: Option<u64>,
) -> Option<Before> {
    let entries: Vec<Timed> = conversation.into_iter().filter(|timed| Some(timed.seq.0) != now).collect();
    let compacted_at = entries.iter().rposition(|timed| {
        matches!(
            &timed.item,
            Item::Compacted { status: CompactionStatus::Completed, summary, .. } if !summary.trim().is_empty()
        )
    });
    let mut said: Vec<(String, Vec<PathBuf>)> = Vec::new();
    let tail = if let Some(at) = compacted_at {
        if let Item::Compacted { summary, .. } = &entries[at].item {
            said.push((
                format!("Summary of earlier work (from session compaction):\n{}", cut(summary.trim(), MOST_SUMMARY)),
                Vec::new(),
            ));
        }
        &entries[at + 1..]
    } else {
        if let Some(opening) = opening
            && let Some(entry) = person_entry(home, &opening.text, &opening.files)
        {
            said.push(entry);
        }
        &entries[..]
    };
    for timed in tail {
        match &timed.item {
            Item::Said { text, about, files, .. } => {
                let asked = attached::asked_about(about, text.trim());
                if let Some(entry) = person_entry(home, &asked, files) {
                    said.push(entry);
                }
            }
            Item::Note { text } if !text.trim().is_empty() => {
                said.push((format!("Its agent noted:\n{}", cut(text.trim(), MOST_SAID)), Vec::new()))
            }
            Item::Message { text, .. } if !text.trim().is_empty() => {
                said.push((format!("Its agent answered:\n{}", cut(text.trim(), MOST_SAID)), Vec::new()))
            }
            Item::Proposal { text } if !text.trim().is_empty() => {
                said.push((format!("Its agent proposed this plan:\n{}", cut(text.trim(), MOST_SAID)), Vec::new()))
            }
            _ => {}
        }
    }
    let mut size = 0;
    let mut latest: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for one in said.into_iter().rev() {
        size += one.0.len() + 2;
        if size > MOST && !latest.is_empty() {
            break;
        }
        latest.push(one);
    }
    if latest.is_empty() {
        return None;
    }
    let mut told = String::from(
        "This is Alton: you are taking over a session the person began with another agent, or in an earlier \
         session of yours that you cannot see. Its work so far is in the folders you are in. What came before, \
         oldest first:",
    );
    let mut files: Vec<PathBuf> = Vec::new();
    for (one, attached) in latest.into_iter().rev() {
        told.push_str("\n\n");
        told.push_str(&one);
        for path in attached {
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }
    if files.len() > MOST_FILES {
        let drop_count = files.len() - MOST_FILES;
        files.drain(..drop_count);
    }
    told.push_str("\n\nGo on from there with what the person says now:");
    Some(Before { text: told, files })
}

impl Sessions {
    /// Goes on with the host's agent `asked`, by its id or name, in a session that is not working.
    /// The agent before it is let go, and the earlier messages, which only it could go back to, can
    /// no longer be gone back to or forked from. When `resume` is true, starts a turn on the new
    /// agent immediately so the session continues where the previous agent stopped.
    pub(crate) fn switch_agent(self: &Arc<Self>, session: &SessionId, asked: &str, resume: bool) -> Result<()> {
        self.switch_agent_with_moment(session, asked, resume, None)
    }

    pub(super) fn switch_agent_with_moment(
        self: &Arc<Self>,
        session: &SessionId,
        asked: &str,
        resume: bool,
        moment: Option<String>,
    ) -> Result<()> {
        let choice = self.setup.pin(Some(asked))?;
        let Some((name, _)) = self.setup.taking_by(&choice) else { bail!("That agent would not start on this host.") };
        let before = self.setup.taking_for(session).map(|(name, _)| name).unwrap_or_default();
        if before == name {
            return Ok(());
        }
        if !self.store().switch_resting_agent(session, &name, &choice)? {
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
        self.clear_points(session)?;
        let event = self.store().session_changed(session)?;
        self.tell(Change::Shell(event));
        if resume {
            let text = moment.unwrap_or_else(|| format!("Continued with {name}, told what came before"));
            let said = Item::Step { text, moment: true, detail: None };
            self.again(session, said, 0, None)?;
            self.ask(session, HANDOVER_GO_ON, Vec::new(), None, None)
        } else {
            let text = moment.unwrap_or_else(|| format!("Went on with {name}, told what came before"));
            self.moment(session, &text);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use alton_proto::Seq;

    use super::*;

    fn timed(seq: u64, item: Item) -> Timed {
        Timed { seq: Seq(seq), at: 0, item }
    }

    fn said(text: &str) -> Item {
        Item::Said { delivery: None, text: text.to_owned(), about: Vec::new(), from: None, files: Vec::new() }
    }

    #[test]
    fn an_agent_taking_a_session_over_is_told_what_was_said_and_answered_but_not_what_is_said_now() {
        let home = Path::new("/nonexistent");
        let opening = Opening { text: "Support displaying this file".into(), files: Vec::new() };
        let conversation = vec![
            timed(1, said("Fix the flaky test")),
            timed(2, Item::Step { text: "Ran the tests".into(), moment: false, detail: None }),
            timed(3, Item::Note { text: "Looking at the race condition.".into() }),
            timed(4, Item::Message { text: "It was a race; fixed.".into(), turn: 1 }),
            timed(5, said("Now open a PR")),
        ];
        let brief = told(home, Some(opening), conversation.clone(), Some(5)).unwrap();
        assert!(
            brief.text.contains(
                "The person said:\nSupport displaying this file\n\nThe person said:\nFix the flaky test\n\n\
                 Its agent noted:\nLooking at the race condition.\n\nIts agent answered:\nIt was a race; fixed."
            ),
            "{}",
            brief.text
        );
        assert!(!brief.text.contains("Now open a PR") && !brief.text.contains("Ran the tests"), "{}", brief.text);
        assert!(
            told(home, None, conversation, None).unwrap().text.contains("Now open a PR"),
            "a request it stopped on is told"
        );
        assert_eq!(
            told(home, None, vec![timed(1, said("Only this"))], Some(1)),
            None,
            "nothing came before a first request"
        );
    }

    #[test]
    fn handover_anchors_on_latest_completed_compaction_summary_and_skips_earlier_messages() {
        let home = Path::new("/nonexistent");
        let opening = Opening { text: "Very old opening request".into(), files: Vec::new() };
        let conversation = vec![
            timed(1, said("Old turn before compaction")),
            timed(2, Item::Message { text: "Old answer before compaction".into(), turn: 1 }),
            timed(
                3,
                Item::Compacted {
                    id: "c-1".into(),
                    status: CompactionStatus::Completed,
                    trigger: alton_proto::CompactionTrigger::HostHandoff,
                    before_tokens: Some(150_000),
                    after_tokens: Some(25_000),
                    summary: "Goal: fix tide parser. Edited src/tides.rs.".into(),
                    error: None,
                },
            ),
            timed(4, said("Now add unit tests")),
            timed(5, Item::Message { text: "Added parser tests.".into(), turn: 2 }),
            timed(6, said("Open a PR")),
        ];
        let brief = told(home, Some(opening), conversation, Some(6)).unwrap();
        assert!(brief.text.contains("Summary of earlier work (from session compaction):"), "{}", brief.text);
        assert!(brief.text.contains("Goal: fix tide parser. Edited src/tides.rs."), "{}", brief.text);
        assert!(brief.text.contains("The person said:\nNow add unit tests"), "{}", brief.text);
        assert!(brief.text.contains("Its agent answered:\nAdded parser tests."), "{}", brief.text);
        assert!(!brief.text.contains("Very old opening request"), "{}", brief.text);
        assert!(!brief.text.contains("Old turn before compaction"), "{}", brief.text);
        assert!(!brief.text.contains("Open a PR"), "{}", brief.text);
    }

    #[test]
    fn switching_after_an_unanswered_first_turn_still_brings_the_opening_prompt_and_attachments() {
        let home = std::env::temp_dir().join(format!("mf-handover-opening-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dir = home.join("attached").join("0123456789abcdef");
        std::fs::create_dir_all(&dir).unwrap();
        let shot = dir.join("Pasted image.png");
        std::fs::write(&shot, b"png").unwrap();

        let file = HandedFile {
            name: "Pasted image.png".into(),
            bytes: 3,
            at: "0123456789abcdef".into(),
            place: String::new(),
        };
        let opening = Opening { text: "Support displaying this file of agy".into(), files: vec![file] };
        let conversation = vec![
            timed(1, Item::Step { text: "Attached Pasted image.png".into(), moment: true, detail: None }),
            timed(
                2,
                Item::Step {
                    text: "Went on with Antigravity, told what came before".into(),
                    moment: true,
                    detail: None,
                },
            ),
            timed(3, said("continue")),
        ];
        let brief = told(&home, Some(opening), conversation, Some(3)).unwrap();
        assert!(brief.text.contains("The person said:\nSupport displaying this file of agy"), "{}", brief.text);
        assert!(brief.text.contains(&shot.to_string_lossy().into_owned()), "{}", brief.text);
        assert!(!brief.text.contains("continue"), "{}", brief.text);
        assert_eq!(brief.files, vec![shot]);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn quote_only_replies_are_carried_over_in_handover() {
        let home = Path::new("/nonexistent");
        let quote = alton_proto::Quote { words: "Use a cache".into(), reply: "Keep it bounded".into() };
        let conversation = vec![
            timed(
                1,
                Item::Said { delivery: None, text: String::new(), about: vec![quote], from: None, files: Vec::new() },
            ),
            timed(2, said("continue")),
        ];
        let brief = told(home, None, conversation, Some(2)).unwrap();
        assert!(brief.text.contains("> Use a cache") && brief.text.contains("Keep it bounded"), "{}", brief.text);
        assert!(!brief.text.contains("continue"), "{}", brief.text);
    }

    #[test]
    fn a_long_session_is_told_from_its_latest_messages() {
        let home = Path::new("/nonexistent");
        let long = "word ".repeat(1_000);
        let conversation: Vec<Timed> =
            (1..=40).map(|seq| timed(seq, Item::Message { text: format!("{seq} {long}"), turn: seq })).collect();
        let brief = told(home, None, conversation, None).unwrap();
        assert!(brief.text.len() < MOST + 1_000, "{}", brief.text.len());
        assert!(brief.text.contains("40 word") && !brief.text.contains("\n1 word"), "the latest are kept");
    }

    #[test]
    fn switch_agent_clears_incompatible_preferred_options_without_deadlocking() {
        use std::{sync::mpsc, time::Duration};

        use alton_proto::{AgentOption, OptionChoice, SessionState};

        use crate::{
            agent::{Agents, KnownAgent},
            host::{git::ci_watch::CiWatch, pairing::Pairing, results::Results, setup::Setup, shared::Shared},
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
        let plugins = crate::host::open_plugins(&home, &shared).unwrap();
        let activity = crate::host::activity::Activity::new(shared.clone());
        let sessions = Sessions::open(
            shared.clone(),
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
        let alton_proto::Event::Session { session, .. } = started else { panic!("expected session") };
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
