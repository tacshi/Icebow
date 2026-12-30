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
fn schema_v8_migration_calls_agy_by_its_name_and_keeps_what_was_chosen_for_it() {
    let (folder, mut store) = fresh("migrate-v8-agy");
    let Event::Session { session, .. } = store
        .start("Fix the tide tables", "Starting", &[], Taken { agent: "Claude Code", choice: "", hops: 0 }, None)
        .unwrap()
    else {
        panic!("expected session")
    };
    store.settle(&session.id, SessionState::Done, "Done").unwrap();
    let said = "Ask Antigravity too";
    let follow = Item::Said { delivery: None, text: said.into(), about: Vec::new(), from: None, files: Vec::new() };
    store.again(&session.id, follow, "Starting", Taken { agent: "Antigravity", choice: "agy", hops: 0 }, None).unwrap();
    let paused = icebow_proto::Paused {
        agent: "agy".into(),
        name: "Antigravity".into(),
        why: "Out".into(),
        ..Default::default()
    };
    store.set_paused(&session.id, Some(&paused)).unwrap();
    let role = icebow_proto::SessionSidecar {
        agent_id: "agy".into(),
        handle: "antigravity".into(),
        label: "Antigravity".into(),
        parent: session.id.clone(),
        parent_host: None,
        access: icebow_proto::SidecarAccess::ReadOnly,
        model: None,
        effort: None,
    };
    let Event::Session { session: beside, .. } = store
        .begin_role("Review it", "Starting", &[], Taken { agent: "Antigravity", choice: "agy", hops: 0 }, &role)
        .unwrap()
    else {
        panic!("expected sidecar session")
    };
    store.name(&beside.id, "Antigravity (@antigravity)").unwrap();
    store
        .db
        .execute_batch(
            r#"INSERT INTO settings (key, value) VALUES
                 ('offers:Antigravity', '[]'),
                 ('option:Antigravity:model', 'gemini-pro'), ('option-at:Antigravity:model', '300'),
                 ('option:Antigravity:mode', 'auto'), ('option-at:Antigravity:mode', '100'),
                 ('option-at:agy:mode', '200'),
                 ('option:Claude Code:model', 'opus');
               UPDATE meta SET value = 7 WHERE key = 'schema_version';"#,
        )
        .unwrap();
    drop(store);

    let store = Store::open(&folder.join("state.sqlite")).unwrap();
    let main = store.summary(&session.id).unwrap().unwrap();
    assert_eq!((main.agent.as_str(), main.title.as_str()), ("agy", "Fix the tide tables"));
    assert_eq!(main.agents, ["Claude Code", "agy"]);
    assert_eq!(store.paused_sessions(Some("agy")).unwrap().len(), 1, "it still goes on when agy can work again");
    let beside = store.summary(&beside.id).unwrap().unwrap();
    let role = beside.role.unwrap();
    assert_eq!((beside.agent.as_str(), beside.title.as_str()), ("agy", "agy (@agy)"));
    assert_eq!((role.handle.as_str(), role.label.as_str()), ("agy", "agy"));

    let mut kept = store.db.prepare("SELECT key, value FROM settings ORDER BY key").unwrap();
    let kept: Vec<(String, String)> =
        kept.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().map(Result::unwrap).collect();
    let kept: Vec<_> = kept.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
    assert_eq!(
        kept,
        [
            ("offers:agy", "[]"),
            ("option-at:agy:mode", "200"),
            ("option-at:agy:model", "300"),
            ("option:Claude Code:model", "opus"),
            ("option:agy:model", "gemini-pro"),
        ],
        "a mode a paired computer cleared later stays cleared"
    );
    let words: String = store.db.query_row("SELECT group_concat(body) FROM items", [], |row| row.get(0)).unwrap();
    assert!(words.contains(said), "what was said stays as it was said");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn schema_v6_migration_settles_existing_multiturn_and_sidecar_titles_only() {
    let (folder, mut store) = fresh("migrate-v6-title-settled");
    let single = begun(&mut store, "Single turn").id;
    let multi = begun(&mut store, "Multi turn").id;
    store.settle(&multi, SessionState::Done, "Done").unwrap();
    let follow =
        Item::Said { delivery: None, text: "Follow-up".into(), about: Vec::new(), from: None, files: Vec::new() };
    store.again(&multi, follow, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    store
        .db
        .execute_batch(
            "UPDATE sessions SET title_settled = 0;
             UPDATE meta SET value = 5 WHERE key = 'schema_version';",
        )
        .unwrap();
    drop(store);

    let mut reopened = Store::open(&folder.join("state.sqlite")).unwrap();
    assert!(
        reopened.name_by_agent(&multi, "Overwritten").unwrap().is_none(),
        "migrated multi-turn session should have title_settled = 1"
    );
    assert!(
        reopened.name_by_agent(&single, "Named after upgrade").unwrap().is_some(),
        "migrated unsettled turn-1 session should remain nameable"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn schema_v8_migration_settles_each_agy_option_kept_under_both_names_as_sync_does() {
    // What was kept for one option: a choice, when it was made, or only when it was cleared.
    type Kept<'a> = (Option<&'a str>, Option<u64>);
    const NOTHING: Kept<'_> = (None, None);
    let cases: [(&str, Kept<'_>, Kept<'_>, Kept<'_>); 9] = [
        ("earlier-name-later", (Some("pro"), Some(300)), (Some("flash"), Some(200)), (Some("pro"), Some(300))),
        ("new-name-later", (Some("pro"), Some(200)), (Some("flash"), Some(300)), (Some("flash"), Some(300))),
        ("cleared-later-under-earlier-name", (None, Some(300)), (Some("flash"), Some(200)), (None, Some(300))),
        ("cleared-later-under-new-name", (Some("pro"), Some(200)), (None, Some(300)), (None, Some(300))),
        ("chosen-again-after-clearing", (Some("pro"), Some(300)), (None, Some(200)), (Some("pro"), Some(300))),
        ("never-stamped", (Some("pro"), None), (Some("flash"), Some(200)), (Some("flash"), Some(200))),
        ("same-moment", (Some("pro"), Some(200)), (Some("flash"), Some(200)), (Some("pro"), Some(200))),
        ("only-earlier-name", (Some("pro"), None), NOTHING, (Some("pro"), Some(1))),
        ("only-new-name", NOTHING, (Some("flash"), Some(200)), (Some("flash"), Some(200))),
    ];
    let (folder, store) = fresh("migrate-v8-agy-options");
    let keep = |key: String, value: String| {
        store.db.execute("INSERT INTO settings (key, value) VALUES (?1, ?2)", [key, value]).unwrap();
    };
    for (option, earlier, new, _) in cases {
        for (name, (choice, at)) in [("Antigravity", earlier), ("agy", new)] {
            if let Some(choice) = choice {
                keep(format!("option:{name}:{option}"), choice.into());
            }
            if let Some(at) = at {
                keep(format!("option-at:{name}:{option}"), at.to_string());
            }
        }
    }
    store.db.execute("UPDATE meta SET value = 7 WHERE key = 'schema_version'", []).unwrap();
    drop(store);

    let store = Store::open(&folder.join("state.sqlite")).unwrap();
    let kept = |key: String| -> Option<String> {
        store.db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).optional().unwrap()
    };
    for (option, _, _, (choice, at)) in cases {
        assert_eq!(kept(format!("option:agy:{option}")).as_deref(), choice, "{option}");
        assert_eq!(kept(format!("option-at:agy:{option}")), at.map(|at| at.to_string()), "{option}");
    }
    let earlier: i64 = store
        .db
        .query_row("SELECT count(*) FROM settings WHERE key LIKE '%Antigravity%'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(earlier, 0, "nothing is left under the earlier name");
    let _ = std::fs::remove_dir_all(&folder);
}
