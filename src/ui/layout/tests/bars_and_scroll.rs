use super::*;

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
            talk: Some(Talk {
                on_talk: Box::new(|| {}),
                listening: signal(false),
                level: signal(0.0),
                waits: Box::new(|| None),
            }),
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
