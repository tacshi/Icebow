//! What the person did to a Rex layout that its server has not answered yet, shown at once over the
//! layout it last sent, until the server says the same or the wait is over.

use super::edits::{
    apply_add_pane_to_host, apply_close_pane_to_host, apply_close_window_to_host, apply_float_pane_to_window,
    apply_move_pane_to_window, apply_set_layer_state_to_window, break_pane, is_merged, layout_contains,
    layout_is_adjacent, layout_pair_indices, layout_resize_split, layout_split_ratio, layout_swap_blocks, merge_window,
    rebuild_window_block_ids,
};
use icebow_proto::{Call, RexAddMode, RexListSnapshot, RexSplitDirection, RexSplitSide, RexWindowInfo};

pub(super) const PENDING_REX_OP_TTL_MS: f64 = 1500.0;

const PENDING_ADD_INTENT_TTL_MS: f64 = 10_000.0;

fn bounds_close(a: [f32; 4], b: [f32; 4]) -> bool {
    (0..4).all(|i| (a[i] - b[i]).abs() <= 1e-3)
}

fn ratio_close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-3
}

pub(super) fn same_host_key(a: &str, b: &str) -> bool {
    a == b || a.eq_ignore_ascii_case(b)
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::host) enum PendingRexOp {
    ResizeSplit {
        before_block: String,
        after_block: String,
        direction: RexSplitDirection,
        ratio: f32,
    },
    MovePane {
        block: String,
        anchor_block: String,
        direction: RexSplitDirection,
        side: RexSplitSide,
    },
    SwapPanes {
        block: String,
        other_block: String,
        expected_indices: (usize, usize),
    },
    ZoomPane {
        block: String,
        zoomed: Option<String>,
    },
    FloatPane {
        block: String,
        bounds: [f32; 4],
        minimized: bool,
        dirty_bounds: bool,
        dirty_minimized: Option<(bool, bool)>,
        dirty_raised: bool,
    },
    ResizeLayer {
        layer_id: String,
        bounds: [f32; 4],
    },
    RaiseLayer {
        layer_id: String,
    },
    SetLayerState {
        layer_id: String,
        minimized: bool,
        focus: bool,
    },
    /// All panes of `source` moved into a split beside `anchor_block`.
    MergeWindow {
        source: RexWindowInfo,
        anchor_block: String,
        direction: RexSplitDirection,
        side: RexSplitSide,
    },
    /// `block` moved out of its split into a window of its own.
    BreakPane {
        block: String,
    },
    ClosePane {
        block: String,
    },
    CloseWindow {
        window_id: String,
    },
    AddPane {
        block_id: String,
        block_label: String,
        anchor_block: Option<String>,
        cwd: Option<String>,
        mode: RexAddMode,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::host) struct PendingAddIntent {
    pub(in crate::host) id: u64,
    pub(in crate::host) host: String,
    pub(in crate::host) session: String,
    pub(in crate::host) anchor_block: Option<String>,
    pub(in crate::host) cwd: Option<String>,
    pub(in crate::host) mode: RexAddMode,
    pub(in crate::host) at_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::host) struct PendingRexEntry {
    pub(in crate::host) id: u64,
    pub(in crate::host) host: String,
    pub(in crate::host) session: String,
    pub(in crate::host) at_ms: f64,
    pub(in crate::host) op: PendingRexOp,
}

#[derive(Debug, Default)]
pub(in crate::host) struct PendingRexQueue {
    entries: Vec<PendingRexEntry>,
    pending_adds: Vec<PendingAddIntent>,
    next_id: u64,
}

impl PendingRexQueue {
    pub(in crate::host) fn push(&mut self, host: String, session: String, now_ms: f64, op: PendingRexOp) -> u64 {
        self.entries.retain(|existing| {
            if !same_host_key(&existing.host, &host) || existing.session != session {
                return true;
            }
            match (&existing.op, &op) {
                (
                    PendingRexOp::ResizeSplit { before_block: eb, after_block: ea, direction: ed, .. },
                    PendingRexOp::ResizeSplit { before_block: nb, after_block: na, direction: nd, .. },
                ) => !(eb == nb && ea == na && ed == nd),
                (PendingRexOp::ResizeLayer { layer_id: el, .. }, PendingRexOp::ResizeLayer { layer_id: nl, .. }) => {
                    el != nl
                }
                (PendingRexOp::RaiseLayer { layer_id: el }, PendingRexOp::RaiseLayer { layer_id: nl }) => el != nl,
                (
                    PendingRexOp::SetLayerState { layer_id: el, .. },
                    PendingRexOp::SetLayerState { layer_id: nl, .. },
                ) => el != nl,
                (PendingRexOp::ZoomPane { .. }, PendingRexOp::ZoomPane { .. }) => false,
                (PendingRexOp::FloatPane { block: eb, .. }, PendingRexOp::FloatPane { block: nb, .. }) => eb != nb,
                (PendingRexOp::FloatPane { block: eb, .. }, PendingRexOp::MovePane { block: nb, .. }) => eb != nb,
                (
                    PendingRexOp::ResizeSplit { .. },
                    PendingRexOp::MovePane { .. }
                    | PendingRexOp::SwapPanes { .. }
                    | PendingRexOp::MergeWindow { .. }
                    | PendingRexOp::BreakPane { .. },
                ) => false,
                (earlier, PendingRexOp::BreakPane { block }) => !op_places_block(earlier, block),
                (earlier, PendingRexOp::MergeWindow { source, .. }) => {
                    !source.block_ids.iter().any(|block| op_places_block(earlier, block))
                }
                (existing_op, PendingRexOp::ClosePane { block }) => !op_references_block(existing_op, block),
                _ => true,
            }
        });
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        self.entries.push(PendingRexEntry { id, host, session, at_ms: now_ms, op });
        id
    }

    pub(in crate::host) fn remove(&mut self, id: u64) {
        self.entries.retain(|e| e.id != id);
    }

    pub(in crate::host) fn push_add_intent(
        &mut self,
        host: String,
        session: String,
        anchor_block: Option<String>,
        cwd: Option<String>,
        mode: RexAddMode,
        now_ms: f64,
    ) -> u64 {
        self.pending_adds.retain(|item| now_ms - item.at_ms <= PENDING_ADD_INTENT_TTL_MS);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        self.pending_adds.push(PendingAddIntent { id, host, session, anchor_block, cwd, mode, at_ms: now_ms });
        id
    }

    pub(in crate::host) fn remove_add_intent(&mut self, id: u64) {
        self.pending_adds.retain(|item| item.id != id);
    }

    pub(in crate::host) fn take_add_intent(
        &mut self,
        host_id: &str,
        host_label: &str,
        session: &str,
        now_ms: f64,
    ) -> Option<PendingAddIntent> {
        self.pending_adds.retain(|item| now_ms - item.at_ms <= PENDING_ADD_INTENT_TTL_MS);
        let pos = self.pending_adds.iter().position(|item| {
            item.session == session
                && ((!host_id.is_empty() && same_host_key(&item.host, host_id))
                    || (!host_label.is_empty() && same_host_key(&item.host, host_label)))
        })?;
        Some(self.pending_adds.remove(pos))
    }

    pub(in crate::host) fn remove_add_intents_for(&mut self, host: &str, session: &str) {
        self.pending_adds.retain(|item| !(item.session == session && same_host_key(&item.host, host)));
    }

    #[cfg(test)]
    pub(in crate::host) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(in crate::host) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(in crate::host) fn update_pending_float_bounds(
        &mut self,
        host: &str,
        session: &str,
        block: &str,
        bounds: [f32; 4],
        now_ms: f64,
    ) -> bool {
        for entry in self.entries.iter_mut().rev() {
            if same_host_key(&entry.host, host)
                && entry.session == session
                && let PendingRexOp::FloatPane { block: b, bounds: cur, dirty_bounds, .. } = &mut entry.op
                && b == block
            {
                *cur = bounds;
                *dirty_bounds = true;
                entry.at_ms = now_ms;
                return true;
            }
        }
        false
    }

    pub(in crate::host) fn update_pending_float_state(
        &mut self,
        host: &str,
        session: &str,
        block: &str,
        minimized: bool,
        focus: bool,
        now_ms: f64,
    ) -> bool {
        for entry in self.entries.iter_mut().rev() {
            if same_host_key(&entry.host, host)
                && entry.session == session
                && let PendingRexOp::FloatPane { block: b, minimized: cur, dirty_minimized, .. } = &mut entry.op
                && b == block
            {
                *cur = minimized;
                *dirty_minimized = Some((minimized, focus));
                entry.at_ms = now_ms;
                return true;
            }
        }
        false
    }

    pub(in crate::host) fn update_pending_float_raised(
        &mut self,
        host: &str,
        session: &str,
        block: &str,
        now_ms: f64,
    ) -> bool {
        for entry in self.entries.iter_mut().rev() {
            if same_host_key(&entry.host, host)
                && entry.session == session
                && let PendingRexOp::FloatPane { block: b, dirty_raised, .. } = &mut entry.op
                && b == block
            {
                *dirty_raised = true;
                entry.at_ms = now_ms;
                return true;
            }
        }
        false
    }

    /// Reconciles an incoming server `RexListSnapshot` against in-flight optimistic layout/layer
    /// operations, replaying still-pending operations onto stale snapshots and dropping confirmed
    /// or expired entries. Returns any follow-up RPCs needed to flush edits made to a freshly
    /// floated pane once the server assigns its real `layer_id`.
    pub(in crate::host) fn reconcile(&mut self, list: &mut RexListSnapshot, now_ms: f64) -> Vec<Call> {
        self.entries.retain(|e| now_ms - e.at_ms <= PENDING_REX_OP_TTL_MS);
        if self.entries.is_empty() {
            return Vec::new();
        }
        let prior = std::mem::take(&mut self.entries);
        let mut kept = Vec::with_capacity(prior.len());
        let mut follow_ups = Vec::new();

        for entry in prior {
            let Some(h) =
                list.hosts.iter_mut().find(|h| h.id == entry.host || h.label.eq_ignore_ascii_case(&entry.host))
            else {
                continue;
            };
            let Some(s_idx) = h.sessions.iter().position(|s| s.session_id == entry.session) else {
                continue;
            };

            match &entry.op {
                PendingRexOp::ResizeSplit { before_block, after_block, direction, ratio } => {
                    let s = &mut h.sessions[s_idx];
                    let mut keep = false;
                    for win in &mut s.windows {
                        if let Some(ref mut layout) = win.layout
                            && let Some(actual) = layout_split_ratio(layout, before_block, after_block, *direction)
                        {
                            if !ratio_close(actual, *ratio) {
                                layout_resize_split(layout, before_block, after_block, *direction, *ratio);
                                keep = true;
                            }
                            break;
                        }
                    }
                    if keep {
                        kept.push(entry);
                    }
                }
                PendingRexOp::ResizeLayer { layer_id, bounds } => {
                    let s = &mut h.sessions[s_idx];
                    let mut keep = false;
                    for win in &mut s.windows {
                        if let Some(layer) = win.floating_layers.iter_mut().find(|l| l.layer_id == *layer_id) {
                            if !bounds_close(layer.bounds, *bounds) {
                                layer.bounds = *bounds;
                                keep = true;
                            }
                            break;
                        }
                    }
                    if keep {
                        kept.push(entry);
                    }
                }
                PendingRexOp::RaiseLayer { layer_id } => {
                    let s = &mut h.sessions[s_idx];
                    let mut keep = false;
                    for win in &mut s.windows {
                        if let Some(pos) = win.floating_layers.iter().position(|l| l.layer_id == *layer_id) {
                            if pos + 1 < win.floating_layers.len() {
                                let layer = win.floating_layers.remove(pos);
                                win.floating_layers.push(layer);
                                keep = true;
                            }
                            break;
                        }
                    }
                    if keep {
                        kept.push(entry);
                    }
                }
                PendingRexOp::SetLayerState { layer_id, minimized, focus } => {
                    let s = &mut h.sessions[s_idx];
                    let mut keep = false;
                    for win in &mut s.windows {
                        if let Some(pos) = win.floating_layers.iter().position(|l| l.layer_id == *layer_id) {
                            let already_top = pos + 1 == win.floating_layers.len();
                            let matches = win.floating_layers[pos].minimized == *minimized
                                && (!(!*minimized && *focus) || already_top);
                            if !matches {
                                apply_set_layer_state_to_window(win, layer_id, *minimized, *focus);
                                keep = true;
                            }
                            break;
                        }
                    }
                    if keep {
                        kept.push(entry);
                    }
                }
                PendingRexOp::ZoomPane { block, zoomed } => {
                    let s = &mut h.sessions[s_idx];
                    if let Some(win) = s.windows.iter_mut().find(|w| w.block_ids.iter().any(|b| b == block))
                        && win.zoomed_block_id != *zoomed
                    {
                        win.zoomed_block_id = zoomed.clone();
                        win.focused_block_id = Some(block.clone());
                        s.active_window_id = Some(win.window_id.clone());
                        kept.push(entry);
                    }
                }
                PendingRexOp::FloatPane { block, bounds, minimized, dirty_bounds, dirty_minimized, dirty_raised } => {
                    let s = &mut h.sessions[s_idx];
                    let mut confirmed_layer_id: Option<String> = None;
                    for win in &mut s.windows {
                        if let Some(pos) =
                            win.floating_layers.iter().position(|l| l.block_ids.iter().any(|b| b == block))
                        {
                            let real_layer_id = win.floating_layers[pos].layer_id.clone();
                            confirmed_layer_id = Some(real_layer_id.clone());
                            if *dirty_bounds && !bounds_close(win.floating_layers[pos].bounds, *bounds) {
                                win.floating_layers[pos].bounds = *bounds;
                                self.next_id = self.next_id.wrapping_add(1).max(1);
                                kept.push(PendingRexEntry {
                                    id: self.next_id,
                                    host: entry.host.clone(),
                                    session: entry.session.clone(),
                                    at_ms: now_ms,
                                    op: PendingRexOp::ResizeLayer { layer_id: real_layer_id.clone(), bounds: *bounds },
                                });
                                follow_ups.push(Call::RexResizeLayer {
                                    host: entry.host.clone(),
                                    session: entry.session.clone(),
                                    layer_id: real_layer_id.clone(),
                                    bounds: *bounds,
                                });
                            }
                            if let Some((min, focus)) = *dirty_minimized {
                                let already_top = pos + 1 == win.floating_layers.len();
                                let matches =
                                    win.floating_layers[pos].minimized == min && (!(!min && focus) || already_top);
                                if !matches {
                                    apply_set_layer_state_to_window(win, &real_layer_id, min, focus);
                                    self.next_id = self.next_id.wrapping_add(1).max(1);
                                    kept.push(PendingRexEntry {
                                        id: self.next_id,
                                        host: entry.host.clone(),
                                        session: entry.session.clone(),
                                        at_ms: now_ms,
                                        op: PendingRexOp::SetLayerState {
                                            layer_id: real_layer_id.clone(),
                                            minimized: min,
                                            focus,
                                        },
                                    });
                                    follow_ups.push(Call::RexSetLayerState {
                                        host: entry.host.clone(),
                                        session: entry.session.clone(),
                                        layer_id: real_layer_id.clone(),
                                        minimized: min,
                                        focus,
                                    });
                                }
                            }
                            if *dirty_raised
                                && let Some(cur_pos) =
                                    win.floating_layers.iter().position(|l| l.layer_id == real_layer_id)
                                && cur_pos + 1 < win.floating_layers.len()
                            {
                                let layer = win.floating_layers.remove(cur_pos);
                                win.floating_layers.push(layer);
                                self.next_id = self.next_id.wrapping_add(1).max(1);
                                kept.push(PendingRexEntry {
                                    id: self.next_id,
                                    host: entry.host.clone(),
                                    session: entry.session.clone(),
                                    at_ms: now_ms,
                                    op: PendingRexOp::RaiseLayer { layer_id: real_layer_id.clone() },
                                });
                                follow_ups.push(Call::RexRaiseLayer {
                                    host: entry.host.clone(),
                                    session: entry.session.clone(),
                                    layer_id: real_layer_id,
                                });
                            }
                            break;
                        }
                    }
                    if confirmed_layer_id.is_none() {
                        let mut replayed = false;
                        for win in &mut s.windows {
                            if apply_float_pane_to_window(win, block, *bounds, *minimized) {
                                s.active_window_id = Some(win.window_id.clone());
                                replayed = true;
                                break;
                            }
                        }
                        if replayed {
                            kept.push(entry);
                        }
                    }
                }
                PendingRexOp::MovePane { block, anchor_block, direction, side } => {
                    let s = &mut h.sessions[s_idx];
                    let mut keep = false;
                    for win in &mut s.windows {
                        let has_anchor = win.layout.as_ref().is_some_and(|l| layout_contains(l, anchor_block));
                        let is_tiled = win.layout.as_ref().is_some_and(|l| layout_contains(l, block));
                        let is_floating = win.floating_layers.iter().any(|l| l.block_ids.iter().any(|b| b == block));
                        if has_anchor && (is_tiled || is_floating) {
                            let confirmed = !is_floating
                                && win
                                    .layout
                                    .as_ref()
                                    .is_some_and(|l| layout_is_adjacent(l, block, anchor_block, *direction, *side));
                            if !confirmed && apply_move_pane_to_window(win, block, anchor_block, *direction, *side) {
                                keep = true;
                            }
                            break;
                        }
                    }
                    if keep {
                        kept.push(entry);
                    }
                }
                PendingRexOp::SwapPanes { block, other_block, expected_indices } => {
                    let s = &mut h.sessions[s_idx];
                    let mut keep = false;
                    for win in &mut s.windows {
                        if let Some(ref mut layout) = win.layout
                            && let Some(actual) = layout_pair_indices(layout, block, other_block)
                        {
                            if actual == (expected_indices.1, expected_indices.0) {
                                layout_swap_blocks(layout, block, other_block);
                                rebuild_window_block_ids(win);
                                keep = true;
                            }
                            break;
                        }
                    }
                    if keep {
                        kept.push(entry);
                    }
                }
                PendingRexOp::MergeWindow { source, anchor_block, direction, side } => {
                    let s = &mut h.sessions[s_idx];
                    if !is_merged(s, source, anchor_block) && merge_window(s, source, anchor_block, *direction, *side) {
                        kept.push(entry);
                    }
                }
                PendingRexOp::BreakPane { block } => {
                    if break_pane(&mut h.sessions[s_idx], block) {
                        kept.push(entry);
                    }
                }
                PendingRexOp::ClosePane { block } => {
                    let still_present = h.sessions[s_idx].blocks.iter().any(|b| b.block_id == *block)
                        || h.sessions[s_idx].windows.iter().any(|w| w.block_ids.iter().any(|b| b == block));
                    if still_present {
                        apply_close_pane_to_host(h, &entry.session, block);
                        kept.push(entry);
                    }
                }
                PendingRexOp::CloseWindow { window_id } => {
                    let still_present = h.sessions[s_idx].windows.iter().any(|w| w.window_id == *window_id);
                    if still_present {
                        apply_close_window_to_host(h, &entry.session, window_id);
                        kept.push(entry);
                    }
                }
                PendingRexOp::AddPane { block_id, block_label, anchor_block, cwd, mode } => {
                    // Confirm on `windows` layout (not `blocks`), because the daemon fetches
                    // `blocks` and `windows` in separate calls and a partial snapshot may list the
                    // new block while still carrying the old unsplit window tree. Fall back to
                    // `blocks` only for legacy servers that report no `windows` at all.
                    let in_windows = h.sessions[s_idx].windows.iter().any(|w| {
                        w.block_ids.iter().any(|b| b == block_id)
                            || w.layout.as_ref().is_some_and(|l| layout_contains(l, block_id))
                            || w.floating_layers.iter().any(|fl| fl.block_ids.iter().any(|b| b == block_id))
                    });
                    let confirmed = if h.sessions[s_idx].windows.is_empty() {
                        h.sessions[s_idx].blocks.iter().any(|b| b.block_id == *block_id)
                    } else {
                        in_windows
                    };
                    if !confirmed {
                        apply_add_pane_to_host(
                            h,
                            &entry.session,
                            block_id,
                            block_label,
                            anchor_block.as_deref(),
                            cwd.as_deref(),
                            *mode,
                        );
                        kept.push(entry);
                    }
                }
            }
        }

        self.entries = kept;
        follow_ups
    }
}

fn op_references_block(op: &PendingRexOp, block: &str) -> bool {
    match op {
        PendingRexOp::ResizeSplit { before_block, after_block, .. } => before_block == block || after_block == block,
        PendingRexOp::MovePane { block: b, anchor_block, .. } => b == block || anchor_block == block,
        PendingRexOp::SwapPanes { block: a, other_block: b, .. } => a == block || b == block,
        PendingRexOp::ZoomPane { block: b, .. } | PendingRexOp::FloatPane { block: b, .. } => b == block,
        PendingRexOp::MergeWindow { source, anchor_block, .. } => {
            anchor_block == block || source.block_ids.iter().any(|b| b == block)
        }
        PendingRexOp::ClosePane { block: b }
        | PendingRexOp::BreakPane { block: b }
        | PendingRexOp::AddPane { block_id: b, .. } => b == block,
        PendingRexOp::ResizeLayer { .. }
        | PendingRexOp::RaiseLayer { .. }
        | PendingRexOp::SetLayerState { .. }
        | PendingRexOp::CloseWindow { .. } => false,
    }
}

/// Whether `op` decided which window or layer `block` stands in, which a later move overrules.
fn op_places_block(op: &PendingRexOp, block: &str) -> bool {
    match op {
        PendingRexOp::MovePane { block: b, .. }
        | PendingRexOp::FloatPane { block: b, .. }
        | PendingRexOp::BreakPane { block: b } => b == block,
        PendingRexOp::MergeWindow { source, .. } => source.block_ids.iter().any(|b| b == block),
        _ => false,
    }
}
