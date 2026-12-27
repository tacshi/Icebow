#![allow(unused_imports)]

use icebow_proto::{
    ProjectId, RexBlockInfo, RexHostDetail, RexHostState, RexListSnapshot, RexPaneSnapshot, RexSessionInfo,
};
use nsh_core::prelude::*;

use super::super::{
    RexPaneRow, RexRowState, RexTarget, build_handoff_prompt, choose_initial_target, disambiguate_pane_titles,
    flatten_panes, group_sessions, host_icon, match_project_for_pwd, matches_query, matches_session_query,
    pane_subtitle,
    prompt::{
        BlockedMode, BlockedPromptStabilizer, PromptAction, attention_caption, blocked_signature,
        classify_blocked_prompt, encode_prompt_action, select_blocked_screen,
    },
    sidebar::{sidebar_pane_title, sidebar_session_title},
    split::{PaneHeaderActions, SPLIT_GUTTER, pane_actions_view, pane_head_height},
    status_badge,
    view::{
        AttentionCallbacks, FolderChoice, bind_terminal_autofocus, blocked_attention_banner, context_strip_view,
        mobile_pane_menu_items, new_pane_form, resolve_swipe_tab_step, top_bar_panes_strip,
    },
    watched_blocks_for_list,
};
use super::sample_snapshot;
use crate::ui::{GitHubTone, Listing, PAGER_PAGE_GAP};

#[test]
fn swipe_pane_switch_preserves_keyboard_open_and_dismissed_states() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Arc, Mutex, OnceLock};

    use nsh_base::TerminalEvent;
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    type TypedLog = Arc<Mutex<Vec<(usize, String)>>>;
    static TYPED: OnceLock<TypedLog> = OnceLock::new();
    let typed = TYPED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    typed.lock().unwrap().clear();

    #[component]
    fn SwipeKeyboardStateBench() -> impl IntoElement {
        let open = super::super::Open::new();
        let active_pane = signal(0_usize);
        let surface_ref = element_ref();
        let surface_focused = signal(false);
        surface_ref.on_focus_in(move || surface_focused.set(true));
        surface_ref.on_focus_out(move || surface_focused.set(false));

        let term_ref = component_ref::<nsh_base::Terminal>();
        let wants_focus = move || open.autofocus_allowed_untracked() && !surface_focused.get_untracked();
        let focus_terminal = bind_terminal_autofocus(term_ref, move || open.focus_tick(), wants_focus);
        let first_size = std::cell::Cell::new(true);
        let log = TYPED.get().unwrap().clone();

        let swipe_to = move |next: usize| {
            let keep_focus = surface_focused.get_untracked();
            batch(|| {
                active_pane.set(next);
                open.autofocus_allowed.set(keep_focus);
                if keep_focus {
                    open.refocus();
                }
            });
        };

        let term = nsh_base::terminal()
            .component_ref(&term_ref)
            .answers(false)
            .auto_resize(false)
            .test_id("persistent-rex-term")
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .on_data(move |data: &SharedString| {
                log.lock().unwrap().push((active_pane.get_untracked(), data.to_string()));
            })
            .on_resize(move |ev: &TerminalEvent| {
                if matches!(ev, TerminalEvent::Resize(cols, rows) if *cols > 0 && *rows > 0)
                    && first_size.replace(false)
                    && wants_focus()
                {
                    focus_terminal();
                }
            });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("swipe-next")
                            .on_press(move || swipe_to((active_pane.get_untracked() + 1) % 2))
                            .child(text("Swipe")),
                    )
                    .child(nsh_base::button().test_id("dismiss-kb").on_press(dismiss_keyboard).child(text("Hide")))
                    .child(text(move || format!("focused:{}", surface_focused.get())).test_id("focus-state")),
            )
            .child(view().element_ref(&surface_ref).flex_1().min_w(px(0.0)).min_h(px(0.0)).child(term))
    }

    let mut cfg = EngineConfig::new(Root::of::<SwipeKeyboardStateBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:persistent-rex-term")?;
    app.wait_for("text:focused:true")?;

    // 1. Swiping while keyboard is open keeps the persistent terminal focused without dropping it.
    app.press("id:swipe-next")?;
    app.wait_for("text:focused:true")?;
    app.press_keys(&["a"])?;
    assert_eq!(typed.lock().unwrap().as_slice(), &[(1, "a".to_owned())]);

    // 2. Dismissing the keyboard and swiping keeps the keyboard dismissed (does not re-focus).
    app.press("id:dismiss-kb")?;
    app.wait_for("text:focused:false")?;
    app.press("id:swipe-next")?;
    app.wait_for("text:focused:false")?;

    // 3. Tapping back into the terminal restores focus, and swiping keeps it open again.
    app.press("id:persistent-rex-term")?;
    app.wait_for("text:focused:true")?;
    app.press("id:swipe-next")?;
    app.wait_for("text:focused:true")?;
    app.press_keys(&["b"])?;
    assert_eq!(typed.lock().unwrap().as_slice(), &[(1, "a".to_owned()), (1, "b".to_owned())]);
    Ok(())
}

