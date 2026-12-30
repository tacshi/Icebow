//! What an agent was told, and is still to be, kept as its session goes back, forks and is upgraded.

use super::*;

#[test]
fn what_an_agent_is_left_to_be_told_is_kept_until_it_is_told_and_goes_along_with_a_fork() {
    let (_, mut store) = fresh("untold");
    let session = begun(&mut store, "Chart the tides").id;
    assert_eq!((store.untold(&session).unwrap(), store.before_waits(&session).unwrap()), (String::new(), false));
    store.set_untold(&session, "Main moved on").unwrap();
    store.keep_before_waits(&session, true).unwrap();
    let Event::Session { session: fork, .. } = store.fork(&session, None, "abc", "Forked").unwrap() else {
        panic!("a fork is a session");
    };

    store.set_untold(&session, "").unwrap();
    assert!(store.before_waits(&session).unwrap(), "one is told without the other");
    store.keep_before_waits(&session, false).unwrap();
    assert_eq!((store.untold(&session).unwrap(), store.before_waits(&session).unwrap()), (String::new(), false));
    let of_fork = (store.untold(&fork.id).unwrap(), store.before_waits(&fork.id).unwrap());
    assert_eq!(of_fork, ("Main moved on".to_owned(), true));

    // A session made once the fork is deleted gets its row, and nothing of what it was to be told.
    let row = store.row(&fork.id).unwrap();
    store.db.execute("DELETE FROM session_projects WHERE session_id = ?1", [row]).unwrap();
    store.db.execute("DELETE FROM items WHERE session_id = ?1", [row]).unwrap();
    store.db.execute("DELETE FROM sessions WHERE id = ?1", [row]).unwrap();
    let next = begun(&mut store, "Name the storms").id;
    assert_eq!(store.row(&next).unwrap(), row);
    assert_eq!((store.untold(&next).unwrap(), store.before_waits(&next).unwrap()), (String::new(), false));
}

#[test]
fn the_projects_an_agent_knows_of_go_back_with_it_and_along_with_a_fork() {
    let (folder, mut store) = fresh("told-projects");
    let session = begun(&mut store, "Chart the tides").id;
    let api = || vec![PathBuf::from("/code/api")];
    let both = || vec![PathBuf::from("/code/api"), PathBuf::from("/code/web")];
    let say = |store: &mut Store, text: &str| {
        store.settle(&session, SessionState::Done, "Done").unwrap();
        let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
        store.again(&session, said(text).1, "Running", taken, None).unwrap().unwrap().0.seq.0
    };
    assert_eq!(store.told_projects(&session, None).unwrap(), None);
    store.keep_told_projects(&session, &[], true).unwrap();
    let second = say(&mut store, "Second");
    store.keep_told_projects(&session, &api(), false).unwrap();
    let third = say(&mut store, "Third");
    store.keep_told_projects(&session, &both(), false).unwrap();
    let told = [Some(second), Some(third), None].map(|before| store.told_projects(&session, before).unwrap().unwrap());
    assert_eq!(told, [Vec::new(), api(), both()]);

    store.rewind(&session, third).unwrap();
    assert_eq!(store.told_projects(&session, None).unwrap(), Some(api()), "it forgets what it was told since");

    // What was taken out leaves a gap that a fork does not have, so it is told at another place there.
    let fourth = say(&mut store, "Fourth");
    store.keep_told_projects(&session, &both(), false).unwrap();
    let fifth = say(&mut store, "Fifth");
    store.keep_told_projects(&session, &[], false).unwrap();
    let Event::Session { session: fork, .. } = store.fork(&session, Some(fifth), "abc", "Forked").unwrap() else {
        panic!("a fork is a session");
    };
    let copied = store.items_after(&fork.id, None).unwrap();
    let there = copied.iter().find(|timed| timed.item == said("Fourth").1).unwrap().seq.0;
    assert!(there < fourth);
    let told = [Some(there), None].map(|before| store.told_projects(&fork.id, before).unwrap().unwrap());
    assert_eq!(told, [api(), both()]);

    store.keep_told_projects(&session, &api(), true).unwrap();
    assert_eq!(store.told_projects(&session, Some(second)).unwrap(), Some(api()), "its agent began anew");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn schema_v11_migration_takes_agents_to_know_of_the_projects_their_sessions_have() {
    let (folder, mut store) = fresh("told-projects-migrate-v11");
    let db_path = folder.join("state.sqlite");
    let path = folder.join("tides");
    let tides = Folder { path, repository: false, branch: None, slug: None, forge: None, forge_host: None };
    store.add_project("tides", &tides).unwrap();
    let tides = store.projects().unwrap().remove(0);
    let [with, without, unopened] = ["With", "Without", "Unopened"].map(|title| begun(&mut store, title).id);
    store.add_session_project(&with, &tides.id).unwrap().unwrap();
    for (session, theirs) in [(&with, "a"), (&without, "b")] {
        store.keep_agent_session(session, theirs).unwrap();
    }
    drop(store);
    Connection::open(&db_path)
        .unwrap()
        .execute_batch(
            "DROP TABLE session_told_projects;
             UPDATE meta SET value = 10 WHERE key = 'schema_version';",
        )
        .unwrap();

    let migrated = Store::open(&db_path).unwrap();
    let told = |session| migrated.told_projects(session, None).unwrap();
    assert_eq!(told(&with), Some(migrated.folders(&with).unwrap()));
    assert_eq!((told(&without), told(&unopened)), (Some(Vec::new()), None));
    let _ = std::fs::remove_dir_all(&folder);
}
