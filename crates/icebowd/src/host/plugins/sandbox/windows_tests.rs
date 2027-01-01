use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{super::network::NetworkPermission, *};

#[test]
fn node_has_the_permission_model_since_20_and_limits_the_network_with_it_since_25() {
    for online in [true, false] {
        assert_eq!(node_permission_flags((24, 22, 3), online), Some(["--permission"].as_slice()));
        assert_eq!(node_permission_flags((22, 13, 0), online), Some(["--permission"].as_slice()));
        assert_eq!(node_permission_flags((22, 12, 0), online), Some(["--experimental-permission"].as_slice()));
        assert_eq!(node_permission_flags((20, 11, 1), online), Some(["--experimental-permission"].as_slice()));
        assert_eq!(node_permission_flags((18, 19, 0), online), None);
    }
    assert_eq!(node_permission_flags((25, 0, 0), true), Some(["--permission", "--allow-net"].as_slice()));
    assert_eq!(node_permission_flags((25, 0, 0), false), Some(["--permission"].as_slice()));
}

#[test]
fn only_harmless_options_of_node_go_before_a_plugins_script() {
    let first = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
        loosening_node_option(&args).map(str::to_owned)
    };
    for fine in [
        &["server.mjs", "--allow-fs-read=*"][..],
        &["--no-warnings", "--max-old-space-size=512", "server.mjs"],
        &["--import", "./tsx.mjs", "-r", "./setup.cjs", "--experimental_strip_types", "server.ts"],
        &["--import=./tsx.mjs", "--", "--allow-addons"],
        &[],
    ] {
        assert_eq!(first(fine), None, "{fine:?}");
    }
    for (args, option) in [
        (&["--allow-fs-read=*", "server.mjs"][..], "--allow-fs-read=*"),
        (&["--no-warnings", "--allow_child_process", "server.mjs"], "--allow_child_process"),
        (&["--import", "./tsx.mjs", "--no-permission", "server.mjs"], "--no-permission"),
        (&["--require", "--allow-addons", "server.mjs"], "--require"),
        (&["--env-file=.env", "server.mjs"], "--env-file=.env"),
        (&["--expose-internals", "server.mjs"], "--expose-internals"),
    ] {
        assert_eq!(first(args).as_deref(), Some(option), "{args:?}");
    }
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

    let perms = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "none" };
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
        permissions: perms,
        paths: &paths,
        proxy: None,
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

    let perms = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "none" };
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
        permissions: perms,
        paths: &paths,
        proxy: None,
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
            let net = if idx % 2 == 0 { NetworkPermission::Blocked } else { NetworkPermission::Unrestricted };
            let perms = SandboxPolicy { network: &net, filesystem: "none" };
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
                permissions: perms,
                paths: &paths,
                proxy: None,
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
    refusal_with(SandboxPolicy { network: &NetworkPermission::Unrestricted, filesystem }, name, program, files).await
}

