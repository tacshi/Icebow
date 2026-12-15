//! True split-pane and floating-pane workspace for Rex sessions: renders all visible tiled and
//! floating panes in the active Rex window simultaneously with Rex-style pane headers (`>_` -> `✥`
//! hover drag pill, per-pane desktop Continue / Reconnect tools, plus Split Right / Split Down /
//! Float / Zoom / Close controls), live 60fps resizable dividers (with double-click equalize),
//! 5-zone drag-to-rearrange, and movable/resizable/minimizable floating overlays.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use alton_proto::{RexAddMode, RexSplitDirection, clean_rex_pwd};
use nsh_base::{MenuButtonItem, TerminalApi, TerminalEvent, theme};
use nsh_core::{keymap::When, prelude::*, time::unix_ms};

use super::{
    DEFAULT_READ_LINES, DropTarget, Open, PaneSlot, RexRowState, RexTarget, RexWindowView, SplitDivider,
    compute_window_slots, continue_in_alton, hit_test_drop_target, layout::Rect,
};
use crate::{
    desk::Desk,
    host::{Host, RexCache},
    keybindings::{ActionId, NavZone},
    screens::terminal::keys,
    ui::{
        Corner, INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, action_tooltip, button, corner, icon,
        icon_of, ink, label, sized_icon_button, small_icon_button, system_menu,
    },
};

pub(super) const SPLIT_GUTTER: f32 = 6.0;
const FLOAT_MIN_SHARE: f32 = 0.22;
const DRAG_ACTIVATE_PX: f32 = 6.0;
const DOUBLE_CLICK_MS: f64 = 360.0;
const RESIZE_COMMIT_THROTTLE_MS: f64 = 90.0;

pub(super) fn pane_head_height() -> f32 {
    if is_desktop() { 30.0 } else { 44.0 }
}

fn pane_action_btn_size() -> f32 {
    if is_desktop() { 22.0 } else { 36.0 }
}

fn pane_action_btn_slop() -> f32 {
    if is_desktop() { 0.0 } else { 4.0 }
}

fn pane_action_icon_size() -> f32 {
    if is_desktop() { 16.0 } else { 18.0 }
}

fn divider_grip() -> f32 {
    if is_desktop() { 8.0 } else { 20.0 }
}

fn float_resize_grip() -> f32 {
    if is_desktop() { 8.0 } else { 20.0 }
}

