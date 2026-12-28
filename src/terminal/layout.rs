use std::collections::HashMap;

use icebow_proto::{SessionId, Shell, TerminalId};

pub(crate) use crate::ui::pane_stage::PaneDropZone as DropZone;
use crate::ui::pane_stage::{FLOAT_MIN_SHARE, PaneDropPreview, hit_test_rect_drop_zone, hit_test_rect_split_zone};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct PaneId(pub u64);

impl PaneId {
    pub(crate) fn tag(self) -> String {
        format!("pane-{}", self.0)
    }

    pub(crate) fn of_tag(tag: &str) -> Option<PaneId> {
        tag.strip_prefix("pane-")?.parse().ok().map(PaneId)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Across {
    Right,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub(crate) const WHOLE: Rect = Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    fn split(self, across: Across, at: f32) -> (Rect, Rect) {
        match across {
            Across::Right => {
                let first = self.w * at;
                (Rect { w: first, ..self }, Rect { x: self.x + first, w: self.w - first, ..self })
            }
            Across::Down => {
                let first = self.h * at;
                (Rect { h: first, ..self }, Rect { y: self.y + first, h: self.h - first, ..self })
            }
        }
    }

    fn middle(self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub(crate) fn contains(self, nx: f32, ny: f32) -> bool {
        nx >= self.x && nx <= self.x + self.w && ny >= self.y && ny <= self.y + self.h
    }
}

/// Floating metadata attached to a [`Slot`] when the pane lives in a floating overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FloatingSlot {
    pub minimized: bool,
    pub z_index: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct FloatingPane {
    id: PaneId,
    shell: Option<TerminalId>,
    bounds: Rect,
    minimized: bool,
}

/// Default normalized `[x, y, w, h]` bounds for newly floated panes, gently staggered by index
/// (shared with Rex via [`crate::ui::pane_stage::default_float_bounds`]).
pub(crate) fn default_float_bounds(existing_floating: usize) -> Rect {
    let [x, y, w, h] = crate::ui::pane_stage::default_float_bounds(existing_floating);
    Rect { x, y, w, h }
}

/// Active drop target preview computed during drag-to-rearrange.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DropTarget {
    pub anchor_pane: PaneId,
    pub zone: DropZone,
    pub preview_rect: Rect,
}

impl DropTarget {
    pub(crate) fn preview(&self) -> PaneDropPreview {
        let r = self.preview_rect;
        PaneDropPreview { zone: self.zone, preview_rect: [r.x, r.y, r.w, r.h] }
    }

    /// Returns `(across, before)` for directional splits, or `None` for swap.
    pub(crate) fn split_placement(&self) -> Option<(Across, bool)> {
        match self.zone {
            DropZone::Left => Some((Across::Right, true)),
            DropZone::Right => Some((Across::Right, false)),
            DropZone::Top => Some((Across::Down, true)),
            DropZone::Bottom => Some((Across::Down, false)),
            DropZone::Swap => None,
        }
    }
}

/// Computes the 5-zone drag-to-rearrange drop target (`Left`, `Right`, `Top`, `Bottom`, or `Swap`)
/// for normalized cursor coordinates `(nx, ny)` in `0.0..=1.0`, delegating to the shared
/// [`hit_test_rect_drop_zone`].
pub(crate) fn hit_test_drop_target(slots: &[Slot], dragged_pane: PaneId, nx: f32, ny: f32) -> Option<DropTarget> {
    if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
        return None;
    }
    let target =
        slots.iter().find(|s| s.shown && s.floating.is_none() && s.pane != dragged_pane && s.rect.contains(nx, ny))?;
    let r = target.rect;
    let preview = hit_test_rect_drop_zone([r.x, r.y, r.w, r.h], nx, ny)?;
    let [px, py, pw, ph] = preview.preview_rect;
    Some(DropTarget { anchor_pane: target.pane, zone: preview.zone, preview_rect: Rect { x: px, y: py, w: pw, h: ph } })
}

/// Computes the 4-zone directional split drop target (`Left`, `Right`, `Top`, or `Bottom`) when
/// dragging tab `dragged_tab` over normalized stage coordinates `(nx, ny)` in `0.0..=1.0`.
/// Returns `None` outside the stage, for pinned tabs, or when `dragged_tab` is already shown.
pub(crate) fn hit_test_tab_drop_target(
    slots: &[Slot],
    heads: &[TabHead],
    dragged_tab: PaneId,
    nx: f32,
    ny: f32,
) -> Option<DropTarget> {
    if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
        return None;
    }
    let dragged = heads.iter().find(|h| h.first == dragged_tab)?;
    if dragged.pinned {
        return None;
    }
    let target =
        slots.iter().find(|s| s.shown && s.floating.is_none() && s.tab != dragged.at && s.rect.contains(nx, ny))?;
    let r = target.rect;
    let preview = hit_test_rect_split_zone([r.x, r.y, r.w, r.h], nx, ny)?;
    let [px, py, pw, ph] = preview.preview_rect;
    Some(DropTarget { anchor_pane: target.pane, zone: preview.zone, preview_rect: Rect { x: px, y: py, w: pw, h: ph } })
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Pane { id: PaneId, shell: Option<TerminalId> },
    Split { across: Across, at: f32, first: Box<Node>, second: Box<Node> },
}

impl Node {
    fn panes(&self, rect: Rect, into: &mut Vec<(PaneId, Option<TerminalId>, Rect)>) {
        match self {
            Node::Pane { id, shell } => into.push((*id, shell.clone(), rect)),
            Node::Split { across, at, first, second } => {
                let (one, two) = rect.split(*across, *at);
                first.panes(one, into);
                second.panes(two, into);
            }
        }
    }

    fn dividers(&self, rect: Rect, path: &mut Vec<bool>, into: &mut Vec<Divider>) {
        if let Node::Split { across, at, first, second } = self {
            let (one, two) = rect.split(*across, *at);
            into.push(Divider { path: path.clone(), across: *across, within: rect, at: *at });
            path.push(false);
            first.dividers(one, path, into);
            path.pop();
            path.push(true);
            second.dividers(two, path, into);
            path.pop();
        }
    }

    fn contains(&self, pane: PaneId) -> bool {
        match self {
            Node::Pane { id, .. } => *id == pane,
            Node::Split { first, second, .. } => first.contains(pane) || second.contains(pane),
        }
    }

    fn find(&mut self, pane: PaneId) -> Option<&mut Node> {
        match self {
            Node::Pane { id, .. } if *id == pane => Some(self),
            Node::Pane { .. } => None,
            Node::Split { first, second, .. } => first.find(pane).or_else(|| second.find(pane)),
        }
    }

    fn without(self, pane: PaneId) -> Option<Node> {
        match self {
            Node::Pane { id, .. } if id == pane => None,
            Node::Pane { .. } => Some(self),
            Node::Split { across, at, first, second } => match (first.without(pane), second.without(pane)) {
                (Some(first), Some(second)) => {
                    Some(Node::Split { across, at, first: Box::new(first), second: Box::new(second) })
                }
                (one, two) => one.or(two),
            },
        }
    }

    fn at_path(&mut self, path: &[bool]) -> Option<&mut Node> {
        match (path.split_first(), self) {
            (None, node) => Some(node),
            (Some((second, rest)), Node::Split { first, second: other, .. }) => {
                if *second {
                    other.at_path(rest)
                } else {
                    first.at_path(rest)
                }
            }
            (Some(_), Node::Pane { .. }) => None,
        }
    }

    fn first_pane(&self) -> PaneId {
        match self {
            Node::Pane { id, .. } => *id,
            Node::Split { first, .. } => first.first_pane(),
        }
    }

