use super::*;

pub(super) fn command_action(cmd: CommandId) -> Option<ActionId> {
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
pub(super) struct PalettePlatform {
    pub(super) desktop: bool,
    pub(super) panes: bool,
    pub(super) macos: bool,
}

impl PalettePlatform {
    pub(super) fn current() -> Self {
        Self { desktop: is_desktop(), panes: crate::ui::panes(), macos: os() == nsh_core::platform::Os::MacOs }
    }

    #[cfg(test)]
    pub(super) const fn desktop_default() -> Self {
        Self { desktop: true, panes: true, macos: true }
    }
}

pub(super) fn build_commands(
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
    let (sc_new, sc_term, sc_tab, sc_split, sc_split_down, sc_zoom, sc_glance, sc_settings) = if platform.macos {
        ("⌘N", "⌘J", "⌘T", "⌘D", "⌘⇧D", "⌘⇧↩", "⌘⇧\\", "⌘,")
    } else {
        ("Ctrl+N", "Ctrl+J", "Ctrl+T", "Ctrl+D", "Ctrl+Shift+D", "Ctrl+Shift+Enter", "Ctrl+Shift+\\", "Ctrl+,")
    };
    let mut items = vec![
        cmd("new", "New session", "Start a fresh session in the Line", sc_new, Icon::Compose, CommandId::NewSession),
        cmd(
            "term",
            "Toggle Terminal",
            "Show or hide the terminal surface",
            sc_term,
            Icon::Terminal,
            CommandId::ToggleTerminal,
        ),
        cmd(
            "new-tab",
            "New Terminal Tab",
            "Open a new terminal tab or Rex window",
            sc_tab,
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
                sc_split,
                Icon::SideBySide,
                CommandId::SplitTerminalRight,
            ),
            cmd(
                "split-down",
                "Split Terminal Down",
                "Split the focused terminal or Rex pane top to bottom",
                sc_split_down,
                Icon::Stacked,
                CommandId::SplitTerminalDown,
            ),
            cmd(
                "zoom",
                "Zoom / Restore Terminal Pane",
                "Toggle full-tab zoom on the focused split pane",
                sc_zoom,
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
            sc_glance,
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
        sc_settings,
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
    items.push(cmd(
        "preview",
        "Open Dev Preview",
        "Preview a local dev server in Right Stage",
        "",
        Icon::Globe,
        CommandId::OpenDevPreview,
    ));
    if platform.desktop {
        items.push(cmd(
            "diag",
            "Open Diagnostics & Live Logs",
            "Inspect host.log and copy debug info",
            "",
            Icon::About,
            CommandId::OpenDiagnostics,
        ));
    }
    if has_open {
        for sidecar in &results.sidecars {
            items.push(sidecar_entry(sidecar));
        }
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
