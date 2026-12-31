mod polish;
mod remote_nav;
mod schedules;
mod shortcuts;
mod webhooks;

use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentModelChoice, AgentOffer, AgentSource, AgentTeamAccess, EmbeddedTailscaleState,
    EmbeddedTailscaleStatus, HostSettings, Permissions, ProxyMode, ProxySettings, RexHostState, RexHostStatus,
    SyncedText, TailscalePeer, TailscaleStatus,
};
use nsh_core::{platform::Os, prelude::*};

use super::{
    about::read_log_tail,
    agents::{
        account_actions, add_to_order, agent_rows, custom_agent_row, is_configured_agent, move_in_order,
        remove_from_order, resolved_failover_order,
    },
    app::stop_hosting_warning,
    host_sidebar_detail,
    network::{
        embedded_tailscale_status_line, normalize_relay_domain, own_relay_panel, proxy_about, proxy_controls,
        proxy_status, reach_way_chosen, reach_ways, relay_setup_command, rex_host_compact_status, rex_peer_suggestions,
        rex_section_visible, tailscale_says,
    },
    paired::computer_state,
    permissions::allowances_of,
    teams::{TeamProvider, fleet_providers_of, model_choice, provider_access_row},
};
use crate::ui::{StatusPillTone, grouped_here, row_button, setting};

fn offered(name: &str, found: bool) -> AgentOffer {
    AgentOffer { id: format!("{}-acp", name.to_lowercase()), name: name.to_owned(), found, ..AgentOffer::default() }
}

fn agent_offer(id: &str, name: &str, found: bool, disabled: bool) -> AgentOffer {
    AgentOffer { id: id.to_owned(), name: name.to_owned(), found, disabled, ..AgentOffer::default() }
}

fn rows(settings: &HostSettings, changes: bool) -> Vec<(String, String, bool, String)> {
    let rows = agent_rows(settings, changes).into_iter();
    rows.map(|row| (row.name.to_string(), row.says.to_string(), row.usual, row.act.to_string())).collect()
}

#[test]
fn each_agent_says_where_it_comes_from_and_who_it_is_signed_in_as_and_the_one_new_sessions_take_is_marked() {
    let signed = AgentOffer {
        version: "0.113.0".into(),
        signed_in: Some(true),
        account: "ada@example.com \u{b7} Max 20x".into(),
        ..offered("Claude", true)
    };
    let way = icebow_proto::SignIn { id: "chat-gpt".into(), name: "ChatGPT".into(), about: String::new() };
    let out = AgentOffer { signed_in: Some(false), sign_ins: vec![way], ..offered("Codex", true) };
    let settings = HostSettings {
        agents: vec![signed, out, offered("Quill", false)],
        agent: AGENT_AUTO.to_owned(),
        taking: Some("Claude".to_owned()),
        ..HostSettings::default()
    };
    let own = "Icebow\u{2019}s own copy";
    assert_eq!(
        rows(&settings, true),
        [
            ("Claude".into(), format!("ada@example.com \u{b7} Max 20x \u{b7} {own}"), true, String::new()),
            ("Codex".into(), "Not signed in \u{b7} Your own install".into(), false, "Sign in".into()),
            ("Quill".into(), "Not installed".into(), false, String::new()),
        ]
    );
    assert_eq!(
        custom_agent_row(&settings).says,
        "Any agent that speaks the Agent Client Protocol, started by a command you give."
    );
    assert_eq!(rows(&settings, false)[1].3, "Sign in", "an agent signs in from a phone too");
    assert_eq!(settings.usual_agent(), "claude-acp");
    let picked = HostSettings { agent: AGENT_CUSTOM.to_owned(), command: "node agent.js".into(), ..settings };
    assert_eq!(picked.usual_agent(), AGENT_CUSTOM);
    assert_eq!(rows(&picked, true)[3], ("Another agent".into(), "node agent.js".into(), true, String::new()));
    let none = HostSettings { agents: vec![offered("Claude", false)], ..HostSettings::default() };
    assert_eq!((HostSettings { agent: AGENT_AUTO.to_owned(), ..none.clone() }).usual_agent(), "");
    let given = HostSettings { agent: AGENT_AUTO.to_owned(), taking: Some("scripted_agent".into()), ..none };
    assert_eq!(given.usual_agent(), AGENT_CUSTOM, "one given as the host started stands as another agent");
    assert_eq!(rows(&given, true)[1], ("Another agent".into(), "scripted_agent".into(), true, String::new()));

    // Configured vs. catalog partitioning: untouched uninstalled agents belong in the Add Agent picker.
    assert!(!is_configured_agent(&offered("Kiro", false)));
    assert!(is_configured_agent(&offered("Claude", true)));
    assert!(is_configured_agent(&AgentOffer { installing: true, ..offered("Kiro", false) }));
    assert!(is_configured_agent(&AgentOffer { trouble: "network failed".into(), ..offered("Kiro", false) }));
    assert!(is_configured_agent(&AgentOffer { needs_adapter: true, ..offered("Codex", false) }));
    assert!(is_configured_agent(&AgentOffer { source: AgentSource::Custom, ..offered("Kiro", false) }));
}

