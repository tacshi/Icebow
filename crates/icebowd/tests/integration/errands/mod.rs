mod detached;
mod settings;

use crate::common;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::Duration,
};

use common::{Person, connected, device, home, scripted_agent, sessions_when, until};
use icebow_client::{By, Client, Update};
use icebow_proto::{Asker, Call, Request, Saying, SessionId, SessionState, SessionSummary, StartMode, TeamTaskStatus};
use icebowd::{Config, KnownAgent, Program, Running};

fn first_is(state: SessionState) -> impl Fn(&[SessionSummary]) -> bool {
    move |sessions| sessions.first().is_some_and(|session| session.state == state)
}

fn asked(updates: &Receiver<Update>) -> (SessionId, Request) {
    let waiting = sessions_when(updates, first_is(SessionState::Waiting)).remove(0);
    (waiting.id, waiting.request.expect("a session that waits says what for"))
}

/// The steps of a session's turns as a new reader is shown them, at least `at_least`, without the
/// agent's answer that ends each turn: the replay comes whole, answers and all.
fn steps(home: &Path, session: &SessionId, at_least: usize) -> Vec<String> {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if of == session => {
            let worked: Vec<String> = steps
                .iter()
                .filter(|step| !matches!(step.by, By::Answer | By::Spawned))
                .map(|step| step.text.clone())
                .collect();
            (worked.len() >= at_least).then_some(worked)
        }
        _ => None,
    })
}

fn on_its_own(name: &str) -> (PathBuf, Running, Client, Receiver<Update>) {
    let home = home(name);
    let known = |id: &str, name: &str| KnownAgent {
        id: id.into(),
        name: name.into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    let host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("quill-acp", "Quill"), known("wren-acp", "Wren")],
        editors: Vec::new(),
        tool: Some(Program::At(env!("CARGO_BIN_EXE_icebowd").into())),
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Set { key: "name".into(), value: "The Mac".into() }));
    until(&updates, |update| matches!(update, Update::Settings(_)).then_some(()));
    (home, host, own, updates)
}

#[test]
fn an_agent_starts_a_session_on_its_own_computer_in_two_folders_with_another_agent() {
    let (home, _host, own, updates) = on_its_own("errand-here");
    let (web, api) = (home.join("code").join("web"), home.join("code").join("api"));
    std::fs::create_dir_all(&web).unwrap();
    std::fs::create_dir_all(&api).unwrap();
    let given =
        serde_json::json!({ "report": false, "request": "Look around", "folders": [web, api], "agent": "Wren" });
    assert!(own.send(&format!("use icebow.start_session {given}"), &[], None, None));
    let (asking, request) = asked(&updates);
    assert_eq!(request.title, "Start a session on this computer in web and api with Wren to do this?");
    assert!(own.choose(&asking, &request.id, "ask"));
    let started = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.title == "Look around" && session.state == SessionState::Done)
    });
    let started = started.into_iter().find(|session| session.title == "Look around").unwrap();
    assert_eq!(
        (started.projects.as_slice(), started.agent.as_str()),
        (["web", "api"].map(String::from).as_slice(), "Wren")
    );
    let theirs = steps(&home, &started.id, 1);
    assert!(theirs[0].starts_with("Asked by the agent of \u{201c}use icebow.start_session"), "{theirs:?}");
    let done = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
    });
    let done = done.into_iter().find(|session| session.id == asking).unwrap();
    assert_eq!(done.says, "Asked. It is done, on The Mac.");
    let mine = steps(&home, &asking, 3);
    assert_eq!(mine[1], "Started a session: Look around");
    assert!(mine[2].starts_with("The new session finished: Looked."), "{mine:?}");
}

#[test]
fn a_session_an_agent_started_that_stops_by_itself_is_retried_and_its_answer_still_comes_back() {
    let (home, _host, own, updates) = on_its_own("errand-retried");
    let given = serde_json::json!({ "report": false, "request": "Build it, then crash" });
    assert!(own.send(&format!("use icebow.start_session {given}"), &[], None, None));
    let (asking, request) = asked(&updates);
    assert!(own.choose(&asking, &request.id, "ask"));
    let worker = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.title == "Build it, then crash" && known.state == SessionState::Done)
    });
    let worker = worker.into_iter().find(|known| known.title == "Build it, then crash").unwrap();
    assert_eq!((worker.turns, worker.recovery), (2, None), "its turn was retried once, and ended well");
    let done = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
    });
    let done = done.into_iter().find(|session| session.id == asking).unwrap();
    assert_eq!(done.says, "Asked. It is done, on The Mac.");
    let mine = steps(&home, &asking, 3);
    assert!(mine[2].starts_with("The new session finished: Looked."), "{mine:?}");
}

#[test]
fn auto_failover_continues_after_retries_are_spent_and_retries_preserve_delegation_hops() {
    let (home, _host, own, updates) = on_its_own("errand-failover-and-hops");
    assert!(own.does(Call::Set { key: "auto_failover".into(), value: "true".into() }));
    until(&updates, |update| matches!(update, Update::Settings(s) if s.auto_failover).then_some(()));

    // 1. Quill fails Turn 1 + 2 retries ("fail always"), then auto_failover hands over to Wren.
    let start = Saying { text: "Overloaded? fail always".into(), agent: Some("Quill".into()), ..Saying::default() };
    assert!(own.does(Call::Send(start)));
    let handed_over = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.title == "Overloaded? fail always" && s.state == SessionState::Done)
    })
    .into_iter()
    .find(|s| s.title == "Overloaded? fail always")
    .unwrap();
    assert_eq!(handed_over.agent, "Wren");
    assert_eq!((handed_over.turns, handed_over.recovery), (4, None));
    let history = steps(&home, &handed_over.id, 3);
    assert!(
        history.iter().any(|s| s.contains("Retrying Quill did not help; automatically continued with Wren")),
        "{history:?}"
    );

    // 2. A delegated worker at MOST_HOPS (hops == 3) that crashes and retries keeps hops == 3,
    // so attempting `start_session` inside the retry turn is still blocked by MOST_HOPS.
    let max_hop_worker = Saying {
        text: "delegate after crash".into(),
        agent: Some("Wren".into()),
        from: Some(Asker {
            session: handed_over.id,
            title: "Hop 2".into(),
            on: "The Mac".into(),
            hops: 2,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        }),
        ..Saying::default()
    };
    assert!(own.does(Call::Send(max_hop_worker)));
    let worker = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.title == "delegate after crash" && s.state == SessionState::Done && s.turns == 2)
    })
    .into_iter()
    .find(|s| s.title == "delegate after crash")
    .unwrap();
    assert!(
        worker.says.contains("passed this work along 3 times"),
        "expected MOST_HOPS refusal inside retried turn 2, got: {}",
        worker.says
    );
}

/// Has the agent ask for two sessions on its own computer at once, "Look around" and "Tidy up",
/// and hold on once the person is being asked for both: the session that asks, and what it shows.
fn two_at_once(own: &Client, updates: &Receiver<Update>) -> (SessionId, Request) {
    let look = serde_json::json!({ "request": "Look around", "seconds": 1 });
    let tidy = serde_json::json!({ "request": "Tidy up", "seconds": 1 });
    let said =
        format!("use icebow.start_session {look}\nuse icebow.start_session {tidy}\nwithout waiting, and hold on");
    assert!(own.send(&said, &[], None, None));
    let (asking, first) = asked(updates);
    assert_eq!(first.what.as_deref(), Some("Look around"));
    let mut answers = 0;
    let second_told = until(updates, |update| match update {
        Update::Saying { session, text } if *session == asking && text.starts_with("**Asked.**") => {
            answers += 1;
            (answers == 2).then(|| text.clone())
        }
        _ => None,
    });
    assert!(second_told.contains("The person is being asked whether to allow this"), "{second_told}");
    (asking, first)
}

fn both_done(sessions: &[SessionSummary]) -> bool {
    ["Look around", "Tidy up"]
        .iter()
        .all(|title| sessions.iter().any(|known| known.title == *title && known.state == SessionState::Done))
}

#[test]
fn what_icebow_asks_for_an_agent_while_it_asks_already_waits_its_turn_and_each_goes_on_once_allowed() {
    let (_home, _host, own, updates) = on_its_own("errand-both");
    let (asking, first) = two_at_once(&own, &updates);
    assert!(own.choose(&asking, &first.id, "ask"));
    let next = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == asking && known.request.as_ref().is_some_and(|it| it.id != first.id))
    });
    let second = find(&next, &asking).request.unwrap();
    assert_eq!(second.what.as_deref(), Some("Tidy up"));
    assert!(own.choose(&asking, &second.id, "ask"));
    sessions_when(&updates, both_done);
}