    fn pane_count(&self) -> usize {
        match self {
            Node::Pane { .. } => 1,
            Node::Split { first, second, .. } => first.pane_count() + second.pane_count(),
        }
    }

    fn shell_of(&self, pane: PaneId) -> Option<Option<TerminalId>> {
        match self {
            Node::Pane { id, shell } if *id == pane => Some(shell.clone()),
            Node::Pane { .. } => None,
            Node::Split { first, second, .. } => first.shell_of(pane).or_else(|| second.shell_of(pane)),
        }
    }

    fn split_at(&mut self, anchor: PaneId, inserted: Node, across: Across, before: bool) -> bool {
        let Some(node) = self.find(anchor) else { return false };
        let existing = std::mem::replace(node, Node::Pane { id: anchor, shell: None });
        let (first, second) = if before { (inserted, existing) } else { (existing, inserted) };
        *node = Node::Split { across, at: 0.5, first: Box::new(first), second: Box::new(second) };
        true
    }

    fn swap_leaves(&mut self, a: PaneId, a_shell: &Option<TerminalId>, b: PaneId, b_shell: &Option<TerminalId>) {
        match self {
            Node::Pane { id, shell } if *id == a => {
                *id = b;
                *shell = b_shell.clone();
            }
            Node::Pane { id, shell } if *id == b => {
                *id = a;
                *shell = a_shell.clone();
            }
            Node::Pane { .. } => {}
            Node::Split { first, second, .. } => {
                first.swap_leaves(a, a_shell, b, b_shell);
                second.swap_leaves(a, a_shell, b, b_shell);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Divider {
    pub path: Vec<bool>,
    pub across: Across,
    pub within: Rect,
    pub at: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DraftGeometry {
    pub rects: HashMap<PaneId, Rect>,
    pub dividers: HashMap<Vec<bool>, Divider>,
}

pub(crate) fn clamp_split_share(at: f32) -> f32 {
    at.clamp(LEAST_SHARE, 1.0 - LEAST_SHARE)
}

#[derive(Debug, Clone, PartialEq)]
struct Tab {
    id: PaneId,
    root: Node,
    floating: Vec<FloatingPane>,
    focus: PaneId,
    pinned: bool,
    zoomed: Option<PaneId>,
}

impl Tab {
    fn single(id: PaneId, shell: Option<TerminalId>, pinned: bool) -> Self {
        Self { id, root: Node::Pane { id, shell }, floating: Vec::new(), focus: id, pinned, zoomed: None }
    }

    fn contains(&self, pane: PaneId) -> bool {
        self.root.contains(pane) || self.floating.iter().any(|f| f.id == pane)
    }

    fn shell_of(&self, pane: PaneId) -> Option<Option<TerminalId>> {
        self.root.shell_of(pane).or_else(|| self.floating.iter().find(|f| f.id == pane).map(|f| f.shell.clone()))
    }

    fn pane_count(&self) -> usize {
        self.root.pane_count() + self.floating.len()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Slot {
    pub tab: usize,
    pub pane: PaneId,
    pub shell: Option<TerminalId>,
    pub rect: Rect,
    pub shown: bool,
    pub visible_in_tab: bool,
    pub focused: bool,
    pub split: bool,
    pub zoomed: bool,
    pub floating: Option<FloatingSlot>,
    pub can_float: bool,
    pub can_zoom: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TabHead {
    pub at: usize,
    pub pinned: bool,
    pub first: PaneId,
    pub panes: usize,
    pub shell: Option<TerminalId>,
    pub split_rects: Vec<(Rect, bool, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    Left,
    Right,
    Up,
    Down,
}

const LEAST_SHARE: f32 = 0.15;

/// Whether a shell has a tab while this session is in view: the person's own always, an agent's
/// only in its own session.
pub(crate) fn in_scope(shell: &Shell, scope: Option<&SessionId>) -> bool {
    !shell.agent || shell.session.as_ref().is_some_and(|session| Some(session) == scope)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Tabs {
    tabs: Vec<Tab>,
    shown: usize,
    next: u64,
}

impl Tabs {
    fn fresh(&mut self) -> PaneId {
        self.next += 1;
        PaneId(self.next)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub(crate) fn shown(&self) -> usize {
        self.shown
    }

    pub(crate) fn focused(&self) -> Option<PaneId> {
        self.tabs.get(self.shown).map(|tab| tab.focus)
    }

    pub(crate) fn focused_shell(&self) -> Option<TerminalId> {
        let tab = self.tabs.get(self.shown)?;
        tab.shell_of(tab.focus).flatten()
    }

    pub(crate) fn new_tab(&mut self) -> PaneId {
        let id = self.fresh();
        self.tabs.push(Tab::single(id, None, false));
        self.shown = self.tabs.len() - 1;
        id
    }

    pub(crate) fn focused_tiled_pane(&self) -> Option<PaneId> {
        let tab = self.tabs.get(self.shown)?;
        Some(if tab.root.contains(tab.focus) { tab.focus } else { tab.root.first_pane() })
    }

    pub(crate) fn split(&mut self, across: Across) -> Option<PaneId> {
        let target = self.focused_tiled_pane()?;
        self.split_pane(target, across)
    }

    pub(crate) fn split_pane(&mut self, pane: PaneId, across: Across) -> Option<PaneId> {
        let tab_idx = self.tabs.iter().position(|tab| tab.root.contains(pane))?;
        let id = self.fresh();
        let tab = &mut self.tabs[tab_idx];
        if !tab.root.split_at(pane, Node::Pane { id, shell: None }, across, false) {
            return None;
        }
        tab.focus = id;
        tab.zoomed = None;
        self.shown = tab_idx;
        Some(id)
    }

    pub(crate) fn toggle_zoom(&mut self, pane: PaneId) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.root.contains(pane)) else { return };
        if !matches!(tab.root, Node::Split { .. }) {
            tab.zoomed = None;
            return;
        }
        if tab.zoomed == Some(pane) {
            tab.zoomed = None;
        } else {
            tab.focus = pane;
            tab.zoomed = Some(pane);
        }
    }

    pub(crate) fn float_pane(&mut self, pane: PaneId) -> bool {
        let Some(tab_idx) = self.tabs.iter().position(|tab| tab.root.contains(pane)) else {
            return false;
        };
        if self.tabs[tab_idx].root.pane_count() <= 1 {
            return false;
        }
        let shell = self.tabs[tab_idx].root.shell_of(pane).flatten();
        let tab = self.tabs.remove(tab_idx);
        let root = tab.root.without(pane).expect("checked pane_count > 1");
        let mut floating = tab.floating;
        let bounds = default_float_bounds(floating.len());
        floating.push(FloatingPane { id: pane, shell, bounds, minimized: false });
        let zoomed = tab.zoomed.filter(|&z| z != pane && matches!(root, Node::Split { .. }));
        self.tabs.insert(tab_idx, Tab { id: tab.id, root, floating, focus: pane, pinned: tab.pinned, zoomed });
        self.shown = tab_idx;
        true
    }

    pub(crate) fn dock_pane(&mut self, pane: PaneId) -> bool {
        let Some(tab_idx) = self.tabs.iter().position(|tab| tab.floating.iter().any(|f| f.id == pane)) else {
            return false;
        };
        let tab = &mut self.tabs[tab_idx];
        let Some(pos) = tab.floating.iter().position(|f| f.id == pane) else {
            return false;
        };
        let fp = tab.floating.remove(pos);
        let anchor = tab.root.first_pane();
        tab.root.split_at(anchor, Node::Pane { id: fp.id, shell: fp.shell }, Across::Right, false);
        tab.focus = fp.id;
        tab.zoomed = None;
        self.shown = tab_idx;
        true
    }

    pub(crate) fn toggle_float(&mut self, pane: PaneId) -> bool {
        if self.tabs.iter().any(|tab| tab.floating.iter().any(|f| f.id == pane)) {
            self.dock_pane(pane)
        } else {
            self.float_pane(pane)
        }
    }

    pub(crate) fn minimize_floating(&mut self, pane: PaneId) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.floating.iter().any(|f| f.id == pane)) else {
            return false;
        };
        if let Some(fp) = tab.floating.iter_mut().find(|f| f.id == pane) {
            fp.minimized = true;
            if tab.focus == pane {
                tab.focus = tab.root.first_pane();
            }
            return true;
        }
        false
    }

    pub(crate) fn restore_floating(&mut self, pane: PaneId) -> bool {
        let Some(tab_idx) = self.tabs.iter().position(|tab| tab.floating.iter().any(|f| f.id == pane)) else {
            return false;
        };
        let tab = &mut self.tabs[tab_idx];
        let Some(pos) = tab.floating.iter().position(|f| f.id == pane) else {
            return false;
        };
        let mut fp = tab.floating.remove(pos);
        fp.minimized = false;
        tab.floating.push(fp);
        tab.focus = pane;
        self.shown = tab_idx;
        true
    }

    pub(crate) fn raise_floating(&mut self, pane: PaneId) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.floating.iter().any(|f| f.id == pane)) else {
            return false;
        };
        let Some(pos) = tab.floating.iter().position(|f| f.id == pane) else {
            return false;
        };
        if pos + 1 < tab.floating.len() {
            let fp = tab.floating.remove(pos);
            tab.floating.push(fp);
            return true;
        }
        false
    }

    pub(crate) fn set_floating_bounds(&mut self, pane: PaneId, bounds: Rect) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.floating.iter().any(|f| f.id == pane)) else {
            return false;
        };
        let Some(fp) = tab.floating.iter_mut().find(|f| f.id == pane) else {
            return false;
        };
        let w = bounds.w.clamp(FLOAT_MIN_SHARE, 1.0);
        let h = bounds.h.clamp(FLOAT_MIN_SHARE, 1.0);
        let x = bounds.x.clamp(0.0, (1.0 - w).max(0.0));
        let y = bounds.y.clamp(0.0, (1.0 - h).max(0.0));
        let clamped = Rect { x, y, w, h };
        if fp.bounds == clamped {
            return false;
        }
        fp.bounds = clamped;
        true
    }

    pub(crate) fn swap_panes(&mut self, a: PaneId, b: PaneId) -> bool {
        if a == b {
            return false;
        }
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.root.contains(a) && tab.root.contains(b)) else {
            return false;
        };
        let (Some(a_shell), Some(b_shell)) = (tab.root.shell_of(a), tab.root.shell_of(b)) else {
            return false;
        };
        tab.root.swap_leaves(a, &a_shell, b, &b_shell);
        tab.focus = a;
        true
    }

    pub(crate) fn move_pane(&mut self, pane: PaneId, anchor: PaneId, across: Across, before: bool) -> bool {
        if pane == anchor {
            return false;
        }
        let Some(tab_idx) = self.tabs.iter().position(|tab| tab.contains(pane) && tab.root.contains(anchor)) else {
            return false;
        };
        let tab = self.tabs.remove(tab_idx);
        let (mut root, floating, moved_shell) = if let Some(pos) = tab.floating.iter().position(|f| f.id == pane) {
            let mut floating = tab.floating;
            let fp = floating.remove(pos);
            (tab.root, floating, fp.shell)
        } else {
            let moved_shell = tab.root.shell_of(pane).flatten();
            let next_root = tab.root.without(pane).expect("anchor != pane remains in root");
            (next_root, tab.floating, moved_shell)
        };
        root.split_at(anchor, Node::Pane { id: pane, shell: moved_shell }, across, before);
        self.tabs.insert(tab_idx, Tab { id: tab.id, root, floating, focus: pane, pinned: tab.pinned, zoomed: None });
        self.shown = tab_idx;
        true
    }

    /// Merges all panes from `source_tab` (identified by its stable [`TabHead::first`] id) into
    /// the tab containing tiled pane `anchor`, splitting `anchor` along `across` (`before` places
    /// `source_tab`'s panes first). Preserves all [`PaneId`]s and [`TerminalId`]s in place so
    /// mounted terminal views never unmount.
    pub(crate) fn merge_tab_into_pane(
        &mut self,
        source_tab: PaneId,
        anchor: PaneId,
        across: Across,
        before: bool,
    ) -> bool {
        let Some(source_idx) = self.tabs.iter().position(|tab| tab.id == source_tab) else {
            return false;
        };
        if self.tabs[source_idx].pinned {
            return false;
        }
        let Some(target_idx) = self.tabs.iter().position(|tab| tab.root.contains(anchor)) else {
            return false;
        };
        if source_idx == target_idx {
            return false;
        }
        let source = self.tabs.remove(source_idx);
        let adjusted_target = if source_idx < target_idx { target_idx - 1 } else { target_idx };
        let target = &mut self.tabs[adjusted_target];
        let split_ok = target.root.split_at(anchor, source.root, across, before);
        debug_assert!(split_ok, "verified target.root.contains(anchor)");
        target.floating.extend(source.floating);
        target.focus = source.focus;
        target.zoomed = None;
        self.shown = adjusted_target;
        true
    }

    /// Moves tiled pane `pane` out of its split into a tab of its own right after the one it left,
    /// and shows it. The agent's own pane stays in its pinned tab, and a pane alone in a tab stays.
    pub(crate) fn break_pane(&mut self, pane: PaneId) -> bool {
        let Some(at) = self.tabs.iter().position(|tab| tab.root.contains(pane)) else {
            return false;
        };
        let tab = &self.tabs[at];
        if tab.root.pane_count() < 2 || (tab.pinned && tab.id == pane) {
            return false;
        }
        let shell = tab.root.shell_of(pane).flatten();
        // A tab goes by the id of its first pane. When that is the pane that leaves, the tab keeps
        // the id with its name, and the new tab gets one of its own.
        let id = if self.has_tab_id(pane) { self.fresh() } else { pane };
        self.close(pane);
        self.tabs[at].zoomed = None;
        self.shown = at + 1;
        self.tabs.insert(self.shown, Tab { id, ..Tab::single(pane, shell, false) });
        true
    }

    pub(crate) fn opened(&mut self, pane: PaneId, shell: TerminalId) -> bool {
        if self.holds(&shell) {
            return false;
        }
        for tab in &mut self.tabs {
            if let Some(Node::Pane { shell: kept, .. }) = tab.root.find(pane) {
                if kept.is_some() {
                    return false;
                }
                *kept = Some(shell);
                return true;
            }
            if let Some(fp) = tab.floating.iter_mut().find(|f| f.id == pane) {
                if fp.shell.is_some() {
                    return false;
                }
                fp.shell = Some(shell);
                return true;
            }
        }
        false
    }

    fn holds(&self, shell: &TerminalId) -> bool {
        self.slots().iter().any(|slot| slot.shell.as_ref() == Some(shell))
    }

    #[cfg(test)]
    fn waiting(&self) -> bool {
        self.slots().iter().any(|slot| slot.shell.is_none())
    }

    /// Takes in the shells the host lists, and the agent's of the session in view only: an agent
    /// shown in its tab is followed there by the next session's.
    #[cfg(test)]
    pub(crate) fn known(&mut self, shells: &[Shell], scope: Option<&SessionId>) -> bool {
        let waiting = self.waiting();
        self.known_with_waiting(shells, scope, waiting)
    }

    pub(crate) fn known_with_waiting(&mut self, shells: &[Shell], scope: Option<&SessionId>, waiting: bool) -> bool {
        let before = self.clone();
        let on_agent = self.tabs.get(self.shown).is_some_and(|tab| tab.pinned);
        let here: Vec<&Shell> = shells.iter().filter(|shell| in_scope(shell, scope)).collect();
        let gone: Vec<PaneId> = self
            .slots()
            .into_iter()
            .filter(|slot| slot.shell.as_ref().is_some_and(|held| here.iter().all(|shell| &shell.id != held)))
            .map(|slot| slot.pane)
            .collect();
        for pane in gone {
            self.close(pane);
        }
        let new: Vec<&Shell> =
            here.into_iter().filter(|shell| !self.holds(&shell.id) && (shell.agent || !waiting)).collect();
        for shell in new {
            let id = self.fresh();
            if shell.agent {
                let at = self.tabs.iter().take_while(|tab| tab.pinned).count();
                self.tabs.insert(at, Tab::single(id, Some(shell.id.clone()), true));
                if self.tabs.len() > 1 && self.shown >= at {
                    self.shown += 1;
                }
            } else {
                self.tabs.push(Tab::single(id, Some(shell.id.clone()), false));
            }
        }
        if on_agent {
            self.show_agent();
        }
        self.shown = self.shown.min(self.tabs.len().saturating_sub(1));
        *self != before
    }

    pub(crate) fn show_agent(&mut self) {
        if self.tabs.first().is_some_and(|tab| tab.pinned) {
            self.shown = 0;
        }
    }

    pub(crate) fn close(&mut self, pane: PaneId) -> Option<TerminalId> {
        let at = self.tabs.iter().position(|tab| tab.contains(pane))?;
        if let Some(pos) = self.tabs[at].floating.iter().position(|f| f.id == pane) {
            let fp = self.tabs[at].floating.remove(pos);
            if self.tabs[at].focus == pane {
                self.tabs[at].focus = self.tabs[at]
                    .floating
                    .iter()
                    .rev()
                    .find(|f| !f.minimized)
                    .map(|f| f.id)
                    .unwrap_or_else(|| self.tabs[at].root.first_pane());
            }
            return fp.shell;
        }
        let shell = self.tabs[at].root.shell_of(pane).flatten();
        let tab = self.tabs.remove(at);
        let (id, focus, pinned, zoomed, mut floating) = (tab.id, tab.focus, tab.pinned, tab.zoomed, tab.floating);
        match tab.root.without(pane) {
            Some(root) => {
                let focus = if focus == pane { root.first_pane() } else { focus };
                let zoomed = zoomed.filter(|&z| z != pane && matches!(root, Node::Split { .. }));
                self.tabs.insert(at, Tab { id, root, floating, focus, pinned, zoomed });
            }
            None if !floating.is_empty() => {
                // Closing the last tiled pane while floating panes remain promotes the topmost
                // floating pane back to the tiled root so the tab stays valid.
                let promoted = floating.pop().unwrap();
                let root = Node::Pane { id: promoted.id, shell: promoted.shell };
                let focus = if focus == pane { promoted.id } else { focus };
                self.tabs.insert(at, Tab { id, root, floating, focus, pinned, zoomed: None });
            }
            None if self.shown > at || self.shown >= self.tabs.len() => {
                self.shown = self.shown.saturating_sub(1);
            }
            None => {}
        }
        shell
    }

    pub(crate) fn has_pane(&self, pane: PaneId) -> bool {
        self.tabs.iter().any(|tab| tab.contains(pane))
    }

    pub(crate) fn has_tab_id(&self, id: PaneId) -> bool {
        self.tabs.iter().any(|tab| tab.id == id)
    }

    pub(crate) fn close_tab(&mut self, at: usize) -> Vec<TerminalId> {
        let Some(tab) = self.tabs.get(at).filter(|tab| !tab.pinned) else { return Vec::new() };
        let mut all = Vec::new();
        tab.root.panes(Rect::WHOLE, &mut all);
        let mut pane_ids: Vec<PaneId> = all.into_iter().map(|(pane, ..)| pane).collect();
        pane_ids.extend(tab.floating.iter().map(|f| f.id));
        pane_ids.into_iter().filter_map(|pane| self.close(pane)).collect()
    }

    /// Returns the focused pane in the active tab when it can be closed via `Cmd+W`.
    /// Returns `None` for the pinned agent pane itself so callers hide the Terminal surface
    /// rather than terminating the agent's live run view.
    pub(crate) fn active_tab_closable_focused(&self) -> Option<PaneId> {
        let tab = self.tabs.get(self.shown)?;
        if tab.pinned && tab.focus == tab.id {
            return None;
        }
        Some(tab.focus)
    }

    pub(crate) fn show(&mut self, at: usize) {
        if at < self.tabs.len() {
            self.shown = at;
        }
    }

    pub(crate) fn focus(&mut self, pane: PaneId) {
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            if tab.root.contains(pane) {
                tab.focus = pane;
                self.shown = at;
                return;
            }
            if let Some(pos) = tab.floating.iter().position(|f| f.id == pane) {
                let mut fp = tab.floating.remove(pos);
                fp.minimized = false;
                tab.floating.push(fp);
                tab.focus = pane;
                self.shown = at;
                return;
            }
        }
    }

    pub(crate) fn focus_terminal(&mut self, terminal: &TerminalId) -> bool {
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            let mut all = Vec::new();
            tab.root.panes(Rect::WHOLE, &mut all);
            if let Some((pane, ..)) = all.into_iter().find(|(_, shell, _)| shell.as_ref() == Some(terminal)) {
                tab.focus = pane;
                self.shown = at;
                return true;
            }
            if let Some(pos) = tab.floating.iter().position(|f| f.shell.as_ref() == Some(terminal)) {
                let mut fp = tab.floating.remove(pos);
                let pane = fp.id;
                fp.minimized = false;
                tab.floating.push(fp);
                tab.focus = pane;
                self.shown = at;
                return true;
            }
        }
        false
    }

