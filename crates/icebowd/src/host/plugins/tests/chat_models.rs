//! Discord & Slack reply-model configuration, per-message/mid-thread tag overrides, and
//! `strict_model` defaulting tests.

use super::{
    connected::{spawn_mock_ws, spawn_scripted_http, wait_for_posts},
    forge::{SeenRequests, spawn_mock_bb},
    *,
};

fn sample_bridge_agents() -> Value {
    json!({
        "default_agent": "claude-agent-acp",
        "agents": [
            {
                "id": "claude-agent-acp",
                "name": "Claude Code",
                "handle": "claude",
                "aliases": ["claude-agent-acp", "claude-agent", "claude-code"],
                "default_model": "Sonnet",
                "models": [
                    { "value": "claude-sonnet-4-6", "name": "Sonnet" },
                    { "value": "claude-opus-4-6", "name": "Opus" }
                ],
                "efforts": [
                    { "value": "low", "name": "Low" },
                    { "value": "medium", "name": "Medium" },
                    { "value": "high", "name": "High" }
                ]
            },
            {
                "id": "codex-acp",
                "name": "Codex",
                "handle": "codex",
                "aliases": ["codex-acp"],
                "default_model": "GPT-5.4",
                "models": [
                    { "value": "gpt-5.4", "name": "GPT-5.4" },
                    { "value": "openai/gpt-5.4-mini", "name": "GPT-5.4 Mini" }
                ],
                "efforts": [
                    { "value": "low", "name": "Low" },
                    { "value": "xhigh", "name": "Extra High" }
                ]
            }
        ]
    })
}