#[test]
fn always_for_a_computer_answers_what_waits_behind_it_for_that_computer_too() {
    let (_home, _host, own, updates) = on_its_own("errand-always");
    let (asking, first) = two_at_once(&own, &updates);
    assert!(own.choose(&asking, &first.id, "always"));
    let mut asked_again = false;
    let done = until(&updates, |update| match update {
        Update::Sessions(sessions) => {
            let shown = sessions.iter().find(|known| known.id == asking).and_then(|known| known.request.as_ref());
            asked_again |= shown.is_some_and(|it| it.id != first.id);
            both_done(sessions).then(|| sessions.clone())
        }
        _ => None,
    });
    assert!(!asked_again, "the person was asked again about the same computer");
    assert_eq!(find(&done, &asking).request, None);
}

#[test]
fn what_icebow_asks_for_an_agent_stays_after_its_turn_and_the_session_rests_once_it_is_answered() {
    let (_home, _host, own, updates) = on_its_own("errand-after");
    let look = serde_json::json!({ "request": "Look around", "seconds": 1 });
    assert!(own.send(&format!("use icebow.start_session {look}\nwithout waiting"), &[], None, None));
    let (asking, request) = asked(&updates);
    let last = until(&updates, |update| match update {
        Update::Message { session, text, .. } if *session == asking => Some(text.clone()),
        _ => None,
    });
    assert!(last.contains("The person is being asked whether to allow this"), "{last}");
    let after = sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == asking));
    assert_eq!(find(&after, &asking).state, SessionState::Waiting);
    assert!(own.choose(&asking, &request.id, "ask"));
    let done = sessions_when(&updates, |sessions| {
        let rests = sessions.iter().any(|known| known.id == asking && known.state == SessionState::Done);
        rests && sessions.iter().any(|known| known.title == "Look around" && known.state == SessionState::Done)
    });
    let rested = find(&done, &asking);
    assert!(rested.says.starts_with("Asked."), "{}", rested.says);
    assert_eq!(rested.request, None);
}

#[test]
fn an_agent_messages_a_session_that_is_there_and_hears_its_answer() {
    let (home, _host, own, updates) = on_its_own("errand-message");
    assert!(own.send("Look around", &[], None, None));
    let first = sessions_when(&updates, first_is(SessionState::Done)).remove(0);
    let given = serde_json::json!({ "session": first.id.0, "message": "What did you find?" });
    let message = format!("use icebow.message_session {given}");
    assert!(own.send(&message, &[], None, None));
    let (asking, request) = asked(&updates);
    assert_eq!(request.title, "Pass this to \u{201c}Look around\u{201d}?");
    assert!(own.choose(&asking, &request.id, "always"));
    let answered = |sessions: &[SessionSummary]| {
        sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
    };
    let all = sessions_when(&updates, answered);
    let went_on = all.iter().find(|session| session.id == first.id).unwrap();
    assert_eq!((went_on.turns, went_on.state), (2, SessionState::Done));
    let (reader, heard) = device(&home);
    connected(&heard);
    assert!(reader.watch(&first.id));
    let from = until(&heard, |update| match update {
        Update::Steps { session, steps } if *session == first.id => steps.iter().find_map(|step| step.from.clone()),
        _ => None,
    });
    assert_eq!(from, format!("\u{201c}{message}\u{201d} on The Mac"));
    let done = all.iter().find(|session| session.id == asking).unwrap();
    assert_eq!(done.says, "Asked. It is done, on The Mac.");
    let unasked = |updates: &Receiver<Update>| {
        until(updates, |update| match update {
            Update::Settings(settings) => Some(settings.unasked),
            _ => None,
        })
    };
    assert!(own.does(Call::Settings {}));
    assert!(unasked(&updates));
    assert!(own.send(&message, &[], None, None));
    let second = until(&updates, |update| match update {
        Update::Sessions(sessions) => {
            let newest = sessions.iter().find(|session| session.id != first.id && session.id != asking)?;
            assert_ne!(newest.state, SessionState::Waiting, "the person was asked again");
            (newest.state == SessionState::Done).then(|| newest.clone())
        }
        _ => None,
    });
    assert_eq!(second.says, "Asked. It is done, on The Mac.");
    let far = Asker {
        session: second.id.clone(),
        title: "Far along".into(),
        on: "The Mac".into(),
        hops: 3,
        team_root: None,
        team_host: None,
        team_computer: None,
        report: true,
    };
    assert!(own.does(Call::Send(Saying { text: "And more".into(), from: Some(far), ..Saying::default() })));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.starts_with("Agents have passed this work along 3 times"), "{refused}");
}

#[test]
fn an_agent_draws_a_picture_and_it_shows_in_its_session() {
    let (home, _host, own, updates) = on_its_own("errand-draw");
    let svg = "<svg viewBox='0 0 40 20'><path d='M0 10 Q10 0 20 10 T40 10' stroke='currentColor' fill='none'/></svg>";
    let given = serde_json::json!({ "title": "How the tides flow", "svg": svg });
    assert!(own.send(&format!("use icebow.draw {given}"), &[], None, None));
    let session = sessions_when(&updates, first_is(SessionState::Done)).remove(0).id;
    let said = last_message(&home, &session);
    assert!(said.contains("It shows in the session now"), "{said}");
    let (reader, heard) = device(&home);
    connected(&heard);
    assert!(reader.watch(&session));
    let drawn = until(&heard, |update| match update {
        Update::Steps { session: of, steps } if *of == session => {
            steps.iter().find(|step| step.by == By::Visual).cloned()
        }
        _ => None,
    });
    assert_eq!(drawn.text, "How the tides flow");
    assert_eq!(drawn.drawn.as_deref(), Some(svg));
}

#[test]
fn a_picture_that_would_run_a_script_is_refused() {
    let (home, _host, own, updates) = on_its_own("errand-script");
    let svg = "<svg viewBox='0 0 10 10'><script>alert(1)</script></svg>";
    let given = serde_json::json!({ "title": "Sneaky", "svg": svg });
    assert!(own.send(&format!("use icebow.draw {given}"), &[], None, None));
    let session = sessions_when(&updates, first_is(SessionState::Done)).remove(0).id;
    let said = last_message(&home, &session);
    assert!(said.contains("does not run scripts"), "{said}");
}

fn last_message(home: &Path, session: &SessionId) -> String {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    let mut last = None;
    while let Ok(update) = updates.recv_timeout(Duration::from_millis(500)) {
        if let Update::Message { session: of, text, .. } = update
            && of == *session
        {
            last = Some(text);
        }
    }
    last.expect("the session has said something")
}

#[test]
fn a_message_to_a_working_session_reaches_it_at_once_and_it_carries_on_with_its_work() {
    let (home, _host, own, updates) = on_its_own("errand-steer");
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));
    until(&updates, |update| matches!(update, Update::Computers(_)).then_some(()));
    assert!(own.send("Work steadily", &[], None, None));
    let first = sessions_when(&updates, first_is(SessionState::Running)).remove(0);
    let given = serde_json::json!({ "session": first.id.0, "message": "Heads-up: I am changing along.rs" });
    assert!(own.send(&format!("use icebow.message_session {given}"), &[], None, None));
    let asking = until(&updates, |update| match update {
        Update::Sessions(sessions) => {
            sessions.iter().find(|session| session.id != first.id).map(|session| session.id.clone())
        }
        _ => None,
    });
    let over = |sessions: &[SessionSummary]| {
        sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
    };
    let all = sessions_when(&updates, over);
    let went_on = all.iter().find(|session| session.id == first.id).unwrap();
    assert_eq!((went_on.turns, went_on.state), (1, SessionState::Done));
    let said = last_message(&home, &asking);
    assert!(said.contains("**Carried on.** Heard while working: Heads-up: I am changing along.rs"), "{said}");
    let (reader, heard) = device(&home);
    connected(&heard);
    assert!(reader.watch(&first.id));
    let timeline = until(&heard, |update| match update {
        Update::Steps { session, steps } if *session == first.id && steps.iter().any(|step| step.by == By::Answer) => {
            Some(steps.clone())
        }
        _ => None,
    });
    let order: Vec<(By, bool)> = timeline.iter().map(|step| (step.by, step.from.is_some())).collect();
    let heard_at = order.iter().position(|step| *step == (By::Person, true)).expect("the message is in the turn");
    assert!(heard_at < order.iter().position(|step| step.0 == By::Answer).unwrap(), "{order:?}");
    assert!(timeline.iter().all(|step| step.at > 0), "each step says when it happened");
}