    pub(crate) fn step_tab(&mut self, by: isize) {
        if !self.tabs.is_empty() {
            let count = self.tabs.len() as isize;
            self.shown = (self.shown as isize + by).rem_euclid(count) as usize;
        }
    }

    pub(crate) fn go(&mut self, way: Way) {
        let slots: Vec<Slot> = self.slots().into_iter().filter(|slot| slot.shown).collect();
        let Some(from) = slots.iter().find(|slot| slot.focused) else { return };
        let (x, y) = from.rect.middle();
        let ahead = |slot: &&Slot| {
            let (to, from) = (slot.rect, from.rect);
            let beside = to.y < from.y + from.h - 1e-4 && from.y < to.y + to.h - 1e-4;
            let stacked = to.x < from.x + from.w - 1e-4 && from.x < to.x + to.w - 1e-4;
            match way {
                Way::Left => beside && to.x + to.w <= from.x + 1e-4,
                Way::Right => beside && to.x >= from.x + from.w - 1e-4,
                Way::Up => stacked && to.y + to.h <= from.y + 1e-4,
                Way::Down => stacked && to.y >= from.y + from.h - 1e-4,
            }
        };
        let distance = |slot: &&Slot| {
            let (sx, sy) = slot.rect.middle();
            (sx - x).powi(2) + (sy - y).powi(2)
        };
        if let Some(next) = slots.iter().filter(ahead).min_by(|a, b| distance(a).total_cmp(&distance(b))) {
            self.focus(next.pane);
        }
    }

