//! Companion Right Stage and Surface API.
//!
//! Live, interactive surfaces (Terminal, Simulator, and future plugin Canvases) register against a
//! single [`Stage`] owned by [`crate::desk::Desk`]. Closed by default (`0px` chrome), the Stage
//! docks beside the conversation on wide windows, auto-parks the left session list on medium
//! windows so the layout stays at two comfortable columns, expands to full workspace on demand,
//! and degrades to a full-screen sheet on phones and narrow windows.

use std::{collections::BTreeSet, path::PathBuf, rc::Rc};

use icebow_client::ForgeItem;
use icebow_ground::IN_BROWSER;
use icebow_proto::{GitHubKind, GitHubLink, ProjectId, SessionId, SessionSummary};
use nsh_core::prelude::*;

use crate::{
    host::Host,
    i18n::tr_string,
    prefs::Prefs,
    ui::{FoldPosture, Icon, LineField},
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
    pub(crate) const FILES: &'static str = "files";
    pub(crate) const HANDED: &'static str = "handed";
    pub(crate) const PREVIEW: &'static str = "preview";
    pub(crate) const TEAM: &'static str = "team";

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

    pub(crate) fn files() -> Self {
        Self(SharedString::from(Self::FILES))
    }

    pub(crate) fn handed() -> Self {
        Self(SharedString::from(Self::HANDED))
    }

    pub(crate) fn preview() -> Self {
        Self(SharedString::from(Self::PREVIEW))
    }

    pub(crate) fn team() -> Self {
        Self(SharedString::from(Self::TEAM))
    }

    #[allow(dead_code)]
    pub(crate) fn canvas(plugin: &str, id: &str) -> Self {
        Self::canvas_scoped(&icebow_proto::CanvasScope::Host, plugin, id)
    }

    pub(crate) fn canvas_scoped(scope: &icebow_proto::CanvasScope, plugin: &str, id: &str) -> Self {
        match scope {
            icebow_proto::CanvasScope::Host => Self(SharedString::from(format!("canvas:host:{plugin}:{id}"))),
            icebow_proto::CanvasScope::Session { session } => {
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

/// Which part of the Files surface is showing: the session's folders or what it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilesTab {
    Folder,
    Changes,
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
    /// True while this surface is in the top pane and the Stage tab switcher bar is visible.
    pub in_switcher: Memo<bool>,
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

    /// Whether `header_tools` currently renders at least one visible control, used to avoid
    /// drawing a stray vertical divider beside an empty tools slot.
    fn header_tools_visible(&self, _ctx: SurfaceContext) -> bool {
        true
    }

    /// Whether this surface's `header_leading` carries controls beyond its own title (such as
    /// Terminal's shell tabs, Preview's URL bar, or Simulator's device picker) and therefore still
    /// needs a dedicated sub-bar beneath the Stage switcher when multiple surfaces are open.
    /// Evaluated reactively: a surface may need one only while it shows something with a way back.
    ///
    /// Surfaces returning `false` (the default) collapse into one unified Stage bar when
    /// multi-tabbed: their `header_tools` hoist into the switcher bar beside the Stage controls,
    /// and their optional `active_tab_content` renders inline inside their active switcher pill.
    fn needs_sub_header(&self, _ctx: SurfaceContext) -> bool {
        false
    }

    /// Optional dynamic icon for this surface's tab in the Stage switcher bar when its state
    /// changes at runtime (for example Issue vs Merged PR vs Open PR, or Attached vs Handed files).
    fn tab_icon(&self) -> Option<Rc<dyn Fn() -> Icon>> {
        None
    }

    /// Optional inline content replacing the active tab's icon+title inside the Stage switcher bar
    /// when this surface is the selected top tab (for example Files's `Folder | Changes` scope
    /// switcher). Returning `None` keeps the standard icon + title tab pill.
    fn active_tab_content(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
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
#[allow(dead_code)]
pub(crate) fn should_park_side(window_width: f32, panes_active: bool, stage_docked: bool) -> bool {
    panes_active && stage_docked && window_width < WIDE_STAGE_BREAKPOINT
}

/// Posture-aware variant of [`should_park_side`]: in [`FoldPosture::Book`], opening a docked Stage
/// always parks the sidebar because the frame lays out two pages across the fold, never three.
pub(crate) fn should_park_side_in_posture(
    window_width: f32,
    panes_active: bool,
    stage_docked: bool,
    posture: FoldPosture,
) -> bool {
    (panes_active && stage_docked && matches!(posture, FoldPosture::Book { .. }))
        || should_park_side(window_width, panes_active, stage_docked)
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

/// Whether a Stage surface owned by `(surface_host, owner_session)` should auto-close after the
/// active main conversation changes to `active` (or `None` when leaving to Home / a new session).
pub(crate) fn should_close_session_surface<H: PartialEq>(
    surface_host: &H,
    owner_session: &SessionId,
    owner_settled: bool,
    active: Option<(&H, &SessionId)>,
) -> bool {
    owner_settled && active != Some((surface_host, owner_session))
}

/// Snapshot of an opened GitHub Stage item used to decide whether it should auto-close on a
/// session switch.
#[derive(Debug, Clone)]
pub(crate) struct GitHubSurfaceProbe<'a, H> {
    pub host: &'a H,
    pub kind: GitHubKind,
    pub number: u64,
    pub repo: &'a str,
    pub origin_session: Option<(&'a H, &'a SessionId)>,
    pub detail_linked_sessions: &'a [SessionId],
    pub detail_merged: bool,
}

fn github_link_matches(link: &GitHubLink, repo: &str, kind: GitHubKind, number: u64) -> bool {
    link.kind == kind
        && link.number == number
        && (repo.is_empty() || link.repo.is_empty() || link.repo.eq_ignore_ascii_case(repo))
}

/// Whether the opened GitHub Stage surface should auto-close after switching from `prev` to
/// `active`.
///
/// Closes only when the item belongs to at least one session (its opening session, a
/// `linked_sessions` entry from GitHub detail, or a matching link on `prev`), does not belong to
/// `active`, and either is a merged pull request or every owning session is settled/archived.
pub(crate) fn should_close_github_surface<'a, H: PartialEq>(
    item: &GitHubSurfaceProbe<'a, H>,
    prev: Option<(&'a H, &'a SessionSummary)>,
    active: Option<(&'a H, &'a SessionId, Option<&'a SessionSummary>)>,
    mut lookup_session: impl FnMut(&H, &SessionId) -> Option<SessionSummary>,
) -> bool {
    let mut owners: Vec<(&H, &SessionId)> = item.origin_session.into_iter().collect();
    let mut push_owner = |host: &'a H, id: &'a SessionId| {
        if !owners.contains(&(host, id)) {
            owners.push((host, id));
        }
    };
    for linked in item.detail_linked_sessions {
        push_owner(item.host, linked);
    }
    if let Some((prev_host, prev_summary)) = prev
        && prev_summary.links.iter().any(|l| github_link_matches(l, item.repo, item.kind, item.number))
    {
        push_owner(prev_host, &prev_summary.id);
    }

    if owners.is_empty() {
        return false;
    }

    if let Some((active_host, active_id, active_summary)) = active {
        if owners.contains(&(active_host, active_id)) {
            return false;
        }
        if active_summary
            .is_some_and(|s| s.links.iter().any(|l| github_link_matches(l, item.repo, item.kind, item.number)))
        {
            return false;
        }
    }

    if item.kind == GitHubKind::PullRequest && item.detail_merged {
        return true;
    }

    let mut all_settled = true;
    for (host, id) in owners {
        let Some(summary) = lookup_session(host, id) else {
            all_settled = false;
            continue;
        };
        if item.kind == GitHubKind::PullRequest
            && summary.links.iter().any(|l| {
                github_link_matches(l, item.repo, item.kind, item.number) && l.state.eq_ignore_ascii_case("merged")
            })
        {
            return true;
        }
        if !summary.settled && !summary.archived {
            all_settled = false;
        }
    }
    all_settled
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
}

impl StageState {
    fn new() -> Self {
        Self {
            mode: StageMode::Closed,
            opens_as: StageMode::Docked,
            primary: None,
            last_surface: None,
            split_bottom: None,
            open_order: Vec::new(),
        }
    }

    fn is_open(&self) -> bool {
        self.mode != StageMode::Closed && self.primary.is_some()
    }

    /// The presentation of `id` given current viewport state.
    fn presentation_of(&self, id: &SurfaceId, panes_active: bool, split_allowed: bool) -> Presentation {
        if !panes_active {
            if split_allowed && self.split_bottom.is_some() {
                if self.split_bottom.as_ref() == Some(id) {
                    return Presentation::SplitBottom;
                }
                if self.primary.as_ref() == Some(id) {
                    return Presentation::SplitTop;
                }
            }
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

    fn is_surface_in_front(&self, id: &SurfaceId) -> bool {
        self.is_open() && (self.primary.as_ref() == Some(id) || self.split_bottom.as_ref() == Some(id))
    }

    /// Gives `id` a tab, unless it has one: after the others, but before them for the Team panel.
    /// Icebow opens that panel and an agent beside by itself as the person moves between sessions,
    /// in no set order, and their tabs keep their places.
    fn add_tab(&mut self, id: &SurfaceId) {
        if self.open_order.contains(id) {
            return;
        }
        let place = if *id == SurfaceId::team() { 0 } else { self.open_order.len() };
        self.open_order.insert(place, id.clone());
    }

    fn open(&mut self, id: SurfaceId) {
        self.last_surface = Some(id.clone());
        self.add_tab(&id);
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
            let next_top = self.open_order.iter().rev().find(|open| self.split_bottom.as_ref() != Some(*open)).cloned();
            self.primary = next_top.or_else(|| self.split_bottom.take());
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
        self.add_tab(&id);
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

    /// Surfaces shown in the top switcher bar: all open surfaces when unsplit, or all non-bottom
    /// open surfaces when a vertical split is active (the bottom pane owns its own header).
    fn switcher_tabs(&self, split_active: bool) -> Vec<SurfaceId> {
        if split_active {
            self.open_order.iter().filter(|id| self.split_bottom.as_ref() != Some(*id)).cloned().collect()
        } else {
            self.open_order.clone()
        }
    }

    fn focus_surface(&mut self, id: SurfaceId) {
        self.last_surface = Some(id.clone());
        if !self.open_order.contains(&id) {
            self.open(id);
            return;
        }
        if self.split_bottom.as_ref() == Some(&id) {
            // Promote bottom split to primary and clear the split when the user picks its tab.
            self.split_bottom = None;
            self.primary = Some(id);
        } else {
            self.primary = Some(id);
        }
        if self.mode == StageMode::Closed {
            self.mode = StageMode::Docked;
        }
    }

    fn cycle(&mut self, by: isize, split_active: bool) {
        if !self.is_open() {
            return;
        }
        let tabs = self.switcher_tabs(split_active);
        if tabs.len() <= 1 {
            return;
        }
        let current = self.primary.as_ref().and_then(|id| tabs.iter().position(|open| open == id)).unwrap_or(0);
        let len = tabs.len() as isize;
        let next = (current as isize + by).rem_euclid(len) as usize;
        let chosen = tabs[next].clone();
        if self.split_bottom.as_ref() == Some(&chosen) {
            self.split_bottom = None;
        }
        self.primary = Some(chosen);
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

    pub(crate) fn switcher_tabs(&self, split_active: bool) -> Vec<SurfaceId> {
        self.with(|s| s.switcher_tabs(split_active))
    }

    pub(crate) fn presentation_of(&self, id: &SurfaceId, panes_active: bool, split_allowed: bool) -> Presentation {
        self.with(|s| s.presentation_of(id, panes_active, split_allowed))
    }
}

/// A GitHub pull request or issue currently displayed in the Right Stage.
#[derive(Clone, PartialEq)]
pub(crate) struct OpenedGitHubItem {
    pub host: Host,
    pub project: ProjectId,
    pub kind: GitHubKind,
    pub number: u64,
    /// Session from which this item was opened in the Right Stage, if any, and the computer it is on,
    /// which need not be the one that shows the item.
    pub session: Option<(Host, SessionId)>,
}

/// A live loopback dev server preview currently open in the Right Stage.
#[derive(Clone, PartialEq)]
pub(crate) struct OpenedPreview {
    pub host: Host,
    pub session: Option<SessionId>,
    /// Logical dev URL shown in the address bar (e.g. `http://localhost:5173/dashboard`).
    pub logical_url: String,
    /// Actual loopback URL loaded in the WebView (equals `logical_url` on local host,
    /// or `http://127.0.0.1:<local_port><rest>` when tunneled from a remote host).
    pub load_url: String,
    /// Remote loopback port on `host` (when tunneled).
    pub remote_port: Option<u16>,
    /// Local forwarded loopback port on this client (when tunneled).
    pub local_port: Option<u16>,
    /// Optional request id from an agent `preview_open` call waiting for initial load.
    pub pending_open_request: Option<String>,
    /// Monotonic counter so opening the same URL again triggers a clean load/reload.
    pub nonce: u64,
}

/// One registered surface entry in [`Stage`], tagged with a monotonic `generation` so replacing
/// or re-registering a surface under the same [`SurfaceId`] forces Stage views to unmount the old
/// instance instead of holding onto a stale [`Surface`] whose reactive owner may be disposed.
#[derive(Clone)]
struct RegisteredSurface {
    generation: u64,
    spec: SurfaceSpec,
    surface: Rc<dyn Surface>,
}

/// Reactive controller for the Right Stage, registered surfaces, and surface occupant state.
#[derive(Clone, Copy)]
pub(crate) struct Stage {
    owner: nsh_core::element::Owner,
    prefs: Prefs,
    glancing: Signal<bool>,
    state: Signal<StageState>,
    width: Signal<f32>,
    split_ratio: Signal<f32>,
    resizing: Signal<usize>,
    parked_side: Signal<bool>,
    focused: Signal<bool>,
    focused_surface: Signal<Option<SurfaceId>>,
    focus_tick: Signal<u64>,
    registry: Stored<Vec<RegisteredSurface>>,
    next_surface_gen: Stored<u64>,
    registry_version: Signal<u64>,
    beside: Signal<Option<(Host, SessionId)>>,
    /// Owning parent session `(home, id)` when `beside` is a bound `@provider` sidecar.
    /// `None` when `beside` is empty or is a manually opened regular companion session.
    beside_parent: Signal<Option<(PathBuf, SessionId)>>,
    /// Emitted when the user explicitly closes an open sidecar surface (never on programmatic
    /// session-switch suspension): `(parent_home, parent_id, monotonic_seq)`.
    closed_sidecar: Signal<Option<(PathBuf, SessionId, u64)>>,
    closed_sidecar_seq: Stored<u64>,
    file_host: Signal<Option<Host>>,
    github_item: Signal<Option<OpenedGitHubItem>>,
    plan_host: Signal<Option<Host>>,
    changes_host: Signal<Option<Host>>,
    handed_host: Signal<Option<Host>>,
    files_tab: Signal<FilesTab>,
    folder: Signal<Option<(Host, SessionId)>>,
    folder_file: Signal<Option<String>>,
    opened_preview: Signal<Option<OpenedPreview>>,
    preview_nonce: Stored<u64>,
    team_board_showing: Signal<Option<(SessionId, BTreeSet<u64>)>>,
    team_board_open_request: Signal<Option<(SessionId, u64, u64)>>,
    team_board_flash: Signal<Option<(SessionId, u64, u64)>>,
    team_board_hovered_post: Signal<Option<(SessionId, u64)>>,
    team_board_nonce: Stored<u64>,
}

impl Stage {
    pub(crate) fn new(prefs: Prefs, glancing: Signal<bool>) -> Self {
        let width = prefs.stage_width().unwrap_or(DEFAULT_STAGE_WIDTH);
        let split_ratio = prefs.stage_split().unwrap_or(DEFAULT_SPLIT_RATIO);
        Self {
            owner: nsh_core::element::Owner::current(),
            prefs,
            glancing,
            state: signal(StageState::new()),
            width: signal(width),
            split_ratio: signal(split_ratio),
            resizing: signal(0),
            parked_side: signal(false),
            focused: signal(false),
            focused_surface: signal(None),
            focus_tick: signal(0),
            registry: stored(Vec::new()),
            next_surface_gen: stored(0),
            registry_version: signal(0),
            beside: signal(None),
            beside_parent: signal(None),
            closed_sidecar: signal(None),
            closed_sidecar_seq: stored(0),
            file_host: signal(None),
            github_item: signal(None),
            plan_host: signal(None),
            changes_host: signal(None),
            handed_host: signal(None),
            files_tab: signal(FilesTab::Folder),
            folder: signal(None),
            folder_file: signal(None),
            opened_preview: signal(None),
            preview_nonce: stored(0),
            team_board_showing: signal(None),
            team_board_open_request: signal(None),
            team_board_flash: signal(None),
            team_board_hovered_post: signal(None),
            team_board_nonce: stored(0),
        }
    }

    pub(crate) fn register(&self, surface: impl Surface) {
        let entry: Rc<dyn Surface> = Rc::new(surface);
        let spec = self.owner.run(|| entry.spec());
        let id = spec.id.clone();
        let generation = self.next_surface_gen.with(|next| {
            *next = next.wrapping_add(1);
            *next
        });
        let registered = RegisteredSurface { generation, spec, surface: entry };
        self.registry.with(|all| {
            if let Some(existing) = all.iter_mut().find(|item| item.spec.id == id) {
                *existing = registered;
            } else {
                all.push(registered);
            }
        });
        self.registry_version.update(|v| *v += 1);
    }

    #[allow(dead_code)]
    pub(crate) fn unregister(&self, id: &SurfaceId) {
        self.close_surface(id);
        self.registry.with(|all| all.retain(|item| &item.spec.id != id));
        self.registry_version.update(|v| *v += 1);
    }

    /// Disposes `owner` on a later engine turn under `Stage`'s long-lived owner, after the current
    /// reactive flush and commit have unmounted any Stage views referencing its signals.
    pub(crate) fn defer_dispose(&self, owner: nsh_core::element::Owner) {
        if !owner.is_live() {
            return;
        }
        if !self.owner.is_live() {
            owner.dispose();
            return;
        }
        self.owner.run(move || {
            drop(set_timeout(std::time::Duration::ZERO, move || {
                owner.dispose();
            }));
        });
    }

    pub(crate) fn surfaces(&self) -> Vec<(SurfaceSpec, Rc<dyn Surface>)> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().map(|item| (item.spec.clone(), item.surface.clone())).collect())
    }

    #[allow(dead_code)]
    pub(crate) fn surface_ids(&self) -> Vec<SurfaceId> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().map(|item| item.spec.id.clone()).collect())
    }

    pub(crate) fn surface_keys(&self) -> Vec<(SurfaceId, u64)> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().map(|item| (item.spec.id.clone(), item.generation)).collect())
    }

    pub(crate) fn surface_generation(&self, id: &SurfaceId) -> Option<u64> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().find(|item| &item.spec.id == id).map(|item| item.generation))
    }

    pub(crate) fn surface_entry(&self, id: &SurfaceId, generation: u64) -> Option<(SurfaceSpec, Rc<dyn Surface>)> {
        let _ = self.registry_version.get();
        self.registry.with(|all| {
            all.iter()
                .find(|item| &item.spec.id == id && item.generation == generation)
                .map(|item| (item.spec.clone(), item.surface.clone()))
        })
    }

    pub(crate) fn spec_of(&self, id: &SurfaceId) -> Option<SurfaceSpec> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().find(|item| &item.spec.id == id).map(|item| item.spec.clone()))
    }

    #[allow(dead_code)]
    pub(crate) fn surface_with_spec(&self, id: &SurfaceId) -> Option<(SurfaceSpec, Rc<dyn Surface>)> {
        let _ = self.registry_version.get();
        self.registry.with(|all| {
            all.iter().find(|item| &item.spec.id == id).map(|item| (item.spec.clone(), item.surface.clone()))
        })
    }

    pub(crate) fn surface(&self, id: &SurfaceId) -> Option<Rc<dyn Surface>> {
        let _ = self.registry_version.get();
        self.registry.with(|all| all.iter().find(|item| &item.spec.id == id).map(|item| item.surface.clone()))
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

    /// Whether `id` is in front on the Stage: alone, or above or below another. Glance may lie over
    /// it; ask [`Self::is_surface_visible`] for what the person sees.
    pub(crate) fn is_surface_in_front(&self, id: &SurfaceId) -> bool {
        self.state.with(|s| s.is_surface_in_front(id))
    }

    /// Whether the person sees the Stage: it is open, and Glance does not lie over it.
    pub(crate) fn is_visible(&self) -> bool {
        self.is_open() && !self.glancing.get()
    }

    /// Whether the person sees `id`: it is in front, and Glance does not lie over it.
    pub(crate) fn is_surface_visible(&self, id: &SurfaceId) -> bool {
        self.is_visible() && self.is_surface_in_front(id)
    }

    /// Whether the person sees the Stage with `id` open on it, in front or behind another: what
    /// lights the button of `id`.
    pub(crate) fn has_visible_tab(&self, id: &SurfaceId) -> bool {
        self.is_visible() && self.is_surface_open(id)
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
        self.width.get()
    }

    pub(crate) fn split_ratio(&self) -> f32 {
        self.split_ratio.get()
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

    pub(crate) fn is_focused(&self) -> bool {
        self.focused.get()
    }

    pub(crate) fn set_focused(&self, focused: bool) {
        if self.focused.get_untracked() != focused {
            self.focused.set(focused);
        }
        if !focused && self.focused_surface.with_untracked(Option::is_some) {
            self.focused_surface.set(None);
        }
    }

    pub(crate) fn focused_surface(&self) -> Option<SurfaceId> {
        self.focused_surface.get()
    }

    pub(crate) fn set_focused_surface(&self, id: Option<SurfaceId>) {
        if self.focused_surface.get_untracked() != id {
            self.focused_surface.set(id);
        }
    }

    pub(crate) fn clear_focused_surface(&self, id: &SurfaceId) {
        if self.focused_surface.with_untracked(|cur| cur.as_ref() == Some(id)) {
            self.focused_surface.set(None);
        }
    }

    /// Returns the Right Stage surface that should handle a focus-scoped close shortcut
    /// (`Cmd+W`), or `None` when Stage is closed, covered by Glance, or unfocused while docked
    /// (allowing `Cmd+W` to fall through to the focused OS window).
    pub(crate) fn close_target(&self) -> Option<SurfaceId> {
        if !self.is_visible() {
            return None;
        }
        if !self.is_focused() && !self.is_full() {
            return None;
        }
        if let Some(focused) = self.focused_surface()
            && self.is_surface_visible(&focused)
        {
            return Some(focused);
        }
        self.primary()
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

    /// Shows `id` in front, leaving Glance if it lies over the Stage.
    pub(crate) fn reveal(&self, id: SurfaceId) {
        batch(|| {
            self.dismiss_glance();
            self.open(id);
        });
    }

    /// Shows `id`, or puts it away when it shows already, and says whether it shows now. Under
    /// Glance nothing on the Stage is seen, so there it leaves Glance and shows `id`, open or not.
    pub(crate) fn toggle(&self, id: SurfaceId) -> bool {
        if self.glancing.get_untracked() {
            self.reveal(id);
            return true;
        }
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

    fn record_sidecar_closed_if_open(&self) {
        if self.state.with_untracked(|s| s.is_surface_open(&SurfaceId::session()))
            && let Some(parent) = self.beside_parent.get_untracked()
        {
            self.beside_parent.set(None);
            let seq = self.closed_sidecar_seq.with(|n| {
                *n = n.wrapping_add(1);
                *n
            });
            self.closed_sidecar.set(Some((parent.0, parent.1, seq)));
        }
    }

    pub(crate) fn close_surface(&self, id: &SurfaceId) {
        let was_focused = self.focused.get_untracked();
        if *id == SurfaceId::session() {
            self.record_sidecar_closed_if_open();
            if self.beside_parent.with_untracked(Option::is_some) {
                self.beside_parent.set(None);
            }
            if self.beside.with_untracked(Option::is_some) {
                self.beside.set(None);
            }
        }
        self.state.update(|s| s.close_surface(id));
        self.clear_focused_surface(id);
        if !self.state.with_untracked(StageState::is_open) {
            self.set_focused(false);
        } else if was_focused {
            self.bump_focus();
        }
    }

    pub(crate) fn close(&self) {
        self.record_sidecar_closed_if_open();
        if self.beside_parent.with_untracked(Option::is_some) {
            self.beside_parent.set(None);
        }
        if self.beside.with_untracked(Option::is_some) {
            self.beside.set(None);
        }
        self.state.update(StageState::close);
        self.set_focused(false);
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
                all.iter().find(|item| &item.spec.id == id).is_some_and(|item| item.spec.available.get_untracked())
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
                    all.iter().find(|item| item.spec.available.get_untracked()).map(|item| item.spec.id.clone())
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

    /// Reveals Main and its composer, as after quoting or opening a session from a Right Stage
    /// surface: closes the Stage sheet when single-pane, or exits Full mode back to Docked when
    /// side-by-side.
    pub(crate) fn reveal_main_composer(&self) {
        if !crate::ui::panes() {
            self.close();
        } else if self.is_full() {
            self.exit_full();
        }
    }

    pub(crate) fn toggle_split_below(&self, id: SurfaceId) {
        self.state.update(|s| s.toggle_split_below(id));
        self.bump_focus();
    }

    pub(crate) fn unsplit(&self) {
        self.state.update(StageState::unsplit);
        self.bump_focus();
    }

    pub(crate) fn cycle(&self, by: isize, split_active: bool) {
        self.state.update(|s| s.cycle(by, split_active));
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
        if self.width.get_untracked() != clamped {
            self.width.set(clamped);
        }
    }

    pub(crate) fn commit_width(&self) {
        let width = self.width.get_untracked();
        self.prefs.set_stage_width(Some(width));
    }

    pub(crate) fn reset_width(&self) {
        if self.width.get_untracked() != DEFAULT_STAGE_WIDTH {
            self.width.set(DEFAULT_STAGE_WIDTH);
        }
        self.prefs.set_stage_width(None);
    }

    pub(crate) fn preview_split_ratio(&self, ratio: f32) {
        let clamped = (ratio.clamp(0.2, 0.8) * 100.0).round() / 100.0;
        if self.split_ratio.get_untracked() != clamped {
            self.split_ratio.set(clamped);
        }
    }

    pub(crate) fn commit_split_ratio(&self) {
        let ratio = self.split_ratio.get_untracked();
        self.prefs.set_stage_split(Some(ratio));
    }

    pub(crate) fn reset_split_ratio(&self) {
        if self.split_ratio.get_untracked() != DEFAULT_SPLIT_RATIO {
            self.split_ratio.set(DEFAULT_SPLIT_RATIO);
        }
        self.prefs.set_stage_split(None);
    }

    pub(crate) fn begin_resize(&self) {
        let next = self.resizing.get_untracked().saturating_add(1);
        self.resizing.set(next);
    }

    pub(crate) fn end_resize(&self) {
        if let Some(n) = untracked(|| self.resizing.try_get()) {
            let _ = self.resizing.try_set(n.saturating_sub(1));
        }
    }

    pub(crate) fn is_resizing(&self) -> bool {
        self.resizing.get() > 0
    }

    pub(crate) fn is_resizing_untracked(&self) -> bool {
        self.resizing.get_untracked() > 0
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
                let Some(entry) = surfaces.iter().find(|item| &item.spec.id == id) else {
                    return true;
                };
                let spec = &entry.spec;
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

    /// Whether Terminal is what was opened, or shown again, since [`Self::focus_tick`] was `tick`,
    /// and is still seen: the keyboard is its shell's then.
    pub(crate) fn has_shown_terminal_since(&self, tick: u64) -> bool {
        let terminal = SurfaceId::terminal();
        self.focus_tick() != tick
            && self.is_surface_visible(&terminal)
            && self.state.with(|s| s.last_surface.as_ref() == Some(&terminal))
    }

    fn dismiss_glance(&self) {
        if self.glancing.get_untracked() {
            self.glancing.set(false);
        }
    }

    /// The companion session currently shown in the Right Stage, if any.
    pub(crate) fn beside(&self) -> Option<(Host, SessionId)> {
        self.beside.get()
    }

    /// The owning parent session `(home, id)` when `beside` is a bound `@provider` sidecar.
    pub(crate) fn beside_parent(&self) -> Option<(PathBuf, SessionId)> {
        self.beside_parent.get()
    }

    /// Reactive signal emitted when the user explicitly closes an open sidecar surface.
    pub(crate) fn closed_sidecar(&self) -> Option<(PathBuf, SessionId, u64)> {
        self.closed_sidecar.get()
    }

    /// Whether `(host, session)` is currently visible as the companion session in the Right Stage.
    pub(crate) fn is_beside(&self, host: &Host, session: &SessionId) -> bool {
        self.is_surface_open(&SurfaceId::session())
            && self.beside.with(|b| b.as_ref().is_some_and(|(h, id)| h == host && id == session))
    }

    /// Opens regular companion `session` on `host` beside the main conversation in the Right Stage.
    pub(crate) fn open_beside(&self, current: Host, host: &Host, session: &SessionId) {
        batch(|| {
            self.dismiss_glance();
            if untracked(|| current == *host && host.is_open(session)) {
                return;
            }
            host.follow(session);
            self.beside_parent.set(None);
            self.beside.set(Some((*host, session.clone())));
            self.open(SurfaceId::session());
        });
    }

    /// Opens a bound `@provider` sidecar `session` on `host` for `parent` in the Right Stage.
    pub(crate) fn open_beside_for_parent(
        &self,
        current: Host,
        host: &Host,
        session: &SessionId,
        parent: (PathBuf, SessionId),
    ) {
        batch(|| {
            self.dismiss_glance();
            if untracked(|| current == *host && host.is_open(session)) {
                return;
            }
            host.follow(session);
            self.beside_parent.set(Some(parent));
            self.beside.set(Some((*host, session.clone())));
            self.open(SurfaceId::session());
        });
    }

    /// Clears the companion session target without touching Stage layout (called when Stage closes
    /// the Session surface on its own).
    pub(crate) fn clear_beside(&self) {
        if self.beside_parent.with_untracked(Option::is_some) {
            self.beside_parent.set(None);
        }
        if self.beside.with_untracked(Option::is_some) {
            self.beside.set(None);
        }
    }

    /// Programmatically hides the current sidecar/companion session (for example when switching
    /// to another session) without marking it explicitly closed by the user. Other open Right
    /// Stage surfaces (such as Terminal or Files) stay open.
    pub(crate) fn suspend_beside(&self) {
        batch(|| {
            if self.beside_parent.with_untracked(Option::is_some) {
                self.beside_parent.set(None);
            }
            if self.beside.with_untracked(Option::is_some) {
                self.beside.set(None);
            }
            self.close_surface(&SurfaceId::session());
        });
    }

    /// Closes the companion session in the Right Stage as an explicit user action.
    pub(crate) fn close_beside(&self) {
        batch(|| {
            self.record_sidecar_closed_if_open();
            if self.beside_parent.with_untracked(Option::is_some) {
                self.beside_parent.set(None);
            }
            if self.beside.with_untracked(Option::is_some) {
                self.beside.set(None);
            }
            self.close_surface(&SurfaceId::session());
        });
    }

    /// The linked file currently displayed in the Right Stage, along with the host that serves it.
    pub(crate) fn opened_file(&self) -> Option<(Host, crate::host::OpenedFile)> {
        let host = self.file_host.get()?;
        host.opened_file().map(|file| (host, file))
    }

    /// The host whose opened linked file is currently bound to the Right Stage, if any.
    pub(crate) fn file_host(&self) -> Option<Host> {
        self.file_host.get()
    }

    /// Reads `path` (a linked file of `session` on `host`) and opens it in the Right Stage.
    /// Image paths bypass the Stage and route straight to the preview layer once ready (falling
    /// back to the Stage automatically only if oversized or not directly previewable).
    pub(crate) fn open_file_in_stage(&self, host: Host, session: &SessionId, path: &str) {
        if crate::host::is_image_path(path) {
            host.read_file(session, path);
            return;
        }
        batch(|| {
            if let Some(prev) = self.file_host.get_untracked()
                && prev != host
            {
                prev.close_file();
            }
            host.read_file(session, path);
            self.sync_file_in_stage(host);
        });
    }

    /// The file open on one of `hosts`: on one other than at `before`, where there is one.
    pub(crate) fn file_opened_on(
        &self,
        hosts: &[Host],
        before: Option<&std::path::Path>,
    ) -> Option<(Host, crate::host::OpenedFile)> {
        let mut found = None;
        for host in hosts {
            let is_new = before.is_some_and(|before| *before != **host.place().home());
            if (is_new || found.is_none())
                && let Some(open) = host.opened_file()
            {
                found = Some((*host, open));
            }
        }
        found
    }

    /// Syncs an active `host.opened_file()` into the Right Stage (for file reads initiated
    /// directly on `Host`, such as `/artifact [query]` resolving asynchronously).
    pub(crate) fn sync_file_in_stage(&self, host: Host) {
        batch(|| {
            self.dismiss_glance();
            if let Some(prev) = self.file_host.get_untracked()
                && prev != host
            {
                prev.close_file();
            }
            if untracked(|| self.file_opened_on(&[host], None).is_some()) {
                self.file_host.set(Some(host));
                self.open(SurfaceId::file());
            } else {
                self.file_host.set(None);
                self.close_surface(&SurfaceId::file());
            }
        });
    }

    /// Clears the opened file without touching Stage layout (called when Stage closes the File
    /// surface on its own).
    pub(crate) fn clear_opened_file(&self) {
        if self.folder_file.get_untracked().is_some() {
            return;
        }
        if let Some(host) = self.file_host.get_untracked() {
            host.close_file();
            self.file_host.set(None);
        }
    }

    /// Closes the opened linked file and its Right Stage surface.
    pub(crate) fn close_opened_file(&self) {
        batch(|| {
            self.clear_opened_file();
            self.close_surface(&SurfaceId::file());
        });
    }

    /// The live loopback dev preview currently open in Right Stage, if any.
    pub(crate) fn opened_preview(&self) -> Option<OpenedPreview> {
        self.opened_preview.get()
    }

    /// Opens a loopback dev server URL (`http://localhost:<port>...`) owned by `host` in Right
    /// Stage Preview, tunneling automatically over `icebow-link` when `host` is a paired remote
    /// computer.
    pub(crate) fn open_preview_in_stage(
        &self,
        host: Host,
        session: Option<SessionId>,
        raw_url: &str,
        open_stage: bool,
        pending_open_request: Option<String>,
    ) -> Result<OpenedPreview, String> {
        let Some((remote_port, rest)) = icebow_proto::parse_loopback_http_url(raw_url) else {
            return Err(format!("Live dev preview only accepts loopback HTTP URLs on port 1024+ (got `{raw_url}`)."));
        };
        let logical_url = format!("http://localhost:{remote_port}{rest}");
        let (load_url, tunneled_remote, tunneled_local) = if host.elsewhere() {
            if IN_BROWSER {
                return Err(tr_string("app.stage.a_browser_cannot_preview_what_a_computer"));
            }
            if !self.prefs.preview_tunnels() {
                return Err("Turn on \u{201c}Preview remote servers locally\u{201d} in Settings \u{2192} Network to \
                     preview remote servers here."
                    .to_owned());
            }
            if !host.settings().is_some_and(|settings| settings.allow_tunnels) {
                let name = host.computer_name();
                return Err(format!(
                    "Turn on \u{201c}Allow paired computers to preview here\u{201d} in {name}\u{2019}s Settings \u{2192} Network to \
                     preview its local servers here."
                ));
            }
            let local_port =
                if let Some(existing) = host.tunnels().into_iter().find(|t| t.remote == remote_port).map(|t| t.local) {
                    existing
                } else {
                    host.forward_port(remote_port)
                        .ok_or_else(|| format!("Could not tunnel port {remote_port} from {}.", host.computer_name()))?
                };
            (format!("http://127.0.0.1:{local_port}{rest}"), Some(remote_port), Some(local_port))
        } else {
            (logical_url.clone(), None, None)
        };
        let nonce = self.preview_nonce.with(|n| *n + 1);
        self.preview_nonce.replace(nonce);
        let opened = OpenedPreview {
            host,
            session: session.or_else(|| host.open_session().map(|s| s.id)),
            logical_url,
            load_url,
            remote_port: tunneled_remote,
            local_port: tunneled_local,
            pending_open_request,
            nonce,
        };
        batch(|| {
            if open_stage {
                self.dismiss_glance();
            }
            self.opened_preview.set(Some(opened.clone()));
            if open_stage {
                self.open(SurfaceId::preview());
            }
        });
        Ok(opened)
    }

    /// Updates the current preview's logical/load URL after in-page navigation without triggering
    /// a reload loop.
    pub(crate) fn update_preview_navigation(&self, logical_url: String, load_url: String) {
        self.opened_preview.update(|slot| {
            if let Some(open) = slot {
                open.logical_url = logical_url;
                open.load_url = load_url;
            }
        });
    }

    /// Clears any pending agent `preview_open` request id once answered.
    pub(crate) fn take_pending_preview_open_request(&self) -> Option<String> {
        let mut taken = None;
        self.opened_preview.update(|slot| {
            if let Some(open) = slot {
                taken = open.pending_open_request.take();
            }
        });
        taken
    }

    /// Clears the opened preview without touching Stage layout (called when Stage closes Preview).
    pub(crate) fn clear_opened_preview(&self) {
        if let Some(prev) = self.opened_preview.get_untracked() {
            prev.host.report_preview_status(false, None);
            self.opened_preview.set(None);
        }
    }

    /// Closes the opened preview and its Right Stage surface.
    pub(crate) fn close_opened_preview(&self) {
        batch(|| {
            self.clear_opened_preview();
            self.close_surface(&SurfaceId::preview());
        });
    }

    /// The GitHub pull request or issue currently displayed in the Right Stage, if any.
    pub(crate) fn opened_github_item(&self) -> Option<OpenedGitHubItem> {
        self.github_item.get()
    }

    /// Opens a GitHub pull request or issue in the Right Stage.
    pub(crate) fn open_github_item_in_stage(
        &self,
        host: Host,
        project: ProjectId,
        kind: GitHubKind,
        number: u64,
        session: Option<(Host, SessionId)>,
    ) {
        batch(|| {
            self.dismiss_glance();
            self.github_item.set(Some(OpenedGitHubItem { host, project, kind, number, session }));
            self.open(SurfaceId::github());
        });
    }

    /// Clears the opened GitHub item without touching Stage layout (called when Stage closes the
    /// GitHub surface on its own).
    pub(crate) fn clear_opened_github_item(&self) {
        if let Some(item) = self.github_item.get_untracked() {
            let of = ForgeItem { project: item.project, kind: item.kind, number: item.number };
            // The GitHub view may show another one of that computer by now.
            if item.host.github().with_untracked(|g| g.shows(&of)) {
                item.host.github().update(|g| {
                    g.detail_loading = false;
                    g.detail_request = None;
                    g.detail_interrupted = false;
                    g.detail_error = None;
                });
            }
            self.github_item.set(None);
        }
    }

    /// Closes the opened GitHub item and its Right Stage surface.
    pub(crate) fn close_opened_github_item(&self) {
        batch(|| {
            self.clear_opened_github_item();
            self.close_surface(&SurfaceId::github());
        });
    }

    /// The plan currently displayed in the Right Stage, along with the host that serves it.
    pub(crate) fn opened_plan(&self) -> Option<(Host, crate::host::Reviewed)> {
        let host = self.plan_host.get()?;
        host.reviewed().map(|plan| (host, plan))
    }

    /// Opens the plan `session`'s agent asks to carry out in the Right Stage.
    pub(crate) fn open_plan_in_stage(&self, host: Host, session: &SessionId) {
        batch(|| {
            self.dismiss_glance();
            if let Some(prev) = self.plan_host.get_untracked()
                && prev != host
            {
                prev.close_plan();
            }
            host.open_plan(session);
            self.plan_host.set(Some(host));
            self.open(SurfaceId::plan());
        });
    }

    /// Opens a kept historical plan of `session` in the Right Stage for reading.
    pub(crate) fn read_plan_in_stage(&self, host: Host, session: &SessionId, plan: SharedString) {
        batch(|| {
            self.dismiss_glance();
            if let Some(prev) = self.plan_host.get_untracked()
                && prev != host
            {
                prev.close_plan();
            }
            host.read_plan(session, plan);
            self.plan_host.set(Some(host));
            self.open(SurfaceId::plan());
        });
    }

    /// Clears the opened plan without touching Stage layout (called when Stage closes the Plan
    /// surface on its own).
    pub(crate) fn clear_opened_plan(&self) {
        if let Some(host) = self.plan_host.get_untracked() {
            host.close_plan();
            self.plan_host.set(None);
        }
    }

    /// Closes the opened plan and its Right Stage surface.
    pub(crate) fn close_opened_plan(&self) {
        batch(|| {
            self.clear_opened_plan();
            self.close_surface(&SurfaceId::plan());
        });
    }

    /// The host whose session Changes diff is currently displayed in the Right Stage, if any.
    pub(crate) fn opened_changes(&self) -> Option<(Host, crate::host::Shown)> {
        let host = self.changes_host.get()?;
        host.shown().map(|shown| (host, shown))
    }

    /// Syncs an active `host.shown()` Changes view into the Right Stage.
    pub(crate) fn sync_changes_in_stage(&self, host: Host) {
        batch(|| {
            self.dismiss_glance();
            if let Some(prev) = self.changes_host.get_untracked()
                && prev != host
            {
                prev.close_result();
            }
            self.changes_host.set(Some(host));
            if let Some(shown) = untracked(|| host.shown()) {
                self.follow_folder(host, &shown.session);
            }
            self.files_tab.set(FilesTab::Changes);
            self.open(SurfaceId::files());
        });
    }

    /// Clears the opened Changes view without touching Stage layout.
    pub(crate) fn clear_opened_changes(&self) {
        if let Some(host) = self.changes_host.get_untracked() {
            host.close_result();
            self.changes_host.set(None);
        }
    }

    /// The host whose handed or attached files list is currently displayed in the Right Stage.
    pub(crate) fn opened_handed_files(&self) -> Option<(Host, crate::host::Files)> {
        let host = self.handed_host.get()?;
        host.files().map(|files| (host, files))
    }

    /// Syncs an active `host.files()` handed/attached list into its Right Stage surface.
    pub(crate) fn sync_handed_files_in_stage(&self, host: Host) {
        batch(|| {
            self.dismiss_glance();
            if let Some(prev) = self.handed_host.get_untracked()
                && prev != host
            {
                prev.close_files();
            }
            self.handed_host.set(Some(host));
            self.open(SurfaceId::handed());
        });
    }

    /// Clears the opened handed/attached files list without touching Stage layout.
    pub(crate) fn clear_opened_handed_files(&self) {
        if let Some(host) = self.handed_host.get_untracked() {
            host.close_files();
            self.handed_host.set(None);
        }
    }

    /// Closes the opened handed/attached files list and its Right Stage surface.
    pub(crate) fn close_opened_handed_files(&self) {
        batch(|| {
            self.clear_opened_handed_files();
            self.close_surface(&SurfaceId::handed());
        });
    }

    /// Which part of the Files surface is showing.
    pub(crate) fn files_tab(&self) -> FilesTab {
        self.files_tab.get()
    }

    /// Shows `tab` of the Files surface for `session` on `host`, loading what that part shows when
    /// it is not loaded for that session yet.
    pub(crate) fn show_files_tab(&self, host: Host, session: &SessionId, tab: FilesTab) {
        batch(|| {
            self.dismiss_glance();
            if self.folder.get_untracked().is_none_or(|(at, of)| at != host || of != *session) {
                self.leave_folder_file();
                self.folder.set(Some((host, session.clone())));
            }
            match tab {
                FilesTab::Folder => {}
                FilesTab::Changes => {
                    let loaded = self.changes_host.get_untracked() == Some(host)
                        && untracked(|| host.shown()).is_some_and(|shown| shown.session == *session);
                    if !loaded {
                        host.open_changes(session);
                    }
                }
            }
            self.files_tab.set(tab);
            self.open(SurfaceId::files());
        });
    }

    /// The session whose folders the Files surface lists.
    pub(crate) fn opened_folder(&self) -> Option<(Host, SessionId)> {
        self.folder.get()
    }

    /// Lists `session`'s folders in the Files surface instead of another session's, while the
    /// surface stays where it is.
    pub(crate) fn follow_folder(&self, host: Host, session: &SessionId) {
        if self.folder.get_untracked().is_some_and(|(at, of)| at == host && of == *session) {
            return;
        }
        batch(|| {
            self.leave_folder_file();
            self.folder.set(Some((host, session.clone())));
            self.files_tab.set(FilesTab::Folder);
        });
    }

    /// Reads `path`, a file in the listed session's folders, and shows it inside the Folder tab.
    /// Image files open in the preview layer instead so the folder listing stays in place.
    pub(crate) fn open_folder_file(&self, path: &str) {
        let Some((host, session)) = self.folder.get_untracked() else { return };
        if crate::host::is_image_path(path) {
            host.read_file(&session, path);
            return;
        }
        if self.is_surface_open(&SurfaceId::file()) {
            self.close_surface(&SurfaceId::file());
        }
        batch(|| {
            if let Some(prev) = self.file_host.get_untracked()
                && prev != host
            {
                prev.close_file();
            }
            self.folder_file.set(Some(path.to_owned()));
            self.file_host.set(Some(host));
            host.read_file(&session, path);
        });
    }

    /// Whether the Folder tab shows a file rather than the folders.
    pub(crate) fn shows_folder_file(&self) -> bool {
        self.folder_file.with(Option::is_some)
    }

    /// The path of the file the Folder tab shows, if any.
    pub(crate) fn folder_file(&self) -> Option<String> {
        self.folder_file.get()
    }

    /// The path of the file the Folder tab holds, when `host` serves it.
    pub(crate) fn folder_file_of(&self, host: Host) -> Option<String> {
        let held = self.folder_file.get_untracked()?;
        (self.file_host.get_untracked() == Some(host)).then_some(held)
    }

    /// Follows the Folder tab's file to where its host read it from (a canonical path).
    pub(crate) fn hold_folder_file(&self, path: &str) {
        if self.folder_file.get_untracked().is_some_and(|held| held != path) {
            self.folder_file.set(Some(path.to_owned()));
        }
    }

    /// Lets go of the file the Folder tab holds, so a file opened elsewhere shows in the File
    /// surface instead.
    pub(crate) fn release_folder_file(&self) {
        self.folder_file.set(None);
    }

    /// Goes back from a file to the folders in the Folder tab.
    pub(crate) fn leave_folder_file(&self) {
        if self.folder_file.get_untracked().is_none() {
            return;
        }
        batch(|| {
            self.folder_file.set(None);
            if let Some(host) = self.file_host.get_untracked() {
                host.close_file();
                self.file_host.set(None);
            }
        });
    }

    /// Lets go of everything the Files surface showed (called when Stage closes it).
    pub(crate) fn clear_files(&self) {
        batch(|| {
            self.leave_folder_file();
            self.folder.set(None);
            self.clear_opened_changes();
        });
    }

    /// Records which team's Board tab is currently displayed (no focused member) and the posts it
    /// shows, or `None`.
    pub(crate) fn set_team_board_showing(&self, showing: Option<(SessionId, BTreeSet<u64>)>) {
        if self.team_board_showing.with_untracked(|now| *now != showing) {
            self.team_board_showing.set(showing);
        }
    }

    /// Whether the Team Board for `root` shows post `seq` right beside the session timeline in
    /// docked split view.
    pub(crate) fn is_team_post_beside(&self, root: &SessionId, seq: u64) -> bool {
        self.state.with(|s| s.mode == StageMode::Docked && s.is_surface_in_front(&SurfaceId::team()))
            && crate::ui::panes()
            && self
                .team_board_showing
                .with(|showing| showing.as_ref().is_some_and(|(of, posts)| of == root && posts.contains(&seq)))
    }

    /// Opens the Team surface to the Board tab for `root` and requests revealing/flashing `seq`.
    pub(crate) fn open_team_board_post(&self, root: SessionId, seq: u64) {
        let nonce = self.team_board_nonce.with(|n| {
            *n = n.wrapping_add(1);
            *n
        });
        batch(|| {
            self.dismiss_glance();
            self.team_board_open_request.set(Some((root.clone(), seq, nonce)));
            self.team_board_flash.set(Some((root, seq, nonce)));
            self.open(SurfaceId::team());
        });
        let flash = self.team_board_flash;
        let hold = if reduce_motion() {
            std::time::Duration::from_millis(550)
        } else {
            std::time::Duration::from_millis(1150)
        };
        drop(spawn(async move {
            timer(hold).await;
            if untracked(|| flash.try_get()).flatten().is_some_and(|(_, _, n)| n == nonce) {
                let _ = flash.try_set(None);
            }
        }));
    }

    /// Whether an unconsumed jump-to-board request is pending for `root`.
    pub(crate) fn has_pending_team_board_open(&self, root: &SessionId) -> bool {
        self.team_board_open_request.with_untracked(|req| req.as_ref().is_some_and(|(r, _, _)| r == root))
    }

    /// Reactively observes and consumes a pending jump-to-board request for `root`, clearing it so
    /// remounting the Team surface or switching teams never replays an old jump.
    pub(crate) fn take_team_board_open_request(&self, root: &SessionId) -> Option<(u64, u64)> {
        let matched = self
            .team_board_open_request
            .with(|req| req.as_ref().filter(|(r, _, _)| r == root).map(|(_, seq, nonce)| (*seq, *nonce)))?;
        self.team_board_open_request.set(None);
        Some(matched)
    }

    /// Board post sequence number currently briefly highlighted for `root` after jumping.
    pub(crate) fn flashed_team_post(&self, root: &SessionId) -> Option<u64> {
        self.team_board_flash.with(|flash| flash.as_ref().filter(|(r, _, _)| r == root).map(|(_, seq, _)| *seq))
    }

    /// Board post sequence number currently hovered for `root` on either pane.
    pub(crate) fn hovered_team_post(&self, root: &SessionId) -> Option<u64> {
        self.team_board_hovered_post.with(|hovered| hovered.as_ref().filter(|(r, _)| r == root).map(|(_, seq)| *seq))
    }

    /// Updates cross-pane hover highlighting for a Team Board post.
    pub(crate) fn set_hovered_team_post(&self, target: Option<(SessionId, u64)>) {
        if self.team_board_hovered_post.get_untracked() != target {
            self.team_board_hovered_post.set(target);
        }
    }

    /// Drops any Right Stage surfaces bound to `host` when that computer is unpaired or removed.
    pub(crate) fn forget_host(&self, host: &Host) {
        batch(|| {
            if self.beside.with_untracked(|b| b.as_ref().is_some_and(|(h, _)| h == host)) {
                self.close_beside();
            }
            let folder_on_host = self.folder.with_untracked(|f| f.as_ref().is_some_and(|(h, _)| h == host));
            let changes_on_host = self.changes_host.get_untracked().as_ref() == Some(host);
            if folder_on_host || changes_on_host {
                if self.file_host.get_untracked().as_ref() == Some(host) {
                    self.folder_file.set(None);
                    self.file_host.set(None);
                }
                if folder_on_host {
                    self.folder.set(None);
                }
                if changes_on_host {
                    self.changes_host.set(None);
                }
                self.close_surface(&SurfaceId::files());
            }
            if self.file_host.get_untracked().as_ref() == Some(host) {
                self.file_host.set(None);
                self.close_surface(&SurfaceId::file());
            }
            if self.github_item.with_untracked(|item| item.as_ref().is_some_and(|i| i.host == *host)) {
                self.github_item.set(None);
                self.close_surface(&SurfaceId::github());
            }
            if self.plan_host.get_untracked().as_ref() == Some(host) {
                self.plan_host.set(None);
                self.close_surface(&SurfaceId::plan());
            }
            if self.handed_host.get_untracked().as_ref() == Some(host) {
                self.handed_host.set(None);
                self.close_surface(&SurfaceId::handed());
            }
            if self.opened_preview.with_untracked(|p| p.as_ref().is_some_and(|p| p.host == *host)) {
                self.opened_preview.set(None);
                self.close_surface(&SurfaceId::preview());
            }
        });
    }
}

#[cfg(test)]
mod tests;
