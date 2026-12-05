mod common;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::Duration,
};

use common::{Person, connected, device, elsewhere, home, invited, scripted_agent, sessions_when, until};
use gannet_client::{By, Client, Update};
use gannet_proto::{Asker, Call, Computer, Request, Saying, SessionId, SessionState, SessionSummary};
use gannetd::{Config, KnownAgent, Program, Running};

/// How long a program copied anew may take to start: macOS checks it the first time it runs, for
/// longer on a busy Mac.
#[cfg(unix)]
const FIRST_RUN: Duration = Duration::from_secs(60);

fn computer(home: &Path, tools: bool) -> Running {
    let tool = tools.then(|| Program::At(env!("CARGO_BIN_EXE_gannetd").into()));
    gannetd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(common::scripted_agent()),
        agents: Vec::new(),
        editors: Vec::new(),
        tool,
        link: true,
        relays: Some(gannet_link::Relays::Off),
    })
    .unwrap()
}

struct Pair {
    mac_home: PathBuf,
    pc_home: PathBuf,
    mac: Client,
    mac_updates: Receiver<Update>,
    pc_updates: Receiver<Update>,
    _pc: Client,
    _hosts: (Running, Running),
}

fn pair(name: &str) -> Pair {
    let (mac_home, pc_home) = (home(&format!("{name}-mac")), home(&format!("{name}-pc")));
    let hosts = (computer(&mac_home, true), computer(&pc_home, false));
    let (mac, mac_updates) = device(&mac_home);
    let (pc, pc_updates) = device(&pc_home);
    connected(&mac_updates);
    connected(&pc_updates);
    assert!(mac.does(Call::Set { key: "name".into(), value: "The Mac".into() }));
    until(&mac_updates, |update| matches!(update, Update::Settings(_)).then_some(()));
    assert!(pc.does(Call::Set { key: "name".into(), value: "The studio PC".into() }));
    until(&pc_updates, |update| matches!(update, Update::Settings(_)).then_some(()));
    assert!(pc.does(Call::Invite {}));
    let code = invited(&pc_updates);
    let joined = gannet_client::join(&mac_home, &code, "The Mac", true).unwrap();
    assert_eq!(joined.name.as_deref(), Some("The studio PC"));
    Pair { mac_home, pc_home, mac, mac_updates, pc_updates, _pc: pc, _hosts: hosts }
}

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
            let worked: Vec<String> =
                steps
                    .iter()
                    .filter(|step| !matches!(step.by, By::Answer | By::Spawned))
                    .map(|step| step.text.clone())
                    .collect();
            (worked.len() >= at_least).then_some(worked)
        }
        _ => None,
    })
}

fn sessions_of(home: &Path) -> Vec<SessionSummary> {
    let (_reader, updates) = device(home);
    until(&updates, |update| match update {
        Update::Sessions(sessions) => Some(sessions.clone()),
        _ => None,
    })
}

fn computers(updates: &Receiver<Update>) -> Vec<Computer> {
    until(updates, |update| match update {
        Update::Computers(computers) => Some(computers.clone()),
        _ => None,
    })
}

