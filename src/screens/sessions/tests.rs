use alton_client::Link;
use alton_proto::HostSettings;

use super::{
    chrome::{OfflinePeersSummary, format_offline_peers, list_away_for, show_in_quota_strip, updates_of},
    composer::{self, ways_on},
    feed::{
        StoppedResumeKind, fallback_agents, gave_up_failover_note, paused_failover_note, projects_line, stopped_line,
        stopped_resume_kind,
    },
    pages::{connecting_headline, keep_order},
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
    assert_eq!(list_away_for(&[], false, false), None);
    assert_eq!(list_away_for(&[Link::Unreachable], false, false), Some(("Connecting\u{2026}", true)));
    assert_eq!(list_away_for(&[Link::Unreachable], false, true), Some(("Offline", false)));
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Connected], false, false), None);
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Connecting], false, false), Some(("Connecting\u{2026}", true)));
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Unreachable], false, true), Some(("Offline", false)));
    assert_eq!(
        list_away_for(&[Link::Unreachable, Link::Lost("gone".into())], false, false),
        Some(("Connecting\u{2026}", true))
    );
    assert_eq!(list_away_for(&[Link::Unreachable, Link::Lost("gone".into())], false, true), Some(("Offline", false)));
    assert_eq!(
        list_away_for(&[Link::Lost("a".into()), Link::Lost("b".into())], false, false),
        Some(("Disconnected", false))
    );
    assert_eq!(list_away_for(&[Link::NoHost], false, false), Some(("Starting\u{2026}", true)));
    assert_eq!(list_away_for(&[Link::NoHost], true, false), Some(("Not running", false)));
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
fn cold_launch_connecting_headline_names_single_computer_or_pluralizes() {
    assert_eq!(connecting_headline(&[]), "Connecting\u{2026}");
    assert_eq!(connecting_headline(&[""]), "Connecting\u{2026}");
    assert_eq!(connecting_headline(&["RockyMac"]), "Connecting to RockyMac\u{2026}");
    assert_eq!(connecting_headline(&["RockyMac", "Studio PC"]), "Connecting to your computers\u{2026}");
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

#[test]
fn warm_session_tabs_isolate_cards_updates_and_cross_host_switching() -> Result<(), String> {
    use std::sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    use alton_client::{By, Step, Update};
    use alton_proto::{Request, SessionId, SessionState, SessionSummary};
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

    fn mk_session(id: &str, title: &str, state: SessionState, updated_ms: u64) -> SessionSummary {
        SessionSummary {
            title: title.into(),
            projects: vec!["Alton".into()],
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
            let root = std::env::temp_dir().join(format!("alton-warm-tabs-{}", std::process::id()));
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
    use alton_client::{Link, Update};
    use alton_proto::{SessionId, SessionState, SessionSummary};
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
            let root = std::env::temp_dir().join(format!("alton-offline-loading-{}", std::process::id()));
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
                        projects: vec!["Alton".into()],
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
    use alton_client::{Link, Update};
    use alton_proto::{SessionId, SessionState, SessionSummary};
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
            let root = std::env::temp_dir().join(format!("alton-phone-cached-launch-{}", std::process::id()));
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
                projects: vec!["Alton".into()],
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
