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
        project_paths: Vec::new(),
        locked_project_paths: Vec::new(),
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
        origin_session: Some(&w1),
        detail_linked_sessions: std::slice::from_ref(&w1),
        detail_merged: true,
    };
    assert!(should_close_github_surface(
        &merged_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |id| (*id == w1).then(|| settled_w1.clone()),
    ));
    assert!(should_close_github_surface(&merged_probe, Some((&h1, &settled_w1)), None, |id| {
        (*id == w1).then(|| settled_w1.clone())
    }));

    // 2. Merged PR closes immediately even before host marks `w1.settled = true`.
    assert!(should_close_github_surface(
        &merged_probe,
        Some((&h1, &active_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |id| (*id == w1).then(|| active_w1.clone()),
    ));

    // 3. Summary link marked MERGED closes even when GitHub detail is not cached yet.
    let uncached_probe = GitHubSurfaceProbe {
        host: &h1,
        kind: GitHubKind::PullRequest,
        number: 385,
        repo: "tacshi/icebow",
        origin_session: Some(&w1),
        detail_linked_sessions: &[],
        detail_merged: false,
    };
    assert!(should_close_github_surface(
        &uncached_probe,
        Some((&h1, &unsettled_w1_merged_link)),
        Some((&h1, &w2, Some(&active_w2))),
        |id| (*id == w1).then(|| unsettled_w1_merged_link.clone()),
    ));

    // 4. Settled owner closes even when detail says OPEN (e.g. merged externally before refresh).
    assert!(should_close_github_surface(
        &uncached_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |id| (*id == w1).then(|| make_session("w1324", true, false, vec![pr_link(385, "tacshi/Icebow", "OPEN")])),
    ));

    // 5. Active (unsettled) owner + OPEN PR stays open when switching to another session.
    assert!(!should_close_github_surface(
        &uncached_probe,
        Some((&h1, &active_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |id| (*id == w1).then(|| active_w1.clone()),
    ));

    // 6. Switching TO the owning session (or another session linked to the same PR) keeps it open.
    assert!(!should_close_github_surface(
        &merged_probe,
        Some((&h1, &active_w2)),
        Some((&h1, &w1, Some(&settled_w1))),
        |id| (*id == w1).then(|| settled_w1.clone()),
    ));
    assert!(!should_close_github_surface(
        &merged_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2_same_pr))),
        |id| (*id == w1).then(|| settled_w1.clone()),
    ));

    // 7. Same SessionId on a DIFFERENT host does not suppress closing.
    assert!(should_close_github_surface(&merged_probe, Some((&h1, &settled_w1)), Some((&h2, &w1, None)), |id| {
        (*id == w1).then(|| settled_w1.clone())
    },));

    // 8. Merged PR left open while on w2 closes when later switching from w2 to w3.
    assert!(should_close_github_surface(&merged_probe, Some((&h1, &active_w2)), Some((&h1, &w3, None)), |id| (*id
        == w1)
        .then(|| settled_w1.clone()),));

    // 9. Open PR shared by one settled and one active session stays open until merged or all settled.
    let shared_owners = [w1.clone(), w3.clone()];
    let shared_open_probe = GitHubSurfaceProbe {
        host: &h1,
        kind: GitHubKind::PullRequest,
        number: 385,
        repo: "tacshi/icebow",
        origin_session: Some(&w1),
        detail_linked_sessions: &shared_owners,
        detail_merged: false,
    };
    let active_w3 = make_session("w1327", false, false, Vec::new());
    assert!(!should_close_github_surface(
        &shared_open_probe,
        Some((&h1, &settled_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |id| if *id == w1 { Some(make_session("w1324", true, false, Vec::new())) } else { Some(active_w3.clone()) },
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
        |_| None,
    ));

    // 11. Archived owner with an opened Issue closes when switching away.
    let issue_probe = GitHubSurfaceProbe {
        host: &h1,
        kind: GitHubKind::Issue,
        number: 42,
        repo: "tacshi/icebow",
        origin_session: Some(&w1),
        detail_linked_sessions: &[],
        detail_merged: false,
    };
    assert!(should_close_github_surface(
        &issue_probe,
        Some((&h1, &archived_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |id| (*id == w1).then(|| archived_w1.clone()),
    ));

    // 12. Unknown/missing session while PR is not merged does not spuriously close.
    assert!(!should_close_github_surface(
        &uncached_probe,
        Some((&h1, &active_w1)),
        Some((&h1, &w2, Some(&active_w2))),
        |_| None,
    ));
}
