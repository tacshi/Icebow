use icebow_proto::{CiState, PrOffer, SimulatorId, System};

use super::*;

#[test]
fn holds_text_shows_user_friendly_device_names_instead_of_ids() {
    let sims = vec![
        Simulator {
            id: SimulatorId("ios:73933C58-B955-4A60-8B13-33B846943398".into()),
            name: "iPad Pro 11-inch (M5)".into(),
            system: System::Ios,
        },
        Simulator {
            id: SimulatorId("android:emulator-5554".into()),
            name: "Pixel 8 API 35".into(),
            system: System::Android,
        },
    ];
    let labeled = Claim {
        what: "simulator 66ECF9AE-BBEB-4672-9F9C-5D3B187C2504".into(),
        label: Some("iPhone 17 Pro".into()),
        why: "UI check".into(),
        since_ms: 1,
    };
    let live_ios = Claim {
        what: "simulator 73933C58-B955-4A60-8B13-33B846943398".into(),
        label: None,
        why: "review".into(),
        since_ms: 2,
    };
    let live_android = Claim { what: "simulator emulator-5554".into(), label: None, why: "test".into(), since_ms: 3 };
    let varied = Claim {
        what: "iPad Pro simulator (udid: 73933C58-B955-4A60-8B13-33B846943398) and emulator-5554".into(),
        label: None,
        why: "dual".into(),
        since_ms: 4,
    };
    let plain = Claim { what: "the screen".into(), label: None, why: "capture".into(), since_ms: 5 };

    assert_eq!(holds_text(&[labeled], &[]), "iPhone 17 Pro");
    assert_eq!(holds_text(&[live_ios], &sims), "iPad Pro 11-inch (M5)");
    assert_eq!(holds_text(&[varied], &sims), "iPad Pro 11-inch (M5), Pixel 8 API 35");
    assert_eq!(holds_text(&[live_android, plain], &sims), "Pixel 8 API 35, the screen");
    assert_eq!(holds_text(&[], &sims), "");
}

#[test]
fn a_row_says_how_long_a_turn_has_run_and_how_long_ago_it_ended() {
    let now = 1_000_000_000.0;
    let since = |minutes: f64| (now - minutes * 60_000.0) as u64;
    let of =
        |state, since_ms, updated_ms| SessionSummary { state, since_ms, updated_ms, ..gone(&SessionId("w1".into())) };
    assert_eq!(when_line(&of(SessionState::Running, since(0.5), 0), now), "now");
    assert_eq!(when_line(&of(SessionState::Running, since(12.0), 0), now), "12m");
    assert_eq!(when_line(&of(SessionState::Running, since(95.0), 0), now), "1h");
    assert_eq!(when_line(&of(SessionState::Running, 0, 0), now), "");
    assert_eq!(when_line(&of(SessionState::Waiting, since(5.0), 0), now), "Needs you");
    assert_eq!(when_line(&of(SessionState::Done, 0, since(3.0 * 24.0 * 60.0)), now), "3d");
    let task = icebow_proto::Task {
        id: "t1".into(),
        name: "dev server".into(),
        kind: String::new(),
        state: icebow_proto::TaskState::Running,
        says: String::new(),
        since_ms: 0,
        ended_ms: 0,
        can_stop: true,
    };
    let serving = SessionSummary { tasks: vec![task], ..of(SessionState::Done, 0, since(3.0)) };
    assert_eq!(when_line(&serving, now), "In the background");

    let retrying = SessionSummary {
        settled: false,
        recovery: Some(icebow_proto::Recovery {
            turn: 1,
            attempts: 0,
            limit: 2,
            why: "The agent stopped unexpectedly.".into(),
            retry_ms: 5_000,
            given_up: false,
        }),
        ..of(SessionState::Stopped, since(1.0), since(0.1))
    };
    assert!(!ended(&retrying));
    let keys: Vec<&str> = acts(&retrying, false, false, false, false).into_iter().map(|a| a.key).collect();
    assert!(
        !keys.contains(&SETTLE) && !keys.contains(&ARCHIVE),
        "retrying row must not offer Settle/Archive: {keys:?}"
    );

    let quiet = SessionSummary {
        settled: false,
        stall_warning: Some(icebow_proto::StallWarning {
            since_ms: since(5.0),
            step: "Run single hung CI test".into(),
            steered: false,
            checked_in: false,
            can_nudge: true,
        }),
        ..of(SessionState::Running, since(8.0), since(5.0))
    };
    assert_eq!(when_line(&quiet, now), "Quiet 5m");
}

#[test]
fn done_session_with_only_monitor_or_daemon_tasks_shows_as_done() {
    let now = 1_000_000_000.0;
    let since = |minutes: f64| (now - minutes * 60_000.0) as u64;
    let task = |id: &str, kind: &str| icebow_proto::Task {
        id: id.into(),
        name: kind.into(),
        kind: kind.into(),
        state: icebow_proto::TaskState::Running,
        says: String::new(),
        since_ms: 0,
        ended_ms: 0,
        can_stop: true,
    };
    let done = SessionSummary { state: SessionState::Done, updated_ms: since(3.0), ..gone(&SessionId("w1".into())) };

    let monitor_only = SessionSummary { tasks: vec![task("m1", "monitor")], ..done.clone() };
    assert_eq!(shown_state(&monitor_only), SessionState::Done);
    assert_eq!(when_line(&monitor_only, now), "3m");

    let daemon_only = SessionSummary { tasks: vec![task("d1", "daemon")], ..done.clone() };
    assert_eq!(shown_state(&daemon_only), SessionState::Done);
    assert_eq!(when_line(&daemon_only, now), "3m");

    let finite = SessionSummary { tasks: vec![task("t1", "subagent")], ..done.clone() };
    assert_eq!(shown_state(&finite), SessionState::Running);
    assert_eq!(when_line(&finite, now), "In the background");

    let mixed = SessionSummary { tasks: vec![task("m1", "monitor"), task("t1", "")], ..done };
    assert_eq!(shown_state(&mixed), SessionState::Running);
    assert_eq!(when_line(&mixed, now), "In the background");
}

#[test]
fn a_session_that_offers_what_follows_its_push_needs_you_until_it_is_put_away() {
    let pushed = |state| icebow_proto::Ci {
        state,
        branch: "main".into(),
        commit: "abc1234".into(),
        failed: Vec::new(),
        url: String::new(),
        since_ms: 0,
        pr: None,
    };
    let watched = |offer| icebow_proto::PrWatchState { number: 7, pending_offer: Some(offer), ..Default::default() };
    let ended = SessionSummary { state: SessionState::Done, settled: false, ..gone(&SessionId("w1".into())) };
    let merge = PrOffer::ReadyToMerge { pr: 7, head_sha: "abc1234".into() };
    let offering = [
        SessionSummary { ci: Some(pushed(CiState::Offered)), ..ended.clone() },
        SessionSummary { ci: Some(pushed(CiState::PrOffered)), ..ended.clone() },
        SessionSummary { pr_watch: Some(watched(merge)), ..ended.clone() },
    ];
    for session in &offering {
        assert_eq!(shown_state(session), SessionState::Waiting, "{:?} waits on the person", session.ci);
        assert_eq!(when_line(session, 0.0), "Needs you");
        assert!(!resting(session), "it is not listed under Done");
    }
    let resting_still = [
        SessionSummary { ci: Some(pushed(CiState::Passed)), ..ended.clone() },
        SessionSummary { pr_watch: Some(watched(PrOffer::Unknown)), ..ended.clone() },
        SessionSummary { settled: true, ..offering[0].clone() },
        SessionSummary { archived: true, ..offering[2].clone() },
    ];
    for session in &resting_still {
        assert_eq!(shown_state(session), SessionState::Done, "settled: {}", session.settled);
    }
    let running = SessionSummary { state: SessionState::Running, ..offering[2].clone() };
    assert_eq!(shown_state(&running), SessionState::Running, "while a turn runs, it works");
}

#[test]
fn a_session_whose_agent_cannot_work_says_it_waits_for_it() {
    let paused =
        icebow_proto::Paused { agent: "claude-agent-acp".into(), name: "Claude Code".into(), ..Default::default() };
    let waits = SessionSummary { paused: Some(paused), ..gone(&SessionId("w1".into())) };
    assert_eq!(when_line(&waits, 0.0), "Waits for Claude Code");
}

