use super::*;

#[tokio::test]
async fn haptics_capability_gates_timelines_triggers_rate_limit_and_unwinds_on_disable() {
    let tmp = std::env::temp_dir().join(format!("icebow-plug-haptics-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let no_cap_src = tmp.join("no-haptics");
    let cap_src = tmp.join("with-haptics");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&no_cap_src).unwrap();
    std::fs::create_dir_all(&cap_src).unwrap();

    std::fs::write(
        no_cap_src.join(MANIFEST_FILE),
        r#"{ "id": "quiet-plug", "name": "Quiet", "tier": "declarative" }"#,
    )
    .unwrap();
    std::fs::write(
        cap_src.join(MANIFEST_FILE),
        r#"{ "id": "feel-plug", "name": "Feel", "tier": "declarative", "inject": ["haptics"] }"#,
    )
    .unwrap();

    let shared = Shared::open(&home).unwrap();
    let bridge = Arc::new(FakeBridge::default());
    *bridge.haptic_status.lock().unwrap() = icebow_proto::HapticStatus {
        device_haptics_available: true,
        controller_haptics_available: true,
        adaptive_triggers_available: true,
        controllers: vec![icebow_proto::HapticControllerInfo {
            name: "DualSense Wireless Controller".into(),
            family: "dualsense".into(),
            haptics_available: true,
            adaptive_triggers_available: true,
        }],
    };
    let mgr = PluginManager::open(&home, bridge.clone(), shared, HostConnectors::open(&home).unwrap()).unwrap();
    mgr.add_from_dir(&no_cap_src).await.unwrap();
    mgr.add_from_dir(&cap_src).await.unwrap();

    // Plugin without `"haptics"` inject capability is rejected.
    let quiet_slot = mgr.slots.read().unwrap().get("quiet-plug").unwrap().clone();
    let quiet_ctx = quiet_slot.build_host_context(&mgr.bridge, &mgr.triggers);
    let denied = super::super::subprocess::handle_host_request(
        &quiet_ctx,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "haptics.play", "params": { "style": "pulse" } }),
    )
    .unwrap();
    assert_eq!(denied["error"]["code"], -32001);

    // Plugin with `"haptics"` can query status, play arbitrary event timelines, and sculpt triggers.
    let slot = mgr.slots.read().unwrap().get("feel-plug").unwrap().clone();
    let ctx = slot.build_host_context(&mgr.bridge, &mgr.triggers);

    let status = super::super::subprocess::handle_host_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "haptics.status", "params": {} }),
    )
    .unwrap();
    assert_eq!(status["result"]["device_haptics_available"], true);
    assert_eq!(status["result"]["controllers"][0]["family"], "dualsense");

    let play = super::super::subprocess::handle_host_request(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "haptics.play",
            "params": {
                "target": "all",
                "events": [
                    { "kind": "transient", "at_ms": 0, "intensity": 0.9, "sharpness": 0.3 },
                    { "kind": "continuous", "at_ms": 120, "duration_ms": 250, "low_frequency": 0.8, "high_frequency": 0.2 }
                ]
            }
        }),
    )
    .unwrap();
    assert_eq!(play["result"]["ok"], true);
    assert_eq!(play["result"]["event_count"], 2);
    assert_eq!(bridge.haptic_plays.lock().unwrap().len(), 1);

    let trigger = super::super::subprocess::handle_host_request(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "haptics.set_trigger",
            "params": {
                "side": "right",
                "mode": "zones",
                "zone_strengths": [0.0, 0.0, 0.3, 0.9, 0.2, 0.0, 0.0, 0.8, 1.0, 1.0]
            }
        }),
    )
    .unwrap();
    assert_eq!(trigger["result"]["ok"], true);
    assert_eq!(trigger["result"]["mode"], "zones");
    assert_eq!(bridge.haptic_triggers.lock().unwrap().len(), 1);

    // Device-only stop must NOT clear controller/trigger tracking so disabling still unwinds triggers.
    let dev_stop = super::super::subprocess::handle_host_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 5, "method": "haptics.stop", "params": { "target": "device" } }),
    )
    .unwrap();
    assert_eq!(dev_stop["result"]["ok"], true);
    assert_eq!(bridge.haptic_stops.lock().unwrap().len(), 1);
    assert_eq!(bridge.haptic_stops.lock().unwrap()[0].1, icebow_proto::HapticTarget::Device);

    // Disabling unwinds remaining controller haptics and resets triggers automatically.
    mgr.set_enabled("feel-plug", false).await.unwrap();
    assert_eq!(bridge.haptic_stops.lock().unwrap().len(), 2);
    assert_eq!(bridge.haptic_stops.lock().unwrap()[1].0, "feel-plug");
    assert_eq!(bridge.haptic_stops.lock().unwrap()[1].1, icebow_proto::HapticTarget::Controller);

    // Re-enable and verify rate-limit rejects burst past 60 commands in 10 s.
    mgr.set_enabled("feel-plug", true).await.unwrap();
    let slot = mgr.slots.read().unwrap().get("feel-plug").unwrap().clone();
    let ctx = slot.build_host_context(&mgr.bridge, &mgr.triggers);
    for i in 0..60 {
        let ok = super::super::subprocess::handle_host_request(
            &ctx,
            &json!({ "jsonrpc": "2.0", "id": 100 + i, "method": "haptics.play", "params": { "style": "light" } }),
        )
        .unwrap();
        assert!(ok.get("result").is_some(), "call {i} should succeed: {ok}");
    }
    let limited = super::super::subprocess::handle_host_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 200, "method": "haptics.play", "params": { "style": "light" } }),
    )
    .unwrap();
    assert!(limited.get("error").is_some(), "61st burst call must hit haptic rate limit");

    // Explicit `haptics.stop` is never rate-limited and clears active flag.
    let stopped = super::super::subprocess::handle_host_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 201, "method": "haptics.stop", "params": {} }),
    )
    .unwrap();
    assert_eq!(stopped["result"]["ok"], true);

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
