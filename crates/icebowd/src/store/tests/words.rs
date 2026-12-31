//! Finding what was said, by the person in the app and by an agent that looks back.

use super::*;

/// A session begun in one project, in the folder `path`: a worktree of `origin`, if it has one.
fn begun_in(store: &mut Store, title: &str, name: &str, path: &str, origin: Option<&str>) -> SessionId {
    let id = begun(store, title).id;
    ran_in(store, &id, &[(name, path, origin)]);
    id
}

fn ran_in(store: &Store, id: &SessionId, places: &[(&str, &str, Option<&str>)]) {
    let row = store.row(id).unwrap();
    store.db.execute("DELETE FROM session_projects WHERE session_id = ?1", [row]).unwrap();
    for (position, (name, path, origin)) in places.iter().enumerate() {
        let place =
            "INSERT INTO session_projects (session_id, position, name, path, origin) VALUES (?1, ?2, ?3, ?4, ?5)";
        store.db.execute(place, params![row, position as i64, name, path, origin]).unwrap();
    }
}

fn step(store: &mut Store, of: &SessionId, id: &str, detail: icebow_proto::StepDetail) -> u64 {
    let detail = Some(icebow_proto::StepDetail { id: id.into(), ..detail });
    store.append_any(of, &Item::Step { text: "Did it".into(), moment: false, detail }).unwrap().unwrap().0.seq.0
}

fn edit(path: &str, status: icebow_proto::StepStatus) -> icebow_proto::StepDetail {
    icebow_proto::StepDetail {
        status,
        kind: Some(icebow_proto::StepKind::Edit),
        file: Some(icebow_proto::StepFile { path: path.into(), lines: None }),
        ..Default::default()
    }
}

fn ran(command: &str, output: &str, status: icebow_proto::StepStatus) -> icebow_proto::StepDetail {
    icebow_proto::StepDetail {
        status,
        kind: Some(icebow_proto::StepKind::Command),
        command: Some(command.into()),
        output: Some(output.into()),
        exit_code: Some(1),
        ..Default::default()
    }
}

