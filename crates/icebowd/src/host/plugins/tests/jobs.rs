use std::collections::HashMap;

use icebow_proto::{JobId, JobState, JobStatus};

use super::*;

#[derive(Default)]
struct JobsBridge {
    inner: FakeBridge,
    roots: Mutex<Vec<PathBuf>>,
    started_jobs: Mutex<Vec<(String, String, PathBuf, u64)>>,
    job_statuses: Mutex<HashMap<String, JobStatus>>,
    stopped_jobs: Mutex<Vec<String>>,
}

impl HostBridge for JobsBridge {
    fn canvas_open(&self, req: CanvasUpsert<'_>) -> Result<Canvas> {
        self.inner.canvas_open(req)
    }

    fn canvas_update(&self, req: CanvasMutation<'_>) -> Result<Canvas> {
        self.inner.canvas_update(req)
    }

    fn canvas_read(&self, scope: &CanvasScope, producer: &str, id: &str, include_html: bool) -> Result<Value> {
        self.inner.canvas_read(scope, producer, id, include_html)
    }

    fn canvas_close(&self, scope: &CanvasScope, producer: &str, id: &str) -> Result<bool> {
        self.inner.canvas_close(scope, producer, id)
    }

    fn sessions_list(&self) -> Result<Vec<icebow_proto::SessionSummary>> {
        self.inner.sessions_list()
    }

    fn session_get(&self, session: &SessionId) -> Result<Option<icebow_proto::SessionSummary>> {
        self.inner.session_get(session)
    }

    fn workspace_roots(&self) -> Vec<PathBuf> {
        self.roots.lock().unwrap().clone()
    }

    fn job_start<'a>(
        &'a self,
        plugin: &'a str,
        command: &'a str,
        folder: &'a Path,
        timeout_secs: u64,
    ) -> BridgeFuture<'a, Result<JobId>> {
        let mut started = self.started_jobs.lock().unwrap();
        let id = JobId(format!("j{}-test", started.len() + 1));
        started.push((plugin.to_owned(), command.to_owned(), folder.to_path_buf(), timeout_secs));
        self.job_statuses.lock().unwrap().insert(
            id.0.clone(),
            JobStatus {
                id: id.clone(),
                state: JobState::Running,
                exit_code: None,
                tail: "building...".into(),
                cut: false,
                files: Vec::new(),
                error: None,
            },
        );
        Box::pin(async move { Ok(id) })
    }

    fn job_status<'a>(&'a self, job: &'a JobId, _wait_secs: u64) -> BridgeFuture<'a, Result<JobStatus>> {
        let res = self.job_statuses.lock().unwrap().get(&job.0).cloned().ok_or_else(|| anyhow!("missing job"));
        Box::pin(async move { res })
    }

    fn job_stop<'a>(&'a self, job: &'a JobId) -> BridgeFuture<'a, Result<JobStatus>> {
        self.stopped_jobs.lock().unwrap().push(job.0.clone());
        let mut map = self.job_statuses.lock().unwrap();
        let st = map
            .entry(job.0.clone())
            .and_modify(|s| s.state = JobState::Stopped)
            .or_insert_with(|| JobStatus {
                id: job.clone(),
                state: JobState::Stopped,
                exit_code: None,
                tail: String::new(),
                cut: false,
                files: Vec::new(),
                error: None,
            })
            .clone();
        Box::pin(async move { Ok(st) })
    }
}

