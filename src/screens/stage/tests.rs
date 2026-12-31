use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use nsh_core::platform::Os;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use super::*;
use crate::{
    prefs::Prefs,
    stage::{DEFAULT_STAGE_WIDTH, SurfaceScope, SurfaceSpec},
};

struct TestSurface(&'static AtomicBool);

impl Surface for TestSurface {
    fn spec(&self) -> SurfaceSpec {
        SurfaceSpec {
            id: SurfaceId::terminal(),
            scope: SurfaceScope::Host,
            title: computed(|| SharedString::from("Terminal")),
            close_label: computed(|| SharedString::from("Hide the terminal")),
            icon: Icon::Terminal,
            symbol: "terminal",
            min_width: MIN_STAGE_WIDTH,
            can_split_bottom: true,
            keep_alive: true,
            available: computed(|| true),
            badge: computed(|| None),
        }
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let active = self.0;
        effect(move || {
            active.store(ctx.active.get(), Ordering::SeqCst);
        });
        view().flex_1().test_id("test-surface-body").child(label("Shell output", Type::Body)).into_element()
    }
}

#[test]
fn docked_stage_slot_slides_flush_with_beside_and_collapses_in_glance() -> Result<(), String> {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    ACTIVE.store(false, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("icebow-stage-test-{}", std::process::id()));

    #[component]
    fn StageBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let dir = std::env::temp_dir().join(format!("icebow-stage-test-{}", std::process::id()));
            let prefs = Prefs::start(dir);
            let glancing = signal(false);
            let stage = Stage::new(prefs, glancing);
            stage.register(TestSurface(&ACTIVE));
            let field = LineField::default();

            let controls = view()
                .h(px(44.0))
                .flex_shrink_0()
                .flex_row()
                .child(
                    nsh_base::button()
                        .test_id("toggle-stage")
                        .on_press(move || {
                            stage.toggle(SurfaceId::terminal());
                        })
                        .child(label("Toggle", Type::Body)),
                )
                .child(
                    nsh_base::button()
                        .test_id("toggle-full")
                        .on_press(move || stage.toggle_full())
                        .child(label("Full", Type::Body)),
                )
                .child(
                    nsh_base::button()
                        .test_id("toggle-glance")
                        .on_press(move || glancing.update(|g| *g = !*g))
                        .child(label("Glance", Type::Body)),
                );

            let beside = view()
                .flex_1()
                .min_w(px(0.0))
                .style_when(move || stage.is_full() && !glancing.get(), |s| s.hidden())
                .test_id("beside")
                .child(label("Conversation", Type::Body));

            let body = view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
                stage,
                move || glancing.get(),
                || true,
                field,
            ));

            view().flex_1().min_h(px(0.0)).child(controls).child(body)
        })
    }

    let mut config = EngineConfig::new(Root::of::<StageBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(1440.0), Points(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:beside")?;

    // Closed: beside fills the full width, slot is clipped at 0px, and surface is inactive.
    let beside = app.screen().layout("id:beside")?.ok_or("beside missing")?.bounds;
    assert!((beside.size.width.0 - 1440.0).abs() <= 0.5, "beside fills window when closed: {beside:?}");
    assert!(!ACTIVE.load(Ordering::SeqCst), "surface starts inactive when closed");
    assert!(app.screen().layout("id:test-surface-body")?.is_none(), "surface body stays hidden when closed");

    // Open: slot grows to target width flush with beside, panel sits at slot's leading edge.
    app.press("id:toggle-stage")?;
    app.wait_for("id:test-surface-body")?;
    assert!(ACTIVE.load(Ordering::SeqCst), "surface activates immediately on open");
    let beside_open = app.screen().layout("id:beside")?.ok_or("beside missing")?.bounds;
    let slot_open = app.screen().layout("id:stage-slot")?.ok_or("stage-slot missing")?.bounds;
    let panel_open = app.screen().layout("id:stage")?.ok_or("stage panel missing")?.bounds;
    let expected_beside = 1440.0 - DEFAULT_STAGE_WIDTH;
    assert!(
        (beside_open.size.width.0 - expected_beside).abs() <= 0.5,
        "beside shrinks flush with slot: {beside_open:?}"
    );
    assert!(
        (slot_open.origin.x.0 - expected_beside).abs() <= 0.5
            && (slot_open.size.width.0 - DEFAULT_STAGE_WIDTH).abs() <= 0.5,
        "slot occupies trailing width: {slot_open:?}"
    );
    assert!(
        (panel_open.origin.x.0 - slot_open.origin.x.0).abs() <= 0.5
            && (panel_open.size.width.0 - DEFAULT_STAGE_WIDTH).abs() <= 0.5,
        "panel aligns to slot leading edge with full target width: {panel_open:?}"
    );

    // Close: slot targets 0px while surface stays active during the slide-out, then deactivates.
    app.press("id:toggle-stage")?;
    let beside_closing = app.screen().layout("id:beside")?.ok_or("beside missing")?.bounds;
    assert!((beside_closing.size.width.0 - 1440.0).abs() <= 0.5, "beside expands to full width: {beside_closing:?}");
    assert!(ACTIVE.load(Ordering::SeqCst), "surface remains active while slide-out animation runs");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while ACTIVE.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        app.settle();
    }
    assert!(!ACTIVE.load(Ordering::SeqCst), "surface deactivates once close slide completes");

    // Rapid close -> reopen cancels the pending hide timer so surface stays active.
    app.press("id:toggle-stage")?;
    app.wait_for("id:test-surface-body")?;
    app.press("id:toggle-stage")?;
    std::thread::sleep(Duration::from_millis(50));
    app.press("id:toggle-stage")?;
    std::thread::sleep(Duration::from_millis(BASE as u64 + 80));
    app.wait_for("id:test-surface-body")?;
    assert!(ACTIVE.load(Ordering::SeqCst), "reopening mid-close cancels stale hide timer");

    // Full + Glance: full Stage takes 100%, and entering Glance collapses slot to 0px immediately.
    app.press("id:toggle-full")?;
    let slot_full = app.screen().layout("id:stage-slot")?.ok_or("stage-slot missing")?.bounds;
    assert!((slot_full.size.width.0 - 1440.0).abs() <= 0.5, "full stage takes full width: {slot_full:?}");
    app.press("id:toggle-glance")?;
    let beside_glance = app.screen().layout("id:beside")?.ok_or("beside missing")?.bounds;
    assert!(
        (beside_glance.size.width.0 - 1440.0).abs() <= 0.5,
        "beside reclaims full width when glancing: {beside_glance:?}"
    );
    assert!(app.screen().layout("id:stage-slot")?.is_none(), "full stage slot collapses in Glance");
    assert!(!ACTIVE.load(Ordering::SeqCst), "surface deactivates immediately in Glance");
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn docked_stage_hides_immediately_when_reduce_motion_is_enabled() -> Result<(), String> {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    ACTIVE.store(false, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("icebow-stage-rm-test-{}", std::process::id()));

    #[component]
    fn ReducedBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let dir = std::env::temp_dir().join(format!("icebow-stage-rm-test-{}", std::process::id()));
            let prefs = Prefs::start(dir);
            let glancing = signal(false);
            let stage = Stage::new(prefs, glancing);
            stage.register(TestSurface(&ACTIVE));
            let field = LineField::default();

            let beside = view().flex_1().min_w(px(0.0)).test_id("beside").child(
                nsh_base::button()
                    .test_id("toggle-stage")
                    .on_press(move || {
                        stage.toggle(SurfaceId::terminal());
                    })
                    .child(label("Toggle", Type::Body)),
            );

            view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
                stage,
                move || glancing.get(),
                || true,
                field,
            ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ReducedBench>());
    config.environment.os = Os::MacOs;
    config.environment.reduce_motion = true;
    config.viewport = Size::new(Points(1440.0), Points(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:beside")?;

    app.press("id:toggle-stage")?;
    app.wait_for("id:test-surface-body")?;
    assert!(ACTIVE.load(Ordering::SeqCst));

    app.press("id:toggle-stage")?;
    assert!(!ACTIVE.load(Ordering::SeqCst), "reduce_motion deactivates surface immediately on close");
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn tablet_fullscreen_stage_clears_top_safe_area_status_bar() -> Result<(), String> {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    ACTIVE.store(false, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("icebow-stage-ipad-test-{}", std::process::id()));

    #[component]
    fn TabletStageBench() -> impl IntoElement {
        let dir = std::env::temp_dir().join(format!("icebow-stage-ipad-test-{}", std::process::id()));
        let prefs = Prefs::start(dir);
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        stage.register(TestSurface(&ACTIVE));
        stage.open(SurfaceId::terminal());
        let field = LineField::default();

        let beside =
            view().flex_1().min_w(px(0.0)).style_when(move || stage.is_full(), |s| s.hidden()).test_id("beside").child(
                nsh_base::button()
                    .test_id("toggle-full")
                    .on_press(move || stage.toggle_full())
                    .child(label("Full", Type::Body)),
            );

        view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
            stage,
            move || glancing.get(),
            || true,
            field,
        ))
    }

    let mut config = EngineConfig::new(Root::of::<TabletStageBench>());
    config.environment.os = Os::Ios;
    config.environment.safe_area = EdgeInsets { top: px(24.0), right: px(0.0), bottom: px(20.0), left: px(0.0) };
    config.viewport = Size::new(Points(1180.0), Points(820.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:test-surface-body")?;

    // Docked: terminal pane stays below the 24pt iPad status bar even before Overhead reports.
    let docked_body = app.screen().layout("id:test-surface-body")?.ok_or("docked body missing")?.bounds;
    assert!(
        docked_body.origin.y.0 >= 24.0 + 44.0 - 0.5,
        "docked tablet stage header must clear top safe area: {docked_body:?}"
    );

    // Fullscreen: terminal header still clears the 24pt iPad status bar instead of starting at y=0.
    app.press("id:toggle-full")?;
    app.wait_for("id:test-surface-body")?;
    let full_body = app.screen().layout("id:test-surface-body")?.ok_or("full body missing")?.bounds;
    assert!(
        full_body.origin.y.0 >= 24.0 + 44.0 - 0.5,
        "fullscreen tablet stage header must clear top safe area: {full_body:?}"
    );

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn tablet_docked_stage_ignores_sibling_nav_bar_overhead() -> Result<(), String> {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    ACTIVE.store(false, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("icebow-stage-ipad-overhead-test-{}", std::process::id()));

    #[component]
    fn TabletOverheadBench() -> impl IntoElement {
        crate::ui::leave_room_underneath();
        let dir = std::env::temp_dir().join(format!("icebow-stage-ipad-overhead-test-{}", std::process::id()));
        let prefs = Prefs::start(dir);
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        stage.register(TestSurface(&ACTIVE));
        stage.open(SurfaceId::terminal());
        let field = LineField::default();

        // Sibling navigation stack reports a 44pt+ system bar below the 24pt status bar via
        // `Overhead`. The docked Right Stage has no system bar above it and must stay aligned
        // directly below `safe_area().top` instead of shifting down by `room_above()`.
        let page = crate::ui::stacked(
            "home",
            Some(crate::ui::PageBar::new(|| SharedString::from("Home"))),
            || {},
            view().flex_1().test_id("beside-page").child(label("Conversation", Type::Body)),
        );
        let beside = view().flex_1().min_w(px(0.0)).pt_safe_area().child(crate::ui::stack(page, None::<NavPage>));
        let overhead_label = {
            let above = crate::ui::room_above();
            label(move || format!("ABOVE:{:.0}", above()), Type::Body)
        };

        view()
            .flex_1()
            .flex_row()
            .min_h(px(0.0))
            .child(beside)
            .child(view().w(px(0.0)).h(px(0.0)).child(overhead_label))
            .child(docked_with(stage, move || glancing.get(), || true, field))
    }

    let mut config = EngineConfig::new(Root::of::<TabletOverheadBench>());
    config.environment.os = Os::Ios;
    config.environment.safe_area = EdgeInsets { top: px(24.0), right: px(0.0), bottom: px(20.0), left: px(0.0) };
    config.viewport = Size::new(Points(1180.0), Points(820.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:test-surface-body")?;
    app.wait_for("id:beside-page")?;

    let beside_page = app.screen().layout("id:beside-page")?.ok_or("beside-page missing")?.bounds;
    assert!(
        beside_page.origin.y.0 > 24.0 + 30.0,
        "sibling nav page should sit below status bar + system nav bar so Overhead is active: {beside_page:?}"
    );
    let docked_body = app.screen().layout("id:test-surface-body")?.ok_or("docked body missing")?.bounds;
    let expected_body_y = 24.0 + 44.0;
    assert!(
        (docked_body.origin.y.0 - expected_body_y).abs() <= 2.0,
        "docked tablet stage must align directly below safe_area.top (expected ~{expected_body_y}), not shift down by sibling nav bar overhead: {docked_body:?}"
    );

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

struct SecondTestSurface;

impl Surface for SecondTestSurface {
    fn spec(&self) -> SurfaceSpec {
        SurfaceSpec {
            id: SurfaceId::github(),
            scope: SurfaceScope::Host,
            title: computed(|| SharedString::from("PR #465")),
            close_label: computed(|| SharedString::from("Close pull request")),
            icon: Icon::PullRequest,
            symbol: "arrow.triangle.pull",
            min_width: 400.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(|| true),
            badge: computed(|| None),
        }
    }

    fn body(&self, _ctx: SurfaceContext) -> AnyElement {
        view().flex_1().test_id("second-surface-body").child(label("PR body", Type::Body)).into_element()
    }
}

#[test]
fn tablet_stage_switcher_tabs_are_tappable_and_closable() -> Result<(), String> {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    ACTIVE.store(false, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("icebow-stage-switcher-test-{}", std::process::id()));

    #[component]
    fn SwitcherBench() -> impl IntoElement {
        let dir = std::env::temp_dir().join(format!("icebow-stage-switcher-test-{}", std::process::id()));
        let prefs = Prefs::start(dir);
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        stage.register(TestSurface(&ACTIVE));
        stage.register(SecondTestSurface);
        stage.open(SurfaceId::terminal());
        stage.open(SurfaceId::github());
        stage.focus_surface(SurfaceId::terminal());
        let field = LineField::default();

        let beside = view().flex_1().min_w(px(0.0)).test_id("beside").child(
            nsh_base::button()
                .test_id("open-pr")
                .on_press(move || {
                    stage.open(SurfaceId::github());
                    stage.focus_surface(SurfaceId::terminal());
                })
                .child(label("Open PR", Type::Body)),
        );
        view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
            stage,
            move || glancing.get(),
            || true,
            field,
        ))
    }

    let mut config = EngineConfig::new(Root::of::<SwitcherBench>());
    config.environment.os = Os::Ios;
    config.environment.safe_area = EdgeInsets { top: px(24.0), right: px(0.0), bottom: px(20.0), left: px(0.0) };
    config.viewport = Size::new(Points(1180.0), Points(820.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:stage-switcher")?;
    let switcher = app.screen().layout("id:stage-switcher")?.ok_or("switcher missing")?.bounds;
    let term_tab = app.screen().layout("id:stage-tab-terminal")?.ok_or("term tab missing")?.bounds;
    let gh_tab = app.screen().layout("id:stage-tab-github")?.ok_or("gh tab missing")?.bounds;
    let gh_close = app.screen().layout("id:stage-tab-close-github")?.ok_or("gh close missing")?.bounds;

    // Touch switcher bar and tab targets match Rex's 44pt header / 36pt pill touch ergonomics.
    assert!((switcher.size.height.0 - 44.0).abs() <= 0.5, "tablet switcher bar should be 44pt tall: {switcher:?}");
    assert!((term_tab.size.height.0 - 36.0).abs() <= 0.5, "tablet terminal tab should be 36pt tall: {term_tab:?}");
    assert!((gh_tab.size.height.0 - 36.0).abs() <= 0.5, "tablet PR tab should be 36pt tall: {gh_tab:?}");
    assert!(
        gh_close.size.width.0 >= 31.5 && gh_close.size.height.0 >= 31.5,
        "tablet PR tab close button should be generously sized: {gh_close:?}"
    );
    assert!(
        gh_close.origin.x.0 >= gh_tab.origin.x.0 + gh_tab.size.width.0 - 0.5,
        "tab close button must sit beside the tab trigger without overlapping it: tab={gh_tab:?}, close={gh_close:?}"
    );

    // Tapping the PR tab focuses it and shows its body.
    app.press("id:stage-tab-github")?;
    app.wait_for("id:second-surface-body")?;

    // Tapping the PR tab's close button closes it and collapses the switcher back to Terminal.
    app.press("id:stage-tab-close-github")?;
    app.wait_for("id:test-surface-body")?;
    assert!(
        app.screen().layout("id:stage-switcher")?.is_none(),
        "closing the second surface collapses the switcher bar"
    );
    assert!(app.screen().layout("id:second-surface-body")?.is_none(), "closed PR surface body is no longer shown");

    // Reopen PR as an inactive tab beside Terminal and close it directly without focusing it first.
    app.press("id:open-pr")?;
    app.wait_for("id:stage-tab-close-github")?;
    app.press("id:stage-tab-close-github")?;
    app.wait_for("id:test-surface-body")?;
    assert!(
        app.screen().layout("id:stage-switcher")?.is_none(),
        "closing an inactive PR tab removes it and collapses the switcher bar"
    );

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn width_and_split_ratio_previews_do_not_notify_stage_state_readers() {
    use std::sync::{Arc, Mutex};

    type Outcome = Arc<Mutex<Option<Result<(), String>>>>;
    let outcome: Outcome = Arc::new(Mutex::new(None));
    static SLOT: Mutex<Option<Outcome>> = Mutex::new(None);
    *SLOT.lock().unwrap() = Some(Arc::clone(&outcome));

    #[component]
    fn StageSignalBench() -> impl IntoElement {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let dir = std::env::temp_dir().join(format!("icebow-stage-signal-{}", std::process::id()));
            let stage = Stage::new(Prefs::start(dir.clone()), signal(false));
            stage.open(SurfaceId::terminal());

            let (state_reads, width_reads, split_reads) =
                (Rc::new(Cell::new(0_usize)), Rc::new(Cell::new(0_usize)), Rc::new(Cell::new(0_usize)));
            let (s_m, w_m, r_m) = (Rc::clone(&state_reads), Rc::clone(&width_reads), Rc::clone(&split_reads));
            let state_memo = computed(move || {
                s_m.set(s_m.get() + 1);
                (stage.is_open(), stage.is_full(), stage.primary())
            });
            let width_memo = computed(move || {
                w_m.set(w_m.get() + 1);
                stage.width()
            });
            let split_memo = computed(move || {
                r_m.set(r_m.get() + 1);
                stage.split_ratio()
            });

            let _ = (state_memo.get(), width_memo.get(), split_memo.get());
            stage.preview_width(640.0);
            stage.preview_width(640.0);
            stage.preview_split_ratio(0.62);
            stage.preview_split_ratio(0.62);
            let _ = (state_memo.get(), width_memo.get(), split_memo.get());

            assert_eq!(state_reads.get(), 1, "preview drags must not wake StageState subscribers");
            assert_eq!(width_reads.get(), 2);
            assert_eq!(split_reads.get(), 2);
            let _ = std::fs::remove_dir_all(&dir);
        }))
        .map_err(|_| "Stage signal isolation test panicked".to_owned());
        if let Some(slot) = SLOT.lock().unwrap().take() {
            *slot.lock().unwrap() = Some(res);
        }
        text("stage-ok").test_id("stage-signal-ok")
    }

    let mut app = Headless::start(EngineConfig::new(Root::of::<StageSignalBench>())).unwrap();
    app.wait_for("id:stage-signal-ok").unwrap();
    outcome.lock().unwrap().clone().unwrap().unwrap();
}

#[test]
fn should_sync_opened_file_opens_and_focuses_without_stealing_on_load_completion() {
    let a = std::path::Path::new("/a");
    let b = std::path::Path::new("/b");
    let s1 = icebow_proto::SessionId("s1".into());
    let s2 = icebow_proto::SessionId("s2".into());

    // Fresh direct read while Stage File surface is closed.
    assert!(should_sync_opened_file(None, (a, &s1, "/a/plan.md", false), false, false, false));

    // Already opened synchronously by `Stage::open_file_in_stage` (same host, open, visible).
    assert!(!should_sync_opened_file(None, (a, &s1, "/a/plan.md", false), true, true, true));

    // Fresh request while File is a background tab on the same host brings it to front.
    assert!(should_sync_opened_file(
        Some((a, &s1, "/a/old.md", true)),
        (a, &s1, "/a/new.md", false),
        true,
        false,
        true,
    ));

    // Completing an in-flight load while File is a background tab must not steal focus,
    // even when `hear_file_read` canonicalizes the path.
    assert!(!should_sync_opened_file(
        Some((a, &s1, "~/plan.md", false)),
        (a, &s1, "/Users/me/plan.md", true),
        true,
        false,
        true,
    ));

    // Direct read on another host syncs even if File is already open and visible for host A.
    assert!(should_sync_opened_file(
        Some((a, &s1, "/a/plan.md", true)),
        (b, &s2, "/b/plan.md", false),
        true,
        true,
        false,
    ));
}

#[test]
fn stage_toggle_under_glance_leaves_it_and_shows_the_surface() {
    #[component]
    fn ToggleBench() -> impl IntoElement {
        let dir = std::env::temp_dir().join(format!("icebow-stage-toggle-glance-{}", std::process::id()));
        let glancing = signal(false);
        let stage = Stage::new(Prefs::start(dir.clone()), glancing);
        let (terminal, simulator) = (SurfaceId::terminal(), SurfaceId::simulator());
        let mut wrong = Vec::new();
        let mut check = |step: &'static str, holds: bool| {
            if !holds {
                wrong.push(step);
            }
        };
        untracked(|| {
            // The second time round, the surface is open under Glance already.
            for id in [&terminal, &terminal, &simulator, &simulator] {
                glancing.set(true);
                check("nothing is seen under Glance", !stage.is_surface_visible(id) && !stage.has_visible_tab(id));
                check("toggle shows it", stage.toggle(id.clone()));
                check("and leaves Glance", !glancing.get() && stage.is_surface_visible(id));
            }
            check("one behind has a tab", stage.has_visible_tab(&terminal) && !stage.is_surface_visible(&terminal));
            check("out of Glance, toggle closes", !stage.toggle(simulator.clone()));
            check("and its tab goes", !stage.has_visible_tab(&simulator));

            let tick = stage.focus_tick();
            check("the terminal was open before", !stage.has_shown_terminal_since(tick));
            stage.reveal(terminal.clone());
            check("the terminal is shown again", stage.has_shown_terminal_since(tick));
            stage.reveal(simulator.clone());
            check("the simulator is shown after it", !stage.has_shown_terminal_since(tick));
            stage.reveal(terminal.clone());
            stage.cycle(1, true);
            check("another tab takes its place", !stage.has_shown_terminal_since(tick));
        });
        let _ = std::fs::remove_dir_all(&dir);
        text(format!("wrong: {wrong:?}"))
    }

    let mut app = Headless::start(EngineConfig::new(Root::of::<ToggleBench>())).unwrap();
    app.wait_for("text:/^wrong: /").unwrap();
    assert_eq!(app.screen().texts(), ["wrong: []"]);
}

#[test]
fn stage_close_target_follows_focus_split_full_and_glance_state() {
    use std::sync::{Arc, Mutex};

    type Outcome = Arc<Mutex<Option<Result<(), String>>>>;
    let outcome: Outcome = Arc::new(Mutex::new(None));
    static SLOT: Mutex<Option<Outcome>> = Mutex::new(None);
    *SLOT.lock().unwrap() = Some(Arc::clone(&outcome));

    #[component]
    fn StageCloseTargetBench() -> impl IntoElement {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let dir = std::env::temp_dir().join(format!("icebow-stage-close-target-{}", std::process::id()));
            let glancing = signal(false);
            let stage = Stage::new(Prefs::start(dir.clone()), glancing);

            // Closed stage never captures Cmd+W.
            assert_eq!(stage.close_target(), None);

            // Open docked GitHub + Terminal split: unfocused docked Stage yields Cmd+W to the window.
            stage.open(SurfaceId::github());
            stage.toggle_split_below(SurfaceId::terminal());
            assert_eq!(stage.close_target(), None, "unfocused docked Stage must not capture Cmd+W");

            // Focusing the bottom Terminal split targets Terminal specifically.
            stage.set_focused(true);
            stage.set_focused_surface(Some(SurfaceId::terminal()));
            assert_eq!(stage.close_target(), Some(SurfaceId::terminal()));

            // Focusing the top GitHub surface targets GitHub specifically.
            stage.set_focused_surface(Some(SurfaceId::github()));
            assert_eq!(stage.close_target(), Some(SurfaceId::github()));

            // Clearing focused surface while Stage chrome stays focused falls back to primary.
            stage.clear_focused_surface(&SurfaceId::github());
            assert_eq!(stage.close_target(), Some(SurfaceId::github()));

            // Full-screen Stage fills the window, so it captures Cmd+W even without inner widget focus.
            stage.set_focused(false);
            stage.toggle_full();
            assert_eq!(stage.close_target(), Some(SurfaceId::github()));

            // Glance covers the Stage, so Cmd+W is never captured while glancing.
            glancing.set(true);
            assert_eq!(stage.close_target(), None);
            glancing.set(false);
            assert_eq!(stage.close_target(), Some(SurfaceId::github()));

            // Closing surfaces cleans up focus state when Stage becomes empty.
            stage.close_surface(&SurfaceId::github());
            assert_eq!(stage.close_target(), Some(SurfaceId::terminal()));
            stage.close_surface(&SurfaceId::terminal());
            assert!(!stage.is_open());
            assert!(!stage.is_focused());
            assert_eq!(stage.close_target(), None);

            let _ = std::fs::remove_dir_all(&dir);
        }))
        .map_err(|_| "Stage close_target test panicked".to_owned());
        if let Some(slot) = SLOT.lock().unwrap().take() {
            *slot.lock().unwrap() = Some(res);
        }
        text("close-target-ok").test_id("stage-close-target-ok")
    }

    let mut app = Headless::start(EngineConfig::new(Root::of::<StageCloseTargetBench>())).unwrap();
    app.wait_for("id:stage-close-target-ok").unwrap();
    outcome.lock().unwrap().clone().unwrap().unwrap();
}

struct InlineUnifiedSurface(&'static AtomicBool);

impl Surface for InlineUnifiedSurface {
    fn spec(&self) -> SurfaceSpec {
        SurfaceSpec {
            id: SurfaceId::files(),
            scope: SurfaceScope::Host,
            title: computed(|| SharedString::from("Files")),
            close_label: computed(|| SharedString::from("Close files")),
            icon: Icon::Folder,
            symbol: "folder",
            min_width: 380.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(|| true),
            badge: computed(|| Some(SurfaceBadge::Count(2))),
        }
    }

    fn active_tab_content(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        Some(
            view()
                .flex_row()
                .items_center()
                .test_id("stage-tab-files")
                .child(nsh_base::button().test_id("inline-scope-folder").child(label("Folder", Type::Meta)))
                .child(nsh_base::button().test_id("inline-scope-changes").child(label("Changes", Type::Meta)))
                .into_element(),
        )
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let hit = self.0;
        Some(
            nsh_base::button()
                .test_id("hoisted-tool")
                .on_press(move || hit.store(true, Ordering::SeqCst))
                .child(label("Refresh", Type::Meta))
                .into_element(),
        )
    }

    fn body(&self, _ctx: SurfaceContext) -> AnyElement {
        view().flex_1().test_id("unified-surface-body").child(label("Tree", Type::Body)).into_element()
    }
}

struct SubBarSurface;

impl Surface for SubBarSurface {
    fn spec(&self) -> SurfaceSpec {
        SurfaceSpec {
            id: SurfaceId::terminal(),
            scope: SurfaceScope::Host,
            title: computed(|| SharedString::from("Terminal")),
            close_label: computed(|| SharedString::from("Hide the terminal")),
            icon: Icon::Terminal,
            symbol: "terminal",
            min_width: MIN_STAGE_WIDTH,
            can_split_bottom: true,
            keep_alive: true,
            available: computed(|| true),
            badge: computed(|| None),
        }
    }

    fn needs_sub_header(&self, _ctx: SurfaceContext) -> bool {
        true
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        Some(view().test_id("terminal-sub-header").child(label("zsh", Type::Meta)).into_element())
    }

    fn body(&self, _ctx: SurfaceContext) -> AnyElement {
        view().flex_1().test_id("subbar-surface-body").child(label("Prompt", Type::Body)).into_element()
    }
}

#[test]
fn multi_tab_stage_collapses_unified_surface_into_single_switcher_row() -> Result<(), String> {
    static TOOL_HIT: AtomicBool = AtomicBool::new(false);
    TOOL_HIT.store(false, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("icebow-stage-unified-test-{}", std::process::id()));

    #[component]
    fn UnifiedBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let dir = std::env::temp_dir().join(format!("icebow-stage-unified-test-{}", std::process::id()));
            let prefs = Prefs::start(dir);
            let glancing = signal(false);
            let stage = Stage::new(prefs, glancing);
            stage.register(SubBarSurface);
            stage.register(InlineUnifiedSurface(&TOOL_HIT));
            stage.open(SurfaceId::terminal());
            stage.open(SurfaceId::files());
            let field = LineField::default();

            let beside = view().flex_1().min_w(px(0.0)).test_id("beside").child(label("Chat", Type::Body));
            view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
                stage,
                move || glancing.get(),
                || true,
                field,
            ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<UnifiedBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(1440.0), Points(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:stage-switcher")?;
    app.wait_for("id:unified-surface-body")?;

    let switcher = app.screen().layout("id:stage-switcher")?.ok_or("switcher missing")?.bounds;
    let body = app.screen().layout("id:unified-surface-body")?.ok_or("body missing")?.bounds;
    let tool = app.screen().layout("id:hoisted-tool")?.ok_or("hoisted tool missing")?.bounds;
    let scope_changes = app.screen().layout("id:inline-scope-changes")?.ok_or("inline scope missing")?.bounds;

    // Unified surface eliminates Row 3: its body starts immediately beneath the 38pt switcher row.
    assert!(
        (body.origin.y.0 - (switcher.origin.y.0 + switcher.size.height.0)).abs() <= 1.0,
        "unified surface body must sit flush below switcher with no Row 3: switcher={switcher:?}, body={body:?}"
    );
    // Multi-tab switcher exposes a dedicated Hide Panel control distinct from per-tab close buttons.
    app.wait_for("id:stage-hide-panel")?;
    // Surface tools hoist directly into the switcher row and stay interactive.
    assert!(
        tool.origin.y.0 >= switcher.origin.y.0 - 0.5
            && tool.origin.y.0 + tool.size.height.0 <= switcher.origin.y.0 + switcher.size.height.0 + 0.5,
        "hoisted tool must live inside switcher row: switcher={switcher:?}, tool={tool:?}"
    );
    assert!(
        scope_changes.origin.y.0 >= switcher.origin.y.0 - 0.5
            && scope_changes.origin.y.0 + scope_changes.size.height.0
                <= switcher.origin.y.0 + switcher.size.height.0 + 0.5,
        "inline scope tabs must live inside switcher row: switcher={switcher:?}, scope={scope_changes:?}"
    );
    app.press("id:hoisted-tool")?;
    assert!(TOOL_HIT.load(Ordering::SeqCst), "hoisted tool action must fire");

    // Switching to Terminal (needs_sub_header == true) keeps its sub-bar and unmounts Files's tools.
    app.press("id:stage-tab-terminal")?;
    app.wait_for("id:terminal-sub-header")?;
    assert!(
        app.screen().layout("id:hoisted-tool")?.is_none(),
        "hoisted tool must clear when switching to sub-bar surface"
    );
    let sub_hdr = app.screen().layout("id:terminal-sub-header")?.ok_or("terminal sub-header missing")?.bounds;
    let term_body = app.screen().layout("id:subbar-surface-body")?.ok_or("terminal body missing")?.bounds;
    assert!(
        term_body.origin.y.0 > sub_hdr.origin.y.0,
        "sub-bar surface keeps its dedicated header above body: hdr={sub_hdr:?}, body={term_body:?}"
    );

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn hoisted_tools_are_kept_until_their_surface_shows_a_bar_of_its_own() {
    static BUILT: AtomicUsize = AtomicUsize::new(0);
    static IDLE: AtomicBool = AtomicBool::new(false);

    /// Has a bar of its own while more than two of its files are open.
    struct CountedSurface(Signal<usize>);

    impl Surface for CountedSurface {
        fn spec(&self) -> SurfaceSpec {
            InlineUnifiedSurface(&IDLE).spec()
        }

        fn needs_sub_header(&self, _ctx: SurfaceContext) -> bool {
            self.0.get() > 2
        }

        fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
            BUILT.fetch_add(1, Ordering::SeqCst);
            Some(view().test_id("counted-tool").child(label("Refresh", Type::Meta)).into_element())
        }

        fn body(&self, _ctx: SurfaceContext) -> AnyElement {
            let open = self.0;
            let says = move || SharedString::from(format!("{} open", open.get()));
            let more = nsh_base::button().test_id("open-more").on_press(move || open.update(|n| *n += 1));
            let none = nsh_base::button().test_id("close-all").on_press(move || open.set(0));
            view()
                .flex_1()
                .child(label(says, Type::Body))
                .child(more.child(label("More", Type::Body)))
                .child(none.child(label("None", Type::Body)))
                .into_element()
        }
    }

    #[component]
    fn CountedBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let dir = std::env::temp_dir().join(format!("icebow-stage-counted-{}", std::process::id()));
            let stage = Stage::new(Prefs::start(dir), signal(false));
            stage.register(SubBarSurface);
            stage.register(CountedSurface(signal(0)));
            stage.open(SurfaceId::terminal());
            stage.open(SurfaceId::files());
            let beside = view().flex_1().min_w(px(0.0)).child(label("Chat", Type::Body));
            let docked = docked_with(stage, || false, || true, LineField::default());
            view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked)
        })
    }

    let mut config = EngineConfig::new(Root::of::<CountedBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(1440.0), Points(900.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:counted-tool").unwrap();
    let built = BUILT.load(Ordering::SeqCst);
    for says in ["text:1 open", "text:2 open"] {
        app.press("id:open-more").unwrap();
        app.wait_for(says).unwrap();
    }
    assert_eq!(BUILT.load(Ordering::SeqCst), built, "the same tools stay while the answer does");
    app.press("id:open-more").unwrap();
    app.wait_for("text:3 open").unwrap();
    app.press("id:close-all").unwrap();
    app.wait_for("text:0 open").unwrap();
    app.wait_for("id:counted-tool").unwrap();
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("icebow-stage-counted-{}", std::process::id())));
}