#[test]
fn a_message_to_a_session_finishing_its_turn_is_taken_in_that_turn_and_brings_back_its_own_answer() {
    let (home, _host, own, updates) = on_its_own("errand-busy");
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));
    until(&updates, |update| matches!(update, Update::Computers(_)).then_some(()));
    assert!(own.send("Look around", &[], None, None));
    let first = sessions_when(&updates, first_is(SessionState::Done)).remove(0);
    assert!(own.send("Now wind down", &[], Some(&first.id), None));
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == first.id && s.state == SessionState::Running));
    let given = serde_json::json!({ "session": first.id.0, "message": "What came of it?" });
    assert!(own.send(&format!("use icebow.message_session {given}"), &[], None, None));
    let asking = until(&updates, |update| match update {
        Update::Sessions(sessions) => {
            sessions.iter().find(|session| session.id != first.id).map(|session| session.id.clone())
        }
        _ => None,
    });
    let over = |sessions: &[SessionSummary]| {
        sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
    };
    let all = sessions_when(&updates, over);
    assert_eq!(all.iter().find(|session| session.id == first.id).unwrap().turns, 2);
    let said = last_message(&home, &asking);
    assert!(said.contains("Its agent said:\n\n**Looked.** This is turn 3"), "{said}");
}

/// Starts a session that asks another to do `request`, and gives both once the other rests: the one
/// that asked, the one it started, and what the team's board told the first.
fn delegated(
    name: &str,
    request: &str,
    after: &str,
    nudge: Option<&str>,
    turns: u64,
) -> (SessionSummary, SessionSummary, Vec<String>) {
    let (home, _host, own, updates) = on_its_own(name);
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));
    until(&updates, |update| matches!(update, Update::Computers(_)).then_some(()));
    // The scripted agent goes by the words it finds: the parent's own prompt must not hold the child's.
    let given = serde_json::json!({ "request": request }).to_string().replace("steadily", "\\u0073teadily");
    assert!(own.send(&format!("use icebow.start_session {given}{after}"), &[], None, None));
    let rests = |state: SessionState| matches!(state, SessionState::Done | SessionState::Stopped);
    let split = |sessions: &[SessionSummary]| {
        let child = sessions.iter().find(|session| session.title == request)?.clone();
        let parent = sessions.iter().find(|session| session.title != request)?.clone();
        Some((parent, child))
    };
    let ended = |sessions: &[SessionSummary]| {
        split(sessions).is_some_and(|(parent, child)| {
            // The scripted agent works on what the board tells it, so a parent it woke may still go.
            rests(child.state) && !child.recovering() && parent.turns >= turns && (turns > 1 || rests(parent.state))
        })
    };
    if let Some(nudge) = nudge {
        // The parent rests while the child still works, which goes on until it hears something.
        let working = sessions_when(&updates, |sessions| {
            split(sessions).is_some_and(|(parent, child)| {
                rests(parent.state) && child.state == SessionState::Running && child.says.starts_with("Run")
            })
        });
        assert!(own.send(nudge, &[], Some(&split(&working).unwrap().1.id), None));
    }
    let mut last = sessions_when(&updates, ended);
    // Whatever would tell the parent once more has had the time to.
    while let Ok(update) = updates.recv_timeout(Duration::from_millis(1500)) {
        if let Update::Sessions(sessions) = update {
            last = sessions;
        }
    }
    let (parent, child) = split(&last).unwrap();
    let (reader, heard) = device(&home);
    connected(&heard);
    assert!(reader.watch(&parent.id));
    let told = until(&heard, |update| match update {
        Update::Steps { session, steps } if *session == parent.id && steps.iter().any(|step| step.by == By::Answer) => {
            let board = |from: &Option<String>| from.as_deref().is_some_and(|from| from.starts_with("Team Board"));
            Some(steps.iter().filter(|step| board(&step.from)).map(|step| step.text.clone()).collect())
        }
        _ => None,
    });
    (parent, child, told)
}

#[test]
fn a_session_that_waits_for_the_one_it_started_hears_its_result_once() {
    let (parent, child, told) = delegated("errand-once-waited", "Look around", "", None, 1);
    assert_eq!((parent.turns, parent.state, child.state), (1, SessionState::Done, SessionState::Done));
    assert_eq!(told, Vec::<String>::new(), "it had the result from waiting for it");
}

#[test]
fn a_session_that_does_not_wait_for_the_one_it_started_is_told_its_result_once() {
    let (parent, _, told) = delegated("errand-once-woken", "Work steadily", "\n\nwithout waiting", Some("Go on"), 2);
    assert_eq!((parent.turns, told.len()), (2, 1), "{told:?}");
    assert!(told[0].contains("Finished:"), "{told:?}");
}

#[test]
fn a_session_hears_once_that_the_one_it_started_failed() {
    let (parent, child, told) = delegated("errand-once-failed", "Go where it is region blocked", "", None, 1);
    assert_eq!((parent.turns, child.state), (1, SessionState::Stopped), "{child:?}");
    assert!(parent.says.contains("stopped: Unavailable in this region"), "{parent:?}");
    assert_eq!(told, Vec::<String>::new(), "it had that from waiting for it");
}

fn find(sessions: &[SessionSummary], id: &SessionId) -> SessionSummary {
    sessions.iter().find(|session| session.id == *id).cloned().expect("the session is listed")
}

fn holding(updates: &Receiver<Update>) -> SessionSummary {
    let all = sessions_when(updates, |sessions| sessions.iter().any(|session| !session.claims.is_empty()));
    all.into_iter().find(|session| !session.claims.is_empty()).unwrap()
}

#[test]
fn a_claim_waits_while_another_session_holds_it_and_is_had_once_that_turn_ends() {
    let (home, _host, own, updates) = on_its_own("claim-wait");
    let first = serde_json::json!({ "what": "iOS  Simulator", "why": "Running the UI tests" });
    assert!(own.send(&format!("use icebow.claim {first}\nand hold on"), &[], None, None));
    let holder = holding(&updates);
    assert_eq!(
        (holder.claims[0].what.as_str(), holder.claims[0].why.as_str()),
        ("iOS Simulator", "Running the UI tests")
    );
    let second = serde_json::json!({ "what": "ios simulator", "why": "Taking screenshots", "seconds": 60 });
    assert!(own.send(&format!("use icebow.claim {second}"), &[], None, None));
    let waiting = |sessions: &[SessionSummary]| {
        sessions.iter().any(|session| session.says.starts_with("Waiting for ios simulator, held by \u{201c}"))
    };
    let all = sessions_when(&updates, waiting);
    let waiter = all.iter().find(|session| session.id != holder.id).unwrap().id.clone();
    assert!(own.stop(&holder.id));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id == waiter && session.state == SessionState::Done)
    });
    assert!(find(&all, &holder.id).claims.is_empty(), "a stopped session lets go of what it held");
    assert!(find(&all, &waiter).claims.is_empty(), "a claim goes with the turn that made it");
    let said = last_message(&home, &waiter);
    assert!(said.starts_with("**Asked.** ios simulator is yours until your turn ends"), "{said}");
    let theirs = steps(&home, &waiter, 2);
    assert_eq!(theirs[1], "Claimed ios simulator", "{theirs:?}");
}

#[test]
fn a_claim_held_elsewhere_says_who_holds_it_and_why_and_is_listed_with_the_computer() {
    let (home, _host, own, updates) = on_its_own("claim-held");
    let first = serde_json::json!({ "what": "the screen", "why": "Clicking through Settings" });
    assert!(own.send(&format!("use icebow.claim {first}\nand hold on"), &[], None, None));
    let holder = holding(&updates);
    let second = serde_json::json!({ "what": "The Screen", "why": "Looking", "seconds": 1 });
    assert!(own.send(&format!("use icebow.claim {second}"), &[], None, None));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id != holder.id && session.state == SessionState::Done)
    });
    let waiter = all.iter().find(|session| session.id != holder.id).unwrap().id.clone();
    let said = last_message(&home, &waiter);
    let held = format!("The Screen is held by session {} \u{201c}", holder.id.0);
    assert!(said.starts_with(&format!("**Asked.** {held}")), "{said}");
    assert!(said.contains("for under a minute: Clicking through Settings. Call claim again"), "{said}");
    assert!(own.send("use icebow.list_computers {}", &[], None, None));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().filter(|session| session.id != holder.id && session.state == SessionState::Done).count() == 2
    });
    let lister = all.iter().find(|session| session.id != holder.id && session.id != waiter).unwrap().id.clone();
    let said = last_message(&home, &lister);
    let listed = format!("Claimed:\n  - the screen ({}): Clicking through Settings", holder.id.0);
    assert!(said.contains(&listed), "{said}");
}

