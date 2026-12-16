//! Borderless, theme-consistent Rex main view: slim context strip, live interactive Ghostty
//! terminal viewport (with mobile accessory key bar and blocked-state quick actions), and centered
//! **New Rex pane** form.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use alton_proto::{RexAddMode, RexLayoutNode, RexPaneSnapshot, RexSplitDirection, RexSplitSide, clean_rex_pwd};
use nsh_base::{MenuButtonItem, TerminalApi, TerminalEvent, input, tab as base_tab, tabs as base_tabs, theme};
use nsh_core::{geometry::Axis, platform::Lifecycle, prelude::*};

use super::{
    ActiveRex, DEFAULT_READ_LINES, Open, RexPaneRow, RexRowState, RexTarget, RexWindowView, compute_window_slots,
    continue_in_alton,
    create::new_pane_view,
    default_float_bounds, disambiguate_pane_titles, disambiguate_window_titles, fallback_after_pane_close,
    fallback_after_window_close,
    prompt::{BlockedBannerState, BlockedMode, BlockedPromptStabilizer, PromptAction, encode_prompt_action},
    session_panes, session_windows,
    split::{
        SPLIT_GUTTER, StageDragLock, bind_terminal_autofocus as bind_autofocus, empty_state_with_action,
        pane_head_height, rex_fit_chip, rex_split_stage,
    },
};
#[cfg(test)]
pub(super) use super::{
    create::{FolderChoice, new_pane_form},
    split::bind_terminal_autofocus,
};
#[cfg(test)]
pub(super) use crate::screens::terminal::terminal_url_at;
use crate::{
    desk::Desk,
    host::{Host, RexSizeMismatch},
    keybindings::{ActionId, NavZone},
    screens::terminal::keys,
    ui::{
        Corner, INSTANT, Icon, Ink, MinimapPulse, NavFocusable, PAGER_EDGE_CLAMP, STRONG, Size, SwipeRule,
        TerminalDockTab, TerminalMiniPane, Type, Variant, action_tooltip, button, compact, corner, hint_on, icon,
        icon_of, icon_text_button, ink, label, pager_edge_translate_x, pager_page_stride, pager_spring, panes,
        path_line, small, small_icon_button, small_icon_button_of, swipe_committed, swipe_spring, system_menu,
        terminal_minimap_hud, terminal_minimap_hud_at, terminal_tab_dock,
    },
};

#[derive(Clone, PartialEq)]
enum MainViewKey {
    /// Keyed by Rex session (not individual block) so clicking between split panes, resizing,
    /// zooming, or drag-rearranging never tears down or blanks live mounted Ghostty terminals.
    Session {
        host: Host,
        host_id: String,
        session_id: String,
    },
    Creating {
        host: Host,
        initial_rex_host: Option<String>,
    },
    None,
}

/// Renders the active Rex session (with live split panes) or **New Rex pane** form inside Alton's main view.
pub(in crate::screens) fn main_view(desk: Desk, open: Open) -> impl IntoElement {
    let view_key = computed(move || match open.active() {
        Some(ActiveRex::Pane { host, target }) => {
            MainViewKey::Session { host, host_id: target.host_id, session_id: target.session_id }
        }
        Some(ActiveRex::Creating { host, initial_rex_host }) => MainViewKey::Creating { host, initial_rex_host },
        None => MainViewKey::None,
    });
    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(dynamic(move || match view_key.get() {
        MainViewKey::Session { .. } => untracked(|| match open.picked() {
            Some((host, target)) => detail_session(desk, host, open, target).into_element(),
            None => view().flex_1().into_element(),
        }),
        MainViewKey::Creating { host, initial_rex_host } => {
            untracked(|| new_pane_view(desk, host, open, initial_rex_host)).into_element()
        }
        MainViewKey::None => view().flex_1().into_element(),
    }))
}