#[test]
fn a_clock_that_runs_behind_the_hosts_still_says_now() {
    assert_eq!(brief(1_000.0, 90_000), "now");
}

#[test]
fn non_archived_sessions_offer_pin_and_mute_actions() {
    let done = SessionSummary { state: SessionState::Done, settled: false, ..gone(&SessionId("w1".into())) };
    let keys = |muted, can_beside| {
        acts(&done, muted, can_beside, false, false).into_iter().map(|act| act.key).collect::<Vec<_>>()
    };
    assert_eq!(keys(false, false), vec![PIN, SETTLE, ARCHIVE, MUTE, COPY_ID]);
    assert_eq!(keys(true, false), vec![PIN, SETTLE, ARCHIVE, UNMUTE, COPY_ID]);
    assert_eq!(keys(false, true), vec![BESIDE, PIN, SETTLE, ARCHIVE, MUTE, COPY_ID]);
    let with_team: Vec<_> = acts(&done, false, false, false, true).into_iter().map(|act| act.key).collect();
    assert_eq!(with_team, vec![START_TEAM, PIN, SETTLE, ARCHIVE, MUTE, COPY_ID]);
    let active_sidecar_keys: Vec<_> = acts(&done, false, false, true, false).into_iter().map(|act| act.key).collect();
    assert_eq!(
        active_sidecar_keys,
        vec![PIN, MUTE, COPY_ID],
        "a resting parent with an active sidecar must not offer Settle or Archive"
    );
    let pinned = SessionSummary { pinned: true, ..done.clone() };
    assert_eq!(
        acts(&pinned, false, false, false, false).into_iter().map(|act| act.key).collect::<Vec<_>>(),
        vec![UNPIN, SETTLE, ARCHIVE, MUTE, COPY_ID]
    );
    let sidecar = SessionSummary {
        role: Some(icebow_proto::SessionSidecar {
            agent_id: "codex-acp".into(),
            handle: "codex".into(),
            label: "Codex".into(),
            parent: SessionId("w0".into()),
            parent_host: None,
            access: icebow_proto::SidecarAccess::ReadOnly,
            model: None,
            effort: None,
        }),
        ..done.clone()
    };
    assert!(!acts(&sidecar, false, false, false, false).iter().any(|act| act.key == PIN), "a sidecar cannot be pinned");
    assert!(
        acts(&sidecar, false, false, false, false).iter().any(|act| act.key == COPY_ID),
        "a sidecar can still copy its ID"
    );
    let archived = SessionSummary { archived: true, ..done.clone() };
    let archived_keys: Vec<_> = acts(&archived, false, true, false, false).into_iter().map(|act| act.key).collect();
    assert_eq!(archived_keys, vec![RESTORE, COPY_ID]);
    let nameless = SessionSummary { id: SessionId(String::new()), ..done };
    assert!(
        !acts(&nameless, false, false, false, false).iter().any(|act| act.key == COPY_ID),
        "empty id omits Copy ID"
    );
}

#[test]
fn visible_sessions_to_sync_skips_collapsed_settled_prioritizes_active_and_caps_per_host() {
    let mk = |id: &str, state: SessionState, settled: bool, pinned: bool, created_ms: u64| SessionSummary {
        state,
        settled,
        pinned,
        created_ms,
        ..gone(&SessionId(id.into()))
    };
    let waiting = mk("w-wait", SessionState::Waiting, false, false, 10);
    let work_old = mk("w-work-old", SessionState::Running, false, false, 20);
    let work_new = mk("w-work-new", SessionState::Running, false, false, 50);
    let pinned = mk("w-pin", SessionState::Done, false, true, 15);
    let done_mac = mk("w-done-mac", SessionState::Done, false, false, 30);
    let done_pc = mk("w199", SessionState::Done, false, false, 40);
    let settled_pc = mk("w-settled", SessionState::Done, true, false, 5);
    let sidecar = SessionSummary {
        role: Some(icebow_proto::SessionSidecar {
            agent_id: "codex-acp".into(),
            handle: "codex".into(),
            label: "Codex".into(),
            parent: SessionId("w-work-new".into()),
            parent_host: None,
            access: icebow_proto::SidecarAccess::ReadOnly,
            model: None,
            effort: None,
        }),
        ..mk("w-sidecar", SessionState::Done, false, false, 51)
    };
    let sessions = vec![
        ("mac", &done_mac),
        ("pc", &settled_pc),
        ("pc", &done_pc),
        ("mac", &work_old),
        ("mac", &pinned),
        ("mac", &waiting),
        ("mac", &work_new),
        ("mac", &sidecar),
    ];
    let open = vec![("mac", SessionId("w-work-new".into()))];

    // Settled collapsed: synced in strict priority order, settled skipped, remote pc done included.
    let no_sidecars = HashMap::new();
    let collapsed = visible_sessions_to_sync(&sessions, &no_sidecars, &open, false, false, false, None, 48);
    let ids: Vec<(&str, &str)> = collapsed.iter().map(|(h, id)| (*h, id.0.as_str())).collect();
    assert_eq!(
        ids,
        vec![
            ("mac", "w-work-new"),
            ("mac", "w-sidecar"),
            ("mac", "w-wait"),
            ("mac", "w-work-old"),
            ("mac", "w-pin"),
            ("mac", "w-done-mac"),
            ("pc", "w199"),
        ]
    );

    // Settled expanded: settled session is now included.
    let expanded = visible_sessions_to_sync(&sessions, &no_sidecars, &open, true, false, false, None, 48);
    assert!(expanded.iter().any(|(h, id)| *h == "pc" && id.0 == "w-settled"));

    // Search results take priority over Done even when Done is crowded and Settled is collapsed.
    let found = vec![("pc", SessionId("w-settled".into()))];
    let searched = visible_sessions_to_sync(&sessions, &no_sidecars, &open, false, false, false, Some(&found), 2);
    let pc_ids: Vec<&str> = searched.iter().filter(|(h, _)| *h == "pc").map(|(_, id)| id.0.as_str()).collect();
    assert_eq!(pc_ids, vec!["w-settled", "w199"]);
    let mac_count = searched.iter().filter(|(h, _)| *h == "mac").count();
    assert_eq!(mac_count, 2, "per-host cap must bound each host independently");

    // A settled parent promoted by a waiting sidecar is synced in Needs you priority even when Settled is collapsed.
    let mut sidecar_map = HashMap::new();
    sidecar_map.insert(
        ("pc", SessionId("w-settled".into())),
        SidecarActivity { waiting: vec!["codex".into()], working: Vec::new(), working_begun: 0 },
    );
    let waiting_sidecar = SessionSummary {
        role: Some(icebow_proto::SessionSidecar {
            agent_id: "codex-acp".into(),
            handle: "codex".into(),
            label: "Codex".into(),
            parent: SessionId("w-settled".into()),
            parent_host: None,
            access: icebow_proto::SidecarAccess::ReadOnly,
            model: None,
            effort: None,
        }),
        ..mk("w-sc-wait", SessionState::Waiting, false, false, 60)
    };
    let mut with_waiting_sc = sessions.clone();
    with_waiting_sc.push(("pc", &waiting_sidecar));
    let promoted = visible_sessions_to_sync(&with_waiting_sc, &sidecar_map, &open, false, false, false, None, 48);
    let pc_promoted: Vec<&str> = promoted.iter().filter(|(h, _)| *h == "pc").map(|(_, id)| id.0.as_str()).collect();
    assert_eq!(pc_promoted, vec!["w-settled", "w-sc-wait", "w199"]);
}

