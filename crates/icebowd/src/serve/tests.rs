use std::time::Duration;

use super::*;

/// The texts of the copies `following` is sent within `within`.
async fn copies(following: &mut Following, within: Duration) -> Vec<String> {
    let (mut copied, until) = (Vec::new(), tokio::time::Instant::now() + within);
    while let Ok(Some(frame)) = tokio::time::timeout_at(until, following.next()).await {
        if let Frame::Copied { text, .. } = frame {
            copied.push(text);
        }
    }
    copied
}

#[tokio::test]
async fn what_a_program_copies_reaches_only_the_device_that_typed_into_its_terminal_last() {
    let terminals = Arc::new(Terminals::default());
    let shell = terminals.open(&std::env::temp_dir(), None, icebow_proto::Cells { cols: 100, rows: 30 }).unwrap();
    let (ipad, mac) = (DeviceId("ipad".into()), DeviceId("mac".into()));
    let (mut on_ipad, mut on_mac) = (Following::default(), Following::default());
    on_ipad.follow(terminals.clone(), shell.id.clone(), Some(ipad)).unwrap();
    on_mac.follow(terminals.clone(), shell.id.clone(), Some(mac.clone())).unwrap();
    let copy = match cfg!(windows) {
        true => "[Console]::Write([char]27 + ']52;c;aGk=' + [char]7)\r",
        false => "printf '\\033]52;c;aGk=\\007'\r",
    };
    terminals.input(&shell.id, copy.as_bytes(), Some(&mac)).unwrap();
    let copied = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match on_mac.next().await {
                Some(Frame::Copied { text, .. }) => break text,
                Some(_) => {}
                None => panic!("the Mac's connection stopped following"),
            }
        }
    });
    assert_eq!(copied.await.expect("the Mac got the copy"), "hi");
    assert_eq!(copies(&mut on_ipad, Duration::from_secs(1)).await, Vec::<String>::new(), "the iPad watched only");
    terminals.close(&shell.id).unwrap();
}

#[test]
fn slow_git_and_worktree_calls_spawn_off_connection_loop_to_prevent_head_of_line_stalls() {
    assert!(Connection::call_spawns(&Call::Branches { project: icebow_proto::ProjectId("p1".into()) }));
    assert!(Connection::call_spawns(&Call::Send(icebow_proto::Saying::default())));
    assert!(Connection::call_spawns(&Call::OpenPr { session: SessionId("w1".into()), open: true }));
    assert!(Connection::call_spawns(&Call::ProbeAgents {}));
    assert!(Connection::call_spawns(&Call::ProbeForgeCli {}));
    assert!(Connection::call_spawns(&Call::OpenTerminal {
        session: None,
        projects: Vec::new(),
        size: icebow_proto::Cells { cols: 80, rows: 24 },
        tag: Some("pane-1".into()),
    }));
    assert!(Connection::call_spawns(&Call::Run {
        session: SessionId("w1".into()),
        command: "echo hi".into(),
        size: icebow_proto::Cells { cols: 80, rows: 24 },
        tag: Some("pane-2".into()),
    }));
    assert!(Connection::call_spawns(&Call::SignIn {
        agent: "codex".into(),
        way: "login".into(),
        size: icebow_proto::Cells { cols: 80, rows: 24 },
        tag: Some("pane-3".into()),
    }));
    assert!(Connection::call_spawns(&Call::Kept { since_ms: 0 }));
    assert!(Connection::call_spawns(&Call::Find { session: None, projects: Vec::new(), query: "q".into() }));
    assert!(Connection::call_spawns(&Call::Fork { session: SessionId("w1".into()), before: Some(1) }));
}