fn detail_session(desk: Desk, host: Host, open: Open, initial_target: RexTarget) -> impl IntoElement {
    let copied = signal(false);
    let shared_keys = keys::TerminalKeys::current();
    let modifiers = shared_keys.map_or_else(|| signal(keys::Modifiers::default()), keys::TerminalKeys::modifiers);
    let term_refs: Stored<HashMap<String, ComponentRef<nsh_base::Terminal>>> = stored(HashMap::new());
    let alive = Rc::new(Cell::new(true));
    let ended = alive.clone();
    cleanup(move || {
        ended.set(false);
    });

    let sess_host_id = initial_target.host_id.clone();
    let sess_id = initial_target.session_id.clone();
    let fallback_target = initial_target.clone();
    let active_target = computed(move || {
        open.picked()
            .filter(|(h, t)| *h == host && t.host_id == sess_host_id && t.session_id == sess_id)
            .map(|(_, t)| t)
            .unwrap_or_else(|| fallback_target.clone())
    });

    let snapshot_memo = computed(move || {
        let cur = active_target.get();
        let key = cur.key();
        host.rex_cache().with(|c| {
            c.panes.get(&key).cloned().or_else(|| {
                c.pane.clone().filter(|p| {
                    (p.host_id == cur.host_id || p.host.eq_ignore_ascii_case(&cur.host_label))
                        && p.session_id == cur.session_id
                        && p.block_id == cur.block_id
                })
            })
        })
    });

    let tabs_host_id = initial_target.host_id.clone();
    let tabs_host_label = initial_target.host_label.clone();
    let tabs_session_id = initial_target.session_id.clone();
    let session_tabs_memo = computed(move || {
        let listed = host.rex_list().with(|list| {
            list.as_ref()
                .map(|list| session_panes(list, &tabs_host_id, &tabs_host_label, &tabs_session_id))
                .unwrap_or_default()
        });
        if !listed.is_empty() {
            return listed;
        }
        let cur = active_target.get();
        let snap = snapshot_memo.get();
        vec![RexPaneRow {
            target: cur,
            title: snap.as_ref().and_then(|s| s.title.clone()),
            pwd: snap.as_ref().and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty())),
            program_state: snap.as_ref().and_then(|s| s.program_state.clone()),
            program_kind: snap.as_ref().and_then(|s| s.program_kind.clone()),
            program_detail: snap.as_ref().and_then(|s| s.program_detail.clone()),
        }]
    });

    let win_host_id = initial_target.host_id.clone();
    let win_host_label = initial_target.host_label.clone();
    let win_session_id = initial_target.session_id.clone();
    let session_windows_memo = computed(move || {
        let listed = host.rex_list().with(|list| {
            list.as_ref()
                .map(|list| session_windows(list, &win_host_id, &win_host_label, &win_session_id))
                .unwrap_or_default()
        });
        if !listed.is_empty() {
            return listed;
        }
        let cur = active_target.get();
        let snap = snapshot_memo.get();
        let id = cur.block_id.clone();
        vec![RexWindowView {
            window_id: id.clone(),
            label: String::new(),
            focused_block_id: Some(id.clone()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: id }),
            floating_layers: Vec::new(),
            panes: vec![RexPaneRow {
                target: cur,
                title: snap.as_ref().and_then(|s| s.title.clone()),
                pwd: snap.as_ref().and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty())),
                program_state: snap.as_ref().and_then(|s| s.program_state.clone()),
                program_kind: snap.as_ref().and_then(|s| s.program_kind.clone()),
                program_detail: snap.as_ref().and_then(|s| s.program_detail.clone()),
            }],
            server_window: false,
        }]
    });

    let active_window_memo = computed(move || {
        let cur_block = active_target.with(|t| t.block_id.clone());
        let windows = session_windows_memo.get();
        windows
            .iter()
            .find(|w| w.contains_block(&cur_block))
            .cloned()
            .or_else(|| windows.into_iter().next())
            .unwrap_or_else(|| {
                let cur = active_target.get();
                let id = cur.block_id.clone();
                RexWindowView {
                    window_id: id.clone(),
                    label: String::new(),
                    focused_block_id: Some(id.clone()),
                    zoomed_block_id: None,
                    layout: Some(RexLayoutNode::Block { block_id: id }),
                    floating_layers: Vec::new(),
                    panes: vec![RexPaneRow {
                        target: cur,
                        title: None,
                        pwd: None,
                        program_state: None,
                        program_kind: None,
                        program_detail: None,
                    }],
                    server_window: false,
                }
            })
    });

    let adding_pane = computed(move || host.rex_cache().with(|c| c.adding_pane));
    let cwd_for_target = move |target: &RexTarget| -> Option<String> {
        let key = target.key();
        host.rex_cache().with_untracked(|c| {
            c.panes
                .get(&key)
                .or(c.pane.as_ref())
                .and_then(|snap| snap.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()))
        })
    };

    let do_add_window: Rc<dyn Fn()> = Rc::new(move || {
        let cur = active_target.get_untracked();
        add_pane_for_target(host, &cur, cwd_for_target(&cur), RexAddMode::Window);
    });
    let do_split_pane: Rc<dyn Fn(RexTarget, RexAddMode)> = Rc::new(move |anchor: RexTarget, mode: RexAddMode| {
        add_pane_for_target(host, &anchor, cwd_for_target(&anchor), mode);
    });
    let do_split_active_right: Rc<dyn Fn()> = Rc::new({
        let split = do_split_pane.clone();
        move || split(active_target.get_untracked(), RexAddMode::SplitRight)
    });
    let do_split_active_down: Rc<dyn Fn()> = Rc::new({
        let split = do_split_pane.clone();
        move || split(active_target.get_untracked(), RexAddMode::SplitDown)
    });
    let do_zoom_pane: Rc<dyn Fn(RexTarget)> = Rc::new(move |target: RexTarget| {
        host.rex_zoom_pane(target.host_id, target.session_id, target.block_id, None);
    });
    let do_zoom_active: Rc<dyn Fn()> = Rc::new({
        let zoom = do_zoom_pane.clone();
        move || zoom(active_target.get_untracked())
    });
    let do_float_pane: Rc<dyn Fn(RexTarget)> = Rc::new(move |target: RexTarget| {
        let win = active_window_memo.get_untracked();
        if win.is_floating_block(&target.block_id) {
            if let Some(anchor) = win.first_tiled_block_id() {
                host.rex_move_pane(
                    target.host_id,
                    target.session_id,
                    target.block_id,
                    anchor,
                    RexSplitDirection::Horizontal,
                    RexSplitSide::After,
                );
            }
        } else if win.tiled_pane_count() > 1 {
            let bounds = default_float_bounds(win.floating_layers.len());
            host.rex_float_pane(target.host_id, target.session_id, target.block_id, bounds);
        }
    });
    let do_float_active: Rc<dyn Fn()> = Rc::new({
        let float_pane = do_float_pane.clone();
        move || float_pane(active_target.get_untracked())
    });
    let do_minimize_layer: Rc<dyn Fn(RexTarget, String)> = Rc::new(move |target: RexTarget, layer_id: String| {
        let win = active_window_memo.get_untracked();
        let next_focus = win
            .first_tiled_block_id()
            .and_then(|id| win.panes.iter().find(|p| p.target.block_id == id).map(|p| p.target.clone()));
        host.rex_set_layer_state(target.host_id, target.session_id, layer_id, true, false);
        if active_target.with_untracked(|cur| cur.block_id == target.block_id)
            && let Some(next_target) = next_focus
        {
            open.focus_pane(desk, host, next_target);
        }
    });
    let do_restore_layer: Rc<dyn Fn(RexTarget, String)> = Rc::new(move |target: RexTarget, layer_id: String| {
        host.rex_set_layer_state(target.host_id.clone(), target.session_id.clone(), layer_id, false, true);
        open.focus_pane(desk, host, target);
    });
    let do_raise_layer: Rc<dyn Fn(RexTarget, String)> = Rc::new(move |target: RexTarget, layer_id: String| {
        host.rex_raise_layer(target.host_id, target.session_id, layer_id);
    });
    let do_close_pane: Rc<dyn Fn(RexTarget)> = Rc::new(move |closed: RexTarget| {
        let windows = session_windows_memo.get_untracked();
        let active_block = active_target.with_untracked(|t| t.block_id.clone());
        close_pane_for_windows(desk, host, open, &windows, &active_block, closed);
    });

    let focus_active_terminal = move || {
        let block = active_target.with_untracked(|t| t.block_id.clone());
        term_refs.with(|map| {
            if let Some(api) = map.get(&block).and_then(|r| r.api::<TerminalApi>()) {
                api.focus();
            }
        });
    };
    let active_application_cursor = move || {
        let block = active_target.with_untracked(|t| t.block_id.clone());
        term_refs.with(|map| {
            map.get(&block).and_then(|r| r.api::<TerminalApi>()).is_some_and(|api| api.application_cursor())
        })
    };

    let send_bytes_active: Rc<dyn Fn(&str)> = Rc::new(move |bytes: &str| {
        if bytes.is_empty() {
            return;
        }
        let target = active_target.get_untracked();
        let key = target.key();
        open.mark_focused(true);
        host.rex_claim_size(&key);
        host.rex_write(target.host_id, target.session_id, target.block_id, bytes.as_bytes().to_vec());
    });

    let send_reply_active: Rc<dyn Fn(String)> = Rc::new(move |message: String| {
        if message.trim().is_empty() {
            return;
        }
        let target = active_target.get_untracked();
        let key = target.key();
        open.mark_focused(true);
        host.rex_claim_size(&key);
        host.rex_send(target.host_id, target.session_id, target.block_id, message);
    });

    let is_blocked = computed(move || {
        snapshot_memo.with(|s| {
            s.as_ref()
                .and_then(|snap| snap.program_state.as_deref())
                .is_some_and(|st| st.trim().eq_ignore_ascii_case("blocked"))
        })
    });
    let dismissed_sig = signal(Option::<String>::None);
    effect(move || {
        if !is_blocked.get() && dismissed_sig.with_untracked(Option::is_some) {
            dismissed_sig.set(None);
        }
    });

    let blocked_stabilizer = Rc::new(RefCell::new(BlockedPromptStabilizer::default()));
    let blocked_state = computed(move || {
        if !is_blocked.get() {
            blocked_stabilizer.borrow_mut().reset();
            return None;
        }
        let _ = host.rex_text_rev();
        let key = active_target.with(|t| t.key());
        snapshot_memo.with(|s| {
            let Some(snap) = s.as_ref() else {
                blocked_stabilizer.borrow_mut().reset();
                return None;
            };
            let kind = snap.program_kind.as_deref();
            let detail = snap.program_detail.as_deref();
            let live_text = host.rex_terminal_text_for(&key);
            let snap_output = (!snap.output.is_empty()).then_some(snap.output.as_str());
            blocked_stabilizer.borrow_mut().resolve(&key, kind, detail, live_text.as_deref(), snap_output)
        })
    });

    let quiet_current_blocked: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(BlockedBannerState { sig, .. }) = blocked_state.get_untracked() {
            dismissed_sig.set(Some(sig));
        }
    });

    // Desktop and multi-pane tablet render true split panes with live resize & drag-to-rearrange.
    // Narrow phones keep the single-pane swipe pager.
    let use_split_stage = is_desktop() || panes();

    // Reclaim PTY sizing when Alton returns to the foreground while this Rex session is visible
    // (latest-active-client policy) so picking up a phone or switching back to desktop after
    // another device resized the pane immediately restores this viewport's aspect ratio.
    let was_app_active = Cell::new(untracked(|| lifecycle() == Lifecycle::Active));
    effect(move || {
        let active_now = lifecycle() == Lifecycle::Active;
        let became_active = !was_app_active.replace(active_now) && active_now;
        if !became_active {
            return;
        }
        untracked(|| {
            if desk.glancing() || desk.stage().is_full() {
                return;
            }
            if use_split_stage {
                let win = active_window_memo.get_untracked();
                let active_block = active_target.with_untracked(|t| t.block_id.clone());
                let (slots, _) = compute_window_slots(&win, &active_block);
                for slot in slots {
                    if slot.visible {
                        host.rex_claim_size(&slot.pane.target.key());
                    }
                }
            } else {
                let key = active_target.with_untracked(RexTarget::key);
                host.rex_claim_size(&key);
            }
        });
    });

    let strip_add = do_add_window.clone();
    let strip_split_r = do_split_active_right;
    let strip_split_d = do_split_active_down;
    let strip_float = do_float_active;
    let strip_zoom = do_zoom_active;
    let strip_close = do_close_pane.clone();
    #[derive(Clone, PartialEq)]
    struct ContextStripState {
        target: RexTarget,
        pwd_shared: SharedString,
        has_fallback: bool,
        loading: bool,
        live: bool,
        show_continue: bool,
        is_split: bool,
        is_zoomed: bool,
        can_float: bool,
        size_mismatch: Option<RexSizeMismatch>,
    }
    let context_strip_state = computed(move || -> Option<ContextStripState> {
        let cur_target = active_target.get();
        let (is_split, is_zoomed, can_float, active_pane) = active_window_memo.with(|w| {
            let split = w.panes.len() > 1;
            let tiled_count = w.tiled_pane_count();
            let floating = w.is_floating_block(&cur_target.block_id);
            let can_float = if floating { tiled_count >= 1 } else { tiled_count > 1 };
            let active_pane = w.panes.iter().find(|p| p.target.block_id == cur_target.block_id).cloned();
            (split, split && w.zoomed_block_id.is_some(), can_float, active_pane)
        });
        if !should_show_context_strip(use_split_stage, is_split, is_zoomed) {
            return None;
        }
        let (pwd_shared, has_fallback, show_continue) = snapshot_memo.with(|snapshot| {
            let pwd_shared = snapshot
                .as_ref()
                .and_then(|s| {
                    s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()).map(|p| host.written(&p)).or_else(
                        || s.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(|t| t.to_owned().into()),
                    )
                })
                .unwrap_or_default();
            let has_fallback = snapshot.as_ref().is_some_and(|s| !s.output.trim_end_matches('\n').is_empty());
            let show_continue = pane_shows_continue_button(&cur_target, active_pane.as_ref(), snapshot.as_ref());
            (pwd_shared, has_fallback, show_continue)
        });
        let (loading, live) = host.rex_cache().with(|c| (c.pane_loading, c.pane_live));
        let size_mismatch = host.rex_size_mismatch_for(&cur_target.key());
        Some(ContextStripState {
            target: cur_target,
            pwd_shared,
            has_fallback,
            loading,
            live,
            show_continue,
            is_split,
            is_zoomed,
            can_float,
            size_mismatch,
        })
    });
    let context_strip = dynamic(move || {
        let st = context_strip_state.get()?;
        let on_add = strip_add.clone();
        let on_split_r = strip_split_r.clone();
        let on_split_d = strip_split_d.clone();
        let on_float = strip_float.clone();
        let on_zoom = strip_zoom.clone();
        let on_close = strip_close.clone();
        Some(untracked(|| {
            detail_context_strip(
                desk,
                host,
                open,
                st.target,
                st.pwd_shared,
                st.has_fallback,
                snapshot_memo,
                st.loading,
                st.live,
                st.show_continue,
                st.is_split,
                st.is_zoomed,
                st.can_float,
                st.size_mismatch,
                copied,
                adding_pane,
                session_tabs_memo,
                on_add,
                on_split_r,
                on_split_d,
                on_float,
                on_zoom,
                on_close,
            )
        }))
    });

    let blocked_write = send_bytes_active.clone();
    let blocked_reply = send_reply_active;
    let blocked_alive = alive.clone();
    let attention_strip = dynamic(move || {
        let BlockedBannerState { sig, caption, mode } = blocked_state.get()?;
        if dismissed_sig.with(|d| d.as_deref() == Some(sig.as_str())) {
            return None;
        }
        let sig_raw = sig.clone();
        let sig_reply = sig.clone();
        let sig_choice = sig.clone();
        let sig_dismiss = sig;
        let write_raw = blocked_write.clone();
        let write_choice = blocked_write.clone();
        let send_text = blocked_reply.clone();
        let alive_choice = blocked_alive.clone();
        let choice_target_key = active_target.with_untracked(|t| t.key());
        let callbacks = AttentionCallbacks {
            on_write_raw: Rc::new(move |bytes: &str| {
                write_raw(bytes);
                dismissed_sig.set(Some(sig_raw.clone()));
                if is_desktop() {
                    focus_active_terminal();
                }
            }),
            on_send_reply: Rc::new(move |text: String| {
                send_text(text);
                dismissed_sig.set(Some(sig_reply.clone()));
                if is_desktop() {
                    focus_active_terminal();
                }
            }),
            on_select_choice: Rc::new(move |action: &PromptAction| {
                let app_cursor = active_application_cursor();
                let steps = encode_prompt_action(action, app_cursor);
                if let Some(first) = steps.first() {
                    write_choice(first);
                }
                for (offset, step) in steps.into_iter().skip(1).enumerate() {
                    let delay_ms = ((offset + 1) as u64) * 35;
                    let write_later = write_choice.clone();
                    let alive_later = alive_choice.clone();
                    let expected_key = choice_target_key.clone();
                    set_timeout(std::time::Duration::from_millis(delay_ms), move || {
                        let still_same_pane = alive_later.get()
                            && untracked(|| {
                                is_blocked.get()
                                    && open.picked().is_some_and(|(h, t)| h == host && t.key() == expected_key)
                            });
                        if still_same_pane {
                            write_later(&step);
                        }
                    });
                }
                dismissed_sig.set(Some(sig_choice.clone()));
                if is_desktop() {
                    focus_active_terminal();
                }
            }),
            on_focus_terminal: Rc::new(move || {
                focus_active_terminal();
            }),
            on_dismiss: Rc::new(move || {
                dismissed_sig.set(Some(sig_dismiss.clone()));
            }),
        };
        Some(untracked(move || blocked_attention_banner(caption, mode, callbacks)))
    });

    let surface_ref = element_ref();
    let surface_focused = signal(false);
    surface_ref.on_focus_in(move || {
        surface_focused.set(true);
        if !use_split_stage {
            let key = active_target.with_untracked(RexTarget::key);
            host.rex_claim_size(&key);
        }
    });
    surface_ref.on_focus_out(move || surface_focused.set(false));
    if !is_desktop()
        && let Some(hub) = shared_keys
    {
        let send = send_bytes_active.clone();
        hub.bind(
            surface_ref,
            keys::TerminalKeyTarget::new(
                move || SharedString::from(active_target.with(|t| t.bar_pane_name())),
                move |bytes| send(bytes),
                active_application_cursor,
                || true,
            ),
        );
    }

    let tablet_state = (!is_desktop() && panes()).then(move || {
        let windows_dock_tabs = computed(move || {
            session_windows_memo.with(|windows| {
                let titles = disambiguate_window_titles(windows);
                windows
                    .iter()
                    .zip(titles)
                    .map(|(win, title)| {
                        let state = win.aggregate_state();
                        let status_dot = match state {
                            RexRowState::Blocked | RexRowState::Working | RexRowState::Error => Some(state.dot_color()),
                            RexRowState::Done | RexRowState::Idle => None,
                        };
                        let active_block = active_target.with(|t| t.block_id.clone());
                        let (slots, _) = compute_window_slots(win, &active_block);
                        let split_rects = if slots.len() > 1 {
                            slots
                                .into_iter()
                                .map(|s| TerminalMiniPane {
                                    x: s.rect.x,
                                    y: s.rect.y,
                                    w: s.rect.w,
                                    h: s.rect.h,
                                    focused: s.focused,
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        TerminalDockTab {
                            key: SharedString::from(win.window_id.clone()),
                            title: SharedString::from(format!("{title}, {}", state.label())),
                            icon: Icon::Terminal,
                            status_dot,
                            pinned: false,
                            panes: win.panes.len(),
                            split_rects,
                            test_id: Some(SharedString::from(format!("rex-pane-tab-{}", win.window_id))),
                        }
                    })
                    .collect::<Vec<_>>()
            })
        });
        let active_win_idx = computed(move || {
            let cur_block = active_target.with(|t| t.block_id.clone());
            session_windows_memo.with(|wins| wins.iter().position(|w| w.contains_block(&cur_block)).unwrap_or(0))
        });
        let minimap = MinimapPulse::new();
        let prev_tabs = Cell::new(Option::<(usize, usize)>::None);
        let pulse_map = minimap;
        effect(move || {
            let count = session_windows_memo.with(Vec::len);
            let shown = active_win_idx.get();
            let prev = prev_tabs.replace(Some((count, shown)));
            if prev.is_some() && prev != Some((count, shown)) && count > 1 {
                pulse_map.pulse();
            }
        });
        (windows_dock_tabs, active_win_idx, minimap)
    });

    let terminal_workspace = if use_split_stage {
        let stage_drag = StageDragLock::new();
        let paged = tablet_state.is_some();
        let stage = rex_split_stage(
            desk,
            host,
            open,
            session_windows_memo,
            active_window_memo,
            active_target,
            modifiers,
            term_refs,
            stage_drag,
            paged,
            quiet_current_blocked,
            do_add_window.clone(),
            do_split_pane,
            do_close_pane,
            do_zoom_pane,
            do_float_pane,
            do_minimize_layer,
            do_restore_layer,
            do_raise_layer,
        );
        if let Some((windows_dock_tabs, active_win_idx, minimap)) = tablet_state {
            tablet_split_pager(
                desk,
                host,
                open,
                session_windows_memo,
                windows_dock_tabs,
                active_win_idx,
                minimap,
                surface_ref,
                surface_focused,
                stage_drag,
                stage,
            )
        } else {
            view().element_ref(&surface_ref).flex_1().min_w(px(0.0)).min_h(px(0.0)).child(stage)
        }
    } else {
        mobile_single_pane_pager(
            desk,
            host,
            open,
            active_target,
            session_tabs_memo,
            adding_pane,
            modifiers,
            term_refs,
            surface_ref,
            surface_focused,
            alive,
            quiet_current_blocked,
            do_add_window.clone(),
        )
    };

    let tablet_dock = tablet_state.map(move |(windows_dock_tabs, active_win_idx, minimap)| {
        let peek_map = stored(minimap);
        let add_fn = stored(do_add_window);
        let on_select = move |index: usize| {
            if let Some(target) = session_windows_memo
                .with_untracked(|all| all.get(index).and_then(|w| w.primary_pane()).map(|p| p.target.clone()))
            {
                open.switch_pane(desk, host, target, surface_focused.get_untracked());
            }
        };
        let on_active = move |_| peek_map.with(|m| m.pulse());
        let on_add = move || add_fn.with(|f| f());
        dynamic(move || {
            let typing = keys::soft_keyboard_visible();
            if typing {
                return None;
            }
            // Always keep the unified bottom dock (`[ >_  >_ ] (+)` for 2+ tabs, `(+)` for 1 tab)
            // across single, split, and zoomed tabs so `+` never teleports and the tab pill never
            // shifts horizontally when swiping between tabs.
            Some(terminal_tab_dock(
                move || windows_dock_tabs.get(),
                move || active_win_idx.get(),
                move || adding_pane.get(),
                "Session windows",
                "New tab",
                "rex-pane-add",
                on_select,
                on_active,
                on_add,
            ))
        })
    });

    let mobile_keys = (!is_desktop() && shared_keys.is_none()).then(move || {
        let send = send_bytes_active;
        keys::bar_for(move |bytes| send(bytes), active_application_cursor, modifiers)
    });

    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(|| theme().background)
        .child(context_strip)
        .child(attention_strip)
        .child(terminal_workspace)
        .child(tablet_dock)
        .child(mobile_keys)
}

/// Pure horizontal tab-swipe decision shared by phone and tablet Rex pagers.
///
/// When `reserve_leading_edge` is true (tablet sidebar edge, or the leftmost phone pane where
/// `nav_stack` swipe-back returns to the list), drags starting inside the leading 24pt edge yield
/// to edge navigation. On non-first phone panes (`current > 0`), `Page::Rex` disables
/// `pop_on_swipe` so swiping rightward from anywhere—including near the left edge—switches cleanly
/// to the left pane.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_swipe_tab_step(
    origin_x: f32,
    dx: f32,
    velocity_x: f32,
    cancelled: bool,
    width: f32,
    current: usize,
    count: usize,
    reserve_leading_edge: bool,
) -> Option<(usize, f32)> {
    if (reserve_leading_edge && origin_x <= 24.0) || count <= 1 {
        return None;
    }
    if dx < 0.0 && current + 1 < count && swipe_committed(cancelled, -dx, -velocity_x, width, SwipeRule::HORIZONTAL_TAB)
    {
        Some((current + 1, -width))
    } else if dx > 0.0 && current > 0 && swipe_committed(cancelled, dx, velocity_x, width, SwipeRule::HORIZONTAL_TAB) {
        Some((current - 1, width))
    } else {
        None
    }
}

/// Wraps the iPad/tablet split-pane stage with horizontal swipe-to-switch-tabs and the transient
/// spatial minimap HUD (anchored cleanly below the unified pane header with zero overlap).
#[allow(clippy::too_many_arguments)]
fn tablet_split_pager(
    desk: Desk,
    host: Host,
    open: Open,
    session_windows_memo: Memo<Vec<RexWindowView>>,
    windows_dock_tabs: Memo<Vec<TerminalDockTab>>,
    active_win_idx: Memo<usize>,
    minimap: MinimapPulse,
    surface_ref: ElementRef,
    surface_focused: Signal<bool>,
    stage_drag: StageDragLock,
    stage: View,
) -> View {
    let drag_x = animated_value(0.0);
    let has_prev = animated_value(0.0);
    let has_next = animated_value(0.0);
    effect(move || {
        let count = session_windows_memo.with(Vec::len);
        let idx = active_win_idx.get();
        has_prev.set(if idx > 0 { 1.0 } else { 0.0 });
        has_next.set(if idx + 1 < count { 1.0 } else { 0.0 });
    });
    let translate_x = pager_edge_translate_x(&drag_x, &has_prev, &has_next);

    let settling = signal(false);
    let preview_index = signal(Option::<usize>::None);
    let surface_width = signal(820.0_f32);
    let pan_started = Rc::new(Cell::new(false));
    let settle_gen = Rc::new(Cell::new(0_u64));

    let minimap_top = move || SPLIT_GUTTER / 2.0 + pane_head_height() + 10.0;
    let minimap_right = SPLIT_GUTTER / 2.0 + 10.0;
    let minimap_overlay = terminal_minimap_hud_at(
        move || windows_dock_tabs.get(),
        move || preview_index.get().unwrap_or_else(|| active_win_idx.get()),
        move || minimap.is_visible(),
        minimap_top,
        minimap_right,
    );

    let start_map = minimap;
    let end_map = minimap;
    let pan_started_on_start = pan_started.clone();
    let pan_started_on_end = pan_started;
    view()
        .element_ref(&surface_ref)
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(|| theme().muted.opacity(0.45))
        .test_id("rex-terminal-pager")
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 && (surface_width.get_untracked() - bounds.size.width.0).abs() > 0.5 {
                surface_width.set(bounds.size.width.0);
            }
        })
        .pan_values(Some(&drag_x), None)
        .pan_activation(PanActivation::default().active_offset_x(px(18.0)).fail_offset_y(px(12.0)))
        .pan_enabled(move || !settling.get() && !stage_drag.active() && session_windows_memo.with(Vec::len) > 1)
        .on_pan_start(move |event: &PanEvent| {
            if event.origin.x.0 <= 24.0 || settling.get_untracked() || stage_drag.active_untracked() {
                pan_started_on_start.set(false);
                return;
            }
            pan_started_on_start.set(true);
            start_map.set_dragging(true);
        })
        .on_pan_end(move |event: &PanEvent| {
            let was_started = pan_started_on_end.replace(false);
            if settling.get_untracked() {
                return;
            }
            if !was_started || stage_drag.active_untracked() {
                drag_x.set(0.0);
                preview_index.set(None);
                if was_started {
                    end_map.set_dragging(false);
                }
                return;
            }
            let dx = event.value_x.unwrap_or(event.translation.x.0);
            let width = surface_width.get_untracked().max(240.0);
            let windows = session_windows_memo.get_untracked();
            let current = active_win_idx.get_untracked();
            let target_step = resolve_swipe_tab_step(
                event.origin.x.0,
                dx,
                event.velocity_x,
                event.cancelled,
                width,
                current,
                windows.len(),
                true,
            );

            if let Some((next_idx, dir_width)) = target_step
                && let Some(next_target) =
                    windows.get(next_idx).and_then(|w| w.primary_pane()).map(|p| p.target.clone())
            {
                let dest_x = dir_width.signum() * pager_page_stride(width);
                preview_index.set(Some(next_idx));
                if reduce_motion() || (dest_x - dx).abs() <= 1.0 {
                    let keep_focus = surface_focused.get_untracked();
                    batch(|| {
                        drag_x.set(0.0);
                        preview_index.set(None);
                        end_map.set_dragging(false);
                        open.switch_pane(desk, host, next_target, keep_focus);
                    });
                } else {
                    settling.set(true);
                    let token = settle_gen.get().wrapping_add(1);
                    settle_gen.set(token);
                    let gen_check = settle_gen.clone();
                    let velocity = event.velocity_x;
                    let settle_map = end_map;
                    spawn(async move {
                        let _ = drag_x.spring(dest_x, pager_spring(velocity)).await;
                        let keep_focus = surface_focused.get_untracked();
                        let still_valid = gen_check.get() == token && active_win_idx.get_untracked() == current;
                        batch(|| {
                            drag_x.set(0.0);
                            settling.set(false);
                            preview_index.set(None);
                            settle_map.set_dragging(false);
                            if still_valid {
                                open.switch_pane(desk, host, next_target, keep_focus);
                            }
                        });
                    });
                }
            } else if reduce_motion() || dx.abs() <= 1.0 {
                drag_x.set(0.0);
                preview_index.set(None);
                end_map.set_dragging(false);
            } else {
                settling.set(true);
                let overscrolled = (dx > 0.0 && current == 0) || (dx < 0.0 && current + 1 >= windows.len());
                if overscrolled && dx.abs() > PAGER_EDGE_CLAMP {
                    drag_x.set(dx.clamp(-PAGER_EDGE_CLAMP, PAGER_EDGE_CLAMP));
                }
                let velocity = event.velocity_x;
                spawn(async move {
                    let _ = drag_x.spring(0.0, swipe_spring(velocity)).await;
                    batch(|| {
                        settling.set(false);
                        preview_index.set(None);
                        end_map.set_dragging(false);
                    });
                });
            }
        })
        .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).bind_translate_x(&translate_x).child(stage))
        .child(minimap_overlay)
}

