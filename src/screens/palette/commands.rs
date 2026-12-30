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
        CommandId::SendTo => Some(ActionId::ComposerSendTo),
        CommandId::Settle => Some(ActionId::SessionSettle),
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
    if platform.desktop && results.send_to {
        items.push(cmd(
            "send-to",
            t("palette.cmd.send_to.title"),
            t("palette.cmd.send_to.sub"),
            "",
            Icon::Eye,
            CommandId::SendTo,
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
        if results.settles {
            items.push(cmd(
                "settle",
                t("palette.cmd.settle.title"),
                t("palette.cmd.settle.sub"),
                "",
                Icon::Settle,
                CommandId::Settle,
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

pub(super) fn run_command(cmd: CommandId, actions: Actions) {
    let Actions { desk, field, settings: settings_open, gh, rex: rex_open, composing, terminal_host } = actions;
    match cmd {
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
                desk.stage().reveal(SurfaceId::terminal());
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
                desk.stage().reveal(SurfaceId::terminal());
                host.shells().toggle_zoom_focused();
            }
        }
        CommandId::ToggleGlance => desk.set_glancing(!untracked(|| desk.glancing())),
        CommandId::OpenGitHub => gh.open_default(),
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
        CommandId::OpenTeam => desk.open_team_panel(),
        CommandId::OpenBackground => {
            let host = desk.current();
            if let Some(session) = host.open_session() {
                host.open_background(&session.id);
            }
        }
        CommandId::SendTo => {
            let kb = desk.keybindings();
            // The agents are listed over the Line, which nothing may lie over.
            batch(|| {
                kb.nav().set_mode(NavMode::Session);
                desk.set_glancing(false);
                settings_open.set(None);
                rex_open.close();
                if untracked(|| gh.is_open()) {
                    gh.close();
                }
                let host = desk.current();
                host.close_background();
                host.close_tray();
                desk.stage().reveal_main_composer();
            });
            kb.dispatch_action(ActionId::ComposerSendTo);
        }
        CommandId::Settle => {
            let (kb, host) = (desk.keybindings(), desk.current());
            if untracked(|| kb.nav().on_list()) {
                kb.dispatch_action(ActionId::SessionSettle);
            } else if let Some(session) = host.open_session() {
                settle_session(desk, host, &session.id);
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
    }
}
