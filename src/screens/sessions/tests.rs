use std::rc::Rc;

use icebow_client::{By, Link, Step};
use icebow_proto::HostSettings;

use super::{
    chrome::{OfflinePeersSummary, format_offline_peers, list_away_for, show_in_quota_strip, updates_of},
    feed::{
        StoppedResumeKind, fallback_agents, gave_up_failover_note, paused_failover_note, stopped_line,
        stopped_resume_kind,
    },
    pages::keep_order,
};
use crate::ui::{Updates, Updating};

#[test]
fn the_foot_says_what_is_updating_and_how_much_of_it_has_come() {
    let agent = |name: &str, version: &str, latest: &str| icebow_proto::AgentOffer {
        name: name.into(),
        version: version.into(),
        latest: latest.into(),
        ..icebow_proto::AgentOffer::default()
    };
    let mut settings = HostSettings { agents: vec![agent("Claude Code", "0.113.0", "")], ..HostSettings::default() };
    assert_eq!(updates_of(&settings), Updates::Unheard);
    settings.agents[0].latest = "0.114.0".into();
    assert_eq!(updates_of(&settings), Updates::Waiting);
    settings.updating = true;
    let looking = Updating { doing: "Checking for agent updates".into(), share: None, said: "".into() };
    assert_eq!(updates_of(&settings), Updates::Busy(looking));
    settings.agents[0].installing = true;
    settings.agents[0].fetched = Some(icebow_proto::Fetched { done: 23_100_000, of: 46_200_000 });
    let updating = Updating { doing: "Updating Claude Code".into(), share: Some(0.5), said: "50%".into() };
    assert_eq!(updates_of(&settings), Updates::Busy(updating));
    settings.agents = vec![agent("Codex", "", "")];
    settings.agents[0].installing = true;
    let npm = Updating { doing: "Installing Codex".into(), share: None, said: "".into() };
    assert_eq!(updates_of(&settings), Updates::Busy(npm), "no size is said while npm installs it");
}

#[test]
fn quota_strip_hides_unsupported_and_keeps_supported_on_failed_fetch() {
    let offer = |found, disabled, signed_in, quota_supported, has_quota: bool| icebow_proto::AgentOffer {
        found,
        disabled,
        signed_in,
        quota_supported,
        quota: has_quota.then(icebow_proto::AgentQuota::default),
        ..icebow_proto::AgentOffer::default()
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
    let added = keep_order(&mut kept, vec!["icebow", "build", "tides"], |name| *name);
    assert_eq!(added, ["icebow", "tides", "build"], "one just added, ranked first, comes first");
    assert_eq!(kept, ["icebow", "tides", "build"]);
}

#[test]
fn fallback_agents_filters_unavailable_and_ranks_healthiest_first() {
    let with_pct = |pct: u8, spent: bool| icebow_proto::AgentQuota {
        spent,
        windows: vec![icebow_proto::QuotaWindow {
            id: "5h".into(),
            label: "5h".into(),
            remaining_pct: pct,
            window_mins: 300,
            resets_at_ms: 0,
            ..Default::default()
        }],
        ..icebow_proto::AgentQuota::default()
    };
    let agent =
        |id: &str, name: &str, found: bool, disabled: bool, signed_in: Option<bool>, quota| icebow_proto::AgentOffer {
            id: id.into(),
            name: name.into(),
            found,
            disabled,
            signed_in,
            quota,
            ..icebow_proto::AgentOffer::default()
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
    assert_eq!(list_away_for(&[], false, false), None);
    assert_eq!(list_away_for(&[Link::Unreachable], false, false), Some(("Connecting\u{2026}".into(), true)));
    assert_eq!(list_away_for(&[Link::Unreachable], false, true), Some(("Offline".into(), false)));
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Connected], false, false), None);
    assert_eq!(
        list_away_for(&[Link::Unreachable, Link::Connecting], false, false),
        Some(("Connecting\u{2026}".into(), true))
    );
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Unreachable], false, true), Some(("Offline".into(), false)));
    assert_eq!(
        list_away_for(&[Link::Unreachable, Link::Lost("gone".into())], false, false),
        Some(("Connecting\u{2026}".into(), true))
    );
    assert_eq!(
        list_away_for(&[Link::Unreachable, Link::Lost("gone".into())], false, true),
        Some(("Offline".into(), false))
    );
    assert_eq!(
        list_away_for(&[Link::Lost("a".into()), Link::Lost("b".into())], false, false),
        Some(("Disconnected".into(), false))
    );
    assert_eq!(list_away_for(&[Link::NoHost], false, false), Some(("Starting\u{2026}".into(), true)));
    assert_eq!(list_away_for(&[Link::NoHost], true, false), Some(("Not running".into(), false)));
}

#[test]
fn offline_peers_strip_formats_single_pair_and_many_computers() {
    assert_eq!(format_offline_peers(&[]), None);
    assert_eq!(
        format_offline_peers(&[("Studio PC", false)]),
        Some(OfflinePeersSummary { text: "Connecting to Studio PC\u{2026}".into(), settled: false })
    );
    assert_eq!(
        format_offline_peers(&[("Studio PC", true)]),
        Some(OfflinePeersSummary { text: "Studio PC offline".into(), settled: true })
    );
    assert_eq!(
        format_offline_peers(&[("RockyMac", true), ("Studio PC", false)]),
        Some(OfflinePeersSummary { text: "Connecting to RockyMac, Studio PC\u{2026}".into(), settled: false })
    );
    assert_eq!(
        format_offline_peers(&[("RockyMac", true), ("Studio PC", true)]),
        Some(OfflinePeersSummary { text: "RockyMac, Studio PC offline".into(), settled: true })
    );
    assert_eq!(
        format_offline_peers(&[("RockyMac", true), ("Studio PC", true), ("Mac Mini", true)]),
        Some(OfflinePeersSummary { text: "RockyMac and 2 others offline".into(), settled: true })
    );
}

#[test]
fn paused_failover_note_includes_reset_countdown_when_known() {
    let paused = icebow_proto::Paused {
        agent: "claude".into(),
        name: "Claude Code".into(),
        why: String::new(),
        since_ms: 1_000,
        until_ms: 1_000 + 45 * 60 * 1_000,
    };
    let with_reset = paused_failover_note(&paused, 1_000.0, "Codex", 1);
    assert_eq!(with_reset, "Claude Code resets in 45m. Codex picks up from what came before.");

    let no_reset = icebow_proto::Paused { until_ms: 0, ..paused };
    let multi = paused_failover_note(&no_reset, 1_000.0, "Codex", 2);
    assert_eq!(multi, "Claude Code cannot work right now. The next agent picks up from what came before.");
}

#[test]
fn stopped_resume_kind_distinguishes_interrupted_user_stopped_and_suppressed_states() {
    let base = icebow_proto::SessionSummary {
        title: "Work".into(),
        state: icebow_proto::SessionState::Stopped,
        says: "Interrupted: the host stopped while this was running.".into(),
        settled: false,
        ..super::inbox::gone(&icebow_proto::SessionId("w1".into()))
    };
    assert_eq!(stopped_resume_kind(&base), Some(StoppedResumeKind::Primary));

    let agent_failed = icebow_proto::SessionSummary { says: "The agent stopped unexpectedly.".into(), ..base.clone() };
    assert_eq!(stopped_resume_kind(&agent_failed), Some(StoppedResumeKind::Primary));

    let user_stopped = icebow_proto::SessionSummary { says: "Stopped by you.".into(), ..base.clone() };
    assert_eq!(stopped_resume_kind(&user_stopped), Some(StoppedResumeKind::Quiet));

    let paused = icebow_proto::SessionSummary {
        paused: Some(icebow_proto::Paused {
            agent: "claude".into(),
            name: "Claude Code".into(),
            why: String::new(),
            since_ms: 1,
            until_ms: 0,
        }),
        ..base.clone()
    };
    assert_eq!(stopped_resume_kind(&paused), None);

    let queued = icebow_proto::SessionSummary {
        held: vec![icebow_proto::Held { id: "h1".into(), text: "Next".into(), error: None }],
        ..base.clone()
    };
    assert_eq!(stopped_resume_kind(&queued), None);

    let settled = icebow_proto::SessionSummary { settled: true, ..base.clone() };
    assert_eq!(stopped_resume_kind(&settled), None);

    let archived = icebow_proto::SessionSummary { archived: true, ..base.clone() };
    assert_eq!(stopped_resume_kind(&archived), None);

    let done = icebow_proto::SessionSummary { state: icebow_proto::SessionState::Done, ..base.clone() };
    assert_eq!(stopped_resume_kind(&done), None);

    let prep_failed = icebow_proto::SessionSummary {
        prepare_failure: Some(icebow_proto::PrepareFailure {
            kind: icebow_proto::PrepareFailureKind::Auth,
            forge: Some(icebow_proto::ForgeKind::GitHub),
            forge_host: Some("github.com".into()),
            message: "GitHub sign-in expired while fetching acme/web.".into(),
            retryable: true,
        }),
        ..base
    };
    assert_eq!(stopped_resume_kind(&prep_failed), Some(StoppedResumeKind::PrepareFailure));
    assert_eq!(stopped_line(&prep_failed, 1_000.0), "GitHub sign-in expired while fetching acme/web.");
}

