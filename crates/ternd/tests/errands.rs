//! A session's agent has work done in another session: on another computer, two hosts in this
//! process paired as two computers are, each with the scripted agent; or on its own computer,
//! in folders and with an agent it names, or in a session that is there already. The asking
//! agent is given Tern's own tools, as `ternd tool` serves them, and the person at its screen is
//! asked before anything is passed on.

mod common;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::Duration,
};

use common::{Person, connected, device, elsewhere, home, invited, scripted_agent, sessions_when, until};
use tern_client::{Client, Update};
use tern_proto::{Asker, Call, Computer, Request, Saying, SessionId, SessionState, SessionSummary};
use ternd::{Config, KnownAgent, Running};

fn computer(home: &Path, tools: bool) -> Running {
    // The tools are this crate's own program, which cargo builds beside the tests.
    let tool = tools.then(|| vec![env!("CARGO_BIN_EXE_ternd").to_owned(), "tool".to_owned()]);
    ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(common::scripted_agent()),
        agents: Vec::new(),
        editors: Vec::new(),
        tool,
        link: true,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap()
}

/// Two computers that see each other's sessions: the Mac, whose agent has Tern's tools, and
/// "The studio PC". Each with its own screen.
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
    let joined = tern_client::join(&mac_home, &code, "The Mac", true).unwrap();
    assert_eq!(joined.name.as_deref(), Some("The studio PC"));
    Pair { mac_home, pc_home, mac, mac_updates, pc_updates, _pc: pc, _hosts: hosts }
}

fn first_is(state: SessionState) -> impl Fn(&[SessionSummary]) -> bool {
    move |sessions| sessions.first().is_some_and(|session| session.state == state)
}

/// The Mac's newest session once it waits for the person, and what it asks them.
fn asked(updates: &Receiver<Update>) -> (SessionId, Request) {
    let waiting = sessions_when(updates, first_is(SessionState::Waiting)).remove(0);
    (waiting.id, waiting.request.expect("a session that waits says what for"))
}

/// What a host's own screen is shown of a session's steps, read on a connection of its own.
fn steps(home: &Path, session: &SessionId, at_least: usize) -> Vec<String> {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if of == session && steps.len() >= at_least => {
            Some(steps.iter().map(|step| step.text.clone()).collect())
        }
        _ => None,
    })
}

/// The sessions a host has, as a device that has just connected is told.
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
    // The person is asked on the session that asks, with the request in full. The agent's own
    // asking to be allowed the tool was answered by the host, and never reached them.
    let (session, request) = asked(&both.mac_updates);
    assert_eq!(request.title, "Ask The studio PC to do this?");
    assert_eq!(request.what.as_deref(), Some("Build it and deliver the build"));
    let names: Vec<&str> = request.choices.iter().map(|choice| choice.name.as_str()).collect();
    let always = "Yes, and let agents on this computer ask The studio PC without asking you first";
    assert_eq!(names, ["Yes", always, "No"]);
    // Until they answer, nothing has reached the other computer.
    assert!(sessions_of(&both.pc_home).is_empty());
    assert!(both.mac.choose(&session, &request.id, "ask"));
    // The PC does it as a session of its own, with its own agent, and hands a file over.
    let built = sessions_when(&both.pc_updates, |sessions| {
        first_is(SessionState::Done)(sessions) && sessions[0].handed.is_some()
    });
    assert_eq!(built[0].title, "Build it and deliver the build");
    // That session says which session's agent asked for it.
    let theirs = steps(&both.pc_home, &built[0].id, 1);
    let by =
        "Asked by the agent of \u{201c}delegate to The studio PC: Build it and deliver the build\u{201d} on The Mac";
    assert_eq!(theirs[0], by);
    // The Mac's session ends with what the PC's agent said, and has the file.
    let done = sessions_when(&both.mac_updates, first_is(SessionState::Done)).remove(0);
    assert_eq!(done.says, "Asked. It is done, on The studio PC.");
    let brought = both.mac_home.join("received").join(&session.0).join("tide tables 1.txt");
    assert_eq!(std::fs::read_to_string(brought).unwrap(), "Built in turn 1.\n");
    // Its steps say what was asked of whom and what came back, in the host's own words: the
    // tool's name as the agent writes it is no step.
    let steps = steps(&both.mac_home, &session, 4);
    assert_eq!(
        steps,
        [
            "You chose \u{201c}Yes\u{201d}",
            "Asked The studio PC: Build it and deliver the build",
            "The studio PC finished: Looked. This is turn 1 of a new session, in w1 with 0 more.",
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
    // A computer that is not one of theirs is not asked either, and the agent is told which are.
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
    // The next asking goes straight there: the session never waits for the person.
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
    // Taken back on the host's own screen, they are asked again. A device elsewhere cannot
    // change it, and cannot have this host ask another computer for it.
    let mac_at_pc = tern_link::others(&both.pc_home).remove(0);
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
    // The PC's agent starts on it and would never finish.
    assert!(both.mac.send("delegate to The studio PC: A slow build", &[], None, None));
    let (session, request) = asked(&both.mac_updates);
    assert!(both.mac.choose(&session, &request.id, "ask"));
    sessions_when(&both.pc_updates, first_is(SessionState::Running));
    assert!(both.mac.stop(&session));
    let stopped = sessions_when(&both.pc_updates, first_is(SessionState::Stopped)).remove(0);
    assert_eq!((stopped.title.as_str(), stopped.says.as_str()), ("A slow build", "Stopped by you."));
}

/// One computer whose agent has Tern's tools and two agents to choose from, both the scripted
/// one under other names, and no other computer.
fn on_its_own(name: &str) -> (PathBuf, Running, Client, Receiver<Update>) {
    let home = home(name);
    let known = |id: &str, name: &str| KnownAgent {
        id: id.into(),
        name: name.into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    let host = ternd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("quill-acp", "Quill"), known("wren-acp", "Wren")],
        editors: Vec::new(),
        tool: Some(vec![env!("CARGO_BIN_EXE_ternd").to_owned(), "tool".to_owned()]),
        link: false,
        relays: Some(tern_link::Relays::Off),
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
    assert!(own.send(&format!("use tern.start_session {given}"), &[], None, None));
    let (asking, request) = asked(&updates);
    assert_eq!(request.title, "Start a session on this computer in web and api with Wren to do this?");
    assert!(own.choose(&asking, &request.id, "ask"));
    // The new session runs in both folders, which are projects now, with the agent named.
    let started = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.title == "Look around" && session.state == SessionState::Done)
    });
    let started = started.into_iter().find(|session| session.title == "Look around").unwrap();
    assert_eq!(
        (started.projects.as_slice(), started.agent.as_str()),
        (["web", "api"].map(String::from).as_slice(), "Wren")
    );
    let theirs = steps(&home, &started.id, 1);
    assert!(theirs[0].starts_with("Asked by the agent of \u{201c}use tern.start_session"), "{theirs:?}");
    // The session that asked hears what that agent said.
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
fn an_agent_messages_a_session_that_is_there_and_hears_its_answer() {
    let (home, _host, own, updates) = on_its_own("errand-message");
    assert!(own.send("Look around", &[], None, None));
    let first = sessions_when(&updates, first_is(SessionState::Done)).remove(0);
    let given = serde_json::json!({ "session": first.id.0, "message": "What did you find?" });
    let message = format!("use tern.message_session {given}");
    assert!(own.send(&message, &[], None, None));
    let (asking, request) = asked(&updates);
    assert_eq!(request.title, "Pass this to \u{201c}Look around\u{201d}?");
    assert!(own.choose(&asking, &request.id, "always"));
    // The session that was there takes it as its next turn, said by the agent that asked.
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
    // The host's settings say so, for Settings to show it and take it back.
    let unasked = |updates: &Receiver<Update>| {
        until(updates, |update| match update {
            Update::Settings(settings) => Some(settings.unasked),
            _ => None,
        })
    };
    assert!(own.does(Call::Settings {}));
    assert!(unasked(&updates));
    // Once the person said always, the next message to a session here goes without asking.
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
    // Work passed along too often goes no further.
    let far = Asker { session: second.id.clone(), title: "Far along".into(), on: "The Mac".into(), hops: 3 };
    assert!(own.does(Call::Send(Saying { text: "And more".into(), from: Some(far), ..Saying::default() })));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.starts_with("Agents have passed this work along 3 times"), "{refused}");
}

