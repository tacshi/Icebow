//! Generic 2D spatial focus and multi-zone directional navigation engine.
//!
//! Provides zone-based focus traversal (`Sidebar` <-> `Session` <-> `Stage`), layout-measured
//! 2D spatial neighbor selection, trapping scopes for popovers/modals/settings, and prioritized
//! surface handlers that any directional input source (TV remote plugin, game controller, etc.)
//! can drive without coupling UI screens to a specific hardware driver.

use std::{
    collections::HashMap,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use nsh_core::prelude::*;
use web_time::Instant;

use super::layer::KeysOf;
use crate::i18n::tr;

static NEXT_SPATIAL_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_SPATIAL_ID.fetch_add(1, Ordering::Relaxed)
}

/// Active spatial interaction mode, toggled by directional input plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum NavMode {
    /// Scroll the active conversation, answer cards, and compose replies.
    #[default]
    Session,
    /// Navigate sidebar, toolbar, and Stage controls spatially with directional focus.
    Navigate,
    /// Scroll and cycle tabs inside the open Right Stage.
    Stage,
}

impl NavMode {
    pub(crate) fn label(self) -> SharedString {
        match self {
            Self::Session => tr("app.tv_remote.mode_session"),
            Self::Navigate => tr("app.tv_remote.mode_navigate"),
            Self::Stage => tr("app.tv_remote.mode_stage"),
        }
    }

    pub(crate) fn next(self, stage_open: bool) -> Self {
        match self {
            Self::Session => Self::Navigate,
            Self::Navigate if stage_open => Self::Stage,
            Self::Navigate | Self::Stage => Self::Session,
        }
    }
}

/// Active spatial zone while in [`NavMode::Navigate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) enum NavZone {
    /// Left sessions sidebar (New session, sessions list, Rex panes).
    #[default]
    Sidebar = 0,
    /// Center session pane (top toolbar & bottom PR / tray chips).
    Session = 1,
    /// Right Stage (Stage tabs, PR tabs & Merge / Review / Fix actions).
    Stage = 2,
}

impl NavZone {
    #[cfg(test)]
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Sidebar => "Sidebar",
            Self::Session => "Pane",
            Self::Stage => "Stage",
        }
    }
}

/// Cardinal movement direction for spatial navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavDirection {
    Up,
    Down,
    Left,
    Right,
}

/// Abstract navigation command dispatched into [`SpatialNav`] by any input plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavAction {
    Move(NavDirection),
    DoubleRight,
    Confirm,
    ConfirmHold,
    Back,
    HoldLeft,
    HoldRight,
}

/// Window-space rectangle reported by an element's layout pass for 2D spatial navigation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FocusRect {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

impl FocusRect {
    pub(crate) fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    pub(crate) fn is_valid(self) -> bool {
        self.width.is_finite()
            && self.height.is_finite()
            && self.x.is_finite()
            && self.y.is_finite()
            && self.width > 0.5
            && self.height > 0.5
    }

    pub(crate) fn left(self) -> f32 {
        self.x
    }

    pub(crate) fn right(self) -> f32 {
        self.x + self.width
    }

    pub(crate) fn top(self) -> f32 {
        self.y
    }

    pub(crate) fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub(crate) fn center_x(self) -> f32 {
        self.x + self.width * 0.5
    }

    pub(crate) fn center_y(self) -> f32 {
        self.y + self.height * 0.5
    }
}

/// Pure 2D spatial neighbor selection (tvOS / CSS Spatial Navigation style).
///
/// Horizontal moves stay within the same visual row band so stepping off the end of a toolbar or
/// chip row crosses into the adjacent zone instead of jumping vertically across the screen.
/// Vertical moves ignore items on the same horizontal row so slight height differences in a
/// toolbar never cause Up/Down to wiggle sideways.
pub(crate) fn pick_spatial_neighbor(
    current_id: u64,
    current: FocusRect,
    candidates: &[(u64, FocusRect)],
    dir_x: isize,
    dir_y: isize,
) -> Option<u64> {
    if !current.is_valid() || (dir_x == 0 && dir_y == 0) {
        return None;
    }
    const EPS: f32 = 2.0;
    let mut best: Option<(f32, u64)> = None;

    for &(cand_id, cand) in candidates {
        if cand_id == current_id || !cand.is_valid() {
            continue;
        }
        let score = if dir_x != 0 {
            let in_dir = if dir_x > 0 {
                cand.center_x() > current.center_x() + EPS
                    && (cand.left() >= current.left() + EPS || cand.right() > current.right() + EPS)
            } else {
                cand.center_x() < current.center_x() - EPS
                    && (cand.right() <= current.right() - EPS || cand.left() < current.left() - EPS)
            };
            if !in_dir {
                continue;
            }
            let overlap_y = current.bottom().min(cand.bottom()) - current.top().max(cand.top());
            if overlap_y <= -2.0 {
                continue;
            }
            let ortho_gap = (-overlap_y).max(0.0);
            let primary_gap = if dir_x > 0 {
                (cand.left() - current.right()).max(0.0)
            } else {
                (current.left() - cand.right()).max(0.0)
            };
            let center_x_diff = (cand.center_x() - current.center_x()).abs();
            let center_y_diff = (cand.center_y() - current.center_y()).abs();
            primary_gap + ortho_gap * 3.0 + center_y_diff * 0.5 + center_x_diff * 0.05
        } else {
            let in_dir = if dir_y > 0 {
                cand.center_y() > current.center_y() + EPS
                    && (cand.top() >= current.top() + EPS || cand.bottom() > current.bottom() + EPS)
            } else {
                cand.center_y() < current.center_y() - EPS
                    && (cand.bottom() <= current.bottom() - EPS || cand.top() < current.top() - EPS)
            };
            if !in_dir {
                continue;
            }
            let center_y_diff = (cand.center_y() - current.center_y()).abs();
            let same_row_band = (current.height.min(cand.height) * 0.5).max(8.0);
            if center_y_diff <= same_row_band {
                continue;
            }
            let overlap_x = current.right().min(cand.right()) - current.left().max(cand.left());
            let ortho_gap = (-overlap_x).max(0.0);
            let primary_gap = if dir_y > 0 {
                (cand.top() - current.bottom()).max(0.0)
            } else {
                (current.top() - cand.bottom()).max(0.0)
            };
            let center_x_diff = (cand.center_x() - current.center_x()).abs();
            primary_gap + ortho_gap * 2.5 + center_x_diff * 0.35 + center_y_diff * 0.05
        };

        if best.is_none_or(|(best_score, _)| score < best_score) {
            best = Some((score, cand_id));
        }
    }

    best.map(|(_, id)| id)
}

