//! True split-pane and floating-pane workspace for Rex sessions: renders all visible tiled and
//! floating panes in the active Rex window simultaneously with Rex-style pane headers (`>_` -> `✥`
//! hover drag pill, per-pane desktop Continue / Reconnect tools, plus Split Right / Split Down /
//! Float / Zoom / Close controls), live 60fps resizable dividers (with double-click equalize),
//! 5-zone drag-to-rearrange, and movable/resizable/minimizable floating overlays.

mod chrome;

use crate::i18n::{Tr, tr};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use icebow_proto::{RexAddMode, RexSplitDirection, clean_rex_pwd};
use nsh_base::{TerminalApi, TerminalEvent, theme};
use nsh_core::{element::watch_measure, keymap::When, platform::Lifecycle, prelude::*};

pub(super) use self::chrome::rex_fit_chip;
#[cfg(test)]
pub(super) use self::chrome::{PaneHeaderActions, pane_actions_view};
#[cfg(not(test))]
use self::chrome::{PaneHeaderActions, pane_actions_view};
use super::{
    DEFAULT_READ_LINES, DropTarget, Open, PaneSlot, RexRowState, RexTarget, RexWindowView, SplitDivider,
    compute_window_slots, continue_in_icebow, helpers::empty_state_with_action, hit_test_drop_target, layout::Rect,
};
pub(super) use crate::ui::pane_stage::{SPLIT_GUTTER, StageDragLock, pane_head_height};
use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    screens::terminal::{
        keys,
        upload::{TerminalUploadSource, paste_clipboard, terminal_selection_menu, upload_and_insert},
    },
    terminal::emulator::{self, Mouse, RemoteTerminal},
    ui::{
        Icon, Ink, NavFocusable, Size, ToolIcon, Type, Variant, button, icon, ink, is_shell_command, label,
        looks_like_shell_prompt_title,
        pane_stage::{
            DRAG_ACTIVATE_PX, MinimizedPaneChip, PaneDividerGeometry, bind_frozen_terminal_size, pane_card_shell,
            pane_card_z_index, pane_drag_ghost_pill, pane_drag_pill_shell, pane_drop_preview_overlay,
            pane_floating_resizers, pane_header_shell, pane_lead_icon, pane_minimized_floating_bar, pane_split_divider,
            terminal_viewport_padding,
        },
        selection_menu, small_icon_button_sized,
    },
};

#[derive(Debug, Clone, PartialEq)]
struct DragPaneSession {
    block_id: String,
    label: SharedString,
}

#[derive(Clone, Copy)]
struct PaneDragChannels {
    session: Signal<Option<DragPaneSession>>,
    target: Signal<Option<DropTarget>>,
    ghost_x: AnimatedValue,
    ghost_y: AnimatedValue,
}

