//! True split-pane workspace for Rex sessions: renders all visible panes in the active Rex window
//! simultaneously with Rex-style pane headers (`>_` -> `✥` hover drag pill, per-pane desktop
//! Continue / Copy / Reconnect controls, plus Split Right / Split Down / Zoom / Close controls),
//! live 60fps resizable dividers (with double-click equalize), and 5-zone drag-to-rearrange
//! (split left/right/top/bottom or swap in place).

use std::{cell::Cell, collections::HashMap, rc::Rc};

use alton_proto::{RexAddMode, RexSplitDirection, clean_rex_pwd};
use nsh_base::{TerminalApi, TerminalEvent, theme};
use nsh_core::{keymap::When, prelude::*, time::unix_ms};

use super::{
    DEFAULT_READ_LINES, DropTarget, Open, PaneSlot, RexRowState, RexTarget, RexWindowView, SplitDivider,
    compute_window_slots, continue_in_alton, hit_test_drop_target,
};
use crate::{
    desk::Desk,
    host::{Host, RexCache},
    keybindings::ActionId,
    screens::terminal::keys,
    ui::{
        Corner, INSTANT, Icon, Ink, STRONG, Size, Type, Variant, action_tooltip, button, corner, icon, icon_of, ink,
        label, small_icon_button, small_icon_button_of,
    },
};

const SPLIT_GUTTER: f32 = 6.0;
const DIVIDER_GRIP: f32 = 8.0;
const PANE_HEAD_HEIGHT: f32 = 30.0;
const DRAG_ACTIVATE_PX: f32 = 6.0;
const DOUBLE_CLICK_MS: f64 = 360.0;
const RESIZE_COMMIT_THROTTLE_MS: f64 = 90.0;

#[derive(Debug, Clone, PartialEq)]
struct DragPaneState {
    block_id: String,
    label: SharedString,
    origin_stage_x: f32,
    origin_stage_y: f32,
    cursor_x: f32,
    cursor_y: f32,
    engaged: bool,
    target: Option<DropTarget>,
}

/// Interactive split-pane stage for the active Rex window (desktop & wide tablet layouts).
#[allow(clippy::too_many_arguments)]
pub(super) fn rex_split_stage(
    desk: Desk,
    host: Host,
    open: Open,
    cache: Memo<RexCache>,
    active_window: Memo<RexWindowView>,
    active_target: Memo<RexTarget>,
    modifiers: Signal<keys::Modifiers>,
    term_refs: Stored<HashMap<String, ComponentRef<nsh_base::Terminal>>>,
    on_user_input: Rc<dyn Fn()>,
    on_split_pane: Rc<dyn Fn(RexTarget, RexAddMode)>,
    on_close_pane: Rc<dyn Fn(RexTarget)>,
    on_zoom_pane: Rc<dyn Fn(RexTarget)>,
) -> View {
    let room = signal(nsh_core::prelude::Size { width: Points(0.0), height: Points(0.0) });
    let drag = signal(Option::<DragPaneState>::None);

    let layout_state = computed(move || {
        let win = active_window.get();
        let active_block = active_target.with(|t| t.block_id.clone());
        compute_window_slots(&win, &active_block)
    });
    let visible_slots = computed(move || {
        layout_state.with(|(slots, _)| slots.iter().filter(|s| s.visible).cloned().collect::<Vec<_>>())
    });
    let dividers = computed(move || layout_state.with(|(_, divs)| divs.clone()));
    let has_splits = move || !dividers.with(Vec::is_empty);

    if is_desktop() {
        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("escape", opts, move |_| {
            if drag.with_untracked(Option::is_some) {
                drag.set(None);
            }
        });
    }

    let host_for_div = host;
    let session_for_div = active_target;

    view()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(|| theme().background)
        .style_when(has_splits, |s| s.bg(|| theme().muted.opacity(0.45)))
        .test_id("rex-split-stage")
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(each(
            move || visible_slots.get(),
            |slot: &PaneSlot| slot.pane.target.block_id.clone(),
            move |slot, _| {
                rex_split_pane(
                    desk,
                    host,
                    open,
                    cache,
                    slot,
                    visible_slots,
                    room,
                    drag,
                    modifiers,
                    term_refs,
                    on_user_input.clone(),
                    on_split_pane.clone(),
                    on_close_pane.clone(),
                    on_zoom_pane.clone(),
                )
            },
        ))
        .child(each(
            move || dividers.get(),
            |div: &SplitDivider| div.key.clone(),
            move |div, _| rex_split_divider(host_for_div, session_for_div, div, room),
        ))
        .child(drop_preview_overlay(drag, room))
        .child(drag_ghost_pill(drag, room))
}