/// Column-crossing spatial neighbor selection used inside multi-column trapping scopes (such as
/// Settings, Agent/Model/Effort picker, and the GitHub browser) when strict same-row horizontal
/// stepping finds no item.
fn pick_spatial_column_neighbor(
    current_id: u64,
    current: FocusRect,
    candidates: &[(u64, FocusRect)],
    dir_x: isize,
) -> Option<u64> {
    if !current.is_valid() || dir_x == 0 {
        return None;
    }
    let mut best: Option<(f32, u64)> = None;
    for &(cand_id, cand) in candidates {
        if cand_id == current_id || !cand.is_valid() {
            continue;
        }
        let strictly_in_col = if dir_x > 0 {
            cand.left() >= current.right() - 2.0 && cand.center_x() > current.center_x() + 2.0
        } else {
            cand.right() <= current.left() + 2.0 && cand.center_x() < current.center_x() - 2.0
        };
        if !strictly_in_col {
            continue;
        }
        let primary_gap =
            if dir_x > 0 { (cand.left() - current.right()).max(0.0) } else { (current.left() - cand.right()).max(0.0) };
        let center_y_diff = (cand.center_y() - current.center_y()).abs();
        let score = center_y_diff + primary_gap * 0.25;
        if best.is_none_or(|(best_score, _)| score < best_score) {
            best = Some((score, cand_id));
        }
    }
    best.map(|(_, id)| id)
}

/// Scoped container for spatial Navigate focus.
///
/// Provided via NSH context so descendant controls automatically inherit their zone and visibility
/// gate (e.g. hidden `keep_alive` panes or covered surfaces). Trapping scopes (`trap: true`) also
/// capture focus for popovers, sheets, and modals and restore the prior focus target on close.
/// Floating scopes (`floats: true`) hold what is drawn over those too: the arrows reach it from
/// wherever the focus is, a trap included, and it hands the focus back as it goes.
#[derive(Clone)]
pub(crate) struct FocusScope {
    pub(crate) id: u64,
    pub(crate) zone: NavZone,
    pub(crate) enabled: Rc<dyn Fn() -> bool>,
    pub(crate) trap: bool,
    pub(crate) floats: bool,
    pub(crate) on_dismiss: Option<Rc<dyn Fn() -> bool>>,
}

impl FocusScope {
    pub(crate) fn new(
        zone: NavZone,
        enabled: Rc<dyn Fn() -> bool>,
        trap: bool,
        on_dismiss: Option<Rc<dyn Fn() -> bool>>,
    ) -> Self {
        Self { id: next_id(), zone, enabled, trap, floats: false, on_dismiss }
    }

    pub(super) fn floating(zone: NavZone) -> Self {
        Self { floats: true, ..Self::new(zone, Rc::new(|| true), false, None) }
    }
}

/// Returns the nearest enclosing [`FocusScope`] provided in the NSH reactive tree.
pub(crate) fn current_focus_scope() -> Option<FocusScope> {
    use_context::<FocusScope>()
}

/// Reactive handle returned by [`SpatialNav::register_focus`] so a button or chip can highlight
/// itself whenever it holds spatial Navigate focus.
#[derive(Clone, Copy)]
pub(crate) struct FocusHandle {
    nav: SpatialNav,
    id: u64,
}

impl FocusHandle {
    pub(crate) fn is_focused(self) -> bool {
        self.nav.is_focused(self.id)
    }

    pub(crate) fn measure_now(self) {
        self.nav.measure_focus_entry(self.id);
    }
}

struct FocusEntry {
    id: u64,
    zone: NavZone,
    scope_id: Option<u64>,
    in_trap: bool,
    floats: bool,
    row: u8,
    order: u16,
    preferred: bool,
    bounds: Option<FocusRect>,
    element_ref: Option<ElementRef>,
    on_activate: Rc<dyn Fn() -> bool>,
}

impl FocusEntry {
    /// Whether the arrows reach it in `zone` or, while the scope `trap` holds the focus, in that.
    fn within(&self, zone: NavZone, trap: Option<u64>) -> bool {
        match trap {
            Some(trap) => self.floats || self.scope_id == Some(trap),
            None => self.zone == zone && !self.in_trap,
        }
    }
}

/// Priority tier for a mounted directional navigation surface. Higher priority intercepts
/// directional, Confirm, Back, and optional Mic events first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NavPriority {
    /// Active workspace mode or card-inline focus (Sidebar Navigate mode, Stage mode, question options, new session).
    Surface = 1,
    /// Active composer confirmation or focused non-empty composer (outranks cards & question options).
    Composer = 2,
    /// Full-pane takeover (Glance tile grid).
    Pane = 3,
    /// Modal overlay (Command Palette / Quick Switcher).
    Overlay = 4,
}

/// Handlers for a mounted directional / confirm / back / mic navigation target.
/// Returning `true` consumes the action; returning `false` lets it fall through.
#[derive(Clone, Default)]
pub(crate) struct NavHandlers {
    pub(crate) up: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) down: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) left: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) right: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) ok: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) hold_ok: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) back: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) hold_left: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) hold_right: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) mic_press: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) mic_release: Option<Rc<dyn Fn() -> bool>>,
}

impl NavHandlers {
    fn invoke(&self, action: NavAction, repeat: bool) -> bool {
        let call = |slot: &Option<Rc<dyn Fn() -> bool>>| slot.as_ref().is_some_and(|f| f());
        match action {
            NavAction::Move(NavDirection::Up) => call(&self.up),
            NavAction::Move(NavDirection::Down) => call(&self.down),
            NavAction::Move(NavDirection::Left) if !repeat => call(&self.left),
            NavAction::Move(NavDirection::Right) if !repeat => call(&self.right),
            NavAction::HoldLeft if !repeat => call(&self.hold_left),
            NavAction::HoldRight if !repeat => call(&self.hold_right),
            NavAction::Confirm if !repeat => call(&self.ok),
            NavAction::ConfirmHold if !repeat => call(&self.hold_ok),
            NavAction::Back if !repeat => call(&self.back),
            _ => false,
        }
    }
}

type NavActive = Rc<dyn Fn() -> bool>;
type SidebarListEnterHandler = Rc<dyn Fn(bool)>;

struct NavRegistration {
    id: u64,
    priority: NavPriority,
    active: NavActive,
    handlers: NavHandlers,
}

/// Reactive, `Copy` handle for Icebow's generalized spatial focus & navigation state.
#[derive(Clone, Copy)]
pub(crate) struct SpatialNav {
    mode: Signal<NavMode>,
    zone: Signal<NavZone>,
    focused_id: Signal<Option<u64>>,
    focus_auto: Signal<bool>,
    focus_items: Stored<Vec<FocusEntry>>,
    focus_scopes: Stored<Vec<FocusScope>>,
    trap_version: Signal<u64>,
    focus_version: Signal<u64>,
    last_user_focus: Stored<Option<(NavZone, u64)>>,
    last_focused_by_zone: Stored<HashMap<NavZone, u64>>,
    /// What had the focus before it went to what floats.
    before_floating: Stored<Option<u64>>,
    trap_restore: Stored<Vec<(u64, NavZone, Option<u64>)>>,
    pending_restore: Stored<Option<(NavZone, u64)>>,
    last_activated: Stored<Option<(NavZone, u64, Instant)>>,
    on_sidebar_list_enter: Stored<Option<SidebarListEnterHandler>>,
    nav_targets: Stored<Vec<NavRegistration>>,
    keys_of: Signal<KeysOf>,
}

