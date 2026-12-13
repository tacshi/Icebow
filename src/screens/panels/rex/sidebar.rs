//! Rex sidebar rows, server section headers, and offline-server rows matching Alton's
//! [`crate::ui::SessionRow`].

use alton_proto::{RexHostDetail, RexHostState};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::{
    DEFAULT_READ_LINES, Open, RexPaneRow, RexRowState, RexSessionRow, continue_in_alton, host_icon, pane_title,
};
use crate::{
    desk::Desk,
    host::Host,
    screens::settings,
    ui::{
        Act, Corner, INSTANT, Icon, Ink, STRONG, Type, corner, fingers, hint_on, icon, ink, label, offering, panes,
        pressable, small, small_icon_button,
    },
};

/// One session-grouped Rex sidebar row styled to match Alton's [`crate::ui::SessionRow`] 1:1
/// (shared 3-line rhythm, selection wash, hover state, aggregate OSC 7501 status, and context menu).
///
/// When `show_server` is `false` (inside a server-grouped section where the server name is already
/// shown in the section header), the top line replaces the repeated server label with a terminal
/// badge and pane count.
pub(in crate::screens) fn sidebar_session_row(
    desk: Desk,
    host: Host,
    open: Open,
    row: RexSessionRow,
    show_server: bool,
) -> impl IntoElement {
    let host_id = row.host_id.clone();
    let session_id = row.session_id.clone();
    let sel_host_id = host_id.clone();
    let sel_session_id = session_id.clone();
    let is_selected = computed(move || open.is_session_picked(host, &sel_host_id, &sel_session_id));
    let key = format!("rex-session-{host_id}-{session_id}");

    let touch = fingers();
    let (step, line) = if touch { (Type::Title, 22.0) } else { (Type::Body, 20.0) };
    let (small, head_h) = if touch { (Type::Step, 20.0) } else { (Type::Meta, 18.0) };

    let state_kind = open.effective_session_state(host, &row);
    let can_ack = matches!(state_kind, RexRowState::Done | RexRowState::Error);
    let recedes = state_kind == RexRowState::Idle;
    let pane_count = row.panes.len();
    let primary = row.primary_pane().cloned();
    let host_text =
        SharedString::from(if !row.host_label.is_empty() { row.host_display().to_owned() } else { "Rex".to_owned() });
    let pane_word = if pane_count == 1 { "1 pane".to_owned() } else { format!("{pane_count} panes") };
    let top_primary_text = if show_server { host_text.clone() } else { SharedString::from(pane_word.clone()) };
    let top_secondary_text = (show_server && pane_count > 1).then(|| SharedString::from(pane_word));
    let title_text = SharedString::from(sidebar_session_title(&row));
    let state_word = SharedString::from(state_kind.label());

    let detail_line = primary
        .as_ref()
        .and_then(|p| p.program_detail.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let is_prompt_detail = state_kind == RexRowState::Blocked && detail_line.is_some();
    let sub_text = SharedString::from(
        detail_line
            .or_else(|| primary.as_ref().and_then(|p| p.pwd.as_deref()).map(|p| host.written(p).to_string()))
            .or_else(|| {
                primary
                    .as_ref()
                    .and_then(|p| p.title.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_default(),
    );

    let spoken = SharedString::from(if pane_count > 1 {
        format!("{title_text}, {host_text}, {pane_count} panes, {}", state_kind.label())
    } else {
        format!("{title_text}, {host_text}, {}", state_kind.label())
    });

    let badge_icon = if show_server { host_icon(row.host_icon.as_deref()) } else { Icon::Terminal };
    let badge = view()
        .size(px(17.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| corner(Corner::Small))
        .bg(move || state_kind.badge_bg())
        .text_color(move || state_kind.badge_fg())
        .child(icon(badge_icon, 11.0));

    let count_el = top_secondary_text.map(|txt| {
        label(move || txt.clone(), small)
            .flex_shrink_0()
            .number_of_lines(1_u32)
            .text_color(|| theme().muted_foreground.opacity(0.75))
    });

    let top = view()
        .flex_row()
        .h(px(head_h))
        .items_center()
        .gap_2()
        .child(badge)
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .child(
                    label(move || top_primary_text.clone(), small)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(|| theme().muted_foreground),
                )
                .child(count_el),
        )
        .child(label(move || state_word.clone(), small).flex_shrink_0().number_of_lines(1_u32).style_with(move |s| {
            let s = match state_kind {
                RexRowState::Blocked => s.font_weight(STRONG).text_color(|| ink(Ink::AttentionText)),
                RexRowState::Working => s.font_weight(STRONG).text_color(|| ink(Ink::Live)),
                RexRowState::Error => s.font_weight(STRONG).text_color(|| theme().destructive),
                RexRowState::Done | RexRowState::Idle => s.text_color(|| theme().muted_foreground),
            };
            if can_ack { s.group_hover(|s| s.opacity(0.0)) } else { s }
        }));

    let editing = signal(false);
    let draft = signal(String::new());
    let rename_host_id = host_id.clone();
    let rename_session_id = session_id.clone();
    let commit_rename = move || {
        if !editing.get_untracked() {
            return;
        }
        editing.set(false);
        let next = draft.get_untracked();
        host.rex_rename_session(rename_host_id.clone(), rename_session_id.clone(), next);
    };
    let title = label(move || title_text.clone(), step)
        .mt_1()
        .font_weight(STRONG)
        .line_height(px(line))
        .number_of_lines(1_u32)
        .text_color(|| theme().foreground);

    let dot = view().size(px(6.0)).flex_shrink_0().rounded_full().bg(move || state_kind.dot_color());

    let bottom = view()
        .mt_1()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(label(move || sub_text.clone(), small).flex_1().min_w(px(0.0)).number_of_lines(1_u32).style_with(
            move |s| {
                if is_prompt_detail {
                    s.font_weight(FontWeight::MEDIUM).text_color(|| ink(Ink::AttentionText))
                } else {
                    s.text_color(|| theme().muted_foreground)
                }
            },
        ))
        .child(dot);

    let pick_row = row.clone();
    let ack_row = row.clone();
    let wash = || if is_desktop() && panes() { ink(Ink::SidebarAccent) } else { theme().muted };
    let row_btn = nsh_base::button()
        .w_full()
        .items_stretch()
        .px_2p5()
        .py_2()
        .rounded(|| corner(Corner::Medium))
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .hover(move |s| s.bg(move || wash().opacity(0.6)))
        .style_when(move || is_selected.get(), |s| s.bg(|| ink(Ink::Selection)))
        .style_when(move || recedes && !is_selected.get(), |s| s.opacity(0.78).group_hover(|s| s.opacity(1.0)))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)).opacity(1.0))
        .test_id(&key)
        .accessibility_label(move || Some(spoken.clone()))
        .selected(move || is_selected.get())
        .on_press(move || {
            if !editing.get_untracked() {
                open.pick_session(desk, host, &pick_row);
            }
        })
        .child(top)
        .child(title)
        .child(bottom);

    let ack_btn = can_ack.then(move || {
        small_icon_button(Icon::Settle, || "Acknowledge".into())
            .absolute()
            .top(px(head_h / 2.0 - 4.0))
            .right(px(4.0))
            .opacity(0.0)
            .pointer_events(PointerEvents::None)
            .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
            .focus_visible(|s| s.opacity(1.0))
            .test_id(&format!("{key}-ack"))
            .on_press(move || open.acknowledge_session(host, &ack_row, true))
    });
    let row_shell = view().relative().group().child(row_btn).child(ack_btn);

    let ctx_row = stored(row);
    let act = move |act_key: &'static str| {
        let session = ctx_row.get();
        let active_target = untracked(|| open.picked())
            .filter(|(h, t)| *h == host && t.host_id == session.host_id && t.session_id == session.session_id)
            .map(|(_, t)| t)
            .or_else(|| session.primary_pane().map(|p| p.target.clone()));
        let Some(target) = active_target else { return };
        match act_key {
            "acknowledge" => {
                open.acknowledge_session(host, &session, true);
            }
            "continue" => {
                let snap = host.rex_cache().with_untracked(|c| {
                    c.pane.clone().filter(|p| {
                        (p.host_id == target.host_id || p.host.eq_ignore_ascii_case(&target.host_label))
                            && p.session_id == target.session_id
                            && p.block_id == target.block_id
                    })
                });
                continue_in_alton(desk, host, open, &target, snap.as_ref());
            }
            "rename" => {
                draft.set(sidebar_session_title(&session));
                editing.set(true);
            }
            "refresh" => {
                host.rex_refresh_list(None);
                host.rex_refresh_stream(target.host_id, target.session_id, target.block_id, Some(DEFAULT_READ_LINES));
            }
            _ => {}
        }
    };

    let edit_card = when(
        move || editing.get(),
        move || {
            let commit_submit = commit_rename.clone();
            let commit_btn = commit_rename.clone();
            view()
                .w_full()
                .px_2p5()
                .py_2()
                .gap_1p5()
                .rounded(|| corner(Corner::Medium))
                .bg(wash)
                .child(label("Rename session", small).font_weight(STRONG).text_color(|| theme().muted_foreground))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .h(px(28.0))
                                .px_2()
                                .justify_center()
                                .rounded(|| corner(Corner::Small))
                                .border_1()
                                .border_color(|| theme().ring)
                                .bg(|| theme().background)
                                .child(
                                    input()
                                        .w_full()
                                        .test_id("rex-session-rename-input")
                                        .label("Session name")
                                        .placeholder("Blank restores default")
                                        .value(move || draft.get())
                                        .on_change(move |text: &str| draft.set(text.to_owned()))
                                        .on_submit(move |_: &str| commit_submit())
                                        .on_key_press(move |key: &str| {
                                            if key == "Escape" {
                                                editing.set(false);
                                            }
                                        })
                                        .auto_focus(true)
                                        .text_size(px(13.0))
                                        .text_color(|| theme().foreground),
                                ),
                        )
                        .child(
                            crate::ui::small_icon_button(Icon::Check, || SharedString::from("Save session name"))
                                .test_id("rex-session-rename-save")
                                .on_press(commit_btn),
                        )
                        .child(
                            crate::ui::small_icon_button(Icon::Close, || SharedString::from("Cancel rename"))
                                .test_id("rex-session-rename-cancel")
                                .on_press(move || editing.set(false)),
                        ),
                )
        },
    );

    let normal_row = view().style_when(move || editing.get(), |s| s.hidden()).child(offering(
        row_shell,
        move || {
            let mut acts = Vec::with_capacity(4);
            if can_ack {
                acts.push(Act { key: "acknowledge", name: "Acknowledge", symbol: "checkmark.circle" });
            }
            acts.push(Act { key: "continue", name: "Continue in Alton", symbol: "arrow.up.right.square" });
            acts.push(Act { key: "rename", name: "Rename session", symbol: "pencil" });
            acts.push(Act { key: "refresh", name: "Refresh", symbol: "arrow.clockwise" });
            acts
        },
        act,
    ));

    view().w_full().child(edit_card).child(normal_row)
}

