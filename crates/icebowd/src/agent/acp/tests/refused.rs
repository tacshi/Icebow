//! Turns an agent cannot begin as they are asked, and what is asked just before the person stops it.

use icebow_proto::CompactionStatus::{Cancelled, Failed};

use super::{
    hosted::{Told, mode, runner},
    *,
};
use crate::agent::{CompactionEvent, dialect::Dialect};

fn opened(start: &Start) -> Session {
    let (dialect, cwd) = (Dialect::default(), std::env::temp_dir());
    Session {
        wire: Wire::test_sink(dialect),
        id: "session".into(),
        can_resume: true,
        can_reconnect_for_folders: false,
        retelling: Retelling::new(dialect, start, "session", &cwd),
        cwd,
        tokens: CallTokens::default(),
    }
}

fn no() -> Refused {
    wire::refusal(&json!({ "code": -32602, "message": "No such mode here" }))
}

fn turn(turn: u64) -> Ask {
    Ask::Turn {
        turn,
        of: None,
        text: "Look around".into(),
        files: Vec::new(),
        chosen: Vec::new(),
        origin_plugin: None,
        origin_meta: None,
    }
}

/// Has the runner do what it does by itself until nothing is left but to hear of the agent.
async fn settle(runner: &mut Runner<impl Fn(u64, Did)>) {
    while matches!(runner.doing, Doing::Idle) && runner.choosing.is_none() {
        let Some(said) = runner.waiting.pop_front() else { return };
        runner.begin(said).await.unwrap();
    }
}

fn failures(told: &Told) -> Vec<String> {
    let told = told.lock().unwrap();
    told.iter().filter_map(|did| if let Did::Failed { why, .. } = did { Some(why.clone()) } else { None }).collect()
}

#[tokio::test]
async fn a_read_only_turn_fails_when_the_agent_will_not_ask_first_and_the_next_tries_anew() {
    let (mut runner, told) = runner(false);
    runner.start.read_only = true;
    runner.options = mode("auto");
    runner.session = Some(opened(&runner.start));
    for begun in 1..=2 {
        runner.asked(turn(begun)).await.unwrap();
        settle(&mut runner).await;
        let asked = runner.choosing.as_ref().expect("it is asked to ask first").asked;
        runner.answered(asked, Err(no())).await.unwrap();
        assert!(runner.choosing.is_none(), "what it refused is not asked for over and over");
        settle(&mut runner).await;
        assert!(matches!(runner.doing, Doing::Idle), "nothing is said to an agent that may act unasked");
        let failures = failures(&told);
        assert_eq!(failures.len(), begun as usize, "{failures:?}");
        assert!(failures[0].contains("No such mode here"), "{failures:?}");
    }
}

#[tokio::test]
async fn what_an_agent_refused_while_it_was_read_only_keeps_no_later_turn_from_beginning() {
    let (mut runner, told) = runner(false);
    runner.start.read_only = true;
    runner.options = mode("auto");
    runner.session = Some(opened(&runner.start));
    runner.choose().await;
    let asked = runner.choosing.as_ref().unwrap().asked;
    runner.answered(asked, Err(no())).await.unwrap();
    runner.asked(Ask::SetReadOnly(false)).await.unwrap();
    runner.choosing = None;
    runner.asked(turn(1)).await.unwrap();
    settle(&mut runner).await;
    assert!(matches!(runner.doing, Doing::Prompted { .. }));
    assert_eq!(failures(&told), Vec::<String>::new());
}

#[tokio::test]
async fn a_read_only_session_is_not_compacted_by_an_agent_that_will_not_ask_first() {
    for mode_of in [CompactMode::Auto, CompactMode::FreshHandoff] {
        let (mut runner, told) = runner(false);
        runner.start.read_only = true;
        runner.options = mode("auto");
        runner.session = Some(opened(&runner.start));
        for turn in 1..3 {
            let compaction_id = format!("c{turn}");
            let asked = Ask::Compact { turn, compaction_id, instructions: None, mode: mode_of, chosen: Vec::new() };
            runner.asked(asked).await.unwrap();
            let asked = runner.choosing.as_ref().expect("it is asked to ask first, each time").asked;
            runner.answered(asked, Err(no())).await.unwrap();
            let (turn, id, instructions, mode) = runner.pending_compact.take().unwrap();
            runner.compact(turn, id, instructions, mode).await.unwrap();
            assert!(matches!(runner.doing, Doing::Idle), "nothing is said to an agent that may act unasked");
        }
        let told = told.lock().unwrap();
        let failed = |did: &&Did| {
            matches!(did, Did::Compaction(CompactionEvent { status: Failed, error: Some(why), .. })
                if why.contains("No such mode here"))
        };
        assert_eq!(told.iter().filter(failed).count(), 2, "{told:?}");
        assert!(matches!(told.last(), Some(Did::CompactionDone { handoff: false })), "{told:?}");
    }
}

#[tokio::test]
async fn a_handoff_that_is_called_off_is_told_as_one() {
    let (mut runner, told) = runner(false);
    runner.pending_compact = Some((4, "c".into(), None, CompactMode::FreshHandoff));
    runner.asked(Ask::Stop).await.unwrap();
    let handoff = |did: &Did| {
        matches!(
            did,
            Did::Compaction(CompactionEvent { trigger: CompactionTrigger::HostHandoff, status: Cancelled, .. })
        )
    };
    assert!(told.lock().unwrap().iter().any(handoff));
}

#[tokio::test]
async fn a_compaction_that_waited_for_an_option_is_called_off_with_the_rest() {
    let (mut runner, told) = runner(false);
    runner.options = mode("auto");
    runner.session = Some(opened(&runner.start));
    let chosen = vec![("mode".to_owned(), "default".to_owned())];
    runner.asked(Ask::Choose(chosen.clone())).await.unwrap();
    assert!(runner.choosing.is_some());
    let mode = CompactMode::Auto;
    runner.asked(Ask::Compact { turn: 4, compaction_id: "c".into(), instructions: None, mode, chosen }).await.unwrap();
    assert!(runner.pending_compact.is_some());
    runner.asked(Ask::Stop).await.unwrap();
    assert!(runner.pending_compact.is_none(), "it does not begin once the person stopped it");
    let told = told.lock().unwrap();
    let cancelled = |did: &Did| matches!(did, Did::Compaction(CompactionEvent { status: Cancelled, .. }));
    assert!(told.iter().any(cancelled), "{told:?}");
    assert!(matches!(told.last(), Some(Did::Stopped)), "{told:?}");
}
