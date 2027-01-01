use crate::common;

use std::time::Duration;

use common::{Person, connected, device, home, host, sessions_when, until};
use icebow_client::{By, Link, Update};
use icebow_proto::{Call, SessionState};
use icebowd::Config;

#[test]
fn a_session_runs_from_what_was_said_to_its_last_sentence() {
    let home = home("run");
    let _host = host(&home, 5);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.send("Tidy the changelog", &[], None, None));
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
    std::thread::sleep(Duration::from_millis(900));
    while let Ok(update) = updates.try_recv() {
        if let Update::Sessions(sessions) = update {
            assert_eq!(sessions[0].state, SessionState::Stopped);
        }
    }
}

#[test]
fn a_person_can_resume_an_interrupted_or_stopped_session_without_a_fake_user_message() {
    let home = home("resume");
    let first_host = host(&home, 400);
    let (device, updates) = device(&home);
    connected(&updates);

    // 1. User-stopped session resumes cleanly in one command with a moment step, not a user bubble.
    assert!(device.send("Finish the refactor", &[], None, None));
    let session = sessions_when(&updates, |sessions| !sessions.is_empty())[0].id.clone();
    assert!(device.stop(&session));
    let stopped = sessions_when(&updates, |sessions| sessions[0].state == SessionState::Stopped);
    assert_eq!(stopped[0].says, "Stopped by you.");

    assert!(device.watch(&session));
    assert!(device.does(Call::Resume { session: session.clone() }));
    until(&updates, |update| match update {
        Update::Steps { session: of, steps }
            if *of == session
                && steps.iter().any(|step| step.text == "Resumed where it stopped" && step.by != By::Person) =>
        {
            Some(())
        }
        _ => None,
    });
    let done = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == session && s.state == SessionState::Done && s.turns >= 2)
    });
    assert!(done.iter().any(|s| s.id == session && s.state == SessionState::Done));

    // Resuming an already-done session is refused cleanly.
    assert!(device.does(Call::Resume { session: session.clone() }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.contains("cannot be resumed"), "{why}");

    // 2. Host restart interrupts a running session; Call::Resume picks it back up cleanly.
    assert!(device.send("Long interrupted job", &[], None, None));
    let interrupted_id = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.title == "Long interrupted job" && s.state == SessionState::Running)
    })
    .into_iter()
    .find(|s| s.title == "Long interrupted job")
    .unwrap()
    .id;
    drop(device);
    drop(first_host);

    let _second_host = host(&home, 20);
    let (device, updates) = common::device(&home);
    connected(&updates);
    let interrupted = sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == interrupted_id && s.state == SessionState::Stopped)
    })
    .into_iter()
    .find(|s| s.id == interrupted_id)
    .unwrap();
    assert_eq!(interrupted.says, "Interrupted: the host stopped while this was running.");

    assert!(device.watch(&interrupted_id));
    assert!(device.does(Call::Resume { session: interrupted_id.clone() }));
    let resumed_steps = until(&updates, |update| match update {
        Update::Steps { session: of, steps }
            if *of == interrupted_id && steps.iter().any(|step| step.text == "Retrying where it stopped (1 of 2)") =>
        {
            Some(steps.clone())
        }
        _ => None,
    });
    let moment = resumed_steps.iter().find(|step| step.text == "Retrying where it stopped (1 of 2)").unwrap();
    assert_ne!(moment.by, By::Person);
    assert!(
        resumed_steps.iter().all(|step| !(step.by == By::Person && step.text.eq_ignore_ascii_case("continue"))),
        "resume must not inject a fake user continue bubble: {resumed_steps:?}"
    );
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == interrupted_id && s.state == SessionState::Done)
    });
}

