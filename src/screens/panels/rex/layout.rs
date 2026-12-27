//! Pure window & split-pane geometry, divider extraction, spatial focus navigation, and 5-zone
//! drag-to-rearrange hit testing for Rex sessions.

use crate::i18n::tr_string;
use std::collections::{HashMap, HashSet};

use icebow_proto::{
    RexHostDetail, RexLayoutNode, RexListSnapshot, RexSessionInfo, RexSplitDirection, RexSplitSide, RexWindowInfo,
    clean_rex_pwd,
};

use super::{RexPaneRow, RexRowState, RexTarget, disambiguate_pane_titles, is_terminal_block, pane_tab_base_title};
pub use crate::ui::pane_stage::PaneDropZone as DropZone;
use crate::ui::pane_stage::{PaneDropPreview, hit_test_rect_drop_zone, hit_test_rect_split_zone};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub(super) const WHOLE: Self = Self { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    pub(super) fn split(self, direction: RexSplitDirection, ratio: f32) -> (Self, Self) {
        let r = ratio.clamp(0.05, 0.95);
        match direction {
            RexSplitDirection::Horizontal => {
                let first = self.w * r;
                (Self { w: first, ..self }, Self { x: self.x + first, w: self.w - first, ..self })
            }
            RexSplitDirection::Vertical => {
                let first = self.h * r;
                (Self { h: first, ..self }, Self { y: self.y + first, h: self.h - first, ..self })
            }
        }
    }

    pub(super) fn center(self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub(super) fn contains(self, nx: f32, ny: f32) -> bool {
        nx >= self.x && nx <= self.x + self.w && ny >= self.y && ny <= self.y + self.h
    }
}

/// Direction for spatial focus navigation (`Cmd+Option+Arrow` / `Ctrl+Shift+Arrow`) across Rex split panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDir {
    Left,
    Right,
    Up,
    Down,
}

/// One floating layer inside a Rex window, ordered back-to-front.
#[derive(Debug, Clone, PartialEq)]
pub struct RexFloatingLayerView {
    pub layer_id: String,
    pub bounds: Rect,
    pub minimized: bool,
    pub panes: Vec<RexPaneRow>,
}

/// Floating metadata attached to a [`PaneSlot`] when the pane lives in a floating layer.
#[derive(Debug, Clone, PartialEq)]
pub struct FloatingSlot {
    pub layer_id: String,
    pub minimized: bool,
    pub z_index: usize,
}

/// Default normalized `[x, y, w, h]` bounds for newly floated panes, gently staggered by index
/// (shared with the built-in Terminal via [`crate::ui::pane_stage::default_float_bounds`]).
pub fn default_float_bounds(existing_floating: usize) -> [f32; 4] {
    crate::ui::pane_stage::default_float_bounds(existing_floating)
}

/// One Rex window (tab) inside a session, with its tiled split tree, floating layers, and resolved terminal panes.
#[derive(Debug, Clone, PartialEq)]
pub struct RexWindowView {
    pub window_id: String,
    pub label: String,
    pub focused_block_id: Option<String>,
    pub zoomed_block_id: Option<String>,
    pub layout: Option<RexLayoutNode>,
    pub floating_layers: Vec<RexFloatingLayerView>,
    pub panes: Vec<RexPaneRow>,
    /// True when backed by a real Rex server window (`session.view`); false when synthesized from
    /// flat `session.list_blocks` fallback.
    pub server_window: bool,
}

impl RexWindowView {
    pub(super) fn primary_pane(&self) -> Option<&RexPaneRow> {
        if let Some(ref fid) = self.focused_block_id
            && let Some(found) = self.panes.iter().find(|p| &p.target.block_id == fid)
        {
            return Some(found);
        }
        self.panes.first()
    }

    pub(super) fn contains_block(&self, block_id: &str) -> bool {
        self.panes.iter().any(|p| p.target.block_id == block_id)
    }

