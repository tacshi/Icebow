//! Companion Right Stage and Surface API.
//!
//! Live, interactive surfaces (Terminal, Simulator, and future plugin Canvases) register against a
//! single [`Stage`] owned by [`crate::desk::Desk`]. Closed by default (`0px` chrome), the Stage
//! docks beside the conversation on wide windows, auto-parks the left session list on medium
//! windows so the layout stays at two comfortable columns, expands to full workspace on demand,
//! and degrades to a full-screen sheet on phones and narrow windows.

use std::rc::Rc;

use alton_proto::SessionId;
use nsh_core::prelude::*;

use crate::{
    prefs::Prefs,
    ui::{Icon, LineField},
};

/// Minimum width of any docked Right Stage surface.
pub(crate) const MIN_STAGE_WIDTH: f32 = 320.0;
/// Default docked Stage width when no preference is stored yet.
pub(crate) const DEFAULT_STAGE_WIDTH: f32 = 460.0;
/// Minimum width preserved for the conversation column beside a docked Stage.
pub(crate) const MIN_CHAT_WIDTH: f32 = 420.0;
/// Minimum width of a window where Inbox + Chat + Stage can all coexist without auto-parking Inbox.
pub(crate) use crate::ui::WIDE_STAGE_BREAKPOINT;
/// Width of the left Inbox sidebar (mirrors `layout::INBOX`).
pub(crate) const INBOX_WIDTH: f32 = 300.0;
/// Default fraction of Stage height given to the top surface when split vertically.
pub(crate) const DEFAULT_SPLIT_RATIO: f32 = 0.60;
/// Minimum height of each pane inside a vertically split Stage.
pub(crate) const MIN_SPLIT_PANE_HEIGHT: f32 = 180.0;
/// Minimum Stage height required before offering an internal vertical split.
pub(crate) const MIN_SPLIT_TOTAL_HEIGHT: f32 = 420.0;

/// Stable identifier of a surface hosted in the Right Stage.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct SurfaceId(pub SharedString);

impl SurfaceId {
    pub(crate) const TERMINAL: &'static str = "terminal";
    pub(crate) const SIMULATOR: &'static str = "simulator";
    pub(crate) const SESSION: &'static str = "session";
    pub(crate) const FILE: &'static str = "file";
    pub(crate) const GITHUB: &'static str = "github";
    pub(crate) const PLAN: &'static str = "plan";
    pub(crate) const CHANGES: &'static str = "changes";
    pub(crate) const FILES: &'static str = "files";
    pub(crate) const PREVIEW: &'static str = "preview";

    pub(crate) fn terminal() -> Self {
        Self(SharedString::from(Self::TERMINAL))
    }

    pub(crate) fn simulator() -> Self {
        Self(SharedString::from(Self::SIMULATOR))
    }

    pub(crate) fn session() -> Self {
        Self(SharedString::from(Self::SESSION))
    }

    pub(crate) fn file() -> Self {
        Self(SharedString::from(Self::FILE))
    }

    pub(crate) fn github() -> Self {
        Self(SharedString::from(Self::GITHUB))
    }

    pub(crate) fn plan() -> Self {
        Self(SharedString::from(Self::PLAN))
    }

    pub(crate) fn changes() -> Self {
        Self(SharedString::from(Self::CHANGES))
    }

    pub(crate) fn files() -> Self {
        Self(SharedString::from(Self::FILES))
    }

    pub(crate) fn preview() -> Self {
        Self(SharedString::from(Self::PREVIEW))
    }

    #[allow(dead_code)]
    pub(crate) fn canvas(plugin: &str, id: &str) -> Self {
        Self::canvas_scoped(&alton_proto::CanvasScope::Host, plugin, id)
    }

    pub(crate) fn canvas_scoped(scope: &alton_proto::CanvasScope, plugin: &str, id: &str) -> Self {
        match scope {
            alton_proto::CanvasScope::Host => Self(SharedString::from(format!("canvas:host:{plugin}:{id}"))),
            alton_proto::CanvasScope::Session { session } => {
                Self(SharedString::from(format!("canvas:session:{}:{plugin}:{id}", session.0)))
            }
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        self.0.as_ref()
    }
}

/// Which scope a surface belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SurfaceScope {
    /// Follows a computer/host (Terminal, Simulator).
    Host,
    /// Bound to a specific session (future agent/plugin Canvas).
    #[allow(dead_code)]
    Session(SessionId),
}

/// How the Stage is currently presenting a surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presentation {
    /// Single occupant docked beside the conversation.
    Docked,
    /// Top pane inside a vertically split Stage.
    SplitTop,
    /// Bottom pane inside a vertically split Stage (e.g., Terminal pinned under Canvas/Simulator).
    SplitBottom,
    /// Maximized over the desktop workspace.
    Full,
    /// Sheet / full-screen presentation on phones and narrow windows (`!panes()`).
    Sheet,
}