#[derive(Debug, Clone, PartialEq)]
struct PhonePaneSlot {
    pane: RexPaneRow,
    /// Horizontal page offset relative to the active pane (`-1` prev, `0` active, `+1` next).
    page_delta: isize,
    /// True for the active pane and (once measured) its immediate `-1` / `+1` neighbors.
    shown: bool,
}

#[allow(clippy::too_many_arguments)]
fn phone_rex_pane(
    desk: Desk,
    host: Host,
    open: Open,
    slot: ReadSignal<PhonePaneSlot>,
    surface_width: Signal<f32>,
    modifiers: Signal<keys::Modifiers>,
    term_refs: Stored<HashMap<String, ComponentRef<nsh_base::Terminal>>>,
    alive: Rc<Cell<bool>>,
    quiet_current_blocked: Rc<dyn Fn()>,
) -> impl IntoElement {
    let initial_target = slot.with_untracked(|s| s.pane.target.clone());
    let pane_key = initial_target.key();
    let block_id = initial_target.block_id.clone();

    let term_ref = component_ref::<nsh_base::Terminal>();
    let mount_id = host.rex_mount_terminal(pane_key.clone(), term_ref);
    let reg_block = block_id.clone();
    term_refs.with(|map| {
        map.insert(reg_block, term_ref);
    });
    let unreg_block = block_id.clone();
    cleanup(move || {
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

    let page_delta_memo = computed(move || slot.with(|s| s.page_delta));
    let is_shown_memo = computed(move || slot.with(|s| s.shown));
    let page_delta = move || page_delta_memo.get();
    let is_shown = move || is_shown_memo.get();

    {
        let was_active_page = Cell::new(slot.with_untracked(|s| s.page_delta == 0));
        let fit_key = pane_key.clone();
        effect(move || {
            let is_active_page = page_delta_memo.get() == 0;
            let became_active_page = !was_active_page.replace(is_active_page) && is_active_page;
            if became_active_page && untracked(|| lifecycle() == Lifecycle::Active) {
                host.rex_claim_size(&fit_key);
            }
        });
    }

    let focus_key = pane_key.clone();
    let wants_focus = {
        let alive = alive.clone();
        move || {
            alive.get()
                && slot.with_untracked(|s| s.shown && s.page_delta == 0)
                && untracked(|| {
                    open.autofocus_allowed_untracked()
                        && !desk.glancing()
                        && !desk.stage().is_full()
                        && !desk.stage().is_open()
                        && open.picked().is_some_and(|(h, t)| h == host && t.key() == focus_key)
                })
        }
    };
    let focus_terminal = bind_autofocus(
        term_ref,
        move || {
            let tick = open.focus_tick();
            let active = slot.with(|s| s.shown && s.page_delta == 0);
            if active && open.autofocus_allowed() { tick } else { 0 }
        },
        wants_focus.clone(),
    );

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
    let send_bytes = move |bytes: &str| {
        if bytes.is_empty() {
            return;
        }
        open.mark_focused(true);
        host.rex_claim_size(&send_key);
        host.rex_write(send_key.0.clone(), send_key.1.clone(), send_key.2.clone(), bytes.as_bytes().to_vec());
    };

    let resize_key = pane_key.clone();
    let first_size = Cell::new(true);
    let term_test_id = format!("rex-terminal-{}", block_id);
    let pane_test_id = format!("rex-phone-pane-{}", block_id);

    let term = nsh_base::terminal()
        .component_ref(&term_ref)
        .answers(false)
        .auto_resize(false)
        .scrollback(5000)
        .font_size(px(13.0))
        .line_height(px(17.0))
        .cursor_class("bg-foreground/60")
        .accessibility_label("Rex terminal")
        .test_id(&term_test_id)
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .px(px(8.0))
        .py(px(6.0))
        .on_data(move |data: &SharedString| {
            quiet_current_blocked();
            let armed = modifiers.get_untracked();
            if !armed.is_empty() {
                let encoded = keys::apply_modifiers(data, armed);
                modifiers.set(keys::Modifiers::default());
                send_bytes(&encoded);
                if let Some(api) = term_ref.api::<TerminalApi>() {
                    api.clear_input();
                }
            } else {
                send_bytes(data);
            }
        })
        .on_command_click(crate::screens::terminal::open_command_click)
        .on_resize(move |event: &TerminalEvent| {
            let TerminalEvent::Resize(cols, rows) = event else { return };
            let cols = (*cols).min(u16::MAX as u32) as u16;
            let rows = (*rows).min(u16::MAX as u32) as u16;
            if cols > 0 && rows > 0 {
                let allow_claim = untracked(|| lifecycle() == Lifecycle::Active)
                    && slot.with_untracked(|s| s.shown && s.page_delta == 0);
                host.rex_terminal_sized_with_claim(mount_id, &resize_key, cols, rows, allow_claim);
                if first_size.replace(false) && wants_focus() {
                    focus_terminal();
                }
            }
        });

    let overlay_key = pane_key;
    let status_overlay = dynamic(move || {
        if host.rex_stream_ready_for(&overlay_key) {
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

    view()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(move || {
            let d = page_delta();
            if d == 0 {
                Length::from(px(0.0))
            } else {
                Length::from(px(d as f32 * pager_page_stride(surface_width.get())))
            }
        })
        .right(move || if page_delta() == 0 { Length::from(px(0.0)) } else { auto() })
        .w(move || if page_delta() == 0 { auto() } else { Length::from(px(surface_width.get().max(0.0))) })
        .overflow_hidden()
        .bg(|| theme().background)
        .style_when(move || !is_shown(), |s| s.hidden())
        .style_when(move || page_delta() != 0, |s| s.pointer_events(PointerEvents::None))
        .accessibility_elements_hidden(move || page_delta() != 0)
        .test_id(&pane_test_id)
        .child(term)
        .child(status_overlay)
}

#[allow(clippy::too_many_arguments)]
fn mobile_single_pane_pager(
    desk: Desk,
    host: Host,
    open: Open,
    active_target: Memo<RexTarget>,
    session_tabs_memo: Memo<Vec<RexPaneRow>>,
    adding_pane: Memo<bool>,
    modifiers: Signal<keys::Modifiers>,
    term_refs: Stored<HashMap<String, ComponentRef<nsh_base::Terminal>>>,
    surface_ref: ElementRef,
    surface_focused: Signal<bool>,
    alive: Rc<Cell<bool>>,
    quiet_current_blocked: Rc<dyn Fn()>,
    do_add_window: Rc<dyn Fn()>,
) -> View {
    let active_index = computed(move || {
        let cur_block = active_target.with(|t| t.block_id.clone());
        session_tabs_memo.with(|panes| panes.iter().position(|p| p.target.block_id == cur_block).unwrap_or(0))
    });
    let dock_tabs = computed(move || {
        session_tabs_memo.with(|panes| {
            let titles = disambiguate_pane_titles(panes);
            panes
                .iter()
                .zip(titles)
                .map(|(pane, title)| {
                    let state = RexRowState::from_raw(pane.program_state.as_deref());
                    let status_dot = match state {
                        RexRowState::Blocked | RexRowState::Working | RexRowState::Error => Some(state.dot_color()),
                        RexRowState::Done | RexRowState::Idle => None,
                    };
                    TerminalDockTab {
                        key: SharedString::from(pane.target.block_id.clone()),
                        title: SharedString::from(format!("{title}, {}", state.label())),
                        icon: Icon::Terminal,
                        status_dot,
                        pinned: false,
                        panes: 1,
                        split_rects: Vec::new(),
                        test_id: Some(SharedString::from(format!("rex-pane-tab-{}", pane.target.block_id))),
                    }
                })
                .collect::<Vec<_>>()
        })
    });

    let minimap = MinimapPulse::new();
    let drag_x = animated_value(0.0);
    let has_prev = animated_value(0.0);
    let has_next = animated_value(0.0);
    effect(move || {
        let count = session_tabs_memo.with(Vec::len);
        let idx = active_index.get();
        has_prev.set(if idx > 0 { 1.0 } else { 0.0 });
        has_next.set(if idx + 1 < count { 1.0 } else { 0.0 });
    });
    let translate_x = pager_edge_translate_x(&drag_x, &has_prev, &has_next);
    let settling = signal(false);
    let preview_index = signal(Option::<usize>::None);
    let surface_width = signal(0.0_f32);
    let pan_started = Rc::new(Cell::new(false));
    let settle_gen = Rc::new(Cell::new(0_u64));

    {
        let pulse_map = minimap;
        let prev_count = Cell::new(0_usize);
        effect(move || {
            let count = session_tabs_memo.with(Vec::len);
            let old = prev_count.replace(count);
            if count > 1 && old != count {
                pulse_map.pulse();
            }
        });
    }

    // Keep sibling session panes mounted with the immediate `-1` / `+1` neighbors laid out
    // offscreen at `±stride` (clipped by the outer pager's `overflow_hidden`) so swiping glides
    // the adjacent live pane seamlessly onto screen AND hands off first responder atomically
    // without dropping/bouncing the iOS software keyboard.
    let room_ready = computed(move || surface_width.get() > 0.0);
    let mounted_panes = computed(move || {
        let panes = session_tabs_memo.get();
        let cur = active_index.get();
        let show_neighbors = room_ready.get();
        panes
            .into_iter()
            .enumerate()
            .map(|(idx, pane)| {
                let delta = if idx == cur {
                    Some(0_isize)
                } else if show_neighbors && idx + 1 == cur {
                    Some(-1)
                } else if show_neighbors && idx == cur + 1 {
                    Some(1)
                } else {
                    None
                };
                PhonePaneSlot { pane, page_delta: delta.unwrap_or(0), shown: delta.is_some() }
            })
            .collect::<Vec<_>>()
    });

    let panes_stage =
        view().relative().flex_1().min_w(px(0.0)).min_h(px(0.0)).bind_translate_x(&translate_x).child(each(
            move || mounted_panes.get(),
            |slot: &PhonePaneSlot| slot.pane.target.block_id.clone(),
            move |slot, _| {
                phone_rex_pane(
                    desk,
                    host,
                    open,
                    slot,
                    surface_width,
                    modifiers,
                    term_refs,
                    alive.clone(),
                    quiet_current_blocked.clone(),
                )
            },
        ));

    let minimap_overlay = terminal_minimap_hud(
        move || dock_tabs.get(),
        move || preview_index.get().unwrap_or_else(|| active_index.get()),
        move || minimap.is_visible(),
    );

    let start_map = minimap;
    let end_map = minimap;
    let pan_started_on_start = pan_started.clone();
    let pan_started_on_end = pan_started;
    let terminal_surface = view()
        .element_ref(&surface_ref)
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .selectable(true)
        .bg(|| theme().muted.opacity(0.45))
        .test_id("rex-terminal-pager")
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 && (surface_width.get_untracked() - bounds.size.width.0).abs() > 0.5 {
                surface_width.set(bounds.size.width.0);
            }
        })
        .pan_values(Some(&drag_x), None)
        .pan_activation(PanActivation::default().active_offset_x(px(18.0)).fail_offset_y(px(12.0)))
        .pan_enabled(move || !settling.get() && session_tabs_memo.with(Vec::len) > 1)
        .on_pan_start(move |event: &PanEvent| {
            let reserve_leading_edge = active_index.get_untracked() == 0;
            if (reserve_leading_edge && event.origin.x.0 <= 24.0) || settling.get_untracked() {
                pan_started_on_start.set(false);
                return;
            }
            pan_started_on_start.set(true);
            start_map.set_dragging(true);
        })
        .on_pan_end(move |event: &PanEvent| {
            let was_started = pan_started_on_end.replace(false);
            if settling.get_untracked() {
                return;
            }
            if !was_started {
                drag_x.set(0.0);
                preview_index.set(None);
                return;
            }
            let dx = event.value_x.unwrap_or(event.translation.x.0);
            let width = surface_width.get_untracked().max(240.0);
            let panes = session_tabs_memo.get_untracked();
            let current = active_index.get_untracked();
            let reserve_leading_edge = current == 0;
            let target_step = resolve_swipe_tab_step(
                event.origin.x.0,
                dx,
                event.velocity_x,
                event.cancelled,
                width,
                current,
                panes.len(),
                reserve_leading_edge,
            );

            if let Some((next_idx, dir_width)) = target_step
                && let Some(next_pane) = panes.get(next_idx).cloned()
            {
                let dest_x = dir_width.signum() * pager_page_stride(width);
                preview_index.set(Some(next_idx));
                if reduce_motion() || (dest_x - dx).abs() <= 1.0 {
                    let keep_focus = surface_focused.get_untracked();
                    batch(|| {
                        drag_x.set(0.0);
                        preview_index.set(None);
                        end_map.set_dragging(false);
                        open.switch_pane(desk, host, next_pane.target, keep_focus);
                    });
                } else {
                    settling.set(true);
                    let token = settle_gen.get().wrapping_add(1);
                    settle_gen.set(token);
                    let gen_check = settle_gen.clone();
                    let velocity = event.velocity_x;
                    let settle_map = end_map;
                    spawn(async move {
                        let _ = drag_x.spring(dest_x, pager_spring(velocity)).await;
                        let keep_focus = surface_focused.get_untracked();
                        let still_valid = gen_check.get() == token && active_index.get_untracked() == current;
                        batch(|| {
                            drag_x.set(0.0);
                            settling.set(false);
                            preview_index.set(None);
                            settle_map.set_dragging(false);
                            if still_valid {
                                open.switch_pane(desk, host, next_pane.target, keep_focus);
                            }
                        });
                    });
                }
            } else if reduce_motion() || dx.abs() <= 1.0 {
                drag_x.set(0.0);
                preview_index.set(None);
                end_map.set_dragging(false);
            } else {
                settling.set(true);
                let overscrolled = (dx > 0.0 && current == 0) || (dx < 0.0 && current + 1 >= panes.len());
                if overscrolled && dx.abs() > PAGER_EDGE_CLAMP {
                    drag_x.set(dx.clamp(-PAGER_EDGE_CLAMP, PAGER_EDGE_CLAMP));
                }
                let velocity = event.velocity_x;
                spawn(async move {
                    let _ = drag_x.spring(0.0, swipe_spring(velocity)).await;
                    settling.set(false);
                    preview_index.set(None);
                    end_map.set_dragging(false);
                });
            }
        })
        .child(panes_stage)
        .child(minimap_overlay);

    let peek_map = stored(minimap);
    let add_fn = stored(do_add_window);
    let on_select = move |index: usize| {
        if let Some(pane) = session_tabs_memo.with_untracked(|all| all.get(index).cloned()) {
            open.switch_pane(desk, host, pane.target, surface_focused.get_untracked());
        }
    };
    let on_active = move |_| peek_map.with(|m| m.pulse());
    let on_add = move || add_fn.with(|f| f());
    // Keep the floating `+` / tab dock visible above the key bar both while typing and when the
    // keyboard is dismissed, matching Rex mobile.
    let phone_dock = terminal_tab_dock(
        move || dock_tabs.get(),
        move || active_index.get(),
        move || adding_pane.get(),
        "Session panes",
        "New tab",
        "rex-pane-add",
        on_select,
        on_active,
        on_add,
    );

    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(terminal_surface).child(phone_dock)
}

fn add_pane_for_target(host: Host, target: &RexTarget, cwd: Option<String>, mode: RexAddMode) {
    host.rex_add_pane(target.host_id.clone(), target.session_id.clone(), Some(target.block_id.clone()), cwd, mode);
}

fn close_pane_for_windows(
    desk: Desk,
    host: Host,
    open: Open,
    windows: &[RexWindowView],
    active_block_id: &str,
    closed: RexTarget,
) {
    if closed.block_id == active_block_id {
        if let Some(next) = fallback_after_pane_close(windows, &closed.block_id) {
            open.focus_pane(desk, host, next);
        } else {
            open.close();
        }
    }
    host.rex_close_pane(closed.host_id, closed.session_id, closed.block_id);
}

fn close_window_for_session(
    desk: Desk,
    host: Host,
    open: Open,
    windows: &[RexWindowView],
    active_block_id: &str,
    closed: &RexWindowView,
) {
    if closed.contains_block(active_block_id) {
        if let Some(next) = fallback_after_window_close(windows, &closed.window_id) {
            open.focus_pane(desk, host, next);
        } else {
            open.close();
        }
    }
    let Some(first) = closed.panes.first() else { return };
    if closed.server_window && closed.panes.len() > 1 {
        host.rex_close_window(first.target.host_id.clone(), first.target.session_id.clone(), closed.window_id.clone());
    } else {
        host.rex_close_pane(
            first.target.host_id.clone(),
            first.target.session_id.clone(),
            first.target.block_id.clone(),
        );
    }
}

/// Inline Rex window tabs mounted in Alton's desktop window bar right beside the session title:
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
                .map(|list| session_windows(list, &target.host_id, &target.host_label, &target.session_id))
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
                    }],
                    server_window: false,
                }]
            })
        };
        Some((host, target, windows))
    });
    dynamic(move || {
        let (host, target, windows) = state.get()?;
        let active_block = target.block_id.clone();
        let add_target = target.clone();
        let windows_for_close = windows.clone();
        let close_active = active_block.clone();
        Some(untracked(move || {
            top_bar_windows_strip(
                windows,
                active_block,
                move || host.rex_cache().with(|c| c.adding_pane),
                move |picked| {
                    open.focus_pane(desk, host, picked);
                },
                move || {
                    let cwd = host.rex_cache().with_untracked(|c| {
                        let key = add_target.key();
                        c.panes
                            .get(&key)
                            .or(c.pane.as_ref())
                            .and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()))
                    });
                    add_pane_for_target(host, &add_target, cwd, RexAddMode::Window);
                },
                move |closed| {
                    close_window_for_session(desk, host, open, &windows_for_close, &close_active, &closed);
                },
            )
        }))
    })
}

