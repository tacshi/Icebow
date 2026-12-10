use alton_proto::{Call, GitHubKind, ProjectId, SessionId, SessionState, SessionSummary};
use nsh_base::{input, theme};
use nsh_core::{keymap::When, prelude::*};

use crate::{
    desk::Desk,
    host::Host,
    keybindings::ActionId,
    screens::{github, settings},
    stage::SurfaceId,
    terminal::{Across, Start},
    ui::{
        Corner, Icon, Ink, LineField, STRONG, Type, action_tooltip, bindable, corner, icon, ink, label, mono,
        overlay_presence, palette_closes, palette_opens, small_icon_button,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Commands,
    Sessions,
}

pub(crate) type Open = Signal<Option<Mode>>;

#[derive(Clone, Copy)]
pub(crate) struct Actions {
    pub desk: Desk,
    pub field: LineField,
    pub settings: settings::Open,
    pub gh: github::Open,
    pub composing: Signal<bool>,
    pub terminal_host: Signal<Option<Host>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandId {
    NewSession,
    ToggleTerminal,
    OpenDevPreview,
    SplitTerminalRight,
    ZoomTerminalPane,
    ToggleGlance,
    OpenGitHub,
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
    Project { host_idx: usize, id: ProjectId },
    Session { host_idx: usize, id: SessionId, state: SessionState, muted: bool, pinned: bool },
    CreateSession(String),
    Command(CommandId),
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
    Repos,
    Sessions,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Commands => "Commands",
            Self::Repos => "Repos",
            Self::Sessions => "Sessions",
        }
    }
}

