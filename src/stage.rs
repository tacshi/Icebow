//! Companion Right Stage and Surface API.
//!
//! Live, interactive surfaces (Terminal, Simulator, and future plugin Canvases) register against a
//! single [`Stage`] owned by [`crate::desk::Desk`]. Closed by default (`0px` chrome), the Stage
//! docks beside the conversation on wide windows, auto-parks the left session list on medium
//! windows so the layout stays at two comfortable columns, expands to full workspace on demand,
//! and degrades to a full-screen sheet on phones and narrow windows.

use std::rc::Rc;

use icebow_proto::{GitHubKind, GitHubLink, ProjectId, SessionId, SessionSummary};
use nsh_core::prelude::*;

use crate::{
    host::Host,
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
    pub(crate) const FILES: &'static str = "files";
    pub(crate) const HANDED: &'static str = "handed";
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

    pub(crate) fn files() -> Self {
        Self(SharedString::from(Self::FILES))
    }

    pub(crate) fn handed() -> Self {
        Self(SharedString::from(Self::HANDED))
    }

    pub(crate) fn preview() -> Self {
        Self(SharedString::from(Self::PREVIEW))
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
    ///
    /// Surfaces returning `false` (the default) collapse into one unified Stage bar when
    /// multi-tabbed: their `header_tools` hoist into the switcher bar beside the Stage controls,
    /// and their optional `active_tab_content` renders inline inside their active switcher pill.
    fn needs_sub_header(&self) -> bool {
        false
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
    pub origin_session: Option<&'a SessionId>,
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
/// Closes only when the item belongs to at least one session on its host (its opening session, a
/// `linked_sessions` entry from GitHub detail, or a matching link on `prev`), does not belong to
/// `active`, and either is a merged pull request or every owning session is settled/archived.
pub(crate) fn should_close_github_surface<'a, H: PartialEq>(
    item: &GitHubSurfaceProbe<'a, H>,
    prev: Option<(&'a H, &'a SessionSummary)>,
    active: Option<(&'a H, &'a SessionId, Option<&'a SessionSummary>)>,
    mut lookup_session: impl FnMut(&SessionId) -> Option<SessionSummary>,
) -> bool {
    let mut owners: Vec<SessionId> = Vec::new();
    let mut push_owner = |id: &SessionId| {
        if !owners.contains(id) {
            owners.push(id.clone());
        }
    };
    if let Some(origin) = item.origin_session {
        push_owner(origin);
    }
    for linked in item.detail_linked_sessions {
        push_owner(linked);
    }
    if let Some((prev_host, prev_summary)) = prev
        && prev_host == item.host
        && prev_summary.links.iter().any(|l| github_link_matches(l, item.repo, item.kind, item.number))
    {
        push_owner(&prev_summary.id);
    }

    if owners.is_empty() {
        return false;
    }

    if let Some((active_host, active_id, active_summary)) = active
        && active_host == item.host
    {
        if owners.iter().any(|id| id == active_id) {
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
    for owner in &owners {
        let Some(summary) = lookup_session(owner) else {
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
    /// Session from which this item was opened in the Right Stage, if any.
    pub session: Option<SessionId>,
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
    registry: Stored<Vec<(SurfaceSpec, Rc<dyn Surface>)>>,
    registry_version: Signal<u64>,
    beside: Signal<Option<(Host, SessionId)>>,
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
            registry_version: signal(0),
            beside: signal(None),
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
        if !self.is_open() || self.glancing.get() {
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
        let was_focused = self.focused.get_untracked();
        self.state.update(|s| s.close_surface(id));
        self.clear_focused_surface(id);
        if !self.state.with_untracked(StageState::is_open) {
            self.set_focused(false);
        } else if was_focused {
            self.bump_focus();
        }
    }

    pub(crate) fn close(&self) {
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

    fn dismiss_glance(&self) {
        if self.glancing.get_untracked() {
            self.glancing.set(false);
        }
    }

    /// The companion session currently shown in the Right Stage, if any.
    pub(crate) fn beside(&self) -> Option<(Host, SessionId)> {
        self.beside.get()
    }

    /// Whether `(host, session)` is currently visible as the companion session in the Right Stage.
    pub(crate) fn is_beside(&self, host: &Host, session: &SessionId) -> bool {
        self.is_surface_open(&SurfaceId::session())
            && self.beside.with(|b| b.as_ref().is_some_and(|(h, id)| h == host && id == session))
    }

    /// Opens `session` on `host` beside the main conversation in the Right Stage.
    pub(crate) fn open_beside(&self, current: Host, host: &Host, session: &SessionId) {
        batch(|| {
            self.dismiss_glance();
            if untracked(|| current == *host && host.is_open(session)) {
                return;
            }
            host.follow(session);
            self.beside.set(Some((*host, session.clone())));
            self.open(SurfaceId::session());
        });
    }

    /// Clears the companion session target without touching Stage layout (called when Stage closes
    /// the Session surface on its own).
    pub(crate) fn clear_beside(&self) {
        if self.beside.with_untracked(Option::is_some) {
            self.beside.set(None);
        }
    }

    /// Closes the companion session in the Right Stage.
    pub(crate) fn close_beside(&self) {
        batch(|| {
            self.beside.set(None);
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
    pub(crate) fn open_file_in_stage(&self, host: Host, session: &SessionId, path: &str) {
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
            if untracked(|| host.opened_file().is_some()) {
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
        session: Option<SessionId>,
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
            item.host.github().update(|g| {
                g.detail_loading = false;
                g.detail_request = None;
                g.detail_interrupted = false;
                g.detail_error = None;
                g.asked = None;
            });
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

    /// Shows `tab` of the Files surface for `session`, or puts the surface away when that tab is
    /// already in front.
    pub(crate) fn toggle_files_tab(&self, host: Host, session: &SessionId, tab: FilesTab) -> bool {
        let files = SurfaceId::files();
        let showing = untracked(|| {
            self.is_surface_visible(&files)
                && self.files_tab.get() == tab
                && self.folder.get().is_some_and(|(at, of)| at == host && of == *session)
        });
        if showing {
            self.close_surface(&files);
            false
        } else {
            self.show_files_tab(host, session, tab);
            true
        }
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
    pub(crate) fn open_folder_file(&self, path: &str) {
        let Some((host, session)) = self.folder.get_untracked() else { return };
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
        let mut s = StageState::new();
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

        // Splitting the current primary below promotes the other open surface to primary.
        s.split_below(sim.clone());
        assert_eq!(s.primary, Some(term.clone()));
        assert_eq!(s.split_bottom, Some(sim.clone()));
        s.split_below(term.clone());
        assert_eq!(s.primary, Some(sim.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));

        // Closing Simulator promotes Terminal to primary and clears the split.
        s.close_surface(&sim);
        assert_eq!(s.primary, Some(term.clone()));
        assert_eq!(s.split_bottom, None);
        assert!(s.is_open());

        // Add Canvas, cycle between Terminal and Canvas.
        s.open(canvas.clone());
        assert_eq!(s.primary, Some(canvas.clone()));
        s.cycle(1, false);
        assert_eq!(s.primary, Some(term.clone()));
        s.cycle(-1, false);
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
    fn split_stage_keeps_preview_reachable_when_third_tab_opens() {
        let mut s = StageState::new();
        let preview = SurfaceId::preview();
        let term = SurfaceId::terminal();
        let file = SurfaceId::file();

        // Preview split above Terminal: both surfaces are visible, so no top switcher tabs needed.
        s.open(preview.clone());
        s.split_below(term.clone());
        assert_eq!(s.switcher_tabs(true), vec![preview.clone()]);

        // Opening a 3rd tab (File) keeps Preview in the top switcher alongside File while
        // Terminal remains pinned in the bottom split.
        s.open(file.clone());
        assert_eq!(s.primary, Some(file.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));
        assert_eq!(s.switcher_tabs(true), vec![preview.clone(), file.clone()]);
        assert_eq!(s.switcher_tabs(false), vec![preview.clone(), term.clone(), file.clone()]);

        // Cycling tabs while split cycles only the top pane and never demotes Preview/File below.
        s.cycle(1, true);
        assert_eq!(s.primary, Some(preview.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));
        s.cycle(1, true);
        assert_eq!(s.primary, Some(file.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));

        // Clicking Preview's tab focuses it without disturbing the bottom split.
        s.focus_surface(preview.clone());
        assert_eq!(s.primary, Some(preview.clone()));
        assert_eq!(s.split_bottom, Some(term.clone()));

        // Closing File leaves Preview on top above Terminal with 1 top tab again.
        s.close_surface(&file);
        assert_eq!(s.primary, Some(preview.clone()));
        assert_eq!(s.split_bottom, Some(term));
        assert_eq!(s.switcher_tabs(true), vec![preview]);
    }

    fn make_session(id: &str, settled: bool, archived: bool, links: Vec<GitHubLink>) -> SessionSummary {
        SessionSummary {
            id: SessionId(id.into()),
            title: id.into(),
            asked: None,
            projects: Vec::new(),
            state: icebow_proto::SessionState::Done,
            says: String::new(),
            updated_ms: 0,
            settled,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links,
            plugin_links: Vec::new(),
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            project_paths: Vec::new(),
            locked_project_paths: Vec::new(),
        }
    }

    fn pr_link(number: u64, repo: &str, state: &str) -> GitHubLink {
        GitHubLink {
            kind: GitHubKind::PullRequest,
            number,
            url: format!("https://github.com/{repo}/pull/{number}"),
            title: format!("PR #{number}"),
            state: state.into(),
            repo: repo.into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        }
    }

    #[test]
    fn session_surface_closes_only_when_owner_settled_and_not_active() {
        let h1 = "host-a";
        let h2 = "host-b";
        let w1 = SessionId("w1324".into());
        let w2 = SessionId("w1326".into());

        // Settled owner + switched to another session, another host, or Home -> close.
        assert!(should_close_session_surface(&h1, &w1, true, Some((&h1, &w2))));
        assert!(should_close_session_surface(&h1, &w1, true, Some((&h2, &w1))));
        assert!(should_close_session_surface(&h1, &w1, true, None));

        // Staying on or switching to the owner itself -> keep open.
        assert!(!should_close_session_surface(&h1, &w1, true, Some((&h1, &w1))));

        // Active (unsettled) owner -> keep open regardless of switch.
        assert!(!should_close_session_surface(&h1, &w1, false, Some((&h1, &w2))));
        assert!(!should_close_session_surface(&h1, &w1, false, None));
    }

    #[test]
    fn github_surface_closes_for_merged_pr_and_settled_owner_but_protects_active_and_standalone() {
        let h1 = "host-a";
        let h2 = "host-b";
        let w1 = SessionId("w1324".into());
        let w2 = SessionId("w1326".into());
        let w3 = SessionId("w1327".into());

        let settled_w1 = make_session("w1324", true, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
        let unsettled_w1_merged_link =
            make_session("w1324", false, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
        let active_w1 = make_session("w1324", false, false, vec![pr_link(385, "tacshi/Icebow", "OPEN")]);
        let active_w2 = make_session("w1326", false, false, Vec::new());
        let active_w2_same_pr = make_session("w1326", false, false, vec![pr_link(385, "tacshi/Icebow", "MERGED")]);
        let archived_w1 = make_session("w1324", false, true, Vec::new());

        // 1. Settled session + merged PR -> closes when switching to another session or Home.
        let merged_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::PullRequest,
            number: 385,
            repo: "tacshi/icebow",
            origin_session: Some(&w1),
            detail_linked_sessions: std::slice::from_ref(&w1),
            detail_merged: true,
        };
        assert!(should_close_github_surface(
            &merged_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |id| (*id == w1).then(|| settled_w1.clone()),
        ));
        assert!(should_close_github_surface(&merged_probe, Some((&h1, &settled_w1)), None, |id| {
            (*id == w1).then(|| settled_w1.clone())
        }));

        // 2. Merged PR closes immediately even before host marks `w1.settled = true`.
        assert!(should_close_github_surface(
            &merged_probe,
            Some((&h1, &active_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |id| (*id == w1).then(|| active_w1.clone()),
        ));

        // 3. Summary link marked MERGED closes even when GitHub detail is not cached yet.
        let uncached_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::PullRequest,
            number: 385,
            repo: "tacshi/icebow",
            origin_session: Some(&w1),
            detail_linked_sessions: &[],
            detail_merged: false,
        };
        assert!(should_close_github_surface(
            &uncached_probe,
            Some((&h1, &unsettled_w1_merged_link)),
            Some((&h1, &w2, Some(&active_w2))),
            |id| (*id == w1).then(|| unsettled_w1_merged_link.clone()),
        ));

        // 4. Settled owner closes even when detail says OPEN (e.g. merged externally before refresh).
        assert!(should_close_github_surface(
            &uncached_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |id| (*id == w1).then(|| make_session("w1324", true, false, vec![pr_link(385, "tacshi/Icebow", "OPEN")])),
        ));

        // 5. Active (unsettled) owner + OPEN PR stays open when switching to another session.
        assert!(!should_close_github_surface(
            &uncached_probe,
            Some((&h1, &active_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |id| (*id == w1).then(|| active_w1.clone()),
        ));

        // 6. Switching TO the owning session (or another session linked to the same PR) keeps it open.
        assert!(!should_close_github_surface(
            &merged_probe,
            Some((&h1, &active_w2)),
            Some((&h1, &w1, Some(&settled_w1))),
            |id| (*id == w1).then(|| settled_w1.clone()),
        ));
        assert!(!should_close_github_surface(
            &merged_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2_same_pr))),
            |id| (*id == w1).then(|| settled_w1.clone()),
        ));

        // 7. Same SessionId on a DIFFERENT host does not suppress closing.
        assert!(should_close_github_surface(&merged_probe, Some((&h1, &settled_w1)), Some((&h2, &w1, None)), |id| {
            (*id == w1).then(|| settled_w1.clone())
        },));

        // 8. Merged PR left open while on w2 closes when later switching from w2 to w3.
        assert!(should_close_github_surface(&merged_probe, Some((&h1, &active_w2)), Some((&h1, &w3, None)), |id| (*id
            == w1)
            .then(|| settled_w1.clone()),));

        // 9. Open PR shared by one settled and one active session stays open until merged or all settled.
        let shared_owners = [w1.clone(), w3.clone()];
        let shared_open_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::PullRequest,
            number: 385,
            repo: "tacshi/icebow",
            origin_session: Some(&w1),
            detail_linked_sessions: &shared_owners,
            detail_merged: false,
        };
        let active_w3 = make_session("w1327", false, false, Vec::new());
        assert!(!should_close_github_surface(
            &shared_open_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |id| if *id == w1 { Some(make_session("w1324", true, false, Vec::new())) } else { Some(active_w3.clone()) },
        ));

        // 10. Standalone GitHub item with no owning session never auto-closes.
        let standalone_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::PullRequest,
            number: 999,
            repo: "tacshi/icebow",
            origin_session: None,
            detail_linked_sessions: &[],
            detail_merged: true,
        };
        assert!(!should_close_github_surface(
            &standalone_probe,
            Some((&h1, &settled_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_| None,
        ));

        // 11. Archived owner with an opened Issue closes when switching away.
        let issue_probe = GitHubSurfaceProbe {
            host: &h1,
            kind: GitHubKind::Issue,
            number: 42,
            repo: "tacshi/icebow",
            origin_session: Some(&w1),
            detail_linked_sessions: &[],
            detail_merged: false,
        };
        assert!(should_close_github_surface(
            &issue_probe,
            Some((&h1, &archived_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |id| (*id == w1).then(|| archived_w1.clone()),
        ));

        // 12. Unknown/missing session while PR is not merged does not spuriously close.
        assert!(!should_close_github_surface(
            &uncached_probe,
            Some((&h1, &active_w1)),
            Some((&h1, &w2, Some(&active_w2))),
            |_| None,
        ));
    }
}