#[allow(clippy::too_many_arguments)]
fn rex_split_pane(
    desk: Desk,
    host: Host,
    open: Open,
    cache: Memo<RexCache>,
    slot: ReadSignal<PaneSlot>,
    all_slots: Memo<Vec<PaneSlot>>,
    room: Signal<nsh_core::prelude::Size<Points>>,
    drag: Signal<Option<DragPaneState>>,
    modifiers: Signal<keys::Modifiers>,
    term_refs: Stored<HashMap<String, ComponentRef<nsh_base::Terminal>>>,
    on_user_input: Rc<dyn Fn()>,
    on_split_pane: Rc<dyn Fn(RexTarget, RexAddMode)>,
    on_close_pane: Rc<dyn Fn(RexTarget)>,
    on_zoom_pane: Rc<dyn Fn(RexTarget)>,
) -> impl IntoElement {
    let initial_target = slot.with_untracked(|s| s.pane.target.clone());
    let pane_key = initial_target.key();
    let block_id = initial_target.block_id.clone();

    let term_ref = component_ref::<nsh_base::Terminal>();
    let alive = Rc::new(Cell::new(true));
    let ended = alive.clone();
    let mount_id = host.rex_mount_terminal(pane_key.clone(), term_ref);
    let reg_block = block_id.clone();
    term_refs.with(|map| {
        map.insert(reg_block, term_ref);
    });
    let unreg_block = block_id.clone();
    cleanup(move || {
        ended.set(false);
        host.rex_unmount_terminal(mount_id);
        let _ = term_refs.try_with(|map| {
            map.remove(&unreg_block);
        });
    });

    let snap_key = pane_key.clone();
    let snapshot_memo = computed(move || {
        cache.with(|c| {
            c.panes.get(&snap_key).cloned().or_else(|| {
                c.pane.clone().filter(|p| {
                    (p.host_id == snap_key.0 || p.host.eq_ignore_ascii_case(&initial_target.host_label))
                        && p.session_id == snap_key.1
                        && p.block_id == snap_key.2
                })
            })
        })
    });

    let focus_key = pane_key.clone();
    let wants_focus = {
        let alive = alive.clone();
        move || {
            alive.get()
                && untracked(|| {
                    !desk.glancing()
                        && !desk.stage().is_full()
                        && (crate::ui::panes() || !desk.stage().is_open())
                        && open.picked().is_some_and(|(h, t)| h == host && t.key() == focus_key)
                })
        }
    };
    let focus_terminal = bind_terminal_autofocus(
        term_ref,
        move || {
            let tick = open.focus_tick();
            let focused = slot.with(|s| s.focused);
            if focused { tick } else { 0 }
        },
        wants_focus.clone(),
    );

    // Fallback plain snapshot rendering on platforms without Ghostty snapshot decoding.
    let unsup_key = pane_key.clone();
    effect(move || {
        if !host.rex_stream_unsupported_for(&unsup_key) {
            return;
        }
        let Some(snap) = snapshot_memo.get() else { return };
        if let Some(api) = term_ref.api::<TerminalApi>() {
            api.reset();
            let normalized = snap.output.replace('\n', "\r\n");
            api.write_bytes(normalized.as_bytes());
        }
    });

    let send_key = pane_key.clone();
    let send_bytes: Rc<dyn Fn(&str)> = Rc::new(move |bytes: &str| {
        if bytes.is_empty() {
            return;
        }
        open.mark_focused(true);
        host.rex_claim_size(&send_key);
        host.rex_write(send_key.0.clone(), send_key.1.clone(), send_key.2.clone(), bytes.as_bytes().to_vec());
    });

    let data_send = send_bytes;
    let resize_key = pane_key.clone();
    let first_size = Cell::new(true);
    let pad_x = if is_desktop() { 14.0 } else { 8.0 };
    let pad_y = if is_desktop() { 8.0 } else { 6.0 };
    let focused_test_id = format!("rex-terminal-{}", block_id);

    let terminal_el = nsh_base::terminal()
        .component_ref(&term_ref)
        .answers(false)
        .auto_resize(false)
        .scrollback(5000)
        .font_size(px(13.0))
        .line_height(px(17.0))
        .cursor_class("bg-foreground/60")
        .accessibility_label("Rex terminal")
        .test_id(&focused_test_id)
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .px(px(pad_x))
        .py(px(pad_y))
        .on_data(move |data: &SharedString| {
            on_user_input();
            let armed = modifiers.get_untracked();
            if !armed.is_empty() {
                let encoded = keys::apply_modifiers(data, armed);
                modifiers.set(keys::Modifiers::default());
                data_send(&encoded);
                if let Some(api) = term_ref.api::<TerminalApi>() {
                    api.clear_input();
                }
            } else {
                data_send(data);
            }
        })
        .on_command_click(move |event: &TerminalEvent| {
            if let TerminalEvent::CommandClick(line, offset) = event
                && let Some(url) = terminal_url_at(line, *offset as usize)
            {
                drop(open_url(url.to_owned()));
            }
        })
        .on_resize(move |event: &TerminalEvent| {
            let TerminalEvent::Resize(cols, rows) = event else { return };
            let cols = (*cols).min(u16::MAX as u32) as u16;
            let rows = (*rows).min(u16::MAX as u32) as u16;
            if cols > 0 && rows > 0 {
                host.rex_terminal_sized(mount_id, &resize_key, cols, rows);
                if first_size.replace(false) && wants_focus() {
                    focus_terminal();
                }
            }
        });

    // Per-pane loading / reconnect overlay.
    let overlay_key = pane_key.clone();
    let status_overlay = dynamic(move || {
        if host.rex_stream_ready_for(&overlay_key) {
            return None;
        }
        let pane_error = cache.with(|c| {
            c.pane_errors
                .get(&overlay_key)
                .cloned()
                .or_else(|| if c.pane_target.as_ref() == Some(&overlay_key) { c.pane_error.clone() } else { None })
        });
        let snapshot = snapshot_memo.get();
        if let Some(err) = pane_error.filter(|e| !e.trim().is_empty())
            && snapshot.is_none()
        {
            let retry_key = overlay_key.clone();
            return Some(
                view().absolute().inset(px(0.0)).items_center().justify_center().bg(|| theme().background).child(
                    empty_state_with_action(err, "Reconnect", move || {
                        host.rex_refresh_stream(
                            retry_key.0.clone(),
                            retry_key.1.clone(),
                            retry_key.2.clone(),
                            Some(DEFAULT_READ_LINES),
                        );
                    }),
                ),
            );
        }
        if snapshot.is_none() {
            return Some(
                view()
                    .absolute()
                    .inset(px(0.0))
                    .items_center()
                    .justify_center()
                    .pointer_events(PointerEvents::None)
                    .child(
                        label("Connecting to Rex terminal\u{2026}", Type::Meta).text_color(|| theme().muted_foreground),
                    ),
            );
        }
        None
    });

    let err_key = pane_key.clone();
    let pane_error_strip = dynamic(move || {
        let err = cache.with(|c| c.pane_errors.get(&err_key).cloned()).filter(|e| !e.trim().is_empty())?;
        if !host.rex_stream_ready_for(&err_key) && snapshot_memo.with(Option::is_none) {
            return None;
        }
        let retry_key = err_key.clone();
        let msg = SharedString::from(err);
        Some(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(|| theme().destructive.opacity(0.35))
                .bg(|| ink(Ink::DangerWash))
                .child(
                    label(move || msg.clone(), Type::Micro)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1_u32)
                        .text_color(|| theme().destructive),
                )
                .child(button(Variant::Default, Size::Xs, "Reconnect").on_press(move || {
                    host.rex_refresh_stream(
                        retry_key.0.clone(),
                        retry_key.1.clone(),
                        retry_key.2.clone(),
                        Some(DEFAULT_READ_LINES),
                    );
                })),
        )
    });

    let is_split = move || slot.with(|s| s.split);
    let is_zoomed = move || slot.with(|s| s.zoomed);
    let is_focused = move || slot.with(|s| s.focused);
    let show_header = move || is_split() || is_zoomed();
    let framed = move || is_split() && !is_zoomed();
    let copied = signal(false);

    let focus_this_pane = move || {
        let Some((picked_host, picked_target)) = open.picked() else { return };
        let target = slot.with_untracked(|s| s.pane.target.clone());
        let already = picked_host == host && picked_target.block_id == target.block_id;
        open.mark_focused(true);
        if !already {
            open.focus_pane(desk, host, target);
        } else if is_desktop() {
            focus_terminal();
        }
    };

    let pane_header = when(show_header, {
        let block_for_drag = block_id.clone();
        let pane_key_for_actions = pane_key.clone();
        let host_for_drop = host;
        let on_split_right = on_split_pane.clone();
        let on_split_down = on_split_pane;
        let on_zoom = on_zoom_pane;
        let on_close = on_close_pane;
        move || {
            let block_cmp = block_for_drag.clone();
            let dragging_memo =
                computed(move || drag.with(|d| d.as_ref().is_some_and(|st| st.engaged && st.block_id == block_cmp)));
            let is_dragging_this = move || dragging_memo.get();
            let title_parts = computed(move || {
                let s = slot.get();
                let snap = snapshot_memo.get();
                let raw_title = snap
                    .as_ref()
                    .and_then(|sn| sn.title.as_deref())
                    .or(s.pane.title.as_deref())
                    .map(str::trim)
                    .filter(|t| !t.is_empty());
                let raw_pwd = snap
                    .as_ref()
                    .and_then(|sn| sn.pwd.as_deref())
                    .or(s.pane.pwd.as_deref())
                    .map(clean_rex_pwd)
                    .filter(|p| !p.is_empty());
                let short_pwd = raw_pwd.as_deref().map(|p| host.written(p).to_string());
                let prog = raw_title
                    .or_else(|| {
                        let lbl = s.pane.target.block_label.trim();
                        (!lbl.is_empty()).then_some(lbl)
                    })
                    .unwrap_or("shell");
                let display_pwd = short_pwd.filter(|p| !prog.contains(p.as_str()));
                let combined = match display_pwd {
                    Some(ref p) => format!("{prog} {p}"),
                    None => prog.to_owned(),
                };
                let state = RexRowState::from_raw(
                    snap.as_ref().and_then(|sn| sn.program_state.as_deref()).or(s.pane.program_state.as_deref()),
                );
                (
                    SharedString::from(prog.to_owned()),
                    SharedString::from(display_pwd.unwrap_or_default()),
                    SharedString::from(combined),
                    state,
                )
            });

            // Left lead icon: `>_` (or status dot) at rest, smoothly swaps to `✥` on pill hover when draggable.
            let can_drag = move || is_split() && !is_zoomed();
            let lead_icon = view()
                .relative()
                .size(px(13.0))
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(
                    view()
                        .absolute()
                        .inset(px(0.0))
                        .items_center()
                        .justify_center()
                        .transition_opacity()
                        .duration(INSTANT)
                        .ease_out()
                        .style_when(is_dragging_this, |s| s.opacity(0.0))
                        .style_when(can_drag, |s| s.group_hover(|g| g.opacity(0.0)))
                        .child(dynamic(move || {
                            let state = title_parts.with(|p| p.3);
                            match state {
                                RexRowState::Blocked | RexRowState::Working | RexRowState::Error => {
                                    view().size(px(6.0)).rounded_full().bg(move || state.dot_color()).into_element()
                                }
                                RexRowState::Done | RexRowState::Idle => icon(Icon::Terminal, 12.0).into_element(),
                            }
                        })),
                )
                .child(
                    view()
                        .absolute()
                        .inset(px(0.0))
                        .items_center()
                        .justify_center()
                        .opacity(0.0)
                        .transition_opacity()
                        .duration(INSTANT)
                        .ease_out()
                        .style_when(is_dragging_this, |s| s.opacity(1.0))
                        .style_when(can_drag, |s| s.group_hover(|g| g.opacity(1.0)))
                        .child(icon(Icon::Move, 12.0)),
                );

            let drag_block_id = block_for_drag.clone();
            let drag_pill = view()
                .group()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(22.0))
                .px_1p5()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .overflow_hidden()
                .rounded(|| corner(Corner::Small))
                .transition_colors()
                .duration(INSTANT)
                .ease_out()
                .text_color(move || if is_focused() { theme().foreground } else { theme().muted_foreground })
                .style_when(can_drag, |s| s.cursor(Cursor::Grab))
                .hover(move |h| if can_drag() { h.bg(|| theme().muted.opacity(0.75)) } else { h })
                .style_when(is_dragging_this, |s| s.cursor(Cursor::Grabbing).bg(|| theme().muted))
                .test_id(&format!("rex-pane-drag-{}", block_for_drag))
                .child(lead_icon)
                .child(
                    label(move || title_parts.with(|p| p.0.clone()), Type::Micro)
                        .style_when(is_focused, |s| s.font_weight(STRONG))
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
                .child(when(
                    move || !title_parts.with(|p| p.1.is_empty()),
                    move || {
                        label(move || title_parts.with(|p| p.1.clone()), Type::Micro)
                            .text_color(|| theme().muted_foreground)
                            .number_of_lines(1_u32)
                            .flex_shrink(2.0)
                            .min_w(px(0.0))
                    },
                ))
                .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
                    if can_drag() {
                        request.claim();
                    }
                }))
                .keep_touches(true)
                .on_responder_grant({
                    let drag_block_id = drag_block_id.clone();
                    move |event: &ResponderEvent| {
                        let s = slot.get_untracked();
                        let sz = room.get_untracked();
                        let inset = if s.split && !s.zoomed { SPLIT_GUTTER / 2.0 } else { 0.0 };
                        let pane_x = s.rect.x * sz.width.0 + inset;
                        let pane_y = s.rect.y * sz.height.0 + inset;
                        let start_x = pane_x + 8.0 + event.location.x.0;
                        let start_y = pane_y + 4.0 + event.location.y.0;
                        let lbl = title_parts.with_untracked(|p| p.2.clone());
                        drag.set(Some(DragPaneState {
                            block_id: drag_block_id.clone(),
                            label: lbl,
                            origin_stage_x: start_x,
                            origin_stage_y: start_y,
                            cursor_x: start_x,
                            cursor_y: start_y,
                            engaged: false,
                            target: None,
                        }));
                    }
                })
                .on_responder_move(move |event: &ResponderEvent| {
                    let Some(mut st) = drag.get_untracked() else { return };
                    let dx = event.gesture.delta.x.0;
                    let dy = event.gesture.delta.y.0;
                    let cx = st.origin_stage_x + dx;
                    let cy = st.origin_stage_y + dy;
                    st.cursor_x = cx;
                    st.cursor_y = cy;
                    if !st.engaged && dx.hypot(dy) >= DRAG_ACTIVATE_PX {
                        st.engaged = true;
                    }
                    if st.engaged {
                        let sz = room.get_untracked();
                        let nx = if sz.width.0 > 1.0 { cx / sz.width.0 } else { -1.0 };
                        let ny = if sz.height.0 > 1.0 { cy / sz.height.0 } else { -1.0 };
                        st.target = all_slots.with_untracked(|slots| hit_test_drop_target(slots, &st.block_id, nx, ny));
                    }
                    drag.set(Some(st));
                })
                .on_responder_release(move |_: &ResponderEvent| {
                    let Some(st) = drag.get_untracked() else { return };
                    drag.set(None);
                    let target = slot.with_untracked(|s| s.pane.target.clone());
                    if !st.engaged {
                        open.focus_pane(desk, host_for_drop, target);
                        return;
                    }
                    if let Some(drop_target) = st.target {
                        match drop_target.zone.split_placement() {
                            Some((dir, side)) => host_for_drop.rex_move_pane(
                                target.host_id,
                                target.session_id,
                                st.block_id,
                                drop_target.anchor_block_id,
                                dir,
                                side,
                            ),
                            None => host_for_drop.rex_swap_panes(
                                target.host_id,
                                target.session_id,
                                st.block_id,
                                drop_target.anchor_block_id,
                            ),
                        }
                    }
                })
                .on_responder_terminate(move |_: &ResponderEvent| {
                    drag.set(None);
                });

            let ready_key = pane_key_for_actions.clone();
            let copy_key = pane_key_for_actions.clone();
            let loading_key = pane_key_for_actions.clone();
            let split_r = on_split_right.clone();
            let split_d = on_split_down.clone();
            let zoom_cb = on_zoom.clone();
            let close_cb = on_close.clone();

            let show_continue = computed(move || {
                slot.with(|s| super::view::pane_shows_continue_button(&s.pane.target, Some(&s.pane), None))
            });
            let header_actions = PaneHeaderActions {
                block_id: block_for_drag.clone(),
                copied,
                show_continue: Rc::new(move || show_continue.get()),
                adding: Rc::new(move || cache.with(|c| c.adding_pane)),
                loading: Rc::new(move || {
                    cache.with(|c| c.pane_loading && c.pane_target.as_ref() == Some(&loading_key))
                }),
                has_output: Rc::new(move || {
                    host.rex_stream_ready_for(&ready_key)
                        || snapshot_memo
                            .with(|s| s.as_ref().is_some_and(|sn| !sn.output.trim_end_matches('\n').is_empty()))
                }),
                on_continue: Rc::new(move || {
                    let target = slot.with_untracked(|s| s.pane.target.clone());
                    let snap = snapshot_memo.get_untracked();
                    continue_in_alton(desk, host, open, &target, snap.as_ref());
                }),
                on_copy: Rc::new(move || {
                    let text = host.rex_terminal_text_for(&copy_key).unwrap_or_else(|| {
                        snapshot_memo.with_untracked(|s| {
                            s.as_ref().map(|sn| sn.output.trim_end_matches('\n').to_owned()).unwrap_or_default()
                        })
                    });
                    if !text.is_empty() {
                        drop(set_clipboard_text(text));
                        copied.set(true);
                        set_timeout(std::time::Duration::from_millis(1500), move || {
                            let _ = copied.try_set(false);
                        });
                    }
                }),
                on_reconnect: Rc::new(move || {
                    let target = slot.with_untracked(|s| s.pane.target.clone());
                    host.rex_refresh_stream(
                        target.host_id,
                        target.session_id,
                        target.block_id,
                        Some(DEFAULT_READ_LINES),
                    );
                }),
                on_split_right: Rc::new(move || {
                    split_r(slot.with_untracked(|s| s.pane.target.clone()), RexAddMode::SplitRight);
                }),
                on_split_down: Rc::new(move || {
                    split_d(slot.with_untracked(|s| s.pane.target.clone()), RexAddMode::SplitDown);
                }),
                on_zoom: Rc::new(move || {
                    zoom_cb(slot.with_untracked(|s| s.pane.target.clone()));
                }),
                on_close: Rc::new(move || {
                    close_cb(slot.with_untracked(|s| s.pane.target.clone()));
                }),
            };
            let pane_actions = pane_actions_view(is_zoomed, is_focused, header_actions);

            let header_spacer =
                view().flex_1().min_w(px(0.0)).h_full().on_mouse_up(move |_: &MouseEvent| focus_this_pane());

            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(PANE_HEAD_HEIGHT))
                .px_2()
                .bg(|| theme().background)
                .border_b_1()
                .border_color(|| theme().border.opacity(0.45))
                .child(drag_pill)
                .child(header_spacer)
                .child(pane_actions)
        }
    });

    let rect = move || slot.with(|s| s.rect);
    let is_blocked =
        move || slot.with(|s| RexRowState::from_raw(s.pane.program_state.as_deref()) == RexRowState::Blocked);
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let inset = move || if framed() { SPLIT_GUTTER / 2.0 } else { 0.0 };
    let block_for_drag_dim = block_id.clone();
    let being_dragged =
        move || drag.with(|d| d.as_ref().is_some_and(|st| st.engaged && st.block_id == block_for_drag_dim));

    view()
        .group()
        .absolute()
        .left(move || if framed() { Length::from(px(rect().x * width() + inset())) } else { Length::from(px(0.0)) })
        .top(move || if framed() { Length::from(px(rect().y * height() + inset())) } else { Length::from(px(0.0)) })
        .right(move || if framed() { auto() } else { Length::from(px(0.0)) })
        .bottom(move || if framed() { auto() } else { Length::from(px(0.0)) })
        .w(move || if framed() { Length::from(px((rect().w * width() - inset() * 2.0).max(0.0))) } else { auto() })
        .h(move || if framed() { Length::from(px((rect().h * height() - inset() * 2.0).max(0.0))) } else { auto() })
        .overflow_hidden()
        .bg(|| theme().background)
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .style_when(framed, |s| s.rounded(|| corner(Corner::Medium)).border_1())
        .style_when(move || framed() && is_blocked(), |s| s.border_color(|| ink(Ink::Attention).opacity(0.65)))
        .style_when(
            move || framed() && !is_blocked() && is_focused(),
            |s| s.border_color(|| theme().foreground.opacity(0.24)),
        )
        .style_when(
            move || framed() && !is_blocked() && !is_focused(),
            |s| s.border_color(|| theme().border.opacity(0.7)),
        )
        .style_when(being_dragged, |s| s.opacity(0.55))
        .test_id(&format!("rex-split-pane-{}", block_id))
        .child(pane_header)
        .child(pane_error_strip)
        .child(
            view()
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .selectable(true)
                .on_mouse_up(move |_: &MouseEvent| focus_this_pane())
                .child(terminal_el)
                .child(status_overlay),
        )
}

