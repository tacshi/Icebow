//! One computer's agent asks another to do something: two hosts in this process, paired as two
//! computers are, each with the scripted agent. The first one's agent is given Tern's own
//! tools, as `ternd tool` serves them, and the person at its screen is asked before anything
//! is sent.

mod common;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    time::Duration,
};

use common::{Person, connected, device, elsewhere, home, invited, sessions_when, until};
use tern_client::{Client, Update};
use tern_proto::{Call, Computer, Request, SessionId, SessionState, SessionSummary};
use ternd::{Config, Running};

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
    let always = "Ask, and let agents on this computer ask The studio PC without asking you first";
    assert_eq!(names, ["Ask", always, "Don\u{2019}t ask"]);
    // Until they answer, nothing has reached the other computer.
    assert!(sessions_of(&both.pc_home).is_empty());
    assert!(both.mac.choose(&session, &request.id, "ask"));
    // The PC does it as a session of its own, with its own agent, and hands a file over.
    let built = sessions_when(&both.pc_updates, |sessions| {
        first_is(SessionState::Done)(sessions) && sessions[0].handed.is_some()
    });
    assert_eq!(built[0].title, "Build it and deliver the build");
    // The Mac's session ends with what the PC's agent said, and has the file.
    let done = sessions_when(&both.mac_updates, first_is(SessionState::Done)).remove(0);
    assert_eq!(done.says, "Asked. The studio PC finished.");
    let brought = both.mac_home.join("received").join(&session.0).join("tide tables 1.txt");
    assert_eq!(std::fs::read_to_string(brought).unwrap(), "Built in turn 1.\n");
    // Its steps say what was asked of whom and what came back, in the host's own words: the
    // tool's name as the agent writes it is no step.
    let steps = steps(&both.mac_home, &session, 4);
    assert_eq!(
        steps,
        [
            "You chose \u{201c}Ask\u{201d}",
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
    assert_eq!(done.says, "Asked. The person said no: The studio PC was not asked.");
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
    assert_eq!(second.says, "Asked. The studio PC finished.");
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
    let errand =
        Call::Errand { session: second.id.clone(), computer: "The studio PC".into(), text: "Build".into(), wait: 1 };
    assert_eq!(refused(errand), "An agent asks another computer from the machine its host is on.");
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