#[test]
fn an_agent_asks_another_computer_once_the_person_says_it_may() {
    let both = pair("errand");
    assert!(both.mac.send("delegate to The studio PC: Build it and deliver the build", &[], None, None));
    let (session, request) = asked(&both.mac_updates);
    assert_eq!(request.title, "Ask The studio PC to do this?");
    assert_eq!(request.what.as_deref(), Some("Build it and deliver the build"));
    let names: Vec<&str> = request.choices.iter().map(|choice| choice.name.as_str()).collect();
    let always = "Yes, and let agents on this computer ask The studio PC without asking you first";
    assert_eq!(names, ["Yes", always, "No"]);
    assert!(sessions_of(&both.pc_home).is_empty());
    assert!(both.mac.choose(&session, &request.id, "ask"));
    let built = sessions_when(&both.pc_updates, |sessions| {
        first_is(SessionState::Done)(sessions) && sessions[0].handed.is_some()
    });
    assert_eq!(built[0].title, "Build it and deliver the build");
    let theirs = steps(&both.pc_home, &built[0].id, 1);
    let by =
        "Asked by the agent of \u{201c}delegate to The studio PC: Build it and deliver the build\u{201d} on The Mac";
    assert_eq!(theirs[0], by);
    let done = sessions_when(&both.mac_updates, first_is(SessionState::Done)).remove(0);
    assert_eq!(done.says, "Asked. It is done, on The studio PC.");
    let brought = both.mac_home.join("received").join(&session.0).join("tide tables 1.txt");
    assert_eq!(std::fs::read_to_string(brought).unwrap(), "Built in turn 1.\n");
    let steps = steps(&both.mac_home, &session, 4);
    assert_eq!(
        steps,
        [
            "You chose \u{201c}Yes\u{201d}",
            "Asked The studio PC: Build it and deliver the build",
            "The studio PC finished: Looked. This is turn 1 of a new session, in general with 0 more.",
            "Brought a file back from The studio PC",
        ]
    );
}

#[test]
fn told_no_nothing_is_asked_and_an_unknown_computer_is_said_to_be_one() {
    let both = pair("errand-no");
    assert!(both.mac.send("delegate to The studio PC: Wipe the build folder", &[], None, None));
    let (session, request) = asked(&both.mac_updates);
    assert!(both.mac.choose(&session, &request.id, "no"));
    let done = sessions_when(&both.mac_updates, first_is(SessionState::Done)).remove(0);
    assert_eq!(done.says, "Asked. The person said no: nothing was passed to The studio PC.");
    assert!(sessions_of(&both.pc_home).is_empty());
    assert!(both.mac.send("delegate to The laptop: Build it", &[], None, None));
    let unknown = sessions_when(&both.mac_updates, |sessions| {
        first_is(SessionState::Done)(sessions) && sessions[0].id != session
    });
    assert_eq!(unknown[0].says, "Asked. No computer called The laptop is paired with this one.");
    assert!(sessions_of(&both.pc_home).is_empty());
}

#[test]
fn a_computer_may_be_asked_unasked_from_then_on_until_that_is_taken_back() {
    let both = pair("errand-always");
    assert!(both.mac.does(Call::Computers {}));
    let before = computers(&both.mac_updates);
    assert_eq!((before[0].name.as_str(), before[0].unasked), ("The studio PC", false));
    assert!(both.mac.send("delegate to The studio PC: Build it", &[], None, None));
    let (first, request) = asked(&both.mac_updates);
    assert!(both.mac.choose(&first, &request.id, "always"));
    sessions_when(&both.mac_updates, first_is(SessionState::Done));
    assert!(both.mac.does(Call::Computers {}));
    assert!(computers(&both.mac_updates)[0].unasked);
    assert!(both.mac.send("delegate to The studio PC: Build it again", &[], None, None));
    let second = until(&both.mac_updates, |update| match update {
        Update::Sessions(sessions) if sessions[0].id != first => {
            assert_ne!(sessions[0].state, SessionState::Waiting, "the person was asked again");
            (sessions[0].state == SessionState::Done).then(|| sessions[0].clone())
        }
        _ => None,
    });
    assert_eq!(second.says, "Asked. It is done, on The studio PC.");
    assert_eq!(sessions_of(&both.pc_home).len(), 2);
    let mac_at_pc = gannet_link::others(&both.pc_home).remove(0);
    let (far, far_updates) = elsewhere(&mac_at_pc, "The studio PC", None);
    connected(&far_updates);
    let refused = |call: Call| {
        assert!(far.does(call));
        until(&far_updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        })
    };
    let pc = before[0].id.clone();
    assert_eq!(
        refused(Call::Unasked { host: pc.clone(), unasked: false }),
        "Which computers a host\u{2019}s agents may ask is chosen on the host's own screen."
    );
    let errand = Call::Errand {
        session: second.id.clone(),
        computer: "The studio PC".into(),
        text: "Build".into(),
        to: None,
        folders: Vec::new(),
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        wait: 1,
    };
    assert_eq!(refused(errand), "An agent passes work to another session from the machine its host is on.");
    assert_eq!(refused(Call::Survey {}), "An agent passes work to another session from the machine its host is on.");
    assert!(both.mac.does(Call::Unasked { host: pc, unasked: false }));
    assert!(!computers(&both.mac_updates)[0].unasked);
    assert!(both.mac.send("delegate to The studio PC: And once more", &[], None, None));
    let (third, request) = asked(&both.mac_updates);
    assert!(both.mac.choose(&third, &request.id, "no"));
    sessions_when(&both.mac_updates, first_is(SessionState::Done));
    assert_eq!(sessions_of(&both.pc_home).len(), 2);
}