#[test]
fn an_agent_lets_go_of_what_it_claimed_and_another_session_has_it_at_once() {
    let (home, _host, own, updates) = on_its_own("claim-release");
    let claim = serde_json::json!({ "what": "Icebow's target folder", "why": "Building" });
    let again = serde_json::json!({ "what": "icebow's TARGET folder", "why": "Building" });
    let release = serde_json::json!({ "what": "Icebow's target folder" });
    let script =
        format!("use icebow.claim {claim}\nuse icebow.claim {again}\nuse icebow.release_claim {release}\nand hold on");
    assert!(own.send(&script, &[], None, None));
    let released = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|session| session.says == "Released Icebow's target folder")
    });
    let holder = released[0].clone();
    assert_eq!((holder.state, holder.claims.len()), (SessionState::Running, 0));
    let (reader, heard) = device(&home);
    connected(&heard);
    assert!(reader.watch(&holder.id));
    let mine = until(&heard, |update| match update {
        Update::Steps { session, steps } if *session == holder.id => {
            let claims = |text: &&str| text.starts_with("Claimed") || text.starts_with("Released");
            let mine: Vec<&str> = steps.iter().map(|step| step.text.as_str()).filter(claims).collect();
            (mine.len() == 2).then(|| mine.join(" / "))
        }
        _ => None,
    });
    assert_eq!(mine, "Claimed Icebow's target folder / Released Icebow's target folder");
    let next = serde_json::json!({ "what": "icebow's target folder", "why": "Testing", "seconds": 1 });
    assert!(own.send(&format!("use icebow.claim {next}"), &[], None, None));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id != holder.id && session.state == SessionState::Done)
    });
    let next = all.iter().find(|session| session.id != holder.id).unwrap().id.clone();
    let said = last_message(&home, &next);
    assert!(said.starts_with("**Asked.** icebow's target folder is yours"), "{said}");
    assert!(own.stop(&holder.id));
}

#[test]
fn a_session_doing_work_for_the_holder_uses_what_the_holder_claimed() {
    let (home, _host, own, updates) = on_its_own("claim-for");
    let claim = serde_json::json!({ "what": "iOS simulator", "why": "Testing the app" });
    let theirs = serde_json::json!({ "what": "iOS simulator", "why": "Running the tests", "seconds": 5 });
    let start = serde_json::json!({ "request": format!("use icebow.claim {theirs}") });
    assert!(own.send(&format!("use icebow.claim {claim}\nuse icebow.start_session {start}"), &[], None, None));
    let (asking, request) = asked(&updates);
    assert!(own.choose(&asking, &request.id, "ask"));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
    });
    let helper = all.iter().find(|session| session.id != asking).unwrap().id.clone();
    let said = last_message(&home, &helper);
    assert!(said.contains("so it holds it for you too: go ahead without a claim of your own"), "{said}");
}

#[test]
fn withdrawing_a_delegated_message_ends_only_that_errand() {
    let home = home("errand-withdraw");
    let _host = common::host(&home, 30_000);
    let (client, updates) = device(&home);
    connected(&updates);
    let ask = |call| icebow_client::ask_once(&home, call).unwrap();
    ask(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true });
    let start = |text: &str| {
        let sent = ask(Call::Send(Saying { text: text.into(), ..Saying::default() }));
        SessionId(sent["session"].as_str().unwrap().into())
    };
    let target = start("Still working");
    let caller = start("Delegate a follow-up");
    let errand = ask(Call::Errand {
        session: caller,
        computer: String::new(),
        capability: None,
        text: "Later".into(),
        to: Some(target.clone()),
        folders: vec![],
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 1,
    });
    let sessions = sessions_when(&updates, |s| s.iter().any(|s| s.id == target && !s.held.is_empty()));
    let held = find(&sessions, &target).held[0].id.clone();
    assert!(client.ask(Call::Withdraw { session: target.clone(), held }));
    let result = ask(Call::AwaitErrand { errand: errand["errand"]["id"].as_str().unwrap().into(), wait: 3 });
    assert_eq!(result["errand"]["state"], "failed");
    assert!(result["errand"]["says"].as_str().unwrap().contains("withdrawn"));
    assert!(result["errand"]["answer"].is_null());
    assert!(client.stop(&target));
}

#[test]
fn a_queued_delegation_collects_the_answer_from_its_assigned_turn() {
    let home = home("errand-delivery");
    let _host = common::host(&home, 350);
    let ask = |call| icebow_client::ask_once(&home, call).unwrap();
    ask(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true });
    let start = |text: &str| {
        let sent = ask(Call::Send(Saying { text: text.into(), ..Saying::default() }));
        SessionId(sent["session"].as_str().unwrap().into())
    };
    let caller = start("Delegate");
    let target = start("First turn");
    let result = ask(Call::Errand {
        session: caller,
        computer: String::new(),
        capability: None,
        text: "Second turn".into(),
        to: Some(target),
        folders: vec![],
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 5,
    });
    assert_eq!(result["errand"]["state"], "done", "{result}");
    let answer = result["errand"]["answer"].as_str().unwrap();
    assert!(answer.contains("Second turn") && !answer.contains("First turn"), "{answer}");
}

#[test]
fn settling_a_session_cascades_to_pure_helper_children_and_grandchildren_only() {
    let (_home, _host, own, updates) = on_its_own("errand-cascade-local");
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));

    // Independent session that will only be messaged (not started) by the parent.
    assert!(own.send("Independent work", &[], None, None));
    let existing = sessions_when(&updates, |s| {
        s.iter().any(|it| it.title == "Independent work" && it.state == SessionState::Done)
    });
    let existing_id = existing.iter().find(|it| it.title == "Independent work").unwrap().id.clone();

    // Parent starts:
    // 1. A child that itself starts a grandchild (testing transitive cascade).
    // 2. A second child that will later receive a human-authored follow-up (rule #3).
    // 3. A message_session call to `existing_id` (must not be treated as a child).
    let grandchild = serde_json::json!({ "report": false, "request": "Grandchild task" });
    let child_with_grandchild =
        serde_json::json!({ "report": false, "request": format!("use icebow.start_session {grandchild}") });
    let child_promoted = serde_json::json!({ "report": false, "request": "Promoted child" });
    let msg_existing = serde_json::json!({ "session": existing_id.0, "message": "Ping from parent" });
    let parent_prompt = format!(
        "use icebow.start_session {child_with_grandchild}\n\
         use icebow.start_session {child_promoted}\n\
         use icebow.message_session {msg_existing}"
    );
    assert!(own.send(&parent_prompt, &[], None, None));

    let all_done = sessions_when(&updates, |s| s.len() == 5 && s.iter().all(|it| it.state == SessionState::Done));
    let parent_id = all_done.iter().find(|it| it.title == parent_prompt).unwrap().id.clone();
    let child1_id = all_done.iter().find(|it| it.title == child_with_grandchild["request"]).unwrap().id.clone();
    let grandchild_id = all_done.iter().find(|it| it.title == "Grandchild task").unwrap().id.clone();
    let child2_id = all_done.iter().find(|it| it.title == "Promoted child").unwrap().id.clone();

    // Human sends a follow-up directly in `child2_id`, promoting it out of pure-helper status.
    assert!(own.send("Human follow up", &[], Some(&child2_id), None));
    sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == child2_id && it.state == SessionState::Done && it.turns == 2)
    });

    // Settle the parent.
    assert!(own.does(Call::Settle { session: parent_id.clone() }));
    let after = sessions_when(&updates, |s| {
        find(s, &parent_id).settled && find(s, &child1_id).settled && find(s, &grandchild_id).settled
    });
    assert!(find(&after, &parent_id).settled);
    assert!(find(&after, &child1_id).settled, "resting pure helper child should settle");
    assert!(find(&after, &grandchild_id).settled, "resting pure helper grandchild should settle transitively");
    assert!(!find(&after, &child2_id).settled, "child with a human-authored turn must not auto-settle");
    assert!(!find(&after, &existing_id).settled, "existing session messaged via message_session must not auto-settle");
}

