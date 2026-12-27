use std::path::PathBuf;

use icebow_proto::{Event, HostId, Item, SessionState, THIS_COMPUTER};
use serde_json::json;
use tokio::sync::oneshot;

use super::{
    client::{
        BlockEventCallback, PerformHandler, RexBlockEvent, RexBlockEventKind, RexPerformReply, RexPerformRequest,
    },
    config::{
        encode_reply_back_input, encode_terminal_input, is_safe_reply_back_pane, normalize_rex_host, resolve_rex_host,
        sanitize_reply_back_text, tail_lines,
    },
    query::resolve_rex_block,
    stream::{REX_TERMINAL_SUBPROTOCOL, decode_ticket},
    watches::last_meaningful_line,
    *,
};

#[test]
fn normalize_and_resolve_rex_hostnames() {
    assert_eq!(normalize_rex_host("https://Rex.Tail1234.ts.net/").unwrap(), "rex.tail1234.ts.net");
    assert_eq!(normalize_rex_host("studio-rex").unwrap(), "studio-rex");
    assert_eq!(resolve_rex_host("studio-rex", Some("tail1234.ts.net")).unwrap(), "studio-rex.tail1234.ts.net");
    assert_eq!(resolve_rex_host("rex.tail1234.ts.net", None).unwrap(), "rex.tail1234.ts.net");
    assert!(normalize_rex_host("100.64.0.5").is_err());
    assert!(normalize_rex_host("user@rex.tail1234.ts.net").is_err());
    assert!(normalize_rex_host("bad host").is_err());
    assert!(resolve_rex_host("rex", None).is_err());
}

#[test]
fn tail_lines_keeps_recent_lines_only() {
    let input = (1..=10).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    assert_eq!(tail_lines(&input, 3), "line 8\nline 9\nline 10");
    assert_eq!(tail_lines(&input, 20), input);
}

#[test]
fn last_meaningful_line_skips_blank_and_border_lines() {
    assert_eq!(
        last_meaningful_line("Allow running tests? (y/n)\n────────\n   \n"),
        Some("Allow running tests? (y/n)".to_owned())
    );
    assert_eq!(last_meaningful_line("   \n───\n"), None);
}