#[derive(Clone)]
pub(super) struct PaneHeaderActions {
    pub block_id: String,
    pub copied: Signal<bool>,
    pub show_continue: Rc<dyn Fn() -> bool>,
    pub adding: Rc<dyn Fn() -> bool>,
    pub loading: Rc<dyn Fn() -> bool>,
    pub has_output: Rc<dyn Fn() -> bool>,
    pub on_continue: Rc<dyn Fn()>,
    pub on_copy: Rc<dyn Fn()>,
    pub on_reconnect: Rc<dyn Fn()>,
    pub on_split_right: Rc<dyn Fn()>,
    pub on_split_down: Rc<dyn Fn()>,
    pub on_zoom: Rc<dyn Fn()>,
    pub on_close: Rc<dyn Fn()>,
}

/// Trailing action buttons inside each split or zoomed Rex pane header.
///
/// On desktop, the top context strip hides once a window splits or zooms, so Continue in Alton,
/// Copy terminal output, and Reconnect terminal stream move here beside Split / Zoom / Close.
/// On iPad, the top context strip remains visible for `+` and the `•••` pane menu, so the pane
/// header stays focused on layout controls.
pub(super) fn pane_actions_view(
    is_zoomed: impl Fn() -> bool + Copy + 'static,
    is_focused: impl Fn() -> bool + Copy + 'static,
    actions: PaneHeaderActions,
) -> impl IntoElement {
    dynamic(move || {
        let a = actions.clone();
        let desktop_pane_tools = is_desktop().then(|| {
            let copied = a.copied;
            let has_output = a.has_output.clone();
            let loading = a.loading.clone();
            let on_continue = a.on_continue.clone();
            let on_copy = a.on_copy.clone();
            let on_reconnect = a.on_reconnect.clone();
            let block_id = a.block_id.clone();
            let continue_btn = (a.show_continue)().then(|| {
                small_icon_button(Icon::MessageForward, || "Continue in Alton".into())
                    .size(px(22.0))
                    .test_id(&format!("rex-pane-continue-{block_id}"))
                    .on_press(move || on_continue())
            });

            view()
                .flex_row()
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .child(continue_btn)
                .child(
                    small_icon_button_of(
                        move || if copied.get() { Icon::Check } else { Icon::Copy },
                        move || SharedString::from(if copied.get() { "Copied" } else { "Copy terminal output" }),
                    )
                    .size(px(22.0))
                    .style_when(move || copied.get(), |s| s.text_color(|| ink(Ink::Success)))
                    .test_id(&format!("rex-pane-copy-{block_id}"))
                    .disabled(move || !has_output())
                    .on_press(move || on_copy()),
                )
                .child(
                    small_icon_button(Icon::Refresh, || "Reconnect terminal stream".into())
                        .size(px(22.0))
                        .test_id(&format!("rex-pane-refresh-{block_id}"))
                        .disabled(move || loading())
                        .on_press(move || on_reconnect()),
                )
                .child(
                    view()
                        .w(px(1.0))
                        .h(px(12.0))
                        .mx_0p5()
                        .flex_shrink_0()
                        .bg(|| theme().border.opacity(0.65))
                        .pointer_events(PointerEvents::None),
                )
        });

        let on_zoom = a.on_zoom.clone();
        let on_close = a.on_close.clone();
        let block_id = a.block_id;
        if is_zoomed() {
            view()
                .flex_row()
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .child(desktop_pane_tools)
                .child(
                    small_icon_button(
                        Icon::Shrink,
                        action_tooltip(|| "Restore split".into(), ActionId::StageZoomTerminal),
                    )
                    .size(px(22.0))
                    .rounded_full()
                    .bg(|| theme().ring.opacity(0.16))
                    .text_color(|| theme().ring)
                    .test_id("rex-pane-zoom-restore")
                    .on_press(move || on_zoom()),
                )
                .child(
                    small_icon_button(Icon::Close, || "Close this pane".into())
                        .size(px(22.0))
                        .test_id(&format!("rex-split-close-{block_id}"))
                        .on_press(move || on_close()),
                )
                .into_element()
        } else {
            let adding_r = a.adding.clone();
            let adding_d = a.adding;
            let on_split_right = a.on_split_right;
            let on_split_down = a.on_split_down;
            view()
                .flex_row()
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .style_when(move || !is_focused(), |s| s.opacity(0.0).group_hover(|g| g.opacity(1.0)))
                .child(desktop_pane_tools)
                .child(
                    small_icon_button(
                        Icon::SideBySide,
                        action_tooltip(|| "Split right".into(), ActionId::StageSplitTerminal),
                    )
                    .size(px(22.0))
                    .disabled(move || adding_r())
                    .test_id(&format!("rex-pane-split-right-{block_id}"))
                    .on_press(move || on_split_right()),
                )
                .child(
                    small_icon_button(
                        Icon::Stacked,
                        action_tooltip(|| "Split down".into(), ActionId::StageSplitTerminalDown),
                    )
                    .size(px(22.0))
                    .disabled(move || adding_d())
                    .test_id(&format!("rex-pane-split-down-{block_id}"))
                    .on_press(move || on_split_down()),
                )
                .child(
                    small_icon_button(
                        Icon::Expand,
                        action_tooltip(|| "Zoom this pane".into(), ActionId::StageZoomTerminal),
                    )
                    .size(px(22.0))
                    .test_id(&format!("rex-pane-zoom-{block_id}"))
                    .on_press(move || on_zoom()),
                )
                .child(
                    small_icon_button(Icon::Close, || "Close this pane".into())
                        .size(px(22.0))
                        .test_id(&format!("rex-split-close-{block_id}"))
                        .on_press(move || on_close()),
                )
                .into_element()
        }
    })
}