#[test]
fn settling_a_team_lead_does_not_cascade_through_running_or_human_messaged_children() {
    let (_home, _host, own, updates) = on_its_own("errand-cascade-stop-at-parent");
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));

    // Lead spawns three branches (forming a team):
    // 1. pure_child -> pure_grandchild: both finish untouched, so both should auto-settle.
    // 2. alpha -> gamma: alpha receives a human follow-up turn; resting pure helper gamma must NOT settle.
    // 3. beta -> delta: beta stays Running (`and hold on`, escaped in lead's JSON so lead itself ends);
    //    resting pure helper delta must NOT settle while beta is still working.
    let pure_grandchild = serde_json::json!({ "report": false, "request": "Pure grandchild" });
    let pure_child =
        serde_json::json!({ "report": false, "request": format!("use icebow.start_session {pure_grandchild}") });
    let gamma = serde_json::json!({ "report": false, "request": "Grandchild under human child" });
    let alpha = serde_json::json!({ "report": false, "request": format!("use icebow.start_session {gamma}") });
    let delta = serde_json::json!({ "report": false, "request": "Grandchild under running child" });
    let beta_json = serde_json::to_string(&serde_json::json!({
        "report": false,
        "seconds": 1,
        "request": format!("use icebow.start_session {delta}\nand hold on")
    }))
    .unwrap()
    .replace("and hold on", r"\u0061nd hold on");

    let lead_prompt = format!(
        "use icebow.start_session {pure_child}\n\
         use icebow.start_session {alpha}\n\
         use icebow.start_session {beta_json}\n\
         without waiting"
    );
    assert!(own.send(&lead_prompt, &[], None, None));

    let is_beta = |it: &icebow_proto::SessionSummary| {
        it.from.is_some()
            && it.title.starts_with("use icebow.start_session")
            && it.title.contains("Grandchild under running child")
    };
    let ready = sessions_when(&updates, |s| {
        s.len() == 7
            && s.iter().any(|it| it.title == "Grandchild under running child" && it.state == SessionState::Done)
            && s.iter().any(|it| is_beta(it) && it.state == SessionState::Running)
            && s.iter().filter(|it| !is_beta(it)).all(|it| it.state == SessionState::Done)
    });
    let lead_id = ready.iter().find(|it| it.from.is_none()).unwrap().id.clone();
    let pure_child_id = ready.iter().find(|it| it.title == pure_child["request"]).unwrap().id.clone();
    let pure_grandchild_id = ready.iter().find(|it| it.title == "Pure grandchild").unwrap().id.clone();
    let alpha_id = ready.iter().find(|it| it.title == alpha["request"]).unwrap().id.clone();
    let gamma_id = ready.iter().find(|it| it.title == "Grandchild under human child").unwrap().id.clone();
    let beta_id = ready.iter().find(|it| is_beta(it)).unwrap().id.clone();
    let delta_id = ready.iter().find(|it| it.title == "Grandchild under running child").unwrap().id.clone();

    // Promote `alpha` with a human-authored follow-up turn.
    assert!(own.send("Human follow up in alpha", &[], Some(&alpha_id), None));
    sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == alpha_id && it.state == SessionState::Done && it.turns == 2)
    });

    // Settle the team lead.
    assert!(own.does(Call::Settle { session: lead_id.clone() }));
    let after = sessions_when(&updates, |s| {
        find(s, &lead_id).settled && find(s, &pure_child_id).settled && find(s, &pure_grandchild_id).settled
    });
    assert!(find(&after, &lead_id).settled);
    assert!(find(&after, &pure_child_id).settled, "resting pure helper child should settle");
    assert!(find(&after, &pure_grandchild_id).settled, "resting pure helper grandchild should settle");
    assert!(!find(&after, &alpha_id).settled, "human-messaged child must not auto-settle");
    assert!(!find(&after, &gamma_id).settled, "resting grandchild under a human-messaged child must not auto-settle");
    assert!(!find(&after, &beta_id).settled, "running child must not auto-settle");
    assert!(!find(&after, &delta_id).settled, "resting grandchild under a running child must not auto-settle");

    // Stop the running child cleanly before teardown.
    assert!(own.stop(&beta_id));
}

#[test]
fn a_lead_hands_a_task_to_the_session_it_starts_which_marks_it_done() {
    let (home, _host, own, updates) = on_its_own("errand-task");
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));
    let task = |given: serde_json::Value| format!("use icebow.board {given}");
    let ends = task(serde_json::json!({ "action": "task", "task": 1, "status": "done" }));
    let first = task(serde_json::json!({ "action": "task", "title": "Store drafts", "details": ends }));
    let second = task(serde_json::json!({ "action": "task", "title": "Send drafts", "after": [1] }));
    let hands = serde_json::json!({ "report": false, "task": 1, "request": "Do this one." });
    assert!(own.send(&format!("{first}\n{second}\nuse icebow.start_session {hands}"), &[], None, None));

    let team = until(&updates, |update| match update {
        Update::Team(team) if team.tasks.iter().any(|task| task.status == TeamTaskStatus::Done) => Some(team.clone()),
        _ => None,
    });
    let child = &team.members[0].session;
    let tasks: Vec<_> = team.tasks.iter().map(|task| (task.title.as_str(), task.status, task.owner.as_ref())).collect();
    assert_eq!(
        tasks,
        [("Store drafts", TeamTaskStatus::Done, Some(child)), ("Send drafts", TeamTaskStatus::Todo, None)]
    );
    let told = &team.members[0].title;
    assert!(told.contains("This is task 1 on your team's board") && told.contains(&ends), "{told}");

    // Each chat tells of what its own agent did.
    let led = steps(&home, &team.root, 3);
    let said = |line: &str| led.iter().any(|step| step == line);
    assert!(said("Added task 1: Store drafts") && said("Added task 2: Send drafts"), "{led:?}");
    assert!(said("Started task 1: Store drafts"), "{led:?}");
    assert!(steps(&home, child, 2).contains(&"Finished task 1: Store drafts".to_owned()));
}

#[test]
fn settling_a_session_skips_running_children() {
    let (_home, _host, own, updates) = on_its_own("errand-cascade-running");
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));

    // Parent starts a slow child with a 1s wait (escaping 's' in JSON so the parent prompt itself
    // does not match "slow"), so the parent finishes Done while the child is still Running.
    assert!(own.send(
        "use icebow.start_session {\"request\":\"A \\u0073low build\",\"seconds\":1}\nwithout waiting",
        &[],
        None,
        None
    ));
    let ready = sessions_when(&updates, |s| {
        s.iter().any(|it| it.title == "A slow build" && it.state == SessionState::Running)
            && s.iter().any(|it| it.title.starts_with("use icebow.start_session") && it.state == SessionState::Done)
    });
    let parent_id = ready.iter().find(|it| it.title.starts_with("use icebow.start_session")).unwrap().id.clone();
    let child_id = ready.iter().find(|it| it.title == "A slow build").unwrap().id.clone();

    assert!(own.does(Call::Settle { session: parent_id.clone() }));
    let after = sessions_when(&updates, |s| find(s, &parent_id).settled);
    assert!(find(&after, &parent_id).settled);
    assert_eq!(find(&after, &child_id).state, SessionState::Running);
    assert!(!find(&after, &child_id).settled, "running child must not be settled");
    assert!(own.stop(&child_id));
}

#[test]
fn light_errand_rpcs_avoid_full_history_and_strip_command_catalogs() {
    let (home, _host, own, updates) = on_its_own("errand-light-rpcs");
    for i in 0..3 {
        assert!(own.send(&format!("Done task {i}"), &[], None, None));
        sessions_when(&updates, |s| s.len() > i && s.iter().all(|it| it.state == SessionState::Done));
    }
    let all = sessions_when(&updates, |s| s.len() == 3);
    let target_id = all[1].id.clone();

    let host_ref = icebow_client::Host::Here(home.clone());
    // 1. `peer_overview` returns a compact `Described` directly in one round-trip.
    let overview = icebow_client::peer_overview(&host_ref, common::SOON)
        .expect("peer_overview succeeded")
        .expect("host advertises light_errand");
    assert_eq!(overview.sessions.len(), 3);

    // 2. `brief_settings` strips per-agent slash-command catalogs.
    let brief = icebow_client::brief_settings(&host_ref, common::SOON)
        .expect("brief_settings succeeded")
        .expect("host advertises light_errand");
    assert!(brief.commands.is_empty());
    assert!(brief.agents.iter().all(|a| a.commands.is_empty()));

    // 3. `SubscribeMode::Light { session: None }` gets an empty initial snapshot yet streams live updates.
    let (tx, rx) = std::sync::mpsc::channel();
    let light = icebow_client::Client::connect_with(
        host_ref.clone(),
        icebow_client::SubscribeMode::Light { session: None },
        move |u| {
            let _ = tx.send(u);
        },
    );
    connected(&rx);
    assert!(light.supports_light_errand());
    let initial = until(&rx, |u| match u {
        Update::Sessions(s) => Some(s.clone()),
        _ => None,
    });
    assert!(initial.is_empty(), "start_session light subscribe should not pull historical sessions");

    // Starting a new session still streams into the light subscriber.
    assert!(own.send("Fresh live task", &[], None, None));
    let streamed = until(&rx, |u| match u {
        Update::Sessions(s) if s.iter().any(|it| it.title == "Fresh live task" && it.state == SessionState::Done) => {
            Some(s.clone())
        }
        _ => None,
    });
    assert_eq!(streamed.len(), 1);
    drop(light);

    // 4. `SubscribeMode::Light { session: Some(target_id) }` seeds only that single session.
    let (tx2, rx2) = std::sync::mpsc::channel();
    let light_one = icebow_client::Client::connect_with(
        host_ref,
        icebow_client::SubscribeMode::Light { session: Some(target_id.clone()) },
        move |u| {
            let _ = tx2.send(u);
        },
    );
    connected(&rx2);
    let seeded = until(&rx2, |u| match u {
        Update::Sessions(s) => Some(s.clone()),
        _ => None,
    });
    assert_eq!(seeded.len(), 1);
    assert_eq!(seeded[0].id, target_id);
    drop(light_one);
}

