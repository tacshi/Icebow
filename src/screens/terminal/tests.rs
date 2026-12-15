use super::*;

fn shell(folder: &str, ended: Option<u32>) -> Shell {
    Shell {
        id: TerminalId("t1".into()),
        title: "zsh".into(),
        folder: folder.into(),
        session: None,
        ended,
        cols: 80,
        rows: 24,
        agent: false,
        command: None,
        dev_server: None,
        program_status: None,
    }
}

#[test]
fn a_tab_is_named_by_its_folder_and_says_how_many_panes_more_and_when_it_ended() {
    assert_eq!(tab_title(Some(&shell("/Users/ada/storefront/", None)), 1), "storefront");
    assert_eq!(tab_title(Some(&shell(r"C:\Users\ada\receipts", None)), 3), "receipts +2");
    assert_eq!(tab_title(Some(&shell("/Users/ada/notes", Some(0))), 1), "notes (ended)");
    assert_eq!(tab_title(None, 1), "Starting\u{2026}");
    let agent = Shell { agent: true, title: "Agent".into(), ..shell("/Users/ada/storefront", None) };
    assert_eq!(tab_title(Some(&agent), 1), "Agent \u{b7} storefront");
    let run = |command: &str, ended| Shell { command: Some(command.into()), ..shell("/Users/ada/notes", ended) };
    assert_eq!(tab_title(Some(&run("rm -rf /tmp/old", Some(0))), 1), "rm -rf /tmp/old (ended)");
    let long = run("cargo test --workspace --all-features", None);
    assert_eq!(tab_title(Some(&long), 1), "cargo test --workspace --al\u{2026}");
    assert_eq!(tab_title(Some(&run("cd app\nnpm test", None)), 1), "cd app\u{2026}");
    let dev = Shell {
        dev_server: Some(alton_proto::DevServer { name: Some("web".into()), port: Some(5173), url: None }),
        command: Some("npm run dev".into()),
        ..shell("/Users/ada/storefront", None)
    };
    assert_eq!(tab_title(Some(&dev), 1), "web \u{b7} :5173");
}

#[test]
fn multiple_tabs_in_the_same_folder_get_distinct_labels_while_custom_labels_stick() {
    let entries = vec![
        (None, "Alton".into(), 1, false),
        (None, "Alton".into(), 2, false),
        (Some("Server".into()), "Alton".into(), 1, false),
        (None, "Leaflet".into(), 1, true),
    ];
    assert_eq!(disambiguate_titles(&entries), vec!["Alton 1", "Alton 2 +1", "Server", "Leaflet (ended)"]);
}

#[test]
fn surface_badge_reflects_highest_osc7501_program_status() {
    let with_status = |state: Option<&str>| Shell {
        program_status: state.map(|s| ProgramStatus { state: s.into(), kind: None, detail: None }),
        ..shell("/Users/ada/Alton", None)
    };
    assert_eq!(surface_badge_for(&[]), None);
    assert_eq!(surface_badge_for(&[with_status(None)]), Some(SurfaceBadge::Count(1)));
    assert_eq!(surface_badge_for(&[with_status(Some("done"))]), Some(SurfaceBadge::Count(1)));
    assert_eq!(surface_badge_for(&[with_status(None), with_status(Some("working"))]), Some(SurfaceBadge::Live));
    assert_eq!(
        surface_badge_for(&[with_status(Some("working")), with_status(Some("error"))]),
        Some(SurfaceBadge::Attention)
    );
    assert_eq!(
        surface_badge_for(&[with_status(Some("working")), with_status(Some("blocked"))]),
        Some(SurfaceBadge::Attention)
    );
}

#[test]
fn terminal_quote_text_trims_blank_edges_and_keeps_multiline_indentation() {
    assert_eq!(terminal_quote_text("   \n\t\n  "), "");
    assert_eq!(terminal_quote_text("  error[E0499]  "), "error[E0499]");
    assert_eq!(
        terminal_quote_text("\n  257 |   add_action(\"Open\");   \n      |   ----------   \n\n"),
        "  257 |   add_action(\"Open\");\n      |   ----------"
    );
}