fn rex_split_divider(
    host: Host,
    active_target: Memo<RexTarget>,
    divider: ReadSignal<SplitDivider>,
    room: Signal<nsh_core::prelude::Size<Points>>,
) -> impl IntoElement {
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let place = move || {
        let d = divider.get();
        match d.direction {
            RexSplitDirection::Horizontal => (
                (d.within.x + d.within.w * d.ratio) * width() - DIVIDER_GRIP / 2.0,
                d.within.y * height(),
                DIVIDER_GRIP,
                d.within.h * height(),
            ),
            RexSplitDirection::Vertical => (
                d.within.x * width(),
                (d.within.y + d.within.h * d.ratio) * height() - DIVIDER_GRIP / 2.0,
                d.within.w * width(),
                DIVIDER_GRIP,
            ),
        }
    };
    let began = signal(Option::<SplitDivider>::None);
    let last_ratio = signal(Option::<f32>::None);
    let last_commit_ms = Rc::new(Cell::new(0.0_f64));
    let last_click_ms = Rc::new(Cell::new(0.0_f64));
    let moved_far = Rc::new(Cell::new(false));
    let dragging = move || began.with(Option::is_some);
    let is_horizontal = move || divider.with(|d| d.direction == RexSplitDirection::Horizontal);

    let indicator = view()
        .rounded_full()
        .bg(|| theme().ring.opacity(0.75))
        .opacity(0.0)
        .transition_opacity()
        .duration(INSTANT)
        .ease_out()
        .group_hover(|s| s.opacity(1.0))
        .style_when(dragging, |s| s.opacity(1.0))
        .w(move || if is_horizontal() { Length::from(px(2.0)) } else { Length::from(relative(1.0)) })
        .h(move || if is_horizontal() { Length::from(relative(1.0)) } else { Length::from(px(2.0)) });

    let grant_moved_far = moved_far.clone();
    let move_moved_far = moved_far.clone();
    let move_commit_ms = last_commit_ms;
    let release_moved_far = moved_far;
    let release_click_ms = last_click_ms;

    view()
        .group()
        .absolute()
        .items_center()
        .justify_center()
        .left(move || px(place().0))
        .top(move || px(place().1))
        .w(move || px(place().2))
        .h(move || px(place().3))
        .style_with(move |s| match divider.with(|d| d.direction) {
            RexSplitDirection::Horizontal => s.cursor(Cursor::ColResize),
            RexSplitDirection::Vertical => s.cursor(Cursor::RowResize),
        })
        .test_id("rex-split-divider")
        .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            began.set(Some(divider.get_untracked()));
            last_ratio.set(None);
            grant_moved_far.set(false);
        })
        .on_responder_move(move |event: &ResponderEvent| {
            let Some(start) = began.get_untracked() else { return };
            let moved = event.gesture.delta;
            if moved.x.0.hypot(moved.y.0) >= 3.0 {
                move_moved_far.set(true);
            }
            let (w, h) = untracked(|| (width(), height()));
            let share = match start.direction {
                RexSplitDirection::Horizontal => moved.x.0 / (start.within.w * w).max(1.0),
                RexSplitDirection::Vertical => moved.y.0 / (start.within.h * h).max(1.0),
            };
            let next = (start.ratio + share).clamp(0.10, 0.90);
            last_ratio.set(Some(next));
            let now = unix_ms();
            let should_commit = now - move_commit_ms.get() >= RESIZE_COMMIT_THROTTLE_MS;
            if should_commit {
                move_commit_ms.set(now);
            }
            let target = active_target.get_untracked();
            host.rex_resize_split(
                target.host_id,
                target.session_id,
                start.before_block_id,
                start.after_block_id,
                start.direction,
                next,
                should_commit,
            );
        })
        .on_responder_release(move |_: &ResponderEvent| {
            let Some(start) = began.get_untracked() else { return };
            began.set(None);
            let final_ratio = last_ratio.get_untracked();
            last_ratio.set(None);
            let target = active_target.get_untracked();
            if !release_moved_far.get() {
                let now = unix_ms();
                if now - release_click_ms.get() <= DOUBLE_CLICK_MS {
                    release_click_ms.set(0.0);
                    host.rex_resize_split(
                        target.host_id,
                        target.session_id,
                        start.before_block_id,
                        start.after_block_id,
                        start.direction,
                        0.5,
                        true,
                    );
                } else {
                    release_click_ms.set(now);
                }
            } else if let Some(ratio) = final_ratio {
                host.rex_resize_split(
                    target.host_id,
                    target.session_id,
                    start.before_block_id,
                    start.after_block_id,
                    start.direction,
                    ratio,
                    true,
                );
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            began.set(None);
            last_ratio.set(None);
        })
        .child(indicator)
}