/// Pure desktop top-bar window strip: a single `+` button when 1 window exists, or a hairline
/// divider, horizontally scrollable `nsh_base::tabs()` strip, and pinned `+` button for 2+ windows.
pub(super) fn top_bar_windows_strip(
    windows: Vec<RexWindowView>,
    active_block_id: String,
    adding: impl Fn() -> bool + Copy + 'static,
    on_select: impl Fn(RexTarget) + Clone + 'static,
    on_add: impl Fn() + 'static,
    on_close: impl Fn(RexWindowView) + Clone + 'static,
) -> View {
    let on_add = Rc::new(on_add);
    let on_add_remote = on_add.clone();
    let add_btn = small_icon_button(Icon::Plus, action_tooltip(|| "New tab".into(), ActionId::TerminalNewTab))
        .size(px(26.0))
        .flex_shrink_0()
        .test_id("rex-pane-add")
        .disabled(adding)
        .on_press(move || on_add())
        .nav_focus_scoped_when(
            NavZone::Session,
            0,
            190,
            false,
            move || !adding(),
            move || {
                on_add_remote();
                true
            },
        );

    if windows.len() <= 1 {
        return view().flex_row().items_center().flex_shrink_0().window_drag(false).child(add_btn);
    }

    let titles = disambiguate_window_titles(&windows);
    let tabs =
        windows.into_iter().zip(titles).enumerate().map(move |(idx, (win, title))| {
            let is_selected = win.contains_block(&active_block_id);
            let order = (100 + idx * 10).min(185) as u16;
            let state = win.aggregate_state();
            let title_shared = SharedString::from(title.clone());
            let spoken = SharedString::from(format!("{title}, {}", state.label()));
            let tab_id = if win.server_window { win.window_id.clone() } else { win.panes[0].target.block_id.clone() };
            let test_key = format!("rex-pane-tab-{tab_id}");
            let close_key = format!("rex-pane-close-{tab_id}");
            let pick_target = win.primary_pane().map(|p| p.target.clone());
            let pick_target_remote = pick_target.clone();
            let close_window = win;
            let close_window_remote = close_window.clone();
            let on_select = on_select.clone();
            let on_select_remote = on_select.clone();
            let on_close = on_close.clone();
            let on_close_remote = on_close.clone();

            let lead = match state {
                RexRowState::Blocked | RexRowState::Working | RexRowState::Error => {
                    view().size(px(6.0)).flex_shrink_0().rounded_full().bg(move || state.dot_color()).into_element()
                }
                RexRowState::Done | RexRowState::Idle => {
                    view().flex_shrink_0().child(icon(Icon::Terminal, 12.0)).into_element()
                }
            };

            let close_tip = if close_window.panes.len() > 1 { "Close this tab" } else { "Close this pane" };
            let close_btn = small_icon_button(Icon::Close, move || close_tip.into())
                .size(px(20.0))
                .test_id(&close_key)
                .on_press(move || on_close(close_window.clone()))
                .nav_focus_scoped(NavZone::Session, 0, order + 5, false, move || {
                    on_close_remote(close_window_remote.clone());
                    true
                });

            base_tab()
                .selected(is_selected)
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(26.0))
                .pl_2()
                .pr_1()
                .max_w(px(176.0))
                .flex_shrink_0()
                .overflow_hidden()
                .rounded(|| corner(Corner::Small))
                .transition_colors()
                .duration(INSTANT)
                .ease_out()
                .text_color(move || if is_selected { theme().foreground } else { theme().muted_foreground })
                .hover(move |s| {
                    if is_selected { s } else { s.text_color(|| theme().foreground).bg(|| theme().muted.opacity(0.55)) }
                })
                .active(|s| s.bg(|| theme().border.opacity(0.7)))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
                .test_id(&test_key)
                .accessibility_label(move || Some(spoken.clone()))
                .on_press(move || {
                    if let Some(ref target) = pick_target {
                        on_select(target.clone());
                    }
                })
                .nav_focus_scoped(NavZone::Session, 0, order, false, move || {
                    if let Some(ref target) = pick_target_remote {
                        on_select_remote(target.clone());
                    }
                    true
                })
                .child(lead)
                .child(
                    label(move || title_shared.clone(), Type::Meta)
                        .style_when(move || is_selected, |s| s.font_weight(STRONG))
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
                .child(close_btn)
        });

    let tab_list = base_tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label("Session tabs")
        .indicator_style(|s| s.top(px(0.0)).bottom(px(0.0)).rounded(|| corner(Corner::Small)).bg(|| theme().muted))
        .flex_row()
        .items_center()
        .gap_1()
        .children(tabs);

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
        .flex_shrink(2.0)
        .min_w(px(0.0))
        .window_drag(false)
        .test_id("rex-pane-tabs")
        .child(sep)
        .child(scroll().horizontal().flex_shrink(1.0).min_w(px(0.0)).label("Session tabs").child(tab_list))
        .child(add_btn)
}

