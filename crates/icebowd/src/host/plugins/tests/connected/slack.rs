//! The Slack plugin, which listens over a socket.

use super::*;

#[tokio::test]
async fn slack_socket_mode_bridge_acks_dedupes_wakes_and_relays_thread_replies() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-slack-ws-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let routes = vec![
        ("POST".into(), "/auth.test".into(), 200, json!({ "ok": true, "user_id": "UBOT" }).to_string()),
        ("POST".into(), "/reactions.add".into(), 200, json!({ "ok": true }).to_string()),
        ("POST".into(), "/chat.postMessage".into(), 200, json!({ "ok": true, "ts": "200.1" }).to_string()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_mock_bb(Arc::new(Mutex::new(routes)), seen.clone()).await;

    let acked = Arc::new(Mutex::new(Vec::<String>::new()));
    let acked_srv = acked.clone();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let _ = ws.send(Message::Text(json!({ "type": "hello" }).to_string().into())).await;
        // Send both `app_mention` and duplicate `message` with the same ts (Slack sends both!).
        for (env_id, ev_type) in [("env-1", "app_mention"), ("env-2", "message")] {
            let _ = ws
                .send(Message::Text(
                    json!({
                        "envelope_id": env_id,
                        "type": "events_api",
                        "payload": {
                            "event": {
                                "type": ev_type,
                                "user": "UROCKY",
                                "channel": "C123",
                                "ts": "100.1",
                                "text": "<@UBOT> Fix the flaky test"
                            }
                        }
                    })
                    .to_string()
                    .into(),
                ))
                .await;
        }
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Text(text) = frame
                && let Ok(v) = serde_json::from_str::<Value>(&text)
                && let Some(id) = v["envelope_id"].as_str()
            {
                acked_srv.lock().unwrap().push(id.to_owned());
                if acked_srv.lock().unwrap().len() >= 2 {
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    })
    .await;

    let bridge = Arc::new(FakeBridge::default());
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("slack", "xoxb-test", Some("IcebowSlack")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("slack");
    builtin::stage("slack", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["permissions"]["network"] = json!(["*"]);
    manifest["runtime"]["env"] = json!({
        "SLACK_API_URL": api_base,
        "SLACK_SOCKET_URL": ws_url,
        "SLACK_DEBOUNCE_MS": "40",
        "SLACK_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("slack", "allowed_user_ids", json!("UROCKY")).await.unwrap();
    mgr.set_config("slack", "listen_enabled", json!(true)).await.unwrap();

    let mut woke_session = None;
    for _ in 0..60 {
        let wakes = bridge.wakes.lock().unwrap().clone();
        if let Some((plugin, sid, prompt)) = wakes.first() {
            assert_eq!(plugin, "slack");
            assert_eq!(prompt, "Fix the flaky test");
            woke_session = Some(SessionId(sid.clone()));
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let session = woke_session.expect("Slack app_mention must wake a session");
    assert_eq!(bridge.wakes.lock().unwrap().len(), 1, "duplicate app_mention + message must dedupe to one wake");
    assert_eq!(acked.lock().unwrap().len(), 2, "every Socket Mode envelope must be ACKed");

    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 1, "finished": true, "reply": "Flaky test fixed in PR #42.", "says": "Flaky test fixed.", "origin_plugin": "slack" }),
    );
    mgr.drain_outbox_once().await;

    let posted = wait_for_posts(&seen, "/chat.postMessage", 1).await;
    assert_eq!(posted.len(), 1, "expected thread reply posted to Slack: {posted:?}");
    let body: Value = serde_json::from_str(&posted[0]).unwrap();
    assert_eq!(body["channel"], "C123");
    assert_eq!(body["thread_ts"], "100.1");
    assert_eq!(body["text"], "Flaky test fixed in PR #42.");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn slack_bridge_hardening_fixes_leaks_429_failed_turn_allowed_channels_and_mentions() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-slack-hardening-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let scripted = Arc::new(Mutex::new(std::collections::VecDeque::from([
        ("POST".into(), "/chat.postMessage".into(), 200, json!({ "ok": true, "ts": "200.1" }).to_string()),
        ("POST".into(), "/chat.postMessage".into(), 429, json!({ "ok": false, "retry_after": 0.05 }).to_string()),
    ])));
    let fallback = vec![
        ("POST".into(), "/auth.test".into(), 200, json!({ "ok": true, "user_id": "UBOT" }).to_string()),
        ("POST".into(), "/reactions.add".into(), 200, json!({ "ok": true }).to_string()),
        ("POST".into(), "/chat.postMessage".into(), 200, json!({ "ok": true, "ts": "200.2" }).to_string()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_scripted_http(scripted, fallback, seen.clone()).await;

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let _ = ws.send(Message::Text(json!({ "type": "hello" }).to_string().into())).await;
        while let Some(ev) = ws_rx.recv().await {
            if ws.send(Message::Text(ev.to_string().into())).await.is_err() {
                break;
            }
            let _ = ws.next().await;
        }
    })
    .await;

    let bridge = Arc::new(FakeBridge::default());
    bridge.host_projects.lock().unwrap().push(json!({ "name": "Icebow", "path": "/tmp/Icebow" }));
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("slack", "xoxb-test", Some("IcebowSlack")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("slack");
    builtin::stage("slack", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["permissions"]["network"] = json!(["*"]);
    manifest["runtime"]["env"] = json!({
        "SLACK_API_URL": api_base,
        "SLACK_SOCKET_URL": ws_url,
        "SLACK_DEBOUNCE_MS": "30",
        "SLACK_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("slack", "allowed_user_ids", json!("UROCKY")).await.unwrap();
    mgr.set_config("slack", "allowed_channels", json!("C123")).await.unwrap();
    mgr.set_config("slack", "default_project", json!("Icebow")).await.unwrap();
    mgr.set_config("slack", "listen_enabled", json!(true)).await.unwrap();

    ws_tx
        .send(json!({
            "envelope_id": "e1",
            "type": "events_api",
            "payload": {
                "event": {
                    "type": "app_mention",
                    "user": "UROCKY",
                    "channel": "C123",
                    "ts": "100.1",
                    "text": "<@UBOT> [WIP] inspect logs"
                }
            }
        }))
        .unwrap();

    let mut session = None;
    for _ in 0..60 {
        if let Some((_, sid, prompt)) = bridge.wakes.lock().unwrap().first().cloned() {
            assert_eq!(prompt, "[WIP] inspect logs");
            let sid = SessionId(sid);
            assert_eq!(bridge.created_folders.lock().unwrap().get(&sid).cloned(), Some(vec!["/tmp/Icebow".to_owned()]));
            session = Some(sid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let session = session.expect("Slack mention must wake session");

    // Human turn must not leak.
    mgr.set_session_turn_origin(&session, Some(1), Some("slack"), None);
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 1, "finished": true, "reply": "SECRET HUMAN TURN", "origin_plugin": Value::Null }),
    );
    mgr.drain_outbox_once().await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(seen.lock().unwrap().iter().all(|(_, p, _)| p != "/chat.postMessage"));

    // Long reply with 429 on chunk 2 and `<!channel>` mention sanitization.
    let long_reply = format!("<!channel> {}\n\n{}", "X".repeat(3000), "Y".repeat(3000));
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 2, "finished": true, "reply": long_reply, "origin_plugin": "slack" }),
    );
    mgr.drain_outbox_once().await;
    let chunks = wait_for_posts(&seen, "/chat.postMessage", 2).await;
    assert_eq!(chunks.len(), 2, "both Slack chunks must arrive after 429 retry: {chunks:?}");
    assert!(!chunks[0].contains("<!channel>"), "must neutralize <!channel> ping: {}", chunks[0]);

    // Failed turn must not repost turn 2's reply.
    bridge
        .session_last_replies
        .lock()
        .unwrap()
        .insert(session.clone(), json!({ "session": session.0, "turn": 2, "reply": "OLD SLACK ANSWER" }));
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 3, "finished": false, "reply": "", "says": "Stopped", "origin_plugin": "slack" }),
    );
    mgr.drain_outbox_once().await;
    let after_fail = wait_for_posts(&seen, "/chat.postMessage", 3).await;
    assert!(after_fail[2].contains("Session paused: Stopped"), "{}", after_fail[2]);
    assert!(!after_fail[2].contains("OLD SLACK ANSWER"), "{}", after_fail[2]);

    // `allowed_channels` blocks `post_message` to unlisted channel.
    let err = mgr
        .call_tool(&session, "slack", "post_message", json!({ "channel": "C999", "text": "nope" }))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("Allowed channel IDs"), "{err}");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn slack_muse_routing_handles_withdrawn_message_and_cross_thread_question() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-slack-routing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let _ = ws.send(Message::Text(json!({ "type": "hello" }).to_string().into())).await;
        while let Some(ev) = ws_rx.recv().await {
            if ws.send(Message::Text(ev.to_string().into())).await.is_err() {
                break;
            }
        }
    })
    .await;

    let scripted = Arc::new(Mutex::new(std::collections::VecDeque::new()));
    let fallback = vec![
        ("POST".into(), "/auth.test".into(), 200, json!({ "ok": true, "user_id": "U999" }).to_string()),
        ("POST".into(), "/apps.connections.open".into(), 200, json!({ "ok": true, "url": ws_url }).to_string()),
        ("POST".into(), "/reactions.add".into(), 200, json!({ "ok": true }).to_string()),
        ("POST".into(), "/chat.postMessage".into(), 200, json!({ "ok": true, "ts": "10.0" }).to_string()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_scripted_http(scripted, fallback, seen.clone()).await;

    let bridge = Arc::new(FakeBridge::default());
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("slack", "xoxb-live", Some("SlackBot")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("slack");
    builtin::stage("slack", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["permissions"]["network"] = json!(["*"]);
    manifest["runtime"]["env"] = json!({
        "SLACK_API_URL": api_base,
        "SLACK_SOCKET_URL": ws_url,
        "SLACK_DEBOUNCE_MS": "30",
        "SLACK_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_secret("slack", "SLACK_APP_TOKEN", Some("xapp-live")).unwrap();
    mgr.set_config("slack", "allowed_user_ids", json!("U111")).await.unwrap();
    mgr.set_config("slack", "listen_enabled", json!(true)).await.unwrap();

    // Send 3 mentions in 3 different Slack threads sharing the persistent main Slack chat.
    for (idx, (env_id, ts, text)) in [
        ("env-1", "100.1", "<@U999> Thread one"),
        ("env-2", "200.1", "<@U999> Withdrawn thread two"),
        ("env-3", "300.1", "<@U999> Thread three"),
    ]
    .into_iter()
    .enumerate()
    {
        ws_tx
            .send(json!({
                "envelope_id": env_id,
                "type": "events_api",
                "payload": {
                    "event": { "type": "app_mention", "user": "U111", "channel": "C100", "ts": ts, "text": text }
                }
            }))
            .unwrap();
        let want = idx + 1;
        for _ in 0..60 {
            if bridge.wakes.lock().unwrap().len() >= want {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    let main_sid = bridge.wakes.lock().unwrap()[0].1.clone();
    assert_eq!(bridge.wakes.lock().unwrap()[1].1, main_sid);
    assert_eq!(bridge.wakes.lock().unwrap()[2].1, main_sid);
    let main_session = SessionId(main_sid.clone());
    let meta1 = bridge.wake_metas.lock().unwrap()[0].2.clone().unwrap();
    let meta3 = bridge.wake_metas.lock().unwrap()[2].2.clone().unwrap();
    assert_eq!(meta1["threadTs"], "100.1");
    assert_eq!(meta3["threadTs"], "300.1");

    // Thread two withdrawn: turn 1 (100.1) and turn 2 (300.1) land in their exact Slack threads.
    mgr.emit_hook(
        "session.turn.after",
        Some(&main_session),
        json!({ "turn": 1, "finished": true, "reply": "Slack reply 1", "origin_plugin": "slack", "origin_meta": meta1 }),
    );
    mgr.emit_hook(
        "session.turn.after",
        Some(&main_session),
        json!({ "turn": 2, "finished": true, "reply": "Slack reply 3", "origin_plugin": "slack", "origin_meta": meta3 }),
    );
    mgr.drain_outbox_once().await;
    let posts = wait_for_posts(&seen, "/chat.postMessage", 2).await;
    let parsed: Vec<Value> = posts.iter().map(|p| serde_json::from_str(p).unwrap()).collect();
    assert!(parsed.iter().any(|p| p["thread_ts"] == "100.1" && p["text"] == "Slack reply 1"), "{parsed:?}");
    assert!(parsed.iter().any(|p| p["thread_ts"] == "300.1" && p["text"] == "Slack reply 3"), "{parsed:?}");
    assert!(parsed.iter().all(|p| p["thread_ts"] != "200.1"), "withdrawn thread must receive nothing: {parsed:?}");

    // Question opened in thread 100.1: message in thread 200.1 must NOT answer it; reply in 100.1 DOES.
    *bridge.answer_questions.lock().unwrap() = true;
    mgr.emit_hook(
        "session.asked",
        Some(&main_session),
        json!({
            "request_id": "req-s1",
            "title": "Pick env",
            "question_items": [{ "id": "q1", "text": "Prod or staging?", "options": [{ "value": "prod", "name": "Prod" }] }],
            "origin_plugin": "slack",
            "origin_meta": meta1,
        }),
    );
    mgr.drain_outbox_once().await;
    let _ = wait_for_posts(&seen, "/chat.postMessage", 3).await;

    let wakes_before = bridge.wakes.lock().unwrap().len();
    ws_tx
        .send(json!({
            "envelope_id": "env-4",
            "type": "events_api",
            "payload": {
                "event": { "type": "message", "user": "U111", "channel": "C100", "ts": "200.2", "thread_ts": "200.1", "text": "Not an answer" }
            }
        }))
        .unwrap();
    for _ in 0..60 {
        if bridge.wakes.lock().unwrap().len() > wakes_before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(bridge.question_replies.lock().unwrap().is_empty(), "thread 200.1 must not answer 100.1 question");
    assert_eq!(bridge.wake_metas.lock().unwrap()[wakes_before].2.as_ref().unwrap()["threadTs"], "200.1");

    ws_tx
        .send(json!({
            "envelope_id": "env-5",
            "type": "events_api",
            "payload": {
                "event": { "type": "message", "user": "U111", "channel": "C100", "ts": "100.2", "thread_ts": "100.1", "text": "1" }
            }
        }))
        .unwrap();
    let mut answered = false;
    for _ in 0..60 {
        if !bridge.question_replies.lock().unwrap().is_empty() {
            answered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(answered, "thread 100.1 reply must answer the question posted in 100.1");
    assert_eq!(bridge.question_replies.lock().unwrap()[0], ("slack".into(), main_sid, "1".into()));

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