#[test]
fn a_turn_that_stopped_by_itself_says_when_icebow_retries_it_or_that_retrying_did_not_help() {
    use icebow_proto::{Recovery, SessionId, SessionState, SessionSummary};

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
    assert_eq!(stopped_line(&waits, 1_000.0), "The agent stopped unexpectedly. Icebow retries in a moment (1 of 2).");
    let later = Recovery { retry_ms: 1_000 + 3 * 60_000, ..recovery.clone() };
    let later = SessionSummary { recovery: Some(later), ..waits.clone() };
    assert_eq!(stopped_line(&later, 1_000.0), "The agent stopped unexpectedly. Icebow retries in 3m (1 of 2).");
    assert_eq!(shown_state(&waits), SessionState::Running, "a retry that waits reads as work going on");
    assert_eq!(when_line(&waits, 1_000.0), "Retrying");

    let left = Recovery { attempts: 2, retry_ms: 0, given_up: true, ..recovery.clone() };
    let left = SessionSummary { recovery: Some(left), ..waits.clone() };
    assert_eq!(stopped_resume_kind(&left), Some(StoppedResumeKind::Primary));
    assert_eq!(stopped_line(&left, 1_000.0), "The agent stopped unexpectedly. It stopped again after 2 retries.");
    assert_eq!(shown_state(&left), SessionState::Waiting, "a session Icebow gave up on needs the person");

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
fn stall_warning_copy_and_sidebar_when_line_reflect_quiet_tool_and_unresponsive_steer() {
    use icebow_proto::{SessionId, SessionState, SessionSummary, StallWarning};

    use super::feed::stall_warning_copy;
    use super::inbox::{gone, when_line};

    let now = 1_000_000.0;
    let tool_warn = StallWarning {
        since_ms: (now - 5.0 * 60_000.0) as u64,
        retry_at_ms: 0,
        step: "Upload universal Mac archive on updated proxy".into(),
        steered: false,
        checked_in: false,
        can_nudge: true,
    };
    let (title, badge, body) = stall_warning_copy(&tool_warn, now);
    assert_eq!(title, "Turn has gone quiet");
    assert_eq!(badge, "Quiet 5m");
    assert_eq!(
        body,
        "No progress on \u{201c}Upload universal Mac archive on updated proxy\u{201d} yet. Keep waiting, or restart?"
    );
    assert!(!body.contains("retries in"), "must not advertise automatic restart countdown: {body}");

    let checked_in_idle = StallWarning {
        since_ms: (now - 7.0 * 60_000.0) as u64,
        retry_at_ms: 0,
        step: String::new(),
        steered: false,
        checked_in: true,
        can_nudge: true,
    };
    let (c_title, c_badge, c_body) = stall_warning_copy(&checked_in_idle, now);
    assert_eq!(c_title, "Turn has gone quiet");
    assert_eq!(c_badge, "Quiet 7m");
    assert_eq!(c_body, "You asked the agent, but it hasn\u{2019}t replied yet. Keep waiting, or restart?");

    let steer_warn = StallWarning {
        since_ms: (now - 45_000.0) as u64,
        retry_at_ms: 0,
        step: "Upload universal Mac archive on updated proxy".into(),
        steered: true,
        checked_in: false,
        can_nudge: true,
    };
    let (s_title, s_badge, s_body) = stall_warning_copy(&steer_warn, now);
    assert_eq!(s_title, "No response to your message");
    assert_eq!(s_badge, "Quiet");
    assert_eq!(
        s_body,
        "Still on \u{201c}Upload universal Mac archive on updated proxy\u{201d}. Keep waiting, or restart the turn?"
    );

    let quiet_row = SessionSummary {
        state: SessionState::Running,
        settled: false,
        since_ms: (now - 8.0 * 60_000.0) as u64,
        stall_warning: Some(tool_warn),
        ..gone(&SessionId("w1442".into()))
    };
    assert_eq!(when_line(&quiet_row, now), "Quiet 5m");
}

#[test]
fn warm_pane_pool_preserves_stable_order_and_evicts_least_recently_used() {
    use super::pages::touch_warm_pool;

    let mut pool = Vec::new();
    let mut lru = Vec::new();

    assert!(touch_warm_pool(&mut pool, &mut lru, "a", 3));
    assert!(touch_warm_pool(&mut pool, &mut lru, "b", 3));
    assert!(touch_warm_pool(&mut pool, &mut lru, "c", 3));
    assert_eq!(pool, vec!["a", "b", "c"]);
    assert_eq!(lru, vec!["a", "b", "c"]);

    // Touching an already-cached tab updates LRU recency without mutating pool order.
    assert!(!touch_warm_pool(&mut pool, &mut lru, "a", 3));
    assert_eq!(pool, vec!["a", "b", "c"]);
    assert_eq!(lru, vec!["b", "c", "a"]);

    // Admitting a 4th tab evicts "b" (the least recently used), not "a".
    assert!(touch_warm_pool(&mut pool, &mut lru, "d", 3));
    assert_eq!(pool, vec!["a", "c", "d"]);
    assert_eq!(lru, vec!["c", "a", "d"]);
}

fn mk_step(by: By, text: &str, seq: u64) -> Step {
    Step {
        text: text.to_owned(),
        by,
        about: Vec::new(),
        from: None,
        drawn: None,
        canvas: None,
        plugin_card: None,
        role: None,
        spawned: None,
        compacted: None,
        detail: None,
        files: Vec::new(),
        mentions: Vec::new(),
        todos: Vec::new(),
        at: 1_700_000_000_000 + seq * 1_000,
        seq,
        point: None,
    }
}

#[test]
fn warm_session_tabs_isolate_cards_updates_and_cross_host_switching() -> Result<(), String> {
    use std::sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    use icebow_client::Update;
    use icebow_proto::{Request, SessionId, SessionState, SessionSummary};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::inbox::gone;
    use crate::{desk::Desk, keybindings::ActionId};

    type Outcome = Mutex<Option<Result<(), String>>>;
    static RESULT: OnceLock<Outcome> = OnceLock::new();
    let result = RESULT.get_or_init(|| Mutex::new(None));
    *result.lock().unwrap() = None;

    static CHECK_PHASE: AtomicUsize = AtomicUsize::new(0);
    CHECK_PHASE.store(0, Ordering::SeqCst);

    fn mk_session(id: &str, title: &str, state: SessionState, updated_ms: u64) -> SessionSummary {
        SessionSummary {
            title: title.into(),
            projects: vec!["Icebow".into()],
            state,
            settled: false,
            updated_ms,
            created_ms: updated_ms.saturating_sub(10_000),
            since_ms: updated_ms.saturating_sub(2_000),
            turns: 1,
            agent: "Antigravity".into(),
            ..gone(&SessionId(id.into()))
        }
    }

    #[component]
    fn WarmTabsHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-warm-tabs-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);

            let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
            let hosts = untracked(|| desk.hosts());
            let (mac, pc) = (hosts[0], hosts[1]);

            mac.hear_for_test(Update::Link(Link::Connected));
            mac.hear_for_test(Update::Host("RockyMac".into()));
            pc.hear_for_test(Update::Link(Link::Connected));
            pc.hear_for_test(Update::Host("ROCKYPC".into()));

            let mut w1 = mk_session("w1", "Mac waiting", SessionState::Waiting, 3_000);
            w1.request = Some(Request {
                id: "req-w1".into(),
                title: "Approve mac request?".into(),
                what: None,
                choices: Vec::new(),
                plan: None,
                questions: Vec::new(),
                details: Vec::new(),
                errand: None,
                url: None,
            });
            let w2 = mk_session("w2", "Mac working", SessionState::Running, 2_000);
            let w9 = mk_session("w9", "PC working", SessionState::Running, 2_500);
            mac.hear_for_test(Update::Sessions(vec![w1.clone(), w2.clone()]));
            pc.hear_for_test(Update::Sessions(vec![w9.clone()]));

            mac.hear_for_test(Update::Steps {
                session: SessionId("w1".into()),
                steps: vec![mk_step(By::Person, "Hi alpha", 1), mk_step(By::Answer, "Reply alpha initial", 2)],
            });
            mac.hear_for_test(Update::Steps {
                session: SessionId("w2".into()),
                steps: vec![mk_step(By::Person, "Hi beta", 1), mk_step(By::Answer, "Reply beta initial", 2)],
            });
            pc.hear_for_test(Update::Steps {
                session: SessionId("w9".into()),
                steps: vec![mk_step(By::Person, "Hi gamma", 1), mk_step(By::Answer, "Reply gamma initial", 2)],
            });

            // Verify per-session timeline_rev isolation: updating w2 steps/saying does not bump w1.
            let rev_w1_before = untracked(|| mac.session_timeline_rev(&SessionId("w1".into())));
            let rev_w2_before = untracked(|| mac.session_timeline_rev(&SessionId("w2".into())));
            mac.hear_for_test(Update::Saying { session: SessionId("w2".into()), text: "Streaming on w2".into() });
            let rev_w1_after = untracked(|| mac.session_timeline_rev(&SessionId("w1".into())));
            let rev_w2_after = untracked(|| mac.session_timeline_rev(&SessionId("w2".into())));
            if rev_w1_before != rev_w1_after || rev_w2_before == rev_w2_after {
                *RESULT.get().unwrap().lock().unwrap() = Some(Err(format!(
                    "expected w2 saying to bump only w2 rev (w1: {rev_w1_before:?}->{rev_w1_after:?}, w2: {rev_w2_before:?}->{rev_w2_after:?})"
                )));
            }

            // Test control button to verify active card isolation while w1 (with Request card) is hidden
            // behind w2, and to push a background step update to hidden w1.
            let check_btn = nsh_base::button()
                .test_id("verify-hidden-card-and-update")
                .on_press(move || {
                    let kb = desk.keybindings();
                    let active_on_w2 = untracked(|| kb.active_card_id());
                    if active_on_w2.is_some() {
                        *RESULT.get().unwrap().lock().unwrap() = Some(Err(format!(
                            "hidden cached w1's request card must not be active while w2 is shown (got {active_on_w2:?})"
                        )));
                        return;
                    }
                    // Dispatching CardPrimary on w2 (which has no card) must NOT fire hidden w1's card.
                    if kb.dispatch_action(ActionId::CardPrimary) {
                        *RESULT.get().unwrap().lock().unwrap() = Some(Err(
                            "CardPrimary must not invoke a hidden cached session's card".to_owned(),
                        ));
                        return;
                    }
                    // Background update to hidden w1 must appear when switching back to w1.
                    mac.hear_for_test(Update::Steps {
                        session: SessionId("w1".into()),
                        steps: vec![
                            mk_step(By::Person, "Hi alpha", 1),
                            mk_step(By::Answer, "Reply alpha updated while hidden", 2),
                        ],
                    });
                    CHECK_PHASE.store(1, Ordering::SeqCst);
                })
                .child(text("check"));

            let verify_w1_card = nsh_base::button()
                .test_id("verify-w1-card-active")
                .on_press(move || {
                    let kb = desk.keybindings();
                    let active_on_w1 = untracked(|| kb.active_card_id());
                    if active_on_w1.is_none() {
                        *RESULT.get().unwrap().lock().unwrap() =
                            Some(Err("w1's request card should become active again after warm switch back".to_owned()));
                        return;
                    }
                    if !kb.scroll_feed(120.0) {
                        *RESULT.get().unwrap().lock().unwrap() =
                            Some(Err("feed scroll handler should remain registered on warm switch back".to_owned()));
                        return;
                    }
                    CHECK_PHASE.store(2, Ordering::SeqCst);
                })
                .child(text("check-w1"));

            let dir_to_clean = root.clone();
            cleanup(move || {
                mac.end();
                pc.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            view()
                .flex_1()
                .relative()
                .child(super::sessions(desk))
                .child(view().absolute().top_0().right_0().flex_row().child(check_btn).child(verify_w1_card))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<WarmTabsHarness>());
    cfg.viewport = Size::new(Points(1280.0), Points(860.0));
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("id:session-w1")?;
    app.wait_for("id:session-w2")?;
    app.wait_for("id:session-w9-on-rockypc")?;

    // Open w1 (has a Request card), switch to w2 (same host), then w9 (cross-host).
    app.press("id:session-w1")?;
    app.wait_for("text:/Reply alpha initial/")?;
    app.press("id:session-w2")?;
    app.wait_for("text:/Reply beta initial/")?;

    // While w2 is active, hidden cached w1's Request card must not be active or fire.
    app.press("id:verify-hidden-card-and-update")?;
    assert_eq!(CHECK_PHASE.load(Ordering::SeqCst), 1);

    // Cross-host switch to w9 on ROCKYPC.
    app.press("id:session-w9-on-rockypc")?;
    app.wait_for("text:/Reply gamma initial/")?;

    // Warm switch back to w1: sees update delivered while hidden, and w1's Request card is active again.
    app.press("id:session-w1")?;
    app.wait_for("text:/Reply alpha updated while hidden/")?;
    app.press("id:verify-w1-card-active")?;
    assert_eq!(CHECK_PHASE.load(Ordering::SeqCst), 2);

    drop(app);
    if let Some(err) = result.lock().unwrap().take() {
        return err;
    }
    Ok(())
}

#[test]
fn unreachable_host_shows_loading_state_and_quiet_offline_peer_strip() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{SessionId, SessionState, SessionSummary};
    use nsh_core::{
        geometry::{Points, Size},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::inbox::gone;
    use crate::desk::Desk;

    #[component]
    fn OfflineLoadingHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-offline-loading-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);

            let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
            let hosts = untracked(|| desk.hosts());
            let (mac, pc) = (hosts[0], hosts[1]);

            mac.hear_for_test(Update::Host("RockyMac".into()));
            mac.hear_for_test(Update::Link(Link::Unreachable));
            pc.hear_for_test(Update::Host("Studio PC".into()));
            pc.hear_for_test(Update::Link(Link::Unreachable));

            let settle_all = nsh_base::button()
                .test_id("trigger-settle-all")
                .on_press(move || {
                    mac.set_offline_settled_for_test(true);
                    pc.set_offline_settled_for_test(true);
                })
                .child(text("settle-all"));

            let connect_mac = nsh_base::button()
                .test_id("trigger-connect-mac")
                .on_press(move || {
                    mac.hear_for_test(Update::Link(Link::Connected));
                    mac.hear_for_test(Update::Sessions(vec![SessionSummary {
                        title: "Mac session".into(),
                        projects: vec!["Icebow".into()],
                        state: SessionState::Done,
                        settled: false,
                        updated_ms: 5_000,
                        created_ms: 1_000,
                        since_ms: 4_000,
                        turns: 1,
                        agent: "Antigravity".into(),
                        ..gone(&SessionId("w1".into()))
                    }]));
                    pc.set_offline_settled_for_test(false);
                })
                .child(text("connect-mac"));

            let settle_pc = nsh_base::button()
                .test_id("trigger-settle-pc")
                .on_press(move || {
                    pc.set_offline_settled_for_test(true);
                })
                .child(text("settle-pc"));

            let connect_pc = nsh_base::button()
                .test_id("trigger-connect-pc")
                .on_press(move || {
                    pc.hear_for_test(Update::Link(Link::Connected));
                })
                .child(text("connect-pc"));

            let dir_to_clean = root.clone();
            cleanup(move || {
                mac.end();
                pc.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            view().flex_1().relative().child(super::sessions(desk)).child(
                view()
                    .absolute()
                    .top_0()
                    .right_0()
                    .flex_row()
                    .child(settle_all)
                    .child(connect_mac)
                    .child(settle_pc)
                    .child(connect_pc),
            )
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<OfflineLoadingHarness>());
    cfg.viewport = Size::new(Points(1280.0), Points(860.0));
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // 1. Cold launch with unreachable paired computers shows the calm loading screen (never "Out of reach"),
    //    and shows only ONE "Connecting" indicator across the whole screen (not repeated in top bar or peer rows).
    app.wait_for("id:connecting-notice")?;
    app.wait_for("text:/Connecting to your computers/")?;
    assert_eq!(
        app.screen().count("text:/Connecting/")?,
        1,
        "must show only a single Connecting headline rather than repeating Connecting in top bar and peer rows"
    );
    assert_eq!(
        app.screen().count("text:/out of reach/i")?,
        0,
        "must not show 'out of reach' copy during unreachable retry"
    );
    assert_eq!(
        app.screen().count("text:/Add another computer/")?,
        0,
        "recovery action must stay hidden until grace period settles"
    );

    // 2. Once settled past grace period, peer rows quietly show Offline and recovery hint + action gently appear.
    app.press("id:trigger-settle-all")?;
    app.wait_for("text:/Add another computer/")?;
    assert_eq!(app.screen().count("text:Offline")?, 2, "both settled peers should show quiet Offline labels");

    // 3. When RockyMac connects while Studio PC stays unreachable, Sessions list shows quiet peer strip.
    app.press("id:trigger-connect-mac")?;
    app.wait_for("id:offline-peers-strip")?;
    app.wait_for("text:/Connecting to Studio PC/")?;

    // 4. After Studio PC settles, strip transitions to quiet "Studio PC offline".
    app.press("id:trigger-settle-pc")?;
    app.wait_for("text:/Studio PC offline/")?;

    // 5. Once Studio PC connects, strip disappears completely.
    app.press("id:trigger-connect-pc")?;
    assert_eq!(
        app.screen().count("id:offline-peers-strip")?,
        0,
        "offline peer strip must disappear once all paired computers connect"
    );

    Ok(())
}

#[test]
fn phone_cold_launch_with_cached_sessions_skips_connecting_wall() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{SessionId, SessionState, SessionSummary};
    use nsh_core::{
        geometry::{Points, Size},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::inbox::gone;
    use crate::desk::Desk;

    #[component]
    fn PhoneCachedLaunchHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-phone-cached-launch-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);

            let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
            let hosts = untracked(|| desk.hosts());
            let (mac, pc) = (hosts[0], hosts[1]);

            // Both computers are still connecting/unreachable, but RockyMac already hydrated a cached session.
            mac.hear_for_test(Update::Host("RockyMac".into()));
            mac.hear_for_test(Update::Link(Link::Unreachable));
            mac.hear_for_test(Update::Sessions(vec![SessionSummary {
                title: "Cached iPhone Session".into(),
                projects: vec!["Icebow".into()],
                state: SessionState::Done,
                settled: false,
                updated_ms: 5_000,
                created_ms: 1_000,
                since_ms: 4_000,
                turns: 1,
                agent: "Antigravity".into(),
                ..gone(&SessionId("w42".into()))
            }]));
            pc.hear_for_test(Update::Host("ROCKYPC".into()));
            pc.hear_for_test(Update::Link(Link::Unreachable));

            let dir_to_clean = root.clone();
            cleanup(move || {
                mac.end();
                pc.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            view().flex_1().child(super::sessions(desk))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<PhoneCachedLaunchHarness>());
    cfg.viewport = Size::new(Points(390.0), Points(844.0));
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // Cached session is immediately visible and full-screen connecting wall never appears.
    app.wait_for("text:Cached iPhone Session")?;
    assert_eq!(
        app.screen().count("id:connecting-notice")?,
        0,
        "full-page connecting notice must not appear when cached sessions are available"
    );
    Ok(())
}

#[test]
fn quota_strip_aggregates_and_dedups_across_connected_computers() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{AgentOffer, AgentQuota, HostSettings, QuotaWindow};
    use nsh_core::{
        geometry::{Points, Size},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    fn mk_quota(pct: u8, checked_ms: u64) -> AgentQuota {
        AgentQuota {
            checked_ms,
            windows: vec![QuotaWindow {
                id: "5h".into(),
                label: "5-hour".into(),
                remaining_pct: pct,
                window_mins: 300,
                ..Default::default()
            }],
            ..AgentQuota::default()
        }
    }

    fn mk_agent(id: &str, name: &str, quota: Option<AgentQuota>) -> AgentOffer {
        AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            signed_in: Some(true),
            quota_supported: quota.is_some(),
            quota,
            ..AgentOffer::default()
        }
    }

    #[component]
    fn FleetQuotaHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-fleet-quota-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);

            let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
            let hosts = untracked(|| desk.hosts());
            let (mac, pc) = (hosts[0], hosts[1]);

            mac.hear_for_test(Update::Host("RockyMac".into()));
            mac.hear_for_test(Update::Link(Link::Connected));
            mac.hear_for_test(Update::Settings(Box::new(HostSettings {
                name: "RockyMac".into(),
                agents: vec![
                    mk_agent("agy", "Antigravity", Some(mk_quota(40, 1_000))),
                    mk_agent("opencode", "OpenCode", None),
                ],
                ..HostSettings::default()
            })));

            pc.hear_for_test(Update::Host("ROCKYPC".into()));
            pc.hear_for_test(Update::Link(Link::Connected));
            pc.hear_for_test(Update::Settings(Box::new(HostSettings {
                name: "ROCKYPC".into(),
                agents: vec![
                    mk_agent("claude-agent-acp", "Claude Code", Some(mk_quota(64, 2_000))),
                    mk_agent("agy", "Antigravity", Some(mk_quota(95, 3_000))),
                ],
                ..HostSettings::default()
            })));

            let dir_to_clean = root.clone();
            cleanup(move || {
                mac.end();
                pc.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            view().flex_1().child(super::sessions(desk))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<FleetQuotaHarness>());
    cfg.viewport = Size::new(Points(1280.0), Points(860.0));
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // Collapsed sidebar strip shows Claude (from ROCKYPC) and deduped fresher Antigravity (95%, not 40%).
    app.wait_for("id:quota-toggle")?;
    app.wait_for("id:quota-meter-claude-agent-acp")?;
    app.wait_for("id:quota-meter-agy")?;
    app.wait_for("64%")?;
    app.wait_for("95%")?;
    assert_eq!(app.screen().count("40%")?, 0, "older duplicate Antigravity reading must be deduped away");
    assert_eq!(app.screen().count("id:quota-meter-agy")?, 1, "Antigravity must appear only once");

    // Expanding shows remote-only host attribution (ROCKYPC) for Claude Code.
    app.press("id:quota-toggle")?;
    app.wait_for("Claude Code")?;
    app.wait_for("Antigravity")?;
    app.wait_for("ROCKYPC")?;
    Ok(())
}

