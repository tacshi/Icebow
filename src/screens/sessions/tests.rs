use alton_client::Link;
use alton_proto::HostSettings;

use super::{
    chrome::{list_away_for, show_in_quota_strip, updates_of},
    composer::{self, ways_on},
    feed::{
        StoppedResumeKind, fallback_agents, gave_up_failover_note, paused_failover_note, projects_line, stopped_line,
        stopped_resume_kind,
    },
    pages::keep_order,
};
use crate::ui::{Adding, Updates, Updating};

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
fn quota_strip_hides_unsupported_and_keeps_supported_on_failed_fetch() {
    let offer = |found, disabled, signed_in, quota_supported, has_quota: bool| alton_proto::AgentOffer {
        found,
        disabled,
        signed_in,
        quota_supported,
        quota: has_quota.then(alton_proto::AgentQuota::default),
        ..alton_proto::AgentOffer::default()
    };
    assert!(!show_in_quota_strip(&offer(false, false, Some(true), true, true)), "uninstalled providers stay hidden");
    assert!(!show_in_quota_strip(&offer(true, true, Some(true), true, true)), "disabled providers stay hidden");
    assert!(!show_in_quota_strip(&offer(true, false, Some(false), true, false)), "signed-out providers stay hidden");
    assert!(
        !show_in_quota_strip(&offer(true, false, Some(false), true, true)),
        "signed-out providers hide even stale quota"
    );
    assert!(
        !show_in_quota_strip(&offer(true, false, None, true, false)),
        "installed providers never signed in stay hidden"
    );
    assert!(
        !show_in_quota_strip(&offer(true, false, Some(true), false, false)),
        "signed-in providers without quota support stay hidden"
    );
    assert!(
        show_in_quota_strip(&offer(true, false, Some(true), true, false)),
        "signed-in quota-supported providers still show when fetch fails or is loading"
    );
    assert!(show_in_quota_strip(&offer(true, false, Some(true), true, true)), "signed-in providers with quota show");
    assert!(show_in_quota_strip(&offer(true, false, None, false, true)), "passive quota snapshot still surfaces");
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

#[test]
fn stopped_resume_kind_distinguishes_interrupted_user_stopped_and_suppressed_states() {
    let base = alton_proto::SessionSummary {
        title: "Work".into(),
        state: alton_proto::SessionState::Stopped,
        says: "Interrupted: the host stopped while this was running.".into(),
        settled: false,
        ..super::inbox::gone(&alton_proto::SessionId("w1".into()))
    };
    assert_eq!(stopped_resume_kind(&base), Some(StoppedResumeKind::Primary));

    let agent_failed = alton_proto::SessionSummary { says: "The agent stopped unexpectedly.".into(), ..base.clone() };
    assert_eq!(stopped_resume_kind(&agent_failed), Some(StoppedResumeKind::Primary));

    let user_stopped = alton_proto::SessionSummary { says: "Stopped by you.".into(), ..base.clone() };
    assert_eq!(stopped_resume_kind(&user_stopped), Some(StoppedResumeKind::Quiet));

    let paused = alton_proto::SessionSummary {
        paused: Some(alton_proto::Paused {
            agent: "claude".into(),
            name: "Claude Code".into(),
            why: String::new(),
            since_ms: 1,
            until_ms: 0,
        }),
        ..base.clone()
    };
    assert_eq!(stopped_resume_kind(&paused), None);

    let queued = alton_proto::SessionSummary {
        held: vec![alton_proto::Held { id: "h1".into(), text: "Next".into(), error: None }],
        ..base.clone()
    };
    assert_eq!(stopped_resume_kind(&queued), None);

    let settled = alton_proto::SessionSummary { settled: true, ..base.clone() };
    assert_eq!(stopped_resume_kind(&settled), None);

    let archived = alton_proto::SessionSummary { archived: true, ..base.clone() };
    assert_eq!(stopped_resume_kind(&archived), None);

    let done = alton_proto::SessionSummary { state: alton_proto::SessionState::Done, ..base };
    assert_eq!(stopped_resume_kind(&done), None);
}

#[test]
fn a_turn_that_stopped_by_itself_says_when_alton_retries_it_or_that_retrying_did_not_help() {
    use alton_proto::{Recovery, SessionId, SessionState, SessionSummary};

    use super::inbox::{gone, shown_state, when_line};

    let recovery = Recovery {
        turn: 1,
        attempts: 0,
        limit: 2,
        why: "The agent stopped unexpectedly".into(),
        retry_ms: 11_000,
        given_up: false,
    };
    let waits = SessionSummary {
        state: SessionState::Stopped,
        settled: false,
        says: "The agent stopped unexpectedly.".into(),
        recovery: Some(recovery.clone()),
        ..gone(&SessionId("w1".into()))
    };
    assert_eq!(stopped_resume_kind(&waits), Some(StoppedResumeKind::Retrying));
    assert_eq!(stopped_line(&waits, 1_000.0), "The agent stopped unexpectedly. Alton retries in a moment (1 of 2).");
    let later = Recovery { retry_ms: 1_000 + 3 * 60_000, ..recovery.clone() };
    let later = SessionSummary { recovery: Some(later), ..waits.clone() };
    assert_eq!(stopped_line(&later, 1_000.0), "The agent stopped unexpectedly. Alton retries in 3m (1 of 2).");
    assert_eq!(shown_state(&waits), SessionState::Running, "a retry that waits reads as work going on");
    assert_eq!(when_line(&waits, 1_000.0), "Retrying");

    let left = Recovery { attempts: 2, retry_ms: 0, given_up: true, ..recovery.clone() };
    let left = SessionSummary { recovery: Some(left), ..waits.clone() };
    assert_eq!(stopped_resume_kind(&left), Some(StoppedResumeKind::Primary));
    assert_eq!(stopped_line(&left, 1_000.0), "The agent stopped unexpectedly. It stopped again after 2 retries.");
    assert_eq!(shown_state(&left), SessionState::Waiting, "a session Alton gave up on needs the person");

    let running = Recovery { attempts: 1, retry_ms: 0, ..recovery };
    let just_stopped = SessionSummary { recovery: Some(running), ..waits };
    assert_eq!(stopped_line(&just_stopped, 1_000.0), "The agent stopped unexpectedly.");
    assert_eq!(shown_state(&just_stopped), SessionState::Stopped);

    assert_eq!(
        gave_up_failover_note("Claude Code", "Codex", 1),
        "Retrying Claude Code did not help. Codex picks up from what came before."
    );
}

#[test]
fn active_alton_count_excludes_settled_and_archived_sessions() {
    use alton_proto::{SessionId, SessionState, SessionSummary};

    use super::inbox::{gone, is_active_alton};

    let make = |state, settled, archived, pinned| SessionSummary {
        state,
        settled,
        archived,
        pinned,
        ..gone(&SessionId("w1".into()))
    };
    assert!(is_active_alton(&make(SessionState::Waiting, false, false, false)));
    assert!(is_active_alton(&make(SessionState::Running, false, false, false)));
    assert!(is_active_alton(&make(SessionState::Done, false, false, false)));
    assert!(is_active_alton(&make(SessionState::Done, true, false, true)), "pinned sessions stay above Settled");
    assert!(!is_active_alton(&make(SessionState::Done, true, false, false)), "settled sessions are folded");
    assert!(!is_active_alton(&make(SessionState::Done, false, true, false)), "archived sessions are hidden");
}