#[test]
fn reach_ways_and_tailscale_notes_reflect_live_tailscale_status() {
    let absent = TailscaleStatus::default();
    let stopped = TailscaleStatus { installed: true, running: false, ..TailscaleStatus::default() };
    let running = TailscaleStatus {
        installed: true,
        running: true,
        ips: vec!["100.77.132.90".to_owned(), "fd7a:115c:a1e0::1".to_owned()],
        dns_name: Some("rockypc.tail1234.ts.net".to_owned()),
        tailnet_name: Some("tail1234.ts.net".to_owned()),
        embedded: None,
    };

    let ways_running = reach_ways(false, &running);
    assert_eq!(ways_running.iter().map(|w| w.key.as_str()).collect::<Vec<_>>(), ["public", "tailscale", "off", "own"]);
    assert!(ways_running[1].says.contains("Connected"));
    assert!(ways_running[1].says.contains("100.77.132.90"));
    assert!(ways_running[1].says.contains("rockypc.tail1234.ts.net"));
    assert_eq!(reach_ways(false, &stopped)[1].says.as_str(), "Stopped");

    assert_eq!(tailscale_says("public", &absent), None);
    assert_eq!(tailscale_says("public", &running), None);
    assert!(tailscale_says("tailscale", &absent).unwrap().contains("not found"));
    assert!(tailscale_says("tailscale", &stopped).unwrap().contains("but stopped"));
    let active = tailscale_says("tailscale", &running).unwrap();
    assert!(active.contains("100.77.132.90 (rockypc.tail1234.ts.net)"), "{active}");
    assert_eq!(tailscale_says("off", &running), None);
    assert!(!ways_running[0].about.contains("Tailscale"), "Public relays description must not imply Tailscale routing");

    let embedded_running = EmbeddedTailscaleStatus {
        available: true,
        enabled: true,
        state: EmbeddedTailscaleState::Running,
        ips: vec!["100.90.1.5".to_owned()],
        dns_name: Some("icebow-rockymac.tail1234.ts.net".to_owned()),
        ..EmbeddedTailscaleStatus::default()
    };
    let with_embedded = TailscaleStatus { embedded: Some(embedded_running.clone()), ..TailscaleStatus::default() };
    let ways_emb = reach_ways(false, &with_embedded);
    assert!(ways_emb[1].says.contains("Built-in") && ways_emb[1].says.contains("100.90.1.5"));
    assert!(tailscale_says("tailscale", &with_embedded).unwrap().contains("without the Tailscale app"));
    assert_eq!(
        embedded_tailscale_status_line(&embedded_running, false),
        (true, "Connected \u{00b7} 100.90.1.5 \u{00b7} icebow-rockymac.tail1234.ts.net".to_owned())
    );
    let embedded_off =
        EmbeddedTailscaleStatus { available: true, enabled: false, ..EmbeddedTailscaleStatus::default() };
    assert!(embedded_tailscale_status_line(&embedded_off, true).1.contains("system Tailscale"));

    let rex_connected = RexHostStatus {
        id: "studio".into(),
        label: "Studio".into(),
        host: "rex.tail1234.ts.net".into(),
        port: 443,
        enabled: true,
        state: RexHostState::Connected,
        client_label: Some("icebow".into()),
        session_count: 2,
        ..RexHostStatus::default()
    };
    assert_eq!(
        rex_host_compact_status(&rex_connected, true),
        (crate::ui::RexSettingsTone::Connected, "2 sessions".to_owned(), None)
    );
    assert_eq!(
        rex_host_compact_status(&rex_connected, false),
        (crate::ui::RexSettingsTone::Paused, "Waiting for Tailscale".to_owned(), None)
    );
    let rex_ssh = RexHostStatus {
        id: "bwg".into(),
        label: "BWG".into(),
        host: "ssh://shibang@66.112.219.194".into(),
        port: 443,
        enabled: true,
        state: RexHostState::Connected,
        client_label: Some("icebow".into()),
        session_count: 0,
        icon: Some("cloud".into()),
        discovered_from: Some("Studio".into()),
        ..RexHostStatus::default()
    };
    assert_eq!(
        rex_host_compact_status(&rex_ssh, false),
        (crate::ui::RexSettingsTone::Connected, "Connected".to_owned(), None)
    );
    let rex_paused = RexHostStatus { enabled: false, ..rex_connected.clone() };
    assert_eq!(
        rex_host_compact_status(&rex_paused, true),
        (crate::ui::RexSettingsTone::Paused, "Paused".to_owned(), None)
    );
    let rex_err = RexHostStatus {
        state: RexHostState::Error,
        error: Some("Handshake timed out".into()),
        ..rex_connected.clone()
    };
    assert_eq!(
        rex_host_compact_status(&rex_err, true),
        (crate::ui::RexSettingsTone::Error, "Error".to_owned(), Some("Handshake timed out".into()))
    );

    let peers = vec![
        TailscalePeer {
            hostname: "icebow-rockymac".into(),
            dns_name: Some("icebow-rockymac.tail1234.ts.net".into()),
            ips: vec!["100.90.1.5".into()],
            os: Some("macos".into()),
            online: true,
        },
        TailscalePeer {
            hostname: "rex".into(),
            dns_name: Some("rex.tail1234.ts.net".into()),
            ips: vec!["100.90.1.6".into()],
            os: Some("linux".into()),
            online: true,
        },
        TailscalePeer {
            hostname: "dev-box".into(),
            dns_name: Some("dev-box.tail1234.ts.net".into()),
            ips: vec!["100.90.1.7".into()],
            os: Some("linux".into()),
            online: true,
        },
        TailscalePeer {
            hostname: "linux-rex".into(),
            dns_name: Some("linux-rex.tail1234.ts.net".into()),
            ips: vec!["100.90.1.8".into()],
            os: Some("linux".into()),
            online: true,
        },
    ];
    let suggested = rex_peer_suggestions(
        &peers,
        &[rex_connected],
        Some("icebow-rockymac.tail1234.ts.net"),
        Some("icebow-rockymac"),
    );
    let names: Vec<&str> = suggested.iter().map(|p| p.hostname.as_str()).collect();
    assert_eq!(names, vec!["linux-rex", "dev-box"]);
    assert!(embedded_tailscale_status_line(&embedded_off, false).1.contains("Not signed in"));

    assert_eq!(
        computer_state(&icebow_client::Link::Connected, true, false, Some(icebow_client::Transport::Tailscale), false,),
        "Here now \u{00b7} Tailscale"
    );
    assert_eq!(
        computer_state(&icebow_client::Link::Connected, true, true, Some(icebow_client::Transport::Relay), false,),
        "Here now \u{00b7} Relay \u{00b7} sees this computer too"
    );
    assert_eq!(computer_state(&icebow_client::Link::NoHost, false, false, None, false), "Starting\u{2026}");
    assert_eq!(computer_state(&icebow_client::Link::NoHost, false, false, None, true), "Not running");
    assert_eq!(computer_state(&icebow_client::Link::Unreachable, true, false, None, false), "Away");
    assert_eq!(
        host_sidebar_detail(None, false, &icebow_client::Link::NoHost, false),
        (false, "Starting\u{2026}".to_owned())
    );
    assert_eq!(host_sidebar_detail(None, false, &icebow_client::Link::NoHost, true), (false, "Not running".to_owned()));
    assert_eq!(
        host_sidebar_detail(None, true, &icebow_client::Link::Unreachable, false),
        (false, "Reconnecting\u{2026}".to_owned())
    );
    let cached = HostSettings { build: "0.1.0".into(), ..HostSettings::default() };
    assert_eq!(
        host_sidebar_detail(Some(&cached), false, &icebow_client::Link::Connected, false),
        (true, "Running \u{00b7} 0.1.0".to_owned())
    );
    assert_eq!(host_sidebar_detail(None, false, &icebow_client::Link::Connected, false), (true, "Running".to_owned()));
    assert_eq!(
        host_sidebar_detail(Some(&cached), false, &icebow_client::Link::NoHost, false),
        (false, "Starting\u{2026}".to_owned())
    );
    assert_eq!(
        host_sidebar_detail(Some(&cached), false, &icebow_client::Link::NoHost, true),
        (false, "Not running".to_owned())
    );
    assert_eq!(
        host_sidebar_detail(Some(&cached), false, &icebow_client::Link::Lost("gone".into()), false),
        (false, "Reconnecting\u{2026}".to_owned())
    );
}