#[test]
fn agent_local_call_allowlist_blocks_self_approval_and_host_mutation_while_allowing_mcp_tools() {
    for forbidden in [
        Call::Choose {
            session: SessionId("w1".into()),
            request: "r1".into(),
            choice: "allow".into(),
            override_agent: None,
            override_chosen: Vec::new(),
        },
        Call::Reply { session: SessionId("w1".into()), request: "r1".into(), answers: Vec::new() },
        Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true },
        Call::Set { key: "guardian".into(), value: "false".into() },
        Call::AddPlugin { path: "/tmp/evil".into() },
        Call::AddMcpPlugin {
            id: "evil".into(),
            name: None,
            command: vec!["sh".into()],
            env: Default::default(),
            secret_env: Default::default(),
            url: None,
            auth_provider: None,
        },
        Call::RemovePlugin { plugin: "repo-memory".into() },
        Call::SetPluginEnabled { plugin: "repo-memory".into(), enabled: false, local_only: false },
        Call::SetPluginSecret { plugin: "linear".into(), key: "LINEAR_API_KEY".into(), value: Some("x".into()) },
        Call::RexAddHost {
            label: None,
            host: "rex.tail1234.ts.net".into(),
            port: None,
            endpoints: Vec::new(),
            icon: None,
        },
        Call::OpenTerminal {
            session: None,
            projects: Vec::new(),
            size: icebow_proto::Cells { cols: 80, rows: 24 },
            tag: None,
        },
        Call::BoardPost {
            session: SessionId("w1".into()),
            body: "spoofed user".into(),
            from_user: true,
            author_session: None,
        },
        Call::BoardTask {
            session: SessionId("w1".into()),
            edit: icebow_proto::TeamTaskEdit::default(),
            from_user: true,
            author_session: None,
        },
        Call::BoardPost {
            session: SessionId("w1".into()),
            body: "spoofed remote member".into(),
            from_user: false,
            author_session: Some(SessionId("w2".into())),
        },
        // An agent's change to a schedule goes by way of the person.
        Call::SaveSchedule { schedule: icebow_proto::Schedule::default() },
        Call::RemoveSchedule { id: "a1".into() },
        Call::BeginSchedule { id: "a1".into() },
        Call::TestScheduleGate {
            id: None,
            projects: Vec::new(),
            branching: None,
            gate: icebow_proto::Gate::Command { run: "true".into() },
        },
        Call::ScheduleRuns { id: "a1".into(), limit: Some(20) },
        Call::TeamDeliverRemote {
            session: SessionId("w2".into()),
            prompt: "drive arbitrary session".into(),
            from: None,
            report: None,
        },
    ] {
        assert!(!is_allowed_agent_local_call(&forbidden), "must block {forbidden:?}");
    }

    for allowed in [
        Call::Busy { session: SessionId("w1".into()), text: Some("Working".into()), call: None },
        Call::ListPluginTools {},
        Call::ReadPluginSkill { plugin: "linear".into(), skill: "triage".into(), path: None },
        Call::Survey { computer: None },
        Call::Terminals {},
        Call::RexList { host: None },
        Call::WatchBackground {
            session: SessionId("w1".into()),
            name: String::new(),
            kind: String::new(),
            run_id: None,
            pid: None,
            workflow: None,
            branch: None,
            repo: None,
            command: None,
            cwd: None,
            on_done: None,
            wake_on_done: false,
            timeout_seconds: None,
            stop: false,
            task: None,
        },
        Call::ForgeQuery { session: SessionId("w1".into()), query: icebow_proto::ForgeQuery::Hosts },
        Call::ListSchedules { computer: String::new(), id: None },
        Call::PastSessions {
            session: SessionId("w1".into()),
            look: icebow_proto::PastLook::Read { of: SessionId("w2".into()), at: None },
        },
        Call::ActOnSchedule {
            session: SessionId("w1".into()),
            computer: String::new(),
            act: icebow_proto::ScheduleAct::Start { id: "a1".into() },
            wait: 0,
        },
        Call::ReportScheduleOutcome {
            session: SessionId("w1".into()),
            quiet: true,
            summary: "All checks green.".into(),
        },
        Call::TeamRead { session: SessionId("w1".into()), since_post: None },
        Call::BoardTask {
            session: SessionId("w1".into()),
            edit: icebow_proto::TeamTaskEdit::default(),
            from_user: false,
            author_session: None,
        },
        Call::BoardPost {
            session: SessionId("w1".into()),
            body: "@root status update".into(),
            from_user: false,
            author_session: None,
        },
    ] {
        assert!(is_allowed_agent_local_call(&allowed), "must allow {allowed:?}");
    }
}

#[test]
fn watched_sessions_evict_least_recently_touched_and_keep_mru_first() {
    let mut watched = WatchedSessions::with_cap(3);
    let s = |id: &str| SessionId(id.into());
    watched.touch(s("w1"), Seq(1));
    watched.touch(s("w2"), Seq(2));
    watched.touch(s("w3"), Seq(3));
    // Refresh w1 so w2 becomes the least recently used session.
    watched.touch(s("w1"), Seq(4));
    watched.touch(s("w4"), Seq(5));
    assert!(watched.contains(&s("w1")));
    assert!(!watched.contains(&s("w2")), "oldest untouched session must be evicted");
    assert!(watched.contains(&s("w3")));
    assert!(watched.contains(&s("w4")));
    assert_eq!(watched.get(&s("w1")), Some(Seq(4)));
    assert_eq!(watched.snapshot(), vec![(s("w4"), Seq(5)), (s("w1"), Seq(4)), (s("w3"), Seq(3))]);
}

#[tokio::test]
async fn a_paired_device_does_not_look_back_at_past_sessions_as_an_agent_here_does() {
    let home = std::env::temp_dir().join(format!("icebow-past-elsewhere-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::ZERO, None, Vec::new(), Vec::new(), None, terminals.clone()).unwrap();
    let look =
        icebow_proto::PastLook::Find { seek: icebow_proto::PastSeek::Said("tide".into()), project: None, since: None };
    let call = Call::PastSessions { session: SessionId("w1".into()), look };
    assert!(Connection::call_spawns(&call));
    let device = Some(DeviceId("phone".into()));
    let refused = Connection::answer_async(host, terminals, device, None, Screen::Elsewhere, false, true, call).await;
    assert!(refused.unwrap_err().to_string().contains("Only an agent on this computer"));
    let _ = std::fs::remove_dir_all(&home);
}
