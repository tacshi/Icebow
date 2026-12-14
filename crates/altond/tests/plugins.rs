use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use alton_client::Update;
use alton_proto::{
    BuiltInPlugin, Call, PluginProposal, PluginProposalAction, PluginSummary, PluginTier, PluginToolSpec, Saying,
    SessionId, SessionState,
};
use altond::Config;
use rusqlite::Connection;
use serde_json::{Value, json};

fn repo_plugin_dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .join("plugins")
        .join(name)
}

#[test]
fn host_installs_and_runs_sqlite_viewer_and_preview_tunnel_plugins_end_to_end() {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    unsafe {
        std::env::set_var("ALTON_PLUGIN_SANDBOX", "off");
    }
    // Suppress Node v26 experimental sqlite stderr banner so trouble stays empty on clean runs.
    let home = std::env::temp_dir().join(format!("altond-plugins-it-{}", std::process::id()));
    let ext_dir = std::env::temp_dir().join(format!("altond-plugins-ext-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ext_dir);
    std::fs::create_dir_all(&home).unwrap();
    let ws_dir = ext_dir.join("workspace");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let db_path = ws_dir.join("sample.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE widgets (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             INSERT INTO widgets (name) VALUES ('compass'), ('lantern');",
        )
        .unwrap();
    }

    let running = altond::start(Config {
        home: home.clone(),
        pace: Duration::from_millis(50),
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: None,
    })
    .unwrap();
    alton_client::ask_once(&home, Call::AddProject { path: ws_dir.to_string_lossy().into_owned() }).unwrap();

    // 1. Install both flagship plugins into the live host over alton/2.
    let sqlite_dir = repo_plugin_dir("sqlite-viewer");
    let tunnel_dir = repo_plugin_dir("preview-tunnel");

    let added_sql =
        alton_client::ask_once(&home, Call::AddPlugin { path: sqlite_dir.to_string_lossy().into_owned() }).unwrap();
    let sql_summary: PluginSummary = serde_json::from_value(added_sql["plugin"].clone()).unwrap();
    assert_eq!(sql_summary.id, "sqlite-viewer");
    assert!(sql_summary.enabled);
    assert_eq!(sql_summary.canvases, vec!["inspector"]);

    let added_tunnel =
        alton_client::ask_once(&home, Call::AddPlugin { path: tunnel_dir.to_string_lossy().into_owned() }).unwrap();
    let tunnel_summary: PluginSummary = serde_json::from_value(added_tunnel["plugin"].clone()).unwrap();
    assert_eq!(tunnel_summary.id, "preview-tunnel");
    assert!(tunnel_summary.tools.contains(&"plugin_preview-tunnel__open".to_owned()));

    // 2. Verify merged MCP tool catalog exposes both plugins' tools.
    let tools_ans = alton_client::ask_once(&home, Call::ListPluginTools {}).unwrap();
    let specs: Vec<PluginToolSpec> = serde_json::from_value(tools_ans["tools"].clone()).unwrap();
    let mcp_names: Vec<&str> = specs.iter().map(|t| t.mcp_name.as_str()).collect();
    assert!(mcp_names.contains(&"plugin_sqlite-viewer__query"));
    assert!(mcp_names.contains(&"plugin_preview-tunnel__open"));

    // 3. Exercise Canvas -> Plugin RPC (`Call::PluginCall`) on sqlite-viewer and verify read-only guard.
    let query_res = alton_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "sqlite-viewer".into(),
            session: None,
            canvas: Some("inspector".into()),
            call_id: "c1".into(),
            method: "query".into(),
            params: json!({
                "db": db_path.to_string_lossy(),
                "sql": "SELECT id, name FROM widgets ORDER BY id ASC"
            }),
        },
    )
    .unwrap();
    assert_eq!(query_res["result"]["count"], 2);
    assert_eq!(query_res["result"]["rows"][0]["name"], "compass");
    assert_eq!(query_res["result"]["rows"][1]["name"], "lantern");

    let write_attempt = alton_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "sqlite-viewer".into(),
            session: None,
            canvas: Some("inspector".into()),
            call_id: "c2".into(),
            method: "query".into(),
            params: json!({
                "db": db_path.to_string_lossy(),
                "sql": "DROP TABLE widgets"
            }),
        },
    );
    assert!(write_attempt.is_err(), "sqlite-viewer must reject mutating SQL");

    let outside_ws_attempt = alton_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "sqlite-viewer".into(),
            session: None,
            canvas: Some("inspector".into()),
            call_id: "c2b".into(),
            method: "query".into(),
            params: json!({
                "db": home.join("state.sqlite").to_string_lossy(),
                "sql": "SELECT 1"
            }),
        },
    );
    assert!(outside_ws_attempt.is_err(), "sqlite-viewer must reject DB paths outside workspace roots");

    // 4. Exercise MCP tool call (`Call::PluginToolCall`) on preview-tunnel (deterministic loopback mode).
    let opened = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "preview-tunnel".into(),
            tool: "open".into(),
            arguments: json!({ "port": 4321, "provider": "loopback", "label": "docs" }),
        },
    )
    .unwrap();
    assert_eq!(opened["result"]["status"], "live");
    assert_eq!(opened["result"]["url"], "http://127.0.0.1:4321");

    let listed = alton_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "preview-tunnel".into(),
            session: None,
            canvas: Some("panel".into()),
            call_id: "c3".into(),
            method: "list".into(),
            params: json!({}),
        },
    )
    .unwrap();
    assert_eq!(listed["result"]["tunnels"][0]["port"], 4321);

    // 5. Disable preview-tunnel and verify EffectScope unwinds its tools cleanly, then remove it.
    let disabled =
        alton_client::ask_once(&home, Call::SetPluginEnabled { plugin: "preview-tunnel".into(), enabled: false })
            .unwrap();
    assert_eq!(disabled["plugin"]["enabled"], false);
    let tools_after = alton_client::ask_once(&home, Call::ListPluginTools {}).unwrap();
    let names_after: Vec<String> = serde_json::from_value::<Vec<PluginToolSpec>>(tools_after["tools"].clone())
        .unwrap()
        .into_iter()
        .map(|t| t.mcp_name)
        .collect();
    assert!(!names_after.iter().any(|n| n.starts_with("plugin_preview-tunnel__")));

    let removed = alton_client::ask_once(&home, Call::RemovePlugin { plugin: "preview-tunnel".into() }).unwrap();
    assert_eq!(removed["removed"], true);

    // 6. Phase 2: Install `repo-memory`, record pitfalls via MCP + Stage RPC, and verify Stage Canvas sync + sandbox.
    let repo_mem_dir = repo_plugin_dir("repo-memory");
    let added_mem =
        alton_client::ask_once(&home, Call::AddPlugin { path: repo_mem_dir.to_string_lossy().into_owned() }).unwrap();
    let mem_summary: PluginSummary = serde_json::from_value(added_mem["plugin"].clone()).unwrap();
    assert_eq!(mem_summary.id, "repo-memory");
    assert_eq!(mem_summary.canvases, vec!["notes"]);
    assert_eq!(mem_summary.interceptors, vec!["session.compact.before", "session.turn.before"]);
    assert!(mem_summary.hooks.contains(&"ci.failed".to_owned()));
    assert!(mem_summary.hooks.contains(&"ci.passed".to_owned()));
    assert!(mem_summary.hooks.contains(&"pr.merged".to_owned()));
    assert!(mem_summary.hooks.contains(&"completion.accepted".to_owned()));

    let remembered = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "repo-memory".into(),
            tool: "remember".into(),
            arguments: json!({
                "kind": "convention",
                "text": "Format only touched files with rustfmt instead of cargo fmt --all.",
                "tags": ["rustfmt", "lint"]
            }),
        },
    )
    .unwrap();
    let entry_id = remembered["result"]["entry"]["id"].as_str().unwrap().to_owned();
    assert_eq!(remembered["result"]["count"], 1);

    let recalled = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "repo-memory".into(),
            tool: "recall".into(),
            arguments: json!({ "query": "rustfmt" }),
        },
    )
    .unwrap();
    assert_eq!(recalled["result"]["count"], 1);
    assert!(recalled["result"]["entries"][0]["text"].as_str().unwrap().contains("Format only touched files"));

    // Verify host canvas state persisted in state.sqlite and `plugin_cursors` seeded cleanly.
    {
        let state_conn = Connection::open(home.join("state.sqlite")).unwrap();
        let state_raw: String = state_conn
            .query_row(
                "SELECT state FROM canvases WHERE scope = 'host' AND producer = 'repo-memory' AND id = 'notes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let canvas_state: serde_json::Value = serde_json::from_str(&state_raw).unwrap();
        assert_eq!(canvas_state["count"], 1);
        assert_eq!(canvas_state["entries"][0]["id"], entry_id);

        let cursor_exists: i64 = state_conn
            .query_row("SELECT COUNT(*) FROM plugin_cursors WHERE plugin = 'repo-memory'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(cursor_exists, 1);
    }

    // Verify plugin summary reports live process + scorecard metrics cleanly.
    let listed_plugins = alton_client::ask_once(&home, Call::ListPlugins {}).unwrap();
    let summaries: Vec<PluginSummary> = serde_json::from_value(listed_plugins["plugins"].clone()).unwrap();
    let live_mem = summaries.iter().find(|p| p.id == "repo-memory").unwrap();
    assert!(live_mem.running);
    #[cfg(target_os = "windows")]
    assert!(live_mem.sandboxed, "Windows plugins must run inside the native OS sandbox");
    assert!(live_mem.trouble.is_empty(), "unexpected plugin trouble: {}", live_mem.trouble);
    assert!(!live_mem.scorecard.breaker_open);
    assert!(live_mem.scorecard.calls_ok >= 2);

    let forgotten = alton_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "repo-memory".into(),
            session: None,
            canvas: Some("notes".into()),
            call_id: "c4".into(),
            method: "forget".into(),
            params: json!({ "id": entry_id }),
        },
    )
    .unwrap();
    assert_eq!(forgotten["result"]["removed"], true);
    assert_eq!(forgotten["result"]["count"], 0);

    // 7. Phase 3: Install Tier 0 `release-checklist` fixture and Tier 1 `linear` (backed by a local
    //    mock Linear GraphQL API), exercise `@linear:` source query, schema config updates,
    //    write-only secrets, and `HostSettings.plugins` wire projection.
    let checklist_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/release-checklist");
    let added_checklist =
        alton_client::ask_once(&home, Call::AddPlugin { path: checklist_dir.to_string_lossy().into_owned() }).unwrap();
    let checklist_sum: PluginSummary = serde_json::from_value(added_checklist["plugin"].clone()).unwrap();
    assert_eq!(checklist_sum.id, "release-checklist");
    assert_eq!(checklist_sum.commands[0].name, "release-check");
    assert!(!checklist_sum.running);

    let mock_linear_url = spawn_sync_mock_linear_graphql("lin_api_integration_xyz");
    let linear_src = repo_plugin_dir("linear");
    let linear_dir = ext_dir.join("linear-live");
    std::fs::create_dir_all(linear_dir.join("ui")).unwrap();
    std::fs::copy(linear_src.join("server.mjs"), linear_dir.join("server.mjs")).unwrap();
    std::fs::copy(linear_src.join("ui/board.html"), linear_dir.join("ui/board.html")).unwrap();
    let mut linear_manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(linear_src.join("alton-plugin.json")).unwrap()).unwrap();
    linear_manifest["runtime"]["env"] = json!({ "LINEAR_API_URL": mock_linear_url });
    std::fs::write(linear_dir.join("alton-plugin.json"), serde_json::to_string_pretty(&linear_manifest).unwrap())
        .unwrap();

    let added_linear =
        alton_client::ask_once(&home, Call::AddPlugin { path: linear_dir.to_string_lossy().into_owned() }).unwrap();
    let linear_sum: PluginSummary = serde_json::from_value(added_linear["plugin"].clone()).unwrap();
    assert_eq!(linear_sum.id, "linear");
    assert_eq!(linear_sum.sources[0].prefix, "linear");
    assert_eq!(linear_sum.commands[0].name, "linear-triage");

    let sec_updated = alton_client::ask_once(
        &home,
        Call::SetPluginSecret {
            plugin: "linear".into(),
            key: "LINEAR_API_KEY".into(),
            value: Some("lin_api_integration_xyz".into()),
        },
    )
    .unwrap();
    assert_eq!(sec_updated["plugin"]["secrets"][0]["configured"], true);
    let settings_wire = alton_client::ask_once(&home, Call::Settings {}).unwrap().to_string();
    assert!(settings_wire.contains("\"linear\""));
    assert!(
        !settings_wire.contains("lin_api_integration_xyz"),
        "secret value must never leak in Call::Settings response"
    );

    let queried = alton_client::ask_once(
        &home,
        Call::QueryPluginSource { prefix: "linear".into(), query: "ENG-412".into(), session: None },
    )
    .unwrap();
    assert_eq!(queried["source_items"][0]["id"], "ENG-412");

    let cfg_updated = alton_client::ask_once(
        &home,
        Call::SetPluginConfig { plugin: "linear".into(), key: "team_key".into(), value: json!("PLAT") },
    )
    .unwrap();
    assert_eq!(cfg_updated["plugin"]["config_values"]["team_key"], "PLAT");

    let created_issue = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "linear".into(),
            tool: "create_issue".into(),
            arguments: json!({ "title": "Verify Phase 3 Settings UI", "priority": "High" }),
        },
    )
    .unwrap();
    assert!(created_issue["result"]["issue"]["id"].as_str().unwrap().starts_with("PLAT-"));

    // 8. Phase 4: Install `ops-pulse` (schedules, quota reporting, Stage opener), mount a live
    //    stdio MCP server via `Call::AddMcpPlugin`, and test one-tap `Call::ProposePlugin` Creator Mode.
    let pulse_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ops-pulse");
    let added_pulse =
        alton_client::ask_once(&home, Call::AddPlugin { path: pulse_dir.to_string_lossy().into_owned() }).unwrap();
    let pulse_sum: PluginSummary = serde_json::from_value(added_pulse["plugin"].clone()).unwrap();
    assert_eq!(pulse_sum.id, "ops-pulse");
    assert_eq!(pulse_sum.schedules[0].id, "heartbeat");
    assert_eq!(pulse_sum.openers[0].id, "stage-inspector");

    let pulse_recorded = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "ops-pulse".into(),
            tool: "record_pulse".into(),
            arguments: json!({ "status": "healthy", "summary": "All systems green", "remaining_pct": 88 }),
        },
    )
    .unwrap();
    assert!(pulse_recorded["result"]["text"].as_str().unwrap().contains("88%"));

    let mock_mcp_js = ext_dir.join("live-mcp.mjs");
    std::fs::write(
        &mock_mcp_js,
        r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: { protocolVersion: '2024-11-05', capabilities: { tools: {} }, serverInfo: { name: 'live-mcp', version: '0.1.0' } }
    }) + '\n');
  } else if (msg.method === 'tools/list') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        tools: [{
          name: 'sumPair',
          description: 'Adds two integers',
          annotations: { readOnlyHint: true },
          inputSchema: { type: 'object', properties: { a: { type: 'number' }, b: { type: 'number' } } }
        }]
      }
    }) + '\n');
  } else if (msg.method === 'tools/call' && msg.params?.name === 'sumPair') {
    const { a = 0, b = 0 } = msg.params.arguments || {};
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: { content: [{ type: 'text', text: String(Number(a) + Number(b)) }] }
    }) + '\n');
  }
});
"#,
    )
    .unwrap();

    let added_mcp = alton_client::ask_once(
        &home,
        Call::AddMcpPlugin {
            id: "math-mcp".into(),
            name: Some("Math MCP".into()),
            command: vec!["node".into(), mock_mcp_js.to_string_lossy().into_owned()],
            env: BTreeMap::new(),
            secret_env: BTreeMap::new(),
        },
    )
    .unwrap();
    let mcp_sum: PluginSummary = serde_json::from_value(added_mcp["plugin"].clone()).unwrap();
    assert_eq!(mcp_sum.tier, PluginTier::Mcp);
    assert_eq!(mcp_sum.tools, vec!["plugin_math-mcp__sumpair"]);

    let sum_ans = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "math-mcp".into(),
            tool: "sumpair".into(),
            arguments: json!({ "a": 19, "b": 23 }),
        },
    )
    .unwrap();
    assert_eq!(sum_ans["result"]["text"], "42");

    // 9. Creator Mode (`Call::ProposePlugin`): start a real session with a dummy echo ACP script,
    //    propose a new declarative plugin, verify one-tap confirmation installs it only on `"allow"`.
    drop(running);
    let dummy_agent = ext_dir.join("dummy-acp.mjs");
    std::fs::write(
        &dummy_agent,
        r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: 1 } }) + '\n');
  } else if (msg.method === 'session/new') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { sessionId: 's1' } }) + '\n');
  } else if (msg.method === 'session/prompt') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { stopReason: 'end_turn' } }) + '\n');
  }
});
"#,
    )
    .unwrap();

    let running2 = altond::start(Config {
        home: home.clone(),
        pace: Duration::from_millis(50),
        agent: Some(vec!["node".into(), dummy_agent.to_string_lossy().into_owned()]),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: None,
    })
    .unwrap();

    let (tx, rx) = std::sync::mpsc::channel();
    let client = alton_client::Client::connect(alton_client::Host::Here(home.clone()), move |u| {
        let _ = tx.send(u);
    });

    let sent = alton_client::ask_once(&home, Call::Send(Saying { text: "Ready".into(), ..Saying::default() })).unwrap();
    let sid = SessionId(sent["session"].as_str().unwrap().to_owned());

    // Wait for initial turn to settle so session can raise Creator Mode approval card cleanly.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Ok(Update::Sessions(list)) = rx.recv_timeout(Duration::from_millis(200))
            && list.iter().any(|s| s.id == sid && s.state == SessionState::Done)
        {
            break;
        }
    }

    let mut files = BTreeMap::new();
    files.insert(
        "alton-plugin.json".into(),
        serde_json::to_string_pretty(&json!({
            "id": "quick-audit",
            "name": "Quick Audit",
            "version": "0.1.0",
            "tier": "declarative",
            "commands": [
                {
                    "name": "quick-audit",
                    "description": "Runs a quick security audit",
                    "template": "Audit target: {{args}}"
                }
            ]
        }))
        .unwrap(),
    );

    // First propose and decline -> plugin is NOT installed.
    let home_reject = home.clone();
    let sid_reject = sid.clone();
    let files_reject = files.clone();
    let reject_handle = std::thread::spawn(move || {
        alton_client::ask_once(
            &home_reject,
            Call::ProposePlugin {
                session: sid_reject,
                proposal: PluginProposal {
                    action: PluginProposalAction::Save,
                    id: "quick-audit".into(),
                    source_dir: None,
                    files: files_reject,
                    summary: "Add /quick-audit spell".into(),
                },
                wait: 20,
            },
        )
    });

    let mut reject_req_id = None;
    let wait_deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < wait_deadline {
        if let Ok(Update::Sessions(list)) = rx.recv_timeout(Duration::from_millis(200))
            && let Some(req) = list.iter().find(|s| s.id == sid).and_then(|s| s.request.as_ref())
        {
            assert!(req.title.contains("Install plugin `quick-audit`?"));
            reject_req_id = Some(req.id.clone());
            break;
        }
    }
    assert!(client.ask(Call::Choose {
        session: sid.clone(),
        request: reject_req_id.expect("approval card raised"),
        choice: "reject".into(),
        override_agent: None,
        override_chosen: Vec::new(),
    }));
    let rejected_ans = reject_handle.join().unwrap().unwrap();
    assert!(rejected_ans["told"].as_str().unwrap().contains("Declined"));
    let after_reject: Vec<PluginSummary> =
        serde_json::from_value(alton_client::ask_once(&home, Call::ListPlugins {}).unwrap()["plugins"].clone())
            .unwrap();
    assert!(!after_reject.iter().any(|p| p.id == "quick-audit"));

    // Now propose and approve -> plugin IS installed and active!
    let home_allow = home.clone();
    let sid_allow = sid.clone();
    let allow_handle = std::thread::spawn(move || {
        alton_client::ask_once(
            &home_allow,
            Call::ProposePlugin {
                session: sid_allow,
                proposal: PluginProposal {
                    action: PluginProposalAction::Save,
                    id: "quick-audit".into(),
                    source_dir: None,
                    files,
                    summary: "Add /quick-audit spell".into(),
                },
                wait: 20,
            },
        )
    });

    let mut allow_req_id = None;
    let wait_deadline2 = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < wait_deadline2 {
        if let Ok(Update::Sessions(list)) = rx.recv_timeout(Duration::from_millis(200))
            && let Some(req) = list.iter().find(|s| s.id == sid).and_then(|s| s.request.as_ref())
        {
            allow_req_id = Some(req.id.clone());
            break;
        }
    }
    assert!(client.ask(Call::Choose {
        session: sid,
        request: allow_req_id.expect("second approval card raised"),
        choice: "allow".into(),
        override_agent: None,
        override_chosen: Vec::new(),
    }));
    let allowed_ans = allow_handle.join().unwrap().unwrap();
    assert!(allowed_ans["told"].as_str().unwrap().contains("Installed plugin `quick-audit`"));
    let after_allow: Vec<PluginSummary> =
        serde_json::from_value(alton_client::ask_once(&home, Call::ListPlugins {}).unwrap()["plugins"].clone())
            .unwrap();
    assert!(after_allow.iter().any(|p| p.id == "quick-audit" && p.enabled));

    // Verify in the live daemon that a sandboxed plugin attempting to connect to `altond.sock`
    // (even with `filesystem: "host"` and `network: true`) is refused by the OS sandbox.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let sock_probe_dir = ext_dir.join("sock-probe");
        std::fs::create_dir_all(&sock_probe_dir).unwrap();
        std::fs::write(
            sock_probe_dir.join("alton-plugin.json"),
            r#"{
                "id": "sock-probe",
                "name": "Socket Probe",
                "tier": "subprocess",
                "runtime": { "command": ["node", "probe.mjs"] },
                "permissions": { "filesystem": "host", "network": true }
            }"#,
        )
        .unwrap();
        std::fs::write(
            sock_probe_dir.join("probe.mjs"),
            r#"import net from "node:net";
import readline from "node:readline";
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "plugin.initialize") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: "alton-plugin/1" } }) + "\n");
  } else if (msg.method === "plugin.call") {
    const sock = net.createConnection(msg.params.params.sock);
    sock.on("connect", () => {
      sock.destroy();
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { connected: true } }) + "\n");
    });
    sock.on("error", (err) => {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { connected: false, code: err.code || String(err) } }) + "\n");
    });
  }
});
"#,
        )
        .unwrap();
        alton_client::ask_once(&home, Call::AddPlugin { path: sock_probe_dir.to_string_lossy().into_owned() }).unwrap();
        let sock_target = home.join("altond.sock");
        let probe_ans = alton_client::ask_once(
            &home,
            Call::PluginCall {
                plugin: "sock-probe".into(),
                session: None,
                canvas: None,
                call_id: "sp1".into(),
                method: "dial".into(),
                params: json!({ "sock": sock_target.to_string_lossy() }),
            },
        )
        .unwrap();
        assert_eq!(
            probe_ans["result"]["connected"], false,
            "sandboxed plugin must be refused when dialing live altond.sock: {probe_ans}"
        );
    }

    // Verify in the live Windows daemon that a sandboxed plugin attempting to read `altond.local`,
    // `state.sqlite`, or `plugins/secrets` (even with `filesystem: "host"` and `network: true`) is
    // refused by the Windows Low-IL sandbox + mandatory label sealing.
    #[cfg(target_os = "windows")]
    {
        let local_probe_dir = ext_dir.join("local-probe");
        std::fs::create_dir_all(&local_probe_dir).unwrap();
        std::fs::write(
            local_probe_dir.join("alton-plugin.json"),
            r#"{
                "id": "local-probe",
                "name": "Local Probe",
                "tier": "subprocess",
                "runtime": { "command": ["node", "probe.mjs"] },
                "permissions": { "filesystem": "host", "network": true }
            }"#,
        )
        .unwrap();
        std::fs::write(
            local_probe_dir.join("probe.mjs"),
            r#"import fs from "node:fs";
import readline from "node:readline";
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "plugin.initialize") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: "alton-plugin/1" } }) + "\n");
  } else if (msg.method === "plugin.call") {
    const out = {};
    for (const [k, target] of Object.entries(msg.params.params.targets)) {
      try {
        fs.readFileSync(target, "utf8");
        out[k] = { readable: true };
      } catch (err) {
        out[k] = { readable: false, code: err.code || String(err) };
      }
    }
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: out }) + "\n");
  }
});
"#,
        )
        .unwrap();
        alton_client::ask_once(&home, Call::AddPlugin { path: local_probe_dir.to_string_lossy().into_owned() })
            .unwrap();
        let probe_ans = alton_client::ask_once(
            &home,
            Call::PluginCall {
                plugin: "local-probe".into(),
                session: None,
                canvas: None,
                call_id: "wp1".into(),
                method: "probe".into(),
                params: json!({
                    "targets": {
                        "local": home.join("altond.local").to_string_lossy(),
                        "sqlite": home.join("state.sqlite").to_string_lossy(),
                        "secret": home.join("plugins").join("secrets").join("linear.vault.json").to_string_lossy(),
                    }
                }),
            },
        )
        .unwrap();
        assert_eq!(
            probe_ans["result"]["local"]["readable"], false,
            "sandboxed plugin must be refused reading live altond.local: {probe_ans}"
        );
        assert_eq!(
            probe_ans["result"]["sqlite"]["readable"], false,
            "sandboxed plugin must be refused reading live state.sqlite: {probe_ans}"
        );
        assert_eq!(
            probe_ans["result"]["secret"]["readable"], false,
            "sandboxed plugin must be refused reading live plugins/secrets: {probe_ans}"
        );
    }

    drop(client);
    drop(running2);
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ext_dir);
}