struct LocalPaneDrag {
    block_id: String,
    label: SharedString,
    origin_stage_x: f32,
    origin_stage_y: f32,
    engaged: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct SplitResizeDraft {
    before_block_id: String,
    after_block_id: String,
    direction: RexSplitDirection,
    ratio: f32,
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
    session_windows: Memo<Vec<RexWindowView>>,
    active_window: Memo<RexWindowView>,
    active_target: Memo<RexTarget>,
    modifiers: Signal<keys::Modifiers>,
    uploading: Signal<bool>,
    term_refs: Stored<HashMap<String, ComponentRef<nsh_base::Terminal>>>,
    stage_drag: StageDragLock,
    paged: bool,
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
    let pane_drag = PaneDragChannels {
        session: signal(Option::<DragPaneSession>::None),
        target: signal(Option::<DropTarget>::None),
        ghost_x: animated_value(0.0_f32),
        ghost_y: animated_value(0.0_f32),
    };
    let split_draft = signal(Option::<SplitResizeDraft>::None);
    let tab_drag = open.tab_drag();
    let stage_ref = element_ref();
    if is_desktop() {
        watch_measure(
            move || stage_ref.node(),
            move |m: &Measurement, _root: nsh_core::prelude::Size<Points>| {
                tab_drag.place_stage(Some(Bounds { origin: m.page, size: m.frame.size }));
            },
        );
        cleanup(move || tab_drag.place_stage(None));
    }

    let layout_state = computed(move || {
        let win = active_window.get();
        let active_block = active_target.with(|t| t.block_id.clone());
        compute_window_slots(&win, &active_block)
    });
    // Live split-divider drag preview is kept isolated from `mounted_slots` so 60fps dragging
    // updates only divider geometry and the resized panes' bounds without recomputing sibling
    // windows or touching non-geometry `PaneSlot` state (headers, actions, titles).
    let draft_layout = computed(move || {
        let draft = split_draft.get()?;
        let mut win = active_window.get();
        if let Some(ref mut layout) = win.layout {
            crate::host::layout_resize_split(
                layout,
                &draft.before_block_id,
                &draft.after_block_id,
                draft.direction,
                draft.ratio,
            );
        }
        let (slots, divs) = compute_window_slots(&win, "");
        let rects: HashMap<String, Rect> = slots
            .into_iter()
            .filter(|s| s.visible && s.floating.is_none())
            .map(|s| (s.pane.target.block_id, s.rect))
            .collect();
        Some((rects, divs))
    });
    let draft_rects =
        computed(move || draft_layout.with(|d| d.as_ref().map(|(rects, _)| rects.clone()).unwrap_or_default()));
    let visible_slots = computed(move || {
        layout_state.with(|(slots, _)| slots.iter().filter(|s| s.visible).cloned().collect::<Vec<_>>())
    });
    let visible_tiled_slots = computed(move || {
        visible_slots.with(|slots| slots.iter().filter(|s| s.floating.is_none()).cloned().collect::<Vec<_>>())
    });
    // Keep sibling windows' panes mounted so swiping between Rex windows on iPad both glides the
    // adjacent window smoothly onto screen from frame 1 (already laid out offscreen at `±stride`,
    // clipped by the outer pager's `overflow_hidden`) AND hands off first responder atomically
    // without dropping/bouncing the iOS software keyboard. Further-away windows stay `display: none`.
    let room_ready = computed(move || room.with(|s| s.width.0 > 0.0));
    let mounted_slots = computed(move || {
        let active_win_id = active_window.with(|w| w.window_id.clone());
        let active_block = active_target.with(|t| t.block_id.clone());
        let windows = session_windows.get();
        let show_neighbors = paged && room_ready.get();
        let active_win_idx = windows.iter().position(|w| w.window_id == active_win_id).unwrap_or(0);
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (win_idx, win) in windows.iter().enumerate() {
            let is_active_win = win_idx == active_win_idx;
            let Some(delta) = (if is_active_win {
                Some(0_isize)
            } else if show_neighbors && win_idx + 1 == active_win_idx {
                Some(-1)
            } else if show_neighbors && win_idx == active_win_idx + 1 {
                Some(1)
            } else {
                None
            }) else {
                continue;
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
                out.push(StageSlot { slot, page_delta: delta, shown: true, active_focused });
            }
        }
        if out.is_empty() {
            out = visible_slots
                .get()
                .into_iter()
                .map(|slot| StageSlot { active_focused: slot.focused, shown: true, page_delta: 0, slot })
                .collect();
        }
        // Keep a stable key order across float, dock, and raise transitions so the single `each`
        // below updates `z_index` in place without unmounting or reordering native terminal views.
        out.sort_by(|a, b| a.slot.pane.target.block_id.cmp(&b.slot.pane.target.block_id));
        out
    });
    let minimized_floating_slots = computed(move || {
        layout_state.with(|(slots, _)| {
            slots.iter().filter(|s| s.floating.as_ref().is_some_and(|f| f.minimized)).cloned().collect::<Vec<_>>()
        })
    });
    let dividers = computed(move || {
        draft_layout
            .with(|d| d.as_ref().map(|(_, divs)| divs.clone()))
            .unwrap_or_else(|| layout_state.with(|(_, divs)| divs.clone()))
    });

    let drag_escape_active = computed(move || {
        pane_drag.session.with(Option::is_some) || pane_drag.target.with(Option::is_some) || tab_drag.dragging()
    });
    effect(move || {
        if !drag_escape_active.get() {
            return;
        }
        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("escape", opts, move |_| {
            batch(|| {
                pane_drag.session.set(None);
                pane_drag.target.set(None);
                tab_drag.pane_let_go();
                super::tab_drag::cancel(desk, open);
            });
        });
    });
    let (tab_label, tab_ghost_x, tab_ghost_y) = tab_drag.ghost();

    let host_for_div = host;
    let session_for_div = active_target;
    let pane_close = on_close_pane.clone();

    let minimized_chips = computed(move || {
        minimized_floating_slots.with(|items| {
            items
                .iter()
                .filter_map(|slot| {
                    let _ = slot.floating.as_ref()?;
                    let target = &slot.pane.target;
                    let block_id = &target.block_id;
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
                    let status_dot = match state {
                        RexRowState::Blocked | RexRowState::Working | RexRowState::Error => Some(state.dot_color()),
                        RexRowState::Done | RexRowState::Idle => None,
                    };
                    Some(MinimizedPaneChip {
                        id: SharedString::from(block_id.clone()),
                        title: SharedString::from(title),
                        status_dot,
                        restore_test_id: SharedString::from(format!("rex-restore-float-{block_id}")),
                        close_test_id: SharedString::from(format!("rex-minimized-close-{block_id}")),
                    })
                })
                .collect::<Vec<_>>()
        })
    });
    let on_restore_chip: Rc<dyn Fn(SharedString)> = Rc::new(move |id| {
        let found = minimized_floating_slots.with_untracked(|items| {
            items
                .iter()
                .find(|s| s.pane.target.block_id == id.as_ref())
                .and_then(|s| Some((s.pane.target.clone(), s.floating.as_ref()?.layer_id.clone())))
        });
        if let Some((target, layer_id)) = found {
            on_restore_layer(target, layer_id);
        }
    });
    let on_close_chip: Rc<dyn Fn(SharedString)> = Rc::new(move |id| {
        let found = minimized_floating_slots.with_untracked(|items| {
            items.iter().find(|s| s.pane.target.block_id == id.as_ref()).map(|s| s.pane.target.clone())
        });
        if let Some(target) = found {
            on_close_pane(target);
        }
    });

    let split_stage = view()
        .element_ref(&stage_ref)
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .when(!paged, |v| v.overflow_hidden().bg(|| theme().muted.opacity(0.45)))
        .test_id("rex-split-stage")
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(each(
            move || mounted_slots.get(),
            |slot: &StageSlot| slot.slot.pane.target.block_id.clone(),
            move |slot, _| {
                rex_split_pane(
                    desk,
                    host,
                    open,
                    slot,
                    draft_rects,
                    visible_tiled_slots,
                    room,
                    pane_drag,
                    stage_drag,
                    modifiers,
                    uploading,
                    term_refs,
                    on_user_input.clone(),
                    on_add_window.clone(),
                    on_split_pane.clone(),
                    pane_close.clone(),
                    on_zoom_pane.clone(),
                    on_float_pane.clone(),
                    on_minimize_layer.clone(),
                    on_raise_layer.clone(),
                )
            },
        ))
        .child(each(
            move || dividers.get(),
            |div: &SplitDivider| div.key.clone(),
            move |div, _| rex_split_divider(host_for_div, session_for_div, div, room, split_draft, stage_drag),
        ))
        .child(pane_drop_preview_overlay(
            move || pane_drag.target.get().or_else(|| tab_drag.target()).map(|t| t.preview()),
            room,
            "rex-drop-preview",
        ))
        .child(pane_drag_ghost_pill(
            move || pane_drag.session.with(|s| s.as_ref().map(|d| d.label.clone())),
            pane_drag.ghost_x,
            pane_drag.ghost_y,
            "rex-drag-ghost",
        ))
        .child(pane_drag_ghost_pill(tab_label, tab_ghost_x, tab_ghost_y, "rex-drag-ghost"));

    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(split_stage).child(pane_minimized_floating_bar(
        NavZone::Session,
        "rex-minimized-floating-bar",
        minimized_chips,
        on_restore_chip,
        on_close_chip,
    ))
}

#[allow(clippy::too_many_arguments)]
fn rex_split_pane(
    desk: Desk,
    host: Host,
    open: Open,
    stage_slot: ReadSignal<StageSlot>,
    draft_rects: Memo<HashMap<String, Rect>>,
    all_slots: Memo<Vec<PaneSlot>>,
    room: Signal<nsh_core::prelude::Size<Points>>,
    pane_drag: PaneDragChannels,
    stage_drag: StageDragLock,
    modifiers: Signal<keys::Modifiers>,
    uploading: Signal<bool>,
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
    let upload_host_id = initial_target.host_id.clone();
    let upload_host_label = initial_target.host_label.clone();

    let term_ref = component_ref::<nsh_base::Terminal>();
    let alive = Rc::new(Cell::new(true));
    let ended = alive.clone();
    let remote = RemoteTerminal::new(term_ref);
    remote.provide();
    let mount_id = host.rex_mount_terminal(pane_key.clone(), remote);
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
        host.rex_cache().with(|c| {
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
        let claim_key = pane_key.clone();
        move |refocus_desktop_terminal: bool| {
            raise();
            host.rex_claim_size(&claim_key);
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

    let mouse_key = pane_key.clone();
    let data_send = send_bytes;
    let data_focus = focus_this_pane.clone();
    let resize_key = pane_key.clone();
    let first_size = Cell::new(true);
    let deferred_size: Rc<Cell<Option<(u16, u16)>>> = Rc::new(Cell::new(None));
    let on_resize_deferred = deferred_size.clone();
    let flush_key = pane_key.clone();
    let can_claim_pane = move || {
        untracked(|| lifecycle() == Lifecycle::Active) && stage_slot.with_untracked(|s| s.shown && s.page_delta == 0)
    };
    let stage = desk.stage();
    effect(move || {
        if !stage_drag.active()
            && !stage.is_resizing()
            && let Some((cols, rows)) = deferred_size.take()
        {
            host.rex_terminal_sized_with_claim(mount_id, &flush_key, cols, rows, can_claim_pane());
        }
    });
    let frozen_size = bind_frozen_terminal_size(move || stage_drag.active() || stage.is_resizing());
    let record_size = frozen_size.clone();
    let frozen_w = frozen_size.clone();
    let frozen_h = frozen_size;
    let (pad_x, pad_y) = terminal_viewport_padding();
    let focused_test_id = format!("rex-terminal-{}", block_id);

    let paste_send = data_send.clone();
    let paste_text: Rc<dyn Fn(&str)> = Rc::new(move |text: &str| {
        if text.is_empty() {
            return;
        }
        modifiers.set(keys::Modifiers::default());
        if let Some(api) = term_ref.api::<TerminalApi>() {
            api.paste(text);
            api.clear_input();
            api.focus();
        } else {
            paste_send(text);
        }
    });
    let chord_paste_text = paste_text.clone();

    let terminal_el = nsh_base::terminal()
        .component_ref(&term_ref)
        .scrollback(5000)
        .font_size(px(13.0))
        .line_height(px(17.0))
        .cursor_class("bg-foreground/60")
        .cursor_blink(crate::prefs::terminal_cursor_blink)
        .accessibility_label(tr("app.rex_split.rex_terminal"))
        .test_id(&focused_test_id)
        .absolute()
        .top_0()
        .left_0()
        .w(move || frozen_w.width())
        .h(move || frozen_h.height())
        .px(px(pad_x))
        .py(px(pad_y))
        .on_data(move |data: &SharedString| {
            let mouse = emulator::mouse(data);
            if mouse == Some(Mouse::Passing) {
                let (on, session, block) = mouse_key.clone();
                return host.rex_write(on, session, block, data.as_bytes().to_vec());
            }
            if !stage_slot.with_untracked(|s| s.active_focused) {
                data_focus(false);
            }
            on_user_input();
            if mouse.is_some() {
                return data_send(data);
            }
            let armed = modifiers.get_untracked();
            if !armed.is_empty() {
                modifiers.set(keys::Modifiers::default());
                if keys::is_paste_chord(data, armed) {
                    if let Some(api) = term_ref.api::<TerminalApi>() {
                        api.clear_input();
                    }
                    paste_clipboard(host, chord_paste_text.clone());
                } else {
                    let encoded = keys::apply_modifiers(data, armed);
                    data_send(&encoded);
                    if let Some(api) = term_ref.api::<TerminalApi>() {
                        api.clear_input();
                    }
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
                let is_first = first_size.replace(false);
                if !is_first && (stage_drag.active_untracked() || stage.is_resizing_untracked()) {
                    on_resize_deferred.set(Some((cols, rows)));
                } else {
                    on_resize_deferred.set(None);
                    host.rex_terminal_sized_with_claim(mount_id, &resize_key, cols, rows, can_claim_pane());
                }
                if is_first && wants_focus() {
                    focus_terminal();
                }
            }
        });

    // Per-pane loading / reconnect overlay.
    let overlay_key = pane_key.clone();
    let status_overlay = dynamic(move || {
        if host.rex_stream_ready_for(&overlay_key) || host.rex_host_disabled(&overlay_key.0) {
            return None;
        }
        let pane_error = host.rex_cache().with(|c| {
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
                view()
                    .absolute()
                    .inset(px(0.0))
                    .items_center()
                    .justify_center()
                    .bg(crate::ui::paint::BACKGROUND)
                    .child(empty_state_with_action(err, tr("common.reconnect"), move || {
                        host.rex_refresh_stream(
                            retry_key.0.clone(),
                            retry_key.1.clone(),
                            retry_key.2.clone(),
                            Some(DEFAULT_READ_LINES),
                        );
                    })),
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
                        label(Tr("app.rex_split.connecting_to_rex_terminal"), Type::Meta)
                            .text_color(crate::ui::paint::MUTED_FG),
                    ),
            );
        }
        None
    });

    let err_key = pane_key.clone();
    let pane_error_strip = dynamic(move || {
        if host.rex_host_disabled(&err_key.0) {
            return None;
        }
        let err = host.rex_cache().with(|c| c.pane_errors.get(&err_key).cloned()).filter(|e| !e.trim().is_empty())?;
        if !host.rex_stream_ready_for(&err_key) && snapshot_memo.with(Option::is_none) {
            return None;
        }
        let retry_key = err_key.clone();
        let dismiss_key = err_key.clone();
        let msg = SharedString::from(err);
        let dismiss_side = if is_desktop() { 24.0 } else { 32.0 };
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
                .test_id(&format!("rex-pane-error-strip-{}", err_key.2))
                .child(
                    label(move || msg.clone(), Type::Micro)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1_u32)
                        .text_color(crate::ui::paint::DESTRUCTIVE),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .child({
                            let retry_key_nav = retry_key.clone();
                            button(
                                Variant::Default,
                                if is_desktop() { Size::Xs } else { Size::Sm },
                                tr("common.reconnect"),
                            )
                            .test_id(&format!("rex-pane-error-reconnect-{}", err_key.2))
                            .on_press(move || {
                                host.rex_refresh_stream(
                                    retry_key.0.clone(),
                                    retry_key.1.clone(),
                                    retry_key.2.clone(),
                                    Some(DEFAULT_READ_LINES),
                                );
                            })
                            .nav_focus_in_scope(1, 20, false, move || {
                                host.rex_refresh_stream(
                                    retry_key_nav.0.clone(),
                                    retry_key_nav.1.clone(),
                                    retry_key_nav.2.clone(),
                                    Some(DEFAULT_READ_LINES),
                                );
                                true
                            })
                        })
                        .child({
                            let dismiss_key_nav = dismiss_key.clone();
                            small_icon_button_sized(Icon::Close, dismiss_side, || tr("common.close"))
                                .test_id(&format!("rex-pane-error-dismiss-{}", err_key.2))
                                .on_press(move || {
                                    host.rex_dismiss_pane_error(&dismiss_key);
                                })
                                .nav_focus_in_scope(1, 21, false, move || {
                                    host.rex_dismiss_pane_error(&dismiss_key_nav);
                                    true
                                })
                        }),
                ),
        )
    });

    let is_split_memo = computed(move || stage_slot.with(|s| s.slot.split));
    let is_zoomed_memo = computed(move || stage_slot.with(|s| s.slot.zoomed));
    let is_focused_memo = computed(move || stage_slot.with(|s| s.slot.focused));
    let is_floating_memo = computed(move || stage_slot.with(|s| s.slot.floating.is_some()));
    let can_float_memo = computed(move || stage_slot.with(|s| s.slot.can_float));
    let can_zoom_memo = computed(move || stage_slot.with(|s| s.slot.can_zoom));
    let page_delta_memo = computed(move || stage_slot.with(|s| s.page_delta));
    let is_shown_memo = computed(move || stage_slot.with(|s| s.shown));
    if !is_desktop() {
        let kb_key = pane_key.clone();
        let was_kb_up = Cell::new(untracked(keys::soft_keyboard_visible));
        effect(move || {
            let kb_up = keys::soft_keyboard_visible();
            if was_kb_up.replace(kb_up) != kb_up {
                untracked(|| {
                    if stage_slot.with_untracked(|s| s.shown && s.page_delta == 0)
                        && term_ref.api::<TerminalApi>().is_some_and(|api| api.alternate_screen())
                    {
                        host.rex_claim_size(&kb_key);
                    }
                });
            }
        });
    }
    {
        let claimed_on_active = Cell::new(stage_slot.with_untracked(|s| s.page_delta == 0));
        let fit_key = pane_key.clone();
        effect(move || {
            if page_delta_memo.get() == 0 && !claimed_on_active.replace(true) {
                host.rex_claim_size(&fit_key);
            }
        });
    }
    let is_split = move || is_split_memo.get();
    let is_zoomed = move || is_zoomed_memo.get();
    let is_focused = move || is_focused_memo.get();
    let is_floating = move || is_floating_memo.get();
    let page_delta = move || page_delta_memo.get();
    let is_shown = move || is_shown_memo.get();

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
        let on_split_right = on_split_pane.clone();
        let on_split_down = on_split_pane;
        let on_zoom = on_zoom_pane;
        let on_close = on_close_pane;
        let on_float = on_float_pane;
        let on_minimize = on_minimize_layer;
        let focus_cb = focus_this_pane.clone();
        let raise_cb = raise_if_floating.clone();
        let floating_last_bounds = floating_last_bounds.clone();
        {
            let block_cmp = block_for_drag.clone();
            let dragging_memo =
                computed(move || pane_drag.session.with(|d| d.as_ref().is_some_and(|st| st.block_id == block_cmp)));
            let floating_moved = Rc::new(Cell::new(false));
            let is_moving_floating = move || floating_move_start.with(Option::is_some);
            let is_dragging_this = move || dragging_memo.get() || is_moving_floating();
            let pane_meta = computed(move || {
                stage_slot.with(|s| {
                    (
                        s.slot.pane.title.clone(),
                        s.slot.pane.pwd.clone(),
                        s.slot.pane.target.block_label.clone(),
                        s.slot.pane.program_state.clone(),
                        s.slot.pane.program_kind.clone(),
                        s.slot.pane.process.clone(),
                        s.slot.pane.process_ancestors.clone(),
                    )
                })
            });
            let title_parts = computed(move || {
                let (
                    pane_title,
                    pane_pwd,
                    block_label,
                    pane_program_state,
                    pane_program_kind,
                    pane_process,
                    pane_ancestors,
                ) = pane_meta.get();
                let snap = snapshot_memo.get();
                let raw_title = snap
                    .as_ref()
                    .and_then(|sn| sn.title.as_deref())
                    .or(pane_title.as_deref())
                    .map(str::trim)
                    .filter(|t| !t.is_empty());
                let raw_pwd = snap
                    .as_ref()
                    .and_then(|sn| sn.pwd.as_deref())
                    .or(pane_pwd.as_deref())
                    .map(clean_rex_pwd)
                    .filter(|p| !p.is_empty());
                let raw_kind = snap.as_ref().and_then(|sn| sn.program_kind.as_deref()).or(pane_program_kind.as_deref());
                let raw_process = snap.as_ref().and_then(|sn| sn.process.as_deref()).or(pane_process.as_deref());
                let raw_ancestors: &[String] = snap
                    .as_ref()
                    .filter(|sn| !sn.process_ancestors.is_empty())
                    .map(|sn| sn.process_ancestors.as_slice())
                    .unwrap_or(&pane_ancestors);
                let detected_tool =
                    ToolIcon::detect(raw_process, raw_ancestors, raw_kind, raw_title, Some(block_label.as_str()));
                let header_glyph = detected_tool.map_or(Icon::Terminal, Icon::Tool);
                let process_tool = ToolIcon::detect(raw_process, raw_ancestors, None, None, None);

                let short_pwd = raw_pwd.as_deref().map(|p| host.written(p).to_string());
                let clean_title = raw_title.filter(|t| !looks_like_shell_prompt_title(t));
                let prog: String = if let Some(t) = clean_title {
                    t.to_owned()
                } else if let Some(tool) = process_tool {
                    tool.display_name().to_owned()
                } else if let Some(proc_name) = raw_process.map(str::trim).filter(|s| !s.is_empty())
                    && (is_shell_command(proc_name) || raw_title.is_none_or(looks_like_shell_prompt_title))
                {
                    proc_name.to_owned()
                } else if let Some(t) = raw_title {
                    t.to_owned()
                } else {
                    let lbl = block_label.trim();
                    if lbl.is_empty() { "shell".to_owned() } else { lbl.to_owned() }
                };
                let display_pwd = short_pwd.filter(|p| !prog.contains(p.as_str()));
                let combined = match display_pwd {
                    Some(ref p) => format!("{prog} {p}"),
                    None => prog.clone(),
                };
                let state = RexRowState::from_raw(
                    snap.as_ref().and_then(|sn| sn.program_state.as_deref()).or(pane_program_state.as_deref()),
                );
                (
                    SharedString::from(prog),
                    SharedString::from(display_pwd.unwrap_or_default()),
                    SharedString::from(combined),
                    state,
                    header_glyph,
                )
            });

            // Left lead icon: running tool glyph or `>_` (or status dot) at rest, smoothly swaps to `✥` on pill hover when draggable.
            let can_drag_tiled = move || is_split() && !is_zoomed() && !is_floating();
            let can_drag = move || can_drag_tiled() || is_floating();
            let pill_height = if is_desktop() { 22.0 } else { 34.0 };
            let lead_icon = pane_lead_icon(is_dragging_this, can_drag, move |lead_glyph, lead_dot| {
                let (state, glyph) = title_parts.with(|p| (p.3, p.4));
                match state {
                    RexRowState::Blocked | RexRowState::Working | RexRowState::Error => {
                        view().size(px(lead_dot)).rounded_full().bg(move || state.dot_color()).into_element()
                    }
                    RexRowState::Done | RexRowState::Idle => icon(glyph, lead_glyph).into_element(),
                }
            });

            let tab_drag = open.tab_drag();
            let drag_block_id = block_for_drag.clone();
            let suppress_header_press = Rc::new(Cell::new(false));
            let grant_suppress = suppress_header_press.clone();
            let move_suppress = suppress_header_press.clone();
            let local_drag: Rc<RefCell<Option<LocalPaneDrag>>> = Rc::new(RefCell::new(None));
            let grant_local = local_drag.clone();
            let move_local = local_drag.clone();
            let release_local = local_drag.clone();
            let terminate_local = local_drag;
            let pill_drag_lock = stage_drag.handle();
            let pill_grant_lock = pill_drag_lock.clone();
            let pill_release_lock = pill_drag_lock.clone();
            let pill_terminate_lock = pill_drag_lock;
            let drag_pill = pane_drag_pill_shell(
                &format!("rex-pane-drag-{}", block_for_drag),
                is_focused,
                can_drag,
                is_dragging_this,
                lead_icon,
                move || title_parts.with(|p| p.0.clone()),
                move || title_parts.with(|p| p.1.clone()),
            )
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
                    *grant_local.borrow_mut() = Some(LocalPaneDrag {
                        block_id: drag_block_id.clone(),
                        label: lbl,
                        origin_stage_x: start_x,
                        origin_stage_y: start_y,
                        engaged: false,
                    });
                }
            })
            .on_responder_move(move |event: &ResponderEvent| {
                let mut guard = move_local.borrow_mut();
                let Some(st) = guard.as_mut() else { return };
                let dx = event.gesture.delta.x.0;
                let dy = event.gesture.delta.y.0;
                let cx = st.origin_stage_x + dx;
                let cy = st.origin_stage_y + dy;
                let sz = room.get_untracked();
                let ghost_left = (cx + 12.0).clamp(6.0, (sz.width.0 - 180.0).max(6.0));
                let ghost_top = (cy - 12.0).clamp(6.0, (sz.height.0 - 32.0).max(6.0));
                if !st.engaged && dx.hypot(dy) >= DRAG_ACTIVATE_PX {
                    st.engaged = true;
                    move_suppress.set(true);
                    pane_drag.ghost_x.set(ghost_left);
                    pane_drag.ghost_y.set(ghost_top);
                    pane_drag
                        .session
                        .set(Some(DragPaneSession { block_id: st.block_id.clone(), label: st.label.clone() }));
                }
                if st.engaged {
                    if pane_drag.session.with_untracked(Option::is_none) {
                        *guard = None;
                        return;
                    }
                    pane_drag.ghost_x.set(ghost_left);
                    pane_drag.ghost_y.set(ghost_top);
                    tab_drag.pane_moved(cx, cy, sz.width.0, event.page);
                    let nx = if sz.width.0 > 1.0 { cx / sz.width.0 } else { -1.0 };
                    let ny = if sz.height.0 > 1.0 { cy / sz.height.0 } else { -1.0 };
                    let next_target =
                        all_slots.with_untracked(|slots| hit_test_drop_target(slots, &st.block_id, nx, ny));
                    if pane_drag.target.get_untracked() != next_target {
                        pane_drag.target.set(next_target);
                    }
                }
            })
            .on_responder_release(move |_: &ResponderEvent| {
                pill_release_lock.release();
                let Some(st) = release_local.borrow_mut().take() else { return };
                let drop_target = pane_drag.target.get_untracked();
                let was_active = pane_drag.session.with_untracked(Option::is_some);
                let becomes_tab = tab_drag.pane_let_go();
                batch(|| {
                    if was_active {
                        pane_drag.session.set(None);
                    }
                    if drop_target.is_some() {
                        pane_drag.target.set(None);
                    }
                });
                let target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
                if !st.engaged {
                    open.focus_pane(desk, host_for_drop, target);
                    return;
                }
                if was_active && becomes_tab {
                    batch(|| {
                        let RexTarget { host_id, session_id, block_id, .. } = target.clone();
                        host_for_drop.rex_break_pane(host_id, session_id, block_id);
                        open.pick(desk, host_for_drop, target);
                    });
                } else if was_active && let Some(drop_target) = drop_target {
                    match drop_target.split_placement() {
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
                terminate_local.borrow_mut().take();
                tab_drag.pane_let_go();
                batch(|| {
                    pane_drag.session.set(None);
                    pane_drag.target.set(None);
                });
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
                stage_slot
                    .with(|s| super::helpers::pane_shows_continue_button(&s.slot.pane.target, Some(&s.slot.pane), None))
            });
            let header_actions = PaneHeaderActions {
                block_id: block_for_drag.clone(),
                show_continue: Rc::new(move || show_continue.get()),
                adding: Rc::new(move || host.rex_cache().with(|c| c.adding_pane)),
                loading: Rc::new(move || {
                    host.rex_cache().with(|c| c.pane_loading && c.pane_target.as_ref() == Some(&loading_key))
                }),
                is_floating: Rc::new(move || is_floating_memo.get()),
                can_float: Rc::new(move || can_float_memo.get()),
                can_zoom: Rc::new(move || can_zoom_memo.get()),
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
                    continue_in_icebow(desk, host, open, &target, snap.as_ref());
                }),
                on_reconnect: Rc::new(move || {
                    let target = stage_slot.with_untracked(|s| s.slot.pane.target.clone());
                    host.rex_refresh_stream(
                        target.host_id,
                        target.session_id,
                        target.block_id,
                        Some(DEFAULT_READ_LINES),
                    );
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

            let fit_key = pane_key.clone();
            let fit_test_id = format!("rex-pane-fit-{}", block_for_drag);
            let fit_chip = dynamic(move || {
                let mismatch = host.rex_size_mismatch_for(&fit_key)?;
                let claim_key = fit_key.clone();
                let on_fit: Rc<dyn Fn()> = Rc::new(move || {
                    host.rex_claim_size(&claim_key);
                });
                Some(rex_fit_chip(mismatch, &fit_test_id, on_fit))
            });

            let header_focus = focus_cb;
            let header_test_id = format!("rex-pane-header-{}", block_for_drag);
            pane_header_shell(&header_test_id)
                .on_press(move |_: &PressEvent| {
                    if suppress_header_press.replace(false) {
                        return;
                    }
                    if !untracked(is_floating) {
                        header_focus(true);
                    }
                })
                .child(header_drag_area)
                .child(fit_chip)
                .child(pane_actions)
        }
    };

    let rect_block_id = block_id.clone();
    let rect_memo = computed(move || {
        if is_floating()
            && let Some(bounds) = floating_resize_draft.get()
        {
            return bounds;
        }
        let r = if !is_floating()
            && page_delta() == 0
            && let Some(r) = draft_rects.with(|m| m.get(&rect_block_id).copied())
        {
            r
        } else {
            stage_slot.with(|s| s.slot.rect)
        };
        [r.x, r.y, r.w, r.h]
    });
    let rect = move || rect_memo.get();
    let is_blocked_memo = computed(move || {
        stage_slot.with(|s| RexRowState::from_raw(s.slot.pane.program_state.as_deref()) == RexRowState::Blocked)
    });
    let is_blocked = move || is_blocked_memo.get();
    let block_for_drag_dim = block_id.clone();
    let being_dragged_memo =
        computed(move || pane_drag.session.with(|d| d.as_ref().is_some_and(|st| st.block_id == block_for_drag_dim)));
    let being_dragged = move || being_dragged_memo.get();
    let body_ref = element_ref();
    if let Some(kb) = crate::keybindings::current_keybindings() {
        kb.track_terminal_focus(body_ref);
    }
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
        pane_floating_resizers(
            room,
            stage_drag,
            Rc::new(move || {
                stage_slot.with_untracked(|st| {
                    st.slot.floating.as_ref().map(|_| [st.slot.rect.x, st.slot.rect.y, st.slot.rect.w, st.slot.rect.h])
                })
            }),
            Rc::new(|| {}),
            Rc::new(move |draft| floating_resize_draft.set(draft)),
            Rc::new(move |bounds| {
                let (target, layer_id) = stage_slot.with_untracked(|s| {
                    (s.slot.pane.target.clone(), s.slot.floating.as_ref().map(|f| f.layer_id.clone()))
                });
                if let Some(layer_id) = layer_id {
                    host.rex_resize_layer(target.host_id, target.session_id, layer_id, bounds, true);
                }
            }),
            Rc::new(|| {}),
        )
    });

    let z_index_memo =
        computed(move || pane_card_z_index(stage_slot.with(|s| s.slot.floating.as_ref().map(|f| f.z_index))));
    let z_index = move || z_index_memo.get();

    let menu_paste: Rc<dyn Fn()> = {
        let paste_text = paste_text.clone();
        Rc::new(move || paste_clipboard(host, paste_text.clone()))
    };
    let menu_upload_photo: Rc<dyn Fn()> = {
        let paste_text = paste_text.clone();
        Rc::new(move || upload_and_insert(desk, host, TerminalUploadSource::Photos, uploading, paste_text.clone()))
    };
    let menu_upload_files: Rc<dyn Fn()> =
        Rc::new(move || upload_and_insert(desk, host, TerminalUploadSource::Files, uploading, paste_text.clone()));
    let context_menu = move || {
        let can_upload = host.rex_list().with(|list| {
            list.as_ref().is_some_and(|list| {
                list.hosts
                    .iter()
                    .find(|h| h.id == upload_host_id || h.label.eq_ignore_ascii_case(&upload_host_label))
                    .is_some_and(|h| h.is_local)
            })
        });
        selection_menu(terminal_selection_menu(
            None,
            menu_paste.clone(),
            can_upload.then(|| menu_upload_photo.clone()),
            can_upload.then(|| menu_upload_files.clone()),
        ))
    };

    let card_framed = move || (is_split() && !is_zoomed()) || is_floating();
    pane_card_shell(
        format!("rex-split-pane-{block_id}"),
        format!("rex-floating-pane-{block_id}"),
        room,
        rect,
        move || is_shown().then(page_delta),
        z_index,
        card_framed,
        is_floating,
        is_focused,
        is_blocked,
        being_dragged,
        &move_tx,
        &move_ty,
    )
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
            .on_layout(move |b: &Bounds<Points>| record_size.record(b))
            .selectable(true)
            .context_menu(context_menu)
            .focusable(false)
            .on_press(move |_: &PressEvent| pane_focus_press(true))
            .on_mouse_up(move |_: &MouseEvent| pane_focus_mouse(true))
            .child(terminal_el)
            .child(status_overlay),
    )
    .child(floating_resizers)
}