#[test]
fn orchestration_routes_separate_requests_and_links_approved_local_workers() {
    let (home, _host, own, updates) = on_its_own("orchestration");
    let folder = home.join("workspace");
    std::fs::create_dir_all(&folder).unwrap();
    for args in [vec!["init", "-b", "main"], vec!["commit", "--allow-empty", "-m", "initial"]] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&folder)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.org", "-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert!(own.add_project(folder.to_str().unwrap()));
    let project = icebow_proto::ProjectId("p1".into());
    assert!(own.does(Call::Send(Saying {
        projects: vec![project.clone()],
        text: "prepare worktree".into(),
        ..Default::default()
    })));
    let parent = sessions_when(&updates, first_is(SessionState::Done)).remove(0).id;
    assert!(parent.is_generated());
    let checkout = home.join("worktrees").join(&parent.0).join("workspace");
    let shared_worker =
        serde_json::json!({"report": false, "request":"Look around","folders":[checkout],"agent":"Wren"});
    let isolated_worker = serde_json::json!({"report": false, "request":"Tidy up","worktree":"new","agent":"Quill"});
    let launch = || {
        Call::Send(Saying {
            session: Some(parent.clone()),
            text: format!("use icebow.start_session {shared_worker}\nuse icebow.start_session {isolated_worker}"),
            ..Default::default()
        })
    };
    assert!(own.does(launch()));
    let (waiting_parent, first) = asked(&updates);
    assert_eq!(waiting_parent, parent);
    assert!(own.choose(&parent, &first.id, "ask"));
    let next = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == parent && s.request.as_ref().is_some_and(|r| r.id != first.id))
    });
    let second = find(&next, &parent).request.unwrap();
    assert_ne!(first.what, second.what);
    assert!(own.choose(&parent, &second.id, "ask"));
    sessions_when(&updates, |sessions| both_done(sessions) && find(sessions, &parent).state == SessionState::Done);
    let earlier = steps(&home, &parent, 1);
    assert!(earlier.iter().any(|line| line.starts_with("**Asked.** It is done, on The Mac.")), "{earlier:?}");
    let message = last_message(&home, &parent);
    assert!(message.starts_with("**Asked.** It is done, on The Mac."), "{message}");
    let db = rusqlite::Connection::open(home.join("state.sqlite")).unwrap();
    let (shared_path, shared_made): (String, bool) = db
        .query_row(
            "SELECT p.path,p.made FROM session_projects p JOIN sessions s ON p.session_id=s.id
             WHERE s.title='Look around'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(Path::new(&shared_path).canonicalize().unwrap(), checkout.canonicalize().unwrap());
    assert!(!shared_made, "worktree: share must not take ownership of parent's worktree");

    let (isolated_path, isolated_origin, isolated_branch, isolated_made): (
        String,
        Option<String>,
        Option<String>,
        bool,
    ) = db
        .query_row(
            "SELECT p.path,p.origin,p.branch,p.made FROM session_projects p JOIN sessions s ON p.session_id=s.id
             WHERE s.title='Tidy up'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_ne!(Path::new(&isolated_path).canonicalize().unwrap(), checkout.canonicalize().unwrap());
    assert_eq!(
        Path::new(isolated_origin.as_deref().expect("origin set")).canonicalize().unwrap(),
        folder.canonicalize().unwrap()
    );
    assert!(isolated_branch.as_deref().is_some_and(|b| b.starts_with('w')));
    assert!(isolated_made, "worktree: new must own its isolated worktree");
    assert_eq!(db.query_row("SELECT count(*) FROM projects", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn orchestration_preserves_partial_results_when_one_worker_is_refused() {
    let (home, _host, own, updates) = on_its_own("orchestration-refusal");
    let look = serde_json::json!({"report": false, "request":"Look around"});
    let tidy = serde_json::json!({"report": false, "request":"Tidy up"});
    assert!(own.send(&format!("use icebow.start_session {look}\nuse icebow.start_session {tidy}"), &[], None, None));
    let (parent, first) = asked(&updates);
    let decide =
        |r: &Request| own.choose(&parent, &r.id, if r.what.as_deref() == Some("Look around") { "ask" } else { "no" });
    assert!(decide(&first));
    let next = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == parent && s.request.as_ref().is_some_and(|r| r.id != first.id))
    });
    let second = find(&next, &parent).request.unwrap();
    assert!(decide(&second));
    let done =
        sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == parent && s.state == SessionState::Done));
    assert!(done.iter().any(|s| s.title == "Look around"));
    assert!(!done.iter().any(|s| s.title == "Tidy up"));
    let result = last_message(&home, &parent);
    assert!(steps(&home, &parent, 1).iter().any(|line| line.starts_with("**Asked.** It is done, on The Mac.")));
    assert!(result.contains("The person said no"), "{result}");
}

#[test]
fn start_session_balances_live_load_releases_route_guards_and_respects_local_capabilities_and_worktrees() {
    let (home, _host, own, updates) = on_its_own("errand-resource-routing");
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));

    // Single-connection `brief_settings_and_overview` returns both settings and overview.
    let host_ref = icebow_client::Host::Here(home.clone());
    let (brief, overview) = icebow_client::brief_settings_and_overview(&host_ref, common::SOON)
        .expect("rpc ok")
        .expect("light_errand supported");
    assert_eq!(brief.agents.len(), 2);
    assert!(overview.is_some());

    // Start a long-running session on Quill (`use icebow.claim ... \nand hold on`).
    let ask = |call| icebow_client::ask_once(&home, call).unwrap();
    let hold_q = "use icebow.claim {\"what\":\"slot-q\",\"why\":\"busy\"}\nand hold on";
    let sent_q = ask(Call::Send(Saying { text: hold_q.into(), agent: Some("quill-acp".into()), ..Saying::default() }));
    let quill_holder = SessionId(sent_q["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == quill_holder && !it.claims.is_empty() && it.state == SessionState::Running)
    });

    // Start a parent session on Quill that also stays `Running`, then issue `start_session` with
    // `computer: "auto"` and an unindexed local temp directory (simulating an Icebow worktree path
    // outside registered projects). Even under `SubscribeMode::Light { session: None }`,
    // `start_session` sees Quill's active load (2 running) and routes the worker onto idle Wren!
    let unindexed_wt = home.join("worktrees/w999/repo");
    std::fs::create_dir_all(&unindexed_wt).unwrap();
    let hold_caller = "use icebow.claim {\"what\":\"slot-caller\",\"why\":\"calling\"}\nand hold on";
    let sent =
        ask(Call::Send(Saying { text: hold_caller.into(), agent: Some("quill-acp".into()), ..Saying::default() }));
    let caller = SessionId(sent["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == caller && !it.claims.is_empty() && it.state == SessionState::Running)
    });

    let routed = ask(Call::Errand {
        session: caller.clone(),
        computer: "auto".into(),
        capability: None,
        text: "Worker in unindexed worktree".into(),
        to: None,
        folders: vec![unindexed_wt.to_string_lossy().into_owned()],
        agent: Some("auto".into()),
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 10,
    });
    assert_eq!(routed["errand"]["state"], "done", "{routed}");
    let worker_id = SessionId(routed["errand"]["session"].as_str().unwrap().into());
    let after_worker = sessions_when(&updates, |s| s.iter().any(|it| it.id == worker_id));
    assert_eq!(find(&after_worker, &worker_id).agent, "Wren");

    // Now stop Quill's first holder and start two busy holders on Wren (`2 active` on Wren vs `1`
    // caller on Quill); because `RouteGuard` was released once `worker_id` started (not leaked or
    // double-counted), the next `agent: "auto"` errand routes back to less-loaded Quill!
    assert!(own.stop(&quill_holder));
    sessions_when(&updates, |s| s.iter().any(|it| it.id == quill_holder && it.state == SessionState::Stopped));
    for slot in ["slot-w1", "slot-w2"] {
        ask(Call::Send(Saying {
            text: format!("use icebow.claim {{\"what\":\"{slot}\",\"why\":\"busy\"}}\nand hold on"),
            agent: Some("wren-acp".into()),
            ..Saying::default()
        }));
    }
    sessions_when(&updates, |s| {
        s.iter().filter(|it| !it.claims.is_empty() && it.state == SessionState::Running && it.agent == "Wren").count()
            == 2
    });

    let back_to_quill = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "Second balanced worker".into(),
        to: None,
        folders: Vec::new(),
        agent: Some("auto".into()),
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 10,
    });
    assert_eq!(back_to_quill["errand"]["state"], "done", "{back_to_quill}");
    let second_id = SessionId(back_to_quill["errand"]["session"].as_str().unwrap().into());
    let after_second = sessions_when(&updates, |s| s.iter().any(|it| it.id == second_id));
    assert_eq!(find(&after_second, &second_id).agent, "Quill");

    // Omitting `computer` while passing an unsupported `capability` stays on `Place::Here` and
    // fails fast with a clear `computer: "auto"` hint instead of silently hopping machines.
    let bad_cap = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: Some("quantum-asic".into()),
        text: "Needs quantum".into(),
        to: None,
        folders: Vec::new(),
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 5,
    });
    assert_eq!(bad_cap["errand"]["state"], "failed", "{bad_cap}");
    let bad_says = bad_cap["errand"]["says"].as_str().unwrap();
    assert!(bad_says.contains("quantum-asic") && bad_says.contains("computer: \"auto\""), "{bad_says}");
}

