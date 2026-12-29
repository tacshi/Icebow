use super::*;

#[test]
fn width_clamping_protects_chat_and_stage_minimums() {
    // Wide window (1440) with 300px inbox -> remaining 1140, chat min 420 -> max 684 (60% of 1140)
    assert_eq!(clamp_stage_width(460.0, 1440.0, true, 320.0), 460.0);
    assert_eq!(clamp_stage_width(200.0, 1440.0, true, 320.0), 320.0);
    assert_eq!(clamp_stage_width(900.0, 1440.0, true, 320.0), 684.0);

    // Medium window (1100) with inbox parked -> remaining 1100, max_by_chat = 680, 65% = 715 -> max 680
    assert_eq!(clamp_stage_width(800.0, 1100.0, false, 320.0), 680.0);
    assert_eq!(clamp_stage_width(460.0, 1100.0, false, 320.0), 460.0);

    // Tight panes window (820) with inbox parked -> max_by_chat = 400
    assert_eq!(clamp_stage_width(460.0, 820.0, false, 320.0), 400.0);
}

#[test]
fn auto_park_applies_only_in_medium_docked_band() {
    assert!(!should_park_side(1200.0, true, true));
    assert!(!should_park_side(1180.0, true, true));
    assert!(should_park_side(1179.0, true, true));
    assert!(should_park_side(1100.0, true, true));
    assert!(should_park_side(820.0, true, true));
    assert!(!should_park_side(1100.0, true, false));
    assert!(!should_park_side(700.0, false, true));
}

#[test]
fn split_ratio_clamping_protects_pane_minimum_heights() {
    assert_eq!(clamp_split_ratio(0.60, 600.0), 0.60);
    assert!((clamp_split_ratio(0.05, 600.0) - 0.30).abs() < 0.001);
    assert!((clamp_split_ratio(0.95, 600.0) - 0.70).abs() < 0.001);
    assert_eq!(clamp_split_ratio(0.80, 300.0), 0.5);
}

#[test]
fn stage_state_handles_open_toggle_split_cycle_and_close() {
    let mut s = StageState::new();
    let term = SurfaceId::terminal();
    let sim = SurfaceId::simulator();
    let canvas = SurfaceId::canvas("demo", "board");

    assert!(!s.is_open());
    assert!(s.toggle(term.clone()));
    assert!(s.is_open());
    assert_eq!(s.mode, StageMode::Docked);
    assert_eq!(s.primary, Some(term.clone()));
    assert!(s.is_surface_visible(&term));

    // Opening a second surface makes it primary while keeping Terminal in open_order.
    s.open(sim.clone());
    assert_eq!(s.primary, Some(sim.clone()));
    assert_eq!(s.open_order, vec![term.clone(), sim.clone()]);
    assert!(!s.is_surface_visible(&term));
    assert!(s.is_surface_visible(&sim));

    // Pin Terminal below Simulator.
    s.split_below(term.clone());
    assert_eq!(s.primary, Some(sim.clone()));
    assert_eq!(s.split_bottom, Some(term.clone()));
    assert!(s.is_surface_visible(&sim) && s.is_surface_visible(&term));

    // Splitting the current primary below promotes the other open surface to primary.
    s.split_below(sim.clone());
    assert_eq!(s.primary, Some(term.clone()));
    assert_eq!(s.split_bottom, Some(sim.clone()));
    s.split_below(term.clone());
    assert_eq!(s.primary, Some(sim.clone()));
    assert_eq!(s.split_bottom, Some(term.clone()));

    // Closing Simulator promotes Terminal to primary and clears the split.
    s.close_surface(&sim);
    assert_eq!(s.primary, Some(term.clone()));
    assert_eq!(s.split_bottom, None);
    assert!(s.is_open());

    // Add Canvas, cycle between Terminal and Canvas.
    s.open(canvas.clone());
    assert_eq!(s.primary, Some(canvas.clone()));
    s.cycle(1, false);
    assert_eq!(s.primary, Some(term.clone()));
    s.cycle(-1, false);
    assert_eq!(s.primary, Some(canvas.clone()));

    // Toggle Full remembers opens_as across close/reopen.
    s.toggle_full();
    assert_eq!(s.mode, StageMode::Full);
    s.close();
    assert!(!s.is_open());
    assert_eq!(s.last_surface, Some(canvas.clone()), "close remembers last surface for edge reopen");
    assert!(s.open_order.is_empty());
    s.open(term.clone());
    assert_eq!(s.mode, StageMode::Full);

    // Toggling the sole open surface closes the Stage.
    assert!(!s.toggle(term.clone()));
    assert!(!s.is_open());
}

