use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

use icebow_proto::{PluginNoticeCommand, SessionId, notice::Notice};
use serde_json::json;

use super::*;
use crate::host::{
    plugins::{
        connectors::HostConnectors,
        runtime::{
            audio::{PluginSounds, Sounds},
            dictations::{Dictations, PluginSpeech},
            schedules::KeptSchedules,
            steps::{PluginSteps, Steps},
            subprocess::{CanvasMutation, CanvasUpsert, HostBridge, HostContext, PgidRegistry, handle_host_request},
        },
        scope::{EffectScope, PluginStorage},
        triggers::Schedules,
    },
    shared::{Change, Shared, schedule_book::ScheduleBook},
};
use crate::machine::vault::SecretVault;

type PushedNotice = (String, String, Notice, Option<SessionId>);

#[derive(Default)]
struct NoticeTestBridge {
    sessions: Mutex<HashSet<SessionId>>,
    pushed_notices: Mutex<Vec<PushedNotice>>,
}

impl HostBridge for NoticeTestBridge {
    fn canvas_open(&self, _req: CanvasUpsert<'_>) -> Result<icebow_proto::Canvas> {
        bail!("unused in notice tests")
    }

    fn canvas_update(&self, _req: CanvasMutation<'_>) -> Result<icebow_proto::Canvas> {
        bail!("unused in notice tests")
    }

    fn canvas_read(
        &self,
        _scope: &icebow_proto::CanvasScope,
        _producer: &str,
        _id: &str,
        _html: bool,
    ) -> Result<Value> {
        bail!("unused in notice tests")
    }