#[test]
fn ipad_dragging_floating_pane_does_not_pan_or_switch_pane_beneath() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexFloatingLayerInfo, RexLayoutNode, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IpadFloatingDragBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-float-drag-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![
            RexWindowInfo {
                window_id: "win:1".into(),
                label: "first".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: vec![RexFloatingLayerInfo {
                    layer_id: "layer:f1".into(),
                    bounds: [0.20, 0.15, 0.50, 0.60],
                    minimized: false,
                    layout: Some(RexLayoutNode::Block { block_id: "block:working".into() }),
                    block_ids: vec!["block:working".into()],
                }],
            },
            RexWindowInfo {
                window_id: "win:2".into(),
                label: "second".into(),
                focused_block_id: Some("block:blocked".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:blocked".into() }),
                block_ids: vec!["block:blocked".into()],
                floating_layers: Vec::new(),
            },
        ];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadFloatingDragBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-terminal-pager")?;
    app.wait_for("id:rex-floating-pane-block:working")?;
    app.wait_for("id:rex-pane-drag-block:working")?;

    let tiled_before = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing tiled pane")?.bounds;
    let float_before =
        app.screen().layout("id:rex-floating-pane-block:working")?.ok_or("missing floating pane")?.bounds;

    // 1. Dragging the floating pane right moves only the floating pane; the tiled pane beneath stays put.
    app.drag("id:rex-pane-drag-block:working", Point::new(Points(180.0), Points(20.0)), DragOptions::default())?;
    let tiled_after_right =
        app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("tiled pane vanished after right drag")?.bounds;
    let float_after_right =
        app.screen().layout("id:rex-floating-pane-block:working")?.ok_or("missing floating pane")?.bounds;
    assert!(
        float_after_right.origin.x.0 > float_before.origin.x.0 + 100.0,
        "expected floating pane to move right: before={float_before:?}, after={float_after_right:?}"
    );
    assert!(
        (tiled_after_right.origin.x.0 - tiled_before.origin.x.0).abs() < 1.0
            && (tiled_after_right.origin.y.0 - tiled_before.origin.y.0).abs() < 1.0,
        "tiled pane beneath should not move during floating pane drag: before={tiled_before:?}, after={tiled_after_right:?}"
    );

    // 2. Dragging the floating pane left (past the horizontal tab-swipe threshold) must NOT switch windows.
    app.drag("id:rex-pane-drag-block:working", Point::new(Points(-240.0), Points(0.0)), DragOptions::default())?;
    let tiled_after_left =
        app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("tiled pane switched away on left drag")?.bounds;
    let float_after_left =
        app.screen().layout("id:rex-floating-pane-block:working")?.ok_or("missing floating pane")?.bounds;
    assert!(
        float_after_left.origin.x.0 < float_after_right.origin.x.0 - 100.0,
        "expected floating pane to move left: before={float_after_right:?}, after={float_after_left:?}"
    );
    assert!(
        (tiled_after_left.origin.x.0 - tiled_before.origin.x.0).abs() < 1.0
            && (tiled_after_left.origin.y.0 - tiled_before.origin.y.0).abs() < 1.0,
        "tiled pane beneath should stay fixed after left drag: before={tiled_before:?}, after={tiled_after_left:?}"
    );

    // 3. After releasing the floating pane, swiping on the pager itself still switches to window 2.
    app.drag("id:rex-split-pane-block:idle", Point::new(Points(-360.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("id:rex-split-pane-block:blocked")?;
    Ok(())
}

#[test]
fn ipad_floating_and_docking_rex_pane_keeps_terminal_mounted_in_place() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexFloatingLayerInfo, RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn IpadRexFloatMountBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-float-mount-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let tiled_snap = || {
            let mut snap = sample_snapshot();
            snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
                window_id: "win:1".into(),
                label: "first".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Split {
                    split_id: "split:1".into(),
                    direction: RexSplitDirection::Horizontal,
                    ratio: 0.5,
                    before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                    after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
                }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: Vec::new(),
            }];
            snap
        };
        let floating_snap = || {
            let mut snap = sample_snapshot();
            snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
                window_id: "win:1".into(),
                label: "first".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: vec![RexFloatingLayerInfo {
                    layer_id: "layer:f1".into(),
                    bounds: [0.18, 0.14, 0.64, 0.70],
                    minimized: false,
                    layout: Some(RexLayoutNode::Block { block_id: "block:working".into() }),
                    block_ids: vec!["block:working".into()],
                }],
            }];
            snap
        };

        host.rex_list().set(Some(tiled_snap()));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        let floated = signal(false);
        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                nsh_base::button()
                    .test_id("toggle-rex-float")
                    .on_press(move || {
                        let next = !floated.get_untracked();
                        floated.set(next);
                        host.rex_list().set(Some(if next { floating_snap() } else { tiled_snap() }));
                    })
                    .child(text("toggle")),
            )
            .child(super::super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadRexFloatMountBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-pane-block:working")?;

    let term_before = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("rex-terminal-block:working"))
        .ok_or("missing rex terminal before float")?
        .id;

    // Float block:working — must keep the exact same mounted Terminal node and stack above block:idle.
    app.press("id:toggle-rex-float")?;
    app.wait_for("id:rex-floating-pane-block:working")?;
    let nodes_floating = app.screen().layout_nodes();
    let term_floating = nodes_floating
        .iter()
        .find(|n| n.test_id.as_deref() == Some("rex-terminal-block:working"))
        .ok_or("missing rex terminal while floating")?
        .id;
    assert_eq!(
        term_floating, term_before,
        "floating a Rex pane must keep its Terminal node mounted in place without remounting"
    );
    let pos_idle = nodes_floating
        .iter()
        .position(|n| n.test_id.as_deref() == Some("rex-terminal-block:idle"))
        .ok_or("missing idle terminal while floating")?;
    let pos_working = nodes_floating
        .iter()
        .position(|n| n.test_id.as_deref() == Some("rex-terminal-block:working"))
        .ok_or("missing working terminal while floating")?;
    assert!(pos_working > pos_idle, "floating Rex pane must stack above tiled pane in paint order");

    // Dock block:working — must still keep the exact same mounted Terminal node.
    app.press("id:toggle-rex-float")?;
    app.wait_for("id:rex-split-pane-block:working")?;
    let term_docked = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("rex-terminal-block:working"))
        .ok_or("missing rex terminal after dock")?
        .id;
    assert_eq!(
        term_docked, term_before,
        "docking a Rex pane must keep its Terminal node mounted in place without remounting"
    );
    Ok(())
}

