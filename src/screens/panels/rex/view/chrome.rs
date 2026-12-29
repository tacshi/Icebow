//! Top-bar window/pane tabs, context strip, mobile pane menu, and blocked-attention banner.

use crate::i18n::tr_string;
use crate::i18n::{Tr, tr};
use std::rc::Rc;

use icebow_proto::{RexAddMode, RexLayoutNode, RexPaneSnapshot, RexSplitDirection, clean_rex_pwd};
use nsh_base::{MenuButtonItem, input, tab as base_tab, tabs as base_tabs, theme};
use nsh_core::{geometry::Axis, prelude::*};

use super::{add_pane_for_target, close_window_for_session};
use crate::{
    desk::Desk,
    host::{Host, RexSizeMismatch},
    keybindings::{ActionId, NavZone},
    screens::panels::rex::{
        DEFAULT_READ_LINES, Open, RexPaneRow, RexRowState, RexTarget, RexWindowView, continue_in_icebow, layout,
        prompt::{BlockedMode, PromptAction},
        split::rex_fit_chip,
        tab_drag::{self, TabDragScene},
        titles::{pane_tab_titles, window_tab_titles},
    },
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, action_tooltip, button, compact, hint_on,
        hint_with_detail, icon, icon_of, icon_text_button, ink, label,
        pane_stage::tab_drag::{TabAction, TabDrag, TabPress, draggable_tab, new_tab_mark, tab_menu},
        panes, path_line, small, small_icon_button, small_icon_button_of, system_menu,
    },
};

/// Inline Rex window tabs mounted in Icebow's desktop window bar right beside the session title:
/// collapses to a quiet `+` button when the session has a single window, and expands into inline
/// window tabs + `+` once 2+ windows exist.
pub(in crate::screens) fn top_bar_panes(desk: Desk, open: Open) -> impl IntoElement {
    let state = computed(move || -> Option<(Host, RexTarget, Vec<RexWindowView>)> {
        if desk.glancing() {
            return None;
        }
        let (host, target) = open.picked()?;
        let listed = host.rex_list().with(|list| {
            list.as_ref()
                .map(|list| {
                    layout::session_windows_for_host(
                        desk,
                        host,
                        list,
                        &target.host_id,
                        &target.host_label,
                        &target.session_id,
                    )
                })
                .unwrap_or_default()
        });
        let windows = if !listed.is_empty() {
            listed
        } else {
            host.rex_cache().with(|c| {
                let snap = c.pane.as_ref().filter(|p| {
                    (p.host_id == target.host_id || p.host.eq_ignore_ascii_case(&target.host_label))
                        && p.session_id == target.session_id
                        && p.block_id == target.block_id
                });
                let id = target.block_id.clone();
                vec![RexWindowView {
                    window_id: id.clone(),
                    label: String::new(),
                    focused_block_id: Some(id.clone()),
                    zoomed_block_id: None,
                    layout: Some(RexLayoutNode::Block { block_id: id }),
                    floating_layers: Vec::new(),
                    panes: vec![RexPaneRow {
                        target: target.clone(),
                        title: snap.and_then(|s| s.title.clone()),
                        pwd: snap.and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty())),
                        program_state: snap.and_then(|s| s.program_state.clone()),
                        program_kind: snap.and_then(|s| s.program_kind.clone()),
                        program_detail: snap.and_then(|s| s.program_detail.clone()),
                        process: snap.and_then(|s| s.process.clone()),
                        process_ancestors: snap.map(|s| s.process_ancestors.clone()).unwrap_or_default(),
                    }],
                    server_window: false,
                }]
            })
        };
        Some((host, target, windows))
    });
    // The strip is built once per session and then follows it, so a tab stays the same element while
    // it is dragged and the list or the shown pane changes underneath.
    let session = computed(move || {
        state.with(|s| s.as_ref().map(|(host, t, _)| (*host, t.host_id.clone(), t.session_id.clone())))
    });
    dynamic(move || {
        let (host, ..) = session.get()?;
        Some(untracked(move || {
            let windows = computed(move || state.with(|s| s.as_ref().map(|s| s.2.clone()).unwrap_or_default()));
            let active_block_id =
                computed(move || state.with(|s| s.as_ref().map(|s| s.1.block_id.clone()).unwrap_or_default()));
            let actions = StripActions {
                adding: Rc::new(move || host.rex_cache().with(|c| c.adding_pane)),
                select: Rc::new(move |picked| open.focus_pane(desk, host, picked)),
                add: Rc::new(move || {
                    let Some((_, target, _)) = state.get_untracked() else { return };
                    let cwd = host.rex_cache().with_untracked(|c| {
                        c.panes
                            .get(&target.key())
                            .or(c.pane.as_ref())
                            .and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()))
                    });
                    add_pane_for_target(host, &target, cwd, RexAddMode::Window);
                }),
                close: Rc::new(move |closed| {
                    let active = active_block_id.get_untracked();
                    windows.with_untracked(|all| close_window_for_session(desk, host, open, all, &active, &closed));
                }),
            };
            let drag = TabDragScene { desk, host, open, windows };
            top_bar_windows_strip(windows, active_block_id, written_on(host), actions, Some(drag))
        }))
    })
}

