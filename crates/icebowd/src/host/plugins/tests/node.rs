//! Plugins on a computer without Node.js, which run on the copy Icebow downloads.

use super::*;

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
    let node = NodeRuntime::downloading_from(&pipe, &sha256_bytes(&archive), &tmp.join("home"), "9.0.0", || false);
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
