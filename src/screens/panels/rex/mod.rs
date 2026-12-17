//! Seamless Rex terminal integration for Icebow's sidebar and main view.
//!
//! Renders Rex terminal panes as first-class items in Icebow's sidebar (promoting blocked panes into
//! `Needs you` and listing active/idle panes under `Rex`), and loads any selected pane—or the
//! **New Rex pane** form—directly into Icebow's borderless, theme-consistent main view with sticky
//! bottom scroll, one-tap quick replies, and **Continue in Icebow** handoff.

mod create;
mod dedup;
mod layout;
mod prompt;
mod sidebar;
mod split;
mod view;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use icebow_proto::{
    ProjectId, RexAddMode, RexBlockInfo, RexHostDetail, RexHostState, RexListSnapshot, RexPaneSnapshot, clean_rex_pwd,
};
use nsh_base::theme;
use nsh_core::{keymap::When, platform::Lifecycle, prelude::*};

pub use self::layout::{
    DropTarget, FocusDir, PaneSlot, RexWindowView, SplitDivider, compute_window_slots, default_float_bounds,
    disambiguate_window_titles, fallback_after_pane_close, fallback_after_window_close, hit_test_drop_target,
    neighbor_in_direction, session_windows,
};
pub(in crate::screens) use self::{
    dedup::{
        collect_rex_blocked_count, collect_rex_servers, collect_rex_servers_untracked,
        collect_rex_servers_with_fallback,
    },
    sidebar::{
        WrapTabNav, filter_server_group, rex_filter_counts, sidebar_search_row, sidebar_server_block,
        sidebar_session_title,
    },
    view::{main_view, top_bar_panes},
};
use crate::{
    desk::Desk,
    host::Host,
    stage::SurfaceId,
    ui::{
        BarTitle, GitHubTone, Icon, Ink, RexIconBadge, ToolIcon, ink, is_shell_command, looks_like_shell_prompt_title,
    },
};

pub(super) const DEFAULT_READ_LINES: usize = 120;
const HANDOFF_TAIL_LINES: usize = 80;

/// Selected Rex terminal pane target.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::screens) struct RexTarget {
    pub host_id: String,
    pub host_label: String,
    pub session_id: String,
    pub session_label: String,
    pub block_id: String,
    pub block_label: String,
}

impl RexTarget {
    pub(in crate::screens) fn key(&self) -> (String, String, String) {
        (self.host_id.clone(), self.session_id.clone(), self.block_id.clone())
    }

    pub(in crate::screens) fn display_name(&self) -> String {
        let sess = if self.session_label.is_empty() { &self.session_id } else { &self.session_label };
        let blk = if self.block_label.is_empty() { &self.block_id } else { &self.block_label };
        if blk == sess || blk.is_empty() { sess.to_owned() } else { format!("{sess} / {blk}") }
    }

    /// Compact title for the window/page top bar where `host_label` already forms the `/` prefix.
    pub(in crate::screens) fn bar_pane_name(&self) -> String {
        let sess = self.session_display();
        let blk = if self.block_label.is_empty() { &self.block_id } else { &self.block_label };
        if blk == sess || blk.is_empty() { sess.to_owned() } else { format!("{sess} \u{00b7} {blk}") }
    }

    pub(in crate::screens) fn session_display(&self) -> &str {
        if self.session_label.is_empty() { &self.session_id } else { &self.session_label }
    }

    pub(in crate::screens) fn host_display(&self) -> &str {
        if self.host_label.is_empty() { &self.host_id } else { &self.host_label }
    }
}

/// One flattened terminal pane row rendered in the sidebar, Glance, or Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) struct RexPaneRow {
    pub target: RexTarget,
    pub title: Option<String>,
    pub pwd: Option<String>,
    pub program_state: Option<String>,
    pub program_kind: Option<String>,
    pub program_detail: Option<String>,
    pub process: Option<String>,
    pub process_ancestors: Vec<String>,
}

impl RexPaneRow {
    pub(in crate::screens) fn is_blocked(&self) -> bool {
        is_blocked_state(self.program_state.as_deref())
    }

    pub(in crate::screens) fn needs_attention(&self) -> bool {
        matches!(self.program_state.as_deref(), Some("blocked" | "error"))
    }

    /// Detects the active tool / coding agent running inside this pane.
    pub(in crate::screens) fn detected_tool(&self) -> Option<ToolIcon> {
        ToolIcon::detect(
            self.process.as_deref(),
            &self.process_ancestors,
            self.program_kind.as_deref(),
            self.title.as_deref(),
            Some(self.target.block_label.as_str()),
        )
    }

    /// Monochrome glyph for split pane headers and top-bar window tabs.
    pub(in crate::screens) fn header_icon(&self) -> Icon {
        self.detected_tool().map_or(Icon::Terminal, Icon::Tool)
    }

    /// App-badge tile for the Rex sidebar's stacked icon deck.
    pub(in crate::screens) fn icon_badge(&self) -> RexIconBadge {
        self.detected_tool().map_or(RexIconBadge::Terminal, RexIconBadge::Tool)
    }

    /// Clean program display name derived from the live foreground process (e.g. `"Homebrew"`,
    /// `"zsh"`) when the terminal's OSC title is absent or a generic `user@host:path` prompt.
    pub(in crate::screens) fn process_display_name(&self) -> Option<String> {
        if let Some(tool) = ToolIcon::detect(self.process.as_deref(), &self.process_ancestors, None, None, None) {
            return Some(tool.display_name().to_owned());
        }
        let proc_name = self.process.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
        if is_shell_command(proc_name) || self.title.as_deref().is_none_or(looks_like_shell_prompt_title) {
            return Some(proc_name.to_owned());
        }
        None
    }
}

/// Pure presentation resolver for one Rex server on an Icebow computer.
///
/// When the Rex server runs on the same physical machine as the Icebow host (via `is_local`, a
/// machine-local transport, or a Tailscale hostname matching that machine) and still carries an
/// automatic/Tailscale/machine label:
/// - Desktop local host (`!elsewhere`): displays `"This Mac"` / `"This PC"` / `"This computer"`.
/// - Mobile or remote paired computer (`elsewhere`): displays the real computer name (e.g. `"RockyMac"`).
///
/// Also promotes an unset icon (`None`) to `Some("computer")` for local machine Rex servers so
/// they render with the computer glyph rather than the generic Rex logo.
#[allow(clippy::too_many_arguments)]
pub(in crate::screens) fn resolve_rex_host_presentation(
    elsewhere: bool,
    computer_display: &str,
    machine_names: &[&str],
    raw_endpoint: &str,
    raw_label: &str,
    raw_icon: Option<&str>,
    discovered_from: Option<&str>,
    reported_local: bool,
) -> (String, Option<String>, bool) {
    let is_local = reported_local
        || icebow_proto::rex_endpoint_is_local(raw_endpoint)
        || (discovered_from.is_none() && icebow_proto::rex_endpoint_matches_machine(raw_endpoint, machine_names));
    if !is_local {
        return (raw_label.to_owned(), raw_icon.map(ToOwned::to_owned), false);
    }
    let clean_computer = computer_display.trim();
    let usable_computer =
        !clean_computer.is_empty() && (!elsewhere || !clean_computer.eq_ignore_ascii_case("Your host"));
    let display_label = if usable_computer
        && icebow_proto::rex_label_is_default_for_local_machine(raw_label, raw_endpoint, machine_names)
    {
        clean_computer.to_owned()
    } else {
        raw_label.to_owned()
    };
    let effective_icon = raw_icon
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| Some("computer".to_owned()));
    (display_label, effective_icon, true)
}

fn host_machine_names(host: Host, untracked_read: bool) -> (String, Vec<String>) {
    let mut names = Vec::with_capacity(5);
    let mut push = |s: String| {
        let t = s.trim();
        if !t.is_empty() && !names.iter().any(|n: &String| n.eq_ignore_ascii_case(t)) {
            names.push(t.to_owned());
        }
    };
    let settings = if untracked_read { untracked(|| host.settings()) } else { host.settings() };
    let called = if untracked_read { untracked(|| host.called()) } else { host.called() };
    push(called.to_string());
    if let Some(ref s) = settings {
        push(s.name.clone());
        if let Some(ref dns) = s.tailscale.dns_name {
            push(dns.clone());
        }
        if let Some(ref emb) = s.tailscale.embedded {
            if let Some(ref h) = emb.hostname {
                push(h.clone());
            }
            if let Some(ref dns) = emb.dns_name {
                push(dns.clone());
            }
        }
    }
    let computer_display = if host.elsewhere() {
        let remote_name = if untracked_read { untracked(|| host.host_name()) } else { host.host_name() };
        remote_name
            .map(|n| n.to_string())
            .filter(|n| !n.trim().is_empty())
            .or_else(|| settings.as_ref().map(|s| s.name.clone()).filter(|n| !n.trim().is_empty()))
            .unwrap_or_default()
    } else {
        host.computer_name().to_string()
    };
    (computer_display, names)
}

pub(in crate::screens) fn rex_host_presentation(
    host: Host,
    raw_endpoint: &str,
    raw_label: &str,
    raw_icon: Option<&str>,
    discovered_from: Option<&str>,
    reported_local: bool,
) -> (String, Option<String>, bool) {
    let (computer_display, names) = host_machine_names(host, false);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    resolve_rex_host_presentation(
        host.elsewhere(),
        &computer_display,
        &refs,
        raw_endpoint,
        raw_label,
        raw_icon,
        discovered_from,
        reported_local,
    )
}

pub(super) fn rex_host_presentation_untracked(
    host: Host,
    raw_endpoint: &str,
    raw_label: &str,
    raw_icon: Option<&str>,
    discovered_from: Option<&str>,
    reported_local: bool,
) -> (String, Option<String>, bool) {
    let (computer_display, names) = host_machine_names(host, true);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    resolve_rex_host_presentation(
        host.elsewhere(),
        &computer_display,
        &refs,
        raw_endpoint,
        raw_label,
        raw_icon,
        discovered_from,
        reported_local,
    )
}