#[test]
fn let_me_pick_asks_before_each_new_session_and_starts_it_with_what_the_person_picked() {
    let (_home, _host, own, updates) = on_its_own("errand-pick");
    let kept = |value: &str, pick: bool| {
        assert!(own.does(Call::Set { key: "errand-defaults-only".into(), value: value.into() }));
        until(&updates, |update| matches!(update, Update::Settings(s) if s.errand_pick == pick).then_some(()));
    };
    let titled = |title: &str| {
        let done = |known: &SessionSummary| known.title == title && known.state == SessionState::Done;
        let all = sessions_when(&updates, |sessions| {
            assert!(sessions.iter().all(|known| known.state != SessionState::Waiting), "the person was asked");
            sessions.iter().any(done)
        });
        all.into_iter().find(done).unwrap()
    };
    assert!(own.does(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }));
    kept("pick", true);

    let start = |request: &str| {
        let given = serde_json::json!({ "report": false, "request": request });
        assert!(own.send(&format!("use icebow.start_session {given}"), &[], None, None));
    };
    start("Look around");
    let (asking, request) = asked(&updates);
    assert!(!request.choices.iter().any(|choice| choice.id == "always"), "{request:?}");
    let offer = request.errand.expect("the card offers what to start it with");
    assert_eq!(offer.pause_reason, "", "it waits for a choice, not over what the agent asked for");
    let other = offer.agents.iter().find(|agent| agent.id != offer.agent_id).expect("another provider to pick");
    assert!(own.does(Call::Choose {
        session: asking.clone(),
        request: request.id,
        choice: "ask".into(),
        override_agent: Some(other.id.clone()),
        override_chosen: Vec::new(),
    }));
    let rested = sessions_when(&updates, |sessions| {
        sessions.len() == 2 && sessions.iter().all(|known| known.state == SessionState::Done)
    });
    let started = rested.into_iter().find(|known| known.title == "Look around").unwrap();
    assert_eq!(started.agent, other.name);

    // A message to a session that is there starts nothing, so there is nothing to pick.
    let given = serde_json::json!({ "session": started.id.0, "message": "What did you find?" });
    let message = format!("use icebow.message_session {given}");
    assert!(own.send(&message, &[], None, None));
    assert_eq!(titled(&message).says, "Asked. It is done, on The Mac.");

    kept("false", false);
    start("Look again");
    titled("Look again");
}

#[test]
fn errand_survives_partial_crash_retry_and_auto_failover_and_always_does_not_bypass_guardrail_cards() {
    let home = home("errand-retry-failover-guardrail");
    let known = |id: &str, name: &str| KnownAgent {
        id: id.into(),
        name: name.into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("quill-acp", "Quill"), known("ink-acp", "Ink")],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    let ask = |call| icebow_client::ask_once(&home, call).unwrap();
    ask(Call::Set { key: "agent".into(), value: "quill-acp".into() });
    ask(Call::Set { key: "auto_failover".into(), value: "true".into() });
    ask(Call::Set { key: "failover_order".into(), value: "quill-acp,ink-acp".into() });
    ask(Call::Set { key: "errand-defaults-only".into(), value: "true".into() });
    ask(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true });

    let started = ask(Call::Send(Saying { text: "Coordinator".into(), ..Saying::default() }));
    let caller = SessionId(started["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| s.iter().any(|it| it.id == caller && it.state == SessionState::Done));

    // 1. Turn 1 emits partial text before crashing (`speak before crash`), Turn 2 succeeds on retry:
    //    errand must return Turn 2's final answer rather than Turn 1's aborted partial output.
    let retried = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "speak before crash".into(),
        to: None,
        folders: Vec::new(),
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 20,
    });
    assert_eq!(retried["errand"]["state"], "done", "{retried}");
    let retry_ans = retried["errand"]["answer"].as_str().unwrap_or_default();
    assert!(
        retry_ans.contains("a session picked up again") && retry_ans.contains("Continue from where you stopped"),
        "expected retried turn final answer: {retry_ans}"
    );
    assert!(!retry_ans.contains("Partial aborted output"), "must not return Turn 1 partial text: {retry_ans}");

    // 2. Worker fails all retries on Quill (`fail always`) and auto-fails over to Ink:
    //    errand must stay alive across the handover and return Ink's final answer.
    let failed_over = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "fail always".into(),
        to: None,
        folders: Vec::new(),
        agent: Some("quill-acp".into()),
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 25,
    });
    assert_eq!(failed_over["errand"]["state"], "done", "{failed_over}");
    let fo_session = SessionId(failed_over["errand"]["session"].as_str().unwrap().into());
    let fo_ans = failed_over["errand"]["answer"].as_str().unwrap_or_default();
    assert!(fo_ans.contains("Continue where the previous agent stopped"), "{fo_ans}");
    let after_fo =
        sessions_when(&updates, |s| s.iter().any(|it| it.id == fo_session && it.state == SessionState::Done));
    assert_eq!(find(&after_fo, &fo_session).agent, "Ink");

    // 3. Refresh Quill's advertised model catalog, re-require computer approval (`unasked: false`),
    //    and queue a normal errand followed by a non-default model (`large`) guardrail errand
    //    (`errand-defaults-only = true`): clicking "Always" on the normal errand must NOT
    //    auto-approve the queued guardrail card!
    let refreshed = ask(Call::ListAgents { computer: String::new(), agent: Some("quill-acp".into()), refresh: true });
    assert!(!refreshed["agents"].as_array().unwrap().is_empty(), "{refreshed}");
    ask(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: false });
    let normal = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "Normal worker".into(),
        to: None,
        folders: Vec::new(),
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 0,
    });
    let normal_req_id = format!("errand-{}", normal["errand"]["id"].as_str().unwrap());
    let waiting1 = sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == caller && it.request.as_ref().is_some_and(|r| r.id == normal_req_id))
    });
    let req1 = find(&waiting1, &caller).request.unwrap();
    assert!(req1.choices.iter().any(|c| c.id == "always"), "normal card offers Always");

    let guarded = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "Expensive worker".into(),
        to: None,
        folders: Vec::new(),
        agent: Some("quill-acp".into()),
        model: Some("large".into()),
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 1,
    });
    assert_eq!(guarded["errand"]["state"], "asking", "{guarded}");
    let guarded_id = guarded["errand"]["id"].as_str().unwrap().to_owned();
    let guarded_req_id = format!("errand-{guarded_id}");
    assert!(own.choose(&caller, &req1.id, "always"));

    // Guarded errand MUST now surface its own approval card (without Always) instead of auto-running!
    let waiting2 = sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == caller && it.request.as_ref().is_some_and(|r| r.id == guarded_req_id))
    });
    let req2 = find(&waiting2, &caller).request.unwrap();
    assert!(!req2.choices.iter().any(|c| c.id == "always"), "guardrail card must not offer Always: {req2:?}");
    assert!(own.choose(&caller, &req2.id, "no"));
    let guarded_res = ask(Call::AwaitErrand { errand: guarded_id, wait: 5 });
    assert_eq!(guarded_res["errand"]["state"], "refused", "{guarded_res}");
}