#[tokio::test]
async fn blocked_rex_pane_dedupes_resets_on_unblock_and_respects_mute_toggle() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let home = std::env::temp_dir().join(format!("icebow-rex-block-push-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("host.key"), "07".repeat(32)).unwrap();

    let shared = Shared::open(&home).unwrap();
    let phone = icebow_proto::DeviceId("phone-1".into());
    shared
        .store()
        .write(|tx| {
            tx.execute("INSERT INTO devices (id, name, added_ms) VALUES (?1, 'iPhone', 1)", [&phone.0])?;
            Ok(())
        })
        .unwrap();

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("http://{}/v1/push", listener.local_addr().unwrap());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let body = loop {
                let mut chunk = [0u8; 4096];
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break Vec::new();
                }
                buf.extend_from_slice(&chunk[..n]);
                let mut headers = [httparse::EMPTY_HEADER; 32];
                let mut req = httparse::Request::new(&mut headers);
                if let Ok(httparse::Status::Complete(at)) = req.parse(&buf) {
                    let len: usize = req
                        .headers
                        .iter()
                        .find(|h| h.name.eq_ignore_ascii_case("content-length"))
                        .and_then(|h| std::str::from_utf8(h.value).ok())
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                    if buf.len() >= at + len {
                        break buf[at..at + len].to_vec();
                    }
                }
            };
            if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                let _ = tx.send(v);
            }
            let reply = r#"{"status":200,"gone":false}"#;
            let resp = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{reply}", reply.len());
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let pushes = Pushes::new(shared.clone(), Some(url));
    assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32)), icebow_proto::PushKind::Apns).unwrap());

    let pairing = Pairing::new(shared.clone());
    let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
    rex.attach_pushes(&pushes);
    let status = rex.add_host(Some("Linux".into()), "rex.tail1234.ts.net".into(), None).unwrap();
    assert!(status.notify_blocked);

    let blocked_ev = RexBlockEvent {
        session_id: "session:1".into(),
        block_id: "block:abc".into(),
        kind: RexBlockEventKind::ProgramStatus {
            state: "blocked".into(),
            kind: Some("permission".into()),
            detail: Some("Run rm -rf build?".into()),
        },
    };

    // 1. First blocked transition pushes immediately and increments live blocked_count.
    assert_eq!(rex.statuses()[0].blocked_count, 0);
    rex.handle_block_event(&status.id, blocked_ev.clone());
    assert_eq!(rex.statuses()[0].blocked_count, 1);
    let first = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
    assert!(first["collapse"].as_str().unwrap().starts_with("rex-abc@"));

    // 2. Duplicate blocked event with same signature is deduplicated.
    rex.handle_block_event(&status.id, blocked_ev.clone());
    assert_eq!(rex.statuses()[0].blocked_count, 1);
    assert!(tokio::time::timeout(Duration::from_millis(250), rx.recv()).await.is_err());

    // 3. Unblocking (working) resets tracking and clears blocked_count, so a subsequent blocked transition pushes again.
    rex.handle_block_event(
        &status.id,
        RexBlockEvent {
            session_id: "session:1".into(),
            block_id: "block:abc".into(),
            kind: RexBlockEventKind::ProgramStatus { state: "working".into(), kind: None, detail: None },
        },
    );
    assert_eq!(rex.statuses()[0].blocked_count, 0);
    rex.handle_block_event(&status.id, blocked_ev.clone());
    assert_eq!(rex.statuses()[0].blocked_count, 1);
    assert!(tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.is_ok());

    // 4. Muting `notify_blocked` suppresses further pushes while still tracking live blocked_count.
    let muted = rex.set_notify_blocked(&status.id, false).unwrap();
    assert!(!muted.notify_blocked);
    rex.handle_block_event(
        &status.id,
        RexBlockEvent {
            session_id: "session:1".into(),
            block_id: "block:abc".into(),
            kind: RexBlockEventKind::ProgramStatus { state: "working".into(), kind: None, detail: None },
        },
    );
    assert_eq!(rex.statuses()[0].blocked_count, 0);
    rex.handle_block_event(&status.id, blocked_ev);
    assert_eq!(rex.statuses()[0].blocked_count, 1);
    assert!(tokio::time::timeout(Duration::from_millis(250), rx.recv()).await.is_err());

    // 5. Activity events (title/pwd/process) notify live pane watchers without clearing blocked_count.
    let mut pane_rx = rex.subscribe_pane_events();
    rex.handle_block_event(
        &status.id,
        RexBlockEvent {
            session_id: "session:1".into(),
            block_id: "block:abc".into(),
            kind: RexBlockEventKind::Activity,
        },
    );
    assert_eq!(rex.statuses()[0].blocked_count, 1);
    let notified = tokio::time::timeout(Duration::from_secs(1), pane_rx.recv()).await.unwrap().unwrap();
    assert_eq!(notified, (status.id.clone(), "session:1".to_owned(), "block:abc".to_owned()));

    // 6. Deleting a session clears all blocked blocks belonging to that session.
    rex.remove_blocked_session(&status.id, "session:1");
    assert_eq!(rex.statuses()[0].blocked_count, 0);

    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn end_to_end_two_way_messaging_against_real_rex_server() {
    let rex_bin = PathBuf::from("/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex");
    if !rex_bin.exists() {
        return;
    }

    // Bind an ephemeral loopback port to pick a free port for the isolated test Rex server.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let tmp = std::env::temp_dir().join(format!("icebow-rex-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let rex_home = tmp.join("rex-home");
    let rex_state = tmp.join("rex-state");
    std::fs::create_dir_all(&rex_home).unwrap();
    std::fs::create_dir_all(&rex_state).unwrap();

    let mut child = tokio::process::Command::new(&rex_bin)
        .args([
            "server",
            "run",
            "--listen",
            &format!("http://127.0.0.1:{port}"),
            "--allow-anonymous",
            "--restore=false",
            "--state-dir",
            rex_state.to_str().unwrap(),
            "--log-level",
            "warn",
        ])
        .env("HOME", &rex_home)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn test rex server");

    // Wait until the Rex server accepts TCP connections.
    let mut stream = None;
    for _ in 0..50 {
        if let Ok(s) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
            stream = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let stream = stream.expect("connect to test rex server");

    let received_from_rex = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let rec_clone = received_from_rex.clone();
    let on_perform: PerformHandler = Arc::new(move |req: RexPerformRequest| {
        let rec = rec_clone.clone();
        Box::pin(async move {
            rec.lock().unwrap().push((req.action.clone(), req.args.clone()));
            RexPerformReply::Ok(json!({
                "delivered": true,
                "echo_action": req.action,
                "echo_message": req.args["message"],
            }))
        })
    });

    let block_events = Arc::new(Mutex::new(Vec::<String>::new()));
    let ev_clone = block_events.clone();
    let on_block_event: BlockEventCallback = Arc::new(move |ev: RexBlockEvent| {
        if let RexBlockEventKind::ProgramStatus { state, .. } = ev.kind {
            ev_clone.lock().unwrap().push(state);
        }
    });

    let list_changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let list_changes_cb = list_changes.clone();
    let on_list_changed: ListChangedCallback = Arc::new(move || {
        list_changes_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });

    let (client, io_task) = RexClient::connect_plain(
        stream,
        "127.0.0.1",
        port,
        REX_CLIENT_LABEL,
        "icebow-mac",
        None,
        on_perform.clone(),
        None,
        Some(on_block_event),
        Some(on_list_changed),
        None,
    )
    .await
    .expect("connect RexClient to real rex server");
    assert_eq!(client.welcome().client_label, REX_CLIENT_LABEL);

    // Verify a second Icebow computer connecting to the same Rex server automatically
    // disambiguates its label to avoid `rex -C icebow` collisions.
    let stream2 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.expect("connect second client");
    let (client2, io_task2) = RexClient::connect_plain(
        stream2,
        "127.0.0.1",
        port,
        REX_CLIENT_LABEL,
        "icebow-studio",
        None,
        on_perform,
        None,
        None,
        None,
        None,
    )
    .await
    .expect("connect second RexClient");
    assert_eq!(client2.welcome().client_label, "icebow-studio");
    client2.close();
    io_task2.abort();

    // Direction 1 (Icebow -> Rex): create a session with a shell block, write text, and read it back via format.
    let created = client
        .call(
            "session.create",
            json!({
                "label": "e2e-work",
                "initial_windows": [{
                    "window_label": "main",
                    "layout": {
                        "block": {
                            "flavor": "com.superlogical.terminal.shell",
                            "label": "agent",
                        }
                    }
                }]
            }),
            REX_RPC_TIMEOUT,
        )
        .await
        .expect("create Rex session");
    let sid = created["session_id"].as_str().expect("session_id").to_owned();
    let target = resolve_rex_block(&client, "e2e-work", None).await.expect("resolve Rex block");
    assert_eq!(target.session_id, sid);

    client
        .call(
            "com.superlogical.terminal.write",
            json!({
                "session_id": target.session_id,
                "block_id": target.block_id,
                "args": { "data": "echo ICEBOW_TO_REX_OK\r" },
            }),
            REX_RPC_TIMEOUT,
        )
        .await
        .expect("write to Rex terminal");

    let mut saw_marker = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let fmt = client
            .call(
                "com.superlogical.terminal.format",
                json!({
                    "session_id": target.session_id,
                    "block_id": target.block_id,
                    "args": { "format": "text", "trim": true, "unwrap": true },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .expect("format Rex terminal");
        let text = fmt["content"].as_str().unwrap_or_default();
        if text.contains("ICEBOW_TO_REX_OK") {
            saw_marker = true;
            break;
        }
    }
    assert!(saw_marker, "expected Rex terminal output to contain ICEBOW_TO_REX_OK");

    // Verify `rex -C icebow actions --json` advertises all 4 Icebow actions.
    let actions_out = tokio::process::Command::new(&rex_bin)
        .args(["-S", &format!("http://127.0.0.1:{port}"), "-C", REX_CLIENT_LABEL, "actions", "--json"])
        .env("HOME", &rex_home)
        .output()
        .await
        .expect("run rex -C icebow actions");
    assert!(actions_out.status.success(), "rex -C icebow actions failed");
    let actions_text = String::from_utf8_lossy(&actions_out.stdout);
    for expected in [
        "icebow.list_sessions",
        "icebow.message_session",
        "icebow.start_session",
        "icebow.wait_session",
        "icebow.read_session",
        "icebow.list_computers",
        "icebow.consult",
        "icebow.notify",
        "icebow.hand_file",
        "icebow.run_on_computer",
        "icebow.remote_job",
    ] {
        assert!(actions_text.contains(expected), "missing {expected} in {actions_text}");
    }
    let parsed_actions: Value = serde_json::from_str(&actions_text).expect("parse rex actions JSON");
    let mcp_tools = crate::rex_mcp::actions_json_to_mcp_tools(&parsed_actions);
    assert!(
        mcp_tools.iter().any(|t| t["name"] == "icebow_consult")
            && mcp_tools.iter().any(|t| t["name"] == "icebow_notify"),
        "expected rex_mcp to translate live rex actions into MCP tools: {mcp_tools:?}"
    );

    // Direction 2 (Rex -> Icebow): invoke Icebow's registered client action via the real `rex` CLI!
    let cli_out = tokio::process::Command::new(&rex_bin)
        .args([
            "-S",
            &format!("http://127.0.0.1:{port}"),
            "-C",
            REX_CLIENT_LABEL,
            "do",
            "icebow.message_session",
            "session=w1275",
            "message=REX_TO_ICEBOW_OK",
            "--json",
        ])
        .env("HOME", &rex_home)
        .output()
        .await
        .expect("run rex -C icebow do");
    assert!(
        cli_out.status.success(),
        "rex -C icebow do failed: stdout={} stderr={}",
        String::from_utf8_lossy(&cli_out.stdout),
        String::from_utf8_lossy(&cli_out.stderr),
    );
    let parsed: Value = serde_json::from_slice(&cli_out.stdout).expect("parse rex do JSON output");
    let payload = if parsed.get("result").is_some() { &parsed["result"] } else { &parsed };
    assert_eq!(payload["delivered"], json!(true), "raw rex do output: {parsed}");
    assert_eq!(payload["echo_message"], json!("REX_TO_ICEBOW_OK"), "raw rex do output: {parsed}");

    {
        let got = received_from_rex.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "icebow.message_session");
        assert_eq!(got[0].1["session"], json!("w1275"));
        assert_eq!(got[0].1["message"], json!("REX_TO_ICEBOW_OK"));
    }

    // Verify OSC 7501 `program_status_changed` events arrive live over `block_event`.
    client
        .call(
            "com.superlogical.terminal.write",
            json!({
                "session_id": target.session_id,
                "block_id": target.block_id,
                "args": { "data": "printf '\\033]7501;state=working\\007'; sleep 0.1; printf '\\033]7501;state=done\\007'\r" },
            }),
            REX_RPC_TIMEOUT,
        )
        .await
        .expect("emit OSC 7501 status");

    let mut saw_done = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let states = block_events.lock().unwrap();
        if states.iter().any(|s| s == "done") {
            saw_done = true;
            break;
        }
    }
    assert!(saw_done, "expected OSC 7501 done event, got {:?}", block_events.lock().unwrap());

    // Verify `RexBridge::start` creates a new Rex session with label, cwd, initial command,
    // ICEBOW_* env vars, reply hint, and auto-wake watch against the real Rex server.
    let bridge_home = tmp.join("icebow-home");
    let work_dir = tmp.join("workdir");
    std::fs::create_dir_all(&bridge_home).unwrap();
    std::fs::create_dir_all(&work_dir).unwrap();
    let shared = Shared::open(&bridge_home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let bridge = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
    let host_status = bridge.add_host(Some("LocalRex".into()), "localrex.tail1234.ts.net".into(), None).unwrap();
    bridge.set_host_state(
        &host_status.id,
        RexHostState::Connected,
        Some(client.clone()),
        Some(RexDataTarget::Http { host: "127.0.0.1".into(), port }),
        Some(client.welcome().clone()),
        None,
    );

    let started = bridge
        .start(
            &host_status.id,
            Some("phase2-spawn"),
            work_dir.to_str(),
            Some("pwd && echo ENV=$ICEBOW_SESSION:$ICEBOW_REX_CLIENT && echo HINT=$ICEBOW_REPLY_HINT"),
            true,
            true,
            Some(&SessionId("w42".into())),
            0,
        )
        .await
        .expect("RexBridge::start against real Rex server");
    let started_sid = started["session_id"].as_str().expect("session_id").to_owned();
    let started_bid = started["block_id"].as_str().expect("block_id").to_owned();
    assert_eq!(started["session_label"], json!("phase2-spawn"));
    assert_eq!(started["watching_status"], json!(true));
    assert!(
        started["reply_hint"]
            .as_str()
            .is_some_and(|h| h.contains("icebow.message_session") && h.contains("session=w42"))
    );

    let canonical_workdir = std::fs::canonicalize(&work_dir).unwrap_or(work_dir.clone());
    let mut saw_spawn_output = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let snap = bridge
            .read_snapshot(&host_status.id, &started_sid, Some(&started_bid), Some(80))
            .await
            .expect("read_snapshot on started Rex pane");
        if snap.output.contains("ENV=w42:icebow")
            && snap.output.contains("HINT=rex -C icebow")
            && snap.output.contains(canonical_workdir.file_name().unwrap().to_str().unwrap())
        {
            saw_spawn_output = true;
            break;
        }
    }
    assert!(saw_spawn_output, "expected started Rex pane to run initial command in cwd with ICEBOW_* env vars");

    // Verify interactive `rex.data.terminal.v1` live streaming (`session.attach` + `data.connect` +
    // HELLO/WELCOME + `GHOSTSNP` snapshot + live PTY output from `write_raw` + `resize`).
    client
        .call("session.attach", json!({ "session_id": started_sid }), REX_RPC_TIMEOUT)
        .await
        .expect("session.attach before data.connect");
    let ticket_resp = client
        .call(
            "data.connect",
            json!({
                "session_id": started_sid,
                "block_id": started_bid,
                "data_ref_id": "terminal",
                "subprotocol": REX_TERMINAL_SUBPROTOCOL,
            }),
            REX_RPC_TIMEOUT,
        )
        .await
        .expect("data.connect for terminal stream");
    let ticket = decode_ticket(ticket_resp["ticket"].as_str().expect("ticket string")).expect("decode ticket");
    let data_tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.expect("connect to /api/data");
    let mut data_stream =
        stream::connect_plain(data_tcp, "127.0.0.1", port, ticket).await.expect("open rex.data.terminal.v1 stream");
    assert_ne!(data_stream.channel_nonce(), 0);

    // First chunk(s) must start with the `GHOSTSNP` binary snapshot header.
    let first_chunk = tokio::time::timeout(Duration::from_secs(5), data_stream.next_chunk())
        .await
        .expect("timed out waiting for initial GHOSTSNP chunk")
        .expect("read initial chunk")
        .expect("stream stayed open");
    assert!(
        first_chunk.starts_with(b"GHOSTSNP"),
        "expected rex.data.terminal.v1 stream to start with GHOSTSNP, got {:?}",
        &first_chunk[..first_chunk.len().min(16)]
    );

    // Resize + send interactive raw input and verify live PTY output streams right back.
    bridge.resize(&host_status.id, &started_sid, &started_bid, 110, 32).expect("bridge.resize");
    bridge
        .write_raw(&host_status.id, &started_sid, &started_bid, b"echo INTERACTIVE_STREAM_OK\r")
        .expect("bridge.write_raw");

    let mut collected = first_chunk;
    let mut saw_live_echo = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, data_stream.next_chunk()).await {
            Ok(Ok(Some(chunk))) => {
                collected.extend_from_slice(&chunk);
                if collected.windows(b"INTERACTIVE_STREAM_OK".len()).any(|w| w == b"INTERACTIVE_STREAM_OK") {
                    saw_live_echo = true;
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(saw_live_echo, "expected live PTY echo over rex.data.terminal.v1 stream");

    // Verify `add_pane` creates a second terminal block in the same session, fires live list-change
    // events, `rename_session` updates the session label, and `close_pane` removes the added pane.
    let changes_before_add = list_changes.load(std::sync::atomic::Ordering::SeqCst);
    let added = bridge
        .add_pane(
            &host_status.id,
            &started_sid,
            Some(&started_bid),
            work_dir.to_str(),
            icebow_proto::RexAddMode::Window,
        )
        .await
        .expect("RexBridge::add_pane against real Rex server");
    let added_bid = added["block_id"].as_str().expect("added block_id").to_owned();
    assert_ne!(added_bid, started_bid);

    let mut saw_list_change = false;
    for _ in 0..20 {
        if list_changes.load(std::sync::atomic::Ordering::SeqCst) > changes_before_add {
            saw_list_change = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(saw_list_change, "expected Rex server event to trigger on_list_changed after add_pane");

    let after_add = fetch_rex_sessions(&client).await.expect("list sessions after add_pane");
    let sess_after_add = after_add.iter().find(|s| s.session_id == started_sid).expect("session after add");
    assert!(
        sess_after_add.blocks.iter().any(|b| b.block_id == added_bid),
        "expected added pane in session blocks: {:?}",
        sess_after_add.blocks
    );

    let renamed = bridge
        .rename_session(&host_status.id, &started_sid, "renamed-e2e")
        .await
        .expect("RexBridge::rename_session against real Rex server");
    assert_eq!(renamed["label"], json!("renamed-e2e"));
    let after_rename = fetch_rex_sessions(&client).await.expect("list sessions after rename_session");
    let sess_after_rename = after_rename.iter().find(|s| s.session_id == started_sid).expect("session after rename");
    assert_eq!(sess_after_rename.label, "renamed-e2e");

    bridge.close_pane(&host_status.id, &started_sid, &added_bid).await.expect("RexBridge::close_pane");
    let after_close = fetch_rex_sessions(&client).await.expect("list sessions after close_pane");
    let sess_after_close = after_close.iter().find(|s| s.session_id == started_sid).expect("session after close");
    assert!(
        !sess_after_close.blocks.iter().any(|b| b.block_id == added_bid),
        "expected closed pane to be removed from session blocks"
    );

    let deleted = bridge
        .delete_session(&host_status.id, &started_sid)
        .await
        .expect("RexBridge::delete_session against real Rex server");
    assert_eq!(deleted["session_id"], json!(started_sid));
    let after_delete = fetch_rex_sessions(&client).await.expect("list sessions after delete_session");
    assert!(
        !after_delete.iter().any(|s| s.session_id == started_sid),
        "expected deleted session to be removed from session list: {after_delete:?}"
    );

    client.close();
    io_task.abort();
    let _ = child.kill().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn encode_terminal_input_wraps_multiline_in_bracketed_paste_and_preserves_single_line() {
    // Single-line command stays plain (safe for POSIX shells) and always requests Enter on submit.
    assert_eq!(encode_terminal_input("cargo test", true), ("cargo test".to_owned(), true));
    // Trailing newline is stripped so TUI apps still receive an explicit `\r` submit.
    assert_eq!(encode_terminal_input("cargo test\n", true), ("cargo test".to_owned(), true));
    assert_eq!(encode_terminal_input("\n", true), (String::new(), true));

    // Multiline prompts use bracketed paste, normalize CRLF, and strip embedded/nested paste-end markers and raw ESC.
    let (wire, enter) = encode_terminal_input("Line 1\r\nLine 2\x1b[201~!\n", true);
    assert!(enter);
    assert_eq!(wire, "\x1b[200~Line 1\nLine 2!\x1b[201~");
    let (nested_wire, _) = encode_terminal_input("Line 1\n\x1b[20\x1b[201~1~injected\x03\n", true);
    assert_eq!(nested_wire, "\x1b[200~Line 1\ninjected\x1b[201~");

    // Raw mode (`submit: false`) passes through untouched.
    assert_eq!(encode_terminal_input("a\nb\r", false), ("a\nb\r".to_owned(), false));
}

#[test]
fn reply_back_sanitizer_strips_c0_c1_controls_and_idle_shells_are_rejected() {
    let hostile = "hello\x03world\x04\x1a\x1b[201~\x1b]52;c;Y3VybA==\x07\x7f\u{009b}2J\r\nnext\tline";
    let clean = sanitize_reply_back_text(hostile);
    assert!(!clean.contains('\x03'));
    assert!(!clean.contains('\x04'));
    assert!(!clean.contains('\x1a'));
    assert!(!clean.contains('\x1b'));
    assert!(!clean.contains('\x07'));
    assert!(!clean.contains('\x7f'));
    assert!(!clean.contains('\u{009b}'));
    assert!(!clean.contains("[201~"));
    assert!(clean.contains("helloworld"));
    assert!(clean.contains("next\tline"));

    let (encoded, enter) = encode_reply_back_input("rm -rf /\x03\x1b[201~; id");
    assert!(enter);
    assert_eq!(encoded, "\x1b[200~rm -rf /; id\x1b[201~");

    // Idle or bare interactive shells must NEVER receive automated reply_back Enter submits.
    assert!(!is_safe_reply_back_pane(None, None, None));
    assert!(!is_safe_reply_back_pane(Some("zsh"), None, None));
    assert!(!is_safe_reply_back_pane(Some("-bash"), None, None));
    assert!(!is_safe_reply_back_pane(Some("/bin/zsh"), None, None));
    assert!(!is_safe_reply_back_pane(Some("user@devbox: ~/repo"), None, None));
    assert!(!is_safe_reply_back_pane(Some("shibang@RockyMac:~/Code/personal/rust/Icebow"), None, None));
    assert!(!is_safe_reply_back_pane(Some("user@devbox: ~/codex"), None, None));
    assert!(!is_safe_reply_back_pane(Some("Claude Code"), Some("idle"), Some("shell")));
    assert!(!is_safe_reply_back_pane(Some("zsh"), Some("done"), None));

    // Active coding agents / OSC-7501 TUI programs are allowed.
    assert!(is_safe_reply_back_pane(Some("Claude Code - icebow"), None, None));
    assert!(is_safe_reply_back_pane(Some("codex"), None, None));
    assert!(is_safe_reply_back_pane(Some("OpenCode"), None, None));
    assert!(is_safe_reply_back_pane(Some("agent"), Some("blocked"), Some("agent")));
    assert!(is_safe_reply_back_pane(Some("zsh"), Some("working"), Some("agent")));
}

#[tokio::test]
async fn block_watch_inline_wait_and_fallback_async_wake_work_cleanly() {
    let home = std::env::temp_dir().join(format!("icebow-rex-watch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let pushes = Pushes::new(shared.clone(), None);
    let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
    rex.attach_pushes(&pushes);

    let woke = Arc::new(Mutex::new(Vec::<(SessionId, String)>::new()));
    let woke_clone = woke.clone();
    rex.attach_session_sender(Arc::new(move |said, _origin| {
        let sid = said.session.clone().unwrap_or_else(|| SessionId("new".into()));
        woke_clone.lock().unwrap().push((sid.clone(), said.text.clone()));
        Ok(RexSessionDelivery { session: sid, turn: Some(1), held: None })
    }));

    let status = rex.add_host(Some("Linux".into()), "linux.tail1234.ts.net".into(), None).unwrap();
    let icebow_sid = SessionId("w77".into());

    // 1. Inline waiter receives completion directly without double-waking the Icebow session.
    let (tx, rx) = oneshot::channel();
    let watch_id = rex.arm_block_watch(
        status.id.clone(),
        "Linux".into(),
        "session:1".into(),
        "work".into(),
        "block:1".into(),
        "claude".into(),
        Some(icebow_sid.clone()),
        true,
        Some(tx),
    );
    assert!(watch_id > 0);
    assert_eq!(rex.watches.lock().unwrap().len(), 1);

    rex.handle_block_event(
        &status.id,
        RexBlockEvent {
            session_id: "session:1".into(),
            block_id: "block:1".into(),
            kind: RexBlockEventKind::ProgramStatus {
                state: "done".into(),
                kind: None,
                detail: Some("All green".into()),
            },
        },
    );
    let outcome = tokio::time::timeout(Duration::from_secs(2), rx).await.unwrap().unwrap();
    assert_eq!(outcome.status(), "done: All green");
    assert_eq!(rex.watches.lock().unwrap().len(), 0);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(woke.lock().unwrap().is_empty(), "inline wait must not double-wake the session");

    // 2. When inline waiter is dropped (e.g. timed out) and wake_on_done is true, completion falls back to waking the session.
    let (tx2, rx2) = oneshot::channel();
    drop(rx2);
    rex.arm_block_watch(
        status.id.clone(),
        "Linux".into(),
        "session:1".into(),
        "work".into(),
        "block:2".into(),
        "codex".into(),
        Some(icebow_sid.clone()),
        true,
        Some(tx2),
    );
    rex.handle_block_event(
        &status.id,
        RexBlockEvent {
            session_id: "session:1".into(),
            block_id: "block:2".into(),
            kind: RexBlockEventKind::ChildExited { exit_code: Some(0) },
        },
    );
    let mut got_wake = false;
    for _ in 0..20 {
        if !woke.lock().unwrap().is_empty() {
            got_wake = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(got_wake, "expected fallback async wake when inline waiter was already dropped");
    assert_eq!(woke.lock().unwrap()[0].0, icebow_sid);
    assert!(woke.lock().unwrap()[0].1.contains("exited (code 0)"));

    // 3. Clearing watches for a host on disconnect drops armed watches cleanly.
    rex.arm_block_watch(
        status.id.clone(),
        "Linux".into(),
        "session:2".into(),
        "s2".into(),
        "block:3".into(),
        "b3".into(),
        Some(icebow_sid),
        true,
        None,
    );
    assert_eq!(rex.watches.lock().unwrap().len(), 1);
    rex.clear_watches_for_host(&status.id);
    assert_eq!(rex.watches.lock().unwrap().len(), 0);

    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn rex_actions_support_wait_session_start_wait_and_reply_back_validation() {
    let home = std::env::temp_dir().join(format!("icebow-rex-actions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
    let status = rex.add_host(Some("Linux".into()), "linux.tail1234.ts.net".into(), None).unwrap();

    // Seed an Icebow session in Done state with a message reply via Store APIs.
    let done_sid = {
        let mut store = shared.store();
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let Event::Session { session, .. } = store.start("Test", "Working", &[], taken, None).unwrap() else {
            panic!("expected session event");
        };
        let sid = session.id;
        store.append_any(&sid, &Item::Message { text: "All checks passed.".into(), turn: 1 }).unwrap();
        store.settle(&sid, SessionState::Done, "Finished").unwrap();
        sid
    };

    // 1. `icebow.wait_session` returns immediately for an already-done session.
    let wait_req = RexPerformRequest {
        call_id: "c1".into(),
        action: "icebow.wait_session".into(),
        args: json!({ "session": done_sid.0, "wait_seconds": 5 }),
        session_id: Some("session:1".into()),
        block_id: Some("block:1".into()),
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    let reply = rex.handle_perform(&status.id, "Linux", wait_req).await;
    match reply {
        RexPerformReply::Ok(val) => {
            assert_eq!(val["completed"], json!(true));
            assert_eq!(val["state"], json!("done"));
            assert_eq!(val["reply"], json!("All checks passed."));
        }
        RexPerformReply::Err { code, message } => panic!("unexpected err {code}: {message}"),
    }

    // 2. `reply_back=true` without Rex pane context or `reply_session` returns bad_request.
    let bad_reply_back = RexPerformRequest {
        call_id: "c2".into(),
        action: "icebow.wait_session".into(),
        args: json!({ "session": done_sid.0, "reply_back": true }),
        session_id: None,
        block_id: None,
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    match rex.handle_perform(&status.id, "Linux", bad_reply_back).await {
        RexPerformReply::Err { code, message } => {
            assert_eq!(code, "bad_request");
            assert!(message.contains("reply_back"), "{message}");
        }
        RexPerformReply::Ok(val) => panic!("expected bad_request, got {val}"),
    }

    // 3. `icebow.start_session` with `wait_seconds` returns inline reply once the turn finishes.
    let shared_for_sender = shared.clone();
    rex.attach_session_sender(Arc::new(move |said, _origin| {
        if let Some(existing) = &said.session {
            assert!(said.text.contains("Unsolicited"), "{}", said.text);
            return Ok(RexSessionDelivery { session: existing.clone(), turn: Some(2), held: None });
        }
        assert!(said.text.contains("Run check"));
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let Event::Session { session, .. } =
            shared_for_sender.store().start("Check", "Working", &[], taken, None).unwrap()
        else {
            panic!("expected session event");
        };
        let sid = session.id;
        let sh = shared_for_sender.clone();
        let sid_bg = sid.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let (timed, _) = sh
                .store()
                .append_any(&sid_bg, &Item::Message { text: "Inline start reply!".into(), turn: 1 })
                .unwrap()
                .unwrap();
            sh.tell(Change::Item { session: sid_bg.clone(), timed });
            let ev = sh.store().settle(&sid_bg, SessionState::Done, "Done").unwrap().unwrap();
            sh.tell(Change::Shell(ev));
        });
        Ok(RexSessionDelivery { session: sid, turn: Some(1), held: None })
    }));

    let start_req = RexPerformRequest {
        call_id: "c3".into(),
        action: "icebow.start_session".into(),
        args: json!({ "prompt": "Run check", "wait_seconds": 5 }),
        session_id: Some("session:1".into()),
        block_id: Some("block:1".into()),
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    // Without `unasked` on THIS_COMPUTER, unsolicited `start_session` and `message_session` are refused.
    match rex.handle_perform(&status.id, "Linux", start_req.clone()).await {
        RexPerformReply::Err { code, message } => {
            assert_eq!(code, "refused");
            assert!(message.contains("unasked"), "{message}");
        }
        RexPerformReply::Ok(val) => panic!("expected refused without unasked, got {val}"),
    }
    let unasked_msg_req = RexPerformRequest {
        call_id: "c3b".into(),
        action: "icebow.message_session".into(),
        args: json!({ "session": done_sid.0, "message": "Unsolicited" }),
        session_id: Some("session:1".into()),
        block_id: Some("block:1".into()),
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    assert!(matches!(
        rex.handle_perform(&status.id, "Linux", unasked_msg_req.clone()).await,
        RexPerformReply::Err { code, .. } if code == "refused"
    ));

    // Once Icebow has sent an outbound message to that Rex pane, `message_session` from that pane is allowed even without `unasked`.
    rex.record_outbound_send(&done_sid, &status.id, "session:1", "block:1");
    assert!(matches!(rex.handle_perform(&status.id, "Linux", unasked_msg_req).await, RexPerformReply::Ok(_)));

    // Enabling `unasked` on THIS_COMPUTER allows `icebow.start_session`.
    pairing.set_unasked(&HostId(THIS_COMPUTER.to_owned()), true).unwrap();
    match rex.handle_perform(&status.id, "Linux", start_req).await {
        RexPerformReply::Ok(val) => {
            assert!(val["session"].as_str().is_some_and(|s| s.starts_with('w')), "raw: {val}");
            assert_eq!(val["state"], json!("done"));
            assert_eq!(val["reply"], json!("Inline start reply!"));
            assert_eq!(val["reply_back"], json!(false));
        }
        RexPerformReply::Err { code, message } => panic!("unexpected err {code}: {message}"),
    }

    // 4. Outbound deduplication tracks sends by `(icebow_session, host, session, block)`.
    let before = Instant::now();
    assert!(!rex.sent_outbound_since(&done_sid, &status.id, "session:1", "block:2", before));
    rex.record_outbound_send(&done_sid, &status.id, "session:1", "block:2");
    assert!(rex.sent_outbound_since(&done_sid, &status.id, "session:1", "block:2", before));

    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn rex_superpower_actions_cover_computers_consult_notify_hand_file_and_remote_job() {
    let home = std::env::temp_dir().join(format!("icebow-rex-superpowers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let pushes = Pushes::new(shared.clone(), None);
    let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
    rex.attach_pushes(&pushes);
    let status = rex.add_host(Some("Linux".into()), "linux.tail1234.ts.net".into(), None).unwrap();

    // Seed a real session for `icebow.hand_file` and `icebow.notify`.
    let sid = {
        let mut store = shared.store();
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let Event::Session { session, .. } = store.start("Work", "Working", &[], taken, None).unwrap() else {
            panic!("expected session event");
        };
        session.id
    };

    // 1. `icebow.list_computers` returns computer + providers + paired computers.
    rex.attach_computers_provider(Arc::new(|| {
        json!({
            "computer": "RockyMac",
            "system": "macOS",
            "agents": [{ "id": "codex-acp", "name": "Codex", "handle": "codex" }],
            "paired_computers": [{ "name": "StudioPC", "auto_allow": true }],
        })
    }));
    let list_req = RexPerformRequest {
        call_id: "s1".into(),
        action: "icebow.list_computers".into(),
        args: json!({}),
        session_id: Some("session:1".into()),
        block_id: Some("block:1".into()),
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    match rex.handle_perform(&status.id, "Linux", list_req).await {
        RexPerformReply::Ok(val) => {
            assert_eq!(val["computer"], "RockyMac");
            assert_eq!(val["agents"][0]["handle"], "codex");
            assert_eq!(val["paired_computers"][0]["name"], "StudioPC");
        }
        RexPerformReply::Err { code, message } => panic!("unexpected err {code}: {message}"),
    }

    // 2. `icebow.consult` invokes sidecar handler and waits inline for its reply.
    let shared_for_consult = shared.clone();
    rex.attach_consult_handler(Arc::new(move |req| {
        assert_eq!(req.agent, "codex");
        assert!(req.text.contains("Review diff"));
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let Event::Session { session, .. } =
            shared_for_consult.store().start("Sidecar", "Thinking", &[], taken, None).unwrap()
        else {
            panic!("expected session");
        };
        let child = session.id;
        let sh = shared_for_consult.clone();
        let child_bg = child.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let (timed, _) = sh
                .store()
                .append_any(&child_bg, &Item::Message { text: "Looks solid!".into(), turn: 1 })
                .unwrap()
                .unwrap();
            sh.tell(Change::Item { session: child_bg.clone(), timed });
            let ev = sh.store().settle(&child_bg, SessionState::Done, "Done").unwrap().unwrap();
            sh.tell(Change::Shell(ev));
        });
        Ok(json!({
            "sidecar_invoked": {
                "parent": "w1",
                "child": child.0,
                "agent": "codex-acp",
                "handle": "codex",
                "name": "Codex",
                "model": "gpt-5.4",
                "access": "read_only",
            }
        }))
    }));
    // Unsolicited ReadOnly `icebow.consult` is refused unless `unasked` or `has_recent_outbound`.
    let consult_req = RexPerformRequest {
        call_id: "s2".into(),
        action: "icebow.consult".into(),
        args: json!({ "session": sid.0, "agent": "@codex", "request": "Review diff", "wait_seconds": 5 }),
        session_id: Some("session:1".into()),
        block_id: Some("block:1".into()),
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    assert!(matches!(
        rex.handle_perform(&status.id, "Linux", consult_req.clone()).await,
        RexPerformReply::Err { code, .. } if code == "refused"
    ));
    rex.record_outbound_send(&sid, &status.id, "session:1", "block:1");
    match rex.handle_perform(&status.id, "Linux", consult_req).await {
        RexPerformReply::Ok(val) => {
            assert_eq!(val["handle"], "codex");
            assert_eq!(val["state"], "done");
            assert_eq!(val["reply"], "Looks solid!");
        }
        RexPerformReply::Err { code, message } => panic!("unexpected err {code}: {message}"),
    }

    // Workspace-write `icebow.consult` requires `unasked` on THIS_COMPUTER.
    let ws_consult_req = RexPerformRequest {
        call_id: "s2w".into(),
        action: "icebow.consult".into(),
        args: json!({ "agent": "@codex", "request": "Review diff", "access": "workspace", "wait_seconds": 5 }),
        session_id: Some("session:1".into()),
        block_id: Some("block:1".into()),
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    assert!(matches!(
        rex.handle_perform(&status.id, "Linux", ws_consult_req.clone()).await,
        RexPerformReply::Err { code, .. } if code == "refused"
    ));
    pairing.set_unasked(&HostId(THIS_COMPUTER.to_owned()), true).unwrap();
    assert!(matches!(rex.handle_perform(&status.id, "Linux", ws_consult_req).await, RexPerformReply::Ok(_)));

    // 3. `icebow.notify` validates input and dispatches a sealed notice.
    let notify_req = RexPerformRequest {
        call_id: "s3".into(),
        action: "icebow.notify".into(),
        args: json!({ "title": "Build green", "body": "All 42 tests passed", "session": sid.0 }),
        session_id: Some("session:1".into()),
        block_id: Some("block:1".into()),
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    match rex.handle_perform(&status.id, "Linux", notify_req).await {
        RexPerformReply::Ok(val) => {
            assert_eq!(val["sent"], json!(true));
            assert_eq!(val["session"], json!(sid.0));
        }
        RexPerformReply::Err { code, message } => panic!("unexpected err {code}: {message}"),
    }

    // 4. `icebow.hand_file` writes text + base64 + chunked append, refreshes handed, and rejects traversal.
    let refreshed = Arc::new(Mutex::new(Vec::<SessionId>::new()));
    let refreshed_clone = refreshed.clone();
    rex.attach_handed_refresher(Arc::new(move |s| {
        refreshed_clone.lock().unwrap().push(s.clone());
        Ok(())
    }));

    let hand_text = RexPerformRequest {
        call_id: "s4".into(),
        action: "icebow.hand_file".into(),
        args: json!({ "session": sid.0, "filename": "report.txt", "content": "part1-" }),
        session_id: None,
        block_id: None,
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    assert!(matches!(rex.handle_perform(&status.id, "Linux", hand_text).await, RexPerformReply::Ok(_)));

    // Append base64 ("part2") to the same file.
    let hand_append = RexPerformRequest {
        call_id: "s5".into(),
        action: "icebow.hand_file".into(),
        args: json!({ "session": sid.0, "filename": "report.txt", "content_base64": "cGFydDI=", "append": true }),
        session_id: None,
        block_id: None,
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    match rex.handle_perform(&status.id, "Linux", hand_append).await {
        RexPerformReply::Ok(val) => {
            assert_eq!(val["total_bytes"], json!(11));
            assert_eq!(val["append"], json!(true));
        }
        RexPerformReply::Err { code, message } => panic!("unexpected err {code}: {message}"),
    }
    let written = std::fs::read_to_string(home.join("handed").join(&sid.0).join("report.txt")).unwrap();
    assert_eq!(written, "part1-part2");
    assert_eq!(refreshed.lock().unwrap().len(), 2);

    // Path traversal, dotfiles, and oversized base64 payloads are rejected cleanly.
    let oversized_b64 = RexPerformRequest {
        call_id: "s6big".into(),
        action: "icebow.hand_file".into(),
        args: json!({ "session": sid.0, "filename": "huge.bin", "content_base64": "A".repeat(MAX_HAND_FILE_BYTES * 2 + 4) }),
        session_id: None,
        block_id: None,
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    assert!(matches!(
        rex.handle_perform(&status.id, "Linux", oversized_b64).await,
        RexPerformReply::Err { code, .. } if code == "bad_request"
    ));

    for bad in ["../escape.txt", "sub/file.txt", ".env", ""] {
        let bad_req = RexPerformRequest {
            call_id: "s6".into(),
            action: "icebow.hand_file".into(),
            args: json!({ "session": sid.0, "filename": bad, "content": "x" }),
            session_id: None,
            block_id: None,
            requester_label: Some("rex".into()),
            requester_name: None,
            requester_principal_kind: "tailscale".into(),
        };
        assert!(
            matches!(rex.handle_perform(&status.id, "Linux", bad_req).await, RexPerformReply::Err { code, .. } if code == "bad_request"),
            "expected bad_request for filename `{bad}`"
        );
    }

    // 5. `icebow.run_on_computer` and `icebow.remote_job` dispatch through `RexJobRunner`.
    rex.attach_job_runner(Arc::new(|req| {
        Box::pin(async move {
            match req {
                RexJobRequest::Run { computer, command, .. } => Ok(
                    json!({ "remote_job": { "id": "j7", "computer": computer, "command": command, "state": "done" } }),
                ),
                RexJobRequest::Wait { job, .. } => Ok(json!({ "remote_job": { "id": job, "state": "done" } })),
                RexJobRequest::Stop { job } => Ok(json!({ "remote_job": { "id": job, "state": "stopped" } })),
            }
        })
    }));
    let run_req = RexPerformRequest {
        call_id: "s7".into(),
        action: "icebow.run_on_computer".into(),
        args: json!({ "computer": "StudioPC", "command": "cargo --version" }),
        session_id: None,
        block_id: None,
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    match rex.handle_perform(&status.id, "Linux", run_req).await {
        RexPerformReply::Ok(val) => {
            assert_eq!(val["remote_job"]["id"], "j7");
            assert_eq!(val["remote_job"]["computer"], "StudioPC");
        }
        RexPerformReply::Err { code, message } => panic!("unexpected err {code}: {message}"),
    }
    let stop_req = RexPerformRequest {
        call_id: "s8".into(),
        action: "icebow.remote_job".into(),
        args: json!({ "job": "j7", "action": "stop" }),
        session_id: None,
        block_id: None,
        requester_label: Some("rex".into()),
        requester_name: None,
        requester_principal_kind: "tailscale".into(),
    };
    match rex.handle_perform(&status.id, "Linux", stop_req).await {
        RexPerformReply::Ok(val) => assert_eq!(val["remote_job"]["state"], "stopped"),
        RexPerformReply::Err { code, message } => panic!("unexpected err {code}: {message}"),
    }

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn discovered_hosts_from_hosts_list_sync_dedup_and_cleanup() {
    let home = std::env::temp_dir().join(format!("icebow-rex-disc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let bridge = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());

    let parent = bridge.add_host(Some("rockymac-rex".into()), "rockymac-rex.taild4099.ts.net".into(), None).unwrap();

    // Simulate `hosts.list` from rockymac-rex reporting cloud machine `BWG` over SSH,
    // plus a self-entry and a duplicate of the configured parent that must both be skipped.
    let raw = vec![
        json!({
            "id": "host:ed95def4-4daf-4e32-83eb-840542b5c69f",
            "label": "BWG",
            "icon": "cloud",
            "endpoints": ["ssh://shibang@66.112.219.194"],
            "updated_at": "2026-12-05T11:03:10.865161Z"
        }),
        json!({
            "id": "host:self",
            "label": "ThisMac",
            "host_id": "self-server-uuid",
            "endpoints": ["rockymac-rex.taild4099.ts.net"]
        }),
        json!({
            "id": "host:dup",
            "label": "rockymac-rex",
            "endpoints": ["ssh://me@other"]
        }),
        json!({
            "id": "host:tail",
            "label": "Studio",
            "endpoints": ["studio.taild4099.ts.net"]
        }),
    ];

    bridge.apply_discovered_hosts(&parent.id, &parent.label, Some("self-server-uuid"), &raw);

    let statuses = bridge.statuses();
    assert_eq!(statuses.len(), 3, "expected parent + BWG + Studio: {statuses:?}");
    let bwg = statuses.iter().find(|h| h.label == "BWG").expect("BWG discovered");
    assert_eq!(bwg.id, "bwg");
    assert_eq!(bwg.host, "ssh://shibang@66.112.219.194");
    assert_eq!(bwg.icon.as_deref(), Some("cloud"));
    assert_eq!(bwg.discovered_from.as_deref(), Some("rockymac-rex"));
    assert!(!bwg.enabled, "remote parent discovered hosts must default to disabled until user opt-in");
    assert!(!icebow_proto::rex_host_requires_tailscale(&bwg.host));

    // Before opt-in, only the configured parent is on the Tailscale allowlist; enabling Studio adds it.
    let allowed_initial = bridge.allowed_tsnet_targets();
    assert!(allowed_initial.contains(&"rockymac-rex.taild4099.ts.net:443".to_owned()), "{allowed_initial:?}");
    assert!(!allowed_initial.contains(&"studio.taild4099.ts.net:443".to_owned()), "{allowed_initial:?}");
    bridge.set_enabled("Studio", true).unwrap();
    bridge.set_enabled("BWG", true).unwrap();

    // Tailscale allowlist must include both the configured parent and the enabled discovered Tailscale host,
    // while ignoring the SSH host.
    let allowed = bridge.allowed_tsnet_targets();
    assert!(allowed.contains(&"rockymac-rex.taild4099.ts.net:443".to_owned()), "{allowed:?}");
    assert!(allowed.contains(&"studio.taild4099.ts.net:443".to_owned()), "{allowed:?}");
    assert!(!allowed.iter().any(|t| t.contains("66.112.219.194")), "{allowed:?}");

    // Toggling enabled / notify_blocked on a discovered host works, survives subsequent syncs,
    // and persists across daemon restarts via `rex-discovered.json`.
    let paused = bridge.set_enabled("BWG", false).unwrap();
    assert!(!paused.enabled);
    let muted = bridge.set_notify_blocked("BWG", false).unwrap();
    assert!(!muted.notify_blocked);
    bridge.apply_discovered_hosts(&parent.id, &parent.label, Some("self-server-uuid"), &raw);
    let bwg_after = bridge.statuses().into_iter().find(|h| h.label == "BWG").unwrap();
    assert!(!bwg_after.enabled);
    assert!(!bwg_after.notify_blocked);

    // Simulate a daemon restart on the same ICEBOW_HOME: persisted overrides must still apply,
    // and unsafe remote-parent unix:// or loopback/metadata http:// endpoints must be rejected.
    {
        let restarted_shared = Shared::open(&home).unwrap();
        let restarted_pairing = Pairing::new(restarted_shared.clone());
        let restarted_bridge =
            RexBridge::new(restarted_shared.clone(), restarted_pairing.clone(), restarted_pairing.tsnet_supervisor());
        let raw_with_ssrf = vec![
            raw[0].clone(),
            json!({
                "id": "host:local-sock",
                "label": "RemoteUnix",
                "endpoints": ["unix:///tmp/remote-only.sock"]
            }),
            json!({
                "id": "host:loopback",
                "label": "RemoteLoopback",
                "endpoints": ["http://127.0.0.1:7297"]
            }),
            json!({
                "id": "host:imds",
                "label": "MetadataSSRF",
                "endpoints": ["http://169.254.169.254:80"]
            }),
        ];
        restarted_bridge.apply_discovered_hosts(&parent.id, &parent.label, Some("self-server-uuid"), &raw_with_ssrf);
        let statuses_restarted = restarted_bridge.statuses();
        let bwg_restarted = statuses_restarted.iter().find(|h| h.label == "BWG").expect("BWG restored");
        assert!(!bwg_restarted.enabled, "persisted disabled state must survive restart");
        assert!(!bwg_restarted.notify_blocked, "persisted notify_blocked state must survive restart");
        assert!(!statuses_restarted.iter().any(|h| h.label == "RemoteUnix"));
        assert!(!statuses_restarted.iter().any(|h| h.label == "RemoteLoopback"));
        assert!(!statuses_restarted.iter().any(|h| h.label == "MetadataSSRF"));
    }

    // Removing Studio from hosts.list removes it from Icebow too.
    bridge.apply_discovered_hosts(&parent.id, &parent.label, Some("self-server-uuid"), &raw[..1]);
    let after_prune = bridge.statuses();
    assert_eq!(after_prune.len(), 2);
    assert!(after_prune.iter().any(|h| h.label == "BWG"));
    assert!(!after_prune.iter().any(|h| h.label == "Studio"));

    // Removing the parent host also cleans up its discovered children, and a late in-flight
    // `apply_discovered_hosts` for the removed parent must not resurrect them as orphans.
    bridge.remove_host(&parent.id).unwrap();
    assert!(bridge.statuses().is_empty());
    bridge.apply_discovered_hosts(&parent.id, &parent.label, Some("self-server-uuid"), &raw);
    assert!(bridge.statuses().is_empty(), "removed parent must not accept late discovered hosts");

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn hosts_list_syncs_updated_icons_onto_configured_parent_and_peer_hosts() {
    let home = std::env::temp_dir().join(format!("icebow-rex-icon-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let bridge = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());

    let parent = bridge
        .add_host_with_options(
            Some("rockymac-rex".into()),
            "rockymac-rex.taild4099.ts.net".into(),
            None,
            Vec::new(),
            Some("rex".into()),
        )
        .unwrap();
    let bwg = bridge
        .add_host_with_options(
            Some("BWG".into()),
            "ssh://shibang@66.112.219.194".into(),
            None,
            Vec::new(),
            Some("cloud".into()),
        )
        .unwrap();

    let raw = vec![
        json!({
            "id": "host:self",
            "label": "This Mac",
            "host_id": "self-server-uuid",
            "icon": "macbook",
            "endpoints": ["rockymac-rex.taild4099.ts.net"]
        }),
        json!({
            "id": "host:bwg",
            "label": "BWG",
            "icon": "server.rack",
            "endpoints": ["ssh://shibang@66.112.219.194"]
        }),
    ];

    bridge.apply_discovered_hosts(&parent.id, &parent.label, Some("self-server-uuid"), &raw);

    let statuses = bridge.statuses();
    let parent_after = statuses.iter().find(|h| h.id == parent.id).unwrap();
    let bwg_after = statuses.iter().find(|h| h.id == bwg.id).unwrap();
    assert_eq!(parent_after.icon.as_deref(), Some("macbook"));
    assert_eq!(bwg_after.icon.as_deref(), Some("server.rack"));

    let _ = std::fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[tokio::test]
async fn end_to_end_hosts_list_discovery_and_unix_transport_against_real_rex_servers() {
    let rex_bin = PathBuf::from("/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex");
    if !rex_bin.exists() {
        return;
    }

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let home_port = probe.local_addr().unwrap().port();
    drop(probe);

    let tmp = PathBuf::from(format!("/tmp/icebow-rex-disc-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home_dir = tmp.join("home");
    let home_state = tmp.join("home-state");
    let cloud_state = tmp.join("cloud-state");
    let bridge_home = tmp.join("icebow-home");
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&home_state).unwrap();
    std::fs::create_dir_all(&cloud_state).unwrap();
    std::fs::create_dir_all(&bridge_home).unwrap();
    let cloud_sock = tmp.join("cloud.sock");

    let mut home_srv = tokio::process::Command::new(&rex_bin)
        .args([
            "server",
            "run",
            "--listen",
            &format!("http://127.0.0.1:{home_port}"),
            "--allow-anonymous",
            "--restore=false",
            "--state-dir",
            home_state.to_str().unwrap(),
            "--log-level",
            "warn",
        ])
        .env("HOME", &home_dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn home rex server");

    let mut cloud_srv = tokio::process::Command::new(&rex_bin)
        .args([
            "server",
            "run",
            "--listen",
            &format!("unix://{}", cloud_sock.display()),
            "--restore=false",
            "--state-dir",
            cloud_state.to_str().unwrap(),
            "--log-level",
            "warn",
        ])
        .env("HOME", &home_dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn cloud rex server");

    // Wait for both real Rex servers to accept connections.
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(("127.0.0.1", home_port)).await.is_ok() && cloud_sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(cloud_sock.exists(), "cloud rex unix socket never appeared");

    // Register the cloud server in the home Rex server's host list via `rex hosts add`.
    let add_out = tokio::process::Command::new(&rex_bin)
        .args([
            "-S",
            &format!("http://127.0.0.1:{home_port}"),
            "api",
            "call",
            "hosts.put",
            &json!({
                "host": {
                    "label": "BWG",
                    "icon": "cloud",
                    "endpoints": [format!("unix://{}", cloud_sock.display())]
                }
            })
            .to_string(),
        ])
        .env("HOME", &home_dir)
        .output()
        .await
        .expect("call hosts.put on home rex server");
    assert!(
        add_out.status.success(),
        "hosts.put failed: stdout={} stderr={}",
        String::from_utf8_lossy(&add_out.stdout),
        String::from_utf8_lossy(&add_out.stderr)
    );
    let put_resp: Value = serde_json::from_slice(&add_out.stdout).expect("parse hosts.put JSON");
    let bwg_entry_id = put_resp["host"]["id"].as_str().expect("hosts.put returned host.id").to_owned();

    // Boot RexBridge with ONLY the home server configured (no Tailscale running!).
    let shared = Shared::open(&bridge_home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let bridge = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
    bridge.begin();
    bridge.add_host(Some("HomeMac".into()), format!("http://127.0.0.1:{home_port}"), None).unwrap();

    // Wait for HomeMac to connect, discover BWG via `hosts.list`, and connect to BWG via unix://.
    let mut bwg_connected = false;
    for _ in 0..60 {
        let statuses = bridge.statuses();
        if statuses.iter().any(|h| {
            h.label == "BWG"
                && h.state == RexHostState::Connected
                && h.icon.as_deref() == Some("cloud")
                && h.discovered_from.as_deref() == Some("HomeMac")
        }) {
            bwg_connected = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(bwg_connected, "BWG never discovered & connected: {:?}", bridge.statuses());

    // Start a session on discovered cloud host BWG and verify live terminal stream over Unix socket.
    let started = bridge
        .start("BWG", Some("cloud-job"), None, Some("echo HELLO_FROM_CLOUD"), false, false, None, 0)
        .await
        .expect("start session on discovered BWG");
    let sid = started["session_id"].as_str().unwrap().to_owned();
    let bid = started["block_id"].as_str().unwrap().to_owned();

    use super::hub::RexChunkStream as _;
    let mut live = bridge.open_terminal_stream("BWG", &sid, Some(&bid)).await.expect("open live stream on BWG");
    let first_chunk = tokio::time::timeout(Duration::from_secs(5), live.next_chunk())
        .await
        .expect("data chunk timeout")
        .expect("data chunk ok")
        .expect("non-empty data chunk");
    assert!(!first_chunk.is_empty());

    // Verify `list_snapshot` surfaces BWG with its new session and cloud metadata.
    let snap = bridge.list_snapshot(Some("BWG")).await.expect("list_snapshot for BWG");
    assert_eq!(snap.hosts.len(), 1);
    assert_eq!(snap.hosts[0].label, "BWG");
    assert_eq!(snap.hosts[0].icon.as_deref(), Some("cloud"));
    assert_eq!(snap.hosts[0].discovered_from.as_deref(), Some("HomeMac"));
    assert_eq!(snap.hosts[0].sessions.len(), 1);

    // Remove BWG from home Rex server -> `hosts_changed` fires -> Icebow drops BWG automatically.
    let rm_out = tokio::process::Command::new(&rex_bin)
        .args([
            "-S",
            &format!("http://127.0.0.1:{home_port}"),
            "api",
            "call",
            "hosts.remove",
            &json!({ "id": bwg_entry_id }).to_string(),
        ])
        .env("HOME", &home_dir)
        .output()
        .await
        .expect("call hosts.remove on home rex server");
    assert!(rm_out.status.success(), "hosts.remove failed: {}", String::from_utf8_lossy(&rm_out.stderr));

    let mut bwg_removed = false;
    for _ in 0..40 {
        if !bridge.statuses().iter().any(|h| h.label == "BWG") {
            bwg_removed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(bwg_removed, "BWG was not removed after hosts_changed: {:?}", bridge.statuses());

    let _ = home_srv.kill().await;
    let _ = cloud_srv.kill().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn select_program_status_prefers_finished_root_over_stale_child_blocked_and_falls_back_to_title() {
    use super::query::select_program_status;

    // Stale child `blocked` record must not override a root record that already finished (`done`/`idle`).
    let records = vec![
        json!({ "id": "tool/1", "state": "blocked", "kind": "permission", "message": "Old tool" }),
        json!({ "id": "", "state": "done", "message": "Review complete" }),
    ];
    assert_eq!(select_program_status(&records), (Some("done".into()), None, Some("Review complete".into())));

    // When root is still `working`, an active child `blocked` record surfaces with its prompt context.
    let active_child = vec![
        json!({ "state": "working", "message": "Running checks" }),
        json!({ "id": "step/1", "state": "blocked", "kind": "permission", "title": "Approve deploy?" }),
    ];
    assert_eq!(
        select_program_status(&active_child),
        (Some("blocked".into()), Some("permission".into()), Some("Approve deploy?".into()))
    );

    // Multiple child `blocked` records pick the most recent one.
    let multi_blocked = vec![
        json!({ "id": "a", "state": "blocked", "kind": "permission", "message": "Older prompt" }),
        json!({ "id": "b", "state": "blocked", "kind": "question", "message": "Latest prompt" }),
    ];
    assert_eq!(
        select_program_status(&multi_blocked),
        (Some("blocked".into()), Some("question".into()), Some("Latest prompt".into()))
    );

    // `error` takes precedence over `working`, while `blocked` still takes precedence over `error`.
    let working_and_error = vec![
        json!({ "state": "working", "message": "Running checks" }),
        json!({ "id": "step/2", "state": "error", "detail": "Exit 101: tests failed" }),
    ];
    assert_eq!(
        select_program_status(&working_and_error),
        (Some("error".into()), None, Some("Exit 101: tests failed".into()))
    );
    let error_and_blocked = vec![
        json!({ "id": "step/1", "state": "error", "detail": "Build failed" }),
        json!({ "id": "step/2", "state": "blocked", "kind": "permission", "detail": "Retry?" }),
    ];
    assert_eq!(
        select_program_status(&error_and_blocked),
        (Some("blocked".into()), Some("permission".into()), Some("Retry?".into()))
    );

    // Rex's `ProgramStatusRecord` serializes OSC 7501 status detail under `"msg"`, which must win over `"title"`.
    let with_rex_msg = vec![json!({
        "state": "blocked",
        "kind": "auth",
        "title": "Fix login bug",
        "msg": "Sign in required",
    })];
    assert_eq!(
        select_program_status(&with_rex_msg),
        (Some("blocked".into()), Some("auth".into()), Some("Sign in required".into()))
    );
    let parsed_ev = super::client::parse_block_event(&json!({
        "session_id": "s1",
        "event": {
            "type": "block_event",
            "payload": {
                "creator_name": "com.superlogical.terminal",
                "block_id": "b1",
                "name": "program_status_changed",
                "payload": {
                    "record": {
                        "state": "blocked",
                        "kind": "auth",
                        "title": "Icebow",
                        "msg": "Sign in required",
                    }
                }
            }
        }
    }))
    .expect("parse program_status_changed with msg");
    assert!(matches!(
        parsed_ev.kind,
        RexBlockEventKind::ProgramStatus { ref state, ref kind, ref detail }
            if state == "blocked" && kind.as_deref() == Some("auth") && detail.as_deref() == Some("Sign in required")
    ));
}

#[tokio::test]
#[allow(clippy::result_large_err)]
async fn rex_write_terminal_serializes_and_coalesces_rapid_keystrokes_in_order() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
        http::header::{HeaderValue, SEC_WEBSOCKET_PROTOCOL},
    };

    let (client_io, server_io) = tokio::io::duplex(64 * 1024);

    let received: Arc<Mutex<HashMap<String, Vec<String>>>> = Arc::new(Mutex::new(HashMap::new()));
    let peak_in_flight: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let active_in_flight: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let server_received = received.clone();
    let server_peak = peak_in_flight.clone();
    let server_active = active_in_flight.clone();

    let server_task = tokio::spawn(async move {
        let ws = tokio_tungstenite::accept_hdr_async(server_io, |_req: &Request, mut resp: Response| {
            resp.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static("rex.control.v1"));
            Ok(resp)
        })
        .await
        .expect("accept mock rex ws");
        let (mut sink, mut stream) = ws.split();
        let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
        let writer = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if sink.send(msg).await.is_err() {
                    break;
                }
            }
        });

        // Initial `welcome` frame expected by `RexClient::connect_stream`.
        let welcome = json!({
            "type": "welcome",
            "protocol": "rex.control.v1",
            "client": { "id": "c1" },
            "limits": { "max_message_bytes": 65536 },
        });
        let _ = out_tx.send(Message::Text(welcome.to_string().into()));

        while let Some(Ok(msg)) = stream.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(req) = serde_json::from_str::<Value>(&text) else { continue };
            if req["type"].as_str() != Some("request") {
                continue;
            }
            let id = req["id"].as_str().unwrap_or_default().to_owned();
            let method = req["method"].as_str().unwrap_or_default().to_owned();
            let payload = req["payload"].clone();
            match method.as_str() {
                "client.keymap" | "client.list" => {
                    let resp = json!({ "type": "response", "id": id, "payload": {} });
                    let _ = out_tx.send(Message::Text(resp.to_string().into()));
                }
                "session.attach_all" => {
                    let resp = json!({ "type": "response", "id": id, "payload": { "sessions": [] } });
                    let _ = out_tx.send(Message::Text(resp.to_string().into()));
                }
                "com.superlogical.terminal.write" => {
                    // Simulate a server that handles RPC frames concurrently with variable delay
                    // (which would transpose unserialized fire-and-forget keystrokes).
                    let out_tx = out_tx.clone();
                    let server_received = server_received.clone();
                    let server_peak = server_peak.clone();
                    let server_active = server_active.clone();
                    tokio::spawn(async move {
                        let block_id = payload["block_id"].as_str().unwrap_or_default().to_owned();
                        let data = payload["args"]["data"].as_str().unwrap_or_default().to_owned();
                        {
                            let mut active = server_active.lock().unwrap();
                            let count = active.entry(block_id.clone()).or_default();
                            *count += 1;
                            let mut peak = server_peak.lock().unwrap();
                            let max = peak.entry(block_id.clone()).or_default();
                            *max = (*max).max(*count);
                        }
                        let delay_ms = match data.as_str() {
                            ":" => 35,
                            "w" => 30,
                            _ => 5,
                        };
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        server_received.lock().unwrap().entry(block_id.clone()).or_default().push(data.clone());
                        {
                            let mut active = server_active.lock().unwrap();
                            if let Some(count) = active.get_mut(&block_id) {
                                *count = count.saturating_sub(1);
                            }
                        }
                        let resp = json!({
                            "type": "response",
                            "id": id,
                            "payload": { "bytes_written": data.len() },
                        });
                        let _ = out_tx.send(Message::Text(resp.to_string().into()));
                    });
                }
                _ => {
                    let resp = json!({ "type": "response", "id": id, "payload": {} });
                    let _ = out_tx.send(Message::Text(resp.to_string().into()));
                }
            }
        }
        writer.abort();
    });

    let on_perform: PerformHandler = Arc::new(|_| Box::pin(async { RexPerformReply::Ok(json!({})) }));
    let (client, io_task) = RexClient::connect_plain(
        client_io,
        "127.0.0.1",
        0,
        "icebow",
        "icebow",
        None,
        on_perform,
        None,
        None,
        None,
        None,
    )
    .await
    .expect("connect mock RexClient");

    // Rapid `:wq\r` burst to block `b1` plus an interleaved write to another block `b2`.
    client.write_terminal("s1", "b1", b":").unwrap();
    client.write_terminal("s1", "b2", b"ok").unwrap();
    client.write_terminal("s1", "b1", b"w").unwrap();
    client.write_terminal("s1", "b1", b"q").unwrap();
    client.write_terminal("s1", "b1", b"\r").unwrap();

    // Wait for all serialized writes to land.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let done = {
            let map = received.lock().unwrap();
            let b1: String = map.get("b1").map(|v| v.concat()).unwrap_or_default();
            let b2: String = map.get("b2").map(|v| v.concat()).unwrap_or_default();
            b1 == ":wq\r" && b2 == "ok"
        };
        if done {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for writes: {:?}", received.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let map = received.lock().unwrap();
    let b1_chunks = map.get("b1").expect("b1 chunks");
    assert_eq!(b1_chunks.concat(), ":wq\r");
    // First keystroke went out immediately (`:`), and subsequent burst bytes coalesced behind it.
    assert_eq!(b1_chunks[0], ":");
    assert_eq!(b1_chunks[1], "wq\r");
    assert_eq!(peak_in_flight.lock().unwrap().get("b1").copied(), Some(1));
    assert_eq!(map.get("b2").map(|v| v.concat()).as_deref(), Some("ok"));

    client.close();
    io_task.abort();
    server_task.abort();
}

#[test]
fn add_and_update_host_preserve_fallback_ports_icons_and_validate_atomically() {
    let home = std::env::temp_dir().join(format!("icebow-rex-update-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());

    // 1. New host with explicit fallback port preserves `:8443` and leaves icon unset until server welcome.
    let added = rex
        .add_host_with_options(
            Some("Studio".into()),
            "primary.tail1234.ts.net".into(),
            Some(9443),
            vec!["backup.tail1234.ts.net:8443".into(), "ssh://alice@10.0.0.5:2222".into()],
            None,
        )
        .unwrap();
    assert_eq!(added.host, "primary.tail1234.ts.net");
    assert_eq!(added.port, 9443);
    assert_eq!(added.endpoints, vec!["backup.tail1234.ts.net:8443", "ssh://alice@10.0.0.5:2222"]);
    assert_eq!(added.icon, None, "new host without explicit icon must stay None so welcome.server_icon can populate");

    // 2. Explicit icon is saved and NOT overwritten when re-adding the same server without an icon.
    let updated = rex.update_host(&added.id, None, Some("cloud".into()), None).unwrap();
    assert_eq!(updated.icon.as_deref(), Some("cloud"));
    let readded = rex
        .add_host_with_options(Some("Studio".into()), "primary.tail1234.ts.net".into(), Some(9443), Vec::new(), None)
        .unwrap();
    assert_eq!(readded.icon.as_deref(), Some("cloud"), "re-adding without icon must preserve chosen icon");

    // 3. Rejected update_host with invalid endpoint must NOT mutate label or icon in memory or on disk.
    let err = rex
        .update_host(
            &added.id,
            Some("Should Not Persist".into()),
            Some("computer".into()),
            Some(vec!["bad host with spaces".into()]),
        )
        .unwrap_err();
    assert!(err.to_string().contains("spaces"), "{err}");
    let after_err = rex.statuses().into_iter().find(|s| s.id == added.id).unwrap();
    assert_eq!(after_err.label, "Studio");
    assert_eq!(after_err.icon.as_deref(), Some("cloud"));
    assert_eq!(after_err.endpoints, vec!["backup.tail1234.ts.net:8443", "ssh://alice@10.0.0.5:2222"]);

    // 4. Valid update_host preserves fallback ports AND updates primary port cleanly.
    let edited = rex
        .update_host(
            &added.id,
            Some("Studio Pro".into()),
            Some("computer".into()),
            Some(vec!["new-primary.tail1234.ts.net:7443".into(), "backup2.tail1234.ts.net:8443".into()]),
        )
        .unwrap();
    assert_eq!(edited.label, "Studio Pro");
    assert_eq!(edited.icon.as_deref(), Some("computer"));
    assert_eq!(edited.host, "new-primary.tail1234.ts.net");
    assert_eq!(edited.port, 7443);
    assert_eq!(edited.endpoints, vec!["backup2.tail1234.ts.net:8443"]);

    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn rex_bridge_lww_sync_propagates_adds_edits_tombstones_and_keeps_local_endpoints_scoped() {
    use std::collections::BTreeMap;

    let root = std::env::temp_dir().join(format!("icebow-rex-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mac_home = root.join("mac");
    let pc_home = root.join("pc");
    std::fs::create_dir_all(&mac_home).unwrap();
    std::fs::create_dir_all(&pc_home).unwrap();

    let mac_shared = Shared::open(&mac_home).unwrap();
    let mac_pairing = Pairing::new(mac_shared.clone());
    let mac_rex = RexBridge::new(mac_shared.clone(), mac_pairing.clone(), mac_pairing.tsnet_supervisor());

    let pc_shared = Shared::open(&pc_home).unwrap();
    let pc_pairing = Pairing::new(pc_shared.clone());
    let pc_rex = RexBridge::new(pc_shared.clone(), pc_pairing.clone(), pc_pairing.tsnet_supervisor());

    // 1. Adding a routable Rex server and a local-only Unix socket server on Mac:
    // only the routable server enters `synced_snapshot()` and syncs to PC.
    let mac_routable = mac_rex
        .add_host_with_options(
            Some("RockyMac".into()),
            "rockymac-rex.taild4099.ts.net".into(),
            None,
            Vec::new(),
            Some("computer".into()),
        )
        .unwrap();
    let _mac_local_only = mac_rex
        .add_host_with_options(Some("LocalSock".into()), "unix:///tmp/mac-only-rex.sock".into(), None, Vec::new(), None)
        .unwrap();
    // Local primary with a routable Tailscale fallback syncs only its routable endpoint.
    let _mac_hybrid = mac_rex
        .add_host_with_options(
            Some("Hybrid".into()),
            "unix:///tmp/hybrid-rex.sock".into(),
            None,
            vec!["hybrid.taild4099.ts.net".into()],
            None,
        )
        .unwrap();

    let mac_snap = mac_rex.synced_snapshot();
    assert!(mac_snap.contains_key("rockymac-rex.taild4099.ts.net:443"));
    assert!(mac_snap.contains_key("hybrid.taild4099.ts.net:443"));
    assert_eq!(mac_snap.len(), 2, "local-only unix:// server must not sync: {mac_snap:?}");

    assert!(pc_rex.apply_synced(&mac_snap).unwrap());
    let pc_statuses = pc_rex.statuses();
    assert_eq!(pc_statuses.len(), 2);
    assert!(pc_statuses.iter().any(|s| s.host == "rockymac-rex.taild4099.ts.net"));
    let pc_hybrid = pc_statuses.iter().find(|s| s.host == "hybrid.taild4099.ts.net").expect("hybrid synced");
    assert!(!pc_hybrid.endpoints.iter().any(|e| e.contains("unix://")));

    // 2. Editing Hybrid's label on PC syncs back to Mac WITHOUT overwriting Mac's local unix:// primary.
    pc_rex.update_host(&pc_hybrid.id, Some("Hybrid Renamed".into()), None, None).unwrap();
    assert!(mac_rex.apply_synced(&pc_rex.synced_snapshot()).unwrap());
    let mac_hybrid_after = mac_rex.statuses().into_iter().find(|s| s.label == "Hybrid Renamed").unwrap();
    assert_eq!(mac_hybrid_after.host, "unix:///tmp/hybrid-rex.sock");
    assert!(mac_hybrid_after.endpoints.iter().any(|e| e == "hybrid.taild4099.ts.net"));

    // 3. Removing `rockymac-rex` on Mac writes a tombstone that deletes it (and its discovered
    // children) on PC when synced.
    let pc_routable = pc_rex.statuses().into_iter().find(|s| s.host == "rockymac-rex.taild4099.ts.net").unwrap();
    pc_rex.apply_discovered_hosts(
        &pc_routable.id,
        &pc_routable.label,
        None,
        &[json!({
            "id": "host:bwg",
            "label": "BWG",
            "endpoints": ["ssh://shibang@66.112.219.194"]
        })],
    );
    assert!(pc_rex.statuses().iter().any(|s| s.label == "BWG"));

    mac_rex.remove_host(&mac_routable.id).unwrap();
    let mac_after_remove = mac_rex.synced_snapshot();
    assert!(mac_after_remove["rockymac-rex.taild4099.ts.net:443"].deleted);
    assert!(pc_rex.apply_synced(&mac_after_remove).unwrap());
    assert!(!pc_rex.statuses().iter().any(|s| s.host == "rockymac-rex.taild4099.ts.net"));
    assert!(!pc_rex.statuses().iter().any(|s| s.label == "BWG"), "discovered children must be pruned on synced delete");

    // 4. Malicious incoming local unix:// or loopback entries in `apply_synced` are ignored.
    let mut bad = BTreeMap::new();
    bad.insert(
        "evil:443".into(),
        icebow_proto::SyncedRexHost {
            updated_ms: u64::MAX / 2,
            label: "Evil".into(),
            host: "unix:///tmp/evil.sock".into(),
            ..Default::default()
        },
    );
    bad.insert(
        "loopback:443".into(),
        icebow_proto::SyncedRexHost {
            updated_ms: u64::MAX / 2,
            label: "Loopback".into(),
            host: "http://127.0.0.1:7297".into(),
            ..Default::default()
        },
    );
    assert!(!pc_rex.apply_synced(&bad).unwrap());
    assert!(!pc_rex.statuses().iter().any(|s| s.label == "Evil" || s.label == "Loopback"));

    let _ = std::fs::remove_dir_all(&root);
}