    pub(super) fn tiled_pane_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(ref layout) = self.layout {
            collect_leaf_ids(layout, &mut ids);
        }
        ids
    }

    pub(super) fn tiled_pane_count(&self) -> usize {
        self.tiled_pane_ids().len()
    }

    pub(super) fn first_tiled_block_id(&self) -> Option<String> {
        self.layout.as_ref().map(|tree| first_leaf_id(tree).to_owned())
    }

    pub(super) fn is_floating_block(&self, block_id: &str) -> bool {
        self.floating_layers.iter().any(|layer| layer.panes.iter().any(|p| p.target.block_id == block_id))
    }

    pub(super) fn aggregate_state(&self) -> RexRowState {
        self.panes
            .iter()
            .map(|p| RexRowState::from_raw(p.program_state.as_deref()))
            .min_by_key(|s| s.rank())
            .unwrap_or(RexRowState::Idle)
    }
}

/// Layout slot for one terminal pane inside the active Rex window.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneSlot {
    pub pane: RexPaneRow,
    pub rect: Rect,
    pub focused: bool,
    pub split: bool,
    pub zoomed: bool,
    pub visible: bool,
    pub floating: Option<FloatingSlot>,
    pub can_float: bool,
    pub can_zoom: bool,
}

/// Draggable split divider between two subtrees in the active Rex window.
#[derive(Debug, Clone, PartialEq)]
pub struct SplitDivider {
    pub key: String,
    pub direction: RexSplitDirection,
    pub within: Rect,
    pub ratio: f32,
    pub before_block_id: String,
    pub after_block_id: String,
}

/// Active drop target preview computed during drag-to-rearrange.
#[derive(Debug, Clone, PartialEq)]
pub struct DropTarget {
    pub anchor_block_id: String,
    pub zone: DropZone,
    pub preview_rect: Rect,
}

impl DropTarget {
    fn at(slot: &PaneSlot, drop: PaneDropPreview) -> Self {
        let [x, y, w, h] = drop.preview_rect;
        Self { anchor_block_id: slot.pane.target.block_id.clone(), zone: drop.zone, preview_rect: Rect { x, y, w, h } }
    }

    pub(super) fn preview(&self) -> PaneDropPreview {
        let r = self.preview_rect;
        PaneDropPreview { zone: self.zone, preview_rect: [r.x, r.y, r.w, r.h] }
    }

    pub(super) fn split_placement(&self) -> Option<(RexSplitDirection, RexSplitSide)> {
        match self.zone {
            DropZone::Left => Some((RexSplitDirection::Horizontal, RexSplitSide::Before)),
            DropZone::Right => Some((RexSplitDirection::Horizontal, RexSplitSide::After)),
            DropZone::Top => Some((RexSplitDirection::Vertical, RexSplitSide::Before)),
            DropZone::Bottom => Some((RexSplitDirection::Vertical, RexSplitSide::After)),
            DropZone::Swap => None,
        }
    }
}

/// Builds the ordered list of windows (tabs) for one Rex session.
///
/// Uses Rex's real `session.view` window + split tree when present, falling back cleanly to one
/// single-pane window per terminal block when connected to an older Rex server or legacy fixture.
pub fn session_windows(
    list: &RexListSnapshot,
    host_id: &str,
    host_label: &str,
    session_id: &str,
) -> Vec<RexWindowView> {
    let Some(host) = list.hosts.iter().find(|h| h.id == host_id || h.label.eq_ignore_ascii_case(host_label)) else {
        return Vec::new();
    };
    let Some(sess) = host.sessions.iter().find(|s| s.session_id == session_id) else {
        return Vec::new();
    };
    windows_for_session(host, sess)
}

pub(super) fn session_windows_for_host(
    icebow_host: crate::host::Host,
    list: &RexListSnapshot,
    host_id: &str,
    host_label: &str,
    session_id: &str,
) -> Vec<RexWindowView> {
    let Some(host) = list.hosts.iter().find(|h| h.id == host_id || h.label.eq_ignore_ascii_case(host_label)) else {
        return Vec::new();
    };
    let Some(sess) = host.sessions.iter().find(|s| s.session_id == session_id) else {
        return Vec::new();
    };
    let resolved_label = super::rex_detail_display_label(icebow_host, host, false);
    windows_for_session_labeled(host, &resolved_label, sess)
}

/// Builds the ordered list of windows (tabs) for a resolved `(host, session)` pair.
pub(super) fn windows_for_session(host: &RexHostDetail, sess: &RexSessionInfo) -> Vec<RexWindowView> {
    windows_for_session_labeled(host, &host.label, sess)
}

