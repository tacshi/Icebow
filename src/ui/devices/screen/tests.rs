use super::*;

fn size(width: f32) -> Size<Points> {
    Size::new(Points(width), Points(100.0))
}

fn arrived(pictures: &mut Pictures, source: &str) -> usize {
    pictures.arrived(SharedString::from(source.to_owned()));
    (0..2).find(|&at| pictures.source(at) == source).expect("the picture has a place")
}

fn showing(pictures: &Pictures) -> Option<SharedString> {
    (0..2).find(|&at| pictures.shows(at)).map(|at| pictures.source(at))
}

#[test]
fn a_picture_shows_once_it_has_loaded_and_the_one_before_stays_until_then() {
    let mut pictures = Pictures::default();
    let first = arrived(&mut pictures, "first");
    assert_eq!(showing(&pictures), None);
    pictures.loaded(first, size(160.0));
    assert_eq!(showing(&pictures).as_deref(), Some("first"));
    let second = arrived(&mut pictures, "second");
    assert_ne!(second, first);
    assert_eq!(showing(&pictures).as_deref(), Some("first"));
    assert_eq!(pictures.shown_size(), Some(size(160.0)));
    pictures.loaded(second, size(120.0));
    assert_eq!(showing(&pictures).as_deref(), Some("second"));
    assert_eq!(pictures.shown_size(), Some(size(120.0)));
}

#[test]
fn a_newer_picture_takes_the_place_of_one_still_loading() {
    let mut pictures = Pictures::default();
    let first = arrived(&mut pictures, "first");
    pictures.loaded(first, size(160.0));
    let second = arrived(&mut pictures, "second");
    let third = arrived(&mut pictures, "third");
    assert_eq!(third, second);
    pictures.loaded(third, size(160.0));
    assert_eq!(showing(&pictures).as_deref(), Some("third"));
}

#[test]
fn the_picture_shown_loading_again_does_not_bring_back_an_older_one() {
    let mut pictures = Pictures::default();
    let first = arrived(&mut pictures, "first");
    pictures.loaded(first, size(160.0));
    let second = arrived(&mut pictures, "second");
    pictures.loaded(second, size(160.0));
    pictures.loaded(first, size(160.0));
    assert_eq!(showing(&pictures).as_deref(), Some("second"));
}

#[test]
fn a_picture_back_again_shows_at_once_where_it_had_loaded() {
    let mut pictures = Pictures::default();
    let first = arrived(&mut pictures, "first");
    pictures.loaded(first, size(160.0));
    let second = arrived(&mut pictures, "second");
    assert_eq!(arrived(&mut pictures, "first"), first);
    pictures.loaded(second, size(160.0));
    assert_eq!(showing(&pictures).as_deref(), Some("first"));
    arrived(&mut pictures, "second");
    assert_eq!(showing(&pictures).as_deref(), Some("second"));
}

#[test]
fn hardware_keys_forward_letters_control_keys_and_editing_shortcuts_while_keeping_window_shortcuts_local() {
    let mut a = KeyEvent::default();
    a.key = "a".into();
    assert_eq!(remote_key_for(&a, true), Some(RemoteKey::Text("a".into())));

    let mut upper = KeyEvent::default();
    upper.key = "A".into();
    upper.modifiers.shift = true;
    assert_eq!(remote_key_for(&upper, true), Some(RemoteKey::Text("A".into())));

    let mut space = KeyEvent::default();
    space.key = " ".into();
    assert_eq!(remote_key_for(&space, true), Some(RemoteKey::Text(" ".into())));

    let mut enter = KeyEvent::default();
    enter.key = "Enter".into();
    assert_eq!(remote_key_for(&enter, true), Some(RemoteKey::Key(Key::Return, KeyModifiers::default())));

    let mut back = KeyEvent::default();
    back.key = "Backspace".into();
    assert_eq!(remote_key_for(&back, true), Some(RemoteKey::Key(Key::Delete, KeyModifiers::default())));

    let mut esc = KeyEvent::default();
    esc.key = "Escape".into();
    assert_eq!(remote_key_for(&esc, false), Some(RemoteKey::Key(Key::Escape, KeyModifiers::default())));

    // Window management shortcuts stay local.
    let mut cmd_w = KeyEvent::default();
    cmd_w.key = "w".into();
    cmd_w.modifiers.cmd = true;
    assert_eq!(remote_key_for(&cmd_w, true), None);

    // Clipboard shortcuts map to shared clipboard actions on both macOS and Windows.
    let mut cmd_v = KeyEvent::default();
    cmd_v.key = "v".into();
    cmd_v.modifiers.cmd = true;
    assert_eq!(remote_key_for(&cmd_v, true), Some(RemoteKey::PasteClipboard));

    let mut ctrl_c = KeyEvent::default();
    ctrl_c.key = "c".into();
    ctrl_c.modifiers.ctrl = true;
    assert_eq!(remote_key_for(&ctrl_c, false), Some(RemoteKey::CopyClipboard { cut: false }));

    let mut ctrl_z = KeyEvent::default();
    ctrl_z.key = "z".into();
    ctrl_z.modifiers.ctrl = true;
    assert_eq!(
        remote_key_for(&ctrl_z, false),
        Some(RemoteKey::Hotkey { key: "z".into(), modifiers: KeyModifiers { primary: true, ..Default::default() } })
    );

    // Multi-modifier chords & function keys forward cleanly while Alt+F4 stays local.
    let mut cmd_shift_z = KeyEvent::default();
    cmd_shift_z.key = "z".into();
    cmd_shift_z.modifiers.cmd = true;
    cmd_shift_z.modifiers.shift = true;
    assert_eq!(
        remote_key_for(&cmd_shift_z, true),
        Some(RemoteKey::Hotkey {
            key: "z".into(),
            modifiers: KeyModifiers { primary: true, shift: true, ..Default::default() },
        })
    );

    let mut cmd_opt_i = KeyEvent::default();
    cmd_opt_i.key = "i".into();
    cmd_opt_i.modifiers.cmd = true;
    cmd_opt_i.modifiers.alt = true;
    assert_eq!(
        remote_key_for(&cmd_opt_i, true),
        Some(RemoteKey::Hotkey {
            key: "i".into(),
            modifiers: KeyModifiers { primary: true, alt: true, ..Default::default() },
        })
    );

    let mut ctrl_space = KeyEvent::default();
    ctrl_space.key = " ".into();
    ctrl_space.modifiers.ctrl = true;
    assert_eq!(
        remote_key_for(&ctrl_space, false),
        Some(RemoteKey::Key(Key::Space, KeyModifiers { primary: true, ..Default::default() }))
    );

    let mut f5 = KeyEvent::default();
    f5.key = "F5".into();
    assert_eq!(remote_key_for(&f5, false), Some(RemoteKey::Key(Key::F5, KeyModifiers::default())));

    let mut alt_f4 = KeyEvent::default();
    alt_f4.key = "F4".into();
    alt_f4.modifiers.alt = true;
    assert_eq!(remote_key_for(&alt_f4, false), None);

    let mut shift_only = KeyEvent::default();
    shift_only.key = "Shift".into();
    assert_eq!(remote_key_for(&shift_only, true), None);
}