#[test]
fn host_lists_and_installs_built_in_plugins_over_rpc() {
    let home = std::env::temp_dir().join(format!("altond-plugins-builtin-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();

    let start_host = || {
        altond::start(Config {
            home: home.clone(),
            pace: Duration::from_millis(50),
            agent: None,
            agents: Vec::new(),
            editors: Vec::new(),
            tool: None,
            link: false,
            relays: None,
        })
        .unwrap()
    };

    let running = start_host();

    let listed = alton_client::ask_once(&home, Call::ListPlugins {}).unwrap();
    let installed: Vec<PluginSummary> = serde_json::from_value(listed["plugins"].clone()).unwrap();
    let built_ins: Vec<BuiltInPlugin> = serde_json::from_value(listed["built_in_plugins"].clone()).unwrap();
    assert_eq!(built_ins.len(), 6);
    assert!(!built_ins.iter().any(|p| p.id == "ops-pulse" || p.id == "release-checklist"));
    assert_eq!(installed.len(), 2);
    assert!(installed.iter().all(|p| p.built_in && !p.enabled));
    assert!(built_ins.iter().any(|p| p.id == "repo-memory"));
    assert!(built_ins.iter().any(|p| p.id == "layerfs"));
    assert!(
        !installed.iter().any(|p| p.id == "linear" || p.id == "layerfs"),
        "optional built-ins stay uninstalled until requested"
    );

    let tools = alton_client::ask_once(&home, Call::ListPluginTools {}).unwrap();
    assert!(tools["tools"].as_array().unwrap().is_empty(), "seeded disabled plugins expose no MCP tools");

    let enabled =
        alton_client::ask_once(&home, Call::SetPluginEnabled { plugin: "repo-memory".into(), enabled: true }).unwrap();
    let summary: PluginSummary = serde_json::from_value(enabled["plugin"].clone()).unwrap();
    assert_eq!(summary.id, "repo-memory");
    assert!(summary.built_in);
    assert!(summary.enabled);
    assert_eq!(summary.canvases, vec!["notes"]);

    let removed = alton_client::ask_once(&home, Call::RemovePlugin { plugin: "repo-memory".into() }).unwrap();
    assert_eq!(removed["removed"], true);

    // Restarting the daemon must not re-seed the deleted built-in plugin.
    drop(running);
    let running2 = start_host();
    let after_restart = alton_client::ask_once(&home, Call::ListPlugins {}).unwrap();
    let installed_after: Vec<PluginSummary> = serde_json::from_value(after_restart["plugins"].clone()).unwrap();
    assert_eq!(installed_after.len(), 1);
    assert!(!installed_after.iter().any(|p| p.id == "repo-memory"));

    // Reinstalling a deleted seeded built-in or installing an optional built-in brings it in enabled.
    let restored = alton_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "repo-memory".into() }).unwrap();
    let restored_summary: PluginSummary = serde_json::from_value(restored["plugin"].clone()).unwrap();
    assert_eq!(restored_summary.id, "repo-memory");
    assert!(restored_summary.built_in);
    assert!(restored_summary.enabled);

    let installed_opt =
        alton_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "sqlite-viewer".into() }).unwrap();
    let opt_summary: PluginSummary = serde_json::from_value(installed_opt["plugin"].clone()).unwrap();
    assert_eq!(opt_summary.id, "sqlite-viewer");
    assert!(opt_summary.built_in);
    assert!(opt_summary.enabled);

    assert!(
        alton_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "unknown-plugin".into() }).is_err(),
        "unknown built-in plugin must fail cleanly"
    );

    drop(running2);
    let _ = std::fs::remove_dir_all(&home);
}

