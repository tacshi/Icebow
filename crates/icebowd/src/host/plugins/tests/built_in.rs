//! The plugins that come with Icebow: seeded once, updated with it, and gone for good once deleted.

use super::*;

#[tokio::test]
async fn built_in_plugins_seed_disabled_and_stay_deleted_across_restarts() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-builtin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let shared = Shared::open(&tmp).unwrap();
    let bridge = Arc::new(FakeBridge::default());
    let mgr = PluginManager::open(&tmp, bridge.clone(), shared.clone(), HostConnectors::open(&tmp).unwrap()).unwrap();

    let catalog = mgr.built_in_catalog();
    assert_eq!(catalog.len(), 12);
    assert!(
        !catalog
            .iter()
            .any(|p| { matches!(p.id.as_str(), "ops-pulse" | "release-checklist" | "repo-memory" | "sqlite-viewer") })
    );
    assert!(catalog.iter().any(|p| p.id == "preview-tunnel"));
    assert!(catalog.iter().any(|p| p.id == "azure-devops" && p.connectors.contains(&"Azure DevOps".to_owned())));
    assert!(catalog.iter().any(|p| p.id == "linear" && p.sources.contains(&"linear".to_owned())));
    assert!(catalog.iter().any(|p| p.id == "mobile-ota" && p.tools.contains(&"serve".to_owned())));
    assert!(catalog.iter().any(|p| {
        p.id == "tv-remote" && p.name == "Xiaomi / Android TV Remote" && p.tier == PluginTier::Declarative
    }));

    // Fresh host seeds only the essential built-in plugin disabled, leaving optional ones installable.
    let seeded = mgr.list();
    assert_eq!(seeded.len(), 1);
    assert!(seeded.iter().all(|p| p.built_in && !p.enabled));
    let seeded_ids: Vec<&str> = seeded.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(seeded_ids, vec!["preview-tunnel"]);
    assert!(mgr.tools().is_empty());
    assert!(bridge.canvases.lock().unwrap().is_empty());

    // Enabling a seeded built-in activates its canvas and tools.
    let enabled = mgr.set_enabled("preview-tunnel", true).await.unwrap();
    assert_eq!(enabled.id, "preview-tunnel");
    assert!(enabled.built_in);
    assert!(enabled.enabled);
    assert_eq!(enabled.canvases, vec!["panel"]);
    assert!(!enabled.tools.is_empty());
    assert!(bridge.canvases.lock().unwrap().contains_key(&(
        CanvasScope::Host,
        "preview-tunnel".into(),
        "panel".into()
    )));

    // Unknown built-in IDs fail with a helpful error.
    assert!(mgr.install_built_in("does-not-exist").await.is_err());

    // Deleting a seeded built-in removes it and keeps it deleted across restarts.
    assert!(mgr.remove("preview-tunnel").await.unwrap());
    assert!(!mgr.list().iter().any(|p| p.id == "preview-tunnel"));
    mgr.shutdown().await;

    let mgr2 = PluginManager::open(&tmp, bridge.clone(), shared, HostConnectors::open(&tmp).unwrap()).unwrap();
    assert!(mgr2.list().is_empty());
    assert!(!mgr2.list().iter().any(|p| p.id == "preview-tunnel"), "deleted built-in must not reappear on restart");

    // Reinstalling a deleted seeded built-in or installing an optional built-in enables it cleanly.
    let restored = mgr2.install_built_in("preview-tunnel").await.unwrap();
    assert!(restored.built_in);
    assert!(restored.enabled);

    let optional = mgr2.install_built_in("mobile-ota").await.unwrap();
    assert!(optional.built_in);
    assert!(optional.enabled);

    // Optional declarative `tv-remote` built-in installs on demand and persists its 3 config fields.
    let tv = mgr2.install_built_in("tv-remote").await.unwrap();
    assert!(tv.built_in);
    assert!(tv.enabled);
    assert_eq!(tv.tier, PluginTier::Declarative);
    assert_eq!(tv.config_values.get("exclusive_capture"), Some(&json!(true)));
    assert_eq!(tv.config_values.get("voice_release"), Some(&json!("confirm")));
    assert_eq!(tv.config_values.get("background_mode"), Some(&json!("pause")));
    let updated = mgr2.set_config("tv-remote", "voice_release", json!("auto_send")).await.unwrap();
    assert_eq!(updated.config_values.get("voice_release"), Some(&json!("auto_send")));

    mgr2.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn a_plugin_that_took_a_bundled_id_is_not_built_in() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-lookalike-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (home, src) = (tmp.join("home"), tmp.join("src"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join(MANIFEST_FILE), r#"{ "id": "slack", "name": "Slack", "tier": "declarative" }"#).unwrap();
    let shared = Shared::open(&home).unwrap();
    let bridge = Arc::new(FakeBridge::default());
    let mgr = PluginManager::open(&home, bridge, shared, HostConnectors::open(&home).unwrap()).unwrap();

    let lookalike = mgr.add_from_dir(&src).await.unwrap();
    assert!(!lookalike.built_in);
    assert!(!mgr.is_built_in("slack"));
    assert!(!mgr.is_built_in("figma"), "a bundled plugin that is not installed");

    // Icebow's own copy in its place is built in again.
    let own = mgr.install_built_in("slack").await.unwrap();
    assert!(own.built_in);
    assert!(mgr.is_built_in("slack"));
    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn built_in_plugins_auto_update_when_unmodified_and_preserve_local_edits() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-autoupd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let shared = Shared::open(&tmp).unwrap();
    let bridge = Arc::new(FakeBridge::default());

    // Initial boot seeds preview-tunnel; enable it, save custom data in data/preview-tunnel, and
    // install `linear` disabled so we cover both enabled and disabled auto-updates.
    let mgr = PluginManager::open(&tmp, bridge.clone(), shared.clone(), HostConnectors::open(&tmp).unwrap()).unwrap();
    let _ = mgr.set_enabled("preview-tunnel", true).await.unwrap();
    let _ = mgr.install_built_in("linear").await.unwrap();
    let _ = mgr.set_enabled("linear", false).await.unwrap();
    let data_marker = tmp.join("plugins/data/preview-tunnel/marker.txt");
    std::fs::create_dir_all(data_marker.parent().unwrap()).unwrap();
    std::fs::write(&data_marker, "keep-me").unwrap();
    mgr.shutdown().await;

    // 1. Simulate an older icebowd binary having installed v0.0.1 of `preview-tunnel` (enabled)
    //    and `linear` (disabled), with matching `installed_hash` in state.json.
    let tun_dir = tmp.join("plugins/preview-tunnel");
    let old_tun_manifest =
        std::fs::read_to_string(tun_dir.join(MANIFEST_FILE)).unwrap().replace("\"0.1.0\"", "\"0.0.1\"");
    std::fs::write(tun_dir.join(MANIFEST_FILE), &old_tun_manifest).unwrap();
    let old_tun_hash = hash_plugin_dir(&tun_dir).unwrap();

    let lin_dir = tmp.join("plugins/linear");
    let old_lin_manifest =
        std::fs::read_to_string(lin_dir.join(MANIFEST_FILE)).unwrap().replace("\"0.1.0\"", "\"0.0.1\"");
    std::fs::write(lin_dir.join(MANIFEST_FILE), &old_lin_manifest).unwrap();
    let old_lin_hash = hash_plugin_dir(&lin_dir).unwrap();

    let mut st = PluginsState::load(&tmp.join("plugins"));
    st.upsert_install("preview-tunnel", true, PluginSource::BuiltIn, old_tun_hash);
    st.upsert_install("linear", false, PluginSource::BuiltIn, old_lin_hash);
    st.save(&tmp.join("plugins")).unwrap();

    // Reopening icebowd auto-updates BOTH unmodified built-ins while preserving enabled/disabled and data/.
    let mgr2 = PluginManager::open(&tmp, bridge.clone(), shared.clone(), HostConnectors::open(&tmp).unwrap()).unwrap();
    let tun_after = mgr2.summary_of("preview-tunnel").unwrap();
    assert_eq!(tun_after.version, builtin::version("preview-tunnel").unwrap());
    assert!(tun_after.enabled, "enabled state must be preserved across auto-update");
    assert!(tun_after.update.is_none());
    assert_eq!(std::fs::read_to_string(&data_marker).unwrap(), "keep-me");

    let lin_after = mgr2.summary_of("linear").unwrap();
    assert_eq!(lin_after.version, builtin::version("linear").unwrap());
    assert!(!lin_after.enabled, "disabled built-in must remain disabled after auto-update");
    assert!(lin_after.update.is_none());
    mgr2.shutdown().await;

    // 2. Now simulate a user locally editing `preview-tunnel` on disk WITHOUT updating state.json.
    let edited_manifest = std::fs::read_to_string(tun_dir.join(MANIFEST_FILE))
        .unwrap()
        .replace("\"Preview Tunnel\"", "\"My Custom Tunnel\"");
    std::fs::write(tun_dir.join(MANIFEST_FILE), &edited_manifest).unwrap();

    let mgr3 = PluginManager::open(&tmp, bridge.clone(), shared.clone(), HostConnectors::open(&tmp).unwrap()).unwrap();
    let tun_mod = mgr3.summary_of("preview-tunnel").unwrap();
    assert_eq!(tun_mod.name, "My Custom Tunnel", "locally edited built-in must not be clobbered on startup");
    let upd = tun_mod.update.as_ref().expect("modified built-in should surface a bundled reset update");
    assert!(upd.modified_locally);
    assert!(upd.can_apply);

    // Explicitly previewing and applying the update resets it back to the bundled version while preserving enabled.
    let preview = mgr3.preview_update("preview-tunnel").await.unwrap();
    let reset = mgr3.apply_update("preview-tunnel", &preview.staged_hash).await.unwrap();
    assert_eq!(reset.name, "Preview Tunnel");
    assert!(reset.enabled);
    assert!(reset.update.is_none());

    mgr3.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn state_json_preserves_disabled_and_dismissed_builtins_and_ignores_os_junk() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-state-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let plugins_dir = tmp.join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();

    // Stage three built-ins (leaving `preview-tunnel` dismissed) plus one custom declarative plugin,
    // and drop OS metadata junk into `mobile-ota`.
    builtin::stage("mobile-ota", &plugins_dir.join("mobile-ota")).unwrap();
    builtin::stage("tv-remote", &plugins_dir.join("tv-remote")).unwrap();
    builtin::stage("linear", &plugins_dir.join("linear")).unwrap();
    std::fs::write(plugins_dir.join("mobile-ota/.DS_Store"), b"finder-junk").unwrap();
    std::fs::write(plugins_dir.join("mobile-ota/Thumbs.db"), b"explorer-junk").unwrap();

    let custom_dir = plugins_dir.join("my-custom");
    std::fs::create_dir_all(&custom_dir).unwrap();
    std::fs::write(
        custom_dir.join(MANIFEST_FILE),
        r#"{"id":"my-custom","name":"My Custom","version":"0.1.0","tier":"declarative"}"#,
    )
    .unwrap();

    std::fs::write(
        plugins_dir.join("state.json"),
        r#"{
  "plugins": {
    "mobile-ota": { "enabled": true, "source": { "kind": "built_in" } },
    "tv-remote": { "enabled": false, "source": { "kind": "built_in" } },
    "linear": { "enabled": false, "source": { "kind": "built_in" } },
    "my-custom": { "enabled": false, "source": { "kind": "custom" } }
  },
  "dismissed_builtins": ["preview-tunnel"]
}"#,
    )
    .unwrap();

    let shared = Shared::open(&tmp).unwrap();
    let bridge = Arc::new(FakeBridge::default());
    let mgr = PluginManager::open(&tmp, bridge.clone(), shared.clone(), HostConnectors::open(&tmp).unwrap()).unwrap();

    let ota = mgr.summary_of("mobile-ota").expect("mobile-ota should be installed");
    assert!(ota.enabled, "enabled built-in must stay enabled");
    assert_eq!(ota.source.kind, icebow_proto::PluginSourceKind::BuiltIn);
    assert!(ota.update.is_none(), ".DS_Store and Thumbs.db must not flag built-in as locally modified");

    let tv = mgr.summary_of("tv-remote").expect("tv-remote should be installed");
    assert!(!tv.enabled, "disabled built-in must stay disabled");
    assert_eq!(tv.source.kind, icebow_proto::PluginSourceKind::BuiltIn);
    assert!(tv.update.is_none());

    let lin = mgr.summary_of("linear").expect("linear should be installed");
    assert!(!lin.enabled, "disabled optional built-in must stay disabled");
    assert_eq!(lin.source.kind, icebow_proto::PluginSourceKind::BuiltIn);

    let custom = mgr.summary_of("my-custom").expect("my-custom should be installed");
    assert!(!custom.enabled, "disabled custom plugin must stay disabled");
    assert_eq!(custom.source.kind, icebow_proto::PluginSourceKind::Custom);

    assert!(
        mgr.summary_of("preview-tunnel").is_none() && !plugins_dir.join("preview-tunnel").exists(),
        "dismissed built-in must stay dismissed instead of being re-seeded"
    );
    mgr.shutdown().await;

    let mgr2 = PluginManager::open(&tmp, bridge, shared, HostConnectors::open(&tmp).unwrap()).unwrap();
    assert!(mgr2.summary_of("mobile-ota").unwrap().enabled);
    assert!(!mgr2.summary_of("tv-remote").unwrap().enabled);
    assert!(!mgr2.summary_of("linear").unwrap().enabled);
    assert!(!mgr2.summary_of("my-custom").unwrap().enabled);
    assert!(mgr2.summary_of("preview-tunnel").is_none());
    mgr2.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn seeding_existing_plugin_canvas_preserves_state_and_rev_across_restarts_and_html_updates() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-canvas-seed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("src-checklist");
    std::fs::create_dir_all(src.join("ui")).unwrap();
    std::fs::write(
        src.join("icebow-plugin.json"),
        r#"{
  "id": "demo-checklist",
  "name": "Demo Checklist",
  "version": "0.1.0",
  "tier": "declarative",
  "canvases": [
    {
      "id": "list",
      "title": "Demo Checklist",
      "file": "ui/list.html",
      "focus": "passive",
      "state": { "checked": {} }
    }
  ]
}"#,
    )
    .unwrap();
    std::fs::write(src.join("ui/list.html"), "<html><body>v1</body></html>").unwrap();

    let bridge = Arc::new(FakeBridge::default());
    let (mgr, shared) = open_manager(&tmp, bridge.clone());
    mgr.add_from_dir(&src).await.unwrap();

    let key = (CanvasScope::Host, "demo-checklist".to_owned(), "list".to_owned());
    assert_eq!(bridge.canvases.lock().unwrap().get(&key).unwrap().rev, 1);

    // Mutate state as a user or plugin tool would.
    bridge
        .canvas_update(CanvasMutation {
            scope: &CanvasScope::Host,
            producer: "demo-checklist",
            id: "list",
            title: None,
            html: None,
            patches: &[],
            state: Some(json!({ "checked": { "tests": true } })),
        })
        .unwrap();
    assert_eq!(bridge.canvases.lock().unwrap().get(&key).unwrap().rev, 2);

    // Reloading or restarting with unchanged HTML/title must keep both rev and state intact.
    mgr.reload("demo-checklist").await.unwrap();
    {
        let map = bridge.canvases.lock().unwrap();
        let cur = map.get(&key).unwrap();
        assert_eq!(cur.rev, 2, "unchanged reload must not bump rev");
        assert_eq!(cur.state, json!({ "checked": { "tests": true } }), "unchanged reload must preserve state");
    }

    mgr.shutdown().await;
    let home = tmp.join("home");
    let mgr2 = PluginManager::open(&home, bridge.clone(), shared, HostConnectors::open(&home).unwrap()).unwrap();
    {
        let map = bridge.canvases.lock().unwrap();
        let cur = map.get(&key).unwrap();
        assert_eq!(cur.rev, 2, "daemon restart must not bump rev");
        assert_eq!(cur.state, json!({ "checked": { "tests": true } }), "daemon restart must preserve state");
    }

    // Updating the plugin's HTML updates the template & bumps rev while keeping persisted state.
    let installed_html = home.join("plugins/demo-checklist/ui/list.html");
    std::fs::write(&installed_html, "<html><body>v2</body></html>").unwrap();
    mgr2.reload("demo-checklist").await.unwrap();
    {
        let map = bridge.canvases.lock().unwrap();
        let cur = map.get(&key).unwrap();
        assert_eq!(cur.rev, 3, "HTML change should bump rev");
        assert_eq!(cur.html, "<html><body>v2</body></html>");
        assert_eq!(cur.state, json!({ "checked": { "tests": true } }), "HTML upgrade must preserve persisted state");
    }

    mgr2.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn retired_built_in_plugins_are_removed_when_unmodified_and_detached_when_edited() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-retired-builtin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let plugins_dir = home.join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();
    let shared = Shared::open(&home).unwrap();
    let bridge = Arc::new(FakeBridge::default());

    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    // 1. Seed `ops-pulse` (disabled, unmodified) and `release-checklist` (enabled, locally edited)
    //    as legacy built-in installs in state.json, plus an unmodified enabled `retired-demo` with
    //    a persisted host canvas and data directory, plus a stale dismissed_builtins entry.
    let ops_dst = plugins_dir.join("ops-pulse");
    super::updates::copy_plugin_source_to_staging(&fixtures.join("ops-pulse"), &ops_dst).unwrap();
    let ops_hash = hash_plugin_dir(&ops_dst).unwrap();

    let rel_dst = plugins_dir.join("release-checklist");
    super::updates::copy_plugin_source_to_staging(&fixtures.join("release-checklist"), &rel_dst).unwrap();
    let rel_orig_hash = hash_plugin_dir(&rel_dst).unwrap();
    // Locally edit `release-checklist` so its disk hash no longer matches `installed_hash`.
    let edited_rel = std::fs::read_to_string(rel_dst.join(MANIFEST_FILE))
        .unwrap()
        .replace("Release Checklist", "My Custom Checklist");
    std::fs::write(rel_dst.join(MANIFEST_FILE), edited_rel).unwrap();

    let retired_dir = plugins_dir.join("retired-demo");
    std::fs::create_dir_all(retired_dir.join("ui")).unwrap();
    std::fs::write(
        retired_dir.join(MANIFEST_FILE),
        r#"{
  "id": "retired-demo",
  "name": "Retired Demo",
  "version": "0.1.0",
  "tier": "declarative",
  "canvases": [{ "id": "panel", "title": "Panel", "file": "ui/panel.html" }]
}"#,
    )
    .unwrap();
    std::fs::write(retired_dir.join("ui/panel.html"), "<html><body>old</body></html>").unwrap();
    let retired_hash = hash_plugin_dir(&retired_dir).unwrap();
    let retired_data = plugins_dir.join("data/retired-demo/state.txt");
    std::fs::create_dir_all(retired_data.parent().unwrap()).unwrap();
    std::fs::write(&retired_data, "stale").unwrap();
    bridge
        .canvas_open(CanvasUpsert {
            scope: &CanvasScope::Host,
            producer: "retired-demo",
            id: "panel",
            title: "Panel",
            html: "<html><body>old</body></html>",
            state: &json!({}),
            focus: CanvasFocus::Passive,
            display: icebow_proto::CanvasDisplay::Stage,
            height: None,
            mcp_app: None,
        })
        .unwrap();

    std::fs::write(
        plugins_dir.join("state.json"),
        serde_json::to_string_pretty(&json!({
            "plugins": {
                "ops-pulse": { "enabled": false, "source": { "kind": "built_in" }, "installed_hash": ops_hash },
                "release-checklist": { "enabled": true, "source": { "kind": "built_in" }, "installed_hash": rel_orig_hash },
                "retired-demo": { "enabled": true, "source": { "kind": "built_in" }, "installed_hash": retired_hash }
            },
            "dismissed_builtins": ["ops-pulse"]
        }))
        .unwrap(),
    )
    .unwrap();

    // Open PluginManager: unmodified retired built-ins must be removed; locally edited ones stay as Custom.
    let mgr = PluginManager::open(&home, bridge.clone(), shared, HostConnectors::open(&home).unwrap()).unwrap();

    assert!(mgr.summary_of("ops-pulse").is_none(), "unmodified retired built-in `ops-pulse` must be removed");
    assert!(!ops_dst.exists(), "`ops-pulse` directory must be deleted");

    assert!(mgr.summary_of("retired-demo").is_none(), "unmodified retired built-in `retired-demo` must be removed");
    assert!(!retired_dir.exists(), "`retired-demo` directory must be deleted");
    assert!(!plugins_dir.join("data/retired-demo").exists(), "`retired-demo` data dir must be deleted");
    assert!(
        !bridge.canvases.lock().unwrap().contains_key(&(
            CanvasScope::Host,
            "retired-demo".to_owned(),
            "panel".to_owned()
        )),
        "persisted host canvas of retired built-in must be closed"
    );

    let custom_rel = mgr.summary_of("release-checklist").expect("locally edited retired built-in must be preserved");
    assert_eq!(custom_rel.name, "My Custom Checklist");
    assert!(!custom_rel.built_in);
    assert_eq!(custom_rel.source.kind, icebow_proto::PluginSourceKind::Custom);

    let saved_raw = std::fs::read_to_string(plugins_dir.join("state.json")).unwrap();
    assert!(!saved_raw.contains("ops-pulse"), "retired id should be pruned from plugins and dismissed_builtins");
    assert!(!saved_raw.contains("retired-demo"), "retired id should be pruned from state.json");

    // Disabling and then removing the detached custom plugin also closes its declared host canvas.
    mgr.set_enabled("release-checklist", false).await.unwrap();
    bridge
        .canvas_open(CanvasUpsert {
            scope: &CanvasScope::Host,
            producer: "release-checklist",
            id: "checklist",
            title: "Release Checklist",
            html: "<html><body>persisted</body></html>",
            state: &json!({}),
            focus: CanvasFocus::Passive,
            display: icebow_proto::CanvasDisplay::Stage,
            height: None,
            mcp_app: None,
        })
        .unwrap();
    assert!(mgr.remove("release-checklist").await.unwrap());
    assert!(
        !bridge.canvases.lock().unwrap().contains_key(&(
            CanvasScope::Host,
            "release-checklist".to_owned(),
            "checklist".to_owned()
        )),
        "removing a disabled plugin must still close any persisted declared host canvases"
    );

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Runs `script`, which imports `./sdk.mjs`, gives it `input` and closes its stdin. Returns the
/// frames it wrote and whether it ended well.
fn run_with_sdk(name: &str, script: &str, input: &str) -> (Vec<Value>, bool) {
    use std::io::Write;

    let dir = std::env::temp_dir().join(format!("icebow-sdk-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    builtin::stage("slack", &dir).unwrap();
    std::fs::write(dir.join("server.mjs"), script).unwrap();
    let mut child = std::process::Command::new("node")
        .arg("server.mjs")
        .current_dir(&dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let frames = String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    (frames, out.status.success())
}

#[test]
fn sdk_answers_each_request_and_ends_with_the_host() {
    let (frames, ended_well) = run_with_sdk(
        "answers",
        r#"import { serve } from './sdk.mjs';
serve({
  call: ({ method }) => ({ method }),
  forge: () => null,
  tool_call: () => { throw new Error('no such tool'); },
}, { strict: true });
"#,
        concat!(
            r#"{"id":1,"method":"plugin.initialize","params":{}}"#,
            "\nnot json\n\n",
            r#"{"id":2,"method":"plugin.call","params":{"method":"list"}}"#,
            "\n",
            r#"{"id":3,"method":"plugin.forge"}"#,
            "\n",
            r#"{"id":4,"method":"plugin.tool_call"}"#,
            "\n",
            r#"{"id":5,"method":"plugin.constructor"}"#,
            "\n",
            r#"{"method":"plugin.call","params":{"method":"no reply wanted"}}"#,
            "\n",
        ),
    );
    assert!(ended_well);
    let of = |id: u64| frames.iter().find(|f| f["id"] == id).unwrap_or_else(|| panic!("no reply {id}: {frames:?}"));
    assert_eq!(frames.len(), 5, "{frames:?}");
    assert_eq!(of(1)["result"]["protocol"], "icebow-plugin/1");
    assert_eq!(of(2)["result"]["method"], "list");
    assert!(of(3).get("result").is_some_and(Value::is_null), "a handler's null must reach the host: {frames:?}");
    assert_eq!(of(4)["error"]["message"], "no such tool");
    assert_eq!(of(5)["error"]["message"], "Unsupported RPC: plugin.constructor");
}

#[test]
fn sdk_fails_open_host_calls_when_the_host_goes_and_cleans_up_once() {
    let (frames, ended_well) = run_with_sdk(
        "host-gone",
        r#"import fs from 'node:fs';
import { hostCall, serve } from './sdk.mjs';
serve({
  call: () => hostCall('config.get', {}),
}, { onExit: () => fs.writeSync(1, '{"cleaned":true}\n') });
"#,
        "{\"id\":7,\"method\":\"plugin.call\"}\n",
    );
    assert!(ended_well);
    assert_eq!(frames.iter().filter(|f| f["method"] == "config.get").count(), 1, "{frames:?}");
    let reply = frames.iter().find(|f| f["id"] == 7 && f.get("error").is_some()).expect("the open request must fail");
    assert_eq!(reply["error"]["message"], "Host stdin closed");
    assert_eq!(frames.iter().filter(|f| f["cleaned"] == true).count(), 1, "{frames:?}");
}

#[test]
fn sdk_preserves_host_rpc_error_code() {
    let (frames, ended_well) = run_with_sdk(
        "error-code",
        r#"import { hostCall, serve } from './sdk.mjs';
serve({
  call: async () => {
    try {
      await hostCall('sessions.follow', { session: 'w1' });
      return { ok: true };
    } catch (err) {
      return { code: err.code ?? null, message: err.message };
    }
  },
});
"#,
        concat!(
            r#"{"id":1,"method":"plugin.call","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Unknown Icebow host method `sessions.follow`."}}"#,
            "\n",
        ),
    );
    assert!(ended_well);
    let reply = frames.iter().find(|f| f["id"] == 1 && f.get("result").is_some()).expect("call result");
    assert_eq!(reply["result"]["code"], -32601);
    assert_eq!(reply["result"]["message"], "Unknown Icebow host method `sessions.follow`.");
}

#[tokio::test]
async fn built_in_plugins_declare_expected_named_server_policies() {
    use icebow_proto::{PluginConfigServer, PluginNetworkAccess};

    let tmp = std::env::temp_dir().join(format!("icebow-plug-builtin-net-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let shared = Shared::open(&tmp).unwrap();
    let bridge = Arc::new(FakeBridge::default());
    let mgr = PluginManager::open(&tmp, bridge, shared, HostConnectors::open(&tmp).unwrap()).unwrap();

    for id in [
        "linear",
        "notion",
        "figma",
        "slack",
        "discord",
        "atlassian",
        "azure-devops",
        "soniox",
        "speech-server",
        "mobile-ota",
        "tv-remote",
    ] {
        mgr.install_built_in(id).await.unwrap();
    }

    let net_of = |id: &str| mgr.summary_of(id).unwrap().network;
    assert_eq!(
        net_of("linear"),
        Some(PluginNetworkAccess::Servers { servers: vec!["api.linear.app".into()], config_servers: vec![] })
    );
    assert_eq!(
        net_of("notion"),
        Some(PluginNetworkAccess::Servers { servers: vec!["api.notion.com".into()], config_servers: vec![] })
    );
    assert_eq!(
        net_of("figma"),
        Some(PluginNetworkAccess::Servers { servers: vec!["api.figma.com".into()], config_servers: vec![] })
    );
    assert_eq!(
        net_of("slack"),
        Some(PluginNetworkAccess::Servers {
            servers: vec!["slack.com".into(), "*.slack.com".into()],
            config_servers: vec![],
        })
    );
    assert_eq!(
        net_of("discord"),
        Some(PluginNetworkAccess::Servers {
            servers: vec!["discord.com".into(), "*.discord.gg".into()],
            config_servers: vec![],
        })
    );
    assert_eq!(
        net_of("azure-devops"),
        Some(PluginNetworkAccess::Servers {
            servers: vec!["dev.azure.com".into(), "app.vssps.visualstudio.com".into()],
            config_servers: vec![],
        })
    );
    assert_eq!(
        net_of("atlassian"),
        Some(PluginNetworkAccess::Servers {
            servers: vec!["api.atlassian.com".into()],
            config_servers: vec![PluginConfigServer {
                key: "site_url".into(),
                label: "Atlassian Site URL".into(),
                server: String::new(),
            }],
        })
    );
    assert_eq!(
        net_of("soniox"),
        Some(PluginNetworkAccess::Servers {
            servers: ["", ".eu", ".jp", ".in"].map(|region| format!("stt-rt{region}.soniox.com")).into(),
            config_servers: vec![],
        })
    );
    assert_eq!(
        net_of("speech-server"),
        Some(PluginNetworkAccess::Servers {
            servers: vec![],
            config_servers: vec![PluginConfigServer {
                key: "address".into(),
                label: "Address".into(),
                server: String::new(),
            }],
        })
    );
    // Setting speech-server's address immediately updates the reported config_server host:port.
    let updated = mgr.set_config("speech-server", "address", json!("http://127.0.0.1:8123/v1")).await.unwrap();
    assert_eq!(
        updated.network,
        Some(PluginNetworkAccess::Servers {
            servers: vec![],
            config_servers: vec![PluginConfigServer {
                key: "address".into(),
                label: "Address".into(),
                server: "127.0.0.1:8123".into(),
            }],
        })
    );

    assert_eq!(net_of("preview-tunnel"), Some(PluginNetworkAccess::Any));
    assert_eq!(net_of("mobile-ota"), Some(PluginNetworkAccess::Any));
    assert_eq!(net_of("tv-remote"), None);

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