#[test]
fn screen_picture_supports_touch_long_press_right_click_and_two_finger_scroll() {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};

    #[component]
    fn TouchScreenSurface() -> impl IntoElement {
        let log = signal(String::new());
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        let pictures = signal(Pictures::default());
        pictures.update(|p| {
            p.arrived("frame".into());
            p.loaded(0, Size::new(Points(400.0), Points(800.0)));
        });
        let geom =
            FrameGeometry { display_w: 400.0, display_h: 800.0, pic_x0: 0.0, pic_y0: 0.0, pic_w: 1.0, pic_h: 1.0 };
        crate::app_window().id("touch-screen").open(true).content(move || {
            let surface = screen_picture_with(
                pictures,
                move || Some(geom),
                zoom,
                || ScreenInputMode::Direct,
                cursor,
                drag_locked,
                move |action| match action {
                    ScreenAction::Click { button: MouseButton::Right, clicks: 1, .. } => {
                        log.update(|s| {
                            if !s.is_empty() {
                                s.push(',');
                            }
                            s.push_str("right");
                        });
                    }
                    ScreenAction::Scroll { dy, .. } if dy > 0.0 => {
                        log.update(|s| {
                            if !s.ends_with("scroll_down") {
                                if !s.is_empty() {
                                    s.push(',');
                                }
                                s.push_str("scroll_down");
                            }
                        });
                    }
                    _ => {}
                },
                || true,
            )
            .test_id("remote-touch");
            view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("ev:{}", log.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TouchScreenSurface>());
    // The hold is timed by the test's own clock, so a slow machine cannot let go too early.
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.viewport = Size::new(Points(400.0), Points(840.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:remote-touch").unwrap();

    // 1. Stationary long-press on mobile triggers right-click.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down { target: "id:remote-touch".into(), position: Some(Point::new(px(200.0), px(400.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(520)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:ev:right").unwrap();

    // 2. Two-finger upward drag scrolls down naturally.
    app.touch(&[
        TouchPointer::new(
            2,
            vec![
                TouchAction::Down {
                    target: "id:remote-touch".into(),
                    position: Some(Point::new(px(160.0), px(500.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Move { position: Point::new(px(160.0), px(380.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Up,
            ],
        ),
        TouchPointer::new(
            3,
            vec![
                TouchAction::Down {
                    target: "id:remote-touch".into(),
                    position: Some(Point::new(px(240.0), px(500.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Move { position: Point::new(px(240.0), px(380.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Up,
            ],
        ),
    ])
    .unwrap();
    app.wait_for("text:ev:right,scroll_down").unwrap();
}

#[test]
fn screen_picture_trackpad_glides_clicks_two_finger_right_clicks_and_pinches_to_zoom() {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};

    #[component]
    fn TrackpadSurface() -> impl IntoElement {
        let log = signal(String::new());
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        let pictures = signal(Pictures::default());
        pictures.update(|p| {
            p.arrived("frame".into());
            p.loaded(0, Size::new(Points(400.0), Points(800.0)));
        });
        let geom =
            FrameGeometry { display_w: 1920.0, display_h: 1080.0, pic_x0: 0.0, pic_y0: 0.0, pic_w: 1.0, pic_h: 1.0 };
        let push = move |entry: &str| {
            log.update(|s| {
                if s.ends_with(entry) {
                    return;
                }
                if !s.is_empty() {
                    s.push(',');
                }
                s.push_str(entry);
            });
        };
        crate::app_window().id("trackpad-screen").open(true).content(move || {
            let surface = screen_picture_with(
                pictures,
                move || Some(geom),
                zoom,
                || ScreenInputMode::Trackpad,
                cursor,
                drag_locked,
                move |action| match action {
                    ScreenAction::Pointer { phase: PointerPhase::Move, x, .. } if x > 0.55 => push("moved"),
                    ScreenAction::Click { button: MouseButton::Left, clicks: 1, x, .. } if x > 0.55 => {
                        push("left_at_cursor")
                    }
                    ScreenAction::Click { button: MouseButton::Right, clicks: 1, .. } => push("two_finger_right"),
                    ScreenAction::Zoom(z) if z.scale > 1.3 => push("zoomed"),
                    _ => {}
                },
                || true,
            )
            .test_id("remote-trackpad");
            view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("tp:{}", log.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TrackpadSurface>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.viewport = Size::new(Points(400.0), Points(840.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:remote-trackpad").unwrap();

    // 1. One-finger glide moves virtual cursor right & emits hover PointerPhase::Move.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down { target: "id:remote-trackpad".into(), position: Some(Point::new(px(120.0), px(400.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
            TouchAction::Move { position: Point::new(px(220.0), px(400.0)) },
            TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:tp:moved").unwrap();

    // 2. Quick 1-finger tap clicks at the moved virtual cursor (x > 0.55), NOT at the tap position!
    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Down { target: "id:remote-trackpad".into(), position: Some(Point::new(px(80.0), px(600.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:tp:moved,left_at_cursor").unwrap();

    // 3. Quick 2-finger tap triggers right-click.
    app.touch(&[
        TouchPointer::new(
            3,
            vec![
                TouchAction::Down {
                    target: "id:remote-trackpad".into(),
                    position: Some(Point::new(px(160.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Up,
            ],
        ),
        TouchPointer::new(
            4,
            vec![
                TouchAction::Down {
                    target: "id:remote-trackpad".into(),
                    position: Some(Point::new(px(240.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Up,
            ],
        ),
    ])
    .unwrap();
    app.wait_for("text:tp:moved,left_at_cursor,two_finger_right").unwrap();

    // 4. Two-finger spread pinches to zoom in and emits ScreenAction::Zoom.
    app.touch(&[
        TouchPointer::new(
            5,
            vec![
                TouchAction::Down {
                    target: "id:remote-trackpad".into(),
                    position: Some(Point::new(px(170.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                TouchAction::Move { position: Point::new(px(100.0), px(400.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Up,
            ],
        ),
        TouchPointer::new(
            6,
            vec![
                TouchAction::Down {
                    target: "id:remote-trackpad".into(),
                    position: Some(Point::new(px(230.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                TouchAction::Move { position: Point::new(px(300.0), px(400.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Up,
            ],
        ),
    ])
    .unwrap();
    app.wait_for("text:tp:moved,left_at_cursor,two_finger_right,zoomed").unwrap();
}

#[test]
fn live_text_field_streams_characters_and_backspace_immediately() {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn LiveFieldBench() -> impl IntoElement {
        let log = signal(String::new());
        let field_ref = element_ref();
        crate::app_window().id("live-field").open(true).content(move || {
            let field = live_text_field(
                "Type live",
                "Type live",
                &field_ref,
                move |txt| log.update(|s| s.push_str(&txt)),
                move || log.update(|s| s.push_str("[bs]")),
                move || log.update(|s| s.push_str("[ret]")),
                |_| {},
            )
            .test_id("live-box");
            view().w(px(360.0)).p_4().gap_2().child(field).child(text(move || format!("out:{}", log.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<LiveFieldBench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:live-box").unwrap();
    app.type_text("label:Type live", "hi").unwrap();
    app.press_key("backspace").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:out:hi[bs][ret]").unwrap();
}

#[test]
fn screen_picture_forwards_direct_letter_and_control_key_presses() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn ScreenSurface() -> impl IntoElement {
        let events = signal(String::new());
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        crate::app_window().id("screen").open(true).content(move || {
            let surface = screen_picture(
                SharedString::default,
                || None,
                zoom,
                || ScreenInputMode::Direct,
                cursor,
                drag_locked,
                || 0.0,
                move |action| match action {
                    ScreenAction::Key(RemoteKey::Text(text)) => events.update(|log| log.push_str(&text)),
                    ScreenAction::Key(RemoteKey::Key(key, _)) => {
                        let tag = match key {
                            Key::Return => "[ret]",
                            Key::Delete => "[del]",
                            Key::Tab => "[tab]",
                            _ => "[key]",
                        };
                        events.update(|log| log.push_str(tag));
                    }
                    _ => {}
                },
                || true,
            )
            .test_id("remote-screen");
            view().size_full().child(surface).child(text(move || format!("typed:{}", events.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ScreenSurface>());
    config.environment.os = Os::Linux;
    config.viewport = Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:remote-screen").unwrap();
    app.press("id:remote-screen").unwrap();
    app.press_keys(&["p", "a", "s", "s", "backspace", "enter"]).unwrap();
    app.wait_for("text:typed:pass[del][ret]").unwrap();
}

#[test]
fn screen_picture_handles_click_double_click_and_live_drag() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};

    #[component]
    fn DragSurface() -> impl IntoElement {
        let log = signal(String::new());
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        let pictures = signal(Pictures::default());
        pictures.update(|p| {
            p.arrived("frame".into());
            p.loaded(0, Size::new(Points(800.0), Points(600.0)));
        });
        let geom =
            FrameGeometry { display_w: 800.0, display_h: 600.0, pic_x0: 0.0, pic_y0: 0.0, pic_w: 1.0, pic_h: 1.0 };
        crate::app_window().id("drag").open(true).content(move || {
            let push = move |entry: String| {
                log.update(|s| {
                    if !s.is_empty() {
                        s.push(',');
                    }
                    s.push_str(&entry);
                });
            };
            let surface = screen_picture_with(
                pictures,
                move || Some(geom),
                zoom,
                || ScreenInputMode::Direct,
                cursor,
                drag_locked,
                move |action| match action {
                    ScreenAction::Click { clicks, .. } => push(format!("click:{clicks}")),
                    ScreenAction::Pointer { phase: PointerPhase::Down, .. } => push("down".into()),
                    ScreenAction::Pointer { phase: PointerPhase::Drag, .. } => {
                        log.update(|s| {
                            if !s.ends_with("drag") {
                                if !s.is_empty() {
                                    s.push(',');
                                }
                                s.push_str("drag");
                            }
                        });
                    }
                    ScreenAction::Pointer { phase: PointerPhase::Up, .. } => push("up".into()),
                    _ => {}
                },
                || true,
            )
            .test_id("remote-drag");
            view().w(px(800.0)).h(px(600.0)).child(surface).child(text(move || format!("ev:{}", log.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<DragSurface>());
    config.environment.os = Os::Linux;
    config.viewport = Size::new(Points(800.0), Points(640.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:remote-drag").unwrap();

    // 1. Click then quick second click -> click:1, click:2
    for id in [1, 2] {
        app.touch(&[TouchPointer::new(
            id,
            vec![
                TouchAction::Down { target: "id:remote-drag".into(), position: Some(Point::new(px(200.0), px(200.0))) },
                TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
    }
    app.wait_for("text:ev:click:1,click:2").unwrap();

    // 2. Press and drag immediately -> down, drag, up
    app.touch(&[TouchPointer::new(
        3,
        vec![
            TouchAction::Down { target: "id:remote-drag".into(), position: Some(Point::new(px(100.0), px(100.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
            TouchAction::Move { position: Point::new(px(320.0), px(280.0)) },
            TouchAction::Pause { duration: Some(Duration::from_millis(50)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:ev:click:1,click:2,down,drag,up").unwrap();
}

#[test]
fn device_picture_tells_taps_swipes_long_holds_and_hold_drags_apart() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};

    #[component]
    fn SimulatorSurface() -> impl IntoElement {
        let log = signal(String::new());
        let pictures = signal(Pictures::default());
        pictures.update(|p| {
            p.arrived("sim".into());
            p.loaded(0, Size::new(Points(400.0), Points(800.0)));
        });
        crate::app_window().id("sim").open(true).content(move || {
            let push = move |entry: &str| {
                log.update(|s| {
                    if !s.is_empty() {
                        s.push(',');
                    }
                    s.push_str(entry);
                });
            };
            let surface = device_picture_with(
                pictures,
                move |from, to| push(if moved_far(from, to) { "swipe" } else { "tap" }),
                move |_, ms| {
                    assert!(ms >= 450, "hold reported {ms}ms");
                    push("hold");
                },
                move |from, to, hold_ms| {
                    assert!(moved_far(from, to), "drag must move past threshold");
                    assert!((450..1000).contains(&hold_ms), "drag hold reported {hold_ms}ms");
                    push("drag");
                },
            )
            .test_id("device-screen");
            view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("gestures:{}", log.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SimulatorSurface>());
    // The holds are timed by the test's own clock, so a slow machine cannot stretch them.
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    config.environment.os = Os::Linux;
    config.viewport = Size::new(Points(400.0), Points(840.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:device-screen").unwrap();

    // 1. Short tap
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down { target: "id:device-screen".into(), position: Some(Point::new(px(200.0), px(400.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(80)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:gestures:tap").unwrap();

    // 2. Stationary long hold fires on release
    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Down { target: "id:device-screen".into(), position: Some(Point::new(px(200.0), px(400.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:gestures:tap,hold").unwrap();

    // 3. Long hold then drag sends drag with hold time measured before moving
    app.touch(&[TouchPointer::new(
        3,
        vec![
            TouchAction::Down { target: "id:device-screen".into(), position: Some(Point::new(px(100.0), px(200.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
            TouchAction::Move { position: Point::new(px(300.0), px(600.0)) },
            TouchAction::Pause { duration: Some(Duration::from_millis(600)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:gestures:tap,hold,drag").unwrap();

    // 4. Long hold, drag away, then return to start cancels cleanly
    app.touch(&[TouchPointer::new(
        4,
        vec![
            TouchAction::Down { target: "id:device-screen".into(), position: Some(Point::new(px(100.0), px(200.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
            TouchAction::Move { position: Point::new(px(300.0), px(200.0)) },
            TouchAction::Move { position: Point::new(px(100.0), px(200.0)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:gestures:tap,hold,drag").unwrap();

    // 5. Moving past threshold before HOLD_AFTER cancels the hold and produces a swipe on release
    app.touch(&[TouchPointer::new(
        5,
        vec![
            TouchAction::Down { target: "id:device-screen".into(), position: Some(Point::new(px(200.0), px(500.0))) },
            TouchAction::Pause { duration: Some(Duration::from_millis(100)) },
            TouchAction::Move { position: Point::new(px(200.0), px(300.0)) },
            TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.wait_for("text:gestures:tap,hold,drag,swipe").unwrap();
}

#[test]
fn secret_field_does_not_reconfigure_input_on_unrelated_looking_updates_and_accepts_focus_in_ipad_sheet() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_core::{
        MountBatch, MountItem,
        platform::{Idiom, Os},
    };
    use nsh_engine::{App, Engine, EngineConfig, MountSink, Root};
    use nsh_testing::Headless;

    struct InputConfigCounter(Arc<AtomicUsize>);
    impl MountSink for InputConfigCounter {
        fn submit(&self, batch: MountBatch) {
            let count = batch.items.iter().filter(|item| matches!(item, MountItem::Input { .. })).count();
            self.0.fetch_add(count, Ordering::SeqCst);
        }
    }

    // First: verify layout & pressability inside iPad PageSheet (`result_frame_with`).
    #[component]
    fn IpadSheetBench() -> impl IntoElement {
        let sent = signal(String::new());
        let frame = signal(0u32);
        let locked = move || {
            let _ = frame.get();
            true
        };
        let invites = move || if locked() { "Its password".to_owned() } else { "Type letters to send".to_owned() };
        let acts = move || if locked() { "Unlock" } else { "Type it" };
        let field = secret_field(
            "Type on the computer",
            invites,
            acts,
            locked,
            true,
            None,
            move |text| sent.set(text),
            None::<fn()>,
        )
        .test_id("password-pill");
        let controls = view().flex_row().items_center().justify_center().gap_2().w_full().child(field);
        let typed =
            view().items_center().gap_2().pb_1().child(controls).child(text(move || format!("sent:{}", sent.get())));
        let body = view()
            .flex_1()
            .gap_3()
            .px_2p5()
            .py_2()
            .child(view().flex_1().min_h(px(0.0)).bg(crate::ui::paint::MUTED))
            .child(typed);
        crate::ui::result_frame_with(Icon::Screen, "Screen", "", None::<View>, || {}, view(), Vec::new(), body)
    }

    let mut config = EngineConfig::new(Root::of::<IpadSheetBench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Pad;
    config.viewport = Size::new(Points(1180.0), Points(820.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:password-pill").unwrap();
    let pill = app.screen().layout("id:password-pill").unwrap().expect("pill layout");
    assert!(pill.bounds.size.width.0 > 200.0 && pill.bounds.size.height.0 >= 40.0, "pill={pill:?}");
    app.type_text("label:Type on the computer", "secret").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:sent:secret").unwrap();

    // Second: prove that updating a Looking-like signal while locked stays true
    // currently triggers redundant MountItem::Input reconfigurations every frame!
    #[component]
    fn LookingTickBench() -> impl IntoElement {
        let tick = signal(0u32);
        let locked = move || {
            let _ = tick.get();
            true
        };
        let invites = move || if locked() { "Its password".to_owned() } else { "Type letters to send".to_owned() };
        let acts = move || if locked() { "Unlock" } else { "Type it" };
        let field = secret_field("Type on the computer", invites, acts, locked, true, None, |_| {}, None::<fn()>);
        spawn(async move {
            for _ in 0..3 {
                timer(Duration::from_millis(20)).await;
                tick.update(|n| *n += 1);
            }
        });
        view().child(field)
    }

    let configs = Arc::new(AtomicUsize::new(0));
    let mut cfg = EngineConfig::new(App::Rust(Root::of::<LookingTickBench>()));
    cfg.environment.os = Os::Ios;
    cfg.viewport = Size::new(Points(1180.0), Points(820.0));
    let engine = Engine::start(cfg, || nsh_core::ApproxTextEngine, InputConfigCounter(configs.clone())).unwrap();
    let control = engine.control();
    let flush = || {
        let (tx, rx) = std::sync::mpsc::channel();
        control.flush(move |_| {
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    };
    flush();
    let initial = configs.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(120));
    flush();
    let after = configs.load(Ordering::SeqCst);
    assert_eq!(after, initial, "MountItem::Input fired {} extra times on unchanged locked frames!", after - initial);
}

#[test]
fn secret_field_commit_button_stays_concentric_across_touch_and_narrow_viewports() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn SecretPillBench() -> impl IntoElement {
        let content = || {
            view().w_full().p_4().child(
                secret_field(
                    "Type password",
                    || "Password".to_owned(),
                    || "Unlock",
                    || true,
                    false,
                    None,
                    |_| {},
                    None::<fn()>,
                )
                .test_id("secret-pill"),
            )
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(content).into_element()
        } else {
            content().into_element()
        }
    }

    for (os, width) in [(Os::Ios, 390.0_f32), (Os::Android, 360.0_f32), (Os::MacOs, 420.0_f32), (Os::MacOs, 800.0_f32)]
    {
        let mut config = EngineConfig::new(Root::of::<SecretPillBench>());
        config.environment.os = os;
        config.viewport = Size::new(Points(width), Points(800.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:secret-pill").unwrap();
        app.wait_for("label:Unlock").unwrap();

        let pill = app.screen().layout("id:secret-pill").unwrap().unwrap().bounds;
        let submit = app.screen().layout("label:Unlock").unwrap().unwrap().bounds;
        let top_inset = submit.origin.y.0 - pill.origin.y.0;
        let bottom_inset = (pill.origin.y.0 + pill.size.height.0) - (submit.origin.y.0 + submit.size.height.0);
        let right_inset = (pill.origin.x.0 + pill.size.width.0) - (submit.origin.x.0 + submit.size.width.0);
        // 1pt border + 3pt concentric inset = 4pt from outer pill boundary on top, bottom, and right.
        assert!(
            (top_inset - 4.0).abs() < 0.5 && (bottom_inset - 4.0).abs() < 0.5 && (right_inset - 4.0).abs() < 0.5,
            "os={os:?} width={width}: submit ({submit:?}) must sit 4pt inside outer pill ({pill:?}); got T={top_inset}, B={bottom_inset}, R={right_inset}"
        );
    }
}

#[test]
fn screen_and_device_pictures_disable_image_fade_for_android_frame_swaps() {
    use std::sync::{Arc, Mutex};

    use nsh_core::{MountBatch, MountItem, platform::Os};
    use nsh_engine::{App, Engine, EngineConfig, MountSink, Root};

    struct ImageFadeRecorder(Arc<Mutex<Vec<Option<f32>>>>);
    impl MountSink for ImageFadeRecorder {
        fn submit(&self, batch: MountBatch) {
            let mut fades = self.0.lock().unwrap();
            for item in batch.items {
                if let MountItem::Image { options, .. } = item {
                    fades.push(options.fade_ms);
                }
            }
        }
    }

    #[component]
    fn StreamingPicturesBench() -> impl IntoElement {
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        let screen_pics = signal(Pictures::default());
        screen_pics.update(|p| p.arrived("data:image/jpeg;base64,AAAA".into()));
        let device_pics = signal(Pictures::default());
        device_pics.update(|p| p.arrived("data:image/jpeg;base64,BBBB".into()));
        view()
            .w(px(390.0))
            .h(px(800.0))
            .child(screen_picture_with(
                screen_pics,
                || None,
                zoom,
                || ScreenInputMode::Trackpad,
                cursor,
                drag_locked,
                |_| {},
                || false,
            ))
            .child(device_picture_with(device_pics, |_, _| {}, |_, _| {}, |_, _, _| {}))
    }

    let fades = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = EngineConfig::new(App::Rust(Root::of::<StreamingPicturesBench>()));
    cfg.environment.os = Os::Android;
    cfg.viewport = Size::new(Points(390.0), Points(800.0));
    let engine = Engine::start(cfg, || nsh_core::ApproxTextEngine, ImageFadeRecorder(fades.clone())).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    engine.control().flush(move |_| {
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap();

    let recorded = fades.lock().unwrap();
    assert!(recorded.len() >= 2, "expected MountItem::Image for both screen_picture and device_picture: {recorded:?}");
    assert!(
        recorded.iter().all(|fade| *fade == Some(0.0)),
        "live screen/device pictures must set fade_duration(0.0) so Android does not apply its 300ms default fade: {recorded:?}"
    );
}

#[test]
fn trackpad_two_finger_downward_drag_scrolls_down_and_respects_natural_toggle() {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};

    #[component]
    fn TrackpadScrollBench() -> impl IntoElement {
        let log = signal(String::new());
        let natural = signal(false);
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        let pictures = signal(Pictures::default());
        pictures.update(|p| {
            p.arrived("frame".into());
            p.loaded(0, Size::new(Points(400.0), Points(800.0)));
        });
        let geom =
            FrameGeometry { display_w: 1920.0, display_h: 1080.0, pic_x0: 0.0, pic_y0: 0.0, pic_w: 1.0, pic_h: 1.0 };
        crate::app_window().id("tp-scroll").open(true).content(move || {
            let surface = screen_picture_with_options(
                pictures,
                move || Some(geom),
                zoom,
                || ScreenInputMode::Trackpad,
                cursor,
                drag_locked,
                move || natural.get(),
                || 0.0,
                move |action| {
                    if let ScreenAction::Scroll { dy, .. } = action {
                        let tag = if dy > 0.0 { "down" } else { "up" };
                        log.update(|s| {
                            if !s.ends_with(tag) {
                                if !s.is_empty() {
                                    s.push(',');
                                }
                                s.push_str(tag);
                            }
                        });
                    }
                },
                || true,
            )
            .h(px(720.0))
            .test_id("tp-surface");
            view()
                .w(px(400.0))
                .h(px(840.0))
                .child(surface)
                .child(
                    nsh_base::button()
                        .test_id("flip-scroll")
                        .h(px(44.0))
                        .accessibility_label("FlipScroll")
                        .on_press(move || natural.update(|v| *v = !*v))
                        .child(text("FlipScroll")),
                )
                .child(text(move || format!("dir:{}", log.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TrackpadScrollBench>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.viewport = Size::new(Points(400.0), Points(840.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:tp-surface").unwrap();

    // 1. Default Trackpad mode: dragging two fingers downward (320 -> 460) scrolls down (`dy > 0`).
    app.touch(&[
        TouchPointer::new(
            1,
            vec![
                TouchAction::Down { target: "id:tp-surface".into(), position: Some(Point::new(px(160.0), px(320.0))) },
                TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                TouchAction::Move { position: Point::new(px(160.0), px(460.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(100)) },
                TouchAction::Up,
            ],
        ),
        TouchPointer::new(
            2,
            vec![
                TouchAction::Down { target: "id:tp-surface".into(), position: Some(Point::new(px(240.0), px(320.0))) },
                TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                TouchAction::Move { position: Point::new(px(240.0), px(460.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(100)) },
                TouchAction::Up,
            ],
        ),
    ])
    .unwrap();
    app.wait_for("text:dir:down").unwrap();

    // 2. Flipping natural trackpad scroll inverts downward drag to `up` (`dy < 0`).
    app.press("id:flip-scroll").unwrap();
    app.touch(&[
        TouchPointer::new(
            3,
            vec![
                TouchAction::Down { target: "id:tp-surface".into(), position: Some(Point::new(px(160.0), px(320.0))) },
                TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                TouchAction::Move { position: Point::new(px(160.0), px(460.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(100)) },
                TouchAction::Up,
            ],
        ),
        TouchPointer::new(
            4,
            vec![
                TouchAction::Down { target: "id:tp-surface".into(), position: Some(Point::new(px(240.0), px(320.0))) },
                TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                TouchAction::Move { position: Point::new(px(240.0), px(460.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(100)) },
                TouchAction::Up,
            ],
        ),
    ])
    .unwrap();
    app.wait_for("text:dir:down,up").unwrap();
}

#[test]
fn a_cursor_pushed_close_to_an_edge_reaches_it_and_can_leave_it() {
    let whole = (0.0, 1.0);
    assert_eq!(glided(0.5, 0.1, whole, 0.01), 0.6);
    assert_eq!(glided(0.98, 0.012, whole, 0.01), 1.0);
    assert_eq!(glided(0.02, -0.012, whole, 0.01), 0.0);
    // Away from the edge, or along it, nothing pulls it back.
    assert_eq!(glided(1.0, -0.004, whole, 0.01), 0.996);
    assert_eq!(glided(0.996, 0.0, whole, 0.01), 0.996);
    // A cursor left outside a dialog's close-up comes into it.
    assert_eq!(glided(0.1, 0.02, (0.4, 0.6), 0.01), 0.4);
}

#[test]
fn a_tap_under_which_a_dialog_came_up_presses_nothing_and_the_next_lands_at_the_finger() {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};

    #[component]
    fn DialogSurface() -> impl IntoElement {
        let log = signal(String::new());
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        let mode = signal(ScreenInputMode::Trackpad);
        let taps_from = signal(0.0);
        let pictures = signal(Pictures::default());
        pictures.update(|p| {
            p.arrived("frame".into());
            p.loaded(0, Size::new(Points(400.0), Points(800.0)));
        });
        let geom =
            FrameGeometry { display_w: 400.0, display_h: 800.0, pic_x0: 0.0, pic_y0: 0.0, pic_w: 1.0, pic_h: 1.0 };
        crate::app_window().id("dialog-screen").open(true).content(move || {
            let surface = screen_picture_with_options(
                pictures,
                move || Some(geom),
                zoom,
                move || mode.get(),
                cursor,
                drag_locked,
                || false,
                move || taps_from.get(),
                move |action| match action {
                    // The first touch has only just begun when the dialog comes up.
                    ScreenAction::Focus if mode.get_untracked() == ScreenInputMode::Trackpad => {
                        mode.set(ScreenInputMode::Direct);
                        taps_from.set(unix_ms() + 1.0);
                    }
                    ScreenAction::Click { x, clicks, .. } => {
                        let side = if x < 0.4 {
                            "left"
                        } else if x > 0.6 {
                            "right"
                        } else {
                            "cursor"
                        };
                        log.update(|s| s.push_str(&format!("[{side} x{clicks}]")));
                    }
                    ScreenAction::Pointer { phase: PointerPhase::Down, .. } => log.update(|s| s.push_str("[down]")),
                    _ => {}
                },
                || true,
            )
            .test_id("remote-dialog");
            view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("taps:{}", log.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<DialogSurface>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.viewport = Size::new(Points(400.0), Points(840.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:remote-dialog").unwrap();
    for (finger, x) in [(1, 100.0), (2, 300.0)] {
        app.touch(&[TouchPointer::new(
            finger,
            vec![
                TouchAction::Down { target: "id:remote-dialog".into(), position: Some(Point::new(px(x), px(200.0))) },
                TouchAction::Pause { duration: Some(Duration::from_millis(60)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
    }
    app.wait_for("text:taps:[right x1]").unwrap();
}

#[test]
fn a_glide_over_a_dialogs_close_up_is_scaled_to_it_and_stays_in_it() {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};

    #[component]
    fn CloseUpSurface() -> impl IntoElement {
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        let pictures = signal(Pictures::default());
        pictures.update(|p| {
            p.arrived("frame".into());
            p.loaded(0, Size::new(Points(400.0), Points(800.0)));
        });
        let geom =
            FrameGeometry { display_w: 2000.0, display_h: 4000.0, pic_x0: 0.4, pic_y0: 0.4, pic_w: 0.2, pic_h: 0.2 };
        let place = move || {
            let (x, _) = cursor.get();
            if x == 0.5 {
                "start"
            } else if x < 0.599 {
                "inside"
            } else if x <= 0.601 {
                "edge"
            } else {
                "outside"
            }
        };
        crate::app_window().id("close-up").open(true).content(move || {
            let surface = screen_picture_with(
                pictures,
                move || Some(geom),
                zoom,
                || ScreenInputMode::Trackpad,
                cursor,
                drag_locked,
                |_| {},
                || true,
            )
            .test_id("remote-close-up");
            view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("cursor:{}", place())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<CloseUpSurface>());
    config.environment.os = Os::Ios;
    config.environment.idiom = Idiom::Phone;
    config.viewport = Size::new(Points(400.0), Points(840.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:remote-close-up").unwrap();
    let mut glide = |finger, to: f32| {
        app.touch(&[TouchPointer::new(
            finger,
            vec![
                TouchAction::Down {
                    target: "id:remote-close-up".into(),
                    position: Some(Point::new(px(40.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Move { position: Point::new(px(to), px(400.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for(if to < 100.0 { "text:cursor:inside" } else { "text:cursor:edge" }).unwrap();
    };
    glide(1, 80.0);
    glide(2, 360.0);
}

#[test]
fn a_swipe_right_after_a_dialog_is_answered_drags_nothing() {
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};

    fn answered(goes: bool) -> impl IntoElement {
        let log = signal(String::new());
        let zoom = signal(ZoomView::default());
        let cursor = signal((0.5, 0.5));
        let drag_locked = signal(false);
        let taps_from = signal(0.0);
        let pictures = signal(Pictures::default());
        pictures.update(|p| {
            p.arrived("frame".into());
            p.loaded(0, Size::new(Points(400.0), Points(800.0)));
        });
        crate::app_window().id("answered-screen").open(true).content(move || {
            let surface = screen_picture_with_options(
                pictures,
                || None,
                zoom,
                || ScreenInputMode::Trackpad,
                cursor,
                drag_locked,
                || false,
                move || taps_from.get(),
                move |action| match action {
                    ScreenAction::Click { .. } => {
                        log.update(|s| s.push_str("click"));
                        if goes {
                            taps_from.set(unix_ms());
                        }
                    }
                    ScreenAction::Pointer { phase: PointerPhase::Down, .. } => log.update(|s| s.push_str(" drag")),
                    ScreenAction::Pointer { phase: PointerPhase::Move, .. } => {
                        log.update(|s| {
                            if !s.ends_with("glide") {
                                s.push_str(" glide");
                            }
                        });
                    }
                    _ => {}
                },
                || true,
            )
            .test_id("remote-answered");
            view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("did:{}", log.get())))
        })
    }

    #[component]
    fn Stays() -> impl IntoElement {
        answered(false)
    }

    #[component]
    fn Goes() -> impl IntoElement {
        answered(true)
    }

    for (root, did) in [(Root::of::<Stays>(), "text:did:click drag"), (Root::of::<Goes>(), "text:did:click glide")] {
        let mut config = EngineConfig::new(root);
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = Size::new(Points(400.0), Points(840.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:remote-answered").unwrap();
        let down = || TouchAction::Down {
            target: "id:remote-answered".into(),
            position: Some(Point::new(px(100.0), px(400.0))),
        };
        let pause = |ms| TouchAction::Pause { duration: Some(Duration::from_millis(ms)) };
        app.touch(&[TouchPointer::new(
            1,
            vec![
                down(),
                pause(30),
                TouchAction::Up,
                pause(40),
                down(),
                pause(20),
                TouchAction::Move { position: Point::new(px(200.0), px(400.0)) },
                pause(40),
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for(did).unwrap();
    }
}