/// Writes a path as the person reads it, with `~` for their home folder.
pub(in crate::screens::panels::rex) type Written = Rc<dyn Fn(&str) -> String>;

fn written_on(host: Host) -> Written {
    Rc::new(move |path| host.written(path).to_string())
}

/// What the window tabs do when they are used.
#[derive(Clone)]
pub(super) struct StripActions {
    adding: Rc<dyn Fn() -> bool>,
    select: Rc<dyn Fn(RexTarget)>,
    add: Rc<dyn Fn()>,
    close: Rc<dyn Fn(RexWindowView)>,
}

/// One window tab as the strip shows it.
#[derive(Clone, PartialEq)]
struct TabHead {
    index: usize,
    title: SharedString,
    /// The whole path of its folder, shown on hover.
    path: SharedString,
    selected: bool,
    window: RexWindowView,
}

impl TabHead {
    fn all(windows: &[RexWindowView], active_block_id: &str, written: &Written) -> Vec<Self> {
        let titles = window_tab_titles(windows, |path| written(path));
        windows
            .iter()
            .zip(titles)
            .enumerate()
            .map(|(index, (window, title))| Self {
                index,
                title: title.into(),
                path: window
                    .primary_pane()
                    .and_then(|p| p.pwd.as_deref())
                    .map(|pwd| written(pwd))
                    .unwrap_or_default()
                    .into(),
                selected: window.contains_block(active_block_id),
                window: window.clone(),
            })
            .collect()
    }

    fn id(&self) -> &str {
        if self.window.server_window { &self.window.window_id } else { &self.window.panes[0].target.block_id }
    }

    /// Spatial focus order among the tabs, below the `+` button's.
    fn order(&self) -> u16 {
        (100 + self.index * 10).min(185) as u16
    }
}

/// Desktop top-bar window strip: a single `+` button when 1 window exists, or a hairline divider,
/// horizontally scrollable `nsh_base::tabs()` strip, and pinned `+` button for 2+ windows. With
/// `drag`, tabs can be dragged into the pane stage, and a pane dragged up here shows its tab-to-be.
pub(super) fn top_bar_windows_strip(
    windows: Memo<Vec<RexWindowView>>,
    active_block_id: Memo<String>,
    written: Written,
    actions: StripActions,
    drag: Option<TabDragScene>,
) -> View {
    let heads =
        computed(move || windows.with(|all| active_block_id.with(|active| TabHead::all(all, active, &written))));
    let many = move || windows.with(|all| all.len() > 1);

    let (adding, adding_nav) = (actions.adding.clone(), actions.adding.clone());
    let (add, add_remote) = (actions.add.clone(), actions.add.clone());
    let add_btn =
        small_icon_button(Icon::Plus, action_tooltip(|| tr("app.sessions_bars.new_tab"), ActionId::TerminalNewTab))
            .size(px(26.0))
            .flex_shrink_0()
            .test_id("rex-pane-add")
            .disabled(move || adding())
            .on_press(move || add())
            .nav_focus_scoped_when(
                NavZone::Session,
                0,
                190,
                false,
                move || !adding_nav(),
                move || {
                    add_remote();
                    true
                },
            );

    let tabs = when(many, move || {
        let actions = actions.clone();
        let tab_list = base_tabs()
            .orientation(Some(Axis::Horizontal))
            .accessibility_label(tr("app.view_chrome.session_tabs"))
            .indicator_style(|s| {
                s.top(px(0.0)).bottom(px(0.0)).rounded(crate::ui::paint::CORNER_SM).bg(crate::ui::paint::MUTED)
            })
            .flex_row()
            .items_center()
            .gap_1()
            .child(each(
                move || heads.get(),
                |head: &TabHead| (head.index, head.id().to_owned()),
                move |head, _| window_tab(head, actions.clone(), drag),
            ));
        let sep = when(
            || !compact(),
            || {
                view()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx_0p5()
                    .flex_shrink_0()
                    .bg(|| theme().border.opacity(0.75))
                    .pointer_events(PointerEvents::None)
            },
        );
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .test_id("rex-pane-tabs")
            .child(sep)
            .child(
                scroll()
                    .horizontal()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .label(Tr("app.view_chrome.session_tabs"))
                    .child(tab_list),
            )
    });

    view()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_shrink(2.0)
        .style_when(move || !many(), |s| s.flex_shrink(0.0))
        .min_w(px(0.0))
        .window_drag(false)
        .child(tabs)
        .child(drag.map(|scene| when(move || scene.bridge().pane_becomes_tab(), || new_tab_mark("rex-new-tab-mark"))))
        .child(add_btn)
}