#[tokio::test]
async fn plugin_jobs_capability_enforces_config_commands_workspace_bounds_and_ownership() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-jobs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let wt_root = home.join("worktrees");
    let proj_dir = tmp.join("my-ios-app");
    let outside_dir = tmp.join("outside");
    let src = tmp.join("src");
    std::fs::create_dir_all(&wt_root).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();
    std::fs::create_dir_all(&src).unwrap();

    std::fs::write(
        src.join(MANIFEST_FILE),
        r#"{
  "id": "builder-demo",
  "name": "Builder Demo",
  "version": "0.1.0",
  "tier": "declarative",
  "inject": ["jobs"],
  "config": [
    { "key": "build_cmd", "label": "Build Command", "kind": "string", "default_value": "scripts/run-ios.sh --ipa" },
    { "key": "dry_run", "label": "Dry Run", "kind": "boolean", "default_value": false }
  ]
}"#,
    )
    .unwrap();

    let shared = Shared::open(&home).unwrap();
    let bridge = Arc::new(JobsBridge::default());
    *bridge.roots.lock().unwrap() = vec![wt_root.clone(), proj_dir.clone()];
    let mgr = PluginManager::open(&home, bridge.clone(), shared, HostConnectors::open(&home).unwrap()).unwrap();
    mgr.add_from_dir(&src).await.unwrap();

    let slot = mgr.slots.read().unwrap().get("builder-demo").unwrap().clone();
    let ctx = slot.build_host_context(&mgr.bridge, &mgr.triggers);

    // 1. Reject undeclared config key (cannot pass arbitrary shell commands).
    let bad_key = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "jobs.start",
            "params": { "command_key": "rm -rf /", "folder": proj_dir.to_string_lossy() }
        }),
    )
    .await
    .unwrap();
    assert!(bad_key.get("error").is_some(), "undeclared command_key must fail");

    // 2. Reject non-string config key.
    let bad_kind = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "jobs.start",
            "params": { "command_key": "dry_run", "folder": proj_dir.to_string_lossy() }
        }),
    )
    .await
    .unwrap();
    assert!(bad_kind.get("error").is_some(), "boolean config key must fail");

    // 3. Reject folder outside workspace roots AND bare worktrees container root.
    for bad_folder in [&outside_dir, &wt_root] {
        let out = super::subprocess::handle_host_request_async(
            &ctx,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "jobs.start",
                "params": { "command_key": "build_cmd", "folder": bad_folder.to_string_lossy() }
            }),
        )
        .await
        .unwrap();
        assert!(out.get("error").is_some(), "folder {} must be rejected", bad_folder.display());
    }

    // 4. Reject inspecting or stopping an unowned job id.
    let unowned = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "jobs.status", "params": { "job_id": "j999-foreign" } }),
    )
    .await
    .unwrap();
    assert!(unowned.get("error").is_some(), "unowned job_id must be rejected");

    // 5. Valid start runs the exact resolved config command inside the permitted project folder.
    let started = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "jobs.start",
            "params": { "command_key": "build_cmd", "folder": proj_dir.to_string_lossy() }
        }),
    )
    .await
    .unwrap();
    let job_id = started["result"]["job_id"].as_str().expect("job_id").to_owned();
    assert_eq!(started["result"]["command"], "scripts/run-ios.sh --ipa");
    assert_eq!(bridge.started_jobs.lock().unwrap().len(), 1);
    assert_eq!(bridge.started_jobs.lock().unwrap()[0].1, "scripts/run-ios.sh --ipa");

    // 6. Status and stop work on owned jobs.
    let st = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 6, "method": "jobs.status", "params": { "job_id": &job_id } }),
    )
    .await
    .unwrap();
    assert_eq!(st["result"]["state"], "running");
    assert_eq!(st["result"]["tail"], "building...");

    let stopped = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 7, "method": "jobs.stop", "params": { "job_id": &job_id } }),
    )
    .await
    .unwrap();
    assert_eq!(stopped["result"]["state"], "stopped");
    assert_eq!(bridge.stopped_jobs.lock().unwrap().as_slice(), &[job_id]);

    // 7. Verify permission summary explicitly warns about `jobs`.
    let staged = mgr
        .stage_proposal(
            &PluginProposal {
                action: PluginProposalAction::Save,
                id: "builder-demo".into(),
                source_dir: Some(src.to_string_lossy().into_owned()),
                files: BTreeMap::new(),
                summary: "Test builder".into(),
            },
            std::slice::from_ref(&tmp),
        )
        .unwrap();
    let req = super::extensions::build_plugin_save_request(&staged, None, "Test builder");
    let combined = format!(
        "{}\n{}\n{}",
        req.title,
        req.what.as_deref().unwrap_or_default(),
        req.details.iter().map(|d| d.text.as_str()).collect::<Vec<_>>().join("\n")
    );
    assert!(combined.contains("jobs"), "permission review must warn about jobs capability: {combined}");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn plugin_jobs_supports_per_project_config_without_defaults_and_worktree_inheritance() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-proj-jobs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let wt_root = home.join("worktrees");
    let proj_a = tmp.join("alpha-app");
    let proj_b = tmp.join("beta-app");
    let proj_c = tmp.join("unconfigured-app");
    let outside = tmp.join("outside");
    let wt_alpha = wt_root.join("w1").join("alpha-app");
    let src = tmp.join("src");
    std::fs::create_dir_all(proj_a.join(".git").join("worktrees").join("w1")).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    std::fs::create_dir_all(&proj_c).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&wt_alpha).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    let gitdir_target = std::fs::canonicalize(proj_a.join(".git").join("worktrees").join("w1")).unwrap();
    std::fs::write(wt_alpha.join(".git"), format!("gitdir: {}\n", gitdir_target.display())).unwrap();

    std::fs::write(
        src.join(MANIFEST_FILE),
        r#"{
  "id": "multi-builder",
  "name": "Multi Builder",
  "version": "0.1.0",
  "tier": "declarative",
  "inject": ["jobs"],
  "config": [
    { "key": "build_command", "label": "Debug Build", "kind": "string", "default_value": "" },
    { "key": "release_build_command", "label": "Release Build", "kind": "string", "default_value": "" },
    { "key": "ipa_rel_path", "label": "IPA Path", "kind": "string", "default_value": "" }
  ]
}"#,
    )
    .unwrap();

    let shared = Shared::open(&home).unwrap();
    let bridge = Arc::new(JobsBridge::default());
    *bridge.roots.lock().unwrap() = vec![wt_root.clone(), proj_a.clone(), proj_b.clone(), proj_c.clone()];
    let mgr = PluginManager::open(&home, bridge.clone(), shared, HostConnectors::open(&home).unwrap()).unwrap();
    mgr.add_from_dir(&src).await.unwrap();

    let slot = mgr.slots.read().unwrap().get("multi-builder").unwrap().clone();
    let ctx = slot.build_host_context(&mgr.bridge, &mgr.triggers);

    // 1. With no defaults and no project config, jobs.start fails cleanly.
    let unconfigured = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "jobs.start",
            "params": { "command_key": "build_command", "folder": proj_c.to_string_lossy() }
        }),
    )
    .await
    .unwrap();
    assert!(unconfigured.get("error").is_some(), "unconfigured project must fail when no default is set");

    // 2. Reject setting project config outside workspace roots or for unknown keys.
    assert!(
        mgr.set_project_config(
            "multi-builder",
            &outside.to_string_lossy(),
            BTreeMap::from([("build_command".into(), json!("echo hi"))]),
        )
        .await
        .is_err()
    );
    assert!(
        mgr.set_project_config(
            "multi-builder",
            &proj_a.to_string_lossy(),
            BTreeMap::from([("not_a_key".into(), json!("echo hi"))]),
        )
        .await
        .is_err()
    );

    // 3. Configure different custom build commands for Project A and Project B.
    mgr.set_project_config(
        "multi-builder",
        &proj_a.to_string_lossy(),
        BTreeMap::from([
            ("build_command".into(), json!("fastlane ios dev")),
            ("release_build_command".into(), json!("fastlane ios adhoc")),
        ]),
    )
    .await
    .unwrap();
    mgr.set_project_config(
        "multi-builder",
        &proj_b.to_string_lossy(),
        BTreeMap::from([("build_command".into(), json!("flutter build ipa --debug"))]),
    )
    .await
    .unwrap();

    // 4. Project A runs its command; Project B runs its distinct command.
    let start_a = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "jobs.start",
            "params": { "command_key": "build_command", "folder": proj_a.to_string_lossy() }
        }),
    )
    .await
    .unwrap();
    assert_eq!(start_a["result"]["command"], "fastlane ios dev");
    let job_a = start_a["result"]["job_id"].as_str().unwrap().to_owned();

    let start_b = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "jobs.start",
            "params": { "command_key": "build_command", "folder": proj_b.to_string_lossy() }
        }),
    )
    .await
    .unwrap();
    assert_eq!(start_b["result"]["command"], "flutter build ipa --debug");
    let job_b = start_b["result"]["job_id"].as_str().unwrap().to_owned();

    // Stop running jobs before launching worktree job (max 2 concurrent).
    for (idx, jid) in [job_a, job_b].into_iter().enumerate() {
        let _ = super::subprocess::handle_host_request_async(
            &ctx,
            &json!({ "jsonrpc": "2.0", "id": 10 + idx, "method": "jobs.stop", "params": { "job_id": jid } }),
        )
        .await
        .unwrap();
    }

    // 5. Git worktree of Project A inherits Project A's custom release command.
    let start_wt = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "jobs.start",
            "params": { "command_key": "release_build_command", "folder": wt_alpha.to_string_lossy() }
        }),
    )
    .await
    .unwrap();
    assert_eq!(start_wt["result"]["command"], "fastlane ios adhoc");

    // 6. Clearing Project B's config removes its override so jobs.start fails again.
    mgr.set_project_config(
        "multi-builder",
        &proj_b.to_string_lossy(),
        BTreeMap::from([("build_command".into(), Value::Null)]),
    )
    .await
    .unwrap();
    let after_clear = super::subprocess::handle_host_request_async(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "jobs.start",
            "params": { "command_key": "build_command", "folder": proj_b.to_string_lossy() }
        }),
    )
    .await
    .unwrap();
    assert!(after_clear.get("error").is_some(), "cleared project config must fail");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn a_reloaded_plugin_still_sees_the_jobs_it_runs() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-jobs-reload-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (home, src) = (tmp.join("home"), tmp.join("src"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    let manifest = json!({
        "id": "builder", "name": "Builder", "tier": "declarative", "inject": ["jobs"],
        "config": [{ "key": "cmd", "label": "Command", "kind": "string", "default_value": "make" }],
    });
    std::fs::write(src.join(MANIFEST_FILE), manifest.to_string()).unwrap();
    let bridge = Arc::new(JobsBridge::default());
    *bridge.roots.lock().unwrap() = vec![home.join("worktrees"), src.clone()];
    let shared = Shared::open(&home).unwrap();
    let mgr = PluginManager::open(&home, bridge.clone(), shared, HostConnectors::open(&home).unwrap()).unwrap();
    mgr.add_from_dir(&src).await.unwrap();
    let ask = async |method: &str, params: Value| {
        let ctx = mgr.get_slot("builder").unwrap().build_host_context(&mgr.bridge, &mgr.triggers);
        let frame = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        super::subprocess::handle_host_request_async(&ctx, &frame).await.unwrap()
    };
    let started = ask("jobs.start", json!({ "command_key": "cmd", "folder": src.to_string_lossy() })).await;
    let job = started["result"]["job_id"].as_str().unwrap_or_else(|| panic!("{started}")).to_owned();

    mgr.reload("builder").await.unwrap();
    let seen = ask("jobs.status", json!({ "job_id": job })).await;
    assert_eq!(seen["result"]["state"], "running", "{seen}");
    mgr.set_enabled("builder", false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*bridge.stopped_jobs.lock().unwrap(), [job], "one it started before is stopped with it");
    let _ = std::fs::remove_dir_all(&tmp);
}