#[test]
fn the_team_tab_comes_first_whichever_opens_first() {
    let (team, beside, file) = (SurfaceId::team(), SurfaceId::session(), SurfaceId::file());
    let mut s = StageState::new();
    s.open(team.clone());
    s.open(beside.clone());
    assert_eq!(s.switcher_tabs(false), vec![team.clone(), beside.clone()]);

    // Coming back to the session opens the agent beside before the Team panel.
    s.close();
    s.open(beside.clone());
    s.open(team.clone());
    s.open(file.clone());
    assert_eq!(s.switcher_tabs(false), vec![team.clone(), beside.clone(), file]);
    s.focus_surface(beside.clone());
    s.open(team.clone());
    assert_eq!(s.switcher_tabs(false)[..2], [team, beside], "a press moves no tab");
}

#[test]
fn split_stage_keeps_preview_reachable_when_third_tab_opens() {
    let mut s = StageState::new();
    let preview = SurfaceId::preview();
    let term = SurfaceId::terminal();
    let file = SurfaceId::file();

    // Preview split above Terminal: both surfaces are visible, so no top switcher tabs needed.
    s.open(preview.clone());
    s.split_below(term.clone());
    assert_eq!(s.switcher_tabs(true), vec![preview.clone()]);

    // Opening a 3rd tab (File) keeps Preview in the top switcher alongside File while
    // Terminal remains pinned in the bottom split.
    s.open(file.clone());
    assert_eq!(s.primary, Some(file.clone()));
    assert_eq!(s.split_bottom, Some(term.clone()));
    assert_eq!(s.switcher_tabs(true), vec![preview.clone(), file.clone()]);
    assert_eq!(s.switcher_tabs(false), vec![preview.clone(), term.clone(), file.clone()]);

    // Cycling tabs while split cycles only the top pane and never demotes Preview/File below.
    s.cycle(1, true);
    assert_eq!(s.primary, Some(preview.clone()));
    assert_eq!(s.split_bottom, Some(term.clone()));
    s.cycle(1, true);
    assert_eq!(s.primary, Some(file.clone()));
    assert_eq!(s.split_bottom, Some(term.clone()));

    // Clicking Preview's tab focuses it without disturbing the bottom split.
    s.focus_surface(preview.clone());
    assert_eq!(s.primary, Some(preview.clone()));
    assert_eq!(s.split_bottom, Some(term.clone()));

    // Closing File leaves Preview on top above Terminal with 1 top tab again.
    s.close_surface(&file);
    assert_eq!(s.primary, Some(preview.clone()));
    assert_eq!(s.split_bottom, Some(term));
    assert_eq!(s.switcher_tabs(true), vec![preview]);
}

fn make_session(id: &str, settled: bool, archived: bool, links: Vec<GitHubLink>) -> SessionSummary {
    SessionSummary {
        id: SessionId(id.into()),
        title: id.into(),
        asked: None,
        projects: Vec::new(),
        state: icebow_proto::SessionState::Done,
        says: String::new(),
        updated_ms: 0,
        settled,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 1,
        archived,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links,
        plugin_links: Vec::new(),
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        project_paths: Vec::new(),
    }
}