pub(super) fn rex_detail_display_label(host: Host, detail: &RexHostDetail, untracked_read: bool) -> String {
    if untracked_read {
        rex_host_presentation_untracked(
            host,
            &detail.host,
            &detail.label,
            detail.icon.as_deref(),
            detail.discovered_from.as_deref(),
            detail.is_local,
        )
        .0
    } else {
        rex_host_presentation(
            host,
            &detail.host,
            &detail.label,
            detail.icon.as_deref(),
            detail.discovered_from.as_deref(),
            detail.is_local,
        )
        .0
    }
}

/// Maps Rex's optional `icon` hint (e.g. `"cloud"` from `hosts.list`) to an Icebow vector icon.
pub(in crate::screens) fn host_icon(name: Option<&str>) -> Icon {
    match name.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("cloud") => Icon::Cloud,
        Some("laptop" | "desktop" | "computer" | "mac") => Icon::Computer,
        _ => Icon::Rex,
    }
}

/// Which collection is currently shown in the sidebar when a Rex server is configured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::screens) enum SidebarTab {
    #[default]
    Sessions,
    Rex,
}

/// One connected Rex server and its session-grouped terminal rows for the `Rex` sidebar tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) struct RexServerGroup {
    pub host_id: String,
    pub host_label: String,
    pub host_icon: Option<String>,
    pub is_local: bool,
    pub connected: bool,
    pub sessions: Vec<RexSessionRow>,
}

impl RexServerGroup {
    pub(in crate::screens) fn display_name(&self) -> &str {
        if self.host_label.is_empty() { &self.host_id } else { &self.host_label }
    }
}

/// Filter mode applied to the `Rex` sidebar/list tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::screens) enum RexFilter {
    #[default]
    All,
    Active,
}

/// One Rex window/tab inside a [`RexSessionRow`], carrying its panes and split-window identity
/// for direct tab rows in the pill-card sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) struct RexTabRow {
    pub window_id: String,
    pub window_label: String,
    pub focused_block_id: Option<String>,
    pub server_window: bool,
    pub panes: Vec<RexPaneRow>,
}

impl RexTabRow {
    pub(super) fn from_window(win: RexWindowView) -> Self {
        Self {
            window_id: win.window_id,
            window_label: win.label,
            focused_block_id: win.focused_block_id,
            server_window: win.server_window,
            panes: win.panes,
        }
    }

    /// Best pane to focus or summarize for this tab: first urgent (`Blocked` / `Error`) pane,
    /// else the window's focused pane, else the first pane in server order.
    pub(in crate::screens) fn primary_pane(&self) -> Option<&RexPaneRow> {
        if let Some(urgent) = self.panes.iter().find(|p| p.needs_attention()) {
            return Some(urgent);
        }
        if let Some(ref fid) = self.focused_block_id
            && let Some(focused) = self.panes.iter().find(|p| &p.target.block_id == fid)
        {
            return Some(focused);
        }
        self.panes.first()
    }

    pub(in crate::screens) fn contains_block(&self, block_id: &str) -> bool {
        self.panes.iter().any(|p| p.target.block_id == block_id)
    }

    pub(in crate::screens) fn aggregate_state(&self) -> RexRowState {
        self.panes
            .iter()
            .map(|p| RexRowState::from_raw(p.program_state.as_deref()))
            .min_by_key(|s| s.rank())
            .unwrap_or(RexRowState::Idle)
    }
}

/// One Rex session grouping all of its terminal windows/tabs and panes into a sidebar section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) struct RexSessionRow {
    pub host_id: String,
    pub host_label: String,
    pub host_icon: Option<String>,
    pub session_id: String,
    pub session_label: String,
    pub panes: Vec<RexPaneRow>,
    pub tabs: Vec<RexTabRow>,
}

impl RexSessionRow {
    pub(in crate::screens) fn host_display(&self) -> &str {
        if self.host_label.is_empty() { &self.host_id } else { &self.host_label }
    }

    pub(in crate::screens) fn session_display(&self) -> &str {
        if self.session_label.is_empty() { &self.session_id } else { &self.session_label }
    }

    pub(in crate::screens) fn is_empty(&self) -> bool {
        self.tabs.is_empty() && self.panes.is_empty()
    }

    /// Highest-severity OSC 7501 state across all panes in this session (`Blocked` > `Error` >
    /// `Working` > `Done` > `Idle`).
    pub(in crate::screens) fn aggregate_state(&self) -> RexRowState {
        self.panes
            .iter()
            .min_by_key(|p| state_sort_rank(p.program_state.as_deref()))
            .map(|p| RexRowState::from_raw(p.program_state.as_deref()))
            .unwrap_or(RexRowState::Idle)
    }

    /// Best pane to focus when opening the session from the sidebar: first blocked pane, else
    /// highest-priority active pane, else the first pane in the session.
    pub(in crate::screens) fn primary_pane(&self) -> Option<&RexPaneRow> {
        self.panes.iter().min_by_key(|p| state_sort_rank(p.program_state.as_deref()))
    }
}

/// Visual state tier shared between sidebar rows and pane tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::screens) enum RexRowState {
    Blocked,
    Error,
    Working,
    Done,
    Idle,
}

impl RexRowState {
    pub(super) fn from_raw(state: Option<&str>) -> Self {
        match state.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("blocked") => Self::Blocked,
            Some("error") => Self::Error,
            Some("working") => Self::Working,
            Some("done") => Self::Done,
            _ => Self::Idle,
        }
    }

    pub(super) fn rank(self) -> u8 {
        match self {
            Self::Blocked => 0,
            Self::Error => 1,
            Self::Working => 2,
            Self::Done => 3,
            Self::Idle => 4,
        }
    }

    pub(in crate::screens) fn is_attention(self) -> bool {
        matches!(self, Self::Blocked | Self::Error)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Blocked => "Blocked",
            Self::Error => "Error",
            Self::Working => "Working",
            Self::Done => "Done",
            Self::Idle => "Idle",
        }
    }

    pub(super) fn dot_color(self) -> AdaptiveColor {
        match self {
            Self::Blocked => ink(Ink::Attention),
            Self::Working => ink(Ink::Live),
            Self::Error => theme().destructive,
            Self::Done => ink(Ink::Success),
            Self::Idle => theme().muted_foreground.opacity(0.45),
        }
    }
}

pub(super) type RexAckKey = (String, String, String, String);

pub(super) fn pane_status_signature(state: Option<&str>, kind: Option<&str>, detail: Option<&str>) -> String {
    let s = state.map(|v| v.trim().to_ascii_lowercase()).unwrap_or_default();
    let k = kind.map(|v| v.trim().to_ascii_lowercase()).unwrap_or_default();
    let d = detail.map(str::trim).unwrap_or_default();
    format!("{s}|{k}|{d}")
}

/// Tracks user-acknowledged `done` / `error` OSC 7501 states per Rex pane so finished terminals
/// settle quietly back to `Idle` while waking immediately on any new OSC 7501 transition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AckedRexStates {
    entries: HashMap<RexAckKey, String>,
}

impl AckedRexStates {
    fn key(host_key: &str, host_id: &str, session_id: &str, block_id: &str) -> RexAckKey {
        (host_key.to_owned(), host_id.to_owned(), session_id.to_owned(), block_id.to_owned())
    }

    pub(super) fn acknowledge_pane(&mut self, host_key: &str, pane: &RexPaneRow, include_error: bool) -> bool {
        let raw = RexRowState::from_raw(pane.program_state.as_deref());
        let ackable = matches!(raw, RexRowState::Done) || (include_error && matches!(raw, RexRowState::Error));
        if !ackable {
            return false;
        }
        let key = Self::key(host_key, &pane.target.host_id, &pane.target.session_id, &pane.target.block_id);
        let sig = pane_status_signature(
            pane.program_state.as_deref(),
            pane.program_kind.as_deref(),
            pane.program_detail.as_deref(),
        );
        self.entries.insert(key, sig).is_none()
    }

    pub(super) fn acknowledge_session(&mut self, host_key: &str, session: &RexSessionRow, include_error: bool) -> bool {
        let mut changed = false;
        for pane in &session.panes {
            if self.acknowledge_pane(host_key, pane, include_error) {
                changed = true;
            }
        }
        changed
    }

    pub(super) fn effective_pane_state(&self, host_key: &str, pane: &RexPaneRow) -> RexRowState {
        let raw = RexRowState::from_raw(pane.program_state.as_deref());
        if matches!(raw, RexRowState::Done | RexRowState::Error) {
            let key = Self::key(host_key, &pane.target.host_id, &pane.target.session_id, &pane.target.block_id);
            let sig = pane_status_signature(
                pane.program_state.as_deref(),
                pane.program_kind.as_deref(),
                pane.program_detail.as_deref(),
            );
            if self.entries.get(&key).is_some_and(|saved| saved == &sig) {
                return RexRowState::Idle;
            }
        }
        raw
    }

    pub(super) fn effective_session_state(&self, host_key: &str, session: &RexSessionRow) -> RexRowState {
        session
            .panes
            .iter()
            .map(|p| self.effective_pane_state(host_key, p))
            .min_by_key(|s| s.rank())
            .unwrap_or(RexRowState::Idle)
    }

    pub(super) fn effective_tab_state(&self, host_key: &str, tab: &RexTabRow) -> RexRowState {
        tab.panes
            .iter()
            .map(|p| self.effective_pane_state(host_key, p))
            .min_by_key(|s| s.rank())
            .unwrap_or(RexRowState::Idle)
    }

    pub(super) fn acknowledge_tab(&mut self, host_key: &str, tab: &RexTabRow, include_error: bool) -> bool {
        let mut changed = false;
        for pane in &tab.panes {
            if self.acknowledge_pane(host_key, pane, include_error) {
                changed = true;
            }
        }
        changed
    }

