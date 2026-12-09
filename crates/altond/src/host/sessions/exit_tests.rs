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
    github_db::link_item(&sessions.shared, &session, &link).unwrap();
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

fn helper_summary() -> SessionSummary {
    SessionSummary {
        role_hooks_muted: false,
        pinned: false,
        context_usage: None,
        id: SessionId("w2".into()),
        title: "Helper".into(),
        asked: None,
        projects: Vec::new(),
        state: SessionState::Done,
        says: "Done.".into(),
        updated_ms: 0,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 1,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        pr_watch: None,
        paused: None,
        from: Some(alton_proto::Asker {
            session: SessionId("w1".into()),
            title: "Parent".into(),
            on: "Mac".into(),
            hops: 1,
        }),
        role: None,
    }
}

#[test]
fn pure_resting_helper_enforces_all_safety_rules() {
    let base = helper_summary();
    assert!(is_pure_resting_helper(&base, false));
    assert!(is_pure_resting_helper(&SessionSummary { state: SessionState::Stopped, ..base.clone() }, false));

    // Rule 1: Running, Waiting, paused, held, or running/paused background tasks.
    assert!(!is_pure_resting_helper(&SessionSummary { state: SessionState::Running, ..base.clone() }, false));
    assert!(!is_pure_resting_helper(&SessionSummary { state: SessionState::Waiting, ..base.clone() }, false));
    assert!(!is_pure_resting_helper(
        &SessionSummary { paused: Some(alton_proto::Paused::default()), ..base.clone() },
        false
    ));
    assert!(!is_pure_resting_helper(
        &SessionSummary {
            held: vec![alton_proto::Held { id: "q1".into(), text: "Next".into(), error: None }],
            ..base.clone()
        },
        false
    ));
    let task = |state| Task {
        id: "t1".into(),
        name: "Build".into(),
        kind: String::new(),
        state,
        says: String::new(),
        since_ms: 0,
        ended_ms: 0,
        can_stop: false,
    };
    assert!(!is_pure_resting_helper(&SessionSummary { tasks: vec![task(TaskState::Running)], ..base.clone() }, false));
    assert!(!is_pure_resting_helper(&SessionSummary { tasks: vec![task(TaskState::Paused)], ..base.clone() }, false));
    assert!(is_pure_resting_helper(&SessionSummary { tasks: vec![task(TaskState::Completed)], ..base.clone() }, false));

    // Rule 2: Pending CI or PR offers.
    let ci = |state| alton_proto::Ci {
        state,
        branch: "main".into(),
        commit: "abc".into(),
        failed: Vec::new(),
        url: String::new(),
        since_ms: 0,
        pr: None,
    };
    assert!(!is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::Offered)), ..base.clone() }, false));
    assert!(!is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::PrOffered)), ..base.clone() }, false));
    assert!(is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::Passed)), ..base.clone() }, false));

    let pr_watch = |offer| alton_proto::PrWatchState {
        number: 10,
        url: String::new(),
        auto_wake: false,
        head_sha: "abc".into(),
        wake_count: 0,
        wake_limit: 5,
        conflicts: false,
        mergeable: alton_proto::Mergeability::Unknown,
        unaddressed_comments: 0,
        awaiting_approval: Vec::new(),
        ready_to_merge: false,
        pending_offer: offer,
    };
    assert!(!is_pure_resting_helper(
        &SessionSummary {
            pr_watch: Some(pr_watch(Some(PrOffer::ReadyToMerge { pr: 10, head_sha: "abc".into() }))),
            ..base.clone()
        },
        false
    ));
    assert!(is_pure_resting_helper(
        &SessionSummary { pr_watch: Some(pr_watch(Some(PrOffer::Unknown))), ..base.clone() },
        false
    ));

    // Rule 3: Must be created by an agent and have no human-authored turns.
    assert!(!is_pure_resting_helper(&SessionSummary { from: None, ..base.clone() }, false));
    assert!(!is_pure_resting_helper(&base, true));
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
fn context_disables_github_and_remote_job_tools_only_when_unavailable() {
    let mut none = Vec::new();
    super::extend_context_disabled_tools(&mut none, false, false);
    for &tool in crate::agent::GITHUB_TOOLS.iter().chain(crate::agent::REMOTE_JOB_TOOLS) {
        assert!(none.iter().any(|name| name == tool), "expected {tool} disabled: {none:?}");
    }

    let mut github_only = Vec::new();
    super::extend_context_disabled_tools(&mut github_only, true, false);
    for &tool in crate::agent::GITHUB_TOOLS {
        assert!(!github_only.iter().any(|name| name == tool), "did not expect {tool} disabled");
    }
    for &tool in crate::agent::REMOTE_JOB_TOOLS {
        assert!(github_only.iter().any(|name| name == tool), "expected {tool} disabled");
    }

    let mut both = vec!["draw".to_owned()];
    super::extend_context_disabled_tools(&mut both, true, true);
    assert_eq!(both, vec!["draw"]);

    let mut dup = vec!["link_github_item".to_owned(), "run_on_computer".to_owned()];
    super::extend_context_disabled_tools(&mut dup, false, false);
    assert_eq!(dup.iter().filter(|name| name.as_str() == "link_github_item").count(), 1);
    assert_eq!(dup.iter().filter(|name| name.as_str() == "run_on_computer").count(), 1);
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
        choices: vec![alton_proto::Choice {
            id: "yes".into(),
            name: "Yes".into(),
            kind: ChoiceKind::AllowOnce,
        }],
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