impl SpatialNav {
    pub(crate) fn new(keys_of: Signal<KeysOf>) -> Self {
        Self {
            mode: signal(NavMode::Session),
            zone: signal(NavZone::Sidebar),
            focused_id: signal(None),
            focus_auto: signal(true),
            focus_items: stored(Vec::new()),
            focus_scopes: stored(Vec::new()),
            trap_version: signal(0),
            focus_version: signal(0),
            last_user_focus: stored(None),
            last_focused_by_zone: stored(HashMap::new()),
            before_floating: stored(None),
            trap_restore: stored(Vec::new()),
            pending_restore: stored(None),
            last_activated: stored(None),
            on_sidebar_list_enter: stored(None),
            nav_targets: stored(Vec::new()),
            keys_of,
        }
    }

    pub(crate) fn mode(self) -> NavMode {
        self.mode.get()
    }

    pub(crate) fn mode_untracked(self) -> NavMode {
        self.mode.get_untracked()
    }

    pub(crate) fn set_mode(self, mode: NavMode) {
        if self.mode.get_untracked() != mode {
            self.mode.set(mode);
        }
        if mode == NavMode::Navigate {
            self.refresh_focus_bounds();
            if let Some(trap) = self.active_trapping_scope() {
                self.zone.set(trap.zone);
                self.focus_auto.set(true);
                let next = self.pick_preferred_in_scope(trap.id);
                self.set_focused_id(next, false);
            } else {
                self.zone.set(NavZone::Sidebar);
                self.focused_id.set(None);
                self.focus_auto.set(true);
            }
        } else {
            self.focused_id.set(None);
        }
    }

    pub(crate) fn cycle_mode(self, stage_open: bool) -> NavMode {
        let next = self.mode.get_untracked().next(stage_open);
        self.set_mode(next);
        next
    }

    /// Toggles `NavMode::Navigate` (restoring the user's last explicitly focused control when
    /// still mounted, or falling back to the Sessions sidebar).
    pub(crate) fn toggle_navigate(self) -> NavMode {
        let next = match self.mode.get_untracked() {
            NavMode::Navigate => NavMode::Session,
            NavMode::Session | NavMode::Stage => NavMode::Navigate,
        };
        if next != NavMode::Navigate {
            self.set_mode(next);
            return next;
        }
        self.mode.set(NavMode::Navigate);
        self.refresh_focus_bounds();
        if let Some(trap) = self.active_trapping_scope() {
            self.zone.set(trap.zone);
            self.focus_auto.set(true);
            let next_id = self.pick_preferred_in_scope(trap.id);
            self.set_focused_id(next_id, false);
            return next;
        }
        let remembered = self.last_user_focus.with(|slot| *slot);
        if let Some((zone, id)) = remembered
            && self.has_focus_item(id, Some(zone))
        {
            self.zone.set(zone);
            self.focus_auto.set(false);
            self.set_focused_id(Some(id), false);
            return next;
        }
        self.zone.set(NavZone::Sidebar);
        self.focused_id.set(None);
        self.focus_auto.set(true);
        next
    }

    /// Toggles `NavMode::Stage` (from `Session` or `Navigate` -> `Stage`; from `Stage` -> `Session`).
    pub(crate) fn toggle_stage(self) -> NavMode {
        let next = match self.mode.get_untracked() {
            NavMode::Stage => NavMode::Session,
            NavMode::Session | NavMode::Navigate => NavMode::Stage,
        };
        self.set_mode(next);
        next
    }

    pub(crate) fn zone(self) -> NavZone {
        self.zone.get()
    }

    pub(crate) fn zone_untracked(self) -> NavZone {
        self.zone.get_untracked()
    }

    pub(crate) fn has_focused_item(self) -> bool {
        self.focused_id.get().is_some()
    }

    /// Whether the arrows move along the list of sessions, rather than among the buttons around it.
    pub(crate) fn on_list(self) -> bool {
        self.mode() == NavMode::Navigate && self.zone() == NavZone::Sidebar && !self.has_focused_item()
    }

    pub(crate) fn has_active_trap_scope(self) -> bool {
        let _ = self.focus_version.get();
        self.active_trapping_scope().is_some()
    }

    pub(crate) fn has_focus_in_zone(self, zone: NavZone) -> bool {
        let _ = self.focus_version.get();
        self.focus_items.with(|items| items.iter().any(|item| item.zone == zone))
    }

    pub(crate) fn is_focused(self, id: u64) -> bool {
        self.mode() == NavMode::Navigate && self.focused_id.get() == Some(id)
    }

    pub(crate) fn set_sidebar_list_enter_handler(self, handler: impl Fn(bool) + 'static) {
        self.on_sidebar_list_enter.with(|slot| *slot = Some(Rc::new(handler)));
        cleanup(move || {
            let _ = self.on_sidebar_list_enter.try_with(|slot| *slot = None);
        });
    }

    /// Hands focus from the Sidebar session list onto Sidebar chrome (`footer = false` -> bottom
    /// row of top sidebar chrome, `footer = true` -> top row of bottom footer chrome).
    pub(crate) fn focus_sidebar_chrome(self, footer: bool) -> bool {
        let Some(id) = self.pick_sidebar_chrome_row(footer, !footer) else {
            return false;
        };
        self.zone.set(NavZone::Sidebar);
        self.focus_auto.set(false);
        self.set_focused_id(Some(id), true);
        true
    }

    /// Returns focus from Sidebar chrome controls back into the Sidebar session list.
    pub(crate) fn return_to_sidebar_list(self, at_bottom: bool) {
        self.zone.set(NavZone::Sidebar);
        self.focused_id.set(None);
        self.focus_auto.set(true);
        let cb = self.on_sidebar_list_enter.with(|slot| slot.clone());
        if let Some(cb) = cb {
            cb(at_bottom);
        }
    }

    fn pick_sidebar_chrome_row(self, footer: bool, bottom_edge: bool) -> Option<u64> {
        self.focus_items
            .try_with(|items| {
                let mut list: Vec<&FocusEntry> =
                    items.iter().filter(|it| it.zone == NavZone::Sidebar && !it.in_trap).collect();
                list.sort_by_key(|it| (it.row, it.order, it.id));
                let half: Vec<&FocusEntry> =
                    list.iter().copied().filter(|it| if footer { it.row >= 2 } else { it.row <= 1 }).collect();
                let target_row = if bottom_edge { half.last() } else { half.first() }.map(|it| it.row);
                if let Some(row) = target_row {
                    let row_items: Vec<&FocusEntry> = half.iter().copied().filter(|it| it.row == row).collect();
                    row_items.iter().find(|it| it.preferred).or_else(|| row_items.first()).map(|it| it.id)
                } else if footer {
                    list.last().map(|it| it.id)
                } else {
                    list.first().map(|it| it.id)
                }
            })
            .flatten()
    }

    fn has_focus_item(self, id: u64, zone: Option<NavZone>) -> bool {
        self.focus_items
            .try_with(|items| items.iter().any(|it| it.id == id && !it.in_trap && zone.is_none_or(|z| it.zone == z)))
            .unwrap_or(false)
    }

    fn has_focus_item_in_scope(self, id: u64, scope_id: u64) -> bool {
        self.focus_items
            .try_with(|items| items.iter().any(|it| it.id == id && it.scope_id == Some(scope_id)))
            .unwrap_or(false)
    }