#[test]
fn the_sidebar_lists_remote_screens_without_a_toolbar_button_or_current_label() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{SessionId, SessionSummary};
    use nsh_core::{
        geometry::{Points, Size},
        platform::{Idiom, Os},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::inbox::gone;
    use crate::{desk::Desk, ui::pressable};

    #[component]
    fn ScreensHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-screens-{}", std::process::id()));
            let homes = ["pc", "mac", "studio"].map(|name| root.join(name));
            let _ = std::fs::remove_dir_all(&root);
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let desk = Desk::test_with_homes(&homes);
            let hosts = untracked(|| desk.hosts());
            for (host, name) in hosts.iter().zip(["ROCKYPC", "RockyMac", "Studio"]) {
                host.hear_for_test(Update::Host(name.into()));
                host.hear_for_test(Update::Link(Link::Connected));
                host.hear_for_test(Update::ShowsScreen(true));
                host.hear_for_test(Update::Sessions(vec![SessionSummary {
                    title: format!("Work on {name}"),
                    ..gone(&SessionId(format!("w-{name}")))
                }]));
            }
            let (pc, mac, studio) = (hosts[0], hosts[1], hosts[2]);
            let open = move |host: crate::host::Host, id: &'static str| {
                move || desk.open(host.place().home(), &SessionId(id.into()))
            };
            cleanup(move || {
                for host in [pc, mac, studio] {
                    host.end();
                }
                let _ = std::fs::remove_dir_all(&root);
            });
            view()
                .flex_1()
                .child(super::sessions(desk))
                .child(pressable().test_id("to-pc").size(px(10.0)).on_press(open(pc, "w-ROCKYPC")))
                .child(pressable().test_id("to-mac").size(px(10.0)).on_press(open(mac, "w-RockyMac")))
                .child(pressable().test_id("studio-asks").size(px(10.0)).on_press(move || {
                    studio.hear_for_test(Update::Asking { asking: true, at_computer: true, password: None })
                }))
        })
    }

    // A computer lists them in a popover at the sidebar's foot, a tablet in the menu of its capsule.
    for (desktop, asking_row) in [(true, "label:Studio, its system is asking"), (false, "label:Studio (Asking)")] {
        let mut cfg = EngineConfig::new(Root::of::<ScreensHarness>());
        cfg.viewport = Size::new(Points(1280.0), Points(860.0));
        if desktop {
            cfg.environment.os = Os::Windows;
            cfg.environment.idiom = Idiom::Desktop;
        }
        cfg.environment.reduce_motion = true;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

        app.wait_for("id:list-screens")?;
        app.press("id:to-pc")?;
        app.settle();
        assert_eq!(app.screen().count("id:look-at-screen")?, 0, "no screen button in the session toolbar");

        app.press("id:to-mac")?;
        app.settle();
        assert_eq!(
            app.screen().count("id:look-at-screen")?,
            0,
            "remote sessions do not add a duplicate screen button in the session toolbar"
        );

        app.press("id:studio-asks")?;
        app.wait_for("label:View Studio\u{2019}s screen: its system is asking")?;

        app.press("id:list-screens")?;
        app.wait_for(asking_row)?;
        app.wait_for("label:RockyMac")?;
        assert_eq!(
            app.screen().count("Current")?,
            0,
            "the remote screen list must not label a remote computer as Current"
        );
    }
    Ok(())
}