    pub(super) fn prune_for_host(&mut self, host_key: &str, list: &RexListSnapshot) -> bool {
        let mut live: HashMap<RexAckKey, String> = HashMap::new();
        for host in &list.hosts {
            for sess in &host.sessions {
                for blk in &sess.blocks {
                    if !is_terminal_block(blk) {
                        continue;
                    }
                    let key = Self::key(host_key, &host.id, &sess.session_id, &blk.block_id);
                    let sig = pane_status_signature(
                        blk.program_state.as_deref(),
                        blk.program_kind.as_deref(),
                        blk.program_detail.as_deref(),
                    );
                    live.insert(key, sig);
                }
            }
        }
        let before = self.entries.len();
        self.entries.retain(|key, saved| {
            if key.0 != host_key {
                return true;
            }
            live.get(key).is_some_and(|cur| cur == saved)
        });
        self.entries.len() != before
    }
}

/// What Rex currently shows in Icebow's main view.
#[derive(Clone, PartialEq)]
pub(in crate::screens) enum ActiveRex {
    Pane { host: Host, target: RexTarget },
    Creating { host: Host, initial_rex_host: Option<String> },
}

impl ActiveRex {
    pub(in crate::screens) fn page_key(&self) -> String {
        match self {
            Self::Pane { host, target } => {
                format!("rex:{}:{}:{}", host.key(), target.host_id, target.session_id)
            }
            Self::Creating { host, initial_rex_host } => match initial_rex_host {
                Some(id) => format!("rex-new:{}:{id}", host.key()),
                None => format!("rex-new:{}", host.key()),
            },
        }
    }

    pub(in crate::screens) fn bar_title(&self) -> BarTitle {
        match self {
            Self::Pane { target, .. } => BarTitle::rex(target.host_display().to_owned(), target.bar_pane_name()),
            Self::Creating { .. } => BarTitle::rex("Rex", "New pane"),
        }
    }

    pub(in crate::screens) fn host(&self) -> Host {
        match self {
            Self::Pane { host, .. } | Self::Creating { host, .. } => *host,
        }
    }
}

/// Reactive main-view selection, sidebar tab, filter/collapse, and OSC 7501 ack state for Rex.
#[derive(Clone, Copy)]
pub(in crate::screens) struct Open {
    active: Signal<Option<ActiveRex>>,
    sidebar_tab: Signal<SidebarTab>,
    filter: Signal<RexFilter>,
    hide_empty: Signal<bool>,
    collapsed_sessions: Signal<HashSet<(String, String, String)>>,
    prefer_blocked: Signal<Option<(Host, bool)>>,
    focus_tick: Signal<u64>,
    autofocus_allowed: Signal<bool>,
    has_focus: Signal<bool>,
    surface_focused: Signal<bool>,
    acked: Signal<AckedRexStates>,
}

impl Open {
    pub(in crate::screens) fn new() -> Self {
        Self {
            active: signal(None),
            sidebar_tab: signal(SidebarTab::Sessions),
            filter: signal(RexFilter::All),
            hide_empty: signal(false),
            collapsed_sessions: signal(HashSet::new()),
            prefer_blocked: signal(None),
            focus_tick: signal(0),
            autofocus_allowed: signal(true),
            has_focus: signal(false),
            surface_focused: signal(false),
            acked: signal(AckedRexStates::default()),
        }
    }

    pub(in crate::screens) fn filter(self) -> RexFilter {
        self.filter.get()
    }

    pub(in crate::screens) fn set_filter(self, filter: RexFilter) {
        if self.filter.get_untracked() != filter {
            self.filter.set(filter);
        }
    }

    pub(in crate::screens) fn hide_empty(self) -> bool {
        self.hide_empty.get()
    }

    pub(in crate::screens) fn toggle_hide_empty(self) {
        self.hide_empty.update(|v| *v = !*v);
    }

    pub(in crate::screens) fn is_session_collapsed(self, host: Host, host_id: &str, session_id: &str) -> bool {
        let key = (host.key().to_string(), host_id.to_owned(), session_id.to_owned());
        self.collapsed_sessions.with(|set| set.contains(&key))
    }

    pub(in crate::screens) fn set_session_collapsed(
        self,
        host: Host,
        host_id: String,
        session_id: String,
        collapsed: bool,
    ) {
        let key = (host.key().to_string(), host_id, session_id);
        self.collapsed_sessions.update(|set| {
            if collapsed {
                set.insert(key);
            } else {
                set.remove(&key);
            }
        });
    }

    pub(in crate::screens) fn toggle_session_collapsed(self, host: Host, host_id: String, session_id: String) {
        let key = (host.key().to_string(), host_id, session_id);
        self.collapsed_sessions.update(|set| {
            if !set.remove(&key) {
                set.insert(key);
            }
        });
    }

    pub(in crate::screens) fn sidebar_tab(self) -> SidebarTab {
        self.sidebar_tab.get()
    }

    pub(in crate::screens) fn set_sidebar_tab(self, tab: SidebarTab) {
        if self.sidebar_tab.get_untracked() != tab {
            self.sidebar_tab.set(tab);
        }
    }

    pub(in crate::screens) fn toggle_sidebar_tab(self) -> SidebarTab {
        let next = match self.sidebar_tab.get_untracked() {
            SidebarTab::Sessions => SidebarTab::Rex,
            SidebarTab::Rex => SidebarTab::Sessions,
        };
        self.sidebar_tab.set(next);
        next
    }

    pub(super) fn mark_focused(self, focused: bool) {
        if self.has_focus.get_untracked() != focused {
            self.has_focus.set(focused);
        }
    }

    pub(super) fn is_focused(self) -> bool {
        self.has_focus.get_untracked()
    }

    pub(super) fn set_surface_focused(self, focused: bool) {
        if self.surface_focused.get_untracked() != focused {
            self.surface_focused.set(focused);
        }
    }

    pub(super) fn is_surface_focused(self) -> bool {
        self.surface_focused.get()
    }

    pub(in crate::screens) fn effective_session_state(self, host: Host, session: &RexSessionRow) -> RexRowState {
        let host_key = host.key();
        self.acked.with(|acked| acked.effective_session_state(host_key.as_ref(), session))
    }

    pub(in crate::screens) fn effective_tab_state(self, host: Host, tab: &RexTabRow) -> RexRowState {
        let host_key = host.key();
        self.acked.with(|acked| acked.effective_tab_state(host_key.as_ref(), tab))
    }

    pub(in crate::screens) fn acknowledge_session(self, host: Host, session: &RexSessionRow, include_error: bool) {
        let host_key = host.key();
        self.acked.update(|acked| {
            acked.acknowledge_session(host_key.as_ref(), session, include_error);
        });
    }

    pub(in crate::screens) fn acknowledge_tab(self, host: Host, tab: &RexTabRow, include_error: bool) {
        let host_key = host.key();
        self.acked.update(|acked| {
            acked.acknowledge_tab(host_key.as_ref(), tab, include_error);
        });
    }

    pub(in crate::screens) fn acknowledge_active(self) -> bool {
        let Some((host, target)) = untracked(|| self.picked()) else { return false };
        let session = host.rex_list().with_untracked(|list| {
            let list = list.as_ref()?;
            group_sessions(list).into_iter().find(|s| s.host_id == target.host_id && s.session_id == target.session_id)
        });
        let Some(session) = session else { return false };
        let host_key = host.key();
        let mut changed = false;
        self.acked.update(|acked| {
            changed = acked.acknowledge_session(host_key.as_ref(), &session, true);
        });
        changed
    }

    pub(in crate::screens) fn focus_tick(self) -> u64 {
        self.focus_tick.get()
    }

    pub(super) fn autofocus_allowed(self) -> bool {
        self.autofocus_allowed.get()
    }

    pub(super) fn autofocus_allowed_untracked(self) -> bool {
        self.autofocus_allowed.get_untracked()
    }

    pub(in crate::screens) fn refocus(self) {
        self.autofocus_allowed.set(true);
        self.focus_tick.update(|tick| *tick += 1);
    }

    pub(in crate::screens) fn is_active(self) -> bool {
        self.active.with(Option::is_some)
    }

    pub(in crate::screens) fn active(self) -> Option<ActiveRex> {
        self.active.get()
    }

    pub(in crate::screens) fn picked(self) -> Option<(Host, RexTarget)> {
        self.active.with(|cur| match cur {
            Some(ActiveRex::Pane { host, target }) => Some((*host, target.clone())),
            _ => None,
        })
    }

    /// Whether the currently open Rex pane has a preceding (left) pane in its session.
    /// Used on phone `nav_stack` pages to disable swipe-back while a left pane exists so
    /// swiping rightward switches to that pane instead of popping back to the list.
    pub(in crate::screens) fn has_prev_pane(self) -> bool {
        let Some((host, target)) = self.picked() else {
            return false;
        };
        host.rex_list().with(|list| {
            let Some(list) = list.as_ref() else {
                return false;
            };
            let panes = session_panes(list, &target.host_id, &target.host_label, &target.session_id);
            panes.iter().position(|p| p.target.block_id == target.block_id).is_some_and(|idx| idx > 0)
        })
    }

    #[cfg(test)]
    pub(in crate::screens) fn is_creating(self) -> bool {
        self.active.with(|cur| matches!(cur, Some(ActiveRex::Creating { .. })))
    }

    pub(in crate::screens) fn is_session_picked(self, host: Host, host_id: &str, session_id: &str) -> bool {
        self.active.with(|cur| match cur {
            Some(ActiveRex::Pane { host: h, target: t }) => {
                *h == host && t.host_id == host_id && t.session_id == session_id
            }
            _ => false,
        })
    }

    pub(in crate::screens) fn is_tab_picked(self, host: Host, tab: &RexTabRow) -> bool {
        self.active.with(|cur| match cur {
            Some(ActiveRex::Pane { host: h, target: t }) => {
                *h == host
                    && tab.panes.iter().any(|p| {
                        p.target.host_id == t.host_id
                            && p.target.session_id == t.session_id
                            && p.target.block_id == t.block_id
                    })
            }
            _ => false,
        })
    }

    pub(in crate::screens) fn pick_tab(self, desk: Desk, host: Host, tab: &RexTabRow) {
        self.acknowledge_tab(host, tab, false);
        if let Some((cur_host, cur_target)) = untracked(|| self.picked())
            && cur_host == host
            && let Some(existing) = tab.panes.iter().find(|p| {
                p.target.host_id == cur_target.host_id
                    && p.target.session_id == cur_target.session_id
                    && p.target.block_id == cur_target.block_id
            })
        {
            self.pick(desk, host, existing.target.clone());
            return;
        }
        if let Some(primary) = tab.primary_pane() {
            self.pick(desk, host, primary.target.clone());
        }
    }

