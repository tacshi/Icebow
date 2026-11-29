//! A daemon and a device together, over the real way in (a socket, or loopback on Windows):
//! what M1's first slice promises.

mod common;

use std::time::Duration;

use common::{Person, connected, device, home, host, sessions_when, until};
use tern_client::{By, Link, Update};
use tern_proto::{Call, SessionState};
use ternd::Config;

#[test]
fn a_session_runs_from_what_was_said_to_its_last_sentence() {
    let home = home("run");
    let _host = host(&home, 5);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.send("Tidy the changelog", &[], None, None));
    // The device is told which session its words became, and follows it without asking.
    let mine = until(&updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let started = sessions_when(&updates, |sessions| !sessions.is_empty());
    assert_eq!(started[0].id, mine);
    assert_eq!(started[0].title, "Tidy the changelog");
    assert_eq!(started[0].state, SessionState::Running);
    let steps = until(&updates, |update| match update {
        Update::Steps { session, steps } if *session == mine && steps.len() == 3 => Some(steps.clone()),
        _ => None,
    });
    assert_eq!(steps[0].text, "Reading what you asked");
    let ended = sessions_when(&updates, |sessions| sessions[0].state == SessionState::Done);
    assert!(ended[0].says.contains("Tidy the changelog"), "{}", ended[0].says);
    assert!(ended[0].says.starts_with("Nothing was done"));
}

#[test]
fn a_person_can_stop_a_session_and_a_stopped_session_stays_stopped() {
    let home = home("stop");
    let _host = host(&home, 400);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Something long", &[], None, None);
    let started = sessions_when(&updates, |sessions| !sessions.is_empty());
    assert!(device.stop(&started[0].id));
    let stopped = sessions_when(&updates, |sessions| sessions[0].state == SessionState::Stopped);
    assert_eq!(stopped[0].says, "Stopped by you.");
    // The agent's later steps must not bring it back.
    std::thread::sleep(Duration::from_millis(900));
    while let Ok(update) = updates.try_recv() {
        if let Update::Sessions(sessions) = update {
            assert_eq!(sessions[0].state, SessionState::Stopped);
        }
    }
}

