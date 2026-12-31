//! Built-in terminal split-pane & floating-pane stage built on the shared [`crate::ui::pane_stage`]
//! primitives so border gaps, rounded cards, unified headers, floating overlays, minimized dock,
//! 5-zone drag-to-rearrange, split dividers, and 60fps resize clipping match Rex by construction.

use crate::i18n::{Tr, tr, tr_args, tr_string};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use icebow_proto::{Quote, TerminalId};
use nsh_base::{TerminalEvent, theme};
use nsh_core::{
    element::{desktop::MenuItem, watch_measure},
    keymap::When,
    prelude::*,
};

use super::{
    keys,
    status::{
        active_status_dot, cells_of, clipped, folder_name, open_command_click, program_status_dot, resolved_titles,
        screen, shell_status_strip, terminal_quote_text, waiting_tab_name, waiting_view,
    },
    upload::{TerminalUploadSource, paste_clipboard, terminal_selection_menu, upload_and_insert},
};
use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    stage::{Stage, SurfaceId},
    terminal::{
        Across, Divider, DraftGeometry, DropTarget, PaneId, Rect, Shells, Slot, Start,
        emulator::{self, Mouse},
        hit_test_drop_target, hit_test_tab_drop_target,
    },
    ui::{
        Icon, MinimapPulse, PAGER_EDGE_CLAMP, SwipeRule, TerminalDockTab, TerminalMiniPane, Type, icon, label,
        pager_edge_translate_x, pager_page_stride, pager_spring,
        pane_stage::{
            DRAG_ACTIVATE_PX, MinimizedPaneChip, PaneActionIds, PaneDividerGeometry, SPLIT_GUTTER, SharedPaneActions,
            StageDragLock, bind_frozen_terminal_size, pane_actions_view, pane_card_shell, pane_card_z_index,
            pane_drag_ghost_pill, pane_drag_pill_shell, pane_drop_preview_overlay, pane_floating_resizers,
            pane_head_height, pane_header_shell, pane_lead_icon, pane_minimized_floating_bar, pane_split_divider,
            tab_drag::over_tab_strip,
        },
        panes, selection_menu, swipe_committed, swipe_spring, terminal_minimap_hud_at, terminal_tab_dock,
        terminal_tab_switcher,
    },
};

#[derive(Debug, Clone, PartialEq)]
struct DragPaneSession {
    pane: PaneId,
    label: SharedString,
}

#[derive(Clone)]
struct DragTabSession {
    host: SharedString,
    tab_id: PaneId,
    label: SharedString,
    shells: Shells,
    /// Whether this tab was the shown one and gave the stage to its neighbor for the drag.
    left_stage: bool,
}

/// A host has one set of shells, so naming the host tells which they are.
impl PartialEq for DragTabSession {
    fn eq(&self, other: &Self) -> bool {
        (&self.host, &self.tab_id, &self.label, self.left_stage)
            == (&other.host, &other.tab_id, &other.label, other.left_stage)
    }
}

impl DragTabSession {
    fn at(&self) -> Option<usize> {
        untracked(|| self.shells.heads()).into_iter().find(|head| head.first == self.tab_id).map(|head| head.at)
    }

    fn is_shown(&self) -> bool {
        self.at() == Some(untracked(|| self.shells.shown_tab()))
    }

    fn show_neighbor(&self) {
        let Some(at) = self.at() else { return };
        let last = untracked(|| self.shells.heads()).len() - 1;
        self.shells.show_tab(if at < last { at + 1 } else { at.saturating_sub(1) });
    }

    /// Takes the stage back after a drag that moved nothing.
    fn come_back(&self) {
        if self.left_stage
            && let Some(at) = self.at()
        {
            self.shells.show_tab(at);
        }
    }
}

/// Shared coordinator between the Terminal header tab strip (`mod.rs`) and each host's pane stage
/// (`stage.rs`): a tab dragged down over the stage previews and makes a split without unmounting any
/// terminal, and a pane dragged up over the strip becomes a tab.
#[derive(Clone, Copy)]
pub(super) struct TabDragBridge {
    session: Signal<Option<DragTabSession>>,
    target: Signal<Option<DropTarget>>,
    /// The host whose dragged pane is over the tab strip.
    pane_over_strip: Signal<Option<SharedString>>,
    ghost_x: AnimatedValue,
    ghost_y: AnimatedValue,
    stage_bounds: Stored<HashMap<SharedString, Bounds<Points>>>,
}

impl TabDragBridge {
    pub(super) fn new() -> Self {
        Self {
            session: signal(Option::<DragTabSession>::None),
            target: signal(Option::<DropTarget>::None),
            pane_over_strip: signal(None),
            ghost_x: animated_value(0.0_f32),
            ghost_y: animated_value(0.0_f32),
            stage_bounds: stored(HashMap::new()),
        }
    }

    pub(super) fn set_stage_bounds(&self, host: SharedString, bounds: Bounds<Points>) {
        self.stage_bounds.with(|map| {
            map.insert(host, bounds);
        });
    }

    pub(super) fn is_dragging_tab(&self, host: &str, tab_id: PaneId) -> bool {
        self.session.with(|s| s.as_ref().is_some_and(|d| d.host.as_ref() == host && d.tab_id == tab_id))
    }

    pub(super) fn is_active_for_host(&self, host: &str) -> bool {
        self.session.with(|s| s.as_ref().is_some_and(|d| d.host.as_ref() == host))
    }

    pub(super) fn is_active_untracked(&self) -> bool {
        self.session.with_untracked(Option::is_some)
    }

    pub(super) fn active_label_for_host(&self, host: &str) -> Option<SharedString> {
        self.session.with(|s| s.as_ref().filter(|d| d.host.as_ref() == host).map(|d| d.label.clone()))
    }

    pub(super) fn target_for_host(&self, host: &str) -> Option<DropTarget> {
        if !self.is_active_for_host(host) {
            return None;
        }
        self.target.get()
    }

    /// Whether letting go of the dragged pane now would give it a tab on `host`.
    pub(super) fn pane_becomes_tab(&self, host: &str) -> bool {
        self.pane_over_strip.with(|over| over.as_deref() == Some(host))
    }

    /// Follows a dragged pane, given the host whose tabs it is over, if any.
    fn pane_moved(&self, over_strip_of: Option<SharedString>) {
        if self.pane_over_strip.with_untracked(|cur| *cur != over_strip_of) {
            self.pane_over_strip.set(over_strip_of);
        }
    }

    /// Ends a pane drag. True when the pane was let go over the tab strip.
    fn pane_let_go(&self) -> bool {
        let over = self.pane_over_strip.with_untracked(Option::is_some);
        if over {
            self.pane_over_strip.set(None);
        }
        over
    }

    pub(super) fn start(
        &self,
        host: SharedString,
        tab_id: PaneId,
        label: SharedString,
        page: Point<Points>,
        shells: Shells,
    ) {
        self.session.set(Some(DragTabSession { host, tab_id, label, shells, left_stage: false }));
        self.move_to(page);
    }