/// Convenience wrapper for single-pane-per-window strips (used by tests).
#[cfg(test)]
pub(super) fn top_bar_panes_strip(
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
    top_bar_windows_strip(windows, active_block_id, adding, on_select, on_add, move |win| {
        if let Some(first) = win.panes.first() {
            on_close(first.target.clone());
        }
    })
}

/// Builds the mobile `•••` pane menu sections (session pane switcher plus pane actions, including
/// split controls and **Continue in Alton** so every action stays reachable without crowding chrome).
pub(super) fn mobile_pane_menu_items(
    panes: &[RexPaneRow],
    active_block: &str,
    loading: bool,
    is_split: bool,
    is_zoomed: bool,
) -> Vec<MenuButtonItem> {
    let titles = disambiguate_pane_titles(panes);
    let mut sections = Vec::new();
    if !panes.is_empty() {
        let entries = panes.iter().zip(titles).enumerate().map(|(i, (pane, title))| {
            MenuButtonItem::new(format!("pane:{i}"), title).checked(pane.target.block_id == active_block)
        });
        sections.push(MenuButtonItem::section("Panes", entries).single_selection(true));
    }
    let mut actions = vec![
        MenuButtonItem::new("act:continue", "Continue in Alton").icon("arrow.up.right.square"),
        MenuButtonItem::new("act:add", "New tab").icon("plus"),
        MenuButtonItem::new("act:split-right", "Split right").icon("rectangle.split.2x1"),
        MenuButtonItem::new("act:split-down", "Split down").icon("rectangle.split.1x2"),
    ];
    if is_split || is_zoomed {
        actions.push(
            MenuButtonItem::new("act:zoom", if is_zoomed { "Restore split" } else { "Zoom pane" }).icon(if is_zoomed {
                "arrow.down.right.and.arrow.up.left"
            } else {
                "arrow.up.left.and.arrow.down.right"
            }),
        );
    }
    actions.push(
        MenuButtonItem::new("act:reconnect", "Reconnect terminal stream").icon("arrow.clockwise").disabled(loading),
    );
    actions.push(MenuButtonItem::new("act:close", "Close this pane").icon("xmark").destructive(true));
    sections.push(MenuButtonItem::section("Actions", actions));
    sections
}