fn pr_link(number: u64, repo: &str, state: &str) -> GitHubLink {
    GitHubLink {
        kind: GitHubKind::PullRequest,
        number,
        url: format!("https://github.com/{repo}/pull/{number}"),
        title: format!("PR #{number}"),
        state: state.into(),
        repo: repo.into(),
        head_sha: None,
        draft: false,
        ..GitHubLink::default()
    }
}

#[test]
fn session_surface_closes_only_when_owner_settled_and_not_active() {
    let h1 = "host-a";
    let h2 = "host-b";
    let w1 = SessionId("w1324".into());
    let w2 = SessionId("w1326".into());

    // Settled owner + switched to another session, another host, or Home -> close.
    assert!(should_close_session_surface(&h1, &w1, true, Some((&h1, &w2))));
    assert!(should_close_session_surface(&h1, &w1, true, Some((&h2, &w1))));
    assert!(should_close_session_surface(&h1, &w1, true, None));

    // Staying on or switching to the owner itself -> keep open.
    assert!(!should_close_session_surface(&h1, &w1, true, Some((&h1, &w1))));

    // Active (unsettled) owner -> keep open regardless of switch.
    assert!(!should_close_session_surface(&h1, &w1, false, Some((&h1, &w2))));
    assert!(!should_close_session_surface(&h1, &w1, false, None));
}

