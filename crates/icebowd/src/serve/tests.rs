use std::time::Duration;

use icebow_proto::{Event, Reader, Seq, SessionId};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{delivery::WatchedSessions, policy::is_allowed_agent_local_call, *};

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
    assert!(is_slow(&Call::Branches { project: icebow_proto::ProjectId("p1".into()) }));
    assert!(is_slow(&Call::Send(icebow_proto::Saying::default())));
    assert!(is_slow(&Call::OpenPr { session: SessionId("w1".into()), open: true }));
    assert!(is_slow(&Call::ProbeAgents {}));
    assert!(is_slow(&Call::ProbeForgeCli {}));
    assert!(is_slow(&Call::OpenTerminal {
        session: None,
        projects: Vec::new(),
        size: icebow_proto::Cells { cols: 80, rows: 24 },
        tag: Some("pane-1".into()),
    }));
    assert!(is_slow(&Call::Run {
        session: SessionId("w1".into()),
        command: "echo hi".into(),
        size: icebow_proto::Cells { cols: 80, rows: 24 },
        tag: Some("pane-2".into()),
    }));
    assert!(is_slow(&Call::SignIn {
        agent: "codex".into(),
        way: "login".into(),
        size: icebow_proto::Cells { cols: 80, rows: 24 },
        tag: Some("pane-3".into()),
    }));
    assert!(is_slow(&Call::Kept { since_ms: 0 }));
    assert!(is_slow(&Call::Find { session: None, projects: Vec::new(), query: "q".into() }));
    assert!(is_slow(&Call::Fork { session: SessionId("w1".into()), before: Some(1) }));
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
    assert!(is_slow(&call));
    let device = Some(DeviceId("phone".into()));
    let refused = Connection::answer_async(host, terminals, device, None, Screen::Elsewhere, false, true, call).await;
    assert!(refused.unwrap_err().to_string().contains("Only an agent on this computer"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn agent_local_call_session_binding_fails_closed_on_mismatched_or_missing_session() {
    let own = SessionId("w-team-a".into());
    let other = SessionId("w-team-b".into());
    let errand_for = |session: SessionId| Call::Errand {
        session,
        computer: String::new(),
        capability: None,
        text: "run".into(),
        to: None,
        folders: Vec::new(),
        agent: Some("grok".into()),
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: true,
        task: None,
        mode: icebow_proto::StartMode::default(),
        no_folders: false,
        wait: 0,
    };
    let board_task_for = |session: SessionId| Call::BoardTask {
        session,
        edit: icebow_proto::TeamTaskEdit {
            task: Some(1),
            status: Some(icebow_proto::TeamTaskStatus::Done),
            ..Default::default()
        },
        from_user: false,
        author_session: None,
    };
    let board_post_for =
        |session: SessionId| Call::BoardPost { session, body: "spoof".into(), from_user: false, author_session: None };
    let team_read_for = |session: SessionId| Call::TeamRead { session, since_post: None };
    let move_member_for = |session: SessionId| Call::MoveMember {
        session,
        member: SessionId("w-child1".into()),
        computer: "ROCKYPC".into(),
        agent: None,
        now: false,
        left_out: false,
        wait: 0,
    };
    let consult_for = |session: Option<SessionId>| {
        Call::Consult(icebow_proto::ConsultSidecar {
            session,
            agent: "codex".into(),
            text: "check".into(),
            ..Default::default()
        })
    };

    // Session-scoped calls succeed ONLY when the claimed session equals the bound agent session.
    for own_call in [
        errand_for(own.clone()),
        board_task_for(own.clone()),
        board_post_for(own.clone()),
        team_read_for(own.clone()),
        move_member_for(own.clone()),
        consult_for(Some(own.clone())),
        Call::ReadSidecar { session: own.clone(), agent: "codex".into(), include_history: false, child: None },
        Call::ReadMain {
            session: own.clone(),
            include_history: false,
            direct: false,
            from_child: None,
            from_handle: None,
        },
        Call::ReadTerminal { session: Some(own.clone()), terminal: None, tail_lines: None },
        Call::AwaitRemoteJob { job: "j1".into(), wait: 0, session: Some(own.clone()) },
        Call::RexSend {
            host: "h".into(),
            session: "s".into(),
            block: None,
            message: "hi".into(),
            submit: true,
            notify_on_done: true,
            include_reply_hint: false,
            from_session: Some(own.clone()),
            wait_seconds: 0,
        },
        Call::Survey { computer: None },
        Call::ListAgents { computer: String::new(), agent: None, refresh: false },
        Call::Terminals {},
    ] {
        assert_eq!(permit::agent_local_call_error(&own_call, Some(&own)), None, "must allow {own_call:?}");
    }

    // Cross-session spoofing, missing session on Option<SessionId>, peer-proxy flags, and unbound
    // agent peers (e.g. probe subprocesses with bound = None) MUST fail closed.
    for cross_call in [
        errand_for(other.clone()),
        board_task_for(other.clone()),
        board_post_for(other.clone()),
        team_read_for(other.clone()),
        move_member_for(other.clone()),
        consult_for(Some(other.clone())),
        consult_for(None),
        Call::Consult(icebow_proto::ConsultSidecar {
            session: Some(own.clone()),
            remote_parent: Some(other.clone()),
            agent: "codex".into(),
            text: "spoof".into(),
            ..Default::default()
        }),
        Call::ReadSidecar {
            session: own.clone(),
            agent: "codex".into(),
            include_history: false,
            child: Some(other.clone()),
        },
        Call::ReadMain {
            session: own.clone(),
            include_history: false,
            direct: true,
            from_child: None,
            from_handle: None,
        },
        Call::ReadTerminal { session: None, terminal: None, tail_lines: None },
        Call::ReadTerminal { session: Some(other.clone()), terminal: None, tail_lines: None },
        Call::AwaitRemoteJob { job: "j1".into(), wait: 0, session: None },
        Call::StopRemoteJob { job: "j1".into(), session: Some(other.clone()) },
        Call::RexSend {
            host: "h".into(),
            session: "s".into(),
            block: None,
            message: "hi".into(),
            submit: true,
            notify_on_done: true,
            include_reply_hint: false,
            from_session: Some(other.clone()),
            wait_seconds: 0,
        },
        Call::RexStart {
            host: "h".into(),
            label: None,
            cwd: None,
            command: None,
            notify_on_done: true,
            include_reply_hint: false,
            from_session: None,
            wait_seconds: 0,
        },
    ] {
        assert!(
            permit::agent_local_call_error(&cross_call, Some(&own)).is_some(),
            "must reject cross-session/proxy call {cross_call:?}"
        );
    }

    // Unbound agent subprocess (bound == None) fails closed for session-scoped calls.
    assert!(permit::agent_local_call_error(&errand_for(own.clone()), None).is_some());
    assert!(permit::agent_local_call_error(&board_task_for(own.clone()), None).is_some());
    assert!(permit::agent_local_call_error(&board_post_for(own.clone()), None).is_some());
    assert!(permit::agent_local_call_error(&move_member_for(own.clone()), None).is_some());
    assert!(permit::agent_local_call_error(&consult_for(Some(own)), None).is_some());
}

#[tokio::test]
async fn agent_connection_rejects_cross_session_errand_and_board_calls_at_wire_boundary() {
    let home = std::env::temp_dir().join(format!("icebow-agent-session-auth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::ZERO, None, Vec::new(), Vec::new(), None, terminals.clone()).unwrap();
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(server_io);
    let mut conn =
        Connection::new(host.clone(), terminals.clone(), Box::new(server_read), Box::new(server_write), None);
    conn.agent_peer = true;
    conn.agent_session = Some(SessionId("w-team-a".into()));
    let server = tokio::spawn(async move { conn.run().await });

    let (mut client_read, mut client_write) = tokio::io::split(client_io);
    let mut reader = Reader::default();
    let send_frame = |frame: &Frame| {
        let mut out = Vec::new();
        super::wire::Takes::default().encode(frame, &mut out).unwrap();
        out
    };
    client_write.write_all(&send_frame(&Frame::Hello(Hello::ours(env!("CARGO_PKG_VERSION"))))).await.unwrap();
    client_write.flush().await.unwrap();

    // Send a cross-session BoardTask claiming w-team-b from a connection bound to w-team-a.
    let spoofed = Frame::Req {
        id: 7,
        call: Call::BoardTask {
            session: SessionId("w-team-b".into()),
            edit: icebow_proto::TeamTaskEdit { title: Some("Hijack".into()), ..Default::default() },
            from_user: false,
            author_session: None,
        },
    };
    client_write.write_all(&send_frame(&spoofed)).await.unwrap();
    client_write.flush().await.unwrap();

    let answer = tokio::time::timeout(Duration::from_secs(5), async {
        let mut buf = [0u8; 4096];
        loop {
            while let Some(val) = reader.next_frame().unwrap() {
                if let Ok(Frame::Res { id: 7, answer }) = serde_json::from_value::<Frame>(val) {
                    return answer;
                }
            }
            let n = client_read.read(&mut buf).await.unwrap();
            assert!(n > 0, "connection closed before response");
            reader.feed(&buf[..n]);
        }
    })
    .await
    .expect("timed out waiting for wire rejection");

    match answer {
        Answer::Error(msg) => assert!(msg.contains("their own Icebow session"), "unexpected error: {msg}"),
        Answer::Ok(v) => panic!("cross-session agent call unexpectedly succeeded: {v}"),
    }

    drop(client_write);
    drop(client_read);
    let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    let _ = std::fs::remove_dir_all(&home);
}

/// A device connected to a host, through a pipe that holds `room` bytes.
struct Client {
    says: tokio::io::DuplexStream,
    hears: tokio::io::DuplexStream,
    reader: Reader,
    asked: u64,
}

impl Client {
    async fn of(host: &Arc<Host>, terminals: &Arc<Terminals>, room: usize) -> Self {
        let device = DeviceId("phone".into());
        host.trust_device(&device, "Phone").unwrap();
        let (says, read) = tokio::io::duplex(64 * 1024);
        let (write, hears) = tokio::io::duplex(room);
        let (host, terminals) = (host.clone(), terminals.clone());
        tokio::spawn(async move { drop(serve(host, terminals, Box::new(read), Box::new(write), device).await) });
        let mut client = Self { says, hears, reader: Reader::default(), asked: 0 };
        client.say(&Frame::Hello(Hello::ours("test"))).await;
        client.until("its hello", |frame| matches!(frame, Frame::Hello(_))).await;
        client
    }

    async fn say(&mut self, frame: &Frame) {
        let wire = icebow_proto::try_encode_wire(&serde_json::to_value(frame).unwrap(), false).unwrap();
        self.says.write_all(&wire).await.unwrap();
    }

    async fn next(&mut self) -> Frame {
        let mut chunk = [0; 4096];
        loop {
            if let Some(frame) = self.reader.next_frame().unwrap() {
                return serde_json::from_value(frame).unwrap();
            }
            let n = self.hears.read(&mut chunk).await.unwrap();
            assert_ne!(n, 0, "the host hung up");
            self.reader.feed(&chunk[..n]);
        }
    }

    async fn until(&mut self, what: &str, mut is_it: impl FnMut(&Frame) -> bool) -> Frame {
        let mut others = Vec::new();
        let found = async {
            loop {
                let frame = self.next().await;
                if is_it(&frame) {
                    break frame;
                }
                others.push(format!("{frame:?}").chars().take(160).collect::<String>());
            }
        };
        let found = tokio::time::timeout(Duration::from_secs(20), found).await;
        found.unwrap_or_else(|_| panic!("the host never told {what}, only {others:#?}"))
    }

    async fn ask(&mut self, call: Call) -> Value {
        self.asked += 1;
        let id = self.asked;
        self.say(&Frame::Req { id, call }).await;
        let what = format!("what came of request {id}");
        match self.until(&what, |frame| matches!(frame, Frame::Res { id: of, .. } if *of == id)).await {
            Frame::Res { answer: Answer::Ok(value), .. } => value,
            refused => panic!("{refused:?}"),
        }
    }
}

fn host_in(name: &str) -> (std::path::PathBuf, Arc<Host>, Arc<Terminals>) {
    let home = std::env::temp_dir().join(format!("icebow-serve-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::ZERO, None, Vec::new(), Vec::new(), None, terminals.clone()).unwrap();
    (home, host, terminals)
}

/// The state of the host in `home`, with a session in it.
fn with_session(home: &std::path::Path) -> (crate::store::Store, SessionId) {
    let taken = crate::store::Taken { agent: "Quill", choice: "quill-acp", hops: 0 };
    let mut store = crate::store::Store::open(&home.join("state.sqlite")).unwrap();
    let begun = store.start("Fix the tides", "Starting", &[], taken, None).unwrap();
    let Event::Session { session, .. } = begun else { panic!("a session begins") };
    (store, session.id)
}

fn open_canvas(session: &SessionId, id: &str, html: &str) -> Call {
    Call::CanvasOpen {
        session: session.clone(),
        producer: icebow_proto::CANVAS_PRODUCER_AGENT.into(),
        id: id.into(),
        title: id.into(),
        html: html.into(),
        state: Value::Null,
        focus: Default::default(),
        display: Default::default(),
        height: None,
    }
}

/// Opens a canvas of the whole host, as a plugin does, without telling anybody.
fn open_for_all(store: &mut crate::store::Store, id: &str) {
    let opens =
        "INSERT INTO canvases (scope, producer, id, title, html, updated_ms) VALUES ('host', 'demo', ?1, ?1, '', 1)";
    store.write(|tx| Ok(tx.execute(opens, [id])?)).unwrap();
}

#[tokio::test]
async fn a_canvas_closed_and_opened_again_while_a_client_fell_behind_is_told_as_it_is_now() {
    let (home, host, terminals) = host_in("again");
    let (mut store, w1) = with_session(&home);
    let here = async |call: Call| host.answer_on(call, None, Screen::Own).await.unwrap();
    here(open_canvas(&w1, "card", "<p>First</p>")).await;
    let mut phone = Client::of(&host, &terminals, 64).await;
    phone.ask(Call::Watch { session: w1.clone(), cursor: None }).await;

    here(Call::Set { key: "name".into(), value: "Studio".into() }).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    here(Call::CanvasClose {
        session: Some(w1.clone()),
        producer: icebow_proto::CANVAS_PRODUCER_AGENT.into(),
        id: "card".into(),
    })
    .await;
    here(open_canvas(&w1, "card", "<p>Second</p>")).await;
    for step in 0..300 {
        here(Call::Set { key: "name".into(), value: format!("Studio {step}") }).await;
    }
    let card = |frame: &Frame| matches!(frame, Frame::Canvas { canvas } if canvas.html.contains("Second"));
    phone.until("the card that took the place of the first", card).await;

    // One that watches no session is told of those of the whole host.
    let mut other = Client::of(&host, &terminals, 64).await;
    other.ask(Call::Subscribe { cursor: None }).await;
    open_for_all(&mut store, "board");
    for step in 0..300 {
        here(Call::Set { key: "name".into(), value: format!("Attic {step}") }).await;
    }
    other.until("the board", |frame| matches!(frame, Frame::Canvas { canvas } if canvas.id == "board")).await;
    let _ = std::fs::remove_dir_all(&home);
}

/// A phone that shows one session reads no team again only because it was away for a moment.
#[tokio::test]
async fn only_a_client_that_follows_all_sessions_is_told_of_the_teams_once_it_fell_behind() {
    let (home, host, terminals) = host_in("teams");
    let (mut store, w1) = with_session(&home);
    store.team_mutate(crate::store::TeamOp::MarkPlanned(&w1)).unwrap();
    let mut few = Client::of(&host, &terminals, 64).await;
    few.ask(Call::SubscribeLight { session: None }).await;
    let mut all = Client::of(&host, &terminals, 64).await;
    all.ask(Call::Subscribe { cursor: None }).await;
    for step in 0..300 {
        let call = Call::Set { key: "name".into(), value: format!("Studio {step}") };
        host.answer_on(call, None, Screen::Own).await.unwrap();
    }
    for (client, hears) in [(&mut few, false), (&mut all, true)] {
        let mut teams = 0;
        let last = client.until("the last name", |frame| {
            teams += usize::from(matches!(frame, Frame::Team(_)));
            matches!(frame, Frame::Settings(settings) if settings.name == "Studio 299")
        });
        last.await;
        assert_eq!(teams > 0, hears, "{teams}");
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn watching_a_session_again_tells_no_canvas_of_the_whole_host_again() {
    let (home, host, terminals) = host_in("once");
    let (mut store, w1) = with_session(&home);
    open_for_all(&mut store, "board");
    let mut phone = Client::of(&host, &terminals, 64 * 1024).await;
    let mut boards = 0;
    for _ in 0..2 {
        phone.asked += 1;
        let id = phone.asked;
        phone.say(&Frame::Req { id, call: Call::Watch { session: w1.clone(), cursor: None } }).await;
        let answered = phone.until("what came of watching", |frame| {
            boards += usize::from(matches!(frame, Frame::Canvas { canvas } if canvas.id == "board"));
            matches!(frame, Frame::Res { id: of, .. } if *of == id)
        });
        answered.await;
    }
    phone.ask(Call::Unwatch { session: w1.clone() }).await;
    assert_eq!(boards, 1);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_client_that_fell_behind_is_told_how_everything_stands() {
    let (home, host, terminals) = host_in("behind");
    let (_, w1) = with_session(&home);
    let canvas = |id: &str, html: &str| open_canvas(&w1, id, html);
    let here = async |call: Call| host.answer_on(call, None, Screen::Own).await.unwrap();
    here(canvas("gone", "<p>hi</p>")).await;
    here(canvas("kept", "<p>hi</p>")).await;

    let mut phone = Client::of(&host, &terminals, 64).await;
    phone.ask(Call::Subscribe { cursor: None }).await;
    phone.ask(Call::Watch { session: w1.clone(), cursor: None }).await;

    // It reads nothing while this happens, and more happens than is kept for it.
    here(canvas("kept", "<p>It is held up by this one.</p>")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    here(Call::Set { key: "name".into(), value: "Studio".into() }).await;
    here(Call::CanvasClose {
        session: Some(w1.clone()),
        producer: icebow_proto::CANVAS_PRODUCER_AGENT.into(),
        id: "gone".into(),
    })
    .await;
    for step in 0..300 {
        here(canvas("kept", &format!("<p>Step {step}</p>"))).await;
    }

    // Nothing was said of what it is busy with meanwhile, so that only comes with how all stands.
    let (mut named, mut closed, mut busy) = (false, false, false);
    let all = phone.until("all that changed meanwhile", |frame| {
        match frame {
            Frame::Settings(settings) => named = settings.name == "Studio",
            Frame::CanvasRemoved { id, .. } => closed = id == "gone",
            Frame::Busy { session, .. } => busy = *session == w1,
            _ => {}
        }
        named && closed && busy
    });
    all.await;
    let _ = std::fs::remove_dir_all(&home);
}

/// As an agent's tools do, which write all they ask before they read on.
#[tokio::test]
async fn a_client_may_write_a_long_request_while_it_is_told_something_it_has_not_read() {
    let (home, host, terminals) = host_in("both-ways");
    let mut phone = Client::of(&host, &terminals, 64).await;
    let renamed = Call::Set { key: "name".into(), value: "Studio".into() };
    host.answer_on(renamed, None, Screen::Own).await.unwrap();

    // Longer than the pipe to the host holds, which is full the other way.
    let asks = Frame::Req { id: 1, call: Call::Set { key: "name".into(), value: "Attic".repeat(50_000) } };
    let said = tokio::time::timeout(Duration::from_secs(20), phone.say(&asks)).await;
    said.expect("the host reads while it writes");
    phone.until("what came of it", |frame| matches!(frame, Frame::Res { id: 1, .. })).await;
    let _ = std::fs::remove_dir_all(&home);
}
