//! Borderless, theme-consistent Rex main view: slim context strip, live interactive Ghostty
//! terminal viewport (with mobile accessory key bar and blocked-state quick actions), and centered
//! **New Rex pane** form.

mod chrome;

use crate::i18n::{Tr, tr, tr_string};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use icebow_proto::{Call, PasswordAsk, RexAddMode, RexLayoutNode, RexSplitDirection, RexSplitSide, clean_rex_pwd};
use nsh_base::{TerminalApi, TerminalEvent, theme};
use nsh_core::{element::watch_measure, platform::Lifecycle, prelude::*};

pub(in crate::screens) use self::chrome::top_bar_panes;
#[cfg(not(test))]
use self::chrome::{AttentionCallbacks, DialogCallbacks, blocked_attention_banner};
#[cfg(test)]
pub(super) use self::chrome::{
    AttentionCallbacks, DialogCallbacks, blocked_attention_banner, context_strip_view, mobile_pane_menu_items,
    top_bar_panes_strip,
};
use self::chrome::{detail_context_strip, should_show_context_strip};
use super::{
    ActiveRex, DEFAULT_READ_LINES, Open, RexPaneRow, RexRowState, RexTarget, RexWindowView, compute_window_slots,
    create::new_pane_view,
    default_float_bounds, fallback_after_pane_close, fallback_after_window_close,
    helpers::{empty_state_with_action, pane_shows_continue_button},
    prompt::{BlockedBannerState, BlockedMode, BlockedPromptStabilizer, PromptAction, encode_prompt_action},
    split::{
        SPLIT_GUTTER, StageDragLock, bind_terminal_autofocus as bind_autofocus, pane_head_height, rex_split_stage,
    },
    titles::{pane_tab_titles, window_tab_titles},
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
    screens::{
        looking::{face_id, look_at},
        terminal::{
            keys,
            upload::{TerminalUploadSource, paste_clipboard, terminal_selection_menu, upload_and_insert},
        },
    },
    terminal::emulator::{self, Mouse, RemoteTerminal},
    ui::{
        FoldPosture, Icon, MinimapPulse, PAGER_EDGE_CLAMP, SwipeRule, TerminalDockTab, TerminalMiniPane, Type,
        fold_posture, label, pager_edge_translate_x, pager_page_stride, pager_spring, panes, selection_menu,
        spans_fold_when, swipe_committed, swipe_spring, terminal_minimap_hud, terminal_minimap_hud_at,
        terminal_tab_dock,
    },
};

/// The host waits up to three seconds for a dialog it cancels to close.
const DIALOG_CLOSES_WITHIN: std::time::Duration = std::time::Duration::from_secs(8);
/// `sudo` asks in the terminal this soon after its dialog is cancelled.
const SUDO_ASKS_AGAIN_WITHIN: std::time::Duration = std::time::Duration::from_millis(400);
/// How long the pane may take after that to say that its program stopped.
const STOPS_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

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