#[test]
fn what_runs_under_the_line_never_covers_where_the_session_runs_on_a_tablet() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{
        ContextUsage, GitHubKind, GitHubLink, SessionId, SessionState, SessionSummary, Task, TaskState,
    };
    use nsh_core::{
        geometry::{Points, Size},
        platform::{Idiom, Os},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::inbox::gone;
    use crate::{desk::Desk, ui::pressable};

    #[component]
    fn TabletLineHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-tablet-line-{}", std::process::id()));
            let homes = ["ipad", "mac"].map(|name| root.join(name));
            let _ = std::fs::remove_dir_all(&root);
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let desk = Desk::test_with_homes(&homes);
            let hosts = untracked(|| desk.hosts());
            let (own, mac) = (hosts[0], hosts[1]);
            for (host, name) in [(own, "ROCKYPC"), (mac, "RockyMac")] {
                host.hear_for_test(Update::Host(name.into()));
                host.hear_for_test(Update::Link(Link::Connected));
            }
            mac.hear_for_test(Update::Sessions(vec![SessionSummary {
                title: "Review PR 691 scoped instructions".into(),
                state: SessionState::Running,
                projects: vec!["Icebow".into()],
                worktree_branch: Some("w-wnkk0x".into()),
                context_usage: Some(ContextUsage { used: 60_000, size: 1_000_000, ..ContextUsage::default() }),
                tasks: vec![Task {
                    id: "t1".into(),
                    name: "cargo test -p icebow-proto scoped_words && cargo test -p icebowd scoped_words".into(),
                    kind: "shell".into(),
                    state: TaskState::Running,
                    says: String::new(),
                    since_ms: 1,
                    ended_ms: 0,
                    can_stop: false,
                }],
                links: vec![GitHubLink {
                    kind: GitHubKind::PullRequest,
                    number: 691,
                    url: "https://github.com/o/r/pull/691".into(),
                    state: "open".into(),
                    repo: "o/r".into(),
                    ..GitHubLink::default()
                }],
                ..gone(&SessionId("w-mac".into()))
            }]));
            cleanup(move || {
                own.end();
                mac.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            view().flex_1().child(super::sessions(desk)).child(
                pressable()
                    .test_id("to-mac")
                    .size(px(10.0))
                    .on_press(move || desk.open(mac.place().home(), &SessionId("w-mac".into()))),
            )
        })
    }

    for width in [830.0, 920.0, 1376.0] {
        let mut cfg = EngineConfig::new(Root::of::<TabletLineHarness>());
        cfg.viewport = Size::new(Points(width), Points(1032.0));
        cfg.environment.os = Os::Ios;
        cfg.environment.idiom = Idiom::Pad;
        cfg.environment.reduce_motion = true;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:to-mac")?;
        app.press("id:to-mac")?;
        app.wait_for("id:in-background")?;
        app.settle();

        let screen = app.screen();
        let bounds = |id: &str| {
            let layout = screen.layout(&format!("id:{id}"))?.ok_or_else(|| format!("no {id} at {width}"))?;
            Ok::<_, String>(layout.bounds)
        };
        let row = bounds("line-scope")?;
        let ids = ["session-place-chip", "session-branch-mark", "context-meter", "in-background", "open-pull-request"];
        let placed = ids.iter().map(|id| Ok((*id, bounds(id)?))).collect::<Result<Vec<_>, String>>()?;
        for (at, (id, one)) in placed.iter().enumerate() {
            assert!(
                one.left().0 >= row.left().0 - 0.5 && one.right().0 <= row.right().0 + 0.5,
                "{id} runs out of the row at {width}: {one:?} in {row:?}"
            );
            assert!(one.size.width.0 >= 44.0, "{id} is squeezed to nothing at {width}: {one:?}");
            for (other_id, other) in &placed[at + 1..] {
                let across = one.right().0.min(other.right().0) - one.left().0.max(other.left().0);
                let down = one.bottom().0.min(other.bottom().0) - one.top().0.max(other.top().0);
                assert!(across <= 0.5 || down <= 0.5, "{id} and {other_id} overlap at {width}: {one:?}, {other:?}");
            }
        }
    }
    Ok(())
}