async fn wait_for_wake_count(bridge: &FakeBridge, want: usize) -> Vec<(String, String, String)> {
    for _ in 0..80 {
        let wakes = bridge.wakes.lock().unwrap().clone();
        if wakes.len() >= want {
            return wakes;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bridge.wakes.lock().unwrap().clone()
}

#[tokio::test]
async fn discord_bridge_applies_reply_model_and_per_message_overrides() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-model-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let scripted = Arc::new(Mutex::new(std::collections::VecDeque::from([
        ("POST".into(), "/channels/555/messages/101/threads".into(), 200, json!({ "id": "t1" }).to_string()),
        ("POST".into(), "/channels/555/messages/102/threads".into(), 200, json!({ "id": "t2" }).to_string()),
        ("POST".into(), "/channels/555/messages/103/threads".into(), 200, json!({ "id": "t3" }).to_string()),
        ("POST".into(), "/channels/555/messages/104/threads".into(), 200, json!({ "id": "t4" }).to_string()),
        ("POST".into(), "/channels/555/messages/105/threads".into(), 200, json!({ "id": "t5" }).to_string()),
        ("POST".into(), "/channels/555/messages/106/threads".into(), 200, json!({ "id": "t6" }).to_string()),
    ])));
    let fallback = vec![
        ("POST".into(), "/channels/t1/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/t2/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/t3/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/t4/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/t5/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/t6/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/t1/messages".into(), 200, json!({ "id": "m1" }).to_string()),
        ("POST".into(), "/channels/t6/messages".into(), 200, json!({ "id": "m2" }).to_string()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_scripted_http(scripted, fallback, seen.clone()).await;

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let _ =
            ws.send(Message::Text(json!({ "op": 10, "d": { "heartbeat_interval": 30_000 } }).to_string().into())).await;
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Text(text) = frame
                && let Ok(v) = serde_json::from_str::<Value>(&text)
                && v["op"] == 2
            {
                break;
            }
        }
        let _ = ws
            .send(Message::Text(
                json!({
                    "op": 0, "s": 1, "t": "READY",
                    "d": { "user": { "id": "999" }, "session_id": "sess-model", "resume_gateway_url": "" }
                })
                .to_string()
                .into(),
            ))
            .await;
        while let Some(ev) = ws_rx.recv().await {
            if ws.send(Message::Text(ev.to_string().into())).await.is_err() {
                break;
            }
        }
    })
    .await;

    let bridge = Arc::new(FakeBridge::default());
    bridge.host_projects.lock().unwrap().push(json!({ "name": "Icebow", "path": "/tmp/Icebow" }));
    *bridge.host_agents.lock().unwrap() = Some(sample_bridge_agents());
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("discord", "discord-bot-token", Some("IcebowBot")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("discord");
    builtin::stage("discord", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["permissions"]["network"] = json!(["*"]);
    manifest["runtime"]["env"] = json!({
        "DISCORD_API_URL": api_base,
        "DISCORD_GATEWAY_URL": ws_url,
        "DISCORD_DEBOUNCE_MS": "25",
        "DISCORD_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config(
        "discord",
        "reply_model",
        json!({ "agent": "claude-agent-acp", "model": "claude-sonnet-4-6", "effort": "medium" }),
    )
    .await
    .unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();

    let send_mention = |seq: u64, msg_id: &str, content: &str| {
        ws_tx
            .send(json!({
                "op": 0, "s": seq, "t": "MESSAGE_CREATE",
                "d": {
                    "id": msg_id, "guild_id": "100", "channel_id": "555",
                    "author": { "id": "111", "username": "rocky", "bot": false },
                    "content": content,
                    "mentions": [{ "id": "999" }]
                }
            }))
            .unwrap();
    };

    // 1. Plain mention creates the persistent main session with configured `reply_model` (`strict_model: false`).
    send_mention(2, "101", "<@999> check build status");
    let wakes = wait_for_wake_count(&bridge, 1).await;
    let s1 = SessionId(wakes[0].1.clone());
    assert_eq!(wakes[0].2, "check build status");
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s1),
        Some(&RecordedCreateOptions {
            agent: Some("claude-agent-acp".into()),
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("medium".into()),
            strict_model: false,
        })
    );

    // 2. Combined `[project] [agent/model/effort]` overrides both project and model strictly in an isolated session.
    send_mention(3, "102", "<@999> [Icebow] [claude/opus/high] review auth flow");
    let wakes = wait_for_wake_count(&bridge, 2).await;
    let s2 = SessionId(wakes[1].1.clone());
    assert_ne!(s2, s1);
    assert_eq!(wakes[1].2, "review auth flow");
    assert_eq!(bridge.created_folders.lock().unwrap().get(&s2), Some(&vec!["/tmp/Icebow".into()]));
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s2),
        Some(&RecordedCreateOptions {
            agent: Some("claude-agent-acp".into()),
            model: Some("claude-opus-4-6".into()),
            effort: Some("high".into()),
            strict_model: true,
        })
    );

    // 3. Reversed order with slash inside model value (`openai/gpt-5.4-mini`) + effort alias (`xhigh`).
    send_mention(4, "103", "<@999> [codex/openai/gpt-5.4-mini/xhigh] [Icebow] run clippy");
    let wakes = wait_for_wake_count(&bridge, 3).await;
    let s3 = SessionId(wakes[2].1.clone());
    assert_eq!(wakes[2].2, "run clippy");
    assert_eq!(bridge.created_folders.lock().unwrap().get(&s3), Some(&vec!["/tmp/Icebow".into()]));
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s3),
        Some(&RecordedCreateOptions {
            agent: Some("codex-acp".into()),
            model: Some("openai/gpt-5.4-mini".into()),
            effort: Some("xhigh".into()),
            strict_model: true,
        })
    );

    // 4. `[claude/high]` starts an isolated session inheriting configured model (`claude-sonnet-4-6`) with `high`.
    send_mention(5, "104", "<@999> [claude/high] trace deadlock");
    let wakes = wait_for_wake_count(&bridge, 4).await;
    let s4 = SessionId(wakes[3].1.clone());
    assert_ne!(s4, s1, "explicit model/effort override must not mutate the shared main session");
    assert_eq!(wakes[3].2, "trace deadlock");
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s4),
        Some(&RecordedCreateOptions {
            agent: Some("claude-agent-acp".into()),
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("high".into()),
            strict_model: true,
        })
    );

    // 5. Bare `[Codex]` subject tag is NOT hijacked as an agent override (routes to shared main session `s1`).
    send_mention(6, "105", "<@999> [Codex] is failing in CI, why?");
    let wakes = wait_for_wake_count(&bridge, 5).await;
    assert_eq!(wakes[4].1, s1.0, "plain general mention with bare [Codex] subject must reuse main session");
    assert_eq!(wakes[4].2, "[Codex] is failing in CI, why?");
    assert_eq!(bridge.wake_metas.lock().unwrap()[4].2.as_ref().unwrap()["channelId"], "t5");
    assert_eq!(
        bridge.sent_options.lock().unwrap()[0],
        RecordedSendOptions { session: s1.clone(), model: None, effort: None, strict_model: true }
    );

    // 6. Invalid explicit model `[claude/nope]` posts available models to Discord and creates no session.
    send_mention(7, "106", "<@999> [claude/nope] try invalid model");
    let bad_posts = wait_for_posts(&seen, "/channels/t6/messages", 1).await;
    assert!(bad_posts[0].contains("Unknown model or effort") && bad_posts[0].contains("Sonnet"), "{}", bad_posts[0]);
    assert_eq!(bridge.wakes.lock().unwrap().len(), 5, "invalid override must not create a session");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn discord_bridge_handles_host_aliases_default_reset_and_bare_effort_tags() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-aliases-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let scripted = Arc::new(Mutex::new(std::collections::VecDeque::from([
        ("POST".into(), "/channels/555/messages/301/threads".into(), 200, json!({ "id": "a1" }).to_string()),
        ("POST".into(), "/channels/555/messages/302/threads".into(), 200, json!({ "id": "a2" }).to_string()),
        ("POST".into(), "/channels/555/messages/303/threads".into(), 200, json!({ "id": "a3" }).to_string()),
    ])));
    let fallback = vec![
        ("POST".into(), "/channels/a1/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/a2/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/a3/typing".into(), 204, String::new()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_scripted_http(scripted, fallback, seen).await;

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let _ =
            ws.send(Message::Text(json!({ "op": 10, "d": { "heartbeat_interval": 30_000 } }).to_string().into())).await;
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Text(text) = frame
                && let Ok(v) = serde_json::from_str::<Value>(&text)
                && v["op"] == 2
            {
                break;
            }
        }
        let _ = ws
            .send(Message::Text(
                json!({
                    "op": 0, "s": 1, "t": "READY",
                    "d": { "user": { "id": "999" }, "session_id": "sess-alias", "resume_gateway_url": "" }
                })
                .to_string()
                .into(),
            ))
            .await;
        while let Some(ev) = ws_rx.recv().await {
            if ws.send(Message::Text(ev.to_string().into())).await.is_err() {
                break;
            }
        }
    })
    .await;

    let bridge = Arc::new(FakeBridge::default());
    bridge.host_projects.lock().unwrap().push(json!({ "name": "Icebow", "path": "/tmp/Icebow" }));
    *bridge.host_agents.lock().unwrap() = Some(sample_bridge_agents());
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("discord", "discord-bot-token", Some("IcebowBot")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("discord");
    builtin::stage("discord", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["permissions"]["network"] = json!(["*"]);
    manifest["runtime"]["env"] = json!({
        "DISCORD_API_URL": api_base,
        "DISCORD_GATEWAY_URL": ws_url,
        "DISCORD_DEBOUNCE_MS": "25",
        "DISCORD_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config(
        "discord",
        "reply_model",
        json!({ "agent": "claude-agent-acp", "model": "claude-sonnet-4-6", "effort": "medium" }),
    )
    .await
    .unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();

    let send_mention = |seq: u64, msg_id: &str, content: &str| {
        ws_tx
            .send(json!({
                "op": 0, "s": seq, "t": "MESSAGE_CREATE",
                "d": {
                    "id": msg_id, "guild_id": "100", "channel_id": "555",
                    "author": { "id": "111", "username": "rocky", "bot": false },
                    "content": content,
                    "mentions": [{ "id": "999" }]
                }
            }))
            .unwrap();
    };

    // 1. Host alias `[claude-code/opus]` resolves to Claude Code + Opus.
    send_mention(2, "301", "<@999> [claude-code/opus] review lock order");
    let wakes = wait_for_wake_count(&bridge, 1).await;
    let s1 = SessionId(wakes[0].1.clone());
    assert_eq!(wakes[0].2, "review lock order");
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s1),
        Some(&RecordedCreateOptions {
            agent: Some("claude-agent-acp".into()),
            model: Some("claude-opus-4-6".into()),
            effort: None,
            strict_model: true,
        })
    );

    // 2. `[model:default]` resets configured `reply_model` back to host default in an isolated session.
    send_mention(3, "302", "<@999> [model:default] quick question");
    let wakes = wait_for_wake_count(&bridge, 2).await;
    let s2 = SessionId(wakes[1].1.clone());
    assert_eq!(wakes[1].2, "quick question");
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s2),
        Some(&RecordedCreateOptions { agent: None, model: None, effort: None, strict_model: true })
    );

    // 3. Bare effort-like tag `[high]` stays verbatim in prompt and creates the main session.
    send_mention(4, "303", "<@999> [high] fix login regression");
    let wakes = wait_for_wake_count(&bridge, 3).await;
    let main_sid = SessionId(wakes[2].1.clone());
    assert_eq!(wakes[2].2, "[high] fix login regression");

    // 4. Inside main-bound thread `a3`, explicit `[Icebow] [claude/opus]` launches an isolated project side-chat.
    ws_tx
        .send(json!({
            "op": 0, "s": 5, "t": "MESSAGE_CREATE",
            "d": {
                "id": "304", "guild_id": "100", "channel_id": "a3",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "[Icebow] [claude/opus] isolate this",
                "mentions": []
            }
        }))
        .unwrap();
    let wakes = wait_for_wake_count(&bridge, 4).await;
    let side_sid = SessionId(wakes[3].1.clone());
    assert_ne!(side_sid, main_sid);
    assert_eq!(wakes[3].2, "isolate this");
    assert_eq!(bridge.created_folders.lock().unwrap().get(&side_sid), Some(&vec!["/tmp/Icebow".into()]));
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&side_sid),
        Some(&RecordedCreateOptions {
            agent: Some("claude-agent-acp".into()),
            model: Some("claude-opus-4-6".into()),
            effort: None,
            strict_model: true,
        })
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn discord_bridge_followup_overrides_model_and_blocks_agent_switch() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-followup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let routes = vec![
        ("POST".into(), "/channels/555/messages/101/threads".into(), 200, json!({ "id": "t1" }).to_string()),
        ("POST".into(), "/channels/t1/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/t1/messages".into(), 200, json!({ "id": "m1" }).to_string()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_mock_bb(Arc::new(Mutex::new(routes)), seen.clone()).await;

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let _ =
            ws.send(Message::Text(json!({ "op": 10, "d": { "heartbeat_interval": 30_000 } }).to_string().into())).await;
        while let Some(Ok(frame)) = ws.next().await {
            if let Message::Text(text) = frame
                && let Ok(v) = serde_json::from_str::<Value>(&text)
                && v["op"] == 2
            {
                break;
            }
        }
        let _ = ws
            .send(Message::Text(
                json!({
                    "op": 0, "s": 1, "t": "READY",
                    "d": { "user": { "id": "999" }, "session_id": "sess-followup", "resume_gateway_url": "" }
                })
                .to_string()
                .into(),
            ))
            .await;
        while let Some(ev) = ws_rx.recv().await {
            if ws.send(Message::Text(ev.to_string().into())).await.is_err() {
                break;
            }
        }
    })
    .await;

    let bridge = Arc::new(FakeBridge::default());
    bridge.host_projects.lock().unwrap().push(json!({ "name": "Icebow", "path": "/tmp/Icebow" }));
    *bridge.host_agents.lock().unwrap() = Some(sample_bridge_agents());
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("discord", "discord-bot-token", Some("IcebowBot")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("discord");
    builtin::stage("discord", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["permissions"]["network"] = json!(["*"]);
    manifest["runtime"]["env"] = json!({
        "DISCORD_API_URL": api_base,
        "DISCORD_GATEWAY_URL": ws_url,
        "DISCORD_DEBOUNCE_MS": "25",
        "DISCORD_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config("discord", "default_project", json!("Icebow")).await.unwrap();
    mgr.set_config(
        "discord",
        "reply_model",
        json!({ "agent": "claude-agent-acp", "model": "claude-sonnet-4-6", "effort": "medium" }),
    )
    .await
    .unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();

    // Start bound thread `t1` on Claude Code in project `Icebow`.
    ws_tx
        .send(json!({
            "op": 0, "s": 2, "t": "MESSAGE_CREATE",
            "d": {
                "id": "101", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "<@999> check build status",
                "mentions": [{ "id": "999" }]
            }
        }))
        .unwrap();
    let wakes = wait_for_wake_count(&bridge, 1).await;
    let s1 = SessionId(wakes[0].1.clone());

    // 1. Standalone `[opus]` switches thread model via `sessions.set_model` without queuing a turn.
    ws_tx
        .send(json!({
            "op": 0, "s": 3, "t": "MESSAGE_CREATE",
            "d": {
                "id": "200", "guild_id": "100", "channel_id": "t1",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "[opus]",
                "mentions": []
            }
        }))
        .unwrap();
    let switch_posts = wait_for_posts(&seen, "/channels/t1/messages", 1).await;
    assert!(switch_posts[0].contains("Switched this thread to Claude Code"), "{}", switch_posts[0]);
    assert!(switch_posts[0].contains("Opus"), "{}", switch_posts[0]);
    assert_eq!(
        bridge.model_switches.lock().unwrap()[0],
        RecordedModelSwitch { session: s1.clone(), model: Some("claude-opus-4-6".into()), effort: None, reset: false }
    );
    assert_eq!(bridge.wakes.lock().unwrap().len(), 1, "standalone switch must not wake a turn");

    // 2. Normal follow-up (including bare `[Codex]` subject tag) does NOT send `reply_model` and is not refused.
    ws_tx
        .send(json!({
            "op": 0, "s": 4, "t": "MESSAGE_CREATE",
            "d": {
                "id": "201", "guild_id": "100", "channel_id": "t1",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "[Codex] is failing in CI, why?",
                "mentions": []
            }
        }))
        .unwrap();
    let wakes = wait_for_wake_count(&bridge, 2).await;
    assert_eq!(wakes[1].2, "[Codex] is failing in CI, why?");
    assert_eq!(
        bridge.sent_options.lock().unwrap()[0],
        RecordedSendOptions { session: s1.clone(), model: None, effort: None, strict_model: true }
    );

    // 3. Redundant bound project tag `[Icebow] [opus] do a deeper audit` still switches model mid-thread.
    ws_tx
        .send(json!({
            "op": 0, "s": 5, "t": "MESSAGE_CREATE",
            "d": {
                "id": "202", "guild_id": "100", "channel_id": "t1",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "[Icebow] [opus] do a deeper audit",
                "mentions": []
            }
        }))
        .unwrap();
    let wakes = wait_for_wake_count(&bridge, 3).await;
    assert_eq!(wakes[2].2, "do a deeper audit");
    assert_eq!(
        bridge.sent_options.lock().unwrap()[1],
        RecordedSendOptions {
            session: s1.clone(),
            model: Some("claude-opus-4-6".into()),
            effort: None,
            strict_model: true,
        }
    );

    // 4. Explicit cross-agent `[codex/gpt-5.4]` mid-thread posts an explanation instead of calling `sessions.send`.
    ws_tx
        .send(json!({
            "op": 0, "s": 6, "t": "MESSAGE_CREATE",
            "d": {
                "id": "203", "guild_id": "100", "channel_id": "t1",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "[codex/gpt-5.4] try codex instead",
                "mentions": []
            }
        }))
        .unwrap();
    let thread_err = wait_for_posts(&seen, "/channels/t1/messages", 2).await;
    assert!(thread_err[1].contains("already running on Claude Code"), "{}", thread_err[1]);
    assert_eq!(bridge.wakes.lock().unwrap().len(), 3, "cross-agent mid-thread switch must not send turn");

    // 5. Standalone `[model:default]` resets thread preferences back to agent defaults.
    ws_tx
        .send(json!({
            "op": 0, "s": 7, "t": "MESSAGE_CREATE",
            "d": {
                "id": "204", "guild_id": "100", "channel_id": "t1",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "[model:default]",
                "mentions": []
            }
        }))
        .unwrap();
    let reset_posts = wait_for_posts(&seen, "/channels/t1/messages", 3).await;
    assert!(reset_posts[2].contains("back to Claude Code defaults"), "{}", reset_posts[2]);
    assert_eq!(
        bridge.model_switches.lock().unwrap()[1],
        RecordedModelSwitch { session: s1, model: None, effort: None, reset: true }
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn slack_bridge_applies_reply_model_and_per_message_overrides() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-slack-model-{}", std::process::id()));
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
    *bridge.host_agents.lock().unwrap() = Some(sample_bridge_agents());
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
        "SLACK_DEBOUNCE_MS": "25",
        "SLACK_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("slack", "allowed_user_ids", json!("UROCKY")).await.unwrap();
    mgr.set_config("slack", "reply_model", json!({ "agent": "claude-agent-acp", "model": "claude-sonnet-4-6" }))
        .await
        .unwrap();
    mgr.set_config("slack", "listen_enabled", json!(true)).await.unwrap();

    // 1. Default configured `reply_model` applied on new mention (persistent main session).
    ws_tx
        .send(json!({
            "envelope_id": "e1", "type": "events_api",
            "payload": {
                "event": { "type": "app_mention", "user": "UROCKY", "channel": "C123", "ts": "100.1", "text": "<@UBOT> check status" }
            }
        }))
        .unwrap();
    let wakes = wait_for_wake_count(&bridge, 1).await;
    let s1 = SessionId(wakes[0].1.clone());
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s1),
        Some(&RecordedCreateOptions {
            agent: Some("claude-agent-acp".into()),
            model: Some("claude-sonnet-4-6".into()),
            effort: None,
            strict_model: false,
        })
    );

    // 2. Follow-up in thread with `[model:high]` switches effort mid-thread without touching model.
    ws_tx
        .send(json!({
            "envelope_id": "e2", "type": "events_api",
            "payload": {
                "event": { "type": "message", "user": "UROCKY", "channel": "C123", "ts": "100.2", "thread_ts": "100.1", "text": "[model:high] dig deeper" }
            }
        }))
        .unwrap();
    let wakes = wait_for_wake_count(&bridge, 2).await;
    assert_eq!(wakes[1].2, "dig deeper");
    assert_eq!(
        bridge.sent_options.lock().unwrap()[0],
        RecordedSendOptions { session: s1.clone(), model: None, effort: Some("high".into()), strict_model: true }
    );

    // 3. New mention with `[codex/gpt-5.4]` starts an isolated session overriding the configured Claude default.
    ws_tx
        .send(json!({
            "envelope_id": "e3", "type": "events_api",
            "payload": {
                "event": { "type": "app_mention", "user": "UROCKY", "channel": "C123", "ts": "200.1", "text": "<@UBOT> [codex/gpt-5.4] write migration" }
            }
        }))
        .unwrap();
    let wakes = wait_for_wake_count(&bridge, 3).await;
    let s2 = SessionId(wakes[2].1.clone());
    assert_ne!(s2, s1);
    assert_eq!(wakes[2].2, "write migration");
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s2),
        Some(&RecordedCreateOptions {
            agent: Some("codex-acp".into()),
            model: Some("gpt-5.4".into()),
            effort: None,
            strict_model: true,
        })
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn sessions_create_defaults_strict_model_to_true_for_callers() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-strict-default-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("strict-demo");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join(MANIFEST_FILE),
        r#"{
  "id": "strict-demo",
  "name": "Strict Demo",
  "version": "0.1.0",
  "tier": "subprocess",
  "runtime": { "command": ["node", "server.mjs"] },
  "inject": ["sessions.wake"]
}"#,
    )
    .unwrap();
    std::fs::write(
        src.join("server.mjs"),
        r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
const pending = new Map();
let seq = 1;
function hostCall(method, params) {
  return new Promise((resolve, reject) => {
    const id = seq++;
    pending.set(id, { resolve, reject });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
}
rl.on('line', async (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id !== undefined && !msg.method) {
    const e = pending.get(msg.id);
    if (!e) return;
    pending.delete(msg.id);
    if (msg.error) e.reject(new Error(msg.error.message));
    else e.resolve(msg.result);
    return;
  }
  if (msg.method === 'plugin.initialize') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { ready: true } }) + '\n');
  } else if (msg.method === 'plugin.call' && msg.params.method === 'go') {
    const s1 = await hostCall('sessions.create', { prompt: 'default strict', agent: 'missing-agent' });
    const s2 = await hostCall('sessions.create', {
      prompt: 'opt-in fallback',
      agent: 'missing-agent',
      strict_model: false,
    });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { s1: s1.session, s2: s2.session } }) + '\n');
  } else if (msg.method === 'plugin.shutdown') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { ok: true } }) + '\n');
    process.exit(0);
  }
});
"#,
    )
    .unwrap();

    let bridge = Arc::new(FakeBridge::default());
    let (mgr, _shared) = open_manager(&tmp, bridge.clone());
    mgr.add_from_dir(&src).await.unwrap();

    let res = mgr.call_plugin("strict-demo", None, None, "go", json!({})).await.unwrap();
    let s1 = SessionId(res["s1"].as_str().unwrap().to_owned());
    let s2 = SessionId(res["s2"].as_str().unwrap().to_owned());
    {
        let opts = bridge.created_options.lock().unwrap();
        assert!(opts[&s1].strict_model, "omitting strict_model on sessions.create must default to true");
        assert!(!opts[&s2].strict_model, "explicit strict_model: false must be forwarded");
    }

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
