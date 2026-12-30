#![allow(unused_imports)]

use icebow_proto::{
    ProjectId, RexBlockInfo, RexHostDetail, RexHostState, RexListSnapshot, RexPaneSnapshot, RexSessionInfo,
};
use nsh_core::prelude::*;

use super::super::{
    RexPaneRow, RexRowState, RexTarget, build_handoff_prompt, choose_initial_target, flatten_panes, group_sessions,
    host_icon, match_project_for_pwd, matches_query, matches_session_query, pane_subtitle,
    prompt::{
        BlockedMode, BlockedPromptStabilizer, PromptAction, attention_caption, blocked_signature,
        classify_blocked_prompt, encode_prompt_action, select_blocked_screen,
    },
    split::{PaneHeaderActions, SPLIT_GUTTER, pane_actions_view, pane_head_height},
    status_badge,
    titles::{sidebar_pane_title, sidebar_session_title},
    view::{
        AttentionCallbacks, FolderChoice, bind_terminal_autofocus, blocked_attention_banner, context_strip_view,
        mobile_pane_menu_items, new_pane_form, resolve_swipe_tab_step, top_bar_panes_strip,
    },
    watched_blocks_for_list,
};
use super::sample_snapshot;
use crate::ui::{GitHubTone, Listing, PAGER_PAGE_GAP};