    pub(in crate::screens) fn close_tab(self, desk: Desk, host: Host, tab: &RexTabRow) {
        let Some(first) = tab.panes.first() else { return };
        if untracked(|| self.is_tab_picked(host, tab)) {
            let next = host.rex_list().with_untracked(|list| {
                let list = list.as_ref()?;
                let windows =
                    session_windows(list, &first.target.host_id, &first.target.host_label, &first.target.session_id);
                fallback_after_window_close(&windows, &tab.window_id)
            });
            if let Some(next_target) = next {
                self.focus_pane(desk, host, next_target);
            } else {
                self.close();
            }
        }
        if tab.server_window && tab.panes.len() > 1 {
            host.rex_close_window(first.target.host_id.clone(), first.target.session_id.clone(), tab.window_id.clone());
        } else {
            host.rex_close_pane(
                first.target.host_id.clone(),
                first.target.session_id.clone(),
                first.target.block_id.clone(),
            );
        }
    }

    /// Hands off the currently active Rex pane into a new Icebow session.
    pub(in crate::screens) fn continue_active_in_icebow(self, desk: Desk) -> bool {
        let Some((host, target)) = untracked(|| self.picked()) else { return false };
        let key = target.key();
        let snap = host.rex_cache().with_untracked(|c| {
            c.panes.get(&key).cloned().or_else(|| {
                c.pane.clone().filter(|p| {
                    (p.host_id == target.host_id || p.host.eq_ignore_ascii_case(&target.host_label))
                        && p.session_id == target.session_id
                        && p.block_id == target.block_id
                })
            })
        });
        continue_in_icebow(desk, host, self, &target, snap.as_ref());
        true
    }

    /// Closes the currently active Rex pane and focuses the next sibling tab if one exists.
    pub(in crate::screens) fn close_active_pane(self, desk: Desk) -> bool {
        let Some((host, target)) = untracked(|| self.picked()) else { return false };
        let next = host.rex_list().with_untracked(|list| {
            let list = list.as_ref()?;
            let windows = session_windows(list, &target.host_id, &target.host_label, &target.session_id);
            fallback_after_pane_close(&windows, &target.block_id)
        });
        if let Some(next_target) = next {
            self.focus_pane(desk, host, next_target);
        } else {
            self.close();
        }
        host.rex_close_pane(target.host_id, target.session_id, target.block_id);
        true
    }

    pub(in crate::screens) fn pick_session(self, desk: Desk, host: Host, session: &RexSessionRow) {
        // Opening a finished Rex session acknowledges its unread `done` state back to `Idle`
        // (while leaving `error` visible until explicitly acknowledged or cleared).
        self.acknowledge_session(host, session, false);
        if let Some((cur_host, cur_target)) = untracked(|| self.picked())
            && cur_host == host
            && cur_target.host_id == session.host_id
            && cur_target.session_id == session.session_id
            && let Some(existing) = session.panes.iter().find(|p| p.target.block_id == cur_target.block_id)
        {
            self.pick(desk, host, existing.target.clone());
            return;
        }
        if let Some(primary) = session.primary_pane() {
            self.pick(desk, host, primary.target.clone());
        }
    }

    pub(in crate::screens) fn bar_title(self) -> Option<BarTitle> {
        self.active.with(|cur| cur.as_ref().map(ActiveRex::bar_title))
    }

    /// Title for the desktop window bar: omits the `· pane` suffix when 2+ window tabs are open
    /// because the inline top-bar window tabs sit directly beside the session name.
    pub(in crate::screens) fn desktop_bar_title(self) -> Option<BarTitle> {
        let cur = self.active.get()?;
        match cur {
            ActiveRex::Pane { host, target } => {
                let multi_windows = host.rex_list().with(|list| {
                    list.as_ref().is_some_and(|list| {
                        session_windows(list, &target.host_id, &target.host_label, &target.session_id).len() > 1
                    })
                });
                let text = if multi_windows { target.session_display().to_owned() } else { target.bar_pane_name() };
                Some(BarTitle::rex(target.host_display().to_owned(), text))
            }
            ActiveRex::Creating { .. } => Some(BarTitle::rex("Rex", "New pane")),
        }
    }

    fn visible_blocks_for(host: Host, target: &RexTarget) -> Vec<String> {
        host.rex_list().with_untracked(|list| {
            let Some(list) = list.as_ref() else {
                return vec![target.block_id.clone()];
            };
            watched_blocks_for_list(list, target, is_desktop(), crate::ui::panes())
        })
    }

    pub(in crate::screens) fn pick(self, desk: Desk, host: Host, target: RexTarget) {
        self.pick_with_focus(desk, host, target, true);
    }

    fn pick_with_focus(self, desk: Desk, host: Host, target: RexTarget, focus_keyboard: bool) {
        let host_id = target.host_id.clone();
        let session_id = target.session_id.clone();
        let block_id = target.block_id.clone();
        let blocks = Self::visible_blocks_for(host, &target);
        batch(|| {
            desk.set_glancing(false);
            for other in desk.hosts() {
                other.close_session();
            }
            self.prefer_blocked.set(None);
            self.sidebar_tab.set(SidebarTab::Rex);
            self.active.set(Some(ActiveRex::Pane { host, target }));
            self.mark_focused(true);
            self.autofocus_allowed.set(focus_keyboard);
            if focus_keyboard {
                self.refocus();
            }
        });
        host.rex_watch_window(Some((host_id, session_id, block_id, blocks, Some(DEFAULT_READ_LINES))));
    }

    /// Picks a pane inside the active Rex session and notifies the Rex server (`session.focus_block`)
    /// so focus stays mirrored across Icebow and native Rex clients.
    pub(super) fn focus_pane(self, desk: Desk, host: Host, target: RexTarget) {
        self.switch_pane(desk, host, target, true);
    }

    /// Switches panes/windows inside the active Rex session while preserving the caller's
    /// keyboard focus/dismiss state (so mobile swipes neither drop an open keyboard nor pop up
    /// a dismissed one).
    pub(super) fn switch_pane(self, desk: Desk, host: Host, target: RexTarget, keep_focus: bool) {
        let host_id = target.host_id.clone();
        let session_id = target.session_id.clone();
        let block_id = target.block_id.clone();
        self.pick_with_focus(desk, host, target, keep_focus);
        host.rex_focus_pane(host_id, session_id, block_id);
    }

    /// Creates a new window (`Cmd+T` / `+`) or directional split (`Cmd+D` / `Cmd+Shift+D`) from
    /// the active Rex pane, inheriting its working directory.
    pub(in crate::screens) fn add_pane(self, mode: RexAddMode) -> bool {
        let Some((host, target)) = untracked(|| self.picked()) else {
            return false;
        };
        let cwd = host
            .rex_cache()
            .with_untracked(|c| {
                let key = target.key();
                c.panes
                    .get(&key)
                    .or(c.pane.as_ref())
                    .and_then(|s| s.pwd.as_deref().map(clean_rex_pwd).filter(|p| !p.is_empty()))
            })
            .or_else(|| {
                host.rex_list().with_untracked(|list| {
                    list.as_ref().and_then(|list| {
                        session_panes(list, &target.host_id, &target.host_label, &target.session_id)
                            .into_iter()
                            .find(|p| p.target.block_id == target.block_id)
                            .and_then(|p| p.pwd)
                    })
                })
            });
        host.rex_add_pane(target.host_id, target.session_id, Some(target.block_id), cwd, mode);
        true
    }

    /// Toggles zoom (`Cmd+Shift+Enter`) on the focused split pane in the active Rex window.
    pub(in crate::screens) fn toggle_zoom(self) -> bool {
        let Some((host, target)) = untracked(|| self.picked()) else {
            return false;
        };
        let can_zoom = host.rex_list().with_untracked(|list| {
            let Some(list) = list.as_ref() else {
                return false;
            };
            session_windows(list, &target.host_id, &target.host_label, &target.session_id)
                .into_iter()
                .find(|w| w.contains_block(&target.block_id))
                .is_some_and(|w| w.panes.len() > 1 || w.zoomed_block_id.is_some())
        });
        if !can_zoom {
            return false;
        }
        host.rex_zoom_pane(target.host_id, target.session_id, target.block_id, None);
        true
    }

    /// Switches to the next or previous Rex window tab (`Ctrl+PageDown` / `Ctrl+PageUp`).
    pub(super) fn step_window(self, desk: Desk, delta: isize) -> bool {
        let Some((host, target)) = untracked(|| self.picked()) else {
            return false;
        };
        let next = host.rex_list().with_untracked(|list| {
            let list = list.as_ref()?;
            let windows = session_windows(list, &target.host_id, &target.host_label, &target.session_id);
            if windows.len() < 2 {
                return None;
            }
            let cur_idx = windows.iter().position(|w| w.contains_block(&target.block_id)).unwrap_or(0);
            let next_idx = (cur_idx as isize + delta).rem_euclid(windows.len() as isize) as usize;
            windows.get(next_idx)?.primary_pane().map(|p| p.target.clone())
        });
        if let Some(next_target) = next {
            self.focus_pane(desk, host, next_target);
            true
        } else {
            false
        }
    }

    /// Moves keyboard focus to the nearest split pane in `dir` (`Ctrl+Shift+Arrow`).
    pub(super) fn focus_direction(self, desk: Desk, dir: FocusDir) -> bool {
        let Some((host, target)) = untracked(|| self.picked()) else {
            return false;
        };
        let next = host.rex_list().with_untracked(|list| {
            let list = list.as_ref()?;
            let windows = session_windows(list, &target.host_id, &target.host_label, &target.session_id);
            let win = windows.into_iter().find(|w| w.contains_block(&target.block_id))?;
            if win.panes.len() < 2 || win.zoomed_block_id.is_some() {
                return None;
            }
            let (slots, _) = compute_window_slots(&win, &target.block_id);
            neighbor_in_direction(&slots, &target.block_id, dir)
        });
        if let Some(next_target) = next {
            self.focus_pane(desk, host, next_target);
            true
        } else {
            false
        }
    }