fn drop_preview_overlay(
    drag: Signal<Option<DragPaneState>>,
    room: Signal<nsh_core::prelude::Size<Points>>,
) -> impl IntoElement {
    dynamic(move || {
        let st = drag.get()?;
        if !st.engaged {
            return None;
        }
        let target = st.target?;
        let sz = room.get();
        let pad = SPLIT_GUTTER;
        let left = target.preview_rect.x * sz.width.0 + pad;
        let top = target.preview_rect.y * sz.height.0 + pad;
        let w = (target.preview_rect.w * sz.width.0 - pad * 2.0).max(0.0);
        let h = (target.preview_rect.h * sz.height.0 - pad * 2.0).max(0.0);
        let caption = SharedString::from(target.zone.label());

        Some(
            view()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(w))
                .h(px(h))
                .items_center()
                .justify_center()
                .rounded(|| corner(Corner::Medium))
                .border_2()
                .border_color(|| theme().ring)
                .bg(|| theme().ring.opacity(0.14))
                .pointer_events(PointerEvents::None)
                .test_id("rex-drop-preview")
                .child(
                    view()
                        .px_2p5()
                        .py_1()
                        .rounded(|| corner(Corner::Medium))
                        .border_1()
                        .border_color(|| theme().ring.opacity(0.45))
                        .bg(|| theme().card.opacity(0.95))
                        .shadow_sm()
                        .child(
                            label(move || caption.clone(), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(|| theme().foreground),
                        ),
                ),
        )
    })
}