pub(super) fn pane_shows_continue_button(
    target: &RexTarget,
    active_pane: Option<&RexPaneRow>,
    snapshot: Option<&RexPaneSnapshot>,
) -> bool {
    if let Some(row) = active_pane {
        return alton_proto::is_rex_agent_pane(
            row.title.as_deref(),
            Some(row.target.block_label.as_str()),
            row.program_state.as_deref(),
            row.program_kind.as_deref(),
        );
    }
    if let Some(snap) = snapshot {
        let block_label =
            if snap.block_label.is_empty() { target.block_label.as_str() } else { snap.block_label.as_str() };
        return alton_proto::is_rex_agent_pane(
            snap.title.as_deref(),
            Some(block_label),
            snap.program_state.as_deref(),
            snap.program_kind.as_deref(),
        );
    }
    alton_proto::is_rex_agent_pane(None, Some(target.block_label.as_str()), None, None)
}

/// Desktop and multi-pane tablet (`split_stage`) always render each pane's unified header inside
/// the split stage so single panes, split panes, and zoomed panes keep identical titlebar height,
/// top gap, and tool placement. Narrow phone layouts keep the top context strip because they
/// always render a single-pane pager without pane headers.
pub(super) fn should_show_context_strip(split_stage: bool, _is_split: bool, _is_zoomed: bool) -> bool {
    !split_stage
}