    /// Returns whether Rex currently owns terminal shortcuts (`Cmd+T`, `Cmd+D`, `Cmd+Shift+D`,
    /// `Cmd+Shift+Enter`, `Ctrl+PageUp/Down`, `Ctrl+Shift+Arrows`).
    pub(in crate::screens) fn owns_terminal_shortcuts(self, desk: Desk) -> bool {
        untracked(|| {
            if self.picked().is_none() || desk.glancing() || desk.stage().is_full() {
                return false;
            }
            if !desk.stage().is_surface_visible(&SurfaceId::terminal()) {
                return true;
            }
            self.is_focused()
        })
    }

    /// Returns whether a live Rex pane currently holds keyboard focus and should capture `Cmd+W`
    /// to close that pane rather than letting `Cmd+W` close the focused OS window.
    pub(in crate::screens) fn owns_close_shortcut(self, desk: Desk) -> bool {
        self.picked().is_some() && !desk.glancing() && !desk.stage().is_full() && self.is_surface_focused()
    }

    pub(in crate::screens) fn start_creating(self, desk: Desk, host: Host) {
        self.start_creating_for(desk, host, None);
    }

    pub(in crate::screens) fn start_creating_for(self, desk: Desk, host: Host, initial_rex_host: Option<String>) {
        host.rex_cache().update(|r| r.start_error = None);
        if !is_desktop() {
            dismiss_keyboard();
        }
        batch(|| {
            desk.set_glancing(false);
            for other in desk.hosts() {
                other.close_session();
            }
            self.prefer_blocked.set(None);
            self.sidebar_tab.set(SidebarTab::Rex);
            self.active.set(Some(ActiveRex::Creating { host, initial_rex_host }));
        });
        if host.rex_list().with_untracked(Option::is_none) && !host.rex_cache().with_untracked(|r| r.list_loading) {
            self.sidebar_tab.set(SidebarTab::Rex);
            host.rex_refresh_list(None);
        }
    }

    pub(in crate::screens) fn refresh_active(self) {
        let Some(cur) = self.active.get_untracked() else { return };
        match cur {
            ActiveRex::Pane { host, target } => {
                self.sidebar_tab.set(SidebarTab::Rex);
                host.rex_refresh_list(None);
                host.rex_refresh_stream(target.host_id, target.session_id, target.block_id, Some(DEFAULT_READ_LINES));
            }
            ActiveRex::Creating { host, .. } => {
                self.sidebar_tab.set(SidebarTab::Rex);
                host.rex_refresh_list(None);
            }
        }
    }

    pub(in crate::screens) fn close(self) {
        batch(|| {
            self.active.set(None);
            self.prefer_blocked.set(None);
            self.surface_focused.set(false);
        });
    }

    fn open_default(self, desk: Desk, host: Host, jump_to_blocked: bool) {
        let cached = untracked(|| {
            host.rex_list().with_untracked(|list| {
                let list = list.as_ref()?;
                let rows = flatten_panes_for_host(host, list, true);
                Some((choose_initial_target(&rows, jump_to_blocked, true), !list.hosts.is_empty()))
            })
        });
        self.sidebar_tab.set(SidebarTab::Rex);
        host.rex_refresh_list(None);
        match cached {
            Some((Some(target), _)) => self.pick(desk, host, target),
            Some((None, true)) => self.start_creating(desk, host),
            _ => {
                self.prefer_blocked.set(Some((host, jump_to_blocked)));
            }
        }
    }

    fn sync(self, desk: Desk) {
        // 1. Opening any Icebow session clears the active Rex view and brings the sidebar to Sessions.
        let shown_session = computed(move || {
            let host = desk.current();
            host.shown_page().map(|page| page.key(host))
        });
        let last_shown_session = std::cell::RefCell::new(untracked(|| shown_session.get()));
        effect(move || {
            let now = shown_session.get();
            let changed = {
                let mut prev = last_shown_session.borrow_mut();
                if *prev != now {
                    *prev = now.clone();
                    true
                } else {
                    false
                }
            };
            if changed && now.is_some() {
                untracked(|| {
                    if self.is_active() {
                        self.close();
                    }
                    self.set_sidebar_tab(SidebarTab::Sessions);
                });
            }
        });

        // 2. Keep all visible split panes in the active Rex window live-watched while shown, and
        // stop cleanly when switching/closing or when mobile enters the background (so
        // `RexStreamHub` immediately auto-fits any remaining desktop watcher to its own width).
        let watched_host: Stored<Option<Host>> = stored(None);
        effect(move || {
            let cur = self.active();
            let mobile_backgrounded = !is_desktop() && lifecycle() == Lifecycle::Background;
            let connected = cur.as_ref().is_some_and(|a| a.host().connected());
            let should_watch = connected && !mobile_backgrounded;
            let visible_blocks = match &cur {
                Some(ActiveRex::Pane { host, target }) if should_watch => host.rex_list().with(|list| {
                    list.as_ref()
                        .map(|list| watched_blocks_for_list(list, target, is_desktop(), crate::ui::panes()))
                        .unwrap_or_else(|| vec![target.block_id.clone()])
                }),
                _ => Vec::new(),
            };
            untracked(|| {
                let prev = watched_host.get();
                match cur {
                    Some(ActiveRex::Pane { host, target }) if should_watch => {
                        if let Some(old) = prev
                            && old != host
                        {
                            old.rex_watch(None);
                        }
                        let _ = watched_host.replace(Some(host));
                        host.rex_watch_window(Some((
                            target.host_id,
                            target.session_id,
                            target.block_id,
                            visible_blocks,
                            Some(DEFAULT_READ_LINES),
                        )));
                    }
                    _ => {
                        if let Some(old) = watched_host.replace(None) {
                            old.rex_watch(None);
                        }
                    }
                }
            });
        });
        cleanup(move || {
            if let Some(old) = watched_host.replace(None) {
                old.rex_watch(None);
            }
        });

        // 2b. Yield terminal shortcut ownership to Right Stage Terminal whenever Stage explicitly
        // focuses its terminal surface.
        let last_stage_focus = std::cell::Cell::new(untracked(|| desk.stage().focus_tick()));
        effect(move || {
            let tick = desk.stage().focus_tick();
            let term_visible = desk.stage().is_surface_visible(&SurfaceId::terminal());
            if last_stage_focus.replace(tick) != tick && term_visible {
                untracked(|| self.mark_focused(false));
            }
        });

        // 3. Auto-select a freshly started Rex pane as soon as `Call::RexStart` completes.
        let seen_start_seq: Stored<Option<(Host, u64)>> = stored(None);
        effect(move || {
            let cur_creating = self.active.with(|cur| match cur {
                Some(ActiveRex::Creating { host, .. }) => Some(*host),
                _ => None,
            });
            let Some(host) = cur_creating else {
                untracked(|| {
                    let _ = seen_start_seq.replace(None);
                });
                return;
            };
            let (seq, started) = host.rex_cache().with(|r| (r.start_seq, r.last_started.clone()));
            untracked(|| {
                let prev = seen_start_seq.get();
                match prev {
                    Some((prev_host, prev_seq)) if prev_host == host => {
                        if seq > prev_seq {
                            let _ = seen_start_seq.replace(Some((host, seq)));
                            if let Some(started) = started {
                                let host_id = if started.host_id.is_empty() {
                                    started.host.clone()
                                } else {
                                    started.host_id.clone()
                                };
                                let host_label = host
                                    .rex_list()
                                    .with_untracked(|list| {
                                        list.as_ref().and_then(|l| {
                                            l.hosts
                                                .iter()
                                                .find(|h| {
                                                    h.id == host_id || h.label.eq_ignore_ascii_case(&started.host)
                                                })
                                                .map(|h| rex_detail_display_label(host, h, true))
                                        })
                                    })
                                    .unwrap_or(started.host);
                                let target = RexTarget {
                                    host_id,
                                    host_label,
                                    session_id: started.session_id,
                                    session_label: started.session_label,
                                    block_id: started.block_id,
                                    block_label: started.block_label,
                                };
                                self.pick(desk, host, target);
                            }
                        }
                    }
                    _ => {
                        let _ = seen_start_seq.replace(Some((host, seq)));
                    }
                }
            });
        });

        // 3b. Auto-select a freshly added pane when `+` is pressed inside the active Rex session.
        let seen_added_seq: Stored<Option<(Host, u64)>> = stored(None);
        effect(move || {
            let cur_pane = self.active.with(|cur| match cur {
                Some(ActiveRex::Pane { host, target }) => {
                    Some((*host, target.host_id.clone(), target.session_id.clone()))
                }
                _ => None,
            });
            let Some((host, active_host_id, active_session_id)) = cur_pane else {
                untracked(|| {
                    let _ = seen_added_seq.replace(None);
                });
                return;
            };
            let (seq, added) = host.rex_cache().with(|r| (r.added_seq, r.last_added.clone()));
            untracked(|| {
                let prev = seen_added_seq.get();
                match prev {
                    Some((prev_host, prev_seq)) if prev_host == host => {
                        if seq > prev_seq {
                            let _ = seen_added_seq.replace(Some((host, seq)));
                            if let Some(added) = added
                                && added.session_id == active_session_id
                                && (added.host_id == active_host_id || added.host.eq_ignore_ascii_case(&active_host_id))
                            {
                                let host_id =
                                    if added.host_id.is_empty() { added.host.clone() } else { added.host_id.clone() };
                                let host_label = host
                                    .rex_list()
                                    .with_untracked(|list| {
                                        list.as_ref().and_then(|l| {
                                            l.hosts
                                                .iter()
                                                .find(|h| h.id == host_id || h.label.eq_ignore_ascii_case(&added.host))
                                                .map(|h| rex_detail_display_label(host, h, true))
                                        })
                                    })
                                    .unwrap_or(added.host);
                                let target = RexTarget {
                                    host_id,
                                    host_label,
                                    session_id: added.session_id,
                                    session_label: added.session_label,
                                    block_id: added.block_id,
                                    block_label: added.block_label,
                                };
                                self.pick(desk, host, target);
                            }
                        }
                    }
                    _ => {
                        let _ = seen_added_seq.replace(Some((host, seq)));
                    }
                }
            });
        });

        // 4. Resolve deferred `open_default` once the Rex list arrives.
        effect(move || {
            let Some((host, jump_to_blocked)) = self.prefer_blocked.get() else { return };
            let target_choice = host.rex_list().with(|list| {
                let list = list.as_ref()?;
                let rows = flatten_panes_for_host(host, list, false);
                Some(choose_initial_target(&rows, jump_to_blocked, true))
            });
            let Some(choice) = target_choice else { return };
            untracked(|| {
                if let Some(target) = choice {
                    self.pick(desk, host, target);
                } else {
                    self.start_creating(desk, host);
                }
            });
        });

        // 5. Keep the Rex list warm whenever any Rex host is configured so the unified sidebar
        // stays immediate without waiting for a click.
        effect(move || {
            for host in desk.hosts() {
                if host.rex_shown() {
                    let should_load = host.connected()
                        && host.rex_list().with(Option::is_none)
                        && host.rex_cache().with(|r| !r.list_loading && r.list_error.is_none());
                    if should_load {
                        untracked(|| host.rex_refresh_list(None));
                    }
                }
            }
        });

        effect(move || {
            let Some((host, target)) = self.picked() else { return };
            let exited_match =
                host.rex_cache().with(|r| r.pane_exited && r.pane_target.as_ref() == Some(&target.key()));
            if !exited_match {
                return;
            }
            let next = host.rex_list().with_untracked(|list| {
                list.as_ref().and_then(|list| {
                    let windows = session_windows(list, &target.host_id, &target.host_label, &target.session_id);
                    fallback_after_pane_close(&windows, &target.block_id).or_else(|| {
                        let panes = session_panes(list, &target.host_id, &target.host_label, &target.session_id);
                        sibling_after_close(&panes, &target.block_id)
                    })
                })
            });
            untracked(|| {
                if let Some(next) = next {
                    self.pick(desk, host, next);
                } else {
                    self.close();
                }
                self.sidebar_tab.set(SidebarTab::Rex);
                host.rex_refresh_list(None);
            });
        });

        // 6. Keep the active Rex pane's host/session/block labels in sync when renamed or resolved.
        effect(move || {
            let Some((host, cur_target)) = self.picked() else { return };
            let updated = host.rex_list().with(|list| {
                let list = list.as_ref()?;
                let h = list
                    .hosts
                    .iter()
                    .find(|h| h.id == cur_target.host_id || h.label.eq_ignore_ascii_case(&cur_target.host_label))?;
                let next_host_label = rex_detail_display_label(host, h, false);
                let s = h.sessions.iter().find(|s| s.session_id == cur_target.session_id)?;
                let b = s.blocks.iter().find(|b| b.block_id == cur_target.block_id);
                let next_sess = s.label.clone();
                let next_blk = b.map(|blk| blk.label.clone()).unwrap_or_else(|| cur_target.block_label.clone());
                if next_host_label != cur_target.host_label
                    || next_sess != cur_target.session_label
                    || next_blk != cur_target.block_label
                {
                    let mut next = cur_target.clone();
                    next.host_label = next_host_label;
                    next.session_label = next_sess;
                    next.block_label = next_blk;
                    Some(next)
                } else {
                    None
                }
            });
            if let Some(next_target) = updated {
                untracked(|| {
                    self.active.set(Some(ActiveRex::Pane { host, target: next_target }));
                });
            }
        });

        // 7. Prune acknowledged `done`/`error` entries as soon as a Rex pane changes state, so a
        // subsequent run finishing with the same OSC 7501 status wakes cleanly back into `Done`.
        effect(move || {
            if self.acked.with(|a| a.entries.is_empty()) {
                return;
            }
            let mut next = self.acked.get_untracked();
            let mut changed = false;
            for host in desk.hosts() {
                let host_key = host.key();
                host.rex_list().with(|list| {
                    if let Some(list) = list
                        && next.prune_for_host(host_key.as_ref(), list)
                    {
                        changed = true;
                    }
                });
            }
            if changed {
                untracked(|| self.acked.set(next));
            }
        });
    }
}

