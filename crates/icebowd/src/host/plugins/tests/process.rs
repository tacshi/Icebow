//! How a plugin's process starts, ends and is replaced, and the Node.js it runs on.

use super::*;

/// The start of a plugin's script: `hostCall` asks the host, `answer` replies, and `handle` is given
/// what the host asks.
const TALK: &str = r#"
const readline = require('node:readline');
let nextId = 1;
const pending = new Map();
const say = (frame) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...frame }) + '\n');
const answer = (msg, result) => say({ id: msg.id, result });
const hostCall = (method, params) => new Promise((resolve) => {
  pending.set(nextId, resolve);
  say({ id: nextId++, method, params });
});
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const msg = JSON.parse(line);
  if (msg.method) return handle(msg);
  pending.get(msg.id)?.(msg.result);
});
"#;

/// Adds a plugin whose script handles what the host asks with `handle`, a function of a message.
async fn running(name: &str, more: Value, handle: &str) -> (PathBuf, Arc<PluginManager>) {
    allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("src");
    std::fs::create_dir_all(&src).unwrap();
    let mut manifest = json!({
        "id": name, "name": name, "tier": "subprocess", "inject": ["storage"],
        "runtime": { "command": ["node", "server.js"] },
    });
    manifest.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    std::fs::write(src.join(MANIFEST_FILE), manifest.to_string()).unwrap();
    std::fs::write(src.join("server.js"), format!("{TALK}\nasync function handle(msg) {{\n{handle}\n}}\n")).unwrap();
    let (mgr, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    let added = mgr.add_from_dir(&src).await.unwrap();
    assert!(added.trouble.is_empty(), "{}", added.trouble);
    (tmp, mgr)
}

#[tokio::test]
async fn a_plugin_that_starts_slower_than_a_call_may_wait_is_there_for_a_later_one() {
    let (tmp, mgr) = running(
        "slow-start",
        json!({ "interceptors": ["session.turn.before"] }),
        "if (msg.method === 'plugin.initialize') return setTimeout(() => answer(msg, {}), 2500);
         answer(msg, { prepend_context: 'here at last' });",
    )
    .await;
    let slot = mgr.get_slot("slow-start").unwrap();
    drop(slot.stop_and_hold_backend().await);

    let session = SessionId("s-1".into());
    let mut told = Vec::new();
    for turn in 1..=3 {
        told = mgr.intercept_turn_before(&session, turn, "hi", &[], None).await.blocks;
    }
    assert!(!told.is_empty(), "every call ended the start it waited for");
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

/// On Windows, writes to Node.js still succeed after it closes fd 0; on Linux, `bwrap --unshare-pid`'s
/// outer monitor keeps fd 0 open until the plugin exits, so closing fd 0 inside Node.js does not raise EPIPE.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_plugin_that_no_longer_listens_is_started_anew() {
    let (tmp, mgr) = running(
        "deaf",
        json!({ "sources": [{ "prefix": "deaf", "label": "Deaf" }] }),
        "if (msg.method !== 'plugin.source_query' || msg.params.query !== 'stop') return answer(msg, { items: [] });
         setInterval(() => {}, 1000);
         answer(msg, { items: [] });
         // Node.js leaves the input itself open when it is done with the stream.
         setTimeout(() => { process.stdin.destroy(); require('node:fs').closeSync(0); }, 50);",
    )
    .await;
    let ask = async |query: &str| mgr.query_source("deaf", query, None).await;
    ask("stop").await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = ask("is anyone there").await;
    ask("and now").await.expect("another process answers");
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn what_a_plugin_saves_while_it_closes_is_there_after_a_reload() {
    let (tmp, mgr) = running(
        "last-words",
        json!({ "sources": [{ "prefix": "last", "label": "Last" }] }),
        "if (msg.method === 'plugin.shutdown') await hostCall('storage.set', { key: 'last', value: 'kept' });
         answer(msg, {});",
    )
    .await;
    mgr.reload("last-words").await.unwrap();
    assert_eq!(mgr.get_slot("last-words").unwrap().storage.get("last"), json!("kept"));
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn what_the_person_named_reaches_the_agent_though_a_plugin_is_slow_over_its_own_part() {
    let (tmp, mgr) = running(
        "half-slow",
        json!({ "sources": [{ "prefix": "doc", "label": "Docs" }], "interceptors": ["session.turn.before"] }),
        "if (msg.method === 'plugin.source_resolve')
           return setTimeout(() => answer(msg, { context: 'what the page says' }), 1200);
         if (msg.method !== 'plugin.intercept') answer(msg, {});",
    )
    .await;
    let prompt = mgr.prepare_turn_prompt(&SessionId("s-1".into()), 1, "Read @doc:7".into(), &[], None).await;
    assert!(prompt.contains("what the page says"), "{prompt}");
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn every_page_of_an_mcp_servers_tools_is_read() {
    let (tmp, mgr) = running(
        "many-tools",
        json!({ "tier": "mcp", "inject": [] }),
        "if (msg.method === 'initialize') return answer(msg, { protocolVersion: '2025-06-18', capabilities: {} });
         const at = Number(msg.params?.cursor ?? 0);
         if (msg.method === 'tools/list')
           answer(msg, { tools: [{ name: 'tool' + at, inputSchema: {} }], nextCursor: at < 2 ? String(at + 1) : undefined });",
    )
    .await;
    let names: Vec<String> = mgr.tools().into_iter().map(|tool| tool.name).collect();
    assert_eq!(names, ["tool0", "tool1", "tool2"]);
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Says which Node.js it runs on, and whether it can write beside it.
const SERVER: &str = r"
const { createInterface } = require('node:readline');
createInterface({ input: process.stdin }).on('line', (line) => {
  const { id, method } = JSON.parse(line);
  const writes = () => {
    try { require('node:fs').writeFileSync(process.execPath + '.changed', ''); return true; } catch { return false; }
  };
  const result = method === 'plugin.call' ? { version: process.version, at: process.execPath, writes: writes() } : {};
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\n');
  if (method === 'plugin.shutdown') process.exit(0);
});
";

/// A manager whose plugins run on `node`, and a folder with a plugin to install in it.
fn computer_with(tmp: &Path, node: impl FnOnce(&Path) -> Arc<NodeRuntime>) -> (Arc<PluginManager>, PathBuf) {
    allow_unsandboxed_plugins_on_unsupported_os();
    let _ = std::fs::remove_dir_all(tmp);
    let (home, plugin) = (tmp.join("home"), tmp.join("plugin"));
    for dir in [&home, &plugin] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(plugin.join("server.js"), SERVER).unwrap();
    std::fs::write(
        plugin.join(MANIFEST_FILE),
        r#"{
          "id": "about-node",
          "name": "About Node",
          "tier": "subprocess",
          "runtime": { "command": ["node", "server.js"], "persistent": true },
          "permissions": { "network": [], "filesystem": "none" }
        }"#,
    )
    .unwrap();
    let shared = Shared::open(&home).unwrap();
    let connectors = HostConnectors::open(&home).unwrap();
    let mgr = PluginManager::open_on(node(&home), &home, Arc::new(FakeBridge::default()), shared, connectors).unwrap();
    (mgr, plugin)
}

async fn about(mgr: &PluginManager) -> Result<Value> {
    mgr.call_plugin("about-node", None, None, "about", json!({})).await
}

async fn until_running(mgr: &PluginManager, within: Duration) -> PluginSummary {
    let started = Instant::now();
    loop {
        let summary = mgr.summary_of("about-node").unwrap();
        if summary.running || started.elapsed() > within {
            return summary;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A Node.js for the computer whose home is `tmp/home`, and what lets its download finish: its
/// archive is a pipe, which gives nothing until then. The Node.js in it is this computer's own.
#[cfg(unix)]
fn held_node(tmp: &Path) -> (Arc<NodeRuntime>, impl FnOnce() + use<>) {
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("node"))
        .find(|node| node.is_file())
        .expect("Node.js on this computer");
    write_script(&tmp.join("packed/bin/node"), &format!("exec '{}' \"$@\"", real.display()));
    let run = |program: &str, args: &[&str]| {
        assert!(std::process::Command::new(program).current_dir(tmp).args(args).status().unwrap().success());
    };
    run("tar", &["-czf", "ready.tar.gz", "packed"]);
    run("mkfifo", &["node.tar.gz"]);
    let (pipe, archive) = (tmp.join("node.tar.gz"), std::fs::read(tmp.join("ready.tar.gz")).unwrap());
    let node = NodeRuntime::downloading_from(&pipe, &sha256_of(&archive), &tmp.join("home"), "9.0.0", || false);
    // Opening the pipe blocks until the download reads it, which the test's own thread runs.
    let finish = move || drop(std::thread::spawn(move || std::fs::write(&pipe, &archive)));
    (node, finish)
}

#[cfg(unix)]
fn write_script(at: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_plugin_waits_for_its_node_without_a_strike_and_starts_once_it_is_there() {
    let tmp = std::env::temp_dir().join(format!("icebow-node-wait-{}", std::process::id()));
    let mut finish = None;
    let (mgr, plugin) = computer_with(&tmp, |_| {
        let (node, finishes) = held_node(&tmp);
        finish = Some(finishes);
        node
    });

    let installed = mgr.add_from_dir(&plugin).await.unwrap();
    assert!(installed.waits_for_node && !installed.running, "installing does not wait for the download");
    assert_eq!(installed.trouble, "");
    for _ in 0..6 {
        let why = about(&mgr).await.unwrap_err();
        assert!(format!("{why:#}").contains("is downloading Node.js"), "{why:#}");
    }
    assert!(!mgr.summary_of("about-node").unwrap().scorecard.breaker_open);

    finish.unwrap()();
    let summary = until_running(&mgr, Duration::from_secs(20)).await;
    assert!(summary.running && !summary.waits_for_node, "{summary:?}");
    assert!(about(&mgr).await.unwrap()["version"].is_string());
    assert_eq!(mgr.summary_of("about-node").unwrap().trouble, "");
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(unix)]
#[tokio::test]
async fn a_plugin_that_fails_on_the_node_there_is_starts_on_the_one_that_comes() {
    let tmp = std::env::temp_dir().join(format!("icebow-node-old-{}", std::process::id()));
    let mut finish = None;
    let (mgr, plugin) = computer_with(&tmp, |home| {
        write_script(&home.join("runtimes/node/1.0.0/bin/node"), "exit 1");
        let (node, finishes) = held_node(&tmp);
        finish = Some(finishes);
        node
    });
    let installed = mgr.add_from_dir(&plugin).await.unwrap();
    assert!(!installed.running && !installed.waits_for_node && !installed.trouble.is_empty(), "{installed:?}");

    finish.unwrap()();
    let summary = until_running(&mgr, Duration::from_secs(20)).await;
    assert!(summary.running, "{summary:?}");
    assert!(about(&mgr).await.is_ok());
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
#[ignore = "downloads Node.js"]
async fn a_plugin_runs_on_the_node_icebow_downloads_and_cannot_change_it() {
    let tmp = std::env::temp_dir().join(format!("icebow-node-real-{}", std::process::id()));
    let (mgr, plugin) = computer_with(&tmp, NodeRuntime::downloading);
    assert!(mgr.add_from_dir(&plugin).await.unwrap().waits_for_node);
    let summary = until_running(&mgr, Duration::from_secs(300)).await;
    assert!(summary.running && summary.sandboxed, "{summary:?}");
    let said = about(&mgr).await.unwrap();
    let at = std::fs::canonicalize(said["at"].as_str().unwrap()).unwrap();
    assert!(at.starts_with(std::fs::canonicalize(tmp.join("home/runtimes/node")).unwrap()), "{said}");
    assert_eq!(said["writes"], false, "{said}");
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