#[test]
fn sidebar_selection_highlights_at_most_one_session_across_hosts_and_rex() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    type BenchOutcome = Mutex<Option<Result<(), String>>>;
    static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
    let result = RESULT.get_or_init(|| Mutex::new(None));
    *result.lock().unwrap() = None;

    #[component]
    fn InboxSelectionBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-inbox-sel-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);

            let outcome = (|| -> Result<(), String> {
                let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
                let rex_open = rex::Open::new();
                let hosts = untracked(|| desk.hosts());
                let (mac, pc) = (hosts[0], hosts[1]);
                let w1365 = SessionId("w1365".into());
                let w213 = SessionId("w213".into());

                // Even if both hosts somehow had an open session id, only the current host's
                // row is selected in the sidebar.
                desk.open_on(&mac, &w1365);
                pc.open(&w213);
                let mac_sel = untracked(|| is_row_selected(desk, rex_open, mac, &w1365));
                let pc_sel = untracked(|| is_row_selected(desk, rex_open, pc, &w213));
                if !mac_sel || pc_sel {
                    return Err(format!("expected only mac selected (mac={mac_sel}, pc={pc_sel})"));
                }

                // While Rex is active, no Icebow session row is selected.
                rex_open.start_creating(desk, mac);
                let mac_sel_rex = untracked(|| is_row_selected(desk, rex_open, mac, &w1365));
                let pc_sel_rex = untracked(|| is_row_selected(desk, rex_open, pc, &w213));
                if mac_sel_rex || pc_sel_rex {
                    return Err(format!(
                        "expected no Icebow row selected while Rex is active (mac={mac_sel_rex}, pc={pc_sel_rex})"
                    ));
                }

                let hosts_to_end = (mac, pc);
                let dir_to_clean = root.clone();
                cleanup(move || {
                    hosts_to_end.0.end();
                    hosts_to_end.1.end();
                    let _ = std::fs::remove_dir_all(&dir_to_clean);
                });
                Ok(())
            })();

            *RESULT.get().unwrap().lock().unwrap() = Some(outcome);
            view().w(px(40.0)).h(px(20.0)).test_id("inbox-sel-bench-done").child(text("done"))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<InboxSelectionBench>());
    cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:inbox-sel-bench-done")?;
    drop(app);
    result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
}

#[test]
fn group_session_threads_promotes_parent_flattens_chains_resolves_cross_host_and_breaks_cycles() {
    let mk = |id: &str, state: SessionState, settled: bool, pinned: bool, from: Option<(&str, &str)>| SessionSummary {
        state,
        settled,
        pinned,
        from: from.map(|(sid, on)| icebow_proto::Asker {
            session: SessionId(sid.into()),
            title: String::new(),
            on: on.into(),
            hops: 1,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        }),
        ..gone(&SessionId(id.into()))
    };

    // 1. Done parent + Working child + cross-host Done child -> promotes to Working, Working child first.
    let parent_done = mk("w1369", SessionState::Done, false, false, None);
    let child_remote_done = mk("w214", SessionState::Done, false, false, Some(("w1369", "RockyMac")));
    let child_working = mk("w1371", SessionState::Running, false, false, Some(("w1369", "")));

    // 2. Settled parent + one Waiting child, which is no team -> each a row of its own.
    let parent_settled = mk("w1320", SessionState::Done, true, false, None);
    let child_waiting = mk("w1321", SessionState::Waiting, false, false, Some(("w1320", "RockyMac")));

    // 3. Multi-level chain w1350 -> w1352 -> w1355 -> flattened to 1 level under w1350 with via cue.
    let grand_root = mk("w1350", SessionState::Done, false, false, None);
    let mid_child = mk("w1352", SessionState::Done, false, false, Some(("w1350", "")));
    let grand_child = mk("w1355", SessionState::Done, false, false, Some(("w1352", "")));

    // 4. Orphaned child (parent archived or offline host) stays top-level.
    let archived_parent = SessionSummary { archived: true, ..mk("w1200", SessionState::Done, false, false, None) };
    let orphan = mk("w1340", SessionState::Done, false, false, Some(("w1200", "")));
    let offline_orphan = mk("w1341", SessionState::Done, false, false, Some(("w99", "OfflineBox")));

    // 5. Cycle a <-> b resolves deterministically without dropping either session.
    let cyc_a = mk("w800", SessionState::Done, false, false, Some(("w801", "")));
    let cyc_b = mk("w801", SessionState::Done, false, false, Some(("w800", "")));

    let items: Vec<((&str, &str), &SessionSummary)> = vec![
        (("RockyMac", "w1369"), &parent_done),
        (("ROCKYPC", "w214"), &child_remote_done),
        (("RockyMac", "w1371"), &child_working),
        (("RockyMac", "w1320"), &parent_settled),
        (("RockyMac", "w1321"), &child_waiting),
        (("RockyMac", "w1350"), &grand_root),
        (("RockyMac", "w1352"), &mid_child),
        (("RockyMac", "w1355"), &grand_child),
        (("RockyMac", "w1200"), &archived_parent),
        (("RockyMac", "w1340"), &orphan),
        (("RockyMac", "w1341"), &offline_orphan),
        (("RockyMac", "w800"), &cyc_a),
        (("RockyMac", "w801"), &cyc_b),
    ];

    let no_sidecars = HashMap::new();
    let threads = group_session_threads(
        &items,
        &no_sidecars,
        |(child_host, _), asker| {
            let on = asker.on.trim();
            let target_host = if on.is_empty() {
                *child_host
            } else if on == "RockyMac" {
                "RockyMac"
            } else if on == "ROCKYPC" {
                "ROCKYPC"
            } else {
                return None;
            };
            let target_id = items.iter().find(|((h, id), _)| *h == target_host && *id == asker.session.0.as_str())?.0.1;
            Some((target_host, target_id))
        },
        |_, _| None,
    );

    let by_root = |id: &str| threads.iter().find(|t| t.root.1 == id).cloned();

    let t_1369 = by_root("w1369").expect("w1369 root thread");
    assert_eq!(t_1369.bucket, InboxBucket::Working, "working child promotes Done parent to Working");
    assert_eq!(
        t_1369.children,
        vec![(("RockyMac", "w1371"), None), (("ROCKYPC", "w214"), None)],
        "working child sorts before done cross-host child"
    );

    let t_1320 = by_root("w1320").expect("w1320 root thread");
    assert_eq!((t_1320.bucket, t_1320.children.len()), (InboxBucket::Settled, 0));
    let t_1321 = by_root("w1321").expect("one started session is a row of its own");
    assert_eq!((t_1321.bucket, t_1321.children.len()), (InboxBucket::NeedsYou, 0));

    let t_1350 = by_root("w1350").expect("w1350 chain root");
    assert_eq!(t_1350.bucket, InboxBucket::Done);
    assert_eq!(
        t_1350.children,
        vec![(("RockyMac", "w1352"), None), (("RockyMac", "w1355"), Some("w1352".to_owned()))],
        "grandchild flattens to 1 level with immediate parent cue"
    );

    assert!(by_root("w1200").is_none(), "archived parent is excluded");
    let t_orphan = by_root("w1340").expect("orphan stays top-level");
    assert!(t_orphan.children.is_empty());
    let t_offline = by_root("w1341").expect("offline-parent child stays top-level");
    assert!(t_offline.children.is_empty());

    assert!(by_root("w800").is_some() && by_root("w801").is_some(), "a cycle drops neither");
}

#[test]
fn team_root_promotes_bucket_and_formats_single_row_summary() {
    use crate::desk::order::team_inbox_summary;
    let bucket_of = |session: &SessionSummary| {
        group_session_threads(&[(("Mac", session.id.0.as_str()), session)], &HashMap::new(), |_, _| None, |_, _| None)
            .into_iter()
            .next()
            .map(|t| t.bucket)
    };
    let mut root = gone(&SessionId("w-root".into()));
    root.state = SessionState::Done;
    root.settled = false;
    root.team = Some(icebow_proto::SessionTeam {
        root: SessionId("w-root".into()),
        root_host: None,
        root_computer: None,
        is_root: true,
        working: 2,
        waiting: 0,
        needs_you: 1,
        total_members: 3,
        has_tasks: false,
        planned: false,
    });
    assert_eq!(bucket_of(&root), Some(InboxBucket::NeedsYou));
    assert_eq!(
        team_inbox_summary(root.team.as_ref().unwrap()),
        Some(("2 working \u{00b7} 1 needs you".into(), true, true))
    );

    root.team.as_mut().unwrap().needs_you = 0;
    assert_eq!(bucket_of(&root), Some(InboxBucket::Working));
    assert_eq!(team_inbox_summary(root.team.as_ref().unwrap()), Some(("2 working".into(), false, true)));

    root.team.as_mut().unwrap().working = 0;
    assert_eq!(bucket_of(&root), Some(InboxBucket::Done));
    assert_eq!(team_inbox_summary(root.team.as_ref().unwrap()), Some(("3 in team".into(), false, false)));

    // One started session is no team: what it is doing is said in its own row alone.
    let alone = root.team.as_mut().unwrap();
    (alone.total_members, alone.working) = (1, 1);
    assert_eq!(bucket_of(&root), Some(InboxBucket::Done));
    // Tasks planned for it make one of it.
    root.team.as_mut().unwrap().has_tasks = true;
    assert_eq!(bucket_of(&root), Some(InboxBucket::Working));
}

