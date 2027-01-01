//! What the person is about to say, and the files that go along with what is said and done.

use super::*;

#[test]
fn session_draft_persists_skips_noop_preserves_updated_ms_and_bounds_size() {
    let folder = std::env::temp_dir().join(format!("icebow-store-draft-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
    let Event::Session { session: initial, .. } =
        store.start("Draft work", "Running", &[], Taken { agent: "a", choice: "auto", hops: 0 }, None).unwrap()
    else {
        panic!("expected session event");
    };
    let session = initial.id.clone();
    assert!(initial.draft.is_none());
    let initial_updated = initial.updated_ms;

    // Clearing an already-empty draft is a no-op.
    assert!(store.set_draft(&session, "", "mac-1").unwrap().is_none());

    // First write bumps rev to 1 without bumping session updated_ms.
    let ev = store.set_draft(&session, "commit", "mac-1").unwrap().expect("expected session event");
    let Event::Session { session: updated, .. } = ev else { panic!("expected session event") };
    let draft = updated.draft.as_ref().expect("draft should be present");
    assert_eq!(draft.text, "commit");
    assert_eq!(draft.rev, 1);
    assert_eq!(draft.origin, "mac-1");
    assert_eq!(updated.updated_ms, initial_updated, "draft edits must not reorder session recency");

    // Re-sending identical text is a no-op.
    assert!(store.set_draft(&session, "commit", "mac-1").unwrap().is_none());

    // Updating from another device bumps rev to 2.
    let ev2 = store.set_draft(&session, "commit --amend", "ios-2").unwrap().expect("expected event");
    let Event::Session { session: updated2, .. } = ev2 else { panic!("expected session event") };
    let draft2 = updated2.draft.as_ref().unwrap();
    assert_eq!(draft2.text, "commit --amend");
    assert_eq!(draft2.rev, 2);
    assert_eq!(draft2.origin, "ios-2");

    // Clearing bumps rev to 3 with empty text and origin.
    let ev3 = store.set_draft(&session, "", "").unwrap().expect("expected clear event");
    let Event::Session { session: cleared, .. } = ev3 else { panic!("expected session event") };
    let draft3 = cleared.draft.as_ref().unwrap();
    assert_eq!(draft3.text, "");
    assert_eq!(draft3.rev, 3);
    assert_eq!(draft3.origin, "");

    // Oversized draft is rejected without mutating stored state.
    let huge = "x".repeat(icebow_proto::MAX_DRAFT_BYTES + 1);
    assert!(store.set_draft(&session, &huge, "mac-1").is_err());
    assert_eq!(store.summary(&session).unwrap().unwrap().draft.unwrap().rev, 3);

    // Long UTF-8 origin is truncated safely.
    let long_origin = "é".repeat(100);
    let ev4 = store.set_draft(&session, "short", &long_origin).unwrap().expect("expected event");
    let Event::Session { session: trunc, .. } = ev4 else { panic!("expected session event") };
    let origin = &trunc.draft.as_ref().unwrap().origin;
    assert!(origin.len() <= 128);
    assert!(!origin.is_empty());

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn rewind_prunes_attachments_added_on_later_turns() {
    let (folder, mut store) = fresh("rewind-attached");
    let session = begun(&mut store, "Initial turn with diagram").id;
    let first_file = HandedFile { name: "turn1.png".into(), bytes: 120, at: "a1".into(), place: String::new() };
    let second_file = HandedFile { name: "turn2.png".into(), bytes: 240, at: "a2".into(), place: String::new() };
    store.attach(&session, std::slice::from_ref(&first_file)).unwrap();
    store.settle(&session, SessionState::Done, "Done turn 1").unwrap();

    let turn2_said = Item::Said {
        delivery: None,
        text: "Second turn with another file".into(),
        about: Vec::new(),
        from: None,
        files: vec![second_file.clone()],
    };
    let (turn2_timed, _) = store
        .again(&session, turn2_said, "Running", Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap()
        .expect("turn 2 started");
    store.attach(&session, std::slice::from_ref(&second_file)).unwrap();
    store.settle(&session, SessionState::Done, "Done turn 2").unwrap();
    assert_eq!(store.attached(&session).unwrap(), vec![first_file.clone(), second_file]);

    store.rewind(&session, turn2_timed.seq.0).unwrap();
    assert_eq!(store.attached(&session).unwrap(), vec![first_file]);

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn completion_review_file_totals_keep_the_original_turn_until_changed() {
    let (folder, mut store) = fresh("completion-files");
    let id = begun(&mut store, "Export").id;
    let mut file = HandedFile { name: "export".into(), bytes: 2, at: String::new(), place: String::new() };
    store.handed(&id, std::slice::from_ref(&file)).unwrap();
    store.settle(&id, SessionState::Done, "Done").unwrap();
    store.again(&id, said("Explain").1, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    assert!(store.handed(&id, std::slice::from_ref(&file)).unwrap().is_none());
    assert_eq!(store.summary(&id).unwrap().unwrap().handed.unwrap().changed_turn, Some(1));
    file.bytes = 3;
    store.handed(&id, &[file]).unwrap();
    assert_eq!(store.summary(&id).unwrap().unwrap().handed.unwrap().changed_turn, Some(2));
    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn files_taken_back_to_a_message_leave_only_what_earlier_turns_changed() {
    let (folder, mut store) = fresh("took-back");
    let session = begun(&mut store, "Fix the tides").id;
    let kept = |before: &str| Kept {
        position: 0,
        name: "web".into(),
        path: "/code/web".into(),
        before: before.into(),
        after: None,
        shown: None,
        files: 0,
    };
    let left = |files| Left { after: "after".into(), files, branch: None, head: None };
    for (turn, said, files) in [(1, Some(1), 2), (2, Some(5), 3), (3, None, 1)] {
        store.keep_before(&session, turn, said, &kept(&format!("b{turn}"))).unwrap();
        store.keep_after(&session, turn, 0, &left(files)).unwrap();
        store.changes(&session, &icebow_proto::Changes { turn, files, projects: vec!["web".into()] }).unwrap();
    }
    let before = |said| store.kept_from(&session, said).unwrap().into_iter().map(|k| k.before).collect::<Vec<_>>();
    assert_eq!(before(5), ["b2", "b3"], "the turn that went on by itself is one of them");
    assert!(before(7).is_empty(), "no turn began with that message");

    store.took_back(&session, 5).unwrap();
    let changes = store.summary(&session).unwrap().unwrap().changes.unwrap();
    assert_eq!((changes.turn, changes.files), (1, 2));
    assert_eq!(store.kept(&session, None).unwrap().len(), 1);
    store.took_back(&session, 1).unwrap();
    assert!(store.summary(&session).unwrap().unwrap().changes.is_none());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_turn_that_goes_on_by_itself_counts_from_the_turn_a_message_last_began() {
    let (folder, mut store) = fresh("went-on");
    let session = begun(&mut store, "Fix the tides").id;
    let keep = |store: &mut Store, turn, said, position, before: &str| {
        let kept = Kept { position, name: "web".into(), before: before.into(), ..Kept::default() };
        store.keep_before(&session, turn, said, &kept).unwrap();
    };
    let counts_from = |store: &Store, turn| {
        store.kept(&session, Some(turn)).unwrap().into_iter().map(|(_, kept)| kept.before).collect::<Vec<_>>()
    };
    // The message that starts a session is not among those it is told of by number.
    keep(&mut store, 1, None, 0, "b1");
    keep(&mut store, 2, None, 0, "b2");
    assert_eq!(counts_from(&store, 2), ["b1"], "the first turn was asked for");
    keep(&mut store, 3, Some(9), 0, "b3");
    keep(&mut store, 4, None, 0, "b4");
    keep(&mut store, 4, None, 1, "other4");
    keep(&mut store, 5, None, 0, "b5");
    keep(&mut store, 5, None, 1, "other5");
    assert_eq!(counts_from(&store, 3), ["b3"]);
    assert_eq!(counts_from(&store, 4), ["b3", "other4"]);
    assert_eq!(counts_from(&store, 5), ["b3", "other4"], "a folder added meanwhile counts from when it was");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn what_a_person_takes_away_is_told_without_changing_what_the_turns_did() {
    let (folder, mut store) = fresh("left-over");
    let session = begun(&mut store, "Fix the tides").id;
    let kept = |before: &str| Kept { name: "web".into(), before: before.into(), ..Kept::default() };
    for (turn, files) in [(1, 2), (2, 1)] {
        store.keep_before(&session, turn, Some(turn), &kept(&format!("b{turn}"))).unwrap();
        let left = Left { after: format!("a{turn}"), files, branch: None, head: None };
        store.keep_after(&session, turn, 0, &left).unwrap();
    }
    let counted = |store: &Store| store.summary(&session).unwrap().unwrap().changes.map(|c| (c.turn, c.files));
    let left = |shown: Option<&str>, of_turn, in_all| LeftOver { shown: shown.map(str::to_owned), of_turn, in_all };

    store.keep_left(&session, 2, 0, &left(Some("s"), 0, 2)).unwrap();
    assert_eq!(counted(&store), Some((1, 2)), "only what the turn before changed is left");
    let after = |store: &Store| store.kept_from(&session, 2).unwrap().remove(0).after;
    assert_eq!(after(&store).as_deref(), Some("a2"), "going back still knows what the turn did");
    assert_eq!(store.kept(&session, None).unwrap()[0].1.shown.as_deref(), Some("s"));

    store.keep_left(&session, 2, 0, &left(Some("s"), 0, 0)).unwrap();
    assert_eq!(counted(&store), Some((2, 0)));
    store.keep_left(&session, 2, 0, &left(None, 1, 3)).unwrap();
    assert_eq!(counted(&store), Some((2, 1)), "brought back");

    store.moved_on(&session, 2, 0, Some(("tide-fix".into(), "c1".into()))).unwrap();
    assert_eq!(store.landings(&session).unwrap()[0].head, "c1");
    assert_eq!(after(&store).as_deref(), Some("a2"));
    let _ = std::fs::remove_dir_all(&folder);
}
