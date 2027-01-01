use super::*;
use crate::ui::FoldPosture;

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
    assert!(s.is_surface_in_front(&term));

    // Opening a second surface makes it primary while keeping Terminal in open_order.
    s.open(sim.clone());
    assert_eq!(s.primary, Some(sim.clone()));
    assert_eq!(s.open_order, vec![term.clone(), sim.clone()]);
    assert!(!s.is_surface_in_front(&term));
    assert!(s.is_surface_in_front(&sim));

    // Pin Terminal below Simulator.
    s.split_below(term.clone());
    assert_eq!(s.primary, Some(sim.clone()));
    assert_eq!(s.split_bottom, Some(term.clone()));
    assert!(s.is_surface_in_front(&sim) && s.is_surface_in_front(&term));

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

#[test]
fn opening_or_toggling_collapsed_split_bottom_in_full_mode_promotes_it_to_primary() {
    let mut s = StageState::new();
    let preview = SurfaceId::preview();
    let term = SurfaceId::terminal();

    s.open(preview.clone());
    s.split_below(term.clone());
    s.toggle_full();
    assert_eq!(s.mode, StageMode::Full);
    assert!(!s.is_surface_in_front(&term), "collapsed split_bottom is hidden in Full mode");

    // Toggling the hidden split_bottom surface should bring it to front instead of closing it.
    assert!(s.toggle(term.clone()));
    assert_eq!(s.primary, Some(term.clone()));
    assert_eq!(s.split_bottom, None);
    assert!(s.is_surface_in_front(&term));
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
fn book_posture_always_parks_sidebar() {
    let book = FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 465.0, right_width: 465.0 };
    assert!(should_park_side_in_posture(1300.0, true, true, book));
    assert!(!should_park_side_in_posture(1300.0, true, true, FoldPosture::Flat));
    assert!(should_park_side_in_posture(951.0, true, true, FoldPosture::Flat));
}