fn window_tab(head: ReadSignal<TabHead>, actions: StripActions, drag: Option<TabDragScene>) -> AnyElement {
    let (order, window_id, id) = head.with_untracked(|h| (h.order(), h.window.window_id.clone(), h.id().to_owned()));
    let test_key = format!("rex-pane-tab-{id}");
    let (name_key, close_key) = (format!("rex-pane-name-{id}"), format!("rex-pane-close-{id}"));
    let selected = move || head.with(|h| h.selected);
    let state = move || head.with(|h| h.window.aggregate_state());
    let press = TabPress::default();

    let choose: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(target) = head.with_untracked(|h| h.window.primary_pane().map(|p| p.target.clone())) {
            (actions.select)(target);
        }
    });
    let close: Rc<dyn Fn()> = Rc::new(move || (actions.close)(head.with_untracked(|h| h.window.clone())));

    let lead = dynamic(move || {
        Some(match state() {
            RexRowState::Blocked | RexRowState::Working | RexRowState::Error => {
                view().size(px(6.0)).flex_shrink_0().rounded_full().bg(move || state().dot_color()).into_element()
            }
            RexRowState::Done | RexRowState::Idle => {
                let glyph = head.with(|h| h.window.primary_pane().map_or(Icon::Terminal, RexPaneRow::header_icon));
                view().flex_shrink_0().child(icon(glyph, 12.0)).into_element()
            }
        })
    });
    let close_tip = move || {
        tr(if head.with(|h| h.window.panes.len() > 1) {
            "app.view_chrome.close_this_tab"
        } else {
            "app.view_chrome.close_this_pane"
        })
    };
    let (close_press, close_remote) = (close.clone(), close.clone());
    let close_btn = press
        .guard_close(small_icon_button(Icon::Close, close_tip))
        .size(px(20.0))
        .test_id(&close_key)
        .on_press(move || close_press())
        .nav_focus_scoped(NavZone::Session, 0, order + 5, false, move || {
            close_remote();
            true
        });

    // The hint is on the name alone, so that it doesn't cover the close button's own.
    let hinted = window_id.clone();
    let hint = hint_with_detail(
        move || head.with(|h| h.title.clone()),
        move || head.with(|h| h.path.clone()),
        Placement::Bottom,
        Some("rex-pane-tab-hint"),
    )
    .disabled(move || drag.is_some_and(|scene| scene.bridge().drags(&hinted)));
    let name = view()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .test_id(&name_key)
        .child(lead)
        .child(
            label(move || head.with(|h| h.title.clone()), Type::Meta)
                .style_when(selected, |s| s.font_weight(STRONG))
                .number_of_lines(1_u32)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .child(hint);

    let (tab_press, choose_press) = (press.clone(), choose.clone());
    let dimmed = window_id.clone();
    let tab = base_tab()
        .selected(selected)
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(26.0))
        .pl_2()
        .pr_1()
        .max_w(px(176.0))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .text_color(move || if selected() { theme().foreground } else { theme().muted_foreground })
        .hover(move |s| {
            if selected() { s } else { s.text_color(crate::ui::paint::FOREGROUND).bg(|| theme().muted.opacity(0.55)) }
        })
        .active(|s| s.bg(|| theme().border.opacity(0.7)))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
        .style_when(
            move || drag.is_some_and(|scene| scene.bridge().drags(&dimmed)),
            |s| s.opacity(0.55).cursor(Cursor::Grabbing),
        )
        .test_id(&test_key)
        .accessibility_label(move || {
            Some(SharedString::from(format!("{}, {}", head.with(|h| h.title.clone()), state().label())))
        })
        .on_press(move || {
            if !tab_press.ended_drag() {
                choose_press();
            }
        })
        .nav_focus_scoped(NavZone::Session, 0, order, false, move || {
            choose();
            true
        })
        .child(name)
        .child(close_btn);
    let Some(scene) = drag else { return tab.into_element() };

    let bridge = scene.bridge();
    cleanup(move || bridge.forget(&window_id));
    let gesture = TabDrag {
        allowed: Rc::new(|| true),
        start: Rc::new(move |page| {
            let (window, title) = head.with_untracked(|h| (h.window.clone(), h.title.clone()));
            scene.start(window, title, page);
        }),
        moved: Rc::new(move |page| scene.move_to(page)),
        dropped: Rc::new(move |page| scene.finish(page)),
        cancelled: Rc::new(move || tab_drag::cancel(scene.desk, scene.open)),
    };
    let act = move |action| match action {
        TabAction::SplitRight => {
            scene.split_into_shown(&head.with_untracked(|h| h.window.clone()), RexSplitDirection::Horizontal);
        }
        TabAction::SplitDown => {
            scene.split_into_shown(&head.with_untracked(|h| h.window.clone()), RexSplitDirection::Vertical);
        }
        TabAction::Close => close(),
    };
    tab_menu(move || !selected(), act, draggable_tab(&press, gesture, tab)).into_element()
}

/// Convenience wrapper for single-pane-per-window strips (used by tests).
#[cfg(test)]
pub(in crate::screens::panels::rex) fn top_bar_panes_strip(
    panes: Vec<RexPaneRow>,
    active_block_id: String,
    adding: impl Fn() -> bool + Copy + 'static,
    on_select: impl Fn(RexTarget) + Clone + 'static,
    on_add: impl Fn() + 'static,
    on_close: impl Fn(RexTarget) + Clone + 'static,
) -> View {
    let windows: Vec<RexWindowView> = panes
        .into_iter()
        .map(|pane| {
            let id = pane.target.block_id.clone();
            RexWindowView {
                window_id: id.clone(),
                label: String::new(),
                focused_block_id: Some(id.clone()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: id }),
                floating_layers: Vec::new(),
                panes: vec![pane],
                server_window: false,
            }
        })
        .collect();
    let actions = StripActions {
        adding: Rc::new(adding),
        select: Rc::new(on_select),
        add: Rc::new(on_add),
        close: Rc::new(move |win| {
            if let Some(first) = win.panes.first() {
                on_close(first.target.clone());
            }
        }),
    };
    top_bar_windows_strip(
        computed(move || windows.clone()),
        computed(move || active_block_id.clone()),
        Rc::new(str::to_owned),
        actions,
        None,
    )
}

