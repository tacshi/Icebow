//! Finding what was said, by the person in the app and by an agent that looks back.

use super::*;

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
    let mut session = |title: &str, name: &str, path: &str, origin: Option<&str>| {
        let id = begun(&mut store, title).id;
        let row = store.row(&id).unwrap();
        store.db.execute("DELETE FROM session_projects WHERE session_id = ?1", [row]).unwrap();
        let place =
            "INSERT INTO session_projects (session_id, position, name, path, origin) VALUES (?1, 0, ?2, ?3, ?4)";
        store.db.execute(place, params![row, name, path, origin]).unwrap();
        id
    };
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
    let ids = |found: &PastFound| found.sessions.iter().map(|(of, _)| of.id.clone()).collect::<Vec<_>>();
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
        let id = begun(&mut store, &format!("Moon {n}")).id;
        let row = store.row(&id).unwrap();
        store.db.execute("DELETE FROM session_projects WHERE session_id = ?1", [row]).unwrap();
        let place =
            "INSERT INTO session_projects (session_id, position, name, path) VALUES (?1, 0, 'web', '/code/web')";
        store.db.execute(place, [row]).unwrap();
    }
    let many = past_found(&database, "moon", &reach(None)).unwrap();
    assert_eq!((many.sessions.len(), many.more), (10, 2));
    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