#[test]
fn words_said_are_found_in_the_latest_message_that_still_stands() {
    let (folder, mut store) = fresh("said-in");
    let database = folder.join("state.sqlite");
    let first = begun(&mut store, "Tide tables").id;
    let second = begun(&mut store, "Harbour map").id;
    store.append_any(&first, &Item::Message { text: "The tide turns at noon.".into(), turn: 1 }).unwrap();
    store
        .append_any(&first, &Item::Step { text: "Read the tide of the harbour".into(), moment: false, detail: None })
        .unwrap();
    store.append_any(&second, &Item::Message { text: "The Tide\nis high, by the moon.".into(), turn: 1 }).unwrap();

    let found = said_in(&database, "tide").unwrap();
    let sessions: std::collections::BTreeSet<_> = found.iter().map(|one| one.session.0.clone()).collect();
    assert_eq!((found.len(), sessions.len()), (2, 2), "{found:?}");
    let high = said_in(&database, "MOON tide").unwrap();
    assert_eq!(high.len(), 1);
    assert_eq!((&high[0].session, high[0].excerpt.as_str()), (&second, "The Tide is high, by the moon."));
    assert!(said_in(&database, "read harbour").unwrap().is_empty(), "what agents did is not searched");
    assert!(said_in(&database, "  ").unwrap().is_empty());

    // What it was asked first is kept with the session, and what was taken back is no longer there.
    let more = Item::Said {
        delivery: None,
        text: "Add the lighthouse".into(),
        about: Vec::new(),
        from: None,
        files: Vec::new(),
    };
    store.append_any(&second, &more).unwrap();
    let asked = "UPDATE sessions SET asked = 'Chart the shallows' WHERE public_id = ?1";
    store.db.execute(asked, [&second.0]).unwrap();
    let begun_so = said_in(&database, "shallows").unwrap();
    assert_eq!((begun_so.len(), begun_so[0].seq.0, begun_so[0].by_person), (1, 0, true));
    let lit = said_in(&database, "lighthouse").unwrap();
    store.append_any(&second, &Item::Rewound { to: lit[0].seq.0 }).unwrap();
    assert!(said_in(&database, "lighthouse").unwrap().is_empty());
    assert_eq!(said_in(&database, "moon").unwrap().len(), 1, "what came before it stands");
    store.db.execute("UPDATE sessions SET role_meta = '{}' WHERE public_id = ?1", [&second.0]).unwrap();
    for words in ["moon", "shallows"] {
        assert!(said_in(&database, words).unwrap().is_empty(), "a side session is not listed on its own");
    }

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn an_agent_looks_back_within_its_project_and_is_told_of_the_others() {
    let (folder, mut store) = fresh("past");
    let database = folder.join("state.sqlite");
    let mut session =
        |title: &str, name: &str, path: &str, origin: Option<&str>| begun_in(&mut store, title, name, path, origin);
    let asking = session("Ask about the tide", "web", "/code/web", None);
    let own = session("Heights", "web", "/trees/w2/web", Some("/code/web"));
    let old = session("Tide names", "harbour", "/code/harbour", None);
    let side = session("Tide aside", "web", "/code/web", None);
    let put_away = session("Tide put away", "web", "/code/web", None);
    let say = |store: &mut Store, id: &SessionId, text: &str| {
        store.append_any(id, &Item::Message { text: text.into(), turn: 1 }).unwrap();
    };
    for id in [&asking, &own, &side, &put_away] {
        say(&mut store, id, "The tide is in metres.");
    }
    let mark = |column: &str, value: &str, id: &SessionId| {
        store.db.execute(&format!("UPDATE sessions SET {column} = ?1 WHERE public_id = ?2"), [value, &id.0]).unwrap();
    };
    mark("role_meta", "{}", &side);
    mark("archived", "1", &put_away);

    let reach = |project: Option<&str>| Reach {
        asking: asking.0.clone(),
        project: project.map(str::to_owned),
        ..Reach::default()
    };
    let ids = |found: &PastFound<icebow_proto::SessionMatch>| {
        found.sessions.iter().map(|(of, _)| of.id.clone()).collect::<Vec<_>>()
    };
    let here = past_found(&database, "tide", &reach(None)).unwrap();
    assert_eq!(
        ids(&here),
        std::slice::from_ref(&own.0),
        "a worktree is its project; the asker, side and archived ones are out"
    );
    assert_eq!(here.elsewhere, [("harbour".to_owned(), 1)]);
    for named in ["Harbour", "/code/harbour"] {
        assert_eq!(
            ids(&past_found(&database, "tide", &reach(Some(named))).unwrap()),
            std::slice::from_ref(&old.0),
            "by its title"
        );
    }
    let later = Reach { since_ms: u64::MAX, ..reach(None) };
    assert!(past_found(&database, "tide", &later).unwrap().sessions.is_empty());
    for hidden in [&side, &put_away] {
        assert!(past_read(&database, hidden, None).is_err());
    }

    for n in 0..9 {
        say(&mut store, &own, &format!("Said {n}"));
    }
    let texts = |read: &PastRead| read.said.iter().map(|one| one.text.clone()).collect::<Vec<_>>();
    let last = past_read(&database, &own, None).unwrap();
    assert_eq!(texts(&last), ["Said 5", "Said 6", "Said 7", "Said 8"]);
    assert_eq!(last.later, None);
    let before = past_read(&database, &own, last.earlier).unwrap();
    assert_eq!(texts(&before)[3], "Said 4", "it goes on from where it left off");
    assert_eq!(before.later, Some(last.said[3].seq));
    let first = past_read(&database, &own, Some(0)).unwrap();
    assert_eq!((texts(&first)[0].as_str(), first.earlier), ("Heights", None));
    store.append_any(&own, &Item::Rewound { to: last.said[1].seq }).unwrap();
    assert_eq!(texts(&past_read(&database, &own, None).unwrap()).last().unwrap(), "Said 5", "taken back");

    for n in 0..12 {
        begun_in(&mut store, &format!("Moon {n}"), "web", "/code/web", None);
    }
    let many = past_found(&database, "moon", &reach(None)).unwrap();
    assert_eq!((many.sessions.len(), many.more), (10, 2));
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn an_agent_finds_who_changed_a_file_and_what_failed_before() {
    let (folder, mut store) = fresh("past-steps");
    let database = folder.join("state.sqlite");
    let mut session = |title: &str, name: &str, path: &str| begun_in(&mut store, title, name, path, None);
    let asking = session("Ask", "web", "/code/web");
    let edited = session("Heights", "web", "/code/web");
    let scripted = session("By a script", "web", "/code/web");
    let undone = session("Taken back", "web", "/code/web");
    let other = session("Harbour", "harbour", "/code/harbour");
    let mut step = |of: &SessionId, id: &str, detail| step(&mut store, of, id, detail);
    use icebow_proto::StepStatus::{Done, Failed, Running};
    step(&asking, "a", edit("/code/web/src/tide.rs", Done));
    step(&edited, "a", edit("/gone/worktrees/w9/web/src/tide.rs", Running));
    step(&edited, "a", edit("/gone/worktrees/w9/web/src/tide.rs", Done));
    let last = step(&edited, "b", edit("src/tide.rs", Done));
    step(&edited, "c", edit("src/tide.rs", Failed));
    step(&edited, "d", edit("src/moon/tide.rs", Done));
    step(&scripted, "a", ran("sed -i s/a/b/ src/tide.rs", "", Done));
    let from = step(&undone, "a", edit("src/tide.rs", Done));
    step(&other, "a", edit("/code/harbour/src/tide.rs", Done));
    step(&edited, "e", ran("make TOKEN=hunter22", "ld: Symbol tide not found", Failed));
    let failed = step(&edited, "f", ran("make TOKEN=hunter22", "ld: symbol tide not found", Failed));
    step(&edited, "g", ran("make", "symbol tide", Done));
    store.append_any(&undone, &Item::Rewound { to: from }).unwrap();

    let reach = Reach { asking: asking.0.clone(), ..Reach::default() };
    for file in ["src/tide.rs", "./src/tide.rs", "/code/web/src/tide.rs"] {
        let changes = past_changed(&database, file, &reach).unwrap();
        let [(of, change)] = &changes.found.sessions[..] else { panic!("{file}: {:?}", changes.found) };
        let path = "src/tide.rs".to_owned();
        assert_eq!((&of.id, change), (&edited.0, &PastChange { path, times: 2, seq: last }), "each edit once");
        assert_eq!(changes.found.elsewhere, [("harbour".to_owned(), 1)]);
        assert_eq!(changes.naming.iter().map(|one| &one.id).collect::<Vec<_>>(), [&scripted.0]);
    }
    let ending = past_changed(&database, "moon/tide.rs", &reach).unwrap().found.sessions;
    assert_eq!(ending[0].1.path, "src/moon/tide.rs", "by the end of its path, where it is no whole one");
    for nowhere in ["/elsewhere/tide.rs", "/", "./", "/code/web/"] {
        let refused = past_changed(&database, nowhere, &reach).unwrap_err();
        assert!(refused.to_string().contains("path in the repository"), "{nowhere}");
    }

    for words in ["SYMBOL ld:", ""] {
        let found = past_failed(&database, words, &reach).unwrap().sessions;
        let [(of, failure)] = &found[..] else { panic!("{found:?}") };
        assert_eq!((&of.id, failure.seq, failure.exit_code), (&edited.0, failed, Some(1)));
        assert_eq!(
            (failure.what.as_str(), failure.excerpt.as_str()),
            ("make TOKEN=[redacted]", "ld: symbol tide not found")
        );
    }
    assert!(past_failed(&database, "hunter22", &reach).unwrap().sessions.is_empty(), "a secret is not found either");
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_secret_said_is_hidden_from_an_agent_and_not_from_the_person() {
    let (folder, mut store) = fresh("past-secret");
    let database = folder.join("state.sqlite");
    let session = begun(&mut store, "Deploy it").id;
    let text = "Deploy with API_TOKEN=hunter22 tonight".to_owned();
    store.append_any(&session, &Item::Message { text, turn: 1 }).unwrap();
    ran_in(&store, &session, &[]);
    assert!(said_in(&database, "tonight").unwrap()[0].excerpt.contains("hunter22"));
    let reach = Reach::default();
    let found = past_found(&database, "tonight", &reach).unwrap().sessions;
    assert_eq!(found[0].1.excerpt, "Deploy with API_TOKEN=[redacted] tonight");
    assert!(past_found(&database, "hunter22", &reach).unwrap().sessions.is_empty());
    let earlier = past_found(&database, "deploy", &reach).unwrap().sessions;
    assert_eq!(earlier[0].1.excerpt, "Deploy with API_TOKEN=[redacted] tonight");
    let from = Some("\u{201c}Use API_TOKEN=hunter22\u{201d} on Mac".to_owned());
    let sent = Item::Said { delivery: None, text: "Go on".into(), about: Vec::new(), from, files: Vec::new() };
    store.append_any(&session, &sent).unwrap();
    let read = past_read(&database, &session, None).unwrap();
    let [.., said, sent] = &read.said[..] else { panic!("{read:?}") };
    assert_eq!(said.text, "Deploy with API_TOKEN=[redacted] tonight");
    assert_eq!(sent.by.as_deref(), Some("\u{201c}Use API_TOKEN=[redacted]\u{201d} on Mac"));
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn started_by_sessions_are_attributed_to_another_agent_in_search_and_past_read() {
    let (folder, mut store) = fresh("past-started-by");
    let database = folder.join("state.sqlite");
    let launcher = icebow_proto::Asker {
        session: SessionId("w-caller".into()),
        title: "Audio work".into(),
        on: "Mac".into(),
        hops: 0,
        team_root: None,
        team_host: None,
        team_computer: None,
        report: false,
    };
    let Event::Session { session, .. } = store
        .start_with_shared_and_schedule(
            "Build detached plugin abilities",
            "Starting",
            &[],
            Taken { agent: "Quill", choice: "quill-acp", hops: 1 },
            None,
            Some(&launcher),
            &[],
            None,
        )
        .unwrap()
    else {
        panic!("expected session event");
    };
    assert!(session.from.is_none(), "detached session must stay a top-level session with from = None");
    store.name(&session.id, "Plugin abilities").unwrap();

    let hits = said_in(&database, "detached plugin abilities").unwrap();
    let hit = hits.iter().find(|m| m.session == session.id).expect("search hit");
    assert!(!hit.by_person, "search must not attribute started_by session opening to the person");

    let read = past_read(&database, &session.id, None).unwrap();
    assert_eq!(read.said[0].by.as_deref(), Some("another agent"));

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_side_chat_looks_back_from_where_its_parent_is() {
    let (folder, mut store) = fresh("past-side");
    let database = folder.join("state.sqlite");
    let tree = "/trees/worktrees/w1/web";
    let parent = begun_in(&mut store, "Tide now", "web", tree, Some("/code/web"));
    let earlier = begun_in(&mut store, "Tide before", "web", "/code/web", None);
    // Its places are the parent's folders, and do not say whose worktrees they are.
    let side = begun_in(&mut store, "Look at the tide", "web", tree, None);
    let role = serde_json::json!({ "handle": "codex", "label": "Codex", "parent": parent.0 }).to_string();
    store.db.execute("UPDATE sessions SET role_meta = ?1 WHERE public_id = ?2", [&role, &side.0]).unwrap();
    for project in [None, Some("web".to_owned())] {
        let reach = Reach { asking: side.0.clone(), project, since_ms: 0 };
        let found = past_found(&database, "tide", &reach).unwrap().sessions;
        let ids: Vec<_> = found.iter().map(|(of, _)| &of.id).collect();
        assert_eq!(ids, [&earlier.0], "its parent, which it was told of, is out as well");
    }
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn only_its_title_having_the_words_a_session_shows_what_it_was_asked() {
    let (folder, mut store) = fresh("past-title");
    let database = folder.join("state.sqlite");
    let session = begun_in(&mut store, "Chart the shallows", "web", "/code/web", None);
    store.db.execute("UPDATE sessions SET title = 'Harbour map' WHERE public_id = ?1", [&session.0]).unwrap();
    let reach = Reach { project: Some("web".into()), ..Reach::default() };
    let found = past_found(&database, "harbour", &reach).unwrap().sessions;
    let [(of, said)] = &found[..] else { panic!("{found:?}") };
    assert_eq!((of.title.as_str(), said.excerpt.as_str()), ("Harbour map", "Chart the shallows"));
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_file_history_keeps_projects_apart_and_what_still_stands() {
    use icebow_proto::StepStatus::Done;
    let (folder, mut store) = fresh("past-changes");
    let database = folder.join("state.sqlite");
    let harbour = ("harbour", "/code/harbour", None);
    let both = begun(&mut store, "Both").id;
    ran_in(&store, &both, &[("web", "/code/web", None), harbour]);
    let away = begun(&mut store, "Away").id;
    ran_in(&store, &away, &[harbour]);
    let here = step(&mut store, &both, "a", edit("/code/web/src/moon/tide.rs", Done));
    step(&mut store, &both, "b", edit("/code/harbour/src/moon/tide.rs", Done));
    step(&mut store, &away, "a", edit("/code/harbour/tide.rs", Done));
    let reach = |since_ms| Reach { asking: String::new(), project: Some("web".into()), since_ms };
    let changes = past_changed(&database, "tide.rs", &reach(0)).unwrap();
    let [(of, change)] = &changes.found.sessions[..] else { panic!("{changes:?}") };
    assert_eq!((&of.id, change.seq), (&both.0, here), "not hidden by a later change in another project");
    assert_eq!(changes.found.elsewhere, [("harbour".to_owned(), 1)], "where the whole path is");

    // More sessions changed it than are named: none of them is told of as only naming it.
    for n in 0..11 {
        let one = begun_in(&mut store, &format!("Turn {n}"), "web", "/code/web", None);
        step(&mut store, &one, "a", edit("src/moon/tide.rs", Done));
        step(&mut store, &one, "b", ran("cat src/moon/tide.rs", "", Done));
    }
    let changes = past_changed(&database, "moon/tide.rs", &reach(0)).unwrap();
    assert_eq!((changes.found.sessions.len(), changes.found.more), (10, 2));
    assert_eq!((changes.naming.len(), changes.naming_more), (0, 0), "{:?}", changes.naming);

    // A step told again in what was taken back leaves it as it was before.
    let undone = begun_in(&mut store, "Undone", "web", "/code/web", None);
    let first = step(&mut store, &undone, "a", edit("src/ebb.rs", Done));
    let again = step(&mut store, &undone, "a", edit("src/ebb.rs", Done));
    store.append_any(&undone, &Item::Rewound { to: again }).unwrap();
    let ebb = past_changed(&database, "src/ebb.rs", &reach(0)).unwrap().found.sessions;
    assert_eq!(ebb[0].1, PastChange { path: "src/ebb.rs".into(), times: 1, seq: first });

    // Changed before the day asked from, and named in a command since.
    step(&mut store, &undone, "c", ran("cat src/ebb.rs", "", Done));
    store.db.execute("UPDATE items SET at_ms = 5 WHERE seq = ?1", [first as i64]).unwrap();
    let since = past_changed(&database, "src/ebb.rs", &reach(10)).unwrap();
    assert!(since.found.sessions.is_empty());
    assert_eq!(since.naming.iter().map(|one| &one.id).collect::<Vec<_>>(), [&undone.0]);
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