#[test]
fn what_is_said_while_a_session_runs_waits_and_is_sent_when_its_turn_ends() {
    let home = home("held");
    let _host = host(&home, 300);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Look around", &[], None, None);
    let session = sessions_when(&updates, |sessions| !sessions.is_empty())[0].id.clone();
    assert!(device.send("Then tidy up", &[], Some(&session), None));
    sessions_when(&updates, |sessions| sessions[0].held.len() == 1);
    assert!(device.send("And sweep", &[], Some(&session), None));
    let held = sessions_when(&updates, |sessions| sessions[0].held.len() == 2)[0].held.clone();
    assert_eq!(held.iter().map(|held| held.text.as_str()).collect::<Vec<_>>(), ["Then tidy up", "And sweep"]);
    assert_eq!(
        sessions_when(&updates, |sessions| sessions[0].state == SessionState::Running)[0].state,
        SessionState::Running
    );
    assert!(device.does(Call::Withdraw { session: session.clone(), held: held[1].id.clone() }));
    sessions_when(&updates, |sessions| sessions[0].held.len() == 1);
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
    assert!(device.does(Call::Release { session }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.starts_with("Nothing is waiting to be sent there"), "{why}");
}

#[test]
fn a_failed_queued_message_keeps_its_text_and_can_be_retried() {
    let home = home("held-attachment");
    let first_host = host(&home, 100);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("First turn", &[], None, None);
    let session = sessions_when(&updates, |sessions| !sessions.is_empty())[0].id.clone();
    let attachment = home.join("document.txt");
    let said = icebow_proto::Saying {
        text: "Read the attachment".into(),
        session: Some(session.clone()),
        files: vec![attachment.to_string_lossy().into_owned()],
        ..Default::default()
    };
    assert!(device.does(Call::Send(said)));
    let held = sessions_when(&updates, |sessions| !sessions[0].held.is_empty())[0].held[0].clone();
    let failed = sessions_when(&updates, |sessions| sessions[0].held.first().is_some_and(|h| h.error.is_some()));
    assert_eq!(failed[0].held[0].id, held.id);
    assert_eq!(failed[0].held[0].text, "Read the attachment");
    assert!(failed[0].held[0].error.as_deref().unwrap().contains("document.txt"));
    assert_eq!(failed[0].turns, 1);
    std::fs::write(&attachment, "ready").unwrap();
    drop(device);
    drop(first_host);
    let outbox = home.join("handed").join(&session.0);
    let _ = std::fs::remove_dir(&outbox);
    std::fs::create_dir_all(outbox.parent().unwrap()).unwrap();
    std::fs::write(&outbox, "a file where the directory should be").unwrap();
    let _host = host(&home, 10);
    let (device, updates) = common::device(&home);
    connected(&updates);
    assert!(device.does(Call::Release { session: session.clone() }));
    let failed =
        sessions_when(&updates, |sessions| sessions[0].turns == 2 && sessions[0].state == SessionState::Stopped);
    assert_eq!(failed[0].held[0].id, held.id);
    assert!(failed[0].held[0].error.is_some());
    std::fs::remove_file(outbox).unwrap();
    assert!(device.does(Call::Release { session: session.clone() }));
    let done = sessions_when(&updates, |sessions| sessions[0].turns == 3 && sessions[0].state == SessionState::Done);
    assert!(done[0].held.is_empty());
    assert!(done[0].says.contains("Read the attachment"));
    assert!(device.ask(Call::Watch { session: session.clone(), cursor: None }));
    let steps = until(&updates, |update| match update {
        Update::Steps { session: of, steps }
            if *of == session
                && steps.iter().any(|step| step.by == By::Answer && step.text.contains("Read the attachment")) =>
        {
            Some(steps.clone())
        }
        _ => None,
    });
    let said = steps.iter().filter(|step| step.by == By::Person && step.text == "Read the attachment").count();
    assert_eq!(said, 1, "the turn that failed is not in the conversation: {steps:?}");
}

#[test]
fn an_ended_session_is_put_away_brought_back_and_is_back_when_it_goes_on() {
    let home = home("archive");
    let _host = host(&home, 300);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Look around", &[], None, None);
    let session = sessions_when(&updates, |sessions| !sessions.is_empty())[0].id.clone();
    assert!(device.does(Call::Archive { session: session.clone(), archived: true }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.starts_with("A session that is going cannot be archived"), "{why}");
    sessions_when(&updates, |sessions| sessions[0].state == SessionState::Done);
    assert!(device.does(Call::Settle { session: session.clone() }));
    sessions_when(&updates, |sessions| sessions[0].settled);
    assert!(device.does(Call::Archive { session: session.clone(), archived: true }));
    sessions_when(&updates, |sessions| sessions[0].archived);
    assert!(device.does(Call::Archive { session: session.clone(), archived: false }));
    let back = sessions_when(&updates, |sessions| !sessions[0].archived);
    assert!(!back[0].settled, "brought back, it is done again, not settled");
    assert!(device.does(Call::Archive { session: session.clone(), archived: true }));
    sessions_when(&updates, |sessions| sessions[0].archived);
    assert!(device.send("And again", &[], Some(&session), None));
    let back = sessions_when(&updates, |sessions| sessions[0].state == SessionState::Running);
    assert!(!back[0].archived);
}

#[test]
fn clearing_archived_sessions_removes_only_archived_ones() {
    let home = home("clear-archived");
    let _host = host(&home, 5);
    let (device, updates) = device(&home);
    connected(&updates);

    device.send("Keep me", &[], None, None);
    let kept = sessions_when(&updates, |sessions| sessions.iter().any(|s| s.state == SessionState::Done))[0].id.clone();

    device.send("Clear me", &[], None, None);
    let gone =
        sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id != kept && s.state == SessionState::Done))
            .into_iter()
            .find(|s| s.id != kept)
            .unwrap()
            .id;

    assert!(device.does(Call::Archive { session: gone.clone(), archived: true }));
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == gone && s.archived));

    let answer = icebow_client::ask_once(&home, Call::ClearArchived { sessions: vec![gone.clone()] }).unwrap();
    assert_eq!(answer["cleared"], 1);
    assert_eq!(answer["kept"], 0);
    let remaining = sessions_when(&updates, |sessions| !sessions.iter().any(|s| s.id == gone));
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, kept);
}

