//! Carrying Rex tabs into panes and panes into tabs. [`TabDragBridge`] is what the tab strip in the
//! window bar and the pane stage below it share while something is dragged from one to the other;
//! [`TabDragScene`] drives a tab's drag with it, showing and moving tabs as the pointer goes.

use icebow_proto::{RexSplitDirection, RexSplitSide};
use nsh_core::prelude::*;

use super::{DropTarget, Open, RexTarget, RexWindowView, compute_window_slots, hit_test_tab_drop_target};
use crate::{desk::Desk, host::Host, ui::pane_stage::tab_drag::over_tab_strip};

/// The tab being dragged.
#[derive(Clone, PartialEq)]
struct DraggedTab {
    window: RexWindowView,
    label: SharedString,
    /// The pane to show again if the drag moves nothing: set once this tab, being the shown one,
    /// gave the stage to its neighbor.
    left_stage: Option<RexTarget>,
}

#[derive(Clone, Copy)]
pub(super) struct TabDragBridge {
    tab: Signal<Option<DraggedTab>>,
    target: Signal<Option<DropTarget>>,
    pane_over_strip: Signal<bool>,
    ghost_x: AnimatedValue,
    ghost_y: AnimatedValue,
    stage: Signal<Option<Bounds<Points>>>,
}

impl TabDragBridge {
    pub(super) fn new() -> Self {
        Self {
            tab: signal(None),
            target: signal(None),
            pane_over_strip: signal(false),
            ghost_x: animated_value(0.0_f32),
            ghost_y: animated_value(0.0_f32),
            stage: signal(None),
        }
    }

    /// Where the pane stage is on the page, `None` once it is gone.
    pub(super) fn place_stage(self, bounds: Option<Bounds<Points>>) {
        let _ = self.stage.try_set(bounds);
    }

    pub(super) fn dragging(self) -> bool {
        self.tab.with(Option::is_some)
    }

    pub(super) fn drags(self, window_id: &str) -> bool {
        self.tab.with(|t| t.as_ref().is_some_and(|t| t.window.window_id == window_id))
    }

    /// What the stage draws for a dragged tab: the label and place of its ghost.
    pub(super) fn ghost(self) -> (impl Fn() -> Option<SharedString> + Copy + 'static, AnimatedValue, AnimatedValue) {
        (move || self.tab.with(|t| t.as_ref().map(|t| t.label.clone())), self.ghost_x, self.ghost_y)
    }

    pub(super) fn target(self) -> Option<DropTarget> {
        self.target.get()
    }

    /// Whether letting go of the dragged pane now would give it a tab.
    pub(super) fn pane_becomes_tab(self) -> bool {
        self.pane_over_strip.get()
    }

    /// Follows a pane dragged to `(x, y)` on a stage `stage_width` wide.
    pub(super) fn pane_moved(self, x: f32, y: f32, stage_width: f32, page: Point<Points>) {
        let over = over_tab_strip(x, y, stage_width, page);
        if self.pane_over_strip.get_untracked() != over {
            self.pane_over_strip.set(over);
        }
    }

    /// Ends a pane drag. True when the pane was let go over the tab strip.
    pub(super) fn pane_let_go(self) -> bool {
        let over = self.pane_over_strip.get_untracked();
        if over {
            self.pane_over_strip.set(false);
        }
        over
    }

    /// Forgets the drag of `window_id`, whose tab is gone from the strip.
    pub(super) fn forget(self, window_id: &str) {
        let dragged = untracked(|| self.tab.try_get()).flatten();
        if dragged.is_some_and(|t| t.window.window_id == window_id) {
            let _ = self.tab.try_set(None);
            let _ = self.target.try_set(None);
        }
    }

    fn begin(self, window: RexWindowView, label: SharedString) {
        self.tab.set(Some(DraggedTab { window, label, left_stage: None }));
    }

    fn dragged(self) -> Option<RexWindowView> {
        self.tab.with_untracked(|t| t.as_ref().map(|t| t.window.clone()))
    }

    /// Notes that the dragged tab gave the stage away while it showed `pane`.
    fn left_stage(self, pane: Option<RexTarget>) {
        self.tab.update(|tab| {
            if let Some(tab) = tab {
                tab.left_stage = pane;
            }
        });
    }

    /// Moves the ghost to `page`, and gives the pointer's place as a share of the stage's size.
    fn follow(self, page: Point<Points>) -> Option<(f32, f32)> {
        let stage = self.stage.get_untracked()?;
        let (w, h) = (stage.size.width.0.max(1.0), stage.size.height.0.max(1.0));
        let (x, y) = (page.x.0 - stage.origin.x.0, page.y.0 - stage.origin.y.0);
        self.ghost_x.set((x + 12.0).clamp(6.0, (w - 180.0).max(6.0)));
        self.ghost_y.set((y - 12.0).clamp(6.0, (h - 32.0).max(6.0)));
        Some((x / w, y / h))
    }

