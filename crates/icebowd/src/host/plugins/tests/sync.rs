use std::collections::BTreeMap;

use icebow_proto::{PluginIcon, PluginSecretRef, PluginSyncState, SharedConfig, SyncedPlugin, SyncedPluginSource};

use super::*;

#[tokio::test]
async fn seeded_preview_tunnel_is_omitted_from_snapshot_and_removed_by_tombstone() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-seed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));

    // Untouched seeded `preview-tunnel` stays local (updated_ms == 0) and is omitted from snapshot.
    assert!(mgr.list().iter().any(|p| p.id == "preview-tunnel" && !p.enabled));
    assert!(!mgr.synced_snapshot().contains_key("preview-tunnel"));

    // Incoming tombstone removes it instead of resurrecting it.
    let mut incoming = BTreeMap::new();
    incoming.insert(
        "preview-tunnel".to_owned(),
        SyncedPlugin { updated_ms: 5_000, deleted: true, purged_ms: 5_000, ..Default::default() },
    );
    assert!(mgr.apply_synced(&incoming).unwrap());
    mgr.reconcile_synced_once().await;
    assert!(!mgr.list().iter().any(|p| p.id == "preview-tunnel"));

    // Reopening must not re-seed it.
    drop(mgr);
    let (mgr2, _shared2) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    assert!(!mgr2.list().iter().any(|p| p.id == "preview-tunnel"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn builtin_plugin_config_secrets_and_removal_sync_between_two_hosts() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-two-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));

    mac.install_built_in("linear").await.unwrap();
    mac.set_config("linear", "team_key", json!("ENG")).await.unwrap();

    // Linear now uses connector auth; also share a tiny plugin with a declared secret to cover secret relay.
    let secret_dir = tmp.join("secret-pack");
    std::fs::create_dir_all(&secret_dir).unwrap();
    std::fs::write(
        secret_dir.join("icebow-plugin.json"),
        r#"{"id":"secret-pack","name":"Secret Pack","version":"0.1.0","tier":"declarative","secrets":[{"key":"API_TOKEN","label":"API token"}]}"#,
    )
    .unwrap();
    mac.add_from_dir(&secret_dir).await.unwrap();
    mac.share_plugin("secret-pack").unwrap();
    mac.set_secret("secret-pack", "API_TOKEN", Some("lin_api_secret_123")).unwrap();

    // SharedConfig snapshot must never contain the secret value.
    let cfg = SharedConfig { plugins: mac.synced_snapshot(), ..Default::default() };
    let wire = serde_json::to_string(&cfg).unwrap();
    assert!(!wire.contains("lin_api_secret_123"));
    let version = cfg.plugins["secret-pack"].secrets["API_TOKEN"].secret_version;
    assert_ne!(version, 0);

    // Sync metadata -> PC reconciles (installs `linear` + applies `team_key`).
    assert!(pc.apply_synced(&cfg.plugins).unwrap());
    pc.reconcile_synced_once().await;
    let pc_linear = pc.summary_of("linear").expect("linear installed on pc");
    assert!(pc_linear.enabled);
    assert_eq!(pc_linear.config_values["team_key"], json!("ENG"));

    // Relay bundle + secret in memory Mac -> PC.
    let bundle = mac.export_bundle("secret-pack", &cfg.plugins["secret-pack"].installed_hash).unwrap();
    assert!(pc.import_bundle(bundle).await.unwrap());
    let pc_secret = pc.summary_of("secret-pack").expect("secret-pack installed on pc");
    assert!(!pc_secret.secrets.iter().find(|s| s.key == "API_TOKEN").unwrap().configured);

    let exported = mac.export_secrets(&[PluginSecretRef { plugin: "secret-pack".into(), key: "API_TOKEN".into() }]);
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].secret_version, version);
    assert!(pc.import_secrets(&exported).unwrap());
    // Re-importing same version is a no-op.
    assert!(!pc.import_secrets(&exported).unwrap());
    let pc_secret = pc.summary_of("secret-pack").unwrap();
    let sec = pc_secret.secrets.iter().find(|s| s.key == "API_TOKEN").unwrap();
    assert!(sec.configured);
    assert_eq!(sec.secret_version, version);

    // Clearing secret on Mac propagates to PC.
    mac.set_secret("secret-pack", "API_TOKEN", None).unwrap();
    assert!(pc.apply_synced(&mac.synced_snapshot()).unwrap());
    let sec = pc.summary_of("secret-pack").unwrap().secrets.into_iter().find(|s| s.key == "API_TOKEN").unwrap();
    assert!(!sec.configured);

    // Removing on Mac removes on PC.
    mac.remove("linear").await.unwrap();
    assert!(pc.apply_synced(&mac.synced_snapshot()).unwrap());
    pc.reconcile_synced_once().await;
    assert!(pc.summary_of("linear").is_none());

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn a_per_computer_setting_stays_on_its_computer_both_ways() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-own-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));

    mac.install_built_in("mobile-ota").await.unwrap();
    mac.set_config("mobile-ota", "default_ttl", json!("60")).await.unwrap();
    let mac_ota = mac.set_config("mobile-ota", "cloudflare_tunnel", json!("mac-ota")).await.unwrap();
    assert_eq!(mac_ota.config_values["cloudflare_tunnel"], json!("mac-ota"));

    let mut snapshot = mac.synced_snapshot();
    let sent = &snapshot["mobile-ota"].config;
    assert!(sent.contains_key("default_ttl"));
    assert!(!sent.contains_key("cloudflare_tunnel"), "{sent:?}");

    // One that comes in all the same, as from a computer with another version, changes nothing here.
    let stray = icebow_proto::SyncedConfigValue { updated_ms: u64::MAX / 2, value: json!("mac-ota") };
    snapshot.get_mut("mobile-ota").unwrap().config.insert("cloudflare_tunnel".into(), stray);
    assert!(pc.apply_synced(&snapshot).unwrap());
    pc.reconcile_synced_once().await;
    let pc_ota = pc.summary_of("mobile-ota").expect("mobile-ota installed on pc");
    assert_eq!(pc_ota.config_values["default_ttl"], json!("60"));
    assert_eq!(pc_ota.config_values["cloudflare_tunnel"], json!(""));

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn synced_mcp_rejects_hash_mismatch_and_local_dir_is_never_deleted() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-mcp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));

    let bad_manifest = serde_json::json!({
        "id": "sentry-mcp",
        "name": "Sentry",
        "version": "0.1.0",
        "tier": "mcp",
        "runtime": { "command": ["echo", "hi"] }
    })
    .to_string();
    let mut incoming = BTreeMap::new();
    incoming.insert(
        "sentry-mcp".to_owned(),
        SyncedPlugin {
            updated_ms: 10_000,
            source: Some(SyncedPluginSource::Mcp { manifest_json: bad_manifest }),
            name: "Sentry".into(),
            installed_hash: "0000000000000000000000000000000000000000000000000000000000000000".into(),
            enabled: false,
            ..Default::default()
        },
    );
    pc.apply_synced(&incoming).unwrap();
    pc.reconcile_synced_once().await;
    assert!(pc.summary_of("sentry-mcp").is_none());
    assert_eq!(pc.sync_states().get("sentry-mcp"), Some(&PluginSyncState::HashMismatch));

    // LocalDir plugin is omitted from synced_snapshot and never removed by a tombstone.
    let local_dir = tmp.join("local-pack");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::write(
        local_dir.join("icebow-plugin.json"),
        r#"{"id":"local-pack","name":"Local","version":"0.1.0","tier":"declarative"}"#,
    )
    .unwrap();
    pc.add_from_dir(&local_dir).await.unwrap();
    assert!(!pc.synced_snapshot().contains_key("local-pack"));
    let mut del = BTreeMap::new();
    del.insert(
        "local-pack".to_owned(),
        SyncedPlugin { updated_ms: 99_000, deleted: true, purged_ms: 99_000, ..Default::default() },
    );
    pc.apply_synced(&del).unwrap();
    pc.reconcile_synced_once().await;
    assert!(pc.summary_of("local-pack").is_some(), "local-only plugin must survive synced tombstone");

    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn custom_bundle_share_relay_and_tamper_rejection() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-bundle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));

    let local_dir = tmp.join("custom-spell");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::write(
        local_dir.join("icebow-plugin.json"),
        r#"{"id":"custom-spell","name":"Custom Spell","version":"0.1.0","tier":"declarative","commands":[{"name":"hello","description":"Say hi","template":"Hi!"}]}"#,
    )
    .unwrap();
    mac.add_from_dir(&local_dir).await.unwrap();
    assert!(!mac.synced_snapshot().contains_key("custom-spell"));

    // Share local plugin -> converts to synced Bundle source.
    mac.share_plugin("custom-spell").unwrap();
    let snap = mac.synced_snapshot();
    assert!(matches!(snap["custom-spell"].source, Some(SyncedPluginSource::Bundle { file_count: 1, .. })));
    let hash = snap["custom-spell"].installed_hash.clone();

    // PC applies metadata -> waits for source bundle instead of failing.
    pc.apply_synced(&snap).unwrap();
    pc.reconcile_synced_once().await;
    assert_eq!(pc.sync_states().get("custom-spell"), Some(&PluginSyncState::WaitingForSource));

    // Tampered bundle is rejected with HashMismatch.
    let mut tampered = mac.export_bundle("custom-spell", &hash).unwrap();
    tampered.files.insert("extra.txt".into(), icebow_proto::Bytes(b"evil".to_vec()));
    assert!(pc.import_bundle(tampered).await.is_err());
    assert!(pc.summary_of("custom-spell").is_none());

    // Valid bundle installs cleanly.
    let bundle = mac.export_bundle("custom-spell", &hash).unwrap();
    assert!(pc.import_bundle(bundle).await.unwrap());
    assert!(pc.summary_of("custom-spell").is_some_and(|p| p.enabled));
    assert!(!pc.sync_states().contains_key("custom-spell"));

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn platform_filter_local_override_and_schedule_ownership() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-p2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    mac.set_test_host_id("host-mac");
    pc.set_test_host_id("host-pc");

    // Unsupported platform is skipped cleanly with UnsupportedPlatform state.
    let other_os = if cfg!(target_os = "macos") { "windows" } else { "macos" };
    let mut incoming = BTreeMap::new();
    incoming.insert(
        "gh-tool".to_owned(),
        SyncedPlugin {
            updated_ms: 1_000,
            source: Some(SyncedPluginSource::GitHub { repo: "icebow-test/gh-tool".into(), subdir: None }),
            name: "GitHub Tool".into(),
            platforms: vec![other_os.to_owned()],
            enabled: true,
            ..Default::default()
        },
    );
    pc.apply_synced(&incoming).unwrap();
    pc.reconcile_synced_once().await;
    assert!(pc.summary_of("gh-tool").is_none());
    assert_eq!(pc.sync_states().get("gh-tool"), Some(&PluginSyncState::UnsupportedPlatform));

    // Per-host local enable override survives fleet reconciliation without changing snapshot.
    mac.install_built_in("linear").await.unwrap();
    pc.apply_synced(&mac.synced_snapshot()).unwrap();
    pc.reconcile_synced_once().await;
    assert!(pc.summary_of("linear").unwrap().enabled);

    pc.set_enabled_with_scope("linear", false, true).await.unwrap();
    let pc_sum = pc.summary_of("linear").unwrap();
    assert!(!pc_sum.enabled);
    assert_eq!(pc_sum.local_enabled_override, Some(false));
    assert!(pc.synced_snapshot()["linear"].enabled, "local override must not flip fleet toggle");
    pc.reconcile_synced_once().await;
    assert!(!pc.summary_of("linear").unwrap().enabled, "local override must survive reconcile");

    // Schedule ownership switches cleanly between hosts.
    mac.set_schedule_host("linear", "host-mac").unwrap();
    pc.apply_synced(&mac.synced_snapshot()).unwrap();
    assert!(mac.owns_schedules("linear"));
    assert!(!pc.owns_schedules("linear"));
    mac.set_schedule_host("linear", "host-pc").unwrap();
    pc.apply_synced(&mac.synced_snapshot()).unwrap();
    assert!(!mac.owns_schedules("linear"));
    assert!(pc.owns_schedules("linear"));

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A computer that is off cannot say what its plugins look like, so the record does.
#[tokio::test]
async fn a_synced_record_keeps_how_the_plugin_looks() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-looks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("pulse");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join(MANIFEST_FILE),
        json!({
            "id": "pulse", "name": "Pulse", "version": "0.1.0", "tier": "declarative", "icon": "chart",
            "description": format!("Uptime at a glance. {}", "\u{e9}".repeat(2_000)),
        })
        .to_string(),
    )
    .unwrap();
    let (mgr, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    mgr.add_from_dir(&src).await.unwrap();
    mgr.share_plugin("pulse").unwrap();
    let kept = mgr.synced_snapshot()["pulse"].clone();
    assert_eq!(kept.icon, Some(PluginIcon::Chart));
    assert!(kept.description.starts_with("Uptime at a glance."));
    assert_eq!(kept.description.chars().count(), 401, "a long description is cut, with an ellipsis");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A record keeps the platforms a built-in had when it was installed, so one from before the plugin
/// came to this OS must not keep it from being installed here.
#[tokio::test]
async fn outdated_synced_platforms_do_not_block_a_built_in() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-old-platforms-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (pc, _) = open_manager(&tmp, Arc::new(FakeBridge::default()));

    // The bundled Linear runs on every OS.
    let other_os = if cfg!(target_os = "macos") { "windows" } else { "macos" };
    let mut incoming = BTreeMap::new();
    incoming.insert(
        "linear".to_owned(),
        SyncedPlugin {
            updated_ms: 1_000,
            source: Some(SyncedPluginSource::BuiltIn),
            name: "Linear".into(),
            platforms: vec![other_os.to_owned()],
            enabled: true,
            ..Default::default()
        },
    );
    pc.apply_synced(&incoming).unwrap();
    pc.reconcile_synced_once().await;
    assert!(pc.summary_of("linear").is_some_and(|p| p.enabled));
    assert!(!pc.sync_states().contains_key("linear"));

    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn legacy_custom_and_recordless_slots_are_not_migrated_and_raise_id_conflict() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-legacy-custom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);

    // Pre-populate PC with a legacy `Custom` plugin (synced_origin=false) and a record-less plugin.
    let pc_plugins = tmp.join("pc/home/plugins");
    let legacy_dir = pc_plugins.join("legacy-tool");
    let untracked_dir = pc_plugins.join("untracked-tool");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    std::fs::create_dir_all(&untracked_dir).unwrap();
    std::fs::write(
        legacy_dir.join("icebow-plugin.json"),
        r#"{"id":"legacy-tool","name":"PC Legacy","version":"0.1.0","tier":"declarative"}"#,
    )
    .unwrap();
    std::fs::write(
        untracked_dir.join("icebow-plugin.json"),
        r#"{"id":"untracked-tool","name":"PC Untracked","version":"0.1.0","tier":"declarative"}"#,
    )
    .unwrap();
    let legacy_hash = hash_plugin_dir(&legacy_dir).unwrap();
    std::fs::write(
        pc_plugins.join("state.json"),
        serde_json::json!({
            "plugins": {
                "legacy-tool": { "enabled": true, "source": { "kind": "custom" }, "installed_hash": legacy_hash }
            }
        })
        .to_string(),
    )
    .unwrap();

    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    assert!(!pc.synced_snapshot().contains_key("legacy-tool"));
    assert!(!pc.synced_snapshot().contains_key("untracked-tool"));

    // Toggling an unsynced legacy Custom plugin does not publish it to synced_snapshot.
    pc.set_enabled("legacy-tool", false).await.unwrap();
    assert!(!pc.synced_snapshot().contains_key("legacy-tool"));
    pc.set_enabled("legacy-tool", true).await.unwrap();

    // export_bundle rejects unshared legacy Custom and BuiltIn plugins.
    assert!(pc.export_bundle("legacy-tool", &legacy_hash).is_err());

    // Mac shares a different `legacy-tool` bundle -> PC marks IdConflict and never overwrites.
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let mac_src = tmp.join("mac-legacy");
    std::fs::create_dir_all(&mac_src).unwrap();
    std::fs::write(
        mac_src.join("icebow-plugin.json"),
        r#"{"id":"legacy-tool","name":"Mac Shared","version":"0.2.0","tier":"declarative"}"#,
    )
    .unwrap();
    mac.add_from_dir(&mac_src).await.unwrap();
    let mac_hash = hash_plugin_dir(&mac_src).unwrap();
    assert!(mac.export_bundle("legacy-tool", &mac_hash).is_err(), "unshared LocalDir must not export");
    mac.share_plugin("legacy-tool").unwrap();

    let snap = mac.synced_snapshot();
    pc.apply_synced(&snap).unwrap();
    pc.reconcile_synced_once().await;
    assert_eq!(pc.sync_states().get("legacy-tool"), Some(&PluginSyncState::IdConflict));
    assert_eq!(pc.summary_of("legacy-tool").unwrap().name, "PC Legacy");

    let bundle = mac.export_bundle("legacy-tool", &mac_hash).unwrap();
    assert!(!pc.import_bundle(bundle).await.unwrap());
    assert_eq!(pc.summary_of("legacy-tool").unwrap().name, "PC Legacy");

    // Removing Mac's shared plugin does NOT delete PC's unrelated legacy Custom plugin.
    mac.remove("legacy-tool").await.unwrap();
    pc.apply_synced(&mac.synced_snapshot()).unwrap();
    pc.reconcile_synced_once().await;
    assert_eq!(pc.summary_of("legacy-tool").unwrap().name, "PC Legacy");
    assert!(!pc.sync_states().contains_key("legacy-tool"));

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn hash_mismatch_sticks_until_hash_changes_and_ignore_list_matches_hash() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-ignore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));

    let src = tmp.join("pack");
    std::fs::create_dir_all(src.join(".git")).unwrap();
    std::fs::create_dir_all(src.join("target")).unwrap();
    std::fs::write(
        src.join("icebow-plugin.json"),
        r#"{"id":"pack","name":"Pack","version":"0.1.0","tier":"declarative"}"#,
    )
    .unwrap();
    std::fs::write(src.join(".git/config"), "ignored").unwrap();
    std::fs::write(src.join("target/big.bin"), vec![0u8; 1024 * 1024]).unwrap();
    std::fs::write(src.join(".DS_Store"), "ignored").unwrap();
    std::fs::write(src.join("Thumbs.db"), "ignored").unwrap();
    std::fs::write(src.join("desktop.ini"), "ignored").unwrap();

    mac.add_from_dir(&src).await.unwrap();
    // Also drop a desktop.ini directly into the installed plugin dir before sharing.
    std::fs::write(tmp.join("mac/home/plugins/pack/desktop.ini"), "ignored").unwrap();
    mac.share_plugin("pack").unwrap();

    let snap = mac.synced_snapshot();
    let hash = snap["pack"].installed_hash.clone();
    let bundle = mac.export_bundle("pack", &hash).unwrap();
    assert_eq!(bundle.files.len(), 1);
    assert!(bundle.files.contains_key("icebow-plugin.json"));

    // Tampered import sets HashMismatch; reconcile with same hash must NOT reset to WaitingForSource.
    pc.apply_synced(&snap).unwrap();
    let mut bad = bundle.clone();
    bad.files.insert("extra.txt".into(), icebow_proto::Bytes(b"x".to_vec()));
    assert!(pc.import_bundle(bad).await.is_err());
    assert_eq!(pc.sync_states().get("pack"), Some(&PluginSyncState::HashMismatch));
    pc.reconcile_synced_once().await;
    assert_eq!(pc.sync_states().get("pack"), Some(&PluginSyncState::HashMismatch));

    // Once desired hash changes, reconcile clears HashMismatch and returns to WaitingForSource.
    let mut updated = snap.clone();
    let entry = updated.get_mut("pack").unwrap();
    entry.updated_ms += 10;
    entry.installed_hash = "1111111111111111111111111111111111111111111111111111111111111111".into();
    pc.apply_synced(&updated).unwrap();
    pc.reconcile_synced_once().await;
    assert_eq!(pc.sync_states().get("pack"), Some(&PluginSyncState::WaitingForSource));

    // Valid import against matching hash succeeds (desktop.ini ignored consistently).
    let (pc2, _) = open_manager(&tmp.join("pc2"), Arc::new(FakeBridge::default()));
    pc2.apply_synced(&snap).unwrap();
    assert!(pc2.import_bundle(bundle).await.unwrap());

    mac.shutdown().await;
    pc.shutdown().await;
    pc2.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn unset_schedule_host_is_claimed_by_first_host_and_ensure_desired_fills_metadata() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-sched-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    mac.set_test_host_id("host-mac");
    pc.set_test_host_id("host-pc");

    // Enabling untouched seeded `preview-tunnel` exercises ensure_desired_entry.
    mac.set_enabled("preview-tunnel", true).await.unwrap();
    assert!(mac.synced_snapshot()["preview-tunnel"].enabled);
    let pt_hash = mac.synced_snapshot()["preview-tunnel"].installed_hash.clone();
    assert!(mac.export_bundle("preview-tunnel", &pt_hash).is_err(), "built-in must not export as bundle");

    // ensure_desired_entry fills platforms and schedule_host when creating a fresh entry.
    let mut st = PluginsState::default();
    let scheduled: PluginManifest = serde_json::from_value(json!({
        "id": "scheduled-pack", "name": "Scheduled Pack", "platforms": ["macOS"],
        "schedules": [{ "id": "daily", "cron": "0 9 * * *" }],
    }))
    .unwrap();
    PluginManager::record_local_enabled_in(&mut st, &scheduled, &PluginSource::BuiltIn, &tmp, Some("host-mac"), true);
    let created = st.desired("scheduled-pack").unwrap();
    assert_eq!(created.platforms, vec!["macos"]);
    assert_eq!(created.schedule_host.as_deref(), Some("host-mac"));

    // A synced scheduled plugin with schedule_host=None gets claimed by the first host that owns it.
    let mut incoming = BTreeMap::new();
    incoming.insert(
        "linear".to_owned(),
        SyncedPlugin {
            updated_ms: 500,
            source: Some(SyncedPluginSource::BuiltIn),
            name: "Linear".into(),
            schedule_host: None,
            enabled: true,
            ..Default::default()
        },
    );
    mac.apply_synced(&incoming).unwrap();
    assert!(mac.owns_schedules("linear"));
    let claimed = mac.synced_snapshot();
    assert_eq!(claimed["linear"].schedule_host.as_deref(), Some("host-mac"));
    pc.apply_synced(&claimed).unwrap();
    assert!(!pc.owns_schedules("linear"));

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn per_tool_auto_allow_persists_syncs_and_rejects_approval_always_tools() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-tool-autoallow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, mac_shared) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));

    let discord = mac.install_built_in("discord").await.unwrap();
    let post = discord.tool_policies.iter().find(|t| t.name == "post_message").expect("post_message policy");
    assert!(!post.auto_allow);
    assert!(!post.manifest_auto_allow);
    assert_eq!(mac.tool_policy("plugin_discord__post_message"), Some((false, false)));

    let updated = mac.set_tool_auto_allow("discord", "post_message", true).unwrap();
    let post_after = updated.tool_policies.iter().find(|t| t.name == "post_message").unwrap();
    assert!(post_after.auto_allow);
    assert!(!post_after.manifest_auto_allow);
    assert_eq!(mac.tool_policy("plugin_discord__post_message"), Some((true, false)));

    // Syncs cleanly to a second paired host.
    let snap = mac.synced_snapshot();
    assert_eq!(snap["discord"].tool_auto_allow["post_message"].value, json!(true));
    pc.apply_synced(&snap).unwrap();
    pc.reconcile_synced_once().await;
    assert_eq!(pc.tool_policy("plugin_discord__post_message"), Some((true, false)));

    // Persists across daemon restart.
    mac.shutdown().await;
    let mac2 = PluginManager::open(
        &tmp.join("mac/home"),
        Arc::new(FakeBridge::default()),
        mac_shared,
        HostConnectors::open(&tmp.join("mac/home")).unwrap(),
    )
    .unwrap();
    assert_eq!(mac2.tool_policy("plugin_discord__post_message"), Some((true, false)));

    // Hard-gated `approval: "always"` tools cannot be overridden to auto-allow.
    let gated_src = tmp.join("gated-src");
    std::fs::create_dir_all(&gated_src).unwrap();
    std::fs::write(
        gated_src.join(MANIFEST_FILE),
        r#"{
  "id": "gated-demo",
  "name": "Gated Demo",
  "version": "0.1.0",
  "tier": "declarative",
  "tools": [
    { "name": "ship", "description": "Ships prod.", "approval": "always" }
  ]
}"#,
    )
    .unwrap();
    mac2.add_from_dir(&gated_src).await.unwrap();
    assert!(mac2.set_tool_auto_allow("gated-demo", "ship", true).is_err());

    mac2.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn single_host_listener_plugin_claims_one_owner_blocks_clearing_and_notifies_host_changed() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-single-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    mac.set_test_host_id("host-mac");
    pc.set_test_host_id("host-pc");

    // Installing Discord (`runtime.single_host: true`) claims `host-mac` as sole owner.
    let discord = mac.install_built_in("discord").await.unwrap();
    assert!(discord.single_host, "Discord summary must advertise single_host");
    assert!(mac.owns_schedules("discord"));
    let snap = mac.synced_snapshot();
    assert_eq!(snap["discord"].schedule_host.as_deref(), Some("host-mac"));

    // Syncing to a second computer keeps `pc` installed/enabled, but `pc` does NOT own the listener.
    pc.apply_synced(&snap).unwrap();
    pc.reconcile_synced_once().await;
    assert!(pc.summary_of("discord").is_some_and(|s| s.enabled && s.single_host));
    assert!(!pc.owns_schedules("discord"), "second computer must not claim ownership while host-mac owns it");

    // Clearing schedule_host to empty ("Every computer") is forbidden for `single_host` plugins.
    assert!(mac.set_schedule_host("discord", "").is_err(), "single_host plugin cannot run on every computer");

    // Transferring ownership to `host-pc` flips ownership cleanly across both machines.
    mac.set_schedule_host("discord", "host-pc").unwrap();
    assert!(!mac.owns_schedules("discord"));
    pc.apply_synced(&mac.synced_snapshot()).unwrap();
    assert!(pc.owns_schedules("discord"));

    // Live subprocess with `single_host: true` receives `owns_host` at init and `plugin.host_changed` on transfer.
    let probe_src = tmp.join("probe-single-host");
    std::fs::create_dir_all(&probe_src).unwrap();
    std::fs::write(
        probe_src.join(MANIFEST_FILE),
        r#"{
  "id": "probe-single",
  "name": "Probe Single Host",
  "version": "0.1.0",
  "tier": "subprocess",
  "runtime": { "command": ["node", "server.mjs"], "persistent": true, "single_host": true },
  "inject": ["storage"]
}"#,
    )
    .unwrap();
    std::fs::write(
        probe_src.join("server.mjs"),
        r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
const events = [];
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'plugin.initialize') {
    events.push({ kind: 'init', owns: msg.params.owns_host });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { ready: true } }) + '\n');
  } else if (msg.method === 'plugin.host_changed') {
    events.push({ kind: 'changed', owns: msg.params.owns_host });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { ok: true } }) + '\n');
  } else if (msg.method === 'plugin.call' && msg.params.method === 'events') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { events } }) + '\n');
  } else if (msg.method === 'plugin.shutdown') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { ok: true } }) + '\n');
    process.exit(0);
  }
});
"#,
    )
    .unwrap();
    mac.add_from_dir(&probe_src).await.unwrap();
    mac.share_plugin("probe-single").unwrap();
    let initial = mac.call_plugin("probe-single", None, None, "events", json!({})).await.unwrap();
    assert_eq!(initial["events"], json!([{ "kind": "init", "owns": true }]));

    mac.set_schedule_host("probe-single", "host-pc").unwrap();
    let mut saw_flip = false;
    for _ in 0..40 {
        let evs = mac.call_plugin("probe-single", None, None, "events", json!({})).await.unwrap();
        if evs["events"].as_array().is_some_and(|a| a.len() >= 2) {
            assert_eq!(evs["events"][1], json!({ "kind": "changed", "owns": false }));
            saw_flip = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(saw_flip, "live single_host plugin must receive plugin.host_changed(owns_host=false)");

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn discord_reply_model_agent_model_config_syncs_normalized_across_hosts() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-reply-model-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));

    mac.install_built_in("discord").await.unwrap();
    mac.set_config(
        "discord",
        "reply_model",
        json!({ "agent": " claude-agent-acp ", "model": " claude-sonnet-4-6 ", "effort": " medium " }),
    )
    .await
    .unwrap();

    let cfg = SharedConfig { plugins: mac.synced_snapshot(), ..Default::default() };
    assert!(pc.apply_synced(&cfg.plugins).unwrap());
    pc.reconcile_synced_once().await;

    let pc_discord = pc.summary_of("discord").expect("discord installed on pc");
    assert_eq!(
        pc_discord.config_values["reply_model"],
        json!({ "agent": "claude-agent-acp", "model": "claude-sonnet-4-6", "effort": "medium" })
    );

    mac.shutdown().await;
    pc.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A plugin with a secret that `mac` shares with `pc`, both of which have it and hold `first`.