/// What the agent of `session` said last on `home`'s host, read on a connection of its own.
fn last_message(home: &Path, session: &SessionId) -> String {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    let mut last = None;
    // Every message so far is sent again to a device that begins to watch: the last is kept.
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
    // What an agent is told of each computer: this one, and the PC as it says of itself.
    let (own, own_updates) = (&both.mac, &both.mac_updates);
    assert!(both._pc.send("Look around", &[], None, None));
    let theirs = sessions_when(&both.pc_updates, first_is(SessionState::Done)).remove(0);
    let surveyed: Vec<tern_proto::Described> =
        serde_json::from_value(tern_client::ask_once(&both.mac_home, Call::Survey {}).unwrap()["computers"].clone())
            .unwrap();
    let names: Vec<(&str, bool)> = surveyed.iter().map(|computer| (computer.name.as_str(), computer.here)).collect();
    assert_eq!(names, [("The Mac", true), ("The studio PC", false)]);
    let pc = &surveyed[1];
    assert!(pc.unreached.is_none() && !pc.system.is_empty(), "{pc:?}");
    assert_eq!(pc.sessions[0].id, theirs.id);
    // The Mac's agent says something to the PC's session, which goes on with it.
    let given = serde_json::json!({ "session": theirs.id.0, "computer": "The studio PC", "message": "Now the tests" });
    assert!(own.send(&format!("use tern.message_session {given}"), &[], None, None));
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
fn a_message_to_a_session_that_is_busy_waits_for_its_turn_and_brings_back_its_own_answer() {
    let (home, _host, own, updates) = on_its_own("errand-busy");
    // Here may be messaged unasked, so the session that asks never waits for the person.
    assert!(own.does(Call::Unasked { host: tern_proto::HostId("here".into()), unasked: true }));
    until(&updates, |update| matches!(update, Update::Computers(_)).then_some(()));
    assert!(own.send("Look around", &[], None, None));
    let first = sessions_when(&updates, first_is(SessionState::Done)).remove(0);
    // It goes on with something that takes a moment, and while that runs it is messaged.
    assert!(own.send("Now ponder it", &[], Some(&first.id), None));
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == first.id && s.state == SessionState::Running));
    let given = serde_json::json!({ "session": first.id.0, "message": "What came of it?" });
    assert!(own.send(&format!("use tern.message_session {given}"), &[], None, None));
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
    // Its turn was the third, after the one that pondered, and that is the answer it brought.
    assert_eq!(all.iter().find(|session| session.id == first.id).unwrap().turns, 3);
    let said = last_message(&home, &asking);
    assert!(said.contains("Its agent said:\n\n**Looked.** This is turn 3"), "{said}");
}
