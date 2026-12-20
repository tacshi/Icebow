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
