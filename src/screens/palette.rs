use std::rc::Rc;

use icebow_proto::{Call, PluginDockIcon, ProjectId, SessionId, SessionState, SessionSummary};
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
        Corner, Icon, Ink, LineField, NavFocusable, STRONG, SegmentedStyle, Type, action_tooltip, bindable, corner,
        icon, ink, label, mono, overlay_presence, palette_closes, palette_opens, path_line, project_mark, segmented,
        small_icon_button,
    },
    voice,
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
    Project { host_idx: usize, id: ProjectId, name: String, path: String, computer: String },
    Session { host_idx: usize, id: SessionId, state: SessionState, muted: bool, pinned: bool },
    RexPane { host_idx: usize, target: rex::RexTarget, blocked: bool, working: bool },
    PluginDock { host_idx: usize, plugin: String, canvas: String },
    CreateSession(String),
    Command(CommandId),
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
struct ProjectEntry {
    host_idx: usize,
    id: ProjectId,
    name: String,
    path: String,
    computer: String,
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
    Sessions,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Commands => "Commands",
            Self::Rex => "Rex panes",
            Self::Repos => "New session in",
            Self::Sessions => "Sessions",
        }
    }
}

impl EntryKind {
    fn section(&self) -> Option<Section> {
        match self {
            Self::Command(_) | Self::PluginDock { .. } => Some(Section::Commands),
            Self::RexPane { .. } => Some(Section::Rex),
            Self::Project { .. } => Some(Section::Repos),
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

/// Scores how specifically `query` matches `project`:
/// - `0`: exact or prefix match on the repo name (with any extra tokens matching the computer)
/// - `1`: substring match on the repo name (with any extra tokens matching the computer)
/// - `2`: computer-only match
/// - `3`: path fallback match
fn project_match_tier(query: &str, project: &ProjectEntry) -> Option<u8> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let name = project.name.to_lowercase();
    let computer = project.computer.to_lowercase();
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
    let path = project.path.to_lowercase();
    if tokens.iter().all(|t| name.contains(t) || computer.contains(t) || path.contains(t)) {
        return Some(3);
    }
    None
}

fn project_entry(project: &ProjectEntry) -> Entry {
    let subtitle = if project.path.is_empty() {
        project.computer.clone()
    } else {
        format!("{} \u{00b7} {}", project.computer, project.path)
    };
    Entry {
        key: format!("project:{}:{}", project.host_idx, project.id.0),
        title: project.name.clone(),
        subtitle,
        shortcut: "",
        glyph: Icon::Folder,
        kind: EntryKind::Project {
            host_idx: project.host_idx,
            id: project.id.clone(),
            name: project.name.clone(),
            path: project.path.clone(),
            computer: project.computer.clone(),
        },
    }
}

fn session_entry(row: &SessionRow) -> Entry {
    let folder = row.folder.as_deref().unwrap_or("Chat");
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
}

impl SessionResults {
    fn from_session(session: &SessionSummary) -> Self {
        let changes = session
            .changes
            .as_ref()
            .map(|c| if c.files == 1 { "1 changed file".to_owned() } else { format!("{} changed files", c.files) });
        let pull_request = super::tray::primary_pull_request(session).map(|link| {
            if link.title.is_empty() {
                format!("PR #{}", link.number)
            } else {
                format!("#{} {}", link.number, link.title)
            }
        });
        let files = session
            .handed
            .as_ref()
            .map(|h| if h.files == 1 { "1 file to save".to_owned() } else { format!("{} files to save", h.files) });
        let background = (!session.tasks.is_empty()).then(|| {
            let count = session.tasks.len();
            if count == 1 { "1 background task".to_owned() } else { format!("{count} background tasks") }
        });
        Self { changes, pull_request, files, background }
    }
}

fn command_action(cmd: CommandId) -> Option<ActionId> {
    match cmd {
        CommandId::NewSession => Some(ActionId::SessionNew),
        CommandId::ToggleTerminal => Some(ActionId::StageToggleTerminal),
        CommandId::NewTerminalTab => Some(ActionId::TerminalNewTab),
        CommandId::SplitTerminalRight => Some(ActionId::StageSplitTerminal),
        CommandId::SplitTerminalDown => Some(ActionId::StageSplitTerminalDown),
        CommandId::ZoomTerminalPane => Some(ActionId::StageZoomTerminal),
        CommandId::ToggleGlance => Some(ActionId::NavGlance),
        CommandId::OpenGitHub => Some(ActionId::NavGitHub),
        CommandId::OpenRex => Some(ActionId::NavRex),
        CommandId::OpenSettings => Some(ActionId::NavSettings),
        CommandId::OpenChanges => Some(ActionId::SessionChanges),
        CommandId::OpenPullRequest => Some(ActionId::SessionPr),
        CommandId::OpenFiles => Some(ActionId::SessionFiles),
        CommandId::TogglePin => Some(ActionId::SessionPin),
        CommandId::ToggleMute => Some(ActionId::SessionMute),
        CommandId::OpenDevPreview
        | CommandId::OpenShortcuts
        | CommandId::OpenDiagnostics
        | CommandId::OpenBackground
        | CommandId::ThemeSystem
        | CommandId::ThemeLight
        | CommandId::ThemeDark => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PalettePlatform {
    desktop: bool,
    panes: bool,
    macos: bool,
}

impl PalettePlatform {
    fn current() -> Self {
        Self { desktop: is_desktop(), panes: crate::ui::panes(), macos: os() == nsh_core::platform::Os::MacOs }
    }

    #[cfg(test)]
    const fn desktop_default() -> Self {
        Self { desktop: true, panes: true, macos: true }
    }
}

fn build_commands(
    has_open: bool,
    open_pinned: Option<bool>,
    is_muted: bool,
    github_shown: bool,
    rex_shown: bool,
    results: &SessionResults,
    platform: PalettePlatform,
) -> Vec<Entry> {
    let cmd = |key: &str, title: &str, subtitle: &str, shortcut: &'static str, glyph: Icon, id: CommandId| Entry {
        key: format!("cmd:{key}"),
        title: title.to_owned(),
        subtitle: subtitle.to_owned(),
        shortcut,
        glyph,
        kind: EntryKind::Command(id),
    };
    let mut items = vec![
        cmd("new", "New session", "Start a fresh session in the Line", "⌘N", Icon::Compose, CommandId::NewSession),
        cmd(
            "term",
            "Toggle Terminal",
            "Show or hide the terminal surface",
            "⌘J",
            Icon::Terminal,
            CommandId::ToggleTerminal,
        ),
        cmd(
            "new-tab",
            "New Terminal Tab",
            "Open a new terminal tab or Rex window",
            "⌘T",
            Icon::Plus,
            CommandId::NewTerminalTab,
        ),
    ];
    if platform.desktop || platform.panes {
        items.extend([
            cmd(
                "split",
                "Split Terminal Right",
                "Split the focused terminal or Rex pane side by side",
                "⌘D",
                Icon::SideBySide,
                CommandId::SplitTerminalRight,
            ),
            cmd(
                "split-down",
                "Split Terminal Down",
                "Split the focused terminal or Rex pane top to bottom",
                "⌘⇧D",
                Icon::Stacked,
                CommandId::SplitTerminalDown,
            ),
            cmd(
                "zoom",
                "Zoom / Restore Terminal Pane",
                "Toggle full-tab zoom on the focused split pane",
                "⌘⇧↩",
                Icon::Expand,
                CommandId::ZoomTerminalPane,
            ),
        ]);
    }
    if platform.panes {
        items.push(cmd(
            "glance",
            "Toggle Glance",
            "Overview of active and waiting sessions",
            "⌘⇧\\",
            Icon::Glance,
            CommandId::ToggleGlance,
        ));
    }
    if github_shown {
        items.push(cmd(
            "github",
            "Open GitHub",
            "Browse pull requests and issues",
            "",
            Icon::PullRequest,
            CommandId::OpenGitHub,
        ));
    }
    if rex_shown {
        items.push(cmd(
            "rex",
            "Open Rex",
            "Inspect Rex panes and reply to blocked prompts",
            "",
            Icon::Rex,
            CommandId::OpenRex,
        ));
    }
    items.push(cmd(
        "settings",
        "Open Settings",
        "Configure hosts, agents, and appearance",
        "⌘,",
        Icon::Settings,
        CommandId::OpenSettings,
    ));
    if platform.desktop {
        items.push(cmd(
            "shortcuts",
            "Customize Shortcuts & Controller",
            "Define custom keys for buttons, cards, gamepads, and TV remotes",
            "",
            Icon::Keyboard,
            CommandId::OpenShortcuts,
        ));
    }
    items.extend([
        cmd(
            "preview",
            "Open Dev Preview",
            "Preview a local dev server in Right Stage",
            "",
            Icon::Globe,
            CommandId::OpenDevPreview,
        ),
        cmd(
            "diag",
            "Open Diagnostics & Live Logs",
            "Inspect host.log and copy debug info",
            "",
            Icon::About,
            CommandId::OpenDiagnostics,
        ),
    ]);
    if has_open {
        if let Some(subtitle) = &results.changes {
            items.push(cmd("changes", "Open Changes", subtitle, "", Icon::Changes, CommandId::OpenChanges));
        }
        if let Some(subtitle) = &results.pull_request {
            items.push(cmd("pr", "Open Pull Request", subtitle, "", Icon::PullRequest, CommandId::OpenPullRequest));
        }
        if let Some(subtitle) = &results.files {
            items.push(cmd("files", "Open Handed Files", subtitle, "", Icon::File, CommandId::OpenFiles));
        }
        if let Some(subtitle) = &results.background {
            items.push(cmd("bg", "Open Background Tasks", subtitle, "", Icon::Terminal, CommandId::OpenBackground));
        }
        if let Some(is_pinned) = open_pinned {
            items.push(if is_pinned {
                cmd("pin", "Unpin session", "Remove this session from Pinned", "", Icon::Pin, CommandId::TogglePin)
            } else {
                cmd("pin", "Pin session", "Keep this session above Working", "", Icon::Pin, CommandId::TogglePin)
            });
        }
        items.push(if is_muted {
            cmd(
                "mute",
                "Unmute session",
                "Resume notifications for this session",
                "",
                Icon::BellOff,
                CommandId::ToggleMute,
            )
        } else {
            cmd(
                "mute",
                "Mute session",
                "Silence notifications and badge for this session",
                "",
                Icon::BellOff,
                CommandId::ToggleMute,
            )
        });
    }
    items.push(cmd(
        "theme-sys",
        "Appearance: System",
        if platform.macos { "Match macOS light or dark appearance" } else { "Match system light or dark appearance" },
        "",
        Icon::Contrast,
        CommandId::ThemeSystem,
    ));
    items.push(cmd(
        "theme-light",
        "Appearance: Light",
        "Switch to light appearance",
        "",
        Icon::Sun,
        CommandId::ThemeLight,
    ));
    items.push(cmd(
        "theme-dark",
        "Appearance: Dark",
        "Switch to dark appearance",
        "",
        Icon::Moon,
        CommandId::ThemeDark,
    ));
    items
}

fn dock_entry(item: &DockPaletteRow) -> Entry {
    Entry {
        key: format!("dock:{}:{}:{}", item.host_idx, item.plugin, item.id),
        title: format!("Open {}", item.label),
        subtitle: format!("Plugin app \u{00b7} {}", item.plugin_name),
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
    let mut matched_repos: Vec<(u8, &ProjectEntry)> = projects
        .iter()
        .filter_map(|project| project_match_tier(trimmed, project).map(|tier| (tier, project)))
        .collect();
    if !trimmed.is_empty() {
        matched_repos.sort_by_key(|(tier, _)| *tier);
    }

    // Repos mode (Tab from All): every matching repo uncapped, with ⌘1–⌘4 on top when empty.
    if mode == Mode::Repos {
        let mut entries: Vec<Entry> = matched_repos.into_iter().map(|(_, p)| project_entry(p)).collect();
        if trimmed.is_empty() {
            for (pos, entry) in entries.iter_mut().take(QUICK_KEYS).enumerate() {
                entry.shortcut = quick_shortcut(pos);
            }
        }
        return PaletteView { entries, total_sessions: 0, total_repos: projects.len() };
    }

    let total_sessions = sessions.len();
    let total_repos = projects.len();

    // Sessions (ranked: Needs you -> Pinned -> Working -> Recent -> Archived)
    let mut ranked: Vec<&SessionRow> = sessions
        .iter()
        .filter(|row| {
            let folder = row.folder.as_deref().unwrap_or("Chat");
            matches_query(trimmed, &[&row.title, &row.id.0, folder, &row.computer])
        })
        .collect();
    ranked.sort_by_key(|row| (session_rank(row.state, row.archived, row.pinned), std::cmp::Reverse(row.updated_ms)));

    let session_cap = if trimmed.is_empty() { EMPTY_SESSIONS_CAP } else { SEARCH_SESSIONS_CAP };
    let repo_cap = if trimmed.is_empty() { EMPTY_REPOS_CAP } else { SEARCH_REPOS_CAP };
    let repo_name_matched = !trimmed.is_empty() && matched_repos.iter().any(|(tier, _)| *tier <= 1);

    let mut repos: Vec<Entry> = matched_repos.into_iter().take(repo_cap).map(|(_, p)| project_entry(p)).collect();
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

    let mut entries = Vec::with_capacity(rex_entries.len() + session_entries.len() + repos.len() + 1);
    if repo_name_matched {
        entries.append(&mut repos);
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
    } else {
        entries.append(&mut session_entries);
        entries.append(&mut repos);
        entries.append(&mut rex_entries);
    }

    if trimmed.is_empty() {
        for (pos, entry) in entries.iter_mut().take(QUICK_KEYS).enumerate() {
            entry.shortcut = quick_shortcut(pos);
        }
    } else {
        // Matching enabled plugin dock apps appear in search results before the fallback prompt.
        let matching_dock: Vec<Entry> =
            dock_items.iter().filter(|item| dock_matches_query(trimmed, item)).map(dock_entry).collect();
        entries.extend(matching_dock);
        // Create session on the fly when user typed a query
        entries.push(Entry {
            key: format!("create:{trimmed}"),
            title: format!("Start session: \u{201c}{trimmed}\u{201d}"),
            subtitle: "Send to the Line on the current computer".to_owned(),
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
        EntryKind::Session { host_idx, id, .. } => {
            if let Some(host) = hosts.get(*host_idx) {
                rex_open.close();
                desk.open_on(host, id);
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
                    && let Some(link) = super::tray::primary_pull_request(&session)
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
        small_icon_button(Icon::Command, action_tooltip(|| "Command palette".into(), ActionId::NavPaletteCommands))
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
        .when(mobile, |v| v.px_3().py_2().min_h(px(44.0)))
        .when(!mobile, |v| v.px_2p5().py_1p5())
        .rounded(|| corner(Corner::Medium))
        .hover(|s| s.bg(|| theme().muted))
        .style_when(active, |s| s.bg(|| ink(Ink::Selection)))
        .selected(active)
        .active(|s| s.bg(|| theme().border))
        .on_press(on_press);

    if let EntryKind::Project { name, path, computer, .. } = entry.kind {
        let mark = project_mark(&SharedString::from(name.clone()), if mobile { 22.0 } else { 20.0 });
        let spoken = SharedString::from(format!("New session in {name}, {computer}"));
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
        let middle = if path.is_empty() {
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
        EntryKind::Session { state: SessionState::Waiting, .. } | EntryKind::RexPane { blocked: true, .. } => {
            Some(ink(Ink::Attention))
        }
        EntryKind::Session { state: SessionState::Running, .. } | EntryKind::RexPane { working: true, .. } => {
            Some(ink(Ink::Live))
        }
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
            open.set(Some(next));
            selected.set(0);
            list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
        };

        let snapshot = computed(move || {
            let current_mode = mode();
            let q = query.get();
            if current_mode == Mode::Commands {
                let current = actions.desk.current();
                let open_session = current.open_session();
                let has_open = open_session.is_some();
                let open_pinned = open_session.as_ref().filter(|s| !s.archived && s.role.is_none()).map(|s| s.pinned);
                let open_muted = open_session.as_ref().is_some_and(|s| actions.desk.is_muted(&current, &s.id));
                let github_enabled = current.github_enabled();
                let github_shown = current.github_shown();
                let rex_shown = current.rex_shown();
                let mut results = open_session.as_ref().map(SessionResults::from_session).unwrap_or_default();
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
                                let pname = p.name;
                                p.dock.into_iter().map(move |item| DockPaletteRow {
                                    host_idx: 0,
                                    plugin: item.plugin,
                                    plugin_name: pname.clone(),
                                    id: item.id,
                                    label: item.label,
                                    icon: item.icon,
                                    canvas: item.canvas,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let view = build_entries_with_dock(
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
                return (view, vec![current]);
            }
            let recent_projects = actions.desk.recent_projects();
            let mut hosts: Vec<Host> = Vec::new();
            let mut host_index = |host: Host| {
                hosts.iter().position(|h| *h == host).unwrap_or_else(|| {
                    hosts.push(host);
                    hosts.len() - 1
                })
            };
            let projects: Vec<ProjectEntry> = recent_projects
                .into_iter()
                .map(|(host, project, _)| {
                    let host_idx = host_index(host);
                    ProjectEntry {
                        host_idx,
                        id: project.id,
                        name: project.name,
                        path: host.written(&project.path).to_string(),
                        computer: host.computer_name().to_string(),
                    }
                })
                .collect();
            let rows: Vec<SessionRow> = if current_mode == Mode::Repos {
                Vec::new()
            } else {
                actions
                    .desk
                    .sessions()
                    .into_iter()
                    .map(|item| SessionRow {
                        host_idx: host_index(item.host),
                        muted: actions.desk.is_muted(&item.host, &item.session.id),
                        computer: item.host.computer_name().to_string(),
                        folder: item.session.projects.into_iter().next(),
                        id: item.session.id,
                        title: item.session.title,
                        state: item.session.state,
                        archived: item.session.archived,
                        pinned: item.session.pinned,
                        updated_ms: item.session.updated_ms,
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
                                let pname = p.name;
                                p.dock.into_iter().map(move |item| DockPaletteRow {
                                    host_idx,
                                    plugin: item.plugin,
                                    plugin_name: pname.clone(),
                                    id: item.id,
                                    label: item.label,
                                    icon: item.icon,
                                    canvas: item.canvas,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let view = build_entries_with_dock(
                current_mode,
                &q,
                &projects,
                &rows,
                &rex_panes,
                &dock_items,
                false,
                None,
                false,
                false,
                false,
                &SessionResults::default(),
                PalettePlatform::current(),
            );
            (view, hosts)
        });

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
                let keeps_keyboard =
                    matches!(entry.kind, EntryKind::Project { .. } | EntryKind::Command(CommandId::NewSession));
                if mobile && !keeps_keyboard {
                    dismiss_keyboard();
                }
                close();
                run_entry(entry, actions, &hosts);
            }
        };

        if is_desktop() {
            let kb = actions.desk.keybindings();
            let palette_mic_holding = signal(false);
            let palette_voice_id = stored(0_u64);
            let drive_palette_voice = move |mut events: tokio::sync::mpsc::UnboundedReceiver<voice::Event>,
                                            run_id: u64| {
                spawn(async move {
                    while let Some(ev) = events.recv().await {
                        if palette_voice_id.with(|cur| *cur != run_id) {
                            break;
                        }
                        match ev {
                            voice::Event::Partial(spoken) | voice::Event::Final(spoken) => {
                                let trimmed = spoken.trim().to_owned();
                                if !trimmed.is_empty() {
                                    query.set(trimmed);
                                    selected.set(0);
                                    list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
                                }
                            }
                            voice::Event::Stopped | voice::Event::Error(_) => break,
                            voice::Event::Started | voice::Event::Level(_) => {}
                        }
                    }
                });
            };
            let on_palette_mic_press = move || -> bool {
                if !voice::available() {
                    return true;
                }
                if palette_mic_holding.get_untracked() {
                    return true;
                }
                palette_mic_holding.set(true);
                let run_id = palette_voice_id.with(|id| {
                    *id = id.wrapping_add(1);
                    *id
                });
                if let Some((ble_rx, _)) = kb.start_external_mic_pcm() {
                    if let Ok(events) = voice::start_pcm_stream(16_000.0, ble_rx) {
                        drive_palette_voice(events, run_id);
                        return true;
                    }
                    kb.stop_external_mic_pcm();
                }
                if let Ok(events) = voice::start() {
                    drive_palette_voice(events, run_id);
                } else {
                    palette_mic_holding.set(false);
                }
                true
            };
            let on_palette_mic_release = move || -> bool {
                if palette_mic_holding.get_untracked() {
                    palette_mic_holding.set(false);
                    kb.stop_external_mic_pcm();
                    voice::finish();
                }
                true
            };
            cleanup(move || {
                if untracked(|| palette_mic_holding.try_get()).unwrap_or(false) {
                    let _ = palette_mic_holding.try_set(false);
                    kb.stop_external_mic_pcm();
                    voice::stop();
                }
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
                    mic_press: Some(Rc::new(on_palette_mic_press)),
                    mic_release: Some(Rc::new(on_palette_mic_release)),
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
                        "Search sessions, repos, or Rex\u{2026}".to_owned()
                    } else {
                        "Search sessions or repos\u{2026}".to_owned()
                    }
                }
                Mode::Repos => "Search repos\u{2026}".to_owned(),
                Mode::Commands => "Search commands\u{2026}".to_owned(),
            }
        };

        let scope_bar = view().flex_shrink_0().test_id("palette-mode").child(segmented(
            "Palette scope",
            SegmentedStyle::Compact,
            vec![("all", None, "All"), ("repos", None, "Repos"), ("commands", None, "Commands")],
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
            small_icon_button(Icon::Close, || "Close command palette".into()).test_id("palette-close").on_press(dismiss)
        });

        let search_input = input()
            .flex_1()
            .min_w(px(0.0))
            .h(px(if mobile { 36.0 } else { 30.0 }))
            .when(mobile, |i| {
                i.text_size(px(16.0))
                    .placeholder_color(|| color(theme().muted_foreground))
                    .caret_color(|| color(theme().ring))
                    .return_key_type(ReturnKeyType::Go)
                    .auto_correct(false)
            })
            .value(move || query.get())
            .placeholder(placeholder)
            .auto_focus(true)
            .test_id("palette-input")
            .on_change(move |next: &str| {
                query.set(next.to_owned());
                selected.set(0);
                list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
            })
            .on_submit(move |_: &str| execute(selected.get_untracked()))
            .on_key_press(move |key: &str| {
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
            .when(mobile, |s| {
                s.keyboard_taps(KeyboardTaps::Handled).keyboard_dismiss_mode(KeyboardDismissMode::OnDrag).style_with(
                    move |st| {
                        let safe = safe_area();
                        let bottom = keyboard_height().0.max(safe.bottom.0);
                        st.max_h(px((window().height.0 - safe.top.0 - bottom - 120.0).max(120.0)))
                    },
                )
            })
            .when(!mobile, |s| s.max_h(px(420.0)))
            .element_ref(&list_scroll)
            .test_id("palette-list")
            .child(dynamic(move || {
                let (palette_view, _) = snapshot.get();
                let current_mode = mode();
                let query_empty = query.with(|q| q.trim().is_empty());
                if palette_view.entries.is_empty() {
                    row_refs.replace(Vec::new());
                    let empty_copy = match current_mode {
                        Mode::Commands => "No matching commands.",
                        Mode::Repos if palette_view.total_repos == 0 => "No repos added yet.",
                        Mode::Repos => "No matching repos.",
                        Mode::All => "No matching sessions or repos.",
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
                                        format!(
                                            "Top {EMPTY_SESSIONS_CAP} of {} \u{00b7} type to filter",
                                            palette_view.total_sessions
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
                                        format!("All {}", palette_view.total_repos)
                                    } else {
                                        "All".to_owned()
                                    }
                                } else if palette_view.total_repos > EMPTY_REPOS_CAP {
                                    format!("All {} \u{00b7} Tab", palette_view.total_repos)
                                } else {
                                    "Tab".to_owned()
                                };
                                Some(
                                    crate::ui::pressable()
                                        .test_id("palette-all-repos")
                                        .accessibility_label("Show all repos")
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
                    label(
                        "\u{2191}\u{2193} Navigate \u{00b7} \u{21a9} Open \u{00b7} Tab Scope \u{00b7} Esc Close",
                        Type::Micro,
                    )
                    .text_color(|| theme().muted_foreground),
                )
                .child(
                    label("\u{2318}K Switch \u{00b7} \u{21e7}\u{2318}P Commands", Type::Micro)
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
mod tests {
    use super::*;

    #[test]
    fn matches_query_requires_every_whitespace_token() {
        assert!(matches_query("", &["Open Settings"]));
        assert!(matches_query("diag log", &["Open Diagnostics & Live Logs", "Inspect host.log"]));
        assert!(!matches_query("diag video", &["Open Diagnostics & Live Logs", "Inspect host.log"]));
    }

    #[test]
    fn palette_filters_commands_and_offers_session_creation_in_all_mode() {
        let none = SessionResults::default();
        let desktop = PalettePlatform::desktop_default();
        let view = build_entries(
            Mode::Commands,
            "diagnostics",
            &[],
            &[],
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(view.entries.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenDiagnostics))));
        assert!(!view.entries.iter().any(|e| matches!(e.kind, EntryKind::CreateSession(_))));

        let no_match =
            build_entries(Mode::Commands, "settngs", &[], &[], &[], false, None, false, true, false, &none, desktop);
        assert!(no_match.entries.is_empty());

        let session_only =
            build_entries(Mode::All, "fix build", &[], &[], &[], false, None, false, true, false, &none, desktop);
        assert_eq!(session_only.entries.len(), 1);
        assert!(matches!(&session_only.entries[0].kind, EntryKind::CreateSession(q) if q == "fix build"));
    }

    #[test]
    fn mobile_phone_commands_hide_desktop_and_split_pane_actions() {
        let none = SessionResults::default();
        let phone = PalettePlatform { desktop: false, panes: false, macos: false };
        let cmds = build_commands(false, None, false, true, true, &none, phone);
        assert!(!cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenShortcuts))));
        assert!(!cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::ToggleGlance))));
        assert!(!cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::SplitTerminalRight))));
        assert!(!cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::SplitTerminalDown))));
        assert!(!cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::ZoomTerminalPane))));
        assert!(cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::NewSession))));
        assert!(cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenSettings))));
        assert!(cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenRex))));
        let sys_theme = cmds
            .iter()
            .find(|e| matches!(e.kind, EntryKind::Command(CommandId::ThemeSystem)))
            .expect("system theme command");
        assert!(sys_theme.subtitle.contains("system"), "non-macOS should say system: {}", sys_theme.subtitle);

        // Multi-pane tablet keeps split-pane and Glance commands, still omits desktop-only shortcuts.
        let tablet = PalettePlatform { desktop: false, panes: true, macos: false };
        let tablet_cmds = build_commands(false, None, false, true, true, &none, tablet);
        assert!(!tablet_cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenShortcuts))));
        assert!(tablet_cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::SplitTerminalRight))));
        assert!(tablet_cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::ToggleGlance))));
    }

    #[test]
    fn palette_balances_empty_all_view_and_assigns_quick_shortcuts() {
        let none = SessionResults::default();
        let projects: Vec<ProjectEntry> = (1..=7)
            .map(|i| ProjectEntry {
                host_idx: 0,
                id: ProjectId(format!("p{i}")),
                name: format!("Repo{i}"),
                path: format!("~/code/Repo{i}"),
                computer: "This Mac".into(),
            })
            .collect();
        let sessions: Vec<SessionRow> = (1..=8)
            .map(|i| SessionRow {
                host_idx: 0,
                id: SessionId(format!("w{i}")),
                title: format!("Session {i}"),
                folder: Some("Repo1".into()),
                computer: "This Mac".into(),
                state: SessionState::Done,
                archived: false,
                updated_ms: i as u64,
                pinned: false,
                muted: false,
            })
            .collect();

        // Empty All view caps to top 4 sessions + top 4 repos so both sit above the fold.
        let desktop = PalettePlatform::desktop_default();
        let view =
            build_entries(Mode::All, "", &projects, &sessions, &[], false, None, false, true, false, &none, desktop);
        assert_eq!(view.total_sessions, 8);
        assert_eq!(view.total_repos, 7);
        assert_eq!(view.entries.len(), EMPTY_SESSIONS_CAP + EMPTY_REPOS_CAP);
        assert!(view.entries[..4].iter().all(|e| matches!(e.kind, EntryKind::Session { .. })));
        assert!(view.entries[4..].iter().all(|e| matches!(e.kind, EntryKind::Project { .. })));
        for (i, entry) in view.entries.iter().enumerate().take(QUICK_KEYS) {
            assert_eq!(entry.shortcut, quick_shortcut(i));
        }
        assert!(view.entries[QUICK_KEYS..].iter().all(|e| e.shortcut.is_empty()));

        // Repos mode shows every repo uncapped, with ⌘1–⌘4 on the top 4.
        let repos =
            build_entries(Mode::Repos, "", &projects, &sessions, &[], false, None, false, true, false, &none, desktop);
        assert_eq!(repos.entries.len(), 7);
        assert_eq!(repos.total_repos, 7);
        for (i, entry) in repos.entries.iter().enumerate().take(QUICK_KEYS) {
            assert_eq!(entry.shortcut, quick_shortcut(i));
        }
        assert!(repos.entries[QUICK_KEYS..].iter().all(|e| e.shortcut.is_empty()));
    }

    #[test]
    fn palette_lists_and_searches_repos() {
        let none = SessionResults::default();
        let projects = vec![
            ProjectEntry {
                host_idx: 0,
                id: ProjectId("p1".into()),
                name: "Icebow".into(),
                path: "~/code/Icebow".into(),
                computer: "This Mac".into(),
            },
            ProjectEntry {
                host_idx: 1,
                id: ProjectId("p2".into()),
                name: "Icebow".into(),
                path: r"C:\dev\Icebow".into(),
                computer: "ROCKYPC".into(),
            },
            ProjectEntry {
                host_idx: 0,
                id: ProjectId("p3".into()),
                name: "Scratch".into(),
                path: String::new(),
                computer: "This Mac".into(),
            },
            ProjectEntry {
                host_idx: 0,
                id: ProjectId("p4".into()),
                name: "mPDF".into(),
                path: "~/code/Companies/Otter/mPDF".into(),
                computer: "This Mac".into(),
            },
        ];
        let sessions = vec![SessionRow {
            host_idx: 0,
            id: SessionId("w1".into()),
            title: "Bump nsh".into(),
            folder: Some("Icebow".into()),
            computer: "This Mac".into(),
            state: SessionState::Done,
            archived: false,
            updated_ms: 1,
            pinned: false,
            muted: false,
        }];

        // With 1 session, quick shortcuts continue seamlessly into the first repos.
        let desktop = PalettePlatform::desktop_default();
        let empty =
            build_entries(Mode::All, "", &projects, &sessions, &[], false, None, false, true, false, &none, desktop);
        assert!(matches!(&empty.entries[0].kind, EntryKind::Session { id, .. } if id.0 == "w1"));
        assert_eq!(empty.entries[0].shortcut, quick_shortcut(0));
        assert!(matches!(&empty.entries[1].kind, EntryKind::Project { id, .. } if id.0 == "p1"));
        assert_eq!(empty.entries[1].title, "Icebow");
        assert_eq!(empty.entries[1].subtitle, "This Mac · ~/code/Icebow");
        assert_eq!(empty.entries[1].shortcut, quick_shortcut(1));

        // Matches repo name and appears first with computer + path subtitle.
        let by_name =
            build_entries(Mode::All, "icebow", &projects, &[], &[], false, None, false, true, false, &none, desktop);
        assert_eq!(by_name.entries[0].title, "Icebow");
        assert_eq!(by_name.entries[0].subtitle, "This Mac · ~/code/Icebow");
        assert_eq!(by_name.entries[1].title, "Icebow");
        assert_eq!(by_name.entries[1].subtitle, r"ROCKYPC · C:\dev\Icebow");

        // Path tokens work as a fallback match in Repos and All modes.
        let by_path =
            build_entries(Mode::Repos, "otter", &projects, &[], &[], false, None, false, true, false, &none, desktop);
        assert_eq!(by_path.entries.len(), 1);
        assert!(matches!(&by_path.entries[0].kind, EntryKind::Project { id, .. } if id.0 == "p4"));

        // Matches repo + computer in All mode too.
        let by_host = build_entries(
            Mode::All,
            "icebow rockypc",
            &projects,
            &[],
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(matches!(&by_host.entries[0].kind, EntryKind::Project { host_idx: 1, id, .. } if id.0 == "p2"));

        // Empty path falls back to computer name only.
        let no_path =
            build_entries(Mode::All, "scratch", &projects, &[], &[], false, None, false, true, false, &none, desktop);
        assert_eq!(no_path.entries[0].subtitle, "This Mac");
    }

    #[test]
    fn palette_keeps_name_matched_repos_ahead_of_sessions_even_when_title_mentions_repo() {
        let none = SessionResults::default();
        let projects = vec![ProjectEntry {
            host_idx: 0,
            id: ProjectId("p1".into()),
            name: "Icebow".into(),
            path: "~/code/Icebow".into(),
            computer: "This Mac".into(),
        }];
        let session = |id: &str, title: &str| SessionRow {
            host_idx: 0,
            id: SessionId(id.into()),
            title: title.into(),
            folder: Some("Icebow".into()),
            computer: "This Mac".into(),
            state: SessionState::Done,
            archived: false,
            pinned: false,
            updated_ms: 1,
            muted: false,
        };
        let sessions = vec![session("w1", "Bump nsh"), session("w2", "Icebow icon refresh")];
        let is_repo = |e: &Entry| matches!(e.kind, EntryKind::Project { .. });

        // Typing a repo name keeps the matching repo first even if an existing session title contains it.
        let desktop = PalettePlatform::desktop_default();
        let by_repo_name = build_entries(
            Mode::All,
            "icebow",
            &projects,
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(is_repo(&by_repo_name.entries[0]));
        assert!(matches!(&by_repo_name.entries[1].kind, EntryKind::Session { .. }));

        // Narrowing to a session title token puts the session first.
        let by_session_title = build_entries(
            Mode::All,
            "icebow icon",
            &projects,
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(matches!(&by_session_title.entries[0].kind, EntryKind::Session { id, .. } if id.0 == "w2"));

        // Searching only by computer name puts sessions first and repos after.
        let by_computer = build_entries(
            Mode::All,
            "this mac",
            &projects,
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(matches!(&by_computer.entries[0].kind, EntryKind::Session { .. }));
        assert!(by_computer.entries.iter().any(is_repo));
    }

    #[test]
    fn open_session_commands_reflect_pin_mute_and_results() {
        let none = SessionResults::default();
        let desktop = PalettePlatform::desktop_default();
        let cmds = build_commands(true, Some(false), false, false, false, &none, desktop);
        assert!(cmds.iter().any(|e| e.title == "Pin session"));
        assert!(cmds.iter().any(|e| e.title == "Mute session"));
        assert!(!cmds.iter().any(|e| e.title == "Open Changes"));
        assert!(!cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenGitHub))));
        assert!(!cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenRex))));

        let with_results = SessionResults {
            changes: Some("41 changed files".into()),
            pull_request: Some("#112 Rex UX".into()),
            files: Some("2 files to save".into()),
            background: Some("1 background task".into()),
        };
        let toggled = build_commands(true, Some(true), true, true, true, &with_results, desktop);
        assert!(toggled.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenGitHub))));
        assert!(toggled.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenRex))));
        assert!(toggled.iter().any(|e| e.title == "Unpin session"));
        assert!(toggled.iter().any(|e| e.title == "Unmute session"));
        assert!(toggled.iter().any(|e| e.title == "Open Changes"));
        assert!(toggled.iter().any(|e| e.title == "Open Pull Request"));
        assert!(toggled.iter().any(|e| e.title == "Open Handed Files"));
        assert!(toggled.iter().any(|e| e.title == "Open Background Tasks"));
    }

    #[test]
    fn palette_ranks_pinned_above_working_and_below_waiting() {
        let none = SessionResults::default();
        let row = |id: &str, state, pinned, updated_ms| SessionRow {
            host_idx: 0,
            id: SessionId(id.into()),
            title: format!("Session {id}"),
            folder: Some("Icebow".into()),
            computer: "ROCKYPC".into(),
            state,
            archived: false,
            pinned,
            updated_ms,
            muted: false,
        };
        let sessions = vec![
            row("w1", SessionState::Running, false, 100),
            row("w2", SessionState::Done, true, 50),
            row("w3", SessionState::Done, true, 80),
            row("w4", SessionState::Waiting, false, 10),
        ];
        let view = build_entries(
            Mode::All,
            "",
            &[],
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            PalettePlatform::desktop_default(),
        );
        let ids: Vec<&str> = view
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                EntryKind::Session { id, .. } => Some(id.0.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["w4", "w3", "w2", "w1"]);
    }

    #[test]
    fn palette_commands_mode_lists_all_commands_without_sessions_or_repos() {
        let none = SessionResults::default();
        let projects = vec![ProjectEntry {
            host_idx: 0,
            id: ProjectId("p1".into()),
            name: "Icebow".into(),
            path: "~/code/Icebow".into(),
            computer: "This Mac".into(),
        }];
        let sessions = vec![
            SessionRow {
                host_idx: 0,
                id: SessionId("w73".into()),
                title: "Session reset flicker on new session".into(),
                folder: Some("Icebow".into()),
                computer: "ROCKYPC".into(),
                state: SessionState::Waiting,
                archived: false,
                pinned: false,
                updated_ms: 20,
                muted: false,
            },
            SessionRow {
                host_idx: 0,
                id: SessionId("w42".into()),
                title: "New Session Experience Redesign".into(),
                folder: Some("Icebow".into()),
                computer: "ROCKYPC".into(),
                state: SessionState::Done,
                archived: false,
                pinned: false,
                updated_ms: 10,
                muted: false,
            },
        ];

        // Empty query in Commands mode lists every command uncapped, and omits sessions and repos
        let desktop = PalettePlatform::desktop_default();
        let empty = build_entries(
            Mode::Commands,
            "",
            &projects,
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        let expected_commands = build_commands(false, None, false, true, false, &none, desktop).len();
        assert_eq!(empty.entries.len(), expected_commands);
        assert!(empty.entries.iter().all(|e| matches!(e.kind, EntryKind::Command(_))));
        assert!(empty.entries.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::ThemeDark))));

        // Queried Commands mode returns only matching commands (no sessions, repos, or CreateSession)
        let queried = build_entries(
            Mode::Commands,
            "New session",
            &projects,
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert_eq!(queried.entries.len(), 1);
        assert!(matches!(queried.entries[0].kind, EntryKind::Command(CommandId::NewSession)));

        // Title matches rank ahead of subtitle-only command matches
        let dark = build_entries(
            Mode::Commands,
            "dark",
            &projects,
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(matches!(dark.entries[0].kind, EntryKind::Command(CommandId::ThemeDark)));
        assert!(matches!(dark.entries[1].kind, EntryKind::Command(CommandId::ThemeSystem)));

        // All mode still omits commands
        let all_only = build_entries(
            Mode::All,
            "New session",
            &projects,
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(!all_only.entries.iter().any(|e| matches!(e.kind, EntryKind::Command(_))));
        assert!(matches!(&all_only.entries[0].kind, EntryKind::Session { id, .. } if id.0 == "w73"));
    }

    #[test]
    fn palette_labels_folderless_sessions_as_chat() {
        let none = SessionResults::default();
        let sessions = vec![SessionRow {
            host_idx: 0,
            id: SessionId("w12".into()),
            title: "Quick question".into(),
            folder: None,
            computer: "This Mac".into(),
            state: SessionState::Done,
            archived: false,
            pinned: false,
            updated_ms: 1,
            muted: false,
        }];
        let found = build_entries(
            Mode::All,
            "chat",
            &[],
            &sessions,
            &[],
            false,
            None,
            false,
            true,
            false,
            &none,
            PalettePlatform::desktop_default(),
        );
        assert_eq!(found.entries[0].subtitle, "Chat · w12 · This Mac");
    }

    #[test]
    fn palette_surfaces_blocked_rex_panes_on_empty_query_and_searches_all_live_panes() {
        let none = SessionResults::default();
        let make_rex = |block_id: &str, label: &str, state: &str, detail: Option<&str>| RexPaletteRow {
            host_idx: 0,
            computer: "This Mac".into(),
            row: rex::RexPaneRow {
                target: rex::RexTarget {
                    host_id: "studio".into(),
                    host_label: "Studio".into(),
                    session_id: "sess:1".into(),
                    session_label: "main".into(),
                    block_id: block_id.into(),
                    block_label: label.into(),
                },
                title: Some(label.into()),
                pwd: Some("~/code/icebow".into()),
                program_state: Some(state.into()),
                program_kind: (state == "blocked").then(|| "permission".into()),
                program_detail: detail.map(str::to_owned),
                process: None,
                process_ancestors: Vec::new(),
            },
        };
        let rex_panes = vec![
            make_rex("block:blocked", "claude", "blocked", Some("Run cargo test?")),
            make_rex("block:idle", "shell", "idle", None),
        ];
        let sessions = vec![SessionRow {
            host_idx: 0,
            id: SessionId("w1".into()),
            title: "Other work".into(),
            folder: Some("Icebow".into()),
            computer: "This Mac".into(),
            state: SessionState::Done,
            archived: false,
            pinned: false,
            updated_ms: 1,
            muted: false,
        }];

        // Empty query surfaces blocked Rex panes right at the top without cluttering with idle panes.
        let desktop = PalettePlatform::desktop_default();
        let empty =
            build_entries(Mode::All, "", &[], &sessions, &rex_panes, false, None, false, true, false, &none, desktop);
        assert!(
            matches!(&empty.entries[0].kind, EntryKind::RexPane { target, blocked: true, .. } if target.block_id == "block:blocked")
        );
        assert!(
            !empty
                .entries
                .iter()
                .any(|e| matches!(&e.kind, EntryKind::RexPane { target, .. } if target.block_id == "block:idle"))
        );

        // Searching by keyword finds idle Rex panes too (e.g. "rex shell" or "studio").
        let searched = build_entries(
            Mode::All,
            "rex shell",
            &[],
            &sessions,
            &rex_panes,
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(
            matches!(&searched.entries[0].kind, EntryKind::RexPane { target, blocked: false, .. } if target.block_id == "block:idle")
        );
    }

    #[test]
    fn palette_includes_enabled_plugin_dock_items_in_commands_and_all_search() {
        let none = SessionResults::default();
        let desktop = PalettePlatform::desktop_default();
        let dock_items = vec![DockPaletteRow {
            host_idx: 0,
            plugin: "google-workspace".into(),
            plugin_name: "Google Workspace".into(),
            id: "inbox".into(),
            label: "Gmail".into(),
            icon: PluginDockIcon::Mail,
            canvas: "inbox".into(),
        }];

        let cmds = build_entries_with_dock(
            Mode::Commands,
            "gmail",
            &[],
            &[],
            &[],
            &dock_items,
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(matches!(
            &cmds.entries[0].kind,
            EntryKind::PluginDock { plugin, canvas, .. } if plugin == "google-workspace" && canvas == "inbox"
        ));

        let searched = build_entries_with_dock(
            Mode::All,
            "gmail",
            &[],
            &[],
            &[],
            &dock_items,
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        assert!(matches!(
            &searched.entries[0].kind,
            EntryKind::PluginDock { plugin, canvas, .. } if plugin == "google-workspace" && canvas == "inbox"
        ));
    }
}