#[test]
fn what_is_said_while_a_session_runs_waits_and_is_sent_when_its_turn_ends() {
    let home = home("held");
    let _host = host(&home, 300);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Look around", &[], None, None);
    let session = sessions_when(&updates, |sessions| !sessions.is_empty())[0].id.clone();
    // Said while it runs, it waits on the session, and every device sees it there.
    assert!(device.send("Then tidy up", &[], Some(&session), None));
    assert!(device.send("And sweep", &[], Some(&session), None));
    let held = sessions_when(&updates, |sessions| sessions[0].held.len() == 2)[0].held.clone();
    assert_eq!(held.iter().map(|held| held.text.as_str()).collect::<Vec<_>>(), ["Then tidy up", "And sweep"]);
    assert_eq!(
        sessions_when(&updates, |sessions| sessions[0].state == SessionState::Running)[0].state,
        SessionState::Running
    );
    // What is taken back is not sent.
    assert!(device.does(Call::Withdraw { session: session.clone(), held: held[1].id.clone() }));
    sessions_when(&updates, |sessions| sessions[0].held.len() == 1);
    // The turn ends, and what waited starts the next, said in the session as the person's own.
    let said = until(&updates, |update| match update {
        Update::Steps { session: of, steps } if *of == session => {
            steps.iter().find(|step| step.text == "Then tidy up").map(|step| step.by)
        }
        _ => None,
    });
    assert_eq!(said, By::Person);
    let done =
        sessions_when(&updates, |sessions| sessions[0].state == SessionState::Done && sessions[0].held.is_empty());
    assert!(done[0].says.contains("Then tidy up"), "{}", done[0].says);
    // Stopped, a session keeps what waits until it is sent.
    device.send("Something long", &[], Some(&session), None);
    sessions_when(&updates, |sessions| sessions[0].state == SessionState::Running);
    assert!(device.send("Afterwards", &[], Some(&session), None));
    sessions_when(&updates, |sessions| sessions[0].held.len() == 1);
    assert!(device.stop(&session));
    std::thread::sleep(Duration::from_millis(700));
    let stopped = sessions_when(&updates, |sessions| sessions[0].state == SessionState::Stopped);
    assert_eq!(stopped[0].held.len(), 1);
    assert!(device.does(Call::Release { session: session.clone() }));
    let done =
        sessions_when(&updates, |sessions| sessions[0].state == SessionState::Done && sessions[0].held.is_empty());
    assert!(done[0].says.contains("Afterwards"), "{}", done[0].says);
    // With nothing waiting, there is nothing to send.
    assert!(device.does(Call::Release { session }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.starts_with("Nothing is waiting to be sent there"), "{why}");
}

#[test]
fn an_ended_session_is_put_away_brought_back_and_is_back_when_it_goes_on() {
    let home = home("archive");
    let _host = host(&home, 300);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Look around", &[], None, None);
    let session = sessions_when(&updates, |sessions| !sessions.is_empty())[0].id.clone();
    // A session that is going is not put away.
    assert!(device.does(Call::Archive { session: session.clone(), archived: true }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.starts_with("A session that is going cannot be archived"), "{why}");
    // Once it has ended it is, on every device, and it is brought back the same way.
    sessions_when(&updates, |sessions| sessions[0].state == SessionState::Done);
    assert!(device.does(Call::Archive { session: session.clone(), archived: true }));
    sessions_when(&updates, |sessions| sessions[0].archived);
    assert!(device.does(Call::Archive { session: session.clone(), archived: false }));
    sessions_when(&updates, |sessions| !sessions[0].archived);
    // Put away again, a session that goes on is back in the list.
    assert!(device.does(Call::Archive { session: session.clone(), archived: true }));
    sessions_when(&updates, |sessions| sessions[0].archived);
    assert!(device.send("And again", &[], Some(&session), None));
    let back = sessions_when(&updates, |sessions| sessions[0].state == SessionState::Running);
    assert!(!back[0].archived);
}

#[test]
fn what_the_host_will_not_do_is_said_in_words() {
    let home = home("refuse");
    let _host = host(&home, 5);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Quick", &[], None, None);
    let ended =
        sessions_when(&updates, |sessions| sessions.first().is_some_and(|session| session.state == SessionState::Done));
    assert!(device.stop(&ended[0].id));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(why, "That session is not running.");
}

#[test]
fn a_second_device_sees_what_happened_before_it_connected() {
    let home = home("late");
    let _host = host(&home, 5);
    let (first, first_updates) = device(&home);
    connected(&first_updates);
    first.send("Before the second device", &[], None, None);
    let done = sessions_when(&first_updates, |sessions| {
        sessions.first().is_some_and(|session| session.state == SessionState::Done)
    });
    let (second, second_updates) = device(&home);
    let seen = sessions_when(&second_updates, |sessions| !sessions.is_empty());
    assert_eq!(seen, done);
    // And its timeline, from the start.
    second.watch(&seen[0].id);
    let steps = until(&second_updates, |update| match update {
        Update::Steps { steps, .. } if steps.len() == 3 => Some(steps.clone()),
        _ => None,
    });
    assert_eq!(steps.len(), 3);
}

#[test]
fn a_host_that_restarts_keeps_its_sessions_and_marks_the_running_one_interrupted() {
    let home = home("restart");
    let first = host(&home, 5_000);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Cut off by a restart", &[], None, None);
    sessions_when(&updates, |sessions| !sessions.is_empty());
    drop(first);
    until(&updates, |update| matches!(update, Update::Link(Link::Lost(_) | Link::NoHost)).then_some(()));
    let _second = host(&home, 5);
    // The same device reconnects by itself and hears where the session now stands.
    connected(&updates);
    let after = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|session| session.state == SessionState::Stopped)
    });
    assert_eq!(after[0].title, "Cut off by a restart");
    assert!(after[0].says.starts_with("Interrupted"), "{}", after[0].says);
}

#[test]
fn only_one_host_serves_a_folder() {
    let home = home("twice");
    let _host = host(&home, 5);
    let second = ternd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    });
    assert!(second.is_err_and(|why| why.to_string().contains("already running")));
}

#[test]
fn a_device_with_no_host_says_so_and_connects_when_one_starts() {
    let home = home("nohost");
    std::fs::create_dir_all(&home).unwrap();
    let (_device, updates) = device(&home);
    until(&updates, |update| (*update == Update::Link(Link::NoHost)).then_some(()));
    let _host = host(&home, 5);
    connected(&updates);
}
