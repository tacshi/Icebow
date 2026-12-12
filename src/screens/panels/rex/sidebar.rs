//! Rex sidebar rows and offline-server status rows matching Alton's [`crate::ui::SessionRow`].

use alton_proto::{RexHostDetail, RexHostState};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{DEFAULT_READ_LINES, Open, RexPaneRow, RexRowState, continue_in_alton, pane_title};
use crate::{
    desk::Desk,
    host::Host,
    screens::settings,
    ui::{Act, Corner, INSTANT, Icon, Ink, STRONG, Type, corner, fingers, icon, ink, label, offering, panes},
};

/// One Rex terminal pane row styled to match Alton's [`crate::ui::SessionRow`] 1:1 (shared 3-line
/// rhythm, selection wash, hover state, and context menu).
pub(in crate::screens) fn sidebar_row(
    desk: Desk,
    host: Host,
    open: Open,
    row: RexPaneRow,
    multi_host: bool,
) -> impl IntoElement {
    let target = row.target.clone();
    let pick_target = target.clone();
    let cmp_target = target.clone();
    let is_selected = computed(move || open.is_picked(host, &cmp_target));
    let key = format!("rex-row-{}-{}-{}", row.target.host_id, row.target.session_id, row.target.block_id);

    let touch = fingers();
    let (step, line) = if touch { (Type::Title, 22.0) } else { (Type::Body, 20.0) };
    let (small, head_h) = if touch { (Type::Step, 20.0) } else { (Type::Meta, 18.0) };

    let state_kind = RexRowState::from_raw(row.program_state.as_deref());
    let host_text = SharedString::from(if multi_host || !row.target.host_label.is_empty() {
        row.target.host_display().to_owned()
    } else {
        "Rex".to_owned()
    });
    let session_text = SharedString::from(row.target.session_display().to_owned());
    let title_text = SharedString::from(sidebar_pane_title(&row));
    let state_word = SharedString::from(state_kind.label());

    let detail_line = row
        .program_detail
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let is_prompt_detail = state_kind == RexRowState::Blocked && detail_line.is_some();
    let sub_text = SharedString::from(
        detail_line
            .or_else(|| row.pwd.as_deref().map(|p| host.written(p).to_string()))
            .or_else(|| row.title.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned))
            .unwrap_or_default(),
    );

    let spoken = SharedString::from(format!("{title_text}, {host_text} {session_text}, {}", state_kind.label()));

    let badge = view()
        .size(px(17.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| corner(Corner::Small))
        .bg(move || state_kind.badge_bg())
        .text_color(move || state_kind.badge_fg())
        .child(icon(Icon::Rex, 11.0));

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
                .child(
                    label(move || session_text.clone(), small)
                        .flex_shrink_0()
                        .number_of_lines(1_u32)
                        .text_color(|| theme().muted_foreground.opacity(0.7)),
                ),
        )
        .child(
            label(move || state_word.clone(), small)
                .flex_shrink_0()
                .number_of_lines(1_u32)
                .style_with(move |s| match state_kind {
                    RexRowState::Blocked => s.font_weight(STRONG).text_color(|| ink(Ink::AttentionText)),
                    RexRowState::Working => s.font_weight(STRONG).text_color(|| ink(Ink::Live)),
                    RexRowState::Error => s.font_weight(STRONG).text_color(|| theme().destructive),
                    RexRowState::Done | RexRowState::Idle => s.text_color(|| theme().muted_foreground),
                }),
        );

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
        .child(
            label(move || sub_text.clone(), small)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1_u32)
                .style_with(move |s| {
                    if is_prompt_detail {
                        s.font_weight(FontWeight::MEDIUM).text_color(|| ink(Ink::AttentionText))
                    } else {
                        s.text_color(|| theme().muted_foreground)
                    }
                }),
        )
        .child(dot);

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
        .style_when(move || is_selected.get(), move |s| s.bg(wash))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
        .test_id(&key)
        .accessibility_label(move || Some(spoken.clone()))
        .selected(move || is_selected.get())
        .on_press(move || open.pick(desk, host, pick_target.clone()))
        .child(top)
        .child(title)
        .child(bottom);

    let ctx_target = stored(target);
    let act = move |act_key: &'static str| {
        let target = ctx_target.get();
        match act_key {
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
            "refresh" => {
                host.rex_refresh_list(None);
                host.rex_read_pane(target.host_id, target.session_id, target.block_id, Some(DEFAULT_READ_LINES));
            }
            _ => {}
        }
    };
    offering(
        row_btn,
        || {
            vec![
                Act { key: "continue", name: "Continue in Alton", symbol: "arrow.up.right.square" },
                Act { key: "refresh", name: "Refresh", symbol: "arrow.clockwise" },
            ]
        },
        act,
    )
}

/// Compact offline/connecting server notice shown at the bottom of the sidebar `Rex` group.
pub(in crate::screens) fn offline_host_row(desk: Desk, h: RexHostDetail) -> impl IntoElement {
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
                .child(label(move || host_label.clone(), Type::Micro).font_weight(STRONG).text_color(|| theme().foreground))
                .child(
                    label(move || detail.clone(), Type::Micro)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .text_color(|| theme().muted_foreground),
                ),
        )
}

/// Primary title for a sidebar Rex row (avoids repeating `session_label` already shown on line 1).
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