impl EntryKind {
    fn section(&self) -> Option<Section> {
        match self {
            Self::Command(_) => Some(Section::Commands),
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

fn matches_query(query: &str, haystack: &[&str]) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    q.split_whitespace().all(|token| haystack.iter().any(|field| field.to_lowercase().contains(token)))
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
        let pull_request = session.links.iter().rev().find(|link| link.kind == GitHubKind::PullRequest).map(|link| {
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
        CommandId::SplitTerminalRight => Some(ActionId::StageSplitTerminal),
        CommandId::ZoomTerminalPane => Some(ActionId::StageZoomTerminal),
        CommandId::ToggleGlance => Some(ActionId::NavGlance),
        CommandId::OpenGitHub => Some(ActionId::NavGitHub),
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

fn build_commands(
    has_open: bool,
    open_pinned: Option<bool>,
    is_muted: bool,
    github_shown: bool,
    results: &SessionResults,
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
            "split",
            "Split Terminal Right",
            "Split the focused terminal pane side by side",
            "⌘D",
            Icon::SideBySide,
            CommandId::SplitTerminalRight,
        ),
        cmd(
            "zoom",
            "Zoom / Restore Terminal Pane",
            "Toggle full-tab zoom on the focused split pane",
            "⌘⇧↩",
            Icon::Expand,
            CommandId::ZoomTerminalPane,
        ),
        cmd(
            "glance",
            "Toggle Glance",
            "Overview of active and waiting sessions",
            "⌘⇧\\",
            Icon::Glance,
            CommandId::ToggleGlance,
        ),
    ];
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
    items.extend([
        cmd(
            "settings",
            "Open Settings",
            "Configure hosts, agents, and appearance",
            "⌘,",
            Icon::Settings,
            CommandId::OpenSettings,
        ),
        cmd(
            "shortcuts",
            "Customize Shortcuts & Controller",
            "Define custom keys for buttons, cards, gamepads, and TV remotes",
            "",
            Icon::Keyboard,
            CommandId::OpenShortcuts,
        ),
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
        "Match macOS light or dark appearance",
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

#[allow(clippy::too_many_arguments)]
fn build_entries(
    mode: Mode,
    query: &str,
    projects: &[ProjectEntry],
    sessions: &[SessionRow],
    has_open: bool,
    open_pinned: Option<bool>,
    open_muted: bool,
    github_shown: bool,
    results: &SessionResults,
) -> Vec<Entry> {
    let trimmed = query.trim();

    // Commands mode (⇧⌘P): all matching commands, with title matches before subtitle-only matches.
    if mode == Mode::Commands {
        let mut commands: Vec<Entry> = build_commands(has_open, open_pinned, open_muted, github_shown, results)
            .into_iter()
            .filter(|command| matches_query(trimmed, &[&command.title, &command.subtitle]))
            .collect();
        if !trimmed.is_empty() {
            commands.sort_by_key(|command| !matches_query(trimmed, &[&command.title]));
        }
        return commands;
    }

    let mut entries = Vec::new();

    // Repos to start a new session in, by name or computer (most recent first).
    let mut repos: Vec<Entry> = projects
        .iter()
        .filter(|project| matches_query(trimmed, &[&project.name, &project.computer]))
        .take(6)
        .map(|project| {
            let subtitle = if project.path.is_empty() {
                project.computer.clone()
            } else {
                format!("{} · {}", project.computer, project.path)
            };
            Entry {
                key: format!("project:{}:{}", project.host_idx, project.id.0),
                title: format!("New session in {}", project.name),
                subtitle,
                shortcut: "",
                glyph: Icon::Folder,
                kind: EntryKind::Project { host_idx: project.host_idx, id: project.id.clone() },
            }
        })
        .collect();

    // Sessions (ranked: Needs you -> Pinned -> Working -> Recent -> Archived)
    let mut ranked: Vec<&SessionRow> = sessions
        .iter()
        .filter(|row| {
            let folder = row.folder.as_deref().unwrap_or("Chat");
            matches_query(trimmed, &[&row.title, &row.id.0, folder, &row.computer])
        })
        .collect();
    ranked.sort_by_key(|row| (session_rank(row.state, row.archived, row.pinned), std::cmp::Reverse(row.updated_ms)));
    // When empty, list recent repos after sessions (matching the placeholder order and keeping ⌘1–⌘9 on top).
    // When typing, a query naming a session by its title looks for that session; otherwise for a repo.
    let repos_before_sessions = !trimmed.is_empty() && !ranked.iter().any(|row| matches_query(trimmed, &[&row.title]));
    if repos_before_sessions {
        entries.append(&mut repos);
    }

    for (pos, row) in ranked.into_iter().take(14).enumerate() {
        let folder = row.folder.as_deref().unwrap_or("Chat");
        let subtitle = format!("{folder} · {} · {}", row.id.0, row.computer);
        let shortcut = if trimmed.is_empty() {
            match pos {
                0 => "⌘1",
                1 => "⌘2",
                2 => "⌘3",
                3 => "⌘4",
                4 => "⌘5",
                5 => "⌘6",
                6 => "⌘7",
                7 => "⌘8",
                8 => "⌘9",
                _ => "",
            }
        } else {
            ""
        };
        entries.push(Entry {
            key: format!("session:{}:{}", row.host_idx, row.id.0),
            title: if row.title.is_empty() { row.id.0.clone() } else { row.title.clone() },
            subtitle,
            shortcut,
            glyph: Icon::Chat,
            kind: EntryKind::Session {
                host_idx: row.host_idx,
                id: row.id.clone(),
                state: row.state,
                muted: row.muted,
                pinned: row.pinned,
            },
        });
    }
    entries.append(&mut repos);

    // Create session on the fly when user typed a query
    if !trimmed.is_empty() {
        entries.push(Entry {
            key: format!("create:{trimmed}"),
            title: format!("Start session: \u{201c}{trimmed}\u{201d}"),
            subtitle: "Send to the Line on the current computer".to_owned(),
            shortcut: "↩",
            glyph: Icon::Compose,
            kind: EntryKind::CreateSession(trimmed.to_owned()),
        });
    }

    entries
}

/// Readies the Line for a new session, in `there`'s repo or on the current computer: Glance ends, the
/// open session closes, and the Line takes the keys.
fn fresh_line(desk: Desk, composing: Signal<bool>, field: LineField, there: Option<(Host, &ProjectId)>) {
    batch(|| {
        desk.set_glancing(false);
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
    let Actions { desk, field, settings: settings_open, gh, composing, terminal_host } = actions;
    match &entry.kind {
        EntryKind::Project { host_idx, id } => {
            if let Some(host) = hosts.get(*host_idx).copied() {
                fresh_line(desk, composing, field, Some((host, id)));
            }
        }
        EntryKind::Session { host_idx, id, .. } => {
            if let Some(host) = hosts.get(*host_idx) {
                desk.open_on(host, id);
            }
        }
        EntryKind::CreateSession(prompt) => {
            batch(|| {
                desk.set_glancing(false);
                desk.current().close_session();
            });
            desk.send(prompt.clone());
        }
        EntryKind::Command(cmd) => match cmd {
            CommandId::NewSession => fresh_line(desk, composing, field, None),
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
            CommandId::SplitTerminalRight => {
                let host = terminal_host.get_untracked().unwrap_or_else(|| desk.current());
                if !desk.stage().is_surface_open(&SurfaceId::terminal()) {
                    desk.stage().toggle(SurfaceId::terminal());
                }
                let start = if host == desk.current() { host.shell_start() } else { Start::default() };
                host.shells().split(Across::Right, start);
            }
            CommandId::ZoomTerminalPane => {
                let host = terminal_host.get_untracked().unwrap_or_else(|| desk.current());
                host.shells().toggle_zoom_focused();
            }
            CommandId::ToggleGlance => desk.set_glancing(!untracked(|| desk.glancing())),
            CommandId::OpenGitHub => github::open_default(desk.current(), gh),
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
                    && let Some(link) = session.links.iter().rev().find(|l| l.kind == GitHubKind::PullRequest)
                {
                    github::open_link(host, gh, link, &session.projects);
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

/// Top-bar button that opens the Command Palette (`⇧⌘P`).
pub(crate) fn button(open: Open) -> impl IntoElement {
    bindable(
        ActionId::NavPaletteCommands,
        small_icon_button(Icon::Command, action_tooltip(|| "Command palette".into(), ActionId::NavPaletteCommands))
            .test_id("open-palette")
            .on_press(move || open.set(Some(Mode::Commands))),
    )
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
        let close = move || open.set(None);

        let mode = move || open.get().unwrap_or_else(|| last_mode.get());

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
                let mut results = open_session.as_ref().map(SessionResults::from_session).unwrap_or_default();
                if !github_enabled {
                    results.pull_request = None;
                }
                let entries = build_entries(
                    current_mode,
                    &q,
                    &[],
                    &[],
                    has_open,
                    open_pinned,
                    open_muted,
                    github_shown,
                    &results,
                );
                return (entries, Vec::new());
            }
            let listed = actions.desk.sessions();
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
            let rows: Vec<SessionRow> = listed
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
                .collect();
            let entries = build_entries(
                current_mode,
                &q,
                &projects,
                &rows,
                false,
                None,
                false,
                false,
                &SessionResults::default(),
            );
            (entries, hosts)
        });

        effect(move || {
            let len = snapshot.with(|(e, _)| e.len());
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
            let len = snapshot.with_untracked(|(e, _)| e.len());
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

        effect(move || {
            if palette_open.get() {
                untracked(|| {
                    let steps = KeyOptions {
                        when: When::Always,
                        repeat: true,
                        over_focused: true.into(),
                        ..KeyOptions::default()
                    };
                    on_key_with("down", steps, move |_| move_selection(1));
                    on_key_with("up", steps, move |_| move_selection(-1));
                });
            }
        });

        let execute = move |index: usize| {
            let (entries, hosts) = snapshot.get_untracked();
            if let Some(entry) = entries.get(index) {
                close();
                run_entry(entry, actions, &hosts);
            }
        };

        let placeholder = move || -> String {
            match mode() {
                Mode::Commands => "Search commands\u{2026}".to_owned(),
                Mode::Sessions => "Search sessions or repos\u{2026}".to_owned(),
            }
        };

        let search_bar = view()
            .flex_shrink_0()
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_3p5()
            .h(px(48.0))
            .border_b(px(1.0))
            .border_color(|| theme().border)
            .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Search, 15.0)))
            .child(
                input()
                    .flex_1()
                    .h(px(30.0))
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
                            close();
                        }
                    }),
            )
            .child(
                crate::ui::pressable()
                    .test_id("palette-mode")
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .h(px(24.0))
                    .px_2p5()
                    .rounded(|| corner(Corner::Small))
                    .bg(|| theme().muted)
                    .text_color(|| theme().muted_foreground)
                    .hover(|s| s.text_color(|| theme().foreground))
                    .on_press(move || {
                        let next = match untracked(mode) {
                            Mode::Commands => Mode::Sessions,
                            Mode::Sessions => Mode::Commands,
                        };
                        open.set(Some(next));
                        selected.set(0);
                        list_scroll.scroll_to(Point::new(px(0.0), px(0.0)), false);
                    })
                    .child(label(
                        move || -> SharedString {
                            match mode() {
                                Mode::Commands => "Commands".into(),
                                Mode::Sessions => "Sessions".into(),
                            }
                        },
                        Type::Micro,
                    )),
            );

        let list =
            scroll()
                .flex_shrink(1.0)
                .min_h(px(0.0))
                .max_h(px(360.0))
                .element_ref(&list_scroll)
                .test_id("palette-list")
                .child(dynamic(move || {
                    let (entries, _) = snapshot.get();
                    if entries.is_empty() {
                        row_refs.replace(Vec::new());
                        let empty_copy = match mode() {
                            Mode::Commands => "No matching commands.",
                            Mode::Sessions => "No matching sessions or repos.",
                        };
                        return view()
                            .py_8()
                            .px_4()
                            .items_center()
                            .child(label(empty_copy, Type::Meta).text_color(|| theme().muted_foreground))
                            .into_element();
                    }
                    let mut rows = Vec::with_capacity(entries.len() + 3);
                    let mut refs = Vec::with_capacity(entries.len());
                    let mut last_section: Option<Section> = None;
                    for (index, entry) in entries.into_iter().enumerate() {
                        let section = entry.kind.section();
                        let mut section_header = None;
                        if let Some(section) = section
                            && last_section != Some(section)
                        {
                            let first = index == 0;
                            let header_ref = element_ref();
                            rows.push(
                                view()
                                    .element_ref(&header_ref)
                                    .px_2p5()
                                    .pt(px(if first { 4.0 } else { 10.0 }))
                                    .pb_1()
                                    .child(
                                        label(section.title(), Type::Micro)
                                            .font_weight(STRONG)
                                            .text_color(|| theme().muted_foreground),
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
                        let dot = match entry.kind {
                            EntryKind::Session { state: SessionState::Waiting, .. } => Some(ink(Ink::Attention)),
                            EntryKind::Session { state: SessionState::Running, .. } => Some(ink(Ink::Live)),
                            _ => None,
                        };
                        let leading = match dot {
                            Some(color) => view()
                                .w(px(16.0))
                                .items_center()
                                .justify_center()
                                .child(view().size(px(7.0)).rounded_full().bg(color))
                                .into_element(),
                            None => view()
                                .w(px(16.0))
                                .items_center()
                                .justify_center()
                                .text_color(|| theme().muted_foreground)
                                .child(icon(entry.glyph, 14.0))
                                .into_element(),
                        };
                        let pinned_flag = matches!(entry.kind, EntryKind::Session { pinned: true, .. });
                        let muted_flag = matches!(entry.kind, EntryKind::Session { muted: true, .. });
                        let live_shortcut = match &entry.kind {
                            EntryKind::Command(cmd) => command_action(*cmd)
                                .map(|act| actions.desk.keybindings().palette_shortcut(act))
                                .unwrap_or_else(|| SharedString::from(entry.shortcut)),
                            _ => SharedString::from(entry.shortcut),
                        };
                        let shortcut = live_shortcut;
                        let title = entry.title.clone();
                        let subtitle = entry.subtitle.clone();
                        let row =
                            crate::ui::pressable()
                                .element_ref(&row_ref)
                                .test_id(&format!("palette-row-{index}"))
                                .flex_row()
                                .items_center()
                                .gap_2p5()
                                .px_2p5()
                                .py_2()
                                .rounded(|| corner(Corner::Medium))
                                .style_when(active, |s| s.bg(|| theme().muted))
                                .hover(|s| s.bg(|| theme().muted.opacity(0.7)))
                                .on_press(move || execute(index))
                                .child(leading)
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .gap_0p5()
                                        .child(label(title, Type::Step).font_weight(STRONG).number_of_lines(1))
                                        .child(
                                            label(subtitle, Type::Micro)
                                                .number_of_lines(1)
                                                .text_color(|| theme().muted_foreground),
                                        ),
                                )
                                .child(pinned_flag.then(|| {
                                    view().text_color(|| theme().muted_foreground).child(icon(Icon::Pin, 12.0))
                                }))
                                .child(muted_flag.then(|| {
                                    view().text_color(|| theme().muted_foreground).child(icon(Icon::BellOff, 12.0))
                                }))
                                .child((!shortcut.is_empty()).then(|| {
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .justify_center()
                                        .min_w(px(22.0))
                                        .h(px(22.0))
                                        .px_1p5()
                                        .rounded(|| corner(Corner::Small))
                                        .border_1()
                                        .border_color(|| theme().border)
                                        .bg(|| theme().background)
                                        .child(mono(shortcut, Type::Micro).text_color(|| theme().muted_foreground))
                                }));
                        rows.push(row.into_element());
                    }
                    row_refs.replace(refs);
                    view().p_2().gap_0p5().child(rows).into_element()
                }));

        let footer = view()
            .flex_shrink_0()
            .flex_row()
            .items_center()
            .justify_between()
            .px_3p5()
            .py_2()
            .border_t(px(1.0))
            .border_color(|| theme().border)
            .bg(|| theme().muted.opacity(0.35))
            .child(
                label("\u{2191}\u{2193} Navigate \u{00b7} \u{21a9} Run \u{00b7} Esc Close", Type::Micro)
                    .text_color(|| theme().muted_foreground),
            )
            .child(
                label("\u{21e7}\u{2318}P Commands \u{00b7} \u{2318}K Sessions", Type::Micro)
                    .text_color(|| theme().muted_foreground),
            );

        let card = view()
            .w_full()
            .max_w(px(540.0))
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
            .child(list)
            .child(footer);

        let backdrop = view()
            .absolute()
            .inset_0()
            .focusable(false)
            .bg(|| ink(Ink::Scrim).opacity(0.24))
            .bind_motion(&backdrop_motion)
            .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
            .on_press(close);

        let room = view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_start()
            .pt(px(72.0))
            .pb_4()
            .px_4()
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
    fn palette_filters_commands_and_offers_session_creation_in_sessions_mode() {
        let none = SessionResults::default();
        let entries = build_entries(Mode::Commands, "diagnostics", &[], &[], false, None, false, true, &none);
        assert!(entries.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenDiagnostics))));
        assert!(!entries.iter().any(|e| matches!(e.kind, EntryKind::CreateSession(_))));

        let no_match = build_entries(Mode::Commands, "settngs", &[], &[], false, None, false, true, &none);
        assert!(no_match.is_empty());

        let session_only = build_entries(Mode::Sessions, "fix build", &[], &[], false, None, false, true, &none);
        assert_eq!(session_only.len(), 1);
        assert!(matches!(&session_only[0].kind, EntryKind::CreateSession(q) if q == "fix build"));
    }

    #[test]
    fn palette_lists_and_searches_repos() {
        let none = SessionResults::default();
        let projects = vec![
            ProjectEntry {
                host_idx: 0,
                id: ProjectId("p1".into()),
                name: "Alton".into(),
                path: "~/code/Alton".into(),
                computer: "This Mac".into(),
            },
            ProjectEntry {
                host_idx: 1,
                id: ProjectId("p2".into()),
                name: "Alton".into(),
                path: r"C:\dev\Alton".into(),
                computer: "ROCKYPC".into(),
            },
            ProjectEntry {
                host_idx: 0,
                id: ProjectId("p3".into()),
                name: "Scratch".into(),
                path: String::new(),
                computer: "This Mac".into(),
            },
        ];
        let sessions = vec![SessionRow {
            host_idx: 0,
            id: SessionId("w1".into()),
            title: "Bump nsh".into(),
            folder: Some("Alton".into()),
            computer: "This Mac".into(),
            state: SessionState::Done,
            archived: false,
            updated_ms: 1,
            pinned: false,
            muted: false,
        }];

        // Listed after sessions when query is empty in Sessions mode, keeping ⌘1 on the first session
        let empty_sessions = build_entries(Mode::Sessions, "", &projects, &sessions, false, None, false, true, &none);
        assert!(matches!(&empty_sessions[0].kind, EntryKind::Session { id, .. } if id.0 == "w1"));
        assert_eq!(empty_sessions[0].shortcut, "⌘1");
        assert!(matches!(&empty_sessions[1].kind, EntryKind::Project { id, .. } if id.0 == "p1"));
        assert_eq!(empty_sessions[1].title, "New session in Alton");
        assert_eq!(empty_sessions[1].subtitle, "This Mac · ~/code/Alton");

        // Matches repo name and appears first with computer + path subtitle
        let by_name = build_entries(Mode::Sessions, "alton", &projects, &[], false, None, false, true, &none);
        assert_eq!(by_name[0].title, "New session in Alton");
        assert_eq!(by_name[0].subtitle, "This Mac · ~/code/Alton");
        assert_eq!(by_name[1].title, "New session in Alton");
        assert_eq!(by_name[1].subtitle, r"ROCKYPC · C:\dev\Alton");

        // A path alone does not find a repo
        let by_path = build_entries(Mode::Sessions, "code", &projects, &[], false, None, false, true, &none);
        assert!(!by_path.iter().any(|e| matches!(e.kind, EntryKind::Project { .. })));

        // Matches repo + computer in Sessions mode too
        let by_host = build_entries(Mode::Sessions, "alton rockypc", &projects, &[], false, None, false, true, &none);
        assert!(matches!(&by_host[0].kind, EntryKind::Project { host_idx: 1, id } if id.0 == "p2"));

        // Empty path falls back to computer name only
        let no_path = build_entries(Mode::Sessions, "scratch", &projects, &[], false, None, false, true, &none);
        assert_eq!(no_path[0].subtitle, "This Mac");
    }

    #[test]
    fn palette_puts_repos_after_sessions_whose_title_matches() {
        let none = SessionResults::default();
        let projects = vec![ProjectEntry {
            host_idx: 0,
            id: ProjectId("p1".into()),
            name: "Alton".into(),
            path: "~/code/Alton".into(),
            computer: "This Mac".into(),
        }];
        let session = |id: &str, title: &str| SessionRow {
            host_idx: 0,
            id: SessionId(id.into()),
            title: title.into(),
            folder: Some("Alton".into()),
            computer: "This Mac".into(),
            state: SessionState::Done,
            archived: false,
            pinned: false,
            updated_ms: 1,
            muted: false,
        };
        let sessions = vec![session("w1", "Bump nsh"), session("w2", "Alton icon refresh")];
        let is_repo = |e: &Entry| matches!(e.kind, EntryKind::Project { .. });

        // Only the folder names the repo: the repo comes first, then sessions in it
        let by_folder =
            build_entries(Mode::Sessions, "alton", &projects, &sessions[..1], false, None, false, true, &none);
        assert!(is_repo(&by_folder[0]));
        assert!(matches!(&by_folder[1].kind, EntryKind::Session { id, .. } if id.0 == "w1"));

        // A session's title matches too: the session comes first, the repo after the sessions
        let by_title = build_entries(Mode::Sessions, "alton", &projects, &sessions, false, None, false, true, &none);
        assert!(!is_repo(&by_title[0]));
        let repo_at = by_title.iter().position(is_repo).unwrap();
        assert_eq!(repo_at, 2);
    }

    #[test]
    fn open_session_commands_reflect_pin_mute_and_results() {
        let none = SessionResults::default();
        let cmds = build_commands(true, Some(false), false, false, &none);
        assert!(cmds.iter().any(|e| e.title == "Pin session"));
        assert!(cmds.iter().any(|e| e.title == "Mute session"));
        assert!(!cmds.iter().any(|e| e.title == "Open Changes"));
        assert!(!cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenGitHub))));

        let with_results = SessionResults {
            changes: Some("41 changed files".into()),
            pull_request: Some("#112 Rex UX".into()),
            files: Some("2 files to save".into()),
            background: Some("1 background task".into()),
        };
        let toggled = build_commands(true, Some(true), true, true, &with_results);
        assert!(toggled.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenGitHub))));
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
            folder: Some("Alton".into()),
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
        let entries = build_entries(Mode::Sessions, "", &[], &sessions, false, None, false, true, &none);
        let ids: Vec<&str> = entries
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
            name: "Alton".into(),
            path: "~/code/Alton".into(),
            computer: "This Mac".into(),
        }];
        let sessions = vec![
            SessionRow {
                host_idx: 0,
                id: SessionId("w73".into()),
                title: "Session reset flicker on new session".into(),
                folder: Some("Alton".into()),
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
                folder: Some("Alton".into()),
                computer: "ROCKYPC".into(),
                state: SessionState::Done,
                archived: false,
                pinned: false,
                updated_ms: 10,
                muted: false,
            },
        ];

        // Empty query in Commands mode lists every command uncapped, and omits sessions and repos
        let empty = build_entries(Mode::Commands, "", &projects, &sessions, false, None, false, true, &none);
        let expected_commands = build_commands(false, None, false, true, &none).len();
        assert_eq!(empty.len(), expected_commands);
        assert!(empty.iter().all(|e| matches!(e.kind, EntryKind::Command(_))));
        assert!(empty.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::ThemeDark))));

        // Queried Commands mode returns only matching commands (no sessions, repos, or CreateSession)
        let queried =
            build_entries(Mode::Commands, "New session", &projects, &sessions, false, None, false, true, &none);
        assert_eq!(queried.len(), 1);
        assert!(matches!(queried[0].kind, EntryKind::Command(CommandId::NewSession)));

        // Title matches rank ahead of subtitle-only command matches
        let dark = build_entries(Mode::Commands, "dark", &projects, &sessions, false, None, false, true, &none);
        assert!(matches!(dark[0].kind, EntryKind::Command(CommandId::ThemeDark)));
        assert!(matches!(dark[1].kind, EntryKind::Command(CommandId::ThemeSystem)));

        // Sessions mode still omits commands
        let sessions_only =
            build_entries(Mode::Sessions, "New session", &projects, &sessions, false, None, false, true, &none);
        assert!(!sessions_only.iter().any(|e| matches!(e.kind, EntryKind::Command(_))));
        assert!(matches!(&sessions_only[0].kind, EntryKind::Session { id, .. } if id.0 == "w73"));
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
        let found = build_entries(Mode::Sessions, "chat", &[], &sessions, false, None, false, true, &none);
        assert_eq!(found[0].subtitle, "Chat · w12 · This Mac");
    }
}