#[test]
fn terminal_screen_command_click_opens_links_on_apple_and_ctrl_click_on_windows()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Mutex, OnceLock};

    use nsh_base::TerminalApi;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    fn hits() -> &'static Mutex<Vec<String>> {
        static HITS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
        HITS.get_or_init(|| Mutex::new(Vec::new()))
    }

    #[component]
    fn TerminalLinkBench() -> impl IntoElement {
        emulators();
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let term = component_ref::<nsh_base::Terminal>();
            // Mirrors `shell_view` inside a positioned Stage pane: offset from window origin
            // and wrapped in `.selectable(true)` for selection quoting.
            view().pl(px(120.0)).pt(px(40.0)).w(px(640.0)).h(px(200.0)).child(
                view().flex_1().min_h(px(0.0)).selectable(true).test_id("shell-link-pane").child(
                    screen()
                        .component_ref(&term)
                        .on_resize(move |_: &TerminalEvent| {
                            let api = term.api::<TerminalApi>().unwrap();
                            api.write_bytes(
                                b"1. Open this link in your browser\r\n   \x1b[34mhttps://auth.openai.com/codex/device\x1b[0m",
                            );
                        })
                        .on_command_click(move |event: &TerminalEvent| {
                            if let TerminalEvent::CommandClick(line, offset) = event
                                && let Some(url) = terminal_url_at(line, *offset as usize)
                            {
                                hits().lock().unwrap().push(url.to_owned());
                            }
                        }),
                ),
            )
        })
    }

    // macOS: Cmd+hover underlines only the URL; Cmd+click opens it; plain/Ctrl hover & click do not.
    hits().lock().unwrap().clear();
    let mut mac_cfg = EngineConfig::new(Root::of::<TerminalLinkBench>());
    mac_cfg.environment.os = Os::MacOs;
    mac_cfg.viewport = Size::new(Points(800.0), Points(300.0));
    let mut mac = Headless::start(mac_cfg).map_err(|e| e.to_string())?;
    let link = "text:/codex\\/device/";
    let plain = "text:/Open this link/";
    let underline = "id:terminal-link-underline";
    mac.wait_for(link)?;
    mac.hover(link)?;
    assert_eq!(mac.screen().count(underline)?, 0, "plain hover should not underline");
    mac.hold_keys("cmd", true)?;
    mac.hover(link)?;
    assert_eq!(mac.screen().count(underline)?, 1, "Cmd+hover over URL should underline");
    let bar = mac.screen().layout(underline)?.ok_or("missing link underline")?.bounds;
    assert!(bar.size.width.0 > 100.0, "underline should span URL width: {bar:?}");
    assert!((bar.size.height.0 - 1.0).abs() < 0.1, "underline should be 1pt tall: {bar:?}");
    mac.press(link)?;
    mac.hover(plain)?;
    assert_eq!(mac.screen().count(underline)?, 0, "Cmd+hover over plain text should clear underline");
    mac.press(plain)?;
    mac.hover(link)?;
    assert_eq!(mac.screen().count(underline)?, 1);
    mac.hold_keys("cmd", false)?;
    mac.hover(link)?;
    assert_eq!(mac.screen().count(underline)?, 0, "releasing Cmd should clear underline");
    mac.press(link)?;
    mac.hold_keys("ctrl", true)?;
    mac.hover(link)?;
    assert_eq!(mac.screen().count(underline)?, 0, "Ctrl+hover on macOS should not underline");
    mac.press(link)?;
    mac.hold_keys("ctrl", false)?;
    assert_eq!(hits().lock().unwrap().as_slice(), ["https://auth.openai.com/codex/device"]);

    // Windows: Ctrl+hover underlines and Ctrl+click opens the URL; plain hover/click do not.
    hits().lock().unwrap().clear();
    let mut win_cfg = EngineConfig::new(Root::of::<TerminalLinkBench>());
    win_cfg.environment.os = Os::Windows;
    win_cfg.viewport = Size::new(Points(800.0), Points(300.0));
    let mut win = Headless::start(win_cfg).map_err(|e| e.to_string())?;
    win.wait_for(link)?;
    win.hover(link)?;
    assert_eq!(win.screen().count(underline)?, 0);
    win.hold_keys("ctrl", true)?;
    win.hover(link)?;
    assert_eq!(win.screen().count(underline)?, 1, "Ctrl+hover on Windows should underline");
    win.press(link)?;
    win.hold_keys("ctrl", false)?;
    win.hover(link)?;
    assert_eq!(win.screen().count(underline)?, 0, "releasing Ctrl on Windows should clear underline");
    win.press(link)?;
    assert_eq!(hits().lock().unwrap().as_slice(), ["https://auth.openai.com/codex/device"]);
    Ok(())
}

