use super::*;

#[test]
fn plugin_id_and_tool_validation() {
    assert!(valid_plugin_id("preview-tunnel"));
    assert!(valid_plugin_id("sqlite_viewer"));
    assert!(!valid_plugin_id("agent"));
    assert!(!valid_plugin_id("icebow"));
    assert!(!valid_plugin_id("data"));
    assert!(!valid_plugin_id("secrets"));
    assert!(!valid_plugin_id("installed"));
    assert!(!valid_plugin_id("bad__id"));
    assert!(!valid_plugin_id("trailing_"));
    assert!(!valid_plugin_id("1starts-digit"));
    assert!(!valid_plugin_id("UpperCase"));

    let encoded = encode_plugin_tool_name("preview-tunnel", "open_url").unwrap();
    assert_eq!(encoded, "plugin_preview-tunnel__open_url");
    assert_eq!(decode_plugin_tool_name(&encoded), Some(("preview-tunnel", "open_url")));
    assert_eq!(decode_plugin_tool_name("start_session"), None);
    assert_eq!(decode_plugin_tool_name("plugin_agent__open"), None);
    assert_eq!(decode_plugin_tool_name("plugin_trailing___open"), None);

    assert!(valid_source_item_id("ENG-412"));
    assert!(valid_source_item_id("docs/auth-v2"));
    assert!(!valid_source_item_id("a)b"));
    assert!(!valid_source_item_id("a[b]"));
    assert!(!valid_source_item_id("../secret"));
    assert!(!valid_source_item_id(""));

    let tier: PluginTier = serde_json::from_str("\"wasm_future\"").unwrap();
    assert_eq!(tier, PluginTier::Unknown);
    let kind: PluginConfigKind = serde_json::from_str("\"slider\"").unwrap();
    assert_eq!(kind, PluginConfigKind::Unknown);
    let agent_model_kind: PluginConfigKind = serde_json::from_str("\"agent_model\"").unwrap();
    assert_eq!(agent_model_kind, PluginConfigKind::AgentModel);
    assert_eq!(serde_json::to_string(&PluginConfigKind::AgentModel).unwrap(), "\"agent_model\"");

    let parsed = PluginAgentModel::from_value(&serde_json::json!({
        "agent": " claude-agent-acp ",
        "model": " sonnet ",
        "effort": " high "
    }))
    .unwrap();
    assert_eq!(parsed.agent, "claude-agent-acp");
    assert_eq!(parsed.model, "sonnet");
    assert_eq!(parsed.effort, "high");
    assert_eq!(
        parsed.to_value(),
        serde_json::json!({ "agent": "claude-agent-acp", "model": "sonnet", "effort": "high" })
    );
    let auto_cleared = PluginAgentModel::from_value(&serde_json::json!({
        "agent": "auto",
        "model": "sonnet",
        "effort": "high"
    }))
    .unwrap();
    assert!(auto_cleared.is_empty());
    assert_eq!(auto_cleared.to_value(), serde_json::json!({}));
    assert!(PluginAgentModel::from_value(&serde_json::json!("bad")).is_none());
    let tone: PluginCardTone = serde_json::from_str("\"purple\"").unwrap();
    assert_eq!(tone, PluginCardTone::Unknown);

    let icon: PluginIcon = serde_json::from_str("\"mail\"").unwrap();
    assert_eq!(icon, PluginIcon::Mail);
    let fallback: PluginIcon = serde_json::from_str("\"future_icon\"").unwrap();
    assert_eq!(fallback, PluginIcon::Plug);

    let badge = PluginDockBadge { count: Some(120), dot: false, tone: PluginDockBadgeTone::Attention };
    assert_eq!(badge.label().as_deref(), Some("99+"));
    let dot_badge = PluginDockBadge { count: None, dot: true, tone: PluginDockBadgeTone::Live };
    assert_eq!(dot_badge.label().as_deref(), Some(""));
    assert!(PluginDockBadge::default().is_empty());

    let dock_item = PluginDockItem {
        plugin: "gmail".into(),
        id: "inbox".into(),
        label: "Gmail".into(),
        icon: PluginIcon::Mail,
        canvas: "inbox".into(),
        badge: Some(badge),
    };
    assert_eq!(dock_item.key(), "gmail:inbox");
    let encoded = serde_json::to_string(&dock_item).unwrap();
    let decoded: PluginDockItem = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, dock_item);

    let approval: PluginToolApproval = serde_json::from_str("\"always\"").unwrap();
    assert_eq!(approval, PluginToolApproval::Always);
    let unknown_approval: PluginToolApproval = serde_json::from_str("\"biometric\"").unwrap();
    assert_eq!(unknown_approval, PluginToolApproval::Unknown);

    let conn = ConnectorAccountSummary {
        id: "google:work@acme.com".into(),
        provider: "google".into(),
        label: "work@acme.com".into(),
        scopes: vec!["https://www.googleapis.com/auth/calendar.readonly".into()],
        scope_warnings: Vec::new(),
        status: ConnectorStatus::Connected,
        credential: ConnectorCredential::OAuth,
        expires_at_ms: 1_800_000_000_000,
        secret_version: 1,
    };
    let decoded_conn: ConnectorAccountSummary = serde_json::from_str(&serde_json::to_string(&conn).unwrap()).unwrap();
    assert_eq!(decoded_conn, conn);

    let notice_post = PluginNoticeCommand::Post {
        plugin: "linear".into(),
        id: "eng-41".into(),
        title: "Linear \u{00b7} ENG-41".into(),
        body: "Assigned to you.".into(),
        session: Some(crate::SessionId("w4".into())),
    };
    let encoded_notice = serde_json::to_value(&notice_post).unwrap();
    assert_eq!(encoded_notice["action"], "post");
    assert_eq!(serde_json::from_value::<PluginNoticeCommand>(encoded_notice).unwrap(), notice_post);
    let notice_clear = PluginNoticeCommand::Clear { plugin: "linear".into(), id: "eng-41".into() };
    assert_eq!(
        serde_json::from_value::<PluginNoticeCommand>(serde_json::to_value(&notice_clear).unwrap()).unwrap(),
        notice_clear
    );
    assert_eq!(
        serde_json::from_str::<PluginNoticeCommand>(r#"{"action":"snooze","id":"x"}"#).unwrap(),
        PluginNoticeCommand::Unknown
    );
    let legacy_summary: PluginSummary = serde_json::from_value(serde_json::json!({
        "id": "linear",
        "name": "Linear",
        "version": "1.0.0",
        "enabled": true
    }))
    .unwrap();
    assert!(legacy_summary.notices_enabled, "older host payloads default notices_enabled to true");

    let play_cmd = PluginHapticCommand::Play {
        plugin: "demo".into(),
        request: HapticPlayRequest {
            target: HapticTarget::All,
            style: Some("drive".into()),
            intensity: Some(1.5),
            sharpness: Some(-0.2),
            duration_ms: Some(99_999),
            ..HapticPlayRequest::default()
        }
        .sanitized(),
        controller_handled_on_host: true,
    };
    let wire = serde_json::to_string(&play_cmd).unwrap();
    let decoded_cmd: PluginHapticCommand = serde_json::from_str(&wire).unwrap();
    assert_eq!(decoded_cmd, play_cmd);
    let PluginHapticCommand::Play { request, .. } = decoded_cmd else { unreachable!() };
    assert_eq!(request.intensity, Some(1.0));
    assert_eq!(request.sharpness, Some(0.0));
    assert_eq!(request.duration_ms, Some(MAX_HAPTIC_DURATION_MS));
    assert_eq!(request.resolved_events().len(), 5);

    // Multi-event custom timeline sorts by `at_ms` and preserves arbitrary event kinds.
    let heartbeat = HapticPlayRequest {
        events: vec![
            HapticEvent {
                kind: HapticEventKind::Transient,
                at_ms: 140,
                intensity: Some(0.55),
                sharpness: Some(0.2),
                ..HapticEvent::default()
            },
            HapticEvent {
                kind: HapticEventKind::Transient,
                at_ms: 0,
                intensity: Some(0.9),
                sharpness: Some(0.3),
                ..HapticEvent::default()
            },
        ],
        ..HapticPlayRequest::default()
    }
    .resolved_events();
    assert_eq!(heartbeat.len(), 2);
    assert_eq!(heartbeat[0].at_ms, 0);
    assert_eq!(heartbeat[1].at_ms, 140);

    let zones_req = HapticTriggerRequest {
        side: HapticTriggerSide::Right,
        mode: HapticTriggerMode::Zones,
        zone_strengths: vec![0.0, 0.2, 0.8, 0.2, 0.0, 0.0, 0.0, 0.9, 1.0, 1.0, 0.5],
        ..HapticTriggerRequest::default()
    }
    .sanitized();
    assert_eq!(zones_req.zone_strengths.len(), 10);
}