/// Opens a Rex pane directly in Icebow's main view, refreshing the live list and switching the
/// sidebar to the Rex tab. Falls back to the **New Rex pane** form if no panes exist yet.
pub(in crate::screens) fn open_default(desk: Desk, host: Host, open: Open, jump_to_blocked: bool) {
    open.open_default(desk, host, jump_to_blocked);
}

/// Opens a specific Rex pane directly in Icebow's main view (used from Glance tiles, Command
/// Palette, and blocked-Rex notifications).
pub(in crate::screens) fn open_target(desk: Desk, host: Host, open: Open, target: RexTarget) {
    open.pick(desk, host, target);
    host.rex_refresh_list(None);
}

pub(in crate::screens) fn close(open: Open) {
    open.close();
}

/// Registers hardware keyboard shortcuts (`Cmd+T`, `Cmd+W`, `Cmd+D`, `Cmd+Shift+D`,
/// `Cmd+Shift+Enter`, `Ctrl+PageUp/Down`, and `Ctrl+Shift+Arrows`) for Rex on desktop and
/// iPad/touch hardware keyboards when a Rex pane owns terminal focus.
pub(in crate::screens) fn bind_keys(desk: Desk, open: Open) {
    let first = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
    let dirs = [
        ("ctrl+shift+left", FocusDir::Left),
        ("ctrl+shift+right", FocusDir::Right),
        ("ctrl+shift+up", FocusDir::Up),
        ("ctrl+shift+down", FocusDir::Down),
    ];
    for (key, dir) in dirs {
        on_key_with(key, first, move |_| {
            if open.owns_terminal_shortcuts(desk) {
                open.focus_direction(desk, dir);
            }
        });
    }
    if let Some(kb) = crate::keybindings::current_keybindings() {
        use crate::keybindings::ActionId;
        kb.register_action(ActionId::TerminalNewTab, move || {
            open.owns_terminal_shortcuts(desk) && open.add_pane(RexAddMode::Window)
        });
        kb.register_action(ActionId::StageSplitTerminal, move || {
            open.owns_terminal_shortcuts(desk) && open.add_pane(RexAddMode::SplitRight)
        });
        kb.register_action(ActionId::StageSplitTerminalDown, move || {
            open.owns_terminal_shortcuts(desk) && open.add_pane(RexAddMode::SplitDown)
        });
        kb.register_action(ActionId::StageZoomTerminal, move || {
            open.owns_terminal_shortcuts(desk) && open.toggle_zoom()
        });
        kb.register_action(ActionId::TerminalNextTab, move || {
            open.owns_terminal_shortcuts(desk) && open.step_window(desk, 1)
        });
        kb.register_action(ActionId::TerminalPrevTab, move || {
            open.owns_terminal_shortcuts(desk) && open.step_window(desk, -1)
        });
        kb.register_action_when(
            ActionId::CloseFocused,
            move || open.owns_close_shortcut(desk),
            move || untracked(|| open.owns_close_shortcut(desk)) && open.close_active_pane(desk),
        );
    }
}

/// Reactive lifecycle controller mounted once on the sessions screen:
/// - hands the main view back whenever an Icebow session opens;
/// - keeps `host.rex_watch_window(...)` live while a Rex window is shown in the main view;
/// - auto-selects newly created Rex panes and deferred `open_default` targets;
/// - keeps the Rex list warm whenever any Rex host is configured.
pub(in crate::screens) fn sync(desk: Desk, open: Open) {
    open.sync(desk);
}

pub(super) fn continue_in_icebow(
    desk: Desk,
    host: Host,
    open: Open,
    target: &RexTarget,
    snapshot: Option<&RexPaneSnapshot>,
) {
    let prompt = build_handoff_prompt(target, snapshot);
    let matched_project = untracked(|| {
        let pwd = snapshot.and_then(|s| s.pwd.as_deref());
        let projects = host.projects_added();
        let written: Vec<(ProjectId, String, String)> = projects
            .into_iter()
            .map(|p| {
                let display = host.written(&p.path).to_string();
                (p.id, p.path, display)
            })
            .collect();
        match_project_for_pwd(&written, pwd)
    });
    open.close();
    batch(|| {
        desk.set_glancing(false);
        if let Some(project_id) = matched_project {
            desk.start_in(&host, &project_id);
        } else {
            host.close_session();
            desk.show(&host);
        }
    });
    desk.send(prompt);
}

/// Case-insensitive multi-token search matcher shared by the sidebar search and palette.
#[cfg(test)]
pub(super) fn matches_query(row: &RexPaneRow, query: &str) -> bool {
    let tokens: Vec<String> = query.split_whitespace().map(|t| t.to_ascii_lowercase()).collect();
    if tokens.is_empty() {
        return true;
    }
    let haystack = [
        "rex",
        row.target.host_label.as_str(),
        row.target.host_id.as_str(),
        row.target.session_label.as_str(),
        row.target.session_id.as_str(),
        row.target.block_label.as_str(),
        row.target.block_id.as_str(),
        row.title.as_deref().unwrap_or(""),
        row.pwd.as_deref().unwrap_or(""),
        row.program_state.as_deref().unwrap_or(""),
        row.program_kind.as_deref().unwrap_or(""),
        row.program_detail.as_deref().unwrap_or(""),
    ]
    .join(" ")
    .to_ascii_lowercase();
    tokens.iter().all(|tok| haystack.contains(tok.as_str()))
}