    fn canvas_close(&self, _scope: &icebow_proto::CanvasScope, _producer: &str, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn sessions_list(&self) -> Result<Vec<icebow_proto::SessionSummary>> {
        Ok(Vec::new())
    }

    fn session_get(&self, session: &SessionId) -> Result<Option<icebow_proto::SessionSummary>> {
        if !self.sessions.lock().unwrap().contains(session) {
            return Ok(None);
        }
        let summary: icebow_proto::SessionSummary =
            serde_json::from_value(json!({ "id": session.0, "title": "", "state": "done", "says": "" }))?;
        Ok(Some(summary))
    }

    fn push_plugin_notice(&self, plugin: &str, notice_id: &str, notice: Notice, session: Option<SessionId>) {
        self.pushed_notices.lock().unwrap().push((plugin.to_owned(), notice_id.to_owned(), notice, session));
    }
}

fn test_env(name: &str) -> (std::path::PathBuf, Arc<Shared>, Arc<Notices>, Arc<NoticeTestBridge>) {
    let home = std::env::temp_dir().join(format!("icebow-plugin-notices-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let notices = Arc::new(Notices::new(shared.clone()));
    let bridge = Arc::new(NoticeTestBridge::default());
    (home, shared, notices, bridge)
}

fn call_notice(
    handle: &PluginNotices,
    method: &str,
    params: &Value,
    bridge: &NoticeTestBridge,
    now: Instant,
) -> Result<Value> {
    handle.answer_at(
        method,
        params,
        |sid| Ok(bridge.session_get(sid)?.is_some()),
        |plugin, id, notice, session| bridge.push_plugin_notice(plugin, id, notice, session),
        now,
    )
}

#[test]
fn notices_post_prefixes_plugin_name_replaces_by_id_and_clears() {
    let (home, shared, all, bridge) = test_env("post-clear");
    let mut rx = shared.listen();
    bridge.sessions.lock().unwrap().insert(SessionId("w4".into()));

    let handle = PluginNotices::new("linear", "Linear", all);
    let now = Instant::now();
    let res = call_notice(
        &handle,
        "notices.post",
        &json!({ "id": "eng-41", "title": "ENG-41 was assigned to you", "body": "Priority: High" }),
        &bridge,
        now,
    )
    .unwrap();
    assert_eq!(res, json!({ "shown": true }));

    let Ok(Change::PluginNotice(PluginNoticeCommand::Post { plugin, id, title, body, session })) = rx.try_recv() else {
        panic!("expected PluginNoticeCommand::Post broadcast");
    };
    assert_eq!(plugin, "linear");
    assert_eq!(id, "eng-41");
    assert_eq!(title, "Linear \u{00b7} ENG-41 was assigned to you");
    assert_eq!(body, "Priority: High");
    assert_eq!(session, None);

    // Second post with same `id` and an existing `session` replaces the first.
    let res2 = call_notice(
        &handle,
        "notices.post",
        &json!({ "id": "eng-41", "title": "ENG-41 updated", "session": "w4" }),
        &bridge,
        now + Duration::from_secs(1),
    )
    .unwrap();
    assert_eq!(res2, json!({ "shown": true }));
    let Ok(Change::PluginNotice(PluginNoticeCommand::Post { id, title, body, session, .. })) = rx.try_recv() else {
        panic!("expected replacement Post");
    };
    assert_eq!(id, "eng-41");
    assert_eq!(title, "Linear \u{00b7} ENG-41 updated");
    assert_eq!(body, "");
    assert_eq!(session, Some(SessionId("w4".into())));

    let pushed = bridge.pushed_notices.lock().unwrap().clone();
    assert_eq!(pushed.len(), 2);
    assert_eq!(pushed[0].0, "linear");
    assert_eq!(pushed[0].1, "eng-41");
    assert_eq!(
        pushed[0].2,
        Notice {
            title: "Linear \u{00b7} ENG-41 was assigned to you".into(),
            body: "Priority: High".into(),
            answers: None,
        }
    );
    assert_eq!(pushed[0].3, None);
    assert_eq!(pushed[1].1, "eng-41");
    assert_eq!(pushed[1].3, Some(SessionId("w4".into())));

    // `notices.clear` broadcasts a Clear to open apps and pushes nothing to phones.
    let cleared = call_notice(&handle, "notices.clear", &json!({ "id": "eng-41" }), &bridge, now).unwrap();
    assert_eq!(cleared, json!({ "ok": true }));
    let Ok(Change::PluginNotice(PluginNoticeCommand::Clear { plugin, id })) = rx.try_recv() else {
        panic!("expected PluginNoticeCommand::Clear");
    };
    assert_eq!((plugin.as_str(), id.as_str()), ("linear", "eng-41"));
    assert_eq!(bridge.pushed_notices.lock().unwrap().len(), 2, "clear must not send a push");

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn notices_post_enforces_character_limits_and_unknown_session_refusal() {
    let (home, _shared, all, bridge) = test_env("limits-session");
    let handle = PluginNotices::new("linear", "Linear", all);
    let now = Instant::now();

    // Exact 80-char title and 240-char body are allowed (counted in Unicode chars, not bytes).
    let ok = call_notice(
        &handle,
        "notices.post",
        &json!({ "id": "ok-1", "title": "测".repeat(80), "body": "文".repeat(240) }),
        &bridge,
        now,
    )
    .unwrap();
    assert_eq!(ok, json!({ "shown": true }));

    // 81-char title and 241-char body are refused.
    assert!(
        call_notice(&handle, "notices.post", &json!({ "id": "bad-t", "title": "a".repeat(81) }), &bridge, now).is_err()
    );
    assert!(
        call_notice(
            &handle,
            "notices.post",
            &json!({ "id": "bad-b", "title": "Hi", "body": "b".repeat(241) }),
            &bridge,
            now
        )
        .is_err()
    );
    assert!(call_notice(&handle, "notices.post", &json!({ "id": "bad id", "title": "Hi" }), &bridge, now).is_err());

    // Nonexistent / foreign session is refused without leaking session details.
    let err = call_notice(
        &handle,
        "notices.post",
        &json!({ "id": "foreign", "title": "Hi", "session": "w999-missing" }),
        &bridge,
        now,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(err, "Session not found.");
    assert!(!err.contains("w999-missing"));
    assert_eq!(bridge.pushed_notices.lock().unwrap().len(), 1, "refused calls must not push");

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn notices_post_rate_limits_three_per_minute_and_twenty_per_hour_with_retry_after() {
    let (home, _shared, all, bridge) = test_env("rate-limits");
    let handle = PluginNotices::new("linear", "Linear", all.clone());
    let other = PluginNotices::new("slack", "Slack", all);
    let t0 = Instant::now();

    // 3 in the first minute succeed; 4th fails and says when to try again.
    for i in 0..3 {
        let res = call_notice(
            &handle,
            "notices.post",
            &json!({ "id": format!("m-{i}"), "title": "Ping" }),
            &bridge,
            t0 + Duration::from_secs(i * 10),
        )
        .unwrap();
        assert_eq!(res["shown"], true);
    }
    let err_min = call_notice(
        &handle,
        "notices.post",
        &json!({ "id": "m-3", "title": "Too soon" }),
        &bridge,
        t0 + Duration::from_secs(25),
    )
    .unwrap_err()
    .to_string();
    assert!(err_min.contains("3 notices per minute"), "{err_min}");
    assert!(err_min.contains("Try again in 35 seconds."), "{err_min}");

    // Another plugin has its own independent quota.
    assert_eq!(
        call_notice(
            &other,
            "notices.post",
            &json!({ "id": "s-0", "title": "Hello" }),
            &bridge,
            t0 + Duration::from_secs(25),
        )
        .unwrap()["shown"],
        true
    );

    // Advance across minutes until 20 total notices are posted within the hour (3 per minute).
    // We already posted 3 at t0 + 0, 10, 20. Post 17 more across batches spaced 90s apart.
    for batch in 1..=6u64 {
        let count_in_batch = if batch < 6 { 3 } else { 2 };
        for j in 0..count_in_batch {
            let at = t0 + Duration::from_secs(batch * 90 + j);
            let res = call_notice(
                &handle,
                "notices.post",
                &json!({ "id": format!("h-{batch}-{j}"), "title": "Ping" }),
                &bridge,
                at,
            )
            .unwrap();
            assert_eq!(res["shown"], true);
        }
    }

    // 21st notice in the same hour (even after waiting a full minute) hits the 20/hour cap.
    let err_hour = call_notice(
        &handle,
        "notices.post",
        &json!({ "id": "h-over", "title": "Over hourly cap" }),
        &bridge,
        t0 + Duration::from_secs(600),
    )
    .unwrap_err()
    .to_string();
    assert!(err_hour.contains("20 notices per hour"), "{err_hour}");
    assert!(err_hour.contains("Try again in 50 minutes."), "{err_hour}");

    // Once the first notice ages past 1 hour, posting succeeds again.
    let after_hour = call_notice(
        &handle,
        "notices.post",
        &json!({ "id": "h-after", "title": "Recovered" }),
        &bridge,
        t0 + Duration::from_secs(3_600),
    )
    .unwrap();
    assert_eq!(after_hour["shown"], true);

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn notices_switch_off_returns_shown_false_without_consuming_rate_limit() {
    let (home, shared, all, bridge) = test_env("switch-off");
    let mut rx = shared.listen();
    all.set_allowed("linear", false);
    let handle = PluginNotices::new("linear", "Linear", all.clone());
    let now = Instant::now();

    for i in 0..5 {
        let res =
            call_notice(&handle, "notices.post", &json!({ "id": format!("off-{i}"), "title": "Muted" }), &bridge, now)
                .unwrap();
        assert_eq!(res["shown"], false);
        assert!(res["why"].as_str().is_some_and(|w| w.contains("turned off")));
    }
    assert!(rx.try_recv().is_err(), "muted plugin must not broadcast to apps");
    assert!(bridge.pushed_notices.lock().unwrap().is_empty(), "muted plugin must not push to phones");

    // Turning the switch back on immediately lets all 3 per-minute notices through.
    all.set_allowed("linear", true);
    for i in 0..3 {
        let res =
            call_notice(&handle, "notices.post", &json!({ "id": format!("on-{i}"), "title": "Live" }), &bridge, now)
                .unwrap();
        assert_eq!(res["shown"], true);
    }

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn notices_methods_require_notices_capability_in_host_dispatch() {
    let (home, shared, all, bridge) = test_env("capability");
    let storage = Arc::new(PluginStorage::open(&home.join("data"), "muted-cap").unwrap());
    let ctx = HostContext {
        plugin_id: "muted-cap".into(),
        owns_host: Arc::new(AtomicBool::new(true)),
        inject: HashSet::new(),
        allowed_secrets: HashSet::new(),
        allowed_auth: HashSet::new(),
        declared_auth: HashMap::new(),
        declared_tool_policies: HashMap::new(),
        declared_providers: HashSet::new(),
        declared_dock_ids: HashSet::new(),
        config_schema: Vec::new(),
        scope: Arc::new(Mutex::new(EffectScope::default())),
        storage: storage.clone(),
        secrets: Arc::new(SecretVault::open(&home).unwrap()),
        connectors: HostConnectors::open(&home).unwrap(),
        bridge,
        triggers: Arc::new(Schedules::new(shared.clone())),
        kept: KeptSchedules::new("muted-cap", "Muted", ScheduleBook::new(shared.clone())),
        sounds: Arc::new(PluginSounds::new(
            "muted-cap",
            "Muted",
            storage.dir().to_path_buf(),
            Arc::new(Sounds::new(shared.clone())),
        )),
        speech: Arc::new(
            Arc::new(PluginSpeech::new("muted-cap", &[], Arc::new(Dictations::new(shared.clone())))).by_new_process().0,
        ),
        steps: Arc::new(PluginSteps::new("muted-cap", Arc::new(Steps::new(shared)))),
        notices: Arc::new(PluginNotices::new("muted-cap", "Muted", all)),
        pgids: PgidRegistry::default(),
        network_policy: None,
        forwarder_exe: None,
    };

    for method in ["notices.post", "notices.clear"] {
        let reply =
            handle_host_request(&ctx, &json!({ "id": 1, "method": method, "params": { "id": "a", "title": "Hi" } }))
                .unwrap();
        assert_eq!(reply["error"]["code"], -32001);
        assert!(reply["error"]["message"].as_str().unwrap().contains("notices"));
    }

    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn mesh_is_refused_on_new_install_and_update_but_installed_plugin_still_loads_with_trouble() {
    use crate::host::plugins::{PluginManager, manifest::MANIFEST_FILE};

    let tmp = std::env::temp_dir().join(format!("icebow-mesh-lifecycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    // 1. Pre-existing installed plugin on disk that lists `mesh` must still load with a `trouble` line.
    let installed_dir = home.join("plugins").join("old-mesh");
    std::fs::create_dir_all(&installed_dir).unwrap();
    std::fs::write(
        installed_dir.join(MANIFEST_FILE),
        r#"{"id":"old-mesh","name":"Old Mesh","version":"0.1.0","tier":"declarative","inject":["mesh"]}"#,
    )
    .unwrap();

    let shared = Shared::open(&home).unwrap();
    let connectors = HostConnectors::open(&home).unwrap();
    let mgr = PluginManager::open(&home, Arc::new(NoticeTestBridge::default()), shared, connectors).unwrap();
    let old_summary = mgr.summary_of("old-mesh").expect("installed plugin with mesh must still load");
    assert!(old_summary.enabled);
    assert!(
        old_summary.trouble.contains("removed capability `mesh`"),
        "expected mesh warning in trouble, got: {:?}",
        old_summary.trouble
    );
    // Reload and disable/re-enable of an already-installed plugin keep working with the trouble line.
    let reloaded = mgr.reload("old-mesh").await.unwrap();
    assert!(reloaded.trouble.contains("removed capability `mesh`"));
    let disabled = mgr.set_enabled("old-mesh", false).await.unwrap();
    assert!(!disabled.enabled);
    assert!(disabled.trouble.contains("removed capability `mesh`"));

    // 2. New install listing `mesh` is refused with a clear reason.
    let fresh_src = tmp.join("new-mesh");
    std::fs::create_dir_all(&fresh_src).unwrap();
    std::fs::write(
        fresh_src.join(MANIFEST_FILE),
        r#"{"id":"new-mesh","name":"New Mesh","version":"0.1.0","tier":"declarative","inject":["mesh"]}"#,
    )
    .unwrap();
    let err_new = mgr.add_from_dir(&fresh_src).await.unwrap_err().to_string();
    assert!(err_new.contains("removed capability `mesh`"), "{err_new}");
    assert!(mgr.summary_of("new-mesh").is_none());

    // 3. Updating a clean installed plugin to a version that adds `mesh` is refused on check & preview.
    let clean_src = tmp.join("upgraded-plugin");
    std::fs::create_dir_all(&clean_src).unwrap();
    std::fs::write(
        clean_src.join(MANIFEST_FILE),
        r#"{"id":"upgraded-plugin","name":"Upgraded","version":"0.1.0","tier":"declarative"}"#,
    )
    .unwrap();
    mgr.add_from_dir(&clean_src).await.unwrap();
    std::fs::write(
        clean_src.join(MANIFEST_FILE),
        r#"{"id":"upgraded-plugin","name":"Upgraded","version":"0.2.0","tier":"declarative","inject":["mesh"]}"#,
    )
    .unwrap();
    let err_preview = mgr.preview_update("upgraded-plugin").await.unwrap_err().to_string();
    assert!(err_preview.contains("removed capability `mesh`"), "{err_preview}");
    let err_reinstall = mgr.add_from_dir(&clean_src).await.unwrap_err().to_string();
    assert!(err_reinstall.contains("removed capability `mesh`"), "{err_reinstall}");
    assert_eq!(mgr.summary_of("upgraded-plugin").unwrap().version, "0.1.0");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn notices_switch_persists_syncs_and_approval_and_update_warn() {
    use icebow_proto::{PluginProposal, PluginProposalAction};

    use crate::host::plugins::{
        PluginManager, build_plugin_save_request,
        extensions::stage_plugin_proposal,
        lifecycle::updates::compute_update_warnings,
        manifest::{MANIFEST_FILE, PluginManifest},
    };

    let tmp = std::env::temp_dir().join(format!("icebow-notices-switch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mac_home = tmp.join("mac");
    let pc_home = tmp.join("pc");
    std::fs::create_dir_all(&mac_home).unwrap();
    std::fs::create_dir_all(&pc_home).unwrap();

    let src = tmp.join("notifier");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join(MANIFEST_FILE),
        r#"{"id":"notifier","name":"Notifier","version":"0.1.0","tier":"declarative","inject":["notices"]}"#,
    )
    .unwrap();
    let plain_src = tmp.join("plain");
    std::fs::create_dir_all(&plain_src).unwrap();
    std::fs::write(
        plain_src.join(MANIFEST_FILE),
        r#"{"id":"plain","name":"Plain","version":"0.1.0","tier":"declarative"}"#,
    )
    .unwrap();

    let mac = PluginManager::open(
        &mac_home,
        Arc::new(NoticeTestBridge::default()),
        Shared::open(&mac_home).unwrap(),
        HostConnectors::open(&mac_home).unwrap(),
    )
    .unwrap();
    let added = mac.add_from_dir(&src).await.unwrap();
    assert!(added.notices_enabled);
    mac.share_plugin("notifier").unwrap();
    mac.add_from_dir(&plain_src).await.unwrap();
    assert!(mac.set_notices_enabled("plain", false).is_err(), "plugin without notices capability cannot toggle switch");

    let muted = mac.set_notices_enabled("notifier", false).unwrap();
    assert!(!muted.notices_enabled);
    let snap = mac.synced_snapshot();
    assert!(!snap["notifier"].notices_enabled());
    let bundle = mac.export_bundle("notifier", &snap["notifier"].installed_hash).unwrap();

    // Reopening the host preserves notices_enabled = false.
    mac.shutdown().await;
    drop(mac);
    let mac2 = PluginManager::open(
        &mac_home,
        Arc::new(NoticeTestBridge::default()),
        Shared::open(&mac_home).unwrap(),
        HostConnectors::open(&mac_home).unwrap(),
    )
    .unwrap();
    assert!(!mac2.summary_of("notifier").unwrap().notices_enabled);

    // Paired computer imports bundle and reconciles the muted Notices switch.
    let pc = PluginManager::open(
        &pc_home,
        Arc::new(NoticeTestBridge::default()),
        Shared::open(&pc_home).unwrap(),
        HostConnectors::open(&pc_home).unwrap(),
    )
    .unwrap();
    pc.apply_synced(&snap).unwrap();
    pc.import_bundle(bundle).await.unwrap();
    pc.reconcile_synced_once().await;
    assert!(!pc.summary_of("notifier").unwrap().notices_enabled);

    // Approval prompt mentions notices; update preview warns when adding notices.
    let proposal = PluginProposal {
        action: PluginProposalAction::Save,
        id: "notifier".into(),
        source_dir: Some(src.to_string_lossy().into_owned()),
        files: Default::default(),
        summary: "Adds alert notices".into(),
    };
    let staged =
        stage_plugin_proposal(&proposal, std::slice::from_ref(&tmp), &mac_home.join("plugins"), false).unwrap();
    let req = build_plugin_save_request(&staged, None, "Adds alert notices");
    assert!(
        req.what.as_deref().unwrap_or_default().contains("Can send notices"),
        "approval prompt must mention notices: {:?}",
        req.what
    );

    let prev = PluginManifest::load(&plain_src).unwrap();
    let next = PluginManifest::load(&src).unwrap();
    let warnings = compute_update_warnings(&prev, &next, false);
    assert!(warnings.iter().any(|w| w.contains("Can send notices")), "update must warn about notices: {warnings:?}");
    let same_warnings = compute_update_warnings(&next, &next, false);
    assert!(
        !same_warnings.iter().any(|w| w.contains("Can send notices")),
        "keeping existing notices capability should not warn as newly added"
    );

    mac2.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