    pub(crate) fn resize(&mut self, path: &[bool], at: f32) {
        let Some(tab) = self.tabs.get_mut(self.shown) else { return };
        if let Some(Node::Split { at: kept, .. }) = tab.root.at_path(path) {
            *kept = clamp_split_share(at);
        }
    }

    /// Computes live pane and divider geometry for the active tab with a provisional split ratio
    /// applied to `path`, without mutating `Tabs` or touching sibling tabs.
    pub(crate) fn preview_geometry(&self, path: &[bool], at: f32) -> DraftGeometry {
        let Some(tab) = self.tabs.get(self.shown) else {
            return DraftGeometry { rects: HashMap::new(), dividers: HashMap::new() };
        };
        let mut root = tab.root.clone();
        if let Some(Node::Split { at: kept, .. }) = root.at_path(path) {
            *kept = clamp_split_share(at);
        }
        let mut panes = Vec::new();
        root.panes(Rect::WHOLE, &mut panes);
        let rects = panes
            .into_iter()
            .map(|(pane, _, rect)| (pane, if tab.zoomed == Some(pane) { Rect::WHOLE } else { rect }))
            .collect();
        let mut raw_dividers = Vec::new();
        if tab.zoomed.is_none() {
            root.dividers(Rect::WHOLE, &mut Vec::new(), &mut raw_dividers);
        }
        let dividers = raw_dividers.into_iter().map(|d| (d.path.clone(), d)).collect();
        DraftGeometry { rects, dividers }
    }