fn pane_header_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> nsh_base::ButtonElement {
    sized_icon_button(glyph, pane_action_icon_size(), pane_action_btn_size(), pane_action_btn_slop(), name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloatResizeEdge {
    Right,
    Bottom,
    BottomRight,
}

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

#[derive(Clone, Copy)]
pub(super) struct StageDragLock {
    count: Signal<usize>,
}

impl StageDragLock {
    pub(super) fn new() -> Self {
        Self { count: signal(0) }
    }

    pub(super) fn active(self) -> bool {
        self.count.get() > 0
    }

    pub(super) fn active_untracked(self) -> bool {
        self.count.get_untracked() > 0
    }

    fn handle(self) -> StageDragHandle {
        let held = Rc::new(Cell::new(false));
        let cleanup_held = held.clone();
        let count = self.count;
        cleanup(move || {
            if cleanup_held.replace(false)
                && let Some(n) = untracked(|| count.try_get())
            {
                let _ = count.try_set(n.saturating_sub(1));
            }
        });
        StageDragHandle { count, held }
    }
}

#[derive(Clone)]
struct StageDragHandle {
    count: Signal<usize>,
    held: Rc<Cell<bool>>,
}

impl StageDragHandle {
    fn acquire(&self) {
        if !self.held.replace(true)
            && let Some(n) = untracked(|| self.count.try_get())
        {
            let _ = self.count.try_set(n + 1);
        }
    }

    fn release(&self) {
        if self.held.replace(false)
            && let Some(n) = untracked(|| self.count.try_get())
        {
            let _ = self.count.try_set(n.saturating_sub(1));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct StageSlot {
    slot: PaneSlot,
    /// Horizontal page offset relative to the active window (`-1` prev, `0` active, `+1` next).
    page_delta: isize,
    /// Whether this pane is shown right now (active window, or adjacent window peeking during a swipe).
    shown: bool,
    /// True only for the active window's focused pane (gates keyboard autofocus so peeking neighbors
    /// never steal first responder during a swipe).
    active_focused: bool,
}

/// Interactive split-pane and floating-pane stage for the active Rex window (desktop & wide tablet layouts).
#[allow(clippy::too_many_arguments)]
pub(super) fn rex_split_stage(
    desk: Desk,
    host: Host,
    open: Open,
    cache: Memo<RexCache>,
    session_windows: Memo<Vec<RexWindowView>>,
    active_window: Memo<RexWindowView>,
    active_target: Memo<RexTarget>,
    modifiers: Signal<keys::Modifiers>,
    term_refs: Stored<HashMap<String, ComponentRef<nsh_base::Terminal>>>,
    stage_drag: StageDragLock,
    pager_dragging: Signal<bool>,
    on_user_input: Rc<dyn Fn()>,
    on_add_window: Rc<dyn Fn()>,
    on_split_pane: Rc<dyn Fn(RexTarget, RexAddMode)>,
    on_close_pane: Rc<dyn Fn(RexTarget)>,
    on_zoom_pane: Rc<dyn Fn(RexTarget)>,
    on_float_pane: Rc<dyn Fn(RexTarget)>,
    on_minimize_layer: Rc<dyn Fn(RexTarget, String)>,
    on_restore_layer: Rc<dyn Fn(RexTarget, String)>,
    on_raise_layer: Rc<dyn Fn(RexTarget, String)>,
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
    let visible_tiled_slots = computed(move || {
        visible_slots.with(|slots| slots.iter().filter(|s| s.floating.is_none()).cloned().collect::<Vec<_>>())
    });
    // Keep sibling windows' panes mounted (styled `display: none` at rest, positioned at `±width`
    // while `pager_dragging` is active) so swiping between Rex windows on iPad both glides the
    // adjacent window smoothly onto screen with zero black void AND hands off first responder
    // atomically without dropping/bouncing the iOS software keyboard.
    let mounted_slots = computed(move || {
        let active_win_id = active_window.with(|w| w.window_id.clone());
        let active_block = active_target.with(|t| t.block_id.clone());
        let windows = session_windows.get();
        let dragging_pager = pager_dragging.get();
        let active_win_idx = windows.iter().position(|w| w.window_id == active_win_id).unwrap_or(0);
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (win_idx, win) in windows.iter().enumerate() {
            let is_active_win = win_idx == active_win_idx;
            let delta = if is_active_win {
                Some(0_isize)
            } else if dragging_pager && win_idx + 1 == active_win_idx {
                Some(-1)
            } else if dragging_pager && win_idx == active_win_idx + 1 {
                Some(1)
            } else {
                None
            };
            let focus_id = if is_active_win {
                active_block.as_str()
            } else {
                win.primary_pane().map(|p| p.target.block_id.as_str()).unwrap_or("")
            };
            let (slots, _) = compute_window_slots(win, focus_id);
            for slot in slots {
                if !slot.visible || !seen.insert(slot.pane.target.block_id.clone()) {
                    continue;
                }
                let active_focused = is_active_win && slot.focused;
                out.push(StageSlot { slot, page_delta: delta.unwrap_or(0), shown: delta.is_some(), active_focused });
            }
        }
        if out.is_empty() {
            out = visible_slots
                .get()
                .into_iter()
                .map(|slot| StageSlot { active_focused: slot.focused, shown: true, page_delta: 0, slot })
                .collect();
        }
        out
    });
    let mounted_tiled_slots = computed(move || {
        mounted_slots.with(|slots| slots.iter().filter(|s| s.slot.floating.is_none()).cloned().collect::<Vec<_>>())
    });
    let mounted_floating_slots = computed(move || {
        mounted_slots.with(|slots| slots.iter().filter(|s| s.slot.floating.is_some()).cloned().collect::<Vec<_>>())
    });
    let minimized_floating_slots = computed(move || {
        layout_state.with(|(slots, _)| {
            slots.iter().filter(|s| s.floating.as_ref().is_some_and(|f| f.minimized)).cloned().collect::<Vec<_>>()
        })
    });
    let dividers = computed(move || layout_state.with(|(_, divs)| divs.clone()));

    {
        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("escape", opts, move |_| {
            if drag.with_untracked(Option::is_some) {
                drag.set(None);
            }
        });
    }

    let host_for_div = host;
    let session_for_div = active_target;

    let tiled_input = on_user_input.clone();
    let tiled_add = on_add_window.clone();
    let tiled_split = on_split_pane.clone();
    let tiled_close = on_close_pane.clone();
    let tiled_zoom = on_zoom_pane.clone();
    let tiled_float = on_float_pane.clone();
    let tiled_min = on_minimize_layer.clone();
    let tiled_raise = on_raise_layer.clone();

    let float_input = on_user_input;
    let float_add = on_add_window;
    let float_split = on_split_pane;
    let float_close = on_close_pane.clone();
    let float_zoom = on_zoom_pane;
    let float_toggle = on_float_pane;
    let float_min = on_minimize_layer;
    let float_raise = on_raise_layer;

    view()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(|| theme().muted.opacity(0.45))
        .test_id("rex-split-stage")
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(each(
            move || mounted_tiled_slots.get(),
            |slot: &StageSlot| slot.slot.pane.target.block_id.clone(),
            move |slot, _| {
                rex_split_pane(
                    desk,
                    host,
                    open,
                    cache,
                    slot,
                    visible_tiled_slots,
                    room,
                    drag,
                    stage_drag,
                    modifiers,
                    term_refs,
                    tiled_input.clone(),
                    tiled_add.clone(),
                    tiled_split.clone(),
                    tiled_close.clone(),
                    tiled_zoom.clone(),
                    tiled_float.clone(),
                    tiled_min.clone(),
                    tiled_raise.clone(),
                )
            },
        ))
        .child(each(
            move || dividers.get(),
            |div: &SplitDivider| div.key.clone(),
            move |div, _| rex_split_divider(host_for_div, session_for_div, div, room, stage_drag),
        ))
        .child(each(
            move || mounted_floating_slots.get(),
            |slot: &StageSlot| slot.slot.pane.target.block_id.clone(),
            move |slot, _| {
                rex_split_pane(
                    desk,
                    host,
                    open,
                    cache,
                    slot,
                    visible_tiled_slots,
                    room,
                    drag,
                    stage_drag,
                    modifiers,
                    term_refs,
                    float_input.clone(),
                    float_add.clone(),
                    float_split.clone(),
                    float_close.clone(),
                    float_zoom.clone(),
                    float_toggle.clone(),
                    float_min.clone(),
                    float_raise.clone(),
                )
            },
        ))
        .child(minimized_floating_bar(minimized_floating_slots, on_restore_layer, on_close_pane))
        .child(drop_preview_overlay(drag, room))
        .child(drag_ghost_pill(drag, room))
}

#[allow(clippy::too_many_arguments)]
fn rex_split_pane(
    desk: Desk,
    host: Host,
    open: Open,
    cache: Memo<RexCache>,
    stage_slot: ReadSignal<StageSlot>,
    all_slots: Memo<Vec<PaneSlot>>,
    room: Signal<nsh_core::prelude::Size<Points>>,
    drag: Signal<Option<DragPaneState>>,
    stage_drag: StageDragLock,
    modifiers: Signal<keys::Modifiers>,
    term_refs: Stored<HashMap<String, ComponentRef<nsh_base::Terminal>>>,
    on_user_input: Rc<dyn Fn()>,
    on_add_window: Rc<dyn Fn()>,
    on_split_pane: Rc<dyn Fn(RexTarget, RexAddMode)>,
    on_close_pane: Rc<dyn Fn(RexTarget)>,
    on_zoom_pane: Rc<dyn Fn(RexTarget)>,
    on_float_pane: Rc<dyn Fn(RexTarget)>,
    on_minimize_layer: Rc<dyn Fn(RexTarget, String)>,
    on_raise_layer: Rc<dyn Fn(RexTarget, String)>,
) -> impl IntoElement {
    let initial_target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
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
                && stage_slot.with_untracked(|s| s.shown && s.active_focused)
                && untracked(|| {
                    open.autofocus_allowed_untracked()
                        && !desk.glancing()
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
            let active = stage_slot.with(|s| s.shown && s.active_focused);
            if active && open.autofocus_allowed() { tick } else { 0 }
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

    let raise_if_floating: Rc<dyn Fn()> = Rc::new({
        let on_raise = on_raise_layer;
        move || {
            let (target, layer_id) = stage_slot
                .with_untracked(|s| (s.slot.pane.target.clone(), s.slot.floating.as_ref().map(|f| f.layer_id.clone())));
            if let Some(layer_id) = layer_id {
                on_raise(target, layer_id);
            }
        }
    });

    let focus_this_pane: Rc<dyn Fn(bool)> = Rc::new({
        let raise = raise_if_floating.clone();
        move |refocus_desktop_terminal: bool| {
            raise();
            let Some((picked_host, picked_target)) = untracked(|| open.picked()) else { return };
            let target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
            let already = picked_host == host && picked_target.block_id == target.block_id;
            open.mark_focused(true);
            if !already {
                open.focus_pane(desk, host, target);
            } else if refocus_desktop_terminal && is_desktop() {
                focus_terminal();
            }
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
    let data_focus = focus_this_pane.clone();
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
            if !stage_slot.with_untracked(|s| s.active_focused) {
                data_focus(false);
            }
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
        .on_command_click(crate::screens::terminal::open_command_click)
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
                .child(button(Variant::Default, if is_desktop() { Size::Xs } else { Size::Sm }, "Reconnect").on_press(
                    move || {
                        host.rex_refresh_stream(
                            retry_key.0.clone(),
                            retry_key.1.clone(),
                            retry_key.2.clone(),
                            Some(DEFAULT_READ_LINES),
                        );
                    },
                )),
        )
    });

    let is_split = move || stage_slot.with(|s| s.slot.split);
    let is_zoomed = move || stage_slot.with(|s| s.slot.zoomed);
    let is_focused = move || stage_slot.with(|s| s.slot.focused);
    let is_floating = move || stage_slot.with(|s| s.slot.floating.is_some());

    let move_tx = animated_value(0.0_f32);
    let move_ty = animated_value(0.0_f32);
    let floating_move_start = signal(Option::<(String, [f32; 4])>::None);
    let floating_last_bounds: Rc<Cell<Option<[f32; 4]>>> = Rc::new(Cell::new(None));
    let floating_resize_draft = signal(Option::<[f32; 4]>::None);

    // Keep the GPU translation pinned to the cursor even if a background `RexList` refresh or
    // window resize updates `slot.rect` while a floating pane move is in flight.
    let sync_last_bounds = floating_last_bounds.clone();
    effect(move || {
        if !floating_move_start.with(Option::is_some) {
            return;
        }
        let cur_rect = stage_slot.with(|s| s.slot.rect);
        let sz = room.get();
        if let Some([nx, ny, _, _]) = sync_last_bounds.get() {
            move_tx.set((nx - cur_rect.x) * sz.width.0.max(1.0));
            move_ty.set((ny - cur_rect.y) * sz.height.0.max(1.0));
        }
    });

    let pane_header = {
        let block_for_drag = block_id.clone();
        let pane_key_for_actions = pane_key.clone();
        let host_for_drop = host;
        let on_add_window = on_add_window;
        let on_split_right = on_split_pane.clone();
        let on_split_down = on_split_pane;
        let on_zoom = on_zoom_pane;
        let on_close = on_close_pane;
        let on_float = on_float_pane;
        let on_minimize = on_minimize_layer;
        let focus_cb = focus_this_pane.clone();
        let raise_cb = raise_if_floating.clone();
        let floating_last_bounds = floating_last_bounds.clone();
        let block_cmp = block_for_drag.clone();
        let dragging_memo =
            computed(move || drag.with(|d| d.as_ref().is_some_and(|st| st.engaged && st.block_id == block_cmp)));
        let floating_moved = Rc::new(Cell::new(false));
        let is_moving_floating = move || floating_move_start.with(Option::is_some);
        let is_dragging_this = move || dragging_memo.get() || is_moving_floating();
        let title_parts = computed(move || {
            let s = stage_slot.with(|st| st.slot.clone());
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
        let can_drag_tiled = move || is_split() && !is_zoomed() && !is_floating();
        let can_drag = move || can_drag_tiled() || is_floating();
        let desktop = is_desktop();
        let lead_box = if desktop { 13.0 } else { 15.0 };
        let lead_glyph = if desktop { 12.0 } else { 14.0 };
        let lead_dot = if desktop { 6.0 } else { 7.0 };
        let pill_height = if desktop { 22.0 } else { 34.0 };
        let title_type = if desktop { Type::Micro } else { Type::Meta };
        let lead_icon = view()
            .relative()
            .size(px(lead_box))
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
                                view().size(px(lead_dot)).rounded_full().bg(move || state.dot_color()).into_element()
                            }
                            RexRowState::Done | RexRowState::Idle => icon(Icon::Terminal, lead_glyph).into_element(),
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
                    .child(icon(Icon::Move, lead_glyph)),
            );

        let drag_block_id = block_for_drag.clone();
        let suppress_header_press = Rc::new(Cell::new(false));
        let grant_suppress = suppress_header_press.clone();
        let move_suppress = suppress_header_press.clone();
        let pill_drag_lock = stage_drag.handle();
        let pill_grant_lock = pill_drag_lock.clone();
        let pill_release_lock = pill_drag_lock.clone();
        let pill_terminate_lock = pill_drag_lock;
        let drag_pill = view()
            .group()
            .flex_row()
            .items_center()
            .gap_1p5()
            .h(px(pill_height))
            .px(px(if desktop { 6.0 } else { 8.0 }))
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
                label(move || title_parts.with(|p| p.0.clone()), title_type)
                    .style_when(is_focused, |s| s.font_weight(STRONG))
                    .number_of_lines(1_u32)
                    .flex_shrink(1.0)
                    .min_w(px(0.0)),
            )
            .child(when(
                move || !title_parts.with(|p| p.1.is_empty()),
                move || {
                    label(move || title_parts.with(|p| p.1.clone()), title_type)
                        .text_color(|| theme().muted_foreground)
                        .number_of_lines(1_u32)
                        .flex_shrink(2.0)
                        .min_w(px(0.0))
                },
            ))
            .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
                if can_drag_tiled() {
                    request.claim();
                }
            }))
            .keep_touches(true)
            .on_responder_grant({
                let drag_block_id = drag_block_id.clone();
                let pill_top_offset = (pane_head_height() - pill_height) / 2.0;
                move |event: &ResponderEvent| {
                    grant_suppress.set(false);
                    pill_grant_lock.acquire();
                    let s = stage_slot.with_untracked(|st| st.slot.clone());
                    let sz = room.get_untracked();
                    let inset = if s.floating.is_none() { SPLIT_GUTTER / 2.0 } else { 0.0 };
                    let pane_x = s.rect.x * sz.width.0 + inset;
                    let pane_y = s.rect.y * sz.height.0 + inset;
                    let start_x = pane_x + 8.0 + event.location.x.0;
                    let start_y = pane_y + pill_top_offset + event.location.y.0;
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
                    move_suppress.set(true);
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
                pill_release_lock.release();
                let Some(st) = drag.get_untracked() else { return };
                drag.set(None);
                let target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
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
                pill_terminate_lock.release();
                drag.set(None);
            });

        let loading_key = pane_key_for_actions.clone();
        let copy_key = pane_key_for_actions;
        let split_r = on_split_right.clone();
        let split_d = on_split_down.clone();
        let float_cb = on_float.clone();
        let min_cb = on_minimize.clone();
        let zoom_cb = on_zoom.clone();
        let close_cb = on_close.clone();

        let show_continue = computed(move || {
            stage_slot.with(|s| super::view::pane_shows_continue_button(&s.slot.pane.target, Some(&s.slot.pane), None))
        });
        let header_actions = PaneHeaderActions {
            block_id: block_for_drag.clone(),
            show_continue: Rc::new(move || show_continue.get()),
            adding: Rc::new(move || cache.with(|c| c.adding_pane)),
            loading: Rc::new(move || cache.with(|c| c.pane_loading && c.pane_target.as_ref() == Some(&loading_key))),
            is_floating: Rc::new(move || stage_slot.with(|s| s.slot.floating.is_some())),
            can_float: Rc::new(move || stage_slot.with(|s| s.slot.can_float)),
            can_zoom: Rc::new(move || stage_slot.with(|s| s.slot.can_zoom)),
            on_copy: Rc::new(move || {
                let fallback = snapshot_memo
                    .get_untracked()
                    .map(|s| s.output.trim_end_matches('\n').to_owned())
                    .unwrap_or_default();
                let text = host.rex_terminal_text_for(&copy_key).unwrap_or(fallback);
                if !text.is_empty() {
                    drop(set_clipboard_text(text));
                }
            }),
            on_add_window,
            on_continue: Rc::new(move || {
                let target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
                let snap = snapshot_memo.get_untracked();
                continue_in_alton(desk, host, open, &target, snap.as_ref());
            }),
            on_reconnect: Rc::new(move || {
                let target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
                host.rex_refresh_stream(target.host_id, target.session_id, target.block_id, Some(DEFAULT_READ_LINES));
            }),
            on_split_right: Rc::new(move || {
                split_r(stage_slot.with_untracked(|s| s.slot.pane.target.clone()), RexAddMode::SplitRight);
            }),
            on_split_down: Rc::new(move || {
                split_d(stage_slot.with_untracked(|s| s.slot.pane.target.clone()), RexAddMode::SplitDown);
            }),
            on_float: Rc::new(move || {
                float_cb(stage_slot.with_untracked(|s| s.slot.pane.target.clone()));
            }),
            on_minimize: Rc::new(move || {
                let (target, layer_id) = stage_slot.with_untracked(|s| {
                    (s.slot.pane.target.clone(), s.slot.floating.as_ref().map(|f| f.layer_id.clone()))
                });
                if let Some(layer_id) = layer_id {
                    min_cb(target, layer_id);
                }
            }),
            on_zoom: Rc::new(move || {
                zoom_cb(stage_slot.with_untracked(|s| s.slot.pane.target.clone()));
            }),
            on_close: Rc::new(move || {
                close_cb(stage_slot.with_untracked(|s| s.slot.pane.target.clone()));
            }),
        };
        let pane_actions = pane_actions_view(is_zoomed, is_focused, header_actions);

        let header_spacer = view().flex_1().min_w(px(0.0)).h_full();

        // On floating panes, the entire titlebar leading area (pill + empty spacer) acts as a
        // direct 1:1 GPU-translated drag handle so moving a floating window requires zero
        // per-frame layout passes or mid-drag RPC round-trips.
        let float_drag_lock = stage_drag.handle();
        let float_grant_lock = float_drag_lock.clone();
        let float_release_lock = float_drag_lock.clone();
        let float_terminate_lock = float_drag_lock;
        let grant_moved = floating_moved.clone();
        let grant_raise = raise_cb.clone();
        let grant_last_bounds = floating_last_bounds.clone();
        let move_moved = floating_moved.clone();
        let move_last_bounds = floating_last_bounds.clone();
        let release_moved = floating_moved;
        let release_last_bounds = floating_last_bounds.clone();
        let terminate_last_bounds = floating_last_bounds.clone();
        let header_drag_area = view()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex_row()
            .items_center()
            .gap_1()
            .style_when(is_floating, |s| s.cursor(Cursor::Grab))
            .style_when(move || is_floating() && is_moving_floating(), |s| s.cursor(Cursor::Grabbing))
            .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
                if is_floating() {
                    request.claim();
                }
            }))
            .keep_touches(true)
            .on_responder_grant(move |_: &ResponderEvent| {
                let s = stage_slot.with_untracked(|st| st.slot.clone());
                if let Some(fl) = s.floating {
                    float_grant_lock.acquire();
                    grant_raise();
                    grant_moved.set(false);
                    grant_last_bounds.set(None);
                    move_tx.set(0.0);
                    move_ty.set(0.0);
                    floating_move_start.set(Some((fl.layer_id, [s.rect.x, s.rect.y, s.rect.w, s.rect.h])));
                }
            })
            .on_responder_move(move |event: &ResponderEvent| {
                let Some((_, [sx, sy, sw, sh])) = floating_move_start.get_untracked() else { return };
                let dx = event.gesture.delta.x.0;
                let dy = event.gesture.delta.y.0;
                if dx.hypot(dy) >= 3.0 {
                    move_moved.set(true);
                }
                let sz = room.get_untracked();
                let w = sz.width.0.max(1.0);
                let h = sz.height.0.max(1.0);
                let nx = (sx + dx / w).clamp(0.0, (1.0 - sw).max(0.0));
                let ny = (sy + dy / h).clamp(0.0, (1.0 - sh).max(0.0));
                move_last_bounds.set(Some([nx, ny, sw, sh]));
                let cur_rect = stage_slot.with_untracked(|s| s.slot.rect);
                move_tx.set((nx - cur_rect.x) * w);
                move_ty.set((ny - cur_rect.y) * h);
            })
            .on_responder_release(move |_: &ResponderEvent| {
                float_release_lock.release();
                let Some((layer_id, _)) = floating_move_start.get_untracked() else { return };
                let final_bounds = release_last_bounds.take();
                let moved = release_moved.get();
                let target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
                batch(|| {
                    floating_move_start.set(None);
                    move_tx.set(0.0);
                    move_ty.set(0.0);
                    if !moved {
                        open.focus_pane(desk, host_for_drop, target);
                    } else if let Some(bounds) = final_bounds {
                        host_for_drop.rex_resize_layer(target.host_id, target.session_id, layer_id, bounds, true);
                    }
                });
            })
            .on_responder_terminate(move |_: &ResponderEvent| {
                float_terminate_lock.release();
                floating_move_start.set(None);
                terminate_last_bounds.set(None);
                move_tx.set(0.0);
                move_ty.set(0.0);
            })
            .child(drag_pill)
            .child(header_spacer);

        let header_focus = focus_cb;
        let header_test_id = format!("rex-pane-header-{}", block_for_drag);
        view()
            .flex_shrink_0()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(pane_head_height()))
            .px_2()
            .bg(|| theme().background)
            .border_b_1()
            .border_color(|| theme().border.opacity(0.45))
            .focusable(false)
            .test_id(&header_test_id)
            .on_press(move |_: &PressEvent| {
                if suppress_header_press.replace(false) {
                    return;
                }
                if !untracked(is_floating) {
                    header_focus(true);
                }
            })
            .child(header_drag_area)
            .child(pane_actions)
    };

    let rect = move || {
        if is_floating()
            && let Some([x, y, w, h]) = floating_resize_draft.get()
        {
            return Rect { x, y, w, h };
        }
        stage_slot.with(|s| s.slot.rect)
    };
    let page_delta = move || stage_slot.with(|s| s.page_delta);
    let is_shown = move || stage_slot.with(|s| s.shown);
    let is_blocked = move || {
        stage_slot.with(|s| RexRowState::from_raw(s.slot.pane.program_state.as_deref()) == RexRowState::Blocked)
    };
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let inset = move || if is_floating() { 0.0 } else { SPLIT_GUTTER / 2.0 };
    let is_full_single = move || !is_floating() && page_delta() == 0 && rect() == Rect::WHOLE;
    let block_for_drag_dim = block_id.clone();
    let being_dragged =
        move || drag.with(|d| d.as_ref().is_some_and(|st| st.engaged && st.block_id == block_for_drag_dim));
    let body_ref = element_ref();
    {
        let focus_on_body = focus_this_pane.clone();
        body_ref.on_focus_in(move || {
            if stage_slot.with_untracked(|s| s.shown && s.page_delta == 0) {
                focus_on_body(false);
            }
        });
    }
    let pane_focus_press = focus_this_pane.clone();
    let pane_focus_mouse = focus_this_pane;

    let floating_resizers = when(is_floating, move || {
        view()
            .absolute()
            .inset(px(0.0))
            .pointer_events(PointerEvents::BoxNone)
            .child(floating_resize_handle(
                host,
                stage_slot,
                room,
                floating_resize_draft,
                stage_drag,
                FloatResizeEdge::Right,
            ))
            .child(floating_resize_handle(
                host,
                stage_slot,
                room,
                floating_resize_draft,
                stage_drag,
                FloatResizeEdge::Bottom,
            ))
            .child(floating_resize_handle(
                host,
                stage_slot,
                room,
                floating_resize_draft,
                stage_drag,
                FloatResizeEdge::BottomRight,
            ))
    });

    let test_id = if stage_slot.with_untracked(|s| s.slot.floating.is_some()) {
        format!("rex-floating-pane-{}", block_id)
    } else {
        format!("rex-split-pane-{}", block_id)
    };

    view()
        .group()
        .absolute()
        .left(move || {
            if is_full_single() {
                Length::from(px(inset()))
            } else {
                Length::from(px(page_delta() as f32 * width() + rect().x * width() + inset()))
            }
        })
        .top(
            move || {
                if is_full_single() {
                    Length::from(px(inset()))
                } else {
                    Length::from(px(rect().y * height() + inset()))
                }
            },
        )
        .right(move || if is_full_single() { Length::from(px(inset())) } else { auto() })
        .bottom(move || if is_full_single() { Length::from(px(inset())) } else { auto() })
        .w(
            move || {
                if is_full_single() { auto() } else { Length::from(px((rect().w * width() - inset() * 2.0).max(0.0))) }
            },
        )
        .h(
            move || {
                if is_full_single() { auto() } else { Length::from(px((rect().h * height() - inset() * 2.0).max(0.0))) }
            },
        )
        .bind_translate_x(&move_tx)
        .bind_translate_y(&move_ty)
        .overflow_hidden()
        .bg(|| theme().background)
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .style_when(move || !is_floating(), |s| s.rounded(|| corner(Corner::Medium)).border_1())
        .style_when(is_floating, |s| s.rounded(|| corner(Corner::Large)).border_1().shadow_lg())
        .style_when(is_blocked, |s| s.border_color(|| ink(Ink::Attention).opacity(0.65)))
        .style_when(
            move || !is_floating() && !is_blocked() && is_focused(),
            |s| s.border_color(|| theme().foreground.opacity(0.24)),
        )
        .style_when(
            move || is_floating() && !is_blocked() && is_focused(),
            |s| s.border_color(|| theme().ring.opacity(0.65)),
        )
        .style_when(move || !is_blocked() && !is_focused(), |s| s.border_color(|| theme().border.opacity(0.7)))
        .style_when(move || !is_shown(), |s| s.hidden())
        .style_when(being_dragged, |s| s.opacity(0.55))
        .test_id(&test_id)
        .child(pane_header)
        .child(pane_error_strip)
        .child(
            view()
                .element_ref(&body_ref)
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .selectable(true)
                .focusable(false)
                .on_press(move |_: &PressEvent| pane_focus_press(true))
                .on_mouse_up(move |_: &MouseEvent| pane_focus_mouse(true))
                .child(terminal_el)
                .child(status_overlay),
        )
        .child(floating_resizers)
}