#[test]
fn a_session_is_pinned_unpinned_and_unpinned_when_archived() {
    let home = home("pin");
    let _host = host(&home, 300);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Keep on top", &[], None, None);
    let session = sessions_when(&updates, |sessions| !sessions.is_empty())[0].id.clone();
    assert!(device.does(Call::Pin { session: session.clone(), pinned: true }));
    sessions_when(&updates, |sessions| sessions[0].pinned);
    sessions_when(&updates, |sessions| sessions[0].state == SessionState::Done);
    assert!(device.does(Call::Archive { session: session.clone(), archived: true }));
    let archived = sessions_when(&updates, |sessions| sessions[0].archived);
    assert!(!archived[0].pinned, "archiving a pinned session unpins it");
    assert!(device.does(Call::Pin { session: session.clone(), pinned: true }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.starts_with("An archived session cannot be pinned"), "{why}");
    assert!(device.does(Call::Archive { session: session.clone(), archived: false }));
    sessions_when(&updates, |sessions| !sessions[0].archived);
    assert!(device.does(Call::Pin { session: session.clone(), pinned: true }));
    sessions_when(&updates, |sessions| sessions[0].pinned);
    assert!(device.does(Call::Pin { session: session.clone(), pinned: false }));
    sessions_when(&updates, |sessions| !sessions[0].pinned);
}

#[test]
fn a_session_draft_syncs_across_devices_and_clears_on_human_send() {
    let home = home("draft-sync");
    let _host = host(&home, 5);
    let (first, first_updates) = device(&home);
    let (second, second_updates) = device(&home);
    connected(&first_updates);
    connected(&second_updates);

    first.send("Initial task", &[], None, None);
    let done = sessions_when(&first_updates, |sessions| {
        sessions.first().is_some_and(|session| session.state == SessionState::Done)
    });
    let session = done[0].id.clone();

    // First device pushes a draft; second device sees it live.
    assert!(first.does(Call::Draft { session: session.clone(), text: "commit".into(), origin: "mac-1".into() }));
    let seen = sessions_when(&second_updates, |sessions| {
        sessions
            .iter()
            .find(|s| s.id == session)
            .and_then(|s| s.draft.as_ref())
            .is_some_and(|d| d.text == "commit" && d.rev == 1)
    });
    assert_eq!(seen.iter().find(|s| s.id == session).unwrap().draft.as_ref().unwrap().origin, "mac-1");

    // A late-joining device receives the persisted draft in its initial snapshot.
    let (_third, third_updates) = device(&home);
    let snapshot = sessions_when(&third_updates, |sessions| sessions.iter().any(|s| s.id == session));
    let third_draft = snapshot.iter().find(|s| s.id == session).unwrap().draft.as_ref().unwrap();
    assert_eq!(third_draft.text, "commit");
    assert_eq!(third_draft.rev, 1);

    // Second device updates the draft; first device sees rev 2.
    assert!(second.does(Call::Draft {
        session: session.clone(),
        text: "commit and push".into(),
        origin: "ios-2".into(),
    }));
    let updated = sessions_when(&first_updates, |sessions| {
        sessions
            .iter()
            .find(|s| s.id == session)
            .and_then(|s| s.draft.as_ref())
            .is_some_and(|d| d.text == "commit and push" && d.rev == 2)
    });
    assert_eq!(updated.iter().find(|s| s.id == session).unwrap().draft.as_ref().unwrap().origin, "ios-2");

    // Sending a human follow-up clears the draft across devices (rev 3, empty text & origin).
    first.send("commit and push", &[], Some(&session), None);
    let cleared = sessions_when(&second_updates, |sessions| {
        sessions
            .iter()
            .find(|s| s.id == session)
            .and_then(|s| s.draft.as_ref())
            .is_some_and(|d| d.text.is_empty() && d.rev == 3)
    });
    assert_eq!(cleared.iter().find(|s| s.id == session).unwrap().draft.as_ref().unwrap().origin, "");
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
    second.watch(&seen[0].id);
    let steps = until(&second_updates, |update| match update {
        Update::Steps { steps, .. } => Some(steps.clone()),
        _ => None,
    });
    assert_eq!(steps.len(), 4, "the first publication contains the complete replay");
    assert_eq!(steps.last().unwrap().by, By::Answer);
}

#[test]
fn a_turn_the_host_waits_to_retry_after_a_restart_is_left_alone_once_stopped() {
    let home = home("retry-call-off");
    let first = host(&home, 5_000);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Cut off, then left", &[], None, None);
    let session = sessions_when(&updates, |sessions| !sessions.is_empty())[0].id.clone();
    drop(first);
    until(&updates, |update| matches!(update, Update::Link(Link::Lost(_) | Link::NoHost)).then_some(()));
    let _second = host(&home, 5);
    connected(&updates);
    let waits = sessions_when(&updates, |sessions| sessions.first().is_some_and(|known| known.retrying()));
    let recovery = waits[0].recovery.clone().expect("the interrupted turn waits to be retried");
    assert_eq!(recovery.why, "Interrupted: the host stopped while this was running.");
    assert_eq!((recovery.turn, recovery.attempts), (1, 0));
    let awake = |wanted: bool| {
        assert!(device.does(Call::Settings {}));
        until(&updates, |update| match update {
            Update::Settings(settings) if settings.awake_now == wanted => Some(()),
            _ => None,
        });
    };
    if common::stays_awake() {
        awake(true);
    }
    assert!(device.does(Call::Stop { session: session.clone() }), "a stop calls the retry off");
    let left = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|known| {
            known.state == SessionState::Stopped
                && known.recovery.as_ref().is_some_and(|recovery| recovery.given_up && recovery.retry_ms == 0)
        })
    });
    assert!(!left[0].retrying() && left[0].gave_up());
    assert_eq!(left[0].turns, 1, "no retry began");
    awake(false);
}