#[allow(clippy::too_many_arguments)]
fn detail_context_strip(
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
        continue_in_alton(desk, host, open, &latest_target, snap.as_ref());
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
pub(super) fn context_strip_view(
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
            .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Live)))
            .child(label("Live", Type::Micro).text_color(|| theme().muted_foreground))
    });

    let pwd_el = (!pwd_shared.is_empty())
        .then(|| path_line(move || pwd_shared.clone()).test_id("rex-context-pwd").flex_1().min_w(px(0.0)));

    let desktop_continue = on_continue.clone();
    let continue_btn = (is_desktop() && show_continue).then(move || {
        let desktop_continue_remote = desktop_continue.clone();
        icon_text_button(Variant::Ghost, Size::Xs, Icon::MessageForward, "Continue")
            .accessibility_label(|| Some("Continue in Alton".into()))
            .child(hint_on("Continue in Alton", Placement::Bottom))
            .test_id("rex-continue-alton")
            .on_press(move || desktop_continue())
            .nav_focus_scoped(NavZone::Session, 1, 100, true, move || {
                desktop_continue_remote();
                true
            })
    });

    let desktop_reconnect = on_reconnect.clone();
    let refresh_btn = is_desktop().then(move || {
        let desktop_reconnect_remote = desktop_reconnect.clone();
        small_icon_button(Icon::Refresh, || "Reconnect terminal stream".into())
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

    let desktop_split_r = on_split_right.clone();
    let split_right_btn = is_desktop().then(move || {
        let desktop_split_r_remote = desktop_split_r.clone();
        small_icon_button(Icon::SideBySide, action_tooltip(|| "Split right".into(), ActionId::StageSplitTerminal))
            .test_id("rex-split-right")
            .disabled(adding_pane)
            .on_press(move || desktop_split_r())
            .nav_focus_scoped_when(
                NavZone::Session,
                1,
                140,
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
        small_icon_button(Icon::Stacked, action_tooltip(|| "Split down".into(), ActionId::StageSplitTerminalDown))
            .test_id("rex-split-down")
            .disabled(adding_pane)
            .on_press(move || desktop_split_d())
            .nav_focus_scoped_when(
                NavZone::Session,
                1,
                160,
                false,
                move || !adding_pane(),
                move || {
                    desktop_split_d_remote();
                    true
                },
            )
    });

    let desktop_float = on_float_pane;
    let float_btn = is_desktop().then(move || {
        let desktop_float_remote = desktop_float.clone();
        small_icon_button(Icon::FloatPane, || "Float pane".into())
            .test_id("rex-float-pane")
            .disabled(move || !can_float)
            .on_press(move || desktop_float())
            .nav_focus_scoped_when(
                NavZone::Session,
                1,
                180,
                false,
                move || can_float,
                move || {
                    desktop_float_remote();
                    true
                },
            )
    });

    let fit_chip = size_mismatch.map(|mismatch| rex_fit_chip(mismatch, "rex-fit-size", on_fit));

    let mobile_copy_btn = (!is_desktop()).then(move || {
        small_icon_button_of(
            move || if copied.get() { Icon::Check } else { Icon::Copy },
            move || SharedString::from(if copied.get() { "Copied" } else { "Copy terminal output" }),
        )
        .style_when(move || copied.get(), |s| s.text_color(|| ink(Ink::Success)))
        .test_id("rex-copy-output")
        .disabled(move || !has_output())
        .on_press(on_copy)
    });

    let tablet_add = on_add_pane.clone();
    let tablet_add_btn = (!is_desktop()).then(move || {
        when(panes, move || {
            let on_add = tablet_add.clone();
            small_icon_button(Icon::Plus, || "New tab".into())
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
            .rounded(|| corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .child(icon_of(|| Icon::More, 16.0));
        let active_block_for_items = active_block;
        system_menu(
            || "Pane actions".into(),
            move || {
                let panes = session_tabs.get();
                mobile_pane_menu_items(&panes, &active_block_for_items, loading, is_split, is_zoomed)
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
                .child(split_right_btn)
                .child(split_down_btn)
                .child(float_btn)
                .child(fit_chip)
                .child(mobile_copy_btn)
                .child(tablet_add_btn)
                .child(mobile_panes_menu),
        )
}

/// Callbacks wired into [`blocked_attention_banner`] so the banner remains pure and testable.
#[derive(Clone)]
pub(super) struct AttentionCallbacks {
    pub on_write_raw: Rc<dyn Fn(&str)>,
    pub on_send_reply: Rc<dyn Fn(String)>,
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
pub(super) fn blocked_attention_banner(caption: String, mode: BlockedMode, callbacks: AttentionCallbacks) -> View {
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
                .text_color(|| ink(Ink::AttentionText)),
        )
        .child({
            let dismiss_remote = dismiss_cb.clone();
            small_icon_button(Icon::Close, || "Dismiss attention banner".into())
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
                    button(Variant::Primary, btn_size, "Type in terminal")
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
                    button(Variant::Danger, btn_size, "Cancel (^C)")
                        .test_id("rex-quick-ctrl-c")
                        .accessibility_label(|| Some("Cancel with Control C".into()))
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
                    button(Variant::Ghost, btn_size, "Reply\u{2026}")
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
                        .accessibility_label(|| Some("Send Escape".into()))
                        .on_press(move || esc_cb("\x1b"))
                        .nav_focus_scoped(NavZone::Session, 3, 210, false, move || {
                            esc_remote("\x1b");
                            true
                        }),
                )
                .child(
                    button(Variant::Danger, btn_size, "Ctrl+C")
                        .test_id("rex-quick-ctrl-c")
                        .accessibility_label(|| Some("Send Control C".into()))
                        .on_press(move || ctrl_c_cb("\u{0003}"))
                        .nav_focus_scoped(NavZone::Session, 3, 220, false, move || {
                            ctrl_c_remote("\u{0003}");
                            true
                        }),
                );
        }

        let send_submit = callbacks.on_send_reply.clone();
        let submit_reply = Rc::new(move || {
            let text = reply_draft.get_untracked();
            if text.trim().is_empty() {
                return;
            }
            reply_draft.set(String::new());
            send_submit(text);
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
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .child(
                        input()
                            .w_full()
                            .test_id("rex-reply-input")
                            .value(move || reply_draft.get())
                            .placeholder("Reply to pane\u{2026}")
                            .on_change(move |text: &str| reply_draft.set(text.to_owned()))
                            .on_submit(move |_: &str| submit_enter())
                            .text_size(px(14.0))
                            .text_color(|| theme().foreground),
                    ),
            )
            .child(
                button(Variant::Primary, btn_size, "Send")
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
            button(Variant::Ghost, Size::Xs, "Choices")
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
                    .accessibility_label(|| Some("Send Escape".into()))
                    .on_press(move || esc_cb("\x1b"))
                    .nav_focus_in_scope(2, 30, false, move || {
                        esc_nav("\x1b");
                        true
                    }),
            )
            .child(
                button(Variant::Danger, Size::Xs, "Ctrl+C")
                    .test_id("rex-quick-ctrl-c")
                    .accessibility_label(|| Some("Send Control C".into()))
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
        .bg(|| ink(Ink::AttentionWash))
        .test_id("rex-attention-banner")
        .child(header)
        .child(body)
}
