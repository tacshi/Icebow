//! Headless UI tests for TV remote spatial navigation, trapping focus scopes, Settings controls,
//! and composer popovers/submenus.

use std::{
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

use nsh_core::{platform::Os, prelude::*};
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;

use crate::{
    keybindings::{Keybindings, KeybindingsConfig, NavMode, Preset},
    plugins::tv_remote::{RemoteButton, RemoteTrigger, TV_REMOTE_PRESET_KEY, TvRemoteConfig, TvRemotePlugin},
};

fn setup_tv_remote_test() -> (Keybindings, TvRemotePlugin) {
    let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
    let remote = TvRemotePlugin::new(kb);
    remote.set_active(true, TvRemoteConfig::default());
    kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
    (kb, remote)
}

#[test]
fn tv_remote_spatial_navigate_reaches_sidebar_chrome_toolbar_composer_and_remembers_focus() {
    use crate::{
        keybindings::{NavHandlers, NavPriority, NavZone, focus_scope},
        ui::NavFocusable,
    };

    static SETTINGS_HITS: AtomicUsize = AtomicUsize::new(0);
    static TERMINAL_HITS: AtomicUsize = AtomicUsize::new(0);
    static AGENT_HITS: AtomicUsize = AtomicUsize::new(0);
    static STAGE_CLOSE_HITS: AtomicUsize = AtomicUsize::new(0);
    SETTINGS_HITS.store(0, Ordering::SeqCst);
    TERMINAL_HITS.store(0, Ordering::SeqCst);
    AGENT_HITS.store(0, Ordering::SeqCst);
    STAGE_CLOSE_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn SpatialChromeHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (kb, remote) = setup_tv_remote_test();
            provide_context(kb);

            let list_index = signal(0_usize);
            let last_activated = signal(SharedString::from("none"));

            kb.nav().set_sidebar_list_enter_handler(move |at_bottom| {
                list_index.set(if at_bottom { 1 } else { 0 });
            });

            // Sidebar list surface (active only while in Sidebar zone with no chrome item focused).
            kb.nav().register_nav(
                NavPriority::Surface,
                move || {
                    kb.nav().mode() == NavMode::Navigate
                        && kb.nav().zone() == NavZone::Sidebar
                        && !kb.nav().has_focused_item()
                },
                NavHandlers {
                    up: Some(Rc::new(move || {
                        if list_index.get_untracked() == 0 {
                            kb.nav().focus_sidebar_chrome(false)
                        } else {
                            list_index.update(|i| *i -= 1);
                            true
                        }
                    })),
                    down: Some(Rc::new(move || {
                        if list_index.get_untracked() >= 1 {
                            kb.nav().focus_sidebar_chrome(true)
                        } else {
                            list_index.update(|i| *i += 1);
                            true
                        }
                    })),
                    right: Some(Rc::new(move || kb.nav().step_zone(1))),
                    ..NavHandlers::default()
                },
            );

            let sidebar = focus_scope(
                NavZone::Sidebar,
                || true,
                false,
                None,
                move || {
                    view()
                        .w(px(180.0))
                        .h(px(400.0))
                        .justify_between()
                        .child(
                            view()
                                .flex_row()
                                .gap_1()
                                .child(
                                    nsh_base::button()
                                        .test_id("sb-toggle")
                                        .h(px(28.0))
                                        .w(px(60.0))
                                        .nav_focus_scoped(NavZone::Sidebar, 0, 10, false, move || {
                                            last_activated.set("sb-toggle".into());
                                            true
                                        })
                                        .child(text("Side")),
                                )
                                .child(
                                    nsh_base::button()
                                        .test_id("sb-glance")
                                        .h(px(28.0))
                                        .w(px(60.0))
                                        .nav_focus_scoped(NavZone::Sidebar, 0, 20, true, move || {
                                            last_activated.set("sb-glance".into());
                                            true
                                        })
                                        .child(text("Glance")),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .gap_1()
                                .child(
                                    nsh_base::button()
                                        .test_id("sb-settings")
                                        .h(px(28.0))
                                        .w(px(70.0))
                                        .nav_focus_scoped(NavZone::Sidebar, 3, 10, true, move || {
                                            SETTINGS_HITS.fetch_add(1, Ordering::SeqCst);
                                            last_activated.set("sb-settings".into());
                                            true
                                        })
                                        .child(text("Settings")),
                                )
                                .child(
                                    nsh_base::button()
                                        .test_id("sb-github")
                                        .h(px(28.0))
                                        .w(px(70.0))
                                        .nav_focus_scoped(NavZone::Sidebar, 3, 20, false, move || {
                                            last_activated.set("sb-github".into());
                                            true
                                        })
                                        .child(text("GitHub")),
                                ),
                        )
                },
            );

            let center = focus_scope(
                NavZone::Session,
                || true,
                false,
                None,
                move || {
                    view()
                        .flex_1()
                        .h(px(400.0))
                        .justify_between()
                        .child(
                            view()
                                .flex_row()
                                .justify_between()
                                .child(
                                    nsh_base::button()
                                        .test_id("tb-back")
                                        .h(px(28.0))
                                        .w(px(60.0))
                                        .nav_focus_scoped(NavZone::Session, 0, 10, false, move || {
                                            last_activated.set("tb-back".into());
                                            true
                                        })
                                        .child(text("Back")),
                                )
                                .child(
                                    nsh_base::button()
                                        .test_id("tb-term")
                                        .h(px(28.0))
                                        .w(px(70.0))
                                        .nav_focus_scoped(NavZone::Session, 0, 600, false, move || {
                                            TERMINAL_HITS.fetch_add(1, Ordering::SeqCst);
                                            last_activated.set("tb-term".into());
                                            true
                                        })
                                        .child(text("Term")),
                                ),
                        )
                        .child(
                            view()
                                .gap_2()
                                .child(
                                    view()
                                        .flex_row()
                                        .justify_between()
                                        .child(
                                            nsh_base::button()
                                                .test_id("cmp-agent")
                                                .h(px(28.0))
                                                .w(px(90.0))
                                                .nav_focus_scoped(NavZone::Session, 1, 200, false, move || {
                                                    AGENT_HITS.fetch_add(1, Ordering::SeqCst);
                                                    last_activated.set("cmp-agent".into());
                                                    true
                                                })
                                                .child(text("Agent")),
                                        )
                                        .child(
                                            nsh_base::button()
                                                .test_id("cmp-send")
                                                .h(px(28.0))
                                                .w(px(60.0))
                                                .nav_focus_scoped(NavZone::Session, 1, 900, false, move || {
                                                    last_activated.set("cmp-send".into());
                                                    true
                                                })
                                                .child(text("Send")),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .justify_between()
                                        .child(
                                            nsh_base::button()
                                                .test_id("cmp-branch")
                                                .h(px(24.0))
                                                .w(px(80.0))
                                                .nav_focus_scoped(NavZone::Session, 2, 30, false, move || {
                                                    last_activated.set("cmp-branch".into());
                                                    true
                                                })
                                                .child(text("Branch")),
                                        )
                                        .child(
                                            nsh_base::button()
                                                .test_id("cmp-pr")
                                                .h(px(24.0))
                                                .w(px(70.0))
                                                .nav_focus_scoped(NavZone::Session, 2, 400, true, move || {
                                                    last_activated.set("cmp-pr".into());
                                                    true
                                                })
                                                .child(text("PR")),
                                        ),
                                ),
                        )
                },
            );

            let stage = focus_scope(
                NavZone::Stage,
                || true,
                false,
                None,
                move || {
                    view().w(px(140.0)).h(px(400.0)).child(
                        nsh_base::button()
                            .test_id("stage-close")
                            .h(px(28.0))
                            .w(px(70.0))
                            .nav_focus_scoped(NavZone::Stage, 0, 900, false, move || {
                                STAGE_CLOSE_HITS.fetch_add(1, Ordering::SeqCst);
                                last_activated.set("stage-close".into());
                                true
                            })
                            .child(text("Close")),
                    )
                },
            );

            let send_trig = |id: &'static str, trig: RemoteTrigger| {
                nsh_base::button()
                    .test_id(id)
                    .on_press(move || {
                        remote.handle_trigger(trig, false);
                    })
                    .child(text(id))
            };

            view()
                .w_full()
                .h_full()
                .child(view().flex_row().gap_2().child(sidebar).child(center).child(stage))
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(
                            nsh_base::button()
                                .test_id("toggle-nav")
                                .on_press(move || {
                                    kb.nav().toggle_navigate();
                                })
                                .child(text("ToggleNav")),
                        )
                        .child(send_trig("r-up", RemoteTrigger::tap(RemoteButton::Up)))
                        .child(send_trig("r-down", RemoteTrigger::tap(RemoteButton::Down)))
                        .child(send_trig("r-left", RemoteTrigger::tap(RemoteButton::Left)))
                        .child(send_trig("r-right", RemoteTrigger::tap(RemoteButton::Right)))
                        .child(send_trig("r-ok", RemoteTrigger::tap(RemoteButton::Ok)))
                        .child(send_trig("r-back", RemoteTrigger::tap(RemoteButton::Back))),
                )
                .child(text(move || {
                    format!(
                        "mode:{} zone:{} item:{} list:{} act:{}",
                        kb.nav().mode().label(),
                        kb.nav().zone().label(),
                        kb.nav().has_focused_item(),
                        list_index.get(),
                        last_activated.get()
                    )
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SpatialChromeHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(760.0), Points(520.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:toggle-nav").unwrap();

    // 1. Enter Navigate -> starts in Sidebar list (item:false).
    app.press("id:toggle-nav").unwrap();
    app.wait_for("text:mode:Navigate zone:Sidebar item:false list:0 act:none").unwrap();

    // 2. Up at top of Sidebar list jumps to Sidebar Header (Glance); Up again wraps to Sidebar Footer (Settings)!
    app.press("id:r-up").unwrap();
    app.wait_for("text:mode:Navigate zone:Sidebar item:true list:0 act:none").unwrap();
    app.press("id:r-up").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(SETTINGS_HITS.load(Ordering::SeqCst), 1);
    app.wait_for("text:mode:Navigate zone:Sidebar item:true list:0 act:sb-settings").unwrap();

    // 3. Up from Footer returns to bottom of Sidebar list (list:1, item:false).
    app.press("id:r-up").unwrap();
    app.wait_for("text:mode:Navigate zone:Sidebar item:false list:1 act:sb-settings").unwrap();

    // 4. Right from Sidebar list hops to Center Pane (focusing preferred PR chip).
    // Up -> Composer Send; Left -> Composer Agent; OK activates Agent!
    app.press("id:r-right").unwrap();
    app.wait_for("text:mode:Navigate zone:Pane item:true list:1 act:sb-settings").unwrap();
    app.press("id:r-up").unwrap();
    app.press("id:r-left").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(AGENT_HITS.load(Ordering::SeqCst), 1);
    app.wait_for("text:mode:Navigate zone:Pane item:true list:1 act:cmp-agent").unwrap();

    // 5. Up -> Top Toolbar Back; Right -> Top Toolbar Term; OK activates Term!
    app.press("id:r-up").unwrap();
    app.press("id:r-right").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(TERMINAL_HITS.load(Ordering::SeqCst), 1);
    app.wait_for("text:mode:Navigate zone:Pane item:true list:1 act:tb-term").unwrap();

    // 6. Exit Navigate with Back, then re-enter via toggle_remote_navigate -> focus memory restores Term!
    app.press("id:r-back").unwrap();
    app.wait_for("text:mode:Session zone:Pane item:false list:1 act:tb-term").unwrap();
    app.press("id:toggle-nav").unwrap();
    app.wait_for("text:mode:Navigate zone:Pane item:true list:1 act:tb-term").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(TERMINAL_HITS.load(Ordering::SeqCst), 2);

    // 7. Right off rightmost Top Toolbar button crosses into Stage and activates Close!
    app.press("id:r-right").unwrap();
    app.wait_for("text:mode:Navigate zone:Stage item:true list:1 act:tb-term").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(STAGE_CLOSE_HITS.load(Ordering::SeqCst), 1);
}

#[test]
fn tv_remote_trapping_focus_scope_captures_dpad_and_restores_trigger_focus_on_dismiss() {
    use crate::{
        keybindings::{KeysOf, NavZone, focus_scope},
        ui::NavFocusable,
    };

    static OPTION_TWO_HITS: AtomicUsize = AtomicUsize::new(0);
    static TRIGGER_HITS: AtomicUsize = AtomicUsize::new(0);
    OPTION_TWO_HITS.store(0, Ordering::SeqCst);
    TRIGGER_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn TrappingScopeHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (kb, remote) = setup_tv_remote_test();
            provide_context(kb);

            let popover_open = signal(false);
            let chosen = signal(SharedString::from("none"));

            // The sessions lose their shortcuts while a modal/popover is open.
            effect(move || {
                kb.set_keys_of(if popover_open.get() { KeysOf::Nobody } else { KeysOf::Sessions });
            });

            let base = focus_scope(
                NavZone::Session,
                || true,
                false,
                None,
                move || {
                    view().flex_row().gap_2().child(
                        nsh_base::button()
                            .test_id("open-picker")
                            .h(px(28.0))
                            .w(px(90.0))
                            .nav_focus_scoped(NavZone::Session, 0, 10, true, move || {
                                TRIGGER_HITS.fetch_add(1, Ordering::SeqCst);
                                popover_open.set(true);
                                true
                            })
                            .child(text("Picker")),
                    )
                },
            );

            let modal = focus_scope(
                NavZone::Session,
                move || popover_open.get(),
                true,
                Some(Rc::new(move || {
                    popover_open.set(false);
                    true
                })),
                move || {
                    view()
                        .gap_1()
                        .child(
                            nsh_base::button()
                                .test_id("opt-1")
                                .h(px(28.0))
                                .w(px(120.0))
                                .nav_focus_scoped(NavZone::Session, 0, 0, true, move || {
                                    chosen.set("opt-1".into());
                                    popover_open.set(false);
                                    true
                                })
                                .child(text("Option 1")),
                        )
                        .child(
                            nsh_base::button()
                                .test_id("opt-2")
                                .h(px(28.0))
                                .w(px(120.0))
                                .nav_focus_scoped(NavZone::Session, 1, 0, false, move || {
                                    OPTION_TWO_HITS.fetch_add(1, Ordering::SeqCst);
                                    chosen.set("opt-2".into());
                                    popover_open.set(false);
                                    true
                                })
                                .child(text("Option 2")),
                        )
                },
            );

            let send_trig = |id: &'static str, trig: RemoteTrigger| {
                nsh_base::button()
                    .test_id(id)
                    .on_press(move || {
                        remote.handle_trigger(trig, false);
                    })
                    .child(text(id))
            };

            view()
                .gap_2()
                .child(base)
                .child(modal)
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(
                            nsh_base::button()
                                .test_id("focus-pane")
                                .on_press(move || kb.nav().focus_zone(NavZone::Session))
                                .child(text("FocusPane")),
                        )
                        .child(send_trig("r-down", RemoteTrigger::tap(RemoteButton::Down)))
                        .child(send_trig("r-left", RemoteTrigger::tap(RemoteButton::Left)))
                        .child(send_trig("r-ok", RemoteTrigger::tap(RemoteButton::Ok)))
                        .child(send_trig("r-back", RemoteTrigger::tap(RemoteButton::Back))),
                )
                .child(text(move || {
                    format!("open:{} zone:{} chosen:{}", popover_open.get(), kb.nav().zone().label(), chosen.get())
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TrappingScopeHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(560.0), Points(400.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:focus-pane").unwrap();

    // Focus Pane -> OK opens trapping scope even though the sessions are covered.
    app.press("id:focus-pane").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(TRIGGER_HITS.load(Ordering::SeqCst), 1);
    app.wait_for("text:open:true zone:Pane chosen:none").unwrap();

    // Left stays trapped inside the modal (does NOT step to Sidebar).
    app.press("id:r-left").unwrap();
    app.wait_for("text:open:true zone:Pane chosen:none").unwrap();

    // Back dismisses the trapping scope and restores focus onto the Picker trigger.
    app.press("id:r-back").unwrap();
    app.wait_for("text:open:false zone:Pane chosen:none").unwrap();

    // Pressing OK again re-opens the Picker (proving focus restored to the trigger!), then Down + OK picks Option 2.
    app.press("id:r-ok").unwrap();
    assert_eq!(TRIGGER_HITS.load(Ordering::SeqCst), 2);
    app.wait_for("text:open:true zone:Pane chosen:none").unwrap();
    app.press("id:r-down").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(OPTION_TWO_HITS.load(Ordering::SeqCst), 1);
    app.wait_for("text:open:false zone:Pane chosen:opt-2").unwrap();
}

#[test]
fn tv_remote_navigate_drives_settings_tabs_toggles_segmented_and_nested_pick_dropdown() {
    use std::sync::Mutex;

    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    use crate::{
        keybindings::{NavZone, focus_scope},
        ui::{
            HostStatus, Icon, NavFocusable, Part, Pick, PickStyle, SegmentedStyle, pick, segmented, setting,
            settings_frame, toggle,
        },
    };

    enum RemoteCmd {
        FocusZone(NavZone),
        Trigger(RemoteTrigger),
    }

    static REMOTE_TX: Mutex<Option<UnboundedSender<RemoteCmd>>> = Mutex::new(None);

    #[component]
    fn SettingsRemoteHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (kb, remote) = setup_tv_remote_test();
            provide_context(kb);

            let settings_open = signal(false);
            let shown_part = signal("general");
            let keep_awake = signal(false);
            let theme_mode = signal("system");
            let editor = signal(SharedString::from("cursor"));
            let seq = signal(0_usize);
            let card_motion = motion();
            let backdrop_motion = motion();

            let (tx, mut rx) = unbounded_channel::<RemoteCmd>();
            *REMOTE_TX.lock().unwrap() = Some(tx);
            drop(spawn(async move {
                while let Some(cmd) = rx.recv().await {
                    match cmd {
                        RemoteCmd::FocusZone(zone) => kb.nav().focus_zone(zone),
                        RemoteCmd::Trigger(trig) => {
                            remote.handle_trigger(trig, false);
                        }
                    }
                    seq.update(|n| *n += 1);
                }
            }));

            let base = focus_scope(
                NavZone::Session,
                move || !settings_open.get(),
                false,
                None,
                move || {
                    view().child(
                        nsh_base::button()
                            .test_id("open-settings-trigger")
                            .h(px(28.0))
                            .w(px(90.0))
                            .nav_focus_scoped(NavZone::Session, 0, 10, true, move || {
                                settings_open.set(true);
                                true
                            })
                            .child(text("Open Settings")),
                    )
                },
            );

            let settings_modal = when(
                move || settings_open.get(),
                move || {
                    focus_scope(
                        NavZone::Session,
                        move || settings_open.get(),
                        true,
                        Some(Rc::new(move || {
                            settings_open.set(false);
                            true
                        })),
                        move || {
                            let parts = vec![
                                Part { key: "general", name: "General", glyph: Icon::Sliders, under: None, holds: "" },
                                Part {
                                    key: "appearance",
                                    name: "Appearance",
                                    glyph: Icon::Contrast,
                                    under: None,
                                    holds: "",
                                },
                            ];
                            let body = dynamic(move || {
                                if shown_part.get() == "appearance" {
                                    untracked(move || {
                                        view()
                                            .gap_3()
                                            .child(setting(
                                                "Keep awake",
                                                "",
                                                toggle(
                                                    "Keep awake",
                                                    move || keep_awake.get(),
                                                    move |v| keep_awake.set(v),
                                                ),
                                                false,
                                            ))
                                            .child(setting(
                                                "Theme",
                                                "",
                                                segmented(
                                                    "Theme",
                                                    SegmentedStyle::Standard,
                                                    vec![("system", None, "System"), ("dark", None, "Dark")],
                                                    move || theme_mode.get(),
                                                    move |v| theme_mode.set(v),
                                                ),
                                                false,
                                            ))
                                            .child(setting(
                                                "Editor",
                                                "",
                                                pick(
                                                    PickStyle::Standard,
                                                    || SharedString::from("Editor"),
                                                    || {
                                                        vec![
                                                            Pick {
                                                                key: "cursor".into(),
                                                                name: "Cursor".into(),
                                                                about: "".into(),
                                                            },
                                                            Pick {
                                                                key: "zed".into(),
                                                                name: "Zed".into(),
                                                                about: "".into(),
                                                            },
                                                        ]
                                                    },
                                                    move || editor.get(),
                                                    || false,
                                                    move |k| editor.set(k.clone()),
                                                ),
                                                false,
                                            ))
                                            .into_element()
                                    })
                                } else {
                                    untracked(|| view().child(text("GeneralBody")).into_element())
                                }
                            });
                            settings_frame(
                                parts,
                                move || shown_part.get(),
                                move |p| shown_part.set(p),
                                move || settings_open.set(false),
                                || HostStatus { name: "Mac".into(), detail: "Running".into(), online: true },
                                || {},
                                &card_motion,
                                &backdrop_motion,
                                move || settings_open.get(),
                                body,
                            )
                        },
                    )
                },
            );

            view()
                .relative()
                .w_full()
                .h_full()
                .child(base)
                .child(settings_modal)
                .child(text(move || format!("seq:{}", seq.get())))
                .child(text(move || {
                    format!(
                        "open:{} part:{} awake:{} theme:{} editor:{} trap:{}",
                        settings_open.get(),
                        shown_part.get(),
                        keep_awake.get(),
                        theme_mode.get(),
                        editor.get(),
                        kb.nav().has_active_trap_scope()
                    )
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SettingsRemoteHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(980.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:seq:0").unwrap();

    let mut sent = 0_usize;
    let mut send = |app: &mut Headless, cmd: RemoteCmd| {
        sent += 1;
        REMOTE_TX.lock().unwrap().as_ref().unwrap().send(cmd).unwrap();
        app.wait_for(&format!("text:seq:{sent}")).unwrap();
    };

    // 1. Focus Open Settings trigger -> OK opens Settings and traps focus on the active General tab.
    send(&mut app, RemoteCmd::FocusZone(NavZone::Session));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:open:true part:general awake:false theme:system editor:cursor trap:true").unwrap();

    // 2. Down + OK switches section to Appearance.
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:open:true part:appearance awake:false theme:system editor:cursor trap:true").unwrap();

    // 3. Up returns to General tab, Right crosses horizontally into Keep awake toggle; OK flips it!
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Up)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Right)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:open:true part:appearance awake:true theme:system editor:cursor trap:true").unwrap();

    // 4. Down reaches Theme segmented bar, Right selects Dark, OK applies Dark!
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Right)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:open:true part:appearance awake:true theme:dark editor:cursor trap:true").unwrap();

    // 5. Down reaches Editor pick dropdown -> OK opens nested trapping dropdown -> Down + OK selects Zed!
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:Zed").unwrap();
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:open:true part:appearance awake:true theme:dark editor:zed trap:true").unwrap();

    // 6. Back closes Settings and restores focus to the workspace trigger.
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Back)));
    app.wait_for("text:open:false part:appearance awake:true theme:dark editor:zed trap:false").unwrap();
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:open:true part:appearance awake:true theme:dark editor:zed trap:true").unwrap();
}

#[test]
fn tv_remote_navigate_drives_composer_branch_menu_and_submenu_back_navigation() {
    use std::sync::Mutex;

    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    use crate::{
        keybindings::{NavZone, focus_scope},
        ui::{BranchChoice, BranchMenu},
    };

    enum RemoteCmd {
        FocusZone(NavZone),
        Trigger(RemoteTrigger),
    }

    static REMOTE_TX: Mutex<Option<UnboundedSender<RemoteCmd>>> = Mutex::new(None);

    #[component]
    fn BranchMenuRemoteHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (kb, remote) = setup_tv_remote_test();
            provide_context(kb);

            let picked = signal(SharedString::from("here"));
            let seq = signal(0_usize);

            let (tx, mut rx) = unbounded_channel::<RemoteCmd>();
            *REMOTE_TX.lock().unwrap() = Some(tx);
            drop(spawn(async move {
                while let Some(cmd) = rx.recv().await {
                    match cmd {
                        RemoteCmd::FocusZone(zone) => kb.nav().focus_zone(zone),
                        RemoteCmd::Trigger(trig) => {
                            remote.handle_trigger(trig, false);
                        }
                    }
                    seq.update(|n| *n += 1);
                }
            }));

            let branch = focus_scope(
                NavZone::Session,
                || true,
                false,
                None,
                move || {
                    BranchMenu {
                        ways: move || {
                            vec![
                                BranchChoice {
                                    key: "here".into(),
                                    title: "Here, on main".into(),
                                    about: "Work directly".into(),
                                    chosen: picked.get() == "here",
                                    enabled: true,
                                },
                                BranchChoice {
                                    key: "trunk".into(),
                                    title: "New branch".into(),
                                    about: "In a worktree".into(),
                                    chosen: picked.get() == "trunk",
                                    enabled: true,
                                },
                            ]
                        },
                        others: || {
                            vec![BranchChoice {
                                key: "feat/remote".into(),
                                title: "feat/remote".into(),
                                about: "Existing branch".into(),
                                chosen: false,
                                enabled: true,
                            }]
                        },
                        on_take: move |k: &SharedString| picked.set(k.clone()),
                        on_open: || {},
                    }
                    .build(move || picked.get(), || SharedString::from("Branch"))
                },
            );

            view()
                .w_full()
                .h_full()
                .justify_end()
                .gap_2()
                .p_4()
                .child(branch)
                .child(text(move || format!("seq:{}", seq.get())))
                .child(text(move || format!("picked:{} trap:{}", picked.get(), kb.nav().has_active_trap_scope())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<BranchMenuRemoteHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:seq:0").unwrap();

    let mut sent = 0_usize;
    let mut send = |app: &mut Headless, cmd: RemoteCmd| {
        sent += 1;
        REMOTE_TX.lock().unwrap().as_ref().unwrap().send(cmd).unwrap();
        app.wait_for(&format!("text:seq:{sent}")).unwrap();
    };

    // 1. Focus branch chip -> OK opens BranchMenu popover; preferred choice is "Here, on main".
    send(&mut app, RemoteCmd::FocusZone(NavZone::Session));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:Where the work goes").unwrap();

    // 2. Down x2 -> "Carry on a branch..." -> OK opens submenu; Back steps back to top menu without closing!
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:feat/remote").unwrap();
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Back)));
    app.wait_for("text:Where the work goes").unwrap();

    // 3. Down -> "New branch" -> OK selects "trunk" and closes popover!
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:picked:trunk trap:false").unwrap();
}

#[test]
fn tv_remote_navigate_drives_stage_surface_controls_pickers_open_in_and_surface_switching() {
    use std::sync::Mutex;

    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    use crate::{
        keybindings::{NavZone, focus_scope},
        ui::{NavFocusable, Pick, PickStyle, SegmentedStyle, open_in, pick, segmented},
    };

    enum RemoteCmd {
        FocusZone(NavZone),
        Trigger(RemoteTrigger),
    }

    static REMOTE_TX: Mutex<Option<UnboundedSender<RemoteCmd>>> = Mutex::new(None);

    #[component]
    fn StagePanelsRemoteHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (kb, remote) = setup_tv_remote_test();
            provide_context(kb);

            let active_tab = signal("changes");
            let diff_scope = signal("all");
            let chosen_file = signal(SharedString::from("src/a.rs"));
            let opened_in = signal(SharedString::from("none"));
            let preview_reloads = signal(0_usize);
            let seq = signal(0_usize);

            let (tx, mut rx) = unbounded_channel::<RemoteCmd>();
            *REMOTE_TX.lock().unwrap() = Some(tx);
            drop(spawn(async move {
                while let Some(cmd) = rx.recv().await {
                    match cmd {
                        RemoteCmd::FocusZone(zone) => kb.nav().focus_zone(zone),
                        RemoteCmd::Trigger(trig) => {
                            remote.handle_trigger(trig, false);
                        }
                    }
                    seq.update(|n| *n += 1);
                }
            }));

            let switcher = view()
                .flex_row()
                .gap_2()
                .child(
                    nsh_base::button()
                        .h(px(28.0))
                        .w(px(90.0))
                        .nav_focus_scoped(NavZone::Stage, 0, 10, true, move || {
                            active_tab.set("changes");
                            true
                        })
                        .child(text("ChangesTab")),
                )
                .child(
                    nsh_base::button()
                        .h(px(28.0))
                        .w(px(90.0))
                        .nav_focus_scoped(NavZone::Stage, 0, 20, false, move || {
                            active_tab.set("preview");
                            true
                        })
                        .child(text("PreviewTab")),
                );

            let changes_pane = focus_scope(
                NavZone::Stage,
                move || active_tab.get() == "changes",
                false,
                None,
                move || {
                    view()
                        .gap_2()
                        .style_when(move || active_tab.get() != "changes", |s| s.hidden())
                        .child(
                            view()
                                .flex_row()
                                .gap_2()
                                .child(segmented(
                                    "Diff scope",
                                    SegmentedStyle::Standard,
                                    vec![("all", None, "All turns"), ("turn", None, "One turn")],
                                    move || diff_scope.get(),
                                    move |v| diff_scope.set(v),
                                ))
                                .child(open_in(
                                    || vec![("cursor".into(), "Cursor".into()), ("zed".into(), "Zed".into())],
                                    || Some("cursor".into()),
                                    move |k: &SharedString| opened_in.set(k.clone()),
                                )),
                        )
                        .child(pick(
                            PickStyle::Quiet,
                            || "File".into(),
                            || {
                                vec![
                                    Pick { key: "src/a.rs".into(), name: "a.rs".into(), about: "".into() },
                                    Pick { key: "src/b.rs".into(), name: "b.rs".into(), about: "".into() },
                                ]
                            },
                            move || chosen_file.get(),
                            || false,
                            move |k: &SharedString| chosen_file.set(k.clone()),
                        ))
                },
            );

            let preview_pane = focus_scope(
                NavZone::Stage,
                move || active_tab.get() == "preview",
                false,
                None,
                move || {
                    view().gap_2().style_when(move || active_tab.get() != "preview", |s| s.hidden()).child(
                        nsh_base::button()
                            .h(px(28.0))
                            .w(px(110.0))
                            .nav_focus_scoped(NavZone::Stage, 1, 10, false, move || {
                                preview_reloads.update(|n| *n += 1);
                                true
                            })
                            .child(text("ReloadPreview")),
                    )
                },
            );

            view()
                .w_full()
                .h_full()
                .p_4()
                .gap_3()
                .child(switcher)
                .child(changes_pane)
                .child(preview_pane)
                .child(text(move || format!("seq:{}", seq.get())))
                .child(text(move || {
                    format!(
                        "tab:{} scope:{} file:{} open:{} reloads:{} zone:{} trap:{}",
                        active_tab.get(),
                        diff_scope.get(),
                        chosen_file.get(),
                        opened_in.get(),
                        preview_reloads.get(),
                        kb.nav().zone().label(),
                        kb.nav().has_active_trap_scope(),
                    )
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<StagePanelsRemoteHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(720.0), Points(520.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:seq:0").unwrap();

    let mut sent = 0_usize;
    let mut send = |app: &mut Headless, cmd: RemoteCmd| {
        sent += 1;
        REMOTE_TX.lock().unwrap().as_ref().unwrap().send(cmd).unwrap();
        app.wait_for(&format!("text:seq:{sent}")).unwrap();
    };

    // 1. Focus Stage (lands on ChangesTab), step Down into segmented Diff scope -> Right -> OK selects "turn".
    send(&mut app, RemoteCmd::FocusZone(NavZone::Stage));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Right)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:tab:changes scope:turn file:src/a.rs open:none reloads:0 zone:Stage trap:false").unwrap();

    // 2. Step Right onto Open in Cursor main button -> OK fires "cursor"; step Right onto dropdown chevron ->
    //    OK traps in Stage popover -> Down -> OK picks "zed" and restores focus to Stage!
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Right)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:tab:changes scope:turn file:src/a.rs open:cursor reloads:0 zone:Stage trap:false").unwrap();
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Right)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:Zed").unwrap();
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:tab:changes scope:turn file:src/a.rs open:zed reloads:0 zone:Stage trap:false").unwrap();

    // 3. Step Down onto File pick() -> OK opens trapping dropdown in Stage -> Down -> OK picks "src/b.rs".
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:b.rs").unwrap();
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:tab:changes scope:turn file:src/b.rs open:zed reloads:0 zone:Stage trap:false").unwrap();

    // 4. Step Up x2 back to switcher -> Right onto PreviewTab -> OK switches surface -> Down -> OK reloads Preview!
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Up)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Up)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Right)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:tab:preview scope:turn file:src/b.rs open:zed reloads:0 zone:Stage trap:false").unwrap();
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Down)));
    send(&mut app, RemoteCmd::Trigger(RemoteTrigger::tap(RemoteButton::Ok)));
    app.wait_for("text:tab:preview scope:turn file:src/b.rs open:zed reloads:1 zone:Stage trap:false").unwrap();
}