    pub(super) fn move_to(&self, page: Point<Points>) {
        let Some(st) = self.session.get_untracked() else { return };
        let Some(bounds) = self.stage_bounds.with(|map| map.get(&st.host).copied()) else { return };
        let (w, h) = (bounds.size.width.0.max(1.0), bounds.size.height.0.max(1.0));
        let (sx, sy) = (page.x.0 - bounds.origin.x.0, page.y.0 - bounds.origin.y.0);
        self.ghost_x.set((sx + 12.0).clamp(6.0, (w - 180.0).max(6.0)));
        self.ghost_y.set((sy - 12.0).clamp(6.0, (h - 32.0).max(6.0)));
        let (nx, ny) = (sx / w, sy / h);
        let on_stage = (0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny);
        if on_stage && !st.left_stage && st.is_shown() {
            // A tab cannot be split into itself: the tab beside it takes the stage to be split.
            st.show_neighbor();
            self.session.update(|s| {
                if let Some(s) = s {
                    s.left_stage = true;
                }
            });
        }
        let next_target =
            untracked(|| hit_test_tab_drop_target(&st.shells.slots(), &st.shells.heads(), st.tab_id, nx, ny));
        if self.target.get_untracked() != next_target {
            self.target.set(next_target);
        }
    }

    pub(super) fn finish(&self, page: Point<Points>) {
        self.move_to(page);
        let Some(st) = self.session.get_untracked() else { return };
        let split = self.target.get_untracked().and_then(|t| Some((t.anchor_pane, t.split_placement()?)));
        let merged = split.is_some_and(|(anchor, (across, before))| {
            // Cleared first, as the merge unmounts the dragged tab.
            self.clear();
            st.shells.merge_tab_into_pane(st.tab_id, anchor, across, before)
        });
        if !merged {
            self.clear();
            st.come_back();
        }
    }

    pub(super) fn cancel(&self) {
        let dragged = self.session.get_untracked();
        self.clear();
        if let Some(st) = dragged {
            st.come_back();
        }
    }

    fn clear(&self) {
        batch(|| {
            if self.session.with_untracked(Option::is_some) {
                self.session.set(None);
            }
            if self.target.with_untracked(Option::is_some) {
                self.target.set(None);
            }
        });
    }

    pub(super) fn cancel_if_tab(&self, host: &str, tab_id: PaneId) {
        let matches = untracked(|| self.session.try_get())
            .flatten()
            .is_some_and(|d| d.host.as_ref() == host && d.tab_id == tab_id);
        if matches {
            let _ = self.session.try_set(None);
            let _ = self.target.try_set(None);
        }
    }
}

#[derive(Clone, Copy)]
struct PaneDragChannels {
    session: Signal<Option<DragPaneSession>>,
    target: Signal<Option<DropTarget>>,
    ghost_x: AnimatedValue,
    ghost_y: AnimatedValue,
}

struct LocalPaneDrag {
    pane: PaneId,
    label: SharedString,
    origin_stage_x: f32,
    origin_stage_y: f32,
    engaged: bool,
}

#[derive(Clone, PartialEq)]
struct PaneTitleMeta {
    prog: SharedString,
    display_pwd: SharedString,
    combined: SharedString,
    status_dot: Option<AdaptiveColor>,
    is_blocked: bool,
    is_agent: bool,
    is_local: bool,
}

fn pane_title_meta(host: Host, shells: Shells, slot: &Slot) -> PaneTitleMeta {
    let Some(ref id) = slot.shell else {
        let link = host.link();
        let waiting = waiting_tab_name(
            &link,
            host.offline_settled(),
            shells.can_fallback_local(),
            shells.pending_error(slot.pane).is_some(),
        );
        let prog = waiting;
        return PaneTitleMeta {
            prog: prog.clone(),
            display_pwd: SharedString::default(),
            combined: prog,
            status_dot: None,
            is_blocked: false,
            is_agent: false,
            is_local: false,
        };
    };
    let is_local = shells.is_local(id);
    let Some(shell) = shells.shell(id) else {
        let prog = SharedString::from("shell");
        return PaneTitleMeta {
            prog: prog.clone(),
            display_pwd: SharedString::default(),
            combined: prog,
            status_dot: None,
            is_blocked: false,
            is_agent: false,
            is_local,
        };
    };
    let mut prog = if shell.agent {
        let t = shell.title.trim();
        if t.is_empty() { tr_string("app.terminal_stage.agent") } else { t.to_owned() }
    } else if let Some(ref server) = shell.dev_server {
        let name = clipped(server.display_name(shell.command.as_deref()));
        match server.port {
            Some(port) => format!("{name} \u{b7} :{port}"),
            None => name,
        }
    } else if let Some(ref command) = shell.command {
        clipped(command)
    } else {
        let t = shell.title.trim();
        if !t.is_empty() {
            t.to_owned()
        } else {
            let folder = folder_name(&shell.folder);
            if folder.is_empty() { "shell".to_owned() } else { folder }
        }
    };
    if shell.ended.is_some() {
        prog.push_str(" (ended)");
    }
    let short_pwd = (!shell.folder.trim().is_empty()).then(|| host.written(&shell.folder).to_string());
    let display_pwd = short_pwd.filter(|p| !prog.contains(p.as_str()));
    let combined = match display_pwd {
        Some(ref p) => format!("{prog} {p}"),
        None => prog.clone(),
    };
    let status_dot = active_status_dot(shell.program_status.as_ref());
    let is_blocked = shell.program_status.as_ref().is_some_and(|s| s.state == "blocked");
    PaneTitleMeta {
        prog: SharedString::from(prog),
        display_pwd: SharedString::from(display_pwd.unwrap_or_default()),
        combined: SharedString::from(combined),
        status_dot,
        is_blocked,
        is_agent: shell.agent,
        is_local,
    }
}