/// What a window shows over or beside the main chat.
#[derive(Debug, PartialEq, Eq)]
struct Opened {
    canvas: bool,
    side_chat: bool,
}

const NOTHING: Opened = Opened { canvas: false, side_chat: false };

/// Shows a side chat as a page of its own, its main chat not open and last left with the side chat
/// beside it, presses `presses` one after another on a phone or in a wide window, and says what is
/// open then.
fn opened_from_a_side_chat(phone: bool, presses: &[&str]) -> Result<Opened, String> {
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };

    use icebow_client::Update;
    use icebow_proto::{
        Canvas, CanvasDisplay, CanvasFocus, CanvasScope, Quote, SessionId, SessionSidecar, SessionSummary,
        SidecarAccess,
    };
    use nsh_core::{
        geometry::{Points, Size},
        platform::{Idiom, Os},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::inbox::gone;
    use crate::{desk::Desk, stage::SurfaceId, ui::pressable};

    #[component]
    fn QuoteHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            static RUNS: AtomicUsize = AtomicUsize::new(0);
            let run = RUNS.fetch_add(1, Ordering::Relaxed);
            let home = std::env::temp_dir().join(format!("icebow-quote-canvas-{}-{run}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let _ = std::fs::create_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let mac = untracked(|| desk.hosts())[0];
            let (main, side) = (SessionId("w-main".into()), SessionId("w-side".into()));
            let role = SessionSidecar {
                parent: main.clone(),
                parent_host: None,
                agent_id: "agy".into(),
                handle: "antigravity".into(),
                label: "Antigravity".into(),
                access: SidecarAccess::ReadOnly,
                model: None,
                effort: None,
            };
            mac.hear_for_test(Update::Link(Link::Connected));
            mac.hear_for_test(Update::Sessions(vec![
                SessionSummary { title: "Main".into(), turns: 1, ..gone(&main) },
                SessionSummary { title: "Side".into(), turns: 1, role: Some(role), ..gone(&side) },
            ]));
            for (session, reply) in [(&main, "Said in main"), (&side, "Said beside")] {
                mac.hear_for_test(Update::Steps {
                    session: session.clone(),
                    steps: vec![mk_step(By::Person, "Go on", 1), mk_step(By::Answer, reply, 2)],
                });
            }
            desk.open_sidecar(&mac, &side);
            desk.go_home();
            desk.open_on(&mac, &side);

            let canvas = Canvas {
                id: "redesign".into(),
                producer: "agent".into(),
                scope: CanvasScope::session(main.clone()),
                title: "Redesign".into(),
                rev: 1,
                html: "<p>Redesign</p>".into(),
                state: serde_json::json!({}),
                updated_at: 1,
                focus: CanvasFocus::Auto,
                display: CanvasDisplay::Stage,
                height: None,
                mcp_app: None,
            };
            let canvas_id = SurfaceId::canvas_scoped(&canvas.scope, &canvas.producer, &canvas.id);
            let says = move || {
                let (canvas, side) =
                    (desk.stage().is_surface_open(&canvas_id), desk.stage().is_surface_open(&SurfaceId::session()));
                SharedString::from(format!("canvas: {canvas}, side chat: {side}"))
            };
            let press = |id: &'static str, run: Rc<dyn Fn()>| {
                pressable().test_id(id).size(px(10.0)).on_press(move || run()).child(text(""))
            };
            let (visited, asked) = (main.clone(), main);
            let buttons = view()
                .absolute()
                .top_0()
                .right_0()
                .child(press(
                    "canvas-arrives",
                    Rc::new(move || mac.hear_for_test(Update::Canvas(Box::new(canvas.clone())))),
                ))
                .child(press("visit-main", Rc::new(move || desk.open_on(&mac, &visited))))
                // As a key, a remote or a web view quotes: in no press, whose writes land together.
                .child(press(
                    "quote-later",
                    Rc::new(move || {
                        let asked = asked.clone();
                        spawn(async move {
                            timer(Duration::from_millis(1)).await;
                            desk.ask_about(&mac, &asked, Quote::sidecar("antigravity", "Said beside"));
                        });
                    }),
                ))
                .child(text(says).test_id("opened"));
            cleanup(move || {
                mac.end();
                let _ = std::fs::remove_dir_all(&home);
            });
            view().flex_1().relative().child(super::sessions(desk)).child(buttons)
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<QuoteHarness>());
    if phone {
        cfg.viewport = Size::new(Points(390.0), Points(844.0));
        cfg.environment.os = Os::Ios;
        cfg.environment.idiom = Idiom::Phone;
    } else {
        cfg.viewport = Size::new(Points(1280.0), Points(860.0));
        cfg.environment.os = Os::MacOs;
    }
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:reply-send-to-main")?;
    for press in presses {
        app.press(&format!("id:{press}"))?;
        app.wait(Duration::from_millis(20))?;
        app.settle();
    }
    for canvas in [false, true] {
        for side_chat in [false, true] {
            if app.screen().count(&format!("text:canvas: {canvas}, side chat: {side_chat}"))? == 1 {
                return Ok(Opened { canvas, side_chat });
            }
        }
    }
    Err("nothing says what is open".into())
}

#[test]
fn quoting_in_main_leaves_nothing_over_the_message_box_on_a_phone() -> Result<(), String> {
    let quote = "reply-send-to-main";
    assert_eq!(opened_from_a_side_chat(true, &[quote])?, NOTHING);
    assert_eq!(opened_from_a_side_chat(true, &[quote, "canvas-arrives"])?, NOTHING);
    assert_eq!(opened_from_a_side_chat(true, &["canvas-arrives", quote])?, NOTHING);
    Ok(())
}

