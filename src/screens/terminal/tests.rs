use icebow_proto::{ProgramStatus, TerminalId};
use nsh_base::TerminalEvent;

use super::*;
use crate::stage::SurfaceBadge;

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
    let titled = |shell: Option<&Shell>, panes| {
        tab_title(shell, panes, |path| path.replacen("/Users/ada", "~", 1).replacen(r"C:\Users\ada", "~", 1))
    };
    assert_eq!(titled(Some(&shell("/Users/ada/storefront/", None)), 1), "storefront");
    assert_eq!(titled(Some(&shell(r"C:\Users\ada\receipts", None)), 3), "receipts +2");
    assert_eq!(titled(Some(&shell("/Users/ada/notes", Some(0))), 1), "notes (ended)");
    // As in Rex, the home folder goes by `~` and the root by its path.
    assert_eq!(titled(Some(&shell("/Users/ada", None)), 1), "~");
    assert_eq!(titled(Some(&shell(r"C:\Users\ada", None)), 1), "~");
    assert_eq!(titled(Some(&shell("/", None)), 1), "/");
    assert_eq!(titled(None, 1), "Starting\u{2026}");
    let agent = Shell { agent: true, title: "Agent".into(), ..shell("/Users/ada/storefront", None) };
    assert_eq!(titled(Some(&agent), 1), "Agent \u{b7} storefront");
    let run = |command: &str, ended| Shell { command: Some(command.into()), ..shell("/Users/ada/notes", ended) };
    assert_eq!(titled(Some(&run("rm -rf /tmp/old", Some(0))), 1), "rm -rf /tmp/old (ended)");
    let long = run("cargo test --workspace --all-features", None);
    assert_eq!(titled(Some(&long), 1), "cargo test --workspace --al\u{2026}");
    assert_eq!(titled(Some(&run("cd app\nnpm test", None)), 1), "cd app\u{2026}");
    let dev = Shell {
        dev_server: Some(icebow_proto::DevServer { name: Some("web".into()), port: Some(5173), url: None }),
        command: Some("npm run dev".into()),
        ..shell("/Users/ada/storefront", None)
    };
    assert_eq!(titled(Some(&dev), 1), "web \u{b7} :5173");
}

#[test]
fn multiple_tabs_in_the_same_folder_get_distinct_labels_while_custom_labels_stick() {
    let entries = vec![
        (None, "Icebow".into(), 1, false),
        (None, "Icebow".into(), 2, false),
        (Some("Server".into()), "Icebow".into(), 1, false),
        (None, "Leaflet".into(), 1, true),
    ];
    assert_eq!(disambiguate_titles(&entries), vec!["Icebow 1", "Icebow 2 +1", "Server", "Leaflet (ended)"]);
}

#[test]
fn surface_badge_reflects_highest_osc7501_program_status() {
    let with_status = |state: Option<&str>| Shell {
        program_status: state.map(|s| ProgramStatus { state: s.into(), kind: None, detail: None }),
        ..shell("/Users/ada/Icebow", None)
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
        crate::terminal::emulator::provide_for_host_shells();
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
    use icebow_client::Link;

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
            detail: "Check that Studio PC is awake and running Icebow.".into(),
        }
    );
    assert_eq!(waiting_tab_name(&Link::Lost("Connection timed out.".into()), false, false, false), "Offline");
    assert_eq!(
        waiting_state(&Link::Lost("Connection timed out.".into()), false, &pc, false, None, None),
        PaneWaitingState::Offline { title: "Cannot reach Studio PC".into(), detail: "Connection timed out.".into() }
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
        PaneWaitingState::HostDown { title: "Icebow\u{2019}s host is not running".into(), detail: "Port busy.".into() }
    );
    assert_eq!(waiting_tab_name(&Link::Lost("gone".into()), true, true, true), "Unavailable");
    assert_eq!(
        waiting_state(&Link::Lost("gone".into()), true, &pc, true, None, Some("No PTY.".into())),
        PaneWaitingState::Error { detail: "No PTY.".into() }
    );
}

#[test]
fn terminal_shows_remote_offline_state_and_local_fallback_pty_when_icebowd_fails()
-> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::{Link, Update};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn TerminalFallbackBench() -> impl IntoElement {
        crate::terminal::emulator::provide_for_host_shells();
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-term-fallback-{}", std::process::id()));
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
                        .on_press(move || mac.shells().send_to_focused("echo icebow-fallback-live\n"))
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
                                folder: "/tmp/icebow-remote".into(),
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
                in_switcher: computed(|| false),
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

    // 4. Switching to This Mac while icebowd is Lost spawns a live local fallback PTY.
    app.press("id:btn-switch-mac")?;
    app.wait_for("id:terminal-local-fallback-bar")?;
    app.wait_for("text:Local")?;
    app.wait_for("id:terminal-restart-host")?;

    // 5. Typing into the local fallback PTY executes and renders output.
    app.press("id:btn-send-local-echo")?;
    app.wait_for("text:/icebow-fallback-live/")?;

    // 6. When icebowd reconnects, the offline strip disappears while the local tab stays alive
    //    alongside the reconnected icebowd tab.
    app.press("id:btn-reconnect-mac")?;
    app.wait_for("text:icebow-remote")?;
    assert_eq!(app.screen().count("id:terminal-local-fallback-bar")?, 0);
    assert!(app.screen().count("text:Local")? >= 1, "local fallback tab pill should remain visible");
    Ok(())
}

