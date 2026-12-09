use super::*;

#[test]
fn the_foot_says_what_is_updating_and_how_much_of_it_has_come() {
    let agent = |name: &str, version: &str, latest: &str| alton_proto::AgentOffer {
        name: name.into(),
        version: version.into(),
        latest: latest.into(),
        ..alton_proto::AgentOffer::default()
    };
    let mut settings = HostSettings { agents: vec![agent("Claude Code", "0.113.0", "")], ..HostSettings::default() };
    assert_eq!(updates_of(&settings), Updates::Unheard);
    settings.agents[0].latest = "0.114.0".into();
    assert_eq!(updates_of(&settings), Updates::Waiting);
    settings.updating = true;
    let looking = Updating { doing: "Checking for updates".into(), share: None, said: "".into() };
    assert_eq!(updates_of(&settings), Updates::Busy(looking));
    settings.agents[0].installing = true;
    settings.agents[0].fetched = Some(alton_proto::Fetched { done: 23_100_000, of: 46_200_000 });
    let updating = Updating { doing: "Updating Claude Code".into(), share: Some(0.5), said: "50%".into() };
    assert_eq!(updates_of(&settings), Updates::Busy(updating));
    settings.agents = vec![agent("Codex", "", "")];
    settings.agents[0].installing = true;
    let npm = Updating { doing: "Installing Codex".into(), share: None, said: "".into() };
    assert_eq!(updates_of(&settings), Updates::Busy(npm), "no size is said while npm installs it");
}

#[test]
fn a_phone_attaches_photos_and_files_and_a_computer_files_and_its_own_folders() {
    assert_eq!(ways_on(false, false), [Adding::Photos, Adding::Files]);
    assert_eq!(ways_on(false, true), [Adding::Photos, Adding::Files]);
    assert_eq!(ways_on(true, false), [Adding::Files, Adding::Folder]);
    assert_eq!(ways_on(true, true), [Adding::Files], "a folder elsewhere is not this computer's to send");
}

#[test]
fn a_session_with_no_project_says_so() {
    assert_eq!(projects_line(&[]), "No folder");
    assert_eq!(projects_line(&["storefront".into(), "storefront-web".into()]), "storefront · storefront-web");
}

#[test]
fn quota_strip_shows_only_logged_in_providers() {
    let offer = |found, signed_in, has_quota: bool| alton_proto::AgentOffer {
        found,
        signed_in,
        quota: has_quota.then(alton_proto::AgentQuota::default),
        ..alton_proto::AgentOffer::default()
    };
    assert!(!show_in_quota_strip(&offer(false, Some(true), true)), "uninstalled providers stay hidden");
    assert!(!show_in_quota_strip(&offer(true, Some(false), false)), "signed-out providers stay hidden");
    assert!(!show_in_quota_strip(&offer(true, Some(false), true)), "signed-out providers hide even stale quota");
    assert!(!show_in_quota_strip(&offer(true, None, false)), "installed providers never signed in stay hidden");
    assert!(show_in_quota_strip(&offer(true, Some(true), false)), "signed-in providers show while loading");
    assert!(show_in_quota_strip(&offer(true, Some(true), true)), "signed-in providers with quota show");
    assert!(show_in_quota_strip(&offer(true, None, true)), "passive quota snapshot still surfaces");
}

#[test]
fn the_projects_shown_keep_their_places_and_new_ones_come_in_by_how_recent_they_are() {
    let mut kept = Vec::new();
    assert_eq!(keep_order(&mut kept, vec!["tides", "harbour"], |name| *name), ["tides", "harbour"]);
    let used = keep_order(&mut kept, vec!["harbour", "build", "tides"], |name| *name);
    assert_eq!(used, ["tides", "harbour", "build"], "harbour used since moves nothing, build comes after it");
    assert_eq!(keep_order(&mut kept, vec!["build", "tides"], |name| *name), ["tides", "build"], "one removed goes");
    let added = keep_order(&mut kept, vec!["alton", "build", "tides"], |name| *name);
    assert_eq!(added, ["alton", "tides", "build"], "one just added, ranked first, comes first");
    assert_eq!(kept, ["alton", "tides", "build"]);
}