#[test]
fn a_queued_message_waits_for_the_interrupted_turn_to_recover_before_running() {
    let home = home("retry-before-held");
    let first = host(&home, 5_000);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("First turn", &[], None, None);
    let session =
        sessions_when(&updates, |s| s.first().is_some_and(|k| k.state == SessionState::Running))[0].id.clone();
    device.send("Afterwards", &[], Some(&session), None);
    sessions_when(&updates, |s| s.first().is_some_and(|k| k.held.len() == 1));
    drop(first);
    until(&updates, |update| matches!(update, Update::Link(Link::Lost(_) | Link::NoHost)).then_some(()));
    let _second = host(&home, 0);
    connected(&updates);
    let done = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|k| k.state == SessionState::Done && k.turns == 3 && k.held.is_empty())
    });
    assert!(done[0].says.contains("Afterwards"), "{}", done[0].says);
    let (reader, read) = common::device(&home);
    connected(&read);
    assert!(reader.watch(&session));
    until(&read, |update| match update {
        Update::Steps { session: of, steps }
            if *of == session
                && steps.iter().any(|step| step.text == "Retrying where it stopped (1 of 2)")
                && steps.iter().any(|step| step.text == "Afterwards") =>
        {
            Some(())
        }
        _ => None,
    });
}

#[test]
fn only_one_host_serves_a_folder() {
    let home = home("twice");
    let _host = host(&home, 5);
    let second = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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

#[test]
fn a_large_history_arrives_as_one_complete_snapshot_even_after_reconnecting() {
    let home = home("paged-snapshot");
    let first = host(&home, 0);
    let title = "A normal completed task with quotes, a newline and Unicode: 雨 \"\n".repeat(64);
    let seed = |start: i64, end: i64| {
        let mut db = rusqlite::Connection::open(home.join("state.sqlite")).unwrap();
        let tx = db.transaction().unwrap();
        for id in start..=end {
            tx.execute(
                "INSERT INTO sessions (id,public_id,title,state,says,updated_ms,archived)
                        VALUES (?1,printf('w-%06d',?1),?2,'done','Done',?1,1)",
                rusqlite::params![id, title],
            )
            .unwrap();
        }
        tx.execute("INSERT OR REPLACE INTO meta(key,value) VALUES ('shell_seq',?1)", [end]).unwrap();
        tx.commit().unwrap();
    };
    seed(1, 320);
    let db = rusqlite::Connection::open(home.join("state.sqlite")).unwrap();
    db.execute_batch("WITH RECURSIVE numbers(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM numbers WHERE i<1000)
        INSERT INTO items(session_id,seq,body,at_ms) SELECT 1,i,json_object('item','step','text','Reading'),i FROM numbers;
        UPDATE sessions SET items = 1000 WHERE id = 1;").unwrap();
    drop(db);
    let (reader, updates) = device(&home);
    assert_eq!(sessions_when(&updates, |_| true).len(), 320);
    reader.watch(&icebow_proto::SessionId("w-000001".into()));
    let first_publication = until(&updates, |update| match update {
        Update::Steps { steps, .. } => Some(steps.len()),
        _ => None,
    });
    assert_eq!(first_publication, 1000);
    drop(first);
    until(&updates, |update| matches!(update, Update::Link(Link::Lost(_) | Link::NoHost)).then_some(()));
    seed(321, 321);
    let _second = host(&home, 0);
    let snapshot = sessions_when(&updates, |_| true);
    assert_eq!(snapshot.len(), 321);
    assert_eq!(snapshot[0].title, title);
}

#[test]
fn manual_settle_reconciles_stopped_or_desynced_sessions_and_refuses_running_ones() {
    let home = home("manual-settle");
    let first = host(&home, 5_000);
    let (client, updates) = device(&home);
    connected(&updates);

    // 1) Attempting to settle a live Running session surfaces `Update::Refused` (never silently dropped).
    client.send("Still running work", &[], None, None);
    let live = sessions_when(&updates, |s| s.iter().any(|x| x.state == SessionState::Running));
    let w1 = live[0].id.clone();
    assert!(client.settle(&w1));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.contains("going"), "unexpected refusal message: {refused}");
    drop(client);
    drop(first);

    // 2) Seed a session with a non-standard resting state ('interrupted') that maps to
    // `SessionState::Stopped` (`settled = 0`) and an already-settled session (`settled = 1`),
    // then verify manual `Call::Settle` settles the first and re-emits `Update::Sessions` for the second.
    {
        let db = rusqlite::Connection::open(home.join("state.sqlite")).unwrap();
        db.execute(
            "INSERT INTO sessions (public_id, title, state, says, updated_ms, settled, archived)
             VALUES ('w-2m7pqe', 'Fix W1174 Issues On RockyMac', 'interrupted', 'Stopped', 100, 0, 0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions (public_id, title, state, says, updated_ms, settled, archived)
             VALUES ('w-3d7qpe', 'Already settled in DB', 'stopped', 'Stopped', 90, 1, 0)",
            [],
        )
        .unwrap();
    }

    let _second = host(&home, 5);
    let (client2, updates2) = device(&home);
    connected(&updates2);
    let initial = sessions_when(&updates2, |s| s.iter().any(|x| x.id.0 == "w-2m7pqe"));
    let w2_summary = initial.iter().find(|x| x.id.0 == "w-2m7pqe").unwrap();
    assert_eq!(w2_summary.state, SessionState::Stopped);
    assert!(!w2_summary.settled);

    assert!(client2.settle(&icebow_proto::SessionId("w-2m7pqe".into())));
    let after_w2 = sessions_when(&updates2, |s| s.iter().any(|x| x.id.0 == "w-2m7pqe" && x.settled));
    assert!(after_w2.iter().any(|x| x.id.0 == "w-2m7pqe" && x.settled));

    assert!(client2.settle(&icebow_proto::SessionId("w-3d7qpe".into())));
    until(&updates2, |update| match update {
        Update::Sessions(s) if s.iter().any(|x| x.id.0 == "w-3d7qpe" && x.settled) => Some(()),
        _ => None,
    });
}

#[test]
fn binary_and_text_linked_files_can_be_read_and_downloaded_over_files_door() {
    let home = home("linked-binary-download");
    let _host = host(&home, 5);
    let (device, updates) = device(&home);
    connected(&updates);
    device.send("Produce audio", &[], None, None);
    let session = sessions_when(&updates, |sessions| !sessions.is_empty() && sessions[0].state == SessionState::Done)
        [0]
    .id
    .clone();

    let outbox = home.join("handed").join(&session.0);
    std::fs::create_dir_all(&outbox).unwrap();
    let audio_path = outbox.join("1796651007-降噪.m4a");
    let audio_bytes: Vec<u8> = b"\x00\x00\x00\x18ftypM4A \x00\x00\x00\x00M4A mp42isom\x00\x01\x02\x03".to_vec();
    std::fs::write(&audio_path, &audio_bytes).unwrap();
    let file_url = if cfg!(windows) {
        format!("file:///{}", audio_path.to_string_lossy().replace('\\', "/"))
    } else {
        format!("file://{}", audio_path.display())
    };

    assert!(device.ask(Call::ReadFile { session: session.clone(), path: file_url }));
    let (shown, from) = until(&updates, |update| match update {
        Update::FileRead { session: of, file, from, .. } if *of == session && file.name == "1796651007-降噪.m4a" => {
            Some((file.as_ref().clone(), from.clone()))
        }
        _ => None,
    });
    assert!(shown.binary);
    assert!(shown.text.is_empty());
    assert_eq!(shown.bytes, audio_bytes.len() as u64);
    assert!(shown.download.starts_with("linked/"));
    let from = from.expect("files_door base URL");

    let downloads_dir = home.join("downloads");
    let saved = icebow_client::save(&from, &shown.download, &downloads_dir).unwrap();
    assert_eq!(saved.file_name().and_then(|n| n.to_str()), Some("1796651007-降噪.m4a"));
    assert_eq!(std::fs::read(&saved).unwrap(), audio_bytes);

    // Tampered token or filename must be rejected.
    assert!(
        icebow_client::save(&from, "linked/00000000000000000000000000000000/1796651007-降噪.m4a", &downloads_dir)
            .is_err()
    );
    let wrong_name = shown.download.replace("1796651007-降噪.m4a", "other.m4a");
    assert!(icebow_client::save(&from, &wrong_name, &downloads_dir).is_err());

    // Text files remain previewable while also exposing a download handle and byte size.
    let note_path = outbox.join("summary.md");
    std::fs::write(&note_path, "# Summary\nReady.\n").unwrap();
    let note_url = if cfg!(windows) {
        format!("file:///{}", note_path.to_string_lossy().replace('\\', "/"))
    } else {
        format!("file://{}", note_path.display())
    };
    assert!(device.ask(Call::ReadFile { session: session.clone(), path: note_url }));
    let (note_shown, note_from) = until(&updates, |update| match update {
        Update::FileRead { session: of, file, from, .. } if *of == session && file.name == "summary.md" => {
            Some((file.as_ref().clone(), from.clone()))
        }
        _ => None,
    });
    assert!(!note_shown.binary);
    assert!(note_shown.markdown);
    assert_eq!(note_shown.text, "# Summary\nReady.\n");
    assert_eq!(note_shown.bytes, "# Summary\nReady.\n".len() as u64);
    let saved_note = icebow_client::save(note_from.as_deref().unwrap(), &note_shown.download, &downloads_dir).unwrap();
    assert_eq!(std::fs::read_to_string(saved_note).unwrap(), "# Summary\nReady.\n");

    // PDF files are always reported as binary (never truncated to `%PDF-1.4`) and served inline.
    let pdf_path = outbox.join("Soflover A5.pdf");
    let pdf_bytes: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n1 0 obj\n<<>>\nendobj\n%%EOF\n".to_vec();
    std::fs::write(&pdf_path, &pdf_bytes).unwrap();
    let pdf_link = if cfg!(windows) {
        format!("file:///{}", pdf_path.to_string_lossy().replace('\\', "/"))
    } else {
        format!("file://{}", pdf_path.display())
    };
    assert!(device.ask(Call::ReadFile { session: session.clone(), path: pdf_link }));
    let (pdf_shown, pdf_from) = until(&updates, |update| match update {
        Update::FileRead { session: of, file, from, .. } if *of == session && file.name == "Soflover A5.pdf" => {
            Some((file.as_ref().clone(), from.clone()))
        }
        _ => None,
    });
    assert!(pdf_shown.binary);
    assert!(pdf_shown.text.is_empty());
    assert_eq!(pdf_shown.bytes, pdf_bytes.len() as u64);
    let pdf_from = pdf_from.expect("files_door base URL for pdf");
    let preview_url = icebow_client::file_url(&pdf_from, &pdf_shown.download).expect("loopback preview url");
    assert!(preview_url.ends_with("/Soflover%20A5.pdf"), "{preview_url}");
    let fetched_pdf = icebow_client::fetch_bytes(&preview_url, 1024 * 1024).unwrap();
    assert_eq!(fetched_pdf, pdf_bytes);

    // Image files expose both the files_door download URL (including cache-busted retries) and
    // backward-compatible kept markdown without duplicating files in `shown/` across repeated reads.
    let png_path = outbox.join("widgets-dark.png");
    let png_bytes: Vec<u8> = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0cIDATx\x9cc`\x00\x00\x00\x02\x00\x01\xe2!\xbc3\x00\x00\x00\x00IEND\xaeB`\x82".to_vec();
    std::fs::write(&png_path, &png_bytes).unwrap();
    let png_link = if cfg!(windows) {
        format!("file:///{}", png_path.to_string_lossy().replace('\\', "/"))
    } else {
        format!("file://{}", png_path.display())
    };
    assert!(device.ask(Call::ReadFile { session: session.clone(), path: png_link.clone() }));
    let (png_shown_1, png_from_1) = until(&updates, |update| match update {
        Update::FileRead { session: of, file, from, .. } if *of == session && file.name == "widgets-dark.png" => {
            Some((file.as_ref().clone(), from.clone()))
        }
        _ => None,
    });
    assert!(!png_shown_1.binary);
    assert!(png_shown_1.markdown);
    assert_eq!(png_shown_1.bytes, png_bytes.len() as u64);
    assert!(png_shown_1.download.starts_with("linked/"));
    let png_from_1 = png_from_1.expect("files_door base URL for png");
    let png_preview_url =
        icebow_client::file_url(&png_from_1, &png_shown_1.download).expect("loopback png preview url");
    assert_eq!(icebow_client::fetch_bytes(&png_preview_url, 1024 * 1024).unwrap(), png_bytes);
    assert_eq!(icebow_client::fetch_bytes(&format!("{png_preview_url}?retry=1"), 1024 * 1024).unwrap(), png_bytes);

    assert!(device.ask(Call::ReadFile { session: session.clone(), path: png_link }));
    let (png_shown_2, _) = until(&updates, |update| match update {
        Update::FileRead { session: of, file, from, .. } if *of == session && file.name == "widgets-dark.png" => {
            Some((file.as_ref().clone(), from.clone()))
        }
        _ => None,
    });
    assert_eq!(png_shown_2.text, png_shown_1.text, "re-reading an identical image must reuse the kept shown file");
    let shown_dir = home.join("shown").join(&session.0);
    let kept_count = std::fs::read_dir(&shown_dir).unwrap().count();
    assert_eq!(kept_count, 1, "expected exactly one kept file in shown/, found {kept_count}");

    // `results.artifacts` lists the session's artifacts (including handed files) with paths
    // directly openable via `results.readFile`.
    assert!(device.ask(Call::ListArtifacts { session: session.clone() }));
    let artifacts = until(&updates, |update| match update {
        Update::Artifacts { session: of, artifacts } if *of == session => Some(artifacts.clone()),
        _ => None,
    });
    let summary_artifact = artifacts
        .iter()
        .find(|artifact| artifact.name == "summary.md")
        .expect("summary.md listed as a session artifact");
    assert_eq!(summary_artifact.source, "handed");
    assert!(device.ask(Call::ReadFile { session: session.clone(), path: summary_artifact.path.clone() }));
    let opened = until(&updates, |update| match update {
        Update::FileRead { session: of, file, .. } if *of == session && file.name == "summary.md" => {
            Some(file.as_ref().clone())
        }
        _ => None,
    });
    assert_eq!(opened.text, "# Summary\nReady.\n");

    // Relative links like `./gptvoice-0.1.0-arm64.dmg` resolve handed build artifacts and serve
    // them as downloadable binaries even in sessions without a project folder.
    let dmg_path = outbox.join("gptvoice-0.1.0-arm64.dmg");
    let dmg_bytes: Vec<u8> = b"koly\x00\x00\x00\x04gptvoice-dmg-payload".to_vec();
    std::fs::write(&dmg_path, &dmg_bytes).unwrap();
    assert!(device.ask(Call::ReadFile { session: session.clone(), path: "./gptvoice-0.1.0-arm64.dmg".into() }));
    let (dmg_shown, dmg_from) = until(&updates, |update| match update {
        Update::FileRead { session: of, file, from, .. }
            if *of == session && file.name == "gptvoice-0.1.0-arm64.dmg" =>
        {
            Some((file.as_ref().clone(), from.clone()))
        }
        _ => None,
    });
    assert!(dmg_shown.binary);
    assert!(dmg_shown.text.is_empty());
    assert_eq!(dmg_shown.bytes, dmg_bytes.len() as u64);
    assert!(dmg_shown.download.starts_with("linked/"));
    let saved_dmg = icebow_client::save(dmg_from.as_deref().unwrap(), &dmg_shown.download, &downloads_dir).unwrap();
    assert_eq!(saved_dmg.file_name().and_then(|n| n.to_str()), Some("gptvoice-0.1.0-arm64.dmg"));
    assert_eq!(std::fs::read(&saved_dmg).unwrap(), dmg_bytes);
}

#[test]
fn empty_session_folders_are_swept_on_startup_and_pruned_on_settle_while_handed_files_stay() {
    let home = home("empty-session-dirs");
    let stale_handed = home.join("handed").join("w-99zzaa");
    let stale_received = home.join("received").join("w-99zzaa");
    let kept_handed = home.join("handed").join("w-98zzaa");
    std::fs::create_dir_all(&stale_handed).unwrap();
    std::fs::create_dir_all(&stale_received).unwrap();
    std::fs::create_dir_all(&kept_handed).unwrap();
    std::fs::write(kept_handed.join("artifact.txt"), b"keep").unwrap();

    let _host = host(&home, 5);
    assert!(!stale_handed.exists(), "stale empty handed dir should be swept on host startup");
    assert!(!stale_received.exists(), "stale empty received dir should be swept on host startup");
    assert!(kept_handed.join("artifact.txt").is_file(), "non-empty handed dir must survive startup sweep");

    let (device, updates) = device(&home);
    connected(&updates);

    assert!(device.send("Look around", &[], None, None));
    let plain =
        sessions_when(&updates, |sessions| sessions.first().is_some_and(|session| session.state == SessionState::Done))
            .remove(0);
    let plain_handed = home.join("handed").join(&plain.id.0);
    let plain_received = home.join("received").join(&plain.id.0);
    assert!(plain_handed.is_dir(), "outbox exists while agent is live");
    assert!(device.does(Call::Settle { session: plain.id.clone() }));
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == plain.id && s.settled));
    common::eventually(|| (!plain_handed.exists() && !plain_received.exists()).then_some(()));

    assert!(device.send("Build it", &[], None, None));
    let built = sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id != plain.id && session.state == SessionState::Done)
    })
    .into_iter()
    .find(|session| session.id != plain.id)
    .unwrap();
    let built_handed = home.join("handed").join(&built.id.0);
    let built_received = home.join("received").join(&built.id.0);
    std::fs::write(built_handed.join("build.txt"), b"ok").unwrap();
    assert!(device.does(Call::Archive { session: built.id.clone(), archived: true }));
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == built.id && s.archived));
    common::eventually(|| (!built_received.exists()).then_some(()));
    assert!(built_handed.join("build.txt").is_file(), "non-empty handed dir must stay after archive");
}