#[test]
fn ipad_tapping_or_option_cmd_arrows_focus_split_pane_and_move_toolbar() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn IpadSplitPaneTapFocusBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-tap-focus-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();
        let kb = desk.keybindings();
        provide_context(kb);
        super::super::bind_keys(desk, rex_open);

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "shell".into(),
            focused_block_id: Some("block:working".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into()],
            floating_layers: Vec::new(),
        }];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(kb.keyboard_host())
            .child(nsh_base::input().test_id("elsewhere"))
            .child(
                text(move || {
                    let active = rex_open.picked().map(|(_, t)| t.block_id).unwrap_or_default();
                    format!("active:{active}")
                })
                .test_id("active-pane-probe"),
            )
            .child(super::super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadSplitPaneTapFocusBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-terminal-block:idle")?;
    app.wait_for("id:rex-terminal-block:working")?;
    app.wait_for("text:active:block:working")?;

    // 1. Tapping inside the unfocused left pane's terminal body (not its titlebar) must focus
    //    that pane so the active selection and pane header toolbar move to it.
    app.press("id:rex-terminal-block:idle")?;
    app.wait_for("text:active:block:idle")?;
    assert!(
        app.screen().layout("id:rex-pane-actions-block:idle")?.is_some(),
        "focused left pane must show its header actions toolbar"
    );

    // 2. Tapping the unfocused right pane's header (outside its drag pill) focuses the right pane
    //    without accidentally triggering its hidden Close button.
    app.press("id:rex-pane-header-block:working")?;
    app.wait_for("text:active:block:working")?;
    assert!(
        app.screen().layout("id:rex-split-pane-block:working")?.is_some(),
        "tapping an unfocused pane header must focus it rather than trigger hidden actions"
    );

    // 3. Tapping back inside the left terminal body focuses the left pane again.
    app.press("id:rex-terminal-block:idle")?;
    app.wait_for("text:active:block:idle")?;

    // 4. Option+Cmd+Arrow on a hardware keyboard moves to the pane that way, and stays at the edge.
    app.press_key("cmd+alt+right")?;
    app.wait_for("text:active:block:working")?;
    app.press_key("cmd+alt+right")?;
    app.press_key("cmd+alt+up")?;
    app.wait_for("text:active:block:working")?;
    app.press_key("cmd+alt+left")?;
    app.wait_for("text:active:block:idle")?;

    // 5. With the keyboard in another input, the same keys leave Rex's panes alone.
    app.type_text("id:elsewhere", "hi")?;
    app.press_key("cmd+alt+right")?;
    app.wait(std::time::Duration::from_millis(200))?;
    app.wait_for("text:active:block:idle")?;
    Ok(())
}

#[test]
fn desktop_dragging_split_divider_reflows_both_terminals() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        keymap::When,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn DesktopSplitReflowBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(desktop_split_reflow_content)
    }

    fn desktop_split_reflow_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-split-reflow-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "split".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into()],
            floating_layers: Vec::new(),
        }];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let sizes = signal(SharedString::from("sizes:none"));
        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("f8", opts, move |_| {
            let fmt = |block: &str| {
                host.rex_viewport_size_for(&("studio".into(), "sess:1".into(), block.into()))
                    .map_or("none".to_owned(), |(c, r)| format!("{c}x{r}"))
            };
            sizes.set(format!("sizes:{}|{}", fmt("block:idle"), fmt("block:working")).into());
        });

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(text(move || sizes.get()).test_id("split-sizes"))
            .child(super::super::main_view(desk, rex_open))
    }

    fn read_sizes(app: &mut Headless) -> Result<String, Box<dyn std::error::Error>> {
        app.press_keys(&["f8"])?;
        Ok(app.screen().texts().into_iter().find(|s| s.starts_with("sizes:")).ok_or("missing sizes label")?.to_owned())
    }

    let mut cfg = EngineConfig::new(Root::of::<DesktopSplitReflowBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(1400.0), Points(900.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-divider")?;
    app.wait_for("id:rex-terminal-block:idle")?;
    app.wait_for("id:rex-terminal-block:working")?;
    app.wait(std::time::Duration::from_millis(300))?;
    let before = read_sizes(&mut app)?;

    app.drag_and_hold("id:rex-split-divider", Point::new(Points(-250.0), Points(0.0)), DragOptions::default())?;
    app.wait(std::time::Duration::from_millis(300))?;
    let mid = read_sizes(&mut app)?;
    app.drop_held()?;
    app.wait(std::time::Duration::from_millis(400))?;
    let after = read_sizes(&mut app)?;
    eprintln!("before={before} mid={mid} after={after}");
    assert_ne!(before, after, "terminal viewports must reflow after dragging the divider");
    Ok(())
}

#[test]
fn desktop_dragging_split_divider_does_not_reframe_terminal_rows() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        keymap::When,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn DesktopSplitDragBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-split-bench-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "split".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into()],
            floating_layers: Vec::new(),
        }];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let filled = signal(SharedString::from("filled:no"));
        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("f7", opts, move |_| {
            let mut bytes = Vec::new();
            for i in 0..400 {
                bytes.extend_from_slice(
                    format!(
                        "\x1b[3{}m{i:04}\x1b[0m drwxr-xr-x  12 rocky staff  384 Dec 16 09:{:02} \x1b[1;34msrc/screens/panels/rex/split\x1b[0m some more text to fill the row out\r\n",
                        i % 7 + 1,
                        i % 60
                    )
                    .as_bytes(),
                );
            }
            let a = host.rex_test_write(&("studio".into(), "sess:1".into(), "block:idle".into()), &bytes);
            let b = host.rex_test_write(&("studio".into(), "sess:1".into(), "block:working".into()), &bytes);
            filled.set(format!("filled:{a}{b}").into());
        });

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(text(move || filled.get()).test_id("bench-filled"))
            .child(super::super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<DesktopSplitDragBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(1600.0), Points(1000.0));
    cfg.content_culling = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-divider")?;
    app.wait_for("id:rex-terminal-block:idle")?;
    app.wait_for("id:rex-terminal-block:working")?;
    app.wait(std::time::Duration::from_millis(300))?;
    app.press_keys(&["f7"])?;
    app.wait_for("text:filled:truetrue")?;
    app.wait(std::time::Duration::from_millis(300))?;

    let frames = Arc::new(AtomicUsize::new(0));
    let sink = frames.clone();
    app.observe(move |_step, batch| {
        let n = batch.items.iter().filter(|item| matches!(item, nsh_core::MountItem::Frame { .. })).count();
        sink.fetch_add(n, Ordering::Relaxed);
    });

    // 400pt is 40 pointer moves. The pane boxes, headers and divider move each time, but the
    // terminals (hundreds of row views each) must hold still until the drag ends.
    app.drag_and_hold("id:rex-split-divider", Point::new(Points(-400.0), Points(0.0)), DragOptions::default())?;
    let during = frames.swap(0, Ordering::Relaxed);
    app.drop_held()?;
    app.wait(std::time::Duration::from_millis(300))?;
    let after = frames.swap(0, Ordering::Relaxed);
    assert!(during < 40 * 30, "dragging the divider re-framed {during} views (terminal rows re-laid out every move)");
    assert!(after > 200, "releasing the divider must re-fit the terminals' rows once, re-framed only {after}");
    Ok(())
}

