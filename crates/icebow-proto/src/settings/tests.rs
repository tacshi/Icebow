use super::*;

#[test]
fn settings_from_an_older_host_read_with_what_it_did_not_say_left_empty() {
    let older: HostSettings = serde_json::from_str(r#"{"name":"Ada's Mac","later":true}"#).unwrap();
    assert_eq!(older.name, "Ada's Mac");
    assert!(older.agents.is_empty() && older.taking.is_none());
    assert_eq!(older.keep_awake, KeepAwake::WhileBusy);
    assert!(!older.awake_now);
    let offer: AgentOffer = serde_json::from_str(r#"{"id":"codex-acp","name":"Codex","found":true}"#).unwrap();
    assert!(offer.quota.is_none());
}

#[test]
fn keep_awake_round_trips_and_parses_aliases() {
    for mode in [KeepAwake::Off, KeepAwake::WhileBusy, KeepAwake::Always] {
        assert_eq!(KeepAwake::parse(mode.as_str()), Some(mode));
        let wire = serde_json::to_string(&mode).unwrap();
        assert_eq!(serde_json::from_str::<KeepAwake>(&wire).unwrap(), mode);
    }
    assert_eq!(KeepAwake::parse("while-busy"), Some(KeepAwake::WhileBusy));
    assert_eq!(KeepAwake::parse("busy"), Some(KeepAwake::WhileBusy));
    assert_eq!(KeepAwake::parse("unknown"), None);
}

#[test]
fn agent_source_round_trips_and_parses_aliases() {
    for mode in [AgentSource::Auto, AgentSource::Global, AgentSource::Managed, AgentSource::Custom] {
        assert_eq!(AgentSource::parse(mode.as_str()), Some(mode));
        let wire = serde_json::to_string(&mode).unwrap();
        assert_eq!(serde_json::from_str::<AgentSource>(&wire).unwrap(), mode);
    }
    assert_eq!(AgentSource::parse(""), Some(AgentSource::Auto));
    assert_eq!(AgentSource::parse("existing"), Some(AgentSource::Global));
    assert_eq!(AgentSource::parse("icebow"), Some(AgentSource::Managed));
    assert_eq!(AgentSource::parse("custom_path"), Some(AgentSource::Custom));
    assert_eq!(AgentSource::parse("bogus"), None);
    assert!(HostSettings::default().prefers_global_agents());
}

#[test]
fn proxy_settings_validate_normalize_and_redact() {
    for mode in [ProxyMode::System, ProxyMode::None, ProxyMode::Custom] {
        assert_eq!(ProxyMode::parse(mode.as_str()), Some(mode));
        let wire = serde_json::to_string(&mode).unwrap();
        assert_eq!(serde_json::from_str::<ProxyMode>(&wire).unwrap(), mode);
    }
    assert_eq!(ProxyMode::parse("off"), Some(ProxyMode::None));
    assert_eq!(ProxyMode::parse("direct"), Some(ProxyMode::None));
    assert_eq!(ProxyMode::parse("auto"), Some(ProxyMode::System));
    assert_eq!(ProxyMode::parse("manual"), Some(ProxyMode::Custom));
    assert_eq!(ProxyMode::parse("wat"), None);

    assert_eq!(ProxySettings::validate_url("127.0.0.1:7890"), Ok("http://127.0.0.1:7890".into()));
    assert_eq!(ProxySettings::validate_url("HTTP://127.0.0.1:7890"), Ok("http://127.0.0.1:7890".into()));
    assert_eq!(
        ProxySettings::validate_url("socks5h://alice:secret@127.0.0.1:1080"),
        Ok("socks5h://alice:secret@127.0.0.1:1080".into())
    );
    assert_eq!(ProxySettings::validate_url("http://[::1]:7890"), Ok("http://[::1]:7890".into()));
    assert!(ProxySettings::validate_url("").is_err());
    assert!(ProxySettings::validate_url("ftp://127.0.0.1:21").is_err());
    assert!(ProxySettings::validate_url("http://127.0.0.1:99999").is_err());
    assert!(ProxySettings::validate_url("http://127.0.0.1:0").is_err());
    assert!(ProxySettings::validate_url("http://").is_err());
    assert!(ProxySettings::validate_url("http://[::1:7890").is_err());
    assert!(ProxySettings::validate_url("http://bad host:7890").is_err());

    assert_eq!(ProxySettings::redact_url("http://alice:secret@proxy.corp:8080"), "http://<redacted>@proxy.corp:8080");
    assert_eq!(ProxySettings::redact_url("http://127.0.0.1:7890"), "http://127.0.0.1:7890");
    assert_eq!(
        ProxySettings::normalize_no_proxy(" localhost ; 127.0.0.1, LOCALHOST , .local \n"),
        "localhost,127.0.0.1,.local"
    );

    let custom_empty = ProxySettings { mode: ProxyMode::Custom, url: String::new(), no_proxy: String::new() };
    assert!(custom_empty.normalized().is_err());

    let older: HostSettings = serde_json::from_str(r#"{"name":"Mac"}"#).unwrap();
    assert_eq!(older.proxy, ProxySettings::default());
    assert!(older.proxy.is_default());
}

#[test]
fn binding_window_picks_lowest_remaining_then_shortest_window_then_earliest_reset() {
    let quota = AgentQuota {
        windows: vec![
            QuotaWindow {
                id: "7d".into(),
                label: "Weekly".into(),
                remaining_pct: 64,
                window_mins: 10_080,
                resets_at_ms: 500_000,
                ..Default::default()
            },
            QuotaWindow {
                id: "5h".into(),
                label: "5-hour".into(),
                remaining_pct: 18,
                window_mins: 300,
                resets_at_ms: 900_000,
                ..Default::default()
            },
        ],
        ..AgentQuota::default()
    };
    assert_eq!(quota.binding_window().map(|w| w.id.as_str()), Some("5h"));
    assert!(!quota.is_spent());

    let tied = AgentQuota {
        windows: vec![
            QuotaWindow {
                id: "7d".into(),
                label: "Weekly".into(),
                remaining_pct: 20,
                window_mins: 10_080,
                resets_at_ms: 100_000,
                ..Default::default()
            },
            QuotaWindow {
                id: "5h".into(),
                label: "5-hour".into(),
                remaining_pct: 20,
                window_mins: 300,
                resets_at_ms: 200_000,
                ..Default::default()
            },
        ],
        ..AgentQuota::default()
    };
    assert_eq!(tied.binding_window().map(|w| w.id.as_str()), Some("5h"));

    let spent = AgentQuota {
        windows: vec![QuotaWindow { id: "5h".into(), label: "5-hour".into(), remaining_pct: 0, ..Default::default() }],
        ..AgentQuota::default()
    };
    assert!(spent.is_spent());
}

#[test]
fn summary_window_prefers_gemini_five_hour_then_weekly_then_binding() {
    let single_5h = AgentQuota {
        windows: vec![
            QuotaWindow {
                id: "5h".into(),
                label: "5-hour".into(),
                remaining_pct: 100,
                window_mins: 300,
                resets_at_ms: 0,
                ..Default::default()
            },
            QuotaWindow {
                id: "7d".into(),
                label: "Weekly".into(),
                remaining_pct: 75,
                window_mins: 10_080,
                resets_at_ms: 0,
                ..Default::default()
            },
        ],
        ..AgentQuota::default()
    };
    assert_eq!(single_5h.summary_window().map(|w| w.id.as_str()), Some("5h"));

    let multi_5h = AgentQuota {
        windows: vec![
            QuotaWindow {
                id: "gemini-5h".into(),
                label: "Gemini · 5-hour".into(),
                remaining_pct: 45,
                window_mins: 300,
                resets_at_ms: 0,
                ..Default::default()
            },
            QuotaWindow {
                id: "gemini-7d".into(),
                label: "Gemini · Weekly".into(),
                remaining_pct: 56,
                window_mins: 10_080,
                resets_at_ms: 0,
                ..Default::default()
            },
            QuotaWindow {
                id: "claude-5h".into(),
                label: "Claude/GPT · 5-hour".into(),
                remaining_pct: 0,
                window_mins: 300,
                resets_at_ms: 0,
                ..Default::default()
            },
            QuotaWindow {
                id: "claude-7d".into(),
                label: "Claude/GPT · Weekly".into(),
                remaining_pct: 50,
                window_mins: 10_080,
                resets_at_ms: 0,
                ..Default::default()
            },
        ],
        ..AgentQuota::default()
    };
    assert_eq!(multi_5h.summary_window().map(|w| w.id.as_str()), Some("gemini-5h"));

    let claude_first = AgentQuota {
        windows: vec![
            QuotaWindow {
                id: "3p-5h".into(),
                label: "Claude/GPT · 5-hour".into(),
                remaining_pct: 100,
                window_mins: 300,
                pool: "Claude/GPT".into(),
                ..Default::default()
            },
            QuotaWindow {
                id: "gemini-5h".into(),
                label: "Gemini · 5-hour".into(),
                remaining_pct: 91,
                window_mins: 300,
                pool: "Gemini".into(),
                ..Default::default()
            },
        ],
        ..AgentQuota::default()
    };
    assert_eq!(claude_first.summary_window().map(|w| w.id.as_str()), Some("gemini-5h"));

    let weekly_only = AgentQuota {
        windows: vec![QuotaWindow {
            id: "7d".into(),
            label: "Weekly".into(),
            remaining_pct: 75,
            window_mins: 10_080,
            resets_at_ms: 0,
            ..Default::default()
        }],
        ..AgentQuota::default()
    };
    assert_eq!(weekly_only.summary_window().map(|w| w.id.as_str()), Some("7d"));

    let session_fallback = AgentQuota {
        windows: vec![QuotaWindow {
            id: "session".into(),
            label: "Session".into(),
            remaining_pct: 0,
            window_mins: 0,
            resets_at_ms: 1_000,
            ..Default::default()
        }],
        spent: true,
        ..AgentQuota::default()
    };
    assert_eq!(session_fallback.summary_window().map(|w| w.id.as_str()), Some("session"));
}

fn window(id: &str, pool: &str, models: &[&str], remaining_pct: u8, window_mins: u64) -> QuotaWindow {
    QuotaWindow {
        id: id.into(),
        label: id.into(),
        remaining_pct,
        window_mins,
        pool: pool.into(),
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        ..Default::default()
    }
}

fn antigravity(windows: Vec<QuotaWindow>) -> AgentQuota {
    AgentQuota { windows, ..AgentQuota::default() }
}

const GEMINI: &[&str] = &["Gemini 4 Neon", "Gemini 4 Carbon", "Orchestrator (Argon)"];
const THIRD: &[&str] = &["Claude Opus 5.5", "Claude Sonnet 5.5"];

fn split_pools() -> AgentQuota {
    antigravity(vec![
        window("gemini-weekly", "Gemini", GEMINI, 16, WEEKLY_MINS),
        window("gemini-5h", "Gemini", GEMINI, 96, FIVE_HOUR_MINS),
        window("3p-weekly", "Claude/GPT", THIRD, 4, WEEKLY_MINS),
        window("3p-5h", "Claude/GPT", THIRD, 100, FIVE_HOUR_MINS),
        window("argon-weekly-1", "Argon", &["Gemini 4 Argon"], 42, WEEKLY_MINS),
    ])
}

fn glanced<'a>(quota: &'a AgentQuota, model: Option<&str>) -> Option<&'a str> {
    quota.glance_window(model).map(|w| w.id.as_str())
}

#[test]
fn glance_shows_the_chosen_models_pool_five_hour_window() {
    let quota = split_pools();
    assert_eq!(glanced(&quota, Some("Gemini 4 Neon")), Some("gemini-5h"));
    assert_eq!(glanced(&quota, Some("gemini 4 carbon (high)")), Some("gemini-5h"));
    assert_eq!(glanced(&quota, Some("Claude Sonnet 5.5")), Some("3p-5h"));
}

#[test]
fn glance_falls_back_to_the_pools_weekly_window() {
    let quota = split_pools();
    assert_eq!(glanced(&quota, Some("Gemini 4 Argon")), Some("argon-weekly-1"));
    let no_gemini_5h = antigravity(vec![
        window("gemini-weekly", "Gemini", GEMINI, 16, WEEKLY_MINS),
        window("3p-5h", "Claude/GPT", THIRD, 100, FIVE_HOUR_MINS),
    ]);
    assert_eq!(glanced(&no_gemini_5h, Some("Gemini 4 Neon")), Some("gemini-weekly"));
}

#[test]
fn glance_without_a_named_model_shows_the_first_pool() {
    let quota = split_pools();
    assert_eq!(glanced(&quota, None), Some("gemini-5h"));
    assert_eq!(glanced(&quota, Some("Some New Model")), Some("gemini-5h"));
}

#[test]
fn glance_shows_a_spent_window_over_a_full_five_hour_one() {
    let blocked_pool = antigravity(vec![
        window("gemini-weekly", "Gemini", GEMINI, 0, WEEKLY_MINS),
        window("gemini-5h", "Gemini", GEMINI, 96, FIVE_HOUR_MINS),
        window("3p-weekly", "Claude/GPT", THIRD, 0, WEEKLY_MINS),
    ]);
    assert_eq!(glanced(&blocked_pool, Some("Gemini 4 Neon")), Some("gemini-weekly"));
    let one_pool = antigravity(vec![window("5h", "", &[], 100, FIVE_HOUR_MINS), window("7d", "", &[], 0, WEEKLY_MINS)]);
    assert_eq!(glanced(&one_pool, Some("Claude Sonnet 5.5")), Some("7d"));
    // Another pool being spent does not touch the chosen one.
    assert_eq!(glanced(&split_pools(), Some("Gemini 4 Neon")), Some("gemini-5h"));
}

#[test]
fn glance_on_a_single_pool_agent_prefers_its_five_hour_window() {
    let quota = antigravity(vec![window("5h", "", &[], 51, FIVE_HOUR_MINS), window("7d", "", &[], 30, WEEKLY_MINS)]);
    assert_eq!(glanced(&quota, Some("Claude Sonnet 5.5")), Some("5h"));
    assert_eq!(glanced(&quota, None), Some("5h"));
    let odd = antigravity(vec![window("day", "", &[], 70, 1_440), window("month", "", &[], 20, 43_200)]);
    assert_eq!(glanced(&odd, None), Some("month"));
    assert_eq!(glanced(&AgentQuota::default(), None), None);
}

#[test]
fn binding_window_for_stays_in_selected_or_gemini_pool() {
    let quota = split_pools();
    // Gemini pool has weekly 16% and 5h 96%; Claude/GPT has weekly 4% — Gemini model reads Gemini's 16%.
    assert_eq!(quota.binding_window_for(Some("Gemini 4 Neon")).map(|w| w.id.as_str()), Some("gemini-weekly"));
    assert!(!quota.is_spent_for(Some("Gemini 4 Neon")));
    // Explicit Claude model reads Claude/GPT's 4%.
    assert_eq!(quota.binding_window_for(Some("Claude Opus 5.5")).map(|w| w.id.as_str()), Some("3p-weekly"));
    // Unknown/omitted model prefers Gemini even when Claude/GPT is listed first and spent.
    let claude_first = antigravity(vec![
        window("3p-weekly", "Claude/GPT", THIRD, 0, WEEKLY_MINS),
        window("3p-5h", "Claude/GPT", THIRD, 100, FIVE_HOUR_MINS),
        window("gemini-weekly", "Gemini", GEMINI, 5, WEEKLY_MINS),
        window("gemini-5h", "Gemini", GEMINI, 96, FIVE_HOUR_MINS),
    ]);
    assert_eq!(claude_first.binding_window_for(None).map(|w| w.id.as_str()), Some("gemini-weekly"));
    assert_eq!(claude_first.binding_window_for(Some("Unknown Model")).map(|w| w.id.as_str()), Some("gemini-weekly"));
    assert!(!claude_first.is_spent_for(None));
    assert!(claude_first.is_spent_for(Some("Claude Opus 5.5")));
    assert_eq!(glanced(&claude_first, None), Some("gemini-5h"));

    // Legacy payloads without `pool` still keep Gemini windows separate from Claude/GPT windows.
    let legacy = antigravity(vec![
        window("3p-weekly", "", &[], 1, WEEKLY_MINS),
        window("gemini-weekly", "", &[], 12, WEEKLY_MINS),
        window("gemini-5h", "", &[], 90, FIVE_HOUR_MINS),
    ]);
    assert_eq!(legacy.binding_window_for(None).map(|w| w.id.as_str()), Some("gemini-weekly"));
}

#[test]
fn machine_info_summary_and_wire_compat() {
    let empty = MachineInfo::default();
    assert!(empty.is_empty());
    assert_eq!(empty.summary("macOS"), "macOS");
    assert_eq!(empty.summary(""), "?");

    let info = MachineInfo {
        os_version: "Windows 11".into(),
        arch: "x86_64".into(),
        cpu: "AMD Ryzen 9 7950X".into(),
        cores: 32,
        memory_mb: 65_536,
        gpus: vec![MachineGpu { name: "NVIDIA GeForce RTX 4090".into(), vram_mb: 24_564 }],
        capabilities: vec!["cuda".into(), "docker".into()],
        note: "Primary CUDA build box".into(),
    };
    assert!(!info.is_empty());
    assert_eq!(
        info.summary("Windows"),
        "Windows 11, x86_64 \u{b7} AMD Ryzen 9 7950X (32 cores) \u{b7} 64 GB RAM \u{b7} NVIDIA GeForce RTX 4090 (24 GB)"
    );

    let settings = HostSettings {
        name: "Studio PC".into(),
        system: "Windows".into(),
        machine: info.clone(),
        ..HostSettings::default()
    };
    let wire = serde_json::to_value(&settings).unwrap();
    assert_eq!(serde_json::from_value::<HostSettings>(wire).unwrap().machine, info);

    // Older host payload without `machine` deserializes cleanly.
    let legacy = serde_json::json!({ "name": "Old Mac", "system": "macOS" });
    let decoded: HostSettings = serde_json::from_value(legacy).unwrap();
    assert!(decoded.machine.is_empty());
    assert_eq!(decoded.machine.summary(&decoded.system), "macOS");
}

#[test]
fn clean_rex_pwd_strips_osc7_file_uri_and_decodes_percent_escapes() {
    assert_eq!(clean_rex_pwd("file://RockyMac.local/Users/shibang"), "/Users/shibang");
    assert_eq!(clean_rex_pwd("file:///Users/shibang/My%20Project"), "/Users/shibang/My Project");
    assert_eq!(clean_rex_pwd("FILE://host/C:/Users/dev/Icebow"), "C:/Users/dev/Icebow");
    assert_eq!(clean_rex_pwd("file:///C:/Users/dev"), "C:/Users/dev");
    assert_eq!(clean_rex_pwd("~/code/icebow"), "~/code/icebow");
    assert_eq!(clean_rex_pwd("/Users/shibang/code"), "/Users/shibang/code");
    // Multi-byte UTF-8 paths where byte index 7 falls inside a multi-byte codepoint:
    assert_eq!(clean_rex_pwd("/home/日本"), "/home/日本");
    assert_eq!(clean_rex_pwd("~/项目/测试"), "~/项目/测试");
    assert_eq!(clean_rex_pwd("FILE://RockyMac.local/Users/日本"), "/Users/日本");
    assert_eq!(clean_rex_pwd("file://RockyMac.local/Users/%E6%97%A5%E6%9C%AC"), "/Users/日本");
}

#[test]
fn rex_agent_pane_detection_distinguishes_agents_from_shells() {
    // Plain interactive shells (including directories named Icebow or matching agent names).
    assert!(!is_rex_agent_pane(None, None, None, None));
    assert!(!is_rex_agent_pane(None, Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("zsh"), Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("-bash"), Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("/bin/zsh"), Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("shibang@RockyMac:~/Code/personal/rust/Icebow"), Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("shibang@RockyMac:~/Code/codex"), Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("user@devbox: ~/claude"), Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("~/Code/opencode"), Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("/Users/dev/gemini"), Some("shell"), None, None));
    assert!(!is_rex_agent_pane(Some("C:\\Users\\dev\\codex"), Some("shell"), None, None));
    // Stale agent block label after returning to a shell prompt does not trigger.
    assert!(!is_rex_agent_pane(Some("shibang@RockyMac:~/Code/Icebow"), Some("claude"), None, None));
    // Explicit shell program_kind overrides everything.
    assert!(!is_rex_agent_pane(Some("Claude Code"), Some("claude"), Some("idle"), Some("shell")));
    // Bare shell title with OSC 7501 state but no non-shell kind stays hidden.
    assert!(!is_rex_agent_pane(Some("zsh"), Some("shell"), Some("done"), None));

    // Coding agents via title, OSC 7501 status, or fallback block_label.
    assert!(is_rex_agent_pane(Some("Claude Code - icebow"), Some("shell"), None, None));
    assert!(is_rex_agent_pane(Some("✳ Claude Code"), Some("shell"), None, None));
    assert!(is_rex_agent_pane(Some("codex"), Some("shell"), None, None));
    assert!(is_rex_agent_pane(Some("OpenCode"), None, None, None));
    assert!(is_rex_agent_pane(Some("agy"), None, None, None));
    assert!(is_rex_agent_pane(None, Some("claude"), None, None));
    assert!(is_rex_agent_pane(Some("agent"), None, Some("blocked"), Some("agent")));
    assert!(is_rex_agent_pane(Some("zsh"), None, Some("working"), Some("agent")));
    assert!(is_rex_agent_pane(Some("shibang@RockyMac:~/Code/Icebow"), Some("shell"), Some("working"), None));

    // Errored agents can be handed off in the UI, but must not receive automated reply_back input.
    assert!(is_rex_agent_pane(Some("agent"), None, Some("error"), None));
    assert!(!is_rex_safe_reply_back_pane(Some("agent"), Some("error"), None));
}

#[test]
fn rex_local_machine_matching_handles_tailscale_unix_loopback_and_custom_labels() {
    assert!(rex_endpoint_is_local("unix:///Users/shibang/Library/Application Support/rex/server.sock"));
    assert!(rex_endpoint_is_local("http://127.0.0.1:7297"));
    assert!(rex_endpoint_is_local("localhost:7297"));
    assert!(!rex_endpoint_is_local("rockymac-rex.taild4099.ts.net"));
    assert!(!rex_endpoint_is_local("ssh://shibang@66.112.219.194"));

    let names = ["RockyMac", "icebow-rockymac.taild4099.ts.net"];
    assert!(rex_endpoint_matches_machine("rockymac-rex.taild4099.ts.net", &names));
    assert!(rex_endpoint_matches_machine("rockymac-rex-1.taild4099.ts.net", &names));
    assert!(rex_endpoint_matches_machine("rockymac.taild4099.ts.net", &names));
    assert!(rex_endpoint_matches_machine("rex-rockymac.taild4099.ts.net", &names));
    assert!(rex_endpoint_matches_machine("unix:///tmp/server.sock", &names));
    assert!(!rex_endpoint_matches_machine("rockypc-rex.taild4099.ts.net", &names));
    assert!(!rex_endpoint_matches_machine("studio-rex.taild4099.ts.net", &names));
    assert!(!rex_endpoint_matches_machine("ssh://shibang@66.112.219.194", &names));
    assert!(!rex_endpoint_matches_machine("rockymac-2-rex.taild4099.ts.net", &names));

    let apostrophe = ["Rocky's MacBook Pro"];
    assert!(rex_endpoint_matches_machine("rockys-macbook-pro-rex.tail123.ts.net", &apostrophe));
    assert!(rex_endpoint_matches_machine("rocky-s-macbook-pro-rex.tail123.ts.net", &apostrophe));

    // Default Tailscale/local labels are eligible for "This Mac" / real computer name replacement.
    assert!(rex_label_is_default_for_local_machine("rockymac-rex", "rockymac-rex.taild4099.ts.net", &names));
    assert!(rex_label_is_default_for_local_machine("RockyMac", "rockymac-rex.taild4099.ts.net", &names));
    assert!(rex_label_is_default_for_local_machine("server", "unix:///tmp/server.sock", &names));
    assert!(rex_label_is_default_for_local_machine("127.0.0.1", "http://127.0.0.1:7297", &names));
    // Explicit custom nicknames set by the user are preserved.
    assert!(!rex_label_is_default_for_local_machine("Work Rig", "rockymac-rex.taild4099.ts.net", &names));
    assert!(!rex_label_is_default_for_local_machine("HomeMac", "http://127.0.0.1:7297", &names));
}