/// Case-insensitive multi-token search matcher for session-grouped sidebar rows: matches host,
/// session name, or any pane's title/label/pwd/OSC 7501 status detail.
pub(in crate::screens) fn matches_session_query(row: &RexSessionRow, query: &str) -> bool {
    let tokens: Vec<String> = query.split_whitespace().map(|t| t.to_ascii_lowercase()).collect();
    if tokens.is_empty() {
        return true;
    }
    let mut parts: Vec<&str> =
        vec!["rex", row.host_label.as_str(), row.host_id.as_str(), row.session_label.as_str(), row.session_id.as_str()];
    for pane in &row.panes {
        parts.push(pane.target.block_label.as_str());
        parts.push(pane.target.block_id.as_str());
        if let Some(t) = pane.title.as_deref() {
            parts.push(t);
        }
        if let Some(p) = pane.pwd.as_deref() {
            parts.push(p);
        }
        if let Some(s) = pane.program_state.as_deref() {
            parts.push(s);
        }
        if let Some(k) = pane.program_kind.as_deref() {
            parts.push(k);
        }
        if let Some(d) = pane.program_detail.as_deref() {
            parts.push(d);
        }
    }
    let haystack = parts.join(" ").to_ascii_lowercase();
    tokens.iter().all(|tok| haystack.contains(tok.as_str()))
}

pub(in crate::screens) fn is_blocked_state(state: Option<&str>) -> bool {
    state.is_some_and(|s| s.eq_ignore_ascii_case("blocked"))
}

fn state_sort_rank(state: Option<&str>) -> u8 {
    match state.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("blocked") => 0,
        Some("error") => 1,
        Some("working") => 2,
        Some("done") => 3,
        _ => 4,
    }
}

pub(in crate::screens) fn status_badge(
    state: &Option<String>,
    kind: &Option<String>,
) -> (Icon, Option<GitHubTone>, String) {
    let normalized = state.as_deref().map(|s| s.trim().to_ascii_lowercase());
    let clean_kind = kind.as_deref().map(str::trim).filter(|k| !k.is_empty()).map(title_case_token);
    match normalized.as_deref() {
        Some("blocked") => {
            let text = match clean_kind {
                Some(k) => format!("Blocked \u{00b7} {k}"),
                None => "Blocked".to_owned(),
            };
            (Icon::Eye, Some(GitHubTone::Warning), text)
        }
        Some("error") => (Icon::Conflict, Some(GitHubTone::Danger), "Error".to_owned()),
        Some("working") => (Icon::Arc, Some(GitHubTone::Accent), "Working".to_owned()),
        Some("done") => (Icon::Check, Some(GitHubTone::Success), "Done".to_owned()),
        Some("idle") | None => (Icon::Terminal, None, "Idle".to_owned()),
        Some(other) => (Icon::Terminal, None, title_case_token(other)),
    }
}

pub(super) fn title_case_token(raw: &str) -> String {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

pub(in crate::screens) fn flatten_panes(list: &RexListSnapshot) -> Vec<RexPaneRow> {
    flatten_panes_with(list, |h| h.label.clone())
}

fn flatten_panes_for_host(host: Host, list: &RexListSnapshot, untracked_read: bool) -> Vec<RexPaneRow> {
    flatten_panes_with(list, |h| rex_detail_display_label(host, h, untracked_read))
}

fn flatten_panes_with(list: &RexListSnapshot, label_of: impl Fn(&RexHostDetail) -> String) -> Vec<RexPaneRow> {
    let mut rows = Vec::new();
    for host in &list.hosts {
        if host.state != RexHostState::Connected {
            continue;
        }
        let host_label = label_of(host);
        for sess in &host.sessions {
            for blk in &sess.blocks {
                if !is_terminal_block(blk) {
                    continue;
                }
                rows.push(RexPaneRow {
                    target: RexTarget {
                        host_id: host.id.clone(),
                        host_label: host_label.clone(),
                        session_id: sess.session_id.clone(),
                        session_label: sess.label.clone(),
                        block_id: blk.block_id.clone(),
                        block_label: blk.label.clone(),
                    },
                    title: blk.title.clone(),
                    pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()),
                    program_state: blk.program_state.clone(),
                    program_kind: blk.program_kind.clone(),
                    program_detail: blk.program_detail.clone(),
                    process: blk.process.clone(),
                    process_ancestors: blk.process_ancestors.clone(),
                });
            }
        }
    }
    rows.sort_by(|a, b| {
        state_sort_rank(a.program_state.as_deref())
            .cmp(&state_sort_rank(b.program_state.as_deref()))
            .then_with(|| a.target.host_label.to_lowercase().cmp(&b.target.host_label.to_lowercase()))
            .then_with(|| a.target.display_name().to_lowercase().cmp(&b.target.display_name().to_lowercase()))
    });
    rows
}

/// Groups all terminal panes of connected Rex hosts by session (preserving pane order within each
/// session for stable pane tabs) and sorts sessions by highest severity state, host, and name.
pub(in crate::screens) fn group_sessions(list: &RexListSnapshot) -> Vec<RexSessionRow> {
    let mut sessions = Vec::new();
    for host in &list.hosts {
        if host.state != RexHostState::Connected {
            continue;
        }
        for sess in &host.sessions {
            let panes: Vec<RexPaneRow> = sess
                .blocks
                .iter()
                .filter(|blk| is_terminal_block(blk))
                .map(|blk| RexPaneRow {
                    target: RexTarget {
                        host_id: host.id.clone(),
                        host_label: host.label.clone(),
                        session_id: sess.session_id.clone(),
                        session_label: sess.label.clone(),
                        block_id: blk.block_id.clone(),
                        block_label: blk.label.clone(),
                    },
                    title: blk.title.clone(),
                    pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()),
                    program_state: blk.program_state.clone(),
                    program_kind: blk.program_kind.clone(),
                    program_detail: blk.program_detail.clone(),
                    process: blk.process.clone(),
                    process_ancestors: blk.process_ancestors.clone(),
                })
                .collect();
            if panes.is_empty() {
                continue;
            }
            let tabs = layout::windows_for_session(host, sess).into_iter().map(RexTabRow::from_window).collect();
            sessions.push(RexSessionRow {
                host_id: host.id.clone(),
                host_label: host.label.clone(),
                host_icon: host.icon.clone(),
                session_id: sess.session_id.clone(),
                session_label: sess.label.clone(),
                panes,
                tabs,
            });
        }
    }
    sessions.sort_by(|a, b| {
        let rank_a = a.panes.iter().map(|p| state_sort_rank(p.program_state.as_deref())).min().unwrap_or(4);
        let rank_b = b.panes.iter().map(|p| state_sort_rank(p.program_state.as_deref())).min().unwrap_or(4);
        rank_a
            .cmp(&rank_b)
            .then_with(|| a.host_display().to_lowercase().cmp(&b.host_display().to_lowercase()))
            .then_with(|| a.session_display().to_lowercase().cmp(&b.session_display().to_lowercase()))
    });
    sessions
}

#[cfg(test)]
pub(super) fn server_group_from_detail(host: &RexHostDetail) -> RexServerGroup {
    server_group_from_detail_with(host, &host.label, host.icon.clone(), host.is_local)
}

pub(super) fn server_group_from_detail_with(
    host: &RexHostDetail,
    host_label: &str,
    host_icon: Option<String>,
    is_local: bool,
) -> RexServerGroup {
    let mut sessions = Vec::new();
    for sess in &host.sessions {
        let panes: Vec<RexPaneRow> = sess
            .blocks
            .iter()
            .filter(|blk| is_terminal_block(blk))
            .map(|blk| RexPaneRow {
                target: RexTarget {
                    host_id: host.id.clone(),
                    host_label: host_label.to_owned(),
                    session_id: sess.session_id.clone(),
                    session_label: sess.label.clone(),
                    block_id: blk.block_id.clone(),
                    block_label: blk.label.clone(),
                },
                title: blk.title.clone(),
                pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()),
                program_state: blk.program_state.clone(),
                program_kind: blk.program_kind.clone(),
                program_detail: blk.program_detail.clone(),
                process: blk.process.clone(),
                process_ancestors: blk.process_ancestors.clone(),
            })
            .collect();
        let tabs = layout::windows_for_session_labeled(host, host_label, sess)
            .into_iter()
            .map(RexTabRow::from_window)
            .collect();
        sessions.push(RexSessionRow {
            host_id: host.id.clone(),
            host_label: host_label.to_owned(),
            host_icon: host_icon.clone(),
            session_id: sess.session_id.clone(),
            session_label: sess.label.clone(),
            panes,
            tabs,
        });
    }
    sessions.sort_by(|a, b| {
        let rank_a = a.panes.iter().map(|p| state_sort_rank(p.program_state.as_deref())).min().unwrap_or(5);
        let rank_b = b.panes.iter().map(|p| state_sort_rank(p.program_state.as_deref())).min().unwrap_or(5);
        rank_a.cmp(&rank_b).then_with(|| a.session_display().to_lowercase().cmp(&b.session_display().to_lowercase()))
    });
    RexServerGroup {
        host_id: host.id.clone(),
        host_label: host_label.to_owned(),
        host_icon,
        is_local,
        connected: true,
        sessions,
    }
}

fn server_group_rank(group: &RexServerGroup) -> u8 {
    group
        .sessions
        .iter()
        .flat_map(|s| s.panes.iter())
        .map(|p| state_sort_rank(p.program_state.as_deref()))
        .min()
        .unwrap_or(5)
}

pub(super) fn sort_server_groups(groups: &mut [(Host, RexServerGroup)]) {
    groups.sort_by(|(host_a, a), (host_b, b)| {
        let a_this_computer = !host_a.elsewhere() && a.is_local;
        let b_this_computer = !host_b.elsewhere() && b.is_local;
        server_group_rank(a)
            .cmp(&server_group_rank(b))
            .then_with(|| b_this_computer.cmp(&a_this_computer))
            .then_with(|| a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()))
    });
}

/// Groups connected Rex servers together with their terminal sessions (including empty `"No tabs"`
/// sessions so users can see them and add tabs directly with `+`) for the `Rex` sidebar tab,
/// preserving connected servers even when they have 0 sessions yet.
#[cfg(test)]
pub(in crate::screens) fn group_by_server(list: &RexListSnapshot) -> Vec<RexServerGroup> {
    let mut groups: Vec<RexServerGroup> =
        list.hosts.iter().filter(|host| host.state == RexHostState::Connected).map(server_group_from_detail).collect();
    groups.sort_by(|a, b| {
        server_group_rank(a)
            .cmp(&server_group_rank(b))
            .then_with(|| a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()))
    });
    groups
}

