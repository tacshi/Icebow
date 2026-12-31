use icebow_proto::{Call, RexLayoutNode, RexSplitDirection, RexWindowInfo};
use nsh_core::{
    keymap::When,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::{DragOptions, Headless};

use super::{super::RexTarget, sample_snapshot};
use crate::{desk::Desk, host::take_asked};

/// Two panes side by side, the left one focused. The right one's program tracks every move of the
/// mouse from `f7`, and `f8` tells what the panes sent their programs since the last time.
#[component]
fn TwoPanes() -> impl IntoElement {
    nsh_core::element::desktop::window().id("main").open(true).content(bench)
}

fn bench() -> impl IntoElement {
    let root = std::env::temp_dir().join(format!("icebow-rex-mouse-{}", std::process::id()));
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

    let tracked = signal(false);
    let sent = signal(String::from("nothing yet"));
    let anywhere = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
    on_key_with("f7", anywhere, move |_| {
        let program = ("studio".into(), "sess:1".into(), "block:working".into());
        tracked.set(host.rex_test_write(&program, b"\x1b[?1049h\x1b[?1003;1006hmenu"));
        drop(take_asked());
    });
    on_key_with("f8", anywhere, move |_| {
        let one = |call| match call {
            Call::RexWrite { block, data, .. } => {
                let text = String::from_utf8_lossy(&data.0).replace('\x1b', "ESC");
                Some(format!("{block} {}", text.split(';').next().unwrap_or_default()))
            }
            Call::RexResize { block, .. } => Some(format!("{block} sized")),
            _ => None,
        };
        let mut all: Vec<String> = take_asked().into_iter().filter_map(one).collect();
        all.dedup();
        sent.set(all.join(", "));
    });

    cleanup(move || {
        host.end();
        let _ = std::fs::remove_dir_all(&root);
    });

    let focused = move || rex_open.picked().map(|(_, pane)| pane.block_id).unwrap_or_default();
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(text(move || format!("focused {}", focused())))
        .child(text(move || format!("tracked {}", tracked.get())))
        .child(text(move || format!("sent [{}]", sent.get())))
        .child(super::super::main_view(desk, rex_open))
}

#[test]
fn a_program_that_tracks_the_mouse_hears_it_and_a_button_focuses_its_pane_but_a_move_does_not() -> Result<(), String> {
    let mut cfg = EngineConfig::new(Root::of::<TwoPanes>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(nsh_core::geometry::Points(1600.0), nsh_core::geometry::Points(1000.0));
    let mut app = Headless::start(cfg).map_err(|why| why.to_string())?;
    // What takes the mouse over the rows, only while the program tracks it.
    let program = "id:terminal-mouse";
    app.wait_for("id:rex-terminal-block:working")?;
    app.wait_for("text:focused block:idle")?;
    app.press_keys(&["f7"])?;
    app.wait_for("text:tracked true")?;
    app.wait_for(program)?;

    app.hover(program)?;
    app.press_keys(&["f8"])?;
    app.wait_for("text:sent [block:working ESC[<35]")?;
    app.wait_for("text:focused block:idle")?;

    // The left button goes down, moves and comes up.
    app.drag(program, point(px(40.0), px(0.0)), DragOptions::default())?;
    app.press_keys(&["f8"])?;
    // A button, unlike a move, is the person using the pane: it takes this window's size and the focus.
    app.wait_for(r"text:/^sent .block:working sized, block:working ESC.<0, .*ESC.<32, .*ESC.<0.$/")?;
    app.wait_for("text:focused block:working")?;
    Ok(())
}