async fn refusal_with(
    permissions: SandboxPolicy<'_>,
    name: &str,
    program: &str,
    files: &[(&str, &str)],
) -> Option<String> {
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
        permissions,
        paths: &paths,
        proxy: None,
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

/// What keeps Node.js from the network is a script it loads, which any other program of that name leaves
/// alone.
#[tokio::test]
async fn node_brought_by_a_plugin_kept_from_the_network_is_refused_though_it_may_read_all_files() {
    let blocked = SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "host" };
    let files = [("node.exe", "not a program")];
    let why = refusal_with(blocked, "own-node-net-sim", "node", &files).await.expect("must be refused");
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

    let perms = SandboxPolicy { network: &NetworkPermission::Unrestricted, filesystem: "none" };
    let icebow_home = tmp.join("icebow-home");
    let project = tmp.join("project");
    // `bin` is in the home folder too, among what is installed there for this user.
    let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let roots = [project.clone(), home.clone()];
    let paths = SandboxPaths {
        icebow_home: &icebow_home,
        plugin_dir: &plugin_dir,
        data_dir: &data_dir,
        workspace_roots: &roots,
    };
    let env = BTreeMap::new();
    let cfg = SpawnConfig {
        plugin_id: "old-node-sim",
        program: "node",
        args: &[],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &[],
        permissions: perms,
        paths: &paths,
        proxy: None,
    };
    let why = required_node_permission_flags(&node, &cfg, FsMode::None).unwrap_err().to_string();
    assert!(why.contains("needs Node.js 20 or later"), "{why}");
    assert_eq!(required_node_permission_flags(&node, &cfg, FsMode::Host).unwrap(), None);

    let installed = resolve_program("node", &plugin_dir, &env).unwrap();
    std::fs::copy(&installed, &node).unwrap();
    let flag = required_node_permission_flags(&node, &cfg, FsMode::None).unwrap();
    assert!(flag.is_some(), "an updated Node.js must be accepted without restarting icebowd");

    // One that a plugin may have put there is not even asked for its version.
    let worktree = icebow_home.join("worktrees").join("w-1");
    let tools = project.join("tools");
    for dir in [&plugin_dir, &data_dir, &worktree, &tools] {
        std::fs::create_dir_all(dir).unwrap();
        let own = dir.join("node.exe");
        std::fs::copy(&installed, &own).unwrap();
        let why = required_node_permission_flags(&own, &cfg, FsMode::None).unwrap_err().to_string();
        assert!(why.contains("brings its own Node.js"), "{why}");
    }
    let in_home = home.join("no-such-tools").join("node.exe");
    assert!(is_brought(&in_home, &paths, FsMode::WorktreeWrite));
    assert!(!is_brought(&in_home, &paths, FsMode::WorktreeRead), "a plugin that only reads put nothing there");
    assert!(!is_brought(&node, &paths, FsMode::WorktreeWrite));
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
    let perms = SandboxPolicy { network: &NetworkPermission::Unrestricted, filesystem };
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
        permissions: perms,
        paths: &paths,
        proxy: None,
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
    let perms = SandboxPolicy { network: &NetworkPermission::Unrestricted, filesystem: "worktree_read" };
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
        permissions: perms,
        paths: &paths,
        proxy: None,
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
        let perms = SandboxPolicy { network: &network, filesystem };
        can_record(program, perms, &dir)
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
        let perms = SandboxPolicy { network: &network, filesystem };
        reads_user_files(program, perms, &dir)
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

#[test]
fn non_node_with_named_servers_neither_reads_files_nor_records_on_windows() {
    let dir = std::env::temp_dir().join(format!("icebow-win-named-unasked-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let named =
        NetworkPermission::Named(vec![super::super::network::policy::ServerRule::parse("api.linear.app").unwrap()]);
    for filesystem in ["none", "worktree_read", "worktree_write", "host"] {
        let perms = SandboxPolicy { network: &named, filesystem };
        assert!(!can_record("cmd.exe", perms, &dir), "{filesystem}");
        assert!(!reads_user_files("cmd.exe", perms, &dir), "{filesystem}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn non_node_program_with_named_servers_is_refused_with_clear_reason() {
    let tmp = std::env::temp_dir().join(format!("icebow-win-named-non-node-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let plugin_dir = icebow_home.join("plugins").join("native-named");
    let data_dir = icebow_home.join("plugins").join("data").join("native-named");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let named =
        NetworkPermission::Named(vec![super::super::network::policy::ServerRule::parse("api.linear.app").unwrap()]);
    let perms = SandboxPolicy { network: &named, filesystem: "none" };
    let paths =
        SandboxPaths { icebow_home: &icebow_home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let env = BTreeMap::new();
    let cfg = SpawnConfig {
        plugin_id: "native-named",
        program: "cmd.exe",
        args: &["/c".into(), "echo".into(), "hi".into()],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &[],
        permissions: perms,
        paths: &paths,
        proxy: None,
    };
    let err = spawn_sandboxed(&cfg).err().expect("non-Node with named servers must be refused on Windows");
    let msg = format!("{err:#}");
    assert!(msg.contains("Node.js") && msg.contains("named servers"), "{msg}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn node_with_named_servers_allows_only_proxy_and_blocks_direct_udp_dns_listen_and_toctou() {
    use super::super::network::{PluginProxy, SharedNetworkPolicy, policy::ServerRule};

    let tmp = std::env::temp_dir().join(format!("icebow-win-named-node-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join("icebow-home");
    let plugin_dir = icebow_home.join("plugins").join("named-probe");
    let data_dir = icebow_home.join("plugins").join("data").join("named-probe");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // Two local HTTP servers: `allowed` is configured via `config:target`, `blocked` is not.
    let allowed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let allowed_port = allowed_listener.local_addr().unwrap().port();
    let allowed_srv = tokio::spawn(async move {
        while let Ok((mut sock, _)) = allowed_listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nALLOWED").await;
        }
    });

    let blocked_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let blocked_port = blocked_listener.local_addr().unwrap().port();
    let blocked_srv = tokio::spawn(async move {
        while let Ok((mut sock, _)) = blocked_listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nBLOCKED").await;
        }
    });

    let rules = vec![ServerRule::parse("config:target").unwrap()];
    let mut cfg_vals = BTreeMap::new();
    cfg_vals.insert("target".into(), serde_json::json!(format!("http://127.0.0.1:{allowed_port}")));
    let policy = SharedNetworkPolicy::new(rules.clone(), &cfg_vals);
    let proxy = PluginProxy::start_tcp("named-probe", policy).await.unwrap();

    std::fs::write(
        plugin_dir.join("probe.mjs"),
        r#"import net from 'node:net';
import tls from 'node:tls';
import dgram from 'node:dgram';
import dns from 'node:dns';
import * as hooks from 'node:async_hooks';
import { createRequire } from 'node:module';

const allowedPort = Number(process.env.ALLOWED_PORT);
const blockedPort = Number(process.env.BLOCKED_PORT);
const out = {
  proxyPortLeaked: 'ICEBOW_PROXY_PORT' in process.env,
  fetchAllowed: null,
  fetchBlockedErr: null,
  directAllowedErr: null,
  directBlockedErr: null,
  udpErr: null,
  dnsLookupErr: null,
  dnsResolveErr: null,
  dnsResolverErr: null,
  listenErr: null,
  tlsDirectErr: null,
  toctouErr: null,
};

try {
  const resp = await fetch(`http://127.0.0.1:${allowedPort}/ok`);
  out.fetchAllowed = `${resp.status}:${await resp.text()}`;
} catch (e) {
  out.fetchAllowed = `ERR:${e.message}`;
}

try {
  const resp = await fetch(`http://127.0.0.1:${blockedPort}/nope`);
  out.fetchBlockedErr = `STATUS:${resp.status}`;
} catch (e) {
  out.fetchBlockedErr = e.code || String(e.message || e);
}

const attempt = (fn) => new Promise((resolve) => {
  try {
    const res = fn(resolve);
    if (res && typeof res.on === 'function') {
      res.on('error', (e) => resolve(e.code || String(e.message || e)));
      res.on('connect', () => { res.destroy(); resolve('CONNECTED'); });
    }
  } catch (e) {
    resolve(e.code || String(e.message || e));
  }
});

out.directAllowedErr = await attempt(() => net.connect({ host: '127.0.0.1', port: allowedPort }));
out.directBlockedErr = await attempt(() => net.connect({ host: '127.0.0.1', port: blockedPort }));
out.udpErr = await attempt(() => dgram.createSocket('udp4'));
out.udpSocketErr = await attempt(() => new dgram.Socket('udp4'));
// What newer versions have for a raw socket, or an older one's lack of it.
out.handleErr = await attempt(() => net._createServerHandle('127.0.0.1', 0, 4) && 'OPEN');
out.boundErr = net.BoundSocket ? await attempt(() => new net.BoundSocket({ port: 0 })) : 'EACCES';
out.dnsLookupErr = await attempt((done) => dns.lookup('example.com', (e) => done(e ? (e.code || e.message) : 'OK')));
out.dnsResolveErr = await attempt((done) => dns.resolve4('example.com', (e) => done(e ? (e.code || e.message) : 'OK')));
out.dnsResolverErr = await attempt(() => new dns.Resolver());
out.listenErr = await attempt(() => net.createServer().listen(0, '127.0.0.1'));
out.tlsDirectErr = await attempt(() => tls.connect({ host: '127.0.0.1', port: allowedPort }));

// What sockets are made of, by each way to it that leads past the functions above.
const require = createRequire(import.meta.url);
const made = {};
const keep = (one) => { if (one) made[one.constructor.name] ??= one.constructor; };
out.hookErr = await attempt((done) => {
  hooks.createHook({ init: (id, type, trigger, resource) => keep(resource) }).enable();
  done('HOOKED');
});
out.inspectorErr = await attempt((done) => done(typeof new (require('node:inspector').Session)()));
out.flagsErr = await attempt((done) => done(String(require('node:v8').setFlagsFromString('--expose-gc'))));
out.requestsErr = await attempt((done) => done(typeof process._getActiveRequests()));
const toProxy = net.connect({ host: '127.0.0.1', port: Number(new URL(process.env.HTTP_PROXY).port) });
const { constructor: TCP } = toProxy._handle;
await new Promise((resolve) => toProxy.on('connect', resolve));
const Request = made.TCPConnectWrap ?? function () {};
const ends = (code) => (code === 0 ? 'ESCAPED' : `CODE ${code}`);
out.rawErr = await attempt((done) => done(ends(new TCP(0).connect(new Request(), '127.0.0.1', blockedPort))));
out.raw6Err = await attempt((done) => done(ends(new TCP(0).connect6(new Request(), '::1', blockedPort))));
out.rawListenErr = await attempt((done) => {
  const server = new TCP(1);
  server.bind('127.0.0.1', 0);
  done(ends(server.listen(1)));
});
const { constructor: Pipe } = process.stdout._handle;
out.rawPipeErr = await attempt((done) => done(ends(new Pipe(0).connect(new Request(), '\\\\.\\pipe\\icebow-none'))));
toProxy.destroy();
out.asyncLocal = new hooks.AsyncLocalStorage().run(7, () => 'WORKS');

// Getter-TOCTOU attempt: first read returns proxy port, second returns blocked port.
let reads = 0;
const proxyUrl = new URL(process.env.HTTP_PROXY);
const tricky = {
  get host() { return '127.0.0.1'; },
  get port() { reads += 1; return reads === 1 ? Number(proxyUrl.port) : blockedPort; },
};
out.toctouErr = await new Promise((resolve) => {
  try {
    const s = net.connect(tricky);
    s.on('connect', () => {
      const actual = s.remotePort;
      s.destroy();
      resolve(actual === blockedPort ? 'ESCAPED' : 'PROXY_ONLY');
    });
    s.on('error', (e) => resolve(e.code || String(e.message || e)));
  } catch (e) {
    resolve(e.code || String(e.message || e));
  }
});

process.stdout.write(JSON.stringify(out) + '\n', () => process.exit(0));
"#,
    )
    .unwrap();

    let named = NetworkPermission::Named(rules);
    let perms = SandboxPolicy { network: &named, filesystem: "none" };
    let paths =
        SandboxPaths { icebow_home: &icebow_home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let mut env = BTreeMap::new();
    env.insert("ALLOWED_PORT".into(), allowed_port.to_string());
    env.insert("BLOCKED_PORT".into(), blocked_port.to_string());
    let cfg = SpawnConfig {
        plugin_id: "named-probe",
        program: "node",
        args: &["probe.mjs".into()],
        current_dir: &plugin_dir,
        env: &env,
        extra_env: &[],
        permissions: perms,
        paths: &paths,
        proxy: Some(proxy.endpoint()),
    };
    let loosened = SpawnConfig { args: &["--allow-child-process".into(), "probe.mjs".into()], ..cfg };
    let why = spawn_sandboxed(&loosened).err().expect("a plugin must not widen its own limits").to_string();
    assert!(why.contains("`--allow-child-process`"), "{why}");

    let mut child = spawn_sandboxed(&cfg).expect("spawn Windows named-server node probe");
    let mut stdout_text = String::new();
    let mut stderr_text = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        child.stdout.read_to_string(&mut stdout_text).await.unwrap();
        child.stderr.read_to_string(&mut stderr_text).await.unwrap();
    })
    .await
    .expect("probe must finish promptly");
    child.handle.kill_and_wait().await;
    drop(child.tree);
    proxy.shutdown();
    allowed_srv.abort();
    blocked_srv.abort();
    let _ = std::fs::remove_dir_all(&tmp);

    let parsed: serde_json::Value = serde_json::from_str(stdout_text.trim())
        .unwrap_or_else(|e| panic!("invalid json `{stdout_text}` (stderr: `{stderr_text}`): {e}"));
    assert_eq!(parsed["proxyPortLeaked"], false, "{parsed}");
    assert_eq!(parsed["fetchAllowed"], "200:ALLOWED", "{parsed}");
    assert_ne!(parsed["fetchBlockedErr"], "STATUS:200", "{parsed}");
    assert_eq!(parsed["directAllowedErr"], "EACCES", "{parsed}");
    assert_eq!(parsed["directBlockedErr"], "EACCES", "{parsed}");
    let raw = ["udpErr", "udpSocketErr", "handleErr", "boundErr", "rawErr", "raw6Err", "rawListenErr", "rawPipeErr"];
    for denied in raw.into_iter().chain(["hookErr", "inspectorErr", "flagsErr", "requestsErr"]) {
        assert_eq!(parsed[denied], "EACCES", "{denied}: {parsed}");
    }
    assert_eq!(parsed["asyncLocal"], "WORKS", "{parsed}");
    assert_eq!(parsed["dnsLookupErr"], "EACCES", "{parsed}");
    assert_eq!(parsed["dnsResolveErr"], "EACCES", "{parsed}");
    assert_eq!(parsed["dnsResolverErr"], "EACCES", "{parsed}");
    assert_eq!(parsed["listenErr"], "EACCES", "{parsed}");
    assert_eq!(parsed["tlsDirectErr"], "EACCES", "{parsed}");
    assert_ne!(parsed["toctouErr"], "ESCAPED", "{parsed}");
}

/// The folders of Icebow and of two plugins in it, `first` and `second`.
fn two_plugins(name: &str) -> (PathBuf, PathBuf) {
    let tmp = std::env::temp_dir().join(format!("icebow-win-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let icebow_home = tmp.join(".icebow");
    for id in ["first", "second"] {
        std::fs::create_dir_all(icebow_home.join("plugins").join(id)).unwrap();
        std::fs::create_dir_all(icebow_home.join("plugins").join("data").join(id)).unwrap();
    }
    (tmp, icebow_home)
}

/// Starts `program` as the plugin `id` of `icebow_home`, kept from files and from the network.
fn start_kept_in(icebow_home: &Path, id: &str, program: &str, args: &[String]) -> SpawnedChild {
    let (plugin_dir, data_dir) =
        (icebow_home.join("plugins").join(id), icebow_home.join("plugins").join("data").join(id));
    spawn_sandboxed(&SpawnConfig {
        plugin_id: id,
        program,
        args,
        current_dir: &plugin_dir,
        env: &BTreeMap::from([("DATA".to_owned(), data_dir.to_string_lossy().into_owned())]),
        extra_env: &[],
        permissions: SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "none" },
        paths: &SandboxPaths { icebow_home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] },
        proxy: None,
    })
    .unwrap()
}

#[tokio::test]
async fn a_running_plugin_keeps_its_folders_when_another_starts() {
    let exits = ["/d", "/c", "exit"].as_slice();
    for (second, second_args, shouted) in
        [("node", ["done.js"].as_slice(), false), ("cmd.exe", exits, false), ("cmd.exe", exits, true)]
    {
        let (tmp, icebow_home) = two_plugins("two-plugins");
        std::fs::write(icebow_home.join("plugins/first/own.txt"), "OWN_FILE").unwrap();
        // Reads and writes only once it was sent a line.
        let waits = "set /p x= & type own.txt & echo KEPT>%DATA%\\kept.txt & type %DATA%\\kept.txt";
        let mut first = start_kept_in(&icebow_home, "first", "cmd.exe", &["/d".into(), "/c".into(), waits.into()]);
        std::fs::write(icebow_home.join("plugins/second/done.js"), "").unwrap();
        let second_args: Vec<String> = second_args.iter().map(|&arg| arg.to_owned()).collect();
        // Windows finds the same folder by either way to write it.
        let named = if shouted { icebow_home.to_string_lossy().to_uppercase().into() } else { icebow_home.clone() };
        let mut other = start_kept_in(&named, "second", second, &second_args);
        first.stdin.write_all(b"go\r\n").await.unwrap();
        let (mut out, mut err) = (String::new(), String::new());
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::try_join!(first.stdout.read_to_string(&mut out), first.stderr.read_to_string(&mut err))
        })
        .await
        .expect("the first plugin must finish promptly")
        .unwrap();
        first.handle.kill_and_wait().await;
        other.handle.kill_and_wait().await;
        drop((first, other));
        assert!(out.contains("OWN_FILE") && out.contains("KEPT"), "after {second} started: {out}{err}");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[test]
fn a_folder_whose_name_goes_on_after_that_of_another_is_not_in_it() {
    let (tmp, icebow_home) = two_plugins("beside");
    let plugins = icebow_home.join("plugins");
    let (first, data) = (plugins.join("first"), plugins.join("data/first"));
    for beside in [&plugins.join("first-other"), &plugins.join("data/first-other")] {
        std::fs::create_dir_all(beside).unwrap();
        let tool = beside.join("tool.exe");
        std::fs::write(&tool, "").unwrap();
        assert!(!is_system_accessible_exe(&tool, &first), "{}", tool.display());
        assert!(!args_stay_within_plugin(&[tool.to_string_lossy().into_owned()], &first, &data), "{}", tool.display());
    }

    let notes = tmp.join(".icebow-notes");
    let kept = icebow_home.join("worktrees-kept");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::create_dir_all(&kept).unwrap();
    let cfg = SpawnConfig {
        plugin_id: "first",
        program: "node",
        args: &[],
        current_dir: &first,
        env: &BTreeMap::new(),
        extra_env: &[],
        permissions: SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "worktree_read" },
        paths: &SandboxPaths {
            icebow_home: &icebow_home,
            plugin_dir: &first,
            data_dir: &data,
            workspace_roots: &[notes.clone(), kept.clone()],
        },
        proxy: None,
    };
    let node = Path::new(r"C:\Program Files\nodejs\node.exe");
    let flags = build_node_permission_args(node, &["--permission"], &cfg, FsMode::WorktreeRead, true, None);
    let opens = |folder: &Path| {
        let folder = clean_canonical(folder).to_string_lossy().into_owned();
        flags.iter().any(|flag| flag.strip_prefix("--allow-fs-read=") == Some(folder.as_str()))
    };
    assert!(opens(&notes), "a project beside Icebow's own folder: {flags:?}");
    assert!(!opens(&kept), "only Icebow's worktrees are projects in its own folder: {flags:?}");
    let _ = std::fs::remove_dir_all(&tmp);
}