#[test]
fn stopping_the_session_that_asked_stops_what_it_asked_for() {
    let both = pair("errand-stop");
    assert!(both.mac.send("delegate to The studio PC: A slow build", &[], None, None));
    let (session, request) = asked(&both.mac_updates);
    assert!(both.mac.choose(&session, &request.id, "ask"));
    sessions_when(&both.pc_updates, first_is(SessionState::Running));
    assert!(both.mac.stop(&session));
    let stopped = sessions_when(&both.pc_updates, first_is(SessionState::Stopped)).remove(0);
    assert_eq!((stopped.title.as_str(), stopped.says.as_str()), ("A slow build", "Stopped by you."));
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
    let host = gannetd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("quill-acp", "Quill"), known("wren-acp", "Wren")],
        editors: Vec::new(),
        tool: Some(Program::At(env!("CARGO_BIN_EXE_gannetd").into())),
        link: false,
        relays: Some(gannet_link::Relays::Off),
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
    let given = serde_json::json!({ "request": "Look around", "folders": [web, api], "agent": "Wren" });
    assert!(own.send(&format!("use gannet.start_session {given}"), &[], None, None));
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
    assert!(theirs[0].starts_with("Asked by the agent of \u{201c}use gannet.start_session"), "{theirs:?}");
    let done = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
    });
    let done = done.into_iter().find(|session| session.id == asking).unwrap();
    assert_eq!(done.says, "Asked. It is done, on The Mac.");
    let mine = steps(&home, &asking, 3);
    assert_eq!(mine[1], "Started a session: Look around");
    assert!(mine[2].starts_with("The new session finished: Looked."), "{mine:?}");
}

