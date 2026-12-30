//! Bundled plugins against stand-ins for the services they reach with a connected account.

use std::path::PathBuf;

use super::{
    forge::{SeenRequests, spawn_mock_bb},
    *,
};

/// A host with bundled plugins whose service answers at `base`, and what that service was asked.
struct Connected {
    tmp: PathBuf,
    base: String,
    seen: SeenRequests,
    conns: Arc<HostConnectors>,
    mgr: Arc<PluginManager>,
}

impl Connected {
    async fn open(name: &str, answers: Vec<(&str, &str, u16, Value)>) -> Connected {
        let tmp = std::env::temp_dir().join(format!("icebow-connected-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let routes = answers
            .into_iter()
            .map(|(method, path, status, body)| (method.to_owned(), path.to_owned(), status, body.to_string()))
            .collect();
        let seen = SeenRequests::default();
        let base = spawn_mock_bb(Arc::new(Mutex::new(routes)), seen.clone()).await;
        let conns = HostConnectors::open(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let mgr = PluginManager::open(&home, Arc::new(FakeBridge::default()), shared, conns.clone()).unwrap();
        Connected { tmp, base, seen, conns, mgr }
    }

    /// Installs the bundled plugin `id`, with `env_key` pointing it at the stand-in.
    async fn install(&self, id: &str, env_key: &str) {
        let dir = self.tmp.join(id);
        builtin::stage(id, &dir).unwrap();
        let path = dir.join(MANIFEST_FILE);
        let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        manifest["runtime"]["env"] = json!({ env_key: self.base });
        std::fs::write(&path, manifest.to_string()).unwrap();
        self.mgr.add_from_dir(&dir).await.unwrap();
    }

    async fn call(&self, plugin: &str, tool: &str, args: Value) -> Result<String> {
        let said = self.mgr.call_tool(&SessionId("w-connected".into()), plugin, tool, args).await?;
        Ok(said["text"].as_str().unwrap_or_default().to_owned())
    }

    async fn close(self) {
        self.mgr.shutdown().await;
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

#[tokio::test]
async fn figma_lists_folders_and_still_takes_a_token_made_for_projects() {
    let refused = json!({ "status": 403, "err": "Invalid scope" });
    let host = Connected::open(
        "figma",
        vec![
            (
                "GET",
                "/v2/teams/1/folders",
                200,
                json!({ "name": "Design", "folders": [{ "id": "10", "name": "App" }] }),
            ),
            ("GET", "/v2/folders/10/files", 200, json!({ "name": "App", "files": [{ "key": "k1", "name": "Home" }] })),
            ("GET", "/v2/teams/2/folders", 403, refused.clone()),
            ("GET", "/v1/teams/2/projects", 200, json!({ "name": "Old", "projects": [{ "id": "20", "name": "Web" }] })),
            ("GET", "/v2/teams/3/folders", 403, refused.clone()),
            ("GET", "/v1/teams/3/projects", 403, json!({ "status": 403, "err": "former path" })),
        ],
    )
    .await;
    host.conns.add_key("figma", "figd_live", Some("ada@acme.com")).unwrap();
    host.install("figma", "FIGMA_API_URL").await;

    let folders = host.call("figma", "get_team_projects", json!({ "team_id": "1" })).await.unwrap();
    assert!(folders.contains("App (10)"), "{folders}");
    let files = host.call("figma", "get_project_files", json!({ "project_id": "10" })).await.unwrap();
    assert!(files.contains("Home (k1)"), "{files}");
    let former = host.call("figma", "get_team_projects", json!({ "team_id": "2" })).await.unwrap();
    assert!(former.contains("Web (20)"), "{former}");
    let err = host.call("figma", "get_team_projects", json!({ "team_id": "3" })).await.unwrap_err().to_string();
    assert!(err.contains("Invalid scope"), "told why the current path was refused: {err}");
    host.close().await;
}

#[tokio::test]
async fn atlassian_sign_in_reaches_the_chosen_site() {
    let host = Connected::open(
        "atlassian-oauth",
        vec![
            ("POST", "/token", 200, json!({ "access_token": "atl_live", "expires_in": 3600 })),
            (
                "GET",
                "/oauth/token/accessible-resources",
                200,
                json!([{ "id": "site-1", "url": "https://acme.atlassian.net", "name": "acme" }]),
            ),
            (
                "GET",
                "/ex/jira/site-1/rest/api/3/issue/ENG-42?fields=summary,status,priority,assignee,description",
                200,
                json!({ "key": "ENG-42", "fields": { "summary": "Rename connectors" } }),
            ),
            (
                "GET",
                "/ex/confluence/site-1/wiki/rest/api/content/search?cql=text%20~%20%22arch%22&limit=15",
                200,
                json!({ "results": [{ "id": "99", "title": "Architecture" }] }),
            ),
        ],
    )
    .await;
    let token_url = format!("{}/token", host.base);
    host.conns.configure_app("atlassian", "client", Some("secret"), None, Some(&token_url)).unwrap();
    let scopes = vec!["read:jira-work".into(), "search:confluence".into()];
    let started = host.conns.start_auth("atlassian", scopes, true, None).await.unwrap();
    host.conns.finish_auth(&started.state, "code", Some("ada@acme.com")).await.unwrap();
    host.install("atlassian", "ATLASSIAN_API_URL").await;

    let issue = host.call("atlassian", "get_issue", json!({ "issue_key": "ENG-42" })).await.unwrap();
    assert!(issue.contains("Rename connectors"), "{issue}");
    let pages = host.call("atlassian", "search_confluence", json!({ "query": "arch" })).await.unwrap();
    assert!(pages.contains("Architecture"), "{pages}");
    host.close().await;
}

#[tokio::test]
async fn atlassian_keys_reach_data_center_under_its_path_and_a_cloud_site_without_one() {
    let host = Connected::open(
        "atlassian-keys",
        vec![
            (
                "GET",
                "/jira/rest/api/2/search?jql=project%20%3D%20ENG&maxResults=20&fields=summary,status,priority,assignee",
                200,
                json!({ "issues": [{ "key": "ENG-7", "fields": { "summary": "On our own server" } }] }),
            ),
            (
                "GET",
                "/jira/rest/api/2/issue/ENG-7?fields=summary,status,priority,assignee,description",
                200,
                json!({ "key": "ENG-7", "fields": { "summary": "On our own server", "description": "Plain words" } }),
            ),
            ("POST", "/jira/rest/api/2/issue", 201, json!({ "key": "ENG-8" })),
            (
                "GET",
                "/rest/api/3/issue/ENG-42?fields=summary,status,priority,assignee,description",
                200,
                json!({ "key": "ENG-42", "fields": { "summary": "In the cloud" } }),
            ),
        ],
    )
    .await;
    let account = host.conns.add_key("atlassian", "dc_pat_only", Some("ada")).unwrap();
    // Makes the plugin take the stand-in, which has no HTTPS, for a site.
    host.install("atlassian", "ATLASSIAN_API_URL").await;
    host.mgr.set_config("atlassian", "site_url", json!(format!("{}/jira", host.base))).await.unwrap();

    let found = host.call("atlassian", "search_issues", json!({ "jql": "project = ENG" })).await.unwrap();
    assert!(found.contains("ENG-7: On our own server"), "{found}");
    let issue = host.call("atlassian", "get_issue", json!({ "issue_key": "ENG-7" })).await.unwrap();
    assert!(issue.contains("Plain words"), "{issue}");
    let asked = json!({ "project_key": "ENG", "summary": "New", "description": "Plain words" });
    let made = host.call("atlassian", "create_issue", asked).await.unwrap();
    assert!(made.contains("ENG-8"), "{made}");
    let sent = host.seen.lock().unwrap().iter().find(|(method, ..)| method == "POST").unwrap().2.clone();
    let sent: Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(sent["fields"]["description"], json!("Plain words"), "version 2 takes text, not a document");

    host.conns.remove_account(&account.id).unwrap();
    host.conns.add_key("atlassian", "ada@acme.com:secret", Some("ada@acme.com")).unwrap();
    host.mgr.set_config("atlassian", "site_url", json!(format!("{}/wiki", host.base))).await.unwrap();
    let issue = host.call("atlassian", "get_issue", json!({ "issue_key": "ENG-42" })).await.unwrap();
    assert!(issue.contains("In the cloud"), "{issue}");
    host.close().await;
}

/// Spawns a single-connection mock WebSocket server that runs `driver` over the accepted stream,
/// returning its `ws://127.0.0.1:<port>` URL.
async fn spawn_mock_ws<F, Fut>(driver: F) -> String
where
    F: FnOnce(tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await
            && let Ok(ws) = tokio_tungstenite::accept_async(stream).await
        {
            driver(ws).await;
        }
    });
    format!("ws://{addr}")
}

#[tokio::test]
async fn discord_gateway_bridge_wakes_authorized_mentions_and_relays_replies_and_approvals() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-gw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let routes = vec![
        ("POST".into(), "/channels/555/messages/901/threads".into(), 200, json!({ "id": "777" }).to_string()),
        ("POST".into(), "/channels/777/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/777/messages".into(), 200, json!({ "id": "902" }).to_string()),
        ("POST".into(), "/channels/777/messages".into(), 200, json!({ "id": "903" }).to_string()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_mock_bb(Arc::new(Mutex::new(routes)), seen.clone()).await;

    let ws_url = spawn_mock_ws(|mut ws| async move {
        let _ =
            ws.send(Message::Text(json!({ "op": 10, "d": { "heartbeat_interval": 30_000 } }).to_string().into())).await;
        // Wait for Identify (op 2).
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
                    "op": 0,
                    "s": 1,
                    "t": "READY",
                    "d": { "user": { "id": "999" }, "session_id": "sess-1", "resume_gateway_url": "" }
                })
                .to_string()
                .into(),
            ))
            .await;
        // Unauthorized user must be ignored.
        let _ = ws
            .send(Message::Text(
                json!({
                    "op": 0,
                    "s": 2,
                    "t": "MESSAGE_CREATE",
                    "d": {
                        "id": "900",
                        "guild_id": "100",
                        "channel_id": "555",
                        "author": { "id": "222", "username": "stranger", "bot": false },
                        "content": "<@999> drop database",
                        "mentions": [{ "id": "999" }]
                    }
                })
                .to_string()
                .into(),
            ))
            .await;
        // Authorized user mention creates a thread and wakes an Icebow session.
        let _ = ws
            .send(Message::Text(
                json!({
                    "op": 0,
                    "s": 3,
                    "t": "MESSAGE_CREATE",
                    "d": {
                        "id": "901",
                        "guild_id": "100",
                        "channel_id": "555",
                        "author": { "id": "111", "username": "rocky", "bot": false },
                        "content": "<@999> [Icebow] Can you fix bugs through this chat?",
                        "mentions": [{ "id": "999" }]
                    }
                })
                .to_string()
                .into(),
            ))
            .await;
        // Keep socket open while plugin finishes hooks.
        tokio::time::sleep(Duration::from_secs(10)).await;
    })
    .await;

