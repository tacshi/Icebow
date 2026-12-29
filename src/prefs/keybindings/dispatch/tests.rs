use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use nsh_core::platform::Os;
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;

use super::*;

#[test]
fn card_target_respects_priority_arrival_guard_and_overlay_suppression() {
    static ALLOW_COUNT: AtomicUsize = AtomicUsize::new(0);
    static OFFER_COUNT: AtomicUsize = AtomicUsize::new(0);
    static DISMISS_COUNT: AtomicUsize = AtomicUsize::new(0);
    ALLOW_COUNT.store(0, Ordering::SeqCst);
    OFFER_COUNT.store(0, Ordering::SeqCst);
    DISMISS_COUNT.store(0, Ordering::SeqCst);

    #[component]
    fn DispatchHarness() -> impl IntoElement {
        let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
        cfg.add_binding(ActionId::CardReject, Binding::key("escape"), Os::Windows, false, &[]);
        let kb = Keybindings::in_memory(cfg);
        provide_context(kb);

        kb.register_action(ActionId::NavDismiss, || {
            DISMISS_COUNT.fetch_add(1, Ordering::SeqCst);
            true
        });

        let offer_id = kb.register_card(
            CardPriority::Offer,
            CardHandlers {
                primary: Some(Rc::new(|| {
                    OFFER_COUNT.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                ..CardHandlers::default()
            },
        );
        let req_id = kb.register_card(
            CardPriority::Request,
            CardHandlers {
                primary: Some(Rc::new(|| {
                    ALLOW_COUNT.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                reject: Some(Rc::new(|| {
                    ALLOW_COUNT.fetch_add(10, Ordering::SeqCst);
                    true
                })),
                ..CardHandlers::default()
            },
        );

        assert_eq!(kb.active_card_id(), Some(req_id), "Request outranks Offer");
        assert!(!kb.is_active_card(offer_id));

        assert!(kb.dispatch_keystroke("y"));
        assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 1);
        assert_eq!(OFFER_COUNT.load(Ordering::SeqCst), 0);

        kb.set_keys_of(KeysOf::Nobody);
        assert!(kb.dispatch_keystroke("escape"));
        assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 1);
        assert_eq!(DISMISS_COUNT.load(Ordering::SeqCst), 1);

        kb.set_keys_of(KeysOf::Sessions);
        assert!(kb.dispatch_keystroke("escape"));
        assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 11);

        assert!(kb.dispatch_action(ActionId::CardNextCard));
        assert_eq!(kb.active_card_id(), Some(offer_id));
        assert!(kb.dispatch_keystroke("y"));
        assert_eq!(OFFER_COUNT.load(Ordering::SeqCst), 1);

        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }

    let mut config = EngineConfig::new(Root::of::<DispatchHarness>());
    config.environment.os = Os::Windows;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
}

#[test]
fn arrival_guard_blocks_immediate_commit_on_newly_mounted_card() {
    let hit = Arc::new(AtomicUsize::new(0));
    let hit_check = hit.clone();

    #[component]
    fn GuardHarness() -> impl IntoElement {
        let cfg = KeybindingsConfig { arrival_guard_ms: 5_000, ..KeybindingsConfig::default() };
        let kb = Keybindings::in_memory(cfg);
        let called = Arc::new(AtomicUsize::new(0));
        let c1 = called.clone();
        let c2 = called.clone();
        kb.register_card(
            CardPriority::Request,
            CardHandlers {
                primary: Some(Rc::new(move || {
                    c1.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                inspect: Some(Rc::new(move || {
                    c2.fetch_add(10, Ordering::SeqCst);
                    true
                })),
                ..CardHandlers::default()
            },
        );
        assert!(!kb.dispatch_action(ActionId::CardPrimary));
        assert!(kb.dispatch_action(ActionId::CardInspect));
        assert_eq!(called.load(Ordering::SeqCst), 10);
        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }

    let mut config = EngineConfig::new(Root::of::<GuardHarness>());
    config.environment.os = Os::Windows;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
    assert_eq!(hit_check.load(Ordering::SeqCst), 0);
}

#[test]
fn ios_hardware_keyboard_dispatches_cmd_t_and_cmd_d() -> Result<(), String> {
    static NEW_TAB_HITS: AtomicUsize = AtomicUsize::new(0);
    static CLOSE_HITS: AtomicUsize = AtomicUsize::new(0);
    static SPLIT_RIGHT_HITS: AtomicUsize = AtomicUsize::new(0);
    static SPLIT_DOWN_HITS: AtomicUsize = AtomicUsize::new(0);
    static DESKTOP_ONLY_HITS: AtomicUsize = AtomicUsize::new(0);
    NEW_TAB_HITS.store(0, Ordering::SeqCst);
    CLOSE_HITS.store(0, Ordering::SeqCst);
    SPLIT_RIGHT_HITS.store(0, Ordering::SeqCst);
    SPLIT_DOWN_HITS.store(0, Ordering::SeqCst);
    DESKTOP_ONLY_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn IpadKeyboardHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        provide_context(kb);
        kb.register_action(ActionId::TerminalNewTab, || {
            NEW_TAB_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        kb.register_action_when(
            ActionId::CloseFocused,
            || true,
            || {
                CLOSE_HITS.fetch_add(1, Ordering::SeqCst);
                true
            },
        );
        kb.register_action(ActionId::StageSplitTerminal, || {
            SPLIT_RIGHT_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        kb.register_action(ActionId::StageSplitTerminalDown, || {
            SPLIT_DOWN_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        kb.register_action(ActionId::NavPaletteSessions, || {
            DESKTOP_ONLY_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        view().flex_1().child(kb.keyboard_host()).child(nsh_base::input().test_id("ipad-term-input"))
    }

    let mut config = EngineConfig::new(Root::of::<IpadKeyboardHarness>());
    config.environment.os = Os::Ios;
    config.viewport = Size::new(Points(1180.0), Points(820.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:ipad-term-input")?;

    // Focus the input (simulating focused terminal hidden input on iPad) and send Cmd+T/W/D.
    app.type_text("id:ipad-term-input", "ls")?;
    app.press_key("cmd+t")?;
    app.press_key("cmd+w")?;
    app.press_key("cmd+d")?;
    app.press_key("cmd+shift+d")?;
    app.press_key("cmd+k")?;

    assert_eq!(NEW_TAB_HITS.load(Ordering::SeqCst), 1, "Cmd+T should open a new tab on iPad");
    assert_eq!(CLOSE_HITS.load(Ordering::SeqCst), 1, "Cmd+W should close the focused pane on iPad");
    assert_eq!(SPLIT_RIGHT_HITS.load(Ordering::SeqCst), 1, "Cmd+D should split right on iPad");
    assert_eq!(SPLIT_DOWN_HITS.load(Ordering::SeqCst), 1, "Cmd+Shift+D should split down on iPad");
    assert_eq!(DESKTOP_ONLY_HITS.load(Ordering::SeqCst), 0, "desktop-only shortcuts stay unbound on iPad");
    Ok(())
}

#[test]
fn cmd_w_only_captures_while_conditional_handler_is_active_and_falls_through_otherwise() -> Result<(), String> {
    static PANE_CLOSES: AtomicUsize = AtomicUsize::new(0);
    static WINDOW_FALLTHROUGH: AtomicUsize = AtomicUsize::new(0);
    PANE_CLOSES.store(0, Ordering::SeqCst);
    WINDOW_FALLTHROUGH.store(0, Ordering::SeqCst);

    #[component]
    fn CmdWHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        provide_context(kb);

        let pane_focused = signal(false);
        let overlay_open = signal(false);
        let remote_screen = signal(false);

        effect(move || kb.set_keys_of(if overlay_open.get() { KeysOf::Nobody } else { KeysOf::Sessions }));
        effect(move || kb.set_remote_screen_capturing(remote_screen.get()));

        // Outer fallback listener simulates the focused OS window receiving Cmd+W whenever
        // Keybindings leaves Cmd+W unbound.
        on_key_with(
            "mod+w",
            KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() },
            move |_| {
                WINDOW_FALLTHROUGH.fetch_add(1, Ordering::SeqCst);
            },
        );

        kb.register_action_when(
            ActionId::CloseFocused,
            move || pane_focused.get(),
            move || {
                if pane_focused.get_untracked() {
                    PANE_CLOSES.fetch_add(1, Ordering::SeqCst);
                    true
                } else {
                    false
                }
            },
        );

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(kb.keyboard_host())
                .child(
                    nsh_base::button()
                        .test_id("focus-pane")
                        .on_press(move || pane_focused.set(true))
                        .child(text("Focus")),
                )
                .child(
                    nsh_base::button()
                        .test_id("blur-pane")
                        .on_press(move || pane_focused.set(false))
                        .child(text("Blur")),
                )
                .child(
                    nsh_base::button()
                        .test_id("toggle-overlay")
                        .on_press(move || overlay_open.update(|v| *v = !*v))
                        .child(text("Overlay")),
                )
                .child(
                    nsh_base::button()
                        .test_id("toggle-remote")
                        .on_press(move || remote_screen.update(|v| *v = !*v))
                        .child(text("Remote")),
                )
        })
    }

    let mut config = EngineConfig::new(Root::of::<CmdWHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:focus-pane")?;

    // 1. Unfocused: Cmd+W must fall through to the focused OS window.
    app.press_key("cmd+w")?;
    assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 0);
    assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 1);

    // 2. Pane focused: Cmd+W is captured by the focused pane, never closing the window.
    app.press("id:focus-pane")?;
    app.press_key("cmd+w")?;
    assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 1);
    assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 1);

    // 3. Modal overlay open over focused pane: Cmd+W is not hijacked by the background pane.
    app.press("id:toggle-overlay")?;
    app.press_key("cmd+w")?;
    assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 1);
    assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 2);
    app.press("id:toggle-overlay")?;

    // 4. Remote screen capturing: Cmd+W stays on the local window rather than closing a pane.
    app.press("id:toggle-remote")?;
    app.press_key("cmd+w")?;
    assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 1);
    assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 3);
    app.press("id:toggle-remote")?;

    // 5. Blurring the pane releases Cmd+W back to the focused window.
    app.press("id:blur-pane")?;
    app.press_key("cmd+w")?;
    assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 1);
    assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 4);
    Ok(())
}

#[test]
fn terminal_shortcuts_reach_focused_terminal_even_when_card_is_active() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    static SENT: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    static PRIMARY: AtomicUsize = AtomicUsize::new(0);
    static SECONDARY: AtomicUsize = AtomicUsize::new(0);
    static REJECT: AtomicUsize = AtomicUsize::new(0);
    static FALLTHROUGH_ALT_BS: AtomicUsize = AtomicUsize::new(0);
    SENT.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap().clear();
    PRIMARY.store(0, Ordering::SeqCst);
    SECONDARY.store(0, Ordering::SeqCst);
    REJECT.store(0, Ordering::SeqCst);
    FALLTHROUGH_ALT_BS.store(0, Ordering::SeqCst);

    #[component]
    fn TerminalShortcutHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        provide_context(kb);

        // Simulates a focused text input receiving Option+Delete when no card captures it.
        on_key_with("alt+backspace", KeyOptions { when: When::Always, ..KeyOptions::default() }, move |_| {
            FALLTHROUGH_ALT_BS.fetch_add(1, Ordering::SeqCst);
        });

        let show_card = signal(true);
        let term_ref = element_ref();
        kb.track_terminal_focus(term_ref);

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(kb.keyboard_host())
                .child(dynamic(move || {
                    show_card.get().then(|| {
                        kb.register_card(
                            CardPriority::Request,
                            CardHandlers {
                                primary: Some(Rc::new(|| {
                                    PRIMARY.fetch_add(1, Ordering::SeqCst);
                                    true
                                })),
                                secondary: Some(Rc::new(|| {
                                    SECONDARY.fetch_add(1, Ordering::SeqCst);
                                    true
                                })),
                                reject: Some(Rc::new(|| {
                                    REJECT.fetch_add(1, Ordering::SeqCst);
                                    true
                                })),
                                ..CardHandlers::default()
                            },
                        );
                        text("card")
                    })
                }))
                .child(nsh_base::input().test_id("composer").h(px(32.0)))
                .child(
                    nsh_base::button().test_id("hide-card").on_press(move || show_card.set(false)).child(text("Hide")),
                )
                .child(view().element_ref(&term_ref).flex_1().child(
                    nsh_base::terminal().test_id("term").flex_1().on_data(move |data: &SharedString| {
                        SENT.get().unwrap().lock().unwrap().push(data.to_string());
                    }),
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TerminalShortcutHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:term")?;

    // Focus the terminal while an active card is mounted: all terminal shortcuts must reach it.
    app.press("id:term")?;
    let cases = [
        ("alt+backspace", "\x1b\x7f"),
        ("alt+delete", "\x1bd"),
        ("alt+enter", "\x1b\r"),
        ("shift+alt+enter", "\x1b\r"),
        ("shift+enter", "\x1b\r"),
        ("cmd+backspace", "\x15"),
        ("cmd+delete", "\x0b"),
        ("cmd+left", "\x01"),
        ("cmd+right", "\x05"),
        ("alt+tab", "\x1b\t"),
        ("shift+alt+tab", "\x1b\x1b[Z"),
        ("shift+backspace", "\x7f"),
        ("ctrl+backspace", "\x08"),
        ("ctrl+alt+backspace", "\x1b\x08"),
        ("ctrl+space", "\x00"),
        ("ctrl+shift+2", "\x00"),
        ("ctrl+[", "\x1b"),
        ("ctrl+\\", "\x1c"),
        ("ctrl+]", "\x1d"),
        ("ctrl+6", "\x1e"),
        ("ctrl+shift+6", "\x1e"),
        ("ctrl+-", "\x1f"),
        ("ctrl+shift+-", "\x1f"),
        ("ctrl+/", "\x1f"),
        ("ctrl+shift+/", "\x7f"),
        ("insert", "\x1b[2~"),
        ("shift+insert", "\x1b[2;2~"),
    ];
    for (key, expected) in cases {
        SENT.get().unwrap().lock().unwrap().clear();
        app.press_key(key)?;
        let got = SENT.get().unwrap().lock().unwrap().join("");
        assert_eq!(got, expected, "expected {key} to send {expected:?}, got {got:?}");
    }
    assert_eq!(PRIMARY.load(Ordering::SeqCst), 0);
    assert_eq!(SECONDARY.load(Ordering::SeqCst), 0);
    assert_eq!(REJECT.load(Ordering::SeqCst), 0);

    // Moving focus to the composer while the card is active restores card chords.
    app.type_text("id:composer", "hi")?;
    app.press_key("alt+enter")?;
    app.press_key("alt+shift+enter")?;
    app.press_key("alt+backspace")?;
    assert_eq!(PRIMARY.load(Ordering::SeqCst), 1);
    assert_eq!(SECONDARY.load(Ordering::SeqCst), 1);
    assert_eq!(REJECT.load(Ordering::SeqCst), 1);

    // Once the card is gone, Option+Delete is no longer captured by Keybindings.
    app.press("id:hide-card")?;
    app.type_text("id:composer", "!")?;
    app.press_key("alt+backspace")?;
    assert_eq!(REJECT.load(Ordering::SeqCst), 1);
    assert_eq!(FALLTHROUGH_ALT_BS.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn non_apple_alt_arrows_reach_focused_terminal_instead_of_nav_history() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    static SENT: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    static BACK: AtomicUsize = AtomicUsize::new(0);
    static FORWARD: AtomicUsize = AtomicUsize::new(0);
    SENT.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap().clear();
    BACK.store(0, Ordering::SeqCst);
    FORWARD.store(0, Ordering::SeqCst);

    #[component]
    fn LinuxAltArrowHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        provide_context(kb);
        kb.register_action(ActionId::NavBack, || {
            BACK.fetch_add(1, Ordering::SeqCst);
            true
        });
        kb.register_action(ActionId::NavForward, || {
            FORWARD.fetch_add(1, Ordering::SeqCst);
            true
        });

        let term_ref = element_ref();
        kb.track_terminal_focus(term_ref);

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().child(kb.keyboard_host()).child(nsh_base::input().test_id("composer").h(px(32.0))).child(
                view().element_ref(&term_ref).flex_1().child(nsh_base::terminal().test_id("term").flex_1().on_data(
                    move |data: &SharedString| {
                        SENT.get().unwrap().lock().unwrap().push(data.to_string());
                    },
                )),
            )
        })
    }

    let mut config = EngineConfig::new(Root::of::<LinuxAltArrowHarness>());
    config.environment.os = Os::Linux;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:term")?;

    app.press("id:term")?;
    app.press_key("alt+left")?;
    app.press_key("alt+right")?;
    // Off Apple, `mod+[` / `mod+]` are Ctrl+[ / Ctrl+], which the terminal sends as ESC / GS.
    app.press_key("ctrl+[")?;
    app.press_key("ctrl+]")?;
    assert_eq!(SENT.get().unwrap().lock().unwrap().join(""), "\x1bb\x1bf\x1b\x1d");
    assert_eq!(BACK.load(Ordering::SeqCst), 0);
    assert_eq!(FORWARD.load(Ordering::SeqCst), 0);

    app.type_text("id:composer", "hi")?;
    app.press_key("alt+left")?;
    app.press_key("alt+right")?;
    assert_eq!(BACK.load(Ordering::SeqCst), 1);
    assert_eq!(FORWARD.load(Ordering::SeqCst), 1);
    app.press_key("ctrl+[")?;
    app.press_key("ctrl+]")?;
    assert_eq!(BACK.load(Ordering::SeqCst), 2);
    assert_eq!(FORWARD.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn option_cmd_arrows_move_between_panes_on_mac_and_ipad_and_yield_when_no_terminal_takes_them() -> Result<(), String> {
    use std::sync::Mutex;

    static MOVES: Mutex<Vec<&str>> = Mutex::new(Vec::new());
    static FALLTHROUGH: AtomicUsize = AtomicUsize::new(0);

    #[component]
    fn PaneFocusHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        provide_context(kb);
        let takes_keys = signal(true);
        // Simulates a focused file editor, where Cmd+Option+Up adds a caret.
        on_key_with("cmd+alt+up", KeyOptions { when: When::Always, ..KeyOptions::default() }, move |_| {
            FALLTHROUGH.fetch_add(1, Ordering::SeqCst);
        });
        for (action, name) in [
            (ActionId::TerminalFocusLeft, "left"),
            (ActionId::TerminalFocusRight, "right"),
            (ActionId::TerminalFocusUp, "up"),
            (ActionId::TerminalFocusDown, "down"),
        ] {
            kb.register_action_when(
                action,
                move || takes_keys.get(),
                move || {
                    MOVES.lock().unwrap().push(name);
                    true
                },
            );
        }
        let content =
            move || {
                view().flex_1().child(kb.keyboard_host()).child(nsh_base::input().test_id("term-input")).child(
                    nsh_base::button().test_id("yield").on_press(move || takes_keys.set(false)).child(text("Yield")),
                )
            };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(content).into_element()
        } else {
            content().into_element()
        }
    }

    for os in [Os::MacOs, Os::Ios] {
        MOVES.lock().unwrap().clear();
        FALLTHROUGH.store(0, Ordering::SeqCst);
        let mut config = EngineConfig::new(Root::of::<PaneFocusHarness>());
        config.environment.os = os;
        config.viewport = Size::new(Points(1180.0), Points(820.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:term-input")?;
        app.type_text("id:term-input", "ls")?;
        for key in ["cmd+alt+left", "cmd+alt+right", "cmd+alt+up", "cmd+alt+down", "ctrl+shift+left"] {
            app.press_key(key)?;
        }
        assert_eq!(*MOVES.lock().unwrap(), ["left", "right", "up", "down", "left"], "on {os:?}");
        assert_eq!(FALLTHROUGH.load(Ordering::SeqCst), 0, "on {os:?}");

        app.press("id:yield")?;
        app.press_key("cmd+alt+up")?;
        assert_eq!(MOVES.lock().unwrap().len(), 5, "on {os:?}");
        assert_eq!(FALLTHROUGH.load(Ordering::SeqCst), 1, "on {os:?}");
    }
    Ok(())
}

#[test]
fn an_overlay_on_top_answers_its_own_shortcuts_and_none_of_the_sessions_beneath() {
    static UNDER: AtomicUsize = AtomicUsize::new(0);
    static OVER: AtomicUsize = AtomicUsize::new(0);
    static STEPS: AtomicUsize = AtomicUsize::new(0);

    fn counted(count: &'static AtomicUsize) -> CardHandlers {
        let choose: Rc<dyn Fn() -> bool> = Rc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            true
        });
        CardHandlers { choices: vec![choose], ..CardHandlers::default() }
    }

    #[component]
    fn OverlayHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        let pressed = |key: &str| {
            let _ = kb.dispatch_keystroke(key);
            [&UNDER, &OVER, &STEPS].map(|count| count.swap(0, Ordering::SeqCst))
        };
        // The session's card outranks the overlay's, which must not matter.
        kb.register_card(CardPriority::PlanSurface, counted(&UNDER));
        assert_eq!(pressed("1"), [1, 0, 0]);

        let (_overlay, ()) = nsh_core::element::create_root(|| {
            OverlayKeys::provide();
            kb.register_card(CardPriority::Offer, counted(&OVER));
            kb.register_action(ActionId::GitHubNext, || {
                STEPS.fetch_add(1, Ordering::SeqCst);
                true
            });
        });
        kb.set_keys_of(KeysOf::Overlay);
        assert_eq!(pressed("1"), [0, 1, 0]);
        assert_eq!(pressed("j"), [0, 0, 1]);

        // Something over the overlay has both wait.
        kb.set_keys_of(KeysOf::Nobody);
        assert_eq!(pressed("1"), [0, 0, 0]);
        assert_eq!(pressed("j"), [0, 0, 0]);

        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }
    let mut config = EngineConfig::new(Root::of::<OverlayHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(600.0), Points(400.0));
    drop(Headless::start(config).unwrap());
}