    pub(crate) fn slots(&self) -> Vec<Slot> {
        let mut tiled = Vec::new();
        let mut floating = Vec::new();
        for (at, tab) in self.tabs.iter().enumerate() {
            let mut all = Vec::new();
            tab.root.panes(Rect::WHOLE, &mut all);
            let tiled_count = all.len();
            let multi_pane = tiled_count + tab.floating.len() > 1;
            let can_float_tiled = tiled_count > 1;
            let can_zoom_tiled = tiled_count > 1;
            tiled.extend(all.into_iter().map(|(pane, shell, rect)| {
                let is_zoomed = tab.zoomed == Some(pane);
                let rect = if is_zoomed { Rect::WHOLE } else { rect };
                let visible_in_tab = tab.zoomed.is_none_or(|z| z == pane);
                let shown = at == self.shown && visible_in_tab;
                Slot {
                    tab: at,
                    pane,
                    shell,
                    rect,
                    shown,
                    visible_in_tab,
                    focused: shown && pane == tab.focus,
                    split: multi_pane,
                    zoomed: is_zoomed,
                    floating: None,
                    can_float: can_float_tiled,
                    can_zoom: can_zoom_tiled,
                }
            }));
            for (z_index, fp) in tab.floating.iter().enumerate() {
                let visible_in_tab = !fp.minimized;
                let shown = at == self.shown && visible_in_tab;
                floating.push(Slot {
                    tab: at,
                    pane: fp.id,
                    shell: fp.shell.clone(),
                    rect: fp.bounds,
                    shown,
                    visible_in_tab,
                    focused: shown && fp.id == tab.focus,
                    split: true,
                    zoomed: false,
                    floating: Some(FloatingSlot { minimized: fp.minimized, z_index }),
                    can_float: true,
                    can_zoom: false,
                });
            }
        }
        tiled.sort_by_key(|slot| slot.pane);
        tiled.extend(floating);
        tiled
    }

    pub(crate) fn dividers(&self) -> Vec<Divider> {
        let mut all = Vec::new();
        if let Some(tab) = self.tabs.get(self.shown)
            && tab.zoomed.is_none()
        {
            tab.root.dividers(Rect::WHOLE, &mut Vec::new(), &mut all);
        }
        all
    }

