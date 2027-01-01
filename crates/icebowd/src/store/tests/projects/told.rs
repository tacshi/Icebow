//! What an agent was told, and is still to be, kept as its session goes back and forks.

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