#[test]
fn waiting_tab_name_and_state_reflect_connectivity_and_fallback() {
    use alton_client::Link;

    let pc = SharedString::from("Studio PC");
    assert_eq!(waiting_tab_name(&Link::Connected, false, false, false), "Starting\u{2026}");
    assert_eq!(waiting_state(&Link::Connected, false, &pc, false, None, None), PaneWaitingState::Starting);

    // Local desktop fallback keeps "Starting…" while the in-process PTY spawns.
    assert_eq!(waiting_tab_name(&Link::Lost("gone".into()), true, true, false), "Starting\u{2026}");
    assert_eq!(waiting_state(&Link::Lost("gone".into()), true, &pc, true, None, None), PaneWaitingState::Starting);

    // Remote host before offline settle shows Connecting…
    assert_eq!(waiting_tab_name(&Link::Connecting, false, false, false), "Connecting\u{2026}");
    assert_eq!(waiting_tab_name(&Link::Unreachable, false, false, false), "Connecting\u{2026}");
    assert_eq!(
        waiting_state(&Link::Unreachable, false, &pc, false, None, None),
        PaneWaitingState::Connecting { computer: pc.clone() }
    );

    // Remote host once settled or lost shows Offline and actionable message.
    assert_eq!(waiting_tab_name(&Link::Unreachable, true, false, false), "Offline");
    assert_eq!(
        waiting_state(&Link::Unreachable, true, &pc, false, None, None),
        PaneWaitingState::Offline {
            title: "Studio PC is offline".into(),
            detail: "Check that Studio PC is awake and running Alton.".into(),
        }
    );
    assert_eq!(waiting_tab_name(&Link::Lost("Connection timed out.".into()), false, false, false), "Offline");
    assert_eq!(
        waiting_state(&Link::Lost("Connection timed out.".into()), false, &pc, false, None, None),
        PaneWaitingState::Offline {
            title: "Cannot reach Studio PC".into(),
            detail: "Connection timed out.".into(),
        }
    );
    assert_eq!(
        waiting_state(&Link::Lost("  ".into()), false, &pc, false, None, None),
        PaneWaitingState::Offline {
            title: "Cannot reach Studio PC".into(),
            detail: "The connection to Studio PC was lost.".into(),
        }
    );

    // Non-fallback NoHost and explicit pane spawn errors surface distinct states.
    assert_eq!(waiting_tab_name(&Link::NoHost, false, false, false), "Not running");
    assert_eq!(
        waiting_state(&Link::NoHost, false, &pc, false, Some("Port busy.".into()), None),
        PaneWaitingState::HostDown {
            title: "Alton\u{2019}s host is not running".into(),
            detail: "Port busy.".into(),
        }
    );
    assert_eq!(waiting_tab_name(&Link::Lost("gone".into()), true, true, true), "Unavailable");
    assert_eq!(
        waiting_state(&Link::Lost("gone".into()), true, &pc, true, None, Some("No PTY.".into())),
        PaneWaitingState::Error { detail: "No PTY.".into() }
    );
}