#[test]
fn ipad_dragging_split_divider_stays_smooth_across_stale_list_refreshes() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        keymap::When,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IpadSplitDragBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-split-drag-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let make_snap = |ratio: f32, title: &str| {
            let mut snap = sample_snapshot();
            snap.hosts[0].sessions[0].blocks[0].title = Some(title.to_owned());
            snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
                window_id: "win:1".into(),
                label: "split".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Split {
                    split_id: "split:1".into(),
                    direction: RexSplitDirection::Horizontal,
                    ratio,
                    before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                    after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
                }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: Vec::new(),
            }];
            snap
        };

        host.rex_list().set(Some(make_snap(0.50, "shell-initial")));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let cached_ratio_label = move || {
            let r = host.rex_list().with(|list| {
                list.as_ref()
                    .and_then(|l| l.hosts.first())
                    .and_then(|h| h.sessions.first())
                    .and_then(|s| s.windows.first())
                    .and_then(|w| match w.layout.as_ref() {
                        Some(RexLayoutNode::Split { ratio, .. }) => Some(*ratio),
                        _ => None,
                    })
                    .unwrap_or(-1.0)
            });
            SharedString::from(format!("cached-ratio:{r:.2}"))
        };

        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("f9", opts, move |_| {
            host.rex_list().set(Some(make_snap(0.50, "shell-stale-refresh")));
        });

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(text(cached_ratio_label).test_id("split-cached-ratio"))
            .child(super::super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadSplitDragBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-divider")?;
    app.wait_for("id:rex-split-pane-block:idle")?;
    app.wait_for("id:rex-split-pane-block:working")?;
    app.wait_for("text:cached-ratio:0.50")?;

    let div_before = app.screen().layout("id:rex-split-divider")?.ok_or("missing divider")?.bounds;
    let left_before = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing left pane")?.bounds;
    let right_before = app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing right pane")?.bounds;

    // 1. Drag divider right and hold: divider & panes follow immediately via local draft,
    //    without mutating Host's cached RexList mid-drag.
    app.drag_and_hold("id:rex-split-divider", Point::new(Points(160.0), Points(0.0)), DragOptions::default())?;
    let div_mid = app.screen().layout("id:rex-split-divider")?.ok_or("missing divider mid-drag")?.bounds;
    let left_mid = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing left pane mid-drag")?.bounds;
    let right_mid =
        app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing right pane mid-drag")?.bounds;
    assert!(
        div_mid.origin.x.0 > div_before.origin.x.0 + 130.0,
        "expected divider to move right during drag: before={div_before:?}, mid={div_mid:?}"
    );
    assert!(
        left_mid.size.width.0 > left_before.size.width.0 + 130.0
            && right_mid.size.width.0 < right_before.size.width.0 - 130.0,
        "expected split panes to resize with divider: left=({left_before:?} -> {left_mid:?}), right=({right_before:?} -> {right_mid:?})"
    );
    app.wait_for("text:cached-ratio:0.50")?;

    // 2. A background stale RexList refresh (still at 0.50) arriving mid-drag must NOT snap back.
    app.press_keys(&["f9"])?;
    let div_after_stale =
        app.screen().layout("id:rex-split-divider")?.ok_or("missing divider after stale refresh")?.bounds;
    let left_after_stale =
        app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing left pane after stale refresh")?.bounds;
    assert!(
        (div_after_stale.origin.x.0 - div_mid.origin.x.0).abs() < 1.0
            && (left_after_stale.size.width.0 - left_mid.size.width.0).abs() < 1.0,
        "stale RexList refresh snapped divider back mid-drag: mid={div_mid:?}, after_stale={div_after_stale:?}"
    );

    // 3. Releasing commits the final ratio once and keeps the divider & panes in place without flashing.
    app.drop_held()?;
    let div_released = app.screen().layout("id:rex-split-divider")?.ok_or("missing divider after drop")?.bounds;
    let left_released = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing left after drop")?.bounds;
    assert!(
        (div_released.origin.x.0 - div_mid.origin.x.0).abs() < 1.0
            && (left_released.size.width.0 - left_mid.size.width.0).abs() < 1.0,
        "divider jumped on release: mid={div_mid:?}, released={div_released:?}"
    );
    let committed_ratio: f32 = app
        .screen()
        .texts()
        .into_iter()
        .find_map(|s| s.strip_prefix("cached-ratio:"))
        .ok_or("missing cached ratio label")?
        .parse()?;
    assert!(
        committed_ratio > 0.62,
        "expected release to commit updated ratio into Host RexCache, got {committed_ratio}"
    );
    Ok(())
}

#[test]
fn ipad_dragging_pane_pill_shows_gpu_ghost_and_swaps_on_drop() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IpadRearrangeBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-rearrange-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "split".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into()],
            floating_layers: Vec::new(),
        }];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadRearrangeBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-pane-drag-block:idle")?;
    app.wait_for("id:rex-split-pane-block:working")?;

    let idle_before = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing idle pane")?.bounds;
    let working_before = app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing working pane")?.bounds;
    assert!(idle_before.origin.x.0 < working_before.origin.x.0);

    // Drag left pane's pill into the center of the right pane: ghost pill + swap preview appear.
    app.drag_and_hold("id:rex-pane-drag-block:idle", Point::new(Points(620.0), Points(320.0)), DragOptions::default())?;
    app.wait_for("id:rex-drag-ghost")?;
    app.wait_for("id:rex-drop-preview")?;

    // Drop commits the swap cleanly and clears ghost & drop preview.
    app.drop_held()?;
    let idle_after = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing idle pane after")?.bounds;
    let working_after =
        app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing working pane after")?.bounds;
    assert!(
        idle_after.origin.x.0 > working_after.origin.x.0,
        "expected panes to swap on drop: idle={idle_after:?}, working={working_after:?}"
    );
    assert!(app.screen().layout("id:rex-drag-ghost")?.is_none());
    assert!(app.screen().layout("id:rex-drop-preview")?.is_none());
    Ok(())
}