/// Outer mode of the Right Stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StageMode {
    Closed,
    Docked,
    Full,
}

/// Optional status badge displayed on a surface's switcher pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum SurfaceBadge {
    Count(usize),
    Live,
    Attention,
}

/// Declarative metadata for a surface registered with [`Stage`].
#[derive(Clone)]
pub(crate) struct SurfaceSpec {
    pub id: SurfaceId,
    pub scope: SurfaceScope,
    pub title: Memo<SharedString>,
    pub close_label: Memo<SharedString>,
    pub icon: Icon,
    #[allow(dead_code)]
    pub symbol: &'static str,
    pub min_width: f32,
    pub can_split_bottom: bool,
    pub keep_alive: bool,
    pub available: Memo<bool>,
    #[allow(dead_code)]
    pub badge: Memo<Option<SurfaceBadge>>,
}

/// Reactive context injected into every surface's view and header controls.
#[derive(Clone, Copy)]
pub(crate) struct SurfaceContext {
    pub stage: Stage,
    pub presentation: Memo<Presentation>,
    pub active: Memo<bool>,
    pub field: LineField,
}

/// Contract implemented by built-in surfaces (Terminal, Simulator) and future plugin Canvases.
pub(crate) trait Surface: 'static {
    fn spec(&self) -> SurfaceSpec;
    fn body(&self, ctx: SurfaceContext) -> AnyElement;

    /// Optional leading content placed inside the Stage header when this surface owns the bar
    /// (for example Terminal's machine picker + shell tab strip).
    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        None
    }

    /// Optional compact controls placed at the trailing side of the Stage header.
    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        None
    }

    /// Whether the surface renders its own full-viewport chrome in `Presentation::Full` or
    /// `Presentation::Sheet` (e.g., Simulator's studio stage backdrop and phone auto-hiding bar).
    fn owns_chrome(&self, _presentation: Presentation) -> bool {
        false
    }
}

/// Clamps the docked Right Stage width so neither the Stage nor the conversation column gets
/// squished below readable bounds.
pub(crate) fn clamp_stage_width(desired: f32, window_width: f32, side_visible: bool, min_surface: f32) -> f32 {
    let min_w = min_surface.max(MIN_STAGE_WIDTH);
    let side_w = if side_visible { INBOX_WIDTH } else { 0.0 };
    let remaining = (window_width - side_w).max(min_w);
    let max_by_chat = (remaining - MIN_CHAT_WIDTH).max(min_w);
    let max_share = if side_visible { remaining * 0.60 } else { remaining * 0.65 };
    let max_w = max_by_chat.min(max_share.max(min_w));
    desired.clamp(min_w, max_w)
}

/// Whether opening a docked Stage at `window_width` should auto-park the left Inbox sidebar so
/// Chat + Stage stay at two comfortable columns instead of three cramped ones.
pub(crate) fn should_park_side(window_width: f32, panes_active: bool, stage_docked: bool) -> bool {
    panes_active && stage_docked && window_width < WIDE_STAGE_BREAKPOINT
}

/// Clamps the top pane fraction inside a vertically split Stage so both panes stay at least
/// [`MIN_SPLIT_PANE_HEIGHT`] tall.
pub(crate) fn clamp_split_ratio(desired: f32, total_height: f32) -> f32 {
    if total_height <= 2.0 * MIN_SPLIT_PANE_HEIGHT {
        return 0.5;
    }
    let min_ratio = (MIN_SPLIT_PANE_HEIGHT / total_height).clamp(0.2, 0.45);
    let max_ratio = (1.0 - min_ratio).clamp(0.55, 0.8);
    desired.clamp(min_ratio, max_ratio)
}

/// Pure state core of [`Stage`], separated so state transitions can be tested without an NSH
/// runtime.
#[derive(Debug, Clone, PartialEq)]
struct StageState {
    mode: StageMode,
    opens_as: StageMode,
    primary: Option<SurfaceId>,
    last_surface: Option<SurfaceId>,
    split_bottom: Option<SurfaceId>,
    open_order: Vec<SurfaceId>,
    width: f32,
    split_ratio: f32,
}

impl StageState {
    fn new(width: f32, split_ratio: f32) -> Self {
        Self {
            mode: StageMode::Closed,
            opens_as: StageMode::Docked,
            primary: None,
            last_surface: None,
            split_bottom: None,
            open_order: Vec::new(),
            width,
            split_ratio,
        }
    }

    fn is_open(&self) -> bool {
        self.mode != StageMode::Closed && self.primary.is_some()
    }