fn floating_resize_handle(
    host: Host,
    stage_slot: ReadSignal<StageSlot>,
    room: Signal<nsh_core::prelude::Size<Points>>,
    draft: Signal<Option<[f32; 4]>>,
    stage_drag: StageDragLock,
    edge: FloatResizeEdge,
) -> View {
    let start_state = signal(Option::<(String, [f32; 4])>::None);
    let last_bounds: Rc<Cell<Option<[f32; 4]>>> = Rc::new(Cell::new(None));
    let drag_lock = stage_drag.handle();
    let grant_lock = drag_lock.clone();
    let release_lock = drag_lock.clone();
    let terminate_lock = drag_lock;

    let grip = float_resize_grip();
    let head_h = pane_head_height();
    let base = match edge {
        FloatResizeEdge::Right => {
            view().absolute().top(px(head_h)).right(px(0.0)).bottom(px(grip)).w(px(grip)).cursor(Cursor::EwResize)
        }
        FloatResizeEdge::Bottom => {
            view().absolute().left(px(0.0)).right(px(grip)).bottom(px(0.0)).h(px(grip)).cursor(Cursor::NsResize)
        }
        FloatResizeEdge::BottomRight => {
            view().absolute().right(px(0.0)).bottom(px(0.0)).size(px(grip + 4.0)).cursor(Cursor::NwseResize)
        }
    };

    let grant_last = last_bounds.clone();
    let move_last = last_bounds.clone();
    let release_last = last_bounds.clone();
    let terminate_last = last_bounds;
    base.claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            let s = stage_slot.with_untracked(|st| st.slot.clone());
            if let Some(fl) = s.floating {
                grant_lock.acquire();
                start_state.set(Some((fl.layer_id, [s.rect.x, s.rect.y, s.rect.w, s.rect.h])));
                grant_last.set(None);
            }
        })
        .on_responder_move(move |event: &ResponderEvent| {
            let Some((_, [sx, sy, sw, sh])) = start_state.get_untracked() else { return };
            let sz = room.get_untracked();
            let dw = event.gesture.delta.x.0 / sz.width.0.max(1.0);
            let dh = event.gesture.delta.y.0 / sz.height.0.max(1.0);
            let max_w = (1.0 - sx).max(FLOAT_MIN_SHARE);
            let max_h = (1.0 - sy).max(FLOAT_MIN_SHARE);
            let (nw, nh) = match edge {
                FloatResizeEdge::Right => ((sw + dw).clamp(FLOAT_MIN_SHARE, max_w), sh),
                FloatResizeEdge::Bottom => (sw, (sh + dh).clamp(FLOAT_MIN_SHARE, max_h)),
                FloatResizeEdge::BottomRight => {
                    ((sw + dw).clamp(FLOAT_MIN_SHARE, max_w), (sh + dh).clamp(FLOAT_MIN_SHARE, max_h))
                }
            };
            let next = [sx, sy, nw, nh];
            move_last.set(Some(next));
            draft.set(Some(next));
        })
        .on_responder_release(move |_: &ResponderEvent| {
            release_lock.release();
            let Some((layer_id, _)) = start_state.get_untracked() else { return };
            let final_bounds = release_last.take();
            let target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
            batch(|| {
                start_state.set(None);
                draft.set(None);
                if let Some(bounds) = final_bounds {
                    host.rex_resize_layer(target.host_id, target.session_id, layer_id, bounds, true);
                }
            });
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            terminate_lock.release();
            start_state.set(None);
            terminate_last.set(None);
            draft.set(None);
        })
}

