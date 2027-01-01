use super::*;
use crate::ui::ProviderLogo;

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
    let view =
        build_entries(Mode::Commands, "diagnostics", &[], &[], &[], false, None, false, true, false, &none, desktop);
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
            alternates: Vec::new(),
        })
        .collect();
    let sessions: Vec<SessionRow> = (1..=8)
        .map(|i| SessionRow {
            host_idx: 0,
            id: SessionId(format!("w{i}")),
            title: format!("Session {i}"),
            folder: Some("Repo1".into()),
            plugin: None,
            scheduled: false,
            schedule_title: String::new(),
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
    let view = build_entries(Mode::All, "", &projects, &sessions, &[], false, None, false, true, false, &none, desktop);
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
            alternates: Vec::new(),
        },
        ProjectEntry {
            host_idx: 1,
            id: ProjectId("p2".into()),
            name: "Icebow".into(),
            path: r"C:\dev\Icebow".into(),
            computer: "ROCKYPC".into(),
            alternates: Vec::new(),
        },
        ProjectEntry {
            host_idx: 0,
            id: ProjectId("p3".into()),
            name: "Scratch".into(),
            path: String::new(),
            computer: "This Mac".into(),
            alternates: Vec::new(),
        },
        ProjectEntry {
            host_idx: 0,
            id: ProjectId("p4".into()),
            name: "mPDF".into(),
            path: "~/code/Companies/Otter/mPDF".into(),
            computer: "This Mac".into(),
            alternates: Vec::new(),
        },
    ];
    let sessions = vec![SessionRow {
        host_idx: 0,
        id: SessionId("w1".into()),
        title: "Bump nsh".into(),
        folder: Some("Icebow".into()),
        plugin: None,
        scheduled: false,
        schedule_title: String::new(),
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
fn palette_merges_cross_machine_repos_and_resolves_explicit_computer_or_path_queries() {
    let none = SessionResults::default();
    let desktop = PalettePlatform::desktop_default();
    let projects = vec![ProjectEntry {
        host_idx: 0,
        id: ProjectId("p1".into()),
        name: "Icebow".into(),
        path: "~/code/Icebow".into(),
        computer: "RockyMac".into(),
        alternates: vec![ProjectAlternate {
            host_idx: 1,
            id: ProjectId("p9".into()),
            name: "Icebow".into(),
            path: r"E:\projects\Icebow".into(),
            computer: "ROCKYPC".into(),
        }],
    }];

    // Empty and repo-name queries collapse to a single merged entry.
    let empty = build_entries(Mode::Repos, "", &projects, &[], &[], false, None, false, true, false, &none, desktop);
    assert_eq!(empty.entries.len(), 1);
    assert_eq!(empty.entries[0].subtitle, "RockyMac \u{00b7} +1 computer");
    assert!(matches!(
        &empty.entries[0].kind,
        EntryKind::Project { host_idx: 0, id, other_computers: 1, .. } if id.0 == "p1"
    ));

    let by_name =
        build_entries(Mode::Repos, "icebow", &projects, &[], &[], false, None, false, true, false, &none, desktop);
    assert_eq!(by_name.entries.len(), 1);
    assert_eq!(by_name.entries[0].subtitle, "RockyMac \u{00b7} +1 computer");

    // Searching an alternate computer name or path directly targets that machine's copy.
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
    assert!(matches!(
        &by_host.entries[0].kind,
        EntryKind::Project { host_idx: 1, id, other_computers: 0, .. } if id.0 == "p9"
    ));
    assert_eq!(by_host.entries[0].subtitle, r"ROCKYPC · E:\projects\Icebow");

    let by_path = build_entries(
        Mode::Repos,
        r"E:\projects",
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
    assert_eq!(by_path.entries.len(), 1);
    assert!(matches!(
        &by_path.entries[0].kind,
        EntryKind::Project { host_idx: 1, id, other_computers: 0, .. } if id.0 == "p9"
    ));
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
        alternates: Vec::new(),
    }];
    let session = |id: &str, title: &str| SessionRow {
        host_idx: 0,
        id: SessionId(id.into()),
        title: title.into(),
        folder: Some("Icebow".into()),
        plugin: None,
        scheduled: false,
        schedule_title: String::new(),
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
    let by_repo_name =
        build_entries(Mode::All, "icebow", &projects, &sessions, &[], false, None, false, true, false, &none, desktop);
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
        team: None,
        sidecars: Vec::new(),
        send_to: true,
        settles: true,
    };
    let toggled = build_commands(true, Some(true), true, true, true, &with_results, desktop);
    assert!(toggled.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenGitHub))));
    assert!(toggled.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::OpenRex))));
    assert!(toggled.iter().any(|e| e.title == "Unpin session"));
    assert!(toggled.iter().any(|e| e.title == "Unmute session"));
    assert!(toggled.iter().any(|e| e.title == "Open Changes"));
    assert!(toggled.iter().any(|e| e.title == "Open Pull Request"));
    assert!(toggled.iter().any(|e| e.title == "Open files for you"));
    assert!(toggled.iter().any(|e| e.title == "Open Background Tasks"));

    let asks = |cmds: &[Entry]| cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::SendTo)));
    assert!(asks(&toggled) && !asks(&cmds), "another agent is offered only when it can be asked");
    let settles = |cmds: &[Entry]| cmds.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::Settle)));
    assert!(settles(&toggled) && !settles(&cmds), "a session is settled from here only once it can be");
    let written = SessionResults { send_to: true, ..SessionResults::default() };
    assert!(asks(&build_commands(false, None, false, false, false, &written, desktop)), "for a new session too");

    let solo_team = SessionResults { team: Some(false), ..SessionResults::default() };
    let solo_cmds = build_commands(true, None, false, false, false, &solo_team, desktop);
    assert!(
        solo_cmds
            .iter()
            .any(|e| e.title == "Start a team…" && matches!(e.kind, EntryKind::Command(CommandId::OpenTeam)))
    );

    let live_team = SessionResults { team: Some(true), ..SessionResults::default() };
    let live_cmds = build_commands(true, None, false, false, false, &live_team, desktop);
    assert!(
        live_cmds.iter().any(|e| e.title == "Open Team" && matches!(e.kind, EntryKind::Command(CommandId::OpenTeam)))
    );
}

