use crate::i18n::{Tr, plugin_dock_label, plugin_name, tr, tr_args, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{Call, ForgeRemote, PluginDockIcon, ProjectId, SessionId, SessionState, SessionSummary};
use nsh_base::{input, theme};
use nsh_core::{keymap::When, prelude::*};

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{ActionId, NavHandlers, NavMode, NavPriority, NavZone},
    screens::{github, panels::rex, settings},
    stage::SurfaceId,
    terminal::{Across, Start},
    ui::{
        Corner, Heard, Icon, Ink, LineField, NavFocusable, STRONG, SegmentedStyle, Type, action_tooltip, bindable,
        corner, forge_tile, held_mic, icon, ink, label, mono, overlay_presence, palette_closes, palette_opens,
        path_line, project_mark, segmented, small_icon_button,
    },
};

const EMPTY_SESSIONS_CAP: usize = 4;
const EMPTY_REPOS_CAP: usize = 4;
const EMPTY_REX_CAP: usize = 4;
const SEARCH_SESSIONS_CAP: usize = 12;
const SEARCH_REPOS_CAP: usize = 6;
const SEARCH_REX_CAP: usize = 6;
const QUICK_KEYS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    All,
    Repos,
    Commands,
}

impl Mode {
    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Repos => "repos",
            Self::Commands => "commands",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "all" => Some(Self::All),
            "repos" => Some(Self::Repos),
            "commands" => Some(Self::Commands),
            _ => None,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::All => Self::Repos,
            Self::Repos => Self::Commands,
            Self::Commands => Self::All,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::All => Self::Commands,
            Self::Repos => Self::All,
            Self::Commands => Self::Repos,
        }
    }
}

pub(crate) type Open = Signal<Option<Mode>>;