fn minimized_floating_bar(
    minimized: Memo<Vec<PaneSlot>>,
    on_restore: Rc<dyn Fn(RexTarget, String)>,
    on_close: Rc<dyn Fn(RexTarget)>,
) -> impl IntoElement {
    dynamic(move || {
        let items = minimized.get();
        if items.is_empty() {
            return None;
        }
        let restore = on_restore.clone();
        let close = on_close.clone();
        Some(
            view()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .bottom(px(10.0))
                .items_center()
                .pointer_events(PointerEvents::BoxNone)
                .test_id("rex-minimized-floating-bar")
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .border_1()
                        .border_color(|| theme().border.opacity(0.8))
                        .bg(|| theme().card.opacity(0.95))
                        .shadow_md()
                        .children(items.into_iter().filter_map(move |slot| {
                            let layer_id = slot.floating.as_ref()?.layer_id.clone();
                            let target = slot.pane.target.clone();
                            let block_id = target.block_id.clone();
                            let title = slot
                                .pane
                                .title
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| {
                                    let lbl = target.block_label.trim();
                                    if lbl.is_empty() { "shell" } else { lbl }
                                })
                                .to_owned();
                            let state = RexRowState::from_raw(slot.pane.program_state.as_deref());
                            let restore_cb = restore.clone();
                            let restore_target = target.clone();
                            let close_cb = close.clone();
                            let title_shared = SharedString::from(title);

                            let lead = match state {
                                RexRowState::Blocked | RexRowState::Working | RexRowState::Error => {
                                    view().size(px(6.0)).rounded_full().bg(move || state.dot_color()).into_element()
                                }
                                RexRowState::Done | RexRowState::Idle => icon(Icon::FloatPane, 12.0).into_element(),
                            };

                            let desktop = is_desktop();
                            let chip_h = if desktop { 24.0 } else { 38.0 };
                            let close_side = if desktop { 18.0 } else { 32.0 };
                            let close_slop = if desktop { 0.0 } else { 6.0 };
                            Some(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_0p5()
                                    .rounded_full()
                                    .bg(|| theme().muted.opacity(0.65))
                                    .pl(px(if desktop { 8.0 } else { 12.0 }))
                                    .pr_1()
                                    .h(px(chip_h))
                                    .child({
                                        let restore_cb_remote = restore_cb.clone();
                                        let restore_target_remote = restore_target.clone();
                                        let layer_id_remote = layer_id.clone();
                                        nsh_base::button()
                                            .flex_row()
                                            .items_center()
                                            .gap_1p5()
                                            .h_full()
                                            .hit_slop(EdgeInsets {
                                                top: px(if desktop { 0.0 } else { 3.0 }),
                                                right: px(0.0),
                                                bottom: px(if desktop { 0.0 } else { 3.0 }),
                                                left: px(0.0),
                                            })
                                            .text_color(|| theme().foreground)
                                            .accessibility_label(format!("Restore floating pane {title_shared}"))
                                            .test_id(&format!("rex-restore-float-{block_id}"))
                                            .on_press(move || restore_cb(restore_target.clone(), layer_id.clone()))
                                            .nav_focus_scoped(NavZone::Session, 4, 10, false, move || {
                                                restore_cb_remote(
                                                    restore_target_remote.clone(),
                                                    layer_id_remote.clone(),
                                                );
                                                true
                                            })
                                            .child(lead)
                                            .child(
                                                label(
                                                    move || title_shared.clone(),
                                                    if desktop { Type::Micro } else { Type::Meta },
                                                )
                                                .font_weight(STRONG)
                                                .max_w(px(140.0))
                                                .number_of_lines(1_u32),
                                            )
                                    })
                                    .child({
                                        let close_cb_remote = close_cb.clone();
                                        let target_remote = target.clone();
                                        small_icon_button(Icon::Close, || "Close this pane".into())
                                            .size(px(close_side))
                                            .hit_slop(EdgeInsets::all(px(close_slop)))
                                            .test_id(&format!("rex-minimized-close-{block_id}"))
                                            .on_press(move || close_cb(target.clone()))
                                            .nav_focus_scoped(NavZone::Session, 4, 20, false, move || {
                                                close_cb_remote(target_remote.clone());
                                                true
                                            })
                                    }),
                            )
                        })),
                ),
        )
    })
}