pub(super) fn windows_for_session_labeled(
    host: &RexHostDetail,
    host_label: &str,
    sess: &RexSessionInfo,
) -> Vec<RexWindowView> {
    let mut block_map: HashMap<&str, RexPaneRow> = HashMap::new();
    let mut flat_panes: Vec<RexPaneRow> = Vec::new();
    for blk in &sess.blocks {
        if !is_terminal_block(blk) {
            continue;
        }
        let row = RexPaneRow {
            target: RexTarget {
                host_id: host.id.clone(),
                host_label: host_label.to_owned(),
                session_id: sess.session_id.clone(),
                session_label: sess.label.clone(),
                block_id: blk.block_id.clone(),
                block_label: blk.label.clone(),
            },
            title: blk.title.clone(),
            pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()),
            program_state: blk.program_state.clone(),
            program_kind: blk.program_kind.clone(),
            program_detail: blk.program_detail.clone(),
            process: blk.process.clone(),
            process_ancestors: blk.process_ancestors.clone(),
        };
        block_map.insert(blk.block_id.as_str(), row.clone());
        flat_panes.push(row);
    }

    if sess.windows.is_empty() {
        return flat_panes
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
    }

    let mut windows = Vec::with_capacity(sess.windows.len());
    let mut placed: HashMap<String, ()> = HashMap::new();
    for win in &sess.windows {
        if let Some(view) = build_window_view(win, &block_map) {
            for p in &view.panes {
                placed.insert(p.target.block_id.clone(), ());
            }
            windows.push(view);
        }
    }

    // Any terminal blocks not referenced in `session.view` (e.g. transiently creating) still appear
    // so nothing disappears unexpectedly.
    for pane in flat_panes {
        if !placed.contains_key(&pane.target.block_id) {
            let id = pane.target.block_id.clone();
            windows.push(RexWindowView {
                window_id: id.clone(),
                label: String::new(),
                focused_block_id: Some(id.clone()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: id }),
                floating_layers: Vec::new(),
                panes: vec![pane],
                server_window: false,
            });
        }
    }
    windows
}

fn build_window_view(win: &RexWindowInfo, block_map: &HashMap<&str, RexPaneRow>) -> Option<RexWindowView> {
    let mut floating_layers = Vec::new();
    let mut floating_ids: HashSet<String> = HashSet::new();
    for layer in &win.floating_layers {
        let mut layer_ids = Vec::new();
        if let Some(tree) = layer.layout.clone().and_then(|node| prune_missing_blocks(node, block_map)) {
            collect_leaf_ids(&tree, &mut layer_ids);
        } else {
            for id in &layer.block_ids {
                if block_map.contains_key(id.as_str()) {
                    layer_ids.push(id.clone());
                }
            }
        }
        let layer_panes: Vec<RexPaneRow> =
            layer_ids.iter().filter_map(|id| block_map.get(id.as_str()).cloned()).collect();
        if layer_panes.is_empty() {
            continue;
        }
        for p in &layer_panes {
            floating_ids.insert(p.target.block_id.clone());
        }
        let [x, y, w, h] = layer.bounds;
        floating_layers.push(RexFloatingLayerView {
            layer_id: layer.layer_id.clone(),
            bounds: Rect { x, y, w, h },
            minimized: layer.minimized,
            panes: layer_panes,
        });
    }

    let layout = win.layout.clone().and_then(|node| prune_missing_blocks(node, block_map));
    let mut tiled_ids = Vec::new();
    if let Some(ref tree) = layout {
        collect_leaf_ids(tree, &mut tiled_ids);
    } else {
        for id in &win.block_ids {
            if !floating_ids.contains(id) && block_map.contains_key(id.as_str()) {
                tiled_ids.push(id.clone());
            }
        }
    }
    let tiled_layout = layout.or_else(|| (!tiled_ids.is_empty()).then(|| balanced_horizontal_layout(&tiled_ids)));

    let mut panes: Vec<RexPaneRow> = tiled_ids.iter().filter_map(|id| block_map.get(id.as_str()).cloned()).collect();
    for layer in &floating_layers {
        for p in &layer.panes {
            if !panes.iter().any(|existing| existing.target.block_id == p.target.block_id) {
                panes.push(p.clone());
            }
        }
    }
    if panes.is_empty() {
        return None;
    }
    let focused_block_id = win
        .focused_block_id
        .clone()
        .filter(|id| panes.iter().any(|p| &p.target.block_id == id))
        .or_else(|| panes.first().map(|p| p.target.block_id.clone()));
    let zoomed_block_id = win.zoomed_block_id.clone().filter(|id| tiled_ids.iter().any(|b| b == id));
    Some(RexWindowView {
        window_id: win.window_id.clone(),
        label: win.label.clone(),
        focused_block_id,
        zoomed_block_id,
        layout: tiled_layout,
        floating_layers,
        panes,
        server_window: true,
    })
}