#[test]
fn trapping_focus_scope_suspends_cards_behind_it_until_closed() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    static OUTER_HITS: AtomicUsize = AtomicUsize::new(0);
    static PANEL_HITS: AtomicUsize = AtomicUsize::new(0);
    OUTER_HITS.store(0, Ordering::SeqCst);
    PANEL_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn TrapScopeCardHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        provide_context(kb);
        let browser_open = signal(false);
        let menu_open = signal(false);
        let outer_id = kb.register_card(
            CardPriority::PlanSurface,
            CardHandlers {
                primary: Some(Rc::new(|| {
                    OUTER_HITS.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                ..CardHandlers::default()
            },
        );
        let panel_id = signal(None::<u64>);

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .child(kb.keyboard_host())
                .child(text(move || {
                    format!(
                        "outer_active:{}:panel_active:{}",
                        kb.is_active_card(outer_id),
                        panel_id.get().is_some_and(|id| kb.is_active_card(id))
                    )
                }))
                .child(
                    nsh_base::button()
                        .test_id("toggle-browser")
                        .on_press(move || browser_open.update(|v| *v = !*v))
                        .child(text("Browser")),
                )
                .child(
                    nsh_base::button()
                        .test_id("toggle-menu")
                        .on_press(move || menu_open.update(|v| *v = !*v))
                        .child(text("Menu")),
                )
                .child(focus_scope(
                    NavZone::Session,
                    move || browser_open.get(),
                    true,
                    None,
                    move || {
                        let id = kb.register_card(
                            CardPriority::PlanSurface,
                            CardHandlers {
                                primary: Some(Rc::new(|| {
                                    PANEL_HITS.fetch_add(1, Ordering::SeqCst);
                                    true
                                })),
                                ..CardHandlers::default()
                            },
                        );
                        panel_id.set(Some(id));
                        view().child(focus_scope(NavZone::Session, move || menu_open.get(), true, None, view))
                    },
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TrapScopeCardHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(600.0), Points(400.0));
    let mut app = Headless::start(config).unwrap();

    // No trap open: the outer card is active.
    app.wait_for("text:outer_active:false:panel_active:true").unwrap();
    app.press_key("y").unwrap();
    assert_eq!((OUTER_HITS.load(Ordering::SeqCst), PANEL_HITS.load(Ordering::SeqCst)), (0, 1));

    // Opening the enclosing browser trap keeps its own card active while suspending outer cards.
    app.press("id:toggle-browser").unwrap();
    app.wait_for("text:outer_active:false:panel_active:true").unwrap();
    app.press_key("y").unwrap();
    assert_eq!((OUTER_HITS.load(Ordering::SeqCst), PANEL_HITS.load(Ordering::SeqCst)), (0, 2));

    // Opening a deeper menu trap suspends the panel card behind it.
    app.press("id:toggle-menu").unwrap();
    app.wait_for("text:outer_active:false:panel_active:false").unwrap();
    app.press_key("y").unwrap();
    app.press_key("alt+enter").unwrap();
    assert_eq!((OUTER_HITS.load(Ordering::SeqCst), PANEL_HITS.load(Ordering::SeqCst)), (0, 2));

    // Closing the menu trap immediately restores the panel card.
    app.press("id:toggle-menu").unwrap();
    app.wait_for("text:outer_active:false:panel_active:true").unwrap();
    app.press_key("y").unwrap();
    assert_eq!((OUTER_HITS.load(Ordering::SeqCst), PANEL_HITS.load(Ordering::SeqCst)), (0, 3));
}
