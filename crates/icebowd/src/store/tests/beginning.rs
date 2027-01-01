//! How sessions begin, and come in: who asked, which agents answer, and by which id each is known.

use super::*;

#[test]
fn a_session_says_when_it_began_and_what_runs_in_its_background_until_the_host_restarts() {
    let (folder, mut store) = fresh("tasks");
    let session = begun(&mut store, "Build it");
    assert!(session.created_ms > 0);
    let task = Task {
        id: "bg-1".to_owned(),
        name: "Build the app".to_owned(),
        kind: "shell".to_owned(),
        state: icebow_proto::TaskState::Running,
        says: String::new(),
        since_ms: 1,
        ended_ms: 0,
        can_stop: true,
    };
    let Some(Event::Session { session: kept, .. }) =
        store.keep_tasks(&session.id, std::slice::from_ref(&task)).unwrap()
    else {
        panic!("tasks kept change the session")
    };
    assert_eq!((kept.tasks.len(), kept.created_ms), (1, session.created_ms));
    assert!(store.keep_tasks(&session.id, &[task]).unwrap().is_none(), "the same tasks change nothing");
    store.settle(&session.id, SessionState::Done, "Started.").unwrap();
    assert!(store.woke(&session.id, "The build finished").unwrap().is_some());
    assert_eq!(store.summary(&session.id).unwrap().unwrap().state, SessionState::Running);
    store.interrupt("Interrupted").unwrap();
    assert!(store.summary(&session.id).unwrap().unwrap().tasks.is_empty());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_session_is_known_by_the_id_made_for_it_and_by_no_other() {
    let (folder, mut store) = fresh("public-id");
    let created = begun(&mut store, "Fresh session");
    assert!(created.id.is_valid(), "got {}", created.id.0);
    assert_eq!(store.summary(&created.id).unwrap().unwrap().title, "Fresh session");
    assert_eq!(store.summary(&SessionId("w-000000".into())).unwrap(), None);
    let by_row = SessionId(format!("w{}", store.row(&created.id).unwrap()));
    assert!(store.summary(&by_row).is_err(), "the number of its row is no id of it");

    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_session_tracks_agents_that_ran_turns_in_order_and_deduplicates() {
    let (folder, mut store) = fresh("agents-history");
    let Event::Session { session, .. } = store
        .start("Switch providers", "Starting", &[], Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap()
    else {
        panic!("expected session");
    };
    assert_eq!(session.agents, vec!["Claude Code"]);

    store.settle(&session.id, SessionState::Done, "Done.").unwrap();
    let said =
        Item::Said { delivery: None, text: "Take over".into(), about: Vec::new(), from: None, files: Vec::new() };
    store
        .again(&session.id, said.clone(), "Starting", Taken { agent: "Antigravity", choice: "agy-acp", hops: 0 }, None)
        .unwrap();
    assert_eq!(store.summary(&session.id).unwrap().unwrap().agents, vec!["Claude Code", "Antigravity"]);

    store.settle(&session.id, SessionState::Done, "Done.").unwrap();
    store
        .again(&session.id, said, "Starting", Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap();
    assert_eq!(
        store.summary(&session.id).unwrap().unwrap().agents,
        vec!["Antigravity", "Claude Code"],
        "returning to an earlier agent moves it to the end without duplicating"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_session_started_by_another_session_keeps_its_asker_in_summary_and_snapshot() {
    let (folder, mut store) = fresh("asked-by");
    let asker = Asker {
        session: SessionId("w65".into()),
        title: "Pasted image issue".into(),
        on: "ROCKYPC".into(),
        hops: 1,
        team_root: None,
        team_host: None,
        team_computer: None,
        report: true,
    };
    let Event::Session { session, .. } = store
        .start(
            "Verify caret on macOS",
            "Starting",
            &[],
            Taken { agent: "Claude Code", choice: "claude-acp", hops: 1 },
            Some(&asker),
        )
        .unwrap()
    else {
        panic!("expected session");
    };
    assert_eq!(session.from.as_ref(), Some(&asker));
    assert_eq!(store.summary(&session.id).unwrap().unwrap().from.as_ref(), Some(&asker));
    let Event::Snapshot { sessions, .. } = store.snapshot().unwrap() else { panic!("expected snapshot") };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].from.as_ref(), Some(&asker));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn session_children_tracks_local_and_remote_children_without_duplicates() {
    let (folder, mut store) = fresh("session-children");
    let Event::Session { session: parent, .. } = store
        .start("Parent", "Starting", &[], Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap()
    else {
        panic!("expected session");
    };
    let here = HostId(icebow_proto::THIS_COMPUTER.to_owned());
    let remote = HostId("peer-1".to_owned());
    let c1 = SessionId("w2".into());
    let c2 = SessionId("w9".into());
    store.add_child(&parent.id, &here, &c1).unwrap();
    store.add_child(&parent.id, &here, &c1).unwrap();
    store.add_child(&parent.id, &remote, &c2).unwrap();
    assert_eq!(store.children(&parent.id).unwrap(), vec![(here, c1), (remote, c2)]);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn has_human_said_distinguishes_agent_only_helpers_from_human_turns() {
    let (folder, mut store) = fresh("human-said");
    let asker = Asker {
        session: SessionId("w1".into()),
        title: "Parent".into(),
        on: "Mac".into(),
        hops: 1,
        team_root: None,
        team_host: None,
        team_computer: None,
        report: true,
    };
    let Event::Session { session, .. } = store
        .start("Helper", "Starting", &[], Taken { agent: "Claude Code", choice: "claude-acp", hops: 1 }, Some(&asker))
        .unwrap()
    else {
        panic!("expected session");
    };
    let from_agent = Item::Said {
        delivery: None,
        text: "Do the check".into(),
        about: Vec::new(),
        from: Some("Parent on Mac".into()),
        files: Vec::new(),
    };
    store.steer(&session.id, None, &from_agent, 1).unwrap();
    assert!(!store.has_human_said(&session.id).unwrap());

    store.settle(&session.id, SessionState::Done, "Done.").unwrap();
    let from_human =
        Item::Said { delivery: None, text: "Follow up".into(), about: Vec::new(), from: None, files: Vec::new() };
    store
        .again(&session.id, from_human, "Starting", Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap();
    assert!(store.has_human_said(&session.id).unwrap());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn steering_records_the_agents_words_before_what_the_person_said() {
    let (folder, mut store) = fresh("steer-before");
    let Event::Session { session, .. } = store
        .start("Check status", "Starting", &[], Taken { agent: "Antigravity", choice: "antigravity", hops: 0 }, None)
        .unwrap()
    else {
        panic!("expected session");
    };
    let note = Item::Note { text: "Want me to fix it?".into() };
    let reply = Item::Said { delivery: None, text: "Yes".into(), about: Vec::new(), from: None, files: Vec::new() };
    let (recorded, _) = store.steer(&session.id, Some(&note), &reply, 0).unwrap().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].item, note);
    assert_eq!(recorded[1].item, reply);
    assert!(recorded[0].seq < recorded[1].seq);
    let items = store.items_after(&session.id, None).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].item, note);
    assert_eq!(items[1].item, reply);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_session_brought_in_gets_what_its_app_says_later_until_icebow_takes_it_up() {
    let folder = std::env::temp_dir().join(format!("icebow-store-brought-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
    let first = [said("Why does it flake?"), reply("A race.")];
    let Event::Session { session: brought_session, .. } = store
        .bring_in(&Brought {
            title: "Flaky test",
            agent: "Claude Code",
            choice: "claude-agent-acp",
            agent_session: "abc",
            project: ("api", "/code/api"),
            said: &first,
            turns: 1,
            says: "A race.",
            begun_ms: 10,
            touched_ms: 20,
            settled: true,
        })
        .unwrap()
    else {
        panic!("expected session event");
    };
    let session = brought_session.id;
    assert!(session.is_valid());
    let summary = store.summary(&session).unwrap().unwrap();
    assert!(summary.settled && summary.state == SessionState::Done);
    assert_eq!(summary.says, "A race.");
    let grown = store.agent_sessions().unwrap()["abc"].clone().expect("its app may go on with it");
    assert_eq!((grown.said, grown.touched_ms), (2, 20));
    assert_eq!(store.told_projects(&session, None).unwrap(), Some(vec!["/code/api".into()]));
    assert_eq!((store.begun_at(10).unwrap(), store.begun_at(11).unwrap()), (vec![session.clone()], Vec::new()));
    let more = [said("Fix it"), reply("Fixed.")];
    let (put, _) = store.bring_more(&session, &more, (1, "Fixed."), 30).unwrap().expect("Icebow has not taken it up");
    assert_eq!(put.iter().map(|timed| timed.seq.0).collect::<Vec<_>>(), [3, 4]);
    let summary = store.summary(&session).unwrap().unwrap();
    assert!(!summary.settled && summary.state == SessionState::Done, "news rests done");
    assert_eq!(store.items_after(&session, None).unwrap().len(), 4);
    assert!(store.unsettled().unwrap().is_empty(), "it waits for the person, not for work to land");
    let taken = store.again(
        &session,
        said("Go on").1,
        "",
        Taken { agent: "Claude Code", choice: "claude-agent-acp", hops: 0 },
        None,
    );
    assert!(taken.unwrap().is_some());
    assert_eq!(store.agent_sessions().unwrap()["abc"], None, "once Icebow takes it up, it is Icebow's");
}

#[test]
fn the_points_of_several_messages_are_kept_at_once_and_only_those_that_changed() {
    let (folder, mut store) = fresh("points");
    let session = begun(&mut store, "Tides").id;
    let mut places = Vec::new();
    for (_, item) in [said("When is high tide?"), reply("At noon."), said("And low tide?")] {
        places.push(store.append_any(&session, &item).unwrap().unwrap().0.seq.0);
    }
    let point = |cursor: &str| icebow_proto::Point { cursor: cursor.into(), fork: true, rewind: false };
    let number = |event: &Event| match event {
        Event::Session { seq, .. } => seq.0,
        other => panic!("a session changed, not {other:?}"),
    };
    let before = number(&store.session_changed(&session).unwrap());

    let both = [(places[0], point("a")), (places[2], point("b"))];
    let (marked, event) = store.mark_points(&session, &both).unwrap().unwrap();
    assert_eq!((marked.len(), number(&event)), (2, before + 1), "it is told of once");
    assert_eq!(store.point(&session, places[0]).unwrap(), Some(point("a")));
    assert_eq!(store.point(&session, places[1]).unwrap(), None);
    assert!(store.mark_points(&session, &both).unwrap().is_none());
    let moved = [(places[0], point("a")), (places[2], point("c"))];
    let (marked, _) = store.mark_points(&session, &moved).unwrap().unwrap();
    assert!(matches!(marked.as_slice(), [one] if matches!(one.item, Item::Point { of, .. } if of == places[2])));
    assert_eq!(store.point(&session, places[2]).unwrap(), Some(point("c")));

    store.settle(&session, SessionState::Done, "Done.").unwrap();
    store.rewind(&session, places[2]).unwrap();
    assert_eq!(store.point(&session, places[2]).unwrap(), None, "what was taken back has none");
    assert_eq!(store.point(&session, places[0]).unwrap(), Some(point("a")));
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