/// Has the agent ask for two sessions on its own computer at once, "Look around" and "Tidy up",
/// and hold on once the person is being asked for both: the session that asks, and what it shows.
fn two_at_once(own: &Client, updates: &Receiver<Update>) -> (SessionId, Request) {
    let look = serde_json::json!({ "request": "Look around", "seconds": 1 });
    let tidy = serde_json::json!({ "request": "Tidy up", "seconds": 1 });
    let said =
        format!("use gannet.start_session {look}\nuse gannet.start_session {tidy}\nwithout waiting, and hold on");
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
fn what_gannet_asks_for_an_agent_while_it_asks_already_waits_its_turn_and_each_goes_on_once_allowed() {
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
fn what_gannet_asks_for_an_agent_stays_after_its_turn_and_the_session_rests_once_it_is_answered() {
    let (_home, _host, own, updates) = on_its_own("errand-after");
    let look = serde_json::json!({ "request": "Look around", "seconds": 1 });
    assert!(own.send(&format!("use gannet.start_session {look}\nwithout waiting"), &[], None, None));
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
    let message = format!("use gannet.message_session {given}");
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
            let newest = sessions.iter().max_by_key(|session| session.id.0[1..].parse::<u32>().unwrap()).unwrap();
            assert_ne!(newest.state, SessionState::Waiting, "the person was asked again");
            (newest.id != asking && newest.state == SessionState::Done).then(|| newest.clone())
        }
        _ => None,
    });
    assert_eq!(second.says, "Asked. It is done, on The Mac.");
    let far = Asker { session: second.id.clone(), title: "Far along".into(), on: "The Mac".into(), hops: 3 };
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
    assert!(own.send(&format!("use gannet.draw {given}"), &[], None, None));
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
    assert!(own.send(&format!("use gannet.draw {given}"), &[], None, None));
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
fn a_session_on_one_computer_messages_one_on_another_and_each_is_described_to_the_agent() {
    let both = pair("errand-across");
    let (own, own_updates) = (&both.mac, &both.mac_updates);
    assert!(both._pc.send("Look around", &[], None, None));
    let theirs = sessions_when(&both.pc_updates, first_is(SessionState::Done)).remove(0);
    let surveyed: Vec<gannet_proto::Described> =
        serde_json::from_value(gannet_client::ask_once(&both.mac_home, Call::Survey {}).unwrap()["computers"].clone())
            .unwrap();
    let names: Vec<(&str, bool)> = surveyed.iter().map(|computer| (computer.name.as_str(), computer.here)).collect();
    assert_eq!(names, [("The Mac", true), ("The studio PC", false)]);
    let pc = &surveyed[1];
    assert!(pc.unreached.is_none() && !pc.system.is_empty(), "{pc:?}");
    assert_eq!(pc.sessions[0].id, theirs.id);
    let given = serde_json::json!({ "session": theirs.id.0, "computer": "The studio PC", "message": "Now the tests" });
    assert!(own.send(&format!("use gannet.message_session {given}"), &[], None, None));
    let (asking, request) = asked(own_updates);
    assert_eq!(request.title, "Pass this to \u{201c}Look around\u{201d} on The studio PC?");
    assert!(own.choose(&asking, &request.id, "ask"));
    let went_on =
        sessions_when(&both.pc_updates, |sessions| sessions[0].turns == 2 && first_is(SessionState::Done)(sessions));
    assert_eq!(went_on[0].id, theirs.id);
    let done = sessions_when(own_updates, first_is(SessionState::Done)).remove(0);
    assert_eq!(done.says, "Asked. It is done, on The studio PC.");
    let said = last_message(&both.mac_home, &asking);
    assert!(said.contains("Its agent said:\n\n**Looked.** This is turn 2"), "{said}");
}

#[test]
fn a_message_to_a_working_session_reaches_it_at_once_and_it_carries_on_with_its_work() {
    let (home, _host, own, updates) = on_its_own("errand-steer");
    assert!(own.does(Call::Unasked { host: gannet_proto::HostId("here".into()), unasked: true }));
    until(&updates, |update| matches!(update, Update::Computers(_)).then_some(()));
    assert!(own.send("Work steadily", &[], None, None));
    let first = sessions_when(&updates, first_is(SessionState::Running)).remove(0);
    let given = serde_json::json!({ "session": first.id.0, "message": "Heads-up: I am changing along.rs" });
    assert!(own.send(&format!("use gannet.message_session {given}"), &[], None, None));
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
    assert!(own.does(Call::Unasked { host: gannet_proto::HostId("here".into()), unasked: true }));
    until(&updates, |update| matches!(update, Update::Computers(_)).then_some(()));
    assert!(own.send("Look around", &[], None, None));
    let first = sessions_when(&updates, first_is(SessionState::Done)).remove(0);
    assert!(own.send("Now wind down", &[], Some(&first.id), None));
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == first.id && s.state == SessionState::Running));
    let given = serde_json::json!({ "session": first.id.0, "message": "What came of it?" });
    assert!(own.send(&format!("use gannet.message_session {given}"), &[], None, None));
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
    assert!(own.send(&format!("use gannet.claim {first}\nand hold on"), &[], None, None));
    let holder = holding(&updates);
    assert_eq!(
        (holder.claims[0].what.as_str(), holder.claims[0].why.as_str()),
        ("iOS Simulator", "Running the UI tests")
    );
    let second = serde_json::json!({ "what": "ios simulator", "why": "Taking screenshots", "seconds": 60 });
    assert!(own.send(&format!("use gannet.claim {second}"), &[], None, None));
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
    assert!(own.send(&format!("use gannet.claim {first}\nand hold on"), &[], None, None));
    let holder = holding(&updates);
    let second = serde_json::json!({ "what": "The Screen", "why": "Looking", "seconds": 1 });
    assert!(own.send(&format!("use gannet.claim {second}"), &[], None, None));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id != holder.id && session.state == SessionState::Done)
    });
    let waiter = all.iter().find(|session| session.id != holder.id).unwrap().id.clone();
    let said = last_message(&home, &waiter);
    let held = format!("The Screen is held by session {} \u{201c}", holder.id.0);
    assert!(said.starts_with(&format!("**Asked.** {held}")), "{said}");
    assert!(said.contains("for under a minute: Clicking through Settings. Call claim again"), "{said}");
    assert!(own.send("use gannet.list_computers {}", &[], None, None));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().filter(|session| session.id != holder.id && session.state == SessionState::Done).count() == 2
    });
    let lister = all.iter().find(|session| session.id != holder.id && session.id != waiter).unwrap().id.clone();
    let said = last_message(&home, &lister);
    let listed =
        format!("Claimed, for one session at a time (claim waits for them):\n  - the screen, by {}", holder.id.0);
    assert!(said.contains(&listed), "{said}");
}