    /// The presentation of `id` given current viewport state.
    fn presentation_of(&self, id: &SurfaceId, panes_active: bool, split_allowed: bool) -> Presentation {
        if !panes_active {
            return Presentation::Sheet;
        }
        if self.mode == StageMode::Full {
            return Presentation::Full;
        }
        if split_allowed && self.split_bottom.is_some() {
            if self.split_bottom.as_ref() == Some(id) {
                return Presentation::SplitBottom;
            }
            if self.primary.as_ref() == Some(id) {
                return Presentation::SplitTop;
            }
        }
        Presentation::Docked
    }

    fn is_surface_open(&self, id: &SurfaceId) -> bool {
        self.is_open() && self.open_order.iter().any(|open| open == id)
    }

    fn is_surface_visible(&self, id: &SurfaceId) -> bool {
        self.is_open() && (self.primary.as_ref() == Some(id) || self.split_bottom.as_ref() == Some(id))
    }

    fn open(&mut self, id: SurfaceId) {
        self.last_surface = Some(id.clone());
        if !self.open_order.contains(&id) {
            self.open_order.push(id.clone());
        }
        if self.split_bottom.as_ref() == Some(&id) {
            // Already visible in the bottom split — keep the split intact unless closed.
            if self.mode == StageMode::Closed {
                self.split_bottom = None;
                self.primary = Some(id);
            }
        } else {
            self.primary = Some(id);
        }
        if self.mode == StageMode::Closed {
            self.mode = match self.opens_as {
                StageMode::Full => StageMode::Full,
                StageMode::Docked | StageMode::Closed => StageMode::Docked,
            };
        }
    }

    fn open_as(&mut self, id: SurfaceId, full: bool) {
        let mode = if full { StageMode::Full } else { StageMode::Docked };
        self.opens_as = mode;
        self.open(id);
        self.mode = mode;
    }

    fn toggle(&mut self, id: SurfaceId) -> bool {
        if self.is_open() && (self.primary.as_ref() == Some(&id) || self.split_bottom.as_ref() == Some(&id)) {
            self.close_surface(&id);
            false
        } else {
            self.open(id);
            true
        }
    }

    fn close_surface(&mut self, id: &SurfaceId) {
        self.open_order.retain(|open| open != id);
        if self.split_bottom.as_ref() == Some(id) {
            self.split_bottom = None;
        }
        if self.primary.as_ref() == Some(id) {
            self.primary = self.split_bottom.take().or_else(|| self.open_order.last().cloned());
        }
        if self.primary.is_none() {
            self.mode = StageMode::Closed;
            self.split_bottom = None;
            self.open_order.clear();
        }
    }

    fn close(&mut self) {
        self.mode = StageMode::Closed;
        self.primary = None;
        self.split_bottom = None;
        self.open_order.clear();
    }

    fn toggle_full(&mut self) {
        if !self.is_open() {
            return;
        }
        let next = if self.mode == StageMode::Full { StageMode::Docked } else { StageMode::Full };
        self.opens_as = next;
        self.mode = next;
    }

    fn split_below(&mut self, id: SurfaceId) {
        if !self.open_order.contains(&id) {
            self.open_order.push(id.clone());
        }
        if self.primary.is_none() {
            self.open(id);
            return;
        }
        if self.primary.as_ref() == Some(&id) {
            // Find another open surface to promote to top; if none, keep single pane.
            if let Some(other) = self.open_order.iter().find(|open| *open != &id).cloned() {
                self.primary = Some(other);
                self.split_bottom = Some(id);
            }
        } else {
            self.split_bottom = Some(id);
        }
        if self.mode == StageMode::Closed {
            self.mode = StageMode::Docked;
        }
    }

    fn unsplit(&mut self) {
        self.split_bottom = None;
    }

    fn toggle_split_below(&mut self, id: SurfaceId) {
        if self.split_bottom.as_ref() == Some(&id) {
            self.unsplit();
        } else {
            self.split_below(id);
        }
    }

    fn focus_surface(&mut self, id: SurfaceId) {
        self.last_surface = Some(id.clone());
        if !self.open_order.contains(&id) {
            self.open(id);
            return;
        }
        if self.split_bottom.as_ref() == Some(&id) {
            // Promote bottom split to primary (and clear split if user explicitly picks its tab).
            let prev = self.primary.replace(id);
            if prev.is_some() {
                self.split_bottom = prev;
            }
        } else {
            self.primary = Some(id);
        }
        if self.mode == StageMode::Closed {
            self.mode = StageMode::Docked;
        }
    }

    fn cycle(&mut self, by: isize) {
        if self.open_order.len() <= 1 || !self.is_open() {
            return;
        }
        let current =
            self.primary.as_ref().and_then(|id| self.open_order.iter().position(|open| open == id)).unwrap_or(0);
        let len = self.open_order.len() as isize;
        let next = (current as isize + by).rem_euclid(len) as usize;
        let chosen = self.open_order[next].clone();
        if self.split_bottom.as_ref() == Some(&chosen) {
            self.split_bottom = self.primary.replace(chosen);
        } else {
            self.primary = Some(chosen);
        }
    }
}