#[allow(clippy::too_many_arguments)]
fn shell_view(
    desk: Desk,
    host: Host,
    stage: Stage,
    shells: Shells,
    id: TerminalId,
    slot: ReadSignal<Slot>,
    pane_drag: PaneDragChannels,
    tab_drag: TabDragBridge,
    stage_drag: StageDragLock,
    autofocus_allowed: Signal<bool>,
    modifiers: Signal<keys::Modifiers>,
    uploading: Signal<bool>,
    start: impl Fn() -> Start + Copy + 'static,
    on_quote: Rc<dyn Fn(Quote)>,
) -> impl IntoElement {
    let is_local = shells.is_local(&id);
    if is_local {
        emulator::provide_for_local_shell();
    } else if untracked(|| shells.shell(&id)).is_some_and(|shell| shell.agent) {
        emulator::provide_for_agent_shell();
    }
    let view_of = component_ref::<nsh_base::Terminal>();
    let mount_id = shells.mounted(&id, view_of);
    let alive = Rc::new(Cell::new(true));
    let gone = id.clone();
    let ended = alive.clone();
    cleanup(move || {
        ended.set(false);
        shells.unmounted(&gone, mount_id);
    });
    let wants_focus = {
        let alive = alive.clone();
        move || {
            if !alive.get() || !autofocus_allowed.get_untracked() {
                return false;
            }
            let slot = slot.get_untracked();
            slot.focused
                && slot.shown
                && untracked(|| shells.is_visible() && stage.is_surface_visible(&SurfaceId::terminal()))
        }
    };
    let focus = move || {
        if let Some(api) = view_of.api::<nsh_base::TerminalApi>() {
            api.focus();
        }
    };
    let focus_later = {
        let wants_focus = wants_focus.clone();
        move || {
            if wants_focus() {
                focus();
            }
        }
    };
    let active_pane = computed(move || {
        let slot = slot.get();
        slot.focused && slot.shown
    });
    effect(move || {
        let focused = active_pane.get();
        let open = shells.is_visible();
        let _ = shells.focus_tick();
        if focused
            && open
            && autofocus_allowed.get_untracked()
            && untracked(|| stage.is_surface_visible(&SurfaceId::terminal()))
        {
            untracked(focus);
            let focus_later = focus_later.clone();
            set_timeout(std::time::Duration::ZERO, focus_later);
        }
    });
    let selected = signal(String::new());
    let quote_selection: Rc<dyn Fn()> = Rc::new(move || {
        let text = selected.with_untracked(|raw| terminal_quote_text(raw));
        if !text.is_empty() {
            on_quote(Quote::from(text.as_str()));
        }
    });
    let paste_id = id.clone();
    let paste_text: Rc<dyn Fn(&str)> = Rc::new(move |text: &str| {
        modifiers.set(keys::Modifiers::default());
        shells.paste(&paste_id, text);
    });
    let menu_paste: Rc<dyn Fn()> = {
        let paste_text = paste_text.clone();
        Rc::new(move || paste_clipboard(host, paste_text.clone()))
    };
    let menu_upload_photo: Rc<dyn Fn()> = {
        let paste_text = paste_text.clone();
        Rc::new(move || upload_and_insert(desk, host, TerminalUploadSource::Photos, uploading, paste_text.clone()))
    };
    let menu_upload_files: Rc<dyn Fn()> = {
        let paste_text = paste_text.clone();
        Rc::new(move || upload_and_insert(desk, host, TerminalUploadSource::Files, uploading, paste_text.clone()))
    };
    let menu_id = id.clone();
    let context_menu = move || {
        let quote = selected.with(|raw| !terminal_quote_text(raw).is_empty()).then(|| quote_selection.clone());
        let is_agent = shells.shell(&menu_id).is_some_and(|shell| shell.agent);
        selection_menu(if is_agent {
            quote
                .map(|q| vec![MenuItem::new(tr_string("app.terminal_stage.quote")).on_select(move || q())])
                .unwrap_or_default()
        } else {
            terminal_selection_menu(
                quote,
                menu_paste.clone(),
                Some(menu_upload_photo.clone()),
                Some(menu_upload_files.clone()),
            )
        })
    };
    let (typing, sizing) = (id.clone(), id.clone());
    let first_size = Cell::new(true);
    let flush_id = id;
    effect(move || {
        if !stage.is_resizing() && !shells.is_resizing() && !stage_drag.active() {
            shells.flush_deferred_resize(&flush_id);
        }
    });
    let frozen_size =
        bind_frozen_terminal_size(move || stage_drag.active() || shells.is_resizing() || stage.is_resizing());
    let record_size = frozen_size.clone();
    let frozen_w = frozen_size.clone();
    let frozen_h = frozen_size;

    let body_ref = element_ref();
    if let Some(kb) = crate::keybindings::current_keybindings() {
        kb.track_terminal_focus(body_ref);
    }

    view().flex_1().min_h(px(0.0)).child(shell_status_strip(desk, host, shells, is_local, start)).child(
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
            .on_text_selection_change(move |event: &TextSelectionEvent| {
                selected.set(event.text.clone());
            })
            .child(
                screen()
                    .component_ref(&view_of)
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(move || frozen_w.width())
                    .h(move || frozen_h.height())
                    .leaves_on_escape(true)
                    .on_escape(move || {
                        if pane_drag.session.with_untracked(Option::is_some)
                            || pane_drag.target.with_untracked(Option::is_some)
                            || tab_drag.is_active_untracked()
                        {
                            batch(|| {
                                pane_drag.session.set(None);
                                pane_drag.target.set(None);
                                tab_drag.pane_let_go();
                                tab_drag.cancel();
                            });
                        } else {
                            stage.close_surface(&SurfaceId::terminal());
                        }
                    })
                    .on_data(move |data: &SharedString| {
                        let s = slot.get_untracked();
                        if !s.shown || !untracked(|| shells.is_visible()) {
                            return;
                        }
                        let mouse = emulator::mouse(data);
                        if mouse != Some(Mouse::Passing) && !s.focused {
                            autofocus_allowed.set(true);
                            shells.focus(s.pane);
                        }
                        if shells.shell(&typing).is_some_and(|shell| shell.agent) {
                            return;
                        }
                        if mouse.is_some() {
                            return shells.typed(&typing, data);
                        }
                        let armed = modifiers.get_untracked();
                        if !armed.is_empty() {
                            modifiers.set(keys::Modifiers::default());
                            if keys::is_paste_chord(data, armed) {
                                shells.clear_input(&typing);
                                paste_clipboard(host, paste_text.clone());
                            } else {
                                let data = keys::apply_modifiers(data, armed);
                                shells.typed(&typing, &data);
                                shells.clear_input(&typing);
                            }
                        } else {
                            shells.typed(&typing, data);
                        }
                    })
                    .on_command_click(open_command_click)
                    .on_resize(move |event: &TerminalEvent| {
                        if let Some(size) = cells_of(event) {
                            let is_first = first_size.replace(false);
                            let defer = !is_first
                                && (stage.is_resizing_untracked()
                                    || shells.is_resizing_untracked()
                                    || stage_drag.active_untracked());
                            shells.sized_maybe_deferred(&sizing, size, defer);
                            if is_first && wants_focus() {
                                focus();
                            }
                        }
                    }),
            ),
    )
}