#[test]
fn an_agent_lets_go_of_what_it_claimed_and_another_session_has_it_at_once() {
    let (home, _host, own, updates) = on_its_own("claim-release");
    let claim = serde_json::json!({ "what": "Gannet's target folder", "why": "Building" });
    let again = serde_json::json!({ "what": "gannet's TARGET folder", "why": "Building" });
    let release = serde_json::json!({ "what": "Gannet's target folder" });
    let script =
        format!("use gannet.claim {claim}\nuse gannet.claim {again}\nuse gannet.release_claim {release}\nand hold on");
    assert!(own.send(&script, &[], None, None));
    let released = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|session| session.says == "Released Gannet's target folder")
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
    assert_eq!(mine, "Claimed Gannet's target folder / Released Gannet's target folder");
    let next = serde_json::json!({ "what": "gannet's target folder", "why": "Testing", "seconds": 1 });
    assert!(own.send(&format!("use gannet.claim {next}"), &[], None, None));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id != holder.id && session.state == SessionState::Done)
    });
    let next = all.iter().find(|session| session.id != holder.id).unwrap().id.clone();
    let said = last_message(&home, &next);
    assert!(said.starts_with("**Asked.** gannet's target folder is yours"), "{said}");
    assert!(own.stop(&holder.id));
}