/// Builds the mobile `•••` pane menu sections (session pane switcher plus pane actions, including
/// split controls and **Continue in Icebow** so every action stays reachable without crowding chrome).
#[cfg(test)]
pub(in crate::screens::panels::rex) fn mobile_pane_menu_items(
    panes: &[RexPaneRow],
    active_block: &str,
    loading: bool,
    is_split: bool,
    is_zoomed: bool,
) -> Vec<MenuButtonItem> {
    mobile_pane_menu_items_with(panes, &str::to_owned, active_block, loading, is_split, is_zoomed, true)
}

pub(in crate::screens::panels::rex) fn mobile_pane_menu_items_with(
    panes: &[RexPaneRow],
    written: &dyn Fn(&str) -> String,
    active_block: &str,
    loading: bool,
    is_split: bool,
    is_zoomed: bool,
    show_continue: bool,
) -> Vec<MenuButtonItem> {
    let titles = pane_tab_titles(panes, written);
    let mut sections = Vec::new();
    if !panes.is_empty() {
        let entries = panes.iter().zip(titles).enumerate().map(|(i, (pane, title))| {
            MenuButtonItem::new(format!("pane:{i}"), title).checked(pane.target.block_id == active_block)
        });
        sections.push(MenuButtonItem::section(tr("app.view_chrome.panes"), entries).single_selection(true));
    }
    let mut actions = Vec::new();
    if show_continue {
        actions.push(
            MenuButtonItem::new("act:continue", tr("app.sessions_bars.continue_in_icebow"))
                .icon("arrow.up.right.square")
                .svg(Icon::MessageForward.bar_symbol()),
        );
    }
    actions.extend([
        MenuButtonItem::new("act:add", tr("app.sessions_bars.new_tab")).icon("plus").svg(Icon::Plus.bar_symbol()),
        MenuButtonItem::new("act:split-right", tr("app.view_chrome.split_right"))
            .icon("rectangle.split.2x1")
            .svg(Icon::SideBySide.bar_symbol()),
        MenuButtonItem::new("act:split-down", tr("app.view_chrome.split_down"))
            .icon("rectangle.split.1x2")
            .svg(Icon::Stacked.bar_symbol()),
    ]);
    if is_split || is_zoomed {
        actions.push(
            MenuButtonItem::new(
                "act:zoom",
                if is_zoomed { tr("app.view_chrome.restore_split") } else { tr("app.view_chrome.zoom_pane") },
            )
            .icon(if is_zoomed { "arrow.down.right.and.arrow.up.left" } else { "arrow.up.left.and.arrow.down.right" })
            .svg(if is_zoomed { Icon::Shrink.bar_symbol() } else { Icon::Expand.bar_symbol() }),
        );
    }
    actions.push(
        MenuButtonItem::new("act:reconnect", tr("app.split_chrome.reconnect_terminal_stream"))
            .icon("arrow.clockwise")
            .svg(Icon::Refresh.bar_symbol())
            .disabled(loading),
    );
    actions.push(
        MenuButtonItem::new("act:close", tr("app.view_chrome.close_this_pane"))
            .icon("xmark")
            .svg(Icon::Close.bar_symbol())
            .destructive(true),
    );
    sections.push(MenuButtonItem::section(tr("app.split_chrome.actions"), actions));
    sections
}

/// Desktop and multi-pane tablet (`split_stage`) always render each pane's unified header inside
/// the split stage so single panes, split panes, and zoomed panes keep identical titlebar height,
/// top gap, and tool placement. Narrow phone layouts keep the top context strip because they
/// always render a single-pane pager without pane headers.
pub(super) fn should_show_context_strip(split_stage: bool, _is_split: bool, _is_zoomed: bool) -> bool {
    !split_stage
}

