use super::*;
use crate::ui::room;

#[test]
fn a_picture_shows_whole_in_its_room_and_no_larger_than_its_pixels() {
    assert_eq!(fitted((3840.0, 2098.0), (960.0, 600.0)), (960.0, 524.5), "a wide one, as wide as the room");
    assert_eq!(fitted((600.0, 1200.0), (960.0, 600.0)), (300.0, 600.0), "a tall one, as tall");
    assert_eq!(fitted((320.0, 200.0), (960.0, 600.0)), (320.0, 200.0), "a small one, a point to a pixel");
    assert_eq!(fitted((0.0, 0.0), (960.0, 600.0)), (960.0, 600.0), "none known, the room");
}

#[test]
fn a_press_lands_on_a_picture_only_within_it_in_the_middle_of_its_room() {
    let (room, shown) = ((960.0, 600.0), (300.0, 600.0));
    let at = |x: f32, y: f32| Point::new(Points(x), Points(y));
    assert!(on_picture(at(480.0, 300.0), shown, room));
    assert!(on_picture(at(330.0, 0.0), shown, room), "its edge is on it");
    assert!(!on_picture(at(320.0, 300.0), shown, room), "beside it, on the left");
    assert!(!on_picture(at(640.0, 300.0), shown, room), "and on the right");
}