#[test]
fn quoting_in_main_opens_no_canvas_in_a_wide_window_either() -> Result<(), String> {
    let beside = Opened { canvas: false, side_chat: true };
    assert_eq!(opened_from_a_side_chat(false, &["reply-send-to-main", "canvas-arrives"])?, beside);
    Ok(())
}

#[test]
fn a_quote_made_outside_a_press_keeps_a_waiting_canvas_closed() -> Result<(), String> {
    for phone in [true, false] {
        assert!(!opened_from_a_side_chat(phone, &["canvas-arrives", "quote-later"])?.canvas, "phone: {phone}");
    }
    Ok(())
}

#[test]
fn a_canvas_still_opens_by_itself_with_its_session_when_nothing_is_quoted() -> Result<(), String> {
    for phone in [true, false] {
        assert!(opened_from_a_side_chat(phone, &["visit-main", "canvas-arrives"])?.canvas, "phone: {phone}");
        assert!(opened_from_a_side_chat(phone, &["canvas-arrives", "visit-main"])?.canvas, "phone: {phone}");
    }
    Ok(())
}

#[test]
fn the_card_of_a_started_session_opens_it_in_main_on_whichever_computer_it_is() {
    use icebow_client::{By, SpawnedRef, Step, Update};
    use icebow_proto::{SessionId, SessionSidecar, SessionState, SessionSummary, SidecarAccess};
    use nsh_core::{platform::Os, prelude::*};
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::{beside::SessionSurface, feed::opened_feed, inbox::gone};
    use crate::{desk::Desk, screens::settings::Opener, ui::LineField};

    fn started(seq: u64, child: &str, computer: &str) -> Step {
        let spawned = SpawnedRef {
            child: SessionId(child.into()),
            computer: computer.into(),
            here: computer.is_empty(),
            agent: "Codex".into(),
            model: String::new(),
            effort: String::new(),
            swapped_from: String::new(),
        };
        Step {
            text: "Review the change".into(),
            by: By::Spawned,
            about: Vec::new(),
            from: None,
            drawn: None,
            canvas: None,
            plugin_card: None,
            role: None,
            spawned: Some(spawned),
            compacted: None,
            detail: None,
            files: Vec::new(),
            mentions: Vec::new(),
            todos: Vec::new(),
            at: 1_700_000_000_000,
            seq,
            point: None,
        }
    }

    #[component]
    fn StartedCardHarness() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-started-card-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let desk = Desk::test_with_homes(&[root.join("mac"), root.join("pc")]);
        let hosts = desk.hosts();
        let (mac, pc) = (hosts[0], hosts[1]);
        let listed = |id: &str| SessionSummary { state: SessionState::Done, turns: 1, ..gone(&SessionId(id.into())) };
        mac.hear_for_test(Update::Link(Link::Connected));
        let role = SessionSidecar {
            parent: SessionId("w-alone".into()),
            parent_host: None,
            agent_id: "agy".into(),
            handle: "antigravity".into(),
            label: "Antigravity".into(),
            access: SidecarAccess::ReadOnly,
            model: None,
            effort: None,
        };
        let its_side_chat = SessionSummary { role: Some(role), ..listed("w-alone-side") };
        let known = vec![listed("w-asker"), listed("w-alone"), listed("w-side"), its_side_chat];
        mac.hear_for_test(Update::Sessions(known));
        pc.hear_for_test(Update::Link(Link::Connected));
        pc.hear_for_test(Update::Host("ROCKYPC".into()));
        pc.hear_for_test(Update::Sessions(vec![listed("w-far")]));
        let steps = vec![started(1, "w-alone", ""), started(2, "w-far", "RockyPC"), started(3, "w-lost", "Old laptop")];
        let asker = SessionId("w-asker".into());
        mac.hear_for_test(Update::Steps { session: asker.clone(), steps });
        let gh = crate::screens::github::Open::new(desk, Opener::new(signal(None)));
        let stage = desk.stage();
        stage.register(SessionSurface::new(desk, gh));
        // Left with its side chat open, which opening it brings back.
        desk.open_sidecar(&mac, &SessionId("w-alone-side".into()));
        // The Stage over all of Main: full in a window, a sheet on a phone.
        let cover = {
            let asker = asker.clone();
            move || {
                desk.open_on(&mac, &asker);
                stage.open_beside(mac, &mac, &SessionId("w-side".into()));
                if is_desktop() && !untracked(|| stage.is_full()) {
                    stage.toggle_full();
                }
            }
        };
        let main = move || {
            let open = desk.current().open_session().map_or_else(|| "none".to_owned(), |session| session.id.0);
            let covered = stage.is_full() || (!is_desktop() && stage.is_open());
            SharedString::from(format!("Main: {open}, covered {covered}"))
        };
        let body = move || {
            let feed = opened_feed(desk, mac, asker.clone(), LineField::default(), gh, false);
            let cover = nsh_base::button().test_id("cover").on_press(cover.clone()).child(text("Cover"));
            view().flex_1().child(text(main)).child(cover).child(feed)
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    for (os, width) in [(Os::MacOs, 1200.0), (Os::Ios, 390.0)] {
        let mut config = EngineConfig::new(Root::of::<StartedCardHarness>());
        config.environment.os = os;
        config.viewport = Size::new(Points(width), Points(840.0));
        let mut app = Headless::start(config).unwrap();
        for (child, card) in [("w-alone", "w-alone"), ("w-far", "w-far · RockyPC")] {
            app.wait_for("id:cover").unwrap();
            app.press("id:cover").unwrap();
            app.wait_for("text:Main: w-asker, covered true").unwrap();
            app.press(&format!("id:open-{card}")).unwrap();
            app.wait_for(&format!("text:Main: {child}, covered false")).unwrap();
        }
        app.wait_for("text:w-lost · Old laptop").unwrap();
        let lost = app.screen().count("id:open-w-lost · Old laptop").unwrap();
        assert_eq!(lost, 0, "its computer is not paired here");
    }
}

#[test]
fn phone_back_button_returns_directly_to_list_when_stage_sheet_is_open() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{
        GitHubKind, ProjectId, SessionId, SessionState, SessionSummary, Simulator, SimulatorId, System,
    };
    use nsh_core::{
        geometry::{Points, Size},
        platform::{Idiom, Os},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::{History, Ways, inbox::gone, screen};
    use crate::{
        desk::Desk,
        screens::{github, palette, panels::rex, settings},
        stage::SurfaceId,
        ui::{OpenLink, for_form, pressable},
    };

    #[component]
    fn PhoneSheetBackHarness() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-phone-sheet-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);

        let desk = Desk::test_with_homes(std::slice::from_ref(&root));
        let host = untracked(|| desk.hosts())[0];
        let session_id = SessionId("w-sheet".into());
        host.hear_for_test(Update::Host("RockyMac".into()));
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Simulators(vec![Simulator {
            id: SimulatorId("sim-1".into()),
            name: "iPhone 16".into(),
            system: System::Ios,
        }]));
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            title: "Face ID for macOS Touch".into(),
            projects: vec!["Icebow".into()],
            state: SessionState::Done,
            settled: false,
            turns: 1,
            agent: "Antigravity".into(),
            ..gone(&session_id)
        }]));
        host.hear_for_test(Update::Steps {
            session: session_id.clone(),
            steps: vec![mk_step(By::Person, "Check PR", 1), mk_step(By::Answer, "Opened PR #778.", 2)],
        });

        let open: settings::Open = signal(None);
        let opener = settings::Opener::new(open);
        provide_context(opener);
        let gh = github::Open::new(desk, opener);
        let rex_open = rex::Open::new();
        provide_context(desk.keybindings());
        provide_context(OpenLink(Rc::new(|_, _, _| false)));
        let ways = Ways {
            desk,
            open,
            gh,
            rex: rex_open,
            history: History::start(desk, rex_open),
            composing: signal(false),
            quota: signal(false),
            palette: signal(None),
        };

        let open_session = {
            let sid = session_id.clone();
            move || desk.open_on(&host, &sid)
        };
        let open_pr_sheet = {
            let sid = session_id.clone();
            move || {
                desk.stage().open_github_item_in_stage(
                    host,
                    ProjectId("p1".into()),
                    GitHubKind::PullRequest,
                    778,
                    Some((host, sid.clone())),
                );
            }
        };
        let open_terminal_sheet = move || {
            desk.stage().open(SurfaceId::terminal());
        };
        let open_simulator_sheet = move || {
            desk.stage().open(SurfaceId::simulator());
        };
        let open_palette = move || {
            ways.palette.set(Some(palette::Mode::All));
        };
        let start_composing = move || {
            host.close_session();
            ways.composing.set(true);
        };
        let status = move || {
            let session = host.shown_session().map(|s| s.id.0).unwrap_or_else(|| "list".to_owned());
            let composing = ways.composing.get();
            let stage_open = desk.stage().is_open();
            let palette_open = ways.palette.with(Option::is_some);
            SharedString::from(format!(
                "STATE:session={session},composing={composing},stage={stage_open},palette={palette_open}"
            ))
        };

        let dir_to_clean = root.clone();
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        let controls = view()
            .absolute()
            .top_0()
            .left_0()
            .child(
                view()
                    .flex_row()
                    .child(pressable().test_id("open-session").size(px(10.0)).on_press(open_session).child(text("")))
                    .child(pressable().test_id("open-pr-sheet").size(px(10.0)).on_press(open_pr_sheet).child(text("")))
                    .child(
                        pressable()
                            .test_id("open-terminal-sheet")
                            .size(px(10.0))
                            .on_press(open_terminal_sheet)
                            .child(text("")),
                    )
                    .child(
                        pressable()
                            .test_id("open-simulator-sheet")
                            .size(px(10.0))
                            .on_press(open_simulator_sheet)
                            .child(text("")),
                    )
                    .child(pressable().test_id("open-palette").size(px(10.0)).on_press(open_palette).child(text("")))
                    .child(
                        pressable().test_id("start-composing").size(px(10.0)).on_press(start_composing).child(text("")),
                    ),
            )
            .child(text(status).test_id("nav-state"));

        // Mount `screen(...)` without the root Android hardware `on_back_press` handler so
        // `Headless::back` drives the `NavPage` header back button directly (iOS `<` / Android
        // toolbar arrow).
        view().relative().flex_1().child(for_form(move || screen(desk, open, ways))).child(controls)
    }

    let mut cfg = EngineConfig::new(Root::of::<PhoneSheetBackHarness>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = Size::new(Points(390.0), Points(844.0));
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // 1. Open session + PR sheet: a single header back tap closes the sheet and returns directly to the list.
    app.wait_for("id:open-session")?;
    app.press("id:open-session")?;
    app.wait_for("text:STATE:session=w-sheet,composing=false,stage=false,palette=false")?;
    app.press("id:open-pr-sheet")?;
    app.wait_for("text:STATE:session=w-sheet,composing=false,stage=true,palette=false")?;

    app.back()?;
    app.wait_for("text:STATE:session=list,composing=false,stage=false,palette=false")?;

    // 2. Open session + Terminal sheet (host-scoped, does not auto-close on session switch):
    //    a single header back tap still closes the sheet and returns directly to the list.
    app.press("id:open-session")?;
    app.press("id:open-terminal-sheet")?;
    app.wait_for("text:STATE:session=w-sheet,composing=false,stage=true,palette=false")?;

    app.back()?;
    app.wait_for("text:STATE:session=list,composing=false,stage=false,palette=false")?;

    // 3. Open session + Simulator sheet (which sits below the nav bar at `room_above()`):
    //    a single header back tap also closes the Simulator sheet and returns directly to the list.
    app.press("id:open-session")?;
    app.press("id:open-simulator-sheet")?;
    app.wait_for("text:STATE:session=w-sheet,composing=false,stage=true,palette=false")?;

    app.back()?;
    app.wait_for("text:STATE:session=list,composing=false,stage=false,palette=false")?;

    // 4. Blocking overlay (Command Palette) still intercepts back without popping the session.
    app.press("id:open-session")?;
    app.press("id:open-palette")?;
    app.wait_for("text:STATE:session=w-sheet,composing=false,stage=false,palette=true")?;

    app.back()?;
    app.wait_for("text:STATE:session=w-sheet,composing=false,stage=false,palette=false")?;
    app.back()?;
    app.wait_for("text:STATE:session=list,composing=false,stage=false,palette=false")?;

    // 5. Composing page with Terminal sheet open also returns directly to the list on a single back tap.
    app.press("id:start-composing")?;
    app.press("id:open-terminal-sheet")?;
    app.wait_for("text:STATE:session=list,composing=true,stage=true,palette=false")?;

    app.back()?;
    app.wait_for("text:STATE:session=list,composing=false,stage=false,palette=false")?;
    Ok(())
}

