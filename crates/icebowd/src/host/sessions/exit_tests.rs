use icebow_proto::{ChoiceKind, Chosen, Request};

use super::*;
use crate::{agent::Did, host::asking::Answer};

#[tokio::test]
async fn an_old_exit_preserves_the_new_agent_even_with_a_merged_pr() {
    let home = std::env::temp_dir().join(format!("icebow-old-exit-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    let session = sessions.begin("Cleanup race", "", &[], AGENT_AUTO, 0, &icebow_proto::Saying::default()).unwrap();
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
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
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
        from: Some(icebow_proto::Asker {
            session: SessionId("w1".into()),
            title: "Parent".into(),
            on: "Mac".into(),
            hops: 0,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        }),
        ..Saying::default()
    };
    assert_eq!(branching(&helper), Branching::Here);

    let helper_worktree = Saying { branching: Some(Branching::New { from: Base::Trunk }), ..helper };
    assert_eq!(branching(&helper_worktree), Branching::New { from: Base::Trunk });
}

#[test]
fn context_disables_github_forge_remote_job_and_rex_tools_only_when_unavailable() {
    use super::Reaches;

    let mut none = Vec::new();
    super::extend_context_disabled_tools(&mut none, &Reaches::default());
    let (forge, rex) = (crate::agent::FORGE_TOOLS, crate::agent::REX_TOOLS);
    for &tool in crate::agent::GITHUB_TOOLS.iter().chain(crate::agent::REMOTE_JOB_TOOLS).chain(forge).chain(rex) {
        assert!(none.iter().any(|name| name == tool), "expected {tool} disabled: {none:?}");
    }

    let mut github_only = Vec::new();
    super::extend_context_disabled_tools(&mut github_only, &Reaches { github: true, ..Reaches::default() });
    for &tool in crate::agent::GITHUB_TOOLS {
        assert!(!github_only.iter().any(|name| name == tool), "did not expect {tool} disabled");
    }
    for &tool in crate::agent::REMOTE_JOB_TOOLS.iter().chain(crate::agent::REX_TOOLS) {
        assert!(github_only.iter().any(|name| name == tool), "expected {tool} disabled");
    }

    // A general session has no repository, and still reads the code hosts connected here.
    let mut forges_only = Vec::new();
    super::extend_context_disabled_tools(&mut forges_only, &Reaches { forges: true, ..Reaches::default() });
    assert!(!forges_only.iter().any(|name| name == "forge"), "{forges_only:?}");
    for &tool in crate::agent::GITHUB_TOOLS {
        assert!(forges_only.iter().any(|name| name == tool), "expected {tool} disabled");
    }

    let mut rex_only = Vec::new();
    super::extend_context_disabled_tools(&mut rex_only, &Reaches { rex: true, ..Reaches::default() });
    for &tool in crate::agent::REX_TOOLS {
        assert!(!rex_only.iter().any(|name| name == tool), "did not expect {tool} disabled");
    }
    for &tool in crate::agent::GITHUB_TOOLS.iter().chain(crate::agent::REMOTE_JOB_TOOLS) {
        assert!(rex_only.iter().any(|name| name == tool), "expected {tool} disabled");
    }

    let mut all = vec!["draw".to_owned()];
    super::extend_context_disabled_tools(&mut all, &Reaches { github: true, forges: true, computers: true, rex: true });
    assert_eq!(all, vec!["draw"]);

    let mut dup = vec!["link_github_item".to_owned(), "run_on_computer".to_owned(), "message_rex".to_owned()];
    super::extend_context_disabled_tools(&mut dup, &Reaches::default());
    assert_eq!(dup.iter().filter(|name| name.as_str() == "link_github_item").count(), 1);
    assert_eq!(dup.iter().filter(|name| name.as_str() == "run_on_computer").count(), 1);
    assert_eq!(dup.iter().filter(|name| name.as_str() == "message_rex").count(), 1);
}

#[tokio::test]
async fn ending_a_turn_while_waiting_on_a_question_still_releases_claims() {
    let home = std::env::temp_dir().join(format!("icebow-end-asks-claim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    let session = sessions.begin("Claim release", "", &[], AGENT_AUTO, 0, &icebow_proto::Saying::default()).unwrap();
    let claimed = host.claim(&session, "the browser", "Checking checkout", 1, &[]).await.unwrap();
    assert!(claimed.contains("is yours"), "{claimed}");
    assert_eq!(sessions.store().claims().unwrap().len(), 1);

    let request = Request {
        id: "req-1".into(),
        title: "Continue?".into(),
        what: None,
        details: Vec::new(),
        plan: None,
        choices: vec![icebow_proto::Choice { id: "yes".into(), name: "Yes".into(), kind: ChoiceKind::AllowOnce }],
        questions: Vec::new(),
        errand: None,
        url: None,
    };
    let _answered = sessions.raise(&session, request).unwrap();
    let ended = sessions.asking.end(&session, SessionState::Done, "Done.").unwrap();
    assert!(matches!(ended, Ended::Asks));
    assert!(sessions.store().claims().unwrap().is_empty(), "claims must be released when the turn ends");

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn what_was_on_its_way_as_all_was_allowed_while_planning_is_allowed_too() {
    let home = std::env::temp_dir().join(format!("icebow-allow-late-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    let session = sessions.begin("Look around", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
    let (asks, mut heard) = mpsc::unbounded_channel();
    sessions.live().insert(
        session.clone(),
        Live {
            id: 7,
            name: "Antigravity".into(),
            asks,
            turn: 1,
            steers: false,
            outputs: HashMap::new(),
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
        },
    );
    let offered = |id: &str, kind: ChoiceKind| icebow_proto::Choice { id: id.into(), name: id.into(), kind };
    let asks_to = |id: &str, looks: bool| {
        let mut choices = vec![offered("allow", ChoiceKind::AllowOnce), offered("deny", ChoiceKind::RejectOnce)];
        if looks {
            choices.insert(1, offered(agent::ALLOW_WHILE_PLANNING, ChoiceKind::AllowAlways));
        }
        let request = Request {
            id: id.into(),
            title: format!("Run {id}?"),
            what: None,
            details: Vec::new(),
            plan: None,
            choices,
            questions: Vec::new(),
            errand: None,
            url: None,
        };
        sessions.did(&session, 7, 1, Did::Asked(request));
    };
    let mut told = || match heard.try_recv() {
        Ok(Ask::Answer { request, choice }) => Some((request, choice)),
        Ok(other) => panic!("expected an answer, got {other:?}"),
        Err(_) => None,
    };
    let all = |id: &str| Some((id.to_owned(), agent::ALLOW_WHILE_PLANNING.to_owned()));
    let state = || sessions.store().summary(&session).unwrap().unwrap().state;

    asks_to("ls", true);
    sessions.choose(&session, "ls", agent::ALLOW_WHILE_PLANNING, None, &[]).unwrap();
    assert_eq!(told(), all("ls"));

    // Asked before the agent heard that: one that only looks around, behind one that does more.
    asks_to("rm", false);
    asks_to("cat", true);
    assert_eq!(told(), None);
    sessions.did(&session, 7, 1, Did::AllowedWhilePlanning);
    assert_eq!(told(), all("cat"));
    assert_eq!(told(), None, "what does more than look around still waits for the person");
    assert_eq!(state(), SessionState::Waiting);
    sessions.choose(&session, "rm", "allow", None, &[]).unwrap();
    assert_eq!(told(), Some(("rm".to_owned(), "allow".to_owned())));
    assert_eq!(state(), SessionState::Running);

    // And one that is all the session asks: its turn goes on.
    asks_to("git", true);
    assert_eq!(state(), SessionState::Waiting);
    sessions.did(&session, 7, 1, Did::AllowedWhilePlanning);
    assert_eq!(told(), all("git"));
    assert_eq!(state(), SessionState::Running);

    // What comes after the agent heard it is asked: it plans anew, or does more.
    asks_to("find", true);
    assert_eq!((told(), state()), (None, SessionState::Waiting));

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn steering_ignores_live_agents_whose_channel_is_closed() {
    let home = std::env::temp_dir().join(format!("icebow-steer-closed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    let session = sessions.begin("Closed steer", "", &[], AGENT_AUTO, 0, &icebow_proto::Saying::default()).unwrap();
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
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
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
    let home = std::env::temp_dir().join(format!("icebow-exit-panic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;

    // 1. A panicked agent task settles a Running session via AgentExitGuard.
    let panicked_session =
        sessions.begin("Panicked turn", "", &[], AGENT_AUTO, 0, &icebow_proto::Saying::default()).unwrap();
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
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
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
    let waiting_session =
        sessions.begin("Waiting plan", "", &[], AGENT_AUTO, 0, &icebow_proto::Saying::default()).unwrap();
    let _ = sessions.asking.end(&waiting_session, SessionState::Done, "Done.").unwrap();
    let request = Request {
        id: "plan-1".into(),
        title: "Approve plan?".into(),
        what: None,
        details: Vec::new(),
        plan: Some("Step 1".into()),
        choices: vec![icebow_proto::Choice { id: "yes".into(), name: "Approve".into(), kind: ChoiceKind::AllowOnce }],
        questions: Vec::new(),
        errand: None,
        url: None,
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
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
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
    let home = std::env::temp_dir().join(format!("icebow-steer-held-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;

    // 1. A Running session whose agent is still opening (`steers: false`) holds a follow-up, then
    //    drains and steers it immediately once `Did::Steers(true)` arrives.
    let session = sessions.begin("Startup steer", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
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
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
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
    let waiting = sessions.begin("Waiting card", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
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
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
        },
    );
    let request = Request {
        id: "perm-1".into(),
        title: "Run command?".into(),
        what: None,
        details: Vec::new(),
        plan: None,
        choices: vec![icebow_proto::Choice { id: "yes".into(), name: "Allow".into(), kind: ChoiceKind::AllowOnce }],
        questions: Vec::new(),
        errand: None,
        url: None,
    };
    let _ = sessions.asking.put(&waiting, request, Answer::Agent).unwrap();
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

#[test]
fn stalled_auto_failover_stops_old_runner_keeps_new_agent_alive_preserves_hops_and_call_off_marks_gave_up() {
    use crate::KnownAgent;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let home = std::env::temp_dir().join(format!("icebow-stall-failover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();

    rt.block_on(async {
        let agents = vec![
            KnownAgent {
                id: "quill-acp".into(),
                name: "Quill".into(),
                command: vec!["true".into()],
                found: true,
                listed: None,
            },
            KnownAgent {
                id: "ink-acp".into(),
                name: "Ink".into(),
                command: vec!["true".into()],
                found: true,
                listed: None,
            },
        ];
        let host =
            crate::host::Host::open(&home, Duration::ZERO, None, agents, vec![], None, Arc::new(Terminals::default()))
                .unwrap();
        let own = crate::host::shared::Screen::Own;
        host.setup.set_async("agent", "quill-acp", own).await.unwrap();
        host.setup.set_async("auto_failover", "true", own).await.unwrap();
        host.setup.set_async("failover_order", "quill-acp,ink-acp", own).await.unwrap();

        let sessions = &host.sessions;

        // 1. First stall (`attempts: 0 < LIMIT`) stops the stalled runner cleanly without self-deadlocking
        //    `self.live()` when clearing `Busy`, and schedules retry #1.
        let first_stall = sessions.begin("First stall", "", &[], "quill-acp", 1, &Saying::default()).unwrap();
        let (first_asks, mut first_rx) = mpsc::unbounded_channel();
        sessions.live().insert(
            first_stall.clone(),
            Live {
                id: 55,
                name: "Quill".into(),
                asks: first_asks,
                turn: 1,
                steers: false,
                outputs: HashMap::new(),
                agent_tasks: Vec::new(),
                user_stops: Default::default(),
                busy: Busy::default(),
                words: agent::Words::default(),
                compaction: None,
                compaction_guard: compact::CompactionGuard::default(),
                last_progress: Instant::now(),
                quiet: recover::QuietControl::default(),
            },
        );
        sessions.stalled(&first_stall, 55, 1, Duration::from_secs(600));
        assert!(matches!(first_rx.try_recv(), Ok(Ask::Stop)));
        assert!(!sessions.live().contains_key(&first_stall), "stalled runner must be evicted so retry starts fresh");
        assert!(sessions.store().summary(&first_stall).unwrap().unwrap().retrying());

        // 2. Delegated session (`hops = 2`) on Quill at exhausted retry limit (`attempts: 2, limit: 2`):
        //    `stalled` stops the old runner, spawns failover agent Ink on Turn 2 without stopping Ink,
        //    and preserves `hops = 2`.
        let session = sessions.begin("Stalled worker", "", &[], "quill-acp", 2, &Saying::default()).unwrap();
        sessions.keep_recovery(
            &session,
            Some(&icebow_proto::Recovery {
                turn: 1,
                attempts: 2,
                limit: 2,
                why: "It made no progress for 10 minutes.".into(),
                retry_ms: 0,
                given_up: false,
            }),
        );
        let (old_asks, mut old_rx) = mpsc::unbounded_channel();
        sessions.live().insert(
            session.clone(),
            Live {
                id: 77,
                name: "Quill".into(),
                asks: old_asks,
                turn: 1,
                steers: false,
                outputs: HashMap::new(),
                agent_tasks: Vec::new(),
                user_stops: Default::default(),
                busy: Busy::default(),
                words: agent::Words::default(),
                compaction: None,
                compaction_guard: compact::CompactionGuard::default(),
                last_progress: Instant::now(),
                quiet: recover::QuietControl::default(),
            },
        );

        sessions.stalled(&session, 77, 1, Duration::from_secs(600));

        assert!(matches!(old_rx.try_recv(), Ok(Ask::Stop)), "stalled runner must be stopped");
        let (new_id, new_name, new_turn, new_asks) = sessions
            .live()
            .get(&session)
            .map(|l| (l.id, l.name.clone(), l.turn, l.asks.clone()))
            .expect("failover agent must be live");
        assert_ne!(new_id, 77);
        assert_eq!(new_name, "Ink");
        assert_eq!(new_turn, 2);
        assert!(!new_asks.is_closed());
        assert_eq!(sessions.store().hops(&session).unwrap(), 2, "delegation hops must survive failover");
        let summary = sessions.store().summary(&session).unwrap().unwrap();
        assert_eq!(summary.state, SessionState::Running);
        assert!(summary.recovering(), "failover turn keeps active recovery until completion");

        // 3. Calling `stop` ("Don't retry") while a session is in retry backoff sets `gave_up() == true`
        //    rather than wiping `recovery` to `None`, so the failover card still renders.
        sessions.stop(&first_stall).unwrap();
        let called_off = sessions.store().summary(&first_stall).unwrap().unwrap();
        assert!(!called_off.retrying());
        assert!(called_off.gave_up(), "calling off retry must preserve gave_up() for failover offer");

        drop(host);
    });
    rt.shutdown_background();
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn recover_now_and_host_sweep_rescue_hung_and_orphaned_running_sessions() {
    let home = std::env::temp_dir().join(format!("icebow-monitor-sweep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;

    // 1. `recover_now` evicts the quiet runner, clears `stall_warning`, and starts a fresh turn immediately.
    let quiet = sessions.begin("Link PRs To Session", "", &[], AGENT_AUTO, 1, &Saying::default()).unwrap();
    let (old_asks, mut old_rx) = mpsc::unbounded_channel();
    sessions.live().insert(
        quiet.clone(),
        Live {
            id: 101,
            name: "Stand-in".into(),
            asks: old_asks,
            turn: 1,
            steers: true,
            outputs: HashMap::new(),
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
        },
    );
    sessions.keep_stall_warning(
        &quiet,
        Some(&icebow_proto::StallWarning {
            since_ms: 1_000,
            retry_at_ms: 0,
            step: "Run single hung CI test".into(),
            steered: false,
            checked_in: false,
            can_nudge: true,
        }),
    );
    assert!(sessions.store().summary(&quiet).unwrap().unwrap().active_stall_warning().is_some());

    // 1a. `keep_waiting` snoozes and clears the warning without stopping or evicting the live runner.
    sessions.keep_waiting(&quiet).unwrap();
    assert!(sessions.store().summary(&quiet).unwrap().unwrap().stall_warning.is_none());
    assert!(old_rx.try_recv().is_err(), "keep_waiting must not send Ask::Stop or Ask::Steer");
    assert!(sessions.live().get(&quiet).and_then(|l| l.quiet.snooze_until).is_some());

    // 1b. `nudge_quiet` sends a non-destructive Ask::Steer and clears the warning without stopping.
    sessions.keep_stall_warning(
        &quiet,
        Some(&icebow_proto::StallWarning {
            since_ms: 1_000,
            retry_at_ms: 0,
            step: "Run single hung CI test".into(),
            steered: false,
            checked_in: false,
            can_nudge: true,
        }),
    );
    sessions.nudge_quiet(&quiet).unwrap();
    assert!(sessions.store().summary(&quiet).unwrap().unwrap().stall_warning.is_none());
    assert!(sessions.live().get(&quiet).and_then(|l| l.quiet.pending_check_in).is_some());
    match old_rx.try_recv() {
        Ok(Ask::Steer { turn: 1, text, .. }) => {
            assert!(text.contains("Run single hung CI test"), "{text}");
        }
        other => panic!("expected Ask::Steer from nudge_quiet, got {other:?}"),
    }

    // 1b2. Sending a new mid-turn message dismisses the stall warning immediately and records a pending steer.
    sessions.keep_stall_warning(
        &quiet,
        Some(&icebow_proto::StallWarning {
            since_ms: 1_000,
            retry_at_ms: 0,
            step: "Run single hung CI test".into(),
            steered: false,
            checked_in: false,
            can_nudge: true,
        }),
    );
    assert!(sessions.store().summary(&quiet).unwrap().unwrap().active_stall_warning().is_some());
    sessions
        .send(
            &Saying { session: Some(quiet.clone()), text: "Stop the tests".into(), ..Saying::default() },
            crate::host::Screen::Own,
        )
        .unwrap();
    assert!(
        sessions.store().summary(&quiet).unwrap().unwrap().stall_warning.is_none(),
        "sending a new mid-turn message must dismiss the stall warning immediately"
    );
    assert!(sessions.live().get(&quiet).and_then(|l| l.quiet.pending_steer).is_some());
    match old_rx.try_recv() {
        Ok(Ask::Steer { turn: 1, text, .. }) => assert_eq!(text, "Stop the tests"),
        other => panic!("expected Ask::Steer from send, got {other:?}"),
    }

    // 1c. `recover_now` evicts the quiet runner, clears `stall_warning`, and starts a fresh turn immediately.
    sessions.keep_stall_warning(
        &quiet,
        Some(&icebow_proto::StallWarning {
            since_ms: 1_000,
            retry_at_ms: 0,
            step: "Run single hung CI test".into(),
            steered: true,
            checked_in: false,
            can_nudge: true,
        }),
    );
    assert!(sessions.store().summary(&quiet).unwrap().unwrap().active_stall_warning().is_some());

    sessions.recover_now(&quiet).unwrap();
    assert!(matches!(old_rx.try_recv(), Ok(Ask::Stop)), "old runner must receive Ask::Stop");
    let after_recover = sessions.store().summary(&quiet).unwrap().unwrap();
    assert_eq!(after_recover.state, SessionState::Running);
    assert_eq!(after_recover.turns, 2);
    assert!(after_recover.stall_warning.is_none(), "stall warning clears once restarted");
    assert_ne!(sessions.live().get(&quiet).map(|l| l.id), Some(101), "restart must spawn a fresh runner");

    // 2. Host-wide sweep respects ORPHAN_GRACE for fresh sessions, then recovers orphaned Running sessions.
    let orphan = sessions.begin("Orphaned turn", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
    let orphan_updated = sessions.store().summary(&orphan).unwrap().unwrap().updated_ms;
    sessions.sweep_stuck_sessions(Instant::now(), orphan_updated + 5_000);
    assert_eq!(
        sessions.store().summary(&orphan).unwrap().unwrap().state,
        SessionState::Running,
        "within orphan grace period, sweep must not prematurely stop session"
    );
    sessions.sweep_stuck_sessions(Instant::now(), orphan_updated + recover::ORPHAN_GRACE.as_millis() as u64 + 1_000);
    assert!(
        sessions.store().summary(&orphan).unwrap().unwrap().retrying(),
        "orphan past grace period must enter recovery"
    );

    // 3. Host-wide sweep catches a Live runner wedged before attend() ticks past WEDGED_LIVE_AFTER.
    let wedged = sessions.begin("Wedged pre-attend", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
    let (wedged_asks, mut wedged_rx) = mpsc::unbounded_channel();
    let now = Instant::now();
    sessions.live().insert(
        wedged.clone(),
        Live {
            id: 202,
            name: "Quill".into(),
            asks: wedged_asks,
            turn: 1,
            steers: false,
            outputs: HashMap::new(),
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: now,
            quiet: recover::QuietControl::default(),
        },
    );
    sessions.sweep_stuck_sessions(now + recover::WEDGED_LIVE_AFTER + Duration::from_secs(1), recover::now_ms());
    assert!(matches!(wedged_rx.try_recv(), Ok(Ask::Stop)));
    assert!(!sessions.live().contains_key(&wedged));
    assert!(sessions.store().summary(&wedged).unwrap().unwrap().retrying());

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

/// A host in a new folder named after `name`, with the agents Quill and Ink, which has two models.
fn host_with_quill_and_ink(name: &str) -> (PathBuf, Arc<crate::host::Host>) {
    let home = std::env::temp_dir().join(format!("icebow-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let known = |id: &str, name: &str| crate::agent::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec!["true".into()],
        found: true,
        listed: None,
    };
    let agents = vec![known("quill-acp", "Quill"), known("ink-acp", "Ink")];
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, agents, vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let models = json!([{ "value": "small", "name": "Small" }, { "value": "large", "name": "Large" }]);
    let model = json!({ "id": "model", "name": "Model", "category": "model", "current": "small", "choices": models });
    host.setup.keep_options("Ink", &[serde_json::from_value(model).unwrap()]).unwrap();
    (home, host)
}

#[tokio::test]
async fn a_plan_that_waits_is_kept_for_the_agent_taken_instead_which_does_not_begin_on_it() {
    let (home, host) = host_with_quill_and_ink("interrupt-plan");
    let sessions = &host.sessions;
    for turn_ended in [false, true] {
        let session = sessions.begin("Plan the tides", "", &[], "quill-acp", 0, &Saying::default()).unwrap();
        if turn_ended {
            sessions.store().settle(&session, SessionState::Done, "Planned it.").unwrap();
        }
        let request = json!({ "id": "p1", "title": "It has a plan.", "plan": "1. Check the tables", "choices": [] });
        let request: Request = serde_json::from_value(request).unwrap();
        assert!(sessions.asking.put(&session, request, Answer::Agent).unwrap());
        assert_eq!(sessions.store().summary(&session).unwrap().unwrap().state, SessionState::Waiting);

        sessions.interrupt_with_agent(&session, "ink-acp", false, &[]).unwrap();
        let summary = sessions.store().summary(&session).unwrap().unwrap();
        assert_eq!((summary.agent.as_str(), summary.turns), ("Ink", 1), "no one approved the plan");
        assert_eq!(summary.state, if turn_ended { SessionState::Done } else { SessionState::Stopped });
        assert!(summary.request.is_none() && !summary.recovering());
        assert!(!sessions.live().contains_key(&session));
        let items = sessions.store().items_after(&session, None).unwrap();
        let plans =
            items.iter().filter(|timed| matches!(&timed.item, Item::Proposal { text } if text.contains("tables")));
        assert_eq!(plans.count(), 1, "the plan is kept, for the person and the new agent");
    }
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn the_agent_taken_instead_begins_once_the_one_before_is_gone() {
    let (home, host) = host_with_quill_and_ink("interrupt-seat");
    let sessions = &host.sessions;
    let session = sessions.begin("Tide tables", "", &[], "quill-acp", 0, &Saying::default()).unwrap();
    let quill = sessions.seats.next(&session);
    sessions.interrupt_with_agent(&session, "ink-acp", false, &[]).unwrap();
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(sessions.busy_now(&session).as_deref(), Some(LEAVING), "Ink does not work beside Quill");
    drop(quill);
    let begins = async {
        while sessions.busy_now(&session).as_deref() == Some(LEAVING) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), begins).await.expect("Ink never began");
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn interrupting_with_another_agent_keeps_what_was_said_and_queued_but_waits_out_a_compaction() {
    let (home, host) = host_with_quill_and_ink("interrupt-agent");
    let sessions = &host.sessions;
    let session = sessions.begin("Tide tables", "", &[], "quill-acp", 0, &Saying::default()).unwrap();
    let detail = json!({ "id": "s1", "status": "running", "subagent": { "role": "Auditor" } });
    sessions.step_detail(&session, "Auditor", Some(serde_json::from_value(detail).unwrap()), false);
    let usage = serde_json::from_value(json!({ "used": 190_000, "size": 200_000 })).unwrap();
    sessions.store().keep_context_usage(&session, Some(&usage)).unwrap();
    let words = agent::Words::default();
    words.push("The Tuesday times look");
    let (asks, mut old) = mpsc::unbounded_channel();
    let task: Task = serde_json::from_value(json!({ "id": "t1", "name": "Build", "state": "running" })).unwrap();
    sessions.keep_tasks(&session, std::slice::from_ref(&task)).unwrap();
    sessions.live().insert(
        session.clone(),
        Live {
            id: 77,
            name: "Quill".into(),
            asks,
            turn: 1,
            steers: false,
            outputs: HashMap::new(),
            agent_tasks: vec![task],
            user_stops: Default::default(),
            busy: Busy::default(),
            words,
            compaction: Some(compact::ActiveCompaction {
                id: "c-1".into(),
                trigger: icebow_proto::CompactionTrigger::Auto,
                before_tokens: None,
                after_tokens: None,
                summary: String::new(),
                status: icebow_proto::CompactionStatus::InProgress,
                error: None,
                awaiting_after_tokens: false,
            }),
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
        },
    );
    let later = Saying { session: Some(session.clone()), text: "Then open a PR".into(), ..Saying::default() };
    assert!(sessions.send(&later, crate::host::Screen::Own).unwrap().held.is_some());

    assert!(sessions.interrupt_with_agent(&session, "ink-acp", false, &[]).is_err(), "it is compacting");
    assert!(old.try_recv().is_err(), "a refused switch leaves the turn alone");
    sessions.live().get_mut(&session).unwrap().compaction = None;

    let mut heard = host.shared.listen();
    let large = Chosen { id: "model".into(), value: "large".into() };
    sessions.interrupt_with_agent(&session, "ink-acp", false, std::slice::from_ref(&large)).unwrap();
    while let Ok(change) = heard.try_recv() {
        if let Change::Shell(Event::Session { session: now, .. }) = change {
            assert!(now.state != SessionState::Stopped || now.recovering(), "it was shown stopped for good: {now:?}");
        }
    }
    assert!(matches!(old.try_recv(), Ok(Ask::Stop)));
    let taken = sessions.live().get(&session).map(|live| (live.id, live.name.clone(), live.turn)).unwrap();
    assert_ne!(taken.0, 77);
    assert_eq!((taken.1.as_str(), taken.2), ("Ink", 2));
    let summary = sessions.store().summary(&session).unwrap().unwrap();
    assert_eq!((summary.agent.as_str(), summary.state), ("Ink", SessionState::Running));
    assert!(summary.recovering(), "who follows the first turn goes on to the new agent's");
    assert_eq!(summary.held.len(), 1, "what was queued waits for the new agent");
    assert!(summary.tasks.is_empty(), "the old agent's background work went with it");
    assert_eq!(summary.chosen, [large]);
    assert!(summary.context_usage.is_none(), "how full the old agent was says nothing of the new one");
    let items = sessions.store().items_after(&session, None).unwrap();
    let subagent = items.iter().rev().find_map(|timed| match &timed.item {
        Item::Step { detail: Some(detail), .. } if detail.id == "s1" => Some(detail.status),
        _ => None,
    });
    assert_eq!(subagent, Some(StepStatus::Done), "its subagent no longer shows as at work");
    assert!(
        items.iter().any(|timed| matches!(&timed.item, Item::Note { text } if text == "The Tuesday times look")),
        "what the old agent was saying is kept, and told to the new one"
    );

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn automated_and_plugin_wakes_preserve_draft_and_ci_fix_cap() {
    let home = std::env::temp_dir().join(format!("icebow-automated-origin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    let session = sessions.begin("PR watch cap", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
    sessions.store().settle(&session, SessionState::Done, "Opened PR #42.").unwrap();
    sessions.set_draft(&session, "unsent user draft", "here").unwrap();

    let mut rec = crate::store::PrWatchRecord::default();
    rec.state.number = 42;
    rec.ci_fix_wakes = 2;
    rec.state.pending_offer =
        Some(icebow_proto::PrOffer::FixCi { failed: vec!["clippy".into()], url: "https://gh/r/1".into() });
    sessions.store().save_pr_watch(&session, Some(&rec), None).unwrap();

    // 1. Automated wake (PR Watch / watch_background) preserves unsent draft, Fix CI offer, and CI-fix cap.
    let auto_said =
        Saying { session: Some(session.clone()), text: "Background watch finished.".into(), ..Saying::default() };
    sessions.send_automated(&auto_said).unwrap();
    assert_eq!(
        sessions.store().summary(&session).unwrap().unwrap().draft.as_ref().map(|d| d.text.as_str()),
        Some("unsent user draft"),
        "automated wake must not erase the user's unsent draft"
    );
    let after_auto = sessions.store().pr_watch(&session).unwrap().unwrap();
    assert_eq!(after_auto.ci_fix_wakes, 2, "automated wake must not reset ci_fix_wakes");
    assert!(!after_auto.fix_ci_dismissed, "automated wake must not mark Fix CI dismissed");
    assert!(matches!(after_auto.state.pending_offer, Some(icebow_proto::PrOffer::FixCi { .. })));

    // 2. Plugin wake preserves unsent draft, Fix CI offer, and CI-fix cap too.
    sessions.store().settle(&session, SessionState::Done, "Handled background wake.").unwrap();
    let plugin_said =
        Saying { session: Some(session.clone()), text: "[Plugin `linear`]\n\nCheck issue".into(), ..Saying::default() };
    sessions.send_from_plugin(&plugin_said, "linear", None).unwrap();
    assert_eq!(
        sessions.store().summary(&session).unwrap().unwrap().draft.as_ref().map(|d| d.text.as_str()),
        Some("unsent user draft"),
        "plugin wake must not erase the user's unsent draft"
    );
    let after_plugin = sessions.store().pr_watch(&session).unwrap().unwrap();
    assert_eq!(after_plugin.ci_fix_wakes, 2, "plugin wake must not reset ci_fix_wakes");
    assert!(!after_plugin.fix_ci_dismissed, "plugin wake must not mark Fix CI dismissed");
    assert!(matches!(after_plugin.state.pending_offer, Some(icebow_proto::PrOffer::FixCi { .. })));

    // 3. A direct user message clears the draft, dismisses the offer for this head, and resets the CI-fix cap.
    sessions.store().settle(&session, SessionState::Done, "Handled plugin wake.").unwrap();
    let user_said = Saying { session: Some(session.clone()), text: "Try approach B".into(), ..Saying::default() };
    sessions.send(&user_said, crate::host::Screen::Own).unwrap();
    assert_eq!(
        sessions
            .store()
            .summary(&session)
            .unwrap()
            .unwrap()
            .draft
            .as_ref()
            .map(|d| d.text.as_str())
            .unwrap_or_default(),
        ""
    );
    let after_user = sessions.store().pr_watch(&session).unwrap().unwrap();
    assert_eq!(after_user.ci_fix_wakes, 0);
    assert!(after_user.fix_ci_dismissed);
    assert_eq!(after_user.state.pending_offer, None);

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn plugin_wake_create_and_send_apply_model_effort_with_strict_and_fallback_modes() {
    use icebow_proto::{AgentOption, OptionChoice};

    use crate::host::plugins::{PluginSessionCreate, PluginSessionSend, PluginSessionSetModel};

    let home = std::env::temp_dir().join(format!("icebow-plugin-wake-model-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host = crate::host::Host::open(
        &home,
        Duration::ZERO,
        Some(vec!["scripted_agent".into()]),
        vec![],
        vec![],
        None,
        Arc::new(Terminals::default()),
    )
    .unwrap();
    let sessions = &host.sessions;
    sessions
        .setup
        .keep_options(
            "scripted_agent",
            &[
                AgentOption {
                    id: "model".into(),
                    name: "Model".into(),
                    about: String::new(),
                    category: "model".into(),
                    current: "fast".into(),
                    chosen: String::new(),
                    choices: vec![
                        OptionChoice { value: "fast".into(), name: "Fast".into(), about: String::new() },
                        OptionChoice { value: "deep".into(), name: "Deep".into(), about: String::new() },
                    ],
                },
                AgentOption {
                    id: "effort".into(),
                    name: "Effort".into(),
                    about: String::new(),
                    category: "thought_level".into(),
                    current: "medium".into(),
                    chosen: String::new(),
                    choices: vec![
                        OptionChoice { value: "low".into(), name: "Low".into(), about: String::new() },
                        OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
                    ],
                },
            ],
        )
        .unwrap();

    // 1. Valid model + effort persist as session `chosen` preferences on `sessions.create`.
    let s1 = sessions
        .plugin_wake_create(
            "discord",
            &PluginSessionCreate {
                prompt: "Audit cache",
                folders: &[],
                agent: None,
                model: Some("Deep"),
                effort: Some("high"),
                strict_model: true,
                origin_meta: None,
            },
        )
        .unwrap();
    assert_eq!(
        sessions.store().preferred(&s1).unwrap(),
        vec![Chosen { id: "model".into(), value: "deep".into() }, Chosen { id: "effort".into(), value: "high".into() }]
    );

    // 2. Follow-up `sessions.send` updates `chosen` on the existing session when explicitly asked.
    sessions.store().settle(&s1, SessionState::Done, "Done.").unwrap();
    sessions
        .plugin_wake_send(
            "discord",
            &s1,
            &PluginSessionSend {
                prompt: "Switch to fast",
                model: Some("fast"),
                effort: Some("low"),
                strict_model: true,
                origin_meta: None,
            },
        )
        .unwrap();
    assert_eq!(
        sessions.store().preferred(&s1).unwrap(),
        vec![Chosen { id: "model".into(), value: "fast".into() }, Chosen { id: "effort".into(), value: "low".into() }]
    );

    // 3. Stale configured default (`strict_model: false`) falls back gracefully with a session note.
    let s2 = sessions
        .plugin_wake_create(
            "discord",
            &PluginSessionCreate {
                prompt: "Quick ping",
                folders: &[],
                agent: None,
                model: Some("retired-model"),
                effort: Some("high"),
                strict_model: false,
                origin_meta: None,
            },
        )
        .unwrap();
    assert_eq!(sessions.store().preferred(&s2).unwrap(), vec![Chosen { id: "effort".into(), value: "high".into() }]);
    let items2 = sessions.store().conversation(&s2).unwrap();
    assert!(
        items2.iter().any(
            |t| matches!(&t.item, icebow_proto::Item::Step { text, moment: true, .. } if text.contains("retired-model"))
        ),
        "fallback must record a timeline note: {items2:?}"
    );

    // 4. Unavailable configured agent (`strict_model: false`) falls back to host default with a note.
    let s3 = sessions
        .plugin_wake_create(
            "discord",
            &PluginSessionCreate {
                prompt: "Another ping",
                folders: &[],
                agent: Some("nonexistent-agent"),
                model: Some("deep"),
                effort: None,
                strict_model: false,
                origin_meta: None,
            },
        )
        .unwrap();
    assert!(sessions.store().preferred(&s3).unwrap().is_empty(), "options for missing agent must be cleared");
    let items3 = sessions.store().conversation(&s3).unwrap();
    assert!(
        items3.iter().any(|t| {
            matches!(&t.item, icebow_proto::Item::Step { text, moment: true, .. } if text.contains("nonexistent-agent"))
        }),
        "missing agent fallback must record a timeline note: {items3:?}"
    );

    // 5. Explicit override (`strict_model: true`) fails clearly on unknown model or agent.
    let bad_model = sessions
        .plugin_wake_create(
            "discord",
            &PluginSessionCreate {
                prompt: "Strict bad model",
                folders: &[],
                agent: None,
                model: Some("nope"),
                effort: None,
                strict_model: true,
                origin_meta: None,
            },
        )
        .unwrap_err()
        .to_string();
    assert!(bad_model.contains("Unknown model `nope`"), "{bad_model}");

    let bad_agent = sessions
        .plugin_wake_create(
            "discord",
            &PluginSessionCreate {
                prompt: "Strict bad agent",
                folders: &[],
                agent: Some("nonexistent-agent"),
                model: None,
                effort: None,
                strict_model: true,
                origin_meta: None,
            },
        )
        .unwrap_err()
        .to_string();
    assert!(bad_agent.contains("nonexistent-agent"), "{bad_agent}");

    // 6. `sessions.set_model` switches preferences without starting a turn and supports `reset: true`.
    let switched = sessions
        .plugin_set_model(
            "discord",
            &s1,
            &PluginSessionSetModel { model: Some("Deep"), effort: Some("high"), reset: false },
        )
        .unwrap();
    assert_eq!(switched["model"], "Deep");
    assert_eq!(switched["effort"], "High");
    assert_eq!(
        sessions.store().preferred(&s1).unwrap(),
        vec![Chosen { id: "model".into(), value: "deep".into() }, Chosen { id: "effort".into(), value: "high".into() }]
    );
    let reset = sessions
        .plugin_set_model("discord", &s1, &PluginSessionSetModel { model: None, effort: None, reset: true })
        .unwrap();
    assert_eq!(reset["reset"], true);
    assert!(sessions.store().preferred(&s1).unwrap().is_empty());

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn plugin_wake_create_with_model_on_custom_command_host_succeeds() {
    use icebow_proto::{AgentOption, OptionChoice};

    use crate::host::plugins::PluginSessionCreate;

    let home = std::env::temp_dir().join(format!("icebow-plugin-wake-custom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;
    sessions.setup.set("command", "my-custom-acp", crate::host::Screen::Own).unwrap();
    sessions.setup.set("agent", "custom", crate::host::Screen::Own).unwrap();
    sessions
        .setup
        .keep_options(
            "my-custom-acp",
            &[AgentOption {
                id: "model".into(),
                name: "Model".into(),
                about: String::new(),
                category: "model".into(),
                current: "alpha".into(),
                chosen: String::new(),
                choices: vec![
                    OptionChoice { value: "alpha".into(), name: "Alpha".into(), about: String::new() },
                    OptionChoice { value: "beta".into(), name: "Beta".into(), about: String::new() },
                ],
            }],
        )
        .unwrap();

    let sid = sessions
        .plugin_wake_create(
            "discord",
            &PluginSessionCreate {
                prompt: "Run on custom agent",
                folders: &[],
                agent: None,
                model: Some("Beta"),
                effort: None,
                strict_model: true,
                origin_meta: None,
            },
        )
        .unwrap();
    assert_eq!(sessions.store().preferred(&sid).unwrap(), vec![Chosen { id: "model".into(), value: "beta".into() }]);

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn plugin_held_messages_preserve_origin_meta_clean_preview_and_fork_strips_plugin_origin() {
    let home = std::env::temp_dir().join(format!("icebow-plugin-origin-meta-fork-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;

    // 1. Start a Discord plugin session with per-turn origin_meta.
    let meta1 = serde_json::json!({ "channelId": "701", "isThread": true, "lastMessageId": "m1" });
    let first = Saying { text: "[Plugin `discord`]\n\nCan you hear me?".into(), ..Saying::default() };
    let sent1 = sessions.send_from_plugin(&first, "discord", Some(meta1.clone())).unwrap();
    let session = sent1.session;

    // 2. While turn 1 is still running, queue two more plugin messages with distinct origin_meta.
    let meta2 = serde_json::json!({ "channelId": "702", "isThread": true, "lastMessageId": "m2" });
    let second = Saying {
        session: Some(session.clone()),
        text: "[Plugin `discord`]\n\nWithdrawn message".into(),
        ..Saying::default()
    };
    let sent2 = sessions.send_from_plugin(&second, "discord", Some(meta2)).unwrap();
    let held2 = sent2.held.expect("second message must be held while turn 1 runs");

    let meta3 = serde_json::json!({ "channelId": "703", "isThread": true, "lastMessageId": "m3" });
    let third = Saying {
        session: Some(session.clone()),
        text: "[Plugin `discord`]\n\nSurviving message".into(),
        ..Saying::default()
    };
    let sent3 = sessions.send_from_plugin(&third, "discord", Some(meta3.clone())).unwrap();
    assert!(sent3.held.is_some());

    // Held previews shown in the UI must strip `[Plugin `discord`]`.
    let summary = sessions.store().summary(&session).unwrap().unwrap();
    assert_eq!(summary.held.len(), 2);
    assert_eq!(summary.held[0].text, "Withdrawn message");
    assert_eq!(summary.held[1].text, "Surviving message");

    // 3. Withdraw message 2; once turn 1 finishes, `next_held` returns message 3 with its exact origin_meta.
    sessions.withdraw(&session, &held2).unwrap();
    sessions.store().settle(&session, SessionState::Done, "Loud and clear.").unwrap();
    let next = sessions.store().next_held(&session).unwrap().expect("message 3 still held");
    assert_eq!(
        TurnOrigin::from_held(&next["sent"]),
        TurnOrigin::Plugin { plugin: "discord".into(), meta: Some(meta3) }
    );

    // 4. Persisted session_plugin_origins round-trips both plugin id and origin_meta.
    sessions.store().set_session_plugin_origin(&session, Some("discord"), Some(&meta1)).unwrap();
    assert_eq!(sessions.store().session_plugin_origin(&session).unwrap(), Some(("discord".into(), Some(meta1))));
    sessions.store().set_session_plugin_origin(&session, None, None).unwrap();
    assert_eq!(sessions.store().session_plugin_origin(&session).unwrap(), None);

    // 5. Forking a Discord session strips `[Plugin `discord`]` from the fork's title & asked so
    //    the user's fork is an independent local session rather than a Discord bot session.
    let forked_event = sessions.store().fork(&session, None, "agent-fork", "Loud and clear.").unwrap();
    let icebow_proto::Event::Session { session: forked, .. } = forked_event else {
        panic!("expected Session event from fork");
    };
    assert_eq!(forked.title, "Can you hear me?");
    assert_eq!(icebow_proto::session_plugin_origin(&forked), None);

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

/// A host that asks for its store while it has it never finishes starting, so it starts beside the test.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_was_quit_while_a_folder_was_made_starts_again() {
    let home = std::env::temp_dir().join(format!("icebow-quit-preparing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let starts = || {
        let (tell, told) = std::sync::mpsc::channel();
        let (here, home) = (tokio::runtime::Handle::current(), home.clone());
        std::thread::spawn(move || {
            let _here = here.enter();
            let terminals = Arc::new(Terminals::default());
            tell.send(crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, terminals))
        });
        told.recv_timeout(Duration::from_secs(20)).expect("the host starts").unwrap()
    };

    let host = starts();
    let session = host.sessions.begin("Fix the tides", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
    let pending = crate::store::PendingPrepare {
        repos: Vec::new(),
        branching: icebow_proto::Branching::Here,
        preferred_base: None,
        prompt: "Fix the tides".into(),
        files: Vec::new(),
        turn: None,
    };
    host.sessions.store().set_pending_prepare(&session, &pending).unwrap();
    drop(host);

    let host = starts();
    let known = host.sessions.store().summary(&session).unwrap().unwrap();
    assert_eq!(known.state, SessionState::Stopped);
    assert_eq!(known.prepare_failure.unwrap().message, "Icebow restarted while preparing this repository.");

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn stop_then_resume_and_followup_carry_unanswered_steered_questions() {
    let home = std::env::temp_dir().join(format!("icebow-unanswered-steer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;

    // 1. Turn 1 starts ("Commit the changes and open a pull request.") with steering enabled.
    let session = sessions
        .begin("Commit the changes and open a pull request.", "", &[], AGENT_AUTO, 0, &Saying::default())
        .unwrap();
    let (asks, mut rx) = mpsc::unbounded_channel();
    sessions.live().insert(
        session.clone(),
        Live {
            id: 41,
            name: "Claude Code".into(),
            asks,
            turn: 1,
            steers: true,
            outputs: HashMap::new(),
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
        },
    );

    // 2. While turn 1 runs, the person steers two questions.
    sessions
        .send(
            &Saying { session: Some(session.clone()), text: "why do you sleep so long?".into(), ..Saying::default() },
            Screen::Own,
        )
        .unwrap();
    sessions
        .send(&Saying { session: Some(session.clone()), text: "Answer me".into(), ..Saying::default() }, Screen::Own)
        .unwrap();
    assert!(matches!(rx.try_recv(), Ok(Ask::Steer { turn: 1, .. })));
    assert!(matches!(rx.try_recv(), Ok(Ask::Steer { turn: 1, .. })));
    assert!(
        sessions.store().has_pending_user_steer(&session).unwrap(),
        "fresh mid-turn steer must be pending before any step completes"
    );

    // 3. The person stops the blocked turn and taps Resume.
    sessions.stop(&session).unwrap();
    assert!(matches!(rx.try_recv(), Ok(Ask::Stop)));

    sessions.resume(&session).unwrap();
    assert!(
        !sessions.store().has_pending_user_steer(&session).unwrap(),
        "starting a resumed turn must not look like a new mid-turn steer to wait tools"
    );
    match rx.try_recv() {
        Ok(Ask::Turn { turn: 2, text, .. }) => {
            assert!(
                text.contains("why do you sleep so long?") && text.contains("Answer me"),
                "resume prompt must carry unanswered steered questions: {text}"
            );
            assert!(
                text.contains("Do not automatically restart the stopped work unless they ask you to."),
                "user-stopped resume must keep do-not-restart guidance: {text}"
            );
        }
        other => panic!("expected Ask::Turn on resume, got {other:?}"),
    }

    // 4. If the resumed turn is stopped again with another steered question, a subsequent new
    //    user message ("Answer me now") must also carry the unanswered steers from before the stop.
    sessions
        .send(
            &Saying {
                session: Some(session.clone()),
                text: "Just answer the sleep question".into(),
                ..Saying::default()
            },
            Screen::Own,
        )
        .unwrap();
    assert!(matches!(rx.try_recv(), Ok(Ask::Steer { turn: 2, .. })));

    sessions.stop(&session).unwrap();
    assert!(matches!(rx.try_recv(), Ok(Ask::Stop)));

    sessions
        .send(
            &Saying { session: Some(session.clone()), text: "Answer me now".into(), ..Saying::default() },
            Screen::Own,
        )
        .unwrap();
    match rx.try_recv() {
        Ok(Ask::Turn { turn: 3, text, .. }) => {
            assert!(
                text.contains("why do you sleep so long?")
                    && text.contains("Just answer the sleep question")
                    && text.contains("Answer me now"),
                "follow-up after stop must carry unanswered steers: {text}"
            );
        }
        other => panic!("expected Ask::Turn on follow-up after stop, got {other:?}"),
    }

    // 5. Once a turn finishes cleanly (`Did::Finished`), earlier steers are cleared and a later
    //    normal stop + resume does NOT re-inject already-answered steers.
    sessions.did(&session, 41, 3, Did::Finished("I slept 420s waiting for CI.".into()));
    sessions
        .send(
            &Saying { session: Some(session.clone()), text: "Run cargo test".into(), ..Saying::default() },
            Screen::Own,
        )
        .unwrap();
    match rx.try_recv() {
        Ok(Ask::Turn { turn: 4, text, .. }) => {
            assert_eq!(text, "Run cargo test", "finished turn must clear unanswered steers");
        }
        other => panic!("expected Ask::Turn 4, got {other:?}"),
    }
    sessions.stop(&session).unwrap();
    assert!(matches!(rx.try_recv(), Ok(Ask::Stop)));
    sessions.resume(&session).unwrap();
    match rx.try_recv() {
        Ok(Ask::Turn { turn: 5, text, .. }) => {
            assert!(
                !text.contains("why do you sleep so long?"),
                "answered steers must not leak into later resume: {text}"
            );
            assert!(text.contains("Continue from where you stopped"), "{text}");
        }
        other => panic!("expected Ask::Turn 5, got {other:?}"),
    }

    // 6. Restarting a quiet turn (`recover_now`) after an unanswered steer also carries it forward.
    sessions
        .send(
            &Saying {
                session: Some(session.clone()),
                text: "Stop running tests and explain".into(),
                ..Saying::default()
            },
            Screen::Own,
        )
        .unwrap();
    assert!(matches!(rx.try_recv(), Ok(Ask::Steer { turn: 5, .. })));
    let (steers, _) = sessions.unanswered_user_steers(&session).unwrap().expect("unanswered steer recorded");
    assert!(steers.contains("Stop running tests and explain"), "{steers}");

    // 7. A busy Icebow tool (`live.busy.has_tool()`) suppresses ordinary idle warnings, but MUST NOT
    //    suppress a pending mid-turn user steer warning.
    sessions.tool_busy(&session, Some("Connecting to ROCKYPC\u{2026}".into()), Some("call-job-1".into()));
    assert!(sessions.turn_waits_or_works(&session, 41, false, false));
    assert!(
        !sessions.turn_waits_or_works(&session, 41, false, true),
        "busy Icebow tool must not wipe pending user steer warning"
    );
    sessions.tool_busy(&session, None, Some("call-job-1".into()));

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn answered_mid_turn_steer_is_cleared_before_later_stop_and_resume() {
    let home = std::env::temp_dir().join(format!("icebow-answered-steer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let host =
        crate::host::Host::open(&home, Duration::ZERO, None, vec![], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let sessions = &host.sessions;

    let session = sessions.begin("Refactor auth layer", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
    let (asks, mut rx) = mpsc::unbounded_channel();
    sessions.live().insert(
        session.clone(),
        Live {
            id: 51,
            name: "Claude Code".into(),
            asks,
            turn: 1,
            steers: true,
            outputs: HashMap::new(),
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
        },
    );

    // 1. User steers "also fix the typo" mid-turn.
    sessions
        .send(
            &Saying { session: Some(session.clone()), text: "also fix the typo".into(), ..Saying::default() },
            Screen::Own,
        )
        .unwrap();
    assert!(matches!(rx.try_recv(), Ok(Ask::Steer { turn: 1, .. })));
    assert!(sessions.store().has_pending_user_steer(&session).unwrap());

    // 2. Pre-steer prose flushed right before a tool call (no step completed yet) must NOT clear it.
    sessions.did(&session, 51, 1, Did::Said("Checking auth module first.".into()));
    assert!(sessions.store().has_pending_user_steer(&session).unwrap());
    assert!(sessions.unanswered_user_steers(&session).unwrap().is_some());

    // 3. A main-thread tool finishes: wait tools no longer treat the steer as unseen, while
    //    `unanswered_user_steers` keeps it until the agent responds in prose or ends the turn.
    sessions.did(
        &session,
        51,
        1,
        Did::Step {
            text: "Edit auth.rs".into(),
            detail: Some(icebow_proto::StepDetail {
                id: "edit-1".into(),
                status: icebow_proto::StepStatus::Done,
                kind: Some(icebow_proto::StepKind::Edit),
                ..icebow_proto::StepDetail::default()
            }),
            update: true,
        },
    );
    assert!(!sessions.store().has_pending_user_steer(&session).unwrap());
    assert!(sessions.unanswered_user_steers(&session).unwrap().is_some());

    // 4. Agent responds in prose after the step completed -> steer is now cleared!
    sessions.did(&session, 51, 1, Did::Said("Fixed the typo, continuing with the refactor.".into()));
    assert!(
        sessions.unanswered_user_steers(&session).unwrap().is_none(),
        "post-step prose reply must clear the earlier steer"
    );

    // 5. Much later, the user stops and resumes -> resume prompt does NOT re-inject the answered steer.
    sessions.stop(&session).unwrap();
    assert!(matches!(rx.try_recv(), Ok(Ask::Stop)));
    sessions.resume(&session).unwrap();
    match rx.try_recv() {
        Ok(Ask::Turn { turn: 2, text, .. }) => {
            assert!(!text.contains("also fix the typo"), "answered steer must not be re-injected: {text}");
            assert!(text.contains("Continue from where you stopped"), "{text}");
        }
        other => panic!("expected Ask::Turn 2, got {other:?}"),
    }

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn consult_sidecar_wait_yields_immediately_when_user_steer_is_pending_on_entry() {
    let home = std::env::temp_dir().join(format!("icebow-consult-pending-steer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    #[cfg(unix)]
    let slow_cmd = vec!["sh".into(), "-c".into(), "cat >/dev/null".into()];
    #[cfg(windows)]
    let slow_cmd = vec!["cmd".into(), "/C".into(), "more >NUL".into()];
    let slow_sidecar = crate::agent::KnownAgent {
        id: "second".into(),
        name: "Second".into(),
        command: slow_cmd,
        found: true,
        listed: None,
    };
    let host = crate::host::Host::open(
        &home,
        Duration::from_secs(60),
        None,
        vec![slow_sidecar],
        vec![],
        None,
        Arc::new(Terminals::default()),
    )
    .unwrap();
    let sessions = &host.sessions;

    let parent = sessions.begin("Main task", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
    let (asks, _rx) = mpsc::unbounded_channel();
    sessions.live().insert(
        parent.clone(),
        Live {
            id: 61,
            name: "Main".into(),
            asks,
            turn: 1,
            steers: true,
            outputs: HashMap::new(),
            agent_tasks: Vec::new(),
            user_stops: Default::default(),
            busy: Busy::default(),
            words: agent::Words::default(),
            compaction: None,
            compaction_guard: compact::CompactionGuard::default(),
            last_progress: Instant::now(),
            quiet: recover::QuietControl::default(),
        },
    );

    // Person sends a steer BEFORE `consult` enters its wait loop.
    sessions
        .send(
            &Saying { session: Some(parent.clone()), text: "Answer me first!".into(), ..Saying::default() },
            Screen::Own,
        )
        .unwrap();
    assert!(sessions.store().has_pending_user_steer(&parent).unwrap());

    let req = icebow_proto::ConsultSidecar {
        session: Some(parent.clone()),
        agent: "second".into(),
        context_mode: icebow_proto::SidecarContextMode::RepoOnly,
        text: "Review the diff".into(),
        wait_seconds: Some(30),
        from_agent: true,
        report: true,
        ..icebow_proto::ConsultSidecar::default()
    };
    let out = tokio::time::timeout(Duration::from_secs(2), host.consult_on(req, None, Screen::Own, true))
        .await
        .expect("consult_sidecar_wait must yield immediately when steer is already pending")
        .unwrap();
    assert_eq!(out["interrupted_by_user"], json!(true), "{out}");
    assert_eq!(out["auto_return"], json!(true), "{out}");
    assert!(out["note"].as_str().unwrap_or_default().contains("respond to them first"), "{out}");

    drop(host);
    let _ = std::fs::remove_dir_all(home);
}