fn rex_split_divider(
    host: Host,
    active_target: Memo<RexTarget>,
    divider: ReadSignal<SplitDivider>,
    room: Signal<nsh_core::prelude::Size<Points>>,
    split_draft: Signal<Option<SplitResizeDraft>>,
    stage_drag: StageDragLock,
) -> impl IntoElement {
    let start_div = signal(Option::<SplitDivider>::None);
    pane_split_divider(
        "rex-split-divider",
        room,
        stage_drag,
        move || {
            let d = divider.get();
            PaneDividerGeometry {
                horizontal_split: d.direction == RexSplitDirection::Horizontal,
                within: [d.within.x, d.within.y, d.within.w, d.within.h],
                ratio: d.ratio,
            }
        },
        (0.10, 0.90),
        Rc::new(move || start_div.set(Some(divider.get_untracked()))),
        Rc::new(move |ratio| {
            let next = ratio.and_then(|r| {
                let d = start_div.get_untracked()?;
                Some(SplitResizeDraft {
                    before_block_id: d.before_block_id,
                    after_block_id: d.after_block_id,
                    direction: d.direction,
                    ratio: r,
                })
            });
            let _ = split_draft.try_set(next);
        }),
        Rc::new(move |ratio| {
            let Some(d) = start_div.get_untracked() else { return };
            let target = active_target.get_untracked();
            host.rex_resize_split(
                target.host_id,
                target.session_id,
                d.before_block_id,
                d.after_block_id,
                d.direction,
                ratio,
                true,
            );
        }),
        Rc::new(move || {
            let Some(d) = start_div.get_untracked() else { return };
            let target = active_target.get_untracked();
            host.rex_resize_split(
                target.host_id,
                target.session_id,
                d.before_block_id,
                d.after_block_id,
                d.direction,
                0.5,
                true,
            );
        }),
        Rc::new(move || {
            let _ = start_div.try_set(None);
        }),
    )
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
