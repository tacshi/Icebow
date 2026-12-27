use std::collections::BTreeMap;

use serde_json::json;

use super::super::*;

#[test]
fn hosts_list_syncs_updated_icons_onto_configured_parent_and_peer_hosts() {
    let home = std::env::temp_dir().join(format!("icebow-rex-icon-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let bridge = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());

    let parent = bridge
        .add_host_with_options(
            Some("rockymac-rex".into()),
            "rockymac-rex.taild4099.ts.net".into(),
            None,
            Vec::new(),
            Some("rex".into()),
        )
        .unwrap();
    let bwg = bridge
        .add_host_with_options(
            Some("BWG".into()),
            "ssh://shibang@66.112.219.194".into(),
            None,
            Vec::new(),
            Some("cloud".into()),
        )
        .unwrap();

    let raw = vec![
        json!({
            "id": "host:self",
            "label": "This Mac",
            "host_id": "self-server-uuid",
            "icon": "macbook",
            "endpoints": ["rockymac-rex.taild4099.ts.net"]
        }),
        json!({
            "id": "host:bwg",
            "label": "BWG",
            "icon": "server.rack",
            "endpoints": ["ssh://shibang@66.112.219.194"]
        }),
    ];

    bridge.apply_discovered_hosts(&parent.id, &parent.label, Some("self-server-uuid"), &raw);

    let statuses = bridge.statuses();
    let parent_after = statuses.iter().find(|h| h.id == parent.id).unwrap();
    let bwg_after = statuses.iter().find(|h| h.id == bwg.id).unwrap();
    assert_eq!(parent_after.icon.as_deref(), Some("macbook"));
    assert_eq!(bwg_after.icon.as_deref(), Some("server.rack"));

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn add_and_update_host_preserve_fallback_ports_icons_and_validate_atomically() {
    let home = std::env::temp_dir().join(format!("icebow-rex-update-host-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());

    // 1. New host with explicit fallback port preserves `:8443` and leaves icon unset until server welcome.
    let added = rex
        .add_host_with_options(
            Some("Studio".into()),
            "primary.tail1234.ts.net".into(),
            Some(9443),
            vec!["backup.tail1234.ts.net:8443".into(), "ssh://alice@10.0.0.5:2222".into()],
            None,
        )
        .unwrap();
    assert_eq!(added.host, "primary.tail1234.ts.net");
    assert_eq!(added.port, 9443);
    assert_eq!(added.endpoints, vec!["backup.tail1234.ts.net:8443", "ssh://alice@10.0.0.5:2222"]);
    assert_eq!(added.icon, None, "new host without explicit icon must stay None so welcome.server_icon can populate");

    // 2. Explicit icon is saved and NOT overwritten when re-adding the same server without an icon.
    let updated = rex.update_host(&added.id, None, Some("cloud".into()), None).unwrap();
    assert_eq!(updated.icon.as_deref(), Some("cloud"));
    let readded = rex
        .add_host_with_options(Some("Studio".into()), "primary.tail1234.ts.net".into(), Some(9443), Vec::new(), None)
        .unwrap();
    assert_eq!(readded.icon.as_deref(), Some("cloud"), "re-adding without icon must preserve chosen icon");

    // 3. Rejected update_host with invalid endpoint must NOT mutate label or icon in memory or on disk.
    let err = rex
        .update_host(
            &added.id,
            Some("Should Not Persist".into()),
            Some("computer".into()),
            Some(vec!["bad host with spaces".into()]),
        )
        .unwrap_err();
    assert!(err.to_string().contains("spaces"), "{err}");
    let after_err = rex.statuses().into_iter().find(|s| s.id == added.id).unwrap();
    assert_eq!(after_err.label, "Studio");
    assert_eq!(after_err.icon.as_deref(), Some("cloud"));
    assert_eq!(after_err.endpoints, vec!["backup.tail1234.ts.net:8443", "ssh://alice@10.0.0.5:2222"]);

    // 4. Valid update_host preserves fallback ports AND updates primary port cleanly.
    let edited = rex
        .update_host(
            &added.id,
            Some("Studio Pro".into()),
            Some("computer".into()),
            Some(vec!["new-primary.tail1234.ts.net:7443".into(), "backup2.tail1234.ts.net:8443".into()]),
        )
        .unwrap();
    assert_eq!(edited.label, "Studio Pro");
    assert_eq!(edited.icon.as_deref(), Some("computer"));
    assert_eq!(edited.host, "new-primary.tail1234.ts.net");
    assert_eq!(edited.port, 7443);
    assert_eq!(edited.endpoints, vec!["backup2.tail1234.ts.net:8443"]);

    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn rex_bridge_lww_sync_propagates_adds_edits_tombstones_and_keeps_local_endpoints_scoped() {
    let root = std::env::temp_dir().join(format!("icebow-rex-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mac_home = root.join("mac");
    let pc_home = root.join("pc");
    std::fs::create_dir_all(&mac_home).unwrap();
    std::fs::create_dir_all(&pc_home).unwrap();

    let mac_shared = Shared::open(&mac_home).unwrap();
    let mac_pairing = Pairing::new(mac_shared.clone());
    let mac_rex = RexBridge::new(mac_shared.clone(), mac_pairing.clone(), mac_pairing.tsnet_supervisor());

    let pc_shared = Shared::open(&pc_home).unwrap();
    let pc_pairing = Pairing::new(pc_shared.clone());
    let pc_rex = RexBridge::new(pc_shared.clone(), pc_pairing.clone(), pc_pairing.tsnet_supervisor());

    // 1. Adding a routable Rex server and a local-only Unix socket server on Mac:
    // only the routable server enters `synced_snapshot()` and syncs to PC.
    let mac_routable = mac_rex
        .add_host_with_options(
            Some("RockyMac".into()),
            "rockymac-rex.taild4099.ts.net".into(),
            None,
            Vec::new(),
            Some("computer".into()),
        )
        .unwrap();
    let _mac_local_only = mac_rex
        .add_host_with_options(Some("LocalSock".into()), "unix:///tmp/mac-only-rex.sock".into(), None, Vec::new(), None)
        .unwrap();
    // Local primary with a routable Tailscale fallback syncs only its routable endpoint.
    let _mac_hybrid = mac_rex
        .add_host_with_options(
            Some("Hybrid".into()),
            "unix:///tmp/hybrid-rex.sock".into(),
            None,
            vec!["hybrid.taild4099.ts.net".into()],
            None,
        )
        .unwrap();

    let mac_snap = mac_rex.synced_snapshot();
    assert!(mac_snap.contains_key("rockymac-rex.taild4099.ts.net:443"));
    assert!(mac_snap.contains_key("hybrid.taild4099.ts.net:443"));
    assert_eq!(mac_snap.len(), 2, "local-only unix:// server must not sync: {mac_snap:?}");

    assert!(pc_rex.apply_synced(&mac_snap).unwrap());
    let pc_statuses = pc_rex.statuses();
    assert_eq!(pc_statuses.len(), 2);
    assert!(pc_statuses.iter().any(|s| s.host == "rockymac-rex.taild4099.ts.net"));
    let pc_hybrid = pc_statuses.iter().find(|s| s.host == "hybrid.taild4099.ts.net").expect("hybrid synced");
    assert!(!pc_hybrid.endpoints.iter().any(|e| e.contains("unix://")));

    // 2. Editing Hybrid's label on PC syncs back to Mac WITHOUT overwriting Mac's local unix:// primary.
    pc_rex.update_host(&pc_hybrid.id, Some("Hybrid Renamed".into()), None, None).unwrap();
    assert!(mac_rex.apply_synced(&pc_rex.synced_snapshot()).unwrap());
    let mac_hybrid_after = mac_rex.statuses().into_iter().find(|s| s.label == "Hybrid Renamed").unwrap();
    assert_eq!(mac_hybrid_after.host, "unix:///tmp/hybrid-rex.sock");
    assert!(mac_hybrid_after.endpoints.iter().any(|e| e == "hybrid.taild4099.ts.net"));

    // 3. Removing `rockymac-rex` on Mac writes a tombstone that deletes it (and its discovered
    // children) on PC when synced.
    let pc_routable = pc_rex.statuses().into_iter().find(|s| s.host == "rockymac-rex.taild4099.ts.net").unwrap();
    pc_rex.apply_discovered_hosts(
        &pc_routable.id,
        &pc_routable.label,
        None,
        &[json!({
            "id": "host:bwg",
            "label": "BWG",
            "endpoints": ["ssh://shibang@66.112.219.194"]
        })],
    );
    assert!(pc_rex.statuses().iter().any(|s| s.label == "BWG"));

    mac_rex.remove_host(&mac_routable.id).unwrap();
    let mac_after_remove = mac_rex.synced_snapshot();
    assert!(mac_after_remove["rockymac-rex.taild4099.ts.net:443"].deleted);
    assert!(pc_rex.apply_synced(&mac_after_remove).unwrap());
    assert!(!pc_rex.statuses().iter().any(|s| s.host == "rockymac-rex.taild4099.ts.net"));
    assert!(!pc_rex.statuses().iter().any(|s| s.label == "BWG"), "discovered children must be pruned on synced delete");

    // 4. Malicious incoming local unix:// or loopback entries in `apply_synced` are ignored.
    let mut bad = BTreeMap::new();
    bad.insert(
        "evil:443".into(),
        icebow_proto::SyncedRexHost {
            updated_ms: u64::MAX / 2,
            label: "Evil".into(),
            host: "unix:///tmp/evil.sock".into(),
            ..Default::default()
        },
    );
    bad.insert(
        "loopback:443".into(),
        icebow_proto::SyncedRexHost {
            updated_ms: u64::MAX / 2,
            label: "Loopback".into(),
            host: "http://127.0.0.1:7297".into(),
            ..Default::default()
        },
    );
    assert!(!pc_rex.apply_synced(&bad).unwrap());
    assert!(!pc_rex.statuses().iter().any(|s| s.label == "Evil" || s.label == "Loopback"));

    let _ = std::fs::remove_dir_all(&root);
}