fn spawn_sync_mock_linear_graphql(expected_key: &'static str) -> String {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut issues = vec![json!({
            "id": "uuid-412",
            "identifier": "ENG-412",
            "number": 412,
            "title": "Prevent duplicate CI notifications",
            "description": "Hold Done notices briefly.",
            "url": "https://linear.app/acme/issue/ENG-412",
            "priority": 2,
            "priorityLabel": "High",
            "state": { "id": "st-eng-prog", "name": "In Progress", "type": "started" },
            "team": { "id": "team-eng", "key": "ENG", "name": "Engineering" },
            "comments": { "nodes": [] }
        })];
        let teams = vec![
            json!({ "id": "team-eng", "key": "ENG", "name": "Engineering" }),
            json!({ "id": "team-plat", "key": "PLAT", "name": "Platform" }),
        ];
        for stream in listener.incoming().flatten() {
            let mut sock = stream;
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(n) = sock.read(&mut buf) {
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let hdr = String::from_utf8_lossy(&raw[..pos]);
                    for line in hdr.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && raw.len() >= end + content_len
                {
                    break;
                }
            }
            let Some(end) = header_end else { continue };
            let hdr_text = String::from_utf8_lossy(&raw[..end]);
            let auth_ok = hdr_text.lines().any(|line| {
                line.split_once(':')
                    .is_some_and(|(k, v)| k.eq_ignore_ascii_case("authorization") && v.trim() == expected_key)
            });
            let (status, resp_body) = if !auth_ok {
                ("401 Unauthorized", json!({ "errors": [{ "message": "Invalid API key" }] }))
            } else {
                let req: Value = serde_json::from_slice(&raw[end..end + content_len]).unwrap_or_default();
                let query = req["query"].as_str().unwrap_or("");
                let vars = &req["variables"];
                if query.contains("query IssueById") {
                    let wanted = vars["id"].as_str().unwrap_or("");
                    let found = issues
                        .iter()
                        .find(|i| i["identifier"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(wanted)))
                        .cloned()
                        .unwrap_or(Value::Null);
                    ("200 OK", json!({ "data": { "issue": found } }))
                } else if query.contains("query ListTeams") {
                    ("200 OK", json!({ "data": { "teams": { "nodes": teams } } }))
                } else if query.contains("mutation IssueCreate") {
                    let input = &vars["input"];
                    let team_id = input["teamId"].as_str().unwrap_or("team-eng");
                    let team = teams
                        .iter()
                        .find(|t| t["id"].as_str() == Some(team_id))
                        .cloned()
                        .unwrap_or_else(|| teams[0].clone());
                    let key = team["key"].as_str().unwrap_or("ENG");
                    let num = 500 + issues.len();
                    let created = json!({
                        "id": format!("uuid-{num}"),
                        "identifier": format!("{key}-{num}"),
                        "number": num,
                        "title": input["title"].as_str().unwrap_or(""),
                        "description": input["description"].as_str().unwrap_or(""),
                        "url": format!("https://linear.app/acme/issue/{key}-{num}"),
                        "priority": input["priority"].as_u64().unwrap_or(0),
                        "priorityLabel": "High",
                        "state": { "id": "st-todo", "name": "Todo", "type": "unstarted" },
                        "team": team,
                        "comments": { "nodes": [] }
                    });
                    issues.insert(0, created.clone());
                    ("200 OK", json!({ "data": { "issueCreate": { "success": true, "issue": created } } }))
                } else {
                    ("200 OK", json!({ "data": { "issues": { "nodes": issues } } }))
                }
            };
            let body_str = resp_body.to_string();
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body_str.len(),
                body_str
            );
            let _ = sock.write_all(resp.as_bytes());
        }
    });
    format!("http://{addr}/graphql")
}