#[test]
fn terminal_shows_remote_offline_state_and_local_fallback_pty_when_altond_fails()
-> Result<(), Box<dyn std::error::Error>> {
    use alton_client::{Link, Update};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn TerminalFallbackBench() -> impl IntoElement {
        emulators();
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("alton-term-fallback-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);

            let desk = Desk::test_with_homes(&[mac_home, pc_home]);
            let hosts = untracked(|| desk.hosts());
            let (mac, pc) = (hosts[0], hosts[1]);
            mac.hear_for_test(Update::Host("This Mac".into()));
            mac.hear_for_test(Update::Link(Link::Lost("The connection to the host was lost.".into())));
            pc.hear_for_test(Update::Host("Studio PC".into()));
            pc.hear_for_test(Update::Link(Link::Unreachable));

            let active_host = signal(pc);
            let active_memo = computed(move || active_host.get());
            let stage = Stage::new(crate::prefs::Prefs::start(root.clone()), signal(false));
            stage.register(TerminalSurface::new(desk, active_memo, move |h| active_host.set(h), |_| {}, |_| {}));
            stage.open(SurfaceId::terminal());

            let dir_to_clean = root.clone();
            cleanup(move || {
                mac.end();
                pc.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            let controls = view()
                .flex_row()
                .gap_1()
                .child(
                    nsh_base::button()
                        .test_id("btn-settle-pc")
                        .on_press(move || pc.set_offline_settled_for_test(true))
                        .child(text("settle-pc")),
                )
                .child(
                    nsh_base::button()
                        .test_id("btn-lose-pc")
                        .on_press(move || pc.hear_for_test(Update::Link(Link::Lost("Network dropped.".into()))))
                        .child(text("lose-pc")),
                )
                .child(
                    nsh_base::button()
                        .test_id("btn-switch-mac")
                        .on_press(move || active_host.set(mac))
                        .child(text("switch-mac")),
                )
                .child(
                    nsh_base::button()
                        .test_id("btn-send-local-echo")
                        .on_press(move || mac.shells().send_to_focused("echo alton-fallback-live\n"))
                        .child(text("send-local-echo")),
                )
                .child(
                    nsh_base::button()
                        .test_id("btn-reconnect-mac")
                        .on_press(move || {
                            mac.hear_for_test(Update::Link(Link::Connected));
                            mac.hear_for_test(Update::Terminals(vec![Shell {
                                id: TerminalId("t1".into()),
                                title: "zsh".into(),
                                folder: "/tmp/alton-remote".into(),
                                session: None,
                                ended: None,
                                cols: 80,
                                rows: 24,
                                agent: false,
                                command: None,
                                dev_server: None,
                                program_status: None,
                            }]));
                        })
                        .child(text("reconnect-mac")),
                );

            let surface = TerminalSurface::new(desk, active_memo, move |h| active_host.set(h), |_| {}, |_| {});
            let ctx = SurfaceContext {
                stage,
                presentation: computed(|| crate::stage::Presentation::Docked),
                active: computed(|| true),
                field: LineField::default(),
            };
            view()
                .w(px(760.0))
                .h(px(460.0))
                .child(controls)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .h(px(34.0))
                        .child(surface.header_leading(ctx))
                        .child(surface.header_tools(ctx)),
                )
                .child(view().flex_1().min_h(px(0.0)).child(surface.body(ctx)))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<TerminalFallbackBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = Size::new(Points(760.0), Points(460.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // 1. Remote host while connecting shows Connecting…, not Starting a shell…
    app.wait_for("id:terminal-connecting-state")?;
    app.wait_for("text:/Connecting to Studio PC/")?;
    assert_eq!(app.screen().count("text:/Starting a shell/")?, 0);

    // 2. Once settled offline, shows Offline tab, Studio PC is offline, and Reconnect button.
    app.press("id:btn-settle-pc")?;
    app.wait_for("id:terminal-offline-state")?;
    app.wait_for("text:Studio PC is offline")?;
    app.wait_for("id:terminal-reconnect")?;
    app.wait_for("text:Offline")?;

    // 3. Link::Lost shows the specific lost reason.
    app.press("id:btn-lose-pc")?;
    app.wait_for("text:Cannot reach Studio PC")?;
    app.wait_for("text:Network dropped.")?;

    // 4. Switching to This Mac while altond is Lost spawns a live local fallback PTY.
    app.press("id:btn-switch-mac")?;
    app.wait_for("id:terminal-local-fallback-bar")?;
    app.wait_for("text:Local")?;
    app.wait_for("id:terminal-restart-host")?;

    // 5. Typing into the local fallback PTY executes and renders output.
    app.press("id:btn-send-local-echo")?;
    app.wait_for("text:/alton-fallback-live/")?;

    // 6. When altond reconnects, the offline strip disappears while the local tab stays alive
    //    alongside the reconnected altond tab.
    app.press("id:btn-reconnect-mac")?;
    app.wait_for("text:alton-remote")?;
    assert_eq!(app.screen().count("id:terminal-local-fallback-bar")?, 0);
    assert!(app.screen().count("text:Local")? >= 1, "local fallback tab pill should remain visible");
    Ok(())
}