struct OwnedToolSurface {
    id: SurfaceId,
    tag: &'static str,
    share_open: Signal<bool>,
    toggled: &'static AtomicBool,
}

impl Surface for OwnedToolSurface {
    fn spec(&self) -> SurfaceSpec {
        SurfaceSpec {
            id: self.id.clone(),
            scope: SurfaceScope::Host,
            title: computed(|| SharedString::from("Canvas")),
            close_label: computed(|| SharedString::from("Hide Canvas")),
            icon: Icon::Canvas,
            symbol: "macwindow",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: true,
            available: computed(|| true),
            badge: computed(|| None),
        }
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let share_open = self.share_open;
        let toggled = self.toggled;
        let test_id = format!("owned-tool-{}", self.tag);
        // Intentionally uses strict `.get()` so any stale surface retained after its root owner
        // was disposed will immediately panic during reactive flush or style reconciliation.
        Some(
            crate::ui::tool_button(Icon::Share, || "Share canvas".into(), move || share_open.get())
                .test_id(&test_id)
                .on_press(move || {
                    share_open.update(|open| *open = !*open);
                    toggled.store(share_open.get_untracked(), Ordering::SeqCst);
                })
                .into_element(),
        )
    }

    fn body(&self, _ctx: SurfaceContext) -> AnyElement {
        view().flex_1().test_id(&format!("owned-body-{}", self.tag)).into_element()
    }
}