#[allow(clippy::too_many_arguments)]
pub(super) fn detail_context_strip(
    desk: Desk,
    host: Host,
    open: Open,
    target: RexTarget,
    pwd_shared: SharedString,
    has_fallback: bool,
    snapshot_memo: Memo<Option<RexPaneSnapshot>>,
    loading: bool,
    live: bool,
    show_continue: bool,
    is_split: bool,
    is_zoomed: bool,
    can_float: bool,
    size_mismatch: Option<RexSizeMismatch>,
    copied: Signal<bool>,
    adding_pane: Memo<bool>,
    session_tabs: Memo<Vec<RexPaneRow>>,
    on_add_pane: Rc<dyn Fn()>,
    on_split_right: Rc<dyn Fn()>,
    on_split_down: Rc<dyn Fn()>,
    on_float_pane: Rc<dyn Fn()>,
    on_zoom_pane: Rc<dyn Fn()>,
    on_close_pane: Rc<dyn Fn(RexTarget)>,
) -> View {
    let copy_key = target.key();
    let ready_key = copy_key.clone();
    let has_output = move || has_fallback || host.rex_stream_ready_for(&ready_key);
    let on_copy = move || {
        let fallback = snapshot_memo
            .with_untracked(|s| s.as_ref().map(|snap| snap.output.trim_end_matches('\n').to_owned()))
            .unwrap_or_default();
        let text = host.rex_terminal_text_for(&copy_key).unwrap_or(fallback);
        if !text.is_empty() {
            drop(set_clipboard_text(text));
            copied.set(true);
            set_timeout(std::time::Duration::from_millis(1500), move || {
                let _ = copied.try_set(false);
            });
        }
    };

    let continue_target = target.clone();
    let on_continue: Rc<dyn Fn()> = Rc::new(move || {
        let latest_target = untracked(|| open.picked())
            .filter(|(h, t)| *h == host && t.key() == continue_target.key())
            .map(|(_, t)| t)
            .unwrap_or_else(|| continue_target.clone());
        let snap = snapshot_memo.get_untracked();
        continue_in_icebow(desk, host, open, &latest_target, snap.as_ref());
    });

    let refresh_target = target.clone();
    let on_reconnect: Rc<dyn Fn()> = Rc::new(move || {
        host.rex_refresh_stream(
            refresh_target.host_id.clone(),
            refresh_target.session_id.clone(),
            refresh_target.block_id.clone(),
            Some(DEFAULT_READ_LINES),
        );
    });

    let close_target = target.clone();
    let on_close_active: Rc<dyn Fn()> = Rc::new(move || on_close_pane(close_target.clone()));
    let on_pick_pane: Rc<dyn Fn(RexTarget)> = Rc::new(move |picked| open.focus_pane(desk, host, picked));
    let fit_key = target.key();
    let on_fit: Rc<dyn Fn()> = Rc::new(move || {
        host.rex_claim_size(&fit_key);
    });

    context_strip_view(
        live && !loading,
        show_continue,
        pwd_shared,
        loading,
        is_split,
        is_zoomed,
        can_float,
        size_mismatch,
        copied,
        move || adding_pane.get(),
        has_output,
        on_copy,
        on_fit,
        on_continue,
        on_reconnect,
        target.block_id,
        session_tabs,
        written_on(host),
        on_pick_pane,
        on_add_pane,
        on_split_right,
        on_split_down,
        on_float_pane,
        on_zoom_pane,
        on_close_active,
    )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::screens::panels::rex) fn context_strip_view(
    show_live: bool,
    show_continue: bool,
    pwd_shared: SharedString,
    loading: bool,
    is_split: bool,
    is_zoomed: bool,
    can_float: bool,
    size_mismatch: Option<RexSizeMismatch>,
    copied: Signal<bool>,
    adding_pane: impl Fn() -> bool + Copy + 'static,
    has_output: impl Fn() -> bool + 'static,
    on_copy: impl Fn() + 'static,
    on_fit: Rc<dyn Fn()>,
    on_continue: Rc<dyn Fn()>,
    on_reconnect: Rc<dyn Fn()>,
    active_block: String,
    session_tabs: Memo<Vec<RexPaneRow>>,
    written: Written,
    on_pick_pane: Rc<dyn Fn(RexTarget)>,
    on_add_pane: Rc<dyn Fn()>,
    on_split_right: Rc<dyn Fn()>,
    on_split_down: Rc<dyn Fn()>,
    on_float_pane: Rc<dyn Fn()>,
    on_zoom_pane: Rc<dyn Fn()>,
    on_close_pane: Rc<dyn Fn()>,
) -> View {
    let live_chip = show_live.then(|| {
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .child(view().size(px(6.0)).rounded_full().bg(crate::ui::paint::LIVE))
            .child(label(Tr("app.view_chrome.live"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
    });

    let pwd_el = (!pwd_shared.is_empty())
        .then(|| path_line(move || pwd_shared.clone()).test_id("rex-context-pwd").flex_1().min_w(px(0.0)));

    let desktop_continue = on_continue.clone();
    let continue_btn = (is_desktop() && show_continue).then(move || {
        let desktop_continue_remote = desktop_continue.clone();
        icon_text_button(Variant::Ghost, Size::Xs, Icon::MessageForward, tr("common.continue"))
            .accessibility_label(|| Some(tr("app.sessions_bars.continue_in_icebow")))
            .child(hint_on(tr("app.sessions_bars.continue_in_icebow"), Placement::Bottom))
            .test_id("rex-continue-icebow")
            .on_press(move || desktop_continue())
            .nav_focus_scoped(NavZone::Session, 1, 100, true, move || {
                desktop_continue_remote();
                true
            })
    });

    let desktop_reconnect = on_reconnect.clone();
    let refresh_btn = is_desktop().then(move || {
        let desktop_reconnect_remote = desktop_reconnect.clone();
        small_icon_button(Icon::Refresh, || tr("app.split_chrome.reconnect_terminal_stream"))
            .test_id("rex-refresh-pane")
            .disabled(move || loading)
            .on_press(move || desktop_reconnect())
            .nav_focus_scoped_when(
                NavZone::Session,
                1,
                120,
                false,
                move || !loading,
                move || {
                    desktop_reconnect_remote();
                    true
                },
            )
    });

    let split_sep = is_desktop().then(|| {
        view()
            .w(px(1.0))
            .h(px(14.0))
            .mx_0p5()
            .flex_shrink_0()
            .bg(|| theme().border.opacity(0.65))
            .pointer_events(PointerEvents::None)
    });

    let desktop_float = on_float_pane;
    let float_btn = (is_desktop() && can_float).then(move || {
        let desktop_float_remote = desktop_float.clone();
        small_icon_button(Icon::FloatPane, || tr("app.view_chrome.float_pane"))
            .test_id("rex-float-pane")
            .on_press(move || desktop_float())
            .nav_focus_scoped(NavZone::Session, 1, 140, false, move || {
                desktop_float_remote();
                true
            })
    });

    let desktop_split_r = on_split_right.clone();
    let split_right_btn = is_desktop().then(move || {
        let desktop_split_r_remote = desktop_split_r.clone();
        small_icon_button(
            Icon::SideBySide,
            action_tooltip(|| tr("app.view_chrome.split_right"), ActionId::StageSplitTerminal),
        )
        .test_id("rex-split-right")
        .disabled(adding_pane)
        .on_press(move || desktop_split_r())
        .nav_focus_scoped_when(
            NavZone::Session,
            1,
            160,
            false,
            move || !adding_pane(),
            move || {
                desktop_split_r_remote();
                true
            },
        )
    });

    let desktop_split_d = on_split_down.clone();
    let split_down_btn = is_desktop().then(move || {
        let desktop_split_d_remote = desktop_split_d.clone();
        small_icon_button(
            Icon::Stacked,
            action_tooltip(|| tr("app.view_chrome.split_down"), ActionId::StageSplitTerminalDown),
        )
        .test_id("rex-split-down")
        .disabled(adding_pane)
        .on_press(move || desktop_split_d())
        .nav_focus_scoped_when(
            NavZone::Session,
            1,
            180,
            false,
            move || !adding_pane(),
            move || {
                desktop_split_d_remote();
                true
            },
        )
    });

    let fit_chip = size_mismatch.map(|mismatch| rex_fit_chip(mismatch, "rex-fit-size", on_fit));

    let mobile_copy_btn = (!is_desktop()).then(move || {
        small_icon_button_of(
            move || if copied.get() { Icon::Check } else { Icon::Copy },
            move || {
                if copied.get() { tr("common.copied") } else { tr("app.view_chrome.copy_terminal_output") }
            },
        )
        .style_when(move || copied.get(), |s| s.text_color(crate::ui::paint::SUCCESS))
        .test_id("rex-copy-output")
        .disabled(move || !has_output())
        .on_press(on_copy)
    });

    let tablet_add = on_add_pane.clone();
    let tablet_add_btn = (!is_desktop()).then(move || {
        when(panes, move || {
            let on_add = tablet_add.clone();
            small_icon_button(Icon::Plus, || tr("app.sessions_bars.new_tab"))
                .disabled(adding_pane)
                .test_id("rex-pane-add")
                .on_press(move || on_add())
        })
    });

    let mobile_panes_menu = (!is_desktop()).then(move || {
        let trigger = view()
            .size(px(small()))
            .items_center()
            .justify_center()
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::MUTED_FG)
            .child(icon_of(|| Icon::More, 16.0));
        let active_block_for_items = active_block;
        system_menu(
            || tr("app.split_chrome.pane_actions"),
            move || {
                let panes = session_tabs.get();
                mobile_pane_menu_items_with(
                    &panes,
                    &*written,
                    &active_block_for_items,
                    loading,
                    is_split,
                    is_zoomed,
                    show_continue,
                )
            },
            move |picked| {
                if let Some(rest) = picked.strip_prefix("pane:")
                    && let Ok(index) = rest.parse::<usize>()
                    && let Some(pane) = session_tabs.with_untracked(|all| all.get(index).cloned())
                {
                    on_pick_pane(pane.target);
                } else if picked == "act:continue" {
                    on_continue();
                } else if picked == "act:add" {
                    on_add_pane();
                } else if picked == "act:split-right" {
                    on_split_right();
                } else if picked == "act:split-down" {
                    on_split_down();
                } else if picked == "act:zoom" {
                    on_zoom_pane();
                } else if picked == "act:reconnect" {
                    on_reconnect();
                } else if picked == "act:close" {
                    on_close_pane();
                }
            },
            trigger,
        )
        .test_id("rex-mobile-panes-menu")
    });

    let pad_x = if is_desktop() { 18.0 } else { 12.0 };
    let strip = view()
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(pad_x))
        .border_b_1()
        .border_color(|| theme().border.opacity(0.65));
    let strip = if is_desktop() { strip.py_1p5() } else { strip.py_1() };
    strip
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .child(live_chip)
                .child(pwd_el),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .gap_1()
                .child(continue_btn)
                .child(refresh_btn)
                .child(split_sep)
                .child(float_btn)
                .child(split_right_btn)
                .child(split_down_btn)
                .child(fit_chip)
                .child(mobile_copy_btn)
                .child(tablet_add_btn)
                .child(mobile_panes_menu),
        )
}