#[test]
fn wide_desktop_glance_caps_at_four_per_row_with_larger_tiles() -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use icebow_client::{Link, Update};
    use icebow_proto::{SessionId, SessionState, SessionSummary};
    use nsh_core::{
        geometry::{Points, Size},
        platform::{Idiom, Os},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::inbox::gone;
    use crate::desk::Desk;

    #[component]
    fn WideGlanceHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            static RUNS: AtomicUsize = AtomicUsize::new(0);
            let run = RUNS.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("icebow-wide-glance-{}-{run}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&root);
            let desk = Desk::test_with_homes(std::slice::from_ref(&root));
            let host = untracked(|| desk.hosts())[0];
            host.hear_for_test(Update::Host("RockyMac".into()));
            host.hear_for_test(Update::Link(Link::Connected));
            let titles = ["Glance One", "Glance Two", "Glance Three", "Glance Four", "Glance Five"];
            let list: Vec<SessionSummary> = titles
                .iter()
                .enumerate()
                .map(|(i, title)| SessionSummary {
                    title: (*title).into(),
                    state: SessionState::Running,
                    projects: vec!["Icebow".into()],
                    created_ms: (i as u64 + 1) * 1000,
                    since_ms: (i as u64 + 1) * 1000,
                    settled: false,
                    ..gone(&SessionId(format!("w-g{i}")))
                })
                .collect();
            host.hear_for_test(Update::Sessions(list));
            cleanup(move || {
                host.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            view().flex_1().child(super::sessions(desk))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<WideGlanceHarness>());
    cfg.viewport = Size::new(Points(1920.0), Points(1040.0));
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("label:Overview of the sessions")?;
    app.press("label:Overview of the sessions")?;
    app.wait_for("id:glance >> text:/^Glance Five$/")?;
    app.settle();

    // Newest first: Five, Four, Three, Two on row 1; One on row 2.
    let tile_y = |screen: &nsh_testing::Screen, title: &str| -> Result<(f32, f32), String> {
        let b = screen
            .layout(&format!("id:glance >> text:/^{title}$/"))?
            .ok_or_else(|| format!("missing tile {title}"))?
            .bounds;
        Ok((b.origin.y.0, b.origin.x.0))
    };
    let (y5, _) = tile_y(app.screen(), "Glance Five")?;
    let (y4, _) = tile_y(app.screen(), "Glance Four")?;
    let (y3, _) = tile_y(app.screen(), "Glance Three")?;
    let (y2, _) = tile_y(app.screen(), "Glance Two")?;
    let (y1, _) = tile_y(app.screen(), "Glance One")?;
    assert!((y5 - y4).abs() < 1.0 && (y5 - y3).abs() < 1.0 && (y5 - y2).abs() < 1.0, "4 tiles share row 1");
    assert!(y1 > y5 + 200.0, "5th tile wraps to row 2 (got y1={y1}, y5={y5})");

    // Hiding the sidebar leaves 1920pt width, yet Glance still caps strictly at 4 columns.
    app.press("id:toggle-sessions")?;
    app.settle();
    let (y5_full, x5_full) = tile_y(app.screen(), "Glance Five")?;
    let (y2_full, _) = tile_y(app.screen(), "Glance Two")?;
    let (y1_full, _) = tile_y(app.screen(), "Glance One")?;
    assert!((y5_full - y2_full).abs() < 1.0, "4 tiles still share row 1 when sidebar hides");
    assert!(y1_full > y5_full + 200.0, "5th tile stays on row 2 even at 1920pt full width");
    assert!(
        x5_full > 100.0,
        "centered max-width grid offsets first column horizontally on wide monitors (x={x5_full})"
    );
    Ok(())
}

#[test]
fn ipad_glance_supports_split_panes_and_auto_parks_sidebar_when_narrow() -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use icebow_client::{Link, Update};
    use icebow_proto::{SessionId, SessionState, SessionSummary};
    use nsh_core::{
        geometry::{Points, Size},
        platform::{Idiom, Os},
        prelude::*,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::inbox::gone;
    use crate::desk::Desk;

    #[component]
    fn IpadGlanceHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            static RUNS: AtomicUsize = AtomicUsize::new(0);
            let run = RUNS.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("icebow-ipad-glance-{}-{run}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&root);
            let desk = Desk::test_with_homes(std::slice::from_ref(&root));
            let host = untracked(|| desk.hosts())[0];
            host.hear_for_test(Update::Host("RockyMac".into()));
            host.hear_for_test(Update::Link(Link::Connected));
            let titles = ["Pad One", "Pad Two", "Pad Three"];
            let list: Vec<SessionSummary> = titles
                .iter()
                .enumerate()
                .map(|(i, title)| SessionSummary {
                    title: (*title).into(),
                    state: SessionState::Running,
                    projects: vec!["Icebow".into()],
                    created_ms: (i as u64 + 1) * 1000,
                    since_ms: (i as u64 + 1) * 1000,
                    settled: false,
                    ..gone(&SessionId(format!("w-p{i}")))
                })
                .collect();
            host.hear_for_test(Update::Sessions(list));
            let status =
                move || SharedString::from(format!("PAD_STATE:side={},glancing={}", desk.side(), desk.glancing()));
            cleanup(move || {
                host.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            view().flex_1().child(super::sessions(desk)).child(
                view()
                    .absolute()
                    .top_0()
                    .left_0()
                    .pointer_events(PointerEvents::None)
                    .child(text(status).test_id("pad-state")),
            )
        })
    }

    let tile_y = |screen: &nsh_testing::Screen, title: &str| -> Result<f32, String> {
        Ok(screen
            .layout(&format!("id:glance >> text:/^{title}$/"))?
            .ok_or_else(|| format!("missing iPad tile {title}"))?
            .bounds
            .origin
            .y
            .0)
    };

    // 1. iPad 11" Landscape (1194x834): sidebar stays open beside 2 Glance columns, then expands
    //    to 3 columns when the sidebar is hidden; right-edge Stage swipe strip hides while glancing.
    let mut land = EngineConfig::new(Root::of::<IpadGlanceHarness>());
    land.viewport = Size::new(Points(1194.0), Points(834.0));
    land.environment.os = Os::Ios;
    land.environment.idiom = Idiom::Pad;
    land.environment.reduce_motion = true;
    let mut app = Headless::start(land).map_err(|e| e.to_string())?;
    app.wait_for("id:toggle-glance")?;
    assert!(app.screen().layout("id:stage-edge")?.is_some(), "Stage swipe edge exists before Glance opens");
    app.press("id:toggle-glance")?;
    app.wait_for("id:glance >> text:/^Pad Three$/")?;
    app.wait_for("text:PAD_STATE:side=true,glancing=true")?;
    app.settle();
    assert!(
        app.screen().layout("id:stage-edge")?.is_none(),
        "right-edge Stage swipe must stay disabled while Glance is open"
    );
    let y3 = tile_y(app.screen(), "Pad Three")?;
    let y2 = tile_y(app.screen(), "Pad Two")?;
    let y1 = tile_y(app.screen(), "Pad One")?;
    assert!((y3 - y2).abs() < 1.0, "2 tiles share row 1 beside sidebar on iPad 11 landscape");
    assert!(y1 > y3 + 200.0, "3rd tile wraps to row 2 beside sidebar on iPad 11 landscape");

    // Hide sidebar -> expands smoothly to all 3 tiles on row 1.
    app.press("id:toggle-sessions")?;
    app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
    app.settle();
    let y3_full = tile_y(app.screen(), "Pad Three")?;
    let y1_full = tile_y(app.screen(), "Pad One")?;
    assert!((y3_full - y1_full).abs() < 1.0, "all 3 tiles share row 1 once sidebar hides on iPad 11 landscape");

    // Tapping a tile closes Glance and restores the Stage edge swipe strip.
    app.press("id:glance >> text:/^Pad Two$/")?;
    app.wait_for("text:PAD_STATE:side=false,glancing=false")?;
    app.settle();
    assert!(app.screen().layout("id:stage-edge")?.is_some(), "Stage swipe edge returns after Glance closes");

    // Hardware keyboard on iPad: ⇧⌘\ opens Glance, and Return activates immediately without arrows.
    app.press_key("mod+shift+\\")?;
    app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
    app.settle();
    app.press_key("enter")?;
    app.wait_for("text:PAD_STATE:side=false,glancing=false")?;

    // 2. iPad 11" Portrait (834x1194): < 1016pt, so opening Glance auto-parks the sidebar instead
    //    of showing a 1-column tile list beside the session list; closing restores the sidebar, and
    //    tapping the sidebar toggle closes Glance as the sidebar comes back.
    let mut port = EngineConfig::new(Root::of::<IpadGlanceHarness>());
    port.viewport = Size::new(Points(834.0), Points(1194.0));
    port.environment.os = Os::Ios;
    port.environment.idiom = Idiom::Pad;
    port.environment.reduce_motion = true;
    let mut app = Headless::start(port).map_err(|e| e.to_string())?;
    app.wait_for("text:PAD_STATE:side=true,glancing=false")?;
    app.wait_for("id:toggle-glance")?;
    app.press("id:toggle-glance")?;
    app.wait_for("id:glance >> text:/^Pad Three$/")?;
    app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
    app.settle();
    let py3 = tile_y(app.screen(), "Pad Three")?;
    let py2 = tile_y(app.screen(), "Pad Two")?;
    let py1 = tile_y(app.screen(), "Pad One")?;
    assert!((py3 - py2).abs() < 1.0, "auto-parking sidebar gives 2 columns on iPad 11 portrait");
    assert!(py1 > py3 + 200.0, "3rd tile wraps to row 2 on iPad 11 portrait");

    // Closing Glance restores the auto-parked sidebar.
    app.press("id:toggle-glance")?;
    app.wait_for("text:PAD_STATE:side=true,glancing=false")?;

    // Re-opening Glance auto-parks again, and explicitly opening the sidebar closes Glance.
    app.press("id:toggle-glance")?;
    app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
    app.press("id:toggle-sessions")?;
    app.wait_for("text:PAD_STATE:side=true,glancing=false")?;

    // 3. iPad 11" Portrait with motion ON: opening Glance while the sidebar auto-parks must fade
    //    via `sinks_away` (zero off-center translation on the pane) instead of aiming at the
    //    pre-park 514pt 1-column frame.
    let mut motion_port = EngineConfig::new(Root::of::<IpadGlanceHarness>());
    motion_port.viewport = Size::new(Points(834.0), Points(1194.0));
    motion_port.environment.os = Os::Ios;
    motion_port.environment.idiom = Idiom::Pad;
    motion_port.environment.reduce_motion = false;
    let mut app = Headless::start(motion_port).map_err(|e| e.to_string())?;
    let animator = std::sync::Arc::new(std::sync::Mutex::new(nsh_core::animation::Animator::default()));
    let anim_obs = animator.clone();
    let bound_ids = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::<u32>::new()));
    let bound_obs = bound_ids.clone();
    let epoch = std::time::Instant::now();
    app.observe(move |_, batch| {
        let mut anim = anim_obs.lock().unwrap();
        let mut bound = bound_obs.lock().unwrap();
        for item in &batch.items {
            if let nsh_core::MountItem::AnimationBindings { id, bindings } = item {
                if bindings.is_empty() {
                    bound.remove(id);
                } else {
                    bound.insert(*id);
                }
            }
            anim.apply(item);
        }
        anim.tick(epoch.elapsed().as_secs_f64());
    });
    let settled = |id: u32| -> Option<nsh_core::animation::AnimValues> {
        let mut copy = animator.lock().unwrap().clone();
        let now = epoch.elapsed().as_secs_f64();
        copy.tick(now);
        copy.tick(now + 2.0);
        let mut found = None;
        copy.write(|view| (view == id).then_some(view), |_, values, _| found = Some(values));
        found
    };
    app.wait_for("id:inbox >> text:/^Pad Three$/")?;
    app.press("id:inbox >> text:/^Pad Three$/")?;
    app.wait_for("id:feed")?;
    app.settle();
    let feed_id = app.screen().id("id:feed")?;
    let pane_id = {
        let nodes = app.screen().layout_nodes();
        let bound = bound_ids.lock().unwrap();
        let parent = |id: u32| nodes.iter().find(|n| n.id == id).map(|n| n.parent);
        std::iter::successors(Some(feed_id), |&id| parent(id).filter(|&up| up != nsh_core::ROOT_ID))
            .find(|id| bound.contains(id))
            .ok_or("the pane is bound to Glance's motion")?
    };
    app.press("id:toggle-glance")?;
    app.wait_for("id:glance >> text:/^Pad Three$/")?;
    app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
    app.settle();
    let sunk = settled(pane_id).ok_or("pane motion values on open")?;
    assert_eq!(sunk.opacity, Some(0.0), "pane fades out via sinks_away");
    assert_eq!(sunk.transform[0], Some(0.0), "no off-center translateX while sidebar auto-parks");
    assert_eq!(sunk.transform[1], Some(0.0), "no off-center translateY while sidebar auto-parks");
    app.press("id:toggle-glance")?;
    app.wait_for("text:PAD_STATE:side=true,glancing=false")?;
    app.settle();
    let back = settled(pane_id).ok_or("pane motion values on close")?;
    assert_eq!(back.opacity, Some(1.0), "pane opacity returns to 1");
    assert_eq!(back.transform[0], Some(0.0), "pane translateX stays at 0");
    assert_eq!(back.transform[1], Some(0.0), "pane translateY stays at 0");
    assert_eq!(back.transform[5], Some(1.0), "pane scaleX returns to 1");
    assert_eq!(back.transform[6], Some(1.0), "pane scaleY returns to 1");
    Ok(())
}