#[test]
fn palette_ranks_pinned_above_working_and_below_waiting() {
    let none = SessionResults::default();
    let row = |id: &str, state, pinned, updated_ms| SessionRow {
        host_idx: 0,
        id: SessionId(id.into()),
        title: format!("Session {id}"),
        folder: Some("Icebow".into()),
        plugin: None,
        scheduled: false,
        schedule_title: String::new(),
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
        alternates: Vec::new(),
    }];
    let sessions = vec![
        SessionRow {
            host_idx: 0,
            id: SessionId("w73".into()),
            title: "Session reset flicker on new session".into(),
            folder: Some("Icebow".into()),
            plugin: None,
            scheduled: false,
            schedule_title: String::new(),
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
            plugin: None,
            scheduled: false,
            schedule_title: String::new(),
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
    let empty =
        build_entries(Mode::Commands, "", &projects, &sessions, &[], false, None, false, true, false, &none, desktop);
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
        plugin: None,
        scheduled: false,
        schedule_title: String::new(),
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

    let plugin_sessions = vec![
        SessionRow {
            host_idx: 0,
            id: SessionId("w-dc1".into()),
            title: "Can you hear me?".into(),
            folder: None,
            plugin: Some(SessionPlugin {
                id: "discord".into(),
                name: "Discord".into(),
                emblem: Emblem::Glyph(Icon::Plugin),
            }),
            scheduled: false,
            schedule_title: String::new(),
            computer: "ROCKYPC".into(),
            state: SessionState::Done,
            archived: false,
            pinned: false,
            updated_ms: 2,
            muted: false,
        },
        SessionRow {
            host_idx: 0,
            id: SessionId("w-dc2".into()),
            title: "Fix Safari OAuth".into(),
            folder: Some("Icebow".into()),
            plugin: Some(SessionPlugin {
                id: "discord".into(),
                name: "Discord".into(),
                emblem: Emblem::Glyph(Icon::Plugin),
            }),
            scheduled: false,
            schedule_title: String::new(),
            computer: "ROCKYPC".into(),
            state: SessionState::Done,
            archived: false,
            pinned: false,
            updated_ms: 1,
            muted: false,
        },
    ];
    let discord_found = build_entries(
        Mode::All,
        "discord",
        &[],
        &plugin_sessions,
        &[],
        false,
        None,
        false,
        true,
        false,
        &none,
        PalettePlatform::desktop_default(),
    );
    let discord_sessions: Vec<&Entry> =
        discord_found.entries.iter().filter(|e| matches!(e.kind, EntryKind::Session { .. })).collect();
    assert_eq!(discord_sessions.len(), 2);
    assert_eq!(discord_sessions[0].subtitle, "Discord · w-dc1 · ROCKYPC");
    assert_eq!(discord_sessions[1].subtitle, "Icebow · Discord · w-dc2 · ROCKYPC");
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
        plugin: None,
        scheduled: false,
        schedule_title: String::new(),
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
        emblem: Emblem::Logo(ProviderLogo::Google),
        canvas: "inbox".into(),
    }];

    let cmds = build_entries_with_dock(
        Mode::Commands,
        "gmail",
        &[],
        &[],
        &[],
        &dock_items,
        &[],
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
    assert_eq!(cmds.entries[0].emblem, Emblem::Logo(ProviderLogo::Google));

    let searched = build_entries_with_dock(
        Mode::All,
        "gmail",
        &[],
        &[],
        &[],
        &dock_items,
        &[],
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

#[test]
fn palette_views_another_computers_screen_by_its_name() {
    let none = SessionResults::default();
    let screens = [(1, "RockyMac", false), (2, "Studio", true)].map(|(host_idx, name, asking)| ScreenPaletteRow {
        host_idx,
        computer: name.into(),
        title: format!("View {name}\u{2019}s screen"),
        asking,
    });
    let found = |mode, query| {
        let desktop = PalettePlatform::desktop_default();
        let view = build_entries_with_dock(
            mode,
            query,
            &[],
            &[],
            &[],
            &[],
            &screens,
            false,
            None,
            false,
            true,
            false,
            &none,
            desktop,
        );
        view.entries.into_iter().filter(|entry| matches!(entry.kind, EntryKind::Screen { .. })).collect::<Vec<_>>()
    };
    assert_eq!(found(Mode::Commands, "").len(), 2);
    assert_eq!(found(Mode::Commands, "view screen").len(), 2);
    let mac = found(Mode::All, "rockymac");
    assert_eq!(mac.len(), 1);
    assert_eq!(mac[0].kind, EntryKind::Screen { host_idx: 1, asking: false });
    assert!(found(Mode::All, "").is_empty(), "the empty search stays on sessions and repos");
}

#[test]
fn palette_includes_open_session_sidecars_in_commands_and_all_search() {
    let desktop = PalettePlatform::desktop_default();
    let results = SessionResults {
        sidecars: vec![SidecarPaletteRow {
            host_idx: 1,
            id: SessionId("w-side".into()),
            handle: "claude".into(),
            agent: "Claude Code".into(),
            subtitle: "Working \u{b7} Claude Code \u{b7} Read-only \u{b7} ROCKYPC".into(),
            state: SessionState::Running,
            connected: true,
        }],
        ..SessionResults::default()
    };

    let cmds =
        build_entries(Mode::Commands, "claude", &[], &[], &[], true, None, false, true, false, &results, desktop);
    assert!(matches!(
        cmds.entries.first().map(|e| &e.kind),
        Some(EntryKind::Sidecar { host_idx: 1, id, state: SessionState::Running, connected: true })
            if id.0 == "w-side"
    ));

    let searched =
        build_entries(Mode::All, "@claude", &[], &[], &[], false, None, false, true, false, &results, desktop);
    assert!(matches!(
        searched.entries.first().map(|e| &e.kind),
        Some(EntryKind::Sidecar { host_idx: 1, id, .. }) if id.0 == "w-side"
    ));
}

#[test]
fn palette_surfaces_cloud_repos_in_repos_and_all_search() {
    let desktop = PalettePlatform::desktop_default();
    let none = SessionResults::default();
    let cloud = vec![CloudRepoPaletteRow {
        host_idx: 0,
        remote: icebow_proto::ForgeRemote {
            kind: icebow_proto::ForgeKind::Codeberg,
            host: "codeberg.org".into(),
            repo: "rocky/notes".into(),
        },
        name: "notes".into(),
        subtitle: "rocky/notes \u{b7} Codeberg".into(),
        description: "Personal engineering handbook".into(),
    }];

    let repos_view = build_entries_with_cloud(
        Mode::Repos,
        "",
        &[],
        &cloud,
        false,
        &[],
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
    assert_eq!(repos_view.entries.len(), 1);
    assert_eq!(repos_view.entries[0].kind.section(), Some(Section::CodeHosts));
    assert!(matches!(
        &repos_view.entries[0].kind,
        EntryKind::CloudRepo { host_idx: 0, remote } if remote.repo == "rocky/notes"
    ));

    let searched = build_entries_with_cloud(
        Mode::All,
        "codeberg notes",
        &[],
        &cloud,
        false,
        &[],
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
    assert!(searched.entries.iter().any(|e| matches!(
        &e.kind,
        EntryKind::CloudRepo { remote, .. } if remote.host == "codeberg.org" && remote.repo == "rocky/notes"
    )));

    let by_desc = build_entries_with_cloud(
        Mode::Repos,
        "handbook",
        &[],
        &cloud,
        false,
        &[],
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
    assert_eq!(by_desc.entries.len(), 1, "remote description match should not be filtered out");
}

#[test]
fn palette_browse_cloud_command_and_cloud_first_repos_and_partial_remote_search() {
    let desktop = PalettePlatform::desktop_default();
    let none = SessionResults::default();

    // Commands mode includes "Browse cloud repos".
    let cmds = build_entries(Mode::Commands, "cloud", &[], &[], &[], false, None, false, true, false, &none, desktop);
    assert!(cmds.entries.iter().any(|e| matches!(e.kind, EntryKind::Command(CommandId::BrowseCloudRepos))));

    // cloud_first puts Code hosts ahead of local repos in Repos mode with quick shortcuts.
    let local = vec![ProjectEntry {
        host_idx: 0,
        id: ProjectId("p1".into()),
        name: "Icebow".into(),
        path: "~/Code/Icebow".into(),
        computer: "ROCKYPC".into(),
        alternates: vec![],
    }];
    let cloud = vec![CloudRepoPaletteRow {
        host_idx: 0,
        remote: icebow_proto::ForgeRemote {
            kind: icebow_proto::ForgeKind::GitHub,
            host: "github.com".into(),
            repo: "acme/billing".into(),
        },
        name: "billing".into(),
        subtitle: "acme \u{b7} github.com".into(),
        description: "Billing service".into(),
    }];
    let prioritized = build_entries_with_cloud(
        Mode::Repos,
        "",
        &local,
        &cloud,
        true,
        &[],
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
    assert_eq!(prioritized.entries.len(), 2);
    assert!(matches!(prioritized.entries[0].kind, EntryKind::CloudRepo { .. }));
    assert!(matches!(prioritized.entries[1].kind, EntryKind::Project { .. }));
    assert!(!prioritized.entries[0].shortcut.is_empty());

    // Repos mode schedules remote search on 2+ char queries even with partial cached matches.
    assert!(cloud::should_schedule_palette_remote_search(Mode::Repos, "ac", true, true, ""));
    assert!(!cloud::should_schedule_palette_remote_search(Mode::Repos, "ac", true, true, "ac"));
    assert!(!cloud::should_schedule_palette_remote_search(Mode::Repos, "a", true, true, ""));
    assert!(cloud::should_schedule_palette_remote_search(Mode::Repos, "z", true, false, ""));
    assert!(!cloud::should_schedule_palette_remote_search(Mode::All, "ac", true, true, ""));
    assert!(cloud::should_schedule_palette_remote_search(Mode::All, "ac", true, false, ""));
    assert!(!cloud::should_schedule_palette_remote_search(Mode::Commands, "ac", true, false, ""));
}

#[test]
fn palette_marks_and_searches_scheduled_and_plugin_scheduled_sessions() {
    let desktop = PalettePlatform::desktop_default();
    let none = SessionResults::default();
    let linear =
        SessionPlugin { id: "linear".into(), name: "Linear".into(), emblem: Emblem::Logo(ProviderLogo::Linear) };
    let sessions = vec![
        SessionRow {
            host_idx: 0,
            id: SessionId("w-yne8bv".into()),
            title: "Fix main's checks".into(),
            folder: Some("Icebow".into()),
            plugin: None,
            scheduled: true,
            schedule_title: "Fix main's checks".into(),
            computer: "RockyMac".into(),
            state: SessionState::Running,
            archived: false,
            pinned: false,
            updated_ms: 30,
            muted: false,
        },
        SessionRow {
            host_idx: 0,
            id: SessionId("w-7k2p1m".into()),
            title: "Morning digest".into(),
            folder: None,
            plugin: None,
            scheduled: true,
            schedule_title: "Morning digest".into(),
            computer: "RockyMac".into(),
            state: SessionState::Done,
            archived: false,
            pinned: false,
            updated_ms: 20,
            muted: false,
        },
        SessionRow {
            host_idx: 0,
            id: SessionId("w-3m9x1a".into()),
            title: "Daily issue triage".into(),
            folder: Some("Icebow".into()),
            plugin: Some(linear),
            scheduled: true,
            schedule_title: "Daily issue triage".into(),
            computer: "RockyMac".into(),
            state: SessionState::Done,
            archived: false,
            pinned: false,
            updated_ms: 10,
            muted: false,
        },
    ];
    let matched =
        build_entries(Mode::All, "scheduled", &[], &sessions, &[], false, None, false, true, false, &none, desktop);
    let session_entries: Vec<&Entry> =
        matched.entries.iter().filter(|e| matches!(e.kind, EntryKind::Session { .. })).collect();
    assert_eq!(session_entries.len(), 3, "searching 'scheduled' finds every scheduled session");
    assert_eq!(session_entries[0].subtitle, "Icebow \u{00b7} Scheduled \u{00b7} w-yne8bv \u{00b7} RockyMac");
    assert_eq!(session_entries[0].emblem, Icon::CalendarClock.into());
    assert_eq!(session_entries[1].subtitle, "Scheduled \u{00b7} w-7k2p1m \u{00b7} RockyMac");
    assert_eq!(session_entries[1].emblem, Icon::CalendarClock.into());
    assert_eq!(
        session_entries[2].subtitle,
        "Icebow \u{00b7} Linear \u{00b7} Scheduled \u{00b7} w-3m9x1a \u{00b7} RockyMac"
    );
}

#[test]
#[ignore]
fn bench_palette_search_500_sessions() {
    let none = SessionResults::default();
    let desktop = PalettePlatform::desktop_default();
    let projects: Vec<ProjectEntry> = (0..100)
        .map(|i| ProjectEntry {
            host_idx: i % 3,
            id: ProjectId(format!("p-{i}")),
            name: format!("ProjectRepo{i}"),
            path: format!("~/Code/org/ProjectRepo{i}"),
            computer: if i % 2 == 0 { "RockyMac".into() } else { "ROCKYPC".into() },
            alternates: Vec::new(),
        })
        .collect();
    let sessions: Vec<SessionRow> = (0..500)
        .map(|i| SessionRow {
            host_idx: i % 3,
            id: SessionId(format!("w-{i:06x}")),
            title: format!("Refactor authentication flow and fix streaming bug #{i}"),
            folder: Some(format!("ProjectRepo{}", i % 100)),
            plugin: None,
            scheduled: i % 10 == 0,
            schedule_title: if i % 10 == 0 { format!("Nightly digest {i}") } else { String::new() },
            computer: if i % 2 == 0 { "RockyMac".into() } else { "ROCKYPC".into() },
            state: match i % 5 {
                0 => SessionState::Waiting,
                1 => SessionState::Running,
                _ => SessionState::Done,
            },
            archived: i >= 450,
            updated_ms: 1_000_000 + i as u64,
            pinned: i % 25 == 0,
            muted: false,
        })
        .collect();
    let queries = ["", "r", "re", "ref", "refactor", "refactor auth", "projectrepo42", "rockypc bug", "zznomatch"];
    let index =
        PaletteIndex::build(projects, Vec::new(), sessions, Vec::new(), Vec::new(), Vec::new(), none, Vec::new());
    let start = std::time::Instant::now();
    let mut hits = 0_usize;
    for i in 0..200 {
        let q = queries[i % queries.len()];
        let view = index.search(Mode::All, q, false);
        hits += view.entries.len();
    }
    let elapsed = start.elapsed();
    let _ = desktop;
    eprintln!(
        "BENCH palette_search_500_sessions: 200 queries x 500 sessions + 100 repos = {:?} (hits={hits})",
        elapsed
    );
}

#[test]
fn palette_index_search_matches_build_entries_results() {
    let none = SessionResults::default();
    let desktop = PalettePlatform::desktop_default();
    let projects = vec![ProjectEntry {
        host_idx: 0,
        id: ProjectId("p1".into()),
        name: "Icebow".into(),
        path: "~/Code/Icebow".into(),
        computer: "RockyMac".into(),
        alternates: vec![ProjectAlternate {
            host_idx: 1,
            id: ProjectId("p1-pc".into()),
            name: "Icebow".into(),
            path: "C:/Code/Icebow".into(),
            computer: "ROCKYPC".into(),
        }],
    }];
    let sessions = vec![
        SessionRow {
            host_idx: 0,
            id: SessionId("w1".into()),
            title: "Fix streaming markdown".into(),
            folder: Some("Icebow".into()),
            plugin: None,
            scheduled: false,
            schedule_title: String::new(),
            computer: "RockyMac".into(),
            state: SessionState::Running,
            archived: false,
            pinned: false,
            updated_ms: 200,
            muted: false,
        },
        SessionRow {
            host_idx: 1,
            id: SessionId("w2".into()),
            title: "Audit auth".into(),
            folder: None,
            plugin: None,
            scheduled: true,
            schedule_title: "Daily".into(),
            computer: "ROCKYPC".into(),
            state: SessionState::Waiting,
            archived: false,
            pinned: false,
            updated_ms: 100,
            muted: false,
        },
    ];
    let index = PaletteIndex::build(
        projects.clone(),
        Vec::new(),
        sessions.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        none.clone(),
        Vec::new(),
    );
    for q in ["", "icebow", "rockypc", "streaming", "scheduled", "auth"] {
        let expected =
            build_entries(Mode::All, q, &projects, &sessions, &[], false, None, false, false, false, &none, desktop);
        let actual = index.search(Mode::All, q, false);
        assert_eq!(actual, expected, "PaletteIndex::search diverged for query {q:?}");
    }
}