fn drag_ghost_pill(
    drag: Signal<Option<DragPaneState>>,
    room: Signal<nsh_core::prelude::Size<Points>>,
) -> impl IntoElement {
    dynamic(move || {
        let st = drag.get()?;
        if !st.engaged {
            return None;
        }
        let sz = room.get();
        let left = (st.cursor_x + 12.0).clamp(6.0, (sz.width.0 - 180.0).max(6.0));
        let top = (st.cursor_y - 12.0).clamp(6.0, (sz.height.0 - 32.0).max(6.0));
        let text = st.label;

        Some(
            view()
                .absolute()
                .left(px(left))
                .top(px(top))
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(26.0))
                .px_2p5()
                .max_w(px(240.0))
                .overflow_hidden()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().ring.opacity(0.5))
                .bg(|| theme().card.opacity(0.96))
                .shadow_lg()
                .pointer_events(PointerEvents::None)
                .test_id("rex-drag-ghost")
                .child(view().text_color(|| theme().ring).child(icon_of(|| Icon::Move, 12.0)))
                .child(
                    label(move || text.clone(), Type::Micro)
                        .font_weight(STRONG)
                        .number_of_lines(1_u32)
                        .text_color(|| theme().foreground),
                ),
        )
    })
}

/// Binds auto-focus for a mounted Rex terminal so selecting or re-selecting a Rex session
/// focuses the terminal input sink immediately (on both desktop and iPad/iOS) without requiring
/// a click inside the terminal viewport.
pub(super) fn bind_terminal_autofocus(
    term_ref: ComponentRef<nsh_base::Terminal>,
    focus_tick: impl Fn() -> u64 + 'static,
    wants_focus: impl Fn() -> bool + Clone + 'static,
) -> impl Fn() + Copy + 'static {
    let focus_terminal = move || {
        if let Some(api) = term_ref.api::<TerminalApi>() {
            api.focus();
        }
    };
    let focus_later = {
        let wants_focus = wants_focus.clone();
        move || {
            if wants_focus() {
                focus_terminal();
            }
        }
    };
    effect(move || {
        let _ = focus_tick();
        if wants_focus() {
            untracked(focus_terminal);
            set_timeout(std::time::Duration::ZERO, focus_later.clone());
        }
    });
    focus_terminal
}

pub(super) fn empty_state_with_action(
    says: impl Into<SharedString>,
    action_title: &'static str,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let says: SharedString = says.into();
    view()
        .flex_1()
        .py_8()
        .px_6()
        .gap_3()
        .items_center()
        .justify_center()
        .child(
            label(move || says.clone(), Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground),
        )
        .child(button(Variant::Default, Size::Sm, action_title).on_press(on_press))
        .into_element()
}

pub(super) fn terminal_url_at(line: &str, offset: usize) -> Option<&str> {
    let start = line.to_ascii_lowercase().rmatch_indices("http").find_map(|(i, _)| {
        if i > offset {
            return None;
        }
        crate::ui::is_safe_http_url(line[i..].split_whitespace().next()?).then_some(i)
    })?;
    let mut url =
        line[start..].split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`')).next()?;
    loop {
        url = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let close = url.chars().next_back()?;
        let open = match close {
            ')' => '(',
            ']' => '[',
            '}' => '{',
            _ => break,
        };
        if url.matches(open).count() >= url.matches(close).count() {
            break;
        }
        url = &url[..url.len() - 1];
    }
    (offset < start + url.len() && crate::ui::is_safe_http_url(url)).then_some(url)
}