#[test]
fn sidecar_working_and_needs_you_propagate_to_parent_bucket_state_and_summary() {
    use crate::desk::order::collect_sidecar_activity;

    let mk = |id: &str, state: SessionState, settled: bool, pinned: bool, created_ms: u64| SessionSummary {
        state,
        settled,
        pinned,
        created_ms,
        ..gone(&SessionId(id.into()))
    };
    let mk_sidecar =
        |id: &str, parent: &str, handle: &str, state: SessionState, archived: bool, created_ms: u64| SessionSummary {
            archived,
            role: Some(icebow_proto::SessionSidecar {
                agent_id: format!("{handle}-acp"),
                handle: handle.into(),
                label: handle.into(),
                parent: SessionId(parent.into()),
                parent_host: None,
                access: icebow_proto::SidecarAccess::ReadOnly,
                model: None,
                effort: None,
            }),
            ..mk(id, state, false, false, created_ms)
        };

    // 1. Done parent + Working sidecar -> promotes to Working.
    let done_parent = mk("w-done", SessionState::Done, false, false, 10);
    let working_sc = mk_sidecar("w-sc-work", "w-done", "codex", SessionState::Running, false, 100);

    // 2. Done parent + Waiting sidecar -> promotes to NeedsYou.
    let done_for_wait = mk("w-done-wait", SessionState::Done, false, false, 20);
    let waiting_sc = mk_sidecar("w-sc-wait", "w-done-wait", "claude", SessionState::Waiting, false, 110);

    // 3. Running parent + Waiting sidecar -> promotes to NeedsYou.
    let running_parent = mk("w-run", SessionState::Running, false, false, 30);
    let waiting_on_run = mk_sidecar("w-sc-run-wait", "w-run", "codex", SessionState::Waiting, false, 120);

    // 4. Pinned Done parent + Working sidecar -> stays Pinned; Pinned + Waiting -> promotes to NeedsYou.
    let pinned_work = mk("w-pin-work", SessionState::Done, false, true, 40);
    let sc_pin_work = mk_sidecar("w-sc-pin-work", "w-pin-work", "codex", SessionState::Running, false, 130);
    let pinned_wait = mk("w-pin-wait", SessionState::Done, false, true, 45);
    let sc_pin_wait = mk_sidecar("w-sc-pin-wait", "w-pin-wait", "claude", SessionState::Waiting, false, 135);

    // 5. Settled parent + Working sidecar -> promotes out of Settled to Working.
    let settled_parent = mk("w-settled", SessionState::Done, true, false, 50);
    let sc_settled = mk_sidecar("w-sc-settled", "w-settled", "codex", SessionState::Running, false, 140);

    // 6. Done parent + Done or Archived sidecar -> stays Done.
    let resting_parent = mk("w-rest", SessionState::Done, false, false, 60);
    let sc_done = mk_sidecar("w-sc-done", "w-rest", "codex", SessionState::Done, false, 150);
    let sc_archived = mk_sidecar("w-sc-arch", "w-rest", "claude", SessionState::Running, true, 160);

    // 7. Nested start_session child whose sidecar is Waiting -> promotes whole thread to NeedsYou.
    let thread_root = mk("w-root", SessionState::Done, false, false, 70);
    let mut thread_child = mk("w-child", SessionState::Done, false, false, 75);
    thread_child.from = Some(icebow_proto::Asker {
        session: SessionId("w-root".into()),
        title: String::new(),
        on: String::new(),
        hops: 1,
        team_root: None,
        team_host: None,
        team_computer: None,
        report: true,
    });
    let mut other_child = mk("w-child-too", SessionState::Done, false, false, 76);
    other_child.from = thread_child.from.clone();
    let sc_child_wait = mk_sidecar("w-sc-child", "w-child", "codex", SessionState::Waiting, false, 170);

    // 8. Cross-host sidecar (runs on ROCKYPC, parent lives on RockyMac).
    let mac_parent = mk("w-mac", SessionState::Done, false, false, 80);
    let mut remote_sc = mk_sidecar("w-pc-sc", "w-mac", "opencode", SessionState::Running, false, 180);
    remote_sc.role.as_mut().unwrap().parent_host = Some(icebow_proto::HostId("mac-id".into()));

    let items: Vec<((&str, &str), &SessionSummary)> = vec![
        (("RockyMac", "w-done"), &done_parent),
        (("RockyMac", "w-sc-work"), &working_sc),
        (("RockyMac", "w-done-wait"), &done_for_wait),
        (("RockyMac", "w-sc-wait"), &waiting_sc),
        (("RockyMac", "w-run"), &running_parent),
        (("RockyMac", "w-sc-run-wait"), &waiting_on_run),
        (("RockyMac", "w-pin-work"), &pinned_work),
        (("RockyMac", "w-sc-pin-work"), &sc_pin_work),
        (("RockyMac", "w-pin-wait"), &pinned_wait),
        (("RockyMac", "w-sc-pin-wait"), &sc_pin_wait),
        (("RockyMac", "w-settled"), &settled_parent),
        (("RockyMac", "w-sc-settled"), &sc_settled),
        (("RockyMac", "w-rest"), &resting_parent),
        (("RockyMac", "w-sc-done"), &sc_done),
        (("RockyMac", "w-sc-arch"), &sc_archived),
        (("RockyMac", "w-root"), &thread_root),
        (("RockyMac", "w-child"), &thread_child),
        (("RockyMac", "w-child-too"), &other_child),
        (("RockyMac", "w-sc-child"), &sc_child_wait),
        (("RockyMac", "w-mac"), &mac_parent),
        (("ROCKYPC", "w-pc-sc"), &remote_sc),
    ];

    let sidecars = collect_sidecar_activity(&items, |(child_host, _), role| {
        let parent_host = match role.parent_host.as_ref().map(|h| h.0.as_str()) {
            Some("mac-id") => "RockyMac",
            Some(_) => return None,
            None => *child_host,
        };
        let parent_id = items.iter().find(|((h, id), _)| *h == parent_host && *id == role.parent.0.as_str())?.0.1;
        Some((parent_host, parent_id))
    });

    let threads = group_session_threads(
        &items,
        &sidecars,
        |(child_host, _), asker| {
            let parent_id = items.iter().find(|((h, id), _)| h == child_host && *id == asker.session.0.as_str())?.0.1;
            Some((*child_host, parent_id))
        },
        |_, _| None,
    );
    let bucket_of = |id: &str| threads.iter().find(|t| t.root.1 == id).map(|t| t.bucket);

    assert_eq!(bucket_of("w-done"), Some(InboxBucket::Working));
    assert_eq!(bucket_of("w-done-wait"), Some(InboxBucket::NeedsYou));
    assert_eq!(bucket_of("w-run"), Some(InboxBucket::NeedsYou));
    assert_eq!(bucket_of("w-pin-work"), Some(InboxBucket::Pinned));
    assert_eq!(bucket_of("w-pin-wait"), Some(InboxBucket::NeedsYou));
    assert_eq!(bucket_of("w-settled"), Some(InboxBucket::Working));
    assert_eq!(bucket_of("w-rest"), Some(InboxBucket::Done));
    assert_eq!(bucket_of("w-root"), Some(InboxBucket::NeedsYou));
    assert_eq!(bucket_of("w-mac"), Some(InboxBucket::Working));
    assert!(bucket_of("w-sc-work").is_none(), "sidecars never appear as standalone rows");

    let sc_done_parent = sidecars.get(&("RockyMac", "w-done")).unwrap();
    assert_eq!(sc_done_parent.effective_state(SessionState::Done), SessionState::Running);
    assert_eq!(sc_done_parent.summary(SessionState::Done).as_deref(), Some("@codex working"));
    assert_eq!(sc_done_parent.working_begun, 100);

    let sc_run_wait = sidecars.get(&("RockyMac", "w-run")).unwrap();
    assert_eq!(sc_run_wait.effective_state(SessionState::Running), SessionState::Waiting);
    assert_eq!(sc_run_wait.summary(SessionState::Running).as_deref(), Some("@codex needs you"));
    assert_eq!(sc_run_wait.summary(SessionState::Waiting), None, "parent's own Needs you wins when both wait");

    let multi_wait =
        SidecarActivity { waiting: vec!["claude".into(), "codex".into()], working: Vec::new(), working_begun: 0 };
    assert_eq!(multi_wait.summary(SessionState::Done).as_deref(), Some("2 need you"));
    let multi_work =
        SidecarActivity { waiting: Vec::new(), working: vec!["claude".into(), "codex".into()], working_begun: 200 };
    assert_eq!(multi_work.summary(SessionState::Done).as_deref(), Some("2 working"));
    let long_handle =
        SidecarActivity { waiting: vec!["very-long-custom-provider".into()], working: Vec::new(), working_begun: 0 };
    assert_eq!(long_handle.summary(SessionState::Done).as_deref(), Some("Side chat needs you"));
}