#[test]
fn desktop_dragging_rex_tabs_into_panes_and_panes_into_tabs() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::Os,
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    fn bench_content() -> View {
        let root = std::env::temp_dir().join(format!("icebow-rex-tab-drag-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let solo = |window: &str, block: &str| RexWindowInfo {
            window_id: window.into(),
            label: window.into(),
            focused_block_id: Some(block.into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: block.into() }),
            block_ids: vec![block.into()],
            floating_layers: Vec::new(),
        };
        let mut snap = sample_snapshot();
        let session = &mut snap.hosts[0].sessions[0];
        session.windows = vec![solo("win:idle", "block:idle"), solo("win:working", "block:working")];
        // A pane in no window would get a tab of its own.
        session.blocks.retain(|b| session.windows.iter().any(|w| w.block_ids.contains(&b.block_id)));
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .w(px(1000.0))
            .h(px(640.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .h(px(44.0))
                    .test_id("bench-bar")
                    .child(super::super::view::top_bar_panes(desk, rex_open)),
            )
            .child(view().flex_1().min_h(px(0.0)).child(super::super::main_view(desk, rex_open)))
    }

    #[component]
    fn DesktopRexTabDragBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    let mut cfg = EngineConfig::new(Root::of::<DesktopRexTabDragBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = nsh_core::Size::new(Points(1000.0), Points(640.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-pane-tab-win:working")?;
    app.wait_for("id:rex-split-pane-block:working")?;
    app.settle();

    let center = |app: &Headless, id: &str| -> Result<Point<Points>, Box<dyn std::error::Error>> {
        let b = app.screen().layout(id)?.ok_or_else(|| format!("missing {id}"))?.bounds;
        Ok(Point::new(Points(b.origin.x.0 + b.size.width.0 * 0.5), Points(b.origin.y.0 + b.size.height.0 * 0.5)))
    };
    let shown = |app: &Headless, id: &str| -> Result<bool, Box<dyn std::error::Error>> {
        Ok(app.screen().layout(id)?.is_some())
    };

    // 1. The shown tab dragged onto the stage leaves it to the tab beside it, which it would split.
    //    Escape puts it back.
    let from = center(&app, "id:rex-pane-tab-win:working")?;
    let pane = app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing shown pane")?.bounds;
    let to_right = Point::new(
        Points(pane.origin.x.0 + pane.size.width.0 * 0.84 - from.x.0),
        Points(pane.origin.y.0 + pane.size.height.0 * 0.5 - from.y.0),
    );
    app.drag_and_hold("id:rex-pane-tab-win:working", to_right, DragOptions::default())?;
    app.wait_for("id:rex-drag-ghost")?;
    app.wait_for("id:rex-drop-preview")?;
    app.wait_for("id:rex-split-pane-block:idle")?;
    app.press_key("escape")?;
    app.drop_held()?;
    app.wait_for("id:rex-split-pane-block:working")?;
    app.settle();
    assert!(!shown(&app, "id:rex-drag-ghost")? && !shown(&app, "id:rex-drop-preview")?);
    assert!(!shown(&app, "id:rex-split-pane-block:idle")?, "a cancelled drag must show the dragged tab again");

    // 2. Dropped there, it stands right of the other tab's pane, and one tab is left.
    app.drag("id:rex-pane-tab-win:working", to_right, DragOptions::default())?;
    app.wait_for("id:rex-split-pane-block:idle")?;
    app.wait_for("id:rex-split-pane-block:working")?;
    app.settle();
    assert!(center(&app, "id:rex-split-pane-block:idle")?.x.0 < center(&app, "id:rex-split-pane-block:working")?.x.0);
    assert!(!shown(&app, "id:rex-pane-tabs")?, "a session with one tab shows no tabs");

    // 3. The pane dragged up over the window bar marks its tab-to-be, and letting go gives it that tab.
    let pill = center(&app, "id:rex-pane-drag-block:working")?;
    let up = Point::new(Points(0.0), Points(center(&app, "id:bench-bar")?.y.0 - pill.y.0));
    app.drag_and_hold("id:rex-pane-drag-block:working", up, DragOptions::default())?;
    app.wait_for("id:rex-new-tab-mark")?;
    app.drop_held()?;
    app.wait_for("id:rex-pane-tabs")?;
    app.settle();
    assert!(!shown(&app, "id:rex-new-tab-mark")?);
    assert!(shown(&app, "id:rex-split-pane-block:working")?, "the pane that got a tab must be shown");
    assert!(!shown(&app, "id:rex-split-pane-block:idle")?, "the split it left is another tab now");
    Ok(())
}

#[test]
fn ipad_and_desktop_keep_consistent_pane_height_top_gap_tools_dock_and_minimap_across_split_and_single_tabs()
-> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    fn make_mixed_windows_session() -> View {
        let root = std::env::temp_dir().join(format!(
            "icebow-rex-consistent-{}-{}",
            std::process::id(),
            nsh_core::time::unix_ms() as u64
        ));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![
            RexWindowInfo {
                window_id: "win:split".into(),
                label: "split".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Split {
                    split_id: "split:h".into(),
                    direction: RexSplitDirection::Horizontal,
                    ratio: 0.4,
                    before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                    after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
                }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: Vec::new(),
            },
            RexWindowInfo {
                window_id: "win:single".into(),
                label: "single".into(),
                focused_block_id: Some("block:blocked".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:blocked".into() }),
                block_ids: vec!["block:blocked".into()],
                floating_layers: Vec::new(),
            },
        ];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::super::main_view(desk, rex_open)).child(
            nsh_base::button().test_id("test-switch-single").h(px(1.0)).w(px(1.0)).on_press(move || {
                rex_open.focus_pane(
                    desk,
                    host,
                    RexTarget {
                        host_id: "studio".into(),
                        host_label: "Studio".into(),
                        session_id: "sess:1".into(),
                        session_label: "main".into(),
                        block_id: "block:blocked".into(),
                        block_label: "claude".into(),
                    },
                );
            }),
        )
    }

    #[component]
    fn IpadMixedBench() -> impl IntoElement {
        make_mixed_windows_session()
    }

    #[component]
    fn DesktopMixedBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(make_mixed_windows_session)
    }

    // 1. iPad: split tab vs single-pane tab after swiping.
    let mut ipad_cfg = EngineConfig::new(Root::of::<IpadMixedBench>());
    ipad_cfg.environment.os = Os::Ios;
    ipad_cfg.environment.idiom = Idiom::Pad;
    ipad_cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut ipad = Headless::start(ipad_cfg).map_err(|e| e.to_string())?;
    ipad.wait_for("id:rex-split-pane-block:working")?;
    ipad.wait_for("id:rex-pane-header-block:working")?;
    ipad.wait_for("id:terminal-tab-pill")?;
    ipad.wait_for("id:rex-pane-add")?;

    // Tap active tab pill to pulse the minimap on Tab 1 (split).
    ipad.press("id:rex-pane-tab-win:split")?;
    ipad.wait_for("id:terminal-minimap-hud")?;

    let split_pane = ipad.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing split pane")?.bounds;
    let split_hdr = ipad.screen().layout("id:rex-pane-header-block:working")?.ok_or("missing split header")?.bounds;
    let split_more = ipad.screen().layout("id:rex-pane-more-block:working")?.ok_or("missing split more")?.bounds;
    let split_close = ipad.screen().layout("id:rex-split-close-block:working")?.ok_or("missing split close")?.bounds;
    let split_pill = ipad.screen().layout("id:terminal-tab-pill")?.ok_or("missing split pill")?.bounds;
    let split_add = ipad.screen().layout("id:rex-pane-add")?.ok_or("missing split add")?.bounds;
    let split_hud = ipad.screen().layout("id:terminal-minimap-hud")?.ok_or("missing split hud")?.bounds;

    assert!(
        split_hud.origin.y.0 >= split_hdr.origin.y.0 + split_hdr.size.height.0 + 6.0,
        "minimap HUD must sit cleanly below split pane header without overlapping tools: hud={split_hud:?}, hdr={split_hdr:?}"
    );
    assert!(
        split_hud.origin.y.0 >= split_close.origin.y.0 + split_close.size.height.0,
        "minimap HUD must never overlap Close button: hud={split_hud:?}, close={split_close:?}"
    );

    // Swipe horizontally from split tab -> single-pane tab.
    ipad.drag("id:rex-split-pane-block:working", Point::new(Points(-360.0), Points(0.0)), DragOptions::default())?;
    ipad.wait_for("id:rex-split-pane-block:blocked")?;
    ipad.wait_for("id:rex-pane-header-block:blocked")?;
    ipad.wait_for("id:terminal-minimap-hud")?;

    let single_pane = ipad.screen().layout("id:rex-split-pane-block:blocked")?.ok_or("missing single pane")?.bounds;
    let single_hdr = ipad.screen().layout("id:rex-pane-header-block:blocked")?.ok_or("missing single header")?.bounds;
    let single_more = ipad.screen().layout("id:rex-pane-more-block:blocked")?.ok_or("missing single more")?.bounds;
    let single_sr =
        ipad.screen().layout("id:rex-pane-split-right-block:blocked")?.ok_or("missing single split-right")?.bounds;
    let single_sd =
        ipad.screen().layout("id:rex-pane-split-down-block:blocked")?.ok_or("missing single split-down")?.bounds;
    let single_close = ipad.screen().layout("id:rex-split-close-block:blocked")?.ok_or("missing single close")?.bounds;
    let single_pill = ipad.screen().layout("id:terminal-tab-pill")?.ok_or("missing single pill")?.bounds;
    let single_add = ipad.screen().layout("id:rex-pane-add")?.ok_or("missing single add")?.bounds;
    let single_hud = ipad.screen().layout("id:terminal-minimap-hud")?.ok_or("missing single hud")?.bounds;

    // Split tab keeps its 3pt card inset while single-pane tab sits flush (no triple vertical
    // border beside Stage); header height stays identical across both.
    let split_inset = SPLIT_GUTTER / 2.0;
    assert!(
        ((split_pane.origin.y.0 - single_pane.origin.y.0) - split_inset).abs() < 0.5,
        "split tab should inset by SPLIT_GUTTER/2 relative to flush single tab: split={split_pane:?}, single={single_pane:?}"
    );
    assert!(
        ((single_pane.size.height.0 - split_pane.size.height.0) - SPLIT_GUTTER).abs() < 0.5,
        "flush single tab reclaims SPLIT_GUTTER vertical height: split={split_pane:?}, single={single_pane:?}"
    );
    assert!(
        (split_hdr.size.height.0 - single_hdr.size.height.0).abs() < 0.5,
        "pane titlebar height changed: split={split_hdr:?}, single={single_hdr:?}"
    );
    // Single-pane hides Float & Zoom while keeping Split right / Split down / Close cleanly aligned.
    assert!(
        single_close.origin.x.0 + single_close.size.width.0 >= split_close.origin.x.0 + split_close.size.width.0,
        "single-pane close sits cleanly at flush right edge: split={split_close:?}, single={single_close:?}"
    );
    assert!(
        single_sr.origin.x.0 + single_sr.size.width.0 <= single_sd.origin.x.0 + 0.5
            && single_sd.origin.x.0 + single_sd.size.width.0 <= single_close.origin.x.0 + 0.5,
        "Split right / Split down / Close keep order on single pane: sr={single_sr:?}, sd={single_sd:?}, close={single_close:?}"
    );
    assert!(
        single_more.origin.x.0 > split_more.origin.x.0,
        "single-pane more menu shifts right when Float/Zoom hide: split={split_more:?}, single={single_more:?}"
    );
    assert!(ipad.screen().layout("id:rex-pane-float-block:blocked")?.is_none(), "single pane hides Float");
    assert!(ipad.screen().layout("id:rex-pane-zoom-block:blocked")?.is_none(), "single pane hides Zoom");
    // Exact same bottom dock pill & `+` position (zero horizontal shift, zero `+` teleport).
    assert!(
        (split_pill.origin.x.0 - single_pill.origin.x.0).abs() < 0.5
            && (split_pill.origin.y.0 - single_pill.origin.y.0).abs() < 0.5,
        "bottom tab pill jumped between split and single tab: split={split_pill:?}, single={single_pill:?}"
    );
    assert!(
        (split_add.origin.x.0 - single_add.origin.x.0).abs() < 0.5
            && (split_add.origin.y.0 - single_add.origin.y.0).abs() < 0.5,
        "+ button moved between split and single tab: split={split_add:?}, single={single_add:?}"
    );
    // Exact same minimap HUD position without overlap.
    assert!(
        (split_hud.origin.x.0 - single_hud.origin.x.0).abs() < 0.5
            && (split_hud.origin.y.0 - single_hud.origin.y.0).abs() < 0.5,
        "minimap HUD jumped between split and single tab: split={split_hud:?}, single={single_hud:?}"
    );
    assert!(
        single_hud.origin.y.0 >= single_hdr.origin.y.0 + single_hdr.size.height.0 + 6.0,
        "minimap HUD overlaps single-pane header: hud={single_hud:?}, hdr={single_hdr:?}"
    );
    drop(ipad);

    // 2. Desktop: split tab vs single-pane tab keep identical 30pt titlebar height and 3pt top gap.
    let mut desk_cfg = EngineConfig::new(Root::of::<DesktopMixedBench>());
    desk_cfg.environment.os = Os::MacOs;
    desk_cfg.environment.idiom = Idiom::Desktop;
    desk_cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(720.0));
    let mut desk_app = Headless::start(desk_cfg).map_err(|e| e.to_string())?;
    desk_app.wait_for("id:rex-pane-header-block:working")?;

    let d_split_pane =
        desk_app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing desktop split pane")?.bounds;
    let d_split_hdr =
        desk_app.screen().layout("id:rex-pane-header-block:working")?.ok_or("missing desktop split hdr")?.bounds;
    let d_split_close =
        desk_app.screen().layout("id:rex-split-close-block:working")?.ok_or("missing desktop split close")?.bounds;

    desk_app.press("id:test-switch-single")?;
    desk_app.wait_for("id:rex-pane-header-block:blocked")?;

    let d_single_pane =
        desk_app.screen().layout("id:rex-split-pane-block:blocked")?.ok_or("missing desktop single pane")?.bounds;
    let d_single_hdr =
        desk_app.screen().layout("id:rex-pane-header-block:blocked")?.ok_or("missing desktop single hdr")?.bounds;
    let d_single_close =
        desk_app.screen().layout("id:rex-split-close-block:blocked")?.ok_or("missing desktop single close")?.bounds;

    assert!(
        ((d_split_pane.origin.y.0 - d_single_pane.origin.y.0) - split_inset).abs() < 0.5,
        "desktop split tab should inset by SPLIT_GUTTER/2 relative to flush single pane: split={d_split_pane:?}, single={d_single_pane:?}"
    );
    assert!(
        ((d_single_pane.size.height.0 - d_split_pane.size.height.0) - SPLIT_GUTTER).abs() < 0.5,
        "desktop flush single pane reclaims SPLIT_GUTTER vertical height: split={d_split_pane:?}, single={d_single_pane:?}"
    );
    assert!(
        (d_split_hdr.size.height.0 - d_single_hdr.size.height.0).abs() < 0.5
            && (d_single_hdr.size.height.0 - 30.0).abs() < 0.5,
        "desktop titlebar height differed: split={d_split_hdr:?}, single={d_single_hdr:?}"
    );
    assert!(
        d_single_close.origin.x.0 + d_single_close.size.width.0
            >= d_split_close.origin.x.0 + d_split_close.size.width.0,
        "desktop flush single pane trailing close aligns to right edge: split={d_split_close:?}, single={d_single_close:?}"
    );
    Ok(())
}