#[test]
fn tv_remote_navigate_focuses_and_toggles_docked_todos_card() {
    use icebow_proto::{Todo, TodoState};

    use crate::{
        keybindings::{NavZone, focus_scope},
        ui::{NavFocusable, todos_card},
    };

    #[component]
    fn TodosNavHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (kb, remote) = setup_tv_remote_test();
            provide_context(kb);

            let todos = || {
                vec![
                    Todo { text: "Verify baseline tests".into(), state: TodoState::Going },
                    Todo { text: "Ship release notes".into(), state: TodoState::Waiting },
                ]
            };

            let pane = focus_scope(
                NavZone::Session,
                || true,
                false,
                None,
                move || {
                    view().w(px(460.0)).gap_2().child(todos_card(todos, true, true)).child(
                        nsh_base::button()
                            .test_id("cmp-send")
                            .h(px(30.0))
                            .w(px(90.0))
                            .nav_focus_scoped(NavZone::Session, 1, 900, true, || true)
                            .child(text("Send")),
                    )
                },
            );

            let send_trig = |id: &'static str, trig: RemoteTrigger| {
                nsh_base::button()
                    .test_id(id)
                    .on_press(move || {
                        remote.handle_trigger(trig, false);
                    })
                    .child(text(id))
            };

            view().w_full().h_full().p_4().gap_2().child(pane).child(
                view()
                    .flex_row()
                    .gap_1()
                    .child(
                        nsh_base::button()
                            .test_id("focus-pane")
                            .on_press(move || kb.nav().focus_zone(NavZone::Session))
                            .child(text("FocusPane")),
                    )
                    .child(send_trig("r-up", RemoteTrigger::tap(RemoteButton::Up)))
                    .child(send_trig("r-ok", RemoteTrigger::tap(RemoteButton::Ok))),
            )
        })
    }

    let mut config = EngineConfig::new(Root::of::<TodosNavHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(560.0), Points(420.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:Verify baseline tests").unwrap();

    // Enter Navigate in Session pane (lands on preferred Send button), step Up onto docked
    // todos_card, press OK to expand and reveal the waiting todo row.
    app.press("id:focus-pane").unwrap();
    app.press("id:r-up").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:Ship release notes").unwrap();

    // Pressing OK again collapses the docked To-dos card back down.
    app.press("id:r-ok").unwrap();
    app.wait_for("text:0 of 2").unwrap();
}

#[test]
fn tv_remote_navigate_reaches_sidebar_row_1_tabs_between_header_and_list() {
    use crate::{
        keybindings::{NavHandlers, NavPriority, NavZone, focus_scope},
        ui::NavFocusable,
    };

    #[component]
    fn SidebarRow1Harness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (kb, remote) = setup_tv_remote_test();
            provide_context(kb);

            let tab = signal("sessions");
            let list_index = signal(0_usize);
            let last_act = signal(SharedString::from("none"));

            kb.nav().set_sidebar_list_enter_handler(move |at_bottom| {
                list_index.set(if at_bottom { 1 } else { 0 });
            });

            kb.nav().register_nav(
                NavPriority::Surface,
                move || {
                    kb.nav().mode() == NavMode::Navigate
                        && kb.nav().zone() == NavZone::Sidebar
                        && !kb.nav().has_focused_item()
                },
                NavHandlers {
                    up: Some(Rc::new(move || {
                        if list_index.get_untracked() == 0 {
                            kb.nav().focus_sidebar_chrome(false)
                        } else {
                            list_index.update(|i| *i -= 1);
                            true
                        }
                    })),
                    down: Some(Rc::new(move || {
                        if list_index.get_untracked() >= 1 {
                            kb.nav().focus_sidebar_chrome(true)
                        } else {
                            list_index.update(|i| *i += 1);
                            true
                        }
                    })),
                    ..NavHandlers::default()
                },
            );

            let sidebar = focus_scope(
                NavZone::Sidebar,
                || true,
                false,
                None,
                move || {
                    view()
                        .w(px(200.0))
                        .gap_2()
                        .child(
                            nsh_base::button()
                                .h(px(28.0))
                                .w(px(80.0))
                                .nav_focus_scoped(NavZone::Sidebar, 0, 10, false, move || {
                                    last_act.set("header".into());
                                    true
                                })
                                .child(text("Header")),
                        )
                        .child(
                            view()
                                .flex_row()
                                .gap_1()
                                .child(
                                    nsh_base::button()
                                        .h(px(28.0))
                                        .w(px(80.0))
                                        .nav_focus_scoped(NavZone::Sidebar, 1, 10, true, move || {
                                            tab.set("sessions");
                                            last_act.set("sessions-tab".into());
                                            true
                                        })
                                        .child(text("Sessions")),
                                )
                                .child(
                                    nsh_base::button()
                                        .h(px(28.0))
                                        .w(px(80.0))
                                        .nav_focus_scoped(NavZone::Sidebar, 1, 20, false, move || {
                                            tab.set("rex");
                                            last_act.set("rex-tab".into());
                                            true
                                        })
                                        .child(text("Rex")),
                                ),
                        )
                        .child(
                            nsh_base::button()
                                .h(px(28.0))
                                .w(px(80.0))
                                .nav_focus_scoped(NavZone::Sidebar, 30, 10, false, move || {
                                    last_act.set("settings".into());
                                    true
                                })
                                .child(text("Settings")),
                        )
                },
            );

            let send_trig = |id: &'static str, trig: RemoteTrigger| {
                nsh_base::button()
                    .test_id(id)
                    .on_press(move || {
                        remote.handle_trigger(trig, false);
                    })
                    .child(text(id))
            };

            view()
                .w_full()
                .h_full()
                .p_3()
                .gap_2()
                .child(sidebar)
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(
                            nsh_base::button()
                                .test_id("toggle-nav")
                                .on_press(move || {
                                    kb.nav().toggle_navigate();
                                })
                                .child(text("ToggleNav")),
                        )
                        .child(send_trig("r-up", RemoteTrigger::tap(RemoteButton::Up)))
                        .child(send_trig("r-down", RemoteTrigger::tap(RemoteButton::Down)))
                        .child(send_trig("r-right", RemoteTrigger::tap(RemoteButton::Right)))
                        .child(send_trig("r-ok", RemoteTrigger::tap(RemoteButton::Ok))),
                )
                .child(text(move || {
                    format!(
                        "tab:{} item:{} list:{} act:{}",
                        tab.get(),
                        kb.nav().has_focused_item(),
                        list_index.get(),
                        last_act.get()
                    )
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SidebarRow1Harness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(480.0), Points(400.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:toggle-nav").unwrap();

    // Enter Navigate -> starts in Sidebar list (item:false, list:0).
    app.press("id:toggle-nav").unwrap();
    app.wait_for("text:tab:sessions item:false list:0 act:none").unwrap();

    // Up from top of list lands on row 1 (`Sessions` tab); Right -> OK activates `Rex` tab.
    app.press("id:r-up").unwrap();
    app.wait_for("text:tab:sessions item:true list:0 act:none").unwrap();
    app.press("id:r-right").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:tab:rex item:true list:0 act:rex-tab").unwrap();

    // Up from row 1 reaches row 0 (`Header`); Down returns to row 1, and Down again enters the list!
    app.press("id:r-up").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:tab:rex item:true list:0 act:header").unwrap();

    app.press("id:r-down").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:tab:sessions item:true list:0 act:sessions-tab").unwrap();

    app.press("id:r-down").unwrap();
    app.wait_for("text:tab:sessions item:false list:0 act:sessions-tab").unwrap();
}

#[test]
fn tv_remote_navigate_drives_settings_plugins_right_pane_and_nested_scopes() {
    use crate::{
        keybindings::{NavZone, focus_scope},
        ui::{NavFocusable, SegmentedStyle, Size as BtnSize, Variant, button, plugin_install_bar, segmented, toggle},
    };

    #[component]
    fn SettingsPluginsHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let (kb, remote) = setup_tv_remote_test();
            provide_context(kb);
            kb.nav().toggle_navigate();

            let open = signal(true);
            let scope = signal("local");
            let install_path = signal(String::from("github:example/plugin"));
            let plugin_enabled = signal(true);
            let last_action = signal(SharedString::from("none"));

            let sheet = focus_scope(
                NavZone::Session,
                move || open.get(),
                true,
                Some(Rc::new(move || {
                    open.set(false);
                    true
                })),
                move || {
                    view()
                        .w(px(640.0))
                        .flex_row()
                        .gap_4()
                        .child(
                            // Left tab rail
                            view().w(px(140.0)).gap_1().child(
                                nsh_base::button()
                                    .h(px(30.0))
                                    .w_full()
                                    .nav_focus_in_trap(0, 10, true, move || {
                                        last_action.set("tab-plugins".into());
                                        true
                                    })
                                    .child(text("Plugins")),
                            ),
                        )
                        .child(
                            // Right pane: mirrors Settings -> Plugins controls + nested non-trapping scope
                            view()
                                .flex_1()
                                .gap_2()
                                .child(segmented(
                                    "Plugin scope",
                                    SegmentedStyle::Standard,
                                    vec![("local", None, "This Mac"), ("remote", None, "Remote")],
                                    move || scope.get(),
                                    move |v| {
                                        scope.set(v);
                                        last_action.set(format!("scope:{v}").into());
                                    },
                                ))
                                .child(button(Variant::Primary, BtnSize::Md, "New plugin chat").nav_focus_in_scope(
                                    1,
                                    100,
                                    false,
                                    move || {
                                        last_action.set("new-chat".into());
                                        true
                                    },
                                ))
                                .child(focus_scope(
                                    NavZone::Session,
                                    move || scope.get() == "remote",
                                    false,
                                    None,
                                    move || {
                                        plugin_install_bar(
                                            install_path,
                                            "Path",
                                            move || last_action.set("install".into()),
                                            Some(Box::new(move || last_action.set("browse".into()))),
                                        )
                                    },
                                ))
                                .child(
                                    view()
                                        .flex_row()
                                        .gap_2()
                                        .child(button(Variant::Default, BtnSize::Sm, "Open Stage").nav_focus_in_scope(
                                            3,
                                            100,
                                            false,
                                            move || {
                                                last_action.set("open-stage".into());
                                                true
                                            },
                                        ))
                                        .child(toggle(
                                            "Plugin enabled",
                                            move || plugin_enabled.get(),
                                            move |v| {
                                                plugin_enabled.set(v);
                                                last_action.set(format!("enabled:{v}").into());
                                            },
                                        )),
                                ),
                        )
                },
            );

            let send_trig = |id: &'static str, trig: RemoteTrigger| {
                nsh_base::button()
                    .test_id(id)
                    .on_press(move || {
                        remote.handle_trigger(trig, false);
                    })
                    .child(text(id))
            };

            view()
                .w_full()
                .h_full()
                .p_3()
                .gap_2()
                .child(sheet)
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(send_trig("r-left", RemoteTrigger::tap(RemoteButton::Left)))
                        .child(send_trig("r-right", RemoteTrigger::tap(RemoteButton::Right)))
                        .child(send_trig("r-down", RemoteTrigger::tap(RemoteButton::Down)))
                        .child(send_trig("r-ok", RemoteTrigger::tap(RemoteButton::Ok)))
                        .child(send_trig("r-back", RemoteTrigger::tap(RemoteButton::Back))),
                )
                .child(text(move || {
                    format!(
                        "open:{} scope:{} enabled:{} act:{} trap:{}",
                        open.get(),
                        scope.get(),
                        plugin_enabled.get(),
                        last_action.get(),
                        kb.nav().has_active_trap_scope(),
                    )
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SettingsPluginsHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(720.0), Points(460.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:open:true scope:local enabled:true act:none trap:true").unwrap();

    // Start focused on left `Plugins` tab; Right moves into `This Mac`, Right -> OK selects `Remote`.
    app.press("id:r-right").unwrap();
    app.press("id:r-right").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:open:true scope:remote enabled:true act:scope:remote trap:true").unwrap();

    // Down -> OK hits `New plugin chat`.
    app.press("id:r-down").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:open:true scope:remote enabled:true act:new-chat trap:true").unwrap();

    // Down -> OK hits `Browse…` inside the nested non-trapping `focus_scope`, proving nested scopes
    // stay inside Settings' enclosing trap!
    app.press("id:r-down").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:open:true scope:remote enabled:true act:browse trap:true").unwrap();

    // Right -> OK hits `Install`.
    app.press("id:r-right").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:open:true scope:remote enabled:true act:install trap:true").unwrap();

    // Down from `Install` (right side) lands on the horizontally-nearest control (`toggle`);
    // OK toggles the plugin switch off, then Left -> OK hits `Open Stage`.
    app.press("id:r-down").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:open:true scope:remote enabled:false act:enabled:false trap:true").unwrap();

    app.press("id:r-left").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:open:true scope:remote enabled:false act:open-stage trap:true").unwrap();

    // Back dismisses Settings cleanly.
    app.press("id:r-back").unwrap();
    app.wait_for("text:open:false scope:remote enabled:false act:open-stage trap:false").unwrap();
}