    pub(crate) fn heads(&self) -> Vec<TabHead> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(at, tab)| {
                let mut all = Vec::new();
                tab.root.panes(Rect::WHOLE, &mut all);
                let shell = tab.shell_of(tab.focus).flatten();
                let mut split_rects: Vec<(Rect, bool, bool)> = if let Some(zoomed) = tab.zoomed {
                    vec![(Rect::WHOLE, zoomed == tab.focus, false)]
                } else {
                    all.iter().map(|(id, _, rect)| (*rect, *id == tab.focus, false)).collect()
                };
                for fp in &tab.floating {
                    if !fp.minimized {
                        split_rects.push((fp.bounds, fp.id == tab.focus, true));
                    }
                }
                TabHead { at, pinned: tab.pinned, first: tab.id, panes: tab.pane_count(), shell, split_rects }
            })
            .collect()
    }

    pub(crate) fn active_split_state(&self) -> (bool, bool) {
        let Some(tab) = self.tabs.get(self.shown) else { return (false, false) };
        (tab.root.pane_count() > 1, tab.zoomed.is_some())
    }

    pub(crate) fn active_float_state(&self) -> (bool, bool) {
        let Some(tab) = self.tabs.get(self.shown) else { return (false, false) };
        let is_floating = tab.floating.iter().any(|f| f.id == tab.focus);
        let can_float = if is_floating { true } else { tab.root.pane_count() > 1 };
        (is_floating, can_float)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(id: &str) -> Shell {
        Shell {
            id: TerminalId(id.into()),
            title: "zsh".into(),
            folder: "/tmp".into(),
            session: None,
            ended: None,
            cols: 80,
            rows: 24,
            agent: false,
            command: None,
            dev_server: None,
            program_status: None,
        }
    }

    fn agent_of(session: &str) -> Shell {
        Shell { agent: true, session: Some(SessionId(session.into())), ..shell(&format!("agent-{session}")) }
    }

    fn rects(tabs: &Tabs) -> Vec<(u64, Rect)> {
        tabs.slots().into_iter().filter(|slot| slot.shown).map(|slot| (slot.pane.0, slot.rect)).collect()
    }

    #[test]
    fn splitting_halves_the_focused_pane_and_focuses_the_new_half() {
        let mut tabs = Tabs::default();
        let first = tabs.new_tab();
        let right = tabs.split(Across::Right).unwrap();
        assert_eq!(tabs.focused(), Some(right));
        let below = tabs.split(Across::Down).unwrap();
        assert_eq!(
            rects(&tabs),
            [
                (first.0, Rect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 }),
                (right.0, Rect { x: 0.5, y: 0.0, w: 0.5, h: 0.5 }),
                (below.0, Rect { x: 0.5, y: 0.5, w: 0.5, h: 0.5 }),
            ]
        );
        assert_eq!(tabs.dividers().len(), 2);
    }

    #[test]
    fn closing_a_pane_gives_its_room_to_its_neighbour_and_the_last_closes_the_tab() {
        let mut tabs = Tabs::default();
        let first = tabs.new_tab();
        assert!(tabs.opened(first, TerminalId("t1".into())));
        let second = tabs.split(Across::Right).unwrap();
        tabs.opened(second, TerminalId("t2".into()));
        assert_eq!(tabs.close(second), Some(TerminalId("t2".into())));
        assert_eq!(rects(&tabs), [(first.0, Rect::WHOLE)]);
        assert_eq!(tabs.focused(), Some(first));
        assert_eq!(tabs.close(first), Some(TerminalId("t1".into())));
        assert!(tabs.is_empty());
    }

    #[test]
    fn closing_a_tab_closes_every_shell_in_it_and_shows_its_neighbour() {
        let mut tabs = Tabs::default();
        let one = tabs.new_tab();
        tabs.opened(one, TerminalId("t1".into()));
        let two = tabs.new_tab();
        tabs.opened(two, TerminalId("t2".into()));
        let three = tabs.split(Across::Down).unwrap();
        tabs.opened(three, TerminalId("t3".into()));
        assert_eq!(tabs.shown(), 1);
        assert_eq!(tabs.close_tab(1), [TerminalId("t2".into()), TerminalId("t3".into())]);
        assert_eq!(tabs.shown(), 0);
        assert_eq!(tabs.heads()[0].shell, Some(TerminalId("t1".into())));
    }

    #[test]
    fn a_shell_opened_elsewhere_becomes_a_tab_and_one_closed_elsewhere_leaves() {
        let mut tabs = Tabs::default();
        let mine = tabs.new_tab();
        assert!(!tabs.known(&[shell("t9")], None), "a shell is not adopted while a pane waits for its own");
        tabs.opened(mine, TerminalId("t1".into()));
        assert!(tabs.known(&[shell("t1"), shell("t9")], None));
        assert_eq!(tabs.heads().len(), 2);
        assert_eq!(tabs.shown(), 0);
        assert!(!tabs.opened(PaneId(99), TerminalId("t9".into())));
        assert!(tabs.known(&[shell("t9")], None));
        assert_eq!(tabs.heads().len(), 1);
        assert_eq!(tabs.heads()[0].shell, Some(TerminalId("t9".into())));
    }

    #[test]
    fn what_the_agent_ran_is_a_pinned_tab_before_the_shells_that_cannot_be_closed_as_a_tab() {
        let mut tabs = Tabs::default();
        let mine = tabs.new_tab();
        let w1 = SessionId("w1".into());
        let agent = agent_of("w1");
        assert!(tabs.known(&[agent], Some(&w1)), "an agent's terminal comes in even while a shell is starting");
        assert_eq!(tabs.shown(), 1, "the tab shown stays shown");
        tabs.opened(mine, TerminalId("t1".into()));
        let heads = tabs.heads();
        assert_eq!(heads.iter().map(|head| head.pinned).collect::<Vec<_>>(), [true, false]);
        assert!(tabs.close_tab(0).is_empty());
        assert_eq!(tabs.heads().len(), 2);
        assert!(tabs.known(&[shell("t1")], Some(&w1)), "it goes when the host lets it go");
        assert_eq!(tabs.heads().len(), 1);
    }

    #[test]
    fn only_the_agent_of_the_session_in_view_has_a_tab_and_the_next_one_takes_its_place() {
        let mut tabs = Tabs::default();
        let mine = tabs.new_tab();
        tabs.opened(mine, TerminalId("t1".into()));
        let all = [shell("t1"), agent_of("w1"), agent_of("w2")];
        let (w1, w2, w3) = (SessionId("w1".into()), SessionId("w2".into()), SessionId("w3".into()));
        let shells = |tabs: &Tabs| tabs.heads().into_iter().map(|head| head.shell.unwrap().0).collect::<Vec<_>>();
        tabs.known(&all, None);
        assert_eq!(shells(&tabs), ["t1"], "away from any session, only the person's own shells");
        tabs.known(&all, Some(&w1));
        assert_eq!(shells(&tabs), ["agent-w1", "t1"]);
        assert_eq!(tabs.shown(), 1, "the person's shell stays shown");
        tabs.show(0);
        tabs.known(&all, Some(&w2));
        assert_eq!(shells(&tabs), ["agent-w2", "t1"]);
        assert_eq!(tabs.shown(), 0, "the agent shown is followed by the next session's");
        tabs.known(&all, Some(&w3));
        assert_eq!((shells(&tabs), tabs.shown()), (vec!["t1".to_owned()], 0));
        tabs.known(&all, Some(&w1));
        tabs.show(1);
        tabs.show_agent();
        assert_eq!(tabs.shown(), 0);
    }

    #[test]
    fn the_arrows_move_the_focus_to_the_pane_that_way() {
        let mut tabs = Tabs::default();
        let left = tabs.new_tab();
        let right = tabs.split(Across::Right).unwrap();
        let below = tabs.split(Across::Down).unwrap();
        tabs.go(Way::Up);
        assert_eq!(tabs.focused(), Some(right));
        tabs.go(Way::Left);
        assert_eq!(tabs.focused(), Some(left));
        tabs.go(Way::Left);
        assert_eq!(tabs.focused(), Some(left));
        tabs.go(Way::Right);
        assert!(tabs.focused() == Some(right) || tabs.focused() == Some(below));
    }

    #[test]
    fn the_arrows_reach_a_tall_neighbour_from_a_short_pane() {
        let mut tabs = Tabs::default();
        let left = tabs.new_tab();
        tabs.split(Across::Right).unwrap();
        tabs.split(Across::Down).unwrap();
        let corner = tabs.split(Across::Down).unwrap();
        assert_eq!(tabs.focused(), Some(corner));
        tabs.go(Way::Left);
        assert_eq!(tabs.focused(), Some(left));
    }

    #[test]
    fn a_divider_moves_but_never_squeezes_a_pane_away() {
        let mut tabs = Tabs::default();
        tabs.new_tab();
        tabs.split(Across::Right);
        let path = tabs.dividers()[0].path.clone();
        tabs.resize(&path, 0.7);
        assert_eq!(tabs.dividers()[0].at, 0.7);
        tabs.resize(&path, 0.99);
        assert_eq!(tabs.dividers()[0].at, 1.0 - LEAST_SHARE);
    }

    #[test]
    fn zooming_a_split_pane_fills_the_tab_and_restores_the_split() {
        let mut tabs = Tabs::default();
        let left = tabs.new_tab();
        let right = tabs.split(Across::Right).unwrap();
        assert_eq!(tabs.dividers().len(), 1);
        tabs.toggle_zoom(left);
        assert_eq!(tabs.dividers().len(), 0);
        let slots = tabs.slots();
        let shown: Vec<&Slot> = slots.iter().filter(|slot| slot.shown).collect();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].pane, left);
        assert_eq!(shown[0].rect, Rect::WHOLE);
        assert!(shown[0].zoomed);
        assert!(shown[0].split);
        tabs.toggle_zoom(left);
        assert_eq!(tabs.dividers().len(), 1);
        assert_eq!(rects(&tabs).len(), 2);
        tabs.toggle_zoom(right);
        tabs.close(right);
        assert_eq!(rects(&tabs), vec![(left.0, Rect::WHOLE)]);
        assert!(!tabs.slots()[0].zoomed);
    }

    #[test]
    fn preview_geometry_applies_provisional_ratio_without_mutating_tabs() {
        let mut tabs = Tabs::default();
        let left = tabs.new_tab();
        let right = tabs.split(Across::Right).unwrap();
        let path = tabs.dividers()[0].path.clone();
        let before = tabs.clone();

        let draft = tabs.preview_geometry(&path, 0.72);
        assert_eq!(tabs, before, "preview_geometry must not mutate Tabs");
        assert!((draft.rects[&left].w - 0.72).abs() < 1e-4);
        assert!((draft.rects[&right].w - 0.28).abs() < 1e-4);
        assert!((draft.dividers[&path].at - 0.72).abs() < 1e-4);

        let clamped = tabs.preview_geometry(&path, 0.99);
        assert_eq!(clamped.dividers[&path].at, 1.0 - LEAST_SHARE);
    }

    #[test]
    fn floating_a_split_pane_detaches_minimizes_restores_raises_resizes_and_docks() {
        let mut tabs = Tabs::default();
        let first = tabs.new_tab();
        tabs.opened(first, TerminalId("t1".into()));
        assert!(!tabs.float_pane(first), "a lone tiled pane cannot float");
        assert_eq!(tabs.active_float_state(), (false, false));

        let second = tabs.split(Across::Right).unwrap();
        tabs.opened(second, TerminalId("t2".into()));
        assert_eq!(tabs.active_float_state(), (false, true));

        assert!(tabs.float_pane(second));
        assert_eq!(tabs.focused(), Some(second));
        assert_eq!(tabs.active_float_state(), (true, true));
        assert_eq!(tabs.heads()[0].panes, 2);
        assert_eq!(tabs.dividers().len(), 0);
        let floated = tabs.slots().into_iter().find(|s| s.pane == second).unwrap();
        assert_eq!(floated.floating, Some(FloatingSlot { minimized: false, z_index: 0 }));
        assert_eq!(floated.rect, default_float_bounds(0));

        // Clamps oversized / undersized floating bounds cleanly into stage bounds.
        assert!(tabs.set_floating_bounds(second, Rect { x: 0.9, y: 0.9, w: 0.05, h: 0.5 }));
        let resized = tabs.slots().into_iter().find(|s| s.pane == second).unwrap();
        assert!((resized.rect.w - FLOAT_MIN_SHARE).abs() < 1e-4);
        assert!((resized.rect.x + resized.rect.w - 1.0).abs() < 1e-4);
        assert!((resized.rect.y + resized.rect.h - 1.0).abs() < 1e-4);

        // Minimizing hides the floating pane and hands focus back to the tiled pane.
        assert!(tabs.minimize_floating(second));
        assert_eq!(tabs.focused(), Some(first));
        let minimized = tabs.slots().into_iter().find(|s| s.pane == second).unwrap();
        assert!(!minimized.shown);
        assert_eq!(minimized.floating, Some(FloatingSlot { minimized: true, z_index: 0 }));

        // Restoring shows, raises, and focuses the floating pane again.
        assert!(tabs.restore_floating(second));
        assert_eq!(tabs.focused(), Some(second));
        let restored = tabs.slots().into_iter().find(|s| s.pane == second).unwrap();
        assert!(restored.shown);
        assert_eq!(restored.floating, Some(FloatingSlot { minimized: false, z_index: 0 }));

        // A second floating pane stacks on top; raising the first swaps their z-order.
        let third = tabs.split_pane(first, Across::Down).unwrap();
        tabs.opened(third, TerminalId("t3".into()));
        assert!(tabs.float_pane(third));
        assert!(tabs.raise_floating(second));
        let float_order: Vec<PaneId> =
            tabs.slots().into_iter().filter(|s| s.floating.is_some()).map(|s| s.pane).collect();
        assert_eq!(float_order, vec![third, second]);

        // Closing the last tiled pane promotes the topmost floating pane back to the tiled root.
        assert_eq!(tabs.close(first), Some(TerminalId("t1".into())));
        let promoted = tabs.slots().into_iter().find(|s| s.pane == second).unwrap();
        assert_eq!(promoted.floating, None);
        assert_eq!(promoted.rect, Rect::WHOLE);

        // Docking the remaining floating pane splits it beside the tiled pane.
        assert!(tabs.dock_pane(third));
        assert_eq!(tabs.focused(), Some(third));
        assert_eq!(tabs.dividers().len(), 1);
        assert_eq!(tabs.slots().iter().filter(|s| s.floating.is_some()).count(), 0);

        // Closing the tab closes every remaining shell in it.
        assert!(tabs.float_pane(third));
        let closed = tabs.close_tab(0);
        assert_eq!(closed.len(), 2);
        assert!(tabs.is_empty());
    }

    #[test]
    fn swapping_and_moving_panes_rearranges_split_tree_and_hit_tests_five_zones() {
        let mut tabs = Tabs::default();
        let left = tabs.new_tab();
        tabs.opened(left, TerminalId("t1".into()));
        let right = tabs.split(Across::Right).unwrap();
        tabs.opened(right, TerminalId("t2".into()));
        let path = tabs.dividers()[0].path.clone();
        tabs.resize(&path, 0.35);

        let slots = tabs.slots();
        // Center of right pane -> Swap; left edge of right pane -> Left; bottom edge -> Bottom.
        assert_eq!(
            hit_test_drop_target(&slots, left, 0.675, 0.5).map(|t| (t.anchor_pane, t.zone)),
            Some((right, DropZone::Swap))
        );
        assert_eq!(
            hit_test_drop_target(&slots, left, 0.38, 0.5).map(|t| (t.anchor_pane, t.zone)),
            Some((right, DropZone::Left))
        );
        assert_eq!(
            hit_test_drop_target(&slots, left, 0.675, 0.95).map(|t| (t.anchor_pane, t.zone)),
            Some((right, DropZone::Bottom))
        );
        // Dragging over self yields None.
        assert_eq!(hit_test_drop_target(&slots, left, 0.15, 0.5), None);

        // Swapping keeps the 0.35 split ratio while trading pane rects.
        assert!(tabs.swap_panes(left, right));
        assert_eq!(tabs.dividers()[0].at, 0.35);
        let after_swap = rects(&tabs);
        assert!((after_swap.iter().find(|(id, _)| *id == right.0).unwrap().1.x - 0.0).abs() < 1e-4);
        assert!((after_swap.iter().find(|(id, _)| *id == left.0).unwrap().1.x - 0.35).abs() < 1e-4);

        // Moving `left` above `right` turns the horizontal split into a vertical split with `left` on top.
        assert!(tabs.move_pane(left, right, Across::Down, true));
        let after_move = rects(&tabs);
        assert_eq!(after_move.iter().find(|(id, _)| *id == left.0).unwrap().1, Rect { x: 0.0, y: 0.0, w: 1.0, h: 0.5 });
        assert_eq!(
            after_move.iter().find(|(id, _)| *id == right.0).unwrap().1,
            Rect { x: 0.0, y: 0.5, w: 1.0, h: 0.5 }
        );
    }

    #[test]
    fn split_pane_targets_specific_pane_even_when_unfocused() {
        let mut tabs = Tabs::default();
        let p1 = tabs.new_tab();
        let p2 = tabs.split(Across::Right).unwrap();
        assert_eq!(tabs.focused(), Some(p2));

        // Explicitly splitting p1 while p2 is focused splits p1 (left half), leaving p2 untouched.
        let p3 = tabs.split_pane(p1, Across::Down).unwrap();
        assert_eq!(tabs.focused(), Some(p3));
        assert_eq!(
            rects(&tabs),
            [
                (p1.0, Rect { x: 0.0, y: 0.0, w: 0.5, h: 0.5 }),
                (p2.0, Rect { x: 0.5, y: 0.0, w: 0.5, h: 1.0 }),
                (p3.0, Rect { x: 0.0, y: 0.5, w: 0.5, h: 0.5 }),
            ]
        );
    }

    #[test]
    fn active_tab_closable_focused_protects_pinned_agent_pane_but_allows_split_shells() {
        let mut tabs = Tabs::default();
        let w1 = SessionId("w1".into());
        assert!(tabs.known(&[agent_of("w1")], Some(&w1)));
        let agent_pane = tabs.focused().unwrap();

        // Focusing the pinned agent pane itself returns None so Cmd+W hides the Terminal surface
        // without killing the agent's live run view.
        assert_eq!(tabs.active_tab_closable_focused(), None);

        // Splitting a shell pane beside the agent allows closing that split shell pane with Cmd+W.
        let split_shell = tabs.split(Across::Right).unwrap();
        assert_eq!(tabs.active_tab_closable_focused(), Some(split_shell));

        // Focusing back to the pinned agent pane protects it again.
        tabs.focus(agent_pane);
        assert_eq!(tabs.active_tab_closable_focused(), None);

        // Normal shell tabs are always closable.
        let normal = tabs.new_tab();
        assert_eq!(tabs.active_tab_closable_focused(), Some(normal));
    }

    #[test]
    fn breaking_a_pane_out_gives_it_a_tab_beside_the_one_it_left() {
        let mut tabs = Tabs::default();
        let p1 = tabs.new_tab();
        assert!(!tabs.break_pane(p1), "a pane alone in its tab stays");
        tabs.opened(p1, TerminalId("t1".into()));
        let p2 = tabs.split(Across::Right).unwrap();
        tabs.opened(p2, TerminalId("t2".into()));
        let p3 = tabs.new_tab();

        assert!(tabs.break_pane(p2));
        assert_eq!(tabs.heads().iter().map(|h| h.first).collect::<Vec<_>>(), [p1, p2, p3]);
        assert_eq!((tabs.shown(), tabs.focused()), (1, Some(p2)));
        assert_eq!(tabs.focused_shell(), Some(TerminalId("t2".into())));

        // The first pane of a tab leaves without taking the tab's identity with it.
        assert!(tabs.merge_tab_into_pane(p2, p1, Across::Right, false));
        assert!(tabs.break_pane(p1));
        let ids: Vec<_> = tabs.heads().iter().map(|h| h.first).collect();
        assert_eq!(ids[0], p1);
        assert!(ids[1] != p1 && ids[1] != p2 && ids[1] != p3, "tab ids stay unique: {ids:?}");
        assert_eq!(tabs.focused(), Some(p1));

        // The agent's own pane keeps its pinned tab.
        let w1 = SessionId("w1".into());
        tabs.known(&[shell("t1"), shell("t2"), agent_of("w1")], Some(&w1));
        tabs.show(0);
        let agent = tabs.focused().unwrap();
        let beside = tabs.split(Across::Right).unwrap();
        assert!(!tabs.break_pane(agent));
        assert!(tabs.break_pane(beside));
    }

    #[test]
    fn merging_a_tab_into_a_pane_hits_four_split_zones_and_preserves_pane_ids() {
        let mut tabs = Tabs::default();
        let p1 = tabs.new_tab();
        tabs.opened(p1, TerminalId("t1".into()));
        let p2 = tabs.new_tab();
        tabs.opened(p2, TerminalId("t2".into()));
        let w1 = SessionId("w1".into());
        tabs.known(&[shell("t1"), shell("t2"), agent_of("w1")], Some(&w1));
        // Tabs are now: [0: pinned agent, 1: p1 (t1), 2: p2 (t2)]. Show p1.
        tabs.show(1);

        let slots = tabs.slots();
        let heads = tabs.heads();
        let pinned_tab = heads[0].first;
        // 4-zone hit test covers the entire target pane (including center -> Right) and rejects
        // pinned tabs, the currently shown tab, and out-of-bounds coordinates.
        assert_eq!(hit_test_tab_drop_target(&slots, &heads, pinned_tab, 0.8, 0.5), None);
        assert_eq!(hit_test_tab_drop_target(&slots, &heads, p1, 0.8, 0.5), None);
        assert_eq!(hit_test_tab_drop_target(&slots, &heads, p2, 0.5, -0.1), None);
        assert_eq!(
            hit_test_tab_drop_target(&slots, &heads, p2, 0.85, 0.5).map(|t| (t.anchor_pane, t.zone)),
            Some((p1, DropZone::Right))
        );
        assert_eq!(
            hit_test_tab_drop_target(&slots, &heads, p2, 0.5, 0.5).map(|t| (t.anchor_pane, t.zone)),
            Some((p1, DropZone::Right))
        );
        assert_eq!(
            hit_test_tab_drop_target(&slots, &heads, p2, 0.15, 0.5).map(|t| (t.anchor_pane, t.zone)),
            Some((p1, DropZone::Left))
        );
        assert_eq!(
            hit_test_tab_drop_target(&slots, &heads, p2, 0.5, 0.15).map(|t| (t.anchor_pane, t.zone)),
            Some((p1, DropZone::Top))
        );
        assert_eq!(
            hit_test_tab_drop_target(&slots, &heads, p2, 0.5, 0.85).map(|t| (t.anchor_pane, t.zone)),
            Some((p1, DropZone::Bottom))
        );

        // Cannot merge a pinned tab or a tab into itself.
        assert!(!tabs.merge_tab_into_pane(pinned_tab, p1, Across::Right, false));
        assert!(!tabs.merge_tab_into_pane(p1, p1, Across::Right, false));

        // Merging p2 onto the right of p1 removes tab p2, splits p1, keeps exact PaneIds/shells,
        // and focuses p2.
        assert!(tabs.merge_tab_into_pane(p2, p1, Across::Right, false));
        assert_eq!(tabs.heads().len(), 2);
        assert_eq!(tabs.shown(), 1);
        assert_eq!(tabs.focused(), Some(p2));
        assert_eq!(
            rects(&tabs),
            [(p1.0, Rect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 }), (p2.0, Rect { x: 0.5, y: 0.0, w: 0.5, h: 1.0 })]
        );
        let merged_slots = tabs.slots();
        assert_eq!(
            merged_slots.iter().find(|s| s.pane == p2).and_then(|s| s.shell.clone()),
            Some(TerminalId("t2".into()))
        );

        // Merging a multi-pane tab located BEFORE the active tab (source_idx < target_idx) into a
        // zoomed pane unzooms the target, preserves floating panes, and keeps target shown.
        let p3 = tabs.new_tab();
        tabs.opened(p3, TerminalId("t3".into()));
        let p4 = tabs.split(Across::Down).unwrap();
        tabs.opened(p4, TerminalId("t4".into()));
        assert!(tabs.float_pane(p4));
        // Tabs are [0: pinned, 1: p1|p2, 2: p3+float(p4)]. Zoom p2, then switch to tab 2 and
        // merge tab 1 (before tab 2!) into p3.
        tabs.show(1);
        tabs.toggle_zoom(p2);
        tabs.show(2);
        assert!(tabs.merge_tab_into_pane(p1, p3, Across::Right, true));
        assert_eq!(tabs.heads().len(), 2);
        assert_eq!(tabs.shown(), 1, "target index must adjust after removing an earlier source tab");
        assert_eq!(tabs.focused(), Some(p2), "focus follows source tab's focused pane");
        assert_eq!(
            tabs.slots().iter().filter(|s| s.shown && s.floating.is_none()).count(),
            3,
            "all 3 tiled panes (p1, p2, p3) are visible after merge"
        );
        assert!(
            tabs.slots().iter().any(|s| s.pane == p4 && s.floating.is_some() && s.tab == tabs.shown()),
            "existing floating pane remains attached to target tab"
        );
    }

    #[test]
    fn opened_does_not_overwrite_an_already_bound_tiled_or_floating_pane() {
        let mut tabs = Tabs::default();
        let p1 = tabs.new_tab();
        let p2 = tabs.split(Across::Right).unwrap();
        assert!(tabs.float_pane(p2));

        assert!(tabs.opened(p1, TerminalId("t1".into())));
        assert!(!tabs.opened(p1, TerminalId("t1-dup".into())), "duplicate open must not overwrite tiled pane");

        assert!(tabs.opened(p2, TerminalId("t2".into())));
        assert!(!tabs.opened(p2, TerminalId("t2-dup".into())), "duplicate open must not overwrite floating pane");

        let slots = tabs.slots();
        assert_eq!(slots.iter().find(|s| s.pane == p1).and_then(|s| s.shell.clone()), Some(TerminalId("t1".into())));
        assert_eq!(slots.iter().find(|s| s.pane == p2).and_then(|s| s.shell.clone()), Some(TerminalId("t2".into())));
    }
}