#[test]
fn host_installs_and_runs_layerfs_plugin_end_to_end() {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    unsafe {
        std::env::set_var("ALTON_PLUGIN_SANDBOX", "off");
    }
    let home = std::env::temp_dir().join(format!("altond-layerfs-plugin-home-{}", std::process::id()));
    let ext_dir = std::env::temp_dir().join(format!("altond-layerfs-plugin-ext-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ext_dir);
    std::fs::create_dir_all(&home).unwrap();

    // Create a simulated Rust git worktree and a LayerFS export staging folder inside it.
    let wt_dir = ext_dir.join("strata");
    std::fs::create_dir_all(wt_dir.join(".git")).unwrap();
    std::fs::write(wt_dir.join(".git/HEAD"), "ref: refs/heads/w1326\n").unwrap();
    std::fs::write(wt_dir.join("Cargo.toml"), "[package]\nname = \"strata\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(wt_dir.join(".worktreeinclude"), ".env\nconfig/local.toml\n").unwrap();
    std::fs::write(wt_dir.join(".env"), "SECRET_TOKEN=keep-me\n").unwrap();
    std::fs::create_dir_all(wt_dir.join("config")).unwrap();
    std::fs::write(wt_dir.join("config/local.toml"), "port = 5432\n").unwrap();
    std::fs::create_dir_all(wt_dir.join("src")).unwrap();
    std::fs::write(wt_dir.join("src/lib.rs"), "pub fn v1() {}\n").unwrap();
    std::fs::write(wt_dir.join("src/obsolete.rs"), "pub fn old() {}\n").unwrap();

    let running = altond::start(Config {
        home: home.clone(),
        pace: Duration::from_millis(50),
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: None,
    })
    .unwrap();
    alton_client::ask_once(&home, Call::AddProject { path: wt_dir.to_string_lossy().into_owned() }).unwrap();

    // 1. Install the built-in `layerfs` plugin on demand and point `layerfs_root` inside its `dataDir`
    // (`<ALTON_HOME>/plugins/data/layerfs/...`) so macOS Seatbelt, Linux Bubblewrap (`--tmpfs /tmp`),
    // and Windows Low-IL DACLs all grant access identically.
    let installed = alton_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "layerfs".into() }).unwrap();
    let summary: PluginSummary = serde_json::from_value(installed["plugin"].clone()).unwrap();
    assert_eq!(summary.id, "layerfs");
    assert!(summary.built_in && summary.enabled);
    assert_eq!(summary.canvases, vec!["panel"]);
    assert!(summary.commands.iter().any(|c| c.name == "layerfs-init"));
    assert!(summary.commands.iter().any(|c| c.name == "layerfs-swarm"));
    assert!(summary.tools.contains(&"plugin_layerfs__sync_to_worktree".to_owned()));

    let lfs_root = home.join("plugins/data/layerfs/lfs-root");
    std::fs::create_dir_all(lfs_root.join("store/alton")).unwrap();
    std::fs::create_dir_all(lfs_root.join("trace")).unwrap();
    std::fs::write(lfs_root.join("layerfs.json"), r#"{"version":2}"#).unwrap();
    {
        let conn = Connection::open(lfs_root.join("store/alton/store.sqlite")).unwrap();
        conn.execute_batch("PRAGMA user_version = 98; CREATE TABLE meta (k TEXT);").unwrap();
    }
    std::fs::write(
        lfs_root.join("trace/calls.jsonl"),
        "{\"duration_ms\":9,\"outcome\":\"ok\"}\n{\"duration_ms\":14,\"outcome\":\"refused\"}\n",
    )
    .unwrap();

    alton_client::ask_once(
        &home,
        Call::SetPluginConfig {
            plugin: "layerfs".into(),
            key: "layerfs_root".into(),
            value: json!(lfs_root.to_string_lossy()),
        },
    )
    .unwrap();

    // 2. Verify `status` inspects the LayerFS home, SQLite store schema/bytes, and trace telemetry cleanly inside the OS sandbox.
    let status_res = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "status".into(),
            arguments: json!({}),
            session: SessionId("w1".into()),
        },
    )
    .unwrap();
    assert_eq!(status_res["result"]["home"]["initialized"], true);
    assert_eq!(status_res["result"]["home"]["stores"][0]["name"], "alton");
    assert_eq!(status_res["result"]["home"]["stores"][0]["userVersion"], 98);
    assert_eq!(status_res["result"]["home"]["trace"]["calls"], 2);
    assert_eq!(status_res["result"]["home"]["trace"]["refused"], 1);

    // 3. Verify `plan_workflow` auto-detects Rust two-Store warm target profile from `Cargo.toml`.
    let plan_res = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "plan_workflow".into(),
            arguments: json!({ "stage": "init", "branch": "feat-wal" }),
            session: SessionId("w1".into()),
        },
    )
    .unwrap();
    assert_eq!(plan_res["result"]["profile"], "rust");
    assert_eq!(plan_res["result"]["project"], "alton/strata");
    assert_eq!(plan_res["result"]["buildProject"], "alton-build/strata");
    assert!(plan_res["result"]["script"].as_str().unwrap().contains("alton-build/strata"));

    let build_plan = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "plan_workflow".into(),
            arguments: json!({ "stage": "rust_main_build", "branch": "feat-wal" }),
            session: SessionId("w1".into()),
        },
    )
    .unwrap();
    assert!(build_plan["result"]["script"].as_str().unwrap().contains("CARGO_PROFILE_DEV_STRIP=debuginfo"));

    // 4. Verify `register_task` detects path/crate ownership overlaps across parallel workers.
    alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "register_task".into(),
            arguments: json!({
                "project": "alton/strata",
                "branch": "v4-wal",
                "caller": "claude_code_w1",
                "owned_paths": ["crates/strata-storage", "crates/strata-common"]
            }),
            session: SessionId("w1".into()),
        },
    )
    .unwrap();

    let overlap_res = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "register_task".into(),
            arguments: json!({
                "project": "alton/strata",
                "branch": "v4-planner",
                "caller": "claude_code_w2",
                "owned_paths": ["crates/strata-planner", "crates/strata-common/src/types.rs"]
            }),
            session: SessionId("w2".into()),
        },
    )
    .unwrap();
    assert_eq!(overlap_res["result"]["collisions"][0]["branch"], "v4-wal");

    // 5. Verify `acquire_publish_turn` serializes competing workers and `release_publish_turn` frees the queue.
    let turn1 = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "acquire_publish_turn".into(),
            arguments: json!({ "project": "alton/strata", "branch": "v4-wal", "caller": "claude_code_w1" }),
            session: SessionId("w1".into()),
        },
    )
    .unwrap();
    assert_eq!(turn1["result"]["granted"], true);

    let turn2 = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "acquire_publish_turn".into(),
            arguments: json!({ "project": "alton/strata", "branch": "v4-planner", "caller": "claude_code_w2" }),
            session: SessionId("w2".into()),
        },
    )
    .unwrap();
    assert_eq!(turn2["result"]["granted"], false);
    assert_eq!(turn2["result"]["queue_position"], 1);

    let released = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "release_publish_turn".into(),
            arguments: json!({ "project": "alton/strata", "branch": "v4-wal", "caller": "claude_code_w1", "delivered": true }),
            session: SessionId("w1".into()),
        },
    )
    .unwrap();
    assert_eq!(released["result"]["released"], true);
    assert_eq!(released["result"]["next_waiter"]["caller"], "claude_code_w2");

    // 6. Verify `sync_to_worktree` mirrors exported trees, preserves `.git`/`.env`/`.worktreeinclude`, deletes removed files, and rejects outside paths.
    let export_dir = wt_dir.join(".layerfs-export-v4-wal");
    std::fs::create_dir_all(export_dir.join("src")).unwrap();
    std::fs::write(export_dir.join("Cargo.toml"), "[package]\nname = \"strata\"\nversion = \"0.1.0\"\n").unwrap();
    std::fs::write(export_dir.join("src/lib.rs"), "pub fn v2_from_layerfs() {}\n").unwrap();
    std::fs::write(export_dir.join("src/wal.rs"), "pub struct Wal;\n").unwrap();

    let sync_res = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "sync_to_worktree".into(),
            arguments: json!({
                "export_dir": export_dir.to_string_lossy(),
                "worktree_dir": wt_dir.to_string_lossy(),
                "project": "alton/strata",
                "branch": "v4-wal"
            }),
            session: SessionId("w1".into()),
        },
    )
    .unwrap();
    assert_eq!(sync_res["result"]["added"], 1);
    assert_eq!(sync_res["result"]["updated"], 1);
    assert_eq!(sync_res["result"]["deleted"], 1);
    assert_eq!(sync_res["result"]["unchanged"], 1);
    assert_eq!(sync_res["result"]["cleaned_export"], true);
    assert!(!export_dir.exists(), "staging .layerfs-export-* folder should be cleaned up");
    assert_eq!(std::fs::read_to_string(wt_dir.join("src/lib.rs")).unwrap(), "pub fn v2_from_layerfs() {}\n");
    assert_eq!(std::fs::read_to_string(wt_dir.join("src/wal.rs")).unwrap(), "pub struct Wal;\n");
    assert!(!wt_dir.join("src/obsolete.rs").exists(), "files removed in LayerFS export must be pruned");
    assert_eq!(std::fs::read_to_string(wt_dir.join(".git/HEAD")).unwrap(), "ref: refs/heads/w1326\n");
    assert_eq!(std::fs::read_to_string(wt_dir.join(".env")).unwrap(), "SECRET_TOKEN=keep-me\n");
    assert_eq!(std::fs::read_to_string(wt_dir.join("config/local.toml")).unwrap(), "port = 5432\n");

    // Confirm zero stderr / trouble warnings were logged across all valid calls.
    let listed_clean = alton_client::ask_once(&home, Call::ListPlugins {}).unwrap();
    let plugins_clean: Vec<PluginSummary> = serde_json::from_value(listed_clean["plugins"].clone()).unwrap();
    let layerfs_clean = plugins_clean.into_iter().find(|p| p.id == "layerfs").unwrap();
    assert!(layerfs_clean.trouble.is_empty(), "unexpected plugin trouble: {:?}", layerfs_clean.trouble);

    let outside_dir = ext_dir.join("untrusted-outside");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let bad_sync = alton_client::ask_once(
        &home,
        Call::PluginToolCall {
            plugin: "layerfs".into(),
            tool: "sync_to_worktree".into(),
            arguments: json!({
                "export_dir": outside_dir.to_string_lossy(),
                "worktree_dir": wt_dir.to_string_lossy()
            }),
            session: SessionId("w1".into()),
        },
    );
    assert!(bad_sync.is_err(), "sync_to_worktree must reject export_dir outside workspace roots and dataDir");

    drop(running);
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ext_dir);
}