async fn secret_on_two(tmp: &Path) -> (Arc<PluginManager>, Arc<PluginManager>) {
    let _ = std::fs::remove_dir_all(tmp);
    let (mac, _) = open_manager(&tmp.join("mac"), Arc::new(FakeBridge::default()));
    let (pc, _) = open_manager(&tmp.join("pc"), Arc::new(FakeBridge::default()));
    let source = tmp.join("vault-pack");
    std::fs::create_dir_all(&source).unwrap();
    let manifest = json!({
        "id": "vault-pack", "name": "Vault Pack", "tier": "declarative", "secrets": [{ "key": "TOKEN", "label": "Token" }],
    });
    std::fs::write(source.join(MANIFEST_FILE), manifest.to_string()).unwrap();
    mac.add_from_dir(&source).await.unwrap();
    mac.share_plugin("vault-pack").unwrap();
    mac.set_secret("vault-pack", "TOKEN", Some("first")).unwrap();
    let snapshot = mac.synced_snapshot();
    pc.apply_synced(&snapshot).unwrap();
    pc.import_bundle(mac.export_bundle("vault-pack", &snapshot["vault-pack"].installed_hash).unwrap()).await.unwrap();
    assert!(relay(&mac, &pc));
    (mac, pc)
}

/// Gives `to` the secret of `from` the way the app does: once it is told a version above its own.
fn relay(from: &PluginManager, to: &PluginManager) -> bool {
    to.apply_synced(&from.synced_snapshot()).unwrap();
    let held = |on: &PluginManager| on.summary_of("vault-pack").unwrap().secrets[0].secret_version;
    let wanted = to.synced_snapshot()["vault-pack"].secrets["TOKEN"].secret_version;
    if held(to) >= wanted || held(from) < wanted {
        return false;
    }
    let item = PluginSecretRef { plugin: "vault-pack".into(), key: "TOKEN".into() };
    to.import_secrets(&from.export_secrets(&[item])).unwrap()
}