#[derive(Clone)]
pub(super) struct PaneHeaderActions {
    pub block_id: String,
    pub show_continue: Rc<dyn Fn() -> bool>,
    pub adding: Rc<dyn Fn() -> bool>,
    pub loading: Rc<dyn Fn() -> bool>,
    pub is_floating: Rc<dyn Fn() -> bool>,
    pub can_float: Rc<dyn Fn() -> bool>,
    pub can_zoom: Rc<dyn Fn() -> bool>,
    pub on_copy: Rc<dyn Fn()>,
    pub on_add_window: Rc<dyn Fn()>,
    pub on_continue: Rc<dyn Fn()>,
    pub on_reconnect: Rc<dyn Fn()>,
    pub on_split_right: Rc<dyn Fn()>,
    pub on_split_down: Rc<dyn Fn()>,
    pub on_float: Rc<dyn Fn()>,
    pub on_minimize: Rc<dyn Fn()>,
    pub on_zoom: Rc<dyn Fn()>,
    pub on_close: Rc<dyn Fn()>,
}

/// Trailing action buttons inside every Rex pane header (single, split, zoomed, or floating).
///
/// Desktop order: `[Continue?] [Refresh] | [Split right] [Split down] [Float] [Zoom] [Close]`
/// (or `[Continue?] [Refresh] | [Minimize] [Dock] [Close]` on floating panes, and
/// `[Continue?] [Refresh] | [Restore split] [Close]` when zoomed).
/// iPad order: `[••• (Copy, Continue, New tab, Reconnect)] [Split right] [Split down] [Float] [Zoom] [Close]`
/// using touch-sized controls (`36pt` visual / `44pt` hit slop) so single and split tabs expose
/// identical tools in the exact same positions.
pub(super) fn pane_actions_view(
    is_zoomed: impl Fn() -> bool + Copy + 'static,
    is_focused: impl Fn() -> bool + Copy + 'static,
    actions: PaneHeaderActions,
) -> impl IntoElement {
    dynamic(move || {
        let a = actions.clone();
        let floating = (a.is_floating)();
        let tools_visible = move || floating || is_zoomed() || is_focused();
        let desktop_pane_tools = is_desktop().then(|| {
            let loading = a.loading.clone();
            let loading_remote = loading.clone();
            let on_continue = a.on_continue.clone();
            let on_continue_remote = on_continue.clone();
            let on_reconnect = a.on_reconnect.clone();
            let on_reconnect_remote = on_reconnect.clone();
            let block_id = a.block_id.clone();
            let continue_btn = (a.show_continue)().then(|| {
                small_icon_button(Icon::MessageForward, || "Continue in Alton".into())
                    .size(px(22.0))
                    .test_id(&format!("rex-pane-continue-{block_id}"))
                    .on_press(move || on_continue())
                    .nav_focus_scoped_when(NavZone::Session, 1, 100, false, tools_visible, move || {
                        on_continue_remote();
                        true
                    })
            });

            view()
                .flex_row()
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .child(continue_btn)
                .child(
                    small_icon_button(Icon::Refresh, || "Reconnect terminal stream".into())
                        .size(px(22.0))
                        .test_id(&format!("rex-pane-refresh-{block_id}"))
                        .disabled(move || loading())
                        .on_press(move || on_reconnect())
                        .nav_focus_scoped_when(
                            NavZone::Session,
                            1,
                            110,
                            false,
                            move || tools_visible() && !loading_remote(),
                            move || {
                                on_reconnect_remote();
                                true
                            },
                        ),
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

        let mobile_pane_more = (!is_desktop()).then(|| {
            let loading = a.loading.clone();
            let adding = a.adding.clone();
            let on_copy = a.on_copy.clone();
            let on_continue = a.on_continue.clone();
            let on_add_window = a.on_add_window.clone();
            let on_reconnect = a.on_reconnect.clone();
            let block_id = a.block_id.clone();
            let trigger = view()
                .size(px(pane_action_btn_size()))
                .hit_slop(EdgeInsets::all(px(pane_action_btn_slop())))
                .items_center()
                .justify_center()
                .rounded(|| corner(Corner::Small))
                .text_color(|| theme().muted_foreground)
                .child(icon_of(|| Icon::More, pane_action_icon_size()));
            system_menu(
                || "Pane actions".into(),
                move || {
                    vec![MenuButtonItem::section(
                        "Actions",
                        vec![
                            MenuButtonItem::new("act:copy", "Copy output").icon("doc.on.doc"),
                            MenuButtonItem::new("act:continue", "Continue in Alton").icon("arrow.up.right.square"),
                            MenuButtonItem::new("act:add", "New tab").icon("plus").disabled(adding()),
                            MenuButtonItem::new("act:reconnect", "Reconnect terminal stream")
                                .icon("arrow.clockwise")
                                .disabled(loading()),
                        ],
                    )]
                },
                move |picked| match picked {
                    "act:copy" => on_copy(),
                    "act:continue" => on_continue(),
                    "act:add" => on_add_window(),
                    "act:reconnect" => on_reconnect(),
                    _ => {}
                },
                trigger,
            )
            .test_id(&format!("rex-pane-more-{block_id}"))
        });

        let on_float = a.on_float.clone();
        let on_minimize = a.on_minimize.clone();
        let on_zoom = a.on_zoom.clone();
        let on_close = a.on_close.clone();
        let can_float = a.can_float.clone();
        let can_zoom = a.can_zoom.clone();
        let block_id = a.block_id;

        let btn_gap = if is_desktop() { 2.0 } else { 4.0 };
        if floating {
            let on_minimize_remote = on_minimize.clone();
            let on_float_remote = on_float.clone();
            let can_float_remote = can_float.clone();
            let on_close_remote = on_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .style_when(move || !is_focused(), |s| s.opacity(0.65).group_hover(|g| g.opacity(1.0)))
                .child(desktop_pane_tools)
                .child(mobile_pane_more)
                .child(
                    pane_header_icon_button(Icon::Minus, || "Minimize floating pane".into())
                        .test_id(&format!("rex-pane-minimize-{block_id}"))
                        .on_press(move || on_minimize())
                        .nav_focus_scoped(NavZone::Session, 1, 140, false, move || {
                            on_minimize_remote();
                            true
                        }),
                )
                .child(
                    pane_header_icon_button(Icon::FloatPane, || "Dock pane".into())
                        .rounded_full()
                        .bg(|| theme().ring.opacity(0.16))
                        .text_color(|| theme().ring)
                        .disabled(move || !can_float())
                        .test_id(&format!("rex-pane-float-{block_id}"))
                        .on_press(move || on_float())
                        .nav_focus_scoped_when(
                            NavZone::Session,
                            1,
                            150,
                            false,
                            move || can_float_remote(),
                            move || {
                                on_float_remote();
                                true
                            },
                        ),
                )
                .child(
                    pane_header_icon_button(Icon::Close, || "Close this pane".into())
                        .test_id(&format!("rex-split-close-{block_id}"))
                        .on_press(move || on_close())
                        .nav_focus_scoped(NavZone::Session, 1, 160, false, move || {
                            on_close_remote();
                            true
                        }),
                )
                .into_element()
        } else if is_zoomed() {
            let on_zoom_remote = on_zoom.clone();
            let on_close_remote = on_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .child(desktop_pane_tools)
                .child(mobile_pane_more)
                .child(
                    pane_header_icon_button(
                        Icon::Shrink,
                        action_tooltip(|| "Restore split".into(), ActionId::StageZoomTerminal),
                    )
                    .rounded_full()
                    .bg(|| theme().ring.opacity(0.16))
                    .text_color(|| theme().ring)
                    .test_id("rex-pane-zoom-restore")
                    .on_press(move || on_zoom())
                    .nav_focus_scoped(NavZone::Session, 1, 150, true, move || {
                        on_zoom_remote();
                        true
                    }),
                )
                .child(
                    pane_header_icon_button(Icon::Close, || "Close this pane".into())
                        .test_id(&format!("rex-split-close-{block_id}"))
                        .on_press(move || on_close())
                        .nav_focus_scoped(NavZone::Session, 1, 160, false, move || {
                            on_close_remote();
                            true
                        }),
                )
                .into_element()
        } else {
            let adding_r = a.adding.clone();
            let adding_r_remote = adding_r.clone();
            let adding_d = a.adding;
            let adding_d_remote = adding_d.clone();
            let on_split_right = a.on_split_right;
            let on_split_right_remote = on_split_right.clone();
            let on_split_down = a.on_split_down;
            let on_split_down_remote = on_split_down.clone();
            let on_float_remote = on_float.clone();
            let can_float_remote = can_float.clone();
            let on_zoom_remote = on_zoom.clone();
            let can_zoom_remote = can_zoom.clone();
            let on_close_remote = on_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .test_id(&format!("rex-pane-actions-{block_id}"))
                .style_when(
                    move || !is_focused(),
                    |s| {
                        s.opacity(0.0)
                            .pointer_events(PointerEvents::None)
                            .group_hover(|g| g.opacity(1.0).pointer_events(PointerEvents::Auto))
                    },
                )
                .child(desktop_pane_tools)
                .child(mobile_pane_more)
                .child(
                    pane_header_icon_button(
                        Icon::SideBySide,
                        action_tooltip(|| "Split right".into(), ActionId::StageSplitTerminal),
                    )
                    .disabled(move || adding_r())
                    .test_id(&format!("rex-pane-split-right-{block_id}"))
                    .on_press(move || on_split_right())
                    .nav_focus_scoped_when(
                        NavZone::Session,
                        1,
                        120,
                        false,
                        move || is_focused() && !adding_r_remote(),
                        move || {
                            on_split_right_remote();
                            true
                        },
                    ),
                )
                .child(
                    pane_header_icon_button(
                        Icon::Stacked,
                        action_tooltip(|| "Split down".into(), ActionId::StageSplitTerminalDown),
                    )
                    .disabled(move || adding_d())
                    .test_id(&format!("rex-pane-split-down-{block_id}"))
                    .on_press(move || on_split_down())
                    .nav_focus_scoped_when(
                        NavZone::Session,
                        1,
                        130,
                        false,
                        move || is_focused() && !adding_d_remote(),
                        move || {
                            on_split_down_remote();
                            true
                        },
                    ),
                )
                .child(
                    pane_header_icon_button(Icon::FloatPane, || "Float pane".into())
                        .disabled(move || !can_float())
                        .test_id(&format!("rex-pane-float-{block_id}"))
                        .on_press(move || on_float())
                        .nav_focus_scoped_when(
                            NavZone::Session,
                            1,
                            140,
                            false,
                            move || is_focused() && can_float_remote(),
                            move || {
                                on_float_remote();
                                true
                            },
                        ),
                )
                .child(
                    pane_header_icon_button(
                        Icon::Expand,
                        action_tooltip(|| "Zoom this pane".into(), ActionId::StageZoomTerminal),
                    )
                    .disabled(move || !can_zoom())
                    .test_id(&format!("rex-pane-zoom-{block_id}"))
                    .on_press(move || on_zoom())
                    .nav_focus_scoped_when(
                        NavZone::Session,
                        1,
                        150,
                        false,
                        move || is_focused() && can_zoom_remote(),
                        move || {
                            on_zoom_remote();
                            true
                        },
                    ),
                )
                .child(
                    pane_header_icon_button(Icon::Close, || "Close this pane".into())
                        .test_id(&format!("rex-split-close-{block_id}"))
                        .on_press(move || on_close())
                        .nav_focus_scoped_when(NavZone::Session, 1, 160, false, is_focused, move || {
                            on_close_remote();
                            true
                        }),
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
    stage_drag: StageDragLock,
) -> impl IntoElement {
    let drag_lock = stage_drag.handle();
    let grant_lock = drag_lock.clone();
    let release_lock = drag_lock.clone();
    let terminate_lock = drag_lock;
    let grip = divider_grip();
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let place = move || {
        let d = divider.get();
        match d.direction {
            RexSplitDirection::Horizontal => (
                (d.within.x + d.within.w * d.ratio) * width() - grip / 2.0,
                d.within.y * height(),
                grip,
                d.within.h * height(),
            ),
            RexSplitDirection::Vertical => (
                d.within.x * width(),
                (d.within.y + d.within.h * d.ratio) * height() - grip / 2.0,
                d.within.w * width(),
                grip,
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
            grant_lock.acquire();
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
            release_lock.release();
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
            terminate_lock.release();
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