fn sidebar_surface() -> AdaptiveColor {
    if is_desktop() && panes() { ink(Ink::Sidebar) } else { theme().background }
}

fn server_icon_badge(glyph: Icon, online: bool) -> View {
    let dot = view()
        .absolute()
        .right(px(-2.0))
        .bottom(px(-2.0))
        .size(px(7.0))
        .rounded_full()
        .border(px(1.5))
        .border_color(sidebar_surface)
        .bg(move || if online { ink(Ink::Success) } else { theme().muted_foreground.opacity(0.6) });
    view()
        .relative()
        .size(px(19.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().muted_foreground)
        .child(icon(glyph, 11.0))
        .child(dot)
}

/// Header for a connected Rex server section with a consistent trailing `+` action to start a new
/// session on that server. When the server has no sessions listed beneath it, the entire header row
/// acts as the launch button so zero-session servers stay compact and one-tap reachable.
pub(in crate::screens) fn server_section_header(
    desk: Desk,
    host: Host,
    open: Open,
    h: RexHostDetail,
    visible_sessions: usize,
    blocked_count: usize,
) -> AnyElement {
    let rex_host_id = h.id.clone();
    let creating_id = rex_host_id.clone();
    let creating_here = computed(move || open.is_creating_for(host, &creating_id));
    server_section_header_view(
        h,
        visible_sessions,
        blocked_count,
        move || creating_here.get(),
        move || open.start_creating_for(desk, host, Some(rex_host_id.clone())),
    )
}

pub(super) fn server_section_header_view(
    h: RexHostDetail,
    visible_sessions: usize,
    blocked_count: usize,
    creating_here: impl Fn() -> bool + Copy + 'static,
    on_new: impl Fn() + 'static,
) -> AnyElement {
    let host_label = SharedString::from(if h.label.trim().is_empty() { h.id.clone() } else { h.label.clone() });
    let action_label = SharedString::from(format!("New session on {host_label}"));
    let glyph = host_icon(h.icon.as_deref());
    let key = format!("rex-server-new-{}", h.id);
    let wash = || if is_desktop() && panes() { ink(Ink::SidebarAccent) } else { theme().muted };
    let touch = fingers();
    let name_type = if touch { Type::Step } else { Type::Meta };

    let status_el: Option<AnyElement> = if visible_sessions > 0 {
        let count_str = SharedString::from(visible_sessions.to_string());
        Some(
            label(move || count_str.clone(), Type::Meta)
                .tabular_nums()
                .flex_shrink_0()
                .text_color(|| theme().muted_foreground)
                .into_element(),
        )
    } else if blocked_count > 0 {
        let waiting_str = SharedString::from(format!("{blocked_count} waiting"));
        Some(
            label(move || waiting_str.clone(), Type::Micro)
                .flex_shrink_0()
                .text_color(|| theme().muted_foreground.opacity(0.8))
                .into_element(),
        )
    } else {
        Some(
            label("No sessions", Type::Micro)
                .flex_shrink_0()
                .text_color(|| theme().muted_foreground.opacity(0.75))
                .into_element(),
        )
    };

    let left = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .child(server_icon_badge(glyph, true))
        .child(
            label(move || host_label.clone(), name_type)
                .font_weight(STRONG)
                .number_of_lines(1_u32)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(|| theme().foreground),
        )
        .child(status_el);

    if visible_sessions == 0 {
        let row_py = if touch { 8.0 } else { 5.0 };
        let hint_text = action_label.clone();
        let spoken = action_label;
        return pressable()
            .w_full()
            .items_stretch()
            .px_2p5()
            .py(px(row_py))
            .min_h(px(if !is_desktop() { small() } else { 0.0 }))
            .rounded(|| corner(Corner::Medium))
            .transition_all()
            .duration(INSTANT)
            .ease_out()
            .hover(move |s| s.bg(move || wash().opacity(0.6)))
            .style_when(creating_here, |s| s.bg(|| ink(Ink::Selection)))
            .active(|s| s.bg(|| theme().border))
            .test_id(&key)
            .accessibility_label(move || Some(spoken.clone()))
            .selected(creating_here)
            .on_press(on_new)
            .child(hint_on(move || hint_text.clone(), Placement::Bottom))
            .child(
                view().flex_row().items_center().justify_between().gap_2().child(left).child(
                    view()
                        .size(px(22.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .text_color(move || if creating_here() { theme().foreground } else { theme().muted_foreground })
                        .child(icon(Icon::Plus, 13.0)),
                ),
            )
            .into_element();
    }

    let hint_text = action_label.clone();
    let spoken = action_label;
    let mut plus_btn = pressable()
        .size(px(22.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| corner(Corner::Small))
        .text_color(move || if creating_here() { theme().foreground } else { theme().muted_foreground })
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .hover(move |s| s.bg(wash).text_color(|| theme().foreground))
        .style_when(creating_here, move |s| s.bg(wash))
        .active(|s| s.bg(|| theme().border))
        .test_id(&key)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(on_new)
        .child(hint_on(move || hint_text.clone(), Placement::Bottom))
        .child(icon(Icon::Plus, 13.0));
    if !is_desktop() {
        let reach = ((small() - 22.0) / 2.0).max(0.0);
        plus_btn = plus_btn.hit_slop(EdgeInsets::all(px(reach)));
    }

    view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .py_1()
        .child(left)
        .child(plus_btn)
        .into_element()
}

/// Compact offline/connecting server row sharing the same server-header grammar, opening Network
/// Settings on press.
pub(in crate::screens) fn offline_host_row(desk: Desk, h: RexHostDetail) -> impl IntoElement {
    offline_host_row_view(h, move || desk.request_settings(Some(settings::NETWORK)))
}

pub(super) fn offline_host_row_view(h: RexHostDetail, on_open_settings: impl Fn() + 'static) -> impl IntoElement {
    let glyph = host_icon(h.icon.as_deref());
    let host_label = SharedString::from(if h.label.trim().is_empty() { h.id.clone() } else { h.label.clone() });
    let detail = SharedString::from(match (&h.state, &h.error) {
        (_, Some(err)) if !err.trim().is_empty() => err.clone(),
        (RexHostState::Connecting, _) => "Connecting\u{2026}".to_owned(),
        (RexHostState::Disconnected, _) if !h.enabled => "Paused".to_owned(),
        (RexHostState::Disconnected, _) => "Offline".to_owned(),
        (RexHostState::Error, _) => "Connection error".to_owned(),
        (RexHostState::Connected, _) => "Connected".to_owned(),
    });
    let spoken = SharedString::from(format!("{host_label}, {detail}, open Network Settings"));
    let key = format!("rex-offline-host-{}", h.id);
    let wash = || if is_desktop() && panes() { ink(Ink::SidebarAccent) } else { theme().muted };
    let touch = fingers();
    let row_py = if touch { 8.0 } else { 5.0 };
    let name_type = if touch { Type::Step } else { Type::Meta };

    pressable()
        .w_full()
        .items_stretch()
        .px_2p5()
        .py(px(row_py))
        .min_h(px(if !is_desktop() { small() } else { 0.0 }))
        .rounded(|| corner(Corner::Medium))
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .hover(move |s| s.bg(move || wash().opacity(0.6)))
        .active(|s| s.bg(|| theme().border))
        .test_id(&key)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(on_open_settings)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_2()
                        .child(server_icon_badge(glyph, false))
                        .child(
                            label(move || host_label.clone(), name_type)
                                .number_of_lines(1_u32)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(|| theme().muted_foreground),
                        ),
                )
                .child(
                    label(move || detail.clone(), Type::Micro)
                        .number_of_lines(1_u32)
                        .flex_shrink_0()
                        .text_color(|| theme().muted_foreground.opacity(0.8)),
                ),
        )
}

/// Primary title for a session-grouped sidebar Rex row: uses the Rex session name (`drifting-savanna`),
/// falling back to the primary pane title when the session has no explicit label.
pub(in crate::screens) fn sidebar_session_title(row: &RexSessionRow) -> String {
    let sess = row.session_label.trim();
    if !sess.is_empty() {
        return sess.to_owned();
    }
    if let Some(primary) = row.primary_pane() {
        let pane = sidebar_pane_title(primary);
        if !pane.is_empty() {
            return pane;
        }
    }
    row.session_display().to_owned()
}

/// Primary title for an individual Rex pane (used for pane tabs and single-pane fallbacks).
pub(in crate::screens) fn sidebar_pane_title(row: &RexPaneRow) -> String {
    let blk = row.target.block_label.trim();
    if !blk.is_empty() && blk != row.target.session_label.trim() {
        return blk.to_owned();
    }
    if let Some(title) = row.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return title.to_owned();
    }
    pane_title(row)
}
