use alton_proto::{ChoiceKind, Request};

use super::*;

#[tokio::test]
async fn an_old_exit_preserves_the_new_agent_even_with_a_merged_pr() {
    let home = std::env::temp_dir().join(format!("alton-old-exit-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    let session = sessions.begin("Cleanup race", "", &[], AGENT_AUTO, 0, None).unwrap();
    let link = serde_json::from_value(json!({"kind":"pull_request","number":12,"repo":"studio/repo","state":"merged"}))
        .unwrap();
    sessions.store().link_github_item(&session, &link).unwrap();
    let (asks, mut received) = mpsc::unbounded_channel();
    sessions.live().insert(
        session.clone(),
        Live {
            id: 2,
            name: "replacement".into(),
            asks,
            turn: 2,
            steers: false,
            outputs: HashMap::new(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
        },
    );
    sessions.agent_exited(session.clone(), 1, None).await;
    sessions.live().get(&session).unwrap().asks.send(Ask::Stop).unwrap();
    assert!(matches!(received.try_recv(), Ok(Ask::Stop)));
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn default_branching_isolates_human_sessions_from_trunk_and_keeps_agent_helpers_here() {
    let human = Saying::default();
    assert_eq!(branching(&human), Branching::New { from: Base::Trunk });

    let explicit_here = Saying { branching: Some(Branching::Here), ..Saying::default() };
    assert_eq!(branching(&explicit_here), Branching::Here);

    let helper = Saying {
        from: Some(alton_proto::Asker {
            session: SessionId("w1".into()),
            title: "Parent".into(),
            on: "Mac".into(),
            hops: 0,
        }),
        ..Saying::default()
    };
    assert_eq!(branching(&helper), Branching::Here);

    let helper_worktree = Saying { branching: Some(Branching::New { from: Base::Trunk }), ..helper };
    assert_eq!(branching(&helper_worktree), Branching::New { from: Base::Trunk });
}

#[test]
fn context_disables_github_remote_job_and_rex_tools_only_when_unavailable() {
    let mut none = Vec::new();
    super::extend_context_disabled_tools(&mut none, false, false, false);
    for &tool in crate::agent::GITHUB_TOOLS.iter().chain(crate::agent::REMOTE_JOB_TOOLS).chain(crate::agent::REX_TOOLS)
    {
        assert!(none.iter().any(|name| name == tool), "expected {tool} disabled: {none:?}");
    }

    let mut github_only = Vec::new();
    super::extend_context_disabled_tools(&mut github_only, true, false, false);
    for &tool in crate::agent::GITHUB_TOOLS {
        assert!(!github_only.iter().any(|name| name == tool), "did not expect {tool} disabled");
    }
    for &tool in crate::agent::REMOTE_JOB_TOOLS.iter().chain(crate::agent::REX_TOOLS) {
        assert!(github_only.iter().any(|name| name == tool), "expected {tool} disabled");
    }

    let mut rex_only = Vec::new();
    super::extend_context_disabled_tools(&mut rex_only, false, false, true);
    for &tool in crate::agent::REX_TOOLS {
        assert!(!rex_only.iter().any(|name| name == tool), "did not expect {tool} disabled");
    }
    for &tool in crate::agent::GITHUB_TOOLS.iter().chain(crate::agent::REMOTE_JOB_TOOLS) {
        assert!(rex_only.iter().any(|name| name == tool), "expected {tool} disabled");
    }

    let mut all = vec!["draw".to_owned()];
    super::extend_context_disabled_tools(&mut all, true, true, true);
    assert_eq!(all, vec!["draw"]);

    let mut dup = vec!["link_github_item".to_owned(), "run_on_computer".to_owned(), "message_rex".to_owned()];
    super::extend_context_disabled_tools(&mut dup, false, false, false);
    assert_eq!(dup.iter().filter(|name| name.as_str() == "link_github_item").count(), 1);
    assert_eq!(dup.iter().filter(|name| name.as_str() == "run_on_computer").count(), 1);
    assert_eq!(dup.iter().filter(|name| name.as_str() == "message_rex").count(), 1);
}

#[tokio::test]
async fn ending_a_turn_while_waiting_on_a_question_still_releases_claims() {
    let home = std::env::temp_dir().join(format!("alton-end-asks-claim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    let session = sessions.begin("Claim release", "", &[], AGENT_AUTO, 0, None).unwrap();
    let claimed = host.claim(&session, "the browser", "Checking checkout", 1, &[]).await.unwrap();
    assert!(claimed.contains("is yours"), "{claimed}");
    assert_eq!(sessions.store().claims().unwrap().len(), 1);

    let request = Request {
        id: "req-1".into(),
        title: "Continue?".into(),
        what: None,
        details: Vec::new(),
        plan: None,
        choices: vec![alton_proto::Choice { id: "yes".into(), name: "Yes".into(), kind: ChoiceKind::AllowOnce }],
        questions: Vec::new(),
        errand: None,
    };
    let _answered = sessions.raise(&session, request).unwrap();
    let ended = sessions.asking.end(&session, SessionState::Done, "Done.").unwrap();
    assert!(matches!(ended, Ended::Asks));
    assert!(sessions.store().claims().unwrap().is_empty(), "claims must be released when the turn ends");

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn steering_ignores_live_agents_whose_channel_is_closed() {
    let home = std::env::temp_dir().join(format!("alton-steer-closed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    let session = sessions.begin("Closed steer", "", &[], AGENT_AUTO, 0, None).unwrap();
    let (asks, rx) = mpsc::unbounded_channel();
    sessions.live().insert(
        session.clone(),
        Live {
            id: 1,
            name: "Antigravity".into(),
            asks,
            turn: 1,
            steers: true,
            outputs: HashMap::new(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
        },
    );
    assert_eq!(sessions.steering(&session), Some(1));
    drop(rx);
    assert_eq!(sessions.steering(&session), None, "must not steer into a dead agent channel");

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn agent_exit_settles_stuck_running_session_and_guard_recovers_from_panic() {
    let home = std::env::temp_dir().join(format!("alton-exit-panic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;

    // 1. A panicked agent task settles a Running session via AgentExitGuard.
    let panicked_session = sessions.begin("Panicked turn", "", &[], AGENT_AUTO, 0, None).unwrap();
    let (asks, _rx) = mpsc::unbounded_channel();
    sessions.live().insert(
        panicked_session.clone(),
        Live {
            id: 10,
            name: "Antigravity".into(),
            asks,
            turn: 1,
            steers: true,
            outputs: HashMap::new(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
        },
    );
    let guard_sessions = Arc::clone(sessions);
    let guard_session_id = panicked_session.clone();
    let join = tokio::spawn(async move {
        let _guard =
            AgentExitGuard { host: guard_sessions, session: guard_session_id, id: 10, browser: None, armed: true };
        panic!("simulated before-turn panic");
    })
    .await;
    assert!(join.is_err());
    assert!(!sessions.live().contains_key(&panicked_session), "dead Live entry must be removed on panic");
    let after_panic = sessions.store().summary(&panicked_session).unwrap().unwrap();
    assert_eq!(after_panic.state, SessionState::Stopped);

    // 2. Normal exit while a post-turn plan card is Waiting keeps the card intact.
    let waiting_session = sessions.begin("Waiting plan", "", &[], AGENT_AUTO, 0, None).unwrap();
    let _ = sessions.asking.end(&waiting_session, SessionState::Done, "Done.").unwrap();
    let request = Request {
        id: "plan-1".into(),
        title: "Approve plan?".into(),
        what: None,
        details: Vec::new(),
        plan: Some("Step 1".into()),
        choices: vec![alton_proto::Choice { id: "yes".into(), name: "Approve".into(), kind: ChoiceKind::AllowOnce }],
        questions: Vec::new(),
        errand: None,
    };
    let _answered = sessions.raise(&waiting_session, request).unwrap();
    let (asks2, _rx2) = mpsc::unbounded_channel();
    sessions.live().insert(
        waiting_session.clone(),
        Live {
            id: 20,
            name: "Antigravity".into(),
            asks: asks2,
            turn: 1,
            steers: true,
            outputs: HashMap::new(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
        },
    );
    sessions.agent_exited(waiting_session.clone(), 20, None).await;
    assert!(!sessions.live().contains_key(&waiting_session));
    let still_waiting = sessions.store().summary(&waiting_session).unwrap().unwrap();
    assert_eq!(still_waiting.state, SessionState::Waiting, "idle exit must preserve post-turn waiting card");

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn did_steers_true_drains_held_startup_messages_into_running_turn() {
    let home = std::env::temp_dir().join(format!("alton-steer-held-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;

    // 1. A Running session whose agent is still opening (`steers: false`) holds a follow-up, then
    //    drains and steers it immediately once `Did::Steers(true)` arrives.
    let session = sessions.begin("Startup steer", "", &[], AGENT_AUTO, 0, None).unwrap();
    let (asks, mut rx) = mpsc::unbounded_channel();
    sessions.live().insert(
        session.clone(),
        Live {
            id: 7,
            name: "Antigravity".into(),
            asks,
            turn: 1,
            steers: false,
            outputs: HashMap::new(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
        },
    );
    let sent = sessions
        .send(
            &Saying {
                session: Some(session.clone()),
                text: "Also check these screenshots".into(),
                ..Saying::default()
            },
            Screen::Own,
        )
        .unwrap();
    let held_id = sent.held.expect("message sent before Did::Steers(true) is held");
    assert_eq!(sessions.store().summary(&session).unwrap().unwrap().held.len(), 1);
    assert!(rx.try_recv().is_err(), "held message must not reach agent before steering is known");

    sessions.did(&session, 7, 1, Did::Steers(true));

    assert!(
        sessions.store().summary(&session).unwrap().unwrap().held.is_empty(),
        "held startup message must drain as soon as steering becomes available"
    );
    let ask = rx.try_recv().expect("drained message must be sent as Ask::Steer");
    match ask {
        Ask::Steer { turn, text, .. } => {
            assert_eq!(turn, 1);
            assert!(text.contains("Also check these screenshots"), "{text}");
        }
        other => panic!("expected Ask::Steer, got {other:?}"),
    }
    let items = sessions.store().conversation(&session).unwrap();
    assert!(
        items.iter().any(|timed| matches!(
            &timed.item,
            Item::Said { delivery: Some(d), text, .. } if d.held == held_id && d.turn == 1 && text == "Also check these screenshots"
        )),
        "steered held item must carry delivery metadata: {items:?}"
    );

    // 2. A session Waiting on a permission/plan card must NOT drain held messages on Did::Steers.
    let waiting = sessions.begin("Waiting card", "", &[], AGENT_AUTO, 0, None).unwrap();
    let (asks2, mut rx2) = mpsc::unbounded_channel();
    sessions.live().insert(
        waiting.clone(),
        Live {
            id: 8,
            name: "Antigravity".into(),
            asks: asks2,
            turn: 1,
            steers: false,
            outputs: HashMap::new(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
        },
    );
    let request = Request {
        id: "perm-1".into(),
        title: "Run command?".into(),
        what: None,
        details: Vec::new(),
        plan: None,
        choices: vec![alton_proto::Choice { id: "yes".into(), name: "Allow".into(), kind: ChoiceKind::AllowOnce }],
        questions: Vec::new(),
        errand: None,
    };
    let _ = sessions.asking.put(&waiting, request, super::Answer::Agent).unwrap();
    let held_waiting = sessions
        .send(
            &Saying { session: Some(waiting.clone()), text: "Wait for card".into(), ..Saying::default() },
            Screen::Own,
        )
        .unwrap();
    assert!(held_waiting.held.is_some());
    sessions.did(&waiting, 8, 1, Did::Steers(true));
    assert_eq!(sessions.store().summary(&waiting).unwrap().unwrap().held.len(), 1);
    assert!(rx2.try_recv().is_err());

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}
