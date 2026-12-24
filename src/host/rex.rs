use crate::i18n::{tr, tr_string};
use icebow_proto::{
    Bytes, Call, RexAddMode, RexFloatingLayerInfo, RexHostDetail, RexLayoutNode, RexListSnapshot, RexSessionInfo,
    RexSplitDirection, RexSplitSide, RexWindowInfo,
};
use nsh_core::{platform::Lifecycle, prelude::*, time::unix_ms};

use super::{Host, RexCache, rex_feed};

mod regroup;

const PENDING_REX_OP_TTL_MS: f64 = 1500.0;
const PENDING_ADD_INTENT_TTL_MS: f64 = 10_000.0;
const PENDING_FLOAT_PREFIX: &str = "pending-float-";
const PENDING_WIN_PREFIX: &str = "pending-win-";

fn pending_float_layer_id(block: &str) -> String {
    format!("{PENDING_FLOAT_PREFIX}{block}")
}

fn pending_float_block(layer_id: &str) -> Option<&str> {
    layer_id.strip_prefix(PENDING_FLOAT_PREFIX)
}

fn pending_window_id(block: &str) -> String {
    format!("{PENDING_WIN_PREFIX}{block}")
}

fn pending_window_block(window_id: &str) -> Option<&str> {
    window_id.strip_prefix(PENDING_WIN_PREFIX)
}

fn bounds_close(a: [f32; 4], b: [f32; 4]) -> bool {
    (0..4).all(|i| (a[i] - b[i]).abs() <= 1e-3)
}

fn ratio_close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-3
}

fn same_host_key(a: &str, b: &str) -> bool {
    a == b || a.eq_ignore_ascii_case(b)
}