#[test]
fn watched_blocks_for_list_includes_adjacent_windows_on_tablet_and_adjacent_panes_on_phone() {
    use icebow_proto::{RexLayoutNode, RexWindowInfo};

    let mut snap = sample_snapshot();
    // Add a fourth terminal block so we can test 3+ windows/panes and confirm non-adjacent ones stay excluded.
    snap.hosts[0].sessions[0].blocks.push(RexBlockInfo {
        block_id: "block:fourth".into(),
        label: "fourth".into(),
        creator_name: "com.superlogical.terminal".into(),
        title: Some("zsh".into()),
        pwd: Some("/tmp".into()),
        program_state: Some("idle".into()),
        program_kind: None,
        program_detail: None,
        ..RexBlockInfo::default()
    });
    snap.hosts[0].sessions[0].windows = vec![
        RexWindowInfo {
            window_id: "win:0".into(),
            label: "w0".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
            block_ids: vec!["block:idle".into()],
            floating_layers: Vec::new(),
        },
        RexWindowInfo {
            window_id: "win:1".into(),
            label: "w1".into(),
            focused_block_id: Some("block:working".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:working".into() }),
            block_ids: vec!["block:working".into()],
            floating_layers: Vec::new(),
        },
        RexWindowInfo {
            window_id: "win:2".into(),
            label: "w2".into(),
            focused_block_id: Some("block:blocked".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:blocked".into() }),
            block_ids: vec!["block:blocked".into()],
            floating_layers: Vec::new(),
        },
        RexWindowInfo {
            window_id: "win:3".into(),
            label: "w3".into(),
            focused_block_id: Some("block:fourth".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:fourth".into() }),
            block_ids: vec!["block:fourth".into()],
            floating_layers: Vec::new(),
        },
    ];

    let target_w0 = RexTarget {
        host_id: "studio".into(),
        host_label: "Studio".into(),
        session_id: "sess:1".into(),
        session_label: "main".into(),
        block_id: "block:idle".into(),
        block_label: "shell".into(),
    };
    let target_w1 = RexTarget { block_id: "block:working".into(), ..target_w0.clone() };

    // Desktop only watches the active window.
    assert_eq!(watched_blocks_for_list(&snap, &target_w0, true, true), vec!["block:idle"]);
    assert_eq!(watched_blocks_for_list(&snap, &target_w1, true, true), vec!["block:working"]);

    // Tablet watches active window + immediate prev & next windows (not win:3 when on win:1).
    assert_eq!(watched_blocks_for_list(&snap, &target_w0, false, true), vec!["block:idle", "block:working"]);
    assert_eq!(
        watched_blocks_for_list(&snap, &target_w1, false, true),
        vec!["block:working", "block:idle", "block:blocked"]
    );

    // Phone watches active pane + immediate prev & next panes in window order (`idle, working, blocked, fourth`).
    assert_eq!(watched_blocks_for_list(&snap, &target_w0, false, false), vec!["block:idle", "block:working"]);
    assert_eq!(
        watched_blocks_for_list(&snap, &target_w1, false, false),
        vec!["block:working", "block:idle", "block:blocked"]
    );
    let target_w2 = RexTarget { block_id: "block:blocked".into(), ..target_w0 };
    assert_eq!(
        watched_blocks_for_list(&snap, &target_w2, false, false),
        vec!["block:blocked", "block:working", "block:fourth"]
    );
}

#[test]
fn pane_error_strip_can_be_dismissed_and_hides_when_host_is_disconnected() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::Update;
    use icebow_proto::{HostSettings, RexHostStatus, RexLayoutNode, RexWindowInfo};
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    fn settings_with_bwg(enabled: bool) -> HostSettings {
        HostSettings {
            rex_hosts: vec![RexHostStatus {
                id: "bwg".into(),
                label: "BWG".into(),
                host: "ssh://shibang@66.112.219.194".into(),
                endpoints: Vec::new(),
                port: 0,
                enabled,
                notify_blocked: false,
                state: if enabled { RexHostState::Connected } else { RexHostState::Disconnected },
                client_label: None,
                client_id: None,
                session_count: usize::from(enabled),
                blocked_count: 0,
                error: None,
                icon: None,
                discovered_from: Some("This Mac".into()),
                server_host_id: None,
                is_local: false,
            }],
            ..HostSettings::default()
        }
    }

    #[component]
    fn PaneErrorBannerBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-error-strip-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].id = "bwg".into();
        snap.hosts[0].label = "BWG".into();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "w1".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
            block_ids: vec!["block:idle".into()],
            floating_layers: Vec::new(),
        }];
        host.hear_for_test(Update::Settings(Box::new(settings_with_bwg(true))));
        host.rex_list().set(Some(snap));
        host.rex_cache().update(|r| {
            let key = ("bwg".to_owned(), "sess:1".to_owned(), "block:idle".to_owned());
            r.panes.insert(
                key,
                RexPaneSnapshot {
                    host_id: "bwg".into(),
                    host: "BWG".into(),
                    session_id: "sess:1".into(),
                    block_id: "block:idle".into(),
                    title: Some("zsh".into()),
                    pwd: Some("/home/shibang/Downloads".into()),
                    output: "$ ls\n".into(),
                    ..RexPaneSnapshot::default()
                },
            );
        });
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "bwg".into(),
                host_label: "BWG".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );
        host.hear_for_test(Update::RexError {
            host_id: "bwg".into(),
            session_id: "sess:1".into(),
            block_id: "block:idle".into(),
            error: "Rex host `BWG` (ssh://shibang@66.112.219.194) is not connected: connection dropped".into(),
        });

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("trigger-error")
                            .on_press(move || {
                                host.hear_for_test(Update::RexError {
                                    host_id: "bwg".into(),
                                    session_id: "sess:1".into(),
                                    block_id: "block:idle".into(),
                                    error: "Rex host `BWG` (ssh://shibang@66.112.219.194) is not connected: not connected yet"
                                        .into(),
                                });
                            })
                            .child(text("Trigger error")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("disconnect-bwg")
                            .on_press(move || {
                                host.hear_for_test(Update::Settings(Box::new(settings_with_bwg(false))));
                            })
                            .child(text("Disconnect BWG")),
                    ),
            )
            .child(super::super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<PaneErrorBannerBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(1100.0), Points(720.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // 1. Real error on an enabled host shows the error banner with Reconnect and a dismiss `x` button.
    app.wait_for("id:rex-pane-error-strip-block:idle")?;
    app.wait_for("id:rex-pane-error-reconnect-block:idle")?;
    app.wait_for("id:rex-pane-error-dismiss-block:idle")?;

    // 2. Clicking the `x` dismiss button hides the banner cleanly.
    app.press("id:rex-pane-error-dismiss-block:idle")?;
    assert_eq!(app.screen().count("id:rex-pane-error-strip-block:idle")?, 0);

    // 3. Re-triggering an error displays the banner again while enabled.
    app.press("id:trigger-error")?;
    app.wait_for("id:rex-pane-error-strip-block:idle")?;

    // 4. Disconnecting (pausing) BWG immediately hides the banner...
    app.press("id:disconnect-bwg")?;
    assert_eq!(app.screen().count("id:rex-pane-error-strip-block:idle")?, 0);

    // 5. ...and any subsequent RexError arriving while BWG is disconnected stays suppressed.
    app.press("id:trigger-error")?;
    assert_eq!(app.screen().count("id:rex-pane-error-strip-block:idle")?, 0);

    Ok(())
}

#[test]
fn removing_last_rex_server_closes_active_pane_and_resets_sidebar_tab() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::Update;
    use icebow_proto::{HostSettings, RexHostStatus};
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn RemoveServerSyncBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-remove-sync-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();
        super::super::sync(desk, rex_open);

        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            rex_hosts: vec![RexHostStatus {
                id: "rockymac-rex".into(),
                label: "rockymac-rex".into(),
                host: "rockymac-rex.tail.ts.net".into(),
                enabled: true,
                state: RexHostState::Connected,
                session_count: 1,
                ..RexHostStatus::default()
            }],
            ..HostSettings::default()
        })));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "rockymac-rex".into(),
                host_label: "This Mac".into(),
                session_id: "sess:1".into(),
                session_label: "Local".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        let status = move || {
            let tab = match rex_open.sidebar_tab() {
                super::super::SidebarTab::Sessions => "sessions",
                super::super::SidebarTab::Rex => "rex",
            };
            format!("active={} tab={tab}", rex_open.is_active())
        };

        view().gap_2().child(text(status)).child(
            nsh_base::button()
                .test_id("remove-last-rex")
                .on_press(move || {
                    host.hear_for_test(Update::Settings(Box::default()));
                })
                .child(text("Remove last")),
        )
    }

    let mut cfg = EngineConfig::new(Root::of::<RemoveServerSyncBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(800.0), Points(600.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("text:active=true tab=rex")?;
    app.press("id:remove-last-rex")?;
    app.wait_for("text:active=false tab=sessions")?;
    Ok(())
}