/// Callbacks wired into [`blocked_attention_banner`] so the banner remains pure and testable.
#[derive(Clone)]
pub(in crate::screens::panels::rex) struct AttentionCallbacks {
    pub on_write_raw: Rc<dyn Fn(&str)>,
    pub on_send_reply: Rc<dyn Fn(String) -> bool>,
    pub on_select_choice: Rc<dyn Fn(&PromptAction)>,
    pub on_focus_terminal: Rc<dyn Fn()>,
    pub on_dismiss: Rc<dyn Fn()>,
}

/// Mode-driven attention banner shown under the context strip when OSC 7501 reports `blocked`.
///
/// Never synthesizes blind `Yes` (`y\r`) / `No` (`n\r`) buttons:
/// - [`BlockedMode::Auth`] focuses the live PTY directly (keeps secrets out of plaintext inputs).
/// - [`BlockedMode::VerifiedChoices`] shows exact-key confirmation pills parsed from the active
///   bottom prompt, plus a toggle to compose a free-text reply.
/// - [`BlockedMode::OpenReply`] provides a native Reply composer (`Call::RexSend`) + `Esc` / `^C`.
pub(in crate::screens::panels::rex) fn blocked_attention_banner(
    caption: String,
    mode: BlockedMode,
    callbacks: AttentionCallbacks,
) -> View {
    let desktop = is_desktop();
    let btn_size = if desktop { Size::Sm } else { Size::Md };
    let input_height = if desktop { 32.0 } else { 40.0 };
    let force_reply = signal(false);
    let reply_draft = signal(String::new());

    let dismiss_cb = callbacks.on_dismiss.clone();
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            label(caption, if desktop { Type::Step } else { Type::Body })
                .test_id("rex-attention-prompt")
                .font_weight(STRONG)
                .number_of_lines(if desktop { 2_u32 } else { 3 })
                .flex_1()
                .min_w(px(0.0))
                .text_color(crate::ui::paint::ATTENTION_TEXT),
        )
        .child({
            let dismiss_remote = dismiss_cb.clone();
            small_icon_button(Icon::Close, || tr("app.view_chrome.dismiss_attention_banner"))
                .test_id("rex-attention-dismiss")
                .on_press(move || dismiss_cb())
                .nav_focus_scoped(NavZone::Session, 2, 900, false, move || {
                    dismiss_remote();
                    true
                })
        });

    let mode_for_body = mode;
    let body = dynamic(move || {
        let show_composer = match &mode_for_body {
            BlockedMode::Auth => false,
            BlockedMode::OpenReply => true,
            BlockedMode::VerifiedChoices { .. } => force_reply.get(),
        };

        if matches!(mode_for_body, BlockedMode::Auth) {
            let focus_cb = callbacks.on_focus_terminal.clone();
            let focus_remote = focus_cb.clone();
            let cancel_cb = callbacks.on_write_raw.clone();
            let cancel_remote = cancel_cb.clone();
            return view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    button(Variant::Primary, btn_size, Tr("app.view_chrome.type_in_terminal"))
                        .test_id("rex-auth-focus")
                        .on_press(move || focus_cb())
                        .nav_focus_ring_scoped_when(
                            NavZone::Session,
                            3,
                            10,
                            true,
                            || true,
                            move || {
                                focus_remote();
                                true
                            },
                        ),
                )
                .child(
                    button(Variant::Danger, btn_size, Tr("app.view_chrome.cancel_c"))
                        .test_id("rex-quick-ctrl-c")
                        .accessibility_label(|| Some(tr("app.view_chrome.cancel_with_control_c")))
                        .on_press(move || cancel_cb("\u{0003}"))
                        .nav_focus_scoped(NavZone::Session, 3, 20, false, move || {
                            cancel_remote("\u{0003}");
                            true
                        }),
                );
        }

        if let BlockedMode::VerifiedChoices { ref options } = mode_for_body
            && !show_composer
        {
            let mut row = view().flex_row().flex_wrap().items_center().gap_2();
            for (idx, opt) in options.iter().enumerate() {
                let select_cb = callbacks.on_select_choice.clone();
                let select_remote = select_cb.clone();
                let action = opt.action.clone();
                let action_remote = action.clone();
                let title = if opt.label.starts_with("Send ") {
                    opt.label.clone()
                } else {
                    format!("{} \u{00b7} {}", opt.key_label, opt.label)
                };
                let spoken = SharedString::from(opt.spoken.clone());
                let variant = if opt.is_primary { Variant::Primary } else { Variant::Default };
                let order = (10 + idx * 10).min(u16::MAX as usize) as u16;
                row = row.child(
                    button(variant, btn_size, title)
                        .test_id(&format!("rex-choice-{idx}"))
                        .accessibility_label(move || Some(spoken.clone()))
                        .on_press(move || select_cb(&action))
                        .nav_focus_ring_scoped_when(
                            NavZone::Session,
                            3,
                            order,
                            opt.is_primary,
                            || true,
                            move || {
                                select_remote(&action_remote);
                                true
                            },
                        ),
                );
            }
            let esc_cb = callbacks.on_write_raw.clone();
            let esc_remote = esc_cb.clone();
            let ctrl_c_cb = callbacks.on_write_raw.clone();
            let ctrl_c_remote = ctrl_c_cb.clone();
            return row
                .child(
                    button(Variant::Ghost, btn_size, Tr("app.view_chrome.reply"))
                        .test_id("rex-reply-toggle")
                        .on_press(move || force_reply.set(true))
                        .nav_focus_scoped(NavZone::Session, 3, 200, false, move || {
                            force_reply.set(true);
                            true
                        }),
                )
                .child(
                    button(Variant::Ghost, btn_size, "Esc")
                        .test_id("rex-quick-esc")
                        .accessibility_label(|| Some(tr("app.view_chrome.send_escape")))
                        .on_press(move || esc_cb("\x1b"))
                        .nav_focus_scoped(NavZone::Session, 3, 210, false, move || {
                            esc_remote("\x1b");
                            true
                        }),
                )
                .child(
                    view().ml_1p5().child(
                        button(Variant::Danger, btn_size, "Ctrl+C")
                            .test_id("rex-quick-ctrl-c")
                            .accessibility_label(|| Some(tr("app.view_chrome.send_control_c")))
                            .on_press(move || ctrl_c_cb("\u{0003}"))
                            .nav_focus_scoped(NavZone::Session, 3, 220, false, move || {
                                ctrl_c_remote("\u{0003}");
                                true
                            }),
                    ),
                );
        }

        let send_submit = callbacks.on_send_reply.clone();
        let submit_reply = Rc::new(move || {
            let text = reply_draft.get_untracked();
            if text.trim().is_empty() {
                return;
            }
            if send_submit(text) {
                reply_draft.set(String::new());
            }
        });
        let submit_enter = submit_reply.clone();
        let submit_btn = submit_reply.clone();
        let submit_nav = submit_reply;

        let composer = view()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(input_height))
                    .justify_center()
                    .px_3()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .child(
                        input()
                            .w_full()
                            .test_id("rex-reply-input")
                            .value(move || reply_draft.get())
                            .placeholder(tr_string("app.view_chrome.reply_to_pane"))
                            .placeholder_color(|| color(theme().muted_foreground))
                            .caret_color(|| color(theme().ring))
                            .label(Tr("app.view_chrome.reply_to_pane_2"))
                            .on_change(move |text: &str| reply_draft.set(text.to_owned()))
                            .on_submit(move |_: &str| submit_enter())
                            .text_size(px(14.0))
                            .text_color(crate::ui::paint::FOREGROUND),
                    ),
            )
            .child(
                button(Variant::Primary, btn_size, Tr("app.view_chrome.send_2"))
                    .test_id("rex-reply-send")
                    .disabled(move || reply_draft.with(|s| s.trim().is_empty()))
                    .on_press(move || submit_btn())
                    .nav_focus_in_scope_when(
                        2,
                        10,
                        false,
                        move || reply_draft.with(|s| !s.trim().is_empty()),
                        move || {
                            submit_nav();
                            true
                        },
                    ),
            );

        let back_to_choices = matches!(mode_for_body, BlockedMode::VerifiedChoices { .. }).then(|| {
            button(Variant::Ghost, Size::Xs, Tr("app.view_chrome.choices"))
                .test_id("rex-choices-toggle")
                .on_press(move || force_reply.set(false))
                .nav_focus_in_scope(2, 20, false, move || {
                    force_reply.set(false);
                    true
                })
        });
        let esc_cb = callbacks.on_write_raw.clone();
        let esc_nav = callbacks.on_write_raw.clone();
        let ctrl_c_cb = callbacks.on_write_raw.clone();
        let ctrl_c_nav = callbacks.on_write_raw.clone();
        let keys_row = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(back_to_choices)
            .child(
                button(Variant::Ghost, Size::Xs, "Esc")
                    .test_id("rex-quick-esc")
                    .accessibility_label(|| Some(tr("app.view_chrome.send_escape")))
                    .on_press(move || esc_cb("\x1b"))
                    .nav_focus_in_scope(2, 30, false, move || {
                        esc_nav("\x1b");
                        true
                    }),
            )
            .child(
                button(Variant::Danger, Size::Xs, "Ctrl+C")
                    .test_id("rex-quick-ctrl-c")
                    .accessibility_label(|| Some(tr("app.view_chrome.send_control_c")))
                    .on_press(move || ctrl_c_cb("\u{0003}"))
                    .nav_focus_in_scope(2, 40, false, move || {
                        ctrl_c_nav("\u{0003}");
                        true
                    }),
            );

        view().gap_2().w_full().child(composer).child(keys_row)
    });

    view()
        .flex_shrink_0()
        .py_2()
        .px(px(if desktop { 18.0 } else { 12.0 }))
        .gap_2()
        .border_b_1()
        .border_color(|| ink(Ink::Attention).opacity(0.35))
        .bg(crate::ui::paint::ATTENTION_WASH)
        .test_id("rex-attention-banner")
        .child(header)
        .child(body)
}
