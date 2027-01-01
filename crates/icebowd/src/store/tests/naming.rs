//! What a session is called, and by whom.

use super::*;

#[test]
fn agent_naming_honors_title_settled_across_retries_followups_steers_and_sidecars() {
    let (folder, mut store) = fresh("agent-naming");

    // First agent title on an unsettled session is accepted and settles the title immediately,
    // so a second update on the same turn or after a retry cannot overwrite it.
    let session = begun(&mut store, "Design team creation Canvas");
    let Some(Event::Session { session: named, .. }) =
        store.name_by_agent(&session.id, "Team creation Canvas design").unwrap()
    else {
        panic!("turn 1 should accept an agent-reported title")
    };
    assert_eq!(named.title, "Team creation Canvas design");
    assert!(
        store.name_by_agent(&session.id, "Second turn-1 title").unwrap().is_none(),
        "a second agent title on turn 1 must not replace an accepted title"
    );
    store.settle(&session.id, SessionState::Stopped, "Interrupted").unwrap();
    let retry_step = Item::Step { text: "Retrying where it stopped".into(), moment: true, detail: None };
    store.again(&session.id, retry_step.clone(), "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    assert!(
        store.name_by_agent(&session.id, "Retried title").unwrap().is_none(),
        "retrying an already-named first turn must keep its title"
    );
    assert_eq!(store.summary(&session.id).unwrap().unwrap().title, "Team creation Canvas design");

    // A first turn that stops/retries before ever receiving a title stays unsettled and accepts
    // the agent title on the retry turn.
    let unnamed_retry = begun(&mut store, "Build the canvas");
    store.settle(&unnamed_retry.id, SessionState::Stopped, "Interrupted").unwrap();
    store.again(&unnamed_retry.id, retry_step, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    let Some(Event::Session { session: retried_named, .. }) =
        store.name_by_agent(&unnamed_retry.id, "Team creation Canvas design").unwrap()
    else {
        panic!("retried unnamed first turn should still accept an agent title")
    };
    assert_eq!(retried_named.title, "Team creation Canvas design");
    assert!(store.name_by_agent(&unnamed_retry.id, "Review canvas").unwrap().is_none());

    // Confirming the exact same title still settles it so a later update cannot overwrite it.
    let same_title = begun(&mut store, "Exact title");
    assert!(store.name_by_agent(&same_title.id, "Exact title").unwrap().is_none());
    assert!(store.name_by_agent(&same_title.id, "Later title").unwrap().is_none());
    assert_eq!(store.summary(&same_title.id).unwrap().unwrap().title, "Exact title");

    // A follow-up user message (`Item::Said`) on an unnamed session settles its title.
    let unnamed_followup = begun(&mut store, "Original request");
    store.settle(&unnamed_followup.id, SessionState::Done, "Done").unwrap();
    let follow = Item::Said {
        delivery: None,
        text: "Review the changes".into(),
        about: Vec::new(),
        from: None,
        files: Vec::new(),
    };
    store
        .again(&unnamed_followup.id, follow.clone(), "Starting", Taken { agent: "", choice: "", hops: 0 }, None)
        .unwrap();
    assert!(
        store.name_by_agent(&unnamed_followup.id, "Review original request").unwrap().is_none(),
        "a follow-up message must settle the title even if turn 1 never emitted one"
    );

    // Steering a running turn settles the title.
    let steered = begun(&mut store, "Running request");
    store.steer(&steered.id, None, &follow, 0).unwrap().expect("steer recorded");
    assert!(store.name_by_agent(&steered.id, "Steered review").unwrap().is_none());

    // Explicit titles (such as scheduled runs) stay settled from creation.
    let explicit = begun(&mut store, "Full scheduled prompt with context");
    store.name(&explicit.id, "Daily PR digest").unwrap();
    store.settle_title(&explicit.id).unwrap();
    assert!(store.name_by_agent(&explicit.id, "Check open PRs").unwrap().is_none());
    assert_eq!(store.summary(&explicit.id).unwrap().unwrap().title, "Daily PR digest");

    // A draft parent (`turns = 0`) remains unsettled on its first main message, then settles once
    // named.
    let Event::Session { session: draft, .. } =
        store.begin_draft("Draft prompt", "Ready", &[], Taken { agent: "", choice: "", hops: 0 }).unwrap()
    else {
        panic!("expected draft session")
    };
    store.again(&draft.id, follow, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    assert_eq!(
        store.name_by_agent(&draft.id, "Main turn title").unwrap().map(|ev| match ev {
            Event::Session { session, .. } => session.title,
            _ => String::new(),
        }),
        Some("Main turn title".to_owned())
    );

    // Bound sidecars never accept agent titles.
    let role = icebow_proto::SessionSidecar {
        agent_id: "claude-agent-acp".into(),
        handle: "claude".into(),
        label: "Claude Code".into(),
        parent: session.id.clone(),
        parent_host: None,
        access: icebow_proto::SidecarAccess::ReadOnly,
        model: None,
        effort: None,
    };
    let Event::Session { session: child, .. } = store
        .begin_role("Review changes", "Starting", &[], Taken { agent: "Claude Code", choice: "", hops: 0 }, &role)
        .unwrap()
    else {
        panic!("expected sidecar session")
    };
    store.name(&child.id, "Claude Code (@claude)").unwrap();
    assert!(
        store.name_by_agent(&child.id, "Review team creation Canvas design").unwrap().is_none(),
        "sidecars must keep their provider title"
    );
    assert_eq!(store.summary(&child.id).unwrap().unwrap().title, "Claude Code (@claude)");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_session_named_later_still_says_what_the_person_first_asked() {
    let (folder, mut store) = fresh("asked");
    let session = begun(&mut store, "Make the floating terminal feel like part of the page");
    assert_eq!(session.asked, None, "the title is still what they asked");
    let Some(Event::Session { session, .. }) = store.name(&session.id, "Floating terminal UX").unwrap() else {
        panic!("a session named anew says so")
    };
    assert_eq!(session.title, "Floating terminal UX");
    assert_eq!(session.asked.as_deref(), Some("Make the floating terminal feel like part of the page"));
    let first_file =
        HandedFile { name: "first.png".into(), bytes: 10, at: "0123456789abcdef".into(), place: String::new() };
    let later_file =
        HandedFile { name: "later.png".into(), bytes: 20, at: "fedcba9876543210".into(), place: String::new() };
    store.attach(&session.id, std::slice::from_ref(&first_file)).unwrap();
    store.settle(&session.id, SessionState::Done, "Done").unwrap();
    let follow = Item::Said {
        delivery: None,
        text: "continue".into(),
        about: Vec::new(),
        from: None,
        files: vec![later_file.clone()],
    };
    store.again(&session.id, follow, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    store.attach(&session.id, &[later_file]).unwrap();
    let (asked, files) = store.opening(&session.id).unwrap();
    assert_eq!(asked, "Make the floating terminal feel like part of the page");
    assert_eq!(files, vec![first_file]);
    let _ = std::fs::remove_dir_all(&folder);
}
