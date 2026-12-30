use std::{sync::mpsc, time::Duration};

use super::*;

#[test]
fn choice_for_falls_back_to_host_choice_without_deadlocking() {
    let home = std::env::temp_dir().join(format!("mf-setup-choice-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    Settings::write(&shared, |s| s.set(AGENT, "quill-acp")).unwrap();
    let pairing = Pairing::new(shared.clone());
    let agents = Agents::open(&home, Vec::new());
    let terminals = Arc::new(Terminals::default());
    let setup = Setup::new(
        shared,
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        pairing,
        None,
        agents,
        terminals,
    );

    let (done, heard) = mpsc::channel();
    std::thread::spawn(move || {
        let chosen = setup.choice_for(&SessionId("w999".into()));
        let _ = done.send(chosen);
    });
    let chosen =
        heard.recv_timeout(Duration::from_secs(2)).expect("choice_for deadlocked while falling back to host choice");
    assert_eq!(chosen, "quill-acp");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn github_setting_defaults_on_and_toggles_from_any_screen() {
    let home = std::env::temp_dir().join(format!("mf-setup-github-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let agents = Agents::open(&home, Vec::new());
    let terminals = Arc::new(Terminals::default());
    let setup = Setup::new(
        shared,
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        pairing,
        None,
        agents,
        terminals,
    );

    assert!(setup.github());
    assert!(!setup.settings().github_disabled);

    setup.forges.set(icebow_proto::ForgeKind::Codeberg, "codeberg.org", Some("test-key"), Some("rockyshi")).unwrap();
    let mut gh = icebow_proto::ForgeCliStatus {
        kind: icebow_proto::ForgeKind::GitHub,
        host: "github.com".into(),
        cli: "gh".into(),
        installed: true,
        authenticated: true,
        signed_out: false,
        account: "tacshi".into(),
    };
    setup.note_github(&gh);
    let both = "github.com (tacshi), codeberg.org (rockyshi)";
    let has = Has {
        tools: true,
        git: false,
        antigravity: false,
        handed: Path::new("handed"),
        received: Path::new("received"),
    };
    assert!(setup.settings().instructions.iter().any(|p| p.id == "forges" && p.icebows.contains(both)));
    assert!(setup.told(&has).contains(both));

    setup.set(GITHUB, "false", Screen::Elsewhere).unwrap();
    assert!(setup.forges_line().is_empty());
    assert!(!setup.github());
    assert!(setup.settings().github_disabled);

    setup.set(GITHUB, "true", Screen::Own).unwrap();
    assert!(setup.github());
    assert!(!setup.settings().github_disabled);

    gh.authenticated = false;
    gh.account.clear();
    setup.note_github(&gh);
    assert!(setup.forges_line().contains(both));
    gh.signed_out = true;
    setup.note_github(&gh);
    assert!(!setup.forges_line().contains("github.com"));
    assert!(setup.forges_line().contains("codeberg.org (rockyshi)"));

    assert!(setup.set(GITHUB, "maybe", Screen::Own).is_err());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn guardian_setting_defaults_on_and_requires_own_screen() {
    let home = std::env::temp_dir().join(format!("mf-setup-guardian-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mut updates = shared.listen();
    let pairing = Pairing::new(shared.clone());
    let agents = Agents::open(&home, Vec::new());
    let terminals = Arc::new(Terminals::default());
    let setup = Setup::new(
        shared,
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        pairing,
        None,
        agents,
        terminals,
    );

    assert!(setup.guardian());
    assert!(setup.settings().guardian);

    assert!(setup.set(GUARDIAN, "false", Screen::Elsewhere).is_err());
    assert!(setup.guardian());

    setup.set(GUARDIAN, "false", Screen::Own).unwrap();
    assert!(!setup.guardian());
    assert!(!setup.settings().guardian);
    assert!(matches!(updates.try_recv(), Ok(Change::Settings)));

    setup.set(GUARDIAN, "true", Screen::Own).unwrap();
    assert!(setup.guardian());
    assert!(setup.settings().guardian);
    assert!(matches!(updates.try_recv(), Ok(Change::Settings)));

    assert!(setup.set(GUARDIAN, "maybe", Screen::Own).is_err());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn allow_tunnels_broadcasts_settings_change() {
    let home = std::env::temp_dir().join(format!("mf-setup-tunnels-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mut updates = shared.listen();
    let pairing = Pairing::new(shared.clone());
    let agents = Agents::open(&home, Vec::new());
    let terminals = Arc::new(Terminals::default());
    let setup = Setup::new(
        shared,
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        pairing,
        None,
        agents,
        terminals,
    );

    assert!(!setup.allow_tunnels());
    setup.set(ALLOW_TUNNELS, "true", Screen::Own).unwrap();
    assert!(setup.allow_tunnels());
    assert!(matches!(updates.try_recv(), Ok(Change::Settings)));

    setup.set(ALLOW_TUNNELS, "false", Screen::Own).unwrap();
    assert!(!setup.allow_tunnels());
    assert!(matches!(updates.try_recv(), Ok(Change::Settings)));

    assert!(setup.set(ALLOW_TUNNELS, "true", Screen::Elsewhere).is_err());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn machine_info_and_note_flow_into_settings_and_prompt() {
    let home = std::env::temp_dir().join(format!("mf-setup-machine-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let pairing = Pairing::new(shared.clone());
    let agents = Agents::open(&home, Vec::new());
    let terminals = Arc::new(Terminals::default());
    let setup = Setup::new(
        shared,
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        pairing,
        None,
        agents,
        terminals,
    );

    let initial = setup.settings();
    assert!(!initial.machine.os_version.is_empty());
    assert!(!initial.machine.arch.is_empty());
    assert!(initial.machine.cores > 0);
    assert!(initial.machine.note.is_empty());

    setup.set(MACHINE_NOTE, "  CUDA\nworkstation  ", Screen::Elsewhere).unwrap();
    let updated = setup.settings();
    assert_eq!(updated.machine.note, "CUDA workstation");
    assert!(updated.instructions.iter().any(|p| p.id == "machine" && p.icebows.contains("note: CUDA workstation")));

    let has = Has {
        tools: true,
        git: false,
        antigravity: false,
        handed: Path::new("/icebow/handed/w1"),
        received: Path::new("/icebow/received/w1"),
    };
    let prompt = setup.told(&has);
    assert!(prompt.contains("This computer:") && prompt.contains("note: CUDA workstation"), "{prompt}");

    assert!(setup.set(MACHINE_NOTE, &"x".repeat(201), Screen::Own).is_err());

    setup.set(MACHINE_NOTE, "", Screen::Own).unwrap();
    assert!(setup.settings().machine.note.is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn proxy_settings_persist_validate_broadcast_and_require_own_screen() {
    let home = std::env::temp_dir().join(format!("mf-setup-proxy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let mut updates = shared.listen();
    let pairing = Pairing::new(shared.clone());
    let agents = Agents::open(&home, Vec::new());
    let terminals = Arc::new(Terminals::default());
    let setup = Setup::new(
        shared,
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        pairing,
        None,
        agents,
        terminals,
    );

    assert_eq!(setup.settings().proxy, ProxySettings::default());

    // Remote screens cannot change host proxy settings.
    assert!(setup.set(PROXY, "none", Screen::Elsewhere).is_err());

    // Custom proxy JSON sets mode, normalizes URL and no_proxy, and broadcasts Change::Settings.
    let payload = serde_json::to_string(&ProxySettings {
        mode: ProxyMode::Custom,
        url: "127.0.0.1:7890".into(),
        no_proxy: "localhost; .corp.local".into(),
    })
    .unwrap();
    setup.set(PROXY, &payload, Screen::Own).unwrap();
    assert_eq!(
        setup.settings().proxy,
        ProxySettings {
            mode: ProxyMode::Custom,
            url: "http://127.0.0.1:7890".into(),
            no_proxy: "localhost,.corp.local".into(),
        }
    );
    assert!(matches!(updates.try_recv(), Ok(Change::Settings)));

    // Switching to No proxy preserves saved URL and no_proxy for later reuse.
    setup.set(PROXY, "none", Screen::Own).unwrap();
    assert_eq!(setup.settings().proxy.mode, ProxyMode::None);
    assert_eq!(setup.settings().proxy.url, "http://127.0.0.1:7890");
    assert!(matches!(updates.try_recv(), Ok(Change::Settings)));

    // Invalid custom proxy URL is rejected.
    let bad = serde_json::to_string(&ProxySettings {
        mode: ProxyMode::Custom,
        url: "ftp://bad:21".into(),
        no_proxy: String::new(),
    })
    .unwrap();
    assert!(setup.set(PROXY, &bad, Screen::Own).is_err());

    // Restore global proxy state back to default so other tests aren't affected.
    setup.set(PROXY, "system", Screen::Own).unwrap();
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn merge_kept_options_preserves_cached_model_on_partial_update_and_replaces_when_present() {
    let opt = |id: &str, cat: &str, current: &str| AgentOption {
        id: id.into(),
        name: id.into(),
        about: String::new(),
        category: cat.into(),
        choices: vec![icebow_proto::OptionChoice { value: current.into(), name: current.into(), about: String::new() }],
        current: current.into(),
        chosen: String::new(),
    };
    let existing = vec![
        opt("model", "model", "gemini-4-neon"),
        opt("thought_level", "thought_level", "high"),
        opt("mode", "mode", "default"),
    ];

    // A degraded payload with only `mode` preserves cached `model` and `thought_level`.
    let partial = merge_kept_options(existing.clone(), &[opt("mode", "mode", "auto")]);
    let ids: Vec<&str> = partial.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, vec!["model", "thought_level", "mode"]);
    assert_eq!(partial[2].current, "auto");

    // A degraded model-less payload whose mode list dropped `auto` (e.g. region/network failure)
    // preserves the fuller cached mode choices instead of removing `auto`.
    let mode_opt = |values: &[&str], current: &str| AgentOption {
        id: "mode".into(),
        name: "Mode".into(),
        about: String::new(),
        category: "mode".into(),
        choices: values
            .iter()
            .map(|v| icebow_proto::OptionChoice { value: (*v).into(), name: (*v).into(), about: String::new() })
            .collect(),
        current: current.into(),
        chosen: String::new(),
    };
    let with_auto = vec![
        opt("model", "model", "gemini-4-neon"),
        opt("thought_level", "thought_level", "high"),
        mode_opt(&["default", "accept-edits", "auto", "plan"], "auto"),
    ];
    let degraded = merge_kept_options(with_auto, &[mode_opt(&["default", "accept-edits", "plan"], "default")]);
    let mode_values: Vec<&str> = degraded[2].choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(mode_values, vec!["default", "accept-edits", "auto", "plan"]);
    assert_eq!(degraded[2].current, "default");

    // A full payload that includes `model` replaces the list so model-specific options stay exact.
    let full = merge_kept_options(existing, &[opt("model", "model", "orchestrator"), opt("mode", "mode", "auto")]);
    let ids: Vec<&str> = full.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, vec!["model", "mode"]);
}

#[test]
fn merge_live_options_preserves_host_defaults_when_a_session_switches_mode_or_model() {
    let opt = |id: &str, cat: &str, values: &[&str], current: &str| AgentOption {
        id: id.into(),
        name: id.into(),
        about: String::new(),
        category: cat.into(),
        choices: values
            .iter()
            .map(|v| icebow_proto::OptionChoice { value: (*v).into(), name: (*v).into(), about: String::new() })
            .collect(),
        current: current.into(),
        chosen: String::new(),
    };
    let existing = vec![
        opt("model", "model", &["gemini-4-neon", "claude-opus-5-5"], "gemini-4-neon"),
        opt("mode", "mode", &["default", "accept-edits", "auto", "plan"], "default"),
    ];

    // A live session switching to `auto` mode and another model must not overwrite the host's
    // fresh-session `current` defaults (otherwise Settings and new sessions display `Auto` while
    // new ACP sessions still start in `default`).
    let live = vec![
        opt("model", "model", &["gemini-4-neon", "claude-opus-5-5"], "claude-opus-5-5"),
        opt("mode", "mode", &["default", "accept-edits", "auto", "plan"], "auto"),
    ];
    let merged = merge_live_options(existing.clone(), &live);
    assert_eq!(merged[0].current, "gemini-4-neon");
    assert_eq!(merged[1].current, "default");

    // When the previous default is no longer offered at all, adopt the incoming valid `current`.
    let renamed =
        vec![opt("model", "model", &["gemini-5-neon"], "gemini-5-neon"), opt("mode", "mode", &["ask", "auto"], "ask")];
    let merged = merge_live_options(existing, &renamed);
    assert_eq!(merged[0].current, "gemini-5-neon");
    assert_eq!(merged[1].current, "ask");

    // A live session running a model with fewer effort levels (or none, e.g. Orchestrator) must
    // not strip `xhigh` or drop `thought_level` from the host's cached options.
    let with_xhigh = vec![
        opt("model", "model", &["gemini-4-neon", "gemini-4-carbon", "gemini-pro-orchestrator-neon"], "gemini-4-neon"),
        opt("thought_level", "thought_level", &["low", "medium", "high", "xhigh"], "high"),
    ];
    let narrower_model = vec![
        opt("model", "model", &["gemini-4-neon", "gemini-4-carbon", "gemini-pro-orchestrator-neon"], "gemini-4-carbon"),
        opt("thought_level", "thought_level", &["low", "medium", "high"], "medium"),
    ];
    let merged = merge_live_options(with_xhigh.clone(), &narrower_model);
    let effort_vals: Vec<&str> = merged[1].choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(effort_vals, vec!["low", "medium", "high", "xhigh"]);
    assert_eq!(merged[1].current, "high");

    let no_effort_model = vec![opt(
        "model",
        "model",
        &["gemini-4-neon", "gemini-4-carbon", "gemini-pro-orchestrator-neon"],
        "gemini-pro-orchestrator-neon",
    )];
    let merged = merge_live_options(with_xhigh, &no_effort_model);
    assert!(merged.iter().any(|o| o.id == "thought_level" && o.choices.len() == 4));

    // When a newly updated agent adds `xhigh` on the same default model, merge_live_options adopts it.
    let without_xhigh = vec![
        opt("model", "model", &["gemini-4-neon", "gemini-4-carbon"], "gemini-4-neon"),
        opt("thought_level", "thought_level", &["low", "medium", "high"], "high"),
    ];
    let upgraded = vec![
        opt("model", "model", &["gemini-4-neon", "gemini-4-carbon"], "gemini-4-neon"),
        opt("thought_level", "thought_level", &["low", "medium", "high", "xhigh"], "high"),
    ];
    let merged = merge_live_options(without_xhigh, &upgraded);
    let effort_vals: Vec<&str> = merged[1].choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(effort_vals, vec!["low", "medium", "high", "xhigh"]);

    // Conversely, when the default model does not support `xhigh`, a live session running a wider
    // model must not leak `xhigh` into the default model's cached effort options.
    let carbon_default = vec![
        opt("model", "model", &["gemini-4-neon", "gemini-4-carbon"], "gemini-4-carbon"),
        opt("thought_level", "thought_level", &["low", "medium", "high"], "medium"),
    ];
    let live_neon = vec![
        opt("model", "model", &["gemini-4-neon", "gemini-4-carbon"], "gemini-4-neon"),
        opt("thought_level", "thought_level", &["low", "medium", "high", "xhigh"], "high"),
    ];
    let merged = merge_live_options(carbon_default, &live_neon);
    let effort_vals: Vec<&str> =
        merged.iter().find(|o| o.id == "thought_level").unwrap().choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(effort_vals, vec!["low", "medium", "high"]);
    assert_eq!(merged.iter().find(|o| o.id == "thought_level").unwrap().current, "medium");
}

#[test]
fn rex_line_lists_enabled_hosts_with_their_state() {
    let host = |label: &str, enabled: bool, state: icebow_proto::RexHostState, sessions: usize, blocked: usize| {
        icebow_proto::RexHostStatus {
            id: label.to_ascii_lowercase(),
            label: label.into(),
            host: format!("{}.tail.ts.net", label.to_ascii_lowercase()),
            port: 443,
            enabled,
            notify_blocked: true,
            state,
            client_label: Some("icebow".into()),
            client_id: None,
            session_count: sessions,
            blocked_count: blocked,
            error: None,
            ..Default::default()
        }
    };
    assert_eq!(Setup::rex_line_of(&[]), "");
    assert_eq!(Setup::rex_line_of(&[host("Paused", false, icebow_proto::RexHostState::Connected, 2, 0)]), "");
    let disconnected_only =
        Setup::rex_line_of(&[host("Offline", true, icebow_proto::RexHostState::Disconnected, 0, 0)]);
    assert_eq!(disconnected_only, "Offline (disconnected).");
    let line = Setup::rex_line_of(&[
        host("Paused", false, icebow_proto::RexHostState::Connected, 2, 0),
        host("LinuxBox", true, icebow_proto::RexHostState::Connected, 3, 1),
        host("IdleBox", true, icebow_proto::RexHostState::Connected, 0, 0),
        host("Booting", true, icebow_proto::RexHostState::Connecting, 0, 0),
        host("Broken", true, icebow_proto::RexHostState::Error, 0, 0),
    ]);
    assert_eq!(line, "LinuxBox (3 sessions, 1 blocked), IdleBox (no sessions), Booting (connecting), Broken (error).");
}

#[test]
fn forges_line_lists_connected_hosts_with_their_accounts() {
    let on = |host: &str, account: &str| icebow_proto::ForgeConnectionSummary {
        kind: icebow_proto::ForgeKind::Codeberg,
        host: host.into(),
        configured: true,
        account: account.into(),
        secret_version: 0,
    };
    assert_eq!(Setup::forges_line_of(&[]), "");
    let line = Setup::forges_line_of(&[on("codeberg.org", "rockyshi"), on("git.home.lan", "")]);
    assert!(line.starts_with("codeberg.org (rockyshi), git.home.lan. ") && line.contains("`forge`"), "{line}");
}

#[test]
fn a_profile_with_its_own_environment_or_command_has_no_part_in_its_agents_quota() {
    let home = std::env::temp_dir().join(format!("icebow-setup-profile-quota-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let profiles = serde_json::json!({ "profiles": {
        "focused": { "extends": "agy", "auto_compact_window": 200_000 },
        "other-account": { "extends": "agy", "env": { "GEMINI_API_KEY": "key" } },
        "other-folder": { "extends": "agy", "args": ["--app-data-dir", "elsewhere"] }
    }});
    std::fs::write(home.join("profiles.json"), profiles.to_string()).unwrap();
    let shared = Shared::open(&home).unwrap();
    let program = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    let known = agent::KnownAgent {
        id: "agy".into(),
        name: "Antigravity".into(),
        command: vec![program, "acp".into()],
        found: true,
        listed: None,
    };
    let setup = Setup::new(
        shared.clone(),
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        Pairing::new(shared),
        None,
        Agents::open(&home, vec![known]),
        Arc::new(Terminals::default()),
    );
    assert_eq!(setup.known_id("agy").as_deref(), Some("agy"));
    assert_eq!(setup.known_id("focused").as_deref(), Some("agy"));
    assert_eq!(setup.known_id("other-account"), None);
    assert_eq!(setup.known_id("other-folder"), None);
    drop(setup);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn pinned_spells_sync_normalizes_persists_and_clears() {
    let home = std::env::temp_dir().join(format!("icebow-setup-pinned-spells-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let open_setup = || {
        let shared = Shared::open(&home).unwrap();
        Setup::new(
            shared.clone(),
            ForgeConnectors::open(&home).unwrap(),
            HostConnectors::open(&home).unwrap(),
            Pairing::new(shared),
            None,
            Agents::open(&home, Vec::new()),
            Arc::new(Terminals::default()),
        )
    };

    let setup = open_setup();
    assert!(setup.shared_config().pinned_spells.items.is_empty());

    let incoming = SharedConfig {
        pinned_spells: SyncedStringList {
            updated_ms: 5_000,
            items: vec![
                "/review".into(),
                "REVIEW".into(),
                "artifact".into(),
                "linear-triage".into(),
                "test".into(),
                "fourth-dropped".into(),
            ],
        },
        ..SharedConfig::default()
    };
    setup.sync_config(&incoming).unwrap();
    let saved = setup.shared_config().pinned_spells;
    assert_eq!(saved.updated_ms, 5_000);
    assert_eq!(saved.items, vec!["review", "linear-triage", "test"]);

    // Survives reopen from SQLite settings.
    drop(setup);
    let reopened = open_setup();
    assert_eq!(reopened.shared_config().pinned_spells, saved);

    // Clearing with a newer timestamp removes all stored pins.
    let cleared = SharedConfig {
        pinned_spells: SyncedStringList { updated_ms: 6_000, items: Vec::new() },
        ..SharedConfig::default()
    };
    reopened.sync_config(&cleared).unwrap();
    assert!(reopened.shared_config().pinned_spells.items.is_empty());
    assert_eq!(reopened.shared_config().pinned_spells.updated_ms, 6_000);

    drop(reopened);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn team_access_persists_annotates_providers_line_and_syncs_lww() {
    let home = std::env::temp_dir().join(format!("icebow-setup-team-access-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let program = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    let open_setup = || {
        let shared = Shared::open(&home).unwrap();
        let known = vec![
            agent::KnownAgent {
                id: "claude-agent-acp".into(),
                name: "Claude Code".into(),
                command: vec![program.clone(), "acp".into()],
                found: true,
                listed: None,
            },
            agent::KnownAgent {
                id: "codex-acp".into(),
                name: "Codex".into(),
                command: vec![program.clone(), "acp".into()],
                found: true,
                listed: None,
            },
        ];
        Setup::new(
            shared.clone(),
            ForgeConnectors::open(&home).unwrap(),
            HostConnectors::open(&home).unwrap(),
            Pairing::new(shared),
            None,
            Agents::open(&home, known),
            Arc::new(Terminals::default()),
        )
    };

    let setup = open_setup();
    setup.set("team-access:codex-acp", "manual_only", Screen::Elsewhere).unwrap();
    setup.set("team-access:claude-agent-acp", "ask", Screen::Own).unwrap();
    assert_eq!(setup.team_access_of("codex-acp"), icebow_proto::AgentTeamAccess::ManualOnly);
    assert_eq!(setup.team_access_of("claude-agent-acp"), icebow_proto::AgentTeamAccess::Ask);

    let settings = setup.settings();
    let codex = settings.agents.iter().find(|a| a.id == "codex-acp").unwrap();
    assert_eq!(codex.team_access, icebow_proto::AgentTeamAccess::ManualOnly);
    let line = setup.providers_line();
    assert!(line.contains("Codex (@codex, id: codex-acp, manual only)"), "{line}");
    assert!(line.contains("Claude Code (@claude, id: claude-agent-acp, asks first)"), "{line}");

    // Syncing a newer `allowed` timestamp resets `codex-acp` and survives reopen.
    let prev_ts = setup.shared_config().agents.team_access["codex-acp"].updated_ms;
    let mut incoming = SharedConfig::default();
    incoming
        .agents
        .team_access
        .insert("codex-acp".into(), SyncedText { updated_ms: prev_ts + 1_000, text: "allowed".into() });
    setup.sync_config(&incoming).unwrap();
    assert_eq!(setup.team_access_of("codex-acp"), icebow_proto::AgentTeamAccess::Allowed);

    drop(setup);
    let reopened = open_setup();
    assert_eq!(reopened.team_access_of("codex-acp"), icebow_proto::AgentTeamAccess::Allowed);
    assert_eq!(reopened.team_access_of("claude-agent-acp"), icebow_proto::AgentTeamAccess::Ask);
    assert_eq!(reopened.shared_config().agents.team_access["codex-acp"].text, "allowed");

    drop(reopened);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn agent_disabled_toggles_offer_and_broadcasts_settings_change() {
    let home = std::env::temp_dir().join(format!("icebow-setup-agent-disabled-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let program = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    let shared = Shared::open(&home).unwrap();
    let mut updates = shared.listen();
    let known = vec![agent::KnownAgent {
        id: "qwen".into(),
        name: "Qwen Code".into(),
        command: vec![program, "--acp".into()],
        found: true,
        listed: None,
    }];
    let setup = Setup::new(
        shared.clone(),
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        Pairing::new(shared),
        None,
        Agents::open(&home, known),
        Arc::new(Terminals::default()),
    );

    setup.set("agent-disabled:qwen", "true", Screen::Elsewhere).unwrap();
    assert!(setup.settings().agents.iter().find(|a| a.id == "qwen").unwrap().disabled);
    assert!(matches!(updates.try_recv(), Ok(Change::Settings)));

    setup.set("agent-disabled:qwen", "false", Screen::Elsewhere).unwrap();
    assert!(!setup.settings().agents.iter().find(|a| a.id == "qwen").unwrap().disabled);
    assert!(matches!(updates.try_recv(), Ok(Change::Settings)));

    drop(setup);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn antigravity_is_known_by_what_was_picked_wherever_its_program_is_and_in_a_written_command() {
    let home = std::env::temp_dir().join(format!("icebow-setup-antigravity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let profiles = serde_json::json!({ "profiles": {
        "focused": { "extends": "agy", "env": { "GEMINI_API_KEY": "key" } },
        "written": { "command": ["/opt/google/agy", "acp"] },
        "other": { "command": ["/opt/quill/quill-acp"] }
    }});
    std::fs::write(home.join("profiles.json"), profiles.to_string()).unwrap();
    let shared = Shared::open(&home).unwrap();
    let program = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    let known = |id: &str, name: &str| agent::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec![program.clone(), "acp".into()],
        found: true,
        listed: None,
    };
    let setup = Setup::new(
        shared.clone(),
        ForgeConnectors::open(&home).unwrap(),
        HostConnectors::open(&home).unwrap(),
        Pairing::new(shared.clone()),
        None,
        Agents::open(&home, vec![known("agy", "Antigravity"), known("quill-acp", "Quill")]),
        Arc::new(Terminals::default()),
    );
    let session = SessionId("w999".into());
    let runs = |choice: &str, command: &str| {
        Settings::write(&shared, |s| {
            s.set(AGENT, choice)?;
            s.set(COMMAND, command)
        })
        .unwrap();
        let (_, command) = setup.taking_for(&session).unwrap();
        setup.runs_antigravity(&session, &command)
    };
    assert!(runs("agy", "") && runs("focused", "") && runs("written", ""));
    assert!(!runs("quill-acp", "") && !runs("other", ""));
    assert!(runs(AGENT_CUSTOM, "env GEMINI_API_KEY=key /opt/google/agy acp"));
    assert!(!runs(AGENT_CUSTOM, "/Users/agyeman/bin/quill-acp"));
    drop(setup);
    let _ = std::fs::remove_dir_all(&home);
}