    fn set_focused_id(self, id: Option<u64>, user_moved: bool) {
        if user_moved {
            let _ = self.pending_restore.try_with(|slot| *slot = None);
        }
        let before = self.focused_id.get_untracked();
        self.focused_id.set(id);
        let Some(id) = id else {
            return;
        };
        let info = self.focus_items.try_with(|items| {
            let floats = |id: u64| items.iter().any(|it| it.id == id && it.floats);
            let onto_floating = floats(id) && before.is_none_or(|before| !floats(before));
            items
                .iter()
                .find(|it| it.id == id)
                .map(|it| (it.zone, it.in_trap || it.floats, it.element_ref, onto_floating))
        });
        if let Some(Some((zone, passing, el, onto_floating))) = info {
            if onto_floating {
                let _ = self.before_floating.try_with(|slot| *slot = before);
            }
            if user_moved && !passing {
                let _ = self.last_user_focus.try_with(|slot| *slot = Some((zone, id)));
                let _ = self.last_focused_by_zone.try_with(|map| {
                    map.insert(zone, id);
                });
            }
            if let Some(el) = el {
                el.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(false));
            }
        }
    }

    fn is_trapping_scope_id(self, scope_id: u64) -> bool {
        self.focus_scopes.try_with(|scopes| scopes.iter().any(|s| s.id == scope_id && s.trap)).unwrap_or(false)
    }

    fn is_floating_scope_id(self, scope_id: u64) -> bool {
        self.focus_scopes.try_with(|scopes| scopes.iter().any(|s| s.id == scope_id && s.floats)).unwrap_or(false)
    }

    fn bump_trap_version(self) {
        if let Some(next) = untracked(|| self.trap_version.try_get()).map(|v| v.wrapping_add(1)) {
            let _ = self.trap_version.try_set(next);
        }
    }

    fn active_trapping_scope(self) -> Option<FocusScope> {
        self.focus_scopes
            .try_with(|scopes| scopes.iter().rev().find(|s| s.trap && untracked(|| (s.enabled)())).cloned())
            .flatten()
    }

    /// Topmost active trapping focus scope (e.g. an open dropdown popover or modal), tracked
    /// reactively so card shortcut badges and conditional key handlers update as it opens/closes.
    pub(crate) fn active_trapping_scope_id(self) -> Option<u64> {
        let _ = self.trap_version.get();
        self.active_trapping_scope_id_untracked()
    }

    pub(crate) fn active_trapping_scope_id_untracked(self) -> Option<u64> {
        self.active_trapping_scope().map(|scope| scope.id)
    }

    fn enter_trap_scope(self, scope_id: u64, zone: NavZone) {
        if self.mode.get_untracked() != NavMode::Navigate {
            return;
        }
        let (saved_zone, saved_id) = if let Some(id) = self.focused_id.get_untracked() {
            (self.zone.get_untracked(), Some(id))
        } else if let Some((act_zone, act_id)) = self
            .last_activated
            .try_with(|slot| {
                if slot.is_some_and(|(_, _, at)| at.elapsed() < Duration::from_millis(500)) {
                    slot.take().map(|(z, id, _)| (z, id))
                } else {
                    None
                }
            })
            .flatten()
        {
            (act_zone, Some(act_id))
        } else {
            (self.zone.get_untracked(), None)
        };
        let _ = self.trap_restore.try_with(|stack| {
            stack.push((scope_id, saved_zone, saved_id));
        });
        self.zone.set(zone);
        self.focus_auto.set(true);
        let next = self.pick_preferred_in_scope(scope_id);
        self.set_focused_id(next, false);
    }

    pub(crate) fn register_focus_scope(self, scope: FocusScope) {
        let scope_id = scope.id;
        let is_trap = scope.trap;
        let zone = scope.zone;
        let enabled = Rc::clone(&scope.enabled);
        let _ = self.focus_scopes.try_with(|scopes| scopes.push(scope));
        if is_trap {
            let initially_active = untracked(&*enabled);
            if initially_active {
                self.bump_trap_version();
                untracked(|| self.enter_trap_scope(scope_id, zone));
            }
            let was_active = std::cell::Cell::new(initially_active);
            effect(move || {
                let now = enabled();
                let prev = was_active.replace(now);
                if now != prev {
                    self.bump_trap_version();
                }
                if now && !prev {
                    untracked(|| self.enter_trap_scope(scope_id, zone));
                } else if !now && prev {
                    untracked(|| self.restore_after_trap_scope(scope_id));
                }
            });
        }
        cleanup(move || {
            let _ = self.focus_scopes.try_with(|scopes| scopes.retain(|s| s.id != scope_id));
            if is_trap {
                self.bump_trap_version();
                self.restore_after_trap_scope(scope_id);
            }
        });
    }

    fn restore_after_trap_scope(self, scope_id: u64) {
        let restored = self
            .trap_restore
            .try_with(|stack| stack.iter().rposition(|(sid, _, _)| *sid == scope_id).map(|idx| stack.remove(idx)))
            .flatten();
        if let Some((_, saved_zone, saved_id)) = restored
            && untracked(|| self.mode.try_get()) == Some(NavMode::Navigate)
        {
            if let Some(trap) = self.active_trapping_scope() {
                let _ = self.pending_restore.try_with(|slot| *slot = None);
                let _ = self.zone.try_set(trap.zone);
                let next = saved_id
                    .filter(|id| self.has_focus_item_in_scope(*id, trap.id))
                    .or_else(|| self.pick_preferred_in_scope(trap.id));
                self.set_focused_id(next, false);
            } else {
                let _ = self.zone.try_set(saved_zone);
                if saved_zone == NavZone::Sidebar && saved_id.is_none() {
                    let _ = self.pending_restore.try_with(|slot| *slot = None);
                    let _ = self.focused_id.try_set(None);
                } else if let Some(id) = saved_id
                    && self.has_focus_item(id, Some(saved_zone))
                {
                    let _ = self.pending_restore.try_with(|slot| *slot = None);
                    self.set_focused_id(Some(id), false);
                } else {
                    if let Some(id) = saved_id {
                        let _ = self.pending_restore.try_with(|slot| *slot = Some((saved_zone, id)));
                    }
                    if saved_zone != NavZone::Sidebar {
                        let next = self.pick_preferred_in_zone(saved_zone);
                        self.set_focused_id(next, false);
                    } else {
                        let _ = self.focused_id.try_set(None);
                    }
                }
            }
        }
    }

    fn update_focus_bounds(self, id: u64, rect: FocusRect) {
        if !rect.is_valid() {
            return;
        }
        let _ = self.focus_items.try_with(|items| {
            if let Some(entry) = items.iter_mut().find(|it| it.id == id) {
                entry.bounds = Some(rect);
            }
        });
    }

    fn update_focus_element_ref(self, id: u64, el: ElementRef) {
        let _ = self.focus_items.try_with(|items| {
            if let Some(entry) = items.iter_mut().find(|it| it.id == id) {
                entry.element_ref = Some(el);
            }
        });
    }

    fn measure_focus_entry(self, id: u64) {
        let el = self
            .focus_items
            .try_with(|items| items.iter().find(|it| it.id == id).and_then(|it| it.element_ref))
            .flatten();
        let Some(el) = el else {
            return;
        };
        drop(spawn(async move {
            if let Some(m) = el.measure().await {
                self.update_focus_bounds(
                    id,
                    FocusRect::new(m.page.x.0, m.page.y.0, m.frame.size.width.0, m.frame.size.height.0),
                );
            }
        }));
    }

    fn refresh_focus_bounds(self) {
        let targets: Vec<(u64, ElementRef)> = self
            .focus_items
            .try_with(|items| items.iter().filter_map(|it| it.element_ref.map(|el| (it.id, el))).collect())
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        drop(spawn(async move {
            for (id, el) in targets {
                if let Some(m) = el.measure().await {
                    self.update_focus_bounds(
                        id,
                        FocusRect::new(m.page.x.0, m.page.y.0, m.frame.size.width.0, m.frame.size.height.0),
                    );
                }
            }
        }));
    }

    fn set_zone_with(self, zone: NavZone, allow_memory: bool) {
        let _ = self.pending_restore.try_with(|slot| *slot = None);
        self.zone.set(zone);
        self.focus_auto.set(true);
        if zone == NavZone::Sidebar {
            self.focused_id.set(None);
        } else {
            let remembered = allow_memory
                .then(|| {
                    self.last_focused_by_zone
                        .try_with(|map| map.get(&zone).copied())
                        .flatten()
                        .filter(|id| self.has_focus_item(*id, Some(zone)))
                })
                .flatten();
            let next = remembered.or_else(|| self.pick_preferred_in_zone(zone));
            if remembered.is_some() {
                self.focus_auto.set(false);
            }
            self.set_focused_id(next, false);
        }
    }

    /// Enters Navigate mode directly in `zone` (for example, jumping onto PR actions in Right Stage
    /// immediately after activating a PR chip).
    pub(crate) fn focus_zone(self, zone: NavZone) {
        if self.mode.get_untracked() != NavMode::Navigate {
            self.mode.set(NavMode::Navigate);
        }
        self.set_zone_with(zone, false);
    }

    /// Moves Navigate focus left (`dir < 0`) or right (`dir > 0`) across `Sidebar <-> Session <-> Stage`,
    /// skipping empty non-sidebar zones. Returns `true` if focus moved to another zone.
    pub(crate) fn step_zone(self, dir: isize) -> bool {
        if self.active_trapping_scope().is_some() {
            return false;
        }
        let order = [NavZone::Sidebar, NavZone::Session, NavZone::Stage];
        let cur = self.zone.get_untracked();
        let Some(mut idx) = order.iter().position(|z| *z == cur).map(|i| i as isize) else {
            return false;
        };
        loop {
            idx += dir.signum();
            if idx < 0 || idx >= order.len() as isize {
                return false;
            }
            let candidate = order[idx as usize];
            let has_items = candidate == NavZone::Sidebar
                || self.focus_items.with(|items| items.iter().any(|it| it.zone == candidate));
            if has_items {
                self.set_zone_with(candidate, true);
                return true;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_focus_entry(
        self,
        id: u64,
        zone: NavZone,
        scope_id: Option<u64>,
        row: u8,
        order: u16,
        preferred: bool,
        on_activate: Rc<dyn Fn() -> bool>,
    ) {
        let in_trap = scope_id.is_some_and(|sid| self.is_trapping_scope_id(sid));
        let floats = scope_id.is_some_and(|sid| self.is_floating_scope_id(sid));
        let inserted = self.focus_items.with(|items| {
            if items.iter().any(|it| it.id == id) {
                return false;
            }
            items.push(FocusEntry {
                id,
                zone,
                scope_id,
                in_trap,
                floats,
                row,
                order,
                preferred,
                bounds: None,
                element_ref: None,
                on_activate,
            });
            true
        });
        if !inserted {
            return;
        }
        self.focus_version.update(|v| *v = v.wrapping_add(1));

        if self.mode.get_untracked() != NavMode::Navigate {
            return;
        }
        if let Some(trap) = self.active_trapping_scope() {
            if scope_id == Some(trap.id) {
                let cur = self.focused_id.get_untracked();
                let auto = self.focus_auto.get_untracked();
                let cur_in_trap = cur.is_some_and(|cid| {
                    self.focus_items
                        .with(|items| items.iter().any(|it| it.id == cid && it.within(trap.zone, Some(trap.id))))
                });
                let cur_is_preferred = cur.is_some_and(|cid| {
                    self.focus_items.with(|items| items.iter().any(|it| it.id == cid && it.preferred))
                });
                if !cur_in_trap || (auto && preferred && !cur_is_preferred) {
                    self.set_focused_id(Some(id), false);
                }
            }
            return;
        }
        if in_trap {
            return;
        }

        let matched_pending = self
            .pending_restore
            .try_with(|slot| {
                if *slot == Some((zone, id)) {
                    *slot = None;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if matched_pending {
            self.zone.set(zone);
            self.focus_auto.set(false);
            self.set_focused_id(Some(id), false);
            return;
        }

        if zone != NavZone::Sidebar && self.zone.get_untracked() == zone {
            let cur = self.focused_id.get_untracked();
            let auto = self.focus_auto.get_untracked();
            let cur_is_preferred = cur
                .is_some_and(|cid| self.focus_items.with(|items| items.iter().any(|it| it.id == cid && it.preferred)));
            if cur.is_none() || (auto && preferred && !cur_is_preferred) {
                self.set_focused_id(Some(id), false);
            }
        }
    }

    fn remove_focus_entry(self, id: u64, zone: NavZone, step_back_if_empty: bool) {
        let removed = self
            .focus_items
            .try_with(|items| {
                if let Some(pos) = items.iter().position(|it| it.id == id) {
                    let entry = items.remove(pos);
                    Some((entry.scope_id, entry.in_trap, entry.floats))
                } else {
                    None
                }
            })
            .flatten();
        let Some((removed_scope, removed_in_trap, floated)) = removed else {
            return;
        };
        let _ = self.last_user_focus.try_with(|slot| {
            if slot.is_some_and(|(_, last_id)| last_id == id) {
                *slot = None;
            }
        });
        let _ = self.last_focused_by_zone.try_with(|map| {
            if map.get(&zone) == Some(&id) {
                map.remove(&zone);
            }
        });
        if let Some(next_ver) = untracked(|| self.focus_version.try_get()).map(|v| v.wrapping_add(1)) {
            let _ = self.focus_version.try_set(next_ver);
        }
        let active_zone = untracked(|| self.zone.try_get()).unwrap_or(NavZone::Sidebar);
        let was_focused = untracked(|| self.focused_id.try_get()).flatten() == Some(id);
        if was_focused {
            let trap = self.active_trapping_scope();
            let before = if floated { self.before_floating.try_with(Option::take).flatten() } else { None };
            let back = before.filter(|before| {
                let still = |items: &mut Vec<FocusEntry>| {
                    items.iter().any(|it| it.id == *before && it.within(active_zone, trap.as_ref().map(|s| s.id)))
                };
                self.focus_items.try_with(still).unwrap_or(false)
            });
            let next = if back.is_some() {
                back
            } else if let Some(trap) = trap
                && (floated || removed_scope == Some(trap.id))
            {
                self.pick_preferred_in_scope(trap.id)
            } else if !removed_in_trap && active_zone == zone && zone != NavZone::Sidebar {
                self.pick_preferred_in_zone(zone)
            } else {
                None
            };
            let _ = self.focus_auto.try_set(back.is_none());
            let _ = self.focused_id.try_set(next);
            let has_pending_restore = self.pending_restore.try_with(|slot| slot.is_some()).unwrap_or(false);
            if step_back_if_empty
                && !removed_in_trap
                && !has_pending_restore
                && next.is_none()
                && active_zone == zone
                && zone != NavZone::Sidebar
                && self.active_trapping_scope().is_none()
                && untracked(|| self.mode.try_get()) == Some(NavMode::Navigate)
            {
                let _ = self.step_zone(-1);
            }
        }
    }

    /// Registers a focusable control in `zone` for multi-zone Navigate mode, automatically
    /// cleaning up on unmount and re-targeting focus if the active control unmounts.
    #[cfg(test)]
    pub(crate) fn register_focus(
        self,
        zone: NavZone,
        row: u8,
        order: u16,
        preferred: bool,
        on_activate: impl Fn() -> bool + 'static,
    ) -> FocusHandle {
        let id = next_id();
        let trap_scope = current_focus_scope().filter(|s| s.trap);
        let eff_zone = trap_scope.as_ref().map_or(zone, |s| s.zone);
        let scope_id = trap_scope.map(|s| s.id);
        self.add_focus_entry(id, eff_zone, scope_id, row, order, preferred, Rc::new(on_activate));
        cleanup(move || {
            self.remove_focus_entry(id, eff_zone, false);
        });
        FocusHandle { nav: self, id }
    }

    #[cfg(test)]
    pub(crate) fn register_focus_when(
        self,
        zone: NavZone,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: impl Fn() -> bool + 'static,
        on_activate: impl Fn() -> bool + 'static,
    ) -> FocusHandle {
        self.register_focus_in_scope(zone, None, row, order, preferred, None, Box::new(enabled), Rc::new(on_activate))
    }

    /// Registers a focusable control using the nearest enclosing [`FocusScope`] (falling back
    /// to `fallback_zone` when no scope is active), combining the scope's enabled gate with
    /// `enabled()`, and binding `element_ref` immediately for layout measurement and auto-scroll.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_focus_scoped_when(
        self,
        fallback_zone: NavZone,
        row: u8,
        order: u16,
        preferred: bool,
        element_ref: Option<ElementRef>,
        enabled: Box<dyn Fn() -> bool>,
        on_activate: Rc<dyn Fn() -> bool>,
    ) -> FocusHandle {
        let scope = current_focus_scope();
        let zone = scope.as_ref().map_or(fallback_zone, |s| s.zone);
        let scope_id = scope.as_ref().map(|s| s.id);
        let scope_enabled = scope.map(|s| s.enabled);
        let combined: Box<dyn Fn() -> bool> = match scope_enabled {
            Some(scope_fn) => Box::new(move || scope_fn() && enabled()),
            None => enabled,
        };
        self.register_focus_in_scope(zone, scope_id, row, order, preferred, element_ref, combined, on_activate)
    }

    #[allow(clippy::too_many_arguments)]
    fn register_focus_in_scope(
        self,
        zone: NavZone,
        scope_id: Option<u64>,
        row: u8,
        order: u16,
        preferred: bool,
        element_ref: Option<ElementRef>,
        enabled: Box<dyn Fn() -> bool>,
        on_activate: Rc<dyn Fn() -> bool>,
    ) -> FocusHandle {
        let id = next_id();
        let saved_ref: Stored<Option<ElementRef>> = stored(element_ref);
        let saved_bounds: Stored<Option<FocusRect>> = stored(None);
        if untracked(&enabled) {
            self.add_focus_entry(id, zone, scope_id, row, order, preferred, Rc::clone(&on_activate));
            if let Some(el) = element_ref {
                self.update_focus_element_ref(id, el);
            }
        }
        effect(move || {
            if enabled() {
                let cb = Rc::clone(&on_activate);
                untracked(|| {
                    self.add_focus_entry(id, zone, scope_id, row, order, preferred, cb);
                    if let Some(el) = saved_ref.with(|slot| *slot) {
                        self.update_focus_element_ref(id, el);
                    }
                    if let Some(bounds) = saved_bounds.with(|slot| *slot) {
                        self.update_focus_bounds(id, bounds);
                    }
                    self.measure_focus_entry(id);
                });
            } else {
                untracked(|| {
                    if let Some((el, bounds)) = self
                        .focus_items
                        .try_with(|items| items.iter().find(|it| it.id == id).map(|it| (it.element_ref, it.bounds)))
                        .flatten()
                    {
                        if el.is_some() {
                            let _ = saved_ref.try_with(|slot| *slot = el);
                        }
                        if bounds.is_some() {
                            let _ = saved_bounds.try_with(|slot| *slot = bounds);
                        }
                    }
                    self.remove_focus_entry(id, zone, true);
                });
            }
        });
        cleanup(move || {
            self.remove_focus_entry(id, zone, false);
        });
        FocusHandle { nav: self, id }
    }

    fn pick_preferred_in_zone(self, zone: NavZone) -> Option<u64> {
        self.focus_items
            .try_with(|items| {
                let mut in_zone: Vec<&FocusEntry> = items.iter().filter(|it| it.zone == zone && !it.in_trap).collect();
                in_zone.sort_by_key(|it| (it.row, it.order, it.id));
                in_zone.iter().find(|it| it.preferred).or_else(|| in_zone.first()).map(|it| it.id)
            })
            .flatten()
    }

    fn pick_preferred_in_scope(self, scope_id: u64) -> Option<u64> {
        self.focus_items
            .try_with(|items| {
                let mut in_scope: Vec<&FocusEntry> = items.iter().filter(|it| it.scope_id == Some(scope_id)).collect();
                in_scope.sort_by_key(|it| (it.row, it.order, it.id));
                in_scope.iter().find(|it| it.preferred).or_else(|| in_scope.first()).map(|it| it.id)
            })
            .flatten()
    }

    fn step_focus_in_zone(self, zone: NavZone, trap_scope_id: Option<u64>, dir_x: isize, dir_y: isize) -> bool {
        let sorted: Vec<(u64, u8, u16, bool, Option<FocusRect>)> = self.focus_items.with(|items| {
            let mut list: Vec<(u64, u8, u16, bool, Option<FocusRect>)> = items
                .iter()
                .filter(|it| it.within(zone, trap_scope_id))
                .map(|it| (it.id, it.row, it.order, it.preferred, it.bounds))
                .collect();
            list.sort_by_key(|&(_, row, order, id_pref, _)| (row, order, !id_pref));
            list
        });
        if sorted.is_empty() {
            if trap_scope_id.is_none() {
                if dir_x < 0 {
                    let _ = self.step_zone(-1);
                } else if dir_x > 0 {
                    let _ = self.step_zone(1);
                }
            }
            return true;
        }
        let cur_id = self.focused_id.get_untracked().filter(|id| sorted.iter().any(|(it, ..)| it == id));
        let cur_id = match cur_id {
            Some(id) => id,
            None => {
                let first = sorted.iter().find(|it| it.3).or_else(|| sorted.first()).map(|it| it.0);
                self.set_focused_id(first, false);
                return true;
            }
        };
        let Some(&(_, cur_row, _, _, cur_bounds)) = sorted.iter().find(|(id, ..)| *id == cur_id) else {
            return true;
        };

        let mut sidebar_half_only: Option<bool> = None;
        if trap_scope_id.is_none() && zone == NavZone::Sidebar && dir_y != 0 {
            if cur_row <= 1 {
                let head_rows: Vec<u8> = {
                    let mut r: Vec<u8> = sorted.iter().filter(|(_, r, ..)| *r <= 1).map(|(_, r, ..)| *r).collect();
                    r.dedup();
                    r
                };
                let head_pos = head_rows.iter().position(|r| *r == cur_row);
                if dir_y > 0 && head_pos.is_some_and(|p| p + 1 == head_rows.len()) {
                    self.return_to_sidebar_list(false);
                    return true;
                }
                if dir_y < 0 && head_pos == Some(0) {
                    if let Some(foot) = self.pick_sidebar_chrome_row(true, true)
                        && foot != cur_id
                    {
                        self.focus_auto.set(false);
                        self.set_focused_id(Some(foot), true);
                    }
                    return true;
                }
                sidebar_half_only = Some(false);
            } else {
                let foot_rows: Vec<u8> = {
                    let mut r: Vec<u8> = sorted.iter().filter(|(_, r, ..)| *r >= 2).map(|(_, r, ..)| *r).collect();
                    r.dedup();
                    r
                };
                let foot_pos = foot_rows.iter().position(|r| *r == cur_row);
                if dir_y < 0 && foot_pos == Some(0) {
                    self.return_to_sidebar_list(true);
                    return true;
                }
                if dir_y > 0 && foot_pos.is_some_and(|p| p + 1 == foot_rows.len()) {
                    if let Some(head) = self.pick_sidebar_chrome_row(false, false)
                        && head != cur_id
                    {
                        self.focus_auto.set(false);
                        self.set_focused_id(Some(head), true);
                    }
                    return true;
                }
                sidebar_half_only = Some(true);
            }
        }

        let in_sidebar_half = |row: u8| match sidebar_half_only {
            Some(false) => row <= 1,
            Some(true) => row >= 2,
            None => true,
        };
        let half_sorted: Vec<(u64, u8, u16, bool, Option<FocusRect>)> = if sidebar_half_only.is_some() {
            sorted.iter().copied().filter(|(_, r, ..)| in_sidebar_half(*r)).collect()
        } else {
            sorted
        };

        let bounded: Vec<(u64, FocusRect)> =
            half_sorted.iter().filter_map(|&(id, _, _, _, b)| b.filter(|r| r.is_valid()).map(|r| (id, r))).collect();
        if let Some(cur_rect) = cur_bounds.filter(|r| r.is_valid())
            && bounded.len() >= 2
        {
            if let Some(next_id) = pick_spatial_neighbor(cur_id, cur_rect, &bounded, dir_x, dir_y).or_else(|| {
                (trap_scope_id.is_some() && dir_x != 0)
                    .then(|| pick_spatial_column_neighbor(cur_id, cur_rect, &bounded, dir_x))
                    .flatten()
            }) {
                self.focus_auto.set(false);
                self.set_focused_id(Some(next_id), true);
                return true;
            }
            if dir_x != 0 {
                if trap_scope_id.is_none() {
                    let _ = self.step_zone(dir_x.signum());
                }
                return true;
            }
            if bounded.len() == half_sorted.len() {
                return !(zone == NavZone::Stage && trap_scope_id.is_none() && dir_y > 0);
            }
        }

        if dir_x != 0 {
            let row_items: Vec<u64> =
                half_sorted.iter().filter(|(_, r, ..)| *r == cur_row).map(|(id, ..)| *id).collect();
            let pos = row_items.iter().position(|id| *id == cur_id).unwrap_or(0);
            if dir_x < 0 {
                if pos > 0 {
                    self.focus_auto.set(false);
                    self.set_focused_id(Some(row_items[pos - 1]), true);
                } else if trap_scope_id.is_none() {
                    let _ = self.step_zone(-1);
                }
            } else if pos + 1 < row_items.len() {
                self.focus_auto.set(false);
                self.set_focused_id(Some(row_items[pos + 1]), true);
            } else if trap_scope_id.is_none() {
                let _ = self.step_zone(1);
            }
            return true;
        }

        if dir_y != 0 {
            let mut rows: Vec<u8> = half_sorted.iter().map(|(_, r, ..)| *r).collect();
            rows.dedup();
            let r_pos = rows.iter().position(|r| *r == cur_row).unwrap_or(0);
            let next_r_pos = (r_pos as isize + dir_y.signum()).clamp(0, rows.len().saturating_sub(1) as isize) as usize;
            let next_row = rows[next_r_pos];
            if next_row != cur_row {
                let cur_row_items: Vec<u64> =
                    half_sorted.iter().filter(|(_, r, ..)| *r == cur_row).map(|(id, ..)| *id).collect();
                let col = cur_row_items.iter().position(|id| *id == cur_id).unwrap_or(0);
                let next_row_items: Vec<u64> =
                    half_sorted.iter().filter(|(_, r, ..)| *r == next_row).map(|(id, ..)| *id).collect();
                let target = next_row_items[col.min(next_row_items.len().saturating_sub(1))];
                self.focus_auto.set(false);
                self.set_focused_id(Some(target), true);
                return true;
            }
            return !(zone == NavZone::Stage && trap_scope_id.is_none() && dir_y > 0);
        }
        true
    }

    fn handle_focus_nav(self, action: NavAction, repeat: bool, on_back_reject_card: impl Fn() -> bool) -> bool {
        if self.mode.get_untracked() != NavMode::Navigate {
            return false;
        }
        let trap = self.active_trapping_scope();
        let zone = trap.as_ref().map_or_else(|| self.zone.get_untracked(), |s| s.zone);
        if trap.is_none() {
            if self.keys_of.get_untracked().covers_sessions() {
                return false;
            }
            if zone == NavZone::Sidebar && self.focused_id.get_untracked().is_none() {
                return false;
            }
        }
        let trap_scope_id = trap.as_ref().map(|s| s.id);
        match action {
            NavAction::Move(NavDirection::Up) => self.step_focus_in_zone(zone, trap_scope_id, 0, -1),
            NavAction::Move(NavDirection::Down) => self.step_focus_in_zone(zone, trap_scope_id, 0, 1),
            NavAction::Move(NavDirection::Left) if !repeat => self.step_focus_in_zone(zone, trap_scope_id, -1, 0),
            NavAction::Move(NavDirection::Right) if !repeat => self.step_focus_in_zone(zone, trap_scope_id, 1, 0),
            NavAction::DoubleRight if !repeat => {
                let _ = self.step_focus_in_zone(zone, trap_scope_id, 1, 0);
                let cur_zone = trap.as_ref().map_or_else(|| self.zone.get_untracked(), |s| s.zone);
                if trap.is_some() || cur_zone != NavZone::Sidebar || self.focused_id.get_untracked().is_some() {
                    let _ = self.step_focus_in_zone(cur_zone, trap_scope_id, 1, 0);
                }
                true
            }
            NavAction::Confirm if !repeat => {
                let target_id = self.focused_id.get_untracked().or_else(|| {
                    trap_scope_id
                        .and_then(|sid| self.pick_preferred_in_scope(sid))
                        .or_else(|| self.pick_preferred_in_zone(zone))
                });
                let cb = target_id.and_then(|id| {
                    self.focus_items.with(|items| items.iter().find(|it| it.id == id).map(|it| it.on_activate.clone()))
                });
                if let (Some(id), Some(cb)) = (target_id, cb) {
                    let _ = self.last_activated.try_with(|slot| *slot = Some((zone, id, Instant::now())));
                    let _ = cb();
                }
                true
            }
            NavAction::Back if !repeat => {
                if let Some(dismiss) = trap.as_ref().and_then(|s| s.on_dismiss.as_ref())
                    && dismiss()
                {
                    return true;
                }
                if !on_back_reject_card() {
                    self.set_mode(NavMode::Session);
                }
                true
            }
            _ => false,
        }
    }

    /// Registers a scoped directional navigation target (such as Glance, Palette, Navigate
    /// sidebar, Stage mode, or multi-choice question options), automatically removed on `cleanup`.
    pub(crate) fn register_nav(
        self,
        priority: NavPriority,
        active: impl Fn() -> bool + 'static,
        handlers: NavHandlers,
    ) -> u64 {
        let id = next_id();
        let reg = NavRegistration { id, priority, active: Rc::new(active), handlers };
        self.nav_targets.with(|list| list.push(reg));
        cleanup(move || {
            let _ = self.nav_targets.try_with(|list| list.retain(|entry| entry.id != id));
        });
        id
    }

    fn active_nav_entries(self) -> Vec<(NavPriority, NavActive, NavHandlers)> {
        self.nav_targets.with(|list| {
            let mut active: Vec<(NavPriority, usize, NavActive, NavHandlers)> = list
                .iter()
                .enumerate()
                .filter(|(_, reg)| untracked(|| (reg.active)()))
                .map(|(idx, reg)| (reg.priority, idx, reg.active.clone(), reg.handlers.clone()))
                .collect();
            active.sort_by_key(|a| std::cmp::Reverse((a.0, a.1)));
            active.into_iter().map(|(prio, _, act, h)| (prio, act, h)).collect()
        })
    }

    /// Dispatches a directional/confirm/back navigation action across active overlay, focus, and
    /// surface handlers.
    pub(crate) fn dispatch_action(
        self,
        action: NavAction,
        repeat: bool,
        on_back_reject_card: impl Fn() -> bool,
    ) -> bool {
        let entries = self.active_nav_entries();
        let dispatch_entry = |active: &NavActive, handlers: &NavHandlers| -> bool {
            if action == NavAction::DoubleRight && !repeat {
                if handlers.invoke(NavAction::Move(NavDirection::Right), false) {
                    if untracked(|| active()) {
                        let _ = handlers.invoke(NavAction::Move(NavDirection::Right), false);
                    }
                    return true;
                }
                false
            } else {
                handlers.invoke(action, repeat)
            }
        };
        // Overlay and Pane surfaces (Palette, Glance) always outrank Navigate zone focus.
        for (priority, active, handlers) in &entries {
            if *priority >= NavPriority::Pane && dispatch_entry(active, handlers) {
                return true;
            }
        }
        if self.handle_focus_nav(action, repeat, on_back_reject_card) {
            return true;
        }
        for (priority, active, handlers) in &entries {
            if *priority < NavPriority::Pane && dispatch_entry(active, handlers) {
                return true;
            }
        }
        // Pressing Down past the last focusable row in Navigate · Stage falls through to surface
        // handlers (to drop into Stage scroll mode) without ever leaking into Session feed scroll.
        self.mode.get_untracked() == NavMode::Navigate
            && self.active_trapping_scope().is_none()
            && self.zone.get_untracked() == NavZone::Stage
            && matches!(action, NavAction::Move(NavDirection::Down))
    }

    /// Dispatches a mic press/release edge to the highest-priority active nav surface that
    /// intercepts it (e.g., Sidebar Navigate mode starting a voice session).
    pub(crate) fn dispatch_mic(self, pressed: bool) -> bool {
        for (_, _, handlers) in self.active_nav_entries() {
            let handled = if pressed {
                handlers.mic_press.as_ref().is_some_and(|f| f())
            } else {
                handlers.mic_release.as_ref().is_some_and(|f| f())
            };
            if handled {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::element::create_root;

    use super::*;

    /// A button, `row` rows from the top, in `scope`, for as long as its owner lives.
    fn button(nav: SpatialNav, scope: &FocusScope, row: u8) -> (Owner, u64) {
        let (owner, id) = create_root(|| {
            let (enabled, pressed) = (Box::new(|| true), Rc::new(|| true));
            nav.register_focus_in_scope(scope.zone, Some(scope.id), row, 0, false, None, enabled, pressed).id
        });
        nav.update_focus_bounds(id, FocusRect::new(0.0, 40.0 * f32::from(row), 100.0, 30.0));
        (owner, id)
    }

    #[test]
    fn what_floats_is_reached_from_a_dialog_too_and_hands_the_focus_back() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let nav = SpatialNav::new(signal(KeysOf::Sessions));
        let go = |action| assert!(nav.dispatch_action(action, false, || false));
        let (up, down) = (NavAction::Move(NavDirection::Up), NavAction::Move(NavDirection::Down));
        let focused = || nav.focused_id.get_untracked();

        let page = FocusScope::new(NavZone::Session, Rc::new(|| true), false, None);
        nav.register_focus_scope(page.clone());
        let (_page, behind) = button(nav, &page, 1);
        nav.focus_zone(NavZone::Session);
        assert_eq!(focused(), Some(behind));

        let open = signal(true);
        let dialog = FocusScope::new(NavZone::Session, Rc::new(move || open.get()), true, None);
        nav.register_focus_scope(dialog.clone());
        let (_first, first) = button(nav, &dialog, 2);
        let (_second, second) = button(nav, &dialog, 3);
        assert_eq!(focused(), Some(first));
        go(up);
        assert_eq!(focused(), Some(first), "the page behind it is out of reach");

        let pill = FocusScope::floating(NavZone::Session);
        nav.register_focus_scope(pill.clone());
        let (floating, stop) = button(nav, &pill, 0);
        assert_eq!(focused(), Some(first), "what floats takes no focus by itself");
        go(down);
        go(up);
        go(up);
        assert_eq!(focused(), Some(stop));
        let (third_owner, _) = button(nav, &dialog, 4);
        assert_eq!(focused(), Some(stop), "what comes to the dialog leaves the focus there");
        third_owner.dispose();
        go(down);
        assert_eq!(focused(), Some(first));

        nav.set_focused_id(Some(second), true);
        nav.set_focused_id(Some(stop), true);
        floating.dispose();
        assert_eq!(focused(), Some(second), "it goes back where it was, not to the page behind");

        let (floating, stop) = button(nav, &pill, 0);
        nav.set_focused_id(Some(stop), true);
        open.set(false);
        assert_eq!(focused(), Some(behind), "a dialog that closes gives it back to the page");
        go(up);
        assert_eq!(focused(), Some(stop), "it is reached with no dialog as well");
        floating.dispose();
        assert_eq!(focused(), Some(behind));
    }
}