#[test]
fn ipad_swipe_reveals_next_pane_side_by_side_without_clipping() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IpadSideBySideSwipeBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-side-by-side-ipad-{}", std::process::id()));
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
                focused_block_id: Some("block:idle".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
                block_ids: vec!["block:idle".into()],
                floating_layers: Vec::new(),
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

    let mut cfg = EngineConfig::new(Root::of::<IpadSideBySideSwipeBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-pane-block:idle")?;

    let nodes = app.screen().layout_nodes();
    let find_node = |id: &str| {
        nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .cloned()
            .ok_or_else(|| format!("missing layout node `{id}`"))
    };
    let pager = find_node("rex-terminal-pager")?;
    let stage = find_node("rex-split-stage")?;
    let first_before = find_node("rex-split-pane-block:idle")?;
    let next_before = find_node("rex-split-pane-block:blocked")?;

    assert!(pager.clips, "outer pager must clip to the viewport");
    assert!(!stage.clips, "sliding rex-split-stage must NOT clip adjacent panes (overflow_hidden regression)");
    assert!(!next_before.hidden, "immediate next pane must be pre-laid-out offscreen, not display:none");

    let expected_gap = PAGER_PAGE_GAP;
    let actual_gap =
        next_before.bounds.origin.x.0 - (first_before.bounds.origin.x.0 + first_before.bounds.size.width.0);
    assert!(
        (actual_gap - expected_gap).abs() < 1.5,
        "next pane must sit right next to current pane across gap={expected_gap}: actual_gap={actual_gap}, first={:?}, next={:?}",
        first_before.bounds,
        next_before.bounds
    );
    assert!(
        (next_before.bounds.origin.y.0 - first_before.bounds.origin.y.0).abs() < 0.5
            && (next_before.bounds.size.width.0 - first_before.bounds.size.width.0).abs() < 0.5
            && (next_before.bounds.size.height.0 - first_before.bounds.size.height.0).abs() < 0.5,
        "next pane size & vertical alignment must match current pane: first={:?}, next={:?}",
        first_before.bounds,
        next_before.bounds
    );

    // Swiping left settles the next pane seamlessly onto the active slot and parks the previous pane to its left.
    app.drag("id:rex-split-pane-block:idle", Point::new(Points(-320.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("id:rex-split-pane-block:blocked")?;
    let after_nodes = app.screen().layout_nodes();
    let settled = after_nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("rex-split-pane-block:blocked"))
        .ok_or("missing settled next pane")?;
    let prev_after = after_nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("rex-split-pane-block:idle"))
        .ok_or("missing previous pane after swipe")?;
    assert!(
        (settled.bounds.origin.x.0 - first_before.bounds.origin.x.0).abs() < 1.0,
        "settled next pane did not land on active origin: expected={}, got={:?}",
        first_before.bounds.origin.x.0,
        settled.bounds
    );
    let prev_gap = settled.bounds.origin.x.0 - (prev_after.bounds.origin.x.0 + prev_after.bounds.size.width.0);
    assert!(
        !prev_after.hidden && (prev_gap - expected_gap).abs() < 1.5,
        "previous pane must stay parked immediately to the left across gap={expected_gap}: prev_gap={prev_gap}, prev={:?}, settled={:?}",
        prev_after.bounds,
        settled.bounds
    );
    Ok(())
}

#[test]
fn iphone_swipe_reveals_next_pane_side_by_side_and_settles() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IphoneSideBySideSwipeBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-side-by-side-iphone-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        host.rex_list().set(Some(sample_snapshot()));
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

    let mut cfg = EngineConfig::new(Root::of::<IphoneSideBySideSwipeBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-phone-pane-block:idle")?;

    let nodes = app.screen().layout_nodes();
    let find_node = |id: &str| {
        nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .cloned()
            .ok_or_else(|| format!("missing phone layout node `{id}`"))
    };
    let pager = find_node("rex-terminal-pager")?;
    let first_before = find_node("rex-phone-pane-block:idle")?;
    let next_before = find_node("rex-phone-pane-block:blocked")?;
    let stage = nodes.iter().find(|n| n.id == first_before.parent).ok_or("missing phone pager stage")?;

    assert!(pager.clips, "phone outer pager must clip to viewport");
    assert!(!stage.clips, "phone sliding stage must NOT clip adjacent panes");
    assert!(!next_before.hidden, "immediate next phone pane must be laid out offscreen right next to current pane");
    let actual_gap =
        next_before.bounds.origin.x.0 - (first_before.bounds.origin.x.0 + first_before.bounds.size.width.0);
    assert!(
        (actual_gap - PAGER_PAGE_GAP).abs() < 1.5,
        "next phone pane must sit right next to current pane across PAGER_PAGE_GAP={PAGER_PAGE_GAP}: actual_gap={actual_gap}, first={:?}, next={:?}",
        first_before.bounds,
        next_before.bounds
    );
    assert!(
        (next_before.bounds.size.width.0 - first_before.bounds.size.width.0).abs() < 0.5
            && (next_before.bounds.size.height.0 - first_before.bounds.size.height.0).abs() < 0.5,
        "next phone pane size must match current pane: first={:?}, next={:?}",
        first_before.bounds,
        next_before.bounds
    );

    // Swiping left settles `block:blocked` onto active origin and lines up both prev (`idle`) and next (`working`).
    app.drag("id:rex-phone-pane-block:idle", Point::new(Points(-160.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("id:rex-phone-pane-block:blocked")?;
    let after_nodes = app.screen().layout_nodes();
    let find_after = |id: &str| {
        after_nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .cloned()
            .ok_or_else(|| format!("missing phone node `{id}` after swipe"))
    };
    let settled = find_after("rex-phone-pane-block:blocked")?;
    let prev_after = find_after("rex-phone-pane-block:idle")?;
    let next_after = find_after("rex-phone-pane-block:working")?;
    assert!(
        (settled.bounds.origin.x.0 - first_before.bounds.origin.x.0).abs() < 1.0,
        "settled phone pane did not land at active origin: expected={}, got={:?}",
        first_before.bounds.origin.x.0,
        settled.bounds
    );
    let prev_gap = settled.bounds.origin.x.0 - (prev_after.bounds.origin.x.0 + prev_after.bounds.size.width.0);
    let next_gap = next_after.bounds.origin.x.0 - (settled.bounds.origin.x.0 + settled.bounds.size.width.0);
    assert!(
        !prev_after.hidden && (prev_gap - PAGER_PAGE_GAP).abs() < 1.5,
        "previous phone pane must park to the left across PAGER_PAGE_GAP: prev_gap={prev_gap}"
    );
    assert!(
        !next_after.hidden && (next_gap - PAGER_PAGE_GAP).abs() < 1.5,
        "new next phone pane must line up to the right across PAGER_PAGE_GAP: next_gap={next_gap}"
    );
    Ok(())
}

#[test]
fn context_strip_fit_chip_shows_server_cols_without_fit_text_and_triggers_claim() -> Result<(), String> {
    use std::{
        rc::Rc,
        sync::{
            Arc, OnceLock,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static FITTED: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    let fitted = FITTED.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    fitted.store(0, Ordering::Relaxed);

    #[component]
    fn MobileFitChipBench() -> impl IntoElement {
        let fit_count = FITTED.get().unwrap().clone();
        let mismatch = signal(Some(crate::host::RexSizeMismatch { server: (120, 40), viewport: (48, 38) }));
        let copied = signal(false);
        let sessions = group_sessions(&sample_snapshot());
        let panes = sessions[0].panes.clone();
        let tabs = computed(move || panes.clone());
        view().w(px(390.0)).h(px(80.0)).child(dynamic(move || {
            let fit_count = fit_count.clone();
            context_strip_view(
                true,
                false,
                "~/Code/personal/rust/Icebow".into(),
                false,
                false,
                false,
                false,
                mismatch.get(),
                copied,
                || false,
                || true,
                || {},
                Rc::new(move || {
                    fit_count.fetch_add(1, Ordering::Relaxed);
                    mismatch.set(None);
                }),
                Rc::new(|| {}),
                Rc::new(|| {}),
                "block:idle".into(),
                tabs,
                Rc::new(str::to_owned),
                Rc::new(|_| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
            )
        }))
    }

    let mut cfg = EngineConfig::new(Root::of::<MobileFitChipBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(120.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-fit-size")?;

    let screen = app.screen();
    let texts = screen.texts();
    assert!(texts.contains(&"120c"), "expected server column label `120c`, got: {texts:?}");
    assert!(!texts.iter().any(|t| t.contains("Fit")), "fit chip must not render visible `Fit` text: {texts:?}");
    app.wait_for("label:Fit terminal to this screen (120 by 40)")?;

    app.press("id:rex-fit-size")?;
    assert_eq!(fitted.load(Ordering::Relaxed), 1);
    app.wait_for_gone("id:rex-fit-size", Duration::from_secs(2))?;
    Ok(())
}

#[test]
fn group_by_server_preserves_empty_sessions_and_populates_tabs() {
    let mut snap = sample_snapshot();
    snap.hosts[0].sessions.push(RexSessionInfo {
        session_id: "sess:empty".into(),
        label: "default-session".into(),
        blocks: Vec::new(),
        ..RexSessionInfo::default()
    });

    let groups = super::super::group_by_server(&snap);
    let studio = groups.iter().find(|g| g.host_id == "studio").expect("studio server present");
    let ids: Vec<&str> = studio.sessions.iter().map(|s| s.session_id.as_str()).collect();
    assert_eq!(ids, vec!["sess:1", "sess:empty"]);
    assert_eq!(studio.sessions[0].tabs.len(), 3, "non-terminal blocks filtered out of tabs");
    assert!(studio.sessions[1].is_empty(), "empty session preserved for its No tabs row");
    assert!(studio.sessions[1].tabs.is_empty());
}

#[test]
fn filter_server_group_filters_active_tabs_and_hides_empty_sessions() {
    let mut snap = sample_snapshot();
    snap.hosts[0].sessions.push(RexSessionInfo {
        session_id: "sess:empty".into(),
        label: "default-session".into(),
        blocks: Vec::new(),
        ..RexSessionInfo::default()
    });
    let studio = super::super::group_by_server(&snap).into_iter().find(|g| g.host_id == "studio").unwrap();
    let state = |tab: &super::super::RexTabRow| super::super::AckedRexStates::default().effective_tab_state("", tab);

    // All + show empty -> both sessions, all 3 tabs in sess:1.
    let all = super::super::filter_server_group(&studio, super::super::RexFilter::All, false, state);
    assert_eq!(all.sessions.len(), 2);
    assert_eq!(all.sessions[0].tabs.len(), 3);

    // All + hide empty -> drops default-session, keeps all 3 tabs in sess:1.
    let no_empty = super::super::filter_server_group(&studio, super::super::RexFilter::All, true, state);
    assert_eq!(no_empty.sessions.len(), 1);
    assert_eq!(no_empty.sessions[0].tabs.len(), 3);

    // Active -> drops empty session AND idle tab, keeping only blocked + working tabs.
    let active = super::super::filter_server_group(&studio, super::super::RexFilter::Active, false, state);
    assert_eq!(active.sessions.len(), 1);
    let active_ids: Vec<&str> = active.sessions[0].tabs.iter().map(|t| t.window_id.as_str()).collect();
    assert_eq!(active_ids, vec!["block:blocked", "block:working"]);
}

#[test]
fn a_tab_row_says_its_folder_once_and_a_question_before_all_else() {
    use super::super::{RexRowState, sidebar::tab_detail, titles::row_titles};
    use crate::ui::Icon;

    let home = |p: &str| p.replace("/Users/shibang", "~");

    let shell_tab = super::super::RexTabRow {
        window_id: "w1".into(),
        window_label: String::new(),
        focused_block_id: Some("b1".into()),
        server_window: true,
        panes: vec![RexPaneRow {
            target: RexTarget {
                host_id: "rockymac".into(),
                host_label: "Rockymac".into(),
                session_id: "default".into(),
                session_label: "default".into(),
                block_id: "b1".into(),
                block_label: String::new(),
            },
            title: Some("zsh ~/Code/personal/rust/Icebow".into()),
            pwd: Some("/Users/shibang/Code/personal/rust/Icebow".into()),
            program_state: Some("idle".into()),
            program_kind: None,
            program_detail: None,
            process: None,
            process_ancestors: Vec::new(),
        }],
    };
    let title = row_titles(std::slice::from_ref(&shell_tab), home).remove(0);
    assert_eq!((title.name.as_str(), title.path.as_str()), ("Icebow", "~/Code/personal/rust"));
    let says = |state, session| tab_detail(&shell_tab, state, session, &title.path);
    assert_eq!(says(RexRowState::Idle, None), ("~/Code/personal/rust".into(), false));
    // The only tab of a session names the session too, and its status takes the place of the folder.
    assert_eq!(says(RexRowState::Idle, Some("Local")), ("Local \u{b7} ~/Code/personal/rust".into(), false));
    assert_eq!(says(RexRowState::Working, Some("Local")), ("Local".into(), false));
    assert_eq!(says(RexRowState::Working, None), (String::new(), false));
    assert_eq!(super::super::sidebar::tab_icon_for_pane(&shell_tab.panes[0]), (Icon::Terminal, false));

    let claude_tab = super::super::RexTabRow {
        window_id: "w2".into(),
        window_label: String::new(),
        focused_block_id: Some("b2".into()),
        server_window: true,
        panes: vec![RexPaneRow {
            target: RexTarget {
                host_id: "rockymac".into(),
                host_label: "Rockymac".into(),
                session_id: "default".into(),
                session_label: "default".into(),
                block_id: "b2".into(),
                block_label: "claude".into(),
            },
            title: Some("claude".into()),
            pwd: Some("~/Code/Icebow".into()),
            program_state: Some("blocked".into()),
            program_kind: Some("permission".into()),
            program_detail: Some("Allow cargo test?".into()),
            process: None,
            process_ancestors: Vec::new(),
        }],
    };
    let title = row_titles(std::slice::from_ref(&claude_tab), home).remove(0);
    assert_eq!((title.name.as_str(), title.path.as_str()), ("claude", "~/Code/Icebow"));
    assert_eq!(
        tab_detail(&claude_tab, RexRowState::Blocked, Some("Local"), &title.path),
        ("Allow cargo test?".into(), true)
    );
    assert_eq!(
        super::super::sidebar::tab_icon_for_pane(&claude_tab.panes[0]),
        (Icon::Tool(crate::ui::ToolIcon::Claude), true)
    );
}

#[test]
fn rex_tab_badges_stack_running_tools_front_to_back_and_resolve_homebrew_title() {
    use super::super::titles::row_titles;
    use crate::ui::{RexIconBadge, ToolIcon};

    let make_pane = |id: &str, process: Option<&str>, ancestors: &[&str]| RexPaneRow {
        target: RexTarget {
            host_id: "rockymac".into(),
            host_label: "This Mac".into(),
            session_id: "default".into(),
            session_label: "default".into(),
            block_id: id.into(),
            block_label: "shell".into(),
        },
        title: Some("shibang@RockyMac:~/Code/personal/rust/Icebow".into()),
        pwd: Some("/Users/shibang/Code/personal/rust/Icebow".into()),
        program_state: Some("idle".into()),
        program_kind: None,
        program_detail: None,
        process: process.map(str::to_owned),
        process_ancestors: ancestors.iter().map(|s| (*s).to_owned()).collect(),
    };

    // Mirrors Rex official client: left zsh pane + right focused Homebrew pane under default `Window <hex>` label.
    let mut split_tab = super::super::RexTabRow {
        window_id: "w1".into(),
        window_label: "Window aa19428e".into(),
        focused_block_id: Some("b-brew".into()),
        server_window: true,
        panes: vec![make_pane("b-zsh", Some("zsh"), &[]), make_pane("b-brew", Some("ruby"), &["brew.rb", "brew"])],
    };

    assert_eq!(
        super::super::sidebar::tab_badges(&split_tab),
        vec![RexIconBadge::Tool(ToolIcon::Homebrew), RexIconBadge::Terminal]
    );
    let title_of = |tab: &super::super::RexTabRow| {
        row_titles(std::slice::from_ref(tab), |p| p.replace("/Users/shibang", "~")).remove(0)
    };
    let title = title_of(&split_tab);
    assert_eq!((title.name.as_str(), title.path.as_str()), ("Homebrew \u{b7} Icebow", "~/Code/personal/rust"));

    // Switching focus to the zsh pane lifts Terminal to the front and tucks Homebrew behind it.
    split_tab.focused_block_id = Some("b-zsh".into());
    assert_eq!(
        super::super::sidebar::tab_badges(&split_tab),
        vec![RexIconBadge::Terminal, RexIconBadge::Tool(ToolIcon::Homebrew)]
    );
    assert_eq!(title_of(&split_tab).name, "Icebow");

    // 4-pane window caps stacked badges at 3 and prefers tool siblings ahead of duplicate shells.
    let four_pane_tab = super::super::RexTabRow {
        window_id: "w4".into(),
        window_label: "Window deadbeef".into(),
        focused_block_id: Some("b1".into()),
        server_window: true,
        panes: vec![
            make_pane("b1", Some("zsh"), &[]),
            make_pane("b2", Some("zsh"), &[]),
            make_pane("b3", Some("docker"), &[]),
            make_pane("b4", Some("cargo"), &[]),
        ],
    };
    assert_eq!(
        super::super::sidebar::tab_badges(&four_pane_tab),
        vec![RexIconBadge::Terminal, RexIconBadge::Tool(ToolIcon::Docker), RexIconBadge::Tool(ToolIcon::Cargo)]
    );
}

#[test]
fn tab_context_menu_exposes_acknowledge_continue_refresh_and_close_tab() {
    let idle = super::super::sidebar::tab_context_acts(false, false);
    let keys: Vec<&str> = idle.iter().map(|a| a.key).collect();
    assert_eq!(keys, vec!["continue", "refresh", "close"]);
    assert!(idle.last().unwrap().destructive);

    let done = super::super::sidebar::tab_context_acts(true, false);
    let keys: Vec<&str> = done.iter().map(|a| a.key).collect();
    assert_eq!(keys, vec!["acknowledge", "continue", "refresh", "close"]);

    // The only tab's row stands for its session, whose own row and menu are not there.
    let only = super::super::sidebar::tab_context_acts(false, true);
    let keys: Vec<&str> = only.iter().map(|a| a.key).collect();
    assert_eq!(keys, vec!["new-tab", "continue", "rename", "refresh", "close", "delete"]);
}

#[test]
fn a_session_is_one_row_until_it_has_a_second_tab() -> Result<(), Box<dyn std::error::Error>> {
    use std::{rc::Rc, time::Duration};

    use icebow_client::{Link, Update};
    use icebow_proto::{RexLayoutNode, RexWindowInfo};
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    /// A server whose only session has a tab for each of `folders`.
    fn listing(folders: &[&str]) -> RexListSnapshot {
        let block = |at: usize| format!("block:{at}");
        RexListSnapshot {
            hosts: vec![RexHostDetail {
                id: "studio".into(),
                label: "Studio".into(),
                host: "studio.ts.net".into(),
                enabled: true,
                state: RexHostState::Connected,
                sessions: vec![RexSessionInfo {
                    session_id: "sess:1".into(),
                    label: "Local".into(),
                    blocks: (folders.iter().enumerate())
                        .map(|(at, folder)| RexBlockInfo {
                            block_id: block(at),
                            label: "shell".into(),
                            creator_name: "com.superlogical.terminal".into(),
                            pwd: Some((*folder).into()),
                            ..RexBlockInfo::default()
                        })
                        .collect(),
                    active_window_id: Some("win:0".into()),
                    windows: (0..folders.len())
                        .map(|at| RexWindowInfo {
                            window_id: format!("win:{at}"),
                            label: format!("Window 28a2468{at}"),
                            focused_block_id: Some(block(at)),
                            zoomed_block_id: None,
                            layout: Some(RexLayoutNode::Block { block_id: block(at) }),
                            block_ids: vec![block(at)],
                            floating_layers: Vec::new(),
                        })
                        .collect(),
                }],
                ..RexHostDetail::default()
            }],
            ..RexListSnapshot::default()
        }
    }

    #[component]
    fn MergedRowsBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-merged-rows-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let open = super::super::Open::new();
        host.hear_for_test(Update::Link(Link::Connected));
        host.rex_list().set(Some(listing(&["/code/Icebow"])));
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&root);
        });

        let open_row = signal(None);
        let body = move || {
            let group = computed(move || super::super::collect_rex_servers(desk).remove(0).1);
            let lists = |id: &str, folders: &'static [&'static str]| {
                nsh_base::button()
                    .test_id(id)
                    .on_press(move || host.rex_list().set(Some(listing(folders))))
                    .child(text(id.to_owned()))
            };
            view()
                .w(px(window().width.0))
                .h(px(window().height.0))
                .child(lists("one-tab", &["/code/Icebow"]))
                .child(lists("two-tabs", &["/code/Icebow", "/code/nsh"]))
                .child(text(move || if open.picked().is_some() { "a tab is open" } else { "no tab is open" }))
                .child(super::super::sidebar_server_block(
                    desk,
                    host,
                    open,
                    group,
                    open_row,
                    Rc::new(|_, _, _, row| row),
                ))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    let (first, second) = ("id:rex-tab-studio-sess:1-win:0", "id:rex-tab-studio-sess:1-win:1");
    let (fold, add) = ("id:rex-session-studio-sess:1-toggle", "id:rex-session-add-studio-sess:1");
    for (os, idiom, width) in [(Os::Ios, Idiom::Phone, 390.0_f32), (Os::MacOs, Idiom::Desktop, 320.0_f32)] {
        let mut cfg = EngineConfig::new(Root::of::<MergedRowsBench>());
        cfg.environment.os = os;
        cfg.environment.idiom = idiom;
        cfg.environment.reduce_motion = true;
        cfg.viewport = nsh_core::Size::new(Points(width), Points(640.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

        // The only tab's row is named by its folder and has the session's `+`, which a phone keeps in
        // the row's menu.
        app.wait_for(first)?;
        app.wait_for("text:Icebow")?;
        app.wait_for("text:Local \u{b7} /code")?;
        let adds = usize::from(idiom == Idiom::Desktop);
        assert_eq!((app.screen().count(fold)?, app.screen().count(add)?), (0, adds), "{os:?}");
        if idiom == Idiom::Desktop {
            // Under the pointer the `+` takes the press, not the row it is over.
            app.hover(first)?;
            app.press(add)?;
            app.wait_for("text:no tab is open")?;
        } else {
            let menu = app.screen().layout("id:rex-server-menu-studio")?.ok_or("missing the server's menu")?.bounds;
            assert!(menu.size.width.0 >= 44.0 && menu.size.height.0 >= 44.0, "a finger must hit `...`: {menu:?}");
        }

        // A second tab puts both under a row of the session's own, which has the `+` now and folds them.
        app.press("id:two-tabs")?;
        app.wait_for(fold)?;
        app.wait_for(first)?;
        app.wait_for(second)?;
        assert_eq!(app.screen().count(add)?, 1, "{os:?}");
        app.press(fold)?;
        app.wait_for_gone(first, Duration::from_secs(2))?;
        app.wait_for_gone(second, Duration::from_secs(2))?;

        // Down to one tab again, a folded session still shows it, and the next one that comes.
        app.press("id:one-tab")?;
        app.wait_for(first)?;
        assert_eq!(app.screen().count(fold)?, 0, "{os:?}");
        app.press("id:two-tabs")?;
        app.wait_for(first)?;
        app.wait_for(second)?;
    }
    Ok(())
}

#[test]
fn iphone_rex_has_prev_pane_gates_nav_swipe_back_and_switches_to_left_pane() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::{
        desk::Desk,
        ui::{stack, stacked},
    };

    #[component]
    fn IphoneSwipeBackGateBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-swipe-back-gate-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        host.rex_list().set(Some(sample_snapshot()));
        // Start on pane index 1 (`block:blocked`) so pane index 0 (`block:idle`) sits to its left.
        rex_open.pick(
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

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        let under = stacked("under", None, || {}, view().flex_1().child(text("REX_LIST_PAGE")));
        let over = dynamic(move || {
            let active = rex_open.active()?;
            let key = active.page_key();
            Some(untracked(move || {
                stacked(key, None, move || rex_open.close(), super::super::main_view(desk, rex_open))
                    .pop_on_back(true)
                    .pop_on_swipe(move || !rex_open.has_prev_pane())
            }))
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(stack(under, over)).child(text(move || {
            let block = rex_open.picked().map(|(_, t)| t.block_id).unwrap_or_else(|| "none".into());
            let prev = rex_open.has_prev_pane();
            format!("STATE:{block}:prev={prev}")
        }))
    }

    let mut cfg = EngineConfig::new(Root::of::<IphoneSwipeBackGateBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // On pane 1 (`block:blocked`), a left pane exists so `has_prev_pane()` is true (`pop_on_swipe` disabled).
    app.wait_for("STATE:block:blocked:prev=true")?;

    // Swiping rightward switches to the left pane (`block:idle`) instead of quitting to the list,
    // and once on pane 0, `has_prev_pane()` flips to false so swipe-back re-enables.
    app.drag("id:rex-phone-pane-block:blocked", Point::new(Points(160.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("STATE:block:idle:prev=false")?;

    // Swiping leftward returns to pane 1 (`block:blocked`) and disables swipe-back again.
    app.drag("id:rex-phone-pane-block:idle", Point::new(Points(-160.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("STATE:block:blocked:prev=true")?;

    // Back button (`pop_on_back`) still returns to the session list even while `pop_on_swipe` is disabled.
    app.back()?;
    app.wait_for("REX_LIST_PAGE")?;
    app.wait_for("STATE:none:prev=false")?;
    Ok(())
}

#[test]
fn iphone_rex_swipe_commits_immediately_so_rapid_back_swipe_switches_pane_instead_of_quitting()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::{
        desk::Desk,
        ui::{stack, stacked},
    };

    #[component]
    fn IphoneRapidBackSwipeBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-rapid-back-swipe-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        host.rex_list().set(Some(sample_snapshot()));
        // Start on pane 0 (`block:idle`), where `has_prev_pane()` is false and `pop_on_swipe` is enabled.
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

        let under = stacked("under", None, || {}, view().flex_1().child(text("REX_LIST_PAGE")));
        let over = dynamic(move || {
            let active = rex_open.active()?;
            let key = active.page_key();
            Some(untracked(move || {
                stacked(key, None, move || rex_open.close(), super::super::main_view(desk, rex_open))
                    .pop_on_back(true)
                    .pop_on_swipe(move || !rex_open.has_prev_pane())
            }))
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(stack(under, over)).child(text(move || {
            let block = rex_open.picked().map(|(_, t)| t.block_id).unwrap_or_else(|| "none".into());
            let prev = rex_open.has_prev_pane();
            format!("STATE:{block}:prev={prev}")
        }))
    }

    let mut cfg = EngineConfig::new(Root::of::<IphoneRapidBackSwipeBench>());
    cfg.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("STATE:block:idle:prev=false")?;

    // Pause the manual clock so the commit spring stays mid-flight after release instead of running
    // to rest: `open.switch_pane`, `has_prev_pane()`, the bottom tab pill, and `pop_on_swipe` must
    // ALL update immediately on release without waiting for the spring's ~0.8s sub-pixel tail.
    app.pause_clock()?;
    app.drag("id:rex-terminal-pager", Point::new(Points(-160.0), Points(0.0)), DragOptions::default())?;
    assert!(
        app.screen().texts().contains(&"STATE:block:blocked:prev=true"),
        "pane switch and has_prev_pane() must commit immediately on swipe release while spring is still running; got {:?}",
        app.screen().texts()
    );

    // Advance only 100ms (still mid-spring, well short of the ~800ms spring tail) and immediately
    // swipe rightward: `pan_enabled` must stay active so the pager catches the mid-flight spring
    // and switches back to `block:idle` instead of dropping the gesture to iOS content swipe-back.
    app.run_for(std::time::Duration::from_millis(100))?;
    app.drag("id:rex-terminal-pager", Point::new(Points(160.0), Points(0.0)), DragOptions::default())?;
    assert!(
        app.screen().texts().contains(&"STATE:block:idle:prev=false"),
        "rapid rightward swipe during mid-flight spring must switch back to pane 0 immediately; got {:?}",
        app.screen().texts()
    );

    // Resume the clock and confirm a normal swipe still settles cleanly onto pane 1.
    app.resume_clock()?;
    app.drag("id:rex-terminal-pager", Point::new(Points(-160.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("STATE:block:blocked:prev=true")?;
    Ok(())
}

#[test]
fn cross_host_rex_dedup_collapses_same_server_and_prefers_local_connected_host() {
    use super::super::dedup::{DedupCandidate, dedup_blocked_fallback, dedup_candidates};
    use crate::host::RexServerIdentity;

    let mac_detail = RexHostDetail {
        id: "rockymac-rex".into(),
        label: "rockymac-rex".into(),
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        enabled: true,
        state: RexHostState::Connected,
        sessions: vec![RexSessionInfo {
            session_id: "session:01a26a22-9f34-7822-80ac-44c89a39ff7a".into(),
            label: "default".into(),
            ..RexSessionInfo::default()
        }],
        ..RexHostDetail::default()
    };
    // Remote PC running an older icebowd without `server_host_id` connecting to the same Rex server.
    let pc_detail = RexHostDetail {
        id: "rockymac-rex".into(),
        label: "rockymac-rex".into(),
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        enabled: true,
        state: RexHostState::Connected,
        sessions: vec![RexSessionInfo {
            session_id: "session:01a26a22-9f34-7822-80ac-44c89a39ff7a".into(),
            label: "default".into(),
            ..RexSessionInfo::default()
        }],
        ..RexHostDetail::default()
    };

    // Put remote PC first in the raw input to prove priority prefers local RockyMac (`elsewhere = false`).
    let (kept, seen) = dedup_candidates(vec![
        DedupCandidate {
            priority: (false, true, true, false, 0, 0),
            identity: RexServerIdentity::from_detail(&pc_detail, Some("taild4099.ts.net".into())),
            value: "ROCKYPC",
        },
        DedupCandidate {
            priority: (false, false, true, false, 1, 0),
            identity: RexServerIdentity::from_detail(&mac_detail, Some("taild4099.ts.net".into())),
            value: "RockyMac",
        },
    ]);
    assert_eq!(kept, vec!["RockyMac"]);

    // Short MagicDNS name vs full `.ts.net` FQDN on the same port collapses even with 0 sessions.
    let short_id = RexServerIdentity {
        server_host_id: None,
        host: "rockymac-rex".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    let fqdn_id = RexServerIdentity {
        server_host_id: None,
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    assert!(short_id.same_server(&fqdn_id));

    // Mixed local unix:// socket and remote Tailscale endpoint collapse when sharing a session UUID
    // or matching `server_host_id`.
    let unix_same_sess = RexServerIdentity {
        server_host_id: None,
        host: "unix:///tmp/rex.sock".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: vec!["session:01a26a22-9f34-7822-80ac-44c89a39ff7a".into()],
    };
    assert!(unix_same_sess.same_server(&seen[0]));

    let unix_same_host_id = RexServerIdentity {
        server_host_id: Some("rex-host-abc".into()),
        host: "unix:///tmp/rex.sock".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    let ts_same_host_id = RexServerIdentity {
        server_host_id: Some("rex-host-abc".into()),
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    assert!(unix_same_host_id.same_server(&ts_same_host_id));

    // Two distinct local unix:// Rex servers on different machines MUST NOT collapse.
    let unix_mac = RexServerIdentity {
        server_host_id: None,
        host: "unix:///tmp/rex.sock".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: vec!["session:mac-1".into()],
    };
    let unix_linux = RexServerIdentity {
        server_host_id: None,
        host: "unix:///tmp/rex.sock".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: vec!["session:linux-1".into()],
    };
    assert!(!unix_mac.same_server(&unix_linux));

    // Distinct explicit `server_host_id`s never collapse even if they somehow shared anything else.
    let diff_a = RexServerIdentity {
        server_host_id: Some("host-a".into()),
        host: "rex.taild4099.ts.net".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    let diff_b = RexServerIdentity {
        server_host_id: Some("host-b".into()),
        host: "rex.taild4099.ts.net".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    assert!(!diff_a.same_server(&diff_b));

    // Connected remote host beats a disconnected local host with stale cached data.
    let (kept_conn, _) = dedup_candidates(vec![
        DedupCandidate {
            priority: (true, false, true, false, 0, 0),
            identity: RexServerIdentity::from_detail(&mac_detail, None),
            value: "OfflineMac",
        },
        DedupCandidate {
            priority: (false, true, true, false, 1, 0),
            identity: RexServerIdentity::from_detail(&pc_detail, None),
            value: "OnlinePC",
        },
    ]);
    assert_eq!(kept_conn, vec!["OnlinePC"]);

    // Fallback blocked counts ignore servers already represented in loaded lists and deduplicate
    // remaining unloaded hosts pointing at the same Rex server.
    let extra_status = icebow_proto::RexHostStatus {
        id: "linux-rex".into(),
        label: "linux-rex".into(),
        host: "linux-rex.taild4099.ts.net".into(),
        port: 443,
        enabled: true,
        blocked_count: 2,
        ..icebow_proto::RexHostStatus::default()
    };
    let dup_seen_status = icebow_proto::RexHostStatus {
        id: "rockymac-rex".into(),
        label: "rockymac-rex".into(),
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        enabled: true,
        blocked_count: 1,
        ..icebow_proto::RexHostStatus::default()
    };
    let fallback = dedup_blocked_fallback(
        &seen,
        vec![
            DedupCandidate {
                priority: (false, true, true, false, 1, 0),
                identity: RexServerIdentity::from_status(&dup_seen_status, None),
                value: 1,
            },
            DedupCandidate {
                priority: (false, false, true, false, 0, 1),
                identity: RexServerIdentity::from_status(&extra_status, None),
                value: 2,
            },
            DedupCandidate {
                priority: (false, true, true, false, 1, 1),
                identity: RexServerIdentity::from_status(&extra_status, None),
                value: 2,
            },
        ],
    );
    assert_eq!(fallback, 2);
}

#[test]
fn resolve_rex_host_presentation_uses_this_mac_on_desktop_and_real_name_on_mobile() {
    let names = ["RockyMac", "icebow-rockymac.taild4099.ts.net"];

    // Desktop local host: Tailscale client name becomes "This Mac" with computer icon.
    let (label, icon, local) = super::super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "rockymac-rex.taild4099.ts.net",
        "rockymac-rex",
        None,
        None,
        false,
    );
    assert_eq!(label, "This Mac");
    assert_eq!(icon.as_deref(), Some("computer"));
    assert!(local);

    // Mobile (elsewhere = true): displays the real computer name "RockyMac" with computer icon.
    let (label, icon, local) = super::super::resolve_rex_host_presentation(
        true,
        "RockyMac",
        &names,
        "rockymac-rex.taild4099.ts.net",
        "rockymac-rex",
        None,
        None,
        false,
    );
    assert_eq!(label, "RockyMac");
    assert_eq!(icon.as_deref(), Some("computer"));
    assert!(local);

    // Local Unix socket with default label "server" resolves cleanly too.
    let (label, icon, local) = super::super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "unix:///Users/shibang/Library/Application Support/rex/server.sock",
        "server",
        None,
        None,
        true,
    );
    assert_eq!(label, "This Mac");
    assert_eq!(icon.as_deref(), Some("computer"));
    assert!(local);

    // Explicit custom label on local server is respected while still keeping the computer icon.
    let (label, icon, local) = super::super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "rockymac-rex.taild4099.ts.net",
        "Work Rig",
        None,
        None,
        true,
    );
    assert_eq!(label, "Work Rig");
    assert_eq!(icon.as_deref(), Some("computer"));
    assert!(local);

    // Remote cloud server discovered via hosts.list stays untouched.
    let (label, icon, local) = super::super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "ssh://shibang@66.112.219.194",
        "BWG",
        Some("cloud"),
        Some("rockymac-rex"),
        false,
    );
    assert_eq!(label, "BWG");
    assert_eq!(icon.as_deref(), Some("cloud"));
    assert!(!local);

    // Different Tailscale peer on the same tailnet stays untouched.
    let (label, icon, local) = super::super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "studio-rex.taild4099.ts.net",
        "studio-rex",
        None,
        None,
        false,
    );
    assert_eq!(label, "studio-rex");
    assert_eq!(icon, None);
    assert!(!local);

    // Handoff prompt keeps host_id for tool calls even when host_label is "This Mac".
    let target = RexTarget {
        host_id: "rockymac-rex".into(),
        host_label: "This Mac".into(),
        session_id: "sess:1".into(),
        session_label: "default".into(),
        block_id: "blk:1".into(),
        block_label: "shell".into(),
    };
    let prompt = super::super::build_handoff_prompt(&target, None);
    assert!(prompt.contains("on This Mac."), "{prompt}");
    assert!(prompt.contains("host=\"rockymac-rex\""), "{prompt}");
}

#[test]
fn rex_server_on_a_paired_computer_goes_by_that_computers_name() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::{Link, Update};
    use icebow_proto::{HostSettings, RexHostStatus};
    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    fn server(id: &str, label: &str) -> RexHostDetail {
        RexHostDetail {
            id: id.into(),
            label: label.into(),
            host: format!("{id}.taild4099.ts.net"),
            icon: Some("rex".into()),
            state: RexHostState::Connected,
            ..RexHostDetail::default()
        }
    }

    #[component]
    fn PairedRexNameBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-rex-paired-name-{}", std::process::id()));
            let (pc_home, mac_home) = (root.join("pc"), root.join("mac"));
            let _ = std::fs::create_dir_all(&pc_home);
            let _ = std::fs::create_dir_all(&mac_home);
            let desk = Desk::test_with_homes(&[pc_home, mac_home]);
            let hosts = untracked(|| desk.hosts());
            let (pc, mac) = (hosts[0], hosts[1]);
            pc.hear_for_test(Update::Link(Link::Connected));
            mac.hear_for_test(Update::Link(Link::Connected));
            pc.hear_for_test(Update::Settings(Box::new(HostSettings {
                name: "ROCKYPC".into(),
                ..HostSettings::default()
            })));
            mac.hear_for_test(Update::Host("RockyMac".into()));
            mac.hear_for_test(Update::Settings(Box::new(HostSettings {
                name: "RockyMac".into(),
                rex_hosts: vec![RexHostStatus {
                    id: "server".into(),
                    host: "unix:///tmp/server.sock".into(),
                    server_host_id: Some("macs-own".into()),
                    is_local: true,
                    ..RexHostStatus::default()
                }],
                ..HostSettings::default()
            })));
            pc.rex_list().set(Some(RexListSnapshot {
                hosts: vec![
                    server("rockymac-rex", "rockymac-rex"),
                    RexHostDetail {
                        server_host_id: Some("macs-own".into()),
                        ..server("macbookpro-rex", "macbookpro-rex")
                    },
                    server("rockymac-rex-1", "Work Rig"),
                    server("studio-rex", "studio-rex"),
                ],
                ..RexListSnapshot::default()
            }));
            cleanup(move || {
                pc.end();
                mac.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            let shown = move || {
                let servers = super::super::collect_rex_servers(desk);
                let named = servers.iter().map(|(_, group)| {
                    let icon = group.host_icon.as_deref().unwrap_or_default();
                    format!("{}={}/{icon}/{:?}", group.host_id, group.display_name(), group.home)
                });
                named.collect::<Vec<_>>().join(", ")
            };
            view().child(text(shown))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<PairedRexNameBench>());
    cfg.viewport = nsh_core::Size::new(Points(900.0), Points(200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    // The Mac reports `macbookpro-rex` as its own, though the address does not name it. A name someone
    // gave, and a server on a computer that is not paired, stay as they are; that one comes last.
    app.wait_for(
        "text:macbookpro-rex=RockyMac/computer/PairedComputer, rockymac-rex=RockyMac/computer/PairedComputer, \
         rockymac-rex-1=Work Rig/computer/PairedComputer, studio-rex=studio-rex/rex/Elsewhere",
    )?;
    Ok(())
}

#[test]
fn a_phone_lists_your_computers_before_other_servers_as_a_computer_does() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::{Link, Update};
    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    /// `BWG`, a server on the internet, and the Rex of the computer that reports them.
    fn listing() -> RexListSnapshot {
        let server = |id: &str, host: &str, is_local: bool| RexHostDetail {
            id: id.into(),
            label: id.into(),
            host: host.into(),
            state: RexHostState::Connected,
            is_local,
            ..RexHostDetail::default()
        };
        RexListSnapshot {
            hosts: vec![
                server("BWG", "ssh://me@203.0.113.7", false),
                server("Workshop", "unix:///tmp/server.sock", true),
            ],
            ..RexListSnapshot::default()
        }
    }

    #[component]
    fn ServerOrderBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-rex-server-order-{}", std::process::id()));
            // The first is the computer the app runs on, and the second a paired one: all a phone has.
            let homes = [root.join("own"), root.join("paired")];
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let desk = Desk::test_with_homes(&homes);
            let hosts = untracked(|| desk.hosts());
            let (own, paired) = (hosts[0], hosts[1]);
            for host in [own, paired] {
                host.hear_for_test(Update::Link(Link::Connected));
            }
            cleanup(move || {
                own.end();
                paired.end();
                let _ = std::fs::remove_dir_all(&root);
            });
            let asked = signal(false);
            effect(move || {
                let (lists, not) = if asked.get() { (own, paired) } else { (paired, own) };
                not.rex_list().set(None);
                lists.rex_list().set(Some(listing()));
            });
            let shown = move || {
                let servers = super::super::collect_rex_servers(desk);
                let ids = servers.iter().map(|(_, group)| format!("{}/{:?}", group.host_id, group.home));
                ids.collect::<Vec<_>>().join(", ")
            };
            let on_the_computer = nsh_base::button().test_id("on-the-computer").on_press(move || asked.set(true));
            view().child(on_the_computer.child(text("on the computer"))).child(text(shown))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<ServerOrderBench>());
    cfg.viewport = nsh_core::Size::new(Points(900.0), Points(200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:Workshop/PairedComputer, BWG/Elsewhere")?;
    app.press("id:on-the-computer")?;
    app.wait_for("text:Workshop/ThisComputer, BWG/Elsewhere")?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
#[test]
fn rex_terminal_cursor_blinks_after_ghostty_snapshot_restore_and_respects_live_modes()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_base::{TerminalApi, TerminalEvent};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    fn encode_snap(bytes: &[u8]) -> Vec<u8> {
        let mut server = ghostty_vt::terminal::Terminal::new(ghostty_vt::terminal::Options {
            cols: 40,
            rows: 10,
            max_scrollback: 100,
        })
        .unwrap();
        server.vt_write(bytes);
        ghostty_vt::snapshot::encode(&server).unwrap().as_ref().to_vec()
    }

    #[component]
    fn RexCursorBlinkBench() -> impl IntoElement {
        crate::screens::terminal::emulators();
        let root = std::env::temp_dir().join(format!(
            "icebow-rex-blink-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        let prefs = crate::prefs::Prefs::start(root.clone());
        let term = component_ref::<nsh_base::Terminal>();
        let status = signal(String::from("init"));
        let refresh = move || {
            let blinking = term.api::<TerminalApi>().is_some_and(|api| api.cursor_blinking());
            status.set(format!("REX_BLINK:{blinking}"));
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
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-restore-shell").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let snap = encode_snap(b"zsh% ");
                                    let _ = api.restore_snapshot(&snap);
                                    api.focus();
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-restore-hidden").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let snap = encode_snap(b"\x1b[?25l> \x1b[7m \x1b[0m");
                                    let _ = api.restore_snapshot(&snap);
                                    api.focus();
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-live-steady").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[2 q");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-live-reset").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[0 q");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-pref-off").on_press(move || {
                            prefs.set_terminal_cursor_blink(false);
                            refresh();
                        }))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-poll").on_press(refresh)),
                )
                .child(
                    nsh_base::terminal()
                        .component_ref(&term)
                        .answers(false)
                        .auto_resize(false)
                        .scrollback(5000)
                        .font_size(px(13.0))
                        .line_height(px(17.0))
                        .cursor_class("bg-foreground/60")
                        .cursor_blink(crate::prefs::terminal_cursor_blink)
                        .test_id("rex-blink-term")
                        .flex_1()
                        .min_h(px(0.0))
                        .on_resize(|_: &TerminalEvent| {}),
                )
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<RexCursorBlinkBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = nsh_core::Size::new(Points(700.0), Points(320.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-blink-term")?;

    // Restoring a default non-blinking Rex server GHOSTSNP snapshot still blinks when focused.
    app.press("id:rex-restore-shell")?;
    app.wait_for("text:/zsh%/")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:true")?;
    assert_eq!(app.screen().count("id:terminal-cursor")?, 1);

    // Live DECSCUSR steady / reset sequences after snapshot take effect immediately.
    app.press("id:rex-live-steady")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:false")?;
    app.press("id:rex-live-reset")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:true")?;

    // Disabling the preference turns off blinking in Rex immediately.
    app.press("id:rex-pref-off")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:false")?;

    // Hidden-cursor TUI snapshot (DECTCEM off) never renders or blinks the hardware cursor.
    app.press("id:rex-restore-hidden")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:false")?;
    assert_eq!(app.screen().count("id:terminal-cursor")?, 0);

    Ok(())
}

#[test]
fn rex_drag_overlay_clears_finger_and_clamps_inside_safe_area_bounds() {
    use nsh_core::geometry::{Bounds, Point, Points, Size};

    // iPhone container inset 59pt below the Dynamic Island (`origin = (0, 59)`, `size = (393, 759)`).
    let phone_container = Bounds::new(Point::new(Points(0.0), Points(59.0)), Size::new(Points(393.0), Points(759.0)));
    let pill = (160.0, 32.0);

    // 1. Mid-screen touch: pill is horizontally centered and its bottom clears `page.y` by 68pt.
    let mid_page = Point::new(Points(196.0), Points(480.0));
    let (x, y) = super::super::sidebar::rex_drag_overlay_position(mid_page, phone_container, pill, true);
    let page_bottom = phone_container.origin.y.0 + y + pill.1;
    assert!((x - (196.0 - 80.0)).abs() < 0.5, "expected centered x, got {x}");
    assert!(
        mid_page.y.0 - page_bottom >= 67.5,
        "pill bottom ({page_bottom}) must clear touch y ({}) by at least 68pt",
        mid_page.y.0
    );

    // 2. Starting drag at bottom-right `+` FAB: pill clamps inside right edge (`12pt` margin).
    let fab_page = Point::new(Points(350.0), Points(760.0));
    let (fab_x, fab_y) = super::super::sidebar::rex_drag_overlay_position(fab_page, phone_container, pill, true);
    assert!(fab_x + pill.0 <= phone_container.size.width.0 - 11.5, "right edge overflow: {fab_x}");
    assert!(fab_page.y.0 - (phone_container.origin.y.0 + fab_y + pill.1) >= 67.5);

    // 3. Near left edge: pill clamps inside left edge (`12pt` margin).
    let (left_x, _) = super::super::sidebar::rex_drag_overlay_position(
        Point::new(Points(20.0), Points(400.0)),
        phone_container,
        pill,
        true,
    );
    assert!((left_x - 12.0).abs() < 0.5, "expected left clamp at 12pt, got {left_x}");

    // 4. Hovering near the very top edge where above-finger clearance collapses: the pill moves
    // beside the finger (left/right) or below it when centered so it never sits under the fingertip.
    let assert_clear_of_finger = |touch: Point<Points>, label: &str| {
        let (px_x, px_y) = super::super::sidebar::rex_drag_overlay_position(touch, phone_container, pill, true);
        let page_x = phone_container.origin.x.0 + px_x;
        let page_y = phone_container.origin.y.0 + px_y;
        assert!(
            px_x >= 11.5 && px_x + pill.0 <= phone_container.size.width.0 - 11.5 && px_y >= 7.5,
            "{label}: pill out of safe bounds ({px_x}, {px_y})"
        );
        let clear_above = touch.y.0 - (page_y + pill.1) >= 43.5;
        let clear_below = page_y - touch.y.0 >= 43.5;
        let clear_right = page_x - touch.x.0 >= 43.5;
        let clear_left = touch.x.0 - (page_x + pill.0) >= 43.5;
        assert!(
            clear_above || clear_below || clear_right || clear_left,
            "{label}: pill ({page_x}..{}, {page_y}..{}) overlaps finger at ({}, {})",
            page_x + pill.0,
            page_y + pill.1,
            touch.x.0,
            touch.y.0
        );
    };
    assert_clear_of_finger(Point::new(Points(80.0), Points(105.0)), "top-left header");
    assert_clear_of_finger(Point::new(Points(310.0), Points(105.0)), "top-right header");
    assert_clear_of_finger(Point::new(Points(196.0), Points(105.0)), "top-center header");

    // 5. Desktop (`cover` below 44pt title bar): pill clears cursor by 16pt instead of landing under it.
    let desktop_container =
        Bounds::new(Point::new(Points(0.0), Points(44.0)), Size::new(Points(1280.0), Points(756.0)));
    let cursor = Point::new(Points(200.0), Points(260.0));
    let (dx, dy) = super::super::sidebar::rex_drag_overlay_position(cursor, desktop_container, (160.0, 28.0), false);
    let desktop_bottom = desktop_container.origin.y.0 + dy + 28.0;
    assert!((dx - 120.0).abs() < 0.5);
    assert!((cursor.y.0 - desktop_bottom - 16.0).abs() < 0.5, "expected 16pt clearance above cursor");
}

#[test]
fn rex_target_titles_never_leak_raw_block_uuid() {
    let raw = RexTarget {
        host_id: "rockymac-rex".into(),
        host_label: "RockyMac".into(),
        session_id: "sess:local".into(),
        session_label: "Local".into(),
        block_id: "block:23e2a2d5-1d44-79e3-9e34-01a26a47170e".into(),
        block_label: String::new(),
    };
    assert_eq!(raw.bar_pane_name(), "Local");
    assert_eq!(raw.display_name(), "Local");

    let named = RexTarget { block_label: "shell".into(), ..raw };
    assert_eq!(named.bar_pane_name(), "Local \u{00b7} shell");
    assert_eq!(named.display_name(), "Local / shell");
}

#[test]
fn session_panes_and_groups_follow_window_order_not_raw_block_order() {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};

    let mut snap = sample_snapshot();
    // Raw `blocks` order is `[block:idle, block:blocked, block:working]`, while `windows` places
    // `block:working` first, then a split window `[block:blocked | block:idle]` second.
    snap.hosts[0].sessions[0].windows = vec![
        RexWindowInfo {
            window_id: "win:first".into(),
            label: "first".into(),
            focused_block_id: Some("block:working".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:working".into() }),
            block_ids: vec!["block:working".into()],
            floating_layers: Vec::new(),
        },
        RexWindowInfo {
            window_id: "win:second".into(),
            label: "second".into(),
            focused_block_id: Some("block:blocked".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:blocked".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
            }),
            block_ids: vec!["block:blocked".into(), "block:idle".into()],
            floating_layers: Vec::new(),
        },
    ];

    let expected = ["block:working", "block:blocked", "block:idle"];
    let panes = super::super::session_panes(&snap, "studio", "Studio", "sess:1");
    let pane_ids: Vec<&str> = panes.iter().map(|p| p.target.block_id.as_str()).collect();
    assert_eq!(pane_ids, expected, "session_panes must follow window + layout order");

    let grouped = group_sessions(&snap);
    let grouped_ids: Vec<&str> = grouped[0].panes.iter().map(|p| p.target.block_id.as_str()).collect();
    assert_eq!(grouped_ids, expected, "group_sessions panes must match window tab order");

    let servers = super::super::group_by_server(&snap);
    let studio = servers.iter().find(|s| s.host_id == "studio").expect("studio server");
    let server_pane_ids: Vec<&str> = studio.sessions[0].panes.iter().map(|p| p.target.block_id.as_str()).collect();
    assert_eq!(server_pane_ids, expected, "group_by_server panes must match window tab order");

    // Phone watched neighbors for the first window (`block:working`) must watch `block:blocked`
    // (its immediate right neighbor in window order), not `block:idle`.
    let watched = watched_blocks_for_list(&snap, &panes[0].target, false, false);
    assert_eq!(watched, vec!["block:working", "block:blocked"]);
}

#[test]
fn phone_rex_minimap_and_dock_follow_window_order_when_blocks_differ() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexWindowInfo};
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn PhoneMinimapOrderBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-phone-minimap-order-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::super::Open::new();

        // Reproduce the live Rex state where `blocks` lists `block:asnap` before `block:icebow`,
        // while `windows` orders `block:icebow` first (left) and `block:asnap` second (right).
        let snap = RexListSnapshot {
            hosts: vec![RexHostDetail {
                id: "studio".into(),
                label: "Studio".into(),
                host: "studio.ts.net".into(),
                port: 443,
                enabled: true,
                notify_blocked: true,
                state: RexHostState::Connected,
                client_label: Some("icebow".into()),
                error: None,
                sessions: vec![RexSessionInfo {
                    session_id: "sess:local".into(),
                    label: "Local".into(),
                    active_window_id: Some("win:icebow".into()),
                    blocks: vec![
                        RexBlockInfo {
                            block_id: "block:asnap".into(),
                            label: "shell".into(),
                            creator_name: "com.superlogical.terminal".into(),
                            title: Some("zsh".into()),
                            pwd: Some("~/Code/aSnap".into()),
                            ..RexBlockInfo::default()
                        },
                        RexBlockInfo {
                            block_id: "block:icebow".into(),
                            label: "shell".into(),
                            creator_name: "com.superlogical.terminal".into(),
                            title: Some("zsh".into()),
                            pwd: Some("~/Code/Icebow".into()),
                            ..RexBlockInfo::default()
                        },
                    ],
                    windows: vec![
                        RexWindowInfo {
                            window_id: "win:icebow".into(),
                            label: "Window 1".into(),
                            focused_block_id: Some("block:icebow".into()),
                            zoomed_block_id: None,
                            layout: Some(RexLayoutNode::Block { block_id: "block:icebow".into() }),
                            block_ids: vec!["block:icebow".into()],
                            floating_layers: Vec::new(),
                        },
                        RexWindowInfo {
                            window_id: "win:asnap".into(),
                            label: "Window 2".into(),
                            focused_block_id: Some("block:asnap".into()),
                            zoomed_block_id: None,
                            layout: Some(RexLayoutNode::Block { block_id: "block:asnap".into() }),
                            block_ids: vec!["block:asnap".into()],
                            floating_layers: Vec::new(),
                        },
                    ],
                }],
                ..RexHostDetail::default()
            }],
            rex_reply_hint: String::new(),
        };
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:local".into(),
                session_label: "Local".into(),
                block_id: "block:icebow".into(),
                block_label: "shell".into(),
            },
        );
        assert!(!untracked(|| rex_open.has_prev_pane()), "first window pane must have no left neighbor");

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<PhoneMinimapOrderBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-pane-tab-block:icebow")?;
    app.wait_for("id:rex-pane-tab-block:asnap")?;

    let dock_icebow = app.screen().layout("id:rex-pane-tab-block:icebow")?.ok_or("missing icebow dock tab")?.bounds;
    let dock_asnap = app.screen().layout("id:rex-pane-tab-block:asnap")?.ok_or("missing asnap dock tab")?.bounds;
    assert!(
        dock_icebow.origin.x.0 < dock_asnap.origin.x.0,
        "first window must sit left of second window in bottom dock: icebow={dock_icebow:?}, asnap={dock_asnap:?}"
    );

    // Tap the active tab pill to pulse the top-right minimap HUD and verify tile order.
    app.press("id:rex-pane-tab-block:icebow")?;
    app.wait_for("id:terminal-minimap-hud")?;
    let mm_icebow =
        app.screen().layout("id:terminal-minimap-tile-block:icebow")?.ok_or("missing icebow minimap tile")?.bounds;
    let mm_asnap =
        app.screen().layout("id:terminal-minimap-tile-block:asnap")?.ok_or("missing asnap minimap tile")?.bounds;
    assert!(
        mm_icebow.origin.x.0 < mm_asnap.origin.x.0,
        "first window must sit left of second window in minimap HUD: icebow={mm_icebow:?}, asnap={mm_asnap:?}"
    );
    Ok(())
}