#[test]
fn localhost_urls_extract_port_and_path_for_remote_tunneling() {
    assert_eq!(parse_localhost_url("http://localhost:3000"), Some((3000, String::new())));
    assert_eq!(parse_localhost_url("http://127.0.0.1:5173/app?tab=1#top"), Some((5173, "/app?tab=1#top".to_owned())));
    assert_eq!(parse_localhost_url("http://[::1]:8080/api"), Some((8080, "/api".to_owned())));
    assert_eq!(parse_localhost_url("https://localhost:3000"), None);
    assert_eq!(parse_localhost_url("http://localhost:80"), None);
    assert_eq!(parse_localhost_url("http://example.com:3000"), None);
}

#[test]
fn fallback_agents_filters_unavailable_and_ranks_healthiest_first() {
    let with_pct = |pct: u8, spent: bool| alton_proto::AgentQuota {
        spent,
        windows: vec![alton_proto::QuotaWindow {
            id: "5h".into(),
            label: "5h".into(),
            remaining_pct: pct,
            window_mins: 300,
            resets_at_ms: 0,
            ..Default::default()
        }],
        ..alton_proto::AgentQuota::default()
    };
    let agent =
        |id: &str, name: &str, found: bool, disabled: bool, signed_in: Option<bool>, quota| alton_proto::AgentOffer {
            id: id.into(),
            name: name.into(),
            found,
            disabled,
            signed_in,
            quota,
            ..alton_proto::AgentOffer::default()
        };
    let agents = vec![
        agent("claude", "Claude Code", true, false, Some(true), Some(with_pct(0, true))),
        agent("uninstalled", "Missing", false, false, Some(true), None),
        agent("off", "Disabled", true, true, Some(true), None),
        agent("out", "Signed Out", true, false, Some(false), None),
        agent("spent", "Spent Agent", true, false, Some(true), Some(with_pct(0, true))),
        agent("low", "Low Quota", true, false, Some(true), Some(with_pct(15, false))),
        agent("unknown-login", "Unknown Login", true, false, None, Some(with_pct(90, false))),
        agent("codex", "Codex", true, false, Some(true), Some(with_pct(55, false))),
        agent("agy", "Antigravity", true, false, Some(true), Some(with_pct(85, false))),
    ];
    let picks: Vec<String> = fallback_agents(&agents, "Claude Code", "claude", &[]).into_iter().map(|a| a.id).collect();
    assert_eq!(picks, vec!["agy", "codex", "unknown-login", "low"]);

    let ordered: Vec<String> = fallback_agents(&agents, "Claude Code", "claude", &["low".into(), "codex".into()])
        .into_iter()
        .map(|a| a.id)
        .collect();
    assert_eq!(ordered, vec!["low", "codex", "agy", "unknown-login"]);
}

#[test]
fn unified_sessions_list_title_clears_when_any_paired_computer_is_connected() {
    assert_eq!(list_away_for(&[], false), "");
    assert_eq!(list_away_for(&[Link::Unreachable], false), "Out of reach");
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Connected], false), "");
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Connecting], false), "Connecting\u{2026}");
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Lost("gone".into())], false), "Out of reach");
}

#[test]
fn paused_failover_note_includes_reset_countdown_when_known() {
    let paused = alton_proto::Paused {
        agent: "claude".into(),
        name: "Claude Code".into(),
        why: String::new(),
        since_ms: 1_000,
        until_ms: 1_000 + 45 * 60 * 1_000,
    };
    let with_reset = paused_failover_note(&paused, 1_000.0, "Codex", 1);
    assert_eq!(with_reset, "Claude Code resets in 45m. Codex picks up from what came before.");

    let no_reset = alton_proto::Paused { until_ms: 0, ..paused };
    let multi = paused_failover_note(&no_reset, 1_000.0, "Codex", 2);
    assert_eq!(multi, "Claude Code cannot work right now. The next agent picks up from what came before.");
}

#[test]
fn session_mention_offer_subtitle_shows_computer_title_and_time() {
    assert_eq!(
        composer::session_offer_under("Fix CI Failure on PR", Some("RockyMac"), "4m"),
        "RockyMac \u{00b7} Fix CI Failure on PR \u{00b7} 4m"
    );
    assert_eq!(composer::session_offer_under("Fix CI Failure on PR", None, "4m"), "Fix CI Failure on PR \u{00b7} 4m");
    assert_eq!(composer::session_offer_under("", Some("ROCKYPC"), "11m"), "ROCKYPC \u{00b7} 11m");
    assert_eq!(composer::session_offer_under("Debug Screen Recording Issue", None, ""), "Debug Screen Recording Issue");
}