/// What a Stage panel shows: the [`Stage`] as it is, except while the panel is still on screen
/// after the Stage closed (sliding or fading away), when it goes on showing the Stage as it was
/// last open rather than going blank.
#[derive(Clone, Copy)]
pub(crate) struct Shown {
    stage: Stage,
    last_open: Stored<StageState>,
    on_screen: Memo<bool>,
}

impl Shown {
    pub(crate) fn new(stage: Stage, on_screen: Memo<bool>) -> Self {
        let last_open = stored(stage.snapshot());
        effect(move || {
            stage.with_state(|s| {
                if s.is_open() {
                    last_open.replace(s.clone());
                }
            });
        });
        Self { stage, last_open, on_screen }
    }

    fn with<R>(&self, f: impl FnOnce(&StageState) -> R) -> R {
        if !self.stage.is_open() && self.on_screen.get() {
            self.last_open.with(|s| f(s))
        } else {
            self.stage.with_state(f)
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.with(StageState::is_open)
    }

    pub(crate) fn primary(&self) -> Option<SurfaceId> {
        self.with(|s| s.primary.clone())
    }

    pub(crate) fn split_bottom(&self) -> Option<SurfaceId> {
        self.with(|s| s.split_bottom.clone())
    }

    pub(crate) fn open_order(&self) -> Vec<SurfaceId> {
        self.with(|s| s.open_order.clone())
    }

    pub(crate) fn presentation_of(&self, id: &SurfaceId, panes_active: bool, split_allowed: bool) -> Presentation {
        self.with(|s| s.presentation_of(id, panes_active, split_allowed))
    }
}

/// Reactive controller for the Right Stage and registered surfaces.
#[derive(Clone, Copy)]
pub(crate) struct Stage {
    owner: nsh_core::element::Owner,
    prefs: Prefs,
    state: Signal<StageState>,
    parked_side: Signal<bool>,
    focus_tick: Signal<u64>,
    registry: Stored<Vec<(SurfaceSpec, Rc<dyn Surface>)>>,
    registry_version: Signal<u64>,
}

impl Stage {
    pub(crate) fn new(prefs: Prefs) -> Self {
        let width = prefs.stage_width().unwrap_or(DEFAULT_STAGE_WIDTH);
        let split_ratio = prefs.stage_split().unwrap_or(DEFAULT_SPLIT_RATIO);
        Self {
            owner: nsh_core::element::Owner::current(),
            prefs,
            state: signal(StageState::new(width, split_ratio)),
            parked_side: signal(false),
            focus_tick: signal(0),
            registry: stored(Vec::new()),
            registry_version: signal(0),
        }
    }

    pub(crate) fn register(&self, surface: impl Surface) {
        let entry: Rc<dyn Surface> = Rc::new(surface);
        let spec = self.owner.run(|| entry.spec());
        let id = spec.id.clone();
        self.registry.with(|all| {
            if let Some(existing) = all.iter_mut().find(|(s, _)| s.id == id) {
                *existing = (spec, entry);
            } else {
                all.push((spec, entry));
            }
        });
        self.registry_version.update(|v| *v += 1);
    }

    #[allow(dead_code)]
    pub(crate) fn unregister(&self, id: &SurfaceId) {
        self.close_surface(id);
        self.registry.with(|all| all.retain(|(spec, _)| &spec.id != id));
        self.registry_version.update(|v| *v += 1);
    }

