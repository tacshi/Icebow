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
        CommandId::BrowseCloudRepos
        | CommandId::OpenDevPreview
        | CommandId::OpenShortcuts
        | CommandId::OpenDiagnostics
        | CommandId::OpenTeam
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
    let cmd = |key: &str, title: String, subtitle: String, shortcut: &'static str, glyph: Icon, id: CommandId| Entry {
        key: format!("cmd:{key}"),
        title,
        subtitle,
        shortcut,
        emblem: glyph.into(),
        kind: EntryKind::Command(id),
    };
    let t = crate::i18n::tr_string;
    let (sc_new, sc_term, sc_tab, sc_split, sc_split_down, sc_zoom, sc_glance, sc_settings) = if platform.macos {
        ("⌘N", "⌘J", "⌘T", "⌘D", "⌘⇧D", "⌘⇧↩", "⌘⇧\\", "⌘,")
    } else {
        ("Ctrl+N", "Ctrl+J", "Ctrl+T", "Ctrl+D", "Ctrl+Shift+D", "Ctrl+Shift+Enter", "Ctrl+Shift+\\", "Ctrl+,")
    };
    let mut items = vec![
        cmd("new", t("palette.cmd.new.title"), t("palette.cmd.new.sub"), sc_new, Icon::Compose, CommandId::NewSession),
        cmd(
            "cloud-repos",
            t("palette.cmd.cloud_repos.title"),
            t("palette.cmd.cloud_repos.sub"),
            "",
            Icon::Cloud,
            CommandId::BrowseCloudRepos,
        ),
        cmd(
            "term",
            t("palette.cmd.term.title"),
            t("palette.cmd.term.sub"),
            sc_term,
            Icon::Terminal,
            CommandId::ToggleTerminal,
        ),
        cmd(
            "new-tab",
            t("palette.cmd.new_tab.title"),
            t("palette.cmd.new_tab.sub"),
            sc_tab,
            Icon::Plus,
            CommandId::NewTerminalTab,
        ),
    ];
    if platform.desktop || platform.panes {
        items.extend([
            cmd(
                "split",
                t("palette.cmd.split.title"),
                t("palette.cmd.split.sub"),
                sc_split,
                Icon::SideBySide,
                CommandId::SplitTerminalRight,
            ),
            cmd(
                "split-down",
                t("palette.cmd.split_down.title"),
                t("palette.cmd.split_down.sub"),
                sc_split_down,
                Icon::Stacked,
                CommandId::SplitTerminalDown,
            ),
            cmd(
                "zoom",
                t("palette.cmd.zoom.title"),
                t("palette.cmd.zoom.sub"),
                sc_zoom,
                Icon::Expand,
                CommandId::ZoomTerminalPane,
            ),
        ]);
    }
    if platform.panes {
        items.push(cmd(
            "glance",
            t("palette.cmd.glance.title"),
            t("palette.cmd.glance.sub"),
            sc_glance,
            Icon::Glance,
            CommandId::ToggleGlance,
        ));
    }
    if github_shown {
        items.push(cmd(
            "github",
            t("palette.cmd.github.title"),
            t("palette.cmd.github.sub"),
            "",
            Icon::PullRequest,
            CommandId::OpenGitHub,
        ));
    }
    if rex_shown {
        items.push(cmd("rex", t("palette.cmd.rex.title"), t("palette.cmd.rex.sub"), "", Icon::Rex, CommandId::OpenRex));
    }
    items.push(cmd(
        "settings",
        t("palette.cmd.settings.title"),
        t("palette.cmd.settings.sub"),
        sc_settings,
        Icon::Settings,
        CommandId::OpenSettings,
    ));
    if platform.desktop {
        items.push(cmd(
            "shortcuts",
            t("palette.cmd.shortcuts.title"),
            t("palette.cmd.shortcuts.sub"),
            "",
            Icon::Keyboard,
            CommandId::OpenShortcuts,
        ));
    }
    items.push(cmd(
        "preview",
        t("palette.cmd.preview.title"),
        t("palette.cmd.preview.sub"),
        "",
        Icon::Globe,
        CommandId::OpenDevPreview,
    ));
    if platform.desktop {
        items.push(cmd(
            "diag",
            t("palette.cmd.diag.title"),
            t("palette.cmd.diag.sub"),
            "",
            Icon::About,
            CommandId::OpenDiagnostics,
        ));
    }
    if has_open {
        for sidecar in &results.sidecars {
            items.push(sidecar_entry(sidecar));
        }
        if let Some(is_active) = results.team {
            items.push(if is_active {
                cmd(
                    "team",
                    t("palette.cmd.team.title"),
                    t("palette.cmd.team.sub"),
                    "",
                    Icon::People,
                    CommandId::OpenTeam,
                )
            } else {
                cmd(
                    "team",
                    t("palette.cmd.start_team.title"),
                    t("palette.cmd.start_team.sub"),
                    "",
                    Icon::People,
                    CommandId::OpenTeam,
                )
            });
        }
        if let Some(subtitle) = &results.changes {
            items.push(cmd(
                "changes",
                t("palette.cmd.changes.title"),
                subtitle.clone(),
                "",
                Icon::Changes,
                CommandId::OpenChanges,
            ));
        }
        if let Some(subtitle) = &results.pull_request {
            items.push(cmd(
                "pr",
                t("palette.cmd.pr.title"),
                subtitle.clone(),
                "",
                Icon::PullRequest,
                CommandId::OpenPullRequest,
            ));
        }
        if let Some(subtitle) = &results.files {
            items.push(cmd(
                "files",
                t("palette.cmd.files.title"),
                subtitle.clone(),
                "",
                Icon::File,
                CommandId::OpenFiles,
            ));
        }
        if let Some(subtitle) = &results.background {
            items.push(cmd(
                "bg",
                t("palette.cmd.bg.title"),
                subtitle.clone(),
                "",
                Icon::Terminal,
                CommandId::OpenBackground,
            ));
        }
        if let Some(is_pinned) = open_pinned {
            items.push(if is_pinned {
                cmd(
                    "pin",
                    t("palette.cmd.unpin.title"),
                    t("palette.cmd.unpin.sub"),
                    "",
                    Icon::Pin,
                    CommandId::TogglePin,
                )
            } else {
                cmd("pin", t("palette.cmd.pin.title"), t("palette.cmd.pin.sub"), "", Icon::Pin, CommandId::TogglePin)
            });
        }
        items.push(if is_muted {
            cmd(
                "mute",
                t("palette.cmd.unmute.title"),
                t("palette.cmd.unmute.sub"),
                "",
                Icon::BellOff,
                CommandId::ToggleMute,
            )
        } else {
            cmd(
                "mute",
                t("palette.cmd.mute.title"),
                t("palette.cmd.mute.sub"),
                "",
                Icon::BellOff,
                CommandId::ToggleMute,
            )
        });
    }
    items.push(cmd(
        "theme-sys",
        t("palette.cmd.theme_system.title"),
        if platform.macos { t("palette.cmd.theme_system.sub_macos") } else { t("palette.cmd.theme_system.sub") },
        "",
        Icon::Contrast,
        CommandId::ThemeSystem,
    ));
    items.push(cmd(
        "theme-light",
        t("palette.cmd.theme_light.title"),
        t("palette.cmd.theme_light.sub"),
        "",
        Icon::Sun,
        CommandId::ThemeLight,
    ));
    items.push(cmd(
        "theme-dark",
        t("palette.cmd.theme_dark.title"),
        t("palette.cmd.theme_dark.sub"),
        "",
        Icon::Moon,
        CommandId::ThemeDark,
    ));
    items
}
