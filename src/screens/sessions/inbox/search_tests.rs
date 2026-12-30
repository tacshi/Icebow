//! Searching and filtering `Rex` above its list, under tabs that stay where they are.

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use icebow_client::{Link, Update};
use icebow_proto::{
    HostSettings, RexBlockInfo, RexHostDetail, RexHostState, RexHostStatus, RexLayoutNode, RexListSnapshot,
    RexSessionInfo, RexWindowInfo, SessionId, SessionState, SessionSummary,
};
use nsh_core::{
    geometry::{Points, Size},
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use super::{super::sessions, gone};
use crate::{desk::Desk, screens::settings};

/// The app over one Rex server with two sessions, `breakwater` at work and `lighthouse` idle, and one
/// session of Icebow's own.
fn over_rex(system: Os, device: Idiom, (width, height): (f32, f32)) -> Result<Headless, String> {
    fn rex_session(name: &str, state: Option<&str>) -> RexSessionInfo {
        let block = format!("block:{name}");
        RexSessionInfo {
            session_id: format!("sess:{name}"),
            label: name.into(),
            active_window_id: Some(format!("win:{name}")),
            windows: vec![RexWindowInfo {
                window_id: format!("win:{name}"),
                label: String::new(),
                focused_block_id: Some(block.clone()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: block.clone() }),
                block_ids: vec![block.clone()],
                floating_layers: Vec::new(),
            }],
            blocks: vec![RexBlockInfo {
                block_id: block,
                label: name.into(),
                program_state: state.map(Into::into),
                ..RexBlockInfo::default()
            }],
        }
    }

    fn over_one_server() -> View {
        static BENCHES: AtomicUsize = AtomicUsize::new(0);
        let nth = BENCHES.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("icebow-over-rex-{}-{nth}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);
        let desk = Desk::test_with_homes(std::slice::from_ref(&root));
        let host = untracked(|| desk.hosts())[0];
        host.hear_for_test(Update::Host("RockyMac".into()));
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            rex_hosts: vec![RexHostStatus {
                id: "studio".into(),
                label: "Studio".into(),
                host: "studio".into(),
                enabled: true,
                state: RexHostState::Connected,
                session_count: 2,
                ..RexHostStatus::default()
            }],
            ..HostSettings::default()
        })));
        host.hear_for_test(Update::RexList(Box::new(RexListSnapshot {
            hosts: vec![RexHostDetail {
                id: "studio".into(),
                label: "Studio".into(),
                state: RexHostState::Connected,
                sessions: vec![rex_session("lighthouse", None), rex_session("breakwater", Some("working"))],
                ..RexHostDetail::default()
            }],
            rex_reply_hint: String::new(),
        })));
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            title: "Check the tide table".into(),
            state: SessionState::Done,
            settled: false,
            turns: 1,
            ..gone(&SessionId("w-tide".into()))
        }]));
        while let Some(step) = untracked(|| settings::welcome_step(desk)) {
            desk.prefs().set_welcomed(step, true);
        }
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&root);
        });
        view().flex_1().child(sessions(desk))
    }

    #[component]
    fn OverRex() -> impl IntoElement {
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(over_one_server).into_element()
        } else {
            over_one_server().into_element()
        }
    }

    let mut cfg = EngineConfig::new(Root::of::<OverRex>());
    cfg.viewport = Size::new(Points(width), Points(height));
    cfg.environment.os = system;
    cfg.environment.idiom = device;
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("Check the tide table")?;
    app.wait_for("id:sidebar-tabs")?;
    app.settle();
    Ok(app)
}

const SEARCH_REX: &str = "label:Search Rex sessions";
const CLEAR_SEARCH: &str = "label:Stop searching";
const SOON: Duration = Duration::from_secs(3);

/// Goes from `Sessions` to `Rex`, where the field and the filter are to come in a row under the tabs,
/// which are to stay where they were. Gives the size of the filter's button.
fn goes_to_rex(app: &mut Headless, on: &str) -> Result<(f32, f32), String> {
    let bounds = |app: &Headless, what: &str| {
        let laid = app.screen().layout(what)?;
        laid.map(|laid| laid.bounds).ok_or_else(|| format!("no {what} {on}"))
    };
    let tabs = bounds(app, "id:sidebar-tabs")?;
    app.press("id:sidebar-tab-rex")?;
    app.wait_for("id:rex-filter-button")?;
    app.wait_for("lighthouse")?;
    app.settle();
    assert_eq!(bounds(app, "id:sidebar-tabs")?, tabs, "the tabs stay where they were {on}");
    let (field, filter) = (bounds(app, SEARCH_REX)?, bounds(app, "id:rex-filter-button")?);
    assert!(
        field.top().0 >= tabs.bottom().0 && filter.top().0 >= tabs.bottom().0,
        "both are under the tabs {on}: {field:?}, {filter:?}, {tabs:?}"
    );
    let off_middle = (filter.top().0 + filter.bottom().0 - field.top().0 - field.bottom().0) / 2.0;
    assert!(
        filter.left().0 >= field.right().0 && off_middle.abs() <= 1.0,
        "the filter ends the row of the field {on}: {field:?}, {filter:?}"
    );
    Ok((filter.size.width.0, filter.size.height.0))
}