#[test]
fn a_team_row_unfolds_to_its_sessions_and_opens_one_in_main() {
    use icebow_client::{Link, Update};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    fn led(id: &str, members: u16, working: u16) -> SessionSummary {
        SessionSummary {
            state: SessionState::Done,
            settled: false,
            turns: 1,
            team: Some(icebow_proto::SessionTeam {
                root: SessionId(id.into()),
                root_host: None,
                root_computer: None,
                is_root: true,
                working,
                waiting: members - working,
                needs_you: 0,
                total_members: members,
                has_tasks: false,
                planned: false,
            }),
            ..gone(&SessionId(id.into()))
        }
    }

    fn member(id: &str, lead: SessionSummary, state: SessionState) -> SessionSummary {
        SessionSummary {
            state,
            settled: false,
            turns: 1,
            from: Some(icebow_proto::Asker {
                session: lead.id,
                title: String::new(),
                on: String::new(),
                hops: 1,
                team_root: None,
                team_host: None,
                team_computer: None,
                report: true,
            }),
            team: lead.team.map(|team| icebow_proto::SessionTeam { is_root: false, ..team }),
            ..gone(&SessionId(id.into()))
        }
    }

    #[component]
    fn TeamInboxHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-inbox-team-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::SupportsBoard(true));
        let hear = move |fe: SessionState, working: u16| {
            host.hear_for_test(Update::Sessions(vec![
                led("w-lead", 2, working),
                member("w-fe", led("w-lead", 2, 0), fe),
                member("w-docs", led("w-lead", 2, 0), SessionState::Done),
                led("w-far", 3, 0),
                led("w-asker", 1, 0),
                member("w-alone", led("w-asker", 1, 0), SessionState::Done),
            ]));
        };
        hear(SessionState::Running, 1);
        let main = move || {
            let open = desk.current().open_session().map_or_else(|| "none".to_owned(), |session| session.id.0);
            SharedString::from(format!("Main: {open}"))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (groups, _folds) = inbox(desk, rex::Open::new());
            view()
                .flex_1()
                .child(
                    nsh_base::button()
                        .test_id("finish")
                        .on_press(move || hear(SessionState::Done, 0))
                        .child(text("Finish")),
                )
                .child(text(main))
                .child(groups)
        })
    }

    let gone_in = std::time::Duration::from_secs(5);
    let mut config = EngineConfig::new(Root::of::<TeamInboxHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size::new(Points(320.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    // It is unfolded while a member works, and folds once they are all done.
    app.wait_for("id:session-w-fe").unwrap();
    app.wait_for("id:session-w-docs").unwrap();
    app.press("id:finish").unwrap();
    app.wait_for_gone("id:session-w-fe", gone_in).unwrap();

    // One started session is no team: it has a row like the one that started it, just below.
    let row = |app: &Headless, id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
    let (asker, alone) = (row(&app, "id:session-w-asker"), row(&app, "id:session-w-alone"));
    assert_eq!((asker.origin.x, asker.size.width), (alone.origin.x, alone.size.width));
    assert!(alone.origin.y > asker.origin.y);
    assert!(app.screen().layout("id:session-w-asker-toggle").unwrap().is_none(), "there is nothing to unfold");

    // Unfolding only lists the sessions; pressing one opens it in Main, and folding hides them.
    app.press("id:session-w-lead-toggle").unwrap();
    app.wait_for("id:session-w-fe").unwrap();
    app.wait_for("text:Main: none").unwrap();
    app.press("id:session-w-docs").unwrap();
    app.wait_for("text:Main: w-docs").unwrap();
    app.press("id:session-w-lead-toggle").unwrap();
    app.wait_for_gone("id:session-w-docs", gone_in).unwrap();

    // A team with no session to list here opens its lead, where the Team panel names them.
    app.press("id:session-w-far-toggle").unwrap();
    app.wait_for("text:Main: w-far").unwrap();
    app.press("id:session-w-alone").unwrap();
    app.wait_for("text:Main: w-alone").unwrap();
}

#[test]
fn a_teammate_moves_from_its_row_and_stays_below_its_lead_wherever_it_goes_on() {
    use icebow_client::{Link, Update};
    use icebow_proto::{Asker, HostId, MoveStage, SessionMove, SessionTeam};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    fn of_team(id: &str, is_root: bool, led_from: Option<HostId>) -> SessionSummary {
        let root = SessionId("w-lead".into());
        let led_from = led_from.map(|host| (host, "RockyMac".to_owned()));
        let team = SessionTeam { is_root, total_members: 2, ..SessionTeam::member(root.clone(), led_from.clone()) };
        let asker = Asker {
            session: root,
            title: String::new(),
            on: if led_from.is_some() { "RockyMac".into() } else { String::new() },
            hops: 1,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        };
        SessionSummary {
            state: SessionState::Running,
            settled: false,
            turns: 1,
            from: (!is_root).then_some(asker),
            team: Some(team),
            ..gone(&SessionId(id.into()))
        }
    }

    #[component]
    fn MovingTeamHarness() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-inbox-moving-team-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let homes = ["mac", "pc", "attic"].map(|home| root.join(home));
        let [mac_id, pc_id, attic_id] = ["a", "b", "c"].map(|id| HostId(id.repeat(64)));
        std::fs::create_dir_all(&homes[0]).unwrap();
        for (home, id) in homes[1..].iter().zip([&pc_id, &attic_id]) {
            std::fs::create_dir_all(home).unwrap();
            let paired = serde_json::json!({ "host": id.0, "reach": [] });
            std::fs::write(home.join("host.json"), paired.to_string()).unwrap();
        }
        let desk = Desk::test_with_homes(&homes);
        let (mac, pc, attic) = (desk.hosts()[0], desk.hosts()[1], desk.hosts()[2]);
        attic.hear_for_test(Update::Host("Attic".into()));
        attic.hear_for_test(Update::Link(Link::Unreachable));
        for (host, name) in [(mac, "RockyMac"), (pc, "ROCKYPC")] {
            host.hear_for_test(Update::Link(Link::Connected));
            host.hear_for_test(Update::Host(name.into()));
            host.hear_for_test(Update::SupportsBoard(true));
            host.hear_for_test(Update::MovesSessions(true));
        }
        let moved = |stage, host: &HostId, computer: &str, at_ms| SessionMove {
            stage,
            host: host.clone(),
            computer: computer.into(),
            agent: "Claude Code".into(),
            sent: 0,
            total: 0,
            why: None,
            at_ms,
        };
        let here = move |fe: Option<SessionMove>| {
            let fe = SessionSummary { moving: fe, ..of_team("w-fe", false, None) };
            mac.hear_for_test(Update::Sessions(vec![
                of_team("w-lead", true, None),
                fe,
                of_team("w-docs", false, None),
            ]));
        };
        here(None);
        pc.hear_for_test(Update::Sessions(Vec::new()));
        // Each computer tells of the move by itself, the one it goes on at first.
        let (on_pc, on_mac) = (mac_id.clone(), pc_id.clone());
        let arrives = move || {
            let moving = Some(moved(MoveStage::Came, &on_pc, "RockyMac", 1));
            let fe = SessionSummary { moving, ..of_team("w-fe", false, Some(on_pc.clone())) };
            pc.hear_for_test(Update::Sessions(vec![fe]));
        };
        let leaves = move || here(Some(moved(MoveStage::Left, &on_mac, "ROCKYPC", 2)));
        // On to a third that is offline, which leaves a copy on each of the other two.
        let lead_on = mac_id.clone();
        let goes_on = move || {
            let moving = Some(moved(MoveStage::Left, &attic_id, "Attic", 3));
            let fe = SessionSummary { moving, ..of_team("w-fe", false, Some(lead_on.clone())) };
            pc.hear_for_test(Update::Sessions(vec![fe]));
        };
        let returns = move || {
            let left = Some(moved(MoveStage::Left, &mac_id, "RockyMac", 4));
            let fe = SessionSummary { moving: left, ..of_team("w-fe", false, Some(mac_id.clone())) };
            pc.hear_for_test(Update::Sessions(vec![fe]));
            here(Some(moved(MoveStage::Came, &pc_id, "ROCKYPC", 4)));
        };
        let moves = move || {
            let open = desk.moving_open().map_or_else(|| "none".to_owned(), |(_, session)| session.id.0);
            SharedString::from(format!("Moves: {open}"))
        };
        let open = move || {
            let host = desk.current();
            let open = host.open_session().map_or_else(|| "none".to_owned(), |session| session.id.0);
            SharedString::from(format!("Open: {open} on {}", host.computer_name()))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (groups, _folds) = inbox(desk, rex::Open::new());
            let press = |id: &'static str, act: Rc<dyn Fn()>| {
                nsh_base::button().test_id(id).on_press(move || act()).child(text(id))
            };
            let acts = view()
                .flex_row()
                .child(press("arrives", Rc::new(arrives.clone())))
                .child(press("leaves", Rc::new(leaves.clone())))
                .child(press("goes-on", Rc::new(goes_on.clone())))
                .child(press("returns", Rc::new(returns.clone())))
                .child(press("next", Rc::new(move || assert!(desk.step_session(1)))));
            view().flex_1().child(acts).child(text(moves)).child(text(open)).child(groups)
        })
    }

    let gone_in = std::time::Duration::from_secs(5);
    let mut config = EngineConfig::new(Root::of::<MovingTeamHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size::new(Points(360.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();
    let left = |app: &Headless, id: &str| app.screen().layout(id).unwrap().unwrap().bounds.origin.x;
    let rows = |app: &Headless| {
        let count = |id: &str| app.screen().count(id).unwrap();
        (count("id:session-w-lead"), count("id:session-w-fe"), count("id:session-w-fe-on-rockypc"))
    };

    app.wait_for("id:session-w-fe").unwrap();
    app.right_click("id:session-w-lead").unwrap();
    app.wait_for("text:/^Pin$/").unwrap();
    assert_eq!(app.screen().count("text:Move to\u{2026}").unwrap(), 0, "the lead stays where the board is");
    app.press("text:/^Pin$/").unwrap();
    app.right_click("id:session-w-fe").unwrap();
    app.wait_for("text:Move to\u{2026}").unwrap();
    app.press("text:Move to\u{2026}").unwrap();
    app.wait_for("text:Moves: w-fe").unwrap();

    // It has one row throughout, below its lead and beside the other teammate.
    let nested = left(&app, "id:session-w-docs");
    assert!(nested > left(&app, "id:session-w-lead"));
    app.press("id:arrives").unwrap();
    app.press("id:leaves").unwrap();
    app.wait_for("id:session-w-fe-on-rockypc").unwrap();
    app.wait_for_gone("id:session-w-fe", gone_in).unwrap();
    assert_eq!((rows(&app), left(&app, "id:session-w-fe-on-rockypc")), ((1, 0, 1), nested));
    // So it has while it is where nobody hears of it: the copy that it left last stands for it, and
    // the keyboard comes by it once.
    app.press("id:goes-on").unwrap();
    let here = crate::host::this_computer();
    for stop in [
        format!("w-lead on {here}"),
        format!("w-docs on {here}"),
        "w-fe on ROCKYPC".to_owned(),
        format!("w-lead on {here}"),
    ] {
        app.press("id:next").unwrap();
        app.wait_for(&format!("text:Open: {stop}")).unwrap();
        assert_eq!((rows(&app), left(&app, "id:session-w-fe-on-rockypc")), ((1, 0, 1), nested));
    }
    app.press("id:returns").unwrap();
    app.wait_for("id:session-w-fe").unwrap();
    app.wait_for_gone("id:session-w-fe-on-rockypc", gone_in).unwrap();
    assert_eq!((rows(&app), left(&app, "id:session-w-fe")), ((1, 1, 0), nested));
}

#[test]
fn thread_standing_covers_team_children_offers_sidecars_and_remote_members() {
    let mk_team = |working: u16, needs_you: u16, waiting: u16, total: u16| {
        Some(icebow_proto::SessionTeam {
            root: SessionId("w-lead".into()),
            root_host: None,
            root_computer: None,
            is_root: true,
            working,
            waiting,
            needs_you,
            total_members: total,
            has_tasks: false,
            planned: false,
        })
    };
    let done = |id: &str, settled: bool| SessionSummary {
        state: SessionState::Done,
        settled,
        turns: 1,
        ..gone(&SessionId(id.into()))
    };
    let child_of = |id: &str, state: SessionState, settled: bool| SessionSummary {
        state,
        settled,
        turns: 1,
        from: Some(icebow_proto::Asker {
            session: SessionId("w-lead".into()),
            title: String::new(),
            on: String::new(),
            hops: 1,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        }),
        ..gone(&SessionId(id.into()))
    };
    let standing_of =
        |lead: &SessionSummary, kids: &[&SessionSummary], sidecars: &HashMap<(&str, &str), SidecarActivity>| {
            let mut items: Vec<((&str, &str), &SessionSummary)> = vec![(("Mac", lead.id.0.as_str()), lead)];
            for kid in kids {
                items.push((("Mac", kid.id.0.as_str()), *kid));
            }
            let spec = group_session_threads(
                &items,
                sidecars,
                |(h, _), asker| {
                    let target = items.iter().find(|((ih, id), _)| ih == h && *id == asker.session.0.as_str())?.0.1;
                    Some((*h, target))
                },
                |_, _| None,
            )
            .into_iter()
            .find(|t| t.root == ("Mac", lead.id.0.as_str()))
            .expect("lead thread");
            (spec.bucket, spec.can_settle, spec.settled)
        };
    let no_sidecars = HashMap::new();
    let bg_task = |kind: &str, state: icebow_proto::TaskState| icebow_proto::Task {
        id: "t1".into(),
        name: "cargo build".into(),
        kind: kind.into(),
        state,
        says: String::new(),
        since_ms: 100,
        ended_ms: 0,
        can_stop: true,
    };

    // 1. Settled lead + 1 unsettled resting child -> can_settle, NOT settled -> offers Settle + Archive.
    let lead_settled = SessionSummary { team: mk_team(0, 0, 1, 2), ..done("w-lead", true) };
    let child_open = child_of("w-c1", SessionState::Done, false);
    let child_settled = child_of("w-c2", SessionState::Done, true);
    let (bucket, can_settle, settled) = standing_of(&lead_settled, &[&child_open, &child_settled], &no_sidecars);
    assert_eq!((bucket, can_settle, settled), (InboxBucket::Done, true, false));
    let keys: Vec<_> =
        acts_with(&lead_settled, false, false, can_settle, true, false).into_iter().map(|a| a.key).collect();
    assert_eq!(keys, vec![PIN, SETTLE, ARCHIVE, MUTE, COPY_ID]);

    // 2. Settled lead + all children settled -> cannot settle, settled -> omits Settle, keeps Archive.
    let lead_all_settled = SessionSummary { team: mk_team(0, 0, 0, 2), ..done("w-lead", true) };
    let child_settled_2 = child_of("w-c1", SessionState::Done, true);
    let (bucket, can_settle, settled) =
        standing_of(&lead_all_settled, &[&child_settled_2, &child_settled], &no_sidecars);
    assert_eq!((bucket, can_settle, settled), (InboxBucket::Settled, false, true));
    let keys: Vec<_> =
        acts_with(&lead_all_settled, false, false, can_settle, true, false).into_iter().map(|a| a.key).collect();
    assert_eq!(keys, vec![PIN, ARCHIVE, MUTE, COPY_ID]);

    // 3. Done lead + Running child -> cannot settle, but lead can still be archived.
    let lead_open = SessionSummary { team: mk_team(1, 0, 1, 2), ..done("w-lead", false) };
    let child_running = child_of("w-c1", SessionState::Running, false);
    let (_, can_settle, _) = standing_of(&lead_open, &[&child_running, &child_settled], &no_sidecars);
    assert!(!can_settle);
    let keys: Vec<_> =
        acts_with(&lead_open, false, false, can_settle, true, false).into_iter().map(|a| a.key).collect();
    assert_eq!(keys, vec![PIN, ARCHIVE, MUTE, COPY_ID]);

    // 4. Done lead + child with a running finite background job -> cannot settle (would kill the job);
    //    monitors/daemons do not block settling.
    let lead_quiet = SessionSummary { team: mk_team(0, 0, 1, 2), ..done("w-lead", false) };
    let child_bg_build =
        SessionSummary { tasks: vec![bg_task("command", icebow_proto::TaskState::Running)], ..child_open.clone() };
    assert_eq!(
        standing_of(&lead_quiet, &[&child_bg_build, &child_settled], &no_sidecars),
        (InboxBucket::Working, false, false)
    );
    let child_bg_daemon =
        SessionSummary { tasks: vec![bg_task("daemon", icebow_proto::TaskState::Running)], ..child_open.clone() };
    assert_eq!(
        standing_of(&lead_quiet, &[&child_bg_daemon, &child_settled], &no_sidecars),
        (InboxBucket::Done, true, false)
    );
    let lead_bg_build =
        SessionSummary { tasks: vec![bg_task("command", icebow_proto::TaskState::Running)], ..lead_quiet.clone() };
    assert!(!standing_of(&lead_bg_build, &[&child_open, &child_settled], &no_sidecars).1);

    // 5. Done lead + child with active sidecar -> cannot settle.
    let mut child_sc = HashMap::new();
    child_sc.insert(("Mac", "w-c1"), SidecarActivity { working: vec!["codex".into()], ..Default::default() });
    assert!(!standing_of(&lead_quiet, &[&child_open, &child_settled], &child_sc).1);

    // 6. Done lead + unreachable/remote working or waiting member -> cannot settle, still archivable.
    let lead_remote_working = SessionSummary { team: mk_team(1, 0, 0, 2), ..done("w-lead", false) };
    assert!(!standing_of(&lead_remote_working, &[], &no_sidecars).1);
    let keys: Vec<_> =
        acts_with(&lead_remote_working, false, false, false, true, false).into_iter().map(|a| a.key).collect();
    assert_eq!(keys, vec![PIN, ARCHIVE, MUTE, COPY_ID]);
    let lead_remote_waiting = SessionSummary { team: mk_team(0, 1, 0, 2), ..done("w-lead", false) };
    assert!(!standing_of(&lead_remote_waiting, &[], &no_sidecars).1);

    // 7. Done lead + child with pending PR offer -> can_settle and NOT settled (can dismiss by settling).
    let child_pr_offer = SessionSummary {
        pr_watch: Some(icebow_proto::PrWatchState {
            number: 9,
            pending_offer: Some(PrOffer::ReadyToMerge { pr: 9, head_sha: "abc".into() }),
            ..Default::default()
        }),
        ..child_of("w-c1", SessionState::Done, false)
    };
    assert_eq!(
        standing_of(&lead_settled, &[&child_pr_offer, &child_settled], &no_sidecars),
        (InboxBucket::NeedsYou, true, false)
    );

    // 8. Pinned settled lead + unsettled child -> can_settle and NOT settled -> offers Unpin + Settle.
    let pinned_lead = SessionSummary { pinned: true, ..lead_settled };
    let (_, can_settle, _) = standing_of(&pinned_lead, &[&child_open, &child_settled], &no_sidecars);
    let keys: Vec<_> =
        acts_with(&pinned_lead, false, false, can_settle, true, false).into_iter().map(|a| a.key).collect();
    assert_eq!(keys, vec![UNPIN, SETTLE, ARCHIVE, MUTE, COPY_ID]);
}

#[test]
fn a_team_row_offers_settle_when_root_is_already_settled_and_hides_it_while_working_or_all_settled() {
    use icebow_client::{Link, Update};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    fn led(id: &str, settled: bool, working: u16, waiting: u16) -> SessionSummary {
        SessionSummary {
            title: "Add iPhone Duo".into(),
            state: SessionState::Done,
            settled,
            turns: 1,
            team: Some(icebow_proto::SessionTeam {
                root: SessionId(id.into()),
                root_host: None,
                root_computer: None,
                is_root: true,
                working,
                waiting,
                needs_you: 0,
                total_members: 2,
                has_tasks: false,
                planned: false,
            }),
            ..gone(&SessionId(id.into()))
        }
    }

    fn member(id: &str, title: &str, lead: &SessionSummary, state: SessionState, settled: bool) -> SessionSummary {
        SessionSummary {
            title: title.into(),
            state,
            settled,
            turns: 1,
            from: Some(icebow_proto::Asker {
                session: lead.id.clone(),
                title: String::new(),
                on: String::new(),
                hops: 1,
                team_root: None,
                team_host: None,
                team_computer: None,
                report: true,
            }),
            team: lead.team.clone().map(|team| icebow_proto::SessionTeam { is_root: false, ..team }),
            ..gone(&SessionId(id.into()))
        }
    }

    #[component]
    fn TeamSettleHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-inbox-team-settle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::SupportsBoard(true));
        let push_state = move |lead_settled: bool, fe_state: SessionState, fe_settled: bool, docs_settled: bool| {
            let working = u16::from(fe_state == SessionState::Running);
            let waiting = u16::from(fe_state == SessionState::Done && !fe_settled) + u16::from(!docs_settled);
            let lead = led("w-lead", lead_settled, working, waiting);
            let fe = member("w-fe", "Platform support", &lead, fe_state, fe_settled);
            let docs = member("w-docs", "Fold geometry", &lead, SessionState::Done, docs_settled);
            host.hear_for_test(Update::Sessions(vec![lead, fe, docs]));
        };
        // Start with lead Done and w-fe still Running.
        push_state(false, SessionState::Running, false, true);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (groups, folds) = inbox(desk, rex::Open::new());
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(
                            nsh_base::button()
                                .test_id("lead-settled-child-open")
                                .on_press(move || push_state(true, SessionState::Done, false, true))
                                .child(text("LeadSettled")),
                        )
                        .child(
                            nsh_base::button()
                                .test_id("all-settled")
                                .on_press(move || push_state(true, SessionState::Done, true, true))
                                .child(text("AllSettled")),
                        ),
                )
                .child(groups)
                .child(folds)
        })
    }

    let gone_in = std::time::Duration::from_secs(5);
    let mut config = EngineConfig::new(Root::of::<TeamSettleHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size::new(Points(320.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    // 1. While a teammate works, the team sits in Working and omits Settle (both hover and menu),
    //    while keeping Archive on the done lead so an unreachable teammate cannot trap the row.
    app.wait_for("text:/^Working$/").unwrap();
    assert_eq!(app.screen().count("label:Settle").unwrap(), 0, "working team must not render hover Settle");
    app.right_click("id:session-w-lead").unwrap();
    app.wait_for("text:/^Pin$/").unwrap();
    app.wait_for("text:/^Archive$/").unwrap();
    assert_eq!(app.screen().count("text:/^Settle$/").unwrap(), 0, "working team menu must omit Settle");

    // 2. Lead is already settled, one child is unsettled -> team sits in Done and MUST offer Settle
    //    both on hover and in its right-click menu.
    app.press("id:lead-settled-child-open").unwrap();
    app.wait_for("text:/^Done$/").unwrap();
    app.wait_for("label:Settle").unwrap();
    assert_eq!(app.screen().count("label:Settle").unwrap(), 1, "done team row must render hover Settle");
    app.right_click("id:session-w-lead").unwrap();
    app.wait_for("text:/^Settle$/").unwrap();
    app.wait_for("text:/^Archive$/").unwrap();

    // 3. Once every member is settled, the team moves to Settled and no longer offers Settle.
    app.press("id:all-settled").unwrap();
    app.wait_for("label:Settled: 1, folded").unwrap();
    app.wait_for_gone("text:/^Done$/", gone_in).unwrap();
    app.press("label:Settled: 1, folded").unwrap();
    app.wait_for("id:session-w-lead").unwrap();
    assert_eq!(app.screen().count("label:Settle").unwrap(), 0, "settled team has nothing left to settle");
    app.right_click("id:session-w-lead").unwrap();
    app.wait_for("text:/^Archive$/").unwrap();
    assert_eq!(app.screen().count("text:/^Settle$/").unwrap(), 0, "settled team menu must omit Settle");
}

#[test]
fn settle_session_refuses_active_teams_settles_cross_host_members_and_glance_menu_matches() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    use icebow_client::{Link, Update};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    type Outcome = Mutex<Option<Result<(), String>>>;
    static RESULT: OnceLock<Outcome> = OnceLock::new();
    let result = RESULT.get_or_init(|| Mutex::new(None));
    *result.lock().unwrap() = None;

    fn mk_lead(settled: bool, working: u16, waiting: u16) -> SessionSummary {
        SessionSummary {
            title: "Cross-host team".into(),
            state: SessionState::Done,
            settled,
            turns: 1,
            team: Some(icebow_proto::SessionTeam {
                root: SessionId("w-lead".into()),
                root_host: None,
                root_computer: None,
                is_root: true,
                working,
                waiting,
                needs_you: 0,
                total_members: 2,
                has_tasks: false,
                planned: false,
            }),
            ..gone(&SessionId("w-lead".into()))
        }
    }

    fn mk_remote_child(
        mac_name: &str,
        state: SessionState,
        settled: bool,
        tasks: Vec<icebow_proto::Task>,
    ) -> SessionSummary {
        SessionSummary {
            title: "Remote worker".into(),
            state,
            settled,
            turns: 1,
            tasks,
            from: Some(icebow_proto::Asker {
                session: SessionId("w-lead".into()),
                title: String::new(),
                on: mac_name.to_owned(),
                hops: 1,
                team_root: None,
                team_host: None,
                team_computer: None,
                report: true,
            }),
            ..gone(&SessionId("w-pc".into()))
        }
    }

    #[component]
    fn CrossHostSettleBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-inbox-xhost-settle-{}", std::process::id()));
        let mac_home = root.join("mac");
        let pc_home = root.join("pc");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&mac_home);
        let _ = std::fs::create_dir_all(&pc_home);
        let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
        let hosts = untracked(|| desk.hosts());
        let (mac, pc) = (hosts[0], hosts[1]);
        mac.hear_for_test(Update::Link(Link::Connected));
        pc.hear_for_test(Update::Link(Link::Connected));
        let mac_name = untracked(|| mac.computer_name().to_string());
        let lead_id = SessionId("w-lead".into());
        let pc_id = SessionId("w-pc".into());

        let push = move |lead: SessionSummary, pc_child: Option<SessionSummary>| {
            mac.hear_for_test(Update::Sessions(vec![lead]));
            pc.hear_for_test(Update::Sessions(pc_child.into_iter().collect()));
        };

        let outcome = (|| -> Result<(), String> {
            let expected_refusal = tr("app.sessions_team.cannot_settle_working");

            // 1. Cross-host teammate is still Running -> settle_session refuses with cannot_settle_working.
            push(mk_lead(false, 1, 0), Some(mk_remote_child(&mac_name, SessionState::Running, false, Vec::new())));
            if !matches!(settle_plan(desk, mac, &lead_id), SettlePlan::TeamBusy) {
                return Err("expected TeamBusy while remote teammate runs".into());
            }
            settle_session(desk, mac, &lead_id);
            if untracked(|| desk.trouble()) != Some(expected_refusal.clone()) {
                return Err(format!("expected cannot_settle_working refusal, got {:?}", untracked(|| desk.trouble())));
            }

            // 2. Cross-host teammate finished its turn but still runs a finite background command -> refuses.
            let bg = icebow_proto::Task {
                id: "bg1".into(),
                name: "cargo test".into(),
                kind: "command".into(),
                state: icebow_proto::TaskState::Running,
                says: String::new(),
                since_ms: 100,
                ended_ms: 0,
                can_stop: true,
            };
            push(mk_lead(false, 0, 1), Some(mk_remote_child(&mac_name, SessionState::Done, false, vec![bg])));
            if !matches!(settle_plan(desk, mac, &lead_id), SettlePlan::TeamBusy) {
                return Err("expected TeamBusy while teammate has a running background job".into());
            }

            // 3. Unreachable remote teammate (team.working == 1, no local child) -> refuses settle.
            push(mk_lead(false, 1, 0), None);
            if !matches!(settle_plan(desk, mac, &lead_id), SettlePlan::TeamBusy) {
                return Err("expected TeamBusy while unreachable remote member works".into());
            }

            // 4. Both lead on Mac and teammate on PC are unsettled Done -> targets PC child and Mac lead.
            push(mk_lead(false, 0, 1), Some(mk_remote_child(&mac_name, SessionState::Done, false, Vec::new())));
            let SettlePlan::Commands(targets) = settle_plan(desk, mac, &lead_id) else {
                return Err("expected Commands when whole cross-host team is done".into());
            };
            let target_keys: Vec<_> = targets.into_iter().map(|(h, id)| (h.place().home().clone(), id)).collect();
            if target_keys != vec![(pc_home.clone(), pc_id.clone()), (mac_home.clone(), lead_id.clone())] {
                return Err(format!("unexpected cross-host settle targets: {target_keys:?}"));
            }

            // 5. Lead on Mac already settled, teammate on PC still unsettled -> settles only PC teammate.
            push(mk_lead(true, 0, 1), Some(mk_remote_child(&mac_name, SessionState::Done, false, Vec::new())));
            let SettlePlan::Commands(targets) = settle_plan(desk, mac, &lead_id) else {
                return Err("expected Commands when lead settled and remote teammate open".into());
            };
            let target_keys: Vec<_> = targets.into_iter().map(|(h, id)| (h.place().home().clone(), id)).collect();
            if target_keys != vec![(pc_home.clone(), pc_id.clone())] {
                return Err(format!("expected only remote teammate settle target, got {target_keys:?}"));
            }
            Ok(())
        })();

        *RESULT.get().unwrap().lock().unwrap() = Some(outcome);

        // Leave state at #5 (lead settled on Mac, unsettled Done teammate on PC) for Glance `acted_on` check.
        let mac_name_for_btn = mac_name.clone();
        let dir_to_clean = root.clone();
        cleanup(move || {
            mac.end();
            pc.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mac_name_btn = mac_name_for_btn.clone();
            let state_text = move || {
                if mac
                    .session(&SessionId("w-lead".into()))
                    .is_some_and(|s| s.team.as_ref().is_some_and(|t| t.working > 0))
                {
                    "team:working"
                } else {
                    "team:done"
                }
            };
            view()
                .flex_1()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(
                            nsh_base::button()
                                .test_id("pc-working")
                                .on_press(move || {
                                    push(
                                        mk_lead(false, 1, 0),
                                        Some(mk_remote_child(&mac_name_btn, SessionState::Running, false, Vec::new())),
                                    )
                                })
                                .child(text("PcWorking")),
                        )
                        .child(text(state_text)),
                )
                .child(acted_on(
                    desk,
                    rex::Open::new(),
                    mac,
                    || SessionId("w-lead".into()),
                    view().test_id("glance-lead-tile").w(px(200.0)).h(px(60.0)).child(text("Cross-host team")),
                ))
        })
    }

    let gone_in = std::time::Duration::from_secs(5);
    let mut cfg = EngineConfig::new(Root::of::<CrossHostSettleBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = nsh_core::Size::new(Points(400.0), Points(300.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // Glance tile uses `acted_on`: when lead is settled and PC teammate is unsettled Done, menu offers Settle.
    app.wait_for("id:glance-lead-tile")?;
    if let Some(outcome) = result.lock().unwrap().take() {
        outcome?;
    } else {
        return Err("bench did not record a result".into());
    }
    app.wait_for("text:/^team:done$/")?;
    app.right_click("id:glance-lead-tile")?;
    app.wait_for("text:/^Settle$/")?;
    app.wait_for("text:/^Archive$/")?;

    // When PC teammate starts working, Glance menu omits Settle while keeping Archive on the done lead.
    app.press("id:pc-working")?;
    app.wait_for("text:/^team:working$/")?;
    app.wait_for_gone("text:/^Settle$/", gone_in)?;
    app.right_click("id:glance-lead-tile")?;
    app.wait_for("text:/^Archive$/")?;
    assert_eq!(app.screen().count("text:/^Settle$/")?, 0, "Glance tile menu must omit Settle while teammate works");
    drop(app);
    Ok(())
}