    let bridge = Arc::new(FakeBridge::default());
    bridge.host_projects.lock().unwrap().push(json!({ "name": "Icebow", "path": "/tmp/Icebow" }));
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("discord", "discord-bot-token", Some("IcebowBot")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("discord");
    builtin::stage("discord", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["runtime"]["env"] = json!({
        "DISCORD_API_URL": api_base,
        "DISCORD_GATEWAY_URL": ws_url,
        "DISCORD_DEBOUNCE_MS": "40",
        "DISCORD_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();

    // Wait for debounce + session wake.
    let mut woke_session = None;
    for _ in 0..60 {
        let wakes = bridge.wakes.lock().unwrap().clone();
        if let Some((plugin, sid, prompt)) = wakes.first() {
            assert_eq!(plugin, "discord");
            assert_eq!(prompt, "Can you fix bugs through this chat?");
            woke_session = Some(SessionId(sid.clone()));
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let session = woke_session.expect("authorized Discord mention must wake a session");
    assert_eq!(bridge.wakes.lock().unwrap().len(), 1, "unauthorized user must never wake a session");

    // Emit self-origin `session.asked` and `session.turn.after` hooks and verify Discord thread replies.
    mgr.emit_hook(
        "session.asked",
        Some(&session),
        json!({ "title": "Approve git push", "what": "git push origin fix", "origin_plugin": "discord" }),
    );
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 1, "finished": true, "reply": "Yes! I can fix bugs right here in this thread.", "says": "Yes!", "origin_plugin": "discord" }),
    );
    mgr.drain_outbox_once().await;

    let posted = wait_for_posts(&seen, "/channels/777/messages", 2).await;
    assert_eq!(posted.len(), 2, "expected approval notice + full reply in thread: {posted:?}");
    assert!(posted[0].contains("Waiting for your approval in Icebow"), "{}", posted[0]);
    assert!(posted[1].contains("Yes! I can fix bugs right here in this thread."), "{}", posted[1]);

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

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

/// Polls `seen` until at least `want` POST requests to `path` arrive (since hooks ACK immediately
/// and send replies asynchronously), returning their bodies.
async fn wait_for_posts(seen: &SeenRequests, path: &str, want: usize) -> Vec<String> {
    for _ in 0..60 {
        let found: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p, _)| m == "POST" && p == path)
            .map(|(_, _, body)| body.clone())
            .collect();
        if found.len() >= want {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    seen.lock().unwrap().iter().filter(|(m, p, _)| m == "POST" && p == path).map(|(_, _, body)| body.clone()).collect()
}

type ScriptedRoute = (String, String, u16, String);
type ScriptedResponses = Arc<Mutex<std::collections::VecDeque<ScriptedRoute>>>;

/// Mock HTTP server that supports scripted one-shot responses (e.g. HTTP 429) in front of steady
/// fallback routes.
async fn spawn_scripted_http(scripted: ScriptedResponses, fallback: Vec<ScriptedRoute>, seen: SeenRequests) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fallback = Arc::new(fallback);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let scripted = scripted.clone();
            let fallback = fallback.clone();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut got = Vec::new();
                loop {
                    let n = sock.read_buf(&mut got).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&got);
                    let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        let len = head.lines().find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                        });
                        body.len() >= len.unwrap_or(0)
                    });
                    if n == 0 || complete {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&got);
                let first = req.lines().next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let path = parts.next().unwrap_or("").to_owned();
                let body = req.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
                let (status, resp_body) = {
                    let mut q = scripted.lock().unwrap();
                    if let Some(pos) = q.iter().position(|(m, p, _, _)| m == &method && p == &path) {
                        let (_, _, s, b) = q.remove(pos).unwrap();
                        (s, b)
                    } else {
                        fallback
                            .iter()
                            .find(|(m, p, _, _)| m == &method && p == &path)
                            .map(|(_, _, s, b)| (*s, b.clone()))
                            .unwrap_or((404, r#"{"message":"Not Found"}"#.to_owned()))
                    }
                };
                if status != 429 {
                    seen.lock().unwrap().push((method, path, body));
                }
                let retry_hdr = if status == 429 { "Retry-After: 0.05\r\n" } else { "" };
                let raw = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n{retry_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = sock.write_all(raw.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn discord_bridge_hardening_fixes_leaks_429_chunks_failed_turns_mentions_tags_and_questions() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-hardening-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    // Script one HTTP 429 on the 2nd chunk posted to thread 777 so we verify retry_after backoff.
    let scripted = Arc::new(Mutex::new(std::collections::VecDeque::from([
        ("POST".into(), "/channels/777/messages".into(), 200, json!({ "id": "m1" }).to_string()),
        ("POST".into(), "/channels/777/messages".into(), 429, json!({ "retry_after": 0.05 }).to_string()),
    ])));
    let fallback = vec![
        ("POST".into(), "/channels/555/messages/901/threads".into(), 200, json!({ "id": "777" }).to_string()),
        ("POST".into(), "/channels/777/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/555/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/777/messages".into(), 200, json!({ "id": "m-ok" }).to_string()),
        ("POST".into(), "/channels/555/messages".into(), 200, json!({ "id": "m-555" }).to_string()),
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
                    "d": { "user": { "id": "999" }, "session_id": "sess-h", "resume_gateway_url": "" }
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
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("discord", "discord-bot-token", Some("IcebowBot")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("discord");
    builtin::stage("discord", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["runtime"]["env"] = json!({
        "DISCORD_API_URL": api_base,
        "DISCORD_GATEWAY_URL": ws_url,
        "DISCORD_DEBOUNCE_MS": "30",
        "DISCORD_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config("discord", "allowed_channels", json!("555")).await.unwrap();
    mgr.set_config("discord", "default_project", json!("Icebow")).await.unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();

    // 1. Trigger a thread-bound session and verify unknown `[WIP]` tag is preserved & default_project applies.
    ws_tx
        .send(json!({
            "op": 0, "s": 2, "t": "MESSAGE_CREATE",
            "d": {
                "id": "901", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "<@999> [WIP] tidy up",
                "mentions": [{ "id": "999" }]
            }
        }))
        .unwrap();

    let mut session = None;
    for _ in 0..60 {
        if let Some((_, sid, prompt)) = bridge.wakes.lock().unwrap().first().cloned() {
            assert_eq!(prompt, "[WIP] tidy up", "unknown [WIP] tag must not be stripped");
            let sid = SessionId(sid);
            assert_eq!(
                bridge.created_folders.lock().unwrap().get(&sid).cloned(),
                Some(vec!["/tmp/Icebow".to_owned()]),
                "unknown [WIP] tag must still fall back to default_project"
            );
            session = Some(sid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let session = session.expect("mention must wake a session");

    // 2. Fix 1: human-typed Icebow turn (`origin_plugin: null`) must NEVER leak to Discord.
    mgr.set_session_turn_origin(&session, Some("discord"));
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 1, "finished": true, "reply": "SECRET HUMAN TURN", "origin_plugin": Value::Null }),
    );
    mgr.drain_outbox_once().await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        seen.lock().unwrap().iter().all(|(_, p, _)| p != "/channels/777/messages"),
        "human turn must not leak to Discord: {:?}",
        seen.lock().unwrap()
    );

    // 3. Fix 3: long >4500-char reply with 429 on chunk 2 delivers ALL 3 chunks with `allowed_mentions: { parse: [] }`.
    let long_reply = format!("@everyone {}\n\n{}\n\n{}", "A".repeat(1600), "B".repeat(1600), "C".repeat(1600));
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 2, "finished": true, "reply": long_reply, "origin_plugin": "discord" }),
    );
    mgr.drain_outbox_once().await;
    let chunks = wait_for_posts(&seen, "/channels/777/messages", 3).await;
    assert_eq!(chunks.len(), 3, "all 3 chunks must arrive after 429 retry: {chunks:?}");
    for raw in &chunks {
        let parsed: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed["allowed_mentions"], json!({ "parse": [] }), "must disable pings: {raw}");
    }
    assert!(chunks[0].contains("AAAA") && chunks[1].contains("BBBB") && chunks[2].contains("CCCC"));

    // 4. Fix 4: failed turn (`finished: false`) must NEVER repost turn 1's `sessions.last_reply`.
    bridge
        .session_last_replies
        .lock()
        .unwrap()
        .insert(session.clone(), json!({ "session": session.0, "turn": 2, "reply": "OLD TURN 2 ANSWER" }));
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 3, "finished": false, "reply": "", "says": "Timed out", "origin_plugin": "discord" }),
    );
    mgr.drain_outbox_once().await;
    let after_fail = wait_for_posts(&seen, "/channels/777/messages", 4).await;
    assert!(after_fail[3].contains("Session paused: Timed out"), "{}", after_fail[3]);
    assert!(!after_fail[3].contains("OLD TURN 2 ANSWER"), "{}", after_fail[3]);

    // 5. Should fix: `session.asked` with `question_items` posts choices and chat reply answers via `sessions.reply_question`.
    *bridge.answer_questions.lock().unwrap() = true;
    mgr.emit_hook(
        "session.asked",
        Some(&session),
        json!({
            "title": "Choose branch",
            "question_items": [{ "id": "q1", "header": "Branch", "text": "Which target?", "options": [{ "value": "main", "name": "Main" }, { "value": "dev", "name": "Dev" }] }],
            "origin_plugin": "discord",
        }),
    );
    mgr.drain_outbox_once().await;
    let after_q = wait_for_posts(&seen, "/channels/777/messages", 5).await;
    assert!(after_q[4].contains("Icebow has a question for you") && after_q[4].contains("1. Main"), "{}", after_q[4]);

    let wakes_before_q = bridge.wakes.lock().unwrap().len();
    ws_tx
        .send(json!({
            "op": 0, "s": 3, "t": "MESSAGE_CREATE",
            "d": {
                "id": "902", "guild_id": "100", "channel_id": "777",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "1",
                "mentions": []
            }
        }))
        .unwrap();
    let mut answered = false;
    for _ in 0..40 {
        if !bridge.question_replies.lock().unwrap().is_empty() {
            answered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(answered, "thread reply must call sessions.reply_question");
    assert_eq!(bridge.question_replies.lock().unwrap()[0], ("discord".into(), session.0.clone(), "1".into()));
    assert_eq!(bridge.wakes.lock().unwrap().len(), wakes_before_q, "answering question must not queue a new turn");
    *bridge.answer_questions.lock().unwrap() = false;

    // 6. Should fix: `allowed_channels` restricts `post_message` tool calls too.
    let err = mgr
        .call_tool(&session, "discord", "post_message", json!({ "channel_id": "888", "content": "nope" }))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("Allowed channel IDs"), "{err}");
    let ok = mgr
        .call_tool(&session, "discord", "post_message", json!({ "channel_id": "555", "content": "@everyone hi" }))
        .await
        .unwrap();
    assert!(ok["text"].as_str().unwrap_or("").contains("555"), "{ok}");

    // 7. Should fix: `create_threads: false` never binds the whole guild channel to non-mentioned chatter,
    // and concurrent messages sent while `sessions.create` is in flight create only ONE session.
    mgr.set_config("discord", "create_threads", json!(false)).await.unwrap();
    *bridge.create_delay_ms.lock().unwrap() = 180;
    let wakes_before_race = bridge.wakes.lock().unwrap().len();
    let created_before_race = bridge.created_folders.lock().unwrap().len();
    ws_tx
        .send(json!({
            "op": 0, "s": 4, "t": "MESSAGE_CREATE",
            "d": {
                "id": "903", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "<@999> first part",
                "mentions": [{ "id": "999" }]
            }
        }))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(75)).await;
    // Second mention arrives while flush #1 is sleeping inside `sessions.create`.
    ws_tx
        .send(json!({
            "op": 0, "s": 5, "t": "MESSAGE_CREATE",
            "d": {
                "id": "904", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "<@999> second part",
                "mentions": [{ "id": "999" }]
            }
        }))
        .unwrap();
    for _ in 0..60 {
        let joined: String = bridge.wakes.lock().unwrap()[wakes_before_race..]
            .iter()
            .map(|w| w.2.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if joined.contains("first part") && joined.contains("second part") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let race_wakes: Vec<_> = bridge.wakes.lock().unwrap()[wakes_before_race..].to_vec();
    assert!(!race_wakes.is_empty(), "expected wakes for concurrent mentions");
    assert!(
        race_wakes.iter().all(|w| w.1 == race_wakes[0].1),
        "second message during create must reuse the same session: {race_wakes:?}"
    );
    assert_eq!(
        bridge.created_folders.lock().unwrap().len(),
        created_before_race + 1,
        "concurrent mentions must create exactly one session"
    );
    *bridge.create_delay_ms.lock().unwrap() = 0;

    // Non-mentioned casual chatter in channel 555 must be ignored even though channel 555 is bound (`isThread: false`).
    let wakes_before_chatter = bridge.wakes.lock().unwrap().len();
    ws_tx
        .send(json!({
            "op": 0, "s": 6, "t": "MESSAGE_CREATE",
            "d": {
                "id": "905", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "hey Dana, lunch at 1?",
                "mentions": []
            }
        }))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        bridge.wakes.lock().unwrap().len(),
        wakes_before_chatter,
        "create_threads=false must never capture non-mentioned guild messages"
    );

    // 8. Fix 1 (part 2): turning `listen_enabled` off suppresses relay even for Discord-origin turns.
    mgr.set_config("discord", "listen_enabled", json!(false)).await.unwrap();
    let count_before_off = seen.lock().unwrap().iter().filter(|(_, p, _)| p == "/channels/777/messages").count();
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 4, "finished": true, "reply": "SHOULD NOT POST WHILE OFF", "origin_plugin": "discord" }),
    );
    mgr.drain_outbox_once().await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let count_after_off = seen.lock().unwrap().iter().filter(|(_, p, _)| p == "/channels/777/messages").count();
    assert_eq!(count_after_off, count_before_off, "turning listening off must stop all outbound relays");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn discord_oauth_token_surfaces_trouble_when_listening_enabled() {
    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-oauth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let routes = vec![(
        "POST".into(),
        "/oauth2/token".into(),
        200,
        json!({ "access_token": "oauth-tok", "expires_in": 3600 }).to_string(),
    )];
    let seen = SeenRequests::default();
    let api_base = spawn_mock_bb(Arc::new(Mutex::new(routes)), seen).await;

    let conns = HostConnectors::open(&home).unwrap();
    let token_url = format!("{api_base}/oauth2/token");
    conns.configure_app("discord", "cid", Some("csec"), None, Some(&token_url)).unwrap();
    let started = conns.start_auth("discord", vec!["identify".into()], true, None).await.unwrap();
    conns.finish_auth(&started.state, "code", Some("rocky")).await.unwrap();

    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, Arc::new(FakeBridge::default()), shared, conns).unwrap();
    let dir = tmp.join("discord");
    builtin::stage("discord", &dir).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();

    let mut trouble = None;
    for _ in 0..40 {
        if let Some(t) = mgr.summary_of("discord").map(|s| s.trouble)
            && t.contains("Bot token")
        {
            trouble = Some(t);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(trouble.is_some(), "OAuth Discord connection must report a clear Bot token error in trouble");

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
    mgr.set_session_turn_origin(&session, Some("slack"));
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

    // 1. Plain mention uses configured `reply_model` with non-strict fallback (`strict_model: false`).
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

    // 2. Combined `[project] [agent/model/effort]` overrides both project and model strictly.
    send_mention(3, "102", "<@999> [Icebow] [claude/opus/high] review auth flow");
    let wakes = wait_for_wake_count(&bridge, 2).await;
    let s2 = SessionId(wakes[1].1.clone());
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

    // 4. `[claude/high]` inherits the configured model (`claude-sonnet-4-6`) while overriding effort.
    send_mention(5, "104", "<@999> [claude/high] trace deadlock");
    let wakes = wait_for_wake_count(&bridge, 4).await;
    let s4 = SessionId(wakes[3].1.clone());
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

    // 5. Bare `[Codex]` subject tag is NOT hijacked as an agent override (only `[agent:codex]` or `[codex/...]`).
    send_mention(6, "105", "<@999> [Codex] is failing in CI, why?");
    let wakes = wait_for_wake_count(&bridge, 5).await;
    let s5 = SessionId(wakes[4].1.clone());
    assert_eq!(wakes[4].2, "[Codex] is failing in CI, why?");
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s5),
        Some(&RecordedCreateOptions {
            agent: Some("claude-agent-acp".into()),
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("medium".into()),
            strict_model: false,
        })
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
    *bridge.host_agents.lock().unwrap() = Some(sample_bridge_agents());
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("discord", "discord-bot-token", Some("IcebowBot")).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, conns).unwrap();

    let dir = tmp.join("discord");
    builtin::stage("discord", &dir).unwrap();
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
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

    // 2. `[model:default]` resets configured `reply_model` back to host default.
    send_mention(3, "302", "<@999> [model:default] quick question");
    let wakes = wait_for_wake_count(&bridge, 2).await;
    let s2 = SessionId(wakes[1].1.clone());
    assert_eq!(wakes[1].2, "quick question");
    assert_eq!(
        bridge.created_options.lock().unwrap().get(&s2),
        Some(&RecordedCreateOptions { agent: None, model: None, effort: None, strict_model: true })
    );

    // 3. Bare effort-like tag `[high]` stays verbatim in prompt.
    send_mention(4, "303", "<@999> [high] fix login regression");
    let wakes = wait_for_wake_count(&bridge, 3).await;
    assert_eq!(wakes[2].2, "[high] fix login regression");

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

    // 1. Default configured `reply_model` applied on new mention.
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
        RecordedSendOptions { session: s1, model: None, effort: Some("high".into()), strict_model: true }
    );

    // 3. New mention with `[codex/gpt-5.4]` overrides configured Claude default.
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