/// Chooses `id` from the system's menu that screen readers find as `name`.
fn choose(app: &mut Headless, name: &str, id: &str) -> Result<(), String> {
    let screen = app.screen();
    let menu = screen.layout_nodes().into_iter().map(|node| format!("view:{}", node.id)).find(|view| {
        let menu = screen.native_component(view).ok().flatten();
        menu.is_some_and(|menu| menu.props.get("accessibilityLabel").and_then(|said| said.as_str()) == Some(name))
    });
    app.native_event(&menu.ok_or_else(|| format!("no menu is called {name}"))?, "select", id.into())
}

#[test]
fn on_a_touch_screen_rex_is_searched_and_filtered_above_its_list_and_its_tab_stays_put() -> Result<(), String> {
    for (os, idiom, size, finger) in [
        (Os::Ios, Idiom::Phone, (390.0, 844.0), 44.0),
        (Os::Android, Idiom::Phone, (412.0, 915.0), 48.0),
        (Os::Ios, Idiom::Pad, (1376.0, 1032.0), 44.0),
    ] {
        let on = format!("on {os:?} at {size:?}");
        let mut app = over_rex(os, idiom, size)?;
        assert_eq!(app.screen().count("id:search")?, 0, "sessions are searched by pulling down {on}");
        let filter = goes_to_rex(&mut app, &on)?;
        assert!(filter.0 >= finger && filter.1 >= finger, "the filter is large enough for a finger {on}: {filter:?}");

        choose(&mut app, "Filter Rex", "active")?;
        app.wait_for_gone("lighthouse", SOON)?;
        app.wait_for("breakwater")?;
        choose(&mut app, "Filter Rex, Active only", "all")?;
        app.wait_for("lighthouse")?;

        app.type_text(SEARCH_REX, "breakw")?;
        app.wait_for_gone("lighthouse", SOON)?;
        app.wait_for("breakwater")?;
        // The Search key puts the keyboard away: nothing hears what is typed after it.
        app.submit(SEARCH_REX)?;
        app.press_key("x")?;
        assert_eq!(app.screen().input_text(SEARCH_REX)?, Some("breakw"), "the field let go of the keyboard {on}");
        app.press(CLEAR_SEARCH)?;
        app.wait_for("lighthouse")?;
        app.wait_for_gone(CLEAR_SEARCH, SOON)?;

        // `Sessions` has no field to clear what was typed for `Rex`, so it must not be narrowed by it.
        app.type_text(SEARCH_REX, "breakw")?;
        app.wait_for_gone("lighthouse", SOON)?;
        app.press("id:sidebar-tab-sessions")?;
        app.wait_for_gone("id:search", SOON)?;
        app.wait_for("Check the tide table")?;
        assert_eq!(app.screen().count("text:/^Found$/")?, 0, "nothing is searched on Sessions {on}");
        app.press("id:sidebar-tab-rex")?;
        app.wait_for("lighthouse")?;
    }
    Ok(())
}

#[test]
fn in_a_narrow_window_rex_is_searched_and_filtered_under_tabs_that_stay_put() -> Result<(), String> {
    let mut app = over_rex(Os::MacOs, Idiom::Desktop, (700.0, 800.0))?;
    assert_eq!(app.screen().count("id:search")?, 0, "sessions are searched from the bar");
    goes_to_rex(&mut app, "in a narrow window")?;

    app.press("id:rex-filter-button")?;
    app.press("id:rex-filter-active")?;
    app.wait_for_gone("lighthouse", SOON)?;
    app.wait_for("breakwater")?;
    app.press("id:rex-filter-button")?;
    app.press("id:rex-filter-all")?;
    app.wait_for("lighthouse")?;

    // What is typed goes along to `Sessions`, where the field shows it with its cross.
    app.type_text(SEARCH_REX, "tide")?;
    app.wait_for("No Rex session matches")?;
    app.press("id:sidebar-tab-sessions")?;
    app.wait_for("Check the tide table")?;
    assert_eq!(app.screen().input_text("id:search")?, Some("tide"));
    app.press(CLEAR_SEARCH)?;
    app.wait_for_gone("id:search", SOON)?;
    Ok(())
}