/// Renders the active Rex session (with live split panes) or **New Rex pane** form inside Icebow's main view.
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
    let uploading = signal(false);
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
                .map(|list| {
                    super::session_panes_for_host(desk, host, list, &tabs_host_id, &tabs_host_label, &tabs_session_id)
                })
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
            process: snap.as_ref().and_then(|s| s.process.clone()),
            process_ancestors: snap.as_ref().map(|s| s.process_ancestors.clone()).unwrap_or_default(),
        }]
    });

    let win_host_id = initial_target.host_id.clone();
    let win_host_label = initial_target.host_label.clone();
    let win_session_id = initial_target.session_id.clone();
    let session_windows_memo = computed(move || {
        let listed = host.rex_list().with(|list| {
            list.as_ref()
                .map(|list| {
                    super::layout::session_windows_for_host(
                        desk,
                        host,
                        list,
                        &win_host_id,
                        &win_host_label,
                        &win_session_id,
                    )
                })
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
                process: snap.as_ref().and_then(|s| s.process.clone()),
                process_ancestors: snap.as_ref().map(|s| s.process_ancestors.clone()).unwrap_or_default(),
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
                        process: None,
                        process_ancestors: Vec::new(),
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
        term_refs.with(|map| {
            if let Some(api) = map.get(&target.block_id).and_then(|r| r.api::<TerminalApi>()) {
                api.scroll_to_bottom();
                api.clear_input();
            }
        });
        open.mark_focused(true);
        host.rex_claim_size(&key);
        host.rex_write(target.host_id, target.session_id, target.block_id, bytes.as_bytes().to_vec());
    });

    let paste_text_active: Rc<dyn Fn(&str)> = {
        let send_fallback = send_bytes_active.clone();
        Rc::new(move |text: &str| {
            if text.is_empty() {
                return;
            }
            modifiers.set(keys::Modifiers::default());
            let block = active_target.with_untracked(|t| t.block_id.clone());
            let used_api = term_refs.with(|map| {
                if let Some(api) = map.get(&block).and_then(|r| r.api::<TerminalApi>()) {
                    api.paste(text);
                    api.clear_input();
                    api.focus();
                    true
                } else {
                    false
                }
            });
            if !used_api {
                send_fallback(text);
            }
        })
    };
    let can_upload_active: Rc<dyn Fn() -> bool> = Rc::new(move || {
        let cur = active_target.get();
        host.rex_list().with(|list| {
            list.as_ref().is_some_and(|list| {
                list.hosts
                    .iter()
                    .find(|h| h.id == cur.host_id || h.label.eq_ignore_ascii_case(&cur.host_label))
                    .is_some_and(|h| h.is_local)
            })
        })
    });
    let do_paste_active: Rc<dyn Fn()> = {
        let paste_text = paste_text_active.clone();
        Rc::new(move || paste_clipboard(host, paste_text.clone()))
    };
    let do_upload_photo_active: Rc<dyn Fn()> = {
        let paste_text = paste_text_active.clone();
        Rc::new(move || upload_and_insert(desk, host, TerminalUploadSource::Photos, uploading, paste_text.clone()))
    };
    let do_upload_files_active: Rc<dyn Fn()> = {
        let paste_text = paste_text_active.clone();
        Rc::new(move || upload_and_insert(desk, host, TerminalUploadSource::Files, uploading, paste_text.clone()))
    };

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
    // The prompts put away or answered since the program last ran freely, by `sig`.
    let dismissed = signal(Vec::<String>::new());
    let dismiss = move |sig: &str| dismissed.update(|sigs| sigs.push(sig.to_owned()));
    effect(move || {
        if !is_blocked.get() && dismissed.with_untracked(|sigs| !sigs.is_empty()) {
            dismissed.set(Vec::new());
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

    // A program that waits for its computer's password may wait for a dialog on that computer's
    // screen, which nothing sent to the pane answers.
    let on_host_computer = can_upload_active.clone();
    let banner_state = computed(move || {
        let state = blocked_state.get()?;
        if state.mode != BlockedMode::Auth || !host.elsewhere() || !on_host_computer() {
            return Some(state);
        }
        let ask = host.password_ask();
        let on_its_screen = || host.asking() && !host.asking_at_computer() && host.shows_screen();
        if ask.is_none() && !on_its_screen() {
            return Some(state);
        }
        Some(state.with_dialog(&host.computer_name(), ask))
    });
    let face = face_id(host);
    // The pane whose dialog was cancelled and whose program has yet to stop. It may ask in the
    // terminal in between, which is nothing to answer.
    let stopping = signal(None::<(String, String, String)>);
    effect(move || {
        if !is_blocked.get() {
            stopping.set(None);
        }
    });

    let quiet_current_blocked: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(BlockedBannerState { sig, .. }) = banner_state.get_untracked() {
            dismiss(&sig);
        }
    });

    // Desktop and multi-pane tablet render true split panes with live resize & drag-to-rearrange.
    // Narrow phones keep the single-pane swipe pager.
    let use_split_stage = is_desktop() || panes();

    // Reclaim PTY sizing when Icebow returns to the foreground while this Rex session is visible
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
        let state = banner_state.get()?;
        if dismissed.with(|sigs| sigs.contains(&state.sig)) {
            return None;
        }
        let wants_password = matches!(state.mode, BlockedMode::Auth | BlockedMode::Dialog(_));
        if wants_password && stopping.with(|pane| pane.as_ref() == Some(&active_target.with(|t| t.key()))) {
            return None;
        }
        let sig = Rc::<str>::from(state.sig.as_str());
        // Puts this banner away once its prompt is answered, and goes back to typing.
        let answered = {
            let sig = sig.clone();
            move || {
                dismiss(&sig);
                if is_desktop() {
                    focus_active_terminal();
                }
            }
        };
        let write = blocked_write.clone();
        // Writes to the pane after `wait`, unless it has stopped asking or another one is shown.
        let write_later: Rc<dyn Fn(std::time::Duration, String)> = {
            let (write, alive) = (write.clone(), blocked_alive.clone());
            let expected_key = active_target.with_untracked(|t| t.key());
            Rc::new(move |wait, bytes| {
                let (write, alive, expected_key) = (write.clone(), alive.clone(), expected_key.clone());
                set_timeout(wait, move || {
                    let still_same_pane = alive.get()
                        && untracked(|| {
                            is_blocked.get() && open.picked().is_some_and(|(h, t)| h == host && t.key() == expected_key)
                        });
                    if still_same_pane {
                        write(&bytes);
                    }
                });
            })
        };
        let callbacks = AttentionCallbacks {
            on_write_raw: Rc::new({
                let (write, answered) = (write.clone(), answered.clone());
                move |bytes: &str| {
                    write(bytes);
                    answered();
                }
            }),
            on_send_reply: Rc::new({
                let (send_text, answered) = (blocked_reply.clone(), answered.clone());
                move |text: String| {
                    if !untracked(|| host.connected()) {
                        host.say(tr_string("i18n_fixes.offline_keep_draft"));
                        return false;
                    }
                    send_text(text);
                    answered();
                    true
                }
            }),
            on_select_choice: Rc::new({
                let (write_later, answered) = (write_later.clone(), answered.clone());
                move |action: &PromptAction| {
                    let steps = encode_prompt_action(action, active_application_cursor());
                    if let Some(first) = steps.first() {
                        write(first);
                    }
                    for (at, step) in steps.into_iter().enumerate().skip(1) {
                        write_later(std::time::Duration::from_millis(at as u64 * 35), step);
                    }
                    answered();
                }
            }),
            on_focus_terminal: Rc::new(focus_active_terminal),
            on_dismiss: Rc::new(move || dismiss(&sig)),
            dialog: DialogCallbacks {
                on_view_screen: Rc::new(move || look_at(desk, host)),
                password_for: Rc::new({
                    let answered = answered.clone();
                    move |ask: &PasswordAsk| {
                        let answered = answered.clone();
                        // The program asks nothing more in the terminal once its dialog is answered,
                        // so the prompt behind the dialog goes with it.
                        let given = Rc::new(move || {
                            if let Some(behind) = blocked_state.get_untracked() {
                                dismiss(&behind.sig);
                            }
                            answered();
                        });
                        untracked(|| face.answers(ask, given))
                    }
                }),
                on_cancel: Rc::new(move |ask: &PasswordAsk| {
                    let window = ask.window;
                    let (write_later, answered) = (write_later.clone(), answered.clone());
                    stopping.set(Some(active_target.with_untracked(|t| t.key())));
                    host.spawn_task(async move {
                        match host.asker().answer(Call::CancelPrompt { window }, DIALOG_CLOSES_WITHIN).await {
                            // `sudo` hears nothing while its dialog is up. Without it, it asks in the
                            // terminal, where Control C stops it.
                            Ok(_) => {
                                write_later(SUDO_ASKS_AGAIN_WITHIN, "\u{0003}".to_owned());
                                answered();
                                timer(STOPS_WITHIN).await;
                            }
                            Err(why) => host.say(why),
                        }
                        let _ = stopping.try_set(None);
                    });
                }),
            },
        };
        Some(untracked(move || blocked_attention_banner(state, callbacks)))
    });

    let surface_ref = element_ref();
    let surface_focused = signal(false);
    surface_ref.on_focus_in(move || {
        surface_focused.set(true);
        open.set_surface_focused(true);
        if !use_split_stage {
            let key = active_target.with_untracked(RexTarget::key);
            host.rex_claim_size(&key);
        }
    });
    surface_ref.on_focus_out(move || {
        surface_focused.set(false);
        open.set_surface_focused(false);
    });
    cleanup(move || {
        open.set_surface_focused(false);
    });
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
                focus_active_terminal,
            )
            .with_actions(keys::TerminalKeyActions {
                paste: do_paste_active.clone(),
                upload_photo: do_upload_photo_active.clone(),
                upload_files: do_upload_files_active.clone(),
                can_upload: can_upload_active.clone(),
                uploading: Rc::new(move || uploading.get()),
            }),
        );
    }

    let tablet_state = (!is_desktop() && panes()).then(move || {
        let windows_dock_tabs = computed(move || {
            session_windows_memo.with(|windows| {
                let titles = window_tab_titles(windows, |path| host.written(path).to_string());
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
                        let visible_slots: Vec<_> = slots.into_iter().filter(|s| s.visible).collect();
                        let split_rects = if visible_slots.len() > 1 {
                            visible_slots
                                .into_iter()
                                .map(|s| TerminalMiniPane {
                                    x: s.rect.x,
                                    y: s.rect.y,
                                    w: s.rect.w,
                                    h: s.rect.h,
                                    focused: s.focused,
                                    floating: s.floating.is_some(),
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
            uploading,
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
            do_paste_active,
            do_upload_photo_active,
            do_upload_files_active,
            can_upload_active,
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
            let multiple = windows_dock_tabs.with(Vec::len) > 1;
            if typing || !multiple {
                return None;
            }
            // Show the unified bottom tab dock (`[ >_  >_ ] (+)`) when 2+ tabs exist so single-tab
            // Rex panes stay flush to the bottom alongside the Stage terminal (matching built-in
            // terminal's tablet switcher behavior; `+` remains in the sidebar and pane `⋯` menu).
            Some(terminal_tab_dock(
                move || windows_dock_tabs.get(),
                move || active_win_idx.get(),
                move || adding_pane.get(),
                "app.rex_view.session_windows",
                "app.sessions_bars.new_tab",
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

    let root_ref = element_ref();
    let root_top_y = signal(0.0_f32);
    watch_measure(
        move || root_ref.node(),
        move |m: &Measurement, _root: Size<Points>| {
            let y = m.page.y.0;
            if (root_top_y.get_untracked() - y).abs() > 0.5 {
                root_top_y.set(y);
            }
        },
    );
    let tabletop_split = move || match fold_posture() {
        FoldPosture::Tabletop { hinge_top, hinge_bottom, .. } => {
            let covered = match keyboard_height().0 {
                typing if typing > 0.0 => typing,
                _ => safe_area().bottom.0,
            };
            let lower_avail = window().height.0 - covered - hinge_bottom;
            if lower_avail < 88.0 {
                return None;
            }
            let top_h = (hinge_top - root_top_y.get()).max(160.0);
            Some((top_h, (hinge_bottom - hinge_top).max(0.0)))
        }
        _ => None,
    };
    spans_fold_when(move || tabletop_split().is_some());

    let upper = view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .style_with(move |s| match tabletop_split() {
            Some((top_h, _)) => s.flex_none().basis(px(top_h)),
            None => s,
        })
        .test_id("rex-tabletop-upper")
        .child(context_strip)
        .child(terminal_workspace);

    let hinge = view()
        .flex_shrink_0()
        .style_with(move |s| s.h(px(tabletop_split().map_or(0.0, |(_, h)| h))))
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .test_id("rex-tabletop-hinge");

    let lower = view()
        .flex_shrink_0()
        .style_when(move || tabletop_split().is_some(), |s| s.flex_1().min_h(px(0.0)).justify_end())
        .test_id("rex-tabletop-lower")
        .child(attention_strip)
        .child(tablet_dock)
        .child(mobile_keys);

    view()
        .element_ref(&root_ref)
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(crate::ui::paint::BACKGROUND)
        .child(upper)
        .child(hinge)
        .child(lower)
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
    let keep_spring = Rc::new(Cell::new(false));
    {
        let keep_spring = keep_spring.clone();
        let prev_idx = Cell::new(Option::<usize>::None);
        effect(move || {
            let count = session_windows_memo.with(Vec::len);
            let idx = active_win_idx.get();
            has_prev.set(if idx > 0 { 1.0 } else { 0.0 });
            has_next.set(if idx + 1 < count { 1.0 } else { 0.0 });
            let changed = prev_idx.replace(Some(idx)).is_some_and(|old| old != idx);
            if !keep_spring.replace(false) && changed {
                drag_x.set(0.0);
            }
        });
    }
    let translate_x = pager_edge_translate_x(&drag_x, &has_prev, &has_next);

    let surface_width = signal(820.0_f32);
    let pan_started = Rc::new(Cell::new(false));

    let minimap_top = move || SPLIT_GUTTER / 2.0 + pane_head_height() + 10.0;
    let minimap_right = SPLIT_GUTTER / 2.0 + 10.0;
    let minimap_overlay = terminal_minimap_hud_at(
        move || windows_dock_tabs.get(),
        move || active_win_idx.get(),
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
        .pan_enabled(move || !stage_drag.active() && session_windows_memo.with(Vec::len) > 1)
        .on_pan_start(move |event: &PanEvent| {
            if event.origin.x.0 <= 24.0 || stage_drag.active_untracked() {
                pan_started_on_start.set(false);
                return;
            }
            pan_started_on_start.set(true);
            start_map.set_dragging(true);
        })
        .on_pan_end(move |event: &PanEvent| {
            let was_started = pan_started_on_end.replace(false);
            if !was_started || stage_drag.active_untracked() {
                drag_x.set(0.0);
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
                let remaining = dx - dest_x;
                let keep_focus = surface_focused.get_untracked();
                let animate = !reduce_motion() && remaining.abs() > 1.0;
                batch(|| {
                    has_prev.set(if next_idx > 0 { 1.0 } else { 0.0 });
                    has_next.set(if next_idx + 1 < windows.len() { 1.0 } else { 0.0 });
                    keep_spring.set(animate);
                    drag_x.set(if animate { remaining } else { 0.0 });
                    end_map.set_dragging(false);
                    open.switch_pane(desk, host, next_target, keep_focus);
                    if animate {
                        let _ = drag_x.spring(0.0, pager_spring(event.velocity_x));
                    }
                });
            } else if reduce_motion() || dx.abs() <= 1.0 {
                drag_x.set(0.0);
                end_map.set_dragging(false);
            } else {
                let overscrolled = (dx > 0.0 && current == 0) || (dx < 0.0 && current + 1 >= windows.len());
                if overscrolled && dx.abs() > PAGER_EDGE_CLAMP {
                    drag_x.set(dx.clamp(-PAGER_EDGE_CLAMP, PAGER_EDGE_CLAMP));
                }
                end_map.set_dragging(false);
                let _ = drag_x.spring(0.0, swipe_spring(event.velocity_x));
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
    let remote = RemoteTerminal::new(term_ref);
    remote.provide();
    let mount_id = host.rex_mount_terminal(pane_key.clone(), remote);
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

    let mouse_key = pane_key.clone();
    let resize_key = pane_key.clone();
    let first_size = Cell::new(true);
    let term_test_id = format!("rex-terminal-{}", block_id);
    let pane_test_id = format!("rex-phone-pane-{}", block_id);

    let term = nsh_base::terminal()
        .component_ref(&term_ref)
        .scrollback(5000)
        .font_size(px(13.0))
        .line_height(px(17.0))
        .cursor_class("bg-foreground/60")
        .cursor_blink(crate::prefs::terminal_cursor_blink)
        .accessibility_label(tr("app.rex_split.rex_terminal"))
        .test_id(&term_test_id)
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .px(px(8.0))
        .py(px(6.0))
        .on_data(move |data: &SharedString| {
            let mouse = emulator::mouse(data);
            if mouse == Some(Mouse::Passing) {
                let (on, session, block) = mouse_key.clone();
                return host.rex_write(on, session, block, data.as_bytes().to_vec());
            }
            quiet_current_blocked();
            if mouse.is_some() {
                return send_bytes(data);
            }
            let armed = modifiers.get_untracked();
            if !armed.is_empty() {
                modifiers.set(keys::Modifiers::default());
                if keys::is_paste_chord(data, armed) {
                    if let Some(api) = term_ref.api::<TerminalApi>() {
                        api.clear_input();
                    }
                    let paste_fallback = send_bytes.clone();
                    let paste_fn: Rc<dyn Fn(&str)> = Rc::new(move |text: &str| {
                        if let Some(api) = term_ref.api::<TerminalApi>() {
                            api.paste(text);
                            api.clear_input();
                            api.focus();
                        } else {
                            paste_fallback(text);
                        }
                    });
                    paste_clipboard(host, paste_fn);
                } else {
                    let encoded = keys::apply_modifiers(data, armed);
                    send_bytes(&encoded);
                    if let Some(api) = term_ref.api::<TerminalApi>() {
                        api.clear_input();
                    }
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

    let pane_ref = element_ref();
    if let Some(kb) = crate::keybindings::current_keybindings() {
        kb.track_terminal_focus(pane_ref);
    }

    view()
        .element_ref(&pane_ref)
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
        .bg(crate::ui::paint::BACKGROUND)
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
    do_paste: Rc<dyn Fn()>,
    do_upload_photo: Rc<dyn Fn()>,
    do_upload_files: Rc<dyn Fn()>,
    can_upload: Rc<dyn Fn() -> bool>,
) -> View {
    let active_index = computed(move || {
        let cur_block = active_target.with(|t| t.block_id.clone());
        session_tabs_memo.with(|panes| panes.iter().position(|p| p.target.block_id == cur_block).unwrap_or(0))
    });
    let dock_tabs = computed(move || {
        session_tabs_memo.with(|panes| {
            let titles = pane_tab_titles(panes, |path| host.written(path).to_string());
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
    let keep_spring = Rc::new(Cell::new(false));
    {
        let keep_spring = keep_spring.clone();
        let prev_idx = Cell::new(Option::<usize>::None);
        effect(move || {
            let count = session_tabs_memo.with(Vec::len);
            let idx = active_index.get();
            has_prev.set(if idx > 0 { 1.0 } else { 0.0 });
            has_next.set(if idx + 1 < count { 1.0 } else { 0.0 });
            let changed = prev_idx.replace(Some(idx)).is_some_and(|old| old != idx);
            if !keep_spring.replace(false) && changed {
                drag_x.set(0.0);
            }
        });
    }
    let translate_x = pager_edge_translate_x(&drag_x, &has_prev, &has_next);
    let surface_width = signal(0.0_f32);
    let pan_started = Rc::new(Cell::new(false));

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

    // Lazy-mount only the active pane and immediate `-1` / `+1` swipe neighbors so large multi-pane
    // sessions open immediately without instantiating Ghostty emulators for distant offscreen panes.
    let room_ready = computed(move || surface_width.get() > 0.0);
    let mounted_panes = computed(move || {
        let panes = session_tabs_memo.get();
        let cur = active_index.get();
        let show_neighbors = room_ready.get();
        panes
            .into_iter()
            .enumerate()
            .filter_map(|(idx, pane)| {
                let delta = if idx == cur {
                    0_isize
                } else if show_neighbors && idx + 1 == cur {
                    -1
                } else if show_neighbors && idx == cur + 1 {
                    1
                } else {
                    return None;
                };
                Some(PhonePaneSlot { pane, page_delta: delta, shown: true })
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

    let minimap_overlay =
        terminal_minimap_hud(move || dock_tabs.get(), move || active_index.get(), move || minimap.is_visible());

    let start_map = minimap;
    let end_map = minimap;
    let pan_started_on_start = pan_started.clone();
    let pan_started_on_end = pan_started;
    let context_menu = move || {
        let upload_ok = (can_upload)();
        selection_menu(terminal_selection_menu(
            None,
            do_paste.clone(),
            upload_ok.then(|| do_upload_photo.clone()),
            upload_ok.then(|| do_upload_files.clone()),
        ))
    };
    let terminal_surface = view()
        .element_ref(&surface_ref)
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .context_menu(context_menu)
        .bg(|| theme().muted.opacity(0.45))
        .test_id("rex-terminal-pager")
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 && (surface_width.get_untracked() - bounds.size.width.0).abs() > 0.5 {
                surface_width.set(bounds.size.width.0);
            }
        })
        .pan_values(Some(&drag_x), None)
        .pan_activation(PanActivation::default().active_offset_x(px(18.0)).fail_offset_y(px(12.0)))
        .pan_enabled(move || !session_tabs_memo.with(Vec::is_empty))
        .on_pan_start(move |event: &PanEvent| {
            let reserve_leading_edge = active_index.get_untracked() == 0;
            if reserve_leading_edge && event.origin.x.0 <= 24.0 {
                pan_started_on_start.set(false);
                return;
            }
            pan_started_on_start.set(true);
            if session_tabs_memo.with_untracked(Vec::len) > 1 {
                start_map.set_dragging(true);
            }
        })
        .on_pan_end(move |event: &PanEvent| {
            let was_started = pan_started_on_end.replace(false);
            if !was_started {
                drag_x.set(0.0);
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
                // Commit the pane switch immediately on release and rebase `drag_x` to the
                // remaining travel (`dx - dest_x` -> `0.0`) so `has_prev_pane()`, `pop_on_swipe`,
                // the dock pill, and interruptible follow-up swipes never wait on the spring's
                // long sub-pixel tail (0.001pt rest threshold).
                let dest_x = dir_width.signum() * pager_page_stride(width);
                let remaining = dx - dest_x;
                let keep_focus = surface_focused.get_untracked();
                let animate = !reduce_motion() && remaining.abs() > 1.0;
                batch(|| {
                    has_prev.set(if next_idx > 0 { 1.0 } else { 0.0 });
                    has_next.set(if next_idx + 1 < panes.len() { 1.0 } else { 0.0 });
                    keep_spring.set(animate);
                    drag_x.set(if animate { remaining } else { 0.0 });
                    end_map.set_dragging(false);
                    open.switch_pane(desk, host, next_pane.target, keep_focus);
                    if animate {
                        let _ = drag_x.spring(0.0, pager_spring(event.velocity_x));
                    }
                });
            } else if reduce_motion() || dx.abs() <= 1.0 {
                drag_x.set(0.0);
                end_map.set_dragging(false);
            } else {
                let overscrolled = (dx > 0.0 && current == 0) || (dx < 0.0 && current + 1 >= panes.len());
                if overscrolled && dx.abs() > PAGER_EDGE_CLAMP {
                    drag_x.set(dx.clamp(-PAGER_EDGE_CLAMP, PAGER_EDGE_CLAMP));
                }
                end_map.set_dragging(false);
                let _ = drag_x.spring(0.0, swipe_spring(event.velocity_x));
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
        "app.rex_view.session_panes",
        "app.sessions_bars.new_tab",
        "rex-pane-add",
        on_select,
        on_active,
        on_add,
    );

    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(terminal_surface).child(phone_dock)
}

pub(super) fn add_pane_for_target(host: Host, target: &RexTarget, cwd: Option<String>, mode: RexAddMode) {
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

pub(super) fn close_window_for_session(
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