#[test]
fn desktop_terminal_aligns_with_rex_border_gap_pane_header_and_floating_panes() -> Result<(), Box<dyn std::error::Error>>
{
    use icebow_client::{Link, Update};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn TerminalRexParityBench() -> impl IntoElement {
        crate::terminal::emulator::provide_for_host_shells();
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-term-rex-parity-{}", std::process::id()));
            let mac_home = root.join("mac");
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&mac_home);

            let desk = Desk::test_with_homes(&[mac_home]);
            let mac = untracked(|| desk.hosts()[0]);
            mac.hear_for_test(Update::Host("This Mac".into()));
            mac.hear_for_test(Update::Link(Link::Connected));
            mac.hear_for_test(Update::Terminals(vec![Shell {
                id: TerminalId("t1".into()),
                title: "zsh".into(),
                folder: "/tmp/icebow-work".into(),
                session: None,
                ended: None,
                cols: 80,
                rows: 24,
                agent: false,
                command: None,
                dev_server: None,
                program_status: None,
            }]));

            let active_memo = computed(move || mac);
            let stage = Stage::new(crate::prefs::Prefs::start(root.clone()), signal(false));
            stage.register(TerminalSurface::new(desk, active_memo, |_| {}, |_| {}, |_| {}));
            stage.open(SurfaceId::terminal());

            let dir_to_clean = root.clone();
            cleanup(move || {
                mac.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            let surface = TerminalSurface::new(desk, active_memo, |_| {}, |_| {}, |_| {});
            let ctx = SurfaceContext {
                stage,
                presentation: computed(|| crate::stage::Presentation::Docked),
                active: computed(|| true),
                in_switcher: computed(|| false),
                field: LineField::default(),
            };
            view()
                .w(px(800.0))
                .h(px(500.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .h(px(34.0))
                        .test_id("bench-stage-header")
                        .child(surface.header_leading(ctx))
                        .child(surface.header_tools(ctx)),
                )
                .child(view().flex_1().min_h(px(0.0)).child(surface.body(ctx)))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<TerminalRexParityBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = Size::new(Points(800.0), Points(500.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // 1. Single pane keeps Rex's 3pt outer border gap and unified 30pt pane header, showing only
    //    applicable actions (`Split right`, `Split down`) and omitting Float, Zoom, and redundant
    //    Close until the tab has multiple panes, while the Stage top bar omits duplicate splits.
    app.wait_for("id:terminal-split-stage")?;
    app.wait_for("id:terminal-split-pane-1")?;
    app.wait_for("id:terminal-pane-header-1")?;
    app.wait_for("id:terminal-tab-add")?;

    assert_eq!(
        app.screen().count("id:bench-stage-header >> label:/Split right/")?,
        0,
        "desktop Stage top bar must not duplicate per-pane Split right"
    );
    assert_eq!(
        app.screen().count("id:bench-stage-header >> label:/Split down/")?,
        0,
        "desktop Stage top bar must not duplicate per-pane Split down"
    );

    let stage_b = app.screen().layout("id:terminal-split-stage")?.ok_or("missing stage")?.bounds;
    let pane1_b = app.screen().layout("id:terminal-split-pane-1")?.ok_or("missing pane 1")?.bounds;
    let head1_b = app.screen().layout("id:terminal-pane-header-1")?.ok_or("missing header 1")?.bounds;
    assert!(
        (pane1_b.origin.x.0 - stage_b.origin.x.0).abs() < 0.75
            && (pane1_b.origin.y.0 - stage_b.origin.y.0).abs() < 0.75
            && (pane1_b.size.width.0 - stage_b.size.width.0).abs() < 0.75
            && (pane1_b.size.height.0 - stage_b.size.height.0).abs() < 0.75,
        "single unsplit pane sits flush inside stage without redundant card border: stage={stage_b:?} pane={pane1_b:?}"
    );
    assert!(
        (head1_b.size.height.0 - 30.0).abs() < 0.75,
        "desktop pane header must match Rex's 30pt height: {head1_b:?}"
    );

    let sr_b = app.screen().layout("id:terminal-pane-split-right-1")?.ok_or("missing split-right")?.bounds;
    let sd_b = app.screen().layout("id:terminal-pane-split-down-1")?.ok_or("missing split-down")?.bounds;
    assert!(sr_b.origin.x.0 + sr_b.size.width.0 <= sd_b.origin.x.0 + 0.5, "Split right precedes Split down");
    assert!(
        app.screen().layout("id:terminal-pane-float-1")?.is_none(),
        "single pane must hide Float instead of showing a disabled icon"
    );
    assert!(
        app.screen().layout("id:terminal-pane-zoom-1")?.is_none(),
        "single pane must hide Zoom instead of showing a disabled icon"
    );
    assert!(
        app.screen().layout("id:terminal-pane-close-1")?.is_none(),
        "single pane must hide redundant pane Close beneath the Stage close button"
    );

    // 2. Clicking Split right splits into 2 tiled cards separated by a 6pt gutter + draggable
    //    divider and reveals Float, Zoom, and Close in exact Rex order.
    app.press("id:terminal-pane-split-right-1")?;
    app.wait_for("id:terminal-split-pane-2")?;
    app.wait_for("id:terminal-split-divider")?;
    let p1 = app.screen().layout("id:terminal-split-pane-1")?.ok_or("missing split pane 1")?.bounds;
    let p2 = app.screen().layout("id:terminal-split-pane-2")?.ok_or("missing split pane 2")?.bounds;
    let gap = p2.origin.x.0 - (p1.origin.x.0 + p1.size.width.0);
    assert!((gap - SPLIT_GUTTER).abs() < 1.0, "split panes must keep Rex's 6pt gutter: gap={gap}");

    let fl2_b = app.screen().layout("id:terminal-pane-float-2")?.ok_or("missing float 2")?.bounds;
    let zm2_b = app.screen().layout("id:terminal-pane-zoom-2")?.ok_or("missing zoom 2")?.bounds;
    let sr2_b = app.screen().layout("id:terminal-pane-split-right-2")?.ok_or("missing split-right 2")?.bounds;
    let sd2_b = app.screen().layout("id:terminal-pane-split-down-2")?.ok_or("missing split-down 2")?.bounds;
    let cl2_b = app.screen().layout("id:terminal-pane-close-2")?.ok_or("missing close 2")?.bounds;
    assert!(fl2_b.origin.x.0 + fl2_b.size.width.0 <= zm2_b.origin.x.0 + 0.5, "Float precedes Zoom");
    assert!(zm2_b.origin.x.0 + zm2_b.size.width.0 <= sr2_b.origin.x.0 + 0.5, "Zoom precedes Split right");
    assert!(sr2_b.origin.x.0 + sr2_b.size.width.0 <= sd2_b.origin.x.0 + 0.5, "Split right precedes Split down");
    assert!(sd2_b.origin.x.0 + sd2_b.size.width.0 <= cl2_b.origin.x.0 + 0.5, "Split down precedes Close");

    // 3. Zooming pane 2 fills the stage flush without a redundant outer border, then restores.
    app.press("id:terminal-pane-zoom-2")?;
    app.wait_for("id:terminal-pane-zoom-restore")?;
    assert_eq!(app.screen().count("id:terminal-split-divider")?, 0, "zoomed view hides split dividers");
    let zoomed_b = app.screen().layout("id:terminal-split-pane-2")?.ok_or("missing zoomed pane 2")?.bounds;
    assert!(
        (zoomed_b.origin.x.0 - stage_b.origin.x.0).abs() < 0.75
            && (zoomed_b.size.width.0 - stage_b.size.width.0).abs() < 1.0,
        "zoomed pane fills stage flush without redundant outer border: stage={stage_b:?} zoomed={zoomed_b:?}"
    );
    app.press("id:terminal-pane-zoom-restore")?;
    app.wait_for("id:terminal-split-divider")?;

    // 4. Floating pane 2 detaches it into a floating overlay card with Minimize + Dock controls,
    //    while the sole remaining tiled pane (pane 1) hides Float & Zoom, and restacks the
    //    existing mounted card in place (no unmount/remount that would drop first responder and
    //    bounce the iPadOS keyboard/shortcut bar).
    let header2_before = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-2"))
        .ok_or("missing header 2 before float")?;
    app.press("id:terminal-pane-float-2")?;
    app.wait_for("id:terminal-floating-pane-2")?;
    app.wait_for("id:terminal-pane-minimize-2")?;
    assert_eq!(app.screen().count("id:terminal-split-divider")?, 0, "1 remaining tiled pane has no dividers");
    assert!(app.screen().layout("id:terminal-pane-float-1")?.is_none(), "sole remaining tiled pane hides Float");
    assert!(app.screen().layout("id:terminal-pane-zoom-1")?.is_none(), "sole remaining tiled pane hides Zoom");
    let float_b = app.screen().layout("id:terminal-floating-pane-2")?.ok_or("missing floating pane 2")?.bounds;
    assert!(
        float_b.origin.x.0 > stage_b.origin.x.0 + 40.0 && float_b.origin.y.0 > stage_b.origin.y.0 + 20.0,
        "floating pane overlays inset inside stage: stage={stage_b:?} float={float_b:?}"
    );
    let nodes_floating = app.screen().layout_nodes();
    let header2_floating = nodes_floating
        .iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-2"))
        .ok_or("missing header 2 while floating")?;
    assert_eq!(
        (header2_floating.id, header2_floating.parent),
        (header2_before.id, header2_before.parent),
        "floating a pane must keep its card and terminal mounted in place without remounting"
    );
    let pos_pane1 = nodes_floating
        .iter()
        .position(|n| n.test_id.as_deref() == Some("terminal-pane-header-1"))
        .ok_or("missing header 1 while pane 2 floats")?;
    let pos_pane2 = nodes_floating
        .iter()
        .position(|n| n.test_id.as_deref() == Some("terminal-pane-header-2"))
        .ok_or("missing header 2 while pane 2 floats")?;
    assert!(pos_pane2 > pos_pane1, "floating pane must stack above tiled panes in paint order");

    // 5. Minimizing parks it in the bottom centered pill bar, and clicking restores it without remounting.
    app.press("id:terminal-pane-minimize-2")?;
    app.wait_for("id:terminal-minimized-floating-bar")?;
    app.wait_for("id:terminal-restore-float-2")?;
    app.press("id:terminal-restore-float-2")?;
    app.wait_for("id:terminal-floating-pane-2")?;
    assert_eq!(app.screen().count("id:terminal-minimized-floating-bar")?, 0);
    let header2_restored = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-2"))
        .ok_or("missing header 2 after restore")?;
    assert_eq!(
        (header2_restored.id, header2_restored.parent),
        (header2_before.id, header2_before.parent),
        "minimizing and restoring must preserve the mounted pane card"
    );

    // 6. Docking returns pane 2 to a tiled split with the divider restored, still without remounting.
    app.press("id:terminal-pane-float-2")?;
    app.wait_for("id:terminal-split-pane-2")?;
    app.wait_for("id:terminal-split-divider")?;
    assert_eq!(app.screen().count("id:terminal-floating-pane-2")?, 0);
    let header2_docked = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-2"))
        .ok_or("missing header 2 after dock")?;
    assert_eq!(
        (header2_docked.id, header2_docked.parent),
        (header2_before.id, header2_before.parent),
        "docking a floating pane must keep its card and terminal mounted in place"
    );

    // 7. Focusing and floating pane 1 (first in PaneId order) also stacks above pane 2 without remounting.
    let header1_before = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-1"))
        .ok_or("missing header 1 before float")?;
    app.press("id:terminal-pane-header-1")?;
    app.press("id:terminal-pane-float-1")?;
    app.wait_for("id:terminal-floating-pane-1")?;
    let nodes_p1_float = app.screen().layout_nodes();
    let header1_floating = nodes_p1_float
        .iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-1"))
        .ok_or("missing header 1 while floating")?;
    assert_eq!(
        (header1_floating.id, header1_floating.parent),
        (header1_before.id, header1_before.parent),
        "floating pane 1 must keep its card mounted in place"
    );
    let pos_p1_float = nodes_p1_float
        .iter()
        .position(|n| n.test_id.as_deref() == Some("terminal-pane-header-1"))
        .ok_or("missing header 1 position")?;
    let pos_p2_tiled = nodes_p1_float
        .iter()
        .position(|n| n.test_id.as_deref() == Some("terminal-pane-header-2"))
        .ok_or("missing header 2 position")?;
    assert!(
        pos_p1_float > pos_p2_tiled,
        "floating pane 1 must stack above tiled pane 2 even though its PaneId is smaller"
    );
    drop(app);

    // 8. Tablet/iPad omits the duplicate top-bar `•••` menu and hides inapplicable single-pane
    //    Float / Zoom / Close icons while keeping `+` and 1-tap pane split buttons.
    let mut tcfg = EngineConfig::new(Root::of::<TerminalRexParityBench>());
    tcfg.environment.os = Os::Ios;
    tcfg.environment.idiom = nsh_core::platform::Idiom::Pad;
    tcfg.viewport = Size::new(Points(1024.0), Points(720.0));
    let mut tablet = Headless::start(tcfg).map_err(|e| e.to_string())?;
    tablet.wait_for("id:terminal-split-pane-1")?;
    tablet.wait_for("id:terminal-tab-add")?;
    tablet.wait_for("id:terminal-pane-split-right-1")?;
    tablet.wait_for("id:terminal-pane-split-down-1")?;
    assert!(
        tablet.screen().layout("id:terminal-more-actions")?.is_none(),
        "tablet Stage header must not duplicate the shell picker & pane split controls with •••"
    );
    assert!(tablet.screen().layout("id:terminal-pane-float-1")?.is_none(), "tablet 1-pane hides Float");
    assert!(tablet.screen().layout("id:terminal-pane-zoom-1")?.is_none(), "tablet 1-pane hides Zoom");
    assert!(tablet.screen().layout("id:terminal-pane-close-1")?.is_none(), "tablet 1-pane hides redundant Close");
    Ok(())
}

#[test]
fn terminal_auto_scrolls_on_output_viewport_shrink_and_reveal_unless_scrolled_up()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_base::{TerminalApi, TerminalEvent};
    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn AutoScrollBench() -> impl IntoElement {
        crate::terminal::emulator::provide_for_host_shells();
        let term = component_ref::<nsh_base::Terminal>();
        let keyboard_open = signal(false);
        let hidden = signal(false);
        let sized = std::cell::Cell::new(false);

        view()
            .size_full()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        nsh_base::button()
                            .test_id("btn-burst-1")
                            .on_press(move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let mut out = String::new();
                                    for i in 0..80 {
                                        out.push_str(&format!("burst1-line-{i:03}\r\n"));
                                    }
                                    out.push_str("burst1-prompt> ");
                                    api.write_bytes(out.as_bytes());
                                }
                            })
                            .child(text("B1")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("btn-keyboard")
                            .on_press(move || keyboard_open.update(|v| *v = !*v))
                            .child(text("Kb")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("btn-burst-2")
                            .on_press(move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let mut out = String::new();
                                    for i in 0..60 {
                                        out.push_str(&format!("burst2-line-{i:03}\r\n"));
                                    }
                                    out.push_str("burst2-prompt> ");
                                    api.write_bytes(out.as_bytes());
                                }
                            })
                            .child(text("B2")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("btn-hide")
                            .on_press(move || hidden.update(|v| *v = !*v))
                            .child(text("Hide")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("btn-burst-3")
                            .on_press(move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let mut out = String::new();
                                    for i in 0..60 {
                                        out.push_str(&format!("burst3-line-{i:03}\r\n"));
                                    }
                                    out.push_str("burst3-prompt> ");
                                    api.write_bytes(out.as_bytes());
                                }
                            })
                            .child(text("B3")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("btn-burst-4")
                            .on_press(move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let mut out = String::new();
                                    for i in 0..40 {
                                        out.push_str(&format!("burst4-line-{i:03}\r\n"));
                                    }
                                    out.push_str("burst4-prompt> ");
                                    api.write_bytes(out.as_bytes());
                                }
                            })
                            .child(text("B4")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("btn-to-bottom")
                            .on_press(move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.scroll_to_bottom();
                                }
                            })
                            .child(text("End")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("btn-burst-5")
                            .on_press(move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let mut out = String::new();
                                    for i in 0..40 {
                                        out.push_str(&format!("burst5-line-{i:03}\r\n"));
                                    }
                                    out.push_str("burst5-prompt> ");
                                    api.write_bytes(out.as_bytes());
                                }
                            })
                            .child(text("B5")),
                    ),
            )
            .child(
                view()
                    .test_id("term-shell")
                    .flex_1()
                    .min_h(px(0.0))
                    .style_when(move || hidden.get(), |s| s.hidden())
                    .child(screen().test_id("auto-scroll-term").component_ref(&term).on_resize(
                        move |ev: &TerminalEvent| {
                            if matches!(ev, TerminalEvent::Resize(c, r) if *c > 0 && *r > 0) {
                                sized.set(true);
                            }
                        },
                    )),
            )
            .child(view().h(move || px(if keyboard_open.get() { 320.0 } else { 0.0 })).flex_shrink_0())
    }

    let mut cfg = EngineConfig::new(Root::of::<AutoScrollBench>());
    cfg.environment.os = Os::Ios;
    cfg.viewport = Size::new(Points(393.0), Points(620.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:auto-scroll-term")?;

    let is_in_viewport = |app: &Headless, needle: &str| -> Result<bool, Box<dyn std::error::Error>> {
        let term_b = app.screen().layout("id:auto-scroll-term")?.ok_or("missing auto-scroll-term")?.bounds;
        let Some(line) = app.screen().layout(needle)? else {
            return Ok(false);
        };
        let line_b = line.bounds;
        Ok(line_b.origin.y.0 >= term_b.origin.y.0 - 0.5
            && line_b.origin.y.0 + line_b.size.height.0 <= term_b.origin.y.0 + term_b.size.height.0 + 0.5)
    };
    let assert_visible = |app: &mut Headless, needle: &str, context: &str| -> Result<(), Box<dyn std::error::Error>> {
        app.wait_for(needle)?;
        let term_b = app.screen().layout("id:auto-scroll-term")?.ok_or("missing auto-scroll-term")?.bounds;
        let line_b = app.screen().layout(needle)?.ok_or_else(|| format!("missing {needle} ({context})"))?.bounds;
        assert!(
            line_b.origin.y.0 >= term_b.origin.y.0 - 0.5
                && line_b.origin.y.0 + line_b.size.height.0 <= term_b.origin.y.0 + term_b.size.height.0 + 0.5,
            "{context}: {needle} must stay inside terminal viewport: line={line_b:?}, term={term_b:?}"
        );
        Ok(())
    };

    // 1. Initial burst of 80 lines auto-scrolls to the latest prompt.
    app.press("id:btn-burst-1")?;
    app.settle();
    assert_visible(&mut app, "burst1-prompt>", "initial burst")?;

    // 2. Opening the software keyboard shrinks the viewport by 320pt: latest prompt must stay in view
    //    both immediately and after the resize settle delay fires.
    app.press("id:btn-keyboard")?;
    app.settle();
    assert_visible(&mut app, "burst1-prompt>", "after keyboard shrink (immediate)")?;
    app.wait(std::time::Duration::from_millis(120))?;
    assert_visible(&mut app, "burst1-prompt>", "after keyboard shrink (settled)")?;

    // 3. Streaming another 60 lines while keyboard is open continues auto-scrolling.
    app.press("id:btn-burst-2")?;
    app.settle();
    assert_visible(&mut app, "burst2-prompt>", "second burst while keyboard open")?;

    // 4. Hiding the terminal (e.g. switching host/tab), writing 60 lines while hidden, and revealing
    //    at the exact same size must show the newest output at the bottom.
    app.press("id:btn-hide")?;
    app.settle();
    app.press("id:btn-burst-3")?;
    app.settle();
    app.press("id:btn-hide")?;
    app.settle();
    assert_visible(&mut app, "burst3-prompt>", "after hidden writes and reveal")?;

    // 5. Scrolling up to inspect scrollback pauses auto-scroll on incoming output.
    app.scroll("burst3-prompt>", px(-400.0))?;
    app.settle();
    assert!(!is_in_viewport(&app, "burst3-prompt>")?, "scrolling up should move away from bottom");
    app.press("id:btn-burst-4")?;
    app.settle();
    assert!(
        !is_in_viewport(&app, "burst4-prompt>")?,
        "new output must not hijack scrollback position while user is scrolled up"
    );

    // 6. Calling scroll_to_bottom (as mobile key-bar input does) snaps back to the prompt and
    //    resumes auto-scrolling for subsequent output.
    app.press("id:btn-to-bottom")?;
    app.settle();
    assert_visible(&mut app, "burst4-prompt>", "after scroll_to_bottom")?;
    app.press("id:btn-burst-5")?;
    app.settle();
    assert_visible(&mut app, "burst5-prompt>", "resumes auto-scroll after scroll_to_bottom")?;

    Ok(())
}

#[test]
fn desktop_dragging_terminal_tab_into_pane_shows_preview_and_merges_without_remount()
-> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::{Link, Update};
    use nsh_core::{
        geometry::{Point, Points},
        platform::Os,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    #[component]
    fn TerminalTabDragBench() -> impl IntoElement {
        crate::terminal::emulator::provide_for_host_shells();
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-term-tab-drag-{}", std::process::id()));
            let mac_home = root.join("mac");
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&mac_home);

            let desk = Desk::test_with_homes(&[mac_home]);
            let mac = untracked(|| desk.hosts()[0]);
            mac.hear_for_test(Update::Host("This Mac".into()));
            mac.hear_for_test(Update::Link(Link::Connected));
            mac.hear_for_test(Update::Terminals(vec![
                Shell {
                    id: TerminalId("t1".into()),
                    title: "zsh".into(),
                    folder: "/tmp/Icebow".into(),
                    session: None,
                    ended: None,
                    cols: 80,
                    rows: 24,
                    agent: false,
                    command: None,
                    dev_server: None,
                    program_status: None,
                },
                Shell {
                    id: TerminalId("t2".into()),
                    title: "zsh".into(),
                    folder: "/tmp/115Lab".into(),
                    session: None,
                    ended: None,
                    cols: 80,
                    rows: 24,
                    agent: false,
                    command: None,
                    dev_server: None,
                    program_status: None,
                },
                Shell {
                    id: TerminalId("t3".into()),
                    title: "zsh".into(),
                    folder: "/tmp/Docs".into(),
                    session: None,
                    ended: None,
                    cols: 80,
                    rows: 24,
                    agent: false,
                    command: None,
                    dev_server: None,
                    program_status: None,
                },
            ]));

            let active_memo = computed(move || mac);
            let stage = Stage::new(crate::prefs::Prefs::start(root.clone()), signal(false));
            stage.register(TerminalSurface::new(desk, active_memo, |_| {}, |_| {}, |_| {}));
            stage.open(SurfaceId::terminal());

            let dir_to_clean = root.clone();
            cleanup(move || {
                mac.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            let surface = TerminalSurface::new(desk, active_memo, |_| {}, |_| {}, |_| {});
            let ctx = SurfaceContext {
                stage,
                presentation: computed(|| crate::stage::Presentation::Docked),
                active: computed(|| true),
                in_switcher: computed(|| false),
                field: LineField::default(),
            };
            // Offset the terminal panel inside the window (simulating a docked Right Stage beside
            // the sidebar + chat and below the title bar) to verify page-to-stage coordinate mapping.
            view().w(px(920.0)).h(px(540.0)).pl(px(120.0)).pt(px(40.0)).child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .h(px(34.0))
                            .test_id("bench-stage-header")
                            .child(surface.header_leading(ctx))
                            .child(surface.header_tools(ctx)),
                    )
                    .child(view().flex_1().min_h(px(0.0)).child(surface.body(ctx))),
            )
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<TerminalTabDragBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = Size::new(Points(920.0), Points(540.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("id:terminal-split-stage")?;
    app.wait_for("id:terminal-tab-1")?;
    app.wait_for("id:terminal-tab-2")?;
    app.wait_for("id:terminal-tab-3")?;
    app.wait_for("id:terminal-split-pane-1")?;
    app.settle();

    let tab2_b = app.screen().layout("id:terminal-tab-2")?.ok_or("missing tab 2")?.bounds;
    let pane1_b = app.screen().layout("id:terminal-split-pane-1")?.ok_or("missing pane 1")?.bounds;
    let tab2_center = Point::new(
        Points(tab2_b.origin.x.0 + tab2_b.size.width.0 * 0.5),
        Points(tab2_b.origin.y.0 + tab2_b.size.height.0 * 0.5),
    );
    let right_drop = Point::new(
        Points(pane1_b.origin.x.0 + pane1_b.size.width.0 * 0.84),
        Points(pane1_b.origin.y.0 + pane1_b.size.height.0 * 0.5),
    );
    let delta_to_right = Point::new(Points(right_drop.x.0 - tab2_center.x.0), Points(right_drop.y.0 - tab2_center.y.0));

    // Record mounted header nodes before drag so we can verify zero unmount/remount on merge.
    let nodes_before = app.screen().layout_nodes();
    let header1_before = nodes_before
        .iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-1"))
        .ok_or("missing header 1 before drag")?
        .clone();

    // 1. Dragging tab 2 into the right side of pane 1 shows the GPU ghost pill and "Split right"
    //    drop preview while keeping tab 1 active. Pressing Escape cancels cleanly.
    app.drag_and_hold("id:terminal-tab-2", delta_to_right, DragOptions::default())?;
    app.wait_for("id:terminal-drag-ghost")?;
    app.wait_for("id:terminal-drop-preview")?;
    app.wait_for("Split right")?;
    app.press_key("escape")?;
    app.drop_held()?;
    app.settle();
    assert!(app.screen().layout("id:terminal-drag-ghost")?.is_none(), "Escape must clear drag ghost");
    assert!(app.screen().layout("id:terminal-drop-preview")?.is_none(), "Escape must clear drop preview");
    assert!(app.screen().layout("id:terminal-tab-2")?.is_some(), "cancelled drag must leave tab 2 intact");
    assert_eq!(app.screen().count("id:terminal-split-divider")?, 0, "cancelled drag must not split");

    // 2. Clicking tab 2 after a cancelled drag still selects tab 2 normally (suppress_press cleared),
    //    and clicking tab 1 returns to tab 1.
    app.press("id:terminal-tab-2")?;
    app.wait_for("id:terminal-split-pane-2")?;
    let header2_before = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-2"))
        .ok_or("missing header 2 before merge")?;
    app.press("id:terminal-tab-1")?;
    app.wait_for("id:terminal-split-pane-1")?;
    app.settle();

    // 3. Dragging tab 2 and dropping onto the right side of pane 1 merges tab 2 into pane 1 as a
    //    right-hand split without unmounting either pane's mounted card/terminal.
    app.drag("id:terminal-tab-2", delta_to_right, DragOptions::default())?;
    app.wait_for("id:terminal-split-divider")?;
    app.settle();
    assert!(app.screen().layout("id:terminal-tab-2")?.is_none(), "merged tab 2 must leave the tab bar");
    assert!(app.screen().layout("id:terminal-drag-ghost")?.is_none());
    assert!(app.screen().layout("id:terminal-drop-preview")?.is_none());

    let p1_after = app.screen().layout("id:terminal-split-pane-1")?.ok_or("missing pane 1 after merge")?.bounds;
    let p2_after = app.screen().layout("id:terminal-split-pane-2")?.ok_or("missing pane 2 after merge")?.bounds;
    assert!(
        p1_after.origin.x.0 + p1_after.size.width.0 <= p2_after.origin.x.0,
        "pane 2 should land to the right of pane 1: p1={p1_after:?}, p2={p2_after:?}"
    );
    let nodes_after = app.screen().layout_nodes();
    let header1_after = nodes_after
        .iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-1"))
        .ok_or("missing header 1 after merge")?;
    let header2_after = nodes_after
        .iter()
        .find(|n| n.test_id.as_deref() == Some("terminal-pane-header-2"))
        .ok_or("missing header 2 after merge")?;
    assert_eq!(
        (header1_after.id, header1_after.parent),
        (header1_before.id, header1_before.parent),
        "target pane 1 must stay mounted in place on merge"
    );
    assert_eq!(
        (header2_after.id, header2_after.parent),
        (header2_before.id, header2_before.parent),
        "dragged tab pane 2 must stay mounted in place on merge"
    );

    // 4. Dragging tab 3 onto the bottom edge of pane 2 splits pane 2 vertically with pane 3 below.
    let tab3_b = app.screen().layout("id:terminal-tab-3")?.ok_or("missing tab 3")?.bounds;
    let tab3_center = Point::new(
        Points(tab3_b.origin.x.0 + tab3_b.size.width.0 * 0.5),
        Points(tab3_b.origin.y.0 + tab3_b.size.height.0 * 0.5),
    );
    let p2_bottom_drop = Point::new(
        Points(p2_after.origin.x.0 + p2_after.size.width.0 * 0.5),
        Points(p2_after.origin.y.0 + p2_after.size.height.0 * 0.85),
    );
    let delta_to_p2_bottom =
        Point::new(Points(p2_bottom_drop.x.0 - tab3_center.x.0), Points(p2_bottom_drop.y.0 - tab3_center.y.0));
    app.drag("id:terminal-tab-3", delta_to_p2_bottom, DragOptions::default())?;
    app.wait_for("id:terminal-split-pane-3")?;
    app.settle();
    assert!(app.screen().layout("id:terminal-tab-3")?.is_none(), "merged tab 3 must leave the tab bar");
    let p2_final = app.screen().layout("id:terminal-split-pane-2")?.ok_or("missing pane 2 final")?.bounds;
    let p3_final = app.screen().layout("id:terminal-split-pane-3")?.ok_or("missing pane 3 final")?.bounds;
    assert!(
        p2_final.origin.y.0 + p2_final.size.height.0 <= p3_final.origin.y.0,
        "pane 3 should split below pane 2: p2={p2_final:?}, p3={p3_final:?}"
    );
    assert!(
        (p2_final.origin.x.0 - p3_final.origin.x.0).abs() < 1.0,
        "pane 2 and pane 3 should share the right column: p2={p2_final:?}, p3={p3_final:?}"
    );

    // 5. The only tab left has no other tab to be split into, so it does not drag.
    let to_right_drop = |app: &Headless, tab: &str| -> Result<Point<Points>, Box<dyn std::error::Error>> {
        let b = app.screen().layout(tab)?.ok_or_else(|| format!("missing {tab}"))?.bounds;
        Ok(Point::new(
            Points(right_drop.x.0 - b.origin.x.0 - b.size.width.0 * 0.5),
            Points(right_drop.y.0 - b.origin.y.0 - b.size.height.0 * 0.5),
        ))
    };
    let delta = to_right_drop(&app, "id:terminal-tab-1")?;
    app.drag_and_hold("id:terminal-tab-1", delta, DragOptions::default())?;
    app.settle();
    assert!(app.screen().layout("id:terminal-drag-ghost")?.is_none(), "a lone tab must not start a drag");
    app.drop_held()?;

    // 6. Dragging pane 3 up over the tab bar marks its tab-to-be, and letting go gives it that tab.
    let header_b = app.screen().layout("id:bench-stage-header")?.ok_or("missing stage header")?.bounds;
    let pill_b = app.screen().layout("id:terminal-pane-drag-3")?.ok_or("missing pane 3 pill")?.bounds;
    let up = Point::new(
        Points(0.0),
        Points(header_b.origin.y.0 + header_b.size.height.0 * 0.5 - pill_b.origin.y.0 - pill_b.size.height.0 * 0.5),
    );
    app.drag_and_hold("id:terminal-pane-drag-3", up, DragOptions::default())?;
    app.wait_for("id:terminal-new-tab-mark")?;
    assert!(app.screen().layout("id:terminal-drop-preview")?.is_none(), "a tab-to-be must not preview a split");
    app.drop_held()?;
    app.wait_for("id:terminal-tab-3")?;
    app.settle();
    assert!(app.screen().layout("id:terminal-new-tab-mark")?.is_none());
    assert_eq!(app.screen().count("id:terminal-split-divider")?, 0, "pane 3 must stand alone in its tab");

    // 7. Its tab is now the shown one. Dragged onto the stage, it leaves that to tab 1 beside it,
    //    comes back if the drag is cancelled, and splits tab 1's pane if it is dropped there.
    let delta = to_right_drop(&app, "id:terminal-tab-3")?;
    app.drag_and_hold("id:terminal-tab-3", delta, DragOptions::default())?;
    app.wait_for("id:terminal-drop-preview")?;
    app.wait_for("id:terminal-split-divider")?;
    app.press_key("escape")?;
    app.drop_held()?;
    app.settle();
    assert_eq!(app.screen().count("id:terminal-split-divider")?, 0, "a cancelled drag must show tab 3 again");
    app.drag("id:terminal-tab-3", delta, DragOptions::default())?;
    app.settle();
    assert!(app.screen().layout("id:terminal-tab-3")?.is_none(), "tab 3 must become a pane");
    assert_eq!(app.screen().count("id:terminal-split-divider")?, 2);

    Ok(())
}

#[test]
fn terminal_cursor_blinks_when_focused_and_respects_modes_focus_prefs_and_reduced_motion()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_base::TerminalApi;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn CursorBlinkBench() -> impl IntoElement {
        crate::terminal::emulator::provide_for_host_shells();
        let root = std::env::temp_dir().join(format!(
            "icebow-term-blink-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        let prefs = crate::prefs::Prefs::start(root.clone());
        let term = component_ref::<nsh_base::Terminal>();
        let other = element_ref();
        let status = signal(String::from("init"));
        let refresh = move || {
            let blinking = term.api::<TerminalApi>().is_some_and(|api| api.cursor_blinking());
            status.set(format!("BLINK:{blinking}"));
        };
        let cleanup_root = root;
        cleanup(move || {
            prefs.set_terminal_cursor_blink(true);
            let _ = std::fs::remove_dir_all(&cleanup_root);
        });
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .w(px(640.0))
                .h(px(280.0))
                .child(text(move || status.get()))
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-focus-term").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.focus();
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-blur-term").on_press(
                            move || {
                                other.focus();
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-steady-decscusr").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[2 q");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-reset-decscusr").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[0 q");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-dec12-off").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[?12l");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-dec12-on").on_press(move || {
                            if let Some(api) = term.api::<TerminalApi>() {
                                api.write_bytes(b"\x1b[?12h");
                            }
                            refresh();
                        }))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-hide-cursor").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[?25l");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-show-cursor").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[?25h");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-pref-off").on_press(move || {
                            prefs.set_terminal_cursor_blink(false);
                            refresh();
                        }))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-pref-on").on_press(move || {
                            prefs.set_terminal_cursor_blink(true);
                            refresh();
                        }))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("btn-poll").on_press(refresh)),
                )
                .child(nsh_base::input().element_ref(&other).test_id("other-input").w(px(80.0)).h(px(24.0)))
                .child(view().flex_1().min_h(px(0.0)).child(
                    screen().component_ref(&term).test_id("blink-term").on_resize(move |_: &TerminalEvent| {
                        if let Some(api) = term.api::<TerminalApi>() {
                            api.write_bytes(b"$ ");
                        }
                    }),
                ))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<CursorBlinkBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = Size::new(Points(700.0), Points(320.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:terminal-cursor")?;

    // Unfocused terminal stays steady.
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:false")?;

    // Focusing starts blinking by default.
    app.press("id:btn-focus-term")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:true")?;

    // Program DECSCUSR steady block stops blinking; DECSCUSR reset resumes it.
    app.press("id:btn-steady-decscusr")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:false")?;
    app.press("id:btn-reset-decscusr")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:true")?;

    // DEC mode 12 off/on overrides blink state.
    app.press("id:btn-dec12-off")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:false")?;
    app.press("id:btn-dec12-on")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:true")?;

    // Hiding the cursor via DECTCEM stops blinking and removes the cursor node.
    app.press("id:btn-hide-cursor")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:false")?;
    assert_eq!(app.screen().count("id:terminal-cursor")?, 0);
    app.press("id:btn-show-cursor")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:true")?;
    assert_eq!(app.screen().count("id:terminal-cursor")?, 1);

    // Turning off the user preference disables blinking even while DEC mode 12 is on.
    app.press("id:btn-pref-off")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:false")?;
    app.press("id:btn-pref-on")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:true")?;

    // Blurring the terminal stops blinking while keeping the cursor visible.
    app.press("id:btn-blur-term")?;
    app.press("id:btn-poll")?;
    app.wait_for("BLINK:false")?;
    assert_eq!(app.screen().count("id:terminal-cursor")?, 1);

    // Reduced motion keeps even a focused terminal cursor steady.
    let mut reduced_cfg = EngineConfig::new(Root::of::<CursorBlinkBench>());
    reduced_cfg.environment.os = Os::MacOs;
    reduced_cfg.environment.reduce_motion = true;
    reduced_cfg.viewport = Size::new(Points(700.0), Points(320.0));
    let mut reduced = Headless::start(reduced_cfg).map_err(|e| e.to_string())?;
    reduced.wait_for("id:terminal-cursor")?;
    reduced.press("id:btn-focus-term")?;
    reduced.press("id:btn-poll")?;
    reduced.wait_for("BLINK:false")?;

    Ok(())
}

#[test]
fn remote_terminal_failure_leaves_starting_state_and_untagged_open_binds_waiting_pane()
-> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::{Link, Update};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn RemoteStartBench() -> impl IntoElement {
        crate::terminal::emulator::provide_for_host_shells();
        let root = std::env::temp_dir().join(format!("icebow-term-remote-start-{}", std::process::id()));
        let mac_home = root.join("mac");
        let pc_home = root.join("pc");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&mac_home);
        let _ = std::fs::create_dir_all(&pc_home);

        let desk = Desk::test_with_homes(&[mac_home, pc_home]);
        let hosts = untracked(|| desk.hosts());
        let (mac, pc) = (hosts[0], hosts[1]);
        pc.hear_for_test(Update::Host("ROCKYPC".into()));
        pc.hear_for_test(Update::Link(Link::Connected));
        pc.hear_for_test(Update::Terminals(Vec::new()));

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
                    .test_id("btn-fail-open")
                    .on_press(move || {
                        let tag = pc.shells().focused_pane().map(|pane| pane.tag());
                        pc.hear_for_test(Update::TerminalFailed {
                            tag,
                            why: "ConPTY could not launch pwsh.exe.".into(),
                        });
                    })
                    .child(text("fail-open")),
            )
            .child(
                nsh_base::button()
                    .test_id("btn-open-untagged")
                    .on_press(move || {
                        pc.hear_for_test(Update::TerminalOpened {
                            shell: Shell {
                                id: TerminalId("t-win-1".into()),
                                title: "pwsh".into(),
                                folder: r"C:\Users\shibang\Icebow".into(),
                                session: None,
                                ended: None,
                                cols: 55,
                                rows: 49,
                                agent: false,
                                command: None,
                                dev_server: None,
                                program_status: None,
                            },
                            tag: None,
                        });
                    })
                    .child(text("open-untagged")),
            );

        let surface = TerminalSurface::new(desk, active_memo, move |h| active_host.set(h), |_| {}, |_| {});
        let ctx = SurfaceContext {
            stage,
            presentation: computed(|| crate::stage::Presentation::Docked),
            active: computed(|| true),
            in_switcher: computed(|| false),
            field: LineField::default(),
        };
        view()
            .w(px(460.0))
            .h(px(640.0))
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
    }

    let mut cfg = EngineConfig::new(Root::of::<RemoteStartBench>());
    cfg.environment.os = Os::Ios;
    cfg.viewport = Size::new(Points(460.0), Points(640.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // Connected remote host starts in the Starting… state.
    app.wait_for("text:/Starting/")?;

    // Host OpenTerminal error transitions out of Starting… into the retryable error view.
    app.press("id:btn-fail-open")?;
    app.wait_for("id:terminal-error-state")?;
    app.wait_for("text:Shell could not start")?;
    app.wait_for("text:ConPTY could not launch pwsh.exe.")?;
    app.wait_for("id:terminal-retry")?;
    app.wait_for("text:Unavailable")?;

    // A subsequent TerminalOpened (even without a tag) binds the waiting pane and clears the error.
    app.press("id:btn-open-untagged")?;
    app.wait_for("text:Icebow")?;
    assert_eq!(app.screen().count("id:terminal-error-state")?, 0);
    Ok(())
}

#[test]
fn the_mouse_goes_to_the_program_of_a_shell_and_selects_in_an_agents() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::{Link, Update};
    use icebow_proto::SessionId;
    use nsh_core::{keymap::When, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn ShellBench() -> impl IntoElement {
        bench(false)
    }

    #[component]
    fn AgentBench() -> impl IntoElement {
        bench(true)
    }

    fn bench(agent: bool) -> impl IntoElement {
        crate::terminal::emulator::provide_for_host_shells();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let root = std::env::temp_dir().join(format!("icebow-term-mouse-{agent}-{}", std::process::id()));
            let home = root.join("mac");
            let _ = std::fs::create_dir_all(&home);
            let desk = Desk::test_with_homes(&[home]);
            let mac = untracked(|| desk.hosts()[0]);
            let session = SessionId("w1".into());
            mac.shells().scope(Some(session.clone()));
            mac.hear_for_test(Update::Link(Link::Connected));
            let shell = Shell { agent, session: agent.then_some(session), ..shell("/tmp/icebow-work", None) };
            let id = shell.id.clone();
            mac.hear_for_test(Update::Terminals(vec![shell]));

            let active = computed(move || mac);
            let stage = Stage::new(crate::prefs::Prefs::start(root.clone()), signal(false));
            stage.register(TerminalSurface::new(desk, active, |_| {}, |_| {}, |_| {}));
            stage.open(SurfaceId::terminal());
            // The terminal has the keyboard.
            let anywhere = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
            on_key_with("f7", anywhere, move |_| {
                let data = b"\x1b[?1003;1006hmenu".to_vec();
                mac.hear_for_test(Update::Output { terminal: id.clone(), data, fresh: false });
            });
            cleanup(move || {
                mac.end();
                let _ = std::fs::remove_dir_all(&root);
            });

            let surface = TerminalSurface::new(desk, active, |_| {}, |_| {}, |_| {});
            let ctx = SurfaceContext {
                stage,
                presentation: computed(|| crate::stage::Presentation::Docked),
                active: computed(|| true),
                in_switcher: computed(|| false),
                field: LineField::default(),
            };
            view().w(px(800.0)).h(px(500.0)).child(surface.body(ctx))
        })
    }

    // What takes the mouse from the text, to tell the program of it.
    let taken = |root: Root| -> Result<usize, Box<dyn std::error::Error>> {
        let mut cfg = EngineConfig::new(root);
        cfg.environment.os = Os::MacOs;
        cfg.viewport = Size::new(Points(800.0), Points(500.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:terminal-split-pane-1")?;
        app.press_keys(&["f7"])?;
        app.wait_for("text:/menu/")?;
        Ok(app.screen().count("id:terminal-mouse")?)
    };
    assert_eq!(taken(Root::of::<ShellBench>())?, 1);
    assert_eq!(taken(Root::of::<AgentBench>())?, 0);
    Ok(())
}