/// Returns all terminal panes belonging to one Rex session in server order (for pane tabs).
pub(super) fn session_panes(
    list: &RexListSnapshot,
    host_id: &str,
    host_label: &str,
    session_id: &str,
) -> Vec<RexPaneRow> {
    session_panes_with(list, host_id, host_label, session_id, |h| h.label.clone())
}

pub(super) fn session_panes_for_host(
    icebow_host: Host,
    list: &RexListSnapshot,
    host_id: &str,
    host_label: &str,
    session_id: &str,
) -> Vec<RexPaneRow> {
    session_panes_with(list, host_id, host_label, session_id, |h| rex_detail_display_label(icebow_host, h, false))
}

fn session_panes_with(
    list: &RexListSnapshot,
    host_id: &str,
    host_label: &str,
    session_id: &str,
    label_of: impl Fn(&RexHostDetail) -> String,
) -> Vec<RexPaneRow> {
    for host in &list.hosts {
        if host.id != host_id && !host.label.eq_ignore_ascii_case(host_label) {
            continue;
        }
        let resolved_label = label_of(host);
        if let Some(sess) = host.sessions.iter().find(|s| s.session_id == session_id) {
            return sess
                .blocks
                .iter()
                .filter(|blk| is_terminal_block(blk))
                .map(|blk| RexPaneRow {
                    target: RexTarget {
                        host_id: host.id.clone(),
                        host_label: resolved_label.clone(),
                        session_id: sess.session_id.clone(),
                        session_label: sess.label.clone(),
                        block_id: blk.block_id.clone(),
                        block_label: blk.label.clone(),
                    },
                    title: blk.title.clone(),
                    pwd: blk.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()),
                    program_state: blk.program_state.clone(),
                    program_kind: blk.program_kind.clone(),
                    program_detail: blk.program_detail.clone(),
                    process: blk.process.clone(),
                    process_ancestors: blk.process_ancestors.clone(),
                })
                .collect();
        }
    }
    Vec::new()
}

/// Returns the ordered block IDs to keep live-watched for `target`:
/// - Desktop: all panes in the active window.
/// - Touch tablet (`!desktop && tablet_panes`): all panes in the active window plus the immediate
///   previous and next windows so swiping horizontally reveals live, already-rendered panes.
/// - Touch phone (`!desktop && !tablet_panes`): the active pane plus its immediate previous and
///   next sibling panes in the session.
pub(super) fn watched_blocks_for_list(
    list: &RexListSnapshot,
    target: &RexTarget,
    desktop: bool,
    tablet_panes: bool,
) -> Vec<String> {
    let mut out = vec![target.block_id.clone()];
    let mut push_unique = |id: &str| {
        if !id.is_empty() && !out.iter().any(|existing| existing == id) {
            out.push(id.to_owned());
        }
    };
    if !desktop && !tablet_panes {
        let panes = session_panes(list, &target.host_id, &target.host_label, &target.session_id);
        if let Some(idx) = panes.iter().position(|p| p.target.block_id == target.block_id) {
            if idx > 0 {
                push_unique(&panes[idx - 1].target.block_id);
            }
            if idx + 1 < panes.len() {
                push_unique(&panes[idx + 1].target.block_id);
            }
        }
        return out;
    }

    let windows = session_windows(list, &target.host_id, &target.host_label, &target.session_id);
    if let Some(active_idx) = windows.iter().position(|w| w.contains_block(&target.block_id)) {
        for pane in &windows[active_idx].panes {
            push_unique(&pane.target.block_id);
        }
        if !desktop {
            if active_idx > 0 {
                for pane in &windows[active_idx - 1].panes {
                    push_unique(&pane.target.block_id);
                }
            }
            if active_idx + 1 < windows.len() {
                for pane in &windows[active_idx + 1].panes {
                    push_unique(&pane.target.block_id);
                }
            }
        }
    }
    out
}

pub(super) fn pane_tab_base_title(row: &RexPaneRow) -> String {
    let base = sidebar::sidebar_pane_title(row);
    if base.is_empty() { "shell".to_owned() } else { base }
}

/// Computes crisp, disambiguated tab labels for all panes in a Rex session: distinct names stay as
/// given, while identical names (like multiple `zsh ~` or `shell` panes) are numbered (`shell 1`,
/// `shell 2`, ...).
pub(super) fn disambiguate_pane_titles(panes: &[RexPaneRow]) -> Vec<String> {
    use std::collections::HashMap;
    let bases: Vec<String> = panes.iter().map(pane_tab_base_title).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for base in &bases {
        *counts.entry(base.as_str()).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    bases
        .iter()
        .map(|base| {
            if counts.get(base.as_str()).copied().unwrap_or(0) > 1 {
                let idx = seen.entry(base.as_str()).or_default();
                *idx += 1;
                format!("{base} {idx}")
            } else {
                base.clone()
            }
        })
        .collect()
}

pub(super) fn is_terminal_block(blk: &RexBlockInfo) -> bool {
    blk.creator_name.is_empty() || blk.creator_name == "com.superlogical.terminal"
}

pub(super) fn choose_initial_target(
    rows: &[RexPaneRow],
    jump_to_blocked: bool,
    side_by_side: bool,
) -> Option<RexTarget> {
    if let Some(blocked) = rows.iter().find(|r| r.is_blocked())
        && (jump_to_blocked || side_by_side)
    {
        return Some(blocked.target.clone());
    }
    if side_by_side { rows.first().map(|r| r.target.clone()) } else { None }
}

pub(in crate::screens) fn pane_title(row: &RexPaneRow) -> String {
    let base = row.target.display_name();
    if !base.is_empty() {
        return base;
    }
    row.title.clone().unwrap_or_else(|| row.target.block_id.clone())
}

pub(in crate::screens) fn pane_subtitle(row: &RexPaneRow, multi_host: bool) -> String {
    let mut parts = Vec::new();
    if multi_host && !row.target.host_label.is_empty() {
        parts.push(row.target.host_label.clone());
    }
    if let Some(detail) = row.program_detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(detail.to_owned());
    } else if let Some(pwd) = row.pwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(pwd.to_owned());
    } else if let Some(title) = row.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(title.to_owned());
    }
    parts.join(" \u{00b7} ")
}

/// Builds the initial Icebow session prompt when handing off a Rex terminal pane via
/// **Continue in Icebow**, carrying all pane metadata, OSC 7501 status, and recent output.
pub(super) fn build_handoff_prompt(target: &RexTarget, snapshot: Option<&RexPaneSnapshot>) -> String {
    let host_name = if target.host_label.is_empty() { &target.host_id } else { &target.host_label };
    let mut out = format!("Continue work from Rex pane `{}` on {host_name}.\n\n", target.display_name());
    out.push_str(&format!("- Host: `{host_name}` (`{}`)\n", target.host_id));
    if target.session_label.is_empty() || target.session_label == target.session_id {
        out.push_str(&format!("- Session: `{}`\n", target.session_id));
    } else {
        out.push_str(&format!("- Session: `{}` (`{}`)\n", target.session_label, target.session_id));
    }
    if target.block_label.is_empty() || target.block_label == target.block_id {
        out.push_str(&format!("- Block: `{}`\n", target.block_id));
    } else {
        out.push_str(&format!("- Block: `{}` (`{}`)\n", target.block_label, target.block_id));
    }
    if let Some(snap) = snapshot {
        if let Some(pwd) = snap.pwd.as_deref().map(clean_rex_pwd).filter(|s| !s.is_empty()) {
            out.push_str(&format!("- Working directory: `{pwd}`\n"));
        }
        if let Some(state) = snap.program_state.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let mut status_line = state.to_owned();
            if let Some(kind) = snap.program_kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                status_line.push_str(&format!(" ({kind})"));
            }
            if let Some(detail) = snap.program_detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                status_line.push_str(&format!(": {detail}"));
            }
            out.push_str(&format!("- OSC 7501 status: {status_line}\n"));
        }
        let trimmed = snap.output.trim_end();
        if !trimmed.is_empty() {
            let lines: Vec<&str> = trimmed.lines().collect();
            let tail = if lines.len() <= HANDOFF_TAIL_LINES {
                trimmed.to_owned()
            } else {
                lines[lines.len() - HANDOFF_TAIL_LINES..].join("\n")
            };
            out.push_str("\nRecent terminal output:\n```\n");
            out.push_str(&tail);
            out.push_str("\n```\n");
        }
    }
    let tool_host = if target.host_id.is_empty() { host_name } else { &target.host_id };
    out.push_str(&format!(
        "\n(You can inspect or reply back to that Rex pane with `read_rex` or `message_rex` using host=\"{tool_host}\", session=\"{}\", block=\"{}\".)",
        target.session_id, target.block_id
    ));
    out
}

/// Finds the most specific registered Icebow project whose path matches or contains a Rex pane's `pwd`.
pub(super) fn match_project_for_pwd(projects: &[(ProjectId, String, String)], pwd: Option<&str>) -> Option<ProjectId> {
    let cleaned = clean_rex_pwd(pwd?);
    let raw_pwd = cleaned.trim().trim_end_matches('/');
    if raw_pwd.is_empty() {
        return None;
    }
    let mut best: Option<(usize, ProjectId)> = None;
    for (id, abs, written) in projects {
        for candidate in [abs.trim_end_matches('/'), written.trim_end_matches('/')] {
            if candidate.is_empty() {
                continue;
            }
            let matches = raw_pwd == candidate
                || (raw_pwd.len() > candidate.len()
                    && raw_pwd.starts_with(candidate)
                    && raw_pwd.as_bytes()[candidate.len()] == b'/');
            if matches && best.as_ref().is_none_or(|(len, _)| candidate.len() > *len) {
                best = Some((candidate.len(), id.clone()));
            }
        }
    }
    best.map(|(_, id)| id)
}

fn sibling_after_close(panes: &[RexPaneRow], block: &str) -> Option<RexTarget> {
    // The live list may already have removed the exited block.
    let next = match panes.iter().position(|p| p.target.block_id == block) {
        Some(0) => panes.get(1),
        Some(i) => panes.get(i - 1),
        None => panes.first(),
    };
    next.map(|p| p.target.clone())
}
