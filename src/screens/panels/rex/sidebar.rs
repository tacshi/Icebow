//! Compact, server-grouped Rex sidebar rows for the `Rex` sidebar tab.

use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::{DEFAULT_READ_LINES, Open, RexPaneRow, RexRowState, RexSessionRow, continue_in_alton, pane_title};
use crate::{
    desk::Desk,
    host::Host,
    ui::{Act, Corner, INSTANT, Icon, Ink, NavFocusable, STRONG, Type, corner, fingers, ink, label, offering, panes},
};

/// One compact session-grouped Rex sidebar row nested under its server header (or showing its
/// host label inline when `show_host` is true, such as in cross-server search results).
///
/// Line 1: session title + optional `· N panes` + non-idle state label (`Blocked` / `Working` /
/// `Error` / `Done`), with hover-revealed acknowledge action when applicable.
/// Line 2: active OSC 7501 detail, working directory (`~/Code/...`), or pane title.
pub(in crate::screens) fn sidebar_session_row(
    desk: Desk,
    host: Host,
    open: Open,
    row: Memo<RexSessionRow>,
    show_host: bool,
) -> impl IntoElement {
    let initial = row.get_untracked();
    let host_id = initial.host_id;
    let session_id = initial.session_id;
    let sel_host_id = host_id.clone();
    let sel_session_id = session_id.clone();
    let is_selected = computed(move || open.is_session_picked(host, &sel_host_id, &sel_session_id));
    let key = format!("rex-session-{host_id}-{session_id}");

    let touch = fingers();
    let (step, line) = if touch { (Type::Title, 22.0) } else { (Type::Body, 20.0) };
    let (small, head_h) = if touch { (Type::Step, 22.0) } else { (Type::Meta, 20.0) };

    let state_kind = computed(move || row.with(|r| open.effective_session_state(host, r)));
    let can_ack = computed(move || matches!(state_kind.get(), RexRowState::Done | RexRowState::Error));
    let recedes = computed(move || state_kind.get() == RexRowState::Idle);
    let title_text = computed(move || row.with(|r| SharedString::from(sidebar_session_title(r))));
    let meta_suffix = computed(move || {
        row.with(|r| {
            let pane_count = r.panes.len();
            let host_text = if !r.host_display().is_empty() { r.host_display() } else { "Rex" };
            match (show_host, pane_count > 1) {
                (true, true) => Some(SharedString::from(format!("\u{00b7} {host_text} \u{00b7} {pane_count} panes"))),
                (true, false) => Some(SharedString::from(format!("\u{00b7} {host_text}"))),
                (false, true) => Some(SharedString::from(format!("\u{00b7} {pane_count} panes"))),
                (false, false) => None,
            }
        })
    });
    let state_word = computed(move || {
        let kind = state_kind.get();
        (kind != RexRowState::Idle).then(|| SharedString::from(kind.label()))
    });
    let sub_meta = computed(move || {
        let kind = state_kind.get();
        row.with(|r| {
            let primary = r.primary_pane();
            let detail_line = primary
                .and_then(|p| p.program_detail.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let is_prompt_detail = kind == RexRowState::Blocked && detail_line.is_some();
            let sub_text = SharedString::from(
                detail_line
                    .or_else(|| primary.and_then(|p| p.pwd.as_deref()).map(|p| host.written(p).to_string()))
                    .or_else(|| {
                        primary
                            .and_then(|p| p.title.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                    })
                    .unwrap_or_default(),
            );
            (sub_text, is_prompt_detail)
        })
    });
    let spoken = computed(move || {
        let title = title_text.get();
        let kind = state_kind.get();
        row.with(|r| {
            let pane_count = r.panes.len();
            let host_text = if !r.host_display().is_empty() { r.host_display() } else { "Rex" };
            SharedString::from(if pane_count > 1 {
                format!("{title}, {host_text}, {pane_count} panes, {}", kind.label())
            } else {
                format!("{title}, {host_text}, {}", kind.label())
            })
        })
    });

    let suffix_el = when(
        move || meta_suffix.with(Option::is_some),
        move || {
            label(move || meta_suffix.get().unwrap_or_default(), small)
                .flex_shrink_0()
                .number_of_lines(1_u32)
                .text_color(|| theme().muted_foreground.opacity(0.8))
        },
    );

    let state_el = when(
        move || state_word.with(Option::is_some),
        move || {
            label(move || state_word.get().unwrap_or_default(), small)
                .flex_shrink_0()
                .number_of_lines(1_u32)
                .style_with(move |s| {
                    let s = match state_kind.get() {
                        RexRowState::Blocked => s.font_weight(STRONG).text_color(|| ink(Ink::AttentionText)),
                        RexRowState::Working => s.font_weight(STRONG).text_color(|| ink(Ink::Live)),
                        RexRowState::Error => s.font_weight(STRONG).text_color(|| theme().destructive),
                        RexRowState::Done | RexRowState::Idle => s.text_color(|| theme().muted_foreground),
                    };
                    if can_ack.get() { s.group_hover(|s| s.opacity(0.0)) } else { s }
                })
        },
    );

    let top = view()
        .flex_row()
        .min_h(px(head_h))
        .items_center()
        .gap_2()
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .child(
                    label(move || title_text.get(), step)
                        .font_weight(STRONG)
                        .line_height(px(line))
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(|| theme().foreground),
                )
                .child(suffix_el),
        )
        .child(state_el);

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

    let bottom = when(
        move || sub_meta.with(|(txt, _)| !txt.is_empty()),
        move || {
            label(move || sub_meta.with(|(txt, _)| txt.clone()), small).mt_0p5().number_of_lines(1_u32).style_with(
                move |s| {
                    if sub_meta.with(|(_, is_prompt)| *is_prompt) {
                        s.font_weight(FontWeight::MEDIUM).text_color(|| ink(Ink::AttentionText))
                    } else {
                        s.text_color(|| theme().muted_foreground)
                    }
                },
            )
        },
    );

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
        .style_when(move || recedes.get() && !is_selected.get(), |s| s.opacity(0.78).group_hover(|s| s.opacity(1.0)))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)).opacity(1.0))
        .test_id(&key)
        .accessibility_label(move || Some(spoken.get()))
        .selected(move || is_selected.get())
        .on_press(move || {
            if !editing.get_untracked() {
                let latest = row.get_untracked();
                open.pick_session(desk, host, &latest);
            }
        })
        .child(top)
        .child(bottom);

    let ack_test_id = format!("{key}-ack");
    let ack_btn = when(
        move || can_ack.get(),
        move || {
            crate::ui::small_icon_button(Icon::Settle, || "Acknowledge".into())
                .absolute()
                .top(px(head_h / 2.0 - 4.0))
                .right(px(4.0))
                .opacity(0.0)
                .pointer_events(PointerEvents::None)
                .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
                .focus_visible(|s| s.opacity(1.0))
                .test_id(&ack_test_id)
                .on_press(move || {
                    let latest = row.get_untracked();
                    open.acknowledge_session(host, &latest, true);
                })
        },
    );
    let row_shell = view().relative().group().child(row_btn).child(ack_btn);

    let act = move |act_key: &'static str| {
        let session = row.get_untracked();
        match act_key {
            "acknowledge" => {
                open.acknowledge_session(host, &session, true);
                return;
            }
            "rename" => {
                draft.set(sidebar_session_title(&session));
                editing.set(true);
                return;
            }
            "delete" => {
                if untracked(|| open.is_session_picked(host, &session.host_id, &session.session_id)) {
                    open.close();
                }
                host.rex_delete_session(session.host_id, session.session_id);
                return;
            }
            _ => {}
        }
        let active_target = untracked(|| open.picked())
            .filter(|(h, t)| *h == host && t.host_id == session.host_id && t.session_id == session.session_id)
            .map(|(_, t)| t)
            .or_else(|| session.primary_pane().map(|p| p.target.clone()));
        let Some(target) = active_target else { return };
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
            let commit_nav = commit_rename.clone();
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
                                .on_press(commit_btn)
                                .nav_focus_in_scope(1, 30, false, move || {
                                    commit_nav();
                                    true
                                }),
                        )
                        .child(
                            crate::ui::small_icon_button(Icon::Close, || SharedString::from("Cancel rename"))
                                .test_id("rex-session-rename-cancel")
                                .on_press(move || editing.set(false))
                                .nav_focus_in_scope(1, 31, false, move || {
                                    editing.set(false);
                                    true
                                }),
                        ),
                )
        },
    );

    let normal_row = view().style_when(move || editing.get(), |s| s.hidden()).child(offering(
        row_shell,
        move || session_context_acts(can_ack.get()),
        act,
    ));

    view().w_full().child(edit_card).child(normal_row)
}

pub(super) fn session_context_acts(can_ack: bool) -> Vec<Act> {
    let mut acts = Vec::with_capacity(5);
    if can_ack {
        acts.push(Act::new("acknowledge", "Acknowledge", "checkmark.circle"));
    }
    acts.push(Act::new("continue", "Continue in Alton", "arrow.up.right.square"));
    acts.push(Act::new("rename", "Rename session", "pencil"));
    acts.push(Act::new("refresh", "Refresh", "arrow.clockwise"));
    acts.push(Act::destructive("delete", "Delete session", "trash"));
    acts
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