#[derive(Clone, Copy)]
pub(crate) struct Actions {
    pub desk: Desk,
    pub field: LineField,
    pub settings: settings::Open,
    pub gh: github::Open,
    pub rex: rex::Open,
    pub composing: Signal<bool>,
    pub terminal_host: Signal<Option<Host>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandId {
    NewSession,
    BrowseCloudRepos,
    ToggleTerminal,
    OpenDevPreview,
    NewTerminalTab,
    SplitTerminalRight,
    SplitTerminalDown,
    ZoomTerminalPane,
    ToggleGlance,
    OpenGitHub,
    OpenRex,
    OpenSettings,
    OpenShortcuts,
    OpenDiagnostics,
    OpenChanges,
    OpenPullRequest,
    OpenFiles,
    OpenBackground,
    TogglePin,
    ToggleMute,
    ThemeSystem,
    ThemeLight,
    ThemeDark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EntryKind {
    Project { host_idx: usize, id: ProjectId, name: String, path: String, computer: String, other_computers: usize },
    CloudRepo { host_idx: usize, remote: ForgeRemote },
    Session { host_idx: usize, id: SessionId, state: SessionState, muted: bool, pinned: bool },
    Sidecar { host_idx: usize, id: SessionId, state: SessionState, connected: bool },
    RexPane { host_idx: usize, target: rex::RexTarget, blocked: bool, working: bool },
    PluginDock { host_idx: usize, plugin: String, canvas: String },
    CreateSession(String),
    Command(CommandId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SidecarPaletteRow {
    host_idx: usize,
    id: SessionId,
    handle: String,
    agent: String,
    subtitle: String,
    state: SessionState,
    connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DockPaletteRow {
    host_idx: usize,
    plugin: String,
    plugin_name: String,
    id: String,
    label: String,
    icon: PluginDockIcon,
    canvas: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RexPaletteRow {
    host_idx: usize,
    computer: String,
    row: rex::RexPaneRow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectAlternate {
    host_idx: usize,
    id: ProjectId,
    name: String,
    path: String,
    computer: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectEntry {
    host_idx: usize,
    id: ProjectId,
    name: String,
    path: String,
    computer: String,
    alternates: Vec<ProjectAlternate>,
}

/// A session as the palette searches and shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionRow {
    host_idx: usize,
    id: SessionId,
    title: String,
    folder: Option<String>,
    computer: String,
    state: SessionState,
    archived: bool,
    pinned: bool,
    updated_ms: u64,
    muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Commands,
    Rex,
    Repos,
    CodeHosts,
    Sessions,
}

impl Section {
    fn title(self) -> SharedString {
        match self {
            Self::Commands => tr("app.screens_palette.commands"),
            Self::Rex => tr("app.screens_palette.rex_panes"),
            Self::Repos => tr("app.screens_palette.new_session_in"),
            Self::CodeHosts => tr("app.screens_palette.code_hosts"),
            Self::Sessions => tr("app.screens_palette.sessions"),
        }
    }
}

impl EntryKind {
    fn section(&self) -> Option<Section> {
        match self {
            Self::Command(_) | Self::PluginDock { .. } | Self::Sidecar { .. } => Some(Section::Commands),
            Self::RexPane { .. } => Some(Section::Rex),
            Self::Project { .. } => Some(Section::Repos),
            Self::CloudRepo { .. } => Some(Section::CodeHosts),
            Self::Session { .. } => Some(Section::Sessions),
            Self::CreateSession(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    key: String,
    title: String,
    subtitle: String,
    shortcut: &'static str,
    glyph: Icon,
    kind: EntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PaletteView {
    entries: Vec<Entry>,
    total_sessions: usize,
    total_repos: usize,
}

fn quick_shortcut(index: usize) -> &'static str {
    if cfg!(target_os = "macos") {
        match index {
            0 => "\u{2318}1",
            1 => "\u{2318}2",
            2 => "\u{2318}3",
            3 => "\u{2318}4",
            _ => "",
        }
    } else {
        match index {
            0 => "Ctrl+1",
            1 => "Ctrl+2",
            2 => "Ctrl+3",
            3 => "Ctrl+4",
            _ => "",
        }
    }
}

fn matches_query(query: &str, haystack: &[&str]) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    q.split_whitespace().all(|token| haystack.iter().any(|field| field.to_lowercase().contains(token)))
}

/// Scores how specifically `query` matches one project copy:
/// - `0`: exact or prefix match on the repo name (with any extra tokens matching the computer)
/// - `1`: substring match on the repo name (with any extra tokens matching the computer)
/// - `2`: computer-only match
/// - `3`: path fallback match
fn copy_match_tier(query: &str, name: &str, computer: &str, path: &str) -> Option<u8> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let name = name.to_lowercase();
    let computer = computer.to_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().collect();
    if tokens.iter().all(|t| name.contains(t) || computer.contains(t)) {
        let hits_name = tokens.iter().any(|t| name.contains(t));
        if hits_name && (name == q || tokens.iter().any(|t| name.starts_with(t))) {
            return Some(0);
        }
        if hits_name {
            return Some(1);
        }
        return Some(2);
    }
    let path = path.to_lowercase();
    if tokens.iter().all(|t| name.contains(t) || computer.contains(t) || path.contains(t)) {
        return Some(3);
    }
    None
}

struct MatchedProject<'a> {
    host_idx: usize,
    id: &'a ProjectId,
    name: &'a str,
    path: &'a str,
    computer: &'a str,
    other_computers: usize,
}

fn match_project_entry<'a>(query: &str, project: &'a ProjectEntry) -> Option<(u8, MatchedProject<'a>)> {
    let primary_tier = copy_match_tier(query, &project.name, &project.computer, &project.path);
    if query.trim().is_empty() {
        return Some((
            0,
            MatchedProject {
                host_idx: project.host_idx,
                id: &project.id,
                name: &project.name,
                path: &project.path,
                computer: &project.computer,
                other_computers: project.alternates.len(),
            },
        ));
    }

    let best_alt = project
        .alternates
        .iter()
        .filter_map(|alt| copy_match_tier(query, &alt.name, &alt.computer, &alt.path).map(|tier| (tier, alt)))
        .min_by_key(|(tier, _)| *tier);

    match (primary_tier, best_alt) {
        (Some(p_tier), Some((a_tier, alt))) if a_tier < p_tier => Some((
            a_tier,
            MatchedProject {
                host_idx: alt.host_idx,
                id: &alt.id,
                name: &alt.name,
                path: &alt.path,
                computer: &alt.computer,
                other_computers: 0,
            },
        )),
        (Some(p_tier), _) => Some((
            p_tier,
            MatchedProject {
                host_idx: project.host_idx,
                id: &project.id,
                name: &project.name,
                path: &project.path,
                computer: &project.computer,
                other_computers: project.alternates.len(),
            },
        )),
        (None, Some((a_tier, alt))) => Some((
            a_tier,
            MatchedProject {
                host_idx: alt.host_idx,
                id: &alt.id,
                name: &alt.name,
                path: &alt.path,
                computer: &alt.computer,
                other_computers: 0,
            },
        )),
        (None, None) => None,
    }
}

fn project_entry(project: &MatchedProject<'_>) -> Entry {
    let subtitle = if project.other_computers > 0 {
        crate::desk::merged_subtitle(project.computer, project.other_computers).to_string()
    } else if project.path.is_empty() {
        project.computer.to_owned()
    } else {
        format!("{} \u{00b7} {}", project.computer, project.path)
    };
    Entry {
        key: format!("project:{}:{}", project.host_idx, project.id.0),
        title: project.name.to_owned(),
        subtitle,
        shortcut: "",
        glyph: Icon::Folder,
        kind: EntryKind::Project {
            host_idx: project.host_idx,
            id: project.id.clone(),
            name: project.name.to_owned(),
            path: project.path.to_owned(),
            computer: project.computer.to_owned(),
            other_computers: project.other_computers,
        },
    }
}

fn session_entry(row: &SessionRow) -> Entry {
    let folder = row.folder.as_deref().map_or_else(|| tr_string("app.session_row.chat"), str::to_owned);
    let subtitle = format!("{folder} \u{00b7} {} \u{00b7} {}", row.id.0, row.computer);
    Entry {
        key: format!("session:{}:{}", row.host_idx, row.id.0),
        title: if row.title.is_empty() { row.id.0.clone() } else { row.title.clone() },
        subtitle,
        shortcut: "",
        glyph: Icon::Chat,
        kind: EntryKind::Session {
            host_idx: row.host_idx,
            id: row.id.clone(),
            state: row.state,
            muted: row.muted,
            pinned: row.pinned,
        },
    }
}

fn rex_entry(item: &RexPaletteRow) -> Entry {
    let title = rex::pane_title(&item.row);
    let (_, _, badge) = rex::status_badge(&item.row.program_state, &item.row.program_kind);
    let detail = rex::pane_subtitle(&item.row, true);
    let subtitle = if detail.is_empty() { badge } else { format!("{badge} \u{00b7} {detail}") };
    let blocked = item.row.needs_attention();
    let working = item.row.program_state.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("working"));
    Entry {
        key: format!(
            "rex:{}:{}:{}:{}",
            item.host_idx, item.row.target.host_id, item.row.target.session_id, item.row.target.block_id
        ),
        title,
        subtitle,
        shortcut: "",
        glyph: Icon::Rex,
        kind: EntryKind::RexPane { host_idx: item.host_idx, target: item.row.target.clone(), blocked, working },
    }
}

fn rex_matches_query(query: &str, item: &RexPaletteRow) -> bool {
    let title = rex::pane_title(&item.row);
    let state = item.row.program_state.as_deref().unwrap_or("idle");
    let kind = item.row.program_kind.as_deref().unwrap_or("");
    let detail = item.row.program_detail.as_deref().unwrap_or("");
    let pwd = item.row.pwd.as_deref().unwrap_or("");
    let pane_title = item.row.title.as_deref().unwrap_or("");
    matches_query(
        query,
        &[
            "rex",
            &title,
            &item.row.target.host_label,
            &item.row.target.host_id,
            &item.row.target.session_label,
            &item.row.target.session_id,
            &item.row.target.block_label,
            &item.row.target.block_id,
            state,
            kind,
            detail,
            pwd,
            pane_title,
            &item.computer,
        ],
    )
}

fn session_rank(state: SessionState, archived: bool, pinned: bool) -> u8 {
    if archived {
        return 4;
    }
    if state == SessionState::Waiting {
        return 0;
    }
    if pinned {
        return 1;
    }
    match state {
        SessionState::Running => 2,
        _ => 3,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SessionResults {
    changes: Option<String>,
    pull_request: Option<String>,
    files: Option<String>,
    background: Option<String>,
    sidecars: Vec<SidecarPaletteRow>,
}

impl SessionResults {
    fn from_session(session: &SessionSummary) -> Self {
        let changes = session.changes.as_ref().map(|c| {
            if c.files == 1 {
                tr_string("app.screens_palette.1_changed_file")
            } else {
                tr_args_string("app.screens_palette.n_changed_files", &[("n", &c.files)])
            }
        });
        let pull_request = super::github::primary_pull_request(session).map(|link| {
            if link.title.is_empty() {
                format!("PR #{}", link.number)
            } else {
                format!("#{} {}", link.number, link.title)
            }
        });
        let files = session.handed.as_ref().map(|h| {
            if h.files == 1 {
                tr_string("app.screens_palette.1_file_to_save")
            } else {
                tr_args_string("app.screens_palette.n_files_to_save", &[("n", &h.files)])
            }
        });
        let background = (!session.tasks.is_empty()).then(|| {
            let count = session.tasks.len();
            if count == 1 {
                tr_string("app.screens_palette.1_background_task")
            } else {
                tr_args_string("app.screens_palette.count_background_tasks", &[("count", &count)])
            }
        });
        Self { changes, pull_request, files, background, sidecars: Vec::new() }
    }
}

fn sidecar_entry(item: &SidecarPaletteRow) -> Entry {
    Entry {
        key: format!("sidecar:{}:{}", item.host_idx, item.id.0),
        title: tr_args_string("app.screens_palette.open_name", &[("name", &item.handle)]),
        subtitle: tr_args_string("app.screens_palette.sidecar_name", &[("name", &item.subtitle)]),
        shortcut: "",
        glyph: if item.agent.is_empty() { Icon::At } else { Icon::of_agent(&item.agent) },
        kind: EntryKind::Sidecar {
            host_idx: item.host_idx,
            id: item.id.clone(),
            state: item.state,
            connected: item.connected,
        },
    }
}

fn sidecar_matches_query(query: &str, item: &SidecarPaletteRow) -> bool {
    let at_handle = format!("@{}", item.handle);
    matches_query(query, &[&at_handle, &item.handle, &item.agent, &item.subtitle, "sidecar"])
}

mod cloud;
mod commands;
use cloud::{CloudRepoPaletteRow, cloud_repo_entry, cloud_repo_matches, collect_cloud_repos};
use commands::{PalettePlatform, build_commands, command_action};

fn dock_entry(item: &DockPaletteRow) -> Entry {
    Entry {
        key: format!("dock:{}:{}:{}", item.host_idx, item.plugin, item.id),
        title: tr_args_string("app.screens_palette.open_name_2", &[("name", &item.label)]),
        subtitle: tr_args_string("app.screens_palette.plugin_app_name", &[("name", &item.plugin_name)]),
        shortcut: "",
        glyph: Icon::of_dock(item.icon),
        kind: EntryKind::PluginDock {
            host_idx: item.host_idx,
            plugin: item.plugin.clone(),
            canvas: item.canvas.clone(),
        },
    }
}

fn dock_matches_query(query: &str, item: &DockPaletteRow) -> bool {
    matches_query(query, &[&item.label, &item.plugin, &item.plugin_name, &item.id, "plugin", "app", "dock"])
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn build_entries(
    mode: Mode,
    query: &str,
    projects: &[ProjectEntry],
    sessions: &[SessionRow],
    rex_panes: &[RexPaletteRow],
    has_open: bool,
    open_pinned: Option<bool>,
    open_muted: bool,
    github_shown: bool,
    rex_shown: bool,
    results: &SessionResults,
    platform: PalettePlatform,
) -> PaletteView {
    build_entries_with_dock(
        mode,
        query,
        projects,
        sessions,
        rex_panes,
        &[],
        has_open,
        open_pinned,
        open_muted,
        github_shown,
        rex_shown,
        results,
        platform,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_entries_with_dock(
    mode: Mode,
    query: &str,
    projects: &[ProjectEntry],
    sessions: &[SessionRow],
    rex_panes: &[RexPaletteRow],
    dock_items: &[DockPaletteRow],
    has_open: bool,
    open_pinned: Option<bool>,
    open_muted: bool,
    github_shown: bool,
    rex_shown: bool,
    results: &SessionResults,
    platform: PalettePlatform,
) -> PaletteView {
    build_entries_with_cloud(
        mode,
        query,
        projects,
        &[],
        false,
        sessions,
        rex_panes,
        dock_items,
        has_open,
        open_pinned,
        open_muted,
        github_shown,
        rex_shown,
        results,
        platform,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_entries_with_cloud(
    mode: Mode,
    query: &str,
    projects: &[ProjectEntry],
    cloud_repos: &[CloudRepoPaletteRow],
    cloud_first: bool,
    sessions: &[SessionRow],
    rex_panes: &[RexPaletteRow],
    dock_items: &[DockPaletteRow],
    has_open: bool,
    open_pinned: Option<bool>,
    open_muted: bool,
    github_shown: bool,
    rex_shown: bool,
    results: &SessionResults,
    platform: PalettePlatform,
) -> PaletteView {
    let trimmed = query.trim();

    // Commands mode (⇧⌘P): all matching commands + enabled plugin dock apps.
    if mode == Mode::Commands {
        let mut commands: Vec<Entry> =
            build_commands(has_open, open_pinned, open_muted, github_shown, rex_shown, results, platform)
                .into_iter()
                .filter(|command| matches_query(trimmed, &[&command.title, &command.subtitle]))
                .collect();
        commands.extend(dock_items.iter().filter(|item| dock_matches_query(trimmed, item)).map(dock_entry));
        if !trimmed.is_empty() {
            commands.sort_by_key(|command| !matches_query(trimmed, &[&command.title]));
        }
        return PaletteView { entries: commands, total_sessions: 0, total_repos: 0 };
    }

    // Repos matched by name/computer (tiers 0..=2) or path fallback (tier 3), preserving recency within each tier.
    let mut matched_repos: Vec<(u8, MatchedProject<'_>)> =
        projects.iter().filter_map(|project| match_project_entry(trimmed, project)).collect();
    if !trimmed.is_empty() {
        matched_repos.sort_by_key(|(tier, _)| *tier);
    }

    // Repos mode (Tab from All): every matching repo uncapped, with ⌘1–⌘4 on top when empty,
    // alongside matching uncloned connected-forge repositories (cloud first when opened via
    // "Browse cloud repos").
    if mode == Mode::Repos {
        let local_entries: Vec<Entry> = matched_repos.iter().map(|(_, p)| project_entry(p)).collect();
        let cloud_entries: Vec<Entry> =
            cloud_repos.iter().filter(|row| cloud_repo_matches(trimmed, row)).map(cloud_repo_entry).collect();
        let mut entries = Vec::with_capacity(local_entries.len() + cloud_entries.len());
        if cloud_first {
            entries.extend(cloud_entries);
            entries.extend(local_entries);
        } else {
            entries.extend(local_entries);
            entries.extend(cloud_entries);
        }
        if trimmed.is_empty() {
            for (pos, entry) in entries.iter_mut().take(QUICK_KEYS).enumerate() {
                entry.shortcut = quick_shortcut(pos);
            }
        }
        return PaletteView { entries, total_sessions: 0, total_repos: projects.len() + cloud_repos.len() };
    }

    let total_sessions = sessions.len();
    let total_repos = projects.len();

    // Sessions (ranked: Needs you -> Pinned -> Working -> Recent -> Archived)
    let mut ranked: Vec<&SessionRow> = sessions
        .iter()
        .filter(|row| {
            let folder = row.folder.as_deref().map_or_else(|| tr_string("app.session_row.chat"), str::to_owned);
            matches_query(trimmed, &[&row.title, &row.id.0, &folder, &row.computer])
        })
        .collect();
    ranked.sort_by_key(|row| (session_rank(row.state, row.archived, row.pinned), std::cmp::Reverse(row.updated_ms)));

    let session_cap = if trimmed.is_empty() { EMPTY_SESSIONS_CAP } else { SEARCH_SESSIONS_CAP };
    let repo_cap = if trimmed.is_empty() { EMPTY_REPOS_CAP } else { SEARCH_REPOS_CAP };
    let repo_name_matched = !trimmed.is_empty() && matched_repos.iter().any(|(tier, _)| *tier <= 1);

    let mut repos: Vec<Entry> = matched_repos.iter().take(repo_cap).map(|(_, p)| project_entry(p)).collect();
    let mut cloud_entries: Vec<Entry> = if trimmed.is_empty() {
        Vec::new()
    } else {
        cloud_repos
            .iter()
            .filter(|row| cloud_repo_matches(trimmed, row))
            .take(SEARCH_REPOS_CAP)
            .map(cloud_repo_entry)
            .collect()
    };
    let mut session_entries: Vec<Entry> = ranked.into_iter().take(session_cap).map(session_entry).collect();
    let mut rex_entries: Vec<Entry> = if trimmed.is_empty() {
        rex_panes.iter().filter(|item| item.row.needs_attention()).take(EMPTY_REX_CAP).map(rex_entry).collect()
    } else {
        rex_panes.iter().filter(|item| rex_matches_query(trimmed, item)).take(SEARCH_REX_CAP).map(rex_entry).collect()
    };

    let rex_prioritized = if trimmed.is_empty() {
        !rex_entries.is_empty()
    } else {
        let lower = trimmed.to_lowercase();
        lower.split_whitespace().any(|t| t == "rex")
            || rex_entries.iter().any(|e| matches!(e.kind, EntryKind::RexPane { blocked: true, .. }))
    };

    let mut entries =
        Vec::with_capacity(rex_entries.len() + session_entries.len() + repos.len() + cloud_entries.len() + 1);
    if repo_name_matched {
        entries.append(&mut repos);
        entries.append(&mut cloud_entries);
        if rex_prioritized {
            entries.append(&mut rex_entries);
            entries.append(&mut session_entries);
        } else {
            entries.append(&mut session_entries);
            entries.append(&mut rex_entries);
        }
    } else if rex_prioritized {
        entries.append(&mut rex_entries);
        entries.append(&mut session_entries);
        entries.append(&mut repos);
        entries.append(&mut cloud_entries);
    } else {
        entries.append(&mut session_entries);
        entries.append(&mut repos);
        entries.append(&mut cloud_entries);
        entries.append(&mut rex_entries);
    }

    if trimmed.is_empty() {
        for (pos, entry) in entries.iter_mut().take(QUICK_KEYS).enumerate() {
            entry.shortcut = quick_shortcut(pos);
        }
    } else {
        // Matching open-session sidecars and enabled plugin dock apps appear before the fallback prompt.
        let matching_sidecars: Vec<Entry> =
            results.sidecars.iter().filter(|item| sidecar_matches_query(trimmed, item)).map(sidecar_entry).collect();
        entries.extend(matching_sidecars);
        let matching_dock: Vec<Entry> =
            dock_items.iter().filter(|item| dock_matches_query(trimmed, item)).map(dock_entry).collect();
        entries.extend(matching_dock);
        // Create session on the fly when user typed a query
        entries.push(Entry {
            key: format!("create:{trimmed}"),
            title: tr_args_string("app.screens_palette.start_session_trimmed", &[("trimmed", &trimmed)]),
            subtitle: tr_string("app.screens_palette.send_to_the_line_on_the_current_computer"),
            shortcut: "\u{21a9}",
            glyph: Icon::Compose,
            kind: EntryKind::CreateSession(trimmed.to_owned()),
        });
    }

    PaletteView { entries, total_sessions, total_repos }
}

/// Readies the Line for a new session, in `there`'s repo or on the current computer: Glance ends, the
/// open session closes, and the Line takes the keys.
fn fresh_line(
    desk: Desk,
    composing: Signal<bool>,
    rex_open: rex::Open,
    field: LineField,
    there: Option<(Host, &ProjectId)>,
) {
    batch(|| {
        desk.set_glancing(false);
        rex_open.close();
        if !crate::ui::panes() && !is_desktop() {
            composing.set(true);
        }
        match there {
            Some((host, project)) => desk.start_in(&host, project),
            None => desk.current().close_session(),
        }
    });
    field.focus();
}

fn run_entry(entry: &Entry, actions: Actions, hosts: &[Host]) {
    let Actions { desk, field, settings: settings_open, gh, rex: rex_open, composing, terminal_host } = actions;
    match &entry.kind {
        EntryKind::Project { host_idx, id, .. } => {
            if let Some(host) = hosts.get(*host_idx).copied() {
                fresh_line(desk, composing, rex_open, field, Some((host, id)));
            }
        }
        EntryKind::CloudRepo { host_idx, remote } => {
            if let Some(host) = hosts.get(*host_idx).copied() {
                batch(|| {
                    desk.set_glancing(false);
                    rex_open.close();
                    if !crate::ui::panes() && !is_desktop() {
                        composing.set(true);
                    }
                    desk.start_in_cloud_repo(&host, remote.clone());
                });
                field.focus();
            }
        }
        EntryKind::Session { host_idx, id, .. } => {
            if let Some(host) = hosts.get(*host_idx) {
                rex_open.close();
                desk.open_on(host, id);
            }
        }
        EntryKind::Sidecar { host_idx, id, .. } => {
            if let Some(host) = hosts.get(*host_idx).copied() {
                if !untracked(|| host.connected()) {
                    let name = untracked(|| host.computer_name());
                    let current = untracked(|| desk.current());
                    if name.is_empty() {
                        current.say(tr("app.screens_palette.computer_is_offline"));
                    } else {
                        current.say(tr_args_string("app.screens_palette.name_is_offline", &[("name", &name)]));
                    }
                    return;
                }
                rex_open.close();
                desk.open_sidecar(&host, id);
            }
        }
        EntryKind::RexPane { host_idx, target, .. } => {
            if let Some(host) = hosts.get(*host_idx).copied() {
                rex::open_target(desk, host, rex_open, target.clone());
            }
        }
        EntryKind::PluginDock { host_idx, plugin, canvas } => {
            let host = hosts.get(*host_idx).copied().unwrap_or_else(|| desk.current());
            desk.open_dock_item(&host, plugin, canvas);
        }
        EntryKind::CreateSession(prompt) => {
            batch(|| {
                desk.set_glancing(false);
                rex_open.close();
                desk.current().close_session();
            });
            desk.send(prompt.clone());
        }
        EntryKind::Command(cmd) => match cmd {
            CommandId::NewSession => fresh_line(desk, composing, rex_open, field, None),
            CommandId::BrowseCloudRepos => settings_open.set(Some(settings::CONNECTORS)),
            CommandId::ToggleTerminal => {
                if !desk.stage().toggle(SurfaceId::terminal()) && is_desktop() {
                    field.focus();
                }
            }
            CommandId::OpenDevPreview => {
                let host = desk.current();
                let session = host.open_session().map(|s| s.id);
                let url = session
                    .as_ref()
                    .and_then(|id| {
                        host.shells()
                            .dev_servers_for(id)
                            .into_iter()
                            .find(|s| s.ended.is_none())
                            .and_then(|s| s.dev_server.and_then(|d| d.preview_url()))
                    })
                    .or_else(|| desk.stage().opened_preview().map(|p| p.logical_url))
                    .unwrap_or_else(|| "http://localhost:3000".to_owned());
                if let Err(why) = desk.stage().open_preview_in_stage(host, session, &url, true, None) {
                    host.say(why);
                }
            }
            CommandId::NewTerminalTab | CommandId::SplitTerminalRight | CommandId::SplitTerminalDown => {
                let mode = match cmd {
                    CommandId::NewTerminalTab => icebow_proto::RexAddMode::Window,
                    CommandId::SplitTerminalDown => icebow_proto::RexAddMode::SplitDown,
                    _ => icebow_proto::RexAddMode::SplitRight,
                };
                if rex_open.owns_terminal_shortcuts(desk) {
                    rex_open.add_pane(mode);
                } else {
                    let host = terminal_host.get_untracked().unwrap_or_else(|| desk.current());
                    if !desk.stage().is_surface_open(&SurfaceId::terminal()) {
                        desk.stage().toggle(SurfaceId::terminal());
                    }
                    let start = if host == desk.current() { host.shell_start() } else { Start::default() };
                    match mode {
                        icebow_proto::RexAddMode::Window => host.shells().new_tab(start),
                        icebow_proto::RexAddMode::SplitRight => host.shells().split(Across::Right, start),
                        icebow_proto::RexAddMode::SplitDown => host.shells().split(Across::Down, start),
                    }
                }
            }
            CommandId::ZoomTerminalPane => {
                if rex_open.owns_terminal_shortcuts(desk) {
                    rex_open.toggle_zoom();
                } else {
                    let host = terminal_host.get_untracked().unwrap_or_else(|| desk.current());
                    host.shells().toggle_zoom_focused();
                }
            }
            CommandId::ToggleGlance => desk.set_glancing(!untracked(|| desk.glancing())),
            CommandId::OpenGitHub => github::open_default(desk.current(), gh),
            CommandId::OpenRex => {
                let host = untracked(|| {
                    desk.hosts()
                        .into_iter()
                        .find(|h| h.rex_blocked_count() > 0)
                        .or_else(|| desk.hosts().into_iter().find(|h| h.rex_shown()))
                        .unwrap_or_else(|| desk.current())
                });
                let has_blocked = untracked(|| host.rex_blocked_count() > 0);
                rex::open_default(desk, host, rex_open, has_blocked);
            }
            CommandId::OpenSettings => settings_open.set(Some(settings::first(desk))),
            CommandId::OpenShortcuts => settings_open.set(Some(settings::SHORTCUTS)),
            CommandId::OpenDiagnostics => settings_open.set(Some(settings::ABOUT)),
            CommandId::OpenChanges => {
                let host = desk.current();
                if let Some(session) = host.open_session() {
                    host.open_changes(&session.id);
                }
            }
            CommandId::OpenPullRequest => {
                let host = desk.current();
                if let Some(session) = host.open_session()
                    && let Some(link) = super::github::primary_pull_request(&session)
                {
                    github::open_link(host, gh, &link, &session);
                }
            }
            CommandId::OpenFiles => {
                let host = desk.current();
                if let Some(session) = host.open_session() {
                    host.open_files(&session.id, false);
                }
            }
            CommandId::OpenBackground => {
                let host = desk.current();
                if let Some(session) = host.open_session() {
                    host.open_background(&session.id);
                }
            }
            CommandId::TogglePin => {
                let host = desk.current();
                if let Some(session) = host.open_session()
                    && !session.archived
                    && session.role.is_none()
                {
                    host.command(Call::Pin { session: session.id, pinned: !session.pinned });
                }
            }
            CommandId::ToggleMute => {
                let host = desk.current();
                if let Some(session) = host.open_session() {
                    desk.toggle_mute(&host, &session.id);
                }
            }
            CommandId::ThemeSystem => desk.prefs().set_look(Appearance::System),
            CommandId::ThemeLight => desk.prefs().set_look(Appearance::Light),
            CommandId::ThemeDark => desk.prefs().set_look(Appearance::Dark),
        },
    }
}

/// Top-bar button that opens the Command Palette, for touch screens without the `⇧⌘P` shortcut.
pub(crate) fn button(open: Open) -> impl IntoElement {
    bindable(
        ActionId::NavPaletteCommands,
        small_icon_button(
            Icon::Command,
            action_tooltip(|| tr("app.screens_palette.command_palette"), ActionId::NavPaletteCommands),
        )
        .test_id("open-palette")
        .on_press(move || open.set(Some(Mode::Commands)))
        .nav_focus_scoped(NavZone::Session, 0, 350, false, move || {
            open.set(Some(Mode::Commands));
            true
        }),
    )
}

fn shortcut_cap(shortcut: SharedString) -> View {
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .min_w(px(26.0))
        .h(px(22.0))
        .px_1p5()
        .rounded(|| corner(Corner::Small))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().background)
        .child(mono(shortcut, Type::Micro).text_color(|| theme().muted_foreground))
}

#[allow(clippy::too_many_arguments)]
fn render_row(
    index: usize,
    entry: Entry,
    shortcut: SharedString,
    row_ref: &ElementRef,
    active: impl Fn() -> bool + Copy + 'static,
    reserve_repo_shortcut: bool,
    mobile: bool,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let base = crate::ui::pressable()
        .element_ref(row_ref)
        .test_id(&format!("palette-row-{index}"))
        .flex_row()
        .items_center()
        .gap_2p5()
        .when(mobile, |v| v.px_3().py_2().min_h(px(crate::ui::touch_target())))
        .when(!mobile, |v| v.px_2p5().py_1p5())
        .rounded(|| corner(Corner::Medium))
        .hover(|s| s.bg(|| theme().muted))
        .style_when(active, |s| s.bg(|| ink(Ink::Selection)))
        .selected(active)
        .active(|s| s.bg(|| theme().border))
        .on_press(on_press);

    if let EntryKind::CloudRepo { remote, .. } = entry.kind {
        let shortcut_view = if !shortcut.is_empty() {
            shortcut_cap(shortcut)
        } else if reserve_repo_shortcut {
            view().flex_shrink_0().w(px(26.0))
        } else {
            view()
        };
        return base
            .child(forge_tile(remote.kind))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(label(entry.title, Type::Step).number_of_lines(1).text_color(|| theme().foreground))
                    .child(
                        label(entry.subtitle, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground),
                    ),
            )
            .child(shortcut_view)
            .into_element();
    }

    if let EntryKind::Project { name, path, computer, other_computers, .. } = entry.kind {
        let mark = project_mark(&SharedString::from(name.clone()), if mobile { 22.0 } else { 20.0 });
        let spoken = if other_computers > 0 {
            tr_args(
                "app.screens_palette.new_session_in_name_computer",
                &[("name", &name), ("computer", &crate::desk::merged_subtitle(&computer, other_computers))],
            )
        } else {
            tr_args("app.screens_palette.new_session_in_name_computer", &[("name", &name), ("computer", &computer)])
        };
        if mobile {
            return base
                .accessibility_label(spoken)
                .child(mark)
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap_0p5()
                        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
                        .child(
                            label(entry.subtitle, Type::Meta)
                                .number_of_lines(1)
                                .text_color(|| theme().muted_foreground),
                        ),
                )
                .into_element();
        }
        let repo_name = label(name, Type::Step)
            .font_weight(STRONG)
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .max_w(px(164.0));
        let middle = if other_computers > 0 {
            label(crate::desk::other_computers_label(other_computers), Type::Meta)
                .number_of_lines(1)
                .text_color(|| theme().muted_foreground)
                .flex_1()
                .min_w(px(0.0))
                .into_element()
        } else if path.is_empty() {
            view().flex_1().into_element()
        } else {
            path_line(path).flex_1().min_w(px(0.0)).into_element()
        };
        let host_label = label(computer, Type::Meta)
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .max_w(px(120.0))
            .text_color(|| theme().muted_foreground);
        let trailing = if !shortcut.is_empty() {
            Some(shortcut_cap(shortcut))
        } else if reserve_repo_shortcut {
            Some(view().flex_shrink_0().min_w(px(26.0)))
        } else {
            None
        };
        return base
            .accessibility_label(spoken)
            .child(mark)
            .child(repo_name)
            .child(middle)
            .child(host_label)
            .child(trailing)
            .into_element();
    }

    let dot = match entry.kind {
        EntryKind::Session { state: SessionState::Waiting, .. }
        | EntryKind::Sidecar { state: SessionState::Waiting, connected: true, .. }
        | EntryKind::RexPane { blocked: true, .. } => Some(ink(Ink::Attention)),
        EntryKind::Session { state: SessionState::Running, .. }
        | EntryKind::Sidecar { state: SessionState::Running, connected: true, .. }
        | EntryKind::RexPane { working: true, .. } => Some(ink(Ink::Live)),
        _ => None,
    };
    let leading = match dot {
        Some(color) => view()
            .w(px(20.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(view().size(px(7.0)).rounded_full().bg(color))
            .into_element(),
        None => view()
            .w(px(20.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .text_color(|| theme().muted_foreground)
            .child(icon(entry.glyph, if mobile { 15.0 } else { 14.0 }))
            .into_element(),
    };
    let pinned_flag = matches!(entry.kind, EntryKind::Session { pinned: true, .. });
    let muted_flag = matches!(entry.kind, EntryKind::Session { muted: true, .. });
    base.child(leading)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap_0p5()
                .child(label(entry.title, Type::Step).font_weight(STRONG).number_of_lines(1))
                .child(label(entry.subtitle, Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground)),
        )
        .child(pinned_flag.then(|| view().text_color(|| theme().muted_foreground).child(icon(Icon::Pin, 12.0))))
        .child(muted_flag.then(|| view().text_color(|| theme().muted_foreground).child(icon(Icon::BellOff, 12.0))))
        .child((!mobile && !shortcut.is_empty()).then(|| shortcut_cap(shortcut)))
        .into_element()
}

fn collect_open_sidecars(
    desk: Desk,
    current: Host,
    open_session: Option<&SessionSummary>,
    host_index: &mut impl FnMut(Host) -> usize,
) -> Vec<SidecarPaletteRow> {
    let Some(session) = open_session else { return Vec::new() };
    let stage = desk.stage();
    desk.sidecars_for(current, &session.id)
        .into_iter()
        .map(|bound| {
            let connected = bound.host.connected();
            let computer = (bound.host != current).then(|| bound.host.computer_name().to_string());
            let agent =
                if bound.session.agent.is_empty() { bound.sidecar.label.clone() } else { bound.session.agent.clone() };
            let state = crate::timeline::shown_state(&bound.session);
            let viewing =
                stage.is_beside(&bound.host, &bound.session.id) && stage.is_surface_visible(&SurfaceId::session());
            let unread = desk.is_sidecar_unread(&bound.host, &bound.session.id);
            let subtitle = super::tray::sidecar_detail_line(
                &bound.sidecar.handle,
                &agent,
                bound.sidecar.access,
                state,
                connected,
                computer.as_deref(),
                viewing,
                unread,
            );
            SidecarPaletteRow {
                host_idx: host_index(bound.host),
                id: bound.session.id,
                handle: bound.sidecar.handle,
                agent,
                subtitle,
                state,
                connected,
            }
        })
        .collect()
}

/// Floating Command Palette & Quick Session Switcher overlay.
pub(crate) fn screen(open: Open, actions: Actions) -> impl IntoElement {
    let is_open = move || open.with(Option::is_some);
    let palette_open = computed(is_open);
    effect(move || {
        if palette_open.get() {
            untracked(|| {
                let options = KeyOptions { when: When::Always, ..KeyOptions::default() };
                on_key_with("escape", options, move |_| open.set(None));
                for host in actions.desk.hosts() {
                    if host.rex_shown() && !host.rex_cache().with_untracked(|r| r.list_loading) {
                        host.rex_refresh_list(None);
                    }
                }
                let current = actions.desk.current();
                if current.supports_managed_repos() && current.has_any_forge_connected() {
                    current.look_forge_repos(false);
                }
            });
        }
    });
    let last_mode = signal(Mode::Commands);
    effect(move || {
        if let Some(m) = open.get() {
            last_mode.set(m);
        }
    });
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, palette_opens, palette_closes);
    when(on_screen, move || {
        let query = signal(String::new());
        let selected = signal(0_usize);
        let cloud_first = signal(false);
        let list_scroll = element_ref();
        let row_refs: Stored<Vec<(Option<ElementRef>, ElementRef)>> = stored(Vec::new());
        let mobile = !is_desktop();
        let close = move || open.set(None);
        let dismiss = move || {
            if mobile {
                dismiss_keyboard();
            }
            open.set(None);
        };

        let mode = move || open.get().unwrap_or_else(|| last_mode.get());
        let switch_mode = move |next: Mode| {
            cloud_first.set(false);
            open.set(Some(next));
            selected.set(0);
            list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
        };

        let snapshot = computed(move || {
            let current_mode = mode();
            let q = query.get();
            if current_mode == Mode::Commands {
                let current = actions.desk.current();
                let mut hosts = vec![current];
                let mut host_index = |host: Host| {
                    hosts.iter().position(|h| *h == host).unwrap_or_else(|| {
                        hosts.push(host);
                        hosts.len() - 1
                    })
                };
                let open_session = current.open_session();
                let has_open = open_session.is_some();
                let open_pinned = open_session.as_ref().filter(|s| !s.archived && s.role.is_none()).map(|s| s.pinned);
                let open_muted = open_session.as_ref().is_some_and(|s| actions.desk.is_muted(&current, &s.id));
                let github_enabled = current.github_enabled();
                let github_shown = current.github_shown();
                let rex_shown = current.rex_shown();
                let mut results = open_session.as_ref().map(SessionResults::from_session).unwrap_or_default();
                results.sidecars = collect_open_sidecars(actions.desk, current, open_session.as_ref(), &mut host_index);
                if !github_enabled {
                    results.pull_request = None;
                }
                let dock_items: Vec<DockPaletteRow> = current
                    .settings()
                    .map(|s| {
                        s.plugins
                            .into_iter()
                            .filter(|p| p.enabled)
                            .flat_map(|p| {
                                let pname = plugin_name(&p.id, &p.name).to_string();
                                p.dock.into_iter().map(move |item| {
                                    let label = plugin_dock_label(&item.plugin, &item.id, &item.label).to_string();
                                    DockPaletteRow {
                                        host_idx: 0,
                                        plugin: item.plugin,
                                        plugin_name: pname.clone(),
                                        id: item.id,
                                        label,
                                        icon: item.icon,
                                        canvas: item.canvas,
                                    }
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let mut view = build_entries_with_dock(
                    current_mode,
                    &q,
                    &[],
                    &[],
                    &[],
                    &dock_items,
                    has_open,
                    open_pinned,
                    open_muted,
                    github_shown,
                    rex_shown,
                    &results,
                    PalettePlatform::current(),
                );
                if actions.desk.own().is_none() {
                    view.entries.retain(|e| !matches!(e.kind, EntryKind::Command(CommandId::OpenDiagnostics)));
                }
                return (view, hosts);
            }
            let recent_projects = actions.desk.merged_recent_projects();
            let mut hosts: Vec<Host> = Vec::new();
            let mut host_index = |host: Host| {
                hosts.iter().position(|h| *h == host).unwrap_or_else(|| {
                    hosts.push(host);
                    hosts.len() - 1
                })
            };
            let projects: Vec<ProjectEntry> = recent_projects
                .into_iter()
                .map(|merged| {
                    let host_idx = host_index(merged.host);
                    let alternates = merged
                        .copies
                        .into_iter()
                        .skip(1)
                        .map(|copy| {
                            let alt_idx = host_index(copy.host);
                            ProjectAlternate {
                                host_idx: alt_idx,
                                id: copy.project.id,
                                name: copy.project.name,
                                path: copy.host.written(&copy.project.path).to_string(),
                                computer: copy.host.computer_name().to_string(),
                            }
                        })
                        .collect();
                    ProjectEntry {
                        host_idx,
                        id: merged.project.id,
                        name: merged.project.name,
                        path: merged.host.written(&merged.project.path).to_string(),
                        computer: merged.host.computer_name().to_string(),
                        alternates,
                    }
                })
                .collect();
            let rows: Vec<SessionRow> = if current_mode == Mode::Repos {
                Vec::new()
            } else {
                let sidecars = actions.desk.sidecar_activity_map();
                actions
                    .desk
                    .sessions()
                    .into_iter()
                    .filter(|item| item.session.role.is_none())
                    .map(|item| {
                        let key = item.key();
                        let own_state = crate::timeline::shown_state(&item.session);
                        let state = sidecars.get(&key).map_or(own_state, |sc| sc.effective_state(own_state));
                        SessionRow {
                            host_idx: host_index(item.host),
                            muted: actions.desk.is_muted(&item.host, &item.session.id),
                            computer: item.host.computer_name().to_string(),
                            folder: item.session.projects.into_iter().next(),
                            id: item.session.id,
                            title: item.session.title,
                            state,
                            archived: item.session.archived,
                            pinned: item.session.pinned,
                            updated_ms: item.session.updated_ms,
                        }
                    })
                    .collect()
            };
            let rex_panes: Vec<RexPaletteRow> = if current_mode == Mode::Repos {
                Vec::new()
            } else {
                let mut collected = Vec::new();
                for (host, group) in rex::collect_rex_servers(actions.desk) {
                    let host_idx = host_index(host);
                    let computer = host.computer_name().to_string();
                    for session in group.sessions {
                        for row in session.panes {
                            collected.push(RexPaletteRow { host_idx, computer: computer.clone(), row });
                        }
                    }
                }
                collected.sort_by_key(|item| (!item.row.is_blocked(), !item.row.needs_attention()));
                collected
            };
            let dock_items: Vec<DockPaletteRow> = if current_mode == Mode::Repos {
                Vec::new()
            } else {
                let current = actions.desk.current();
                let host_idx = host_index(current);
                current
                    .settings()
                    .map(|s| {
                        s.plugins
                            .into_iter()
                            .filter(|p| p.enabled)
                            .flat_map(|p| {
                                let pname = plugin_name(&p.id, &p.name).to_string();
                                p.dock.into_iter().map(move |item| {
                                    let label = plugin_dock_label(&item.plugin, &item.id, &item.label).to_string();
                                    DockPaletteRow {
                                        host_idx,
                                        plugin: item.plugin,
                                        plugin_name: pname.clone(),
                                        id: item.id,
                                        label,
                                        icon: item.icon,
                                        canvas: item.canvas,
                                    }
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let open_results = if current_mode == Mode::Repos {
                SessionResults::default()
            } else {
                let current = actions.desk.current();
                let open_session = current.open_session();
                let sidecars = collect_open_sidecars(actions.desk, current, open_session.as_ref(), &mut host_index);
                SessionResults { sidecars, ..SessionResults::default() }
            };
            let cloud_repos = collect_cloud_repos(actions.desk.current(), &mut host_index);
            let view = build_entries_with_cloud(
                current_mode,
                &q,
                &projects,
                &cloud_repos,
                cloud_first.get(),
                &rows,
                &rex_panes,
                &dock_items,
                false,
                None,
                false,
                false,
                false,
                &open_results,
                PalettePlatform::current(),
            );
            (view, hosts)
        });

        cloud::install_remote_search_effect(open, query, snapshot, actions.desk);

        effect(move || {
            let len = snapshot.with(|(v, _)| v.entries.len());
            untracked(|| {
                let current = selected.get_untracked();
                if len == 0 {
                    if current != 0 {
                        selected.set(0);
                    }
                } else if current >= len {
                    selected.set(len - 1);
                }
            });
        });

        let reveal_selected = move |index: usize| {
            if index == 0 {
                list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
                return;
            }
            let target = row_refs.with(|refs| {
                let is_last = index + 1 == refs.len();
                refs.get(index).copied().map(|(header, row)| (header, row, is_last))
            });
            let Some((header, row, is_last)) = target else {
                return;
            };
            if is_last {
                list_scroll.scroll_to_end(false);
                return;
            }
            let opts = RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(false);
            if let Some(header) = header {
                header.reveal(opts);
            }
            row.reveal(opts);
        };

        let move_selection = move |delta: isize| {
            let len = snapshot.with_untracked(|(v, _)| v.entries.len());
            if len == 0 {
                return;
            }
            let next = selected.with_untracked(|i| {
                if delta > 0 {
                    if *i + 1 >= len { 0 } else { *i + 1 }
                } else if *i == 0 || *i >= len {
                    len - 1
                } else {
                    *i - 1
                }
            });
            selected.set(next);
            reveal_selected(next);
        };

        let execute = move |index: usize| {
            let (view, hosts) = snapshot.get_untracked();
            if let Some(entry) = view.entries.get(index) {
                if matches!(entry.kind, EntryKind::Command(CommandId::BrowseCloudRepos)) {
                    let current = actions.desk.current();
                    if !current.supports_managed_repos() {
                        close();
                        let device = current.computer_name();
                        let msg = if actions.desk.several() && !device.is_empty() {
                            tr_args("app.line_picker.update_icebow_on_device_cloud", &[("device", &device)])
                        } else {
                            tr("app.line_picker.update_icebow_cloud")
                        };
                        current.say(msg);
                    } else if !current.has_any_forge_connected() {
                        if mobile {
                            dismiss_keyboard();
                        }
                        close();
                        actions.settings.set(Some(settings::CONNECTORS));
                    } else {
                        cloud_first.set(true);
                        query.set(String::new());
                        open.set(Some(Mode::Repos));
                        selected.set(0);
                        list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
                        current.look_forge_repos(false);
                    }
                    return;
                }
                let keeps_keyboard = matches!(
                    entry.kind,
                    EntryKind::Project { .. } | EntryKind::CloudRepo { .. } | EntryKind::Command(CommandId::NewSession)
                );
                if mobile && !keeps_keyboard {
                    dismiss_keyboard();
                }
                close();
                run_entry(entry, actions, &hosts);
            }
        };

        if is_desktop() {
            let kb = actions.desk.keybindings();
            let (mic_press, mic_release) = held_mic(kb, move || {
                Some(Box::new(move |spoken: &str| {
                    query.set(spoken.to_owned());
                    selected.set(0);
                    list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
                }) as Heard)
            });
            kb.nav().register_nav(
                NavPriority::Overlay,
                move || palette_open.get(),
                NavHandlers {
                    up: Some(Rc::new(move || {
                        move_selection(-1);
                        true
                    })),
                    down: Some(Rc::new(move || {
                        move_selection(1);
                        true
                    })),
                    left: Some(Rc::new(move || {
                        switch_mode(untracked(mode).prev());
                        true
                    })),
                    right: Some(Rc::new(move || {
                        switch_mode(untracked(mode).next());
                        true
                    })),
                    ok: Some(Rc::new(move || {
                        if !snapshot.with_untracked(|(v, _)| v.entries.is_empty()) {
                            execute(selected.get_untracked());
                            kb.nav().set_mode(NavMode::Session);
                        }
                        true
                    })),
                    back: Some(Rc::new(move || {
                        close();
                        true
                    })),
                    mic_press: Some(mic_press),
                    mic_release: Some(mic_release),
                    ..NavHandlers::default()
                },
            );
        }

        effect(move || {
            if palette_open.get() {
                untracked(|| {
                    let nav = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
                    let steps = KeyOptions { repeat: true, ..nav };
                    on_key_with("down", steps, move |_| move_selection(1));
                    on_key_with("up", steps, move |_| move_selection(-1));
                    on_key_with("tab", nav, move |_| switch_mode(untracked(mode).next()));
                    on_key_with("shift+tab", nav, move |_| switch_mode(untracked(mode).prev()));
                    for index in 0..QUICK_KEYS {
                        on_key_with(&format!("mod+{}", index + 1), nav, move |_| {
                            if untracked(mode) != Mode::Commands {
                                execute(index);
                            }
                        });
                    }
                });
            }
        });

        let placeholder = move || -> String {
            match mode() {
                Mode::All => {
                    let has_rex = actions.desk.hosts().into_iter().any(|h| h.rex_shown());
                    if has_rex {
                        crate::i18n::tr_string("palette.placeholder.all_rex")
                    } else {
                        crate::i18n::tr_string("palette.placeholder.all")
                    }
                }
                Mode::Repos => crate::i18n::tr_string("palette.placeholder.repos"),
                Mode::Commands => crate::i18n::tr_string("palette.placeholder.commands"),
            }
        };

        let scope_bar = view().flex_shrink_0().test_id("palette-mode").child(segmented(
            "app.screens_palette.palette_scope",
            SegmentedStyle::Compact,
            vec![
                ("all", None, crate::i18n::Tr("palette.scope.all")),
                ("repos", None, crate::i18n::Tr("palette.scope.repos")),
                ("commands", None, crate::i18n::Tr("palette.scope.commands")),
            ],
            move || mode().key(),
            move |key| {
                if let Some(next) = Mode::from_key(key) {
                    switch_mode(next);
                }
            },
        ));
        let (inline_scope, stacked_scope) = if mobile {
            (
                None,
                Some(
                    view()
                        .flex_shrink_0()
                        .px_3()
                        .py_2()
                        .border_b(px(1.0))
                        .border_color(|| theme().border)
                        .items_center()
                        .child(scope_bar),
                ),
            )
        } else {
            (Some(scope_bar), None)
        };
        let mobile_close = mobile.then(|| {
            small_icon_button(Icon::Close, || tr("app.screens_palette.close_command_palette"))
                .test_id("palette-close")
                .on_press(dismiss)
        });

        let composing_ime = signal(false);
        let search_input = input()
            .flex_1()
            .min_w(px(0.0))
            .h(px(if mobile { 36.0 } else { 30.0 }))
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label(Tr("app.screens_palette.command_palette_search"))
            .submit_behavior(SubmitBehavior::Submit)
            .auto_correct(false)
            .when(mobile, |i| i.text_size(px(16.0)).return_key_type(ReturnKeyType::Go))
            .value(move || query.get())
            .placeholder(placeholder)
            .auto_focus(true)
            .test_id("palette-input")
            .on_composition_change(move |comp: &Composition| composing_ime.set(comp.composing))
            .on_change(move |next: &str| {
                query.set(next.to_owned());
                selected.set(0);
                list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
            })
            .on_submit(move |_: &str| {
                if !composing_ime.get_untracked() {
                    execute(selected.get_untracked());
                }
            })
            .on_key_press(move |key: &str| {
                if composing_ime.get_untracked() {
                    return;
                }
                if key == "Escape" {
                    dismiss();
                }
            });

        let search_bar = view()
            .flex_shrink_0()
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_3p5()
            .h(px(if mobile { 50.0 } else { 48.0 }))
            .border_b(px(1.0))
            .border_color(|| theme().border)
            .child(
                view()
                    .text_color(|| theme().muted_foreground)
                    .child(icon(Icon::Search, if mobile { 16.0 } else { 15.0 })),
            )
            .child(search_input)
            .child(inline_scope)
            .child(mobile_close);

        let list = scroll()
            .flex_shrink(1.0)
            .min_h(px(0.0))
            .when(mobile, |s| s.keyboard_taps(KeyboardTaps::Handled).keyboard_dismiss_mode(KeyboardDismissMode::OnDrag))
            .when(!mobile, |s| s.max_h(px(420.0)))
            .element_ref(&list_scroll)
            .test_id("palette-list")
            .child(dynamic(move || {
                let (palette_view, _) = snapshot.get();
                let current_mode = mode();
                let query_empty = query.with(|q| q.trim().is_empty());
                if palette_view.entries.is_empty() {
                    row_refs.replace(Vec::new());
                    let cloud_busy = actions.desk.current().forge_repos_state();
                    let empty_copy = match current_mode {
                        Mode::Commands => tr("app.screens_palette.no_matching_commands"),
                        Mode::Repos if cloud_busy.searching_remote => tr("app.line_picker.searching_code_hosts"),
                        Mode::Repos if cloud_busy.loading => tr("app.line_picker.looking_up_repositories"),
                        Mode::Repos if palette_view.total_repos == 0 => tr("app.screens_palette.no_repos_added_yet"),
                        Mode::Repos => tr("app.screens_palette.no_matching_repos"),
                        Mode::All => tr("app.screens_palette.no_matching_sessions_or_repos"),
                    };
                    return view()
                        .py_8()
                        .px_4()
                        .items_center()
                        .child(label(empty_copy, Type::Meta).text_color(|| theme().muted_foreground))
                        .into_element();
                }
                let reserve_repo_shortcut = palette_view
                    .entries
                    .iter()
                    .any(|e| matches!(e.kind, EntryKind::Project { .. }) && !e.shortcut.is_empty());
                let mut rows = Vec::with_capacity(palette_view.entries.len() + 3);
                let mut refs = Vec::with_capacity(palette_view.entries.len());
                let mut last_section: Option<Section> = None;
                for (index, entry) in palette_view.entries.into_iter().enumerate() {
                    let section = entry.kind.section();
                    let mut section_header = None;
                    if let Some(section) = section
                        && last_section != Some(section)
                    {
                        let first = index == 0;
                        let header_ref = element_ref();
                        let trailing = match section {
                            Section::Sessions
                                if current_mode == Mode::All
                                    && query_empty
                                    && palette_view.total_sessions > EMPTY_SESSIONS_CAP =>
                            {
                                Some(
                                    label(
                                        tr_args_string(
                                            "app.screens_palette.top_cap_of_n_type_to_filter",
                                            &[("cap", &EMPTY_SESSIONS_CAP), ("n", &palette_view.total_sessions)],
                                        ),
                                        Type::Micro,
                                    )
                                    .text_color(|| theme().muted_foreground.opacity(0.8))
                                    .into_element(),
                                )
                            }
                            Section::Repos if current_mode == Mode::All && query_empty => {
                                let hint = if mobile {
                                    if palette_view.total_repos > EMPTY_REPOS_CAP {
                                        tr_args_string("app.screens_palette.all_n", &[("n", &palette_view.total_repos)])
                                    } else {
                                        tr_string("app.sessions_bars.all")
                                    }
                                } else if palette_view.total_repos > EMPTY_REPOS_CAP {
                                    tr_args_string("app.screens_palette.all_n_tab", &[("n", &palette_view.total_repos)])
                                } else {
                                    "Tab".to_owned()
                                };
                                Some(
                                    crate::ui::pressable()
                                        .test_id("palette-all-repos")
                                        .accessibility_label(tr("app.screens_palette.show_all_repos"))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(|| corner(Corner::Small))
                                        .text_color(|| theme().muted_foreground)
                                        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                                        .on_press(move || switch_mode(Mode::Repos))
                                        .child(label(hint, Type::Micro))
                                        .into_element(),
                                )
                            }
                            _ => None,
                        };
                        rows.push(
                            view()
                                .element_ref(&header_ref)
                                .child((!first).then(|| {
                                    view().h(px(1.0)).mx_2p5().mt_1p5().mb_1().bg(|| theme().border.opacity(0.6))
                                }))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .px_2p5()
                                        .pt_1()
                                        .pb_1()
                                        .child(
                                            label(section.title(), Type::Micro)
                                                .font_weight(STRONG)
                                                .text_color(|| theme().muted_foreground),
                                        )
                                        .child(trailing),
                                )
                                .into_element(),
                        );
                        section_header = Some(header_ref);
                        last_section = Some(section);
                    } else if section.is_none() && index > 0 {
                        rows.push(view().h(px(1.0)).mx_2p5().my_1().bg(|| theme().border).into_element());
                    }
                    let row_ref = element_ref();
                    refs.push((section_header, row_ref));
                    let active = move || selected.get() == index;
                    let live_shortcut = match &entry.kind {
                        EntryKind::Command(cmd) => command_action(*cmd)
                            .map(|act| actions.desk.keybindings().palette_shortcut(act))
                            .unwrap_or_else(|| SharedString::from(entry.shortcut)),
                        _ => SharedString::from(entry.shortcut),
                    };
                    rows.push(render_row(
                        index,
                        entry,
                        live_shortcut,
                        &row_ref,
                        active,
                        !mobile && reserve_repo_shortcut,
                        mobile,
                        move || execute(index),
                    ));
                }
                row_refs.replace(refs);
                view().p_2().gap_0p5().child(rows).into_element()
            }));

        let footer = (!mobile).then(|| {
            view()
                .flex_shrink_0()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3p5()
                .py_2()
                .border_t(px(1.0))
                .border_color(|| theme().border)
                .bg(|| theme().muted.opacity(0.35))
                .child(
                    label(crate::i18n::Tr("palette.footer.hints"), Type::Micro).text_color(|| theme().muted_foreground),
                )
                .child(
                    label(
                        move || {
                            let kb = actions.desk.keybindings();
                            let sw = kb.palette_shortcut(ActionId::NavPaletteSessions);
                            let cmds = kb.palette_shortcut(ActionId::NavPaletteCommands);
                            let sw = if sw.is_empty() {
                                if cfg!(target_os = "macos") { "\u{2318}K" } else { "Ctrl+K" }
                            } else {
                                sw.as_ref()
                            };
                            let cmds = if cmds.is_empty() {
                                if cfg!(target_os = "macos") { "\u{21e7}\u{2318}P" } else { "Ctrl+Shift+P" }
                            } else {
                                cmds.as_ref()
                            };
                            SharedString::from(format!("{sw} Switch \u{00b7} {cmds} Commands"))
                        },
                        Type::Micro,
                    )
                    .text_color(|| theme().muted_foreground),
                )
        });

        let card = view()
            .w_full()
            .max_w(px(560.0))
            .max_h(relative(1.0))
            .overflow_hidden()
            .rounded(|| corner(Corner::Largest))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_2xl()
            .origin_top()
            .bind_motion(&card_motion)
            .test_id("command-palette")
            .child(search_bar)
            .child(stacked_scope)
            .child(list)
            .child(footer);

        let backdrop = view()
            .absolute()
            .inset_0()
            .focusable(false)
            .bg(|| ink(Ink::Scrim).opacity(0.24))
            .bind_motion(&backdrop_motion)
            .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
            .on_press(dismiss);

        // On mobile, `frame` already applies `pt_safe_area`, `px_safe_area`, `pb_safe_area`, and
        // `pb_keyboard` around `cover`, so `room` only adds the outer gutter.
        let room = view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_start()
            .when(mobile, |v| v.pt(px(10.0)).pb(px(12.0)).px(px(12.0)))
            .when(!mobile, |v| v.pt(px(72.0)).pb_4().px_4())
            .pointer_events(PointerEvents::BoxNone)
            .child(card);

        view()
            .absolute()
            .inset_0()
            .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
            .child(backdrop)
            .child(room)
    })
}

#[cfg(test)]
mod tests;