fn magic_dns_suffix_from_settings(settings: &icebow_proto::HostSettings) -> Option<String> {
    let from_dns = |dns: Option<&str>| {
        dns.and_then(|d| {
            let trimmed = d.trim().trim_end_matches('.');
            trimmed.split_once('.').map(|(_, suffix)| suffix.to_ascii_lowercase()).filter(|s| !s.is_empty())
        })
    };
    if let Some(emb) = settings.tailscale.embedded.as_ref() {
        if let Some(suffix) = from_dns(emb.dns_name.as_deref()) {
            return Some(suffix);
        }
        if let Some(tailnet) = emb
            .tailnet_name
            .as_deref()
            .map(|s| s.trim().trim_matches('.').to_ascii_lowercase())
            .filter(|s| s.contains('.'))
        {
            return Some(tailnet);
        }
    }
    from_dns(settings.tailscale.dns_name.as_deref())
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum PendingRexOp {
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
struct PendingAddIntent {
    id: u64,
    host: String,
    session: String,
    anchor_block: Option<String>,
    cwd: Option<String>,
    mode: RexAddMode,
    at_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct PendingRexEntry {
    pub(super) id: u64,
    pub(super) host: String,
    pub(super) session: String,
    pub(super) at_ms: f64,
    pub(super) op: PendingRexOp,
}

#[derive(Debug, Default)]
pub(super) struct PendingRexQueue {
    entries: Vec<PendingRexEntry>,
    pending_adds: Vec<PendingAddIntent>,
    next_id: u64,
}

impl PendingRexQueue {
    pub(super) fn push(&mut self, host: String, session: String, now_ms: f64, op: PendingRexOp) -> u64 {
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

    pub(super) fn remove(&mut self, id: u64) {
        self.entries.retain(|e| e.id != id);
    }

    pub(super) fn push_add_intent(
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

    pub(super) fn remove_add_intent(&mut self, id: u64) {
        self.pending_adds.retain(|item| item.id != id);
    }

    fn take_add_intent(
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

    pub(super) fn clear_add_intents(&mut self) {
        self.pending_adds.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn update_pending_float_bounds(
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

    pub(super) fn update_pending_float_state(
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

    pub(super) fn update_pending_float_raised(&mut self, host: &str, session: &str, block: &str, now_ms: f64) -> bool {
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
    pub(super) fn reconcile(&mut self, list: &mut RexListSnapshot, now_ms: f64) -> Vec<Call> {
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
                    if !regroup::is_merged(s, source, anchor_block)
                        && regroup::merge_window(s, source, anchor_block, *direction, *side)
                    {
                        kept.push(entry);
                    }
                }
                PendingRexOp::BreakPane { block } => {
                    if regroup::break_pane(&mut h.sessions[s_idx], block) {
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

fn layout_contains(node: &RexLayoutNode, block_id: &str) -> bool {
    match node {
        RexLayoutNode::Block { block_id: id } => id == block_id,
        RexLayoutNode::Split { before, after, .. } => {
            layout_contains(before, block_id) || layout_contains(after, block_id)
        }
    }
}

fn layout_split_ratio(
    node: &RexLayoutNode,
    before_block: &str,
    after_block: &str,
    direction: RexSplitDirection,
) -> Option<f32> {
    let RexLayoutNode::Split { direction: dir, ratio, before, after, .. } = node else {
        return None;
    };
    if let Some(found) = layout_split_ratio(before, before_block, after_block, direction)
        .or_else(|| layout_split_ratio(after, before_block, after_block, direction))
    {
        return Some(found);
    }
    if *dir == direction && layout_contains(before, before_block) && layout_contains(after, after_block) {
        return Some(*ratio);
    }
    None
}

fn layout_is_adjacent(
    node: &RexLayoutNode,
    block: &str,
    anchor_block: &str,
    direction: RexSplitDirection,
    side: RexSplitSide,
) -> bool {
    match node {
        RexLayoutNode::Block { .. } => false,
        RexLayoutNode::Split { direction: dir, before, after, .. } => {
            if *dir == direction {
                let direct_match = match side {
                    RexSplitSide::Before => {
                        matches!(before.as_ref(), RexLayoutNode::Block { block_id } if block_id == block)
                            && matches!(after.as_ref(), RexLayoutNode::Block { block_id } if block_id == anchor_block)
                    }
                    RexSplitSide::After => {
                        matches!(before.as_ref(), RexLayoutNode::Block { block_id } if block_id == anchor_block)
                            && matches!(after.as_ref(), RexLayoutNode::Block { block_id } if block_id == block)
                    }
                };
                if direct_match {
                    return true;
                }
            }
            layout_is_adjacent(before, block, anchor_block, direction, side)
                || layout_is_adjacent(after, block, anchor_block, direction, side)
        }
    }
}

fn layout_pair_indices(node: &RexLayoutNode, block: &str, other_block: &str) -> Option<(usize, usize)> {
    let mut leaves = Vec::new();
    layout_collect_blocks(node, &mut leaves);
    let idx_a = leaves.iter().position(|id| id == block)?;
    let idx_b = leaves.iter().position(|id| id == other_block)?;
    Some((idx_a, idx_b))
}

fn apply_move_pane_to_window(
    win: &mut RexWindowInfo,
    block: &str,
    anchor_block: &str,
    direction: RexSplitDirection,
    side: RexSplitSide,
) -> bool {
    let was_floating = win.floating_layers.iter().any(|l| l.block_ids.iter().any(|b| b == block));
    let Some(layout) = win.layout.take() else { return false };
    if layout_contains(&layout, block) && layout_contains(&layout, anchor_block) {
        win.layout = layout_move_block(layout, block, anchor_block, direction, side);
        rebuild_window_block_ids(win);
        true
    } else if was_floating && layout_contains(&layout, anchor_block) {
        for layer in &mut win.floating_layers {
            if let Some(fl) = layer.layout.take() {
                layer.layout = layout_remove_block(fl, block);
            }
            layer.block_ids.retain(|b| b != block);
        }
        win.floating_layers.retain(|l| !l.block_ids.is_empty());
        win.layout = Some(layout_insert_beside(layout, anchor_block, &layout_leaf(block), direction, side));
        win.focused_block_id = Some(block.to_owned());
        rebuild_window_block_ids(win);
        true
    } else {
        win.layout = Some(layout);
        false
    }
}

fn apply_float_pane_to_window(win: &mut RexWindowInfo, block: &str, bounds: [f32; 4], minimized: bool) -> bool {
    let Some(layout) = win.layout.take() else { return false };
    if layout_contains(&layout, block) {
        let mut tiled_ids = Vec::new();
        layout_collect_blocks(&layout, &mut tiled_ids);
        if tiled_ids.len() <= 1 {
            win.layout = Some(layout);
            return false;
        }
        win.layout = layout_remove_block(layout, block);
        if win.zoomed_block_id.as_deref() == Some(block) {
            win.zoomed_block_id = None;
        }
        win.floating_layers.push(RexFloatingLayerInfo {
            layer_id: pending_float_layer_id(block),
            bounds,
            minimized,
            layout: Some(RexLayoutNode::Block { block_id: block.to_owned() }),
            block_ids: vec![block.to_owned()],
        });
        if !minimized {
            win.focused_block_id = Some(block.to_owned());
        } else {
            let mut tiled = Vec::new();
            if let Some(ref remaining) = win.layout {
                layout_collect_blocks(remaining, &mut tiled);
            }
            win.focused_block_id = tiled.into_iter().next();
        }
        rebuild_window_block_ids(win);
        true
    } else {
        win.layout = Some(layout);
        false
    }
}

fn apply_set_layer_state_to_window(win: &mut RexWindowInfo, layer_id: &str, minimized: bool, focus: bool) -> bool {
    let Some(pos) = win.floating_layers.iter().position(|l| l.layer_id == layer_id) else {
        return false;
    };
    win.floating_layers[pos].minimized = minimized;
    if !minimized && focus {
        let layer = win.floating_layers.remove(pos);
        if let Some(first_block) = layer.block_ids.first().cloned() {
            win.focused_block_id = Some(first_block);
        }
        win.floating_layers.push(layer);
    } else if minimized {
        let hid_focused =
            win.focused_block_id.as_deref().is_some_and(|f| win.floating_layers[pos].block_ids.iter().any(|b| b == f));
        if hid_focused {
            let mut tiled = Vec::new();
            if let Some(ref layout) = win.layout {
                layout_collect_blocks(layout, &mut tiled);
            }
            win.focused_block_id = tiled.into_iter().next();
        }
    }
    true
}

fn apply_add_pane_to_host(
    h: &mut RexHostDetail,
    session: &str,
    block_id: &str,
    block_label: &str,
    anchor_block: Option<&str>,
    cwd: Option<&str>,
    mode: RexAddMode,
) -> bool {
    let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session) else {
        return false;
    };
    if !s.blocks.iter().any(|b| b.block_id == block_id) {
        s.blocks.push(icebow_proto::RexBlockInfo {
            block_id: block_id.to_owned(),
            label: block_label.to_owned(),
            creator_name: "com.superlogical.terminal".to_owned(),
            pwd: cwd.map(ToOwned::to_owned),
            program_state: Some("idle".to_owned()),
            ..icebow_proto::RexBlockInfo::default()
        });
    }
    if s.windows.iter().any(|w| w.block_ids.iter().any(|b| b == block_id)) {
        return true;
    }
    let split_dir = match mode {
        RexAddMode::SplitRight => Some(RexSplitDirection::Horizontal),
        RexAddMode::SplitDown => Some(RexSplitDirection::Vertical),
        RexAddMode::Window => None,
    };
    if let Some(direction) = split_dir {
        let win_idx = anchor_block
            .and_then(|anchor| {
                s.windows.iter().position(|w| w.layout.as_ref().is_some_and(|l| layout_contains(l, anchor)))
            })
            .or_else(|| {
                let active = s.active_window_id.as_deref();
                s.windows.iter().position(|w| active.is_some_and(|id| w.window_id == id))
            })
            .or_else(|| (!s.windows.is_empty()).then_some(0));
        if let Some(idx) = win_idx
            && let Some(layout) = s.windows[idx].layout.take()
        {
            let win = &mut s.windows[idx];
            let resolved_anchor = anchor_block
                .filter(|a| layout_contains(&layout, a))
                .map(ToOwned::to_owned)
                .or_else(|| win.focused_block_id.clone().filter(|a| layout_contains(&layout, a)))
                .or_else(|| {
                    let mut ids = Vec::new();
                    layout_collect_blocks(&layout, &mut ids);
                    ids.into_iter().next()
                });
            if let Some(anchor) = resolved_anchor {
                win.layout =
                    Some(layout_insert_beside(layout, &anchor, &layout_leaf(block_id), direction, RexSplitSide::After));
                win.focused_block_id = Some(block_id.to_owned());
                win.zoomed_block_id = None;
                rebuild_window_block_ids(win);
                s.active_window_id = Some(win.window_id.clone());
                return true;
            }
            win.layout = Some(layout);
        }
    }
    push_solo_window(s, block_id);
    true
}

/// Opens a window around `block_id` alone and shows it, under a stand-in id until Rex names it.
fn push_solo_window(s: &mut RexSessionInfo, block_id: &str) {
    let window_id = pending_window_id(block_id);
    s.windows.push(RexWindowInfo {
        window_id: window_id.clone(),
        label: String::new(),
        focused_block_id: Some(block_id.to_owned()),
        zoomed_block_id: None,
        layout: Some(layout_leaf(block_id)),
        block_ids: vec![block_id.to_owned()],
        floating_layers: Vec::new(),
    });
    s.active_window_id = Some(window_id);
}

fn apply_close_pane_to_host(h: &mut RexHostDetail, session: &str, block: &str) {
    let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session) else { return };
    s.blocks.retain(|b| b.block_id != block);
    lift_block(s, block);
    if s.blocks.is_empty() {
        h.sessions.retain(|s| s.session_id != session);
    }
}

/// Takes `block` out of the window holding it, and closes that window if nothing is left in it.
fn lift_block(s: &mut RexSessionInfo, block: &str) {
    for win in &mut s.windows {
        if let Some(layout) = win.layout.take() {
            win.layout = layout_remove_block(layout, block);
        }
        for layer in &mut win.floating_layers {
            if let Some(fl) = layer.layout.take() {
                layer.layout = layout_remove_block(fl, block);
            }
            layer.block_ids.retain(|b| b != block);
        }
        win.floating_layers.retain(|l| !l.block_ids.is_empty());
        rebuild_window_block_ids(win);
        if win.focused_block_id.as_deref() == Some(block) {
            win.focused_block_id = win.block_ids.first().cloned();
        }
        if win.zoomed_block_id.as_deref() == Some(block) {
            win.zoomed_block_id = None;
        }
    }
    s.windows.retain(|w| !w.block_ids.is_empty());
}

fn apply_close_window_to_host(h: &mut RexHostDetail, session: &str, window: &str) {
    let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session) else { return };
    if let Some(pos) = s.windows.iter().position(|w| w.window_id == window) {
        let removed = s.windows.remove(pos);
        s.blocks.retain(|b| !removed.block_ids.iter().any(|id| id == &b.block_id));
    }
    if s.blocks.is_empty() {
        h.sessions.retain(|s| s.session_id != session);
    }
}

pub(crate) fn layout_resize_split(
    node: &mut RexLayoutNode,
    before_block: &str,
    after_block: &str,
    direction: RexSplitDirection,
    ratio: f32,
) -> bool {
    let RexLayoutNode::Split { direction: dir, ratio: cur_ratio, before, after, .. } = node else {
        return false;
    };
    if layout_resize_split(before, before_block, after_block, direction, ratio)
        || layout_resize_split(after, before_block, after_block, direction, ratio)
    {
        return true;
    }
    if *dir == direction && layout_contains(before, before_block) && layout_contains(after, after_block) {
        *cur_ratio = ratio.clamp(0.10, 0.90);
        return true;
    }
    false
}

pub(crate) fn layout_remove_block(node: RexLayoutNode, block_id: &str) -> Option<RexLayoutNode> {
    match node {
        RexLayoutNode::Block { block_id: id } => (id != block_id).then_some(RexLayoutNode::Block { block_id: id }),
        RexLayoutNode::Split { split_id, direction, ratio, before, after } => {
            match (layout_remove_block(*before, block_id), layout_remove_block(*after, block_id)) {
                (Some(before), Some(after)) => Some(RexLayoutNode::Split {
                    split_id,
                    direction,
                    ratio,
                    before: Box::new(before),
                    after: Box::new(after),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            }
        }
    }
}

fn layout_leaf(block_id: &str) -> RexLayoutNode {
    RexLayoutNode::Block { block_id: block_id.to_owned() }
}

fn layout_insert_beside(
    node: RexLayoutNode,
    anchor_block: &str,
    moved: &RexLayoutNode,
    direction: RexSplitDirection,
    side: RexSplitSide,
) -> RexLayoutNode {
    match node {
        RexLayoutNode::Block { block_id } if block_id == anchor_block => {
            let anchor = Box::new(RexLayoutNode::Block { block_id });
            let moved = Box::new(moved.clone());
            let (before, after) = match side {
                RexSplitSide::Before => (moved, anchor),
                RexSplitSide::After => (anchor, moved),
            };
            RexLayoutNode::Split { split_id: String::new(), direction, ratio: 0.5, before, after }
        }
        RexLayoutNode::Block { block_id } => RexLayoutNode::Block { block_id },
        RexLayoutNode::Split { split_id, direction: dir, ratio, before, after } => RexLayoutNode::Split {
            split_id,
            direction: dir,
            ratio,
            before: Box::new(layout_insert_beside(*before, anchor_block, moved, direction, side)),
            after: Box::new(layout_insert_beside(*after, anchor_block, moved, direction, side)),
        },
    }
}

pub(crate) fn layout_move_block(
    root: RexLayoutNode,
    block_id: &str,
    anchor_block: &str,
    direction: RexSplitDirection,
    side: RexSplitSide,
) -> Option<RexLayoutNode> {
    if block_id == anchor_block || !layout_contains(&root, anchor_block) {
        return Some(root);
    }
    let stripped = layout_remove_block(root, block_id)?;
    Some(layout_insert_beside(stripped, anchor_block, &layout_leaf(block_id), direction, side))
}

pub(crate) fn layout_swap_blocks(node: &mut RexLayoutNode, block_a: &str, block_b: &str) {
    match node {
        RexLayoutNode::Block { block_id } => {
            if block_id == block_a {
                *block_id = block_b.to_owned();
            } else if block_id == block_b {
                *block_id = block_a.to_owned();
            }
        }
        RexLayoutNode::Split { before, after, .. } => {
            layout_swap_blocks(before, block_a, block_b);
            layout_swap_blocks(after, block_a, block_b);
        }
    }
}

fn layout_collect_blocks(node: &RexLayoutNode, out: &mut Vec<String>) {
    match node {
        RexLayoutNode::Block { block_id } => out.push(block_id.clone()),
        RexLayoutNode::Split { before, after, .. } => {
            layout_collect_blocks(before, out);
            layout_collect_blocks(after, out);
        }
    }
}

fn rebuild_window_block_ids(win: &mut RexWindowInfo) {
    win.block_ids.clear();
    if let Some(ref layout) = win.layout {
        layout_collect_blocks(layout, &mut win.block_ids);
    }
    for layer in &win.floating_layers {
        for id in &layer.block_ids {
            if !win.block_ids.iter().any(|existing| existing == id) {
                win.block_ids.push(id.clone());
            }
        }
    }
}

fn clamp_floating_bounds([x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let w = if w.is_finite() { w.clamp(0.18, 1.0) } else { 0.70 };
    let h = if h.is_finite() { h.clamp(0.18, 1.0) } else { 0.72 };
    let x = if x.is_finite() { x.clamp(0.0, (1.0 - w).max(0.0)) } else { 0.15 };
    let y = if y.is_finite() { y.clamp(0.0, (1.0 - h).max(0.0)) } else { 0.12 };
    [x, y, w, h]
}

pub(super) fn pane_gone(error: &str, session: &str, block: &str) -> bool {
    !block.is_empty()
        && (error.contains("Rex not_found: block not found")
            || error.contains("Rex not_found: session not found")
            || error.contains(&format!("Rex terminal block `{block}` not found"))
            || error.contains(&format!("Rex session `{session}` not found")))
}

pub(crate) type RexWatchWindowTarget = (String, String, String, Vec<String>, Option<usize>);

impl Host {
    pub(crate) fn rex_add_host(&self, label: Option<String>, host: String, port: Option<u16>) {
        self.rex_add_host_full(label, host, port, Vec::new(), None);
    }

    pub(crate) fn rex_add_host_full(
        &self,
        label: Option<String>,
        host: String,
        port: Option<u16>,
        endpoints: Vec<String>,
        icon: Option<String>,
    ) {
        if !self.ask(Call::RexAddHost { label, host, port, endpoints, icon }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Adds a Rex host via `Call::RexAddHost` and awaits the daemon's real response so confirmation
    /// toasts and error messages reflect the actual outcome (never reporting success optimistically).
    pub(crate) fn rex_add_host_confirmed(self, pair: icebow_proto::RexPairInfo, on_ok: impl FnOnce() + 'static) {
        let shown_name = pair.name.clone().unwrap_or_else(|| pair.host.clone());
        let asker = self.asker();
        let call = Call::RexAddHost {
            label: pair.name,
            host: pair.host,
            port: pair.port,
            endpoints: pair.endpoints,
            icon: pair.icon,
        };
        self.spawn_task(async move {
            match super::off_thread(move || asker.ask(call, std::time::Duration::from_secs(10))).await {
                Some(Ok(_)) => {
                    self.say(crate::i18n::tr_args("settings.network.rex.paired_toast", &[("name", &shown_name)]));
                    on_ok();
                }
                Some(Err(err)) => {
                    self.say(crate::i18n::tr_args("settings.network.rex.pair_failed_toast", &[("error", &err)]));
                }
                None => {
                    self.say(tr("common.host_did_not_hear"));
                }
            }
        });
    }

    pub(crate) fn rex_update_host(
        &self,
        id: &str,
        label: Option<String>,
        icon: Option<String>,
        endpoints: Option<Vec<String>>,
    ) {
        if !self.ask(Call::RexUpdateHost { id: id.to_owned(), label, icon, endpoints }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn rex_remove_host(&self, id: &str) {
        self.rex_clear_host_errors(id);
        if !self.ask(Call::RexRemoveHost { id: id.to_owned() }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn rex_set_enabled(&self, id: &str, enabled: bool) {
        if !enabled {
            self.rex_clear_host_errors(id);
        }
        if !self.ask(Call::RexSetEnabled { id: id.to_owned(), enabled }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Returns `true` when `host_id` is present in this host's Rex server list (or before the
    /// host's first `HostSettings` snapshot has arrived).
    pub(crate) fn rex_has_host(&self, host_id: &str) -> bool {
        self.settings
            .with(|s| s.as_ref().is_none_or(|st| st.rex_hosts.iter().any(|h| rex_status_matches_host(h, host_id))))
    }

    /// Returns `true` when the Rex host matching `host_id` is configured/discovered on this Icebow
    /// host and currently intentionally disconnected (`enabled == false`).
    pub(crate) fn rex_host_disabled(&self, host_id: &str) -> bool {
        self.settings.with(|s| {
            s.as_ref().is_some_and(|st| {
                st.rex_hosts.iter().find(|h| rex_status_matches_host(h, host_id)).is_some_and(|h| !h.enabled)
            })
        })
    }

    pub(super) fn rex_host_disabled_untracked(&self, host_id: &str) -> bool {
        self.settings.with_untracked(|s| {
            s.as_ref().is_some_and(|st| {
                st.rex_hosts.iter().find(|h| rex_status_matches_host(h, host_id)).is_some_and(|h| !h.enabled)
            })
        })
    }

    /// Dismisses the cached error banner for one Rex pane without altering its terminal snapshot.
    pub(crate) fn rex_dismiss_pane_error(&self, key: &(String, String, String)) {
        self.rex.update(|r| {
            r.pane_errors.retain(|(h, s, b), _| {
                !((h == &key.0 || h.eq_ignore_ascii_case(&key.0)) && s == &key.1 && b == &key.2)
            });
            if r.pane_target
                .as_ref()
                .is_some_and(|(h, s, b)| (h == &key.0 || h.eq_ignore_ascii_case(&key.0)) && s == &key.1 && b == &key.2)
            {
                r.pane_error = None;
            }
        });
    }

    pub(crate) fn rex_clear_host_errors(&self, host_query: &str) {
        let mut names = vec![host_query.to_owned()];
        self.settings.with_untracked(|s| {
            if let Some(st) = s.as_ref()
                && let Some(matched) = st.rex_hosts.iter().find(|h| rex_status_matches_host(h, host_query))
            {
                names.push(matched.id.clone());
                names.push(matched.label.clone());
                names.push(matched.host.clone());
            }
        });
        self.rex_clear_errors_for_hosts(&names);
    }

    pub(super) fn rex_clear_errors_for_hosts(&self, host_names: &[String]) {
        if host_names.is_empty() {
            return;
        }
        let matches = |candidate: &str| host_names.iter().any(|n| !n.is_empty() && n.eq_ignore_ascii_case(candidate));
        let needs_clear = self.rex.with_untracked(|r| {
            r.pane_errors.keys().any(|(h, _, _)| matches(h))
                || (r.pane_error.is_some() && r.pane_target.as_ref().is_some_and(|(h, _, _)| matches(h)))
        });
        if !needs_clear {
            return;
        }
        self.rex.update(|r| {
            r.pane_errors.retain(|(h, _, _), _| !matches(h));
            if r.pane_target.as_ref().is_some_and(|(h, _, _)| matches(h)) {
                r.pane_error = None;
            }
        });
    }

    pub(crate) fn rex_set_notify_blocked(&self, id: &str, notify_blocked: bool) {
        if !self.ask(Call::RexSetNotifyBlocked { id: id.to_owned(), notify_blocked }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn rex_tailnet_peers(&self) -> Vec<icebow_proto::TailscalePeer> {
        self.rex_peers.get()
    }

    pub(crate) fn rex_peers_loading(&self) -> bool {
        self.rex_peers_loading.get()
    }

    pub(crate) fn refresh_rex_tailnet_peers(&self) {
        self.rex_peers_loading.set(true);
        if !self.ask(Call::RexTailnetPeers {}) {
            self.rex_peers_loading.set(false);
        }
    }

    pub(crate) fn rex_shown(&self) -> bool {
        self.settings.with(|s| s.as_ref().is_some_and(|st| !st.rex_hosts.is_empty()))
    }

    pub(crate) fn rex_blocked_count(&self) -> usize {
        self.settings.with(|s| {
            s.as_ref().map_or(0, |st| st.rex_hosts.iter().filter(|h| h.enabled).map(|h| h.blocked_count).sum())
        })
    }

    pub(crate) fn rex_statuses(&self) -> Vec<icebow_proto::RexHostStatus> {
        self.settings.with(|s| s.as_ref().map(|st| st.rex_hosts.clone()).unwrap_or_default())
    }

    pub(crate) fn rex_magic_dns_suffix(&self) -> Option<String> {
        self.settings.with(|s| s.as_ref().and_then(magic_dns_suffix_from_settings))
    }

    pub(crate) fn rex_magic_dns_suffix_untracked(&self) -> Option<String> {
        self.settings.with_untracked(|s| s.as_ref().and_then(magic_dns_suffix_from_settings))
    }

    pub(crate) fn rex_cache(&self) -> Signal<RexCache> {
        self.rex
    }

    pub(crate) fn rex_list(&self) -> Signal<Option<icebow_proto::RexListSnapshot>> {
        self.rex_list
    }

    pub(crate) fn rex_refresh_list(&self, host: Option<String>) {
        self.rex.update(|r| {
            r.list_loading = true;
            r.list_error = None;
        });
        if !self.ask(Call::RexList { host }) {
            self.rex.update(|r| {
                r.list_loading = false;
                r.list_error = Some(tr_string("common.host_did_not_hear"));
            });
        }
    }

    pub(crate) fn rex_read_pane(&self, host: String, session: String, block: String, lines: Option<usize>) {
        let key = (host.clone(), session.clone(), block.clone());
        self.rex.update(|r| {
            if r.pane_target.as_ref() != Some(&key) {
                r.pane = None;
            }
            r.pane_target = Some(key);
            r.pane_loading = true;
            r.pane_error = None;
        });
        if !self.ask(Call::RexRead { host, session, block: Some(block), lines }) {
            self.rex.update(|r| {
                r.pane_loading = false;
                r.pane_error = Some(tr_string("common.host_did_not_hear"));
            });
        }
    }

    pub(crate) fn rex_watch(&self, target: Option<(String, String, String, Option<usize>)>) {
        let Some((host, session, block, lines)) = target else {
            self.rex_watch_window(None);
            return;
        };
        let blocks = vec![block.clone()];
        self.rex_watch_window(Some((host, session, block, blocks, lines)));
    }

    /// Watches one or more visible Rex terminal blocks inside the active window simultaneously
    /// while keeping already-streamed sibling panes alive without replaying snapshots.
    pub(crate) fn rex_watch_window(&self, target: Option<RexWatchWindowTarget>) {
        self.rex_watch_window_with_refresh(target, false);
    }

    /// Watches one or more visible Rex terminal blocks, optionally forcing a fresh `GHOSTSNP`
    /// snapshot replay (for example when resuming from mobile background where the prior unwatch
    /// frame may have been dropped before iOS suspended the socket).
    pub(crate) fn rex_watch_window_with_refresh(&self, target: Option<RexWatchWindowTarget>, force_refresh: bool) {
        let Some((host, session, focused_block, mut blocks, lines)) = target else {
            let was_live = self.rex.with_untracked(|r| r.pane_live);
            let changed = self.rex_feed.with(|feed| feed.set_targets(None, &[], false));
            if self.rex_stream_ready.get_untracked() {
                self.rex_stream_ready.set(false);
            }
            if self.rex_stream_unsupported.get_untracked() {
                self.rex_stream_unsupported.set(false);
            }
            if changed {
                self.rex_stream_state_rev.update(|n| *n = n.wrapping_add(1));
            }
            if !was_live {
                return;
            }
            let sent = self.ask(Call::RexWatch {
                host: None,
                session: None,
                block: None,
                blocks: Vec::new(),
                lines: None,
                vt_only: false,
                cols: None,
                rows: None,
                update_viewport: false,
                force_refresh: false,
            });
            let mobile_backgrounding = !is_desktop() && untracked(lifecycle) == Lifecycle::Background;
            self.rex.update(|r| {
                r.pane_live = false;
                r.watched_keys.clear();
                r.unwatch_may_have_dropped = !sent || mobile_backgrounding;
            });
            return;
        };
        if !blocks.iter().any(|b| b == &focused_block) {
            blocks.insert(0, focused_block.clone());
        }
        let primary_key = (host.clone(), session.clone(), focused_block.clone());
        let watched_keys: Vec<(String, String, String)> =
            blocks.iter().map(|b| (host.clone(), session.clone(), b.clone())).collect();
        let (already_same, unwatch_dropped) = self.rex.with_untracked(|r| {
            let same = r.pane_live && r.pane_target.as_ref() == Some(&primary_key) && r.watched_keys == watched_keys;
            (same, r.unwatch_may_have_dropped)
        });
        let effective_refresh = force_refresh || unwatch_dropped;
        if already_same && !effective_refresh {
            return;
        }
        if unwatch_dropped {
            self.rex.update(|r| r.unwatch_may_have_dropped = false);
        }
        self.start_rex_watch(host, session, focused_block, blocks, lines, effective_refresh);
    }

    /// Re-subscribes the currently watched Rex panes with a fresh snapshot after mobile wake,
    /// OS sleep recovery, or `ClientTsnet` network rebinding so a live connection whose prior
    /// watch raced with suspension never leaves the active tab blank.
    pub(crate) fn rex_resync_watch(&self) {
        if !untracked(|| self.connected()) {
            return;
        }
        let active = self.rex.with_untracked(|r| {
            if !r.pane_live {
                return None;
            }
            let (host, session, block) = r.pane_target.clone()?;
            let mut blocks: Vec<String> = r
                .watched_keys
                .iter()
                .filter(|(h, s, _)| (h == &host || h.eq_ignore_ascii_case(&host)) && s == &session)
                .map(|(_, _, b)| b.clone())
                .collect();
            if !blocks.iter().any(|b| b == &block) {
                blocks.insert(0, block.clone());
            }
            Some((host, session, block, blocks))
        });
        let Some((host, session, block, blocks)) = active else {
            return;
        };
        self.rex.update(|r| r.unwatch_may_have_dropped = false);
        self.start_rex_watch(host, session, block, blocks, Some(120), true);
    }

    /// Forces a fresh `rex.watch` stream + metadata read for the active Rex pane (e.g. Refresh button).
    pub(crate) fn rex_refresh_stream(&self, host: String, session: String, block: String, lines: Option<usize>) {
        let mut blocks: Vec<String> = self.rex.with_untracked(|r| {
            r.watched_keys
                .iter()
                .filter(|(h, s, _)| (h == &host || h.eq_ignore_ascii_case(&host)) && s == &session)
                .map(|(_, _, b)| b.clone())
                .collect()
        });
        if !blocks.iter().any(|b| b == &block) {
            blocks.insert(0, block.clone());
        }
        self.rex_stream_ready.set(false);
        self.rex_stream_unsupported.set(false);
        self.start_rex_watch(host, session, block, blocks, lines, true);
    }

    fn start_rex_watch(
        &self,
        host: String,
        session: String,
        block: String,
        blocks: Vec<String>,
        lines: Option<usize>,
        force_refresh: bool,
    ) {
        let key = (host.clone(), session.clone(), block.clone());
        let watched_keys: Vec<(String, String, String)> =
            blocks.iter().map(|b| (host.clone(), session.clone(), b.clone())).collect();
        let app_active = untracked(|| lifecycle() == Lifecycle::Active);
        let (changed, known_viewport, initial_resizes, (active_ready, active_unsupported)) =
            self.rex_feed.with(|feed| {
                let mut changed = feed.set_targets(Some(key.clone()), &watched_keys, force_refresh);
                let vp = feed.viewport_size_for(&key);
                let initial_resizes = if force_refresh {
                    let claim = feed.claim_size(&key);
                    changed |= claim.state_changed;
                    claim.resize.into_iter().map(|sz| (key.clone(), sz)).collect()
                } else if app_active {
                    // Only claim the primary active pane here; `watched_keys` may also include
                    // pre-watched offscreen pager neighbors that must stay passive until shown.
                    let batch = feed.claim_unattempted_for(std::slice::from_ref(&key));
                    changed |= batch.state_changed;
                    batch.resizes
                } else {
                    Vec::new()
                };
                (changed, vp, initial_resizes, feed.active_stream_flags())
            });
        if self.rex_stream_ready.get_untracked() != active_ready {
            self.rex_stream_ready.set(active_ready);
        }
        if self.rex_stream_unsupported.get_untracked() != active_unsupported {
            self.rex_stream_unsupported.set(active_unsupported);
        }
        if changed {
            self.rex_stream_state_rev.update(|n| *n = n.wrapping_add(1));
        }
        self.rex_text_rev.update(|n| *n = n.wrapping_add(1));

        self.rex.update(|r| {
            let cached = r.panes.get(&key).cloned();
            let switched = r.pane_target.as_ref() != Some(&key);
            if switched || force_refresh {
                r.pane = cached;
            }
            r.pane_target = Some(key.clone());
            r.watched_keys = watched_keys;
            r.pane_loading = r.pane.is_none();
            r.pane_error = r.pane_errors.get(&key).cloned();
            r.pane_exited = r.pane_exited_keys.contains(&key);
            r.pane_live = true;
        });
        let vt_only = !crate::terminal::supports_snapshot();
        let (cols, rows) = known_viewport.map_or((None, None), |(c, r)| (Some(c), Some(r)));
        if !self.ask(Call::RexWatch {
            host: Some(host),
            session: Some(session),
            block: Some(block),
            blocks,
            lines,
            vt_only,
            cols,
            rows,
            update_viewport: false,
            force_refresh,
        }) {
            self.rex.update(|r| {
                r.pane_live = false;
                r.pane_loading = false;
                r.pane_error = Some(tr_string("common.host_did_not_hear"));
            });
        } else {
            for (rkey, (cols, rows)) in initial_resizes {
                self.rex_resize(rkey.0, rkey.1, rkey.2, cols, rows);
            }
        }
    }

    pub(super) fn rex_feed_signals(&self) -> rex_feed::RexFeedSignals {
        rex_feed::RexFeedSignals {
            ready: self.rex_stream_ready,
            unsupported: self.rex_stream_unsupported,
            stream_state_rev: self.rex_stream_state_rev,
            text_rev: self.rex_text_rev,
        }
    }

    pub(crate) fn rex_mount_terminal(
        &self,
        key: (String, String, String),
        view: ComponentRef<nsh_base::Terminal>,
    ) -> u64 {
        self.rex_feed.with(|feed| feed.mount(key, view))
    }

    pub(crate) fn rex_unmount_terminal(&self, mount_id: u64) {
        self.rex_feed.with(|feed| feed.unmount(mount_id));
    }

    pub(crate) fn rex_terminal_sized_with_claim(
        &self,
        mount_id: u64,
        key: &(String, String, String),
        cols: u16,
        rows: u16,
        can_claim: bool,
    ) {
        let signals = self.rex_feed_signals();
        let outcome = self.rex_feed.with(|feed| feed.sized_with_claim(mount_id, cols, rows, can_claim));
        outcome.signals.apply(signals);
        if outcome.needs_refresh {
            let target = self
                .rex
                .with_untracked(|r| {
                    r.pane_target
                        .as_ref()
                        .filter(|(h, s, _)| (h == &key.0 || h.eq_ignore_ascii_case(&key.0)) && s == &key.1)
                        .cloned()
                })
                .unwrap_or_else(|| key.clone());
            self.rex_refresh_stream(target.0.clone(), target.1.clone(), target.2.clone(), None);
            if outcome.resized && target != *key {
                self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
            }
            return;
        }
        if outcome.resized {
            self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
        } else if outcome.viewport_changed
            && cols > 0
            && rows > 0
            && self.rex.with_untracked(|r| r.pane_live && r.watched_keys.contains(key))
        {
            let _ = self.ask(Call::RexWatch {
                host: Some(key.0.clone()),
                session: Some(key.1.clone()),
                block: Some(key.2.clone()),
                blocks: Vec::new(),
                lines: None,
                vt_only: !crate::terminal::supports_snapshot(),
                cols: Some(cols),
                rows: Some(rows),
                update_viewport: true,
                force_refresh: false,
            });
        }
    }

    /// Claims PTY sizing for a Rex terminal when the user focuses, foregrounds, types, or taps
    /// Fit, sending `Call::RexResize` only if the viewport size differs from the server's grid.
    pub(crate) fn rex_claim_size(&self, key: &(String, String, String)) {
        let outcome = self.rex_feed.with(|feed| feed.claim_size(key));
        if outcome.state_changed {
            self.rex_stream_state_rev.update(|n| *n = n.wrapping_add(1));
        }
        if let Some((cols, rows)) = outcome.resize {
            self.rex_resize(key.0.clone(), key.1.clone(), key.2.clone(), cols, rows);
        }
    }

    #[cfg(test)]
    pub(crate) fn rex_test_write(&self, key: &(String, String, String), bytes: &[u8]) -> bool {
        self.rex_feed.with(|feed| feed.test_write(key, bytes))
    }

    #[cfg(test)]
    pub(crate) fn rex_viewport_size_for(&self, key: &(String, String, String)) -> Option<(u16, u16)> {
        self.rex_feed.with(|feed| feed.viewport_size_for(key))
    }

    pub(crate) fn rex_size_mismatch_for(&self, key: &(String, String, String)) -> Option<rex_feed::RexSizeMismatch> {
        let _ = self.rex_stream_state_rev.get();
        self.rex_feed.with(|feed| feed.size_mismatch_for(key))
    }

    pub(crate) fn rex_stream_ready_for(&self, key: &(String, String, String)) -> bool {
        let _ = self.rex_stream_state_rev.get();
        self.rex_feed.with(|feed| feed.is_ready(key))
    }

    pub(crate) fn rex_stream_unsupported_for(&self, key: &(String, String, String)) -> bool {
        let _ = self.rex_stream_state_rev.get();
        self.rex_feed.with(|feed| feed.is_unsupported(key))
    }

    pub(crate) fn rex_terminal_text_for(&self, key: &(String, String, String)) -> Option<String> {
        self.rex_feed.with(|feed| feed.terminal_text_for(key))
    }

    pub(crate) fn rex_text_rev(&self) -> u64 {
        self.rex_text_rev.get()
    }

    pub(crate) fn rex_write(&self, host: String, session: String, block: String, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        let _ = self.ask(Call::RexWrite { host, session, block, data: Bytes(data) });
    }

    /// Submits a composed text reply to a Rex terminal block via `Call::RexSend` (which wraps
    /// multiline text in bracketed paste and pauses briefly before pressing Enter so TUI coding
    /// agents submit cleanly).
    pub(crate) fn rex_send(&self, host: String, session: String, block: String, message: String) {
        if message.trim().is_empty() {
            return;
        }
        if !self.ask(Call::RexSend {
            host,
            session,
            block: Some(block),
            message,
            submit: true,
            notify_on_done: false,
            include_reply_hint: false,
            from_session: None,
            wait_seconds: 0,
        }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(crate) fn rex_resize(&self, host: String, session: String, block: String, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 {
            return;
        }
        let _ = self.ask(Call::RexResize { host, session, block, cols, rows });
    }

    pub(crate) fn rex_add_pane(
        &self,
        host: String,
        session: String,
        anchor_block: Option<String>,
        cwd: Option<String>,
        mode: RexAddMode,
    ) {
        let intent_id = self.rex_pending_ops.with(|pending| {
            pending.push_add_intent(host.clone(), session.clone(), anchor_block.clone(), cwd.clone(), mode, unix_ms())
        });
        self.rex.update(|r| r.adding_pane = true);
        if !self.ask(Call::RexAddPane { host, session, anchor_block, cwd, mode }) {
            self.rex_pending_ops.with(|pending| pending.remove_add_intent(intent_id));
            self.rex.update(|r| r.adding_pane = false);
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Synchronously splices a newly added Rex split or window into the cached `rex_list` before
    /// selection switches to `added.block_id`, preventing a temporary title/layout desync while the
    /// background `RexList` refresh completes.
    pub(super) fn apply_added_rex_pane(&self, added: &mut icebow_proto::RexStartOutcome) {
        if added.block_label.trim().is_empty() || added.block_label == added.block_id {
            added.block_label = "shell".to_owned();
        }
        let host_key = if added.host_id.is_empty() { added.host.clone() } else { added.host_id.clone() };
        let now = unix_ms();
        let intent = self
            .rex_pending_ops
            .with(|pending| pending.take_add_intent(&added.host_id, &added.host, &added.session_id, now));
        let Some(intent) = intent else {
            return;
        };
        let mode = added.add_mode.unwrap_or(intent.mode);
        let mut applied = false;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| {
                    same_host_key(&h.id, &host_key)
                        || same_host_key(&h.label, &added.host)
                        || same_host_key(&h.id, &intent.host)
                })
            {
                applied = apply_add_pane_to_host(
                    h,
                    &added.session_id,
                    &added.block_id,
                    &added.block_label,
                    intent.anchor_block.as_deref(),
                    intent.cwd.as_deref(),
                    mode,
                );
            }
        });
        if applied {
            self.rex_pending_ops.with(|pending| {
                pending.push(
                    host_key,
                    added.session_id.clone(),
                    now,
                    PendingRexOp::AddPane {
                        block_id: added.block_id.clone(),
                        block_label: added.block_label.clone(),
                        anchor_block: intent.anchor_block,
                        cwd: intent.cwd,
                        mode,
                    },
                );
            });
        }
    }

    /// Keeps recently committed Rex layout/layer/close actions from snapping back when an older
    /// `RexList` refresh arrives from `icebowd` before the round-trip completes, and flushes any
    /// follow-up edits made while a freshly floated pane still carried a synthetic `pending-float-*` ID.
    pub(super) fn apply_pending_rex_ops(&self, list: &mut RexListSnapshot) {
        let follow_ups = self.rex_pending_ops.with(|pending| pending.reconcile(list, unix_ms()));
        for call in follow_ups {
            let _ = self.ask(call);
        }
    }

    /// Optimistically resizes a split divider locally and optionally commits `Call::RexResizeSplit`
    /// to the Rex server.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rex_resize_split(
        &self,
        host: String,
        session: String,
        before_block: String,
        after_block: String,
        direction: RexSplitDirection,
        ratio: f32,
        commit: bool,
    ) {
        let ratio = ratio.clamp(0.10, 0.90);
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if let Some(ref mut layout) = win.layout
                        && layout_resize_split(layout, &before_block, &after_block, direction, ratio)
                    {
                        break;
                    }
                }
            }
        });
        if commit {
            let op_id = self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::ResizeSplit {
                        before_block: before_block.clone(),
                        after_block: after_block.clone(),
                        direction,
                        ratio,
                    },
                )
            });
            if !self.ask(Call::RexResizeSplit { host, session, before_block, after_block, direction, ratio }) {
                self.rex_pending_ops.with(|pending| pending.remove(op_id));
                self.say(tr("common.host_did_not_hear"));
                self.rex_refresh_list(None);
            }
        }
    }

    /// Optimistically moves a pane (tiled or floating) beside a tiled anchor pane and commits `Call::RexMovePane`.
    pub(crate) fn rex_move_pane(
        &self,
        host: String,
        session: String,
        block: String,
        anchor_block: String,
        direction: RexSplitDirection,
        side: RexSplitSide,
    ) {
        if block == anchor_block {
            return;
        }
        let mut moved = false;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if apply_move_pane_to_window(win, &block, &anchor_block, direction, side) {
                        moved = true;
                        break;
                    }
                }
            }
        });
        let op_id = moved.then(|| {
            self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::MovePane {
                        block: block.clone(),
                        anchor_block: anchor_block.clone(),
                        direction,
                        side,
                    },
                )
            })
        });
        if !self.ask(Call::RexMovePane { host, session, block, anchor_block, direction, side }) {
            if let Some(id) = op_id {
                self.rex_pending_ops.with(|pending| pending.remove(id));
            }
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Optimistically swaps two panes in place and commits `Call::RexSwapPanes`.
    pub(crate) fn rex_swap_panes(&self, host: String, session: String, block: String, other_block: String) {
        if block == other_block {
            return;
        }
        let mut expected_indices = None;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if let Some(ref mut layout) = win.layout
                        && layout_contains(layout, &block)
                        && layout_contains(layout, &other_block)
                    {
                        layout_swap_blocks(layout, &block, &other_block);
                        expected_indices = layout_pair_indices(layout, &block, &other_block);
                        rebuild_window_block_ids(win);
                        break;
                    }
                }
            }
        });
        let op_id = expected_indices.map(|expected_indices| {
            self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::SwapPanes {
                        block: block.clone(),
                        other_block: other_block.clone(),
                        expected_indices,
                    },
                )
            })
        });
        if !self.ask(Call::RexSwapPanes { host, session, block, other_block }) {
            if let Some(id) = op_id {
                self.rex_pending_ops.with(|pending| pending.remove(id));
            }
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Optimistically zooms or restores a split pane and commits `Call::RexZoomPane`.
    pub(crate) fn rex_zoom_pane(&self, host: String, session: String, block: String, zoom: Option<bool>) {
        let mut resolved_zoom: Option<Option<String>> = None;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
                && let Some(win) = s.windows.iter_mut().find(|w| w.block_ids.iter().any(|b| b == &block))
            {
                let next_zoom = match zoom {
                    Some(true) => Some(block.clone()),
                    Some(false) => None,
                    None => {
                        if win.zoomed_block_id.as_deref() == Some(block.as_str()) {
                            None
                        } else {
                            Some(block.clone())
                        }
                    }
                };
                win.zoomed_block_id = next_zoom.clone();
                win.focused_block_id = Some(block.clone());
                s.active_window_id = Some(win.window_id.clone());
                resolved_zoom = Some(next_zoom);
            }
        });
        let op_id = resolved_zoom.map(|zoomed| {
            self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::ZoomPane { block: block.clone(), zoomed },
                )
            })
        });
        if !self.ask(Call::RexZoomPane { host, session, block, zoom }) {
            if let Some(id) = op_id {
                self.rex_pending_ops.with(|pending| pending.remove(id));
            }
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Optimistically floats a tiled pane into a floating layer and commits `Call::RexFloatPane`.
    pub(crate) fn rex_float_pane(&self, host: String, session: String, block: String, bounds: [f32; 4]) {
        let bounds = clamp_floating_bounds(bounds);
        let mut floated = false;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if apply_float_pane_to_window(win, &block, bounds, false) {
                        s.active_window_id = Some(win.window_id.clone());
                        floated = true;
                        break;
                    }
                }
            }
        });
        if !floated {
            return;
        }
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(
                host.clone(),
                session.clone(),
                unix_ms(),
                PendingRexOp::FloatPane {
                    block: block.clone(),
                    bounds,
                    minimized: false,
                    dirty_bounds: false,
                    dirty_minimized: None,
                    dirty_raised: false,
                },
            )
        });
        if !self.ask(Call::RexFloatPane { host, session, block, bounds }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Optimistically moves/resizes a floating layer locally and optionally commits `Call::RexResizeLayer`.
    pub(crate) fn rex_resize_layer(
        &self,
        host: String,
        session: String,
        layer_id: String,
        bounds: [f32; 4],
        commit: bool,
    ) {
        let bounds = clamp_floating_bounds(bounds);
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if let Some(layer) = win.floating_layers.iter_mut().find(|l| l.layer_id == layer_id) {
                        layer.bounds = bounds;
                        break;
                    }
                }
            }
        });
        if commit {
            if let Some(block) = pending_float_block(&layer_id) {
                self.rex_pending_ops.with(|pending| {
                    pending.update_pending_float_bounds(&host, &session, block, bounds, unix_ms());
                });
                return;
            }
            let op_id = self.rex_pending_ops.with(|pending| {
                pending.push(
                    host.clone(),
                    session.clone(),
                    unix_ms(),
                    PendingRexOp::ResizeLayer { layer_id: layer_id.clone(), bounds },
                )
            });
            if !self.ask(Call::RexResizeLayer { host, session, layer_id, bounds }) {
                self.rex_pending_ops.with(|pending| pending.remove(op_id));
                self.say(tr("common.host_did_not_hear"));
                self.rex_refresh_list(None);
            }
        }
    }

    /// Optimistically raises a floating layer to the front of its window and commits `Call::RexRaiseLayer`.
    /// No-ops when the layer is already topmost so dragging does not trigger a redundant layout
    /// update or stale `RexList` round-trip.
    pub(crate) fn rex_raise_layer(&self, host: String, session: String, layer_id: String) {
        let needs_raise = self.rex_list.with_untracked(|list| {
            list.as_ref()
                .and_then(|list| list.hosts.iter().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host)))
                .and_then(|h| h.sessions.iter().find(|s| s.session_id == session))
                .is_some_and(|s| {
                    s.windows.iter().any(|win| {
                        win.floating_layers
                            .iter()
                            .position(|l| l.layer_id == layer_id)
                            .is_some_and(|pos| pos + 1 < win.floating_layers.len())
                    })
                })
        });
        if !needs_raise {
            return;
        }
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if let Some(pos) = win.floating_layers.iter().position(|l| l.layer_id == layer_id) {
                        let layer = win.floating_layers.remove(pos);
                        win.floating_layers.push(layer);
                        break;
                    }
                }
            }
        });
        if let Some(block) = pending_float_block(&layer_id) {
            self.rex_pending_ops.with(|pending| {
                pending.update_pending_float_raised(&host, &session, block, unix_ms());
            });
            return;
        }
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(
                host.clone(),
                session.clone(),
                unix_ms(),
                PendingRexOp::RaiseLayer { layer_id: layer_id.clone() },
            )
        });
        if !self.ask(Call::RexRaiseLayer { host, session, layer_id }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
        }
    }

    /// Optimistically minimizes or restores a floating layer and commits `Call::RexSetLayerState`.
    pub(crate) fn rex_set_layer_state(
        &self,
        host: String,
        session: String,
        layer_id: String,
        minimized: bool,
        focus: bool,
    ) {
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
            {
                for win in &mut s.windows {
                    if apply_set_layer_state_to_window(win, &layer_id, minimized, focus) {
                        break;
                    }
                }
            }
        });
        if let Some(block) = pending_float_block(&layer_id) {
            self.rex_pending_ops.with(|pending| {
                pending.update_pending_float_state(&host, &session, block, minimized, focus, unix_ms());
            });
            return;
        }
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(
                host.clone(),
                session.clone(),
                unix_ms(),
                PendingRexOp::SetLayerState { layer_id: layer_id.clone(), minimized, focus },
            )
        });
        if !self.ask(Call::RexSetLayerState { host, session, layer_id, minimized, focus }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    /// Syncs focused pane/window state with the Rex server (`session.focus_block`).
    pub(crate) fn rex_focus_pane(&self, host: String, session: String, block: String) {
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
                && let Some(win) = s.windows.iter_mut().find(|w| w.block_ids.iter().any(|b| b == &block))
            {
                win.focused_block_id = Some(block.clone());
                let is_floating = win.floating_layers.iter().any(|l| l.block_ids.iter().any(|b| b == &block));
                if !is_floating && win.zoomed_block_id.as_deref().is_some_and(|z| z != block) {
                    win.zoomed_block_id = None;
                }
                if let Some(pos) =
                    win.floating_layers.iter().position(|l| !l.minimized && l.block_ids.iter().any(|b| b == &block))
                {
                    let layer = win.floating_layers.remove(pos);
                    win.floating_layers.push(layer);
                }
                s.active_window_id = Some(win.window_id.clone());
            }
        });
        let _ = self.ask(Call::RexFocusPane { host, session, block });
    }

    pub(crate) fn rex_close_pane(&self, host: String, session: String, block: String) {
        // Optimistically remove the block from cached list & window layout so the pane closes immediately.
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
            {
                apply_close_pane_to_host(h, &session, &block);
            }
        });
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(host.clone(), session.clone(), unix_ms(), PendingRexOp::ClosePane { block: block.clone() })
        });
        if !self.ask(Call::RexClosePane { host, session, block }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_close_window(&self, host: String, session: String, window: String) {
        if let Some(block_id) = pending_window_block(&window) {
            self.rex_close_pane(host, session, block_id.to_owned());
            return;
        }
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
            {
                apply_close_window_to_host(h, &session, &window);
            }
        });
        let op_id = self.rex_pending_ops.with(|pending| {
            pending.push(
                host.clone(),
                session.clone(),
                unix_ms(),
                PendingRexOp::CloseWindow { window_id: window.clone() },
            )
        });
        if !self.ask(Call::RexCloseWindow { host, session, window }) {
            self.rex_pending_ops.with(|pending| pending.remove(op_id));
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_rename_session(&self, host: String, session: String, label: String) {
        let trimmed = label.trim().to_owned();
        if !trimmed.is_empty() {
            self.rex_list.update(|list| {
                if let Some(list) = list.as_mut()
                    && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
                    && let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session)
                {
                    s.label = trimmed.clone();
                }
            });
            self.rex.update(|r| {
                if let Some(pane) = r.pane.as_mut()
                    && (pane.host_id == host || pane.host.eq_ignore_ascii_case(&host))
                    && pane.session_id == session
                {
                    pane.session_label = trimmed.clone();
                }
            });
        }
        if !self.ask(Call::RexRenameSession { host, session, label: trimmed }) {
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_delete_session(&self, host: String, session: String) {
        let mut was_watching = false;
        self.rex_list.update(|list| {
            if let Some(list) = list.as_mut()
                && let Some(h) = list.hosts.iter_mut().find(|h| h.id == host || h.label.eq_ignore_ascii_case(&host))
            {
                h.sessions.retain(|s| s.session_id != session);
            }
        });
        self.rex.update(|r| {
            let same_host = |h: &str| h == host || h.eq_ignore_ascii_case(&host);
            r.panes.retain(|(h, s, _), _| !(same_host(h) && s == &session));
            r.pane_errors.retain(|(h, s, _), _| !(same_host(h) && s == &session));
            if r.pane
                .as_ref()
                .is_some_and(|p| (p.host_id == host || p.host.eq_ignore_ascii_case(&host)) && p.session_id == session)
            {
                r.pane = None;
            }
            if r.pane_target.as_ref().is_some_and(|(h, s, _)| same_host(h) && s == &session) {
                was_watching = true;
            }
        });
        if was_watching {
            self.rex_watch_window(None);
        }
        if !self.ask(Call::RexDeleteSession { host, session }) {
            self.say(tr("common.host_did_not_hear"));
            self.rex_refresh_list(None);
        }
    }

    pub(crate) fn rex_start_pane(
        &self,
        host: String,
        label: Option<String>,
        cwd: Option<String>,
        command: Option<String>,
    ) {
        self.rex.update(|r| {
            r.starting = true;
            r.start_error = None;
        });
        let sent = self.ask(Call::RexStart {
            host,
            label,
            cwd,
            command,
            notify_on_done: false,
            include_reply_hint: false,
            from_session: None,
            wait_seconds: 0,
        });
        if !sent {
            self.rex.update(|r| {
                r.starting = false;
                r.start_error = Some(tr_string("common.host_did_not_hear"));
            });
        }
    }
}

fn rex_status_matches_host(status: &icebow_proto::RexHostStatus, host_query: &str) -> bool {
    status.id.eq_ignore_ascii_case(host_query)
        || status.label.eq_ignore_ascii_case(host_query)
        || status.host.eq_ignore_ascii_case(host_query)
}

#[test]
fn rex_pane_gone_only_for_missing_terminal_or_session() {
    assert!(pane_gone("request Rex terminal data ticket: Rex not_found: block not found: block:1", "s", "block:1"));
    assert!(pane_gone("Rex session `s` not found.", "s", "b"));
    assert!(!pane_gone("Rex not_found: ticket expired", "s", "b"));
    assert!(!pane_gone("connection lost", "s", "b"));
}

#[test]
fn optimistic_layout_tree_resize_move_swap_and_remove_mirror_rex_semantics() {
    let mut tree = RexLayoutNode::Split {
        split_id: "s1".into(),
        direction: RexSplitDirection::Horizontal,
        ratio: 0.5,
        before: Box::new(RexLayoutNode::Block { block_id: "b1".into() }),
        after: Box::new(RexLayoutNode::Split {
            split_id: "s2".into(),
            direction: RexSplitDirection::Vertical,
            ratio: 0.5,
            before: Box::new(RexLayoutNode::Block { block_id: "b2".into() }),
            after: Box::new(RexLayoutNode::Block { block_id: "b3".into() }),
        }),
    };

    // Resize nested vertical split between b2 and b3.
    assert!(layout_resize_split(&mut tree, "b2", "b3", RexSplitDirection::Vertical, 0.72));
    if let RexLayoutNode::Split { after, .. } = &tree
        && let RexLayoutNode::Split { ratio, .. } = after.as_ref()
    {
        assert!((*ratio - 0.72).abs() < 0.001);
    } else {
        panic!("expected nested vertical split");
    }

    // Swap b1 and b3 in place without changing split structure or ratios.
    layout_swap_blocks(&mut tree, "b1", "b3");
    let mut order = Vec::new();
    layout_collect_blocks(&tree, &mut order);
    assert_eq!(order, vec!["b3", "b2", "b1"]);

    // Move b1 beside b3 (top / before).
    let moved = layout_move_block(tree, "b1", "b3", RexSplitDirection::Vertical, RexSplitSide::Before).unwrap();
    let mut moved_order = Vec::new();
    layout_collect_blocks(&moved, &mut moved_order);
    assert_eq!(moved_order, vec!["b1", "b3", "b2"]);

    // Removing b3 collapses its split cleanly leaving b1 and b2.
    let collapsed = layout_remove_block(moved, "b3").unwrap();
    let mut remaining = Vec::new();
    layout_collect_blocks(&collapsed, &mut remaining);
    assert_eq!(remaining, vec!["b1", "b2"]);
}