#[test]
fn action_and_draft_wire_types_round_trip_and_stay_backwards_compatible() {
    // Older hosts omit `gives`; older apps deserialize `PluginCommandGives::Prompt`.
    let legacy_cmd: PluginCommandSpec =
        serde_json::from_str(r#"{"plugin":"demo","name":"triage","description":"Triage"}"#).unwrap();
    assert_eq!(legacy_cmd.gives, PluginCommandGives::Prompt);
    let wire_prompt = serde_json::to_string(&legacy_cmd).unwrap();
    assert!(!wire_prompt.contains("gives"), "default prompt mode is omitted on the wire");

    let draft_cmd = PluginCommandSpec {
        plugin: "demo".into(),
        name: "standup".into(),
        description: "Draft standup".into(),
        hint: String::new(),
        gives: PluginCommandGives::Draft,
    };
    let decoded_draft: PluginCommandSpec = serde_json::from_str(&serde_json::to_string(&draft_cmd).unwrap()).unwrap();
    assert_eq!(decoded_draft, draft_cmd);
    assert_eq!(serde_json::from_str::<PluginCommandGives>("\"future\"").unwrap(), PluginCommandGives::Unknown);
    assert_eq!(serde_json::from_str::<PluginActionTarget>("\"future\"").unwrap(), PluginActionTarget::Unknown);

    let spec = PluginActionSpec {
        plugin: "reader".into(),
        id: "read".into(),
        label: "Read aloud".into(),
        icon: PluginIcon::Sparkles,
        on: vec![PluginActionTarget::Reply, PluginActionTarget::Selection],
    };
    let decoded_spec: PluginActionSpec = serde_json::from_str(&serde_json::to_string(&spec).unwrap()).unwrap();
    assert_eq!(decoded_spec, spec);

    let item = PluginActionItem::Selection {
        session: crate::SessionId("w-abc123".into()),
        text: "hello".into(),
        path: Some("src/lib.rs".into()),
    };
    let wire_item = serde_json::to_string(&item).unwrap();
    assert!(wire_item.contains("\"on\":\"selection\""));
    let decoded_item: PluginActionItem = serde_json::from_str(&wire_item).unwrap();
    assert_eq!(decoded_item, item);
    assert_eq!(decoded_item.target(), PluginActionTarget::Selection);

    let ok_ans: PluginActionAnswer = serde_json::from_str("{}").unwrap();
    assert_eq!(ok_ans, PluginActionAnswer::default());
    let say_ans: PluginActionAnswer = serde_json::from_str(r#"{"say":"Added to ENG-41"}"#).unwrap();
    assert_eq!(say_ans.say.as_deref(), Some("Added to ENG-41"));
}

#[test]
fn plugin_network_access_wire_backward_and_forward_compatible() {
    // Older host omitting `network` deserializes cleanly to `None`.
    let older: PluginSummary = serde_json::from_value(serde_json::json!({
        "id": "linear",
        "name": "Linear",
        "version": "0.1.0",
        "enabled": true
    }))
    .unwrap();
    assert_eq!(older.network, None);

    // Newer host variant unknown to an older app deserializes to `Unknown`.
    let future: PluginSummary = serde_json::from_value(serde_json::json!({
        "id": "future",
        "name": "Future",
        "version": "0.1.0",
        "enabled": true,
        "network": { "kind": "mesh_only", "peers": ["a"] }
    }))
    .unwrap();
    assert_eq!(future.network, Some(PluginNetworkAccess::Unknown));

    // Round-trip all known variants.
    for access in [
        PluginNetworkAccess::None,
        PluginNetworkAccess::Any,
        PluginNetworkAccess::Servers {
            servers: vec!["api.atlassian.com".into()],
            config_servers: vec![
                PluginConfigServer {
                    key: "site_url".into(),
                    label: "Site URL".into(),
                    server: "acme.atlassian.net".into(),
                },
                PluginConfigServer { key: "backup".into(), label: "Backup".into(), server: String::new() },
            ],
        },
    ] {
        let encoded = serde_json::to_string(&access).unwrap();
        let decoded: PluginNetworkAccess = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, access);
    }
}

#[test]
fn plugin_webhook_wire_types_stay_backward_and_forward_compatible() {
    let older: PluginSummary = serde_json::from_value(serde_json::json!({
        "id": "linear",
        "name": "Linear",
        "version": "0.1.0",
        "enabled": true
    }))
    .unwrap();
    assert!(older.webhooks.is_empty());
    assert_eq!(older.webhook_status, None);
    assert_eq!(older.webhook_inbox_version, 0);

    for (raw, expected) in [
        ("\"waiting_for_keys\"", PluginWebhookState::WaitingForKeys),
        ("\"keys_unreadable\"", PluginWebhookState::KeysUnreadable),
        ("\"future_state\"", PluginWebhookState::Unknown),
    ] {
        assert_eq!(serde_json::from_str::<PluginWebhookState>(raw).unwrap(), expected);
    }
    assert_eq!(
        serde_json::from_str::<PluginWebhookVerifyKind>("\"future\"").unwrap(),
        PluginWebhookVerifyKind::Unknown
    );

    let entry = WebhookInboxSecretEntry { plugin: "linear".into(), secret_version: 2, value: "super-secret".into() };
    let debug = format!("{entry:?}");
    assert!(!debug.contains("super-secret"));
    assert!(debug.contains("<redacted>"));
}
