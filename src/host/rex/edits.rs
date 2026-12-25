//! Changes to a Rex layout as its server would make them, so what the person does shows before the
//! server has answered. A pane or window that has no id from the server yet gets one of ours.

use icebow_proto::{
    RexAddMode, RexFloatingLayerInfo, RexHostDetail, RexLayoutNode, RexSessionInfo, RexSplitDirection, RexSplitSide,
    RexWindowInfo,
};

const PENDING_FLOAT_PREFIX: &str = "pending-float-";

const PENDING_WIN_PREFIX: &str = "pending-win-";

pub(super) fn pending_float_layer_id(block: &str) -> String {
    format!("{PENDING_FLOAT_PREFIX}{block}")
}

pub(super) fn pending_float_block(layer_id: &str) -> Option<&str> {
    layer_id.strip_prefix(PENDING_FLOAT_PREFIX)
}

pub(super) fn pending_window_id(block: &str) -> String {
    format!("{PENDING_WIN_PREFIX}{block}")
}

pub(super) fn pending_window_block(window_id: &str) -> Option<&str> {
    window_id.strip_prefix(PENDING_WIN_PREFIX)
}

pub(super) fn layout_contains(node: &RexLayoutNode, block_id: &str) -> bool {
    match node {
        RexLayoutNode::Block { block_id: id } => id == block_id,
        RexLayoutNode::Split { before, after, .. } => {
            layout_contains(before, block_id) || layout_contains(after, block_id)
        }
    }
}

pub(super) fn layout_split_ratio(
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

pub(super) fn layout_is_adjacent(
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

pub(super) fn layout_pair_indices(node: &RexLayoutNode, block: &str, other_block: &str) -> Option<(usize, usize)> {
    let mut leaves = Vec::new();
    layout_collect_blocks(node, &mut leaves);
    let idx_a = leaves.iter().position(|id| id == block)?;
    let idx_b = leaves.iter().position(|id| id == other_block)?;
    Some((idx_a, idx_b))
}

pub(super) fn apply_move_pane_to_window(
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

pub(super) fn apply_float_pane_to_window(
    win: &mut RexWindowInfo,
    block: &str,
    bounds: [f32; 4],
    minimized: bool,
) -> bool {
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

pub(super) fn apply_set_layer_state_to_window(
    win: &mut RexWindowInfo,
    layer_id: &str,
    minimized: bool,
    focus: bool,
) -> bool {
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

pub(super) fn apply_add_pane_to_host(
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
pub(super) fn push_solo_window(s: &mut RexSessionInfo, block_id: &str) {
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

pub(super) fn apply_close_pane_to_host(h: &mut RexHostDetail, session: &str, block: &str) {
    let Some(s) = h.sessions.iter_mut().find(|s| s.session_id == session) else { return };
    s.blocks.retain(|b| b.block_id != block);
    lift_block(s, block);
    if s.blocks.is_empty() {
        h.sessions.retain(|s| s.session_id != session);
    }
}

/// Takes `block` out of the window holding it, and closes that window if nothing is left in it.
pub(super) fn lift_block(s: &mut RexSessionInfo, block: &str) {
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

pub(super) fn apply_close_window_to_host(h: &mut RexHostDetail, session: &str, window: &str) {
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

pub(super) fn layout_remove_block(node: RexLayoutNode, block_id: &str) -> Option<RexLayoutNode> {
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

pub(super) fn layout_insert_beside(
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

pub(super) fn layout_move_block(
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

pub(super) fn layout_swap_blocks(node: &mut RexLayoutNode, block_a: &str, block_b: &str) {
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

pub(super) fn layout_collect_blocks(node: &RexLayoutNode, out: &mut Vec<String>) {
    match node {
        RexLayoutNode::Block { block_id } => out.push(block_id.clone()),
        RexLayoutNode::Split { before, after, .. } => {
            layout_collect_blocks(before, out);
            layout_collect_blocks(after, out);
        }
    }
}

pub(super) fn rebuild_window_block_ids(win: &mut RexWindowInfo) {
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

pub(super) fn clamp_floating_bounds([x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let w = if w.is_finite() { w.clamp(0.18, 1.0) } else { 0.70 };
    let h = if h.is_finite() { h.clamp(0.18, 1.0) } else { 0.72 };
    let x = if x.is_finite() { x.clamp(0.0, (1.0 - w).max(0.0)) } else { 0.15 };
    let y = if y.is_finite() { y.clamp(0.0, (1.0 - h).max(0.0)) } else { 0.12 };
    [x, y, w, h]
}

pub(super) fn window_of<'a>(s: &'a RexSessionInfo, block: &str) -> Option<&'a RexWindowInfo> {
    s.windows.iter().find(|w| w.block_ids.iter().any(|id| id == block))
}

/// Whether every pane of `source` stands in the window of `anchor_block`.
pub(super) fn is_merged(s: &RexSessionInfo, source: &RexWindowInfo, anchor_block: &str) -> bool {
    window_of(s, anchor_block).is_some_and(|target| source.block_ids.iter().all(|id| target.block_ids.contains(id)))
}

/// Puts the panes of `source` in a split beside `anchor_block`, arranged as they were, wherever
/// they stand now. Returns false and changes nothing when a pane is gone or already with the anchor.
pub(super) fn merge_window(
    s: &mut RexSessionInfo,
    source: &RexWindowInfo,
    anchor_block: &str,
    direction: RexSplitDirection,
    side: RexSplitSide,
) -> bool {
    let anchored = |w: &RexWindowInfo| w.layout.as_ref().is_some_and(|l| layout_contains(l, anchor_block));
    let all_here = source.block_ids.iter().all(|id| window_of(s, id).is_some());
    let Some(moved) = source.layout.as_ref() else { return false };
    if !all_here || source.block_ids.iter().any(|id| id == anchor_block) || !s.windows.iter().any(anchored) {
        return false;
    }
    for block in &source.block_ids {
        lift_block(s, block);
    }
    let Some(target) = s.windows.iter_mut().find(|w| anchored(w)) else { return false };
    target.layout = target.layout.take().map(|l| layout_insert_beside(l, anchor_block, moved, direction, side));
    target.floating_layers.extend(
        source
            .floating_layers
            .iter()
            .cloned()
            .map(|layer| icebow_proto::RexFloatingLayerInfo { minimized: false, ..layer }),
    );
    target.focused_block_id = source.focused_block_id.clone().or_else(|| source.block_ids.first().cloned());
    target.zoomed_block_id = None;
    rebuild_window_block_ids(target);
    s.active_window_id = Some(target.window_id.clone());
    true
}

/// Puts `block` in a window of its own. Returns false when it is gone or already alone.
pub(super) fn break_pane(s: &mut RexSessionInfo, block: &str) -> bool {
    if window_of(s, block).is_none_or(|w| w.block_ids.len() < 2) {
        return false;
    }
    lift_block(s, block);
    push_solo_window(s, block);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