fn token_of(on: &PluginManager) -> Option<String> {
    on.secrets.get("vault-pack", "TOKEN").unwrap()
}

#[tokio::test]
async fn a_secret_cleared_and_set_again_replaces_the_old_one_on_a_computer_that_was_away() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-again-{}", std::process::id()));
    let (mac, pc) = secret_on_two(&tmp).await;
    mac.set_secret("vault-pack", "TOKEN", None).unwrap();
    mac.set_secret("vault-pack", "TOKEN", Some("new")).unwrap();
    assert!(relay(&mac, &pc), "it holds the old one still");
    assert_eq!(token_of(&pc).as_deref(), Some("new"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn a_secret_changed_on_both_computers_ends_up_the_same_on_both() {
    let tmp = std::env::temp_dir().join(format!("icebow-plugin-sync-both-{}", std::process::id()));
    let (mac, pc) = secret_on_two(&tmp).await;
    mac.set_secret("vault-pack", "TOKEN", Some("of the mac")).unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    pc.set_secret("vault-pack", "TOKEN", Some("of the pc")).unwrap();
    assert!(!relay(&mac, &pc));
    assert!(relay(&pc, &mac), "the later one wins");
    assert_eq!(token_of(&mac).as_deref(), Some("of the pc"));
    assert_eq!(token_of(&pc).as_deref(), Some("of the pc"));
    let _ = std::fs::remove_dir_all(&tmp);
}