#[test]
fn mobile_fullscreen_viewer_overlays_bar_without_pushing_image_down_and_supports_save() -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static COPIED: AtomicUsize = AtomicUsize::new(0);
    static SAVED: AtomicUsize = AtomicUsize::new(0);
    static CLOSED: AtomicUsize = AtomicUsize::new(0);
    COPIED.store(0, Ordering::SeqCst);
    SAVED.store(0, Ordering::SeqCst);
    CLOSED.store(0, Ordering::SeqCst);

    #[component]
    fn Viewer() -> impl IntoElement {
        let svg_src: SharedString =
            "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20viewBox%3D%220%200%20100%2060%22%3E%3C%2Fsvg%3E"
                .into();
        let shots = stored(vec![
            Shot { name: "Screenshot".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
            Shot { name: "Architecture sketch".into(), src: svg_src },
        ]);
        pictures(
            move || shots.with(|all| all.clone()),
            0,
            move |_, done| {
                COPIED.fetch_add(1, Ordering::SeqCst);
                done();
            },
            move |_, done| {
                SAVED.fetch_add(1, Ordering::SeqCst);
                done();
            },
            None::<fn(Shot)>,
            move || {
                CLOSED.fetch_add(1, Ordering::SeqCst);
            },
        )
    }

    let mut config = EngineConfig::new(Root::of::<Viewer>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.viewport = Size::new(Points(844.0), Points(390.0));
    config.environment.safe_area =
        nsh_core::Edges { top: Points(0.0), right: Points(62.0), bottom: Points(21.0), left: Points(62.0) };
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:pictures")?;
    app.wait_for("id:picture-bar")?;
    app.wait_for("text:/^1 of 2$/")?;

    // In landscape (844x390), the scroll strip still spans the full viewport for edge-to-edge zoom,
    // while the resting picture stage is inset to clear the top bar, home indicator, and side safe areas.
    let strip_bounds = app.screen().layout("id:pictures")?.ok_or_else(|| "pictures not laid out".to_owned())?.bounds;
    let bar_bounds =
        app.screen().layout("id:picture-bar")?.ok_or_else(|| "picture-bar not laid out".to_owned())?.bounds;
    let framed0_bounds =
        app.screen().layout("label:Picture: Screenshot")?.ok_or_else(|| "framed picture missing".to_owned())?.bounds;
    assert!(strip_bounds.origin.y.0 <= 1.0, "strip starts at top edge, not pushed down: {:?}", strip_bounds);
    assert!((strip_bounds.size.height.0 - 390.0).abs() <= 1.0, "strip fills full landscape height: {:?}", strip_bounds);
    assert!(bar_bounds.origin.y.0 <= 1.0, "floating bar overlays top edge: {:?}", bar_bounds);
    let expected_w = 844.0 - 62.0 * 2.0;
    let expected_h = 390.0 - bar_bounds.size.height.0 - 21.0;
    assert!(
        (framed0_bounds.size.width.0 - expected_w).abs() <= 1.0,
        "landscape stage width must clear left/right safe areas: framed={framed0_bounds:?} expected_w={expected_w}"
    );
    assert!(
        (framed0_bounds.size.height.0 - expected_h).abs() <= 1.0,
        "landscape stage height must clear top bar and home indicator: framed={framed0_bounds:?} bar={bar_bounds:?}"
    );

    // Copy and Save buttons work and show confirmation labels.
    app.press("id:copy-picture")?;
    app.wait_for("label:Copied")?;
    assert_eq!(COPIED.load(Ordering::SeqCst), 1);

    app.press("id:save-picture")?;
    app.wait_for("label:Saved")?;
    assert_eq!(SAVED.load(Ordering::SeqCst), 1);

    // Close button fires on_back.
    app.press("label:Close")?;
    assert_eq!(CLOSED.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn mobile_stage_insets_clear_status_bar_top_bar_and_safe_areas() {
    let portrait_safe =
        nsh_core::EdgeInsets { top: Points(59.0), right: Points(0.0), bottom: Points(34.0), left: Points(0.0) };
    let (portrait_size, portrait_insets) = mobile_stage((393.0, 852.0), portrait_safe, room::FoldPosture::Flat);
    assert_eq!(portrait_insets.top.0, 119.0);
    assert_eq!(portrait_insets.bottom.0, 34.0);
    assert_eq!(portrait_insets.left.0, 0.0);
    assert_eq!(portrait_insets.right.0, 0.0);
    assert_eq!(portrait_size, (393.0, 699.0));

    let landscape_safe =
        nsh_core::EdgeInsets { top: Points(0.0), right: Points(62.0), bottom: Points(21.0), left: Points(62.0) };
    let (landscape_size, landscape_insets) = mobile_stage((844.0, 390.0), landscape_safe, room::FoldPosture::Flat);
    assert_eq!(landscape_insets.top.0, 60.0);
    assert_eq!(landscape_insets.bottom.0, 21.0);
    assert_eq!(landscape_size, (720.0, 309.0));

    // Zero viewport before first layout stays non-negative.
    let (empty_size, _) = mobile_stage((0.0, 0.0), portrait_safe, room::FoldPosture::Flat);
    assert_eq!(empty_size, (0.0, 0.0));
}

#[test]
fn mobile_portrait_viewer_clears_status_bar_top_bar_and_home_indicator() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn PortraitViewer() -> impl IntoElement {
        let shots = stored(vec![
            Shot { name: "Before".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
            Shot { name: "Middle".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
            Shot { name: "After mobile canvas fix".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
        ]);
        pictures(move || shots.with(|all| all.clone()), 2, |_, _| {}, |_, _| {}, Some(|_| {}), || {})
    }

    let mut config = EngineConfig::new(Root::of::<PortraitViewer>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.viewport = Size::new(Points(393.0), Points(852.0));
    config.environment.safe_area =
        nsh_core::Edges { top: Points(59.0), right: Points(0.0), bottom: Points(34.0), left: Points(0.0) };
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:pictures")?;
    app.wait_for("id:picture-bar")?;
    app.wait_for("text:/^3 of 3$/")?;
    app.wait_for("id:picture-page-2")?;

    let strip_bounds = app.screen().layout("id:pictures")?.ok_or("pictures missing")?.bounds;
    let bar_bounds = app.screen().layout("id:picture-bar")?.ok_or("picture-bar missing")?.bounds;
    let page_bounds = app.screen().layout("id:picture-page-2")?.ok_or("picture-page-2 missing")?.bounds;
    let framed_bounds =
        app.screen().layout("label:Picture: After mobile canvas fix")?.ok_or("framed picture missing")?.bounds;

    assert!(strip_bounds.origin.y.0 <= 1.0, "strip fills full viewport for zoom/swipe: {strip_bounds:?}");
    assert!((strip_bounds.size.height.0 - 852.0).abs() <= 1.0, "strip height is full screen: {strip_bounds:?}");

    let bar_bottom = bar_bounds.origin.y.0 + bar_bounds.size.height.0;
    let expected_stage_h = 852.0 - bar_bottom - 34.0;
    assert!(
        (bar_bottom - (59.0 + 52.0 + 8.0)).abs() <= 1.0,
        "bar includes status bar safe area, toolbar, and fade gap: {bar_bounds:?}"
    );
    assert!(
        (page_bounds.size.width.0 - 393.0).abs() <= 1.0 && (page_bounds.size.height.0 - expected_stage_h).abs() <= 1.0,
        "picture page must size to the inset stage below bar and above home indicator: page={page_bounds:?} bar={bar_bounds:?}"
    );
    assert!(
        (framed_bounds.size.width.0 - 393.0).abs() <= 1.0
            && (framed_bounds.size.height.0 - expected_stage_h).abs() <= 1.0,
        "picture must size to the inset stage below bar and above home indicator: framed={framed_bounds:?} bar={bar_bounds:?}"
    );
    Ok(())
}

#[test]
fn picture_slide_down_dismiss_thresholds() {
    // Below distance and velocity thresholds: snaps back.
    assert!(!picture_swiped_away(false, 50.0, 200.0, 800.0));
    // Landscape phone (390pt tall): clamped minimum threshold of 80pt.
    assert!(!picture_swiped_away(false, 79.0, 0.0, 390.0));
    assert!(picture_swiped_away(false, 80.0, 0.0, 390.0));
    // Tall iPad (1024pt tall): clamped maximum threshold of 140pt.
    assert!(!picture_swiped_away(false, 139.0, 0.0, 1024.0));
    assert!(picture_swiped_away(false, 140.0, 0.0, 1024.0));
    // Fast downward flick dismisses even over a short distance.
    assert!(picture_swiped_away(false, 25.0, 750.0, 1024.0));
    // Upward drag, cancelled gesture, or strong upward reversal cancels dismissal.
    assert!(!picture_swiped_away(false, 0.0, 900.0, 800.0));
    assert!(!picture_swiped_away(false, -120.0, 0.0, 800.0));
    assert!(!picture_swiped_away(true, 220.0, 900.0, 800.0));
    assert!(!picture_swiped_away(false, 220.0, -600.0, 800.0));

    // Exit animation honors fast flick velocity with ease-out and slow drag with ease-in.
    let (fast_ms, fast_ease) = dismiss_exit(100.0, 2500.0, 400.0);
    assert_eq!(fast_ease, Easing::EaseOut);
    assert!((90.0..=motion::SINK).contains(&fast_ms));
    let (slow_ms, slow_ease) = dismiss_exit(180.0, 100.0, 800.0);
    assert_eq!(slow_ease, Easing::EaseIn);
    assert_eq!(slow_ms, motion::SINK);
}

#[test]
fn mobile_fullscreen_viewer_slides_down_to_close_without_blocking_horizontal_paging() -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    static CLOSED: AtomicUsize = AtomicUsize::new(0);
    CLOSED.store(0, Ordering::SeqCst);

    #[component]
    fn Viewer() -> impl IntoElement {
        let shots = stored(vec![
            Shot { name: "First".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
            Shot { name: "Second".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
        ]);
        pictures(
            move || shots.with(|all| all.clone()),
            0,
            |_, _| {},
            |_, _| {},
            None::<fn(Shot)>,
            || {
                CLOSED.fetch_add(1, Ordering::SeqCst);
            },
        )
    }

    let mut config = EngineConfig::new(Root::of::<Viewer>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.viewport = Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:pictures")?;
    app.wait_for("text:/^1 of 2$/")?;

    // Short downward drag below threshold snaps back without closing.
    app.drag("id:picture-page-0", Point::new(Points(0.0), Points(40.0)), DragOptions::default())?;
    assert_eq!(CLOSED.load(Ordering::SeqCst), 0, "short drag should snap back");

    // Upward drag does not close.
    app.drag("id:picture-page-0", Point::new(Points(0.0), Points(-200.0)), DragOptions::default())?;
    assert_eq!(CLOSED.load(Ordering::SeqCst), 0, "upward drag should not close");

    // Horizontal swipe still pages to the next picture without closing.
    app.drag("id:picture-page-0", Point::new(Points(-600.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("text:/^2 of 2$/")?;
    assert_eq!(CLOSED.load(Ordering::SeqCst), 0, "horizontal swipe should page, not close");

    // Sliding down past the threshold closes the preview.
    app.drag("id:picture-page-1", Point::new(Points(0.0), Points(220.0)), DragOptions::default())?;
    assert_eq!(CLOSED.load(Ordering::SeqCst), 1, "sliding down should dismiss the viewer");
    Ok(())
}

#[test]
fn mobile_filling_corner_clears_status_bar_safe_area() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn FillingBench() -> impl IntoElement {
        let corner = view().w(px(88.0)).h(px(40.0));
        let body = view().flex_1();
        filling("The computer\u{2019}s screen", corner, body, || {})
    }

    let mut config = EngineConfig::new(Root::of::<FillingBench>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.viewport = Size::new(Points(390.0), Points(844.0));
    config.environment.safe_area =
        nsh_core::Edges { top: Points(59.0), right: Points(12.0), bottom: Points(34.0), left: Points(12.0) };
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:filling-corner")?;
    let bounds =
        app.screen().layout("id:filling-corner")?.ok_or_else(|| "filling-corner not laid out".to_owned())?.bounds;
    assert!(bounds.origin.y.0 >= 59.0 + 7.5, "corner controls must sit below top safe area (status bar): {:?}", bounds);
    assert!(
        bounds.origin.x.0 + bounds.size.width.0 <= 390.0 - 12.0 - 7.5,
        "corner controls must stay inside right safe area: {:?}",
        bounds
    );
    Ok(())
}

#[test]
fn mobile_result_sheet_footer_clears_bottom_and_horizontal_safe_area() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn SheetBench() -> impl IntoElement {
        let page = view().flex_1().min_h(px(0.0));
        let foot = view().flex_shrink_0().h(px(56.0)).test_id("sheet-foot");
        let body = view().flex_1().min_h(px(0.0)).child(page).child(foot);
        result_frame_with(Icon::PullRequest, "GitHub", "", None::<View>, || {}, None::<View>, Vec::new(), body)
    }

    let mut config = EngineConfig::new(Root::of::<SheetBench>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.viewport = Size::new(Points(390.0), Points(844.0));
    config.environment.safe_area =
        nsh_core::Edges { top: Points(59.0), right: Points(12.0), bottom: Points(34.0), left: Points(12.0) };
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:sheet-foot")?;
    let bounds = app.screen().layout("id:sheet-foot")?.ok_or_else(|| "sheet-foot not laid out".to_owned())?.bounds;
    assert!(
        bounds.origin.y.0 + bounds.size.height.0 <= 844.0 - 34.0 + 0.5,
        "sheet footer must sit above bottom safe area (home indicator): {:?}",
        bounds
    );
    assert!(bounds.origin.x.0 >= 12.0 - 0.5, "sheet footer must clear left safe area: {:?}", bounds);
    assert!(
        bounds.origin.x.0 + bounds.size.width.0 <= 390.0 - 12.0 + 0.5,
        "sheet footer must clear right safe area: {:?}",
        bounds
    );
    Ok(())
}

#[test]
fn mobile_result_sheet_puts_middle_beside_tools_on_one_row() -> Result<(), String> {
    use nsh_base::MenuButtonItem;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Size as ButtonSize, Variant, button, picker_button, small_icon_button, system_menu};

    #[component]
    fn ScreenSheetBench() -> impl IntoElement {
        let trigger = picker_button(|| false).test_id("switch-screen-host").child(
            label("Very Long Studio MacBook Pro Name", Type::Step).min_w(px(0.0)).flex_shrink(1.0).number_of_lines(1),
        );
        let middle = system_menu(
            || "Choose computer".into(),
            || vec![MenuButtonItem::new("mac", "Very Long Studio MacBook Pro Name")],
            |_| {},
            trigger,
        )
        .min_w(px(0.0))
        .flex_shrink(1.0);
        let tools = view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .child(button(Variant::Default, ButtonSize::Sm, "Whole screen").test_id("whole-screen"))
            .child(small_icon_button(Icon::Keyboard, || "Type on it".into()).test_id("type-on-it"))
            .child(small_icon_button(Icon::Expand, || "Full screen".into()).test_id("full-screen"));
        let body = view().flex_1().min_h(px(0.0)).test_id("screen-body");
        result_frame_with(Icon::Screen, "Screen", "", Some(middle), || {}, tools, Vec::new(), body)
    }

    let mut config = EngineConfig::new(Root::of::<ScreenSheetBench>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.viewport = Size::new(Points(375.0), Points(812.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:switch-screen-host")?;
    let picker = app.screen().layout("id:switch-screen-host")?.ok_or("picker missing")?.bounds;
    let whole = app.screen().layout("id:whole-screen")?.ok_or("whole missing")?.bounds;
    let expand = app.screen().layout("id:full-screen")?.ok_or("expand missing")?.bounds;
    let picker_mid_y = picker.origin.y.0 + picker.size.height.0 / 2.0;
    let whole_mid_y = whole.origin.y.0 + whole.size.height.0 / 2.0;
    assert!(
        (picker_mid_y - whole_mid_y).abs() < 1.0,
        "host picker must share one row with tools: picker={picker:?} whole={whole:?}"
    );
    assert!(
        (picker.size.height.0 - whole.size.height.0).abs() < 0.5,
        "host picker height must match Size::Sm button: picker={picker:?} whole={whole:?}"
    );
    assert!(
        picker.origin.x.0 + picker.size.width.0 <= whole.origin.x.0 + 0.5,
        "host picker must sit left of tools without overlapping: picker={picker:?} whole={whole:?}"
    );
    assert!(
        expand.origin.x.0 + expand.size.width.0 <= 375.0 + 0.5,
        "tools must stay inside narrow 375pt phone viewport: expand={expand:?}"
    );
    Ok(())
}

#[test]
fn stacked_page_constrains_tall_scroll_content_and_keeps_footer_on_screen() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Size as ButtonSize, Variant, button};

    #[component]
    fn StackedTallBench() -> impl IntoElement {
        let pressed = signal(false);
        let tall = scroll()
            .flex_1()
            .min_h(px(0.0))
            .test_id("stacked-scroll")
            .child(view().h(px(1400.0)).child(label("Tall body", Type::Body)));
        let foot = view().flex_shrink_0().p_4().child(
            button(Variant::Primary, ButtonSize::Md, "Continue").test_id("stacked-foot").on_press(move || {
                pressed.set(true);
            }),
        );
        let body = view().flex_1().min_h(px(0.0)).child(tall).child(foot);
        let page = stack(stacked("under", Some(PageBar::new(|| "Sessions".into())), || {}, body), None::<View>);
        let framed = frame(
            Top::<View>::System,
            page,
            None::<View>,
            || true,
            None::<View>,
            || false,
            None::<View>,
            None::<View>,
            None::<View>,
        );
        view()
            .flex_1()
            .min_h(px(0.0))
            .child(framed)
            .child(when(move || pressed.get(), move || label("continued", Type::Body)))
    }

    let mut config = EngineConfig::new(Root::of::<StackedTallBench>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:stacked-foot")?;
    let foot_bounds = app.screen().layout("id:stacked-foot")?.ok_or("stacked-foot missing")?.bounds;
    assert!(
        foot_bounds.origin.y.0 + foot_bounds.size.height.0 <= 844.0 + 0.5,
        "stacked footer must stay on screen when scroll body is tall: {foot_bounds:?}"
    );
    app.press("id:stacked-foot")?;
    app.wait_for("text:continued")?;
    Ok(())
}

#[test]
fn stepped_aside_foot_overlay_does_not_block_taps_on_bottom_pane_dock() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Icon, TerminalDockTab, steps_aside, terminal_tab_dock};

    #[component]
    fn IpadRexDockBench() -> impl IntoElement {
        leave_room_underneath();
        let active = signal(0_usize);
        let added = signal(0_usize);
        let tabs = computed(|| {
            vec![
                TerminalDockTab {
                    key: "p1".into(),
                    title: "shell 1".into(),
                    icon: Icon::Terminal,
                    status_dot: None,
                    pinned: false,
                    panes: 1,
                    split_rects: Vec::new(),
                    test_id: Some("ipad-dock-tab-0".into()),
                },
                TerminalDockTab {
                    key: "p2".into(),
                    title: "shell 2".into(),
                    icon: Icon::Terminal,
                    status_dot: None,
                    pinned: false,
                    panes: 1,
                    split_rects: Vec::new(),
                    test_id: Some("ipad-dock-tab-1".into()),
                },
            ]
        });
        let dock = terminal_tab_dock(
            move || tabs.get(),
            move || active.get(),
            || false,
            "Session panes",
            "New pane",
            "ipad-dock-add",
            move |idx| active.set(idx),
            |_| {},
            move || added.update(|n| *n += 1),
        );
        let pane_body = view()
            .flex_1()
            .min_h(px(0.0))
            .child(
                view()
                    .flex_1()
                    .child(label(move || format!("active:{} added:{}", active.get(), added.get()), Type::Body)),
            )
            .child(dock);
        let side =
            stack(stacked("side", Some(PageBar::new(|| "Sessions".into())), || {}, view().flex_1()), None::<View>);
        let pane = stack(stacked("pane", Some(PageBar::new(|| "crisp-atoll".into())), || {}, pane_body), None::<View>);
        let foot = steps_aside(|| true, view().h(px(72.0)));
        frame(Top::<View>::System, side, pane, || true, None::<View>, || false, None::<View>, foot, None::<View>)
    }

    let mut config = EngineConfig::new(Root::of::<IpadRexDockBench>());
    config.environment.os = nsh_core::platform::Os::Ios;
    config.environment.keyboard_height = Points(0.0);
    config.viewport = Size::new(Points(1376.0), Points(1032.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:ipad-dock-tab-1")?;
    app.wait_for("id:ipad-dock-add")?;

    // Tapping the second pane tab and `+` button at the bottom of the right pane must pass
    // through the stepped-aside composer overlay (`below` / `foot`).
    app.press("id:ipad-dock-tab-1")?;
    app.wait_for("text:active:1 added:0")?;
    app.press("id:ipad-dock-add")?;
    app.wait_for("text:active:1 added:1")?;

    // Verify phone single-pane layout with keyboard closed as well.
    #[component]
    fn PhoneRexDockBench() -> impl IntoElement {
        leave_room_underneath();
        let active = signal(0_usize);
        let added = signal(0_usize);
        let tabs = computed(|| {
            vec![
                TerminalDockTab {
                    key: "p1".into(),
                    title: "shell 1".into(),
                    icon: Icon::Terminal,
                    status_dot: None,
                    pinned: false,
                    panes: 1,
                    split_rects: Vec::new(),
                    test_id: Some("phone-dock-tab-0".into()),
                },
                TerminalDockTab {
                    key: "p2".into(),
                    title: "shell 2".into(),
                    icon: Icon::Terminal,
                    status_dot: None,
                    pinned: false,
                    panes: 1,
                    split_rects: Vec::new(),
                    test_id: Some("phone-dock-tab-1".into()),
                },
            ]
        });
        let dock = terminal_tab_dock(
            move || tabs.get(),
            move || active.get(),
            || false,
            "Session panes",
            "New pane",
            "phone-dock-add",
            move |idx| active.set(idx),
            |_| {},
            move || added.update(|n| *n += 1),
        );
        let rex_body = view()
            .flex_1()
            .min_h(px(0.0))
            .child(
                view()
                    .flex_1()
                    .child(label(move || format!("phone:{} added:{}", active.get(), added.get()), Type::Body)),
            )
            .child(dock);
        let under = stacked("under", None, || {}, view().flex_1());
        let over = stacked("rex", Some(PageBar::new(|| "crisp-atoll".into())), || {}, rex_body);
        let foot = steps_aside(|| true, view().h(px(72.0)));
        frame(
            Top::<View>::System,
            stack(under, Some(over)),
            None::<View>,
            || true,
            None::<View>,
            || false,
            None::<View>,
            foot,
            None::<View>,
        )
    }

    let mut phone_cfg = EngineConfig::new(Root::of::<PhoneRexDockBench>());
    phone_cfg.environment.os = nsh_core::platform::Os::Ios;
    phone_cfg.environment.keyboard_height = Points(0.0);
    phone_cfg.viewport = Size::new(Points(390.0), Points(844.0));
    let mut phone = Headless::start(phone_cfg).map_err(|e| e.to_string())?;
    phone.wait_for("id:phone-dock-tab-1")?;
    phone.press("id:phone-dock-tab-1")?;
    phone.wait_for("text:phone:1 added:0")?;
    phone.press("id:phone-dock-add")?;
    phone.wait_for("text:phone:1 added:1")?;
    Ok(())
}

#[test]
fn fold_with_action_toggles_content_and_keeps_action_clickable() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn FoldWithActionBench() -> impl IntoElement {
        let open = signal(true);
        let added = signal(0_usize);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let action = nsh_base::button()
                .test_id("fold-action-add")
                .size(px(22.0))
                .on_press(move || added.update(|n| *n += 1))
                .child(label("+", Type::Meta));
            let body = when(move || open.get(), || label("idle-shell-row", Type::Body));
            view()
                .w(px(280.0))
                .px_2()
                .gap_2()
                .child(fold_with_action(
                    "Rex",
                    || 2,
                    move || open.get(),
                    move || open.update(|v| *v = !*v),
                    action,
                    body,
                ))
                .child(label(move || format!("open:{} added:{}", open.get(), added.get()), Type::Body))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<FoldWithActionBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = Size::new(Points(300.0), Points(160.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:idle-shell-row")?;
    app.wait_for("text:open:true added:0")?;

    app.press("id:fold-action-add")?;
    app.wait_for("text:open:true added:1")?;

    app.press("text:Rex")?;
    app.wait_for("text:open:false added:1")?;
    app.press("text:Rex")?;
    app.wait_for("text:open:true added:1")?;
    Ok(())
}

#[test]
fn stepped_aside_composer_hides_buttons_so_rex_clicks_never_hit_icebow_controls() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Size as ButtonSize, Variant, button, session::steps_aside};

    #[component]
    fn SteppedAsideBench() -> impl IntoElement {
        let aside = signal(true);
        let rex_hits = signal(0_usize);
        let composer_hits = signal(0_usize);

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            leave_room_underneath();
            let rex_pane = view()
                .flex_1()
                .min_h(px(0.0))
                .justify_end()
                .child(
                    button(Variant::Ghost, ButtonSize::Md, "Rex target")
                        .on_press(move || rex_hits.update(|n| *n += 1))
                        .h(px(72.0))
                        .test_id("rex-under-target"),
                )
                .child(label(move || format!("rex:{} composer:{}", rex_hits.get(), composer_hits.get()), Type::Body));

            let composer = button(Variant::Primary, ButtonSize::Md, "Icebow model")
                .on_press(move || composer_hits.update(|n| *n += 1))
                .h(px(72.0))
                .test_id("stepped-aside-model-btn");
            let foot = steps_aside(move || aside.get(), composer);
            let toggle = button(Variant::Ghost, ButtonSize::Md, "Toggle aside")
                .on_press(move || aside.update(|v| *v = !*v))
                .test_id("toggle-aside-btn");

            frame(
                Top::Own(toggle),
                view().flex_1(),
                rex_pane,
                || false,
                None::<View>,
                || false,
                None::<View>,
                foot,
                None::<View>,
            )
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<SteppedAsideBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = Size::new(Points(900.0), Points(600.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-under-target")?;

    // Initially stepped aside: composer button must be hidden from layout and clicks hit Rex.
    let hidden_bounds = app.screen().layout("id:stepped-aside-model-btn")?.map(|l| l.bounds);
    assert!(
        hidden_bounds.is_none_or(|b| b.size.width.0 <= 0.0 || b.size.height.0 <= 0.0),
        "stepped-aside button must be hidden from layout: {hidden_bounds:?}"
    );
    app.press("id:rex-under-target")?;
    app.wait_for("text:rex:1 composer:0")?;

    // Stepping back in shows the composer button and restores hit-testing.
    app.press("id:toggle-aside-btn")?;
    app.wait_for("id:stepped-aside-model-btn")?;
    app.press("id:stepped-aside-model-btn")?;
    app.wait_for("text:rex:1 composer:1")?;

    // Stepping aside again hides the composer button again.
    app.press("id:toggle-aside-btn")?;
    app.press("id:rex-under-target")?;
    app.wait_for("text:rex:2 composer:1")?;
    Ok(())
}

#[test]
fn desktop_scope_blur_covers_scope_row_and_hides_when_stepped_aside() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Line, LineField, Size as ButtonSize, Variant, button, place_mark, session::steps_aside};

    #[component]
    fn DesktopScopeBlurBench() -> impl IntoElement {
        let aside = signal(false);
        let scope_hits = signal(0_usize);

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            leave_room_underneath();
            let scope = view()
                .flex_1()
                .flex_row()
                .items_center()
                .justify_between()
                .child(place_mark(|| None, || vec!["Icebow".into()], || Some("w1314".into())).test_id("scope-place"))
                .child(
                    button(Variant::Ghost, ButtonSize::Sm, "20%")
                        .test_id("scope-meter")
                        .on_press(move || scope_hits.update(|n| *n += 1)),
                );
            let line = Line {
                draft: signal(String::new()),
                quotes: signal(Vec::new()),
                predicts: || None,
                asks: || "Add instructions while the agent works\u{2026}",
                field: LineField::default(),
                ready: || true,
                on_send: |_| {},
                on_talk: None,
                talking: None,
                voice_level: None,
                stop: None,
                over: Vec::new(),
                has_files: None,
                on_files: None,
                on_choose_files: None,
                takes_return: None,
                naming: None,
                picture_at: None,
                spell_check: None,
            }
            .build(None::<View>, None::<View>, Some(scope));

            let foot = steps_aside(move || aside.get(), line);
            let toggle = button(Variant::Ghost, ButtonSize::Md, "Toggle aside")
                .on_press(move || aside.update(|v| *v = !*v))
                .test_id("toggle-scope-blur-aside");
            let pane = view().flex_1().child(label(move || format!("hits:{}", scope_hits.get()), Type::Body));

            frame(
                Top::Own(toggle),
                view().flex_1(),
                pane,
                || false,
                None::<View>,
                || false,
                None::<View>,
                foot,
                None::<View>,
            )
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<DesktopScopeBlurBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = Size::new(Points(900.0), Points(600.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:scope-place")?;
    app.wait_for("id:desktop-scope-blur")?;

    let blur = app.screen().layout("id:desktop-scope-blur")?.ok_or("missing desktop-scope-blur")?.bounds;
    let right_fade =
        app.screen().layout("id:desktop-scope-blur-right-fade")?.ok_or("missing desktop-scope-blur-right-fade")?.bounds;
    let place = app.screen().layout("id:scope-place")?.ok_or("missing scope-place")?.bounds;
    let meter = app.screen().layout("id:scope-meter")?.ok_or("missing scope-meter")?.bounds;

    let column_x = (900.0 - room::COLUMN) * 0.5;
    let expected_right = 900.0 - room::INSET;
    assert!(
        blur.origin.x.0.abs() <= 1.0 && (blur.size.width.0 - expected_right).abs() <= 1.0,
        "scope blur must span from the pane's leading edge to right inset ({expected_right}) so no sharp edge appears at the column boundary ({column_x}): {blur:?}"
    );
    assert!(
        blur.origin.x.0 + SCOPE_BLUR_RADIUS <= column_x
            && blur.origin.x.0 + blur.size.width.0 >= column_x + room::COLUMN + SCOPE_BLUR_RADIUS,
        "scope blur ({blur:?}) must extend past both column edges ({column_x}..{}) for natural Gaussian falloff",
        column_x + room::COLUMN
    );
    assert!(
        (right_fade.size.width.0 - SCOPE_BLUR_SIDE_FADE).abs() <= 1.0
            && (right_fade.origin.x.0 + right_fade.size.width.0 - (blur.origin.x.0 + blur.size.width.0)).abs() <= 1.0
            && (right_fade.size.height.0 - blur.size.height.0).abs() <= 1.0,
        "right fade ({right_fade:?}) must align flush with the blur's trailing edge ({blur:?})"
    );
    assert!(
        blur.origin.x.0 <= place.origin.x.0 + 0.5
            && blur.origin.x.0 + blur.size.width.0 >= meter.origin.x.0 + meter.size.width.0 - 0.5,
        "scope blur ({blur:?}) must span horizontally across the scope row ({place:?} .. {meter:?})"
    );
    assert!(
        blur.origin.x.0 + blur.size.width.0 <= 900.0 - room::INSET + 0.5,
        "scope blur ({blur:?}) must not extend to the pane's right edge over the scrollbar"
    );
    assert!(
        blur.origin.y.0 <= place.origin.y.0 - SCOPE_BLUR_GAP - 1.0,
        "scope blur ({blur:?}) must start above the scope row ({place:?}) to cover the composer's bottom corners"
    );
    assert!(
        blur.origin.y.0 + blur.size.height.0 >= 599.5,
        "scope blur ({blur:?}) must reach the bottom edge of the pane"
    );
    assert!(
        blur.origin.y.0 <= meter.origin.y.0
            && blur.origin.y.0 + blur.size.height.0 >= meter.origin.y.0 + meter.size.height.0,
        "scope blur ({blur:?}) must cover the trailing meter chip ({meter:?})"
    );

    // Non-interactive blur must not intercept presses on scope-row controls.
    app.press("id:scope-meter")?;
    app.wait_for("text:hits:1")?;

    // Stepping aside hides the scope blur so it never paints over Glance/Rex bottom controls.
    app.press("id:toggle-scope-blur-aside")?;
    let hidden = app.screen().layout("id:desktop-scope-blur")?.map(|l| l.bounds);
    assert!(
        hidden.is_none_or(|b| b.size.width.0 <= 0.0 || b.size.height.0 <= 0.0),
        "desktop-scope-blur must hide when stepped aside: {hidden:?}"
    );

    // In a narrow pane (below COLUMN + 2 * inset), the blur still reaches the left edge (no
    // floating vertical seam) and stays inset from the right edge so the scrollbar stays clear.
    let mut narrow_cfg = EngineConfig::new(Root::of::<DesktopScopeBlurBench>());
    narrow_cfg.environment.os = Os::MacOs;
    narrow_cfg.environment.reduce_motion = true;
    narrow_cfg.viewport = Size::new(Points(500.0), Points(600.0));
    let mut narrow_app = Headless::start(narrow_cfg).map_err(|e| e.to_string())?;
    narrow_app.wait_for("id:scope-place")?;
    narrow_app.wait_for("id:desktop-scope-blur")?;
    let narrow_blur = narrow_app.screen().layout("id:desktop-scope-blur")?.ok_or("missing desktop-scope-blur")?.bounds;
    let narrow_fade = narrow_app
        .screen()
        .layout("id:desktop-scope-blur-right-fade")?
        .ok_or("missing desktop-scope-blur-right-fade")?
        .bounds;
    assert!(
        narrow_blur.origin.x.0.abs() <= 1.0 && (narrow_blur.size.width.0 - (500.0 - room::INSET)).abs() <= 1.0,
        "narrow-pane scope blur must reach the left edge and stay inset from the right scrollbar: {narrow_blur:?}"
    );
    assert!(
        (narrow_fade.origin.x.0 + narrow_fade.size.width.0 - (500.0 - room::INSET)).abs() <= 1.0,
        "narrow-pane right fade must soften the trailing edge next to the scrollbar: {narrow_fade:?}"
    );
    Ok(())
}

#[test]
fn mobile_composer_blur_covers_scope_and_hides_without_line_or_when_aside() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Line, LineField, Size as ButtonSize, Variant, button, session::steps_aside};

    #[component]
    fn MobileComposerBlurBench() -> impl IntoElement {
        leave_room_underneath();
        let show_line = signal(true);
        let aside = signal(false);
        let scope_hits = signal(0_u32);
        let draft = signal(String::new());
        let quotes = signal(Vec::new());
        let field = LineField::default();

        let line = when(
            move || show_line.get(),
            move || {
                let scope = view().flex_row().items_center().gap_2().child(
                    button(Variant::Ghost, ButtonSize::Sm, "RockyMac · Icebow")
                        .test_id("mobile-scope-chip")
                        .on_press(move || scope_hits.update(|n| *n += 1)),
                );
                Line {
                    draft,
                    quotes,
                    predicts: || None,
                    asks: || "Say what you want…",
                    field,
                    ready: || true,
                    on_send: |_| {},
                    on_talk: None,
                    talking: None,
                    voice_level: None,
                    stop: None,
                    over: vec![
                        view()
                            .test_id("mobile-attachment-chip")
                            .h(px(36.0))
                            .child(label("Attachment", Type::Meta))
                            .into_element(),
                    ],
                    has_files: None,
                    on_files: None,
                    on_choose_files: None,
                    takes_return: None,
                    naming: None,
                    picture_at: None,
                    spell_check: None,
                }
                .build_capsule(None::<View>, Some(scope), None::<View>)
            },
        );

        let foot = steps_aside(move || aside.get(), line);
        let controls = view()
            .flex_row()
            .gap_2()
            .child(
                button(Variant::Ghost, ButtonSize::Sm, "Toggle line")
                    .test_id("toggle-mobile-line")
                    .on_press(move || show_line.update(|v| *v = !*v)),
            )
            .child(
                button(Variant::Ghost, ButtonSize::Sm, "Toggle aside")
                    .test_id("toggle-mobile-aside")
                    .on_press(move || aside.update(|v| *v = !*v)),
            );
        let inbox = view().flex_1().child(label(move || format!("hits:{}", scope_hits.get()), Type::Body));

        frame(
            Top::Own(controls),
            inbox,
            view().flex_1(),
            || false,
            None::<View>,
            || false,
            None::<View>,
            foot,
            None::<View>,
        )
    }

    let mut cfg = EngineConfig::new(Root::of::<MobileComposerBlurBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.reduce_motion = true;
    cfg.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:mobile-scope-chip")?;
    app.wait_for("id:mobile-composer-blur")?;

    let blur = app.screen().layout("id:mobile-composer-blur")?.ok_or("missing mobile-composer-blur")?.bounds;
    let attach = app.screen().layout("id:mobile-attachment-chip")?.ok_or("missing mobile-attachment-chip")?.bounds;
    let scope = app.screen().layout("id:mobile-scope-chip")?.ok_or("missing mobile-scope-chip")?.bounds;

    assert!(
        blur.origin.x.0.abs() <= 1.0 && (blur.size.width.0 - 390.0).abs() <= 1.0,
        "mobile-composer-blur must span edge to edge horizontally: {blur:?}"
    );
    assert!(
        blur.origin.y.0 <= attach.origin.y.0 - MOBILE_BLUR_OVERLAP + 1.0,
        "mobile-composer-blur ({blur:?}) must start above the attachment/scope area ({attach:?}) for a soft fade"
    );
    assert!(
        blur.origin.y.0 <= scope.origin.y.0 && blur.origin.y.0 + blur.size.height.0 >= 843.5,
        "mobile-composer-blur ({blur:?}) must cover the scope row ({scope:?}) down to the bottom edge"
    );

    // Non-interactive blur must not intercept taps on scope controls.
    app.press("id:mobile-scope-chip")?;
    app.wait_for("text:hits:1")?;

    // Stepping aside hides the mobile composer blur.
    app.press("id:toggle-mobile-aside")?;
    let hidden_aside = app.screen().layout("id:mobile-composer-blur")?.map(|l| l.bounds);
    assert!(
        hidden_aside.is_none_or(|b| b.size.width.0 <= 0.0 || b.size.height.0 <= 0.0),
        "mobile-composer-blur must hide when stepped aside: {hidden_aside:?}"
    );
    app.press("id:toggle-mobile-aside")?;
    app.wait_for("id:mobile-composer-blur")?;

    // Unmounting the Line (such as returning to the phone session list with its floating glass
    // dock) hides the mobile composer blur.
    app.press("id:toggle-mobile-line")?;
    let hidden_unmounted = app.screen().layout("id:mobile-composer-blur")?.map(|l| l.bounds);
    assert!(
        hidden_unmounted.is_none_or(|b| b.size.width.0 <= 0.0 || b.size.height.0 <= 0.0),
        "mobile-composer-blur must hide when no Line composer is mounted: {hidden_unmounted:?}"
    );
    Ok(())
}

#[test]
fn group_and_server_group_share_vertical_spacing_below_search_on_ios_and_desktop() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::section_icon_button;

    #[component]
    fn SectionSpacingBench() -> impl IntoElement {
        let body = move || {
            leave_room_underneath();
            let on_rex = signal(false);
            let search_ref = element_ref();
            let search = view().test_id("search-box").child(side_search_with(
                search_ref,
                move || if on_rex.get() { "Search Rex".into() } else { "Search".into() },
                || "Search".into(),
                String::new,
                |_| {},
                || {},
            ));
            let head = view()
                .gap_1p5()
                .mt_1()
                .mb_1p5()
                .child(sidebar_tabs(move || on_rex.get(), || None, move |next| on_rex.set(next)))
                .child(search);
            let session_list = group(
                "Working",
                Tone::Live,
                || 1,
                None,
                view().test_id("first-session-row").h(px(40.0)).child(text("Fix Mobile Canvas Display")),
            );
            let rex_list = server_group(
                "rockymac-rex",
                || true,
                || 3,
                section_icon_button(Icon::Plus, || "New Rex session on rockymac-rex".into()).test_id("rex-add"),
                Some("No sessions"),
                view().test_id("first-rex-row").h(px(40.0)).child(text("default-session")),
            );
            let groups = view()
                .child(view().style_when(move || on_rex.get(), |s| s.hidden()).child(session_list))
                .child(view().style_when(move || !on_rex.get(), |s| s.hidden()).child(rex_list));
            let size = window();
            view().w(px(size.width.0)).h(px(size.height.0)).child(column_list(head, groups, None::<View>))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    for (os, viewport, expected_head_h) in [
        (Os::Ios, Size::new(Points(390.0), Points(844.0)), 26.0_f32),
        (Os::MacOs, Size::new(Points(1200.0), Points(800.0)), 24.0_f32),
    ] {
        let mut cfg = EngineConfig::new(Root::of::<SectionSpacingBench>());
        cfg.environment.os = os;
        cfg.environment.reduce_motion = true;
        cfg.viewport = viewport;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:search-box")?;
        app.wait_for("text:Working")?;
        app.wait_for("id:first-session-row")?;

        let search_sessions = app.screen().layout("id:search-box")?.ok_or("missing search-box")?.bounds;
        let working_label = app.screen().layout("text:Working")?.ok_or("missing Working")?.bounds;
        let first_session = app.screen().layout("id:first-session-row")?.ok_or("missing first-session-row")?.bounds;

        app.press("id:sidebar-tab-rex")?;
        app.wait_for("text:rockymac-rex")?;
        app.wait_for("id:first-rex-row")?;
        app.wait_for("id:rex-add")?;

        let search_rex = app.screen().layout("id:search-box")?.ok_or("missing search-box on rex")?.bounds;
        let rex_label = app.screen().layout("text:rockymac-rex")?.ok_or("missing rockymac-rex")?.bounds;
        let first_rex = app.screen().layout("id:first-rex-row")?.ok_or("missing first-rex-row")?.bounds;
        let add_btn = app.screen().layout("id:rex-add")?.ok_or("missing rex-add")?.bounds;

        let search_bottom_sessions = search_sessions.origin.y.0 + search_sessions.size.height.0;
        let search_bottom_rex = search_rex.origin.y.0 + search_rex.size.height.0;
        assert!(
            (search_bottom_sessions - search_bottom_rex).abs() <= 0.5,
            "{os:?}: search box bottom must match across tabs ({search_bottom_sessions} vs {search_bottom_rex})"
        );
        assert!(
            ((working_label.origin.y.0 - search_bottom_sessions) - (rex_label.origin.y.0 - search_bottom_rex)).abs()
                <= 0.5,
            "{os:?}: gap from search box to section header must match ({working_label:?} vs {rex_label:?})"
        );
        assert!(
            (first_session.origin.y.0 - first_rex.origin.y.0).abs() <= 0.5,
            "{os:?}: first row y must match across Sessions and Rex ({first_session:?} vs {first_rex:?})"
        );
        assert!(
            (add_btn.size.height.0 - expected_head_h).abs() <= 0.5,
            "{os:?}: section `+` button visual height must match header ({add_btn:?}, expected {expected_head_h})"
        );
    }
    Ok(())
}

#[test]
fn for_form_keeps_phone_tree_mounted_across_rotation() -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static BUILDS: AtomicUsize = AtomicUsize::new(0);
    BUILDS.store(0, Ordering::SeqCst);

    #[component]
    fn PhoneRotateBench() -> impl IntoElement {
        for_form(|| {
            BUILDS.fetch_add(1, Ordering::SeqCst);
            view().flex_1().child(label(|| format!("compact:{} panes:{}", room::compact(), room::panes()), Type::Body))
        })
    }

    let portrait_safe =
        nsh_core::Edges { top: Points(59.0), right: Points(0.0), bottom: Points(34.0), left: Points(0.0) };
    let landscape_safe =
        nsh_core::Edges { top: Points(0.0), right: Points(59.0), bottom: Points(21.0), left: Points(59.0) };

    let mut cfg = EngineConfig::new(Root::of::<PhoneRotateBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.environment.safe_area = portrait_safe;
    cfg.viewport = Size::new(Points(393.0), Points(852.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:compact:true panes:false")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1);

    // Mid-rotation before safe area updates: width is 852pt (>= 820) with 0 horizontal safe area,
    // yet a phone must stay single-column (`panes:false`) and never tear down the tree.
    app.set_environment("rotate to landscape before safe area", |env| {
        env.window = Size::new(Points(852.0), Points(393.0));
        env.safe_area = portrait_safe;
    })?;
    app.wait_for("text:compact:false panes:false")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1, "phone rotation must not rebuild for_form");

    // Landscape safe areas arrive.
    app.set_environment("landscape safe area settles", |env| {
        env.window = Size::new(Points(852.0), Points(393.0));
        env.safe_area = landscape_safe;
    })?;
    app.wait_for("text:compact:false panes:false")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1);

    // Even a Pro Max phone in landscape (across = 838pt >= 820) remains single-column.
    app.set_environment("pro max landscape", |env| {
        env.window = Size::new(Points(956.0), Points(440.0));
        env.safe_area = landscape_safe;
    })?;
    app.wait_for("text:compact:false panes:false")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1);

    // Rotating back to portrait flips `compact()` back to true without rebuilding the tree.
    app.set_environment("rotate back to portrait", |env| {
        env.window = Size::new(Points(393.0), Points(852.0));
        env.safe_area = portrait_safe;
    })?;
    app.wait_for("text:compact:true panes:false")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn for_form_rebuilds_only_when_tablet_crosses_panes_breakpoint() -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static BUILDS: AtomicUsize = AtomicUsize::new(0);
    BUILDS.store(0, Ordering::SeqCst);

    #[component]
    fn TabletRotateBench() -> impl IntoElement {
        for_form(|| {
            BUILDS.fetch_add(1, Ordering::SeqCst);
            view().flex_1().child(label(|| format!("panes:{}", room::panes()), Type::Body))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<TabletRotateBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = Size::new(Points(768.0), Points(1024.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:panes:false")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1);

    app.set_environment("tablet rotates to landscape", |env| {
        env.window = Size::new(Points(1024.0), Points(768.0));
    })?;
    app.wait_for("text:panes:true")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 2);

    app.set_environment("tablet stays in multi-pane form", |env| {
        env.window = Size::new(Points(1180.0), Points(820.0));
    })?;
    app.wait_for("text:panes:true")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 2);

    app.set_environment("tablet rotates back to portrait", |env| {
        env.window = Size::new(Points(768.0), Points(1024.0));
    })?;
    app.wait_for("text:panes:false")?;
    assert_eq!(BUILDS.load(Ordering::SeqCst), 3);
    Ok(())
}

#[test]
fn phone_capsule_foot_reduces_total_room_below_and_renders_nav_subtitle() -> Result<(), String> {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Line, LineField, place_subtitle};

    #[component]
    fn PhoneCapsuleFrameBench() -> impl IntoElement {
        leave_room_underneath();
        let room = room_below();
        let subtitle = place_subtitle(|| vec!["Icebow".into()], || Some("w219".into()));
        let page = stacked(
            "session",
            Some(PageBar::titled_with_subtitle(|| BarTitle::plain("Remote Control Feature"), subtitle)),
            || {},
            view().flex_1().child(label(move || format!("room:{:.0}", room()), Type::Body)),
        );
        let foot = Line {
            draft: signal(String::new()),
            quotes: signal(Vec::new()),
            predicts: || None,
            asks: || "Say what to do next\u{2026}",
            field: LineField::default(),
            ready: || true,
            on_send: |_| {},
            on_talk: Some(Box::new(|| {})),
            talking: Some(signal(false)),
            voice_level: Some(signal(0.0)),
            stop: Some(crate::ui::Stop { going: Box::new(|| true), on_stop: Box::new(|| {}) }),
            over: Vec::new(),
            has_files: None,
            on_files: None,
            on_choose_files: None,
            takes_return: None,
            naming: None,
            picture_at: None,
            spell_check: None,
        }
        .build_capsule(None::<View>, None::<View>, None::<View>);
        frame(
            Top::<View>::System,
            stack(page, None::<View>),
            view().flex_1(),
            || false,
            None::<View>,
            || false,
            None::<View>,
            foot,
            None::<View>,
        )
    }

    let mut cfg = EngineConfig::new(Root::of::<PhoneCapsuleFrameBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:phone-composer-capsule")?;
    app.wait_for("text:room:62")?;
    Ok(())
}

#[test]
fn nav_bar_tabs_fits_navigation_bar_and_switches_with_title_fallback() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn NavBarTabsBench() -> impl IntoElement {
        leave_room_underneath();
        let show_tabs = signal(true);
        let on_rex = signal(false);
        let badge = signal(Some(SidebarTabBadge { count: 3, tone: Tone::Neutral }));
        let title_view = view().test_id("nav-title-slot").items_center().justify_center().child(dynamic(move || {
            if show_tabs.get() {
                untracked(|| {
                    nav_bar_tabs(move || on_rex.get(), move || badge.get(), move |next| on_rex.set(next)).into_element()
                })
            } else {
                untracked(|| nav_bar_title(|| BarTitle::loading("Connecting\u{2026}")).into_element())
            }
        }));
        let page = stacked(
            "list",
            Some(
                PageBar::new(move || if on_rex.get() { "Rex".into() } else { "Sessions".into() })
                    .with_title_view(title_view),
            ),
            || {},
            view()
                .flex_1()
                .gap_2()
                .child(
                    view()
                        .test_id("active-tab")
                        .child(text(move || if on_rex.get() { "tab:rex" } else { "tab:sessions" })),
                )
                .child(
                    nsh_base::button()
                        .test_id("toggle-mode")
                        .on_press(move || show_tabs.update(|v| *v = !*v))
                        .child(text("Toggle")),
                ),
        );
        let size = window();
        view().w(px(size.width.0)).h(px(size.height.0)).child(stack(page, None::<View>))
    }

    for (os, viewport, min_touch) in [
        (Os::Ios, Size::new(Points(390.0), Points(844.0)), 44.0_f32),
        (Os::Android, Size::new(Points(400.0), Points(800.0)), 48.0_f32),
    ] {
        let mut cfg = EngineConfig::new(Root::of::<NavBarTabsBench>());
        cfg.environment.os = os;
        cfg.environment.reduce_motion = true;
        cfg.viewport = viewport;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:sidebar-tabs")?;
        app.wait_for("id:sidebar-tab-rex-badge")?;
        app.wait_for("text:tab:sessions")?;

        let slot = app.screen().layout("id:nav-title-slot")?.ok_or("missing nav-title-slot")?.bounds.size;
        let track = app.screen().layout("id:sidebar-tabs")?.ok_or("missing sidebar-tabs")?.bounds.size;
        let sessions = app.screen().layout("id:sidebar-tab-sessions")?.ok_or("missing sessions tab")?.bounds.size;
        let rex = app.screen().layout("id:sidebar-tab-rex")?.ok_or("missing rex tab")?.bounds.size;

        assert!(
            (slot.height.0 - min_touch).abs() <= 0.5,
            "{os:?}: nav-bar title slot height must cover touch target ({slot:?}, expected {min_touch})"
        );
        assert!(
            (track.width.0 - NAV_BAR_TABS_WIDTH).abs() <= 0.5,
            "{os:?}: nav_bar_tabs width must be {NAV_BAR_TABS_WIDTH}, got {}",
            track.width.0
        );
        assert!(
            (track.height.0 - (NAV_BAR_TABS_SEGMENT_HEIGHT + 6.0)).abs() <= 0.5,
            "{os:?}: nav_bar_tabs visual height must be 34pt, got {}",
            track.height.0
        );
        assert!(
            (sessions.width.0 - rex.width.0).abs() <= 0.5 && sessions.width.0 >= min_touch,
            "{os:?}: equal balanced halves meeting touch width ({sessions:?} vs {rex:?})"
        );

        app.press("id:sidebar-tab-rex")?;
        app.wait_for("text:tab:rex")?;

        app.press("id:sidebar-tab-sessions")?;
        app.wait_for("text:tab:sessions")?;

        app.press("id:toggle-mode")?;
        app.wait_for("text:Connecting\u{2026}")?;

        app.press("id:toggle-mode")?;
        app.wait_for("id:sidebar-tabs")?;
    }
    Ok(())
}

#[test]
fn page_bar_long_title_and_subtitle_fit_between_nav_buttons_and_react_to_trail_and_rotation() -> Result<(), String> {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{BarButton, Icon, place_subtitle};

    const LONG_TITLE: &str = "I suggest removing these on iPhone as we can use the dropdown below. Do you agree?";

    #[component]
    fn LongSessionBarBench() -> impl IntoElement {
        let show_third = signal(false);
        let subtitle = place_subtitle(
            || vec!["Icebow-Very-Long-Project-Name".into()],
            || Some("feature/very-long-branch-name".into()),
        );
        let third = BarButton::new("results", Icon::File, "doc", || "Results".into(), || {})
            .shown_when(move || show_third.get());
        let computer = BarButton::new("computer", Icon::Computer, "desktopcomputer", || "Computer".into(), || {});
        let new_session = BarButton::new("new", Icon::Compose, "square.and.pencil", || "New".into(), || {});
        let page = stacked(
            "session",
            Some(PageBar::titled_with_subtitle(|| BarTitle::plain(LONG_TITLE), subtitle).trail([
                third,
                computer,
                new_session,
            ])),
            || {},
            view().flex_1().child(
                nsh_base::button()
                    .test_id("toggle-third")
                    .on_press(move || show_third.update(|shown| *shown = !*shown))
                    .child(text("Toggle third")),
            ),
        );
        view()
            .style_with(|s| {
                let size = window();
                s.w(px(size.width.0)).h(px(size.height.0))
            })
            .child(stack(page, None::<View>))
    }

    let mut cfg = EngineConfig::new(Root::of::<LongSessionBarBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = Size::new(Points(393.0), Points(852.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:session-bar-title")?;
    app.wait_for("id:session-bar-title-line")?;
    app.wait_for("id:session-bar-subtitle")?;

    let expected_two = pages::bar_title_max_width(393.0, 0, 2);
    let title_box = app.screen().layout("id:session-bar-title")?.ok_or("missing session-bar-title")?.bounds.size;
    let title_line =
        app.screen().layout("id:session-bar-title-line")?.ok_or("missing session-bar-title-line")?.bounds.size;
    let subtitle_box =
        app.screen().layout("id:session-bar-subtitle")?.ok_or("missing session-bar-subtitle")?.bounds.size;

    assert!(
        title_box.width.0 <= expected_two + 0.5,
        "2-button portrait title box {} exceeded budget {}",
        title_box.width.0,
        expected_two
    );
    assert!(
        title_line.width.0 <= expected_two + 0.5,
        "2-button portrait title line {} exceeded budget {}",
        title_line.width.0,
        expected_two
    );
    assert!(
        subtitle_box.width.0 <= expected_two + 0.5,
        "2-button portrait subtitle {} exceeded budget {}",
        subtitle_box.width.0,
        expected_two
    );

    // Showing a 3rd trailing button shrinks the title budget reactively so it never hits the pill.
    app.press("id:toggle-third")?;
    app.settle();
    let expected_three = pages::bar_title_max_width(393.0, 0, 3);
    assert!(expected_three < expected_two);
    let title_three = app.screen().layout("id:session-bar-title")?.ok_or("missing session-bar-title")?.bounds.size;
    assert!(
        title_three.width.0 <= expected_three + 0.5,
        "3-button portrait title box {} exceeded budget {}",
        title_three.width.0,
        expected_three
    );

    // Rotating to landscape widens the available bar space so more of the title fits.
    app.set_environment("rotate to landscape", |env| {
        env.window = Size::new(Points(852.0), Points(393.0));
        env.safe_area = EdgeInsets { top: Points(0.0), right: Points(59.0), bottom: Points(21.0), left: Points(59.0) };
    })?;
    app.settle();
    let title_land = app.screen().layout("id:session-bar-title")?.ok_or("missing session-bar-title")?.bounds.size;
    assert!(
        title_land.width.0 > expected_two,
        "landscape title box {} should expand beyond portrait budget {}",
        title_land.width.0,
        expected_two
    );
    Ok(())
}

#[test]
fn page_bar_plain_titled_clamps_long_title() -> Result<(), String> {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{BarButton, Icon};

    const LONG_TITLE: &str = "I suggest removing these on iPhone as we can use the dropdown below. Do you agree?";

    #[component]
    fn PlainTitledBarBench() -> impl IntoElement {
        let computer = BarButton::new("computer", Icon::Computer, "desktopcomputer", || "Computer".into(), || {});
        let page = stacked(
            "composing",
            Some(PageBar::titled(|| BarTitle::plain(LONG_TITLE)).trail([computer])),
            || {},
            view().flex_1(),
        );
        let size = window();
        view().w(px(size.width.0)).h(px(size.height.0)).child(stack(page, None::<View>))
    }

    let mut cfg = EngineConfig::new(Root::of::<PlainTitledBarBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = Size::new(Points(393.0), Points(852.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:page-bar-title")?;

    let expected = pages::bar_title_max_width(393.0, 0, 1);
    let title = app.screen().layout("id:page-bar-title")?.ok_or("missing page-bar-title")?.bounds.size;
    assert!(
        title.width.0 <= expected + 0.5,
        "plain PageBar::titled width {} exceeded budget {}",
        title.width.0,
        expected
    );
    Ok(())
}

#[test]
fn pull_command_gesture_triggers_past_threshold_and_rearms_after_release() -> Result<(), String> {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    #[component]
    fn PullColumnBench() -> impl IntoElement {
        let pulls = signal(0_u32);
        let rows = view().gap_2().child(
            (0..6)
                .map(|i| view().test_id(&format!("row-{i}")).h(px(56.0)).child(text(format!("Session {i}"))))
                .collect::<Vec<_>>(),
        );
        let size = window();
        view().w(px(size.width.0)).h(px(size.height.0)).child(text(move || format!("Pulls: {}", pulls.get()))).child(
            column_list_with_pull(None::<View>, rows, None::<View>, move || {
                pulls.update(|count| *count += 1);
            }),
        )
    }

    #[component]
    fn PullSideBench() -> impl IntoElement {
        let pulls = signal(0_u32);
        let rows = view().gap_2().child(
            (0..6)
                .map(|i| view().test_id(&format!("side-row-{i}")).h(px(56.0)).child(text(format!("Session {i}"))))
                .collect::<Vec<_>>(),
        );
        let size = window();
        view()
            .w(px(size.width.0))
            .h(px(size.height.0))
            .child(text(move || format!("SidePulls: {}", pulls.get())))
            .child(side_list_with_pull(None::<View>, rows, None::<View>, None::<View>, move || {
                pulls.update(|count| *count += 1);
            }))
    }

    let mut cfg = EngineConfig::new(Root::of::<PullColumnBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.environment.reduce_motion = true;
    cfg.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:Pulls: 0")?;
    app.wait_for("id:pull-command-pill")?;

    // Short pull below threshold does not open the palette.
    app.drag("id:feed", Point::new(Points(0.0), Points(32.0)), DragOptions::default())?;
    assert!(app.shows("Pulls: 0"), "short pull should not trigger pull-to-command");

    // Full pull past threshold triggers on release.
    app.drag("id:feed", Point::new(Points(0.0), Points(180.0)), DragOptions::default())?;
    app.wait_for("text:Pulls: 1")?;

    // Wait for refreshing handoff reset so a subsequent pull triggers cleanly too.
    app.wait(Duration::from_millis(80))?;
    app.drag("id:feed", Point::new(Points(0.0), Points(180.0)), DragOptions::default())?;
    app.wait_for("text:Pulls: 2")?;

    // Tablet sidebar (`side_list_with_pull`) supports the same pull-to-command gesture.
    let mut side_cfg = EngineConfig::new(Root::of::<PullSideBench>());
    side_cfg.environment.os = Os::Ios;
    side_cfg.environment.idiom = Idiom::Pad;
    side_cfg.environment.reduce_motion = true;
    side_cfg.viewport = Size::new(Points(320.0), Points(844.0));
    let mut side = Headless::start(side_cfg).map_err(|e| e.to_string())?;
    side.wait_for("text:SidePulls: 0")?;
    side.wait_for("id:pull-command-pill")?;
    side.drag("id:inbox", Point::new(Points(0.0), Points(180.0)), DragOptions::default())?;
    side.wait_for("text:SidePulls: 1")?;
    Ok(())
}

#[test]
fn page_bar_with_title_view_centers_header_on_android_and_plain_stays_start_aligned() {
    use nsh_core::{
        ApproxTextEngine, Core, HeaderTitleAlign, MountItem,
        element::{Environment, Root},
        platform::Os,
    };

    #[component]
    fn CenteredTabsBarBench() -> impl IntoElement {
        let title_view = nav_bar_tabs(|| false, || None, |_| {});
        let page = stacked(
            "list",
            Some(PageBar::new(|| "Sessions".into()).with_title_view(title_view)),
            || {},
            view().flex_1(),
        );
        stack(page, None::<View>)
    }

    #[component]
    fn PlainTitleBarBench() -> impl IntoElement {
        let page = stacked("detail", Some(PageBar::titled(|| BarTitle::plain("Settings"))), || {}, view().flex_1());
        stack(page, None::<View>)
    }

    let align_for = |root: Root| -> HeaderTitleAlign {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.0), Points(800.0)));
        core.set_environment(Environment { os: Os::Android, ..Default::default() });
        core.mount_root(&root);
        let batch = core.commit().expect("commit layout");
        batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::ScreenConfig { config, .. } => Some(config.title_align),
                _ => None,
            })
            .expect("screen config emitted")
    };

    assert_eq!(
        align_for(Root::of::<CenteredTabsBarBench>()),
        HeaderTitleAlign::Center,
        "custom PageBar title views (e.g. Sessions | Rex tabs) must center on Android"
    );
    assert_eq!(
        align_for(Root::of::<PlainTitleBarBench>()),
        HeaderTitleAlign::Left,
        "plain Material top app bar titles stay start-aligned on Android"
    );
}

#[test]
fn page_bar_lead_emits_left_items_in_reading_order_and_accounts_for_extra_buttons() -> Result<(), String> {
    use nsh_core::{
        ApproxTextEngine, Core, MountItem,
        element::{Environment, Root},
        platform::{Idiom, Os},
    };
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;

    use crate::ui::{BarButton, Icon};

    #[component]
    fn LeadItemsBarBench() -> impl IntoElement {
        let sidebar = BarButton::new("toggle-sessions", Icon::Sidebar, "sidebar.left", || "Sidebar".into(), || {});
        let glance = BarButton::new("toggle-glance", Icon::Glance, "square.grid.2x2", || "Glance".into(), || {});
        let files = BarButton::new("files", Icon::Folder, "folder", || "Files".into(), || {});
        let terminal = BarButton::new("terminal", Icon::Terminal, "terminal", || "Terminal".into(), || {});
        let page = stacked(
            "pane",
            Some(PageBar::titled(|| BarTitle::plain("Icebow")).lead([sidebar, glance]).trail([files, terminal])),
            || {},
            view().flex_1(),
        );
        let size = window();
        view().w(px(size.width.0)).h(px(size.height.0)).child(stack(page, None::<View>))
    }

    // 1. iOS `ScreenConfig.left_items` keeps reading order (`[sidebar, glance]`), while
    //    `right_items` reverses (`[terminal, files]`) to match UIKit's right-to-left array order.
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(874.0), Points(834.0)));
    core.set_environment(Environment { os: Os::Ios, idiom: Idiom::Pad, ..Default::default() });
    core.mount_root(&Root::of::<LeadItemsBarBench>());
    let batch = core.commit().expect("commit layout");
    let config = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ScreenConfig { config, .. } => Some(config),
            _ => None,
        })
        .expect("screen config emitted");
    let left_keys: Vec<_> = config.left_items.iter().filter_map(|item| item.key.as_deref()).collect();
    let right_keys: Vec<_> = config.right_items.iter().filter_map(|item| item.key.as_deref()).collect();
    assert_eq!(left_keys, ["toggle-sessions", "toggle-glance"], "leading items stay left-to-right for UIKit");
    assert_eq!(right_keys, ["terminal", "files"], "trailing items reverse for UIKit's right-to-left array");

    // 2. Drawn header row lays Glance immediately to the right of Sidebar, and the title budget
    //    reserves extra width for the second leading button.
    assert!(
        pages::bar_title_max_width(874.0, 2, 2) < pages::bar_title_max_width(874.0, 1, 2),
        "a second leading button reduces the title budget"
    );
    assert_eq!(
        pages::bar_title_max_width(874.0, 0, 2),
        pages::bar_title_max_width(874.0, 1, 2),
        "0 and 1 leading button keep the existing back/sidebar reserve"
    );

    let mut cfg = EngineConfig::new(Root::of::<LeadItemsBarBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = Size::new(Points(874.0), Points(834.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:toggle-sessions")?;
    app.wait_for("id:toggle-glance")?;
    let side_b = app.screen().layout("id:toggle-sessions")?.ok_or("missing toggle-sessions")?.bounds;
    let glance_b = app.screen().layout("id:toggle-glance")?.ok_or("missing toggle-glance")?.bounds;
    let files_b = app.screen().layout("id:files")?.ok_or("missing files")?.bounds;
    assert!((side_b.origin.y.0 - glance_b.origin.y.0).abs() < 1.0, "Sidebar and Glance share the header row");
    assert!(
        side_b.origin.x.0 < glance_b.origin.x.0
            && glance_b.origin.x.0 - (side_b.origin.x.0 + side_b.size.width.0) < 12.0,
        "Glance sits immediately to the right of Sidebar: side={side_b:?} glance={glance_b:?}"
    );
    assert!(
        glance_b.origin.x.0 + glance_b.size.width.0 < files_b.origin.x.0,
        "Glance stays on the leading side, left of trailing controls: glance={glance_b:?} files={files_b:?}"
    );
    Ok(())
}

#[test]
fn following_stops_when_scrolled_up_and_resumes_auto_scroll_when_scrolled_back_to_bottom() -> Result<(), String> {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Size as ButtonSize, Variant, button};

    #[component]
    fn FollowingBench() -> impl IntoElement {
        let count = signal(20_usize);
        let rows = each(
            move || (0..count.get()).collect::<Vec<_>>(),
            |i| i.to_string(),
            move |i, _| {
                let idx = i.get_untracked();
                view().test_id(&format!("msg-{idx}")).h(px(64.0)).child(text(format!("Message {idx}")))
            },
        );
        let grow = button(Variant::Ghost, ButtonSize::Sm, "Append")
            .test_id("append-msg")
            .on_press(move || count.update(|n| *n += 3));
        view().flex_1().min_h(px(0.0)).child(grow).child(following(Reading::new(), rows, || Some(1), || true, || false))
    }

    let mut cfg = EngineConfig::new(Root::of::<FollowingBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.environment.reduce_motion = true;
    cfg.viewport = Size::new(Points(390.0), Points(600.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:feed")?;
    app.wait_for("id:msg-19")?;

    let feed_bottom = |app: &Headless| -> Result<f32, String> {
        let b = app.screen().layout("id:feed")?.ok_or("missing feed")?.bounds;
        Ok(b.origin.y.0 + b.size.height.0)
    };
    let item_bottom = |app: &Headless, id: &str| -> Result<f32, String> {
        let b = app.screen().layout(id)?.ok_or_else(|| format!("missing {id}"))?.bounds;
        Ok(b.origin.y.0 + b.size.height.0)
    };

    // Initially auto-scrolled to the bottom, Latest button hidden.
    assert!(
        item_bottom(&app, "id:msg-19")? <= feed_bottom(&app)? + 1.0,
        "initial load must auto-scroll latest item into view"
    );
    assert!(app.screen().layout("label:Scroll to the latest")?.is_none(), "Latest button must be hidden at the bottom");

    // Growing while following keeps auto-scrolling to the new bottom.
    app.press("id:append-msg")?;
    app.wait_for("id:msg-22")?;
    assert!(
        item_bottom(&app, "id:msg-22")? <= feed_bottom(&app)? + 1.0,
        "appending while following must keep latest item in view"
    );

    // Scrolling up stops following, shows the Latest button, and stays put as new items arrive.
    app.scroll("id:feed", Points(-400.0))?;
    app.wait_for("label:Scroll to the latest")?;
    let anchored_y = app.screen().layout("id:msg-10")?.ok_or("missing msg-10")?.bounds.origin.y.0;
    app.press("id:append-msg")?;
    app.wait_for("id:msg-25")?;
    let after_append_y = app.screen().layout("id:msg-10")?.ok_or("missing msg-10")?.bounds.origin.y.0;
    assert!(
        (after_append_y - anchored_y).abs() <= 1.0,
        "appending while scrolled up must keep reading position: before={anchored_y} after={after_append_y}"
    );
    assert!(
        app.screen().layout("label:Scroll to the latest")?.is_some(),
        "Latest button stays visible while scrolled up"
    );

    // Scrolling back down to the bottom hides the Latest button and resumes auto-scrolling.
    app.scroll("id:feed", Points(2000.0))?;
    app.wait(Duration::from_millis(80))?;
    assert!(
        app.screen().layout("label:Scroll to the latest")?.is_none(),
        "Latest button must hide once scrolled back to the bottom"
    );
    app.press("id:append-msg")?;
    app.wait_for("id:msg-28")?;
    assert!(
        item_bottom(&app, "id:msg-28")? <= feed_bottom(&app)? + 1.0,
        "appending after returning to the bottom must auto-scroll again"
    );
    Ok(())
}

/// `page` in a window under buttons that press Up and Down on a remote in Stage mode.
fn remote_bench(page: impl IntoElement) -> impl IntoElement {
    use crate::ui::{Size as ButtonSize, Variant, button};

    let kb = crate::keybindings::current_keybindings().expect("the bench provides keybindings");
    let press = move |name: &'static str, delta: f32| {
        button(Variant::Ghost, ButtonSize::Sm, name).test_id(name).on_press(move || {
            assert!(kb.scroll_stage(delta), "a Stage page must take the remote's scroll");
            assert!(!kb.scroll_feed(delta), "a Stage page must leave the main conversation's scroll alone");
        })
    };
    let rows = view().flex_row().child(press("remote-up", -240.0)).child(press("remote-down", 240.0));
    view().flex_1().min_h(px(0.0)).child(rows).child(page)
}

fn remote_bench_rows() -> impl IntoElement {
    each(
        || (0..30_usize).collect::<Vec<_>>(),
        |i| i.to_string(),
        |i, _| {
            let idx = i.get_untracked();
            view().test_id(&format!("row-{idx}")).h(px(64.0)).child(text(format!("Row {idx}")))
        },
    )
}

fn start_remote_bench(root: nsh_engine::Root) -> Result<nsh_testing::Headless, String> {
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = Size::new(Points(390.0), Points(600.0));
    let mut app = nsh_testing::Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:row-29")?;
    // A feed goes to its end by itself, and hears where it is a moment later: a remote steps from there.
    if !app.settle() {
        return Err("the page never came to rest".into());
    }
    Ok(app)
}

fn row_top(app: &nsh_testing::Headless) -> Result<f32, String> {
    Ok(app.screen().layout("id:row-15")?.ok_or("missing row-15")?.bounds.origin.y.0)
}

#[test]
fn a_remote_scrolls_the_session_feed_in_the_stage() -> Result<(), String> {
    use crate::keybindings::{Keybindings, KeybindingsConfig};

    #[component]
    fn StageFeedBench() -> impl IntoElement {
        provide_context(Keybindings::in_memory(KeybindingsConfig::default()));
        let content = || remote_bench(following_in_stage(remote_bench_rows(), || Some(1), || true, || false, || {}));
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    let mut app = start_remote_bench(nsh_engine::Root::of::<StageFeedBench>())?;
    let at_end = row_top(&app)?;
    app.press("id:remote-up")?;
    app.wait_for("label:Scroll to the latest")?;
    assert!((row_top(&app)? - at_end - 240.0).abs() <= 1.0, "Up scrolls back through the conversation");
    app.press("id:remote-down")?;
    app.wait_for_gone("label:Scroll to the latest", Duration::from_secs(2))?;
    assert!((row_top(&app)? - at_end).abs() <= 1.0, "Down returns to its end, and follows it again");
    Ok(())
}

#[test]
fn a_remote_scrolls_a_stage_page_that_was_never_scrolled_before() -> Result<(), String> {
    use crate::keybindings::{Keybindings, KeybindingsConfig};

    #[component]
    fn StagePageBench() -> impl IntoElement {
        provide_context(Keybindings::in_memory(KeybindingsConfig::default()));
        let content = || remote_bench(stage_scroll().child(view().child(remote_bench_rows())));
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    let mut app = start_remote_bench(nsh_engine::Root::of::<StagePageBench>())?;
    let at_top = row_top(&app)?;
    app.press("id:remote-down")?;
    assert!((at_top - row_top(&app)? - 240.0).abs() <= 1.0, "the first Down moves it");
    for _ in 0..12 {
        app.press("id:remote-down")?;
    }
    let at_end = row_top(&app)?;
    app.press("id:remote-up")?;
    assert!((row_top(&app)? - at_end - 240.0).abs() <= 1.0, "Up answers at once after Down ran past the end");
    Ok(())
}

#[test]
fn a_long_title_ends_before_the_bars_buttons() -> Result<(), String> {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn Bar() -> impl IntoElement {
        let title = || BarTitle {
            project: Some("tide-tables".into()),
            ..BarTitle::plain("Work out why the times for every harbour on the coast are an hour late since Sunday")
        };
        let tool = |id: &'static str| view().size(px(28.0)).test_id(id);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().h(px(BAR)).flex_row().child(bar_row(
                None::<View>,
                title,
                || false,
                None::<View>,
                view().flex_row().gap_1().child(tool("first-tool")).child(tool("last-tool")),
            ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<Bar>());
    config.environment.os = Os::MacOs;
    config.viewport = nsh_core::Size::new(Points(600.0), Points(300.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:bar-title")?;
    let words = app.screen().layout("text:/an hour late/")?.ok_or("no title")?.bounds;
    let first = app.screen().layout("id:first-tool")?.ok_or("no first tool")?.bounds;
    let last = app.screen().layout("id:last-tool")?.ok_or("no last tool")?.bounds;
    assert!(words.origin.x.0 + words.size.width.0 <= first.origin.x.0, "{words:?} runs under {first:?}");
    assert!(last.origin.x.0 + last.size.width.0 <= 600.0, "the tools stay in the window: {last:?}");
    Ok(())
}

mod backdrop;
mod duo;
