//! What the person said while a turn ran that ended before it was answered: whatever begins the next
//! turn, its agent is told.

use std::path::PathBuf;

use anyhow::Result;
use icebow_proto::SessionId;

use crate::{agent::is_command, host::sessions::Sessions};

/// What an agent is told before `asked`, which is not the person's own, when they said `owed` meanwhile.
pub(in crate::host::sessions) fn told_first(owed: &str, asked: &str) -> String {
    format!(
        "This is Icebow: while an earlier turn ran, the person sent the following message(s) that may not have \
         been answered yet (oldest first):\n\n{owed}\n\nAddress them if you have not already, along with what \
         follows.\n\n{asked}"
    )
}

impl Sessions {
    /// What a turn that was just begun is asked: `asked` with `files`, and what the person waits to be
    /// answered yet as `tells` has it. A command is one only alone, so its turn leaves that to the next.
    pub(in crate::host::sessions) fn with_owed(
        &self,
        session: &SessionId,
        asked: String,
        mut files: Vec<PathBuf>,
        tells: impl Fn(&str, &str) -> String,
    ) -> Result<(String, Vec<PathBuf>)> {
        let Some((owed, of_those)) = self.unanswered_user_steers(session)? else {
            return Ok((asked, files));
        };
        if is_command(&asked) {
            self.store().owe_steers(session)?;
            return Ok((asked, files));
        }
        for file in of_those {
            if !files.contains(&file) {
                files.push(file);
            }
        }
        Ok((tells(&owed, &asked), files))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::Arc,
        time::{Duration, Instant},
    };

    use icebow_proto::{CompactMode, Saying, SessionState};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;
    use crate::{
        agent::{Ask, Did, Out},
        host::{
            Host,
            sessions::{AGENT_AUTO, Busy, Live, QueueMode, compact::CompactionGuard, recover::QuietControl},
            shared::Screen,
        },
        machine::terminals::Terminals,
    };

    const LEFT: &str = "also fix the typo";

    fn says(session: &SessionId, text: &str) -> Saying {
        Saying { session: Some(session.clone()), text: text.into(), ..Saying::default() }
    }

    /// A session whose agent was told `LEFT` in its first turn, and stopped before it answered.
    fn left_waiting(name: &str) -> (PathBuf, Arc<Host>, SessionId, UnboundedReceiver<Ask>) {
        left_waiting_for(name, LEFT)
    }

    fn left_waiting_for(name: &str, left: &str) -> (PathBuf, Arc<Host>, SessionId, UnboundedReceiver<Ask>) {
        crate::host::plugins::allow_unsandboxed_plugins_on_unsupported_os();
        let home = std::env::temp_dir().join(format!("icebow-owed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host =
            Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default())).unwrap();
        let sessions = &host.sessions;
        let session = sessions.begin("Ship the search", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
        let (asks, mut told) = unbounded_channel();
        let live = Live {
            id: 7,
            name: "Claude Code".into(),
            asks,
            turn: 1,
            steers: true,
            outputs: HashMap::new(),
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: Default::default(),
            compaction: None,
            compaction_guard: CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: QuietControl::default(),
        };
        sessions.live().insert(session.clone(), live);
        sessions.send(&says(&session, left), Screen::Own).unwrap();
        assert!(matches!(told.try_recv(), Ok(Ask::Steer { turn: 1, .. })));
        (home, host, session, told)
    }

    /// The words of the turn the agent was asked for last.
    fn turn(told: &mut UnboundedReceiver<Ask>) -> String {
        let mut words = None;
        while let Ok(ask) = told.try_recv() {
            if let Ask::Turn { text, .. } = ask {
                words = Some(text);
            }
        }
        words.expect("the agent was asked for a turn")
    }

    #[tokio::test]
    async fn a_turn_that_goes_on_after_a_limit_is_told_what_was_not_answered() {
        let (home, host, session, mut told) = left_waiting("limit");
        host.sessions.out(&session, Out::Spent { until_ms: 0 }, "You have hit your limit".into()).await.unwrap();
        host.sessions.go_on_with("Claude Code");
        let words = turn(&mut told);
        assert!(words.contains(LEFT) && words.contains("You can work again"), "{words}");
        drop(host);
        let _ = std::fs::remove_dir_all(home);
    }

    #[tokio::test]
    async fn what_was_said_is_told_though_the_next_turn_has_its_words_by_chance() {
        for left in ["again", "work", "team"] {
            let (home, host, session, mut told) = left_waiting_for(&format!("short-{left}"), left);
            let sessions = &host.sessions;
            if left == "team" {
                sessions.stop(&session).unwrap();
                let team = serde_json::json!({ "team_prompt": "Lead the team", "team_moment": "Started a team" });
                sessions.try_run_held_team_prompt(&session, &team, QueueMode::Live).unwrap().unwrap();
            } else {
                sessions.out(&session, Out::Spent { until_ms: 0 }, "You have hit your limit".into()).await.unwrap();
                sessions.go_on_with("Claude Code");
            }
            let words = turn(&mut told);
            assert!(words.contains(&format!("(oldest first):\n\n{left}\n\n")), "{words}");
            drop(host);
            let _ = std::fs::remove_dir_all(home);
        }
    }

    #[tokio::test]
    async fn a_command_and_a_compaction_leave_it_to_the_turn_after_them() {
        for command in ["/review", "/compact"] {
            let (home, host, session, mut told) = left_waiting(&command[1..]);
            let sessions = &host.sessions;
            sessions.stop(&session).unwrap();
            if command == "/compact" {
                sessions.compact(&session, None, CompactMode::Auto).unwrap();
                sessions.did(&session, 7, 2, Did::CompactionDone { handoff: false });
            } else {
                sessions.send(&says(&session, command), Screen::Own).unwrap();
                assert_eq!(turn(&mut told), command, "it is a command only alone");
                sessions.did(&session, 7, 2, Did::Said("It looks fine.".into()));
                sessions.did(&session, 7, 2, Did::Finished("Done.".into()));
            }
            assert_eq!(sessions.store().summary(&session).unwrap().unwrap().state, SessionState::Done);

            sessions.send(&says(&session, "Go on"), Screen::Own).unwrap();
            let words = turn(&mut told);
            assert!(words.contains(LEFT) && words.contains("Go on"), "after {command}: {words}");

            sessions.did(&session, 7, 3, Did::Finished("The typo is gone.".into()));
            sessions.send(&says(&session, "Thanks"), Screen::Own).unwrap();
            assert_eq!(turn(&mut told), "Thanks", "what was answered is not told again");
            drop(host);
            let _ = std::fs::remove_dir_all(home);
        }
    }

    #[tokio::test]
    async fn whatever_begins_the_next_turn_tells_it_once() {
        let (home, host, session, mut told) = left_waiting("any");
        let sessions = &host.sessions;
        sessions.stop(&session).unwrap();
        sessions.resume(&session).unwrap();
        assert_eq!(turn(&mut told).matches(LEFT).count(), 1);
        sessions.stop(&session).unwrap();
        sessions.send(&says(&session, "Go on"), Screen::Own).unwrap();
        assert_eq!(turn(&mut told).matches(LEFT).count(), 1);
        sessions.stop(&session).unwrap();
        let team = serde_json::json!({ "team_prompt": "Lead the team", "team_moment": "Started a team" });
        sessions.try_run_held_team_prompt(&session, &team, QueueMode::Live).unwrap().unwrap();
        assert_eq!(turn(&mut told).matches(LEFT).count(), 1);
        drop(host);
        let _ = std::fs::remove_dir_all(home);
    }
}