#[test]
fn network_rex_section_is_shown_only_when_through_tailscale_is_chosen() {
    let settings_with = |relays: &str| HostSettings { relays: relays.into(), ..HostSettings::default() };
    assert_eq!(reach_way_chosen("", false), "public");
    assert_eq!(reach_way_chosen("public", false), "public");
    assert_eq!(reach_way_chosen("tailscale", false), "tailscale");
    assert_eq!(reach_way_chosen("off", false), "off");
    assert_eq!(reach_way_chosen("https://relay.example.com", false), "own");
    assert_eq!(reach_way_chosen("tailscale", true), "own");

    assert!(!rex_section_visible(None, false));
    assert!(!rex_section_visible(Some(&settings_with("")), false));
    assert!(!rex_section_visible(Some(&settings_with("public")), false));
    assert!(!rex_section_visible(Some(&settings_with("off")), false));
    assert!(!rex_section_visible(Some(&settings_with("https://relay.example.com")), false));
    assert!(!rex_section_visible(Some(&settings_with("tailscale")), true));
    assert!(rex_section_visible(Some(&settings_with("tailscale")), false));
}

#[test]
fn proxy_status_and_about_cover_system_none_and_custom_modes() {
    let empty_sys = icebow_link::SystemProxy::default();
    let active_sys = icebow_link::SystemProxy {
        http: Some("http://user:secret@127.0.0.1:7890".into()),
        https: Some("http://user:secret@127.0.0.1:7890".into()),
        all: None,
        no_proxy: None,
    };
    let default_saved = ProxySettings::default();

    let (live, msg) = proxy_status(ProxyMode::System, &default_saved, &empty_sys);
    assert!(!live && msg.contains("No system proxy"), "{msg}");

    let (live, msg) = proxy_status(ProxyMode::System, &default_saved, &active_sys);
    assert!(live && msg.contains("http://<redacted>@127.0.0.1:7890") && !msg.contains("secret"), "{msg}");

    let (live, msg) = proxy_status(ProxyMode::None, &default_saved, &active_sys);
    assert!(!live && msg.is_empty(), "{msg}");

    let (live, msg) = proxy_status(ProxyMode::Custom, &default_saved, &empty_sys);
    assert!(!live && msg.contains("Enter a proxy URL"), "{msg}");

    let custom_saved = ProxySettings {
        mode: ProxyMode::Custom,
        url: "http://alice:pw@proxy.corp:8080".into(),
        no_proxy: "localhost,.corp".into(),
    };
    let (live, msg) = proxy_status(ProxyMode::Custom, &custom_saved, &empty_sys);
    assert!(live && msg.contains("http://<redacted>@proxy.corp:8080") && !msg.contains("pw"), "{msg}");

    assert!(proxy_about(ProxyMode::Custom, true).contains("agents"));
    assert!(!proxy_about(ProxyMode::Custom, false).contains("agents"));
}

#[test]
fn what_is_not_allowed_is_asked_for_only_from_the_hosts_own_screen() {
    let permission = |id: &str, allowed: Option<bool>, askable: bool| icebow_proto::Permission {
        id: id.to_owned(),
        name: id.to_owned(),
        allowed,
        askable,
        ..icebow_proto::Permission::default()
    };
    let stand = Permissions {
        program: "icebowd".to_owned(),
        needed: vec![
            permission("accessibility", Some(true), true),
            permission("screen", Some(false), true),
            permission("files", None, true),
            permission("input", Some(false), false),
        ],
    };
    let acts = |changes: bool| -> Vec<String> {
        allowances_of(&stand, changes).into_iter().map(|row| row.act.to_string()).collect()
    };
    assert_eq!(acts(true), ["", "Allow\u{2026}", "Allow\u{2026}", ""]);
    assert!(acts(false).iter().all(String::is_empty));
}

#[test]
fn an_agent_the_host_installs_has_a_button_to_install_it_and_then_to_update_it() {
    let row = |agent: AgentOffer, changes: bool| {
        let settings = HostSettings { agents: vec![agent], agent: AGENT_AUTO.to_owned(), ..HostSettings::default() };
        let row = agent_rows(&settings, changes).remove(0);
        (row.says.to_string(), row.act.to_string())
    };
    let claude = AgentOffer { installable: true, latest: "0.113.0".into(), ..offered("Claude", false) };
    assert_eq!(row(claude.clone(), true), ("Not installed".into(), "Install".into()));
    assert_eq!(row(claude.clone(), false).1, "");
    let installing = AgentOffer { installing: true, ..claude.clone() };
    assert_eq!(row(installing, true), ("Installing\u{2026}".into(), String::new()));
    let installed = AgentOffer { found: true, version: "0.113.0".into(), latest: String::new(), ..claude.clone() };
    assert_eq!(row(installed.clone(), true), ("Icebow\u{2019}s own copy".into(), String::new()));
    let behind = AgentOffer { latest: "0.114.0".into(), ..installed.clone() };
    assert_eq!(row(behind.clone(), true), ("Icebow\u{2019}s own copy, 0.114.0 is out".into(), "Update".into()));
    assert_eq!(row(AgentOffer { installing: true, ..behind }, true), ("Updating\u{2026}".into(), String::new()));
    let failed = AgentOffer { trouble: "npm could not install Claude: offline.".into(), ..claude };
    assert_eq!(row(failed, true), ("npm could not install Claude: offline.".into(), "Install".into()));
    let own = AgentOffer { installable: true, latest: "2.12.1".into(), ..offered("Codex", true) };
    assert_eq!(row(own.clone(), true), ("Your own install".into(), String::new()));
    let both_global_active = AgentOffer {
        version: "2.11.0".into(),
        latest: "2.12.1".into(),
        global_found: true,
        active_source: AgentSource::Global,
        ..own
    };
    assert_eq!(row(both_global_active, true), ("Your own install".into(), String::new()));
    let pinned_managed_missing =
        AgentOffer { found: false, installable: true, source: AgentSource::Managed, ..offered("Codex", false) };
    assert_eq!(row(pinned_managed_missing, true), ("Icebow\u{2019}s copy not installed".into(), "Install".into()));
    let pinned_custom_missing = AgentOffer {
        found: false,
        installable: true,
        source: AgentSource::Custom,
        custom_path: "/missing/codex".into(),
        ..offered("Codex", false)
    };
    assert_eq!(row(pinned_custom_missing, true), ("Custom path not found".into(), String::new()));
    let needs_adapter_global = AgentOffer {
        id: "codex-acp".into(),
        found: false,
        installable: true,
        global_found: true,
        global_path: "/opt/homebrew/bin/codex".into(),
        source: AgentSource::Global,
        needs_adapter: true,
        ..offered("Codex", false)
    };
    assert_eq!(row(needs_adapter_global, true), ("Needs codex-acp".into(), "Install".into()));
    let theirs = AgentOffer { installable: false, ..offered("Quill", true) };
    assert_eq!(row(theirs, true), ("Your own install".into(), String::new()));
}

