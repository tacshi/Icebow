use super::*;

#[tokio::test]
async fn mcp_app_advertises_ui_capability_opens_inline_canvas_and_proxies_app_calls() {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-mcp-apps-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let script_path = tmp.join("mock-mcp-app.mjs");
    std::fs::write(
        &script_path,
        r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin });
let sawUiCapability = false;
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    const ext = msg.params?.capabilities?.extensions?.['io.modelcontextprotocol/ui'];
    sawUiCapability = Array.isArray(ext?.mimeTypes) && ext.mimeTypes.includes('text/html;profile=mcp-app');
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        protocolVersion: '2025-06-18',
        capabilities: {
          tools: {},
          resources: {},
          extensions: { 'io.modelcontextprotocol/ui': { mimeTypes: ['text/html;profile=mcp-app'] } }
        },
        serverInfo: { name: 'Open Artifacts', version: '1.0.0' }
      }
    }) + '\n');
  } else if (msg.method === 'tools/list') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        tools: [
          {
            name: 'ShowArtifact',
            description: 'Show an interactive artifact card',
            inputSchema: { type: 'object', properties: { artifact_id: { type: 'string' }, title: { type: 'string' } } },
            _meta: { ui: { resourceUri: 'ui://open-artifacts/viewer.html' } }
          },
          {
            name: 'fetchSlide',
            description: 'App-only slide fetcher',
            inputSchema: { type: 'object', properties: { index: { type: 'number' } } },
            _meta: { ui: { visibility: ['app'] } }
          }
        ]
      }
    }) + '\n');
  } else if (msg.method === 'tools/call') {
    const name = msg.params?.name;
    const args = msg.params?.arguments || {};
    if (name === 'ShowArtifact') {
      process.stdout.write(JSON.stringify({
        jsonrpc: '2.0',
        id: msg.id,
        result: {
          content: [{ type: 'text', text: JSON.stringify({ ok: true, sawUiCapability, artifact_id: args.artifact_id }) }],
          structuredContent: {
            title: args.title || 'Artifact Deck',
            view_url: 'http://127.0.0.1:4800/a/' + (args.artifact_id || 'art_1'),
            sawUiCapability
          }
        }
      }) + '\n');
    } else if (name === 'fetchSlide') {
      process.stdout.write(JSON.stringify({
        jsonrpc: '2.0',
        id: msg.id,
        result: {
          content: [{ type: 'text', text: 'Slide ' + String(args.index ?? 0) }],
          structuredContent: { slide: args.index ?? 0 }
        }
      }) + '\n');
    }
  } else if (msg.method === 'resources/read') {
    const uri = msg.params?.uri;
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        contents: [{
          uri,
          mimeType: 'text/html;profile=mcp-app',
          text: '<!doctype html><html><body><div id="deck">8 core + editor packages</div></body></html>',
          _meta: {
            ui: {
              prefersBorder: true,
              csp: {
                connectDomains: ['http://127.0.0.1:4800', 'http://evil.invalid'],
                resourceDomains: ['https://cdn.example.com', '*']
              }
            }
          }
        }]
      }
    }) + '\n');
  }
});
"#,
    )
    .unwrap();

    let bridge = Arc::new(FakeBridge::default());
    let (mgr, _shared) = open_manager(&home, bridge.clone());
    let open_cmd = ["node".to_owned(), script_path.to_string_lossy().into_owned()];
    mgr.add_mcp_plugin(
        "open-artifacts",
        Some("Open Artifacts"),
        McpSpec::Stdio { command: &open_cmd, env: &BTreeMap::new(), secret_env: &BTreeMap::new() },
    )
    .await
    .unwrap();

    // Model sees ShowArtifact, NOT app-only fetchSlide.
    let exposed_tools = mgr.tools();
    assert!(
        exposed_tools.iter().any(|t| t.name == "showartifact"),
        "expected ShowArtifact in model tools: {exposed_tools:?}"
    );
    assert!(!exposed_tools.iter().any(|t| t.name == "fetchslide"), "app-only tool must stay hidden from model");

    let session = SessionId("w-mcpapp".into());
    let tool_res = mgr
        .call_tool(
            &session,
            "open-artifacts",
            "showartifact",
            json!({ "artifact_id": "art_42", "title": "8 Core + Editor Packages" }),
        )
        .await
        .unwrap();
    assert_eq!(tool_res["raw"]["structuredContent"]["sawUiCapability"], json!(true));

    let canvases: Vec<Canvas> = bridge.canvases.lock().unwrap().values().cloned().collect();
    assert_eq!(canvases.len(), 1, "expected 1 inline MCP App canvas");
    let canvas = &canvases[0];
    assert_eq!(canvas.scope, CanvasScope::session(session.clone()));
    assert_eq!(canvas.producer, "open-artifacts");
    assert_eq!(canvas.display, icebow_proto::CanvasDisplay::Inline);
    assert_eq!(canvas.focus, CanvasFocus::Passive);
    assert_eq!(canvas.title, "8 Core + Editor Packages");
    assert!(canvas.html.contains("8 core + editor packages"));
    let app = canvas.mcp_app.as_ref().expect("expected CanvasMcpApp metadata");
    assert_eq!(app.app_name, "Open Artifacts");
    assert_eq!(app.resource_uri, "ui://open-artifacts/viewer.html");
    assert_eq!(app.tool_name, "ShowArtifact");
    assert_eq!(app.view_url.as_deref(), Some("http://127.0.0.1:4800/a/art_42"));
    assert_eq!(app.tool_input, json!({ "artifact_id": "art_42", "title": "8 Core + Editor Packages" }));
    let csp = app.csp.as_ref().expect("expected sanitized CSP");
    assert_eq!(csp.connect_domains, vec!["http://127.0.0.1:4800".to_owned()]);
    assert_eq!(csp.resource_domains, vec!["https://cdn.example.com".to_owned()]);

    // App WebView can invoke app-only `fetchSlide` via `tools/call` and read `ui://` via `resources/read`.
    let slide_res = mgr
        .call_plugin(
            "open-artifacts",
            Some(&session),
            Some(&canvas.id),
            "tools/call",
            json!({ "name": "fetchSlide", "arguments": { "index": 2 } }),
        )
        .await
        .unwrap();
    assert_eq!(slide_res["structuredContent"]["slide"], json!(2));

    let resource_res = mgr
        .call_plugin(
            "open-artifacts",
            Some(&session),
            Some(&canvas.id),
            "resources/read",
            json!({ "uri": "ui://open-artifacts/viewer.html" }),
        )
        .await
        .unwrap();
    assert!(resource_res["contents"][0]["text"].as_str().unwrap().contains("8 core + editor packages"));

    // Unknown app tool and unsupported RPC method are rejected.
    assert!(
        mgr.call_plugin(
            "open-artifacts",
            Some(&session),
            Some(&canvas.id),
            "tools/call",
            json!({ "name": "nonexistent", "arguments": {} }),
        )
        .await
        .is_err()
    );
    assert!(
        mgr.call_plugin("open-artifacts", Some(&session), Some(&canvas.id), "prompts/get", json!({})).await.is_err()
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