fn prune_missing_blocks(node: RexLayoutNode, block_map: &HashMap<&str, RexPaneRow>) -> Option<RexLayoutNode> {
    match node {
        RexLayoutNode::Block { block_id } => {
            block_map.contains_key(block_id.as_str()).then_some(RexLayoutNode::Block { block_id })
        }
        RexLayoutNode::Split { split_id, direction, ratio, before, after } => {
            match (prune_missing_blocks(*before, block_map), prune_missing_blocks(*after, block_map)) {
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

fn balanced_horizontal_layout(ids: &[String]) -> RexLayoutNode {
    debug_assert!(!ids.is_empty());
    if ids.len() == 1 {
        return RexLayoutNode::Block { block_id: ids[0].clone() };
    }
    let mid = ids.len() / 2;
    RexLayoutNode::Split {
        split_id: String::new(),
        direction: RexSplitDirection::Horizontal,
        ratio: mid as f32 / ids.len() as f32,
        before: Box::new(balanced_horizontal_layout(&ids[..mid])),
        after: Box::new(balanced_horizontal_layout(&ids[mid..])),
    }
}

fn collect_leaf_ids(node: &RexLayoutNode, out: &mut Vec<String>) {
    match node {
        RexLayoutNode::Block { block_id } => out.push(block_id.clone()),
        RexLayoutNode::Split { before, after, .. } => {
            collect_leaf_ids(before, out);
            collect_leaf_ids(after, out);
        }
    }
}

fn first_leaf_id(node: &RexLayoutNode) -> &str {
    match node {
        RexLayoutNode::Block { block_id } => block_id.as_str(),
        RexLayoutNode::Split { before, .. } => first_leaf_id(before),
    }
}

/// Computes normalized pane rectangles (tiled + floating) and draggable split dividers for one Rex window.
pub fn compute_window_slots(window: &RexWindowView, active_block_id: &str) -> (Vec<PaneSlot>, Vec<SplitDivider>) {
    let pane_by_id: HashMap<&str, &RexPaneRow> = window.panes.iter().map(|p| (p.target.block_id.as_str(), p)).collect();

    let mut raw_slots: Vec<(String, Rect)> = Vec::with_capacity(window.panes.len());
    let mut dividers: Vec<SplitDivider> = Vec::new();
    if let Some(ref layout) = window.layout {
        walk_layout(layout, Rect::WHOLE, &mut raw_slots, &mut dividers);
    }

    let tiled_count = raw_slots.len();
    let multi_pane = window.panes.len() > 1;
    let can_float_tiled = tiled_count > 1;
    let can_zoom_tiled = tiled_count > 1;
    let zoomed = window.zoomed_block_id.as_deref().filter(|_| tiled_count > 1);

    let mut slots: Vec<PaneSlot> = if let Some(zoom_id) = zoomed {
        dividers.clear();
        raw_slots
            .into_iter()
            .filter_map(|(block_id, rect)| {
                let pane = (*pane_by_id.get(block_id.as_str())?).clone();
                let is_zoomed = block_id == zoom_id;
                Some(PaneSlot {
                    pane,
                    rect: if is_zoomed { Rect::WHOLE } else { rect },
                    focused: block_id == active_block_id,
                    split: multi_pane,
                    zoomed: is_zoomed,
                    visible: is_zoomed,
                    floating: None,
                    can_float: can_float_tiled,
                    can_zoom: can_zoom_tiled,
                })
            })
            .collect()
    } else {
        raw_slots
            .into_iter()
            .filter_map(|(block_id, rect)| {
                let pane = (*pane_by_id.get(block_id.as_str())?).clone();
                Some(PaneSlot {
                    pane,
                    rect,
                    focused: block_id == active_block_id,
                    split: multi_pane,
                    zoomed: false,
                    visible: true,
                    floating: None,
                    can_float: can_float_tiled,
                    can_zoom: can_zoom_tiled,
                })
            })
            .collect()
    };

    for (z_index, layer) in window.floating_layers.iter().enumerate() {
        for pane in &layer.panes {
            let block_id = &pane.target.block_id;
            slots.push(PaneSlot {
                pane: pane.clone(),
                rect: layer.bounds,
                focused: block_id == active_block_id,
                split: true,
                zoomed: false,
                visible: !layer.minimized,
                floating: Some(FloatingSlot { layer_id: layer.layer_id.clone(), minimized: layer.minimized, z_index }),
                can_float: tiled_count >= 1,
                can_zoom: false,
            });
        }
    }

    (slots, dividers)
}

fn walk_layout(node: &RexLayoutNode, rect: Rect, slots: &mut Vec<(String, Rect)>, dividers: &mut Vec<SplitDivider>) {
    match node {
        RexLayoutNode::Block { block_id } => slots.push((block_id.clone(), rect)),
        RexLayoutNode::Split { split_id, direction, ratio, before, after } => {
            let ratio = ratio.clamp(0.05, 0.95);
            let before_id = first_leaf_id(before).to_owned();
            let after_id = first_leaf_id(after).to_owned();
            let key = if !split_id.is_empty() {
                split_id.clone()
            } else {
                format!("{}:{before_id}:{after_id}", direction.as_rex_str())
            };
            dividers.push(SplitDivider {
                key,
                direction: *direction,
                within: rect,
                ratio,
                before_block_id: before_id,
                after_block_id: after_id,
            });
            let (first_rect, second_rect) = rect.split(*direction, ratio);
            walk_layout(before, first_rect, slots, dividers);
            walk_layout(after, second_rect, slots, dividers);
        }
    }
}

/// Finds the nearest visible sibling pane in `dir` from `from_block_id`.
pub fn neighbor_in_direction(slots: &[PaneSlot], from_block_id: &str, dir: FocusDir) -> Option<RexTarget> {
    let origin = slots.iter().find(|s| s.visible && s.pane.target.block_id == from_block_id)?;
    let (ox, oy) = origin.rect.center();
    let mut best: Option<(f32, &PaneSlot)> = None;

    for cand in slots.iter().filter(|s| s.visible && s.pane.target.block_id != from_block_id) {
        let (cx, cy) = cand.rect.center();
        let (primary, cross, overlap) = match dir {
            FocusDir::Left => {
                if cx >= ox - 0.001 {
                    continue;
                }
                let gap = (origin.rect.x - (cand.rect.x + cand.rect.w)).max(0.0);
                let ov =
                    (origin.rect.y + origin.rect.h).min(cand.rect.y + cand.rect.h) - origin.rect.y.max(cand.rect.y);
                (gap + (ox - cx) * 0.25, (cy - oy).abs(), ov)
            }
            FocusDir::Right => {
                if cx <= ox + 0.001 {
                    continue;
                }
                let gap = (cand.rect.x - (origin.rect.x + origin.rect.w)).max(0.0);
                let ov =
                    (origin.rect.y + origin.rect.h).min(cand.rect.y + cand.rect.h) - origin.rect.y.max(cand.rect.y);
                (gap + (cx - ox) * 0.25, (cy - oy).abs(), ov)
            }
            FocusDir::Up => {
                if cy >= oy - 0.001 {
                    continue;
                }
                let gap = (origin.rect.y - (cand.rect.y + cand.rect.h)).max(0.0);
                let ov =
                    (origin.rect.x + origin.rect.w).min(cand.rect.x + cand.rect.w) - origin.rect.x.max(cand.rect.x);
                (gap + (oy - cy) * 0.25, (cx - ox).abs(), ov)
            }
            FocusDir::Down => {
                if cy <= oy + 0.001 {
                    continue;
                }
                let gap = (cand.rect.y - (origin.rect.y + origin.rect.h)).max(0.0);
                let ov =
                    (origin.rect.x + origin.rect.w).min(cand.rect.x + cand.rect.w) - origin.rect.x.max(cand.rect.x);
                (gap + (cy - oy) * 0.25, (cx - ox).abs(), ov)
            }
        };
        // A pane that shares no edge span with the origin is diagonal to it, not in `dir`.
        if overlap <= 0.001 {
            continue;
        }
        let score = primary + cross * 0.15;
        if best.is_none_or(|(best_score, _)| score < best_score) {
            best = Some((score, cand));
        }
    }
    best.map(|(_, slot)| slot.pane.target.clone())
}

/// Computes the 5-zone drag-to-rearrange drop target (`Left`, `Right`, `Top`, `Bottom`, or `Swap`)
/// for normalized cursor coordinates `(nx, ny)` in `0.0..=1.0`, delegating to the shared
/// [`hit_test_rect_drop_zone`].
pub fn hit_test_drop_target(slots: &[PaneSlot], dragged_block_id: &str, nx: f32, ny: f32) -> Option<DropTarget> {
    if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
        return None;
    }
    let target = slots.iter().find(|s| {
        s.visible && s.floating.is_none() && s.pane.target.block_id != dragged_block_id && s.rect.contains(nx, ny)
    })?;
    let r = target.rect;
    Some(DropTarget::at(target, hit_test_rect_drop_zone([r.x, r.y, r.w, r.h], nx, ny)?))
}

/// Which half of which tiled pane a tab dragged to `(nx, ny)` over the shown window would take.
pub(super) fn hit_test_tab_drop_target(slots: &[PaneSlot], nx: f32, ny: f32) -> Option<DropTarget> {
    let target = slots.iter().find(|s| s.visible && s.floating.is_none() && s.rect.contains(nx, ny))?;
    let r = target.rect;
    Some(DropTarget::at(target, hit_test_rect_split_zone([r.x, r.y, r.w, r.h], nx, ny)?))
}

/// True when `label` looks like Rex's auto-generated default window name (e.g. `"Window 89abcdef"`).
pub(super) fn is_default_window_label(label: &str) -> bool {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix("Window ") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit() || c.is_ascii_digit());
    }
    false
}

/// Computes distinct, compact titles for Rex window tabs (disambiguating duplicates and appending
/// `+N` when a window contains multiple split panes, matching Icebow's native Terminal tabs).
pub fn disambiguate_window_titles(windows: &[RexWindowView]) -> Vec<String> {
    if windows.iter().all(|w| !w.server_window && w.panes.len() == 1) {
        let flat: Vec<RexPaneRow> = windows.iter().filter_map(|w| w.panes.first().cloned()).collect();
        return disambiguate_pane_titles(&flat);
    }

    let bases: Vec<String> = windows
        .iter()
        .map(|win| {
            if !is_default_window_label(&win.label) {
                return win.label.trim().to_owned();
            }
            win.primary_pane().map(pane_tab_base_title).unwrap_or_else(|| tr_string("app.rex_layout.shell"))
        })
        .collect();

    let mut counts: HashMap<&str, usize> = HashMap::new();
    for base in &bases {
        *counts.entry(base.as_str()).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    bases
        .iter()
        .zip(windows.iter())
        .map(|(base, win)| {
            let named = if counts.get(base.as_str()).copied().unwrap_or(0) > 1 {
                let idx = seen.entry(base.as_str()).or_default();
                *idx += 1;
                format!("{base} {idx}")
            } else {
                base.clone()
            };
            if win.panes.len() > 1 { format!("{named} +{}", win.panes.len() - 1) } else { named }
        })
        .collect()
}

/// Picks the next pane to focus after closing an entire window tab.
pub fn fallback_after_window_close(windows: &[RexWindowView], closed_window_id: &str) -> Option<RexTarget> {
    let idx = windows.iter().position(|w| w.window_id == closed_window_id)?;
    let neighbor = if idx + 1 < windows.len() {
        windows.get(idx + 1)
    } else if idx > 0 {
        windows.get(idx - 1)
    } else {
        None
    }?;
    neighbor.primary_pane().map(|p| p.target.clone())
}

/// Picks the next pane to focus after closing one block: prefers a sibling in the SAME window,
/// then falls back to another window in the session.
pub fn fallback_after_pane_close(windows: &[RexWindowView], closed_block_id: &str) -> Option<RexTarget> {
    if let Some(win_idx) = windows.iter().position(|w| w.contains_block(closed_block_id)) {
        let win = &windows[win_idx];
        if let Some(pos) = win.panes.iter().position(|p| p.target.block_id == closed_block_id) {
            if let Some(next) = win.panes.get(pos + 1) {
                return Some(next.target.clone());
            }
            if pos > 0
                && let Some(prev) = win.panes.get(pos - 1)
            {
                return Some(prev.target.clone());
            }
        }
        return fallback_after_window_close(windows, &win.window_id);
    }
    None
}