    pub(crate) fn surfaces(&self) -> Vec<(SurfaceSpec, Rc<dyn Surface>)> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.clone())
    }

    pub(crate) fn surface_ids(&self) -> Vec<SurfaceId> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().map(|(spec, _)| spec.id.clone()).collect())
    }

    pub(crate) fn spec_of(&self, id: &SurfaceId) -> Option<SurfaceSpec> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().find(|(spec, _)| &spec.id == id).map(|(spec, _)| spec.clone()))
    }

    pub(crate) fn surface_with_spec(&self, id: &SurfaceId) -> Option<(SurfaceSpec, Rc<dyn Surface>)> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().find(|(spec, _)| &spec.id == id).cloned())
    }

    pub(crate) fn surface(&self, id: &SurfaceId) -> Option<Rc<dyn Surface>> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().find(|(spec, _)| &spec.id == id).map(|(_, s)| s.clone()))
    }

    #[allow(dead_code)]
    pub(crate) fn mode(&self) -> StageMode {
        self.state.with(|s| s.mode)
    }

    pub(crate) fn is_open(&self) -> bool {
        self.state.with(StageState::is_open)
    }

    pub(crate) fn is_docked(&self) -> bool {
        self.state.with(|s| s.is_open() && s.mode == StageMode::Docked)
    }

    pub(crate) fn is_full(&self) -> bool {
        self.state.with(|s| s.is_open() && s.mode == StageMode::Full)
    }

    #[allow(dead_code)]
    pub(crate) fn opens_full(&self) -> bool {
        self.state.with(|s| s.opens_as == StageMode::Full)
    }

    pub(crate) fn is_surface_open(&self, id: &SurfaceId) -> bool {
        self.state.with(|s| s.is_surface_open(id))
    }

    pub(crate) fn is_surface_visible(&self, id: &SurfaceId) -> bool {
        self.state.with(|s| s.is_surface_visible(id))
    }

    pub(crate) fn primary(&self) -> Option<SurfaceId> {
        self.state.with(|s| s.primary.clone())
    }

    pub(crate) fn split_bottom(&self) -> Option<SurfaceId> {
        self.state.with(|s| s.split_bottom.clone())
    }

    pub(crate) fn open_order(&self) -> Vec<SurfaceId> {
        self.state.with(|s| s.open_order.clone())
    }

    pub(crate) fn width(&self) -> f32 {
        self.state.with(|s| s.width)
    }

    pub(crate) fn split_ratio(&self) -> f32 {
        self.state.with(|s| s.split_ratio)
    }

    pub(crate) fn parked_side(&self) -> bool {
        self.parked_side.get()
    }

    pub(crate) fn set_parked_side(&self, parked: bool) {
        if self.parked_side.get_untracked() != parked {
            self.parked_side.set(parked);
        }
    }

    pub(crate) fn focus_tick(&self) -> u64 {
        self.focus_tick.get()
    }

    pub(crate) fn bump_focus(&self) {
        self.focus_tick.update(|t| *t += 1);
    }

    pub(crate) fn open(&self, id: SurfaceId) {
        self.state.update(|s| s.open(id));
        self.bump_focus();
    }

    #[allow(dead_code)]
    pub(crate) fn open_as(&self, id: SurfaceId, full: bool) {
        self.state.update(|s| s.open_as(id, full));
        self.bump_focus();
    }

    pub(crate) fn toggle(&self, id: SurfaceId) -> bool {
        let mut opened = false;
        self.state.update(|s| opened = s.toggle(id));
        if opened {
            self.bump_focus();
        }
        opened
    }

    pub(crate) fn focus_surface(&self, id: SurfaceId) {
        self.state.update(|s| s.focus_surface(id));
        self.bump_focus();
    }

    pub(crate) fn close_surface(&self, id: &SurfaceId) {
        self.state.update(|s| s.close_surface(id));
    }

    pub(crate) fn close(&self) {
        self.state.update(StageState::close);
    }

    /// Reopens the most recently used available surface (or Terminal / first available surface)
    /// when the Stage is closed, e.g. from a right-edge swipe on iPad.
    pub(crate) fn reopen_last(&self) -> bool {
        if self.state.with_untracked(StageState::is_open) {
            return false;
        }
        let last = self.state.with_untracked(|s| s.last_surface.clone());
        let is_available = |id: &SurfaceId| {
            self.registry.with(|all| {
                all.iter().find(|(spec, _)| &spec.id == id).is_some_and(|(spec, _)| spec.available.get_untracked())
            })
        };
        let target = last
            .filter(is_available)
            .or_else(|| {
                let term = SurfaceId::terminal();
                is_available(&term).then_some(term)
            })
            .or_else(|| {
                self.registry.with(|all| {
                    all.iter().find(|(spec, _)| spec.available.get_untracked()).map(|(spec, _)| spec.id.clone())
                })
            });
        let Some(id) = target else { return false };
        self.open(id);
        true
    }

    pub(crate) fn toggle_full(&self) {
        self.state.update(StageState::toggle_full);
        self.bump_focus();
    }

    pub(crate) fn exit_full(&self) {
        self.state.update(|s| {
            if s.mode == StageMode::Full {
                s.mode = StageMode::Docked;
                s.opens_as = StageMode::Docked;
            }
        });
    }

    pub(crate) fn toggle_split_below(&self, id: SurfaceId) {
        self.state.update(|s| s.toggle_split_below(id));
        self.bump_focus();
    }

    pub(crate) fn unsplit(&self) {
        self.state.update(StageState::unsplit);
        self.bump_focus();
    }

    pub(crate) fn cycle(&self, by: isize) {
        self.state.update(|s| s.cycle(by));
        self.bump_focus();
    }

    fn snapshot(&self) -> StageState {
        self.state.get_untracked()
    }

    fn with_state<R>(&self, f: impl FnOnce(&StageState) -> R) -> R {
        self.state.with(f)
    }

    pub(crate) fn preview_width(&self, width: f32) {
        let clamped = width.clamp(MIN_STAGE_WIDTH, 1600.0).round();
        self.state.update(|s| s.width = clamped);
    }

    pub(crate) fn commit_width(&self) {
        let width = self.state.with_untracked(|s| s.width);
        self.prefs.set_stage_width(Some(width));
    }

    pub(crate) fn reset_width(&self) {
        self.state.update(|s| s.width = DEFAULT_STAGE_WIDTH);
        self.prefs.set_stage_width(None);
    }

    pub(crate) fn preview_split_ratio(&self, ratio: f32) {
        let clamped = (ratio.clamp(0.2, 0.8) * 100.0).round() / 100.0;
        self.state.update(|s| s.split_ratio = clamped);
    }

    pub(crate) fn commit_split_ratio(&self) {
        let ratio = self.state.with_untracked(|s| s.split_ratio);
        self.prefs.set_stage_split(Some(ratio));
    }

    pub(crate) fn reset_split_ratio(&self) {
        self.state.update(|s| s.split_ratio = DEFAULT_SPLIT_RATIO);
        self.prefs.set_stage_split(None);
    }

    /// Returns the first open surface that allows bottom splitting (other than `primary`), if any.
    pub(crate) fn splittable_candidate(&self) -> Option<SurfaceId> {
        let primary = self.primary()?;
        let open = self.open_order();
        if open.len() < 2 {
            return None;
        }
        let surfaces = self.surfaces();
        let can_split = |id: &SurfaceId| {
            surfaces.iter().find(|(spec, _)| &spec.id == id).is_some_and(|(spec, _)| spec.can_split_bottom)
        };
        if let Some(other) = open.iter().find(|id| **id != primary && can_split(id)) {
            return Some(other.clone());
        }
        if can_split(&primary) {
            return Some(primary);
        }
        None
    }

    /// Closes any open surfaces whose `available` signal turned false or whose `Session` scope no
    /// longer matches the open session.
    pub(crate) fn prune_unavailable(&self, active_session: Option<&SessionId>) {
        let open = self.state.with_untracked(|s| s.open_order.clone());
        if open.is_empty() {
            return;
        }
        let surfaces = self.registry.with(|all| all.clone());
        let drop_ids: Vec<SurfaceId> = open
            .into_iter()
            .filter(|id| {
                let Some((spec, _)) = surfaces.iter().find(|(spec, _)| &spec.id == id) else {
                    return true;
                };
                if !untracked(|| spec.available.get()) {
                    return true;
                }
                match &spec.scope {
                    SurfaceScope::Host => false,
                    SurfaceScope::Session(scoped) => active_session != Some(scoped),
                }
            })
            .collect();
        for id in drop_ids {
            self.close_surface(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_clamping_protects_chat_and_stage_minimums() {
        // Wide window (1440) with 300px inbox -> remaining 1140, chat min 420 -> max 684 (60% of 1140)
        assert_eq!(clamp_stage_width(460.0, 1440.0, true, 320.0), 460.0);
        assert_eq!(clamp_stage_width(200.0, 1440.0, true, 320.0), 320.0);
        assert_eq!(clamp_stage_width(900.0, 1440.0, true, 320.0), 684.0);

        // Medium window (1100) with inbox parked -> remaining 1100, max_by_chat = 680, 65% = 715 -> max 680
        assert_eq!(clamp_stage_width(800.0, 1100.0, false, 320.0), 680.0);
        assert_eq!(clamp_stage_width(460.0, 1100.0, false, 320.0), 460.0);

        // Tight panes window (820) with inbox parked -> max_by_chat = 400
        assert_eq!(clamp_stage_width(460.0, 820.0, false, 320.0), 400.0);
    }

    #[test]
    fn auto_park_applies_only_in_medium_docked_band() {
        assert!(!should_park_side(1200.0, true, true));
        assert!(!should_park_side(1180.0, true, true));
        assert!(should_park_side(1179.0, true, true));
        assert!(should_park_side(1100.0, true, true));
        assert!(should_park_side(820.0, true, true));
        assert!(!should_park_side(1100.0, true, false));
        assert!(!should_park_side(700.0, false, true));
    }

    #[test]
    fn split_ratio_clamping_protects_pane_minimum_heights() {
        assert_eq!(clamp_split_ratio(0.60, 600.0), 0.60);
        assert!((clamp_split_ratio(0.05, 600.0) - 0.30).abs() < 0.001);
        assert!((clamp_split_ratio(0.95, 600.0) - 0.70).abs() < 0.001);
        assert_eq!(clamp_split_ratio(0.80, 300.0), 0.5);
    }

    #[test]
    fn stage_state_handles_open_toggle_split_cycle_and_close() {
        let mut s = StageState::new(DEFAULT_STAGE_WIDTH, DEFAULT_SPLIT_RATIO);
        let term = SurfaceId::terminal();
        let sim = SurfaceId::simulator();
        let canvas = SurfaceId::canvas("demo", "board");

        assert!(!s.is_open());
        assert!(s.toggle(term.clone()));
        assert!(s.is_open());
        assert_eq!(s.mode, StageMode::Docked);
        assert_eq!(s.primary, Some(term.clone()));
        assert!(s.is_surface_visible(&term));

        // Opening a second surface makes it primary while keeping Terminal in open_order.
        s.open(sim.clone());
        assert_eq!(s.primary, Some(sim.clone()));
        assert_eq!(s.open_order, vec![term.clone(), sim.clone()]);
        assert!(!s.is_surface_visible(&term));
        assert!(s.is_surface_visible(&sim));

        // Pin Terminal below Simulator.
        s.split_below(term.clone());
        assert_eq!(s.primary, Some(sim.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));
        assert!(s.is_surface_visible(&sim) && s.is_surface_visible(&term));

        // Closing Simulator promotes Terminal to primary and clears the split.
        s.close_surface(&sim);
        assert_eq!(s.primary, Some(term.clone()));
        assert_eq!(s.split_bottom, None);
        assert!(s.is_open());

        // Add Canvas, cycle between Terminal and Canvas.
        s.open(canvas.clone());
        assert_eq!(s.primary, Some(canvas.clone()));
        s.cycle(1);
        assert_eq!(s.primary, Some(term.clone()));
        s.cycle(-1);
        assert_eq!(s.primary, Some(canvas.clone()));

        // Toggle Full remembers opens_as across close/reopen.
        s.toggle_full();
        assert_eq!(s.mode, StageMode::Full);
        s.close();
        assert!(!s.is_open());
        assert_eq!(s.last_surface, Some(canvas.clone()), "close remembers last surface for edge reopen");
        assert!(s.open_order.is_empty());
        s.open(term.clone());
        assert_eq!(s.mode, StageMode::Full);

        // Toggling the sole open surface closes the Stage.
        assert!(!s.toggle(term.clone()));
        assert!(!s.is_open());
    }

    #[test]
    fn session_surface_splits_cleanly_above_terminal() {
        let mut s = StageState::new(DEFAULT_STAGE_WIDTH, DEFAULT_SPLIT_RATIO);
        let session = SurfaceId::session();
        let term = SurfaceId::terminal();

        s.open(term.clone());
        s.open(session.clone());
        assert_eq!(s.primary, Some(session.clone()));
        assert_eq!(s.open_order, vec![term.clone(), session.clone()]);

        // Pin Terminal below Session.
        s.split_below(term.clone());
        assert_eq!(s.primary, Some(session.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));
        assert_eq!(s.presentation_of(&session, true, true), Presentation::SplitTop);
        assert_eq!(s.presentation_of(&term, true, true), Presentation::SplitBottom);

        // Closing Session keeps Terminal open as primary.
        s.close_surface(&session);
        assert_eq!(s.primary, Some(term));
        assert_eq!(s.split_bottom, None);
        assert!(s.is_open());
    }

    #[test]
    fn file_surface_splits_cleanly_above_terminal() {
        let mut s = StageState::new(DEFAULT_STAGE_WIDTH, DEFAULT_SPLIT_RATIO);
        let file = SurfaceId::file();
        let term = SurfaceId::terminal();

        s.open(file.clone());
        assert_eq!(s.primary, Some(file.clone()));
        assert_eq!(s.mode, StageMode::Docked);

        // Opening Terminal (e.g. clicking Run on a shell script) makes Terminal primary while
        // keeping File in open_order so closing Terminal reveals File again.
        s.open(term.clone());
        assert_eq!(s.primary, Some(term.clone()));
        assert_eq!(s.open_order, vec![file.clone(), term.clone()]);

        // Pin Terminal below File.
        s.split_below(term.clone());
        assert_eq!(s.primary, Some(file.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));
        assert_eq!(s.presentation_of(&file, true, true), Presentation::SplitTop);
        assert_eq!(s.presentation_of(&term, true, true), Presentation::SplitBottom);

        // Closing Terminal leaves File open as primary.
        s.close_surface(&term);
        assert_eq!(s.primary, Some(file));
        assert_eq!(s.split_bottom, None);
        assert!(s.is_open());
    }

    #[test]
    fn github_surface_coexists_with_file_and_splits_above_terminal() {
        let mut s = StageState::new(DEFAULT_STAGE_WIDTH, DEFAULT_SPLIT_RATIO);
        let file = SurfaceId::file();
        let gh = SurfaceId::github();
        let term = SurfaceId::terminal();

        s.open(file.clone());
        s.open(gh.clone());
        assert_eq!(s.primary, Some(gh.clone()));
        assert_eq!(s.open_order, vec![file.clone(), gh.clone()]);

        // Pin Terminal below PR detail (e.g. reading failing CI logs above Terminal).
        s.split_below(term.clone());
        assert_eq!(s.primary, Some(gh.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));
        assert_eq!(s.presentation_of(&gh, true, true), Presentation::SplitTop);
        assert_eq!(s.presentation_of(&term, true, true), Presentation::SplitBottom);

        // Closing GitHub promotes Terminal and clears the split; File stays in open_order.
        s.close_surface(&gh);
        assert_eq!(s.primary, Some(term));
        assert_eq!(s.split_bottom, None);
        assert!(s.open_order.contains(&file));
    }

    #[test]
    fn plan_surface_coexists_with_file_and_splits_above_terminal() {
        let mut s = StageState::new(DEFAULT_STAGE_WIDTH, DEFAULT_SPLIT_RATIO);
        let plan = SurfaceId::plan();
        let file = SurfaceId::file();
        let term = SurfaceId::terminal();

        s.open(plan.clone());
        assert_eq!(s.primary, Some(plan.clone()));
        assert_eq!(s.mode, StageMode::Docked);

        // Opening a referenced file from the plan keeps Plan one click away in open_order.
        s.open(file.clone());
        assert_eq!(s.primary, Some(file.clone()));
        assert_eq!(s.open_order, vec![plan.clone(), file.clone()]);

        // Switch back to Plan and split Terminal below it.
        s.focus_surface(plan.clone());
        s.split_below(term.clone());
        assert_eq!(s.presentation_of(&plan, true, true), Presentation::SplitTop);
        assert_eq!(s.presentation_of(&term, true, true), Presentation::SplitBottom);

        // Approving/closing Plan promotes Terminal cleanly while File stays in open_order.
        s.close_surface(&plan);
        assert_eq!(s.primary, Some(term));
        assert_eq!(s.split_bottom, None);
        assert!(s.open_order.contains(&file));
    }

    #[test]
    fn changes_surface_splits_cleanly_above_terminal_and_expands_full() {
        let mut s = StageState::new(DEFAULT_STAGE_WIDTH, DEFAULT_SPLIT_RATIO);
        let changes = SurfaceId::changes();
        let term = SurfaceId::terminal();

        s.open(changes.clone());
        assert_eq!(s.primary, Some(changes.clone()));
        assert_eq!(s.mode, StageMode::Docked);

        // Expand Changes to Full for split-diff + file tree, then return to Docked.
        s.toggle_full();
        assert_eq!(s.presentation_of(&changes, true, false), Presentation::Full);
        s.toggle_full();
        assert_eq!(s.presentation_of(&changes, true, false), Presentation::Docked);

        // Pin Terminal below Changes.
        s.split_below(term.clone());
        assert_eq!(s.presentation_of(&changes, true, true), Presentation::SplitTop);
        assert_eq!(s.presentation_of(&term, true, true), Presentation::SplitBottom);

        s.close_surface(&changes);
        assert_eq!(s.primary, Some(term));
        assert_eq!(s.split_bottom, None);
    }

    #[test]
    fn handed_files_surface_coexists_with_single_file_surface() {
        let mut s = StageState::new(DEFAULT_STAGE_WIDTH, DEFAULT_SPLIT_RATIO);
        let files = SurfaceId::files();
        let file = SurfaceId::file();

        s.open(files.clone());
        assert_eq!(s.primary, Some(files.clone()));
        assert_eq!(s.mode, StageMode::Docked);

        // Opening a linked file keeps the Files/Attached list in open_order.
        s.open(file.clone());
        assert_eq!(s.primary, Some(file.clone()));
        assert_eq!(s.open_order, vec![files.clone(), file.clone()]);

        s.close_surface(&file);
        assert_eq!(s.primary, Some(files));
        assert!(s.is_open());
    }

    #[test]
    fn preview_surface_splits_cleanly_above_terminal_and_expands_full() {
        let mut s = StageState::new(DEFAULT_STAGE_WIDTH, DEFAULT_SPLIT_RATIO);
        let preview = SurfaceId::preview();
        let term = SurfaceId::terminal();

        s.open(preview.clone());
        assert_eq!(s.primary, Some(preview.clone()));
        assert_eq!(s.presentation_of(&preview, true, false), Presentation::Docked);
        assert_eq!(s.presentation_of(&preview, false, false), Presentation::Sheet);

        s.toggle_full();
        assert_eq!(s.presentation_of(&preview, true, false), Presentation::Full);
        s.toggle_full();

        s.split_below(term.clone());
        assert_eq!(s.presentation_of(&preview, true, true), Presentation::SplitTop);
        assert_eq!(s.presentation_of(&term, true, true), Presentation::SplitBottom);

        s.close_surface(&preview);
        assert_eq!(s.primary, Some(term));
        assert_eq!(s.split_bottom, None);
    }
}