    fn aim(self, target: Option<DropTarget>) {
        if self.target.get_untracked() != target {
            self.target.set(target);
        }
    }

    /// Ends the tab drag, giving what was dragged and where it would have gone.
    fn take(self) -> Option<(DraggedTab, Option<DropTarget>)> {
        let tab = self.tab.get_untracked()?;
        let target = self.target.get_untracked();
        batch(|| {
            self.tab.set(None);
            self.aim(None);
        });
        Some((tab, target))
    }
}

/// Where a tab drag happens: the session whose tabs are shown, read as the pointer moves.
#[derive(Clone, Copy)]
pub(super) struct TabDragScene {
    pub desk: Desk,
    pub host: Host,
    pub open: Open,
    pub windows: Memo<Vec<RexWindowView>>,
}

impl TabDragScene {
    pub(super) fn bridge(&self) -> TabDragBridge {
        self.open.tab_drag()
    }

    pub(super) fn start(&self, window: RexWindowView, label: SharedString, page: Point<Points>) {
        self.bridge().begin(window, label);
        self.move_to(page);
    }

    pub(super) fn move_to(&self, page: Point<Points>) {
        let bridge = self.bridge();
        let Some(window) = bridge.dragged() else { return };
        let Some((nx, ny)) = bridge.follow(page) else { return };
        let on_stage = (0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny);
        if on_stage
            && self.shown().is_some_and(|shown| shown.window_id == window.window_id)
            && let Some(neighbor) = self.neighbor(&window)
        {
            // A tab cannot be split into itself: the tab beside it takes the stage to be split.
            bridge.left_stage(untracked(|| self.open.picked()).map(|(_, target)| target));
            self.open.pick(self.desk, self.host, neighbor);
        }
        bridge.aim(self.shown().filter(|_| on_stage).and_then(|shown| {
            let (slots, _) = compute_window_slots(&shown, "");
            hit_test_tab_drop_target(&slots, nx, ny)
        }));
    }

    pub(super) fn finish(&self, page: Point<Points>) {
        self.move_to(page);
        let Some((tab, target)) = self.bridge().take() else { return };
        match target.and_then(|t| Some((t.split_placement()?, t.anchor_block_id))) {
            Some(((direction, side), anchor)) => self.merge(&tab.window, anchor, direction, side),
            None => come_back(self.desk, self.open, tab),
        }
    }

    /// Splits the shown tab beside its focused pane and moves `window` there.
    pub(super) fn split_into_shown(&self, window: &RexWindowView, direction: RexSplitDirection) {
        let Some(shown) = self.shown().filter(|shown| shown.window_id != window.window_id) else { return };
        let tiled = shown.tiled_pane_ids();
        let focused = shown.focused_block_id.clone().filter(|id| tiled.contains(id));
        if let Some(anchor) = focused.or_else(|| tiled.into_iter().next()) {
            self.merge(window, anchor, direction, RexSplitSide::After);
        }
    }

    fn shown(&self) -> Option<RexWindowView> {
        let (_, target) = untracked(|| self.open.picked())?;
        self.windows.with_untracked(|all| all.iter().find(|w| w.contains_block(&target.block_id)).cloned())
    }

    /// The tab that takes the stage while `window` is dragged off it.
    fn neighbor(&self, window: &RexWindowView) -> Option<RexTarget> {
        self.windows.with_untracked(|all| super::fallback_after_window_close(all, &window.window_id))
    }

    fn merge(&self, window: &RexWindowView, anchor: String, direction: RexSplitDirection, side: RexSplitSide) {
        let Some(target) = window.primary_pane().map(|p| p.target.clone()) else { return };
        batch(|| {
            let RexTarget { host_id, session_id, block_id, .. } = target.clone();
            self.host.rex_merge_window(host_id, session_id, block_id, anchor, direction, side);
            // Rex focuses the moved pane itself once it stands there.
            self.open.pick(self.desk, self.host, target);
        });
    }
}

/// Ends a tab drag that moves nothing.
pub(super) fn cancel(desk: Desk, open: Open) {
    if let Some((tab, _)) = open.tab_drag().take() {
        come_back(desk, open, tab);
    }
}

/// Gives the stage back to a tab that left it for its drag.
fn come_back(desk: Desk, open: Open, tab: DraggedTab) {
    if let Some(back) = tab.left_stage
        && let Some((host, _)) = untracked(|| open.picked())
    {
        open.pick(desk, host, back);
    }
}