#[test]
fn an_agent_looks_back_at_an_earlier_session_without_asking() {
    let (home, _host, own, updates) = on_its_own("errand-past");
    let done = |words: &str| {
        let sessions = sessions_when(&updates, |sessions| {
            sessions.iter().any(|it| it.title.contains(words) && it.state == SessionState::Done)
        });
        sessions.into_iter().find(|it| it.title.contains(words)).unwrap().id
    };
    assert!(own.send("Measure the tide in metres", &[], None, None));
    let earlier = done("metres");

    assert!(own.send(r#"use icebow.past_sessions {"query":"tide measure"}"#, &[], None, None));
    let found = last_message(&home, &done("query"));
    assert!(found.contains(&format!("\n{} \"Measure the tide in metres\"", earlier.0)), "{found}");

    let read = serde_json::json!({ "session": earlier.0, "at": 0 });
    assert!(own.send(&format!("use icebow.past_sessions {read}"), &[], None, None));
    let read = last_message(&home, &done("\"at\""));
    assert!(read.contains("at 0, the person:\n> Measure the tide in metres"), "{read}");

    for (given, none) in [
        (r#"{"failed":"tide"}"#, "No other session in this project has a failed step on record"),
        (r#"{"file":"src/tide.rs"}"#, "No other session in this project has an edit of `src/tide.rs` on record."),
    ] {
        assert!(own.send(&format!("use icebow.past_sessions {given}"), &[], None, None));
        let told = last_message(&home, &done(&given[2..8]));
        assert!(told.contains(none), "{told}");
    }
}

#[test]
fn an_agent_changes_schedules_only_as_the_person_allows() {
    let (home, _host, own, updates) = on_its_own("errand-schedules");
    // Also where agents start sessions unasked: a schedule outlives the session that makes it.
    icebow_client::ask_once(&home, Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true }).unwrap();
    let kept = || {
        let answer = icebow_client::ask_once(&home, Call::Settings {}).unwrap();
        serde_json::from_value::<Vec<icebow_proto::Schedule>>(answer["settings"]["schedules"].clone()).unwrap()
    };
    let ended = |of: &SessionId| {
        sessions_when(&updates, |sessions| {
            sessions.iter().any(|session| session.id == *of && session.state == SessionState::Done)
        });
        last_message(&home, of)
    };
    let answers = |given: serde_json::Value, title: &str, choice: &str| {
        assert!(own.send(&format!("use icebow.manage_schedule {given}"), &[], None, None));
        let (asking, request) = asked(&updates);
        assert_eq!(request.title, title);
        assert!(own.choose(&asking, &request.id, choice));
        ended(&asking)
    };
    let create = serde_json::json!({
        "action": "create", "request": "Look around", "time": "09:30", "days": ["mon"], "agent": "Wren"
    });

    let said = answers(create.clone(), "Do this on a schedule on this computer?", "no");
    assert!(said.contains("The person said no. No schedule was changed."), "{said}");
    assert!(kept().is_empty());

    let said = answers(create, "Do this on a schedule on this computer?", "ask");
    let made = kept().remove(0);
    assert!(said.contains(&format!("{}: every Monday at 09:30, in no project, with Wren", made.id)), "{said}");
    assert_eq!((made.text.as_str(), made.agent.as_deref()), ("Look around", Some("wren-acp")));

    assert!(own.send("use icebow.list_schedules {}", &[], None, None));
    let listing = sessions_when(&updates, |sessions| {
        sessions.iter().any(|it| it.title.contains("list_schedules") && it.state == SessionState::Done)
    });
    let listing = listing.into_iter().find(|it| it.title.contains("list_schedules")).unwrap();
    assert!(last_message(&home, &listing.id).contains(&made.id), "it is read without asking");

    let pause = serde_json::json!({ "action": "update", "id": made.id, "paused": true });
    answers(pause, "Change this schedule on this computer?", "ask");
    assert!(kept()[0].paused && kept()[0].next_ms.is_none());

    let start = serde_json::json!({ "action": "start", "id": made.id });
    let said = answers(start, "Start this scheduled work on this computer now?", "ask");
    let begun = kept()[0].session.clone().expect("it began a session");
    assert!(said.contains(&format!("as session {}", begun.0)), "{said}");

    let remove = serde_json::json!({ "action": "remove", "id": made.id });
    answers(remove, "Remove this schedule from this computer?", "ask");
    assert!(kept().is_empty());
}

#[test]
fn team_access_controls_start_session_consult_auto_routing_and_failover() {
    let home = home("errand-team-access");
    let known = |id: &str, name: &str| KnownAgent {
        id: id.into(),
        name: name.into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("quill-acp", "Quill"), known("ink-acp", "Ink")],
        editors: Vec::new(),
        tool: Some(Program::At(env!("CARGO_BIN_EXE_icebowd").into())),
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    let ask = |call| icebow_client::ask_once(&home, call).unwrap();
    ask(Call::Set { key: "agent".into(), value: "quill-acp".into() });
    ask(Call::Set { key: "auto_failover".into(), value: "true".into() });
    ask(Call::Set { key: "failover_order".into(), value: "quill-acp,ink-acp".into() });
    ask(Call::Set { key: "team-access:ink-acp".into(), value: "manual_only".into() });
    ask(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true });

    let listed = ask(Call::ListAgents { computer: String::new(), agent: None, refresh: false });
    let ink_entry = listed["agents"].as_array().unwrap().iter().find(|a| a["id"] == "ink-acp").unwrap();
    assert_eq!(ink_entry["team_access"], "manual_only");
    let quill_entry = listed["agents"].as_array().unwrap().iter().find(|a| a["id"] == "quill-acp").unwrap();
    assert_eq!(quill_entry["team_access"], "allowed");

    let started = ask(Call::Send(Saying { text: "Coordinator".into(), ..Saying::default() }));
    let caller = SessionId(started["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| s.iter().any(|it| it.id == caller && it.state == SessionState::Done));

    // 1. ManualOnly refuses explicit start_session immediately even with auto-allow on.
    let blocked = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "Check docs".into(),
        to: None,
        folders: Vec::new(),
        agent: Some("ink-acp".into()),
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 5,
    });
    assert_eq!(blocked["errand"]["state"], "failed", "{blocked}");
    let why = blocked["errand"]["says"].as_str().unwrap_or_default();
    assert!(why.contains("manual-only") && why.contains("Quill"), "{why}");

    // 2. ManualOnly blocks autonomous MCP consult, while human @ink consult (direct OR mid-sentence
    //    @ink mention in the person's message) still succeeds.
    let consult_args = serde_json::json!({ "agent": "ink", "request": "Second opinion", "seconds": 10 });
    assert!(own.send(&format!("use icebow.consult {consult_args}"), &[], None, None));
    let consulted = sessions_when(&updates, |s| {
        s.iter().any(|it| it.id != caller && it.title.contains("consult") && it.state == SessionState::Done)
    });
    let agent_consult_session = consulted.iter().find(|it| it.id != caller && it.title.contains("consult")).unwrap();
    let msg = last_message(&home, &agent_consult_session.id);
    assert!(msg.contains("manual-only") && msg.contains("Quill"), "{msg}");

    // Mid-sentence human @ink mention grants one-turn consult even while Ink is ManualOnly.
    let mid_sentence = ask(Call::Send(Saying {
        text: format!("use icebow.consult {consult_args}"),
        providers: vec!["ink".into()],
        ..Saying::default()
    }));
    let mid_sid = SessionId(mid_sentence["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| s.iter().any(|it| it.id == mid_sid && it.state == SessionState::Done));
    let mid_msg = last_message(&home, &mid_sid);
    assert!(mid_msg.contains("\"state\": \"done\"") && mid_msg.contains("ink-acp"), "{mid_msg}");

    let human_consult = ask(Call::Consult(icebow_proto::ConsultSidecar {
        session: Some(caller.clone()),
        agent: "ink".into(),
        text: "Human @ink check".into(),
        wait_seconds: Some(15),
        ..icebow_proto::ConsultSidecar::default()
    }));
    assert_eq!(human_consult["agent"], "ink-acp", "{human_consult}");
    assert_eq!(human_consult["state"], "done", "{human_consult}");

    // 3. Switch Ink to Ask: start_session pauses at approval card without Always even when unasked.
    ask(Call::Set { key: "team-access:ink-acp".into(), value: "ask".into() });
    let ask_errand = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "Ask gated work".into(),
        to: None,
        folders: Vec::new(),
        agent: Some("ink-acp".into()),
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 1,
    });
    assert_eq!(ask_errand["errand"]["state"], "asking", "{ask_errand}");
    let eid = ask_errand["errand"]["id"].as_str().unwrap().to_owned();
    let req_id = format!("errand-{eid}");
    let waiting = sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == caller && it.request.as_ref().is_some_and(|r| r.id == req_id))
    });
    let req = find(&waiting, &caller).request.unwrap();
    assert!(!req.choices.iter().any(|c| c.id == "always"), "Ask card must not offer Always: {req:?}");
    assert!(own.choose(&caller, &req.id, "ask"));
    let approved = ask(Call::AwaitErrand { errand: eid, wait: 15 });
    assert_eq!(approved["errand"]["state"], "done", "{approved}");

    // 4. Ask also pauses autonomous MCP consult and respects Decline and Allow.
    let ask_consult = serde_json::json!({ "agent": "ink", "request": "Review patch", "seconds": 15 });
    assert!(own.send(&format!("use icebow.consult {ask_consult}"), &[], None, None));
    let (asking_s, consult_req) = asked(&updates);
    assert_eq!(consult_req.title, "Consult Ink?");
    assert!(own.choose(&asking_s, &consult_req.id, "reject"));
    sessions_when(&updates, |s| s.iter().any(|it| it.id == asking_s && it.state == SessionState::Done));
    let declined_msg = last_message(&home, &asking_s);
    assert!(declined_msg.contains("declined consulting Ink"), "{declined_msg}");

    assert!(own.send(&format!("use icebow.consult {ask_consult}"), &[], None, None));
    let (asking_s2, consult_req2) = asked(&updates);
    assert_eq!(consult_req2.title, "Consult Ink?");
    assert!(own.choose(&asking_s2, &consult_req2.id, "allow"));
    sessions_when(&updates, |s| s.iter().any(|it| it.id == asking_s2 && it.state == SessionState::Done));
    let allowed_msg = last_message(&home, &asking_s2);
    assert!(allowed_msg.contains("\"state\": \"done\"") && allowed_msg.contains("ink-acp"), "{allowed_msg}");
}
