use super::*;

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

    let home = std::env::temp_dir().join(format!("alton-rex-block-push-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("host.key"), "07".repeat(32)).unwrap();

    let shared = Shared::open(&home).unwrap();
    let phone = alton_proto::DeviceId("phone-1".into());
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
    assert!(pushes.keep(&phone, &"ab".repeat(32), true, Some(&"2a".repeat(32))).unwrap());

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

    let tmp = std::env::temp_dir().join(format!("alton-rex-e2e-{}", std::process::id()));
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
        "alton-mac",
        None,
        on_perform.clone(),
        None,
        Some(on_block_event),
        Some(on_list_changed),
    )
    .await
    .expect("connect RexClient to real rex server");
    assert_eq!(client.welcome().client_label, REX_CLIENT_LABEL);

    // Verify a second Alton computer connecting to the same Rex server automatically
    // disambiguates its label to avoid `rex -C alton` collisions.
    let stream2 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.expect("connect second client");
    let (client2, io_task2) = RexClient::connect_plain(
        stream2,
        "127.0.0.1",
        port,
        REX_CLIENT_LABEL,
        "alton-studio",
        None,
        on_perform,
        None,
        None,
        None,
    )
    .await
    .expect("connect second RexClient");
    assert_eq!(client2.welcome().client_label, "alton-studio");
    client2.close();
    io_task2.abort();

    // Direction 1 (Alton -> Rex): create a session with a shell block, write text, and read it back via format.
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
                "args": { "data": "echo ALTON_TO_REX_OK\r" },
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
        if text.contains("ALTON_TO_REX_OK") {
            saw_marker = true;
            break;
        }
    }
    assert!(saw_marker, "expected Rex terminal output to contain ALTON_TO_REX_OK");

    // Verify `rex -C alton actions --json` advertises all 4 Alton actions.
    let actions_out = tokio::process::Command::new(&rex_bin)
        .args(["-S", &format!("http://127.0.0.1:{port}"), "-C", REX_CLIENT_LABEL, "actions", "--json"])
        .env("HOME", &rex_home)
        .output()
        .await
        .expect("run rex -C alton actions");
    assert!(actions_out.status.success(), "rex -C alton actions failed");
    let actions_text = String::from_utf8_lossy(&actions_out.stdout);
    for expected in ["alton.list_sessions", "alton.message_session", "alton.start_session", "alton.read_session"] {
        assert!(actions_text.contains(expected), "missing {expected} in {actions_text}");
    }

    // Direction 2 (Rex -> Alton): invoke Alton's registered client action via the real `rex` CLI!
    let cli_out = tokio::process::Command::new(&rex_bin)
        .args([
            "-S",
            &format!("http://127.0.0.1:{port}"),
            "-C",
            REX_CLIENT_LABEL,
            "do",
            "alton.message_session",
            "session=w1275",
            "message=REX_TO_ALTON_OK",
            "--json",
        ])
        .env("HOME", &rex_home)
        .output()
        .await
        .expect("run rex -C alton do");
    assert!(
        cli_out.status.success(),
        "rex -C alton do failed: stdout={} stderr={}",
        String::from_utf8_lossy(&cli_out.stdout),
        String::from_utf8_lossy(&cli_out.stderr),
    );
    let parsed: Value = serde_json::from_slice(&cli_out.stdout).expect("parse rex do JSON output");
    let payload = if parsed.get("result").is_some() { &parsed["result"] } else { &parsed };
    assert_eq!(payload["delivered"], json!(true), "raw rex do output: {parsed}");
    assert_eq!(payload["echo_message"], json!("REX_TO_ALTON_OK"), "raw rex do output: {parsed}");

    let got = received_from_rex.lock().unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "alton.message_session");
    assert_eq!(got[0].1["session"], json!("w1275"));
    assert_eq!(got[0].1["message"], json!("REX_TO_ALTON_OK"));
    drop(got);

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
    // ALTON_* env vars, reply hint, and auto-wake watch against the real Rex server.
    let bridge_home = tmp.join("alton-home");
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
        Some(client.welcome().clone()),
        None,
    );

    let started = bridge
        .start(
            &host_status.id,
            Some("phase2-spawn"),
            work_dir.to_str(),
            Some("pwd && echo ENV=$ALTON_SESSION:$ALTON_REX_CLIENT && echo HINT=$ALTON_REPLY_HINT"),
            true,
            true,
            Some(&SessionId("w42".into())),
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
            .is_some_and(|h| h.contains("alton.message_session") && h.contains("session=w42"))
    );

    let canonical_workdir = std::fs::canonicalize(&work_dir).unwrap_or(work_dir.clone());
    let mut saw_spawn_output = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let snap = bridge
            .read_snapshot(&host_status.id, &started_sid, Some(&started_bid), Some(80))
            .await
            .expect("read_snapshot on started Rex pane");
        if snap.output.contains("ENV=w42:alton")
            && snap.output.contains("HINT=rex -C alton")
            && snap.output.contains(canonical_workdir.file_name().unwrap().to_str().unwrap())
        {
            saw_spawn_output = true;
            break;
        }
    }
    assert!(saw_spawn_output, "expected started Rex pane to run initial command in cwd with ALTON_* env vars");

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
        .add_pane(&host_status.id, &started_sid, Some(&started_bid), work_dir.to_str())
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

    client.close();
    io_task.abort();
    let _ = child.kill().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
