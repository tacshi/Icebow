use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use alton_client::Update;
use alton_proto::{
    BuiltInPlugin, Call, PluginProposal, PluginProposalAction, PluginSummary, PluginTier, PluginToolSpec, Saying,
    SessionId, SessionState,
};
use altond::Config;
use rusqlite::Connection;
use serde_json::json;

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
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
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
    assert_eq!(mem_summary.interceptors, vec!["session.turn.before"]);
    assert!(mem_summary.hooks.contains(&"ci.failed".to_owned()));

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

    // 7. Phase 3: Install Tier 0 `release-checklist` and Tier 1 `linear`, exercise `@linear:` source query,
    //    schema config updates, write-only secrets, and `HostSettings.plugins` wire projection.
    let checklist_dir = repo_plugin_dir("release-checklist");
    let added_checklist =
        alton_client::ask_once(&home, Call::AddPlugin { path: checklist_dir.to_string_lossy().into_owned() }).unwrap();
    let checklist_sum: PluginSummary = serde_json::from_value(added_checklist["plugin"].clone()).unwrap();
    assert_eq!(checklist_sum.id, "release-checklist");
    assert_eq!(checklist_sum.commands[0].name, "release-check");
    assert!(!checklist_sum.running);

    let linear_dir = repo_plugin_dir("linear");
    let added_linear =
        alton_client::ask_once(&home, Call::AddPlugin { path: linear_dir.to_string_lossy().into_owned() }).unwrap();
    let linear_sum: PluginSummary = serde_json::from_value(added_linear["plugin"].clone()).unwrap();
    assert_eq!(linear_sum.id, "linear");
    assert_eq!(linear_sum.sources[0].prefix, "linear");
    assert_eq!(linear_sum.commands[0].name, "linear-triage");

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

    let sec_updated = alton_client::ask_once(
        &home,
        Call::SetPluginSecret {
            plugin: "linear".into(),
            key: "LINEAR_API_KEY".into(),
            value: Some("lin_api_local_secret_xyz".into()),
        },
    )
    .unwrap();
    assert_eq!(sec_updated["plugin"]["secrets"][0]["configured"], true);
    let settings_wire = alton_client::ask_once(&home, Call::Settings {}).unwrap().to_string();
    assert!(settings_wire.contains("\"linear\""));
    assert!(
        !settings_wire.contains("lin_api_local_secret_xyz"),
        "secret value must never leak in Call::Settings response"
    );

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
    let pulse_dir = repo_plugin_dir("ops-pulse");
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
    assert_eq!(installed.len(), 3);
    assert!(installed.iter().all(|p| p.built_in && !p.enabled));
    assert!(built_ins.iter().any(|p| p.id == "release-checklist" && p.tier == PluginTier::Declarative));
    assert!(!installed.iter().any(|p| p.id == "linear"), "optional built-ins stay uninstalled until requested");

    let tools = alton_client::ask_once(&home, Call::ListPluginTools {}).unwrap();
    assert!(tools["tools"].as_array().unwrap().is_empty(), "seeded disabled plugins expose no MCP tools");

    let enabled =
        alton_client::ask_once(&home, Call::SetPluginEnabled { plugin: "release-checklist".into(), enabled: true })
            .unwrap();
    let summary: PluginSummary = serde_json::from_value(enabled["plugin"].clone()).unwrap();
    assert_eq!(summary.id, "release-checklist");
    assert!(summary.built_in);
    assert!(summary.enabled);
    assert_eq!(summary.canvases, vec!["checklist"]);

    let removed = alton_client::ask_once(&home, Call::RemovePlugin { plugin: "release-checklist".into() }).unwrap();
    assert_eq!(removed["removed"], true);

    // Restarting the daemon must not re-seed the deleted built-in plugin.
    drop(running);
    let running2 = start_host();
    let after_restart = alton_client::ask_once(&home, Call::ListPlugins {}).unwrap();
    let installed_after: Vec<PluginSummary> = serde_json::from_value(after_restart["plugins"].clone()).unwrap();
    assert_eq!(installed_after.len(), 2);
    assert!(!installed_after.iter().any(|p| p.id == "release-checklist"));

    // Reinstalling a deleted seeded built-in or installing an optional built-in brings it in enabled.
    let restored =
        alton_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "release-checklist".into() }).unwrap();
    let restored_summary: PluginSummary = serde_json::from_value(restored["plugin"].clone()).unwrap();
    assert_eq!(restored_summary.id, "release-checklist");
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
