//! Rex sidebar rows and offline-server status rows matching Alton's [`crate::ui::SessionRow`].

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
        Act, Corner, INSTANT, Icon, Ink, STRONG, Type, corner, fingers, icon, ink, label, offering, panes,
        small_icon_button,
    },
};

/// One session-grouped Rex sidebar row styled to match Alton's [`crate::ui::SessionRow`] 1:1
/// (shared 3-line rhythm, selection wash, hover state, aggregate OSC 7501 status, and context menu).
pub(in crate::screens) fn sidebar_session_row(
    desk: Desk,
    host: Host,
    open: Open,
    row: RexSessionRow,
    multi_host: bool,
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
    let host_text = SharedString::from(if multi_host || !row.host_label.is_empty() {
        row.host_display().to_owned()
    } else {
        "Rex".to_owned()
    });
    let pane_count_text = (pane_count > 1).then(|| SharedString::from(format!("{pane_count} panes")));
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

    let badge_icon = host_icon(row.host_icon.as_deref());
    let badge = view()
        .size(px(17.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| corner(Corner::Small))
        .bg(move || state_kind.badge_bg())
        .text_color(move || state_kind.badge_fg())
        .child(icon(badge_icon, 11.0));

    let count_el = pane_count_text.map(|txt| {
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
                    label(move || host_text.clone(), small)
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

/// Compact row for a connected Rex server that currently has zero open sessions (e.g. a remote
/// cloud machine discovered via `hosts.list`), letting the user start a session on it in one tap.
pub(in crate::screens) fn ready_host_row(desk: Desk, host: Host, open: Open, h: RexHostDetail) -> impl IntoElement {
    let rex_host_id = h.id.clone();
    let host_label = SharedString::from(if h.label.trim().is_empty() { h.id.clone() } else { h.label.clone() });
    let spoken = SharedString::from(format!("{host_label}, connected, start new Rex session"));
    let glyph = host_icon(h.icon.as_deref());
    let key = format!("rex-ready-host-{}", h.id);
    let wash = || if is_desktop() && panes() { ink(Ink::SidebarAccent) } else { theme().muted };
    let touch = fingers();
    let row_py = if touch { 8.0 } else { 6.0 };

    nsh_base::button()
        .w_full()
        .items_stretch()
        .px_2p5()
        .py(px(row_py))
        .rounded(|| corner(Corner::Medium))
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .hover(move |s| s.bg(move || wash().opacity(0.6)))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
        .test_id(&key)
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(move || open.start_creating_for(desk, host, Some(rex_host_id.clone())))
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
                        .child(
                            view()
                                .size(px(17.0))
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .rounded(|| corner(Corner::Small))
                                .bg(|| theme().muted)
                                .text_color(|| theme().muted_foreground)
                                .child(icon(glyph, 11.0)),
                        )
                        .child(
                            label(move || host_label.clone(), if touch { Type::Title } else { Type::Body })
                                .font_weight(STRONG)
                                .number_of_lines(1_u32)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(|| theme().foreground),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1p5()
                        .child(label("New session", Type::Micro).text_color(|| theme().muted_foreground))
                        .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Live))),
                ),
        )
}

/// Compact offline/connecting server notice shown at the bottom of the sidebar `Rex` group.
pub(in crate::screens) fn offline_host_row(desk: Desk, h: RexHostDetail) -> impl IntoElement {
    let glyph = host_icon(h.icon.as_deref());
    let host_label = SharedString::from(h.label);
    let detail = SharedString::from(match (&h.state, &h.error) {
        (_, Some(err)) if !err.trim().is_empty() => err.clone(),
        (RexHostState::Connecting, _) => "Connecting\u{2026}".to_owned(),
        (RexHostState::Disconnected, _) if !h.enabled => "Paused".to_owned(),
        (RexHostState::Disconnected, _) => "Disconnected".to_owned(),
        (RexHostState::Error, _) => "Connection error".to_owned(),
        (RexHostState::Connected, _) => "Connected".to_owned(),
    });
    nsh_base::button()
        .w_full()
        .items_stretch()
        .px_2p5()
        .py_1p5()
        .rounded(|| corner(Corner::Small))
        .bg(|| theme().muted.opacity(0.45))
        .hover(|s| s.bg(|| theme().muted.opacity(0.8)))
        .on_press(move || desk.request_settings(Some(settings::NETWORK)))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .flex_shrink_0()
                        .text_color(|| theme().muted_foreground)
                        .child(icon(glyph, 11.0))
                        .child(
                            label(move || host_label.clone(), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(|| theme().foreground),
                        ),
                )
                .child(
                    label(move || detail.clone(), Type::Micro)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .text_color(|| theme().muted_foreground),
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