#[allow(clippy::too_many_arguments)]
fn pane(
    desk: Desk,
    host: Host,
    stage: Stage,
    shells: Shells,
    slot: ReadSignal<Slot>,
    all_slots: Memo<Vec<Slot>>,
    draft_geometry: Memo<Option<DraftGeometry>>,
    room: Signal<Size<Points>>,
    pane_drag: PaneDragChannels,
    tab_drag: TabDragBridge,
    stage_drag: StageDragLock,
    autofocus_allowed: Signal<bool>,
    modifiers: Signal<keys::Modifiers>,
    uploading: Signal<bool>,
    start: impl Fn() -> Start + Copy + 'static,
    on_quote: Rc<dyn Fn(Quote)>,
) -> impl IntoElement {
    let pane_id = slot.get_untracked().pane;
    let use_split_stage = move || is_desktop() || panes();
    let is_split_memo = computed(move || slot.with(|s| s.split));
    let is_zoomed_memo = computed(move || slot.with(|s| s.zoomed));
    let is_focused_memo = computed(move || slot.with(|s| s.focused));
    let is_floating_memo = computed(move || slot.with(|s| s.floating.is_some()));
    let can_float_memo = computed(move || slot.with(|s| s.can_float));
    let can_zoom_memo = computed(move || slot.with(|s| s.can_zoom));
    let is_split = move || is_split_memo.get();
    let is_zoomed = move || is_zoomed_memo.get();
    let focused = move || is_focused_memo.get();
    let is_floating = move || is_floating_memo.get();
    let show_header = move || use_split_stage() || is_split() || is_floating();
    let card_framed = move || (is_split() && !is_zoomed()) || is_floating();

    let move_tx = animated_value(0.0_f32);
    let move_ty = animated_value(0.0_f32);
    let floating_move_start = signal(Option::<Rect>::None);
    let floating_last_bounds: Rc<Cell<Option<Rect>>> = Rc::new(Cell::new(None));
    let floating_resize_draft = signal(Option::<[f32; 4]>::None);

    let sync_last_bounds = floating_last_bounds.clone();
    effect(move || {
        if !floating_move_start.with(Option::is_some) {
            return;
        }
        let cur_rect = slot.with(|s| s.rect);
        let sz = room.get();
        if let Some(next) = sync_last_bounds.get() {
            move_tx.set((next.x - cur_rect.x) * sz.width.0.max(1.0));
            move_ty.set((next.y - cur_rect.y) * sz.height.0.max(1.0));
        }
    });

    let rect_memo = computed(move || {
        if is_floating()
            && let Some([x, y, w, h]) = floating_resize_draft.get()
        {
            return [x, y, w, h];
        }
        let r = if !is_floating()
            && let Some(r) = draft_geometry.with(|d| d.as_ref().and_then(|g| g.rects.get(&pane_id).copied()))
        {
            r
        } else {
            slot.with(|s| s.rect)
        };
        [r.x, r.y, r.w, r.h]
    });
    let rect = move || rect_memo.get();

    let tab_delta = move || -> Option<isize> {
        let s = slot.get();
        if s.shown {
            return Some(0);
        }
        if !is_desktop() && room.with(|r| r.width.0 > 0.0) && s.visible_in_tab {
            let cur = shells.shown_tab();
            if s.tab + 1 == cur {
                return Some(-1);
            }
            if s.tab == cur + 1 {
                return Some(1);
            }
        }
        None
    };

    let meta_memo = computed(move || slot.with(|s| pane_title_meta(host, shells, s)));
    let is_blocked = move || meta_memo.with(|m| m.is_blocked);
    let is_agent = move || meta_memo.with(|m| m.is_agent);
    let is_local = move || meta_memo.with(|m| m.is_local);

    let focus_this_pane: Rc<dyn Fn(bool)> = Rc::new(move |refocus_terminal: bool| {
        let s = slot.get_untracked();
        autofocus_allowed.set(true);
        if s.floating.is_some() {
            shells.raise_floating(s.pane);
        }
        if !s.focused {
            shells.focus(s.pane);
            if refocus_terminal && is_desktop() {
                shells.refocus();
            }
        } else if refocus_terminal && is_desktop() {
            shells.refocus();
        }
    });

    let pane_header = when(show_header, {
        let focus_cb = focus_this_pane.clone();
        let floating_last_bounds = floating_last_bounds.clone();
        move || {
            let dragging_memo =
                computed(move || pane_drag.session.with(|d| d.as_ref().is_some_and(|st| st.pane == pane_id)));
            let floating_moved = Rc::new(Cell::new(false));
            let is_moving_floating = move || floating_move_start.with(Option::is_some);
            let is_dragging_this = move || dragging_memo.get() || is_moving_floating();
            let can_drag_tiled = move || can_zoom_memo.get() && !is_zoomed() && !is_floating();
            let can_drag = move || can_drag_tiled() || is_floating();
            let pill_height = if is_desktop() { 22.0 } else { 34.0 };

            let lead_icon = pane_lead_icon(is_dragging_this, can_drag, move |lead_glyph, lead_dot| {
                let (dot, agent) = meta_memo.with(|m| (m.status_dot, m.is_agent));
                if let Some(dot) = dot
                    && !agent
                {
                    return view().size(px(lead_dot)).rounded_full().bg(move || dot).into_element();
                }
                icon(if agent { Icon::Agent } else { Icon::Terminal }, lead_glyph).into_element()
            });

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
            let pill_focus = focus_cb.clone();
            let is_agent_pane = move || untracked(is_agent);
            let move_host = host.key();
            let drag_pill = pane_drag_pill_shell(
                &format!("terminal-pane-drag-{}", pane_id.0),
                focused,
                can_drag,
                is_dragging_this,
                lead_icon,
                move || meta_memo.with(|m| m.prog.clone()),
                move || meta_memo.with(|m| m.display_pwd.clone()),
            )
            .child(when(is_local, || {
                view()
                    .flex_shrink_0()
                    .px_1()
                    .py(px(1.0))
                    .rounded(crate::ui::paint::CORNER_SM)
                    .bg(crate::ui::paint::MUTED)
                    .child(label(Tr("app.screens_terminal.local"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
            }))
            .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
                if can_drag_tiled() {
                    request.claim();
                }
            }))
            .keep_touches(true)
            .on_responder_grant({
                let pill_top_offset = (pane_head_height() - pill_height) / 2.0;
                move |event: &ResponderEvent| {
                    grant_suppress.set(false);
                    pill_grant_lock.acquire();
                    let s = slot.get_untracked();
                    let sz = room.get_untracked();
                    let inset = if s.floating.is_none() { SPLIT_GUTTER / 2.0 } else { 0.0 };
                    let pane_x = s.rect.x * sz.width.0 + inset;
                    let pane_y = s.rect.y * sz.height.0 + inset;
                    let start_x = pane_x + 8.0 + event.location.x.0;
                    let start_y = pane_y + pill_top_offset + event.location.y.0;
                    let lbl = meta_memo.with_untracked(|m| m.combined.clone());
                    *grant_local.borrow_mut() = Some(LocalPaneDrag {
                        pane: pane_id,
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
                    pane_drag.session.set(Some(DragPaneSession { pane: st.pane, label: st.label.clone() }));
                }
                if st.engaged {
                    if pane_drag.session.with_untracked(Option::is_none) {
                        *guard = None;
                        return;
                    }
                    pane_drag.ghost_x.set(ghost_left);
                    pane_drag.ghost_y.set(ghost_top);
                    let over_strip = !is_agent_pane() && over_tab_strip(cx, cy, sz.width.0, event.page);
                    tab_drag.pane_moved(over_strip.then(|| move_host.clone()));
                    let nx = if sz.width.0 > 1.0 { cx / sz.width.0 } else { -1.0 };
                    let ny = if sz.height.0 > 1.0 { cy / sz.height.0 } else { -1.0 };
                    let next_target = all_slots.with_untracked(|slots| hit_test_drop_target(slots, st.pane, nx, ny));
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
                if !st.engaged {
                    pill_focus(true);
                    return;
                }
                if was_active && becomes_tab {
                    shells.break_pane(st.pane);
                } else if was_active && let Some(drop_target) = drop_target {
                    match drop_target.split_placement() {
                        Some((across, before)) => {
                            shells.move_pane(st.pane, drop_target.anchor_pane, across, before);
                        }
                        None => shells.swap_panes(st.pane, drop_target.anchor_pane),
                    }
                }
            })
            .on_responder_terminate(move |_: &ResponderEvent| {
                pill_terminate_lock.release();
                terminate_local.borrow_mut().take();
                batch(|| {
                    tab_drag.pane_let_go();
                    pane_drag.session.set(None);
                    pane_drag.target.set(None);
                });
            });

            let tag = pane_id.0;
            let pane_actions = pane_actions_view(
                is_zoomed,
                focused,
                SharedPaneActions {
                    nav_zone: NavZone::Stage,
                    ids: PaneActionIds {
                        actions: SharedString::from(format!("terminal-pane-actions-{tag}")),
                        split_right: SharedString::from(format!("terminal-pane-split-right-{tag}")),
                        split_down: SharedString::from(format!("terminal-pane-split-down-{tag}")),
                        float: SharedString::from(format!("terminal-pane-float-{tag}")),
                        minimize: SharedString::from(format!("terminal-pane-minimize-{tag}")),
                        zoom: SharedString::from(format!("terminal-pane-zoom-{tag}")),
                        zoom_restore: SharedString::from("terminal-pane-zoom-restore"),
                        close: SharedString::from(format!("terminal-pane-close-{tag}")),
                    },
                    extra_tools: None,
                    can_split: Rc::new(move || shells.can_open_shell()),
                    can_close: Rc::new(move || !is_agent() && is_split_memo.get()),
                    is_floating: Rc::new(move || is_floating_memo.get()),
                    can_float: Rc::new(move || can_float_memo.get() && !is_agent()),
                    can_zoom: Rc::new(move || can_zoom_memo.get()),
                    on_split_right: Rc::new(move || {
                        if shells.can_open_shell() {
                            shells.split_pane(pane_id, Across::Right, start());
                        }
                    }),
                    on_split_down: Rc::new(move || {
                        if shells.can_open_shell() {
                            shells.split_pane(pane_id, Across::Down, start());
                        }
                    }),
                    on_float: Rc::new(move || shells.toggle_float(pane_id)),
                    on_minimize: Rc::new(move || shells.minimize_floating(pane_id)),
                    on_zoom: Rc::new(move || shells.toggle_zoom(pane_id)),
                    on_close: Rc::new(move || shells.close_pane(pane_id)),
                },
            );

            let header_spacer = view().flex_1().min_w(px(0.0)).h_full();
            let float_drag_lock = stage_drag.handle();
            let float_grant_lock = float_drag_lock.clone();
            let float_release_lock = float_drag_lock.clone();
            let float_terminate_lock = float_drag_lock;
            let grant_moved = floating_moved.clone();
            let grant_last_bounds = floating_last_bounds.clone();
            let move_moved = floating_moved.clone();
            let move_last_bounds = floating_last_bounds.clone();
            let release_moved = floating_moved;
            let release_last_bounds = floating_last_bounds.clone();
            let terminate_last_bounds = floating_last_bounds.clone();
            let float_release_focus = focus_cb.clone();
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
                    let s = slot.get_untracked();
                    if s.floating.is_some() {
                        float_grant_lock.acquire();
                        shells.raise_floating(s.pane);
                        grant_moved.set(false);
                        grant_last_bounds.set(None);
                        move_tx.set(0.0);
                        move_ty.set(0.0);
                        floating_move_start.set(Some(s.rect));
                    }
                })
                .on_responder_move(move |event: &ResponderEvent| {
                    let Some(start_rect) = floating_move_start.get_untracked() else { return };
                    let dx = event.gesture.delta.x.0;
                    let dy = event.gesture.delta.y.0;
                    if dx.hypot(dy) >= 3.0 {
                        move_moved.set(true);
                    }
                    let sz = room.get_untracked();
                    let w = sz.width.0.max(1.0);
                    let h = sz.height.0.max(1.0);
                    let nx = (start_rect.x + dx / w).clamp(0.0, (1.0 - start_rect.w).max(0.0));
                    let ny = (start_rect.y + dy / h).clamp(0.0, (1.0 - start_rect.h).max(0.0));
                    let next = Rect { x: nx, y: ny, w: start_rect.w, h: start_rect.h };
                    move_last_bounds.set(Some(next));
                    let cur_rect = slot.with_untracked(|s| s.rect);
                    move_tx.set((nx - cur_rect.x) * w);
                    move_ty.set((ny - cur_rect.y) * h);
                })
                .on_responder_release(move |_: &ResponderEvent| {
                    float_release_lock.release();
                    if floating_move_start.get_untracked().is_none() {
                        return;
                    }
                    let final_bounds = release_last_bounds.take();
                    let moved = release_moved.get();
                    batch(|| {
                        floating_move_start.set(None);
                        move_tx.set(0.0);
                        move_ty.set(0.0);
                        if !moved {
                            float_release_focus(true);
                        } else if let Some(bounds) = final_bounds {
                            shells.set_floating_bounds(pane_id, bounds);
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

            let header_focus = focus_cb.clone();
            pane_header_shell(&format!("terminal-pane-header-{}", pane_id.0))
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
        }
    });

    let shell = computed(move || slot.get().shell);
    let body_ref = element_ref();
    {
        let focus_on_body = focus_this_pane.clone();
        body_ref.on_focus_in(move || {
            let s = slot.get_untracked();
            if s.shown && !s.focused {
                focus_on_body(false);
            }
        });
    }

    let being_dragged_memo =
        computed(move || pane_drag.session.with(|d| d.as_ref().is_some_and(|st| st.pane == pane_id)));
    let being_dragged = move || being_dragged_memo.get();
    let pane_focus_press = focus_this_pane.clone();
    let pane_focus_mouse = focus_this_pane;

    let floating_resizers = when(is_floating, move || {
        pane_floating_resizers(
            room,
            stage_drag,
            Rc::new(move || {
                let s = slot.get_untracked();
                s.floating.map(|_| [s.rect.x, s.rect.y, s.rect.w, s.rect.h])
            }),
            Rc::new(move || shells.begin_resize()),
            Rc::new(move |draft| floating_resize_draft.set(draft)),
            Rc::new(move |[x, y, w, h]| shells.set_floating_bounds(pane_id, Rect { x, y, w, h })),
            Rc::new(move || shells.end_resize()),
        )
    });

    let z_index_memo = computed(move || pane_card_z_index(slot.with(|s| s.floating.map(|f| f.z_index))));
    let z_index = move || z_index_memo.get();

    pane_card_shell(
        format!("terminal-split-pane-{}", pane_id.0),
        format!("terminal-floating-pane-{}", pane_id.0),
        room,
        rect,
        tab_delta,
        z_index,
        card_framed,
        is_floating,
        focused,
        is_blocked,
        being_dragged,
        &move_tx,
        &move_ty,
    )
    .child(pane_header)
    .child(
        view()
            .element_ref(&body_ref)
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .focusable(false)
            .on_press(move |_: &PressEvent| pane_focus_press(true))
            .on_mouse_up(move |_: &MouseEvent| pane_focus_mouse(true))
            .child(dynamic(move || match shell.get() {
                Some(id) => {
                    let on_quote = on_quote.clone();
                    untracked(|| {
                        shell_view(
                            desk,
                            host,
                            stage,
                            shells,
                            id,
                            slot,
                            pane_drag,
                            tab_drag,
                            stage_drag,
                            autofocus_allowed,
                            modifiers,
                            uploading,
                            start,
                            on_quote,
                        )
                        .into_element()
                    })
                }
                None => untracked(|| waiting_view(desk, host, shells, slot).into_element()),
            })),
    )
    .child(floating_resizers)
}

fn grip(
    shells: Shells,
    divider: ReadSignal<Divider>,
    split_draft: Signal<Option<(Vec<bool>, f32)>>,
    draft_geometry: Memo<Option<DraftGeometry>>,
    room: Signal<Size<Points>>,
    stage_drag: StageDragLock,
) -> impl IntoElement {
    let div_path = divider.get_untracked().path;
    let draft_path = div_path.clone();
    let commit_path = div_path.clone();
    let eq_path = div_path.clone();
    let current_divider = computed(move || {
        draft_geometry
            .with(|d| d.as_ref().and_then(|g| g.dividers.get(&div_path).cloned()))
            .unwrap_or_else(|| divider.get())
    });
    pane_split_divider(
        "terminal-split-divider",
        room,
        stage_drag,
        move || {
            let Divider { across, within, at, .. } = current_divider.get();
            PaneDividerGeometry {
                horizontal_split: across == Across::Right,
                within: [within.x, within.y, within.w, within.h],
                ratio: at,
            }
        },
        (0.15, 0.85),
        Rc::new(move || shells.begin_resize()),
        Rc::new(move |ratio| {
            let _ = split_draft.try_set(ratio.map(|r| (draft_path.clone(), r)));
        }),
        Rc::new(move |ratio| shells.resize_split(&commit_path, ratio)),
        Rc::new(move || shells.resize_split(&eq_path, 0.5)),
        Rc::new(move || shells.end_resize()),
    )
}

fn dock_tabs_for(shells: Shells, titles: Memo<Vec<SharedString>>) -> Vec<TerminalDockTab> {
    let heads = shells.heads();
    let all_titles = titles.get();
    heads
        .into_iter()
        .enumerate()
        .map(|(i, head)| {
            let title = all_titles
                .get(i)
                .cloned()
                .unwrap_or_else(|| tr_args("app.screens_terminal.shell_n", &[("n", &(i + 1))]));
            let split_rects = head
                .split_rects
                .into_iter()
                .map(|(rect, focused, floating)| TerminalMiniPane {
                    x: rect.x,
                    y: rect.y,
                    w: rect.w,
                    h: rect.h,
                    focused,
                    floating,
                })
                .collect();
            let status_dot = head
                .shell
                .as_ref()
                .and_then(|id| shells.shell(id))
                .and_then(|s| program_status_dot(s.program_status.as_ref()));
            TerminalDockTab {
                key: SharedString::from(head.first.tag()),
                title,
                icon: if head.pinned { Icon::Agent } else { Icon::Terminal },
                status_dot,
                pinned: head.pinned,
                panes: head.panes,
                split_rects,
                test_id: Some(SharedString::from(format!("terminal-dock-tab-{i}"))),
            }
        })
        .collect()
}

pub(super) fn body(
    desk: Desk,
    host: Host,
    stage: Stage,
    shells: Shells,
    tab_drag: TabDragBridge,
    start: impl Fn() -> Start + Copy + 'static,
    on_quote: Rc<dyn Fn(Quote)>,
) -> impl IntoElement {
    let room = signal(Size { width: Points(0.0), height: Points(0.0) });
    let use_split_stage = move || is_desktop() || panes();
    let host_key = host.key();
    let stage_drag = StageDragLock::new();
    let pane_drag = PaneDragChannels {
        session: signal(Option::<DragPaneSession>::None),
        target: signal(Option::<DropTarget>::None),
        ghost_x: animated_value(0.0_f32),
        ghost_y: animated_value(0.0_f32),
    };
    {
        let lock = stage_drag.handle();
        let lock_host = host_key.clone();
        effect(move || {
            if tab_drag.is_active_for_host(lock_host.as_ref()) {
                lock.acquire();
            } else {
                lock.release();
            }
        });
    }
    let esc_host = host_key.clone();
    let drag_escape_active = computed(move || {
        pane_drag.session.with(Option::is_some)
            || pane_drag.target.with(Option::is_some)
            || tab_drag.is_active_for_host(esc_host.as_ref())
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
                tab_drag.cancel();
            });
        });
    });

    let shared_keys = keys::TerminalKeys::current();
    let modifiers = shared_keys.map_or_else(|| signal(keys::Modifiers::default()), keys::TerminalKeys::modifiers);
    let uploading = signal(false);
    let drag_x = animated_value(0.0);
    let has_prev = animated_value(0.0);
    let has_next = animated_value(0.0);
    let translate_x = pager_edge_translate_x(&drag_x, &has_prev, &has_next);
    let minimap = MinimapPulse::new();
    let pan_started = Rc::new(Cell::new(false));

    let titles = computed(move || resolved_titles(host, shells));
    let dock_tabs = computed(move || dock_tabs_for(shells, titles));
    let keep_spring = Rc::new(Cell::new(false));
    if !is_desktop() {
        let keep_spring = keep_spring.clone();
        let prev_shown = Cell::new(Option::<usize>::None);
        effect(move || {
            let count = shells.heads().len();
            let shown = shells.shown_tab();
            has_prev.set(if shown > 0 { 1.0 } else { 0.0 });
            has_next.set(if shown + 1 < count { 1.0 } else { 0.0 });
            let changed = prev_shown.replace(Some(shown)).is_some_and(|old| old != shown);
            if !keep_spring.replace(false) && changed {
                drag_x.set(0.0);
            }
        });
        let prev_tabs = Cell::new(Option::<(usize, usize)>::None);
        let pulse_map = minimap;
        effect(move || {
            let count = shells.heads().len();
            let shown = shells.shown_tab();
            let prev = prev_tabs.replace(Some((count, shown)));
            if prev.is_some() && prev != Some((count, shown)) && count > 1 && untracked(|| shells.is_visible()) {
                pulse_map.pulse();
            }
        });
    }

    let panes_ref = element_ref();
    {
        let measure_host = host_key.clone();
        watch_measure(
            move || panes_ref.node(),
            move |m: &Measurement, _root: Size<Points>| {
                if m.frame.size.width.0 > 0.0 && m.frame.size.height.0 > 0.0 {
                    tab_drag.set_stage_bounds(measure_host.clone(), Bounds { origin: m.page, size: m.frame.size });
                }
            },
        );
    }
    let panes_focused = signal(false);
    let autofocus_allowed = signal(true);
    panes_ref.on_focus_in(move || {
        panes_focused.set(true);
        autofocus_allowed.set(true);
    });
    panes_ref.on_focus_out(move || panes_focused.set(false));
    {
        let last_tick = Cell::new(untracked(|| shells.focus_tick()));
        let was_visible = Cell::new(untracked(|| shells.is_visible()));
        effect(move || {
            let tick = shells.focus_tick();
            let visible = shells.is_visible();
            let tick_bumped = last_tick.replace(tick) != tick;
            let reopened = !was_visible.replace(visible) && visible;
            if tick_bumped || reopened {
                autofocus_allowed.set(true);
            }
        });
    }

    let split_draft = signal(Option::<(Vec<bool>, f32)>::None);
    let draft_geometry = computed(move || {
        let (path, at) = split_draft.get()?;
        Some(shells.draft_geometry(&path, at))
    });
    let all_slots = computed(move || shells.slots());
    // Keep tiled and floating panes mounted inside one stably ordered `each(...)` and stack them
    // via `z_index` so floating, docking, or raising never unmounts the native terminal view (which
    // would resign first responder and bounce the iPadOS keyboard/shortcut bar).
    let mounted_slots = computed(move || {
        let mut slots = all_slots.get();
        slots.sort_by_key(|s| s.pane);
        slots
    });
    let minimized_chips = computed(move || {
        let active_tab = shells.shown_tab();
        all_slots.with(|slots| {
            slots
                .iter()
                .filter(|s| s.tab == active_tab && s.floating.is_some_and(|f| f.minimized))
                .map(|s| {
                    let meta = pane_title_meta(host, shells, s);
                    MinimizedPaneChip {
                        id: SharedString::from(s.pane.tag()),
                        title: meta.prog,
                        status_dot: meta.status_dot,
                        restore_test_id: SharedString::from(format!("terminal-restore-float-{}", s.pane.0)),
                        close_test_id: SharedString::from(format!("terminal-minimized-close-{}", s.pane.0)),
                    }
                })
                .collect::<Vec<_>>()
        })
    });
    let dividers = move || shells.dividers();
    let has_gutter = move || {
        use_split_stage()
            || !dividers().is_empty()
            || all_slots.with(|slots| slots.iter().any(|s| s.floating.is_some()))
            || (!is_desktop() && shells.heads().len() > 1)
    };

    let on_restore_float: Rc<dyn Fn(SharedString)> = Rc::new(move |tag| {
        if let Some(pane) = PaneId::of_tag(tag.as_ref()) {
            shells.restore_floating(pane);
        }
    });
    let on_close_float: Rc<dyn Fn(SharedString)> = Rc::new(move |tag| {
        if let Some(pane) = PaneId::of_tag(tag.as_ref()) {
            shells.close_pane(pane);
        }
    });

    let tab_preview_target = computed({
        let preview_host = host_key.clone();
        move || tab_drag.target_for_host(preview_host.as_ref()).map(|t| t.preview())
    });
    let tab_ghost_label = computed({
        let ghost_host = host_key;
        move || tab_drag.active_label_for_host(ghost_host.as_ref())
    });

    let panes_stage = view()
        .absolute()
        .inset(px(0.0))
        .bind_translate_x(&translate_x)
        .test_id("terminal-split-stage")
        .child(each(
            move || mounted_slots.get(),
            |slot: &Slot| slot.pane,
            move |slot, _| {
                pane(
                    desk,
                    host,
                    stage,
                    shells,
                    slot,
                    all_slots,
                    draft_geometry,
                    room,
                    pane_drag,
                    tab_drag,
                    stage_drag,
                    autofocus_allowed,
                    modifiers,
                    uploading,
                    start,
                    on_quote.clone(),
                )
            },
        ))
        .child(each(
            dividers,
            |divider: &Divider| divider.path.clone(),
            move |divider, _| grip(shells, divider, split_draft, draft_geometry, room, stage_drag),
        ))
        .child(pane_drop_preview_overlay(
            move || pane_drag.target.with(|t| t.as_ref().map(DropTarget::preview)).or_else(|| tab_preview_target.get()),
            room,
            "terminal-drop-preview",
        ))
        .child(pane_drag_ghost_pill(
            move || pane_drag.session.with(|s| s.as_ref().map(|d| d.label.clone())),
            pane_drag.ghost_x,
            pane_drag.ghost_y,
            "terminal-drag-ghost",
        ))
        .child(pane_drag_ghost_pill(
            move || tab_ghost_label.get(),
            tab_drag.ghost_x,
            tab_drag.ghost_y,
            "terminal-drag-ghost",
        ));

    let hud_minimap = minimap;
    let minimap_overlay = (!is_desktop()).then(move || {
        let hud_vis = hud_minimap;
        let top_offset = move || {
            if use_split_stage() {
                SPLIT_GUTTER / 2.0 + pane_head_height() + 10.0
            } else if dock_tabs.with(|tabs| tabs.iter().any(|t| t.split_rects.len() > 1)) {
                40.0
            } else {
                10.0
            }
        };
        dynamic(move || {
            let right_offset = if use_split_stage() { SPLIT_GUTTER / 2.0 + 10.0 } else { 10.0 };
            untracked(|| {
                terminal_minimap_hud_at(
                    move || dock_tabs.get(),
                    move || shells.shown_tab(),
                    move || hud_vis.is_visible(),
                    top_offset,
                    right_offset,
                )
            })
        })
    });

    let bound_target_id = (!is_desktop()).then_some(shared_keys).flatten().map(|hub| {
        let paste_focused: Rc<dyn Fn(&str)> = Rc::new(move |text: &str| {
            modifiers.set(keys::Modifiers::default());
            shells.paste_to_focused(text);
        });
        let bar_paste: Rc<dyn Fn()> = {
            let paste_focused = paste_focused.clone();
            Rc::new(move || paste_clipboard(host, paste_focused.clone()))
        };
        let bar_upload_photo: Rc<dyn Fn()> = {
            let paste_focused = paste_focused.clone();
            Rc::new(move || {
                upload_and_insert(desk, host, TerminalUploadSource::Photos, uploading, paste_focused.clone())
            })
        };
        let bar_upload_files: Rc<dyn Fn()> = Rc::new(move || {
            upload_and_insert(desk, host, TerminalUploadSource::Files, uploading, paste_focused.clone())
        });
        hub.bind(
            panes_ref,
            keys::TerminalKeyTarget::new(
                move || {
                    let shown = shells.shown_tab();
                    let tab = titles
                        .with(|all| all.get(shown).cloned())
                        .unwrap_or_else(|| tr("app.screens_terminal.terminal"));
                    if desk.several() {
                        SharedString::from(format!("{} \u{00b7} {tab}", host.computer_name()))
                    } else {
                        tab
                    }
                },
                move |bytes| shells.send_to_focused(bytes),
                move || shells.focused_application_cursor(),
                move || !shells.focused_is_agent() && shells.focused_has_shell() && shells.is_visible(),
                move || shells.focus_front(),
            )
            .with_actions(keys::TerminalKeyActions {
                paste: bar_paste,
                upload_photo: bar_upload_photo,
                upload_files: bar_upload_files,
                can_upload: Rc::new(|| true),
                uploading: Rc::new(move || uploading.get()),
            }),
        )
    });

    effect(move || {
        let _ = shells.focused_pane();
        let _ = shells.is_visible();
        if let (Some(hub), Some(id)) = (shared_keys, bound_target_id) {
            hub.clear_modifiers_if_active(id);
        } else if shared_keys.is_none() {
            modifiers.set(keys::Modifiers::default());
        }
    });

    let panes_area = view()
        .element_ref(&panes_ref)
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .overflow_hidden()
        .style_when(has_gutter, |s| s.bg(|| theme().muted.opacity(0.45)))
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(panes_stage)
        .child(minimap_overlay);

    let panes_area = if !is_desktop() {
        let start_map = minimap;
        let end_map = minimap;
        let pan_started_on_start = pan_started.clone();
        let pan_started_on_end = pan_started;
        panes_area
            .test_id("terminal-pager")
            .pan_values(Some(&drag_x), None)
            .pan_activation(PanActivation::default().active_offset_x(px(18.0)).fail_offset_y(px(12.0)))
            .pan_enabled(move || !stage_drag.active() && shells.heads().len() > 1)
            .on_pan_start(move |event: &PanEvent| {
                // Leave the leading edge to Stage's native back-swipe gesture.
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
                let width = room.get_untracked().width.0.max(240.0);
                let stride = pager_page_stride(width);
                let shown = shells.shown_tab();
                let count = shells.heads().len();
                let target = if event.origin.x.0 <= 24.0 {
                    None
                } else if dx < 0.0
                    && shown + 1 < count
                    && swipe_committed(event.cancelled, -dx, -event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
                {
                    Some((shown + 1, -stride))
                } else if dx > 0.0
                    && shown > 0
                    && swipe_committed(event.cancelled, dx, event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
                {
                    Some((shown - 1, stride))
                } else {
                    None
                };

                if let Some((next_tab, dest_x)) = target {
                    let remaining = dx - dest_x;
                    let keep_focus = panes_focused.get_untracked();
                    let animate = !reduce_motion() && remaining.abs() > 1.0;
                    batch(|| {
                        has_prev.set(if next_tab > 0 { 1.0 } else { 0.0 });
                        has_next.set(if next_tab + 1 < count { 1.0 } else { 0.0 });
                        keep_spring.set(animate);
                        autofocus_allowed.set(keep_focus);
                        shells.show_tab_with_focus(next_tab, keep_focus);
                        drag_x.set(if animate { remaining } else { 0.0 });
                        end_map.set_dragging(false);
                        if animate {
                            let _ = drag_x.spring(0.0, pager_spring(event.velocity_x));
                        }
                    });
                } else if reduce_motion() || dx.abs() <= 1.0 {
                    drag_x.set(0.0);
                    end_map.set_dragging(false);
                } else {
                    let overscrolled = (dx > 0.0 && shown == 0) || (dx < 0.0 && shown + 1 >= count);
                    if overscrolled && dx.abs() > PAGER_EDGE_CLAMP {
                        drag_x.set(dx.clamp(-PAGER_EDGE_CLAMP, PAGER_EDGE_CLAMP));
                    }
                    end_map.set_dragging(false);
                    let _ = drag_x.spring(0.0, swipe_spring(event.velocity_x));
                }
            })
    } else {
        panes_area
    };

    let mobile_dock = (!is_desktop()).then(move || {
        let peek_map = stored(minimap);
        let on_select = move |index| {
            let keep_focus = panes_focused.get_untracked();
            batch(|| {
                autofocus_allowed.set(keep_focus);
                shells.show_tab_with_focus(index, keep_focus);
            });
        };
        let on_active = move |_| peek_map.with(|m| m.pulse());
        let on_add = move || {
            if shells.can_open_shell() {
                shells.new_tab(start());
            }
        };
        dynamic(move || {
            if !shells.can_open_shell() && !shells.focused_has_shell() {
                return None;
            }
            if panes() {
                let multiple = dock_tabs.with(Vec::len) > 1;
                let typing = keys::soft_keyboard_visible();
                (multiple && !typing).then(|| {
                    terminal_tab_switcher(
                        move || dock_tabs.get(),
                        move || shells.shown_tab(),
                        "app.screens_terminal.shells",
                        on_select,
                        on_active,
                    )
                })
            } else {
                Some(terminal_tab_dock(
                    move || dock_tabs.get(),
                    move || shells.shown_tab(),
                    || false,
                    "app.screens_terminal.shells",
                    "app.screens_terminal.new_shell",
                    "terminal-tab-add",
                    on_select,
                    on_active,
                    on_add,
                ))
            }
        })
    });
    let minimized_bar = pane_minimized_floating_bar(
        NavZone::Stage,
        "terminal-minimized-floating-bar",
        minimized_chips,
        on_restore_float,
        on_close_float,
    );
    let mobile_keys = (!is_desktop() && shared_keys.is_none()).then(|| {
        when(move || !shells.focused_is_agent() && shells.focused_has_shell(), move || keys::bar(shells, modifiers))
    });
    // Programs choose their colours for a plain ground, so no picture shows through.
    let ground = view().flex_1().min_h(px(0.0)).bg(crate::ui::paint::BACKGROUND);
    ground.child(panes_area).child(minimized_bar).child(mobile_dock).child(mobile_keys)
}
