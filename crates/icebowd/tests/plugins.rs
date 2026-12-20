use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use icebow_client::Update;
use icebow_proto::{
    BuiltInPlugin, Call, PluginProposal, PluginProposalAction, PluginSummary, PluginTier, PluginToolSpec, Saying,
    SessionId, SessionState,
};
use icebowd::Config;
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
fn host_installs_and_runs_bundled_and_fixture_plugins_end_to_end() {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    unsafe {
        std::env::set_var("ICEBOW_PLUGIN_SANDBOX", "off");
    }
    let home = std::env::temp_dir().join(format!("icebowd-plugins-it-{}", std::process::id()));
    let ext_dir = std::env::temp_dir().join(format!("icebowd-plugins-ext-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ext_dir);
    std::fs::create_dir_all(&home).unwrap();
    let ws_dir = ext_dir.join("workspace");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let running = icebowd::start(Config {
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
    icebow_client::ask_once(&home, Call::AddProject { path: ws_dir.to_string_lossy().into_owned() }).unwrap();

    // 1. Install preview-tunnel into the live host over icebow/2.
    let tunnel_dir = repo_plugin_dir("preview-tunnel");
    let added_tunnel =
        icebow_client::ask_once(&home, Call::AddPlugin { path: tunnel_dir.to_string_lossy().into_owned() }).unwrap();
    let tunnel_summary: PluginSummary = serde_json::from_value(added_tunnel["plugin"].clone()).unwrap();
    assert_eq!(tunnel_summary.id, "preview-tunnel");
    assert!(tunnel_summary.enabled);
    assert_eq!(tunnel_summary.canvases, vec!["panel"]);
    assert!(tunnel_summary.tools.contains(&"plugin_preview-tunnel__open".to_owned()));

    // 2. Verify merged MCP tool catalog exposes preview-tunnel's tools.
    let tools_ans = icebow_client::ask_once(&home, Call::ListPluginTools {}).unwrap();
    let specs: Vec<PluginToolSpec> = serde_json::from_value(tools_ans["tools"].clone()).unwrap();
    let mcp_names: Vec<&str> = specs.iter().map(|t| t.mcp_name.as_str()).collect();
    assert!(mcp_names.contains(&"plugin_preview-tunnel__open"));

    // 3. Exercise MCP tool call (`Call::PluginToolCall`) and Canvas RPC (`Call::PluginCall`) on
    //    preview-tunnel (deterministic loopback mode).
    let opened = icebow_client::ask_once(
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

    let listed = icebow_client::ask_once(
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

    // 4. Verify host canvas state persisted in state.sqlite, `plugin_cursors` seeded cleanly, and
    //    plugin summary reports live process + scorecard metrics.
    {
        let state_conn = Connection::open(home.join("state.sqlite")).unwrap();
        let state_raw: String = state_conn
            .query_row(
                "SELECT state FROM canvases WHERE scope = 'host' AND producer = 'preview-tunnel' AND id = 'panel'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let canvas_state: serde_json::Value = serde_json::from_str(&state_raw).unwrap();
        assert_eq!(canvas_state["tunnels"][0]["port"], 4321);

        let cursor_exists: i64 = state_conn
            .query_row("SELECT COUNT(*) FROM plugin_cursors WHERE plugin = 'preview-tunnel'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(cursor_exists, 1);
    }

    let listed_plugins = icebow_client::ask_once(&home, Call::ListPlugins {}).unwrap();
    let summaries: Vec<PluginSummary> = serde_json::from_value(listed_plugins["plugins"].clone()).unwrap();
    let live_tunnel = summaries.iter().find(|p| p.id == "preview-tunnel").unwrap();
    assert!(live_tunnel.running);
    #[cfg(target_os = "windows")]
    assert!(live_tunnel.sandboxed, "Windows plugins must run inside the native OS sandbox");
    assert!(live_tunnel.trouble.is_empty(), "unexpected plugin trouble: {}", live_tunnel.trouble);
    assert!(!live_tunnel.scorecard.breaker_open);
    assert!(live_tunnel.scorecard.calls_ok >= 2);

    // 5. Disable preview-tunnel and verify EffectScope unwinds its tools cleanly, then remove it.
    let disabled = icebow_client::ask_once(
        &home,
        Call::SetPluginEnabled { plugin: "preview-tunnel".into(), enabled: false, local_only: false },
    )
    .unwrap();
    assert_eq!(disabled["plugin"]["enabled"], false);
    let tools_after = icebow_client::ask_once(&home, Call::ListPluginTools {}).unwrap();
    let names_after: Vec<String> = serde_json::from_value::<Vec<PluginToolSpec>>(tools_after["tools"].clone())
        .unwrap()
        .into_iter()
        .map(|t| t.mcp_name)
        .collect();
    assert!(!names_after.iter().any(|n| n.starts_with("plugin_preview-tunnel__")));

    let removed = icebow_client::ask_once(&home, Call::RemovePlugin { plugin: "preview-tunnel".into() }).unwrap();
    assert_eq!(removed["removed"], true);

    // 7. Phase 3: Install Tier 0 `release-checklist` fixture and Tier 1 `linear` (backed by a local
    //    mock Linear GraphQL API), sign it in through a Linear connector, exercise `@linear:` source
    //    query, schema config updates, and `HostSettings.plugins` wire projection.
    let checklist_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/release-checklist");
    let added_checklist =
        icebow_client::ask_once(&home, Call::AddPlugin { path: checklist_dir.to_string_lossy().into_owned() }).unwrap();
    let checklist_sum: PluginSummary = serde_json::from_value(added_checklist["plugin"].clone()).unwrap();
    assert_eq!(checklist_sum.id, "release-checklist");
    assert_eq!(checklist_sum.commands[0].name, "release-check");
    assert!(!checklist_sum.running);

    let mock_linear_url = spawn_sync_mock_linear_graphql("Bearer lin_oauth_integration_xyz");
    let linear_src = repo_plugin_dir("linear");
    let linear_dir = ext_dir.join("linear-live");
    std::fs::create_dir_all(linear_dir.join("ui")).unwrap();
    std::fs::copy(linear_src.join("server.mjs"), linear_dir.join("server.mjs")).unwrap();
    std::fs::copy(linear_src.join("ui/board.html"), linear_dir.join("ui/board.html")).unwrap();
    let mut linear_manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(linear_src.join("icebow-plugin.json")).unwrap()).unwrap();
    linear_manifest["runtime"]["env"] = json!({ "LINEAR_API_URL": mock_linear_url });
    std::fs::write(linear_dir.join("icebow-plugin.json"), serde_json::to_string_pretty(&linear_manifest).unwrap())
        .unwrap();

    let added_linear =
        icebow_client::ask_once(&home, Call::AddPlugin { path: linear_dir.to_string_lossy().into_owned() }).unwrap();
    let linear_sum: PluginSummary = serde_json::from_value(added_linear["plugin"].clone()).unwrap();
    assert_eq!(linear_sum.id, "linear");
    assert_eq!(linear_sum.sources[0].prefix, "linear");
    assert_eq!(linear_sum.commands[0].name, "linear-triage");

    assert_eq!(linear_sum.auth[0].provider, "linear");
    assert!(linear_sum.secrets.is_empty());

    let token_url = mock_linear_url.replace("/graphql", "/token");
    icebow_client::ask_once(
        &home,
        Call::ConfigureOAuthApp {
            provider: "linear".into(),
            client_id: "lin-client".into(),
            client_secret: None,
            authorize_url: Some(token_url.clone()),
            token_url: Some(token_url),
        },
    )
    .unwrap();
    let started = icebow_client::ask_once(
        &home,
        Call::StartConnectorAuth {
            provider: "linear".into(),
            scopes: vec!["read".into(), "write".into()],
            mobile_callback: true,
        },
    )
    .unwrap();
    icebow_client::ask_once(
        &home,
        Call::FinishConnectorAuth {
            state: started["auth"]["state"].as_str().unwrap().to_owned(),
            code: "code_lin".into(),
            label: Some("ada@acme.com".into()),
        },
    )
    .unwrap();
    let settings_wire = icebow_client::ask_once(&home, Call::Settings {}).unwrap().to_string();
    assert!(settings_wire.contains("\"linear\""));
    assert!(
        !settings_wire.contains("lin_oauth_integration_xyz"),
        "connector token must never leak in Call::Settings response"
    );

    let queried = icebow_client::ask_once(
        &home,
        Call::QueryPluginSource { prefix: "linear".into(), query: "ENG-412".into(), session: None },
    )
    .unwrap();
    assert_eq!(queried["source_items"][0]["id"], "ENG-412");

    let cfg_updated = icebow_client::ask_once(
        &home,
        Call::SetPluginConfig { plugin: "linear".into(), key: "team_key".into(), value: json!("PLAT") },
    )
    .unwrap();
    assert_eq!(cfg_updated["plugin"]["config_values"]["team_key"], "PLAT");

    let created_issue = icebow_client::ask_once(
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
        icebow_client::ask_once(&home, Call::AddPlugin { path: pulse_dir.to_string_lossy().into_owned() }).unwrap();
    let pulse_sum: PluginSummary = serde_json::from_value(added_pulse["plugin"].clone()).unwrap();
    assert_eq!(pulse_sum.id, "ops-pulse");
    assert_eq!(pulse_sum.schedules[0].id, "heartbeat");
    assert_eq!(pulse_sum.openers[0].id, "stage-inspector");

    let pulse_recorded = icebow_client::ask_once(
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

    let added_mcp = icebow_client::ask_once(
        &home,
        Call::AddMcpPlugin {
            id: "math-mcp".into(),
            name: Some("Math MCP".into()),
            command: vec!["node".into(), mock_mcp_js.to_string_lossy().into_owned()],
            env: BTreeMap::new(),
            secret_env: BTreeMap::new(),
            url: None,
            auth_provider: None,
        },
    )
    .unwrap();
    let mcp_sum: PluginSummary = serde_json::from_value(added_mcp["plugin"].clone()).unwrap();
    assert_eq!(mcp_sum.tier, PluginTier::Mcp);
    assert_eq!(mcp_sum.tools, vec!["plugin_math-mcp__sumpair"]);

    let sum_ans = icebow_client::ask_once(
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

    let running2 = icebowd::start(Config {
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
    let client = icebow_client::Client::connect(icebow_client::Host::Here(home.clone()), move |u| {
        let _ = tx.send(u);
    });

    let sent =
        icebow_client::ask_once(&home, Call::Send(Saying { text: "Ready".into(), ..Saying::default() })).unwrap();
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
        "icebow-plugin.json".into(),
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
        icebow_client::ask_once(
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
        serde_json::from_value(icebow_client::ask_once(&home, Call::ListPlugins {}).unwrap()["plugins"].clone())
            .unwrap();
    assert!(!after_reject.iter().any(|p| p.id == "quick-audit"));

    // Now propose and approve -> plugin IS installed and active!
    let home_allow = home.clone();
    let sid_allow = sid.clone();
    let allow_handle = std::thread::spawn(move || {
        icebow_client::ask_once(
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
        serde_json::from_value(icebow_client::ask_once(&home, Call::ListPlugins {}).unwrap()["plugins"].clone())
            .unwrap();
    assert!(after_allow.iter().any(|p| p.id == "quick-audit" && p.enabled));

    // Verify in the live daemon that a sandboxed plugin attempting to connect to `icebowd.sock`
    // (even with `filesystem: "host"` and `network: true`) is refused by the OS sandbox.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let sock_probe_dir = ext_dir.join("sock-probe");
        std::fs::create_dir_all(&sock_probe_dir).unwrap();
        std::fs::write(
            sock_probe_dir.join("icebow-plugin.json"),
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
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: "icebow-plugin/1" } }) + "\n");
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
        icebow_client::ask_once(&home, Call::AddPlugin { path: sock_probe_dir.to_string_lossy().into_owned() })
            .unwrap();
        let sock_target = home.join("icebowd.sock");
        let probe_ans = icebow_client::ask_once(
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
            "sandboxed plugin must be refused when dialing live icebowd.sock: {probe_ans}"
        );
    }

    // Verify in the live Windows daemon that a sandboxed plugin attempting to read `icebowd.local`,
    // `state.sqlite`, or `plugins/secrets` (even with `filesystem: "host"` and `network: true`) is
    // refused by the Windows Low-IL sandbox + mandatory label sealing.
    #[cfg(target_os = "windows")]
    {
        let local_probe_dir = ext_dir.join("local-probe");
        std::fs::create_dir_all(&local_probe_dir).unwrap();
        std::fs::write(
            local_probe_dir.join("icebow-plugin.json"),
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
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: "icebow-plugin/1" } }) + "\n");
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
        icebow_client::ask_once(&home, Call::AddPlugin { path: local_probe_dir.to_string_lossy().into_owned() })
            .unwrap();
        let probe_ans = icebow_client::ask_once(
            &home,
            Call::PluginCall {
                plugin: "local-probe".into(),
                session: None,
                canvas: None,
                call_id: "wp1".into(),
                method: "probe".into(),
                params: json!({
                    "targets": {
                        "local": home.join("icebowd.local").to_string_lossy(),
                        "sqlite": home.join("state.sqlite").to_string_lossy(),
                        "secret": home.join("plugins").join("secrets").join("linear.vault.json").to_string_lossy(),
                    }
                }),
            },
        )
        .unwrap();
        assert_eq!(
            probe_ans["result"]["local"]["readable"], false,
            "sandboxed plugin must be refused reading live icebowd.local: {probe_ans}"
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
    let home = std::env::temp_dir().join(format!("icebowd-plugins-builtin-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();

    let start_host = || {
        icebowd::start(Config {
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

    let listed = icebow_client::ask_once(&home, Call::ListPlugins {}).unwrap();
    let installed: Vec<PluginSummary> = serde_json::from_value(listed["plugins"].clone()).unwrap();
    let built_ins: Vec<BuiltInPlugin> = serde_json::from_value(listed["built_in_plugins"].clone()).unwrap();
    assert_eq!(built_ins.len(), 9);
    assert!(
        !built_ins
            .iter()
            .any(|p| { matches!(p.id.as_str(), "ops-pulse" | "release-checklist" | "repo-memory" | "sqlite-viewer") })
    );
    assert_eq!(installed.len(), 1);
    assert!(installed.iter().all(|p| p.built_in && !p.enabled));
    assert!(built_ins.iter().any(|p| p.id == "preview-tunnel"));
    assert!(built_ins.iter().any(|p| p.id == "ios-ota" && p.skills == vec!["release"]));
    assert!(built_ins.iter().any(|p| p.id == "tv-remote" && p.name == "Xiaomi / Android TV Remote"));
    assert!(!installed.iter().any(|p| p.id == "linear"), "optional built-ins stay uninstalled until requested");

    let tools = icebow_client::ask_once(&home, Call::ListPluginTools {}).unwrap();
    assert!(tools["tools"].as_array().unwrap().is_empty(), "seeded disabled plugins expose no MCP tools");
    assert_eq!(tools["has_skills"], false, "no skills advertised before enabling a skill-bearing plugin");

    let enabled = icebow_client::ask_once(
        &home,
        Call::SetPluginEnabled { plugin: "preview-tunnel".into(), enabled: true, local_only: false },
    )
    .unwrap();
    let summary: PluginSummary = serde_json::from_value(enabled["plugin"].clone()).unwrap();
    assert_eq!(summary.id, "preview-tunnel");
    assert!(summary.built_in);
    assert!(summary.enabled);
    assert_eq!(summary.canvases, vec!["panel"]);

    let removed = icebow_client::ask_once(&home, Call::RemovePlugin { plugin: "preview-tunnel".into() }).unwrap();
    assert_eq!(removed["removed"], true);

    // Restarting the daemon must not re-seed the deleted built-in plugin.
    drop(running);
    let running2 = start_host();
    let after_restart = icebow_client::ask_once(&home, Call::ListPlugins {}).unwrap();
    let installed_after: Vec<PluginSummary> = serde_json::from_value(after_restart["plugins"].clone()).unwrap();
    assert!(installed_after.is_empty());
    assert!(!installed_after.iter().any(|p| p.id == "preview-tunnel"));

    // Reinstalling a deleted seeded built-in or installing an optional built-in brings it in enabled.
    let restored =
        icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "preview-tunnel".into() }).unwrap();
    let restored_summary: PluginSummary = serde_json::from_value(restored["plugin"].clone()).unwrap();
    assert_eq!(restored_summary.id, "preview-tunnel");
    assert!(restored_summary.built_in);
    assert!(restored_summary.enabled);

    let installed_opt =
        icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "ios-ota".into() }).unwrap();
    let opt_summary: PluginSummary = serde_json::from_value(installed_opt["plugin"].clone()).unwrap();
    assert_eq!(opt_summary.id, "ios-ota");
    assert!(opt_summary.built_in);
    assert!(opt_summary.enabled);

    assert!(
        icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "unknown-plugin".into() }).is_err(),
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
            let (status, resp_body) = if hdr_text.starts_with("POST /token ") {
                // The Linear connector's OAuth token exchange.
                ("200 OK", json!({ "access_token": "lin_oauth_integration_xyz", "expires_in": 3600 }))
            } else if !auth_ok {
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

fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, body) in entries {
        let offset = u32::try_from(out.len()).unwrap();
        let name_bytes = name.as_bytes();
        let crc = crc32(body);
        let len = u32::try_from(body.len()).unwrap();
        let name_len = u16::try_from(name_bytes.len()).unwrap();

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(body);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(out.len()).unwrap();
    let cd_size = u32::try_from(central.len()).unwrap();
    let count = u16::try_from(entries.len()).unwrap();
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn http_get_sync(url: &str, range: Option<&str>) -> (u16, String, Vec<u8>) {
    use std::io::{Read, Write};

    let without_scheme = url.strip_prefix("http://").expect("http:// loopback url");
    let (host_port, path) = match without_scheme.split_once('/') {
        Some((hp, rest)) => (hp, format!("/{rest}")),
        None => (without_scheme, "/".to_owned()),
    };
    let mut stream = std::net::TcpStream::connect(host_port).expect("connect loopback OTA server");
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n");
    if let Some(r) = range {
        req.push_str(&format!("Range: {r}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("HTTP header separator");
    let headers = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status: u16 = headers.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, headers, raw[split + 4..].to_vec())
}

#[test]
fn host_installs_and_serves_ipa_with_ios_ota_plugin() {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    unsafe {
        std::env::set_var("ICEBOW_PLUGIN_SANDBOX", "off");
    }
    let home = std::env::temp_dir().join(format!("icebowd-ios-ota-it-{}", std::process::id()));
    let ext_dir = std::env::temp_dir().join(format!("icebowd-ios-ota-ext-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ext_dir);
    std::fs::create_dir_all(&home).unwrap();
    let ws_dir = ext_dir.join("workspace");
    let outside_dir = ext_dir.join("outside");
    std::fs::create_dir_all(&ws_dir).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();

    let info_plist = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>dev.icebow.app</string>
  <key>CFBundleDisplayName</key>
  <string>Icebow</string>
  <key>CFBundleShortVersionString</key>
  <string>1.2.3</string>
  <key>CFBundleVersion</key>
  <string>42</string>
</dict>
</plist>"#;
    let ipa_bytes = build_stored_zip(&[
        ("Payload/Icebow.app/Info.plist", info_plist),
        ("Payload/Icebow.app/Icebow", b"FAKE-MACH-O-PAYLOAD-BYTES"),
    ]);
    let ipa_path = ws_dir.join("Icebow.ipa");
    let outside_ipa = outside_dir.join("Outside.ipa");
    let not_ipa = ws_dir.join("notes.txt");
    std::fs::write(&ipa_path, &ipa_bytes).unwrap();
    std::fs::write(&outside_ipa, &ipa_bytes).unwrap();
    std::fs::write(&not_ipa, b"plain text").unwrap();

    let running = icebowd::start(Config {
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
    icebow_client::ask_once(&home, Call::AddProject { path: ws_dir.to_string_lossy().into_owned() }).unwrap();

    // 1. Install `ios-ota` from the bundled built-in catalog.
    let installed = icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "ios-ota".into() }).unwrap();
    let summary: PluginSummary = serde_json::from_value(installed["plugin"].clone()).unwrap();
    assert_eq!(summary.id, "ios-ota");
    assert!(summary.built_in);
    assert!(summary.enabled);
    assert_eq!(summary.canvases, vec!["installer"]);
    assert_eq!(summary.skills, vec!["release"]);
    assert!(summary.tools.contains(&"plugin_ios-ota__serve".to_owned()));

    let listed_tools = icebow_client::ask_once(&home, Call::ListPluginTools {}).unwrap();
    assert_eq!(listed_tools["has_skills"], true);
    let skill_ans = icebow_client::ask_once(
        &home,
        Call::ReadPluginSkill { plugin: "ios-ota".into(), skill: "release".into(), path: None },
    )
    .unwrap();
    assert!(skill_ans["content"].as_str().unwrap().contains("iOS OTA Release Workflow"));
    assert!(
        icebow_client::ask_once(
            &home,
            Call::ReadPluginSkill {
                plugin: "ios-ota".into(),
                skill: "release".into(),
                path: Some("../../icebow-plugin.json".into()),
            },
        )
        .is_err(),
        "read_plugin_skill must reject paths escaping the skill folder"
    );

    // 2. Reject paths outside the workspace and non-.ipa files.
    let outside_err = icebow_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "ios-ota".into(),
            tool: "serve".into(),
            arguments: json!({ "ipa": outside_ipa.to_string_lossy(), "provider": "loopback" }),
        },
    );
    assert!(outside_err.is_err(), "ios-ota must reject IPA paths outside workspace roots");

    let ext_err = icebow_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "ios-ota".into(),
            tool: "serve".into(),
            arguments: json!({ "ipa": not_ipa.to_string_lossy(), "provider": "loopback" }),
        },
    );
    assert!(ext_err.is_err(), "ios-ota must reject non-.ipa files");

    // 3. Serve the signed workspace IPA over loopback and verify OTA endpoints.
    let served = icebow_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "ios-ota".into(),
            tool: "serve".into(),
            arguments: json!({
                "ipa": ipa_path.to_string_lossy(),
                "provider": "loopback",
                "max_downloads": 3
            }),
        },
    )
    .unwrap();
    let result = &served["result"];
    let share_id = result["id"].as_str().expect("share id");
    let install_url = result["installUrl"].as_str().expect("installUrl");
    let manifest_url = result["manifestUrl"].as_str().expect("manifestUrl");
    assert_eq!(result["appName"], "Icebow");
    assert_eq!(result["bundleId"], "dev.icebow.app");
    assert_eq!(result["shortVersion"], "1.2.3");
    assert_eq!(result["buildNumber"], "42");
    assert!(result["itmsUrl"].as_str().unwrap().starts_with("itms-services://?action=download-manifest&url="));

    // Wrong token must 404.
    let wrong_url = format!("{}/t/wrong-token/manifest.plist", install_url.split("/t/").next().unwrap());
    let (status_404, _, _) = http_get_sync(&wrong_url, None);
    assert_eq!(status_404, 404);

    // Install landing page contains itms-services link and app metadata.
    let (status_html, _, body_html) = http_get_sync(install_url, None);
    assert_eq!(status_html, 200);
    let html = String::from_utf8(body_html).unwrap();
    assert!(html.contains("itms-services://?action=download-manifest&amp;url="));
    assert!(html.contains("Icebow"));
    assert!(html.contains("dev.icebow.app"));

    // Manifest plist references the exact bundle metadata and /app.ipa URL.
    let (status_xml, _, body_xml) = http_get_sync(manifest_url, None);
    assert_eq!(status_xml, 200);
    let xml = String::from_utf8(body_xml).unwrap();
    assert!(xml.contains("<string>software-package</string>"));
    assert!(xml.contains("<string>dev.icebow.app</string>"));
    assert!(xml.contains("<string>1.2.3</string>"));
    let ipa_url = manifest_url.replace("/manifest.plist", "/app.ipa");
    assert!(xml.contains(&format!("<string>{ipa_url}</string>")));

    // Byte-range download (used by iOS appstored) returns 206 Partial Content.
    let (status_206, hdrs_206, body_206) = http_get_sync(&ipa_url, Some("bytes=0-15"));
    assert_eq!(status_206, 206);
    assert!(hdrs_206.to_ascii_lowercase().contains("content-range: bytes 0-15/"));
    assert_eq!(body_206, &ipa_bytes[..16]);

    // Full download returns exact IPA bytes.
    let (status_200, _, body_200) = http_get_sync(&ipa_url, None);
    assert_eq!(status_200, 200);
    assert_eq!(body_200, ipa_bytes);

    // List reflects the active share and download count, then stop shuts it down.
    let listed = icebow_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "ios-ota".into(),
            tool: "list".into(),
            arguments: json!({}),
        },
    )
    .unwrap();
    let shares = listed["result"]["shares"].as_array().unwrap();
    assert_eq!(shares.len(), 1);
    assert!(shares[0]["downloads"].as_u64().unwrap() >= 1);

    let stopped = icebow_client::ask_once(
        &home,
        Call::PluginToolCall {
            session: SessionId("w1".into()),
            plugin: "ios-ota".into(),
            tool: "stop".into(),
            arguments: json!({ "id": share_id }),
        },
    )
    .unwrap();
    assert_eq!(stopped["result"]["stopped"], json!([share_id]));

    // 4. On macOS, also verify binary Info.plist extraction via `plutil` inside the Seatbelt sandbox.
    #[cfg(target_os = "macos")]
    {
        let bin_plist_path = ext_dir.join("Info.plist");
        std::fs::write(&bin_plist_path, info_plist).unwrap();
        let converted =
            std::process::Command::new("plutil").args(["-convert", "binary1"]).arg(&bin_plist_path).status().unwrap();
        assert!(converted.success());
        let bin_plist_bytes = std::fs::read(&bin_plist_path).unwrap();
        assert!(bin_plist_bytes.starts_with(b"bplist"));
        let bin_ipa_path = ws_dir.join("IcebowBinary.ipa");
        std::fs::write(&bin_ipa_path, build_stored_zip(&[("Payload/Icebow.app/Info.plist", &bin_plist_bytes)]))
            .unwrap();
        let bin_served = icebow_client::ask_once(
            &home,
            Call::PluginToolCall {
                session: SessionId("w1".into()),
                plugin: "ios-ota".into(),
                tool: "serve".into(),
                arguments: json!({
                    "ipa": bin_ipa_path.to_string_lossy(),
                    "provider": "loopback",
                }),
            },
        )
        .unwrap();
        assert_eq!(bin_served["result"]["bundleId"], "dev.icebow.app");
        assert_eq!(bin_served["result"]["shortVersion"], "1.2.3");
        assert_eq!(bin_served["result"]["buildNumber"], "42");
        icebow_client::ask_once(
            &home,
            Call::PluginToolCall {
                session: SessionId("w1".into()),
                plugin: "ios-ota".into(),
                tool: "stop".into(),
                arguments: json!({}),
            },
        )
        .unwrap();
    }

    drop(running);
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&ext_dir);
}

#[test]
fn ios_ota_one_click_build_and_serve_builds_when_missing_and_skips_when_fresh() {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    unsafe {
        std::env::set_var("ICEBOW_PLUGIN_SANDBOX", "off");
    }

    let tmp = std::env::temp_dir().join(format!("icebowd-ios-ota-build-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let proj_dir = home.join("worktrees").join("w1").join("app-repo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();

    // Seed a tiny cross-platform build script that creates a valid signed-structure .ipa
    // and counts how many times it has run.
    let info_plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>dev.icebow.app</string>
  <key>CFBundleDisplayName</key><string>Icebow</string>
  <key>CFBundleShortVersionString</key><string>2.0.0</string>
  <key>CFBundleVersion</key><string>7</string>
</dict></plist>"#;
    let ipa_bytes = build_stored_zip(&[("Payload/Icebow.app/Info.plist", info_plist.as_bytes())]);
    std::fs::write(proj_dir.join("seed-ipa.bin"), &ipa_bytes).unwrap();
    std::fs::write(
        proj_dir.join("make-ipa.mjs"),
        r#"import fs from 'node:fs';
import path from 'node:path';
const countFile = path.resolve('build-count.txt');
const next = (fs.existsSync(countFile) ? Number(fs.readFileSync(countFile, 'utf8').trim()) || 0 : 0) + 1;
fs.writeFileSync(countFile, String(next));
fs.mkdirSync(path.resolve('build/nsh/ios'), { recursive: true });
fs.copyFileSync(path.resolve('seed-ipa.bin'), path.resolve('build/nsh/ios/Icebow.ipa'));
console.log('Built fake Icebow.ipa #' + next);
"#,
    )
    .unwrap();

    let running = icebowd::start(Config {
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

    // Install built-in `ios-ota` and configure its build_command to our workspace script.
    let installed = icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "ios-ota".into() }).unwrap();
    let summary: PluginSummary = serde_json::from_value(installed["plugin"].clone()).unwrap();
    assert!(summary.tools.contains(&"plugin_ios-ota__build_and_serve".to_owned()));
    assert_eq!(summary.dock.len(), 1);
    assert_eq!(summary.dock[0].id, "ota");

    icebow_client::ask_once(
        &home,
        Call::SetPluginConfig {
            plugin: "ios-ota".into(),
            key: "build_command".into(),
            value: json!("node make-ipa.mjs"),
        },
    )
    .unwrap();

    // 1. First one-click `build_and_serve`: no .ipa exists yet -> starts native host build job.
    let first = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-build-1".into(),
            method: "build_and_serve".into(),
            params: json!({
                "project": proj_dir.to_string_lossy(),
                "mode": "debug",
                "provider": "loopback",
                "ttl_minutes": 60,
            }),
        },
    )
    .unwrap();
    assert_eq!(first["result"]["built"], true, "missing IPA must trigger build: {first}");
    assert_eq!(first["result"]["skippedBuild"], false);

    // Poll `status` until the build finishes and automatically starts serving the .ipa.
    let mut live_share_id = String::new();
    for i in 0..40 {
        let st = icebow_client::ask_once(
            &home,
            Call::PluginCall {
                plugin: "ios-ota".into(),
                session: None,
                canvas: Some("installer".into()),
                call_id: format!("ota-status-{i}"),
                method: "status".into(),
                params: json!({}),
            },
        )
        .unwrap();
        let result = &st["result"];
        if result["activeBuild"]["status"] == "done" {
            let shares = result["shares"].as_array().unwrap();
            assert_eq!(shares.len(), 1, "completed build must auto-serve IPA: {result}");
            assert_eq!(shares[0]["appName"], "Icebow");
            assert_eq!(shares[0]["shortVersion"], "2.0.0");
            live_share_id = shares[0]["id"].as_str().unwrap().to_owned();
            break;
        }
        assert_ne!(result["activeBuild"]["status"], "failed", "build unexpectedly failed: {result}");
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(!live_share_id.is_empty(), "timed out waiting for ios-ota build_and_serve to go live");
    assert_eq!(std::fs::read_to_string(proj_dir.join("build-count.txt")).unwrap().trim(), "1");

    // Stop the first share before triggering again.
    icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-stop-1".into(),
            method: "stop".into(),
            params: json!({ "id": live_share_id }),
        },
    )
    .unwrap();

    // 2. Second `build_and_serve` with no changes -> skips rebuild and serves immediately!
    let second = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-build-2".into(),
            method: "build_and_serve".into(),
            params: json!({
                "project": proj_dir.to_string_lossy(),
                "mode": "debug",
                "provider": "loopback",
                "ttl_minutes": 60,
            }),
        },
    )
    .unwrap();
    assert_eq!(second["result"]["skippedBuild"], true, "fresh IPA should skip rebuild: {second}");
    assert_eq!(second["result"]["built"], false);
    assert!(second["result"]["installUrl"].as_str().unwrap().contains("/install.html"));
    assert_eq!(std::fs::read_to_string(proj_dir.join("build-count.txt")).unwrap().trim(), "1");

    // Clean up active shares.
    icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-stop-all".into(),
            method: "stop".into(),
            params: json!({}),
        },
    )
    .unwrap();

    drop(running);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ios_ota_has_no_default_build_script_and_runs_custom_per_project_configs() {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    unsafe {
        std::env::set_var("ICEBOW_PLUGIN_SANDBOX", "off");
    }

    let tmp = std::env::temp_dir().join(format!("icebowd-ios-ota-perproj-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let proj_a = home.join("worktrees").join("w1").join("app-alpha");
    let proj_b = home.join("worktrees").join("w2").join("app-beta");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();

    let plist_a = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>dev.example.alpha</string>
  <key>CFBundleDisplayName</key><string>AlphaApp</string>
  <key>CFBundleShortVersionString</key><string>1.0.0</string>
  <key>CFBundleVersion</key><string>1</string>
</dict></plist>"#;
    let plist_b = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>dev.example.beta</string>
  <key>CFBundleDisplayName</key><string>BetaApp</string>
  <key>CFBundleShortVersionString</key><string>3.2.1</string>
  <key>CFBundleVersion</key><string>9</string>
</dict></plist>"#;

    std::fs::write(proj_a.join("seed.bin"), build_stored_zip(&[("Payload/Alpha.app/Info.plist", plist_a.as_bytes())]))
        .unwrap();
    std::fs::write(
        proj_a.join("build-alpha.mjs"),
        r#"import fs from 'node:fs';
import path from 'node:path';
fs.mkdirSync(path.resolve('out/alpha'), { recursive: true });
fs.copyFileSync(path.resolve('seed.bin'), path.resolve('out/alpha/Alpha.ipa'));
"#,
    )
    .unwrap();

    std::fs::write(proj_b.join("seed.bin"), build_stored_zip(&[("Payload/Beta.app/Info.plist", plist_b.as_bytes())]))
        .unwrap();
    std::fs::write(
        proj_b.join("build-beta.mjs"),
        r#"import fs from 'node:fs';
import path from 'node:path';
fs.mkdirSync(path.resolve('dist/ios'), { recursive: true });
fs.copyFileSync(path.resolve('seed.bin'), path.resolve('dist/ios/Beta.ipa'));
"#,
    )
    .unwrap();

    let running = icebowd::start(Config {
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

    let installed = icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "ios-ota".into() }).unwrap();
    let summary: PluginSummary = serde_json::from_value(installed["plugin"].clone()).unwrap();
    assert_eq!(summary.config_values.get("build_command").and_then(|v| v.as_str()).unwrap_or(""), "");
    assert_eq!(summary.config_values.get("release_build_command").and_then(|v| v.as_str()).unwrap_or(""), "");
    assert_eq!(summary.config_values.get("ipa_rel_path").and_then(|v| v.as_str()).unwrap_or(""), "");

    // 1. Without project config (no default), build_and_serve returns a clear configuration error.
    let err = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-unconfigured".into(),
            method: "build_and_serve".into(),
            params: json!({
                "project": proj_a.to_string_lossy(),
                "mode": "debug",
                "provider": "loopback",
            }),
        },
    );
    assert!(err.is_err(), "unconfigured project must fail without a default script");

    // 2. Configure each project with its own distinct build script & IPA output path.
    icebow_client::ask_once(
        &home,
        Call::SetPluginProjectConfig {
            plugin: "ios-ota".into(),
            project: proj_a.to_string_lossy().into_owned(),
            values: BTreeMap::from([
                ("build_command".into(), json!("node build-alpha.mjs")),
                ("ipa_rel_path".into(), json!("out/alpha/Alpha.ipa")),
            ]),
            session: None,
            canvas: None,
            call_id: String::new(),
        },
    )
    .unwrap();
    icebow_client::ask_once(
        &home,
        Call::SetPluginProjectConfig {
            plugin: "ios-ota".into(),
            project: proj_b.to_string_lossy().into_owned(),
            values: BTreeMap::from([
                ("build_command".into(), json!("node build-beta.mjs")),
                ("ipa_rel_path".into(), json!("dist/ios/Beta.ipa")),
            ]),
            session: None,
            canvas: None,
            call_id: String::new(),
        },
    )
    .unwrap();

    // 3. Build & serve Project A -> produces AlphaApp via build-alpha.mjs.
    let res_a = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-a-1".into(),
            method: "build_and_serve".into(),
            params: json!({
                "project": proj_a.to_string_lossy(),
                "mode": "debug",
                "provider": "loopback",
            }),
        },
    )
    .unwrap();
    assert_eq!(res_a["result"]["built"], true);
    assert_eq!(res_a["result"]["build"]["command"], "node build-alpha.mjs");

    let mut saw_alpha = false;
    for i in 0..40 {
        let st = icebow_client::ask_once(
            &home,
            Call::PluginCall {
                plugin: "ios-ota".into(),
                session: None,
                canvas: Some("installer".into()),
                call_id: format!("ota-a-st-{i}"),
                method: "status".into(),
                params: json!({}),
            },
        )
        .unwrap();
        if st["result"]["activeBuild"]["status"] == "done" {
            let shares = st["result"]["shares"].as_array().unwrap();
            assert!(shares.iter().any(|s| s["appName"] == "AlphaApp"), "expected AlphaApp share: {st}");
            saw_alpha = true;
            break;
        }
        assert_ne!(st["result"]["activeBuild"]["status"], "failed", "alpha build failed: {st}");
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(saw_alpha, "timed out waiting for AlphaApp build");

    // 4. Build & serve Project B -> produces BetaApp via build-beta.mjs.
    let res_b = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-b-1".into(),
            method: "build_and_serve".into(),
            params: json!({
                "project": proj_b.to_string_lossy(),
                "mode": "debug",
                "provider": "loopback",
            }),
        },
    )
    .unwrap();
    assert_eq!(res_b["result"]["built"], true);
    assert_eq!(res_b["result"]["build"]["command"], "node build-beta.mjs");

    let mut saw_beta = false;
    for i in 0..40 {
        let st = icebow_client::ask_once(
            &home,
            Call::PluginCall {
                plugin: "ios-ota".into(),
                session: None,
                canvas: Some("installer".into()),
                call_id: format!("ota-b-st-{i}"),
                method: "status".into(),
                params: json!({}),
            },
        )
        .unwrap();
        if st["result"]["activeBuild"]["status"] == "done" {
            let shares = st["result"]["shares"].as_array().unwrap();
            assert!(shares.iter().any(|s| s["appName"] == "BetaApp"), "expected BetaApp share: {st}");
            saw_beta = true;
            break;
        }
        assert_ne!(st["result"]["activeBuild"]["status"], "failed", "beta build failed: {st}");
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(saw_beta, "timed out waiting for BetaApp build");

    let _ = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-stop-all".into(),
            method: "stop".into(),
            params: json!({}),
        },
    );

    drop(running);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ios_ota_suggests_workspace_paths_and_saves_config_via_plugin_call_fallback() {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    unsafe {
        std::env::set_var("ICEBOW_PLUGIN_SANDBOX", "off");
    }

    let tmp = std::env::temp_dir().join(format!("icebowd-ios-ota-suggest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let proj = home.join("worktrees").join("w1").join("Icebow");
    let outside = tmp.join("outside");
    let custom_plugin_dir = tmp.join("custom-plugin");
    std::fs::create_dir_all(proj.join("scripts")).unwrap();
    std::fs::create_dir_all(proj.join("build/nsh/ios")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&custom_plugin_dir).unwrap();

    std::fs::write(proj.join("scripts/run-ios.sh"), "#!/bin/sh\necho build\n").unwrap();
    std::fs::write(proj.join("scripts/common.sh"), "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(proj.join("scripts/run-ios.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>dev.icebow.app</string>
  <key>CFBundleDisplayName</key><string>Icebow</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>1</string>
</dict></plist>"#;
    std::fs::write(
        proj.join("build/nsh/ios/Icebow.ipa"),
        build_stored_zip(&[("Payload/Icebow.app/Info.plist", plist.as_bytes())]),
    )
    .unwrap();
    std::fs::write(outside.join("Secret.ipa"), b"not-in-workspace").unwrap();

    // Non-built-in plugin to verify __icebow.setProjectConfig enforces built-in restriction.
    std::fs::write(
        custom_plugin_dir.join("icebow-plugin.json"),
        r#"{
  "id": "third-party-demo",
  "name": "Third Party Demo",
  "version": "0.1.0",
  "tier": "declarative",
  "config": [{ "key": "build_command", "label": "Cmd", "kind": "string", "default_value": "" }]
}"#,
    )
    .unwrap();

    let running = icebowd::start(Config {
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

    icebow_client::ask_once(&home, Call::AddProject { path: proj.to_string_lossy().into_owned() }).unwrap();
    icebow_client::ask_once(&home, Call::InstallBuiltInPlugin { plugin: "ios-ota".into() }).unwrap();
    icebow_client::ask_once(&home, Call::AddPlugin { path: custom_plugin_dir.to_string_lossy().into_owned() }).unwrap();

    // 1. Command path suggestions: partial `scrip` suggests `scripts/run-ios.sh` and `scripts/`.
    let cmd_res = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-suggest-cmd".into(),
            method: "suggest_paths".into(),
            params: json!({
                "project": proj.to_string_lossy(),
                "query": "scrip",
                "kind": "command",
            }),
        },
    )
    .unwrap();
    let cmd_items = cmd_res["result"]["items"].as_array().unwrap();
    assert_eq!(cmd_items[0]["value"], "scripts/run-ios.sh", "expected scripts/run-ios.sh ranked first: {cmd_res}");
    assert!(cmd_items.iter().any(|i| i["value"] == "scripts/" && i["isDir"] == true), "missing scripts/: {cmd_res}");

    // Path traversal is rejected.
    let trav_res = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-suggest-trav".into(),
            method: "suggest_paths".into(),
            params: json!({
                "project": proj.to_string_lossy(),
                "query": "../",
                "kind": "command",
            }),
        },
    )
    .unwrap();
    assert!(trav_res["result"]["items"].as_array().unwrap().is_empty());

    // 2. Relative IPA path suggestion discovers build/nsh/ios/Icebow.ipa.
    let ipa_rel_res = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-suggest-ipa-rel".into(),
            method: "suggest_paths".into(),
            params: json!({
                "project": proj.to_string_lossy(),
                "query": "",
                "kind": "ipa_relative",
            }),
        },
    )
    .unwrap();
    let ipa_rel_items = ipa_rel_res["result"]["items"].as_array().unwrap();
    assert!(
        ipa_rel_items.iter().any(|i| i["value"] == "build/nsh/ios/Icebow.ipa" && i["kind"] == "ipa"),
        "expected discovered IPA in relative suggestions: {ipa_rel_res}"
    );

    // 3. Absolute IPA suggestion stays strictly inside workspace roots and never leaks outside paths.
    let ipa_abs_res = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-suggest-ipa-abs".into(),
            method: "suggest_paths".into(),
            params: json!({
                "project": proj.to_string_lossy(),
                "query": format!("{}/", outside.to_string_lossy()),
                "kind": "ipa_absolute",
            }),
        },
    )
    .unwrap();
    assert!(
        ipa_abs_res["result"]["items"].as_array().unwrap().is_empty(),
        "must not leak files outside permitted workspace roots: {ipa_abs_res}"
    );

    // 4. Fallback config save via Call::PluginCall("__icebow.setProjectConfig") works from built-in Canvas.
    let saved = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-fallback-save".into(),
            method: "__icebow.setProjectConfig".into(),
            params: json!({
                "project": proj.to_string_lossy(),
                "values": {
                    "build_command": "scripts/run-ios.sh --ipa",
                    "release_build_command": null,
                    "ipa_rel_path": "build/nsh/ios/Icebow.ipa",
                }
            }),
        },
    )
    .unwrap();
    assert!(saved["result"]["project"].as_str().is_some(), "expected saved project key: {saved}");

    let status = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-status-after-save".into(),
            method: "status".into(),
            params: json!({}),
        },
    )
    .unwrap();
    let canonical_proj = std::fs::canonicalize(&proj).unwrap().to_string_lossy().into_owned();
    let saved_cfg = &status["result"]["projectConfigs"][&canonical_proj];
    assert_eq!(
        saved_cfg["build_command"], "scripts/run-ios.sh --ipa",
        "expected saved build_command in status: {status}"
    );
    assert_eq!(
        saved_cfg["ipa_rel_path"], "build/nsh/ios/Icebow.ipa",
        "expected saved ipa_rel_path in status: {status}"
    );
    assert_eq!(
        status["result"]["selectedProject"], canonical_proj,
        "expected saving project config to remember active project: {status}"
    );
    let projects_arr = status["result"]["projects"].as_array().unwrap();
    let proj_summary = projects_arr.iter().find(|p| p["path"] == canonical_proj).expect("project summary present");
    assert!(
        proj_summary["suggestedScripts"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|s| s["value"] == "scripts/run-ios.sh")),
        "expected precomputed suggestedScripts on project summary: {proj_summary}"
    );
    assert!(
        proj_summary["suggestedIpas"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|s| s["value"] == "build/nsh/ios/Icebow.ipa")),
        "expected precomputed suggestedIpas on project summary: {proj_summary}"
    );

    // 4b. Explicit select_project persists last active project for dropdown restoration.
    let sel_res = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: Some("installer".into()),
            call_id: "ota-select-project".into(),
            method: "select_project".into(),
            params: json!({ "project": proj.to_string_lossy() }),
        },
    )
    .unwrap();
    assert_eq!(sel_res["result"]["selectedProject"], canonical_proj);

    // 5. Fallback config save rejects missing canvas and non-built-in plugins.
    let no_canvas_err = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "ios-ota".into(),
            session: None,
            canvas: None,
            call_id: "ota-no-canvas".into(),
            method: "__icebow.setProjectConfig".into(),
            params: json!({
                "project": proj.to_string_lossy(),
                "values": { "build_command": "echo nope" }
            }),
        },
    );
    assert!(no_canvas_err.is_err(), "fallback save without canvas must be rejected");

    let third_party_err = icebow_client::ask_once(
        &home,
        Call::PluginCall {
            plugin: "third-party-demo".into(),
            session: None,
            canvas: Some("panel".into()),
            call_id: "tp-fallback".into(),
            method: "__icebow.setProjectConfig".into(),
            params: json!({
                "project": proj.to_string_lossy(),
                "values": { "build_command": "echo nope" }
            }),
        },
    );
    assert!(third_party_err.is_err(), "fallback save for non-built-in plugin must be rejected");

    let third_party_native_err = icebow_client::ask_once(
        &home,
        Call::SetPluginProjectConfig {
            plugin: "third-party-demo".into(),
            project: proj.to_string_lossy().into_owned(),
            values: BTreeMap::from([("build_command".into(), json!("echo nope"))]),
            session: None,
            canvas: Some("panel".into()),
            call_id: "tp-native".into(),
        },
    );
    assert!(third_party_native_err.is_err(), "canvas SetPluginProjectConfig for non-built-in plugin must be rejected");

    drop(running);
    let _ = std::fs::remove_dir_all(&tmp);
}
