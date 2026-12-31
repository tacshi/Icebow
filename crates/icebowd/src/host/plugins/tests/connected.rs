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
        manifest["permissions"]["network"] = json!(["*"]);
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
pub(super) async fn spawn_mock_ws<F, Fut>(driver: F) -> String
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
    manifest["permissions"]["network"] = json!(["*"]);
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

    // These hooks do not say which thread they are for, so the session must be bound to it by then.
    // It types there once as the message comes in, and again right after it is bound.
    assert_eq!(wait_for_posts(&seen, "/channels/777/typing", 2).await.len(), 2, "the session is never bound");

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

/// Polls `seen` until at least `want` POST requests to `path` arrive (since hooks ACK immediately
/// and send replies asynchronously), returning their bodies.
pub(super) async fn wait_for_posts(seen: &SeenRequests, path: &str, want: usize) -> Vec<String> {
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

pub(super) type ScriptedRoute = (String, String, u16, String);
pub(super) type ScriptedResponses = Arc<Mutex<std::collections::VecDeque<ScriptedRoute>>>;

/// Mock HTTP server that supports scripted one-shot responses (e.g. HTTP 429) in front of steady
/// fallback routes.
pub(super) async fn spawn_scripted_http(
    scripted: ScriptedResponses,
    fallback: Vec<ScriptedRoute>,
    seen: SeenRequests,
) -> String {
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
    manifest["permissions"]["network"] = json!(["*"]);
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
    mgr.set_session_turn_origin(&session, Some(1), Some("discord"), None);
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
    let manifest_path = dir.join(MANIFEST_FILE);
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["permissions"]["network"] = json!(["*"]);
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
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
async fn discord_muse_hybrid_combines_general_chats_and_isolates_project_mentions() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-muse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let scripted = Arc::new(Mutex::new(std::collections::VecDeque::from([
        ("POST".into(), "/channels/555/messages/901/threads".into(), 200, json!({ "id": "701" }).to_string()),
        ("POST".into(), "/channels/555/messages/902/threads".into(), 200, json!({ "id": "702" }).to_string()),
        ("POST".into(), "/channels/555/messages/903/threads".into(), 200, json!({ "id": "703" }).to_string()),
    ])));
    let fallback = vec![
        ("GET".into(), "/gateway/bot".into(), 200, json!({ "url": "wss://unused.invalid" }).to_string()),
        ("POST".into(), "/channels/701/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/702/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/703/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/701/messages".into(), 200, json!({ "id": "m1" }).to_string()),
        ("POST".into(), "/channels/702/messages".into(), 200, json!({ "id": "m2" }).to_string()),
        ("POST".into(), "/channels/703/messages".into(), 200, json!({ "id": "m3" }).to_string()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_scripted_http(scripted, fallback, seen.clone()).await;

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let _ =
            ws.send(Message::Text(json!({ "op": 10, "d": { "heartbeat_interval": 60000 } }).to_string().into())).await;
        let _ = ws.next().await;
        let _ = ws
            .send(Message::Text(
                json!({ "op": 0, "s": 1, "t": "READY", "d": { "session_id": "s1", "user": { "id": "999" } } })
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
    conns.add_key("discord", "bot-secret", Some("IcebowBot")).unwrap();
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
        "DISCORD_DEBOUNCE_MS": "30",
        "DISCORD_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();

    // 1. First general mention (no default_project) creates the persistent main Discord session.
    ws_tx
        .send(json!({
            "op": 0, "s": 2, "t": "MESSAGE_CREATE",
            "d": {
                "id": "901", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "<@999> Can you hear me?",
                "mentions": [{ "id": "999" }]
            }
        }))
        .unwrap();
    for _ in 0..60 {
        if !bridge.wakes.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let first_sid = bridge.wakes.lock().unwrap()[0].1.clone();
    assert_eq!(bridge.wakes.lock().unwrap()[0].2, "Can you hear me?");

    // 2. Second general mention in a DIFFERENT thread reuses the SAME main Discord session.
    ws_tx
        .send(json!({
            "op": 0, "s": 3, "t": "MESSAGE_CREATE",
            "d": {
                "id": "902", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "<@999> Can you fix bugs from my mention?",
                "mentions": [{ "id": "999" }]
            }
        }))
        .unwrap();
    for _ in 0..60 {
        if bridge.wakes.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        bridge.wakes.lock().unwrap()[1].1,
        first_sid,
        "second general mention must reuse the same persistent Discord main session"
    );

    // Reply for turn 1 goes to thread 701; reply for turn 2 goes to thread 702 via per-turn `origin_meta`.
    let meta1 = bridge.wake_metas.lock().unwrap()[0].2.clone().expect("turn 1 must pass origin_meta");
    let meta2 = bridge.wake_metas.lock().unwrap()[1].2.clone().expect("turn 2 must pass origin_meta");
    assert_eq!(meta1["channelId"], "701");
    assert_eq!(meta2["channelId"], "702");

    let main_session = SessionId(first_sid.clone());
    mgr.emit_hook(
        "session.turn.after",
        Some(&main_session),
        json!({ "turn": 1, "finished": true, "reply": "Reply one", "origin_plugin": "discord", "origin_meta": meta1 }),
    );
    mgr.emit_hook(
        "session.turn.after",
        Some(&main_session),
        json!({ "turn": 2, "finished": true, "reply": "Reply two", "origin_plugin": "discord", "origin_meta": meta2 }),
    );
    mgr.drain_outbox_once().await;
    let p1 = wait_for_posts(&seen, "/channels/701/messages", 1).await;
    let p2 = wait_for_posts(&seen, "/channels/702/messages", 1).await;
    assert!(p1[0].contains("Reply one"), "{p1:?}");
    assert!(p2[0].contains("Reply two"), "{p2:?}");

    // 3. Explicit `[Icebow]` mention spawns an isolated project side-chat session.
    ws_tx
        .send(json!({
            "op": 0, "s": 4, "t": "MESSAGE_CREATE",
            "d": {
                "id": "903", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "<@999> [Icebow] Fix Safari OAuth",
                "mentions": [{ "id": "999" }]
            }
        }))
        .unwrap();
    for _ in 0..60 {
        if bridge.wakes.lock().unwrap().len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let project_sid = bridge.wakes.lock().unwrap()[2].1.clone();
    assert_ne!(project_sid, first_sid, "[project] mention must start an isolated project session");
    assert_eq!(bridge.wakes.lock().unwrap()[2].2, "Fix Safari OAuth");
    assert_eq!(
        bridge.created_folders.lock().unwrap().get(&SessionId(project_sid)).cloned(),
        Some(vec!["/tmp/Icebow".to_owned()])
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn discord_muse_routing_handles_withdrawn_message_self_wake_and_cross_thread_question() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-routing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let scripted = Arc::new(Mutex::new(std::collections::VecDeque::from([
        ("POST".into(), "/channels/555/messages/901/threads".into(), 200, json!({ "id": "701" }).to_string()),
        ("POST".into(), "/channels/555/messages/902/threads".into(), 200, json!({ "id": "702" }).to_string()),
        ("POST".into(), "/channels/555/messages/903/threads".into(), 200, json!({ "id": "703" }).to_string()),
        ("POST".into(), "/channels/555/messages/904/threads".into(), 200, json!({ "id": "704" }).to_string()),
    ])));
    let fallback = vec![
        ("GET".into(), "/gateway/bot".into(), 200, json!({ "url": "wss://unused.invalid" }).to_string()),
        ("POST".into(), "/channels/701/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/702/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/703/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/704/typing".into(), 204, String::new()),
        ("POST".into(), "/channels/701/messages".into(), 200, json!({ "id": "m1" }).to_string()),
        ("POST".into(), "/channels/702/messages".into(), 200, json!({ "id": "m2" }).to_string()),
        ("POST".into(), "/channels/703/messages".into(), 200, json!({ "id": "m3" }).to_string()),
        ("POST".into(), "/channels/704/messages".into(), 200, json!({ "id": "m4" }).to_string()),
    ];
    let seen = SeenRequests::default();
    let api_base = spawn_scripted_http(scripted, fallback, seen.clone()).await;

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let _ =
            ws.send(Message::Text(json!({ "op": 10, "d": { "heartbeat_interval": 60000 } }).to_string().into())).await;
        let _ = ws.next().await;
        let _ = ws
            .send(Message::Text(
                json!({ "op": 0, "s": 1, "t": "READY", "d": { "session_id": "s1", "user": { "id": "999" } } })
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
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("discord", "bot-secret", Some("IcebowBot")).unwrap();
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
        "DISCORD_DEBOUNCE_MS": "30",
        "DISCORD_PACE_MS": "0",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();

    // Send 3 messages across 3 different threads (701, 702, 703) sharing the persistent main chat.
    for (seq, msg_id, body) in [(2, "901", "From 701"), (3, "902", "Withdrawn from 702"), (4, "903", "From 703")] {
        ws_tx
            .send(json!({
                "op": 0, "s": seq, "t": "MESSAGE_CREATE",
                "d": {
                    "id": msg_id, "guild_id": "100", "channel_id": "555",
                    "author": { "id": "111", "username": "rocky", "bot": false },
                    "content": format!("<@999> {body}"),
                    "mentions": [{ "id": "999" }]
                }
            }))
            .unwrap();
        let want = (seq - 1) as usize;
        for _ in 0..60 {
            if bridge.wakes.lock().unwrap().len() >= want {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    let main_sid = bridge.wakes.lock().unwrap()[0].1.clone();
    let main_session = SessionId(main_sid.clone());
    let meta701 = bridge.wake_metas.lock().unwrap()[0].2.clone().unwrap();
    let meta703 = bridge.wake_metas.lock().unwrap()[2].2.clone().unwrap();
    assert_eq!(meta701["channelId"], "701");
    assert_eq!(bridge.wake_metas.lock().unwrap()[1].2.as_ref().unwrap()["channelId"], "702");
    assert_eq!(meta703["channelId"], "703");

    // Case 1: Message from 702 is withdrawn in Icebow, so only turns for 701 and 703 finish.
    // Reply for 703 MUST land in 703 (never shifted onto 702).
    mgr.emit_hook(
        "session.turn.after",
        Some(&main_session),
        json!({ "turn": 1, "finished": true, "reply": "Answer 701", "origin_plugin": "discord", "origin_meta": meta701 }),
    );
    mgr.emit_hook(
        "session.turn.after",
        Some(&main_session),
        json!({ "turn": 2, "finished": true, "reply": "Answer 703", "origin_plugin": "discord", "origin_meta": meta703 }),
    );
    mgr.drain_outbox_once().await;
    let p701 = wait_for_posts(&seen, "/channels/701/messages", 1).await;
    let p703 = wait_for_posts(&seen, "/channels/703/messages", 1).await;
    assert!(p701[0].contains("Answer 701"), "{p701:?}");
    assert!(p703[0].contains("Answer 703"), "{p703:?}");
    assert!(
        seen.lock().unwrap().iter().all(|(_, path, _)| path != "/channels/702/messages"),
        "withdrawn thread 702 must receive no reply"
    );

    // Case 2: A self-woken turn (`origin_plugin: null`) fires before thread 704's turn ends.
    // Thread 704 must still get its own reply intact.
    ws_tx
        .send(json!({
            "op": 0, "s": 5, "t": "MESSAGE_CREATE",
            "d": {
                "id": "904", "guild_id": "100", "channel_id": "555",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "<@999> From 704",
                "mentions": [{ "id": "999" }]
            }
        }))
        .unwrap();
    for _ in 0..60 {
        if bridge.wakes.lock().unwrap().len() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let meta704 = bridge.wake_metas.lock().unwrap()[3].2.clone().unwrap();
    assert_eq!(meta704["channelId"], "704");
    mgr.emit_hook(
        "session.turn.after",
        Some(&main_session),
        json!({ "turn": 3, "finished": true, "reply": "Background self-wake", "origin_plugin": Value::Null, "origin_meta": Value::Null }),
    );
    mgr.emit_hook(
        "session.turn.after",
        Some(&main_session),
        json!({ "turn": 4, "finished": true, "reply": "Answer 704", "origin_plugin": "discord", "origin_meta": meta704 }),
    );
    mgr.drain_outbox_once().await;
    let p704 = wait_for_posts(&seen, "/channels/704/messages", 1).await;
    assert!(p704[0].contains("Answer 704"), "{p704:?}");
    assert!(!p704[0].contains("Background self-wake"), "{p704:?}");

    // Case 3: Question opened in thread 701. A message in thread 702 MUST NOT answer it (must
    // queue via `sessions.send` with `origin_meta.channelId == "702"`). Then a reply in thread 701
    // MUST answer it via `sessions.reply_question`.
    *bridge.answer_questions.lock().unwrap() = true;
    mgr.emit_hook(
        "session.asked",
        Some(&main_session),
        json!({
            "request_id": "req-q1",
            "title": "Choose branch",
            "question_items": [{ "id": "q1", "header": "Branch", "text": "Which target?", "options": [{ "value": "main", "name": "Main" }] }],
            "origin_plugin": "discord",
            "origin_meta": meta701,
        }),
    );
    mgr.drain_outbox_once().await;
    let q_posts = wait_for_posts(&seen, "/channels/701/messages", 2).await;
    assert!(q_posts[1].contains("Icebow has a question for you"), "{q_posts:?}");

    let wakes_before = bridge.wakes.lock().unwrap().len();
    ws_tx
        .send(json!({
            "op": 0, "s": 6, "t": "MESSAGE_CREATE",
            "d": {
                "id": "905", "guild_id": "100", "channel_id": "702",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "Unrelated follow-up in 702",
                "mentions": []
            }
        }))
        .unwrap();
    for _ in 0..60 {
        if bridge.wakes.lock().unwrap().len() > wakes_before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        bridge.question_replies.lock().unwrap().is_empty(),
        "message in thread 702 must NOT answer question posted in thread 701"
    );
    assert_eq!(bridge.wakes.lock().unwrap().len(), wakes_before + 1);
    assert_eq!(bridge.wakes.lock().unwrap()[wakes_before].2, "Unrelated follow-up in 702");
    assert_eq!(bridge.wake_metas.lock().unwrap()[wakes_before].2.as_ref().unwrap()["channelId"], "702");

    let wakes_after_702 = bridge.wakes.lock().unwrap().len();
    ws_tx
        .send(json!({
            "op": 0, "s": 7, "t": "MESSAGE_CREATE",
            "d": {
                "id": "906", "guild_id": "100", "channel_id": "701",
                "author": { "id": "111", "username": "rocky", "bot": false },
                "content": "1",
                "mentions": []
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
    assert!(answered, "reply in thread 701 must answer the question posted in thread 701");
    assert_eq!(bridge.question_replies.lock().unwrap()[0], ("discord".into(), main_sid, "1".into()));
    assert_eq!(bridge.wakes.lock().unwrap().len(), wakes_after_702);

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

/// A message of a stand-in Discord channel: its id and its words.
type Posted = (String, String);

/// The messages of a stand-in Discord channel as they stand, from what it was asked.
fn discord_messages(seen: &SeenRequests, channel: &str) -> Vec<Posted> {
    let path = format!("/channels/{channel}/messages");
    let mut messages: Vec<Posted> = Vec::new();
    let mut posted = 0;
    for (method, at, body) in seen.lock().unwrap().iter() {
        let content = || {
            let body: Value = serde_json::from_str(body).unwrap();
            assert_eq!(body["allowed_mentions"], json!({ "parse": [] }), "nobody is pinged: {body}");
            body["content"].as_str().unwrap().to_owned()
        };
        if method == "POST" && *at == path {
            posted += 1;
            messages.push((format!("m{posted}"), content()));
        } else if let Some(id) = at.strip_prefix(&format!("{path}/")) {
            let known = messages.iter().position(|(known, _)| known == id).expect("only what was posted changes");
            match method.as_str() {
                "PATCH" => messages[known].1 = content(),
                "DELETE" => drop(messages.remove(known)),
                _ => {}
            }
        }
    }
    messages
}

#[tokio::test]
async fn discord_shows_the_steps_of_its_own_turns_in_one_message_until_the_reply() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-connected-discord-steps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let messages = "/channels/777/messages";
    let mut routes: Vec<ScriptedRoute> = vec![
        ("POST".into(), "/channels/555/messages/901/threads".into(), 200, json!({ "id": "777" }).to_string()),
        ("POST".into(), "/channels/777/typing".into(), 200, "{}".into()),
    ];
    for at in 1..=9 {
        routes.push(("PATCH".into(), format!("{messages}/m{at}"), 200, "{}".into()));
        routes.push(("DELETE".into(), format!("{messages}/m{at}"), 200, "{}".into()));
    }
    let ids = (1..=9).map(|at| ("POST".into(), messages.into(), 200, json!({ "id": format!("m{at}") }).to_string()));
    let seen = SeenRequests::default();
    let api_base = spawn_scripted_http(Arc::new(Mutex::new(ids.collect())), routes, seen.clone()).await;

    let (says, mut said) = tokio::sync::mpsc::unbounded_channel::<(&str, &str, &str)>();
    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let hello = json!({ "op": 10, "d": { "heartbeat_interval": 60_000 } });
        let ready = json!({ "op": 0, "s": 1, "t": "READY", "d": { "session_id": "s1", "user": { "id": "999" } } });
        let _ = ws.send(Message::Text(hello.to_string().into())).await;
        let _ = ws.next().await;
        let _ = ws.send(Message::Text(ready.to_string().into())).await;
        while let Some((id, channel, content)) = said.recv().await {
            let message = json!({
                "op": 0, "s": 2, "t": "MESSAGE_CREATE",
                "d": {
                    "id": id, "guild_id": "100", "channel_id": channel, "content": content,
                    "author": { "id": "111", "username": "rocky", "bot": false }, "mentions": [{ "id": "999" }]
                }
            });
            let _ = ws.send(Message::Text(message.to_string().into())).await;
        }
    })
    .await;
    says.send(("901", "555", "<@999> tidy up")).unwrap();

    let bridge = Arc::new(FakeBridge::default());
    let conns = HostConnectors::open(&home).unwrap();
    conns.add_key("discord", "bot-secret", Some("IcebowBot")).unwrap();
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
        "DISCORD_DEBOUNCE_MS": "30",
        "DISCORD_PACE_MS": "0",
        "DISCORD_STEPS_MS": "150",
    });
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    mgr.add_from_dir(&dir).await.unwrap();

    // The turn that the mention begins is under way before the plugin first looks.
    let session = SessionId("w100".into());
    let turn = |number: u64, state: &str, by: Option<&str>, steps: &[(&str, &str)]| {
        json!({
            "number": number, "state": state, "since_ms": 1_700_000_000_000_u64, "busy": null, "total": steps.len(),
            "steps": steps.iter().map(|(text, status)| json!({ "text": text, "status": status })).collect::<Vec<_>>(),
            "origin_plugin": by, "origin_meta": by.map(|_| json!({ "channelId": "777", "isThread": true })),
        })
    };
    let stands = |now: Value| {
        bridge.session_turns.lock().unwrap().entry(session.clone()).or_default().push(now);
        mgr.steps_changed(&session);
    };
    let looks = async |more: usize| {
        let asked = || bridge.steps_asked.load(std::sync::atomic::Ordering::SeqCst);
        let until = asked() + more;
        for _ in 0..500 {
            if asked() >= until {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the plugin stopped looking at the steps");
    };
    let shows = async |what: &str, right: &dyn Fn(&[Posted]) -> bool| {
        for _ in 0..100 {
            if right(&discord_messages(&seen, "777")) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{what}: {:#?}", discord_messages(&seen, "777"));
    };

    stands(turn(1, "running", None, &[("Typed in the app", "running")]));
    mgr.set_config("discord", "allowed_user_ids", json!("111")).await.unwrap();
    mgr.set_config("discord", "listen_enabled", json!(true)).await.unwrap();
    looks(1).await;
    // Live steps does not poll while nothing changes.
    let asked_once = bridge.steps_asked.load(std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(bridge.steps_asked.load(std::sync::atomic::Ordering::SeqCst), asked_once, "must follow, not poll");
    assert_eq!(bridge.wakes.lock().unwrap()[0].1, session.0);
    assert_eq!(discord_messages(&seen, "777"), vec![], "what others began in the session is not shown");

    stands(turn(1, "running", Some("discord"), &[("Check git status", "done"), ("Read my_file.rs", "running")]));
    let first = "**Working** \u{b7} 2 steps \u{b7} started <t:1700000000:R>\n-# \u{2713} Check git status\n\u{25b8} Read my\\_file.rs";
    shows("the steps so far", &|all| all == [("m1".to_owned(), first.to_owned())]).await;

    let many: Vec<String> = (1..=11).map(|at| format!("Step {at}")).collect();
    let many: Vec<(&str, &str)> = many.iter().map(|text| (text.as_str(), "done")).collect();
    stands(turn(1, "running", Some("discord"), &many));
    shows("the last steps, in the same message", &|all| {
        all.len() == 1
            && all[0].1.contains("11 steps")
            && all[0].1.contains("-# \u{2026} 3 earlier\n-# \u{2713} Step 4\n")
    })
    .await;

    // What the agent asks is not left under steps that say it is working.
    let asks = async |what: &str| {
        mgr.emit_hook("session.asked", Some(&session), json!({ "title": what, "origin_plugin": "discord" }));
        mgr.drain_outbox_once().await;
    };
    stands(turn(1, "waiting", Some("discord"), &many));
    asks("Approve push").await;
    shows("only the question", &|all| all.len() == 1 && all[0].1.contains("Approve push")).await;
    stands(turn(1, "running", Some("discord"), &many));
    shows("the steps under the question", &|all| all.len() == 2 && all[1].1.starts_with("**Working**")).await;
    // Not even when it is answered before the plugin looks again.
    asks("Approve tag").await;
    shows("the steps under the next question", &|all| {
        all.len() == 3 && all[1].1.contains("Approve tag") && all[2].1.starts_with("**Working**")
    })
    .await;

    // A message that waited begins the next turn before the plugin hears that this one ended.
    stands(turn(2, "running", Some("discord"), &[("Look again", "running")]));
    looks(1).await;
    mgr.emit_hook(
        "session.turn.after",
        Some(&session),
        json!({ "turn": 1, "finished": true, "reply": "All tidy.", "origin_plugin": "discord" }),
    );
    mgr.drain_outbox_once().await;
    shows("each turn's steps over its own reply", &|all| {
        all.len() == 5
            && all[2].1.starts_with("-# Worked for ")
            && all[2].1.ends_with(" \u{b7} 11 steps")
            && all[3].1 == "All tidy."
            && all[4].1.starts_with("**Working** \u{b7} 1 step ")
    })
    .await;

    // That turn stops without a word, and typing with it.
    stands(turn(2, "stopped", Some("discord"), &[("Look again", "running")]));
    shows("the steps of a turn that stopped", &|all| {
        all.len() == 5 && all[4].1.starts_with("-# Stopped after ") && all[4].1.ends_with(" \u{b7} 1 step")
    })
    .await;
    let settled = discord_messages(&seen, "777");

    // Turned off, the steps of the turn under way are taken out.
    stands(turn(3, "running", Some("discord"), &[("Look once more", "running")]));
    says.send(("902", "777", "once more")).unwrap();
    shows("the steps of a later turn", &|all| all.len() == 6 && all[5].1.contains("Look once more")).await;
    mgr.set_config("discord", "show_steps", json!(false)).await.unwrap();
    shows("no steps once turned off", &|all| all == settled).await;

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

async fn run_discord_follow_fallback(
    name: &str,
    follow_error: Value,
    fold_after_post: bool,
) -> (bool, usize, bool, bool, Vec<(String, String)>) {
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio_tungstenite::tungstenite::Message;

    let tmp = std::env::temp_dir().join(format!("icebow-discord-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let dir = tmp.join("discord");
    builtin::stage("discord", &dir).unwrap();

    let messages = "/channels/777/messages";
    let routes: Vec<ScriptedRoute> = vec![
        ("POST".into(), "/channels/555/messages/901/threads".into(), 200, json!({ "id": "777" }).to_string()),
        ("POST".into(), "/channels/777/typing".into(), 200, "{}".into()),
        ("PATCH".into(), format!("{messages}/m1"), 200, "{}".into()),
    ];
    let ids = vec![("POST".into(), messages.into(), 200, json!({ "id": "m1" }).to_string())];
    let seen = SeenRequests::default();
    let api_base = spawn_scripted_http(Arc::new(Mutex::new(ids.into())), routes, seen.clone()).await;

    let ws_url = spawn_mock_ws(move |mut ws| async move {
        let hello = json!({ "op": 10, "d": { "heartbeat_interval": 60_000 } });
        let ready = json!({ "op": 0, "s": 1, "t": "READY", "d": { "session_id": "s1", "user": { "id": "999" } } });
        let _ = ws.send(Message::Text(hello.to_string().into())).await;
        let _ = ws.next().await;
        let _ = ws.send(Message::Text(ready.to_string().into())).await;
        let msg = json!({
            "op": 0, "s": 2, "t": "MESSAGE_CREATE",
            "d": {
                "id": "901", "guild_id": "100", "channel_id": "555", "content": "<@999> fallback",
                "author": { "id": "111", "username": "rocky", "bot": false }, "mentions": [{ "id": "999" }]
            }
        });
        let _ = ws.send(Message::Text(msg.to_string().into())).await;
        while ws.next().await.is_some() {}
    })
    .await;

    let mut child = tokio::process::Command::new("node")
        .arg("server.mjs")
        .current_dir(&dir)
        .env("DISCORD_API_URL", &api_base)
        .env("DISCORD_GATEWAY_URL", &ws_url)
        .env("DISCORD_DEBOUNCE_MS", "20")
        .env("DISCORD_PACE_MS", "0")
        .env("DISCORD_STEPS_MS", "60")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "plugin.initialize",
        "params": {
            "protocol": "icebow-plugin/1", "pluginId": "discord", "owns_host": true,
            "config": { "listen_enabled": true, "allowed_user_ids": "111", "show_steps": true, "create_threads": true },
        },
    });
    stdin.write_all(format!("{init}\n").as_bytes()).await.unwrap();
    stdin.flush().await.unwrap();

    let (mut saw_follow, mut saw_unfollow, mut saw_steps, mut saw_posted) = (false, false, 0usize, false);
    let mut line = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let msgs = discord_messages(&seen, "777");
        if msgs.iter().any(|(_, text)| text.contains("Polled step")) {
            saw_posted = true;
            if !fold_after_post {
                break;
            }
        }
        if fold_after_post && saw_posted && msgs.iter().any(|(_, text)| text.starts_with("-# Stopped after ")) {
            break;
        }
        line.clear();
        let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), stdout.read_line(&mut line)).await else {
            continue;
        };
        if n == 0 {
            break;
        }
        let frame: Value = serde_json::from_str(line.trim()).unwrap();
        let Some(method) = frame["method"].as_str() else { continue };
        let id = frame["id"].clone();
        let reply = match method {
            "storage.get" => json!({ "jsonrpc": "2.0", "id": id, "result": { "value": null } }),
            "storage.set" => json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } }),
            "auth.get_token" => {
                json!({ "jsonrpc": "2.0", "id": id, "result": { "access_token": "bot-secret", "credential": "api_key" } })
            }
            "sessions.create" => json!({ "jsonrpc": "2.0", "id": id, "result": { "session": "w100" } }),
            "sessions.follow" => {
                saw_follow = true;
                json!({ "jsonrpc": "2.0", "id": id, "error": follow_error })
            }
            "sessions.unfollow" => {
                saw_unfollow = true;
                json!({ "jsonrpc": "2.0", "id": id, "result": {} })
            }
            "sessions.steps" => {
                saw_steps += 1;
                let state = if fold_after_post && saw_posted { "stopped" } else { "running" };
                json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": { "turn": {
                        "number": 1, "state": state, "since_ms": 1_700_000_000_000_u64, "busy": null, "total": 1,
                        "steps": [{ "text": "Polled step", "status": "running" }],
                        "origin_plugin": "discord", "origin_meta": { "channelId": "777", "isThread": true },
                    } }
                })
            }
            _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        };
        stdin.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
        stdin.flush().await.unwrap();
    }

    let _ = child.kill().await;
    let _ = std::fs::remove_dir_all(&tmp);
    (saw_follow, saw_steps, saw_unfollow, saw_posted, discord_messages(&seen, "777"))
}

#[tokio::test]
async fn discord_falls_back_to_polling_on_an_older_host_without_sessions_follow() {
    let err = json!({ "code": -32601, "message": "Unknown Icebow host method `sessions.follow`." });
    let (saw_follow, saw_steps, saw_unfollow, saw_posted, posted) =
        run_discord_follow_fallback("fallback-32601", err, false).await;
    assert!(saw_follow, "Discord must try `sessions.follow` first");
    assert!(saw_steps >= 1, "Discord must fall back to polling `sessions.steps` after -32601");
    assert!(!saw_unfollow, "must not unfollow when follow failed");
    assert!(saw_posted, "expected polled step message: {posted:?}");
}

#[tokio::test]
async fn discord_falls_back_to_polling_when_follow_is_refused() {
    let err =
        json!({ "code": -32000, "message": "Plugin `discord` is already following 32 sessions. Unfollow one first." });
    let (saw_follow, saw_steps, saw_unfollow, saw_posted, final_msgs) =
        run_discord_follow_fallback("fallback-32000", err, true).await;
    assert!(saw_follow, "Discord must try `sessions.follow` first");
    assert!(saw_steps >= 2, "Discord must keep polling after -32000 until the turn ends");
    assert!(!saw_unfollow, "must not unfollow when follow was refused");
    assert!(saw_posted, "expected polled step message before folding: {final_msgs:?}");
    assert!(
        final_msgs.iter().any(|(_, text)| text.starts_with("-# Stopped after ") && text.ends_with(" \u{b7} 1 step")),
        "expected polled steps to fold when the turn ends: {final_msgs:?}"
    );
}