#[test]
fn github_surface_closes_for_merged_pr_and_settled_owner_but_protects_active_and_standalone() {
    let h1 = "host-a";
    let h2 = "host-b";
    let w1 = SessionId("w1324".into());
    let w2 = SessionId("w1326".into());
    let w3 = SessionId("w1327".into());

    let settled_w1 = make_session("w1324", true, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
    let unsettled_w1_merged_link = make_session("w1324", false, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
    let active_w1 = make_session("w1324", false, false, vec![pr_link(385, "tacshi/Icebow", "OPEN")]);
    let active_w2 = make_session("w1326", false, false, Vec::new());
    let active_w2_same_pr = make_session("w1326", false, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
    let archived_w1 = make_session("w1324", false, true, Vec::new());

    // 1. Settled session + merged PR -> closes when switching to another session or Home.
    let merged_probe = GitHubSurfaceProbe {
        host: &h1,
        kind: GitHubKind::PullRequest,
        number: 385,
        repo: "tacshi/icebow",
        origin_session: Some((&h1, &w1)),
        detail_linked_sessions: std::slice::from_ref(&w1),
        detail_merged: true,
    };
    assert!(should_close_github_surface(
        &merged_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, id| (*id == w1).then(|| settled_w1.clone()),
    ));
    assert!(should_close_github_surface(&merged_probe, Some((&h1, &settled_w1)), None, |_, id| {
        (*id == w1).then(|| settled_w1.clone())
    }));

    // 2. Merged PR closes immediately even before host marks `w1.settled = true`.
    assert!(should_close_github_surface(
        &merged_probe,
        Some((&h1, &active_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, id| (*id == w1).then(|| active_w1.clone()),
    ));

    // 3. Summary link marked MERGED closes even when GitHub detail is not cached yet.
    let uncached_probe = GitHubSurfaceProbe {
        host: &h1,
        kind: GitHubKind::PullRequest,
        number: 385,
        repo: "tacshi/icebow",
        origin_session: Some((&h1, &w1)),
        detail_linked_sessions: &[],
        detail_merged: false,
    };
    assert!(should_close_github_surface(
        &uncached_probe,
        Some((&h1, &unsettled_w1_merged_link)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, id| (*id == w1).then(|| unsettled_w1_merged_link.clone()),
    ));

    // 4. Settled owner closes even when detail says OPEN (e.g. merged externally before refresh).
    assert!(should_close_github_surface(
        &uncached_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, id| (*id == w1).then(|| make_session("w1324", true, false, vec![pr_link(385, "tacshi/Icebow", "OPEN")])),
    ));

    // 5. Active (unsettled) owner + OPEN PR stays open when switching to another session.
    assert!(!should_close_github_surface(
        &uncached_probe,
        Some((&h1, &active_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, id| (*id == w1).then(|| active_w1.clone()),
    ));

    // 6. Switching TO the owning session (or another session linked to the same PR) keeps it open.
    assert!(!should_close_github_surface(
        &merged_probe,
        Some((&h1, &active_w2)),
        Some((&h1, &w1, Some(&settled_w1))),
        |_, id| (*id == w1).then(|| settled_w1.clone()),
    ));
    assert!(!should_close_github_surface(
        &merged_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2_same_pr))),
        |_, id| (*id == w1).then(|| settled_w1.clone()),
    ));

    // 7. Same SessionId on a DIFFERENT host does not suppress closing.
    assert!(should_close_github_surface(&merged_probe, Some((&h1, &settled_w1)), Some((&h2, &w1, None)), |_, id| {
        (*id == w1).then(|| settled_w1.clone())
    },));

    // 8. Merged PR left open while on w2 closes when later switching from w2 to w3.
    assert!(should_close_github_surface(&merged_probe, Some((&h1, &active_w2)), Some((&h1, &w3, None)), |_, id| (*id
        == w1)
        .then(|| settled_w1.clone()),));

    // 9. Open PR shared by one settled and one active session stays open until merged or all settled.
    let shared_owners = [w1.clone(), w3.clone()];
    let shared_open_probe = GitHubSurfaceProbe {
        host: &h1,
        kind: GitHubKind::PullRequest,
        number: 385,
        repo: "tacshi/icebow",
        origin_session: Some((&h1, &w1)),
        detail_linked_sessions: &shared_owners,
        detail_merged: false,
    };
    let active_w3 = make_session("w1327", false, false, Vec::new());
    assert!(!should_close_github_surface(
        &shared_open_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, id| if *id == w1 { Some(make_session("w1324", true, false, Vec::new())) } else { Some(active_w3.clone()) },
    ));

    // 10. Standalone GitHub item with no owning session never auto-closes.
    let standalone_probe = GitHubSurfaceProbe {
        host: &h1,
        kind: GitHubKind::PullRequest,
        number: 999,
        repo: "tacshi/icebow",
        origin_session: None,
        detail_linked_sessions: &[],
        detail_merged: true,
    };
    assert!(!should_close_github_surface(
        &standalone_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, _| None,
    ));

    // 11. Archived owner with an opened Issue closes when switching away.
    let issue_probe = GitHubSurfaceProbe {
        host: &h1,
        kind: GitHubKind::Issue,
        number: 42,
        repo: "tacshi/icebow",
        origin_session: Some((&h1, &w1)),
        detail_linked_sessions: &[],
        detail_merged: false,
    };
    assert!(should_close_github_surface(
        &issue_probe,
        Some((&h1, &archived_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, id| (*id == w1).then(|| archived_w1.clone()),
    ));

    // 12. Unknown/missing session while PR is not merged does not spuriously close.
    assert!(!should_close_github_surface(
        &uncached_probe,
        Some((&h1, &active_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_, _| None,
    ));

    // 13. A PR shown by one computer for a session on another follows that session.
    let lent_probe = GitHubSurfaceProbe { host: &h2, detail_linked_sessions: &[], ..merged_probe.clone() };
    assert!(!should_close_github_surface(&lent_probe, None, Some((&h1, &w1, None)), |_, _| None));
    assert!(should_close_github_surface(&lent_probe, None, Some((&h2, &w1, None)), |_, _| None));
    assert!(should_close_github_surface(
        &GitHubSurfaceProbe { host: &h2, ..uncached_probe.clone() },
        None,
        None,
        |host, id| { (*host == h1 && *id == w1).then(|| settled_w1.clone()) }
    ));
}

#[test]
fn stage_distinguishes_sidecar_suspend_from_user_close_and_keeps_other_surfaces() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    type BenchOutcome = Mutex<Option<Result<(), String>>>;
    static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
    let result = RESULT.get_or_init(|| Mutex::new(None));
    *result.lock().unwrap() = None;

    #[component]
    fn StageSidecarBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root_dir = std::env::temp_dir().join(format!("icebow-stage-sidecar-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root_dir);
            let _ = std::fs::create_dir_all(&root_dir);

            let shown = signal(root_dir.clone());
            let shared = crate::host::Shared::new(shown);
            let host = Host::start_test(crate::host::Place::Here(root_dir.clone()), shared);
            let prefs = Prefs::start(root_dir.clone());
            let stage = Stage::new(prefs, signal(false));

            let outcome = (|| -> Result<(), String> {
                let parent_a = (root_dir.clone(), SessionId("w-parentA".into()));
                let sidecar_a = SessionId("w-sideA".into());

                // Open sidecar A alongside Terminal; suspending sidecar keeps Terminal open and
                // does NOT emit closed_sidecar.
                stage.open(SurfaceId::terminal());
                stage.open_beside_for_parent(host, &host, &sidecar_a, parent_a.clone());
                if !stage.is_open()
                    || stage.beside_parent() != Some(parent_a.clone())
                    || stage.closed_sidecar().is_some()
                {
                    return Err("open_beside_for_parent should bind parent without closing".into());
                }

                stage.suspend_beside();
                if !stage.is_open() || !stage.is_surface_open(&SurfaceId::terminal()) {
                    return Err("Terminal must stay open when sidecar is suspended".into());
                }
                if stage.is_surface_open(&SurfaceId::session())
                    || stage.beside().is_some()
                    || stage.beside_parent().is_some()
                    || stage.closed_sidecar().is_some()
                {
                    return Err("programmatic suspend must hide sidecar without emitting user-closed".into());
                }

                // When sidecar is the only open surface, suspending collapses Stage cleanly.
                stage.close_surface(&SurfaceId::terminal());
                stage.open_beside_for_parent(host, &host, &sidecar_a, parent_a.clone());
                stage.suspend_beside();
                if stage.is_open() || stage.closed_sidecar().is_some() {
                    return Err("suspending sole sidecar must auto-collapse Stage without user-closed".into());
                }

                // Explicit user close via close_surface emits closed_sidecar once for parent_a.
                stage.open_beside_for_parent(host, &host, &sidecar_a, parent_a.clone());
                stage.close_surface(&SurfaceId::session());
                let closed1 = stage.closed_sidecar().ok_or("close_surface must record closed_sidecar")?;
                if (closed1.0, closed1.1) != parent_a || stage.is_open() {
                    return Err("close_surface recorded wrong parent or left Stage open".into());
                }

                // Explicit user close via close_beside increments seq once.
                stage.open_beside_for_parent(host, &host, &sidecar_a, parent_a.clone());
                stage.close_beside();
                let closed2 = stage.closed_sidecar().ok_or("close_beside must record closed_sidecar")?;
                if (closed2.0, closed2.1) != parent_a || closed2.2 <= closed1.2 {
                    return Err("close_beside must emit fresh closed_sidecar".into());
                }

                // Explicit close via stage.close() also records closed_sidecar once.
                stage.open_beside_for_parent(host, &host, &sidecar_a, parent_a.clone());
                stage.close();
                let closed3 = stage.closed_sidecar().ok_or("stage.close must record closed_sidecar")?;
                if (closed3.0, closed3.1) != parent_a || closed3.2 <= closed2.2 {
                    return Err("stage.close must emit fresh closed_sidecar".into());
                }

                let dir_to_clean = root_dir.clone();
                cleanup(move || {
                    host.end();
                    let _ = std::fs::remove_dir_all(&dir_to_clean);
                });
                Ok(())
            })();

            *RESULT.get().unwrap().lock().unwrap() = Some(outcome);
            view().w(px(40.0)).h(px(20.0)).test_id("stage-sidecar-bench-done").child(text("done"))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<StageSidecarBench>());
    cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:stage-sidecar-bench-done")?;
    drop(app);
    result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
}

#[test]
fn book_posture_always_parks_sidebar_and_aligns_docked_stage_to_right_half() {
    let book = FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 465.0, right_width: 465.0 };

    // Even if a wide Book foldable exceeds WIDE_STAGE_BREAKPOINT, Book always parks the sidebar.
    assert!(should_park_side_in_posture(1300.0, true, true, book));
    assert!(!should_park_side_in_posture(1300.0, true, true, FoldPosture::Flat));
    assert!(should_park_side_in_posture(951.0, true, true, FoldPosture::Flat));

    // Docked Stage in Book with sidebar hidden fills exact right_width and hides resize grip.
    let layout = docked_stage_layout(460.0, 951.0, false, MIN_STAGE_WIDTH, book);
    assert_eq!(layout, DockedStageLayout { width: 465.0, resizable: false });

    // Flat posture preserves clamped width and resizability.
    let flat = docked_stage_layout(460.0, 951.0, false, MIN_STAGE_WIDTH, FoldPosture::Flat);
    assert_eq!(flat, DockedStageLayout { width: 460.0, resizable: true });
}

#[test]
fn tabletop_posture_aligns_stage_vertical_split_across_horizontal_hinge() {
    // iPhone Duo Inner Portrait (669 × 951) Tabletop: single-column (!panes) still allows split!
    let tabletop =
        FoldPosture::Tabletop { hinge_top: 465.0, hinge_bottom: 486.0, top_height: 465.0, bottom_height: 465.0 };
    assert!(can_split_stage_in_posture(false, 883.0, 68.0, tabletop, false));
    let split = stage_split_layout(0.60, 883.0, 68.0, tabletop);
    assert_eq!(split, StageSplitLayout { top_height: 397.0, hinge_height: 21.0, bottom_top: 418.0, resizable: false });

    // Unmeasured host (height = 0) never panics and does not split.
    assert!(!can_split_stage_in_posture(true, 0.0, 0.0, tabletop, false));
    assert!(!can_split_stage_in_posture(true, 300.0, 68.0, tabletop, false));
    // With keyboard open (shrinking host below hinge), split stays alive proportionally above the
    // keyboard so focusing Terminal in the lower pane never hides it.
    assert!(can_split_stage_in_posture(false, 300.0, 68.0, tabletop, true));
    let kb_split = stage_split_layout(0.60, 300.0, 68.0, tabletop);
    assert_eq!(kb_split, StageSplitLayout { top_height: 150.0, hinge_height: 0.0, bottom_top: 150.0, resizable: true });
    let unmeasured = stage_split_layout(0.60, 0.0, 0.0, tabletop);
    assert_eq!(unmeasured, StageSplitLayout { top_height: 0.0, hinge_height: 0.0, bottom_top: 0.0, resizable: true });
    assert_eq!(tabletop_unsplit_bottom(0.0, 0.0, tabletop), 0.0);
    assert_eq!(tabletop_unsplit_bottom(883.0, 68.0, tabletop), 486.0);

    // Flat single-column does not split; Flat multi-pane splits proportionally and stays resizable.
    assert!(!can_split_stage_in_posture(false, 883.0, 68.0, FoldPosture::Flat, false));
    assert!(can_split_stage_in_posture(true, 600.0, 68.0, FoldPosture::Flat, false));
    let flat = stage_split_layout(0.60, 600.0, 68.0, FoldPosture::Flat);
    assert_eq!(flat, StageSplitLayout { top_height: 360.0, hinge_height: 0.0, bottom_top: 360.0, resizable: true });
}