#[test]
fn reregistering_surface_with_same_id_replaces_mounted_pane_and_defers_owner_disposal() -> Result<(), String> {
    use std::cell::RefCell;

    use nsh_core::element::create_root;

    static OLD_TOGGLED: AtomicBool = AtomicBool::new(false);
    static NEW_TOGGLED: AtomicBool = AtomicBool::new(false);
    static OLD_OWNER_DISPOSED: AtomicBool = AtomicBool::new(false);
    OLD_TOGGLED.store(false, Ordering::SeqCst);
    NEW_TOGGLED.store(false, Ordering::SeqCst);
    OLD_OWNER_DISPOSED.store(false, Ordering::SeqCst);

    let dir = std::env::temp_dir().join(format!("icebow-stage-reregister-test-{}", std::process::id()));

    #[component]
    fn ReregisterBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let dir = std::env::temp_dir().join(format!("icebow-stage-reregister-test-{}", std::process::id()));
            let prefs = Prefs::start(dir);
            let glancing = signal(false);
            let stage = Stage::new(prefs, glancing);
            let canvas_id = SurfaceId::canvas("demo", "board");

            stage.register(SubBarSurface);
            let (first_owner, first_surface) = create_root(|| {
                cleanup(|| OLD_OWNER_DISPOSED.store(true, Ordering::SeqCst));
                OwnedToolSurface { id: canvas_id.clone(), tag: "v1", share_open: signal(false), toggled: &OLD_TOGGLED }
            });
            stage.register(first_surface);
            stage.open(SurfaceId::terminal());
            stage.open(canvas_id.clone());

            let active_owner = stored(RefCell::new(Some(first_owner)));
            let canvas_id_swap = canvas_id.clone();
            let swap_surface = move || {
                let stale = active_owner.with(|cell| cell.borrow_mut().take());
                if let Some(old_owner) = stale {
                    stage.unregister(&canvas_id_swap);
                    stage.defer_dispose(old_owner);
                }
                let (next_owner, next_surface) = create_root(|| OwnedToolSurface {
                    id: canvas_id_swap.clone(),
                    tag: "v2",
                    share_open: signal(false),
                    toggled: &NEW_TOGGLED,
                });
                active_owner.with(|cell| *cell.borrow_mut() = Some(next_owner));
                stage.register(next_surface);
                stage.open(canvas_id_swap.clone());
            };

            let field = LineField::default();
            let controls = view()
                .flex_1()
                .min_w(px(0.0))
                .gap_2()
                .child(
                    crate::ui::pressable()
                        .h(px(32.0))
                        .test_id("swap-same-id")
                        .on_press(swap_surface)
                        .child(label("Swap canvas", Type::Body)),
                )
                .child(
                    crate::ui::pressable()
                        .h(px(32.0))
                        .test_id("close-terminal")
                        .on_press(move || stage.close_surface(&SurfaceId::terminal()))
                        .child(label("Close terminal", Type::Body)),
                );
            view().flex_1().flex_row().min_h(px(0.0)).child(controls).child(docked_with(
                stage,
                move || glancing.get(),
                || true,
                field,
            ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ReregisterBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(1440.0), Points(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:stage-switcher")?;
    app.wait_for("id:owned-body-v1")?;

    // Unregister + defer_dispose v1 and immediately re-register v2 under the exact same SurfaceId
    // (the host-switch scenario for host-scoped canvases).
    app.press("id:swap-same-id")?;
    app.wait_for("id:owned-body-v2")?;
    app.wait(Duration::from_millis(20))?;
    assert!(OLD_OWNER_DISPOSED.load(Ordering::SeqCst), "old surface root owner should be disposed after unmount");

    // Closing the other tab flips the single-pane header on and mounts `header_tools` inside
    // `surface_pane`. Before the fix, `each` retained v1's pane and panicked on v1's disposed signal.
    app.press("id:close-terminal")?;
    app.wait_for("id:owned-tool-v2")?;
    app.press("id:owned-tool-v2")?;
    assert!(NEW_TOGGLED.load(Ordering::SeqCst), "v2 header tool must toggle v2's live signal");
    assert!(!OLD_TOGGLED.load(Ordering::SeqCst), "v1 surface must no longer be mounted");

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn unregistering_active_canvas_surface_defers_owner_disposal_without_panic() -> Result<(), String> {
    use std::cell::RefCell;

    use nsh_core::element::create_root;

    static TOGGLED: AtomicBool = AtomicBool::new(false);
    static OWNER_DISPOSED: AtomicBool = AtomicBool::new(false);
    TOGGLED.store(false, Ordering::SeqCst);
    OWNER_DISPOSED.store(false, Ordering::SeqCst);

    let dir = std::env::temp_dir().join(format!("icebow-stage-unregister-test-{}", std::process::id()));

    #[component]
    fn UnregisterBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let dir = std::env::temp_dir().join(format!("icebow-stage-unregister-test-{}", std::process::id()));
            let prefs = Prefs::start(dir);
            let glancing = signal(false);
            let stage = Stage::new(prefs, glancing);
            let canvas_id = SurfaceId::canvas("demo", "transient");

            stage.register(SubBarSurface);
            let (owner, surface) = create_root(|| {
                cleanup(|| OWNER_DISPOSED.store(true, Ordering::SeqCst));
                OwnedToolSurface { id: canvas_id.clone(), tag: "solo", share_open: signal(false), toggled: &TOGGLED }
            });
            stage.register(surface);
            stage.open(SurfaceId::terminal());
            stage.open(canvas_id.clone());

            let active_owner = stored(RefCell::new(Some(owner)));
            let remove_surface = move || {
                let stale = active_owner.with(|cell| cell.borrow_mut().take());
                if let Some(old_owner) = stale {
                    stage.unregister(&canvas_id);
                    stage.defer_dispose(old_owner);
                }
            };

            let field = LineField::default();
            let controls = view().flex_1().min_w(px(0.0)).child(
                crate::ui::pressable()
                    .h(px(32.0))
                    .test_id("unregister-canvas")
                    .on_press(remove_surface)
                    .child(label("Remove canvas", Type::Body)),
            );
            view().flex_1().flex_row().min_h(px(0.0)).child(controls).child(docked_with(
                stage,
                move || glancing.get(),
                || true,
                field,
            ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<UnregisterBench>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(1440.0), Points(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:stage-switcher")?;
    app.wait_for("id:owned-body-solo")?;

    // Unregistering while multi-tabbed closes the canvas tab (collapsing the switcher to a single
    // tab) and removes its pane in the same reactive flush; deferred owner disposal avoids racing
    // with unmount while still disposing the root owner on the next turn.
    app.press("id:unregister-canvas")?;
    app.wait_for("id:subbar-surface-body")?;
    app.wait(Duration::from_millis(20))?;
    assert!(OWNER_DISPOSED.load(Ordering::SeqCst), "unregistered surface root owner should be disposed");
    assert!(app.screen().layout("id:owned-body-solo")?.is_none(), "unregistered pane must be unmounted");
    assert!(app.screen().layout("id:owned-tool-solo")?.is_none(), "unregistered tools must be unmounted");

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn tablet_narrow_stage_keeps_active_pr_tab_readable_beside_terminal() -> Result<(), String> {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    ACTIVE.store(false, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("icebow-stage-narrow-pr-test-{}", std::process::id()));

    struct CompactToolsPrSurface;
    impl Surface for CompactToolsPrSurface {
        fn spec(&self) -> SurfaceSpec {
            SurfaceSpec {
                id: SurfaceId::github(),
                scope: SurfaceScope::Host,
                title: computed(|| SharedString::from("PR #725")),
                close_label: computed(|| SharedString::from("Close pull request")),
                icon: Icon::PullRequest,
                symbol: "arrow.triangle.pull",
                min_width: 400.0,
                can_split_bottom: false,
                keep_alive: false,
                available: computed(|| true),
                badge: computed(|| None),
            }
        }

        fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
            Some(
                stage_header_icon_button(Icon::More, || SharedString::from("More"))
                    .test_id("gh-stage-more")
                    .into_element(),
            )
        }

        fn body(&self, _ctx: SurfaceContext) -> AnyElement {
            view().flex_1().test_id("pr-surface-body").child(label("PR #725", Type::Body)).into_element()
        }
    }

    #[component]
    fn NarrowPrBench() -> impl IntoElement {
        let dir = std::env::temp_dir().join(format!("icebow-stage-narrow-pr-test-{}", std::process::id()));
        let prefs = Prefs::start(dir);
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        stage.register(TestSurface(&ACTIVE));
        stage.register(CompactToolsPrSurface);
        stage.open(SurfaceId::terminal());
        stage.open(SurfaceId::github());
        let field = LineField::default();

        let beside = view().flex_1().min_w(px(0.0)).test_id("beside").child(label("Session", Type::Body));
        view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
            stage,
            move || glancing.get(),
            || true,
            field,
        ))
    }

    let mut config = EngineConfig::new(Root::of::<NarrowPrBench>());
    config.environment.os = Os::Ios;
    config.environment.safe_area = EdgeInsets { top: px(24.0), right: px(0.0), bottom: px(20.0), left: px(0.0) };
    config.viewport = Size::new(Points(840.0), Points(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:stage-switcher")?;
    app.wait_for("id:pr-surface-body")?;

    let gh_tab = app.screen().layout("id:stage-tab-github")?.ok_or("missing PR tab")?.bounds;
    let gh_more = app.screen().layout("id:gh-stage-more")?.ok_or("missing compact PR tools")?.bounds;
    assert!(
        gh_tab.size.width.0 >= 72.0,
        "active PR tab must stay readable instead of being crushed to a sliver: {gh_tab:?}"
    );
    assert!(
        gh_tab.origin.x.0 + gh_tab.size.width.0 <= gh_more.origin.x.0 + 0.5,
        "active PR tab must stay visible to the left of trailing tools: tab={gh_tab:?}, more={gh_more:?}"
    );

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn book_pose_docked_stage_fills_right_page_and_tabletop_splits_around_hinge() -> Result<(), String> {
    use nsh_core::platform::{Idiom, ReservedRegion, ReservedRegionKind, ReservedRegions};

    let dir = std::env::temp_dir().join(format!("icebow-stage-duo-pose-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    #[component]
    fn DuoStageBench() -> impl IntoElement {
        let dir = std::env::temp_dir().join(format!("icebow-stage-duo-pose-{}", std::process::id()));
        let prefs = Prefs::start(dir);
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        stage.register(SubBarSurface);
        stage.register(SecondTestSurface);
        stage.open(SurfaceId::github());
        stage.toggle_split_below(SurfaceId::terminal());
        let field = LineField::default();

        let beside = view().flex_1().min_w(px(0.0)).test_id("beside").child(label("Session", Type::Body));
        view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
            stage,
            move || glancing.get(),
            || false,
            field,
        ))
    }

    let mut config = EngineConfig::new(Root::of::<DuoStageBench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.environment.horizontal_size_class = Some(SizeClass::Regular);
    config.environment.vertical_size_class = Some(SizeClass::Regular);
    config.viewport = Size::new(Points(951.0), Points(669.0));
    config.environment.reserved_regions = ReservedRegions::new([ReservedRegion::new(
        ReservedRegionKind::Division,
        Bounds::new(Point::new(Points(465.0), Points(0.0)), Size::new(Points(21.0), Points(669.0))),
    )]);
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:stage-slot")?;

    let slot = app.screen().layout("id:stage-slot")?.ok_or("missing stage-slot")?.bounds;
    assert!(
        (slot.size.width.0 - 465.0).abs() <= 1.0,
        "Book pose Stage slot must match right_width (465pt), got {slot:?}"
    );
    assert!(app.screen().layout("id:stage-resize")?.is_none(), "Book pose Stage must not show desktop resize grip");

    // Switch to Tabletop pose on 951×669 (horizontal hinge at y=324..345) and check hinge spacer.
    app.set_environment("tabletop", |env| {
        env.reserved_regions = ReservedRegions::new([ReservedRegion::new(
            ReservedRegionKind::Division,
            Bounds::new(Point::new(Points(0.0), Points(324.0)), Size::new(Points(951.0), Points(21.0))),
        )]);
    })?;
    app.wait_for("id:stage-tabletop-hinge")?;
    let hinge = app.screen().layout("id:stage-tabletop-hinge")?.ok_or("missing stage-tabletop-hinge")?.bounds;
    assert!(
        (hinge.size.height.0 - 21.0).abs() <= 1.0,
        "Tabletop vertical split hinge spacer must match hinge height (21pt), got {hinge:?}"
    );
    assert!(
        app.screen().layout("id:stage-split-resize")?.is_none(),
        "Tabletop vertical split must disable the split resize grip"
    );

    // Raising the software keyboard while split in Tabletop keeps both panes mounted above it.
    app.set_environment("tabletop-keyboard", |env| {
        env.keyboard_height = Points(300.0);
    })?;
    app.settle();
    assert!(
        app.screen().layout("id:subbar-surface-body")?.is_some(),
        "lower split surface must stay mounted when software keyboard opens in Tabletop"
    );

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn tabletop_unsplit_stage_sheet_ends_above_the_horizontal_fold() -> Result<(), String> {
    use nsh_core::platform::{Idiom, ReservedRegion, ReservedRegionKind, ReservedRegions};

    let dir = std::env::temp_dir().join(format!("icebow-stage-tabletop-sheet-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    #[component]
    fn TabletopSheetBench() -> impl IntoElement {
        let dir = std::env::temp_dir().join(format!("icebow-stage-tabletop-sheet-{}", std::process::id()));
        let prefs = Prefs::start(dir);
        let stage = Stage::new(prefs, signal(false));
        stage.register(SubBarSurface);
        stage.open(SurfaceId::terminal());
        let shown = Shown::new(stage, computed(|| true));
        view().flex_1().min_h(px(0.0)).child(stage_inner(|| false, stage, shown, false, LineField::default()))
    }

    let mut config = EngineConfig::new(Root::of::<TabletopSheetBench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.environment.horizontal_size_class = Some(SizeClass::Regular);
    config.environment.vertical_size_class = Some(SizeClass::Regular);
    config.viewport = Size::new(Points(669.0), Points(951.0));
    config.environment.reserved_regions = ReservedRegions::new([ReservedRegion::new(
        ReservedRegionKind::Division,
        Bounds::new(Point::new(Points(0.0), Points(465.0)), Size::new(Points(669.0), Points(21.0))),
    )]);
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:subbar-surface-body")?;

    let body = app.screen().layout("id:subbar-surface-body")?.ok_or("missing subbar-surface-body")?.bounds;
    assert!(
        body.origin.y.0 + body.size.height.0 <= 466.0,
        "unsplit Stage sheet surface in Tabletop must end at hinge_top (465pt), got {body:?}"
    );

    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[test]
fn book_and_tabletop_stage_layout_geometry() {
    let book = FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 465.0, right_width: 465.0 };
    assert_eq!(
        docked_stage_layout(460.0, 951.0, false, MIN_STAGE_WIDTH, book),
        DockedStageLayout { width: 465.0, resizable: false }
    );
    assert_eq!(
        docked_stage_layout(460.0, 951.0, false, MIN_STAGE_WIDTH, FoldPosture::Flat),
        DockedStageLayout { width: 460.0, resizable: true }
    );

    let tabletop =
        FoldPosture::Tabletop { hinge_top: 465.0, hinge_bottom: 486.0, top_height: 465.0, bottom_height: 465.0 };
    assert!(can_split_stage_in_posture(false, 883.0, 68.0, tabletop, false));
    assert_eq!(
        stage_split_layout(0.60, 883.0, 68.0, tabletop),
        StageSplitLayout { top_height: 397.0, hinge_height: 21.0, bottom_top: 418.0, resizable: false }
    );
    assert!(!can_split_stage_in_posture(true, 0.0, 0.0, tabletop, false));
    assert!(!can_split_stage_in_posture(true, 300.0, 68.0, tabletop, false));
    assert!(can_split_stage_in_posture(false, 300.0, 68.0, tabletop, true));
    assert_eq!(
        stage_split_layout(0.60, 300.0, 68.0, tabletop),
        StageSplitLayout { top_height: 150.0, hinge_height: 0.0, bottom_top: 150.0, resizable: true }
    );
    assert_eq!(
        stage_split_layout(0.60, 0.0, 0.0, tabletop),
        StageSplitLayout { top_height: 0.0, hinge_height: 0.0, bottom_top: 0.0, resizable: true }
    );
    assert_eq!(tabletop_unsplit_bottom(0.0, 0.0, tabletop), 0.0);
    assert_eq!(tabletop_unsplit_bottom(883.0, 68.0, tabletop), 486.0);
    assert!(!can_split_stage_in_posture(false, 883.0, 68.0, FoldPosture::Flat, false));
    assert!(can_split_stage_in_posture(true, 600.0, 68.0, FoldPosture::Flat, false));
    assert_eq!(
        stage_split_layout(0.60, 600.0, 68.0, FoldPosture::Flat),
        StageSplitLayout { top_height: 360.0, hinge_height: 0.0, bottom_top: 360.0, resizable: true }
    );
}