#[test]
fn a_session_doing_work_for_the_holder_uses_what_the_holder_claimed() {
    let (home, _host, own, updates) = on_its_own("claim-for");
    let claim = serde_json::json!({ "what": "iOS simulator", "why": "Testing the app" });
    let theirs = serde_json::json!({ "what": "iOS simulator", "why": "Running the tests", "seconds": 5 });
    let start = serde_json::json!({ "request": format!("use gannet.claim {theirs}") });
    assert!(own.send(&format!("use gannet.claim {claim}\nuse gannet.start_session {start}"), &[], None, None));
    let (asking, request) = asked(&updates);
    assert!(own.choose(&asking, &request.id, "ask"));
    let all = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id == asking && session.state == SessionState::Done)
    });
    let helper = all.iter().find(|session| session.id != asking).unwrap().id.clone();
    let said = last_message(&home, &helper);
    assert!(said.contains("so it holds it for you too: go ahead without a claim of your own"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_host_whose_folder_is_moved_while_it_runs_gives_its_agents_gannets_tools_from_where_it_is_now() {
    let (home, place) = (home("folder-moved"), home("folder-moved-program"));
    let (before, after) = (place.join("before"), place.join("after"));
    std::fs::create_dir_all(&before).unwrap();
    let program = before.join("gannetd");
    std::fs::copy(env!("CARGO_BIN_EXE_gannetd"), &program).unwrap();
    let serving = std::process::Command::new(&program)
        .arg("serve")
        .env("GANNET_HOME", &home)
        .env("GANNET_RELAY", "off")
        .env("GANNET_AGENT", serde_json::to_string(&scripted_agent()).unwrap())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let _host = common::Daemon(serving);
    let (own, updates) = device(&home);
    let up = |update: &Update| (*update == Update::Link(gannet_client::Link::Connected)).then_some(());
    common::until_within(&updates, FIRST_RUN, up);
    std::fs::rename(&before, &after).unwrap();
    assert!(own.send("use gannet.list_computers {}", &[], None, None));
    let session = sessions_when(&updates, first_is(SessionState::Done)).remove(0).id;
    let said = last_message(&home, &session);
    assert!(said.starts_with("**Asked.**"), "{said}");
    let _ = std::fs::remove_dir_all(&place);
}

#[test]
fn withdrawing_a_delegated_message_ends_only_that_errand() {
    let home = home("errand-withdraw");
    let _host = common::host(&home, 30_000);
    let (client, updates) = device(&home);
    connected(&updates);
    let ask = |call| gannet_client::ask_once(&home, call).unwrap();
    ask(Call::Unasked { host: gannet_proto::HostId("here".into()), unasked: true });
    let start = |text: &str| {
        let sent = ask(Call::Send(Saying { text: text.into(), ..Saying::default() }));
        SessionId(sent["session"].as_str().unwrap().into())
    };
    let target = start("Still working");
    let caller = start("Delegate a follow-up");
    let errand = ask(Call::Errand {
        session: caller,
        computer: String::new(),
        text: "Later".into(),
        to: Some(target.clone()),
        folders: vec![],
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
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
    let ask = |call| gannet_client::ask_once(&home, call).unwrap();
    ask(Call::Unasked { host: gannet_proto::HostId("here".into()), unasked: true });
    let start = |text: &str| {
        let sent = ask(Call::Send(Saying { text: text.into(), ..Saying::default() }));
        SessionId(sent["session"].as_str().unwrap().into())
    };
    let caller = start("Delegate");
    let target = start("First turn");
    let result = ask(Call::Errand {
        session: caller,
        computer: String::new(),
        text: "Second turn".into(),
        to: Some(target),
        folders: vec![],
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        wait: 5,
    });
    assert_eq!(result["errand"]["state"], "done", "{result}");
    let answer = result["errand"]["answer"].as_str().unwrap();
    assert!(answer.contains("Second turn") && !answer.contains("First turn"), "{answer}");
}

#[test]
fn settling_a_session_cascades_to_pure_helper_children_and_grandchildren_only() {
    let (_home, _host, own, updates) = on_its_own("errand-cascade-local");
    assert!(own.does(Call::Unasked { host: gannet_proto::HostId("here".into()), unasked: true }));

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
    let grandchild = serde_json::json!({ "request": "Grandchild task" });
    let child_with_grandchild = serde_json::json!({ "request": format!("use gannet.start_session {grandchild}") });
    let child_promoted = serde_json::json!({ "request": "Promoted child" });
    let msg_existing = serde_json::json!({ "session": existing_id.0, "message": "Ping from parent" });
    let parent_prompt = format!(
        "use gannet.start_session {child_with_grandchild}\n\
         use gannet.start_session {child_promoted}\n\
         use gannet.message_session {msg_existing}"
    );
    assert!(own.send(&parent_prompt, &[], None, None));

    let all_done = sessions_when(&updates, |s| s.len() == 5 && s.iter().all(|it| it.state == SessionState::Done));
    let parent_id = all_done.iter().find(|it| it.title.starts_with("use gannet.start_session")).unwrap().id.clone();
    let child1_id =
        all_done.iter().find(|it| it.id != parent_id && it.title.contains("Grandchild task")).unwrap().id.clone();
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
fn settling_a_session_skips_running_children() {
    let (_home, _host, own, updates) = on_its_own("errand-cascade-running");
    assert!(own.does(Call::Unasked { host: gannet_proto::HostId("here".into()), unasked: true }));

    // Parent starts a slow child with a 1s wait (escaping 's' in JSON so the parent prompt itself
    // does not match "slow"), so the parent finishes Done while the child is still Running.
    assert!(own.send(
        "use gannet.start_session {\"request\":\"A \\u0073low build\",\"seconds\":1}\nwithout waiting",
        &[],
        None,
        None
    ));
    let ready = sessions_when(&updates, |s| {
        s.iter().any(|it| it.title == "A slow build" && it.state == SessionState::Running)
            && s.iter().any(|it| it.title.starts_with("use gannet.start_session") && it.state == SessionState::Done)
    });
    let parent_id = ready.iter().find(|it| it.title.starts_with("use gannet.start_session")).unwrap().id.clone();
    let child_id = ready.iter().find(|it| it.title == "A slow build").unwrap().id.clone();

    assert!(own.does(Call::Settle { session: parent_id.clone() }));
    let after = sessions_when(&updates, |s| find(s, &parent_id).settled);
    assert!(find(&after, &parent_id).settled);
    assert_eq!(find(&after, &child_id).state, SessionState::Running);
    assert!(!find(&after, &child_id).settled, "running child must not be settled");
    assert!(own.stop(&child_id));
}

#[test]
fn settling_a_session_cascades_to_remote_pure_helpers_and_handles_offline_peers() {
    let both = pair("errand-cascade-remote");
    assert!(both.mac.does(Call::Computers {}));
    let pc_id = computers(&both.mac_updates)[0].id.clone();
    assert!(both.mac.does(Call::Unasked { host: pc_id, unasked: true }));

    // Parent on The Mac starts two remote children on The studio PC.
    let first = serde_json::json!({ "computer": "The studio PC", "request": "Remote pure helper" });
    let second = serde_json::json!({ "computer": "The studio PC", "request": "Remote promoted helper" });
    let prompt = format!("use gannet.start_session {first}\nuse gannet.start_session {second}");
    assert!(both.mac.send(&prompt, &[], None, None));

    let pc_done =
        sessions_when(&both.pc_updates, |s| s.len() == 2 && s.iter().all(|it| it.state == SessionState::Done));
    let pure_id = pc_done.iter().find(|it| it.title == "Remote pure helper").unwrap().id.clone();
    let promoted_id = pc_done.iter().find(|it| it.title == "Remote promoted helper").unwrap().id.clone();
    let mac_done = sessions_when(&both.mac_updates, first_is(SessionState::Done));
    let parent_id = mac_done[0].id.clone();

    // Human follows up directly in `promoted_id` on The studio PC (rule #3).
    assert!(both._pc.send("Human takeover", &[], Some(&promoted_id), None));
    sessions_when(&both.pc_updates, |s| {
        s.iter().any(|it| it.id == promoted_id && it.state == SessionState::Done && it.turns == 2)
    });

    // Settling parent on The Mac cascades to `pure_id` on The studio PC, skipping `promoted_id`.
    assert!(both.mac.does(Call::Settle { session: parent_id.clone() }));
    let mac_after = sessions_when(&both.mac_updates, |s| find(s, &parent_id).settled);
    assert!(find(&mac_after, &parent_id).settled);
    let pc_after = sessions_when(&both.pc_updates, |s| find(s, &pure_id).settled);
    assert!(find(&pc_after, &pure_id).settled, "remote pure helper should settle");
    assert!(!find(&pc_after, &promoted_id).settled, "remote child with human turn must not auto-settle");

    // Offline peer check: start another remote child, drop The studio PC, and settle the new parent.
    assert!(both.mac.send("delegate to The studio PC: Offline peer test", &[], None, None));
    sessions_when(&both.pc_updates, |s| {
        s.iter().any(|it| it.title == "Offline peer test" && it.state == SessionState::Done)
    });
    let second_parent = sessions_when(&both.mac_updates, |s| {
        s.iter().any(|it| it.title.contains("Offline peer test") && it.state == SessionState::Done)
    })
    .into_iter()
    .find(|it| it.title.contains("Offline peer test"))
    .unwrap()
    .id;

    let Pair { mac, mac_updates, _hosts: (_mac_host, pc_host), .. } = both;
    drop(pc_host);
    assert!(mac.does(Call::Settle { session: second_parent.clone() }));
    let settled_offline = sessions_when(&mac_updates, |s| find(s, &second_parent).settled);
    assert!(find(&settled_offline, &second_parent).settled, "parent settles cleanly even when remote peer is offline");
}
