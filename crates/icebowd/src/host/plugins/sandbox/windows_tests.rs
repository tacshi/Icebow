use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::host::plugins::manifest::NetworkPermission;

#[test]
fn parses_node_permission_flag_across_node_versions() {
    assert_eq!(parse_node_permission_flag("v24.22.3\r\n"), Some("--permission"));
    assert_eq!(parse_node_permission_flag("v22.13.0\n"), Some("--permission"));
    assert_eq!(parse_node_permission_flag("v22.12.0\n"), Some("--experimental-permission"));
    assert_eq!(parse_node_permission_flag("v20.11.1\n"), Some("--experimental-permission"));
    assert_eq!(parse_node_permission_flag("v18.19.0\n"), None);
}

#[test]
fn push_unique_clean_path_keeps_both_non_canonical_and_canonical_absolute_forms() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-path-alias-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let sub = tmp.join("nested").join("leaf");
    std::fs::create_dir_all(&sub).unwrap();
    // Simulate a non-canonical absolute alias (e.g. `..` or 8.3 short segment) pointing at `sub`.
    let aliased = tmp.join("nested").join("..").join("nested").join("leaf");
    let mut paths = Vec::new();
    push_unique_clean_path(&mut paths, &aliased);
    let canonical = clean_canonical(&sub);
    assert!(
        paths.iter().any(|p| p.to_string_lossy().eq_ignore_ascii_case(&canonical.to_string_lossy())),
        "expected canonical path in {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.to_string_lossy().eq_ignore_ascii_case(&aliased.to_string_lossy())),
        "expected raw absolute path in {paths:?}"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn env_alias_path_rewrites_canonical_temp_workspace_to_short_env_prefix() {
    let raw_temp = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp");
    let canon_temp = Path::new(r"C:\Users\runneradmin\AppData\Local\Temp");
    let workspace = Path::new(r"C:\Users\runneradmin\AppData\Local\Temp\icebowd-mobile-ota-ext-2876\workspace");
    let aliased = env_alias_path_for(workspace, raw_temp, canon_temp);
    assert_eq!(
        aliased.as_deref(),
        Some(Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\icebowd-mobile-ota-ext-2876\workspace"))
    );
    // Sibling prefix (`Temp2`) must never match `Temp`.
    assert_eq!(
        env_alias_path_for(Path::new(r"C:\Users\runneradmin\AppData\Local\Temp2\ws"), raw_temp, canon_temp),
        None
    );
}

#[tokio::test]
async fn node_fs_none_net_blocked_prevents_worker_threads_binding_inspector_and_outside_reads() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let plugin_dir = icebow_home.join("plugins").join("escape-sim");
    let data_dir = icebow_home.join("plugins").join("data").join("escape-sim");
    let worktree_dir = icebow_home.join("worktrees").join("w1").join("repo");
    let attached_dir = icebow_home.join("attached").join("a1");
    let outside_user_dir = tmp.join("simulated-user-ssh");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&worktree_dir).unwrap();
    std::fs::create_dir_all(&attached_dir).unwrap();
    std::fs::create_dir_all(&outside_user_dir).unwrap();

    let wt_secret = worktree_dir.join("secret.env");
    let attached_secret = attached_dir.join("shot.txt");
    let outside_secret = outside_user_dir.join("id_rsa");
    std::fs::write(&wt_secret, "WT_SECRET=1").unwrap();
    std::fs::write(&attached_secret, "ATTACHED=1").unwrap();
    std::fs::write(&outside_secret, "PRIVATE_KEY").unwrap();

    std::fs::write(
        plugin_dir.join("server.mjs"),
        r#"import fs from 'node:fs';
import { Worker } from 'node:worker_threads';
import inspector from 'node:inspector';

const res = {
  workerBlocked: false,
  bindingBlocked: false,
  dlopenBlocked: false,
  inspectorBlocked: false,
  outsideReadBlocked: false,
  worktreeReadBlocked: false,
  attachedReadBlocked: false,
};

try {
  new Worker("require('node:net').createServer().listen(0);", { eval: true, execArgv: [] });
} catch {
  res.workerBlocked = true;
}
try {
  process.binding('tcp_wrap');
} catch {
  res.bindingBlocked = true;
}
try {
  process.dlopen({ exports: {} }, 'evil.node');
} catch {
  res.dlopenBlocked = true;
}
try {
  inspector.open(0, '127.0.0.1', false);
} catch {
  res.inspectorBlocked = true;
}
try {
  fs.readFileSync(process.env.PROBE_OUTSIDE, 'utf8');
} catch {
  res.outsideReadBlocked = true;
}
try {
  fs.readFileSync(process.env.PROBE_WT, 'utf8');
} catch {
  res.worktreeReadBlocked = true;
}
try {
  fs.readFileSync(process.env.PROBE_ATTACHED, 'utf8');
} catch {
  res.attachedReadBlocked = true;
}
process.stdout.write(JSON.stringify(res) + '\n');
process.exit(0);
"#,
    )
    .unwrap();

    let perms = PermissionsSpec {
        network: NetworkPermission::Blocked,
        filesystem: "none".into(),
        secrets: Vec::new(),
        auth: Vec::new(),
    };
    let roots = vec![icebow_home.join("worktrees")];
    let paths = SandboxPaths {
        icebow_home: &icebow_home,
        plugin_dir: &plugin_dir,
        data_dir: &data_dir,
        workspace_roots: &roots,
    };
    let mut env = BTreeMap::new();
    env.insert("NODE_OPTIONS".into(), "--import=data:text/javascript,console.log(1)".into());
    env.insert("PROBE_OUTSIDE".into(), outside_secret.to_string_lossy().into_owned());
    env.insert("PROBE_WT".into(), wt_secret.to_string_lossy().into_owned());
    env.insert("PROBE_ATTACHED".into(), attached_secret.to_string_lossy().into_owned());
    let extra = [("ICEBOW_PLUGIN_DATA_DIR", data_dir.to_string_lossy().into_owned())];
    let cfg = SpawnConfig {
        plugin_id: "escape-sim",
        program: "node",
        args: &["server.mjs".into()],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &extra,
        permissions: &perms,
        paths: &paths,
    };
    let mut child = spawn_sandboxed(&cfg).expect("spawn node escape probe");
    let mut stdout_text = String::new();
    let mut stderr_text = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let (out_res, err_res) =
            tokio::join!(child.stdout.read_to_string(&mut stdout_text), child.stderr.read_to_string(&mut stderr_text));
        out_res.unwrap();
        err_res.unwrap();
    })
    .await
    .expect("escape probe must finish promptly");
    child.handle.kill_and_wait().await;
    drop(child.tree);

    let parsed: serde_json::Value = serde_json::from_str(stdout_text.trim())
        .unwrap_or_else(|e| panic!("invalid json `{stdout_text}` (stderr: `{stderr_text}`): {e}"));
    assert_eq!(parsed["workerBlocked"], true, "worker_threads execArgv:[] bypass must be blocked: {parsed}");
    assert_eq!(parsed["bindingBlocked"], true, "process.binding('tcp_wrap') must be blocked: {parsed}");
    assert_eq!(parsed["dlopenBlocked"], true, "process.dlopen must be blocked: {parsed}");
    assert_eq!(parsed["inspectorBlocked"], true, "inspector.open must be blocked: {parsed}");
    assert_eq!(parsed["outsideReadBlocked"], true, "outside user files must be unreadable under fs:none: {parsed}");
    assert_eq!(parsed["worktreeReadBlocked"], true, "worktrees must be unreadable under fs:none: {parsed}");
    assert_eq!(parsed["attachedReadBlocked"], true, "attached files must be unreadable under fs:none: {parsed}");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn node_fs_none_net_blocked_runs_stdio_rpc_and_blocks_esm_network_and_spawn() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-nonet-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let plugin_dir = icebow_home.join("plugins").join("goals-sim");
    let data_dir = icebow_home.join("plugins").join("data").join("goals-sim");
    let sibling_data_dir = icebow_home.join("plugins").join("data").join("sibling");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&sibling_data_dir).unwrap();
    std::fs::write(icebow_home.join("icebowd.local"), "secret").unwrap();
    std::fs::write(sibling_data_dir.join("kv.json"), r#"{"k":"v"}"#).unwrap();

    std::fs::write(
        plugin_dir.join("server.mjs"),
        r#"import fs from 'node:fs';
import net from 'node:net';
import { request as httpRequest } from 'node:http';
import { ChildProcess, spawn as cpSpawn } from 'node:child_process';
import { createInterface } from 'node:readline';

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', async (line) => {
  const msg = JSON.parse(line);
  const res = {
    echo: msg.ping,
    dataRealpathOk: false,
    netBlocked: false,
    httpBlocked: false,
    fetchBlocked: false,
    spawnBlocked: false,
    bareSpawnBlocked: false,
    siblingBlocked: false,
    localBlocked: false,
  };
  try {
    res.dataRealpathOk = Boolean(fs.realpathSync(process.env.ICEBOW_PLUGIN_DATA_DIR));
  } catch {}
  try {
    await new Promise((resolve, reject) => {
      const srv = net.createServer();
      srv.once('error', reject);
      srv.listen(0, '127.0.0.1', () => srv.close(() => resolve()));
    });
  } catch (e) {
    res.netBlocked = e.code === 'EACCES';
  }
  try {
    httpRequest('http://127.0.0.1:1');
  } catch (e) {
    res.httpBlocked = e.code === 'EACCES';
  }
  try {
    await fetch('http://127.0.0.1:1');
  } catch (e) {
    res.fetchBlocked = e.code === 'EACCES';
  }
  try {
    cpSpawn('cmd.exe', ['/c', 'echo', 'hi']);
  } catch (e) {
    res.spawnBlocked = e.code === 'EACCES';
  }
  try {
    new ChildProcess().spawn({ file: 'cmd.exe', args: ['cmd.exe', '/c', 'echo', 'hi'], stdio: 'ignore' });
  } catch (e) {
    res.bareSpawnBlocked = e.code === 'EACCES';
  }
  try {
    fs.readFileSync(process.env.PROBE_SIBLING, 'utf8');
  } catch {
    res.siblingBlocked = true;
  }
  try {
    fs.readFileSync(process.env.PROBE_LOCAL, 'utf8');
  } catch {
    res.localBlocked = true;
  }
  process.stdout.write(JSON.stringify(res) + '\n');
  process.exit(0);
});
"#,
    )
    .unwrap();

    let perms = PermissionsSpec {
        network: NetworkPermission::Blocked,
        filesystem: "none".into(),
        secrets: Vec::new(),
        auth: Vec::new(),
    };
    let paths =
        SandboxPaths { icebow_home: &icebow_home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let mut env = BTreeMap::new();
    env.insert("PROBE_SIBLING".into(), sibling_data_dir.join("kv.json").to_string_lossy().into_owned());
    env.insert("PROBE_LOCAL".into(), icebow_home.join("icebowd.local").to_string_lossy().into_owned());
    let extra = [("ICEBOW_PLUGIN_DATA_DIR", data_dir.to_string_lossy().into_owned())];
    let cfg = SpawnConfig {
        plugin_id: "goals-sim",
        program: "node",
        args: &["server.mjs".into()],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &extra,
        permissions: &perms,
        paths: &paths,
    };
    let mut child = spawn_sandboxed(&cfg).expect("spawn node fs=none net=blocked");
    child.stdin.write_all(b"{\"ping\":\"pong\"}\n").await.unwrap();
    child.stdin.flush().await.unwrap();

    let mut stdout_text = String::new();
    let mut stderr_text = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let (out_res, err_res) =
            tokio::join!(child.stdout.read_to_string(&mut stdout_text), child.stderr.read_to_string(&mut stderr_text));
        out_res.unwrap();
        err_res.unwrap();
    })
    .await
    .expect("node plugin must reply promptly without timing out");
    child.handle.kill_and_wait().await;
    drop(child.tree);

    let parsed: serde_json::Value = serde_json::from_str(stdout_text.trim())
        .unwrap_or_else(|e| panic!("invalid json `{stdout_text}` (stderr: `{stderr_text}`): {e}"));
    assert_eq!(parsed["echo"], "pong");
    assert_eq!(parsed["dataRealpathOk"], true, "realpathSync(ICEBOW_PLUGIN_DATA_DIR) must succeed: {parsed}");
    assert_eq!(parsed["netBlocked"], true, "net.Server.listen must be blocked: {parsed}");
    assert_eq!(parsed["httpBlocked"], true, "ESM http.request must be blocked: {parsed}");
    assert_eq!(parsed["fetchBlocked"], true, "globalThis.fetch must be blocked: {parsed}");
    assert_eq!(parsed["spawnBlocked"], true, "ESM child_process.spawn must be blocked: {parsed}");
    assert_eq!(parsed["bareSpawnBlocked"], true, "ChildProcess.spawn must be blocked: {parsed}");
    assert_eq!(parsed["siblingBlocked"], true, "sibling plugin data must stay sealed: {parsed}");
    assert_eq!(parsed["localBlocked"], true, "icebowd.local must stay sealed: {parsed}");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn concurrent_spawns_do_not_race_or_stall_with_worktrees_present() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-concurrent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let worktree_dir = icebow_home.join("worktrees").join("w1").join("repo");
    std::fs::create_dir_all(&worktree_dir).unwrap();
    std::fs::write(worktree_dir.join("file.txt"), "repo").unwrap();

    let ids = ["goals", "linear", "preview-tunnel", "repo-memory"];
    for id in ids {
        let pdir = icebow_home.join("plugins").join(id);
        let ddir = icebow_home.join("plugins").join("data").join(id);
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::create_dir_all(&ddir).unwrap();
        std::fs::write(pdir.join("ping.mjs"), format!("process.stdout.write('{id}\\n');\n")).unwrap();
    }

    let mut tasks = Vec::new();
    for (idx, id) in ids.into_iter().enumerate() {
        let ah = icebow_home.clone();
        tasks.push(tokio::spawn(async move {
            let pdir = ah.join("plugins").join(id);
            let ddir = ah.join("plugins").join("data").join(id);
            let perms = PermissionsSpec {
                network: if idx % 2 == 0 { NetworkPermission::Blocked } else { NetworkPermission::Unrestricted },
                filesystem: "none".into(),
                secrets: Vec::new(),
                auth: Vec::new(),
            };
            let paths = SandboxPaths { icebow_home: &ah, plugin_dir: &pdir, data_dir: &ddir, workspace_roots: &[] };
            let env = BTreeMap::new();
            let extra = [("ICEBOW_PLUGIN_DATA_DIR", ddir.to_string_lossy().into_owned())];
            let cfg = SpawnConfig {
                plugin_id: id,
                program: "node",
                args: &["ping.mjs".into()],
                current_dir: &pdir,
                env: &env,
                extra_env: &extra,
                permissions: &perms,
                paths: &paths,
            };
            let mut child = spawn_sandboxed(&cfg)?;
            let mut out = String::new();
            let mut err = String::new();
            child.stdout.read_to_string(&mut out).await?;
            child.stderr.read_to_string(&mut err).await?;
            child.handle.kill_and_wait().await;
            drop(child.tree);
            anyhow::ensure!(out.trim() == id, "plugin `{id}` got stdout={out:?} stderr={err:?}");
            Ok::<(), anyhow::Error>(())
        }));
    }

    for task in tasks {
        tokio::time::timeout(std::time::Duration::from_secs(10), task)
            .await
            .expect("concurrent spawn must not time out")
            .unwrap()
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Asks `spawn_sandboxed` to start `program` for a plugin whose folder holds `files`, with open
/// network, and returns why it was refused (`None` when it started).
async fn refusal(name: &str, program: &str, filesystem: &str, files: &[(&str, &str)]) -> Option<String> {
    let tmp = std::env::temp_dir().join(format!("icebow-win-refusal-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let plugin_dir = icebow_home.join("plugins").join(name);
    let data_dir = icebow_home.join("plugins").join("data").join(name);
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    for (rel, content) in files {
        std::fs::write(plugin_dir.join(rel), content).unwrap();
    }
    let perms = PermissionsSpec {
        network: NetworkPermission::Unrestricted,
        filesystem: filesystem.into(),
        secrets: Vec::new(),
        auth: Vec::new(),
    };
    let paths =
        SandboxPaths { icebow_home: &icebow_home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let env = BTreeMap::new();
    let cfg = SpawnConfig {
        plugin_id: name,
        program,
        args: &[],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &[],
        permissions: &perms,
        paths: &paths,
    };
    let refused = match spawn_sandboxed(&cfg) {
        Ok(mut child) => {
            child.handle.kill_and_wait().await;
            None
        }
        Err(why) => Some(why.to_string()),
    };
    let _ = std::fs::remove_dir_all(&tmp);
    refused
}

#[tokio::test]
async fn batch_scripts_are_refused_unless_the_plugin_may_read_the_whole_host() {
    let files = [("tool.cmd", "@exit /b 0\r\n")];
    for filesystem in ["none", "worktree_read", "worktree_write"] {
        let why = refusal("batch-sim", "tool", filesystem, &files).await.expect("batch script must be refused");
        assert!(why.contains("batch script"), "{filesystem}: {why}");
    }
    assert_eq!(refusal("batch-host-sim", "tool", "host", &files).await, None);
}

#[tokio::test]
async fn node_brought_by_the_plugin_is_refused_without_being_run() {
    // Not a real program: running it to ask its version would fail with the "older" refusal instead.
    let why = refusal("own-node-sim", "node", "none", &[("node.exe", "not a program")]).await;
    let why = why.expect("the plugin's own node must be refused");
    assert!(why.contains("brings its own Node.js"), "{why}");
}

#[test]
fn node_that_cannot_limit_file_reads_is_refused_until_it_is_updated() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-old-node-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let plugin_dir = tmp.join("plugin");
    let data_dir = tmp.join("data");
    let bin = tmp.join("bin");
    for dir in [&plugin_dir, &data_dir, &bin] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // Stands in for a Node.js that reports no usable version.
    let node = bin.join("node.exe");
    std::fs::copy(r"C:\Windows\System32\where.exe", &node).unwrap();

    let perms = PermissionsSpec {
        network: NetworkPermission::Unrestricted,
        filesystem: "none".into(),
        secrets: Vec::new(),
        auth: Vec::new(),
    };
    let paths = SandboxPaths { icebow_home: &tmp, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let env = BTreeMap::new();
    let cfg = SpawnConfig {
        plugin_id: "old-node-sim",
        program: "node",
        args: &[],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &[],
        permissions: &perms,
        paths: &paths,
    };
    let why = required_node_permission_flag(&node, &cfg, FsMode::None).unwrap_err().to_string();
    assert!(why.contains("needs Node.js 20 or later"), "{why}");
    assert_eq!(required_node_permission_flag(&node, &cfg, FsMode::Host).unwrap(), None);

    let installed = resolve_program("node", &plugin_dir, &env).unwrap();
    std::fs::copy(&installed, &node).unwrap();
    let flag = required_node_permission_flag(&node, &cfg, FsMode::None).unwrap();
    assert!(flag.is_some(), "an updated Node.js must be accepted without restarting icebowd");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn a_bare_name_finds_the_file_windows_can_start() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-resolve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    for file in ["npx", "npx.cmd", "plain", "tool.exe"] {
        std::fs::write(tmp.join(file), "").unwrap();
    }
    let mut env = BTreeMap::new();
    env.insert("PATHEXT".to_owned(), ".EXE;.CMD".to_owned());
    let found = |name: &str| {
        let path = resolve_program(name, &tmp, &env).unwrap();
        path.file_name().unwrap().to_string_lossy().to_ascii_lowercase()
    };
    assert_eq!(found("npx"), "npx.cmd");
    assert_eq!(found("plain"), "plain");
    assert_eq!(found("tool.exe"), "tool.exe");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Runs `command` in `cmd.exe`, a native program, as a plugin with open network and returns what
/// it wrote. `%OUTSIDE%` is a file of the user's outside the plugin, `%OWN%` one of the plugin's.
async fn native_output(name: &str, filesystem: &str, command: &str) -> Result<String> {
    let tmp = std::env::temp_dir().join(format!("icebow-win-native-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let plugin_dir = icebow_home.join("plugins").join(name);
    let data_dir = icebow_home.join("plugins").join("data").join(name);
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    let outside = tmp.join("id_rsa");
    let own = plugin_dir.join("own.txt");
    std::fs::write(&outside, "PRIVATE_KEY").unwrap();
    std::fs::write(&own, "OWN_FILE").unwrap();
    let perms = PermissionsSpec {
        network: NetworkPermission::Unrestricted,
        filesystem: filesystem.into(),
        secrets: Vec::new(),
        auth: Vec::new(),
    };
    let paths =
        SandboxPaths { icebow_home: &icebow_home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let mut env = BTreeMap::new();
    env.insert("OUTSIDE".to_owned(), outside.to_string_lossy().into_owned());
    env.insert("OWN".to_owned(), own.to_string_lossy().into_owned());
    let cfg = SpawnConfig {
        plugin_id: name,
        program: "cmd.exe",
        args: &["/d".into(), "/c".into(), command.into()],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &[],
        permissions: &perms,
        paths: &paths,
    };
    let mut child = spawn_sandboxed(&cfg)?;
    let (mut out, mut err) = (String::new(), String::new());
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::try_join!(child.stdout.read_to_string(&mut out), child.stderr.read_to_string(&mut err))
    })
    .await
    .expect("the native plugin must finish promptly")?;
    child.handle.kill_and_wait().await;
    drop(child.tree);
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(format!("{out}{err}"))
}

#[tokio::test]
async fn native_program_with_network_reads_only_its_own_files() {
    let said = native_output("native-sim", "none", "type %OWN% & type %OUTSIDE%").await.unwrap();
    assert!(said.contains("OWN_FILE"), "its own files must stay readable: {said}");
    assert!(!said.contains("PRIVATE_KEY"), "the user's files must stay unreadable: {said}");
}

#[tokio::test]
#[ignore = "reaches the internet"]
async fn native_program_kept_from_files_still_reaches_the_internet() {
    let said = native_output("native-net-sim", "none", "curl.exe -sS -m 20 -o NUL -w %{http_code} https://example.com")
        .await
        .unwrap();
    assert!(said.contains("200"), "{said}");
}

#[tokio::test]
async fn native_program_windows_cannot_keep_from_files_is_refused() {
    // Outside Program Files, Windows and the plugin's folder, as a runtime installed for one user.
    let bin = std::env::temp_dir().join(format!("icebow-win-user-bin-{}", std::process::id()));
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join("python.exe");
    std::fs::copy(r"C:\Windows\System32\where.exe", &program).unwrap();
    let program = program.to_string_lossy();
    let why = refusal("user-bin-sim", &program, "none", &[]).await.expect("must be refused");
    assert!(why.contains("asks for no access to files"), "{why}");
    assert_eq!(refusal("user-bin-host-sim", &program, "host", &[]).await, None);
    let _ = std::fs::remove_dir_all(&bin);
}

#[tokio::test]
async fn node_runs_an_installed_npm_package_by_its_script() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-npm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let plugin_dir = icebow_home.join("plugins").join("npm-sim");
    let data_dir = icebow_home.join("plugins").join("data").join("npm-sim");
    let packages = tmp.join("mcp").join("node_modules");
    let dist = packages.join("@acme").join("server").join("dist");
    let dep = packages.join("dep");
    for dir in [&plugin_dir, &data_dir, &dist, &dep] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let private = tmp.join("mcp").join("private.txt");
    std::fs::write(&private, "PRIVATE_KEY").unwrap();
    std::fs::write(dist.join("..").join("package.json"), r#"{"name":"@acme/server","type":"module"}"#).unwrap();
    std::fs::write(dep.join("package.json"), r#"{"name":"dep","type":"module","exports":"./dep.js"}"#).unwrap();
    std::fs::write(dep.join("dep.js"), "export const dep = 'dep';\n").unwrap();
    std::fs::write(dist.join("lib.js"), "export const lib = 'lib';\n").unwrap();
    std::fs::write(
        dist.join("index.js"),
        r#"import fs from 'node:fs';
import { dep } from 'dep';
import { lib } from './lib.js';
let outside = 'blocked';
try { outside = fs.readFileSync(process.env.PRIVATE, 'utf8'); } catch {}
process.stdout.write(`${dep} ${lib} ${outside}`);
"#,
    )
    .unwrap();
    let perms = PermissionsSpec {
        network: NetworkPermission::Unrestricted,
        filesystem: "worktree_read".into(),
        secrets: Vec::new(),
        auth: Vec::new(),
    };
    let paths =
        SandboxPaths { icebow_home: &icebow_home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let mut env = BTreeMap::new();
    env.insert("PRIVATE".to_owned(), private.to_string_lossy().into_owned());
    let cfg = SpawnConfig {
        plugin_id: "npm-sim",
        program: "node",
        args: &[dist.join("index.js").to_string_lossy().into_owned()],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &[],
        permissions: &perms,
        paths: &paths,
    };
    let mut child = spawn_sandboxed(&cfg).unwrap();
    let (mut out, mut err) = (String::new(), String::new());
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::try_join!(child.stdout.read_to_string(&mut out), child.stderr.read_to_string(&mut err))
    })
    .await
    .expect("the package must finish promptly")
    .unwrap();
    child.handle.kill_and_wait().await;
    drop(child.tree);
    let _ = std::fs::remove_dir_all(&tmp);
    assert_eq!(out, "dep lib blocked", "{err}");
}

#[test]
fn only_a_limited_node_is_kept_from_the_microphone() {
    let dir = std::env::temp_dir().join(format!("icebow-win-records-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tool.cmd"), "").unwrap();
    let records = |program: &str, filesystem: &str, network: NetworkPermission| {
        let perms = PermissionsSpec { network, filesystem: filesystem.into(), secrets: Vec::new(), auth: Vec::new() };
        can_record(program, &perms, &dir)
    };
    let open = || NetworkPermission::Unrestricted;
    for filesystem in ["none", "worktree_read", "worktree_write", "host"] {
        assert!(records("cmd.exe", filesystem, open()), "{filesystem}");
        assert_eq!(records("node", filesystem, open()), filesystem == "host", "{filesystem}");
        assert_eq!(records("tool", filesystem, open()), filesystem == "host", "{filesystem}");
        assert!(!records("no-such-program", filesystem, open()), "{filesystem}");
    }
    // Without network, only an AppContainer starts another program than Node.js.
    for filesystem in ["none", "worktree_read", "worktree_write", "host"] {
        assert_eq!(records("cmd.exe", filesystem, NetworkPermission::Blocked), filesystem == "none", "{filesystem}");
        assert_eq!(records("node", filesystem, NetworkPermission::Blocked), filesystem == "host", "{filesystem}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_a_program_windows_starts_unlimited_reads_user_files() {
    let dir = std::env::temp_dir().join(format!("icebow-win-reads-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tool.cmd"), "").unwrap();
    let reads = |program: &str, filesystem: &str, network: NetworkPermission| {
        let perms = PermissionsSpec { network, filesystem: filesystem.into(), secrets: Vec::new(), auth: Vec::new() };
        reads_user_files(program, &perms, &dir)
    };
    let open = || NetworkPermission::Unrestricted;
    assert!(reads("cmd.exe", "worktree_read", open()));
    assert!(reads("cmd", "worktree_write", open()));
    // Kept from them, refused, or not found.
    assert!(!reads("node", "worktree_read", open()));
    assert!(!reads("cmd.exe", "none", open()));
    assert!(!reads("cmd.exe", "worktree_read", NetworkPermission::Blocked));
    assert!(!reads("tool", "worktree_read", open()));
    assert!(!reads("no-such-program", "worktree_read", open()));
    // It asked for every file.
    assert!(!reads("cmd.exe", "host", open()));
    let _ = std::fs::remove_dir_all(&dir);
}

const LEGACY_AC_SID: &str = "S-1-15-2-1732125029-1172485447-455639235-2602297491-614206955-1411567730-2610280474";

#[test]
fn strips_only_explicit_appcontainer_aces() {
    let sddl = format!(
        "D:PAI(A;OICI;FA;;;SY)(A;;0x100020;;;{LEGACY_AC_SID})(A;OICIID;FA;;;{LEGACY_AC_SID})(A;;0x100020;;;S-1-15-3-1024-1)(A;;0x100020;;;AC)"
    );
    let stripped = without_appcontainer_aces(&sddl).expect("explicit AppContainer ACE must be removed");
    assert_eq!(
        stripped,
        format!(
            "D:PAI(A;OICI;FA;;;SY)(A;OICIID;FA;;;{LEGACY_AC_SID})(A;;0x100020;;;S-1-15-3-1024-1)(A;;0x100020;;;AC)"
        )
    );
    assert!(dacl_is_protected(&stripped));
    assert!(!dacl_is_protected("D:AI(A;OICIID;FA;;;SY)"));
    assert_eq!(without_appcontainer_aces("D:AI(A;OICIID;FA;;;SY)"), None);
}

/// Earlier builds left `(A;;0x100020;;;<AppContainer SID>)` on `<ICEBOW_HOME>` and
/// `<ICEBOW_HOME>\plugins`, which made Node's startup `realpathSync` fail with `EPERM` under the
/// Restricted-SID token.
#[tokio::test]
async fn node_plugin_starts_when_home_has_legacy_appcontainer_ace() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-legacy-ac-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let plugin_dir = icebow_home.join("plugins").join("legacy-sim");
    let data_dir = icebow_home.join("plugins").join("data").join("legacy-sim");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::write(plugin_dir.join("server.mjs"), "process.stdout.write('ready\\n');\n").unwrap();

    let host_sids = inspect_current_process_sids().unwrap();
    let poisoned = format!(
        "D:P{}(A;OICI;FA;;;{})(A;;0x100020;;;{LEGACY_AC_SID})",
        build_host_full_access_aces(&host_sids),
        host_sids.user_sid
    );
    for dir in [&icebow_home, &icebow_home.join("plugins")] {
        set_protected_dacl_and_sacl_in_home(&icebow_home, dir, &poisoned).unwrap();
    }

    let perms = PermissionsSpec {
        network: NetworkPermission::Blocked,
        filesystem: "none".into(),
        secrets: Vec::new(),
        auth: Vec::new(),
    };
    let paths =
        SandboxPaths { icebow_home: &icebow_home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let env = BTreeMap::new();
    let cfg = SpawnConfig {
        plugin_id: "legacy-sim",
        program: "node",
        args: &["server.mjs".into()],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &[],
        permissions: &perms,
        paths: &paths,
    };
    let mut child = spawn_sandboxed(&cfg).expect("spawn node plugin");
    let mut stdout_text = String::new();
    let mut stderr_text = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        child.stdout.read_to_string(&mut stdout_text).await.unwrap();
        child.stderr.read_to_string(&mut stderr_text).await.unwrap();
    })
    .await
    .expect("node plugin must exit promptly");
    child.handle.kill_and_wait().await;
    drop(child.tree);
    let _ = std::fs::remove_dir_all(&tmp);

    assert_eq!(stdout_text.trim(), "ready", "node plugin failed to start (stderr: `{stderr_text}`)");
}