#[test]
fn read_log_tail_returns_last_lines_and_handles_missing_files() {
    let dir = std::env::temp_dir().join(format!("icebow-log-tail-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("host.log");
    assert_eq!(read_log_tail(&path, 5), None);
    let content = (1..=10).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    std::fs::write(&path, content).unwrap();
    assert_eq!(read_log_tail(&path, 3), Some("line 8\nline 9\nline 10".to_owned()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn failover_order_helpers_resolve_reorder_and_toggle_agents() {
    let settings = HostSettings {
        agents: vec![
            agent_offer("claude", "Claude Code", true, false),
            agent_offer("codex", "Codex", true, false),
            agent_offer("agy", "Antigravity", true, false),
            agent_offer("off", "Off", true, true),
            agent_offer("missing", "Missing", false, false),
        ],
        ..HostSettings::default()
    };
    let (inc, exc) = resolved_failover_order(&settings);
    assert_eq!(inc.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["claude", "codex", "agy"]);
    assert!(exc.is_empty());

    let custom = HostSettings { failover_order: vec!["codex".into(), "claude".into()], ..settings };
    let (inc, exc) = resolved_failover_order(&custom);
    assert_eq!(inc.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["codex", "claude"]);
    assert_eq!(exc.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["agy"]);

    let ids = vec!["claude".to_owned(), "codex".to_owned(), "agy".to_owned()];
    assert_eq!(move_in_order(&ids, 1, -1), "codex,claude,agy");
    assert_eq!(move_in_order(&ids, 1, 1), "claude,agy,codex");
    assert_eq!(remove_from_order(&ids, "codex"), "claude,agy");
    assert_eq!(add_to_order(&["claude".to_owned()], "codex"), "claude,codex");
    assert_eq!(add_to_order(&["claude".to_owned()], "claude"), "claude");

    // Providers set to Ask or ManualOnly stay in resolved_failover_order (marked as skipped in UI)
    // so reordering preserves their saved positions when later switched back to Allowed.
    let mut restricted = custom;
    restricted.agents[1].team_access = AgentTeamAccess::ManualOnly;
    restricted.agents[2].team_access = AgentTeamAccess::Ask;
    let (inc, exc) = resolved_failover_order(&restricted);
    assert_eq!(inc.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["codex", "claude"]);
    assert_eq!(inc[0].team_access, AgentTeamAccess::ManualOnly);
    assert_eq!(exc.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["agy"]);
}

#[test]
fn account_actions_sit_below_heading_and_note_and_wrap_cleanly() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn AccountRowBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            grouped_here();
            let ways = move || {
                vec![
                    icebow_proto::SignIn {
                        id: "claude".into(),
                        name: "Claude Subscription".into(),
                        about: String::new(),
                    },
                    icebow_proto::SignIn {
                        id: "console".into(),
                        name: "Anthropic Console".into(),
                        about: String::new(),
                    },
                ]
            };
            let buttons = each(
                ways,
                |way: &icebow_proto::SignIn| way.id.clone(),
                |way, _| {
                    let (id, name) = way.with_untracked(|way| (way.id.clone(), way.name.clone()));
                    row_button(name, false).test_id(&format!("way-{id}"))
                },
            );
            let sign_out = row_button("Sign out", true).test_id("way-sign-out");
            let single_way = move || {
                vec![icebow_proto::SignIn {
                    id: "terminal".into(),
                    name: "Log in from the terminal".into(),
                    about: String::new(),
                }]
            };
            let single_button = each(
                single_way,
                |way: &icebow_proto::SignIn| way.id.clone(),
                |way, _| {
                    let (id, name) = way.with_untracked(|way| (way.id.clone(), way.name.clone()));
                    row_button(name, false).test_id(&format!("way-{id}"))
                },
            );
            let confirming_uninstall = signal(false);
            let uninstall_controls = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(when(
                    move || !confirming_uninstall.get(),
                    move || {
                        row_button("Uninstall", true)
                            .test_id("uninstall-btn")
                            .on_press(move || confirming_uninstall.set(true))
                    },
                ))
                .child(when(
                    move || confirming_uninstall.get(),
                    move || {
                        row_button("Cancel", false)
                            .test_id("uninstall-cancel")
                            .on_press(move || confirming_uninstall.set(false))
                    },
                ))
                .child(when(
                    move || confirming_uninstall.get(),
                    move || row_button("Confirm uninstall", true).test_id("uninstall-confirm"),
                ));
            view()
                .w(px(340.0))
                .p_4()
                .gap_4()
                .child(setting(
                    "Account",
                    "Signing in again can switch its account. It runs in Icebow\u{2019}s terminal.",
                    account_actions(buttons, sign_out),
                    true,
                ))
                .child(setting(
                    "Sign in",
                    "Its own sign-in runs in Icebow\u{2019}s terminal, so you can finish it from a phone.",
                    account_actions(single_button, None::<View>),
                    true,
                ))
                .child(setting(
                    "Icebow\u{2019}s copy",
                    "Version 0.115.0. Removes Icebow\u{2019}s copy from this computer.",
                    uninstall_controls,
                    true,
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<AccountRowBench>());
    config.environment.os = Os::Ios;
    config.viewport = nsh_core::Size::new(Points(900.0), Points(700.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:uninstall-btn")?;

    let heading = app.screen().layout("text:/^Account$/")?.ok_or("missing Account")?.bounds;
    let note = app.screen().layout("text:/^Signing in again/")?.ok_or("missing Account note")?.bounds;
    let first = app.screen().layout("id:way-claude")?.ok_or("missing way-claude")?.bounds;
    let second = app.screen().layout("id:way-console")?.ok_or("missing way-console")?.bounds;
    let third = app.screen().layout("id:way-sign-out")?.ok_or("missing way-sign-out")?.bounds;

    assert!(
        heading.origin.y.0 + heading.size.height.0 < note.origin.y.0,
        "note must sit directly under Account heading: heading={heading:?}, note={note:?}"
    );
    assert!(
        note.origin.y.0 + note.size.height.0 + 8.0 <= first.origin.y.0,
        "account buttons must sit comfortably below the note: note={note:?}, first={first:?}"
    );
    assert!(
        (heading.origin.x.0 - note.origin.x.0).abs() <= 0.5 && (heading.origin.x.0 - first.origin.x.0).abs() <= 0.5,
        "heading, note, and leading button must share the leading spine: heading={heading:?}, note={note:?}, first={first:?}"
    );
    assert!(
        first.origin.x.0 + first.size.width.0 < second.origin.x.0
            || first.origin.y.0 + first.size.height.0 < second.origin.y.0,
        "sign-in buttons must not overlap: {first:?}, {second:?}"
    );
    assert!(
        third.origin.y.0 >= first.origin.y.0,
        "Sign out must stay at or below the sign-in row: first={first:?}, third={third:?}"
    );

    let single_note = app.screen().layout("text:/^Its own sign-in/")?.ok_or("missing single-action note")?.bounds;
    let terminal_btn = app.screen().layout("id:way-terminal")?.ok_or("missing way-terminal")?.bounds;
    assert!(
        single_note.origin.y.0 + single_note.size.height.0 + 8.0 <= terminal_btn.origin.y.0,
        "wide terminal login button must sit below its note: note={single_note:?}, btn={terminal_btn:?}"
    );

    let uninstall_note = app.screen().layout("text:/^Version 0\\.115\\.0/")?.ok_or("missing uninstall note")?.bounds;
    let uninstall_btn = app.screen().layout("id:uninstall-btn")?.ok_or("missing uninstall-btn")?.bounds;
    assert!(
        uninstall_note.origin.y.0 + uninstall_note.size.height.0 + 8.0 <= uninstall_btn.origin.y.0,
        "Uninstall button must sit below its version note: note={uninstall_note:?}, btn={uninstall_btn:?}"
    );
    assert!(
        uninstall_btn.size.width.0 < 200.0,
        "Uninstall button must keep its natural width rather than stretching full width: {uninstall_btn:?}"
    );

    // Tapping Uninstall swaps the action row in-place without moving the version note.
    app.press("id:uninstall-btn")?;
    app.wait_for("id:uninstall-confirm")?;
    let note_after =
        app.screen().layout("text:/^Version 0\\.115\\.0/")?.ok_or("missing uninstall note after press")?.bounds;
    let cancel_btn = app.screen().layout("id:uninstall-cancel")?.ok_or("missing uninstall-cancel")?.bounds;
    let confirm_btn = app.screen().layout("id:uninstall-confirm")?.ok_or("missing uninstall-confirm")?.bounds;
    assert!(
        (note_after.origin.y.0 - uninstall_note.origin.y.0).abs() <= 0.5,
        "confirming uninstall must not shift the description: before={uninstall_note:?}, after={note_after:?}"
    );
    assert!(
        note_after.origin.y.0 + note_after.size.height.0 + 8.0 <= cancel_btn.origin.y.0,
        "confirm buttons must sit below the description: note={note_after:?}, cancel={cancel_btn:?}"
    );
    assert!(
        cancel_btn.origin.x.0 + cancel_btn.size.width.0 < confirm_btn.origin.x.0
            || cancel_btn.origin.y.0 + cancel_btn.size.height.0 < confirm_btn.origin.y.0,
        "Cancel and Confirm uninstall must not overlap: cancel={cancel_btn:?}, confirm={confirm_btn:?}"
    );
    Ok(())
}

#[test]
fn own_relay_setup_command_normalizes_domains_for_vps_and_docker() {
    assert_eq!(normalize_relay_domain(""), "relay.example.com");
    assert_eq!(normalize_relay_domain("notadomain"), "relay.example.com");
    assert_eq!(normalize_relay_domain("https://tok@relay.acme.dev/path"), "relay.acme.dev");
    assert_eq!(normalize_relay_domain("  relay.acme.dev:443  "), "relay.acme.dev");

    let vps = relay_setup_command("vps", "https://relay.acme.dev/");
    assert!(vps.contains("install-relay.sh"));
    assert!(vps.ends_with("relay.acme.dev"), "{vps}");

    let docker = relay_setup_command("docker", "relay.acme.dev");
    assert!(docker.contains("ghcr.io/tacshi/icebow-relay"));
    assert!(docker.contains("--network host"));
    assert!(docker.ends_with("relay.acme.dev"), "{docker}");
}

#[test]
fn own_relay_panel_expands_setup_drawer_and_switches_between_vps_and_docker() -> Result<(), Box<dyn std::error::Error>>
{
    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn OwnRelayBench() -> impl IntoElement {
        view().w(px(560.0)).p_4().child(own_relay_panel(|| SharedString::from(""), |_| {}))
    }

    let mut config = EngineConfig::new(Root::of::<OwnRelayBench>());
    config.viewport = nsh_core::Size::new(Points(640.0), Points(520.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("Set up a relay on your server")?;
    app.press("Set up a relay on your server")?;
    app.wait_for("text:/install-relay\\.sh/")?;
    app.press("Docker")?;
    app.wait_for("text:/ghcr\\.io\\/tacshi\\/icebow-relay/")?;
    app.press("Hide server setup")?;
    app.wait_for("Set up a relay on your server")?;
    Ok(())
}

#[test]
fn proxy_controls_fit_a_phone_with_edit_beside_the_title_and_the_modes_below() -> Result<(), String> {
    use nsh_core::platform::Idiom;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn ProxyControlsBench() -> impl IntoElement {
        grouped_here();
        let mode = signal(ProxyMode::Custom);
        view().w(px(340.0)).p_4().child(proxy_controls(
            || SharedString::from("Routing through http://127.0.0.1:7890"),
            || Some((StatusPillTone::Live, SharedString::from("Active"))),
            move || mode.get(),
            move || mode.get() == ProxyMode::Custom,
            |_| {},
            || {},
        ))
    }

    let mut config = EngineConfig::new(Root::of::<ProxyControlsBench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:proxy-modes")?;

    let title = app.screen().layout("text:Proxy mode")?.ok_or("missing title")?.bounds;
    let status = app.screen().layout("text:/^Routing through/")?.ok_or("missing proxy status")?.bounds;
    let modes = app.screen().layout("id:proxy-modes")?.ok_or("missing proxy modes")?.bounds;
    let edit = app.screen().layout("label:Edit proxy settings")?.ok_or("missing Edit button")?.bounds;

    assert!(
        (edit.size.width.0 - 44.0).abs() <= 2.0 && (edit.size.height.0 - 44.0).abs() <= 2.0,
        "Edit must be a square icon button at the full touch target on a phone: {edit:?}"
    );
    assert!(
        title.origin.x.0 + title.size.width.0 <= edit.origin.x.0 && edit.origin.x.0 + edit.size.width.0 <= 340.0,
        "Edit must sit after the title and inside the card: title={title:?}, edit={edit:?}"
    );
    assert!(modes.size.width.0 >= 300.0, "the modes must span the card instead of collapsing: {modes:?}");
    assert!(
        status.origin.y.0 + status.size.height.0 <= modes.origin.y.0,
        "the modes must sit below the status line: status={status:?}, modes={modes:?}"
    );
    Ok(())
}

#[test]
fn proxy_controls_mount_the_ios_system_segmented_control_and_switch_modes() -> Result<(), String> {
    use std::{
        sync::mpsc::{Sender, channel},
        time::Duration,
    };

    use nsh_core::{ApproxTextEngine, EventKind, EventPayload, MountBatch, MountItem};
    use nsh_engine::{Engine, EngineConfig, Environment, MountSink, Root};

    struct Sink(Sender<MountBatch>);
    impl MountSink for Sink {
        fn submit(&self, batch: MountBatch) {
            let _ = self.0.send(batch);
        }
    }

    #[component]
    fn ProxyModeChangeBench() -> impl IntoElement {
        grouped_here();
        let mode = signal(ProxyMode::System);
        let controls = proxy_controls(
            SharedString::default,
            || None,
            move || mode.get(),
            || false,
            move |key| {
                if let Some(next) = ProxyMode::parse(key) {
                    mode.set(next);
                }
            },
            || {},
        );
        view().w(px(340.0)).child(controls).child(text(move || format!("mode={}", mode.get().as_str())))
    }

    let (tx, rx) = channel();
    let config = EngineConfig {
        environment: Environment { os: Os::Ios, ..Environment::default() },
        ..EngineConfig::new(Root::of::<ProxyModeChangeBench>())
    };
    let engine = Engine::start(config, || ApproxTextEngine, Sink(tx)).map_err(|e| e.to_string())?;
    let mut batches = Vec::new();
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(500)) {
        let ready =
            batch.items.iter().any(|item| matches!(item, MountItem::Text { text, .. } if text.text == "mode=system"));
        batches.push(batch);
        if ready {
            break;
        }
    }

    let control_id = batches
        .iter()
        .flat_map(|batch| &batch.items)
        .find_map(|item| match item {
            MountItem::Component { id, name } if &**name == nsh_system_controls::SEGMENTED_CONTROL_COMPONENT => {
                Some(*id)
            }
            _ => None,
        })
        .ok_or("expected iOS proxy mode controls to mount nsh-system-controls/segmented-control")?;

    let items = batches
        .iter()
        .flat_map(|batch| &batch.items)
        .filter_map(|item| match item {
            MountItem::ComponentProps { id, props } if *id == control_id => Some(props),
            _ => None,
        })
        .flatten()
        .rfind(|(key, _)| &**key == "items")
        .and_then(|(_, value)| value.clone());
    assert_eq!(
        items,
        Some(serde_json::json!([
            { "title": "System" },
            { "title": "No proxy" },
            { "title": "Custom" },
        ]))
    );

    engine.control().dispatch_event(
        control_id,
        EventKind::NativeEvent,
        EventPayload::Native { name: "change".into(), data: serde_json::json!(2) },
    );
    let mut switched = false;
    while let Ok(batch) = rx.recv_timeout(Duration::from_millis(500)) {
        if batch.items.iter().any(|item| matches!(item, MountItem::Text { text, .. } if text.text == "mode=custom")) {
            switched = true;
            break;
        }
    }
    assert!(switched, "native segmented control change event must switch proxy mode to custom");
    Ok(())
}

#[test]
fn read_log_tail_discards_partial_first_line_including_split_utf8_codepoints() {
    let dir = std::env::temp_dir().join(format!("icebow-log-tail-partial-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("icebowd.log");

    // Build a log > 64 KiB whose `len - 64 * 1024` seek offset lands mid-way inside a 4-byte emoji.
    let tail_body = "line-after-seek-1\nline-after-seek-2\n";
    let pad_within_window = (64 * 1024) - tail_body.len() - 3; // 2 trailing bytes of 🦀 + '\n'
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"prefix-line-before-window\n");
    bytes.extend(std::iter::repeat_n(b'x', 128));
    bytes.extend_from_slice("🦀".as_bytes()); // 4 bytes straddling the 64 KiB tail boundary
    bytes.extend(std::iter::repeat_n(b'y', pad_within_window));
    bytes.push(b'\n');
    bytes.extend_from_slice(tail_body.as_bytes());
    std::fs::write(&path, &bytes).unwrap();

    let tail = read_log_tail(&path, 120).expect("non-empty tail");
    assert!(!tail.contains('\u{FFFD}'), "partial first line with split UTF-8 must be dropped: {tail}");
    assert_eq!(tail, "line-after-seek-1\nline-after-seek-2");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn desktop_network_merges_paired_computer_rex_servers_into_one_section() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::{Link, Update};
    use icebow_proto::{SharedConfig, SyncedRexHost};
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn DesktopNetworkRexBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-settings-rex-merged-{}", std::process::id()));
        let mac_home = root.join("mac");
        let pc_home = root.join("pc");
        let _ = std::fs::create_dir_all(&mac_home);
        let _ = std::fs::create_dir_all(&pc_home);
        let desk = Desk::test_with_homes(&[mac_home, pc_home]);
        let hosts = untracked(|| desk.hosts());
        let mac = hosts[0];
        let pc = hosts[1];

        let embedded_on = TailscaleStatus {
            embedded: Some(EmbeddedTailscaleStatus {
                available: true,
                enabled: true,
                state: EmbeddedTailscaleState::Running,
                dns_name: Some("icebow-rockymac.taild4099.ts.net".into()),
                ..EmbeddedTailscaleStatus::default()
            }),
            ..TailscaleStatus::default()
        };

        let mac_rex = RexHostStatus {
            id: "rockymac-rex".into(),
            label: "rockymac-rex".into(),
            host: "rockymac-rex.taild4099.ts.net".into(),
            port: 443,
            enabled: true,
            state: RexHostState::Connected,
            client_label: Some("icebow".into()),
            session_count: 1,
            is_local: true,
            ..RexHostStatus::default()
        };
        let bwg_ok = RexHostStatus {
            id: "bwg".into(),
            label: "BWG".into(),
            host: "ssh://shibang@66.112.219.194".into(),
            port: 443,
            enabled: true,
            state: RexHostState::Connected,
            client_label: Some("icebow-rockymac".into()),
            session_count: 1,
            icon: Some("cloud".into()),
            discovered_from: Some("rockymac-rex".into()),
            ..RexHostStatus::default()
        };
        let pc_rex = RexHostStatus {
            id: "rockymac-rex".into(),
            label: "rockymac-rex".into(),
            host: "rockymac-rex.taild4099.ts.net".into(),
            port: 443,
            enabled: true,
            state: RexHostState::Connected,
            client_label: Some("icebow-rockypc".into()),
            session_count: 1,
            is_local: false,
            ..RexHostStatus::default()
        };
        let bwg_err = RexHostStatus {
            id: "bwg".into(),
            label: "BWG".into(),
            host: "ssh://shibang@66.112.219.194".into(),
            port: 443,
            enabled: true,
            state: RexHostState::Error,
            error: Some("SSH key missing on PC".into()),
            icon: Some("cloud".into()),
            discovered_from: Some("rockymac-rex".into()),
            ..RexHostStatus::default()
        };

        mac.hear_for_test(Update::Link(Link::Connected));
        pc.hear_for_test(Update::Link(Link::Connected));
        pc.hear_for_test(Update::Host("ROCKYPC".into()));
        mac.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "RockyMac".into(),
            relays: "tailscale".into(),
            tailscale: embedded_on.clone(),
            rex_hosts: vec![mac_rex, bwg_ok],
            ..HostSettings::default()
        })));
        pc.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "ROCKYPC".into(),
            relays: "tailscale".into(),
            tailscale: embedded_on,
            rex_hosts: vec![pc_rex, bwg_err],
            ..HostSettings::default()
        })));

        let dir_to_clean = root;
        cleanup(move || {
            mac.end();
            pc.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        let open: super::Open = signal(Some(super::NETWORK));
        let any_shown = move || format!("any_rex={}", desk.any_rex_shown());
        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(text(any_shown))
            .child(
                nsh_base::button()
                    .test_id("remove-mac-and-offline-pc-tombstone")
                    .on_press(move || {
                        // Simulate ROCKYPC going offline while RockyMac removes rockymac-rex and
                        // writes a SharedConfig tombstone: both the unified Settings list and
                        // `desk.any_rex_shown()` must hide the tombstoned server immediately.
                        pc.hear_for_test(Update::Link(Link::Connecting));
                        mac.hear_for_test(Update::Settings(Box::new(HostSettings {
                            name: "RockyMac".into(),
                            relays: "tailscale".into(),
                            rex_hosts: Vec::new(),
                            ..HostSettings::default()
                        })));
                        desk.update_shared_config(|cfg: &mut SharedConfig| {
                            cfg.rex_hosts.insert(
                                "rockymac-rex.taild4099.ts.net:443".into(),
                                SyncedRexHost { updated_ms: 500, deleted: true, ..Default::default() },
                            );
                        });
                    })
                    .child(text("Tombstone remove")),
            )
            .child(super::network::network(desk, Some(mac), open))
    }

    let mut cfg = EngineConfig::new(Root::of::<DesktopNetworkRexBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(1100.0), Points(900.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // Both paired computers collapse into one unified `Rex` card (no separate `Rex · ROCKYPC`),
    // showing 2/2 connected (RockyMac's connected BWG wins over ROCKYPC's SSH error).
    app.wait_for("text:any_rex=true")?;
    app.wait_for("text:2/2")?;
    assert_eq!(app.screen().count("text:Rex · ROCKYPC")?, 0);
    assert_eq!(app.screen().count("text:SSH key missing on PC")?, 0);
    assert_eq!(app.screen().count("id:rex-host-menu")?, 2);

    // Tombstoning the server while ROCKYPC is offline immediately hides both the server and its
    // discovered child (BWG) so the Rex sidebar tab disappears without waiting for ROCKYPC.
    app.press("id:remove-mac-and-offline-pc-tombstone")?;
    app.wait_for("text:any_rex=false")?;
    assert_eq!(app.screen().count("id:rex-host-menu")?, 0);

    Ok(())
}

#[test]
fn turning_off_sessions_here_asks_first_only_when_it_ends_work_or_cuts_off_a_device() {
    let asked = |active, paired| {
        stop_hosting_warning(active, paired, "Studio").map(|(title, about)| (title.to_string(), about.to_string()))
    };
    let reach = "Your paired devices won\u{2019}t be able to reach Studio until you turn this back on.";
    let work = "Agents working on Studio will be interrupted.";

    assert_eq!(asked(0, false), None);
    assert_eq!(asked(0, true), Some(("Stop running sessions on this computer?".into(), reach.into())));
    assert_eq!(asked(1, false), Some(("Stop 1 active session?".into(), work.into())));
    assert_eq!(asked(3, true), Some(("Stop 3 active sessions?".into(), reach.into())));
}

#[test]
fn sessions_page_places_archived_below_import_and_shows_clear_action() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{SessionId, SessionState, SessionSummary};
    use nsh_core::platform::Idiom;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn SessionsSettingsBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-settings-sessions-archived-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(&[home]);
        let own = desk.current();
        own.hear_for_test(Update::Link(Link::Connected));
        own.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "RockyMac".into(),
            ..HostSettings::default()
        })));
        own.hear_for_test(Update::Sessions(vec![SessionSummary {
            id: SessionId("w-arch1".into()),
            title: "Archived work".into(),
            asked: None,
            projects: vec!["Icebow".into()],
            project_paths: Vec::new(),
            state: SessionState::Done,
            says: "Done.".into(),
            updated_ms: 1_000,
            settled: true,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: "Antigravity".into(),
            agents: vec!["Antigravity".into()],
            since_ms: 0,
            archived: true,
            turns: 1,
            created_ms: 1_000,
            tasks: Vec::new(),
            ci: None,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            team: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            forks: false,
        }]));
        let dir_to_clean = root;
        cleanup(move || {
            own.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });
        let open = signal(Some(super::SESSIONS));
        view().w(px(720.0)).h(px(900.0)).p_4().child(super::sessions_page(desk, open))
    }

    let mut cfg = EngineConfig::new(Root::of::<SessionsSettingsBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(760.0), Points(940.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("text:Archived sessions")?;
    app.wait_for("id:archived-sessions-clear")?;

    let import_bounds = app.screen().layout("text:Automatic")?.ok_or("missing Automatic import group heading")?.bounds;
    let archived_bounds =
        app.screen().layout("text:Archived sessions")?.ok_or("missing Archived sessions heading")?.bounds;
    let clear_bounds =
        app.screen().layout("id:archived-sessions-clear")?.ok_or("missing archived-sessions-clear button")?.bounds;

    assert!(
        archived_bounds.origin.y.0 > import_bounds.origin.y.0,
        "Archived sessions must appear below Import: import={import_bounds:?}, archived={archived_bounds:?}"
    );
    assert!(
        clear_bounds.origin.x.0 > archived_bounds.origin.x.0,
        "Clear button must sit to the right of Archived sessions heading: heading={archived_bounds:?}, clear={clear_bounds:?}"
    );
    assert!(
        (clear_bounds.origin.y.0 - archived_bounds.origin.y.0).abs() < 20.0,
        "Clear button must align with Archived sessions heading row: heading={archived_bounds:?}, clear={clear_bounds:?}"
    );

    Ok(())
}

#[test]
fn let_me_pick_is_chosen_by_its_name_and_says_what_it_means() {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn ModelChoiceBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let kept = signal(AgentModelChoice::Any);
            view()
                .p_4()
                .child(text(move || SharedString::from(format!("kept: {}", kept.get().as_str()))))
                .child(model_choice(move || kept.get(), move |choice| kept.set(choice)))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ModelChoiceBench>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size { width: px(900.0), height: px(320.0) };
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:/requires approval or quota is low/").unwrap();
    app.press("text:Let me pick").unwrap();
    app.wait_for("text:kept: pick").unwrap();
    app.wait_for("text:/Pause each time an agent starts a session/").unwrap();
    app.press("text:My defaults only").unwrap();
    app.wait_for("text:kept: true").unwrap();
    app.wait_for("text:/non-default model or effort/").unwrap();
}

#[test]
fn provider_team_access_switches_between_allowed_ask_and_manual_only() {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn TeamAccessBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let kept = signal(AgentTeamAccess::Allowed);
            view()
                .p_4()
                .child(text(move || SharedString::from(format!("kept: {}", kept.get().as_str()))))
                .child(provider_access_row("Codex".into(), move || kept.get(), move |access| kept.set(access)))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TeamAccessBench>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size { width: px(900.0), height: px(320.0) };
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:Codex").unwrap();
    app.wait_for("text:/start sessions, consult, and fail over/").unwrap();
    app.press("text:Ask").unwrap();
    app.wait_for("text:kept: ask").unwrap();
    app.wait_for("text:/Asks you before starting or consulting/").unwrap();
    app.press("text:Manual only").unwrap();
    app.wait_for("text:kept: manual_only").unwrap();
    app.wait_for("text:/Refuses agent start and consult calls/").unwrap();
}

#[test]
fn fleet_providers_lists_only_enabled_reported_providers() {
    let mac_closed_qwen = HostSettings {
        agents: vec![
            agent_offer("agy", "Antigravity", true, false),
            agent_offer("grok", "Grok Build", true, false),
            agent_offer("codex-acp", "Codex", false, false),
            agent_offer("qwen", "Qwen Code", true, true),
        ],
        ..HostSettings::default()
    };
    let pc_without_qwen = HostSettings {
        agents: vec![
            agent_offer("agy", "Antigravity", true, false),
            agent_offer("codex-acp", "Codex", false, false),
            agent_offer("qwen", "Qwen Code", false, false),
        ],
        ..HostSettings::default()
    };

    // Single host with Qwen closed and Codex uninstalled: only enabled providers appear.
    assert_eq!(
        fleet_providers_of(&[Some(mac_closed_qwen.clone())]),
        vec![
            TeamProvider { id: "agy".into(), name: "agy".into() },
            TeamProvider { id: "grok".into(), name: "Grok Build".into() },
        ]
    );

    // Two reporting hosts: Qwen closed on Mac and absent on PC, Codex uninstalled on both.
    assert_eq!(
        fleet_providers_of(&[Some(mac_closed_qwen.clone()), Some(pc_without_qwen)]),
        vec![
            TeamProvider { id: "agy".into(), name: "agy".into() },
            TeamProvider { id: "grok".into(), name: "Grok Build".into() },
        ]
    );

    // Two reporting hosts where Qwen is closed on Mac but still enabled on PC: Qwen stays listed.
    let pc_with_qwen = HostSettings {
        agents: vec![agent_offer("agy", "Antigravity", true, false), agent_offer("qwen", "Qwen Code", true, false)],
        ..HostSettings::default()
    };
    assert_eq!(
        fleet_providers_of(&[Some(mac_closed_qwen.clone()), Some(pc_with_qwen)]),
        vec![
            TeamProvider { id: "agy".into(), name: "agy".into() },
            TeamProvider { id: "grok".into(), name: "Grok Build".into() },
            TeamProvider { id: "qwen".into(), name: "Qwen Code".into() },
        ]
    );

    // Offline peer (`None`): only providers enabled on a reporting host appear.
    assert_eq!(
        fleet_providers_of(&[Some(mac_closed_qwen), None]),
        vec![
            TeamProvider { id: "agy".into(), name: "agy".into() },
            TeamProvider { id: "grok".into(), name: "Grok Build".into() },
        ]
    );

    // Every host offline (`None`): nothing is listed until a host reports settings.
    assert_eq!(fleet_providers_of(&[None]), Vec::new());
}

#[test]
fn teams_settings_hides_disabled_provider_with_manual_only_access_and_restores_when_reenabled() {
    use icebow_client::{Link, Update};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn TeamsDisabledBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-settings-teams-disabled-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);
            let desk = Desk::test_with_homes(&[mac_home, pc_home]);
            let hosts = untracked(|| desk.hosts());
            let mac = hosts[0];
            let pc = hosts[1];

            // Mac is connected with Qwen closed and Codex absent; PC is offline (no settings yet).
            // Saved non-default team_access rules for Qwen and Codex must not surface either one.
            mac.hear_for_test(Update::Link(Link::Connected));
            pc.hear_for_test(Update::Host("ROCKYPC".into()));
            mac.hear_for_test(Update::Settings(Box::new(HostSettings {
                name: "RockyMac".into(),
                agents: vec![
                    agent_offer("agy", "Antigravity", true, false),
                    agent_offer("grok", "Grok Build", true, false),
                    agent_offer("codex-acp", "Codex", false, false),
                    agent_offer("qwen", "Qwen Code", true, true),
                ],
                ..HostSettings::default()
            })));
            desk.update_agent_prefs(|p| {
                p.team_access.insert("qwen".into(), SyncedText { updated_ms: 500, text: "manual_only".into() });
                p.team_access.insert("codex-acp".into(), SyncedText { updated_ms: 500, text: "ask".into() });
            });

            let dir_to_clean = root;
            cleanup(move || {
                mac.end();
                pc.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            view()
                .flex_1()
                .p_4()
                .gap_3()
                .child(
                    nsh_base::button()
                        .test_id("reenable-qwen")
                        .on_press(move || {
                            mac.hear_for_test(Update::Settings(Box::new(HostSettings {
                                name: "RockyMac".into(),
                                agents: vec![
                                    agent_offer("agy", "Antigravity", true, false),
                                    agent_offer("grok", "Grok Build", true, false),
                                    agent_offer("codex-acp", "Codex", false, false),
                                    agent_offer("qwen", "Qwen Code", true, false),
                                ],
                                ..HostSettings::default()
                            })));
                        })
                        .child(text("Re-enable Qwen")),
                )
                .child(super::teams::teams(desk))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TeamsDisabledBench>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size { width: px(900.0), height: px(760.0) };
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:agy").unwrap();
    app.wait_for("text:Grok Build").unwrap();
    app.wait_for_gone("text:Qwen Code", std::time::Duration::from_secs(2)).unwrap();
    app.wait_for_gone("text:Codex", std::time::Duration::from_secs(2)).unwrap();

    app.press("id:reenable-qwen").unwrap();
    app.wait_for("text:Qwen Code").unwrap();
    app.wait_for("text:/Refuses agent start and consult calls/").unwrap();
}

#[test]
fn agy_on_a_computer_that_still_names_it_antigravity_goes_by_agy_with_its_synced_options() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{AgentOption, OptionChoice};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn OlderComputerBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-settings-agy-older-{}", std::process::id()));
            let homes = [root.join("mac"), root.join("pc")];
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let desk = Desk::test_with_homes(&homes);
            let hosts = untracked(|| desk.hosts());
            let (mac, pc) = (hosts[0], hosts[1]);
            let choice = |value: &str, name: &str| OptionChoice {
                value: value.into(),
                name: name.into(),
                ..OptionChoice::default()
            };
            let model = AgentOption {
                id: "model".into(),
                name: "Model".into(),
                category: "model".into(),
                choices: vec![choice("flash", "Gemini Flash"), choice("pro", "Gemini Pro")],
                chosen: "flash".into(),
                ..AgentOption::default()
            };
            let older = AgentOffer { options: vec![model], ..agent_offer("agy", "Antigravity", true, false) };
            mac.hear_for_test(Update::Link(Link::Connected));
            pc.hear_for_test(Update::Link(Link::Connected));
            pc.hear_for_test(Update::Host("ROCKYPC".into()));
            mac.hear_for_test(Update::Settings(Box::new(HostSettings {
                name: "RockyMac".into(),
                agents: vec![agent_offer("agy", "agy", false, false)],
                ..HostSettings::default()
            })));
            pc.hear_for_test(Update::Settings(Box::new(HostSettings {
                name: "ROCKYPC".into(),
                agents: vec![older],
                ..HostSettings::default()
            })));
            desk.update_agent_prefs(|p| {
                p.options.insert("agy:model".into(), SyncedText { updated_ms: 500, text: "pro".into() });
            });
            cleanup(move || {
                mac.end();
                pc.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            super::agents::agent(desk, signal(Some(super::AGENT)))
        })
    }

    let mut config = EngineConfig::new(Root::of::<OlderComputerBench>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size { width: px(1100.0), height: px(1400.0) };
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;

    app.wait_for("id:agents-detail-header >> text:/^agy$/")?;
    app.wait_for("text:Gemini Pro")?;
    let screen = app.screen();
    assert_eq!(screen.count("text:Antigravity")?, 0);
    assert_eq!(screen.count("label:/^Antigravity/")?, 0);
    Ok(())
}
