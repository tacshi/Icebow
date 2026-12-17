use icebow_proto::{
    ProjectId, RexBlockInfo, RexHostDetail, RexHostState, RexListSnapshot, RexPaneSnapshot, RexSessionInfo,
};
use nsh_core::prelude::*;

use super::{
    RexPaneRow, RexRowState, RexTarget, build_handoff_prompt, choose_initial_target, disambiguate_pane_titles,
    flatten_panes, group_sessions, host_icon, match_project_for_pwd, matches_query, matches_session_query,
    pane_subtitle,
    prompt::{
        BlockedMode, BlockedPromptStabilizer, PromptAction, attention_caption, blocked_signature,
        classify_blocked_prompt, encode_prompt_action, select_blocked_screen,
    },
    sidebar::{sidebar_pane_title, sidebar_session_title},
    split::{PaneHeaderActions, SPLIT_GUTTER, pane_actions_view, pane_head_height},
    status_badge,
    view::{
        AttentionCallbacks, FolderChoice, bind_terminal_autofocus, blocked_attention_banner, context_strip_view,
        mobile_pane_menu_items, new_pane_form, pane_shows_continue_button, resolve_swipe_tab_step, top_bar_panes_strip,
    },
    watched_blocks_for_list,
};
use crate::ui::{GitHubTone, Listing, PAGER_PAGE_GAP};

fn sample_snapshot() -> RexListSnapshot {
    RexListSnapshot {
        hosts: vec![
            RexHostDetail {
                id: "studio".into(),
                label: "Studio".into(),
                host: "studio.ts.net".into(),
                port: 443,
                enabled: true,
                notify_blocked: true,
                state: RexHostState::Connected,
                client_label: Some("icebow".into()),
                error: None,
                sessions: vec![RexSessionInfo {
                    session_id: "sess:1".into(),
                    label: "main".into(),
                    blocks: vec![
                        RexBlockInfo {
                            block_id: "block:idle".into(),
                            label: "shell".into(),
                            creator_name: "com.superlogical.terminal".into(),
                            title: Some("zsh".into()),
                            pwd: Some("~/code".into()),
                            program_state: Some("idle".into()),
                            program_kind: None,
                            program_detail: None,
                            ..RexBlockInfo::default()
                        },
                        RexBlockInfo {
                            block_id: "block:blocked".into(),
                            label: "claude".into(),
                            creator_name: "com.superlogical.terminal".into(),
                            title: Some("claude".into()),
                            pwd: Some("~/code/icebow".into()),
                            program_state: Some("blocked".into()),
                            program_kind: Some("permission".into()),
                            program_detail: Some("Run `cargo test`?".into()),
                            ..RexBlockInfo::default()
                        },
                        RexBlockInfo {
                            block_id: "block:working".into(),
                            label: "build".into(),
                            creator_name: "com.superlogical.terminal".into(),
                            title: None,
                            pwd: None,
                            program_state: Some("working".into()),
                            program_kind: None,
                            program_detail: None,
                            ..RexBlockInfo::default()
                        },
                        RexBlockInfo {
                            block_id: "block:nonterm".into(),
                            label: "webview".into(),
                            creator_name: "com.superlogical.browser".into(),
                            ..RexBlockInfo::default()
                        },
                    ],
                    ..RexSessionInfo::default()
                }],
                ..RexHostDetail::default()
            },
            RexHostDetail {
                id: "bwg".into(),
                label: "BWG".into(),
                host: "ssh://shibang@66.112.219.194".into(),
                port: 443,
                enabled: true,
                notify_blocked: true,
                state: RexHostState::Connected,
                client_label: Some("icebow".into()),
                error: None,
                sessions: Vec::new(),
                icon: Some("cloud".into()),
                discovered_from: Some("Studio".into()),
                ..RexHostDetail::default()
            },
            RexHostDetail {
                id: "offline".into(),
                label: "Offline".into(),
                host: "offline.ts.net".into(),
                port: 443,
                enabled: true,
                notify_blocked: true,
                state: RexHostState::Disconnected,
                client_label: None,
                error: Some("reconnecting".into()),
                sessions: Vec::new(),
                ..RexHostDetail::default()
            },
        ],
        rex_reply_hint: String::new(),
    }
}

#[test]
fn flatten_panes_filters_non_terminals_and_pins_blocked_first() {
    let rows = flatten_panes(&sample_snapshot());
    let ids: Vec<&str> = rows.iter().map(|r| r.target.block_id.as_str()).collect();
    assert_eq!(ids, vec!["block:blocked", "block:working", "block:idle"]);
    assert_eq!(pane_subtitle(&rows[0], true), "Studio \u{00b7} Run `cargo test`?");
    assert_eq!(pane_subtitle(&rows[2], false), "~/code");
    assert_eq!(sidebar_pane_title(&rows[0]), "claude");
    assert!(matches_query(&rows[0], "studio claude"));
    assert!(!matches_query(&rows[2], "claude"));
}

#[test]
fn choose_initial_target_jumps_to_blocked_on_phone_when_requested() {
    let rows = flatten_panes(&sample_snapshot());
    assert_eq!(choose_initial_target(&rows, true, false).map(|t| t.block_id), Some("block:blocked".into()));
    assert_eq!(choose_initial_target(&rows, false, false), None);
    assert_eq!(choose_initial_target(&rows, false, true).map(|t| t.block_id), Some("block:blocked".into()));
}

#[test]
fn status_badge_formats_blocked_kind_and_tones() {
    let (_, tone, text) = status_badge(&Some("blocked".into()), &Some("permission".into()));
    assert_eq!(tone, Some(GitHubTone::Warning));
    assert_eq!(text, "Blocked \u{00b7} Permission");

    let (_, tone, text) = status_badge(&Some("working".into()), &None);
    assert_eq!(tone, Some(GitHubTone::Accent));
    assert_eq!(text, "Working");

    let (_, tone, text) = status_badge(&None, &None);
    assert_eq!(tone, None);
    assert_eq!(text, "Idle");
}

#[test]
fn classify_blocked_prompt_guards_open_chat_prompts_and_parses_verified_confirmations() {
    // 1. Exact agy review screenshot: numbered prose list above an active `> █` prompt + `? for shortcuts`
    //    must stay OpenReply and NEVER fabricate Yes/No or selector buttons.
    let agy_screen = "\
I have completed the full codebase review.\n\
If you would like me to start fixing findings:\n\
1. Security & sandbox boundaries\n\
2. High-impact functional & crash bugs\n\
3. make check & CI hygiene\n\
────────────────────────────────────────\n\
> █\n\
────────────────────────────────────────\n\
? for shortcuts\n";
    let mode = classify_blocked_prompt(Some("permission"), None, Some(agy_screen));
    assert_eq!(mode, BlockedMode::OpenReply);
    assert_eq!(attention_caption(Some("permission"), None, &mode), "Waiting for reply");

    // 2. Bottom-anchored TUI permission selector (Claude Code / agy / Codex) with active cursor.
    let tui_screen = "\
Bash command\n\
  cargo test -p icebowd\n\
Do you want to proceed?\n\
  1. Yes, allow once\n\
❯ 2. Yes, allow for this session\n\
  3. No, tell agent what to do differently\n\
Esc to cancel · ↑/↓ to choose\n";
    let tui_mode = classify_blocked_prompt(Some("permission"), Some("Run cargo test?"), Some(tui_screen));
    match &tui_mode {
        BlockedMode::VerifiedChoices { options } => {
            assert_eq!(options.len(), 3);
            assert_eq!(options[0].key_label, "1");
            assert_eq!(options[0].action, PromptAction::TuiSelect { delta: -1 });
            assert!(!options[0].is_primary);
            assert_eq!(options[1].key_label, "2");
            assert_eq!(options[1].action, PromptAction::TuiSelect { delta: 0 });
            assert!(options[1].is_primary);
            assert_eq!(options[2].key_label, "3");
            assert_eq!(options[2].action, PromptAction::TuiSelect { delta: 1 });
        }
        other => panic!("expected VerifiedChoices, got {other:?}"),
    }
    assert_eq!(
        encode_prompt_action(&PromptAction::TuiSelect { delta: -1 }, false),
        vec!["\x1b[A".to_owned(), "\r".to_owned()]
    );
    assert_eq!(
        encode_prompt_action(&PromptAction::TuiSelect { delta: 2 }, true),
        vec!["\x1bOB".to_owned(), "\x1bOB".to_owned(), "\r".to_owned()]
    );
    assert_eq!(encode_prompt_action(&PromptAction::TuiSelect { delta: 0 }, false), vec!["\r".to_owned()]);
    assert_eq!(
        super::prompt::strip_ansi(
            "\x1b_rex1;42;{\"type\":\"resize\"}\x1b\\\x1bPtmux;\x1b\\line1\x1b[12\nProceed? [y/N]"
        ),
        "line1\nProceed? [y/N]"
    );

    // 3. Classic [y/N] (N default -> neither primary) vs [Y/n] (Y default -> Send y primary).
    let yn_safe = classify_blocked_prompt(Some("permission"), None, Some("Remove 4 worktrees? [y/N] "));
    match yn_safe {
        BlockedMode::VerifiedChoices { options } => {
            assert_eq!(options.len(), 2);
            assert_eq!(options[0].label, "Send y");
            assert_eq!(options[0].action, PromptAction::Raw("y\r".into()));
            assert!(!options[0].is_primary);
            assert_eq!(options[1].label, "Send n");
            assert_eq!(options[1].action, PromptAction::Raw("n\r".into()));
        }
        other => panic!("expected [y/N] VerifiedChoices, got {other:?}"),
    }
    let yn_yes_default = classify_blocked_prompt(Some("permission"), None, Some("Continue upgrade? [Y/n]"));
    match yn_yes_default {
        BlockedMode::VerifiedChoices { options } => assert!(options[0].is_primary),
        other => panic!("expected [Y/n] VerifiedChoices, got {other:?}"),
    }

    // 4. Literal yes/no prompts (Terraform & OpenSSH) must send "yes\r" / "no\r", not "y\r".
    let tf_screen =
        "Do you want to perform these actions?\n  Only 'yes' will be accepted to approve.\n  Enter a value: ";
    match classify_blocked_prompt(Some("permission"), None, Some(tf_screen)) {
        BlockedMode::VerifiedChoices { options } => {
            assert_eq!(options[0].action, PromptAction::Raw("yes\r".into()));
            assert_eq!(options[1].action, PromptAction::Raw("no\r".into()));
        }
        other => panic!("expected terraform yes/no VerifiedChoices, got {other:?}"),
    }
    let ssh_screen = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
    match classify_blocked_prompt(Some("permission"), None, Some(ssh_screen)) {
        BlockedMode::VerifiedChoices { options } => {
            assert_eq!(options[0].action, PromptAction::Raw("yes\r".into()));
            assert_eq!(options[1].action, PromptAction::Raw("no\r".into()));
        }
        other => panic!("expected ssh yes/no VerifiedChoices, got {other:?}"),
    }

    // 5. Auth always resolves to Auth; Question always resolves to OpenReply; stale scrollback
    //    above a shell prompt stays OpenReply.
    assert_eq!(classify_blocked_prompt(Some("auth"), Some("sudo password"), Some("Proceed? [y/N]")), BlockedMode::Auth);
    assert_eq!(
        attention_caption(Some("auth"), Some("sudo password"), &BlockedMode::Auth),
        "Authentication \u{00b7} sudo password"
    );
    assert_eq!(classify_blocked_prompt(Some("question"), None, Some("Proceed? [y/N]")), BlockedMode::OpenReply);
    assert_eq!(
        classify_blocked_prompt(Some("permission"), None, Some("Proceed? [y/N]\n~/Code/Icebow % ")),
        BlockedMode::OpenReply
    );
}

#[test]
fn blocked_attention_banner_renders_mode_driven_controls_without_blind_yes_no() -> Result<(), Box<dyn std::error::Error>>
{
    use std::sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static RAW_WRITES: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    static REPLIES: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    static CHOICES: OnceLock<Arc<Mutex<Vec<PromptAction>>>> = OnceLock::new();
    static FOCUSES: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    static DISMISSES: OnceLock<Arc<AtomicUsize>> = OnceLock::new();

    let raw_writes = RAW_WRITES.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    let replies = REPLIES.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    let choices = CHOICES.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    let focuses = FOCUSES.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    let dismisses = DISMISSES.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();

    let reset_logs = || {
        raw_writes.lock().unwrap().clear();
        replies.lock().unwrap().clear();
        choices.lock().unwrap().clear();
        focuses.store(0, Ordering::Relaxed);
        dismisses.store(0, Ordering::Relaxed);
    };

    fn bench_callbacks() -> AttentionCallbacks {
        AttentionCallbacks {
            on_write_raw: std::rc::Rc::new(|bytes: &str| {
                RAW_WRITES.get().unwrap().lock().unwrap().push(bytes.to_owned());
            }),
            on_send_reply: std::rc::Rc::new(|text: String| {
                REPLIES.get().unwrap().lock().unwrap().push(text);
            }),
            on_select_choice: std::rc::Rc::new(|act: &PromptAction| {
                CHOICES.get().unwrap().lock().unwrap().push(act.clone());
            }),
            on_focus_terminal: std::rc::Rc::new(|| {
                FOCUSES.get().unwrap().fetch_add(1, Ordering::Relaxed);
            }),
            on_dismiss: std::rc::Rc::new(|| {
                DISMISSES.get().unwrap().fetch_add(1, Ordering::Relaxed);
            }),
        }
    }

    // 1. OpenReply mode on narrow 320px phone: composer + Send + Esc + Ctrl+C + Dismiss; NO Yes/No.
    reset_logs();
    #[component]
    fn OpenReplyBench() -> impl IntoElement {
        view().w(px(320.0)).child(blocked_attention_banner(
            "Waiting for reply".to_owned(),
            BlockedMode::OpenReply,
            bench_callbacks(),
        ))
    }

    let mut cfg1 = EngineConfig::new(Root::of::<OpenReplyBench>());
    cfg1.environment.os = nsh_core::platform::Os::Ios;
    cfg1.viewport = nsh_core::Size::new(Points(320.0), Points(220.0));
    let mut app1 = Headless::start(cfg1).map_err(|e| e.to_string())?;
    app1.wait_for("id:rex-reply-input")?;

    assert!(app1.screen().layout("id:rex-quick-yes")?.is_none(), "blind Yes button must not exist");
    assert!(app1.screen().layout("id:rex-quick-no")?.is_none(), "blind No button must not exist");

    let inp = app1.screen().layout("id:rex-reply-input")?.ok_or("missing reply input")?.bounds;
    let send = app1.screen().layout("id:rex-reply-send")?.ok_or("missing reply send")?.bounds;
    assert!(
        inp.origin.x.0 + inp.size.width.0 <= send.origin.x.0 + 0.5,
        "reply input and Send overlap: {inp:?}, {send:?}"
    );
    assert!(send.origin.x.0 + send.size.width.0 <= 320.5, "Send overflows 320px phone width: {send:?}");

    app1.type_text("id:rex-reply-input", "Start with 1 and 2")?;
    app1.press("id:rex-reply-send")?;
    app1.press("id:rex-quick-esc")?;
    app1.press("id:rex-quick-ctrl-c")?;
    app1.press("id:rex-attention-dismiss")?;

    assert_eq!(replies.lock().unwrap().clone(), vec!["Start with 1 and 2".to_owned()]);
    assert_eq!(raw_writes.lock().unwrap().clone(), vec!["\x1b".to_owned(), "\u{0003}".to_owned()]);
    assert_eq!(dismisses.load(Ordering::Relaxed), 1);
    drop(app1);

    // 2. VerifiedChoices mode: shows exact parsed choices + Reply… toggle to switch into composer.
    reset_logs();
    #[component]
    fn VerifiedChoicesBench() -> impl IntoElement {
        let mode = classify_blocked_prompt(
            Some("permission"),
            Some("Run cargo test?"),
            Some("Do you want to proceed?\n❯ 1. Allow once\n  2. Allow for session\n  3. Deny\n"),
        );
        view().w(px(360.0)).child(blocked_attention_banner(
            "Permission \u{00b7} Run cargo test?".to_owned(),
            mode,
            bench_callbacks(),
        ))
    }

    let mut cfg2 = EngineConfig::new(Root::of::<VerifiedChoicesBench>());
    cfg2.environment.os = nsh_core::platform::Os::Ios;
    cfg2.viewport = nsh_core::Size::new(Points(360.0), Points(240.0));
    let mut app2 = Headless::start(cfg2).map_err(|e| e.to_string())?;
    app2.wait_for("id:rex-choice-0")?;

    app2.press("id:rex-choice-1")?;
    assert_eq!(choices.lock().unwrap().clone(), vec![PromptAction::TuiSelect { delta: 1 }]);

    // Toggling Reply… reveals the free-text composer; Choices flips back.
    app2.press("id:rex-reply-toggle")?;
    app2.wait_for("id:rex-reply-input")?;
    app2.press("id:rex-choices-toggle")?;
    app2.wait_for("id:rex-choice-0")?;
    drop(app2);

    // 3. Auth mode: direct PTY focus + Cancel (^C), never plaintext input or Yes/No.
    reset_logs();
    #[component]
    fn AuthBench() -> impl IntoElement {
        view().w(px(320.0)).child(blocked_attention_banner(
            "Authentication \u{00b7} sudo password".to_owned(),
            BlockedMode::Auth,
            bench_callbacks(),
        ))
    }

    let mut cfg3 = EngineConfig::new(Root::of::<AuthBench>());
    cfg3.environment.os = nsh_core::platform::Os::Ios;
    cfg3.viewport = nsh_core::Size::new(Points(320.0), Points(180.0));
    let mut app3 = Headless::start(cfg3).map_err(|e| e.to_string())?;
    app3.wait_for("id:rex-auth-focus")?;
    assert!(app3.screen().layout("id:rex-reply-input")?.is_none(), "auth must never show plaintext input");
    assert!(app3.screen().layout("id:rex-quick-yes")?.is_none(), "auth must never show Yes");
    app3.press("id:rex-auth-focus")?;
    assert_eq!(focuses.load(Ordering::Relaxed), 1);
    assert!(raw_writes.lock().unwrap().is_empty(), "focusing auth terminal must not send bytes");
    app3.press("id:rex-quick-ctrl-c")?;
    assert_eq!(raw_writes.lock().unwrap().clone(), vec!["\u{0003}".to_owned()]);
    Ok(())
}

#[test]
fn build_handoff_prompt_includes_metadata_osc7501_and_tail() {
    let target = RexTarget {
        host_id: "studio".into(),
        host_label: "Studio".into(),
        session_id: "sess:1".into(),
        session_label: "main".into(),
        block_id: "block:blocked".into(),
        block_label: "claude".into(),
    };
    let snap = RexPaneSnapshot {
        host_id: "studio".into(),
        host: "Studio".into(),
        session_id: "sess:1".into(),
        session_label: "main".into(),
        block_id: "block:blocked".into(),
        block_label: "claude".into(),
        title: Some("claude".into()),
        pwd: Some("/Users/dev/icebow".into()),
        program_state: Some("blocked".into()),
        program_kind: Some("permission".into()),
        program_detail: Some("Run `cargo test`?".into()),
        output: "compiling...\nAllow running cargo test? (y/n)\n".into(),
        ..RexPaneSnapshot::default()
    };
    let prompt = build_handoff_prompt(&target, Some(&snap));
    assert!(prompt.contains("main / claude"));
    assert!(prompt.contains("Studio"));
    assert!(prompt.contains("sess:1"));
    assert!(prompt.contains("block:blocked"));
    assert!(prompt.contains("/Users/dev/icebow"));
    assert!(prompt.contains("blocked (permission): Run `cargo test`?"));
    assert!(prompt.contains("Allow running cargo test? (y/n)"));
    assert!(prompt.contains("message_rex"));
}

#[test]
fn match_project_for_pwd_picks_most_specific_project() {
    let projects = vec![
        (ProjectId("p1".into()), "/Users/dev/code".into(), "~/code".into()),
        (ProjectId("p2".into()), "/Users/dev/code/icebow".into(), "~/code/icebow".into()),
    ];
    assert_eq!(match_project_for_pwd(&projects, Some("~/code/icebow/crates/icebowd")), Some(ProjectId("p2".into())));
    assert_eq!(
        match_project_for_pwd(&projects, Some("file://RockyMac.local/Users/dev/code/icebow/src")),
        Some(ProjectId("p2".into()))
    );
    assert_eq!(match_project_for_pwd(&projects, Some("/Users/dev/code")), Some(ProjectId("p1".into())));
    assert_eq!(match_project_for_pwd(&projects, Some("/Users/dev/other")), None);
    assert_eq!(match_project_for_pwd(&projects, Some("~/code/icebow-extra")), Some(ProjectId("p1".into())));
}

#[test]
fn new_pane_form_renders_cleanly_on_phone_width_and_submits() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Arc, Mutex, OnceLock};

    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    type StartCall = (String, Option<String>, Option<String>, Option<String>);
    static STARTED: OnceLock<Arc<Mutex<Vec<StartCall>>>> = OnceLock::new();
    let started = STARTED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    started.lock().unwrap().clear();

    #[component]
    fn NewPaneBench() -> impl IntoElement {
        let log = STARTED.get().unwrap().clone();
        type RemotePicker = (fn() -> Option<Listing>, fn(Option<SharedString>));
        let no_remote: Option<RemotePicker> = None;
        view().w(px(390.0)).h(px(640.0)).child(new_pane_form(
            vec![("studio".into(), "Studio".into(), None), ("bwg".into(), "BWG".into(), Some("cloud".into()))],
            None,
            vec![
                FolderChoice { name: "Icebow".into(), path: "/Users/dev/Icebow".into(), display: "~/Icebow".into() },
                FolderChoice { name: "Rex".into(), path: "/Users/dev/Rex".into(), display: "~/Rex".into() },
            ],
            false,
            None,
            Some(std::rc::Rc::new(|cwd: Signal<String>| {
                cwd.set("/Users/dev/Picked".into());
            })),
            no_remote,
            || {},
            move |host, label, cwd, cmd| {
                log.lock().unwrap().push((host, label, cwd, cmd));
            },
        ))
    }

    let mut config = EngineConfig::new(Root::of::<NewPaneBench>());
    config.viewport = nsh_core::Size::new(Points(390.0), Points(640.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-new-submit")?;

    let cancel = app.screen().layout("id:rex-new-cancel")?.ok_or("missing cancel")?.bounds;
    let submit = app.screen().layout("id:rex-new-submit")?.ok_or("missing submit")?.bounds;
    let cwd_inp = app.screen().layout("id:rex-new-cwd")?.ok_or("missing cwd input")?.bounds;
    let browse = app.screen().layout("id:rex-new-cwd-browse")?.ok_or("missing browse button")?.bounds;
    assert!(
        cancel.origin.x.0 + cancel.size.width.0 <= submit.origin.x.0 + 0.5,
        "Cancel and Submit overlap: {cancel:?}, {submit:?}"
    );
    assert!(
        cwd_inp.origin.x.0 + cwd_inp.size.width.0 <= browse.origin.x.0 + 0.5,
        "Working folder input and Browse button overlap: {cwd_inp:?}, {browse:?}"
    );

    // Selecting a known project folder chip populates cwd and submits it.
    app.press("id:rex-new-cwd-choice-0")?;
    app.press("id:rex-new-submit")?;

    // Pressing Browse… picks a folder via the folder chooser callback.
    app.press("id:rex-new-cwd-browse")?;
    app.press("id:rex-new-submit")?;

    let recorded = started.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            ("studio".to_owned(), None, Some("/Users/dev/Icebow".to_owned()), None),
            ("studio".to_owned(), None, Some("/Users/dev/Picked".to_owned()), None),
        ]
    );
    Ok(())
}

#[test]
fn group_sessions_aggregates_panes_preserves_order_and_picks_blocked_primary() {
    let sessions = group_sessions(&sample_snapshot());
    assert_eq!(sessions.len(), 1);
    let sess = &sessions[0];
    assert_eq!(sess.session_id, "sess:1");
    assert_eq!(sidebar_session_title(sess), "main");
    assert_eq!(sess.aggregate_state(), RexRowState::Blocked);
    assert!(sess.aggregate_state().is_attention());
    assert_eq!(sess.primary_pane().map(|p| p.target.block_id.as_str()), Some("block:blocked"));
    // Server block order is preserved inside the session for stable pane tabs (non-terminal skipped).
    let tab_ids: Vec<&str> = sess.panes.iter().map(|p| p.target.block_id.as_str()).collect();
    assert_eq!(tab_ids, vec!["block:idle", "block:blocked", "block:working"]);
    assert!(matches_session_query(sess, "studio claude"));
    assert!(matches_session_query(sess, "main cargo"));
    assert!(!matches_session_query(sess, "nonexistent"));
}

#[test]
fn disambiguate_pane_titles_numbers_duplicates_and_preserves_distinct_names() {
    let make = |id: &str, block_label: &str, title: Option<&str>| RexPaneRow {
        target: RexTarget {
            host_id: "rockymac-rex".into(),
            host_label: "rockymac-rex".into(),
            session_id: "sess:1".into(),
            session_label: "drifting-savanna".into(),
            block_id: id.into(),
            block_label: block_label.into(),
        },
        title: title.map(str::to_owned),
        pwd: Some("~".into()),
        program_state: None,
        program_kind: None,
        program_detail: None,
        process: None,
        process_ancestors: Vec::new(),
    };
    let same = vec![
        make("b1", "shell", Some("zsh ~")),
        make("b2", "shell", Some("zsh ~")),
        make("b3", "shell", Some("zsh ~")),
    ];
    assert_eq!(disambiguate_pane_titles(&same), vec!["shell 1", "shell 2", "shell 3"]);

    let mixed =
        vec![make("b1", "", Some("zsh ~")), make("b2", "", Some("zsh ~")), make("b3", "claude", Some("claude"))];
    assert_eq!(disambiguate_pane_titles(&mixed), vec!["zsh ~ 1", "zsh ~ 2", "claude"]);
}

#[test]
fn top_bar_panes_collapses_to_add_for_one_pane_and_renders_inline_tabs_for_multiple()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{BAR, BarTitle, bar_row};

    static PICKED: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    static CLOSED: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    static ADDED: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    let picked = PICKED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    let closed = CLOSED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    let added = ADDED.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    picked.lock().unwrap().clear();
    closed.lock().unwrap().clear();
    added.store(0, Ordering::Relaxed);

    // 1. Single pane: bar shows `Studio / main · shell` + quiet `+`, no tab pills, ample drag space.
    #[component]
    fn SinglePaneBarBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let add_count = ADDED.get().unwrap().clone();
            let sessions = group_sessions(&sample_snapshot());
            let one = vec![sessions[0].panes[0].clone()];
            let extra = top_bar_panes_strip(
                one,
                "block:idle".into(),
                || false,
                |_| {},
                move || {
                    add_count.fetch_add(1, Ordering::Relaxed);
                },
                |_| {},
            );
            view().w(px(760.0)).h(px(BAR)).child(bar_row(
                view().w(px(48.0)).h(px(28.0)).test_id("lead-slot"),
                || BarTitle::rex("Studio", "main \u{00b7} shell"),
                || false,
                extra,
                view().w(px(84.0)).h(px(28.0)).test_id("trail-slot"),
            ))
        })
    }

    let mut cfg1 = EngineConfig::new(Root::of::<SinglePaneBarBench>());
    cfg1.environment.os = Os::MacOs;
    cfg1.viewport = nsh_core::Size::new(Points(760.0), Points(64.0));
    let mut app1 = Headless::start(cfg1).map_err(|e| e.to_string())?;
    app1.wait_for("id:rex-pane-add")?;

    let title1 = app1.screen().layout("id:bar-title")?.ok_or("missing bar-title")?.bounds;
    let add1 = app1.screen().layout("id:rex-pane-add")?.ok_or("missing single-pane +")?.bounds;
    let trail1 = app1.screen().layout("id:trail-slot")?.ok_or("missing trail-slot")?.bounds;
    assert!(app1.screen().layout("id:rex-pane-tabs")?.is_none(), "single pane must not render tab strip");
    assert!(app1.screen().layout("id:rex-pane-tab-block:idle")?.is_none(), "single pane must not render tab pill");
    assert!(
        title1.origin.x.0 + title1.size.width.0 <= add1.origin.x.0 + 0.5,
        "title and + overlap: {title1:?}, {add1:?}"
    );
    assert!(
        add1.origin.x.0 + add1.size.width.0 + 40.0 <= trail1.origin.x.0,
        "should leave empty window-drag space between + and trailing tools: {add1:?}, {trail1:?}"
    );
    app1.press("id:rex-pane-add")?;
    assert_eq!(added.load(Ordering::Relaxed), 1);
    drop(app1);

    // 2. Multiple panes: inline tabs + `+` inside the 44px top bar beside `Studio / main`.
    #[component]
    fn MultiPaneBarBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let pick_log = PICKED.get().unwrap().clone();
            let close_log = CLOSED.get().unwrap().clone();
            let add_count = ADDED.get().unwrap().clone();
            let sessions = group_sessions(&sample_snapshot());
            let panes = sessions[0].panes.clone();
            let extra = top_bar_panes_strip(
                panes,
                "block:idle".into(),
                || false,
                move |target| {
                    pick_log.lock().unwrap().push(target.block_id);
                },
                move || {
                    add_count.fetch_add(1, Ordering::Relaxed);
                },
                move |target| {
                    close_log.lock().unwrap().push(target.block_id);
                },
            );
            view().w(px(860.0)).h(px(BAR)).child(bar_row(
                view().w(px(48.0)).h(px(28.0)).test_id("lead-slot"),
                || BarTitle::rex("Studio", "main"),
                || false,
                extra,
                view().w(px(84.0)).h(px(28.0)).test_id("trail-slot"),
            ))
        })
    }

    let mut cfg2 = EngineConfig::new(Root::of::<MultiPaneBarBench>());
    cfg2.environment.os = Os::MacOs;
    cfg2.viewport = nsh_core::Size::new(Points(860.0), Points(64.0));
    let mut app2 = Headless::start(cfg2).map_err(|e| e.to_string())?;
    app2.wait_for("id:rex-pane-tab-block:idle")?;

    let title2 = app2.screen().layout("id:bar-title")?.ok_or("missing bar-title")?.bounds;
    let t1 = app2.screen().layout("id:rex-pane-tab-block:idle")?.ok_or("missing tab 1")?.bounds;
    let t2 = app2.screen().layout("id:rex-pane-tab-block:blocked")?.ok_or("missing tab 2")?.bounds;
    let t3 = app2.screen().layout("id:rex-pane-tab-block:working")?.ok_or("missing tab 3")?.bounds;
    let add2 = app2.screen().layout("id:rex-pane-add")?.ok_or("missing add")?.bounds;
    let trail2 = app2.screen().layout("id:trail-slot")?.ok_or("missing trail-slot")?.bounds;

    assert!(title2.origin.x.0 + title2.size.width.0 <= t1.origin.x.0 + 0.5, "Title and tab 1 overlap");
    assert!(t1.origin.x.0 + t1.size.width.0 <= t2.origin.x.0 + 0.5, "Tab 1 and 2 overlap: {t1:?}, {t2:?}");
    assert!(t2.origin.x.0 + t2.size.width.0 <= t3.origin.x.0 + 0.5, "Tab 2 and 3 overlap: {t2:?}, {t3:?}");
    assert!(t3.origin.x.0 + t3.size.width.0 <= add2.origin.x.0 + 0.5, "Tab 3 and + overlap: {t3:?}, {add2:?}");
    assert!(
        add2.origin.x.0 + add2.size.width.0 <= trail2.origin.x.0 + 0.5,
        "+ and trail overlap: {add2:?}, {trail2:?}"
    );
    assert!(t1.origin.y.0 + t1.size.height.0 <= BAR + 0.5, "Tabs must fit inside 44px bar: {t1:?}");

    app2.press("id:rex-pane-tab-block:blocked")?;
    app2.press("id:rex-pane-add")?;
    app2.press("id:rex-pane-close-block:working")?;

    assert_eq!(picked.lock().unwrap().clone(), vec!["block:blocked".to_owned()]);
    assert_eq!(added.load(Ordering::Relaxed), 2);
    assert_eq!(closed.lock().unwrap().clone(), vec!["block:working".to_owned()]);
    drop(app2);

    // 3. Narrow desktop bar with 5 tabs: tabs scroll cleanly without colliding with trailing tools.
    #[component]
    fn NarrowMultiPaneBarBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let base = group_sessions(&sample_snapshot())[0].panes.clone();
            let mut five = base.clone();
            for extra_idx in 4..=5 {
                let mut p = base[0].clone();
                p.target.block_id = format!("block:extra-{extra_idx}");
                p.target.block_label = format!("server-{extra_idx}");
                five.push(p);
            }
            let extra = top_bar_panes_strip(five, "block:idle".into(), || false, |_| {}, || {}, |_| {});
            view().w(px(560.0)).h(px(BAR)).child(bar_row(
                view().w(px(48.0)).h(px(28.0)).test_id("lead-slot"),
                || BarTitle::rex("Studio", "main"),
                || false,
                extra,
                view().w(px(84.0)).h(px(28.0)).test_id("trail-slot"),
            ))
        })
    }

    let mut cfg3 = EngineConfig::new(Root::of::<NarrowMultiPaneBarBench>());
    cfg3.environment.os = Os::MacOs;
    cfg3.viewport = nsh_core::Size::new(Points(560.0), Points(64.0));
    let mut app3 = Headless::start(cfg3).map_err(|e| e.to_string())?;
    app3.wait_for("id:rex-pane-add")?;

    let title3 = app3.screen().layout("id:bar-title")?.ok_or("missing narrow bar-title")?.bounds;
    let strip3 = app3.screen().layout("id:rex-pane-tabs")?.ok_or("missing narrow tabs strip")?.bounds;
    let add3 = app3.screen().layout("id:rex-pane-add")?.ok_or("missing narrow +")?.bounds;
    let trail3 = app3.screen().layout("id:trail-slot")?.ok_or("missing narrow trail")?.bounds;
    assert!(title3.size.width.0 >= 40.0, "title should remain visible on narrow desktop: {title3:?}");
    assert!(
        strip3.origin.x.0 + strip3.size.width.0 <= trail3.origin.x.0 + 0.5,
        "tabs strip must not overflow into trailing tools: {strip3:?}, {trail3:?}"
    );
    assert!(
        add3.origin.x.0 + add3.size.width.0 <= trail3.origin.x.0 + 0.5,
        "pinned + button must stay clear of trailing tools: {add3:?}, {trail3:?}"
    );
    Ok(())
}

#[test]
fn mobile_tool_bar_and_direction_wheel_stay_above_keyboard_in_nav_stack() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::{
        screens::terminal::keys,
        ui::{PageBar, Top, frame, leave_room_underneath, stack, stacked, steps_aside},
    };

    #[component]
    fn MobileRexBench() -> impl IntoElement {
        leave_room_underneath();
        let modifiers = signal(keys::Modifiers::default());
        let bar = keys::bar_for(|_| {}, || false, modifiers);
        let rex_body = view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(nsh_base::terminal().flex_1().min_h(px(0.0))))
            .child(bar);
        let under = stacked("under", None, || {}, view().flex_1());
        let over =
            stacked("rex-page", Some(PageBar::new(|| "drifting-savanna \u{00b7} shell".into())), || {}, rex_body);
        let foot = steps_aside(|| true, view().h(px(56.0)));
        frame(
            Top::<View>::System,
            stack(under, Some(over)),
            None::<View>,
            || true,
            None::<View>,
            || false,
            None::<View>,
            foot,
            None::<View>,
        )
    }

    let mut config = EngineConfig::new(Root::of::<MobileRexBench>());
    config.environment.os = Os::Ios;
    config.environment.keyboard_height = Points(327.0);
    config.viewport = nsh_core::Size::new(Points(393.0), Points(852.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:terminal-key-bar")?;

    let bar = app.screen().layout("id:terminal-key-bar")?.ok_or("missing terminal-key-bar")?.bounds;
    let wheel = app.screen().layout("id:terminal-direction-wheel")?.ok_or("missing terminal-direction-wheel")?.bounds;
    let fade = app.screen().layout("id:touch-line-fade")?;

    assert!(
        fade.is_none_or(|f| f.bounds.size.height.0 <= 0.5),
        "touch-line-fade must hide while Rex is active so it does not paint over the key bar: {fade:?}"
    );
    assert!(bar.size.width.0 > 350.0, "bar too narrow: {bar:?}");
    assert!(bar.size.height.0 >= 44.0, "bar too short: {bar:?}");
    assert!(
        bar.origin.y.0 + bar.size.height.0 <= 852.0 - 327.0 + 0.5,
        "bar covered by keyboard (keyboard top = 525): {bar:?}"
    );
    assert!(wheel.size.width.0 >= 44.0 && wheel.size.height.0 >= 44.0, "wheel target too small: {wheel:?}");
    assert!(wheel.origin.x.0 + wheel.size.width.0 <= 393.0 + 0.5, "wheel overflows right edge: {wheel:?}");

    app.set_environment("Dismiss keyboard", |env| env.keyboard_height = Points(0.0))?;
    app.wait_for_gone("id:terminal-key-bar", std::time::Duration::from_secs(1))?;
    assert!(app.screen().layout("id:terminal-direction-wheel")?.is_none());
    app.set_environment("Show keyboard", |env| env.keyboard_height = Points(327.0))?;
    app.wait_for("id:terminal-direction-wheel")?;
    Ok(())
}

#[test]
fn ipad_split_pane_with_magic_keyboard_hides_bottom_fade_and_keeps_terminal_unobscured()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::{
        screens::terminal::keys,
        ui::{PageBar, Top, frame, leave_room_underneath, stack, stacked, steps_aside},
    };

    #[component]
    fn IpadMagicKeyboardRexBench() -> impl IntoElement {
        leave_room_underneath();
        let modifiers = signal(keys::Modifiers::default());
        let bar = keys::bar_for(|_| {}, || false, modifiers);
        let rex_body = view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(nsh_base::terminal().test_id("ipad-rex-term").flex_1().min_h(px(0.0))),
            )
            .child(bar);
        let side = stacked("side", Some(PageBar::new(|| "Sessions".into())), || {}, view().flex_1());
        let pane = stacked("pane", Some(PageBar::new(|| "rockymac-rex / drifting-savanna".into())), || {}, rex_body);
        let foot = steps_aside(|| true, view().h(px(88.0)));
        frame(
            Top::<View>::System,
            stack(side, None::<View>),
            stack(pane, None::<View>),
            || true,
            None::<View>,
            || false,
            None::<View>,
            foot,
            None::<View>,
        )
    }

    let mut config = EngineConfig::new(Root::of::<IpadMagicKeyboardRexBench>());
    config.environment.os = Os::Ios;
    config.environment.keyboard_height = Points(0.0);
    config.viewport = nsh_core::Size::new(Points(1376.0), Points(1032.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:ipad-rex-term")?;
    assert!(app.screen().layout("id:terminal-key-bar")?.is_none());
    assert!(app.screen().layout("id:terminal-direction-wheel")?.is_none());
    let term = app.screen().layout("id:ipad-rex-term")?.ok_or("missing ipad-rex-term")?.bounds;
    let fade = app.screen().layout("id:touch-line-fade")?;

    assert!(
        fade.is_none_or(|f| f.bounds.size.height.0 <= 0.5),
        "touch-line-fade must stay hidden on iPad with Magic Keyboard so bottom terminal lines are never blacked out: {fade:?}"
    );
    assert!(term.origin.y.0 + term.size.height.0 <= 1032.5, "terminal overflows iPad viewport: {term:?}");
    Ok(())
}

#[test]
fn mobile_terminal_tab_dock_and_minimap_stay_above_key_bar_and_keyboard() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::{
        screens::terminal::keys,
        ui::{
            Icon, MinimapPulse, PageBar, TerminalDockTab, Top, frame, leave_room_underneath, stack, stacked,
            steps_aside, terminal_minimap_hud, terminal_tab_dock,
        },
    };

    #[component]
    fn MobileDockBench() -> impl IntoElement {
        leave_room_underneath();
        let modifiers = signal(keys::Modifiers::default());
        let active = signal(0_usize);
        let minimap = MinimapPulse::new();
        minimap.pulse();
        let tabs = computed(|| {
            vec![
                TerminalDockTab {
                    key: "p1".into(),
                    title: "shell 1".into(),
                    icon: Icon::Terminal,
                    status_dot: None,
                    pinned: false,
                    panes: 1,
                    split_rects: Vec::new(),
                    test_id: Some("rex-pane-tab-p1".into()),
                },
                TerminalDockTab {
                    key: "p2".into(),
                    title: "claude, working".into(),
                    icon: Icon::Terminal,
                    status_dot: None,
                    pinned: false,
                    panes: 1,
                    split_rects: Vec::new(),
                    test_id: Some("rex-pane-tab-p2".into()),
                },
            ]
        });
        let dock = terminal_tab_dock(
            move || tabs.get(),
            move || active.get(),
            || false,
            "Session panes",
            "New pane",
            "rex-pane-add",
            move |idx| {
                active.set(idx);
                minimap.pulse();
            },
            move |_| minimap.pulse(),
            || {},
        );
        let bar = keys::bar_for(|_| {}, || false, modifiers);
        let rex_body = view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                view()
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(nsh_base::terminal().test_id("mobile-rex-term").flex_1().min_h(px(0.0)))
                    .child(terminal_minimap_hud(
                        move || tabs.get(),
                        move || active.get(),
                        move || minimap.is_visible(),
                    )),
            )
            .child(dock)
            .child(bar);
        let under = stacked("under", None, || {}, view().flex_1());
        let over =
            stacked("rex-page", Some(PageBar::new(|| "drifting-savanna \u{00b7} shell".into())), || {}, rex_body);
        let foot = steps_aside(|| true, view().h(px(56.0)));
        frame(
            Top::<View>::System,
            stack(under, Some(over)),
            None::<View>,
            || true,
            None::<View>,
            || false,
            None::<View>,
            foot,
            None::<View>,
        )
    }

    let mut config = EngineConfig::new(Root::of::<MobileDockBench>());
    config.environment.os = Os::Ios;
    config.environment.keyboard_height = Points(327.0);
    config.viewport = nsh_core::Size::new(Points(393.0), Points(852.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:terminal-tab-dock")?;
    app.wait_for("id:terminal-minimap-hud")?;
    app.wait_for("id:terminal-key-bar")?;

    let term = app.screen().layout("id:mobile-rex-term")?.ok_or("missing term")?.bounds;
    let dock = app.screen().layout("id:terminal-tab-dock")?.ok_or("missing dock")?.bounds;
    let bar = app.screen().layout("id:terminal-key-bar")?.ok_or("missing key bar")?.bounds;
    let hud = app.screen().layout("id:terminal-minimap-hud")?.ok_or("missing hud")?.bounds;

    assert!(term.origin.y.0 + term.size.height.0 <= dock.origin.y.0 + 0.5, "terminal must not overlap dock");
    assert!(dock.origin.y.0 + dock.size.height.0 <= bar.origin.y.0 + 0.5, "dock must sit above key bar");
    assert!(bar.origin.y.0 + bar.size.height.0 <= 852.0 - 327.0 + 0.5, "key bar must stay above keyboard");
    assert!(hud.origin.x.0 > 200.0 && hud.origin.y.0 >= term.origin.y.0, "minimap floats inside terminal top-right");

    app.press("id:rex-pane-tab-p2")?;
    Ok(())
}

#[test]
fn mobile_pane_menu_places_continue_in_icebow_first_in_actions() {
    let sessions = group_sessions(&sample_snapshot());
    let panes = sessions[0].panes.clone();
    let sections = mobile_pane_menu_items(&panes, "block:blocked", true, false, false);
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[0].label, "Panes");
    assert_eq!(sections[1].label, "Actions");

    let ids: Vec<&str> = sections[1].items.iter().map(|it| it.id.as_str()).collect();
    assert_eq!(ids, vec!["act:continue", "act:add", "act:split-right", "act:split-down", "act:reconnect", "act:close"]);
    assert_eq!(sections[1].items[0].label, "Continue in Icebow");
    assert_eq!(sections[1].items[0].icon.as_deref(), Some("arrow.up.right.square"));
    assert!(sections[1].items[4].disabled);
    assert!(sections[1].items[5].destructive);
}

#[test]
fn context_strip_shows_quiet_ghost_continue_on_desktop_and_omits_it_inline_on_iphone()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{
        rc::Rc,
        sync::{
            Arc, OnceLock,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static CONTINUED: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    static ADDED: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    let continued = CONTINUED.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    let added = ADDED.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    continued.store(0, Ordering::Relaxed);
    added.store(0, Ordering::Relaxed);

    fn make_strip(width: f32, show_continue: bool, can_float: bool) -> View {
        let cont = CONTINUED.get().unwrap().clone();
        let add = ADDED.get().unwrap().clone();
        let copied = signal(false);
        let sessions = group_sessions(&sample_snapshot());
        let panes = sessions[0].panes.clone();
        let tabs = computed(move || panes.clone());
        view().w(px(width)).h(px(80.0)).child(context_strip_view(
            true,
            show_continue,
            "~/code/icebow".into(),
            false,
            false,
            false,
            can_float,
            None,
            copied,
            || false,
            || true,
            || {},
            Rc::new(|| {}),
            Rc::new(move || {
                cont.fetch_add(1, Ordering::Relaxed);
            }),
            Rc::new(|| {}),
            "block:idle".into(),
            tabs,
            Rc::new(|_| {}),
            Rc::new(move || {
                add.fetch_add(1, Ordering::Relaxed);
            }),
            Rc::new(|| {}),
            Rc::new(|| {}),
            Rc::new(|| {}),
            Rc::new(|| {}),
            Rc::new(|| {}),
        ))
    }

    #[component]
    fn DesktopContextStripBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| make_strip(720.0, true, false))
    }

    #[component]
    fn DesktopSplitContextStripBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| make_strip(720.0, true, true))
    }

    #[component]
    fn DesktopShellContextStripBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| make_strip(720.0, false, false))
    }

    #[component]
    fn IosContextStripBench() -> impl IntoElement {
        make_strip(390.0, true, false)
    }

    #[component]
    fn IpadContextStripBench() -> impl IntoElement {
        make_strip(920.0, true, false)
    }

    let mut desktop_cfg = EngineConfig::new(Root::of::<DesktopContextStripBench>());
    desktop_cfg.environment.os = Os::MacOs;
    desktop_cfg.viewport = nsh_core::Size::new(Points(720.0), Points(80.0));
    let mut desktop = Headless::start(desktop_cfg).map_err(|e| e.to_string())?;
    desktop.wait_for("id:rex-continue-icebow")?;

    assert!(desktop.screen().layout("id:rex-fit-size")?.is_none());
    assert!(
        desktop.screen().layout("id:rex-copy-output")?.is_none(),
        "desktop context strip replaces Copy with Float pane"
    );
    let cont_b = desktop.screen().layout("id:rex-continue-icebow")?.ok_or("missing desktop continue")?.bounds;
    let refresh_b = desktop.screen().layout("id:rex-refresh-pane")?.ok_or("missing desktop refresh")?.bounds;
    let sr_b = desktop.screen().layout("id:rex-split-right")?.ok_or("missing desktop split-right")?.bounds;
    let sd_b = desktop.screen().layout("id:rex-split-down")?.ok_or("missing desktop split-down")?.bounds;
    assert!(
        desktop.screen().layout("id:rex-float-pane")?.is_none(),
        "single-pane context strip must hide Float instead of rendering a disabled icon"
    );
    assert!(desktop.screen().layout("id:rex-mobile-panes-menu")?.is_none());
    assert!(cont_b.size.height.0 <= 26.0, "Continue button should stay compact (Size::Xs): {cont_b:?}");
    assert!(cont_b.origin.x.0 + cont_b.size.width.0 <= refresh_b.origin.x.0 + 0.5, "Continue precedes Refresh");
    assert!(refresh_b.origin.x.0 + refresh_b.size.width.0 <= sr_b.origin.x.0 + 0.5, "Refresh precedes Split right");
    assert!(sr_b.origin.x.0 + sr_b.size.width.0 <= sd_b.origin.x.0 + 0.5, "Split right precedes Split down");

    desktop.press("id:rex-continue-icebow")?;
    assert_eq!(continued.load(Ordering::Relaxed), 1);

    // Desktop multi-pane strip: Float appears to the left of Split right / Split down so Split stays anchored.
    let mut split_cfg = EngineConfig::new(Root::of::<DesktopSplitContextStripBench>());
    split_cfg.environment.os = Os::MacOs;
    split_cfg.viewport = nsh_core::Size::new(Points(720.0), Points(80.0));
    let mut split_desktop = Headless::start(split_cfg).map_err(|e| e.to_string())?;
    split_desktop.wait_for("id:rex-float-pane")?;
    let split_refresh = split_desktop.screen().layout("id:rex-refresh-pane")?.ok_or("missing split refresh")?.bounds;
    let split_float = split_desktop.screen().layout("id:rex-float-pane")?.ok_or("missing split float")?.bounds;
    let split_sr = split_desktop.screen().layout("id:rex-split-right")?.ok_or("missing split split-right")?.bounds;
    let split_sd = split_desktop.screen().layout("id:rex-split-down")?.ok_or("missing split split-down")?.bounds;
    assert!(
        split_refresh.origin.x.0 + split_refresh.size.width.0 <= split_float.origin.x.0 + 0.5,
        "Refresh precedes Float"
    );
    assert!(
        split_float.origin.x.0 + split_float.size.width.0 <= split_sr.origin.x.0 + 0.5,
        "Float precedes Split right"
    );
    assert!(
        split_sr.origin.x.0 + split_sr.size.width.0 <= split_sd.origin.x.0 + 0.5,
        "Split right precedes Split down"
    );
    assert!(
        (sr_b.origin.x.0 - split_sr.origin.x.0).abs() < 0.5 && (sd_b.origin.x.0 - split_sd.origin.x.0).abs() < 0.5,
        "showing Float must not push Split right / Split down left: single=({sr_b:?}, {sd_b:?}), split=({split_sr:?}, {split_sd:?})"
    );

    // Desktop plain shell pane: inline Continue is hidden while Refresh and layout buttons stay in order.
    let mut shell_cfg = EngineConfig::new(Root::of::<DesktopShellContextStripBench>());
    shell_cfg.environment.os = Os::MacOs;
    shell_cfg.viewport = nsh_core::Size::new(Points(720.0), Points(80.0));
    let mut shell_desktop = Headless::start(shell_cfg).map_err(|e| e.to_string())?;
    shell_desktop.wait_for("id:rex-refresh-pane")?;
    assert!(
        shell_desktop.screen().layout("id:rex-continue-icebow")?.is_none(),
        "Continue must be hidden inline on desktop for non-agent shell panes"
    );
    assert!(shell_desktop.screen().layout("id:rex-copy-output")?.is_none());
    assert!(shell_desktop.screen().layout("id:rex-float-pane")?.is_none(), "single-pane shell strip must hide Float");
    let shell_refresh = shell_desktop.screen().layout("id:rex-refresh-pane")?.ok_or("missing shell refresh")?.bounds;
    let shell_sr = shell_desktop.screen().layout("id:rex-split-right")?.ok_or("missing shell split-right")?.bounds;
    let shell_sd = shell_desktop.screen().layout("id:rex-split-down")?.ok_or("missing shell split-down")?.bounds;
    assert!(shell_refresh.origin.x.0 + shell_refresh.size.width.0 <= shell_sr.origin.x.0 + 0.5);
    assert!(shell_sr.origin.x.0 + shell_sr.size.width.0 <= shell_sd.origin.x.0 + 0.5);

    // iPhone: Continue is omitted from the inline strip (lives in the ••• menu) so pwd has room.
    let mut ios_cfg = EngineConfig::new(Root::of::<IosContextStripBench>());
    ios_cfg.environment.os = Os::Ios;
    ios_cfg.viewport = nsh_core::Size::new(Points(390.0), Points(80.0));
    let mut ios = Headless::start(ios_cfg).map_err(|e| e.to_string())?;
    ios.wait_for("id:rex-mobile-panes-menu")?;

    assert!(ios.screen().layout("id:rex-continue-icebow")?.is_none(), "Continue must not appear inline on iPhone");
    assert!(ios.screen().layout("id:rex-refresh-pane")?.is_none());
    assert!(ios.screen().layout("id:rex-pane-add")?.is_none(), "iPhone keeps + in the bottom dock, not inline");
    let pwd_b = ios.screen().layout("id:rex-context-pwd")?.ok_or("missing ios pwd")?.bounds;
    assert!(ios.screen().layout("id:rex-fit-size")?.is_none());
    let ios_copy = ios.screen().layout("id:rex-copy-output")?.ok_or("missing ios copy")?.bounds;
    let ios_menu = ios.screen().layout("id:rex-mobile-panes-menu")?.ok_or("missing ios menu")?.bounds;

    assert!(pwd_b.size.width.0 >= 40.0, "iPhone pwd path should remain readable: {pwd_b:?}");
    assert!(ios_copy.origin.x.0 + ios_copy.size.width.0 <= ios_menu.origin.x.0 + 0.5, "iPhone Copy and Menu overlap");
    assert!(ios_menu.origin.x.0 + ios_menu.size.width.0 <= 390.5, "iPhone menu overflows viewport: {ios_menu:?}");
    assert!(ios_menu.size.width.0 >= 44.0 && ios_menu.size.height.0 >= 44.0, "iPhone menu target < 44pt: {ios_menu:?}");

    // iPad (`panes()`): exposes `+` inline in the context strip so the bottom edge stays uncluttered.
    let mut ipad_cfg = EngineConfig::new(Root::of::<IpadContextStripBench>());
    ipad_cfg.environment.os = Os::Ios;
    ipad_cfg.environment.idiom = nsh_core::platform::Idiom::Pad;
    ipad_cfg.viewport = nsh_core::Size::new(Points(920.0), Points(80.0));
    let mut ipad = Headless::start(ipad_cfg).map_err(|e| e.to_string())?;
    ipad.wait_for("id:rex-pane-add")?;

    let ipad_copy = ipad.screen().layout("id:rex-copy-output")?.ok_or("missing ipad copy")?.bounds;
    let ipad_add = ipad.screen().layout("id:rex-pane-add")?.ok_or("missing ipad add")?.bounds;
    let ipad_menu = ipad.screen().layout("id:rex-mobile-panes-menu")?.ok_or("missing ipad menu")?.bounds;
    assert!(ipad_add.size.width.0 >= 44.0 && ipad_add.size.height.0 >= 44.0, "iPad + target < 44pt: {ipad_add:?}");
    assert!(ipad_copy.origin.x.0 + ipad_copy.size.width.0 <= ipad_add.origin.x.0 + 0.5, "Copy and + overlap");
    assert!(ipad_add.origin.x.0 + ipad_add.size.width.0 <= ipad_menu.origin.x.0 + 0.5, "+ and Menu overlap");
    ipad.press("id:rex-pane-add")?;
    assert_eq!(added.load(Ordering::Relaxed), 1);
    Ok(())
}

#[test]
fn pane_shows_continue_button_only_for_agent_panes() {
    let sessions = group_sessions(&sample_snapshot());
    let idle_shell = &sessions[0].panes[0];
    let blocked_agent = &sessions[0].panes[1];
    assert!(!pane_shows_continue_button(&idle_shell.target, Some(idle_shell), None));
    assert!(pane_shows_continue_button(&blocked_agent.target, Some(blocked_agent), None));

    // Snapshot fallback when active_pane row isn't loaded yet.
    let shell_target = RexTarget {
        host_id: "rockymac-rex".into(),
        host_label: "rockymac-rex".into(),
        session_id: "sess:1".into(),
        session_label: "Icebow".into(),
        block_id: "block:1".into(),
        block_label: "shell".into(),
    };
    let shell_snap = RexPaneSnapshot {
        title: Some("shibang@RockyMac:~/Code/personal/rust/Icebow".into()),
        block_label: "shell".into(),
        ..RexPaneSnapshot::default()
    };
    assert!(!pane_shows_continue_button(&shell_target, None, Some(&shell_snap)));

    let agent_snap = RexPaneSnapshot {
        title: Some("✳ Claude Code".into()),
        block_label: "shell".into(),
        ..RexPaneSnapshot::default()
    };
    assert!(pane_shows_continue_button(&shell_target, None, Some(&agent_snap)));
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
#[test]
fn opening_taller_rex_snapshot_on_phone_keeps_prompt_and_caret_visible() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Mutex, OnceLock};

    use ghostty_vt::terminal::{Options, Terminal as GhosttyTerm};
    use nsh_base::{TerminalApi, TerminalEvent};
    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static SNAPSHOT_BYTES: OnceLock<Mutex<Vec<u8>>> = OnceLock::new();
    let slot = SNAPSHOT_BYTES.get_or_init(|| Mutex::new(Vec::new()));

    fn make_snapshot(cols: u16, rows: u16, vt: &[u8]) -> Vec<u8> {
        let mut term = GhosttyTerm::new(Options { cols, rows, max_scrollback: 1000 * 256 }).unwrap();
        term.vt_write(vt);
        ghostty_vt::snapshot::encode(&term).unwrap().as_ref().to_vec()
    }

    #[component]
    fn RexSnapshotBench() -> impl IntoElement {
        crate::screens::terminal::emulators();
        let term_ref = component_ref::<nsh_base::Terminal>();
        let restored = std::cell::Cell::new(false);
        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(
            nsh_base::terminal()
                .component_ref(&term_ref)
                .answers(false)
                .auto_resize(false)
                .scrollback(5000)
                .font_size(px(13.0))
                .line_height(px(17.0))
                .cursor_class("bg-foreground/60")
                .test_id("rex-snap-term")
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .on_resize(move |ev: &TerminalEvent| {
                    if matches!(ev, TerminalEvent::Resize(cols, rows) if *cols > 0 && *rows > 0)
                        && !restored.replace(true)
                        && let Some(api) = term_ref.api::<TerminalApi>()
                    {
                        let bytes = SNAPSHOT_BYTES.get().unwrap().lock().unwrap().clone();
                        let consumed = api.restore_snapshot(&bytes).unwrap();
                        assert_eq!(consumed, Some(bytes.len()));
                    }
                }),
        )
    }

    // 1. Fresh 120x50 desktop Rex shell with only 3 lines of output opened in a ~24-row phone viewport.
    *slot.lock().unwrap() = make_snapshot(120, 50, b"Last login: Sat Dec 12 19:24:31 on ttys007\r\n~\r\nprompt> ");
    let mut cfg = EngineConfig::new(Root::of::<RexSnapshotBench>());
    cfg.environment.os = Os::Ios;
    cfg.viewport = nsh_core::Size::new(Points(393.0), Points(420.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("prompt>")?;
    let term_b = app.screen().layout("id:rex-snap-term")?.ok_or("missing rex-snap-term")?.bounds;
    let prompt_b = app.screen().layout("prompt>")?.ok_or("missing prompt line")?.bounds;
    assert!(
        prompt_b.origin.y.0 >= term_b.origin.y.0 - 0.5
            && prompt_b.origin.y.0 + prompt_b.size.height.0 <= term_b.origin.y.0 + term_b.size.height.0 + 0.5,
        "fresh shell prompt must be visible without scrolling up: prompt={prompt_b:?}, term={term_b:?}"
    );
    drop(app);

    // 2. Scrollback history followed by `clear` on a 120x50 grid opened in a ~24-row phone viewport.
    let mut cleared = Vec::new();
    for i in 0..80 {
        cleared.extend_from_slice(format!("history-line-{i}\r\n").as_bytes());
    }
    cleared.extend_from_slice(b"\x1b[2J\x1b[Hcleared-prompt> ");
    *slot.lock().unwrap() = make_snapshot(120, 50, &cleared);
    let mut cfg2 = EngineConfig::new(Root::of::<RexSnapshotBench>());
    cfg2.environment.os = Os::Ios;
    cfg2.viewport = nsh_core::Size::new(Points(393.0), Points(420.0));
    let mut app2 = Headless::start(cfg2).map_err(|e| e.to_string())?;
    app2.wait_for("cleared-prompt>")?;
    let term_b2 = app2.screen().layout("id:rex-snap-term")?.ok_or("missing rex-snap-term")?.bounds;
    let cleared_b = app2.screen().layout("cleared-prompt>")?.ok_or("missing cleared-prompt")?.bounds;
    assert!(
        cleared_b.origin.y.0 >= term_b2.origin.y.0 - 0.5
            && cleared_b.origin.y.0 + cleared_b.size.height.0 <= term_b2.origin.y.0 + term_b2.size.height.0 + 0.5,
        "cleared prompt must stay visible without scrolling up: prompt={cleared_b:?}, term={term_b2:?}"
    );
    drop(app2);

    // 3. 35 lines of output on a 120x50 grid (more than the ~24-row phone viewport, trailing 14 rows blank):
    // bottom prompt must be visible without scrolling past the blank tail.
    let mut mid = Vec::new();
    for i in 0..35 {
        mid.extend_from_slice(format!("output-row-{i}\r\n").as_bytes());
    }
    mid.extend_from_slice(b"bottom-prompt> ");
    *slot.lock().unwrap() = make_snapshot(120, 50, &mid);
    let mut cfg3 = EngineConfig::new(Root::of::<RexSnapshotBench>());
    cfg3.environment.os = Os::Ios;
    cfg3.viewport = nsh_core::Size::new(Points(393.0), Points(420.0));
    let mut app3 = Headless::start(cfg3).map_err(|e| e.to_string())?;
    app3.wait_for("bottom-prompt>")?;
    let term_b3 = app3.screen().layout("id:rex-snap-term")?.ok_or("missing rex-snap-term")?.bounds;
    let bottom_b = app3.screen().layout("bottom-prompt>")?.ok_or("missing bottom-prompt")?.bounds;
    assert!(
        bottom_b.origin.y.0 >= term_b3.origin.y.0 - 0.5
            && bottom_b.origin.y.0 + bottom_b.size.height.0 <= term_b3.origin.y.0 + term_b3.size.height.0 + 0.5,
        "bottom prompt must stay visible without blank tail pushing it off-screen: prompt={bottom_b:?}, term={term_b3:?}"
    );
    drop(app3);

    // 4. Non-empty status bar on row 50 while the visible cursor sits on row 1 of a 120x50 grid:
    // opening must still keep the cursor row visible.
    *slot.lock().unwrap() = make_snapshot(120, 50, b"top-cursor> \x1b[50;1HSTATUS BAR\x1b[1;13H");
    let mut cfg4 = EngineConfig::new(Root::of::<RexSnapshotBench>());
    cfg4.environment.os = Os::Ios;
    cfg4.viewport = nsh_core::Size::new(Points(393.0), Points(420.0));
    let mut app4 = Headless::start(cfg4).map_err(|e| e.to_string())?;
    app4.wait_for("top-cursor>")?;
    let term_b4 = app4.screen().layout("id:rex-snap-term")?.ok_or("missing rex-snap-term")?.bounds;
    let top_b = app4.screen().layout("top-cursor>")?.ok_or("missing top-cursor")?.bounds;
    assert!(
        top_b.origin.y.0 >= term_b4.origin.y.0 - 0.5
            && top_b.origin.y.0 + top_b.size.height.0 <= term_b4.origin.y.0 + term_b4.size.height.0 + 0.5,
        "cursor row must remain visible even with a bottom status bar: prompt={top_b:?}, term={term_b4:?}"
    );
    Ok(())
}

#[test]
fn selecting_rex_session_autofocuses_terminal_on_ipad_and_desktop() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{Arc, Mutex, OnceLock},
    };

    use nsh_base::{TerminalEvent, input};
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static RECEIVED: OnceLock<Arc<Mutex<String>>> = OnceLock::new();
    let received = RECEIVED.get_or_init(|| Arc::new(Mutex::new(String::new()))).clone();

    fn make_bench() -> View {
        let open = super::Open::new();
        let active = signal(false);
        let other_draft = signal(String::new());

        let sidebar = view().w(px(220.0)).child(
            nsh_base::button()
                .test_id("rex-sidebar-session")
                .on_press(move || {
                    batch(|| {
                        active.set(true);
                        open.refocus();
                    });
                })
                .child(text("Icebow")),
        );

        let center = view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(when(
            move || active.get(),
            move || {
                let term_ref = component_ref::<nsh_base::Terminal>();
                let alive = Rc::new(Cell::new(true));
                let ended = alive.clone();
                cleanup(move || ended.set(false));

                let wants_focus = {
                    let alive = alive.clone();
                    move || alive.get() && active.get_untracked()
                };
                let focus_terminal = bind_terminal_autofocus(term_ref, move || open.focus_tick(), wants_focus.clone());
                let first_size = Cell::new(true);
                let log = RECEIVED.get().unwrap().clone();

                nsh_base::terminal()
                    .component_ref(&term_ref)
                    .answers(false)
                    .auto_resize(false)
                    .test_id("rex-autofocus-term")
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .on_data(move |data: &SharedString| {
                        log.lock().unwrap().push_str(data.as_str());
                    })
                    .on_resize(move |ev: &TerminalEvent| {
                        if matches!(ev, TerminalEvent::Resize(cols, rows) if *cols > 0 && *rows > 0)
                            && first_size.replace(false)
                            && wants_focus()
                        {
                            focus_terminal();
                        }
                    })
            },
        ));

        let right_stage = view().w(px(240.0)).child(
            input()
                .test_id("other-stage-input")
                .value(move || other_draft.get())
                .on_change(move |v: &str| other_draft.set(v.to_owned())),
        );

        view().flex_row().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(sidebar).child(center).child(right_stage)
    }

    #[component]
    fn IpadRexAutofocusBench() -> impl IntoElement {
        make_bench()
    }

    #[component]
    fn DesktopRexAutofocusBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(make_bench)
    }

    for (root, os, idiom, width, height) in [
        (Root::of::<IpadRexAutofocusBench>(), Os::Ios, Idiom::Pad, 1180.0, 820.0),
        (Root::of::<DesktopRexAutofocusBench>(), Os::MacOs, Idiom::Desktop, 1180.0, 820.0),
    ] {
        received.lock().unwrap().clear();
        let mut cfg = EngineConfig::new(root);
        cfg.environment.os = os;
        cfg.environment.idiom = idiom;
        cfg.viewport = nsh_core::Size::new(Points(width), Points(height));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:rex-sidebar-session")?;

        // 1. Clicking the Rex session in the sidebar mounts and auto-focuses the terminal without
        //    requiring a click inside the terminal viewport.
        app.press("id:rex-sidebar-session")?;
        app.wait_for("id:rex-autofocus-term")?;
        app.press_keys(&["l", "s"])?;
        assert_eq!(
            received.lock().unwrap().as_str(),
            "ls",
            "initial Rex session selection must auto-focus terminal on {os:?}/{idiom:?}"
        );

        // 2. Move focus to another pane (like the Right Stage terminal), then click the already-
        //    selected Rex session in the sidebar again: focus must return to the Rex terminal.
        app.type_text("id:other-stage-input", "x")?;
        received.lock().unwrap().clear();
        app.press("id:rex-sidebar-session")?;
        app.press_keys(&["p", "w", "d"])?;
        assert_eq!(
            received.lock().unwrap().as_str(),
            "pwd",
            "re-clicking an already-open Rex session must refocus terminal on {os:?}/{idiom:?}"
        );
    }
    Ok(())
}

#[test]
fn group_sessions_preserves_host_icons_and_maps_defaults() {
    let mut snap = sample_snapshot();
    // Add a multi-pane session on BWG (cloud) and an idle session on Studio to verify flat session
    // grouping carries each server's icon/label and sorts by urgency then host/name.
    snap.hosts[0].sessions.push(RexSessionInfo {
        session_id: "sess:idle".into(),
        label: "notes".into(),
        blocks: vec![RexBlockInfo {
            block_id: "block:n1".into(),
            label: "zsh".into(),
            creator_name: "com.superlogical.terminal".into(),
            program_state: Some("idle".into()),
            ..RexBlockInfo::default()
        }],
        ..RexSessionInfo::default()
    });
    snap.hosts[1].sessions.push(RexSessionInfo {
        session_id: "sess:deploy".into(),
        label: "deploy".into(),
        blocks: vec![
            RexBlockInfo {
                block_id: "block:d1".into(),
                label: "cargo".into(),
                creator_name: "com.superlogical.terminal".into(),
                program_state: Some("working".into()),
                ..RexBlockInfo::default()
            },
            RexBlockInfo {
                block_id: "block:d2".into(),
                label: "logs".into(),
                creator_name: "com.superlogical.terminal".into(),
                program_state: Some("idle".into()),
                ..RexBlockInfo::default()
            },
        ],
        ..RexSessionInfo::default()
    });

    let sessions = group_sessions(&snap);
    let ids: Vec<(&str, &str)> = sessions.iter().map(|s| (s.host_id.as_str(), s.session_id.as_str())).collect();
    assert_eq!(ids, vec![("studio", "sess:1"), ("bwg", "sess:deploy"), ("studio", "sess:idle")]);

    // Host icon hints travel on each flat session row.
    assert_eq!(host_icon(sessions[1].host_icon.as_deref()), crate::ui::Icon::Cloud);
    assert_eq!(host_icon(Some("cloud")), crate::ui::Icon::Cloud);
    assert_eq!(host_icon(Some("laptop")), crate::ui::Icon::Computer);
    assert_eq!(host_icon(Some("desktop")), crate::ui::Icon::Computer);
    assert_eq!(host_icon(None), crate::ui::Icon::Rex);
}

#[test]
fn new_pane_form_preselects_initial_rex_host_and_submits_it() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Arc, Mutex, OnceLock};

    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static CHOSEN: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    let chosen = CHOSEN.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    chosen.lock().unwrap().clear();

    #[component]
    fn PreselectedCloudBench() -> impl IntoElement {
        type NoRemoteBrowser = Option<(fn() -> Option<Listing>, fn(Option<SharedString>))>;
        let log = CHOSEN.get().unwrap().clone();
        let no_remote: NoRemoteBrowser = None;
        view().w(px(520.0)).h(px(640.0)).child(new_pane_form(
            vec![("studio".into(), "Studio".into(), None), ("bwg".into(), "BWG".into(), Some("cloud".into()))],
            Some("bwg".into()),
            Vec::new(),
            false,
            None,
            None,
            no_remote,
            || {},
            move |host, _, _, _| {
                log.lock().unwrap().push(host);
            },
        ))
    }

    let mut config = EngineConfig::new(Root::of::<PreselectedCloudBench>());
    config.viewport = nsh_core::Size::new(Points(520.0), Points(640.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-new-submit")?;
    app.press("id:rex-new-submit")?;
    assert_eq!(chosen.lock().unwrap().as_slice(), &["bwg"]);
    Ok(())
}

#[test]
fn acked_rex_states_settle_done_to_idle_and_repromote_after_new_run() {
    use super::AckedRexStates;

    let mut snap = RexListSnapshot {
        hosts: vec![RexHostDetail {
            id: "studio".into(),
            label: "Studio".into(),
            state: RexHostState::Connected,
            sessions: vec![RexSessionInfo {
                session_id: "sess:1".into(),
                label: "build".into(),
                blocks: vec![RexBlockInfo {
                    block_id: "blk:1".into(),
                    label: "cargo".into(),
                    creator_name: "com.superlogical.terminal".into(),
                    program_state: Some("done".into()),
                    program_detail: Some("All tests passed".into()),
                    ..RexBlockInfo::default()
                }],
                ..RexSessionInfo::default()
            }],
            ..RexHostDetail::default()
        }],
        rex_reply_hint: String::new(),
    };

    let mut acked = AckedRexStates::default();
    let sessions = group_sessions(&snap);
    assert_eq!(acked.effective_session_state("host-a", &sessions[0]), RexRowState::Done);

    // Opening / acknowledging settles `Done` -> `Idle`.
    assert!(acked.acknowledge_session("host-a", &sessions[0], false));
    assert_eq!(acked.effective_session_state("host-a", &sessions[0]), RexRowState::Idle);

    // Transitioning back to `working` prunes the old ack entry.
    snap.hosts[0].sessions[0].blocks[0].program_state = Some("working".into());
    snap.hosts[0].sessions[0].blocks[0].program_detail = Some("Running tests".into());
    assert!(acked.prune_for_host("host-a", &snap));
    let working = group_sessions(&snap);
    assert_eq!(acked.effective_session_state("host-a", &working[0]), RexRowState::Working);

    // Finishing a second time with the exact same `done` message re-promotes into `Done`.
    snap.hosts[0].sessions[0].blocks[0].program_state = Some("done".into());
    snap.hosts[0].sessions[0].blocks[0].program_detail = Some("All tests passed".into());
    let done_again = group_sessions(&snap);
    assert_eq!(acked.effective_session_state("host-a", &done_again[0]), RexRowState::Done);

    // `error` stays in `Needs you` on passive view (`include_error = false`) and settles only on explicit ack.
    snap.hosts[0].sessions[0].blocks[0].program_state = Some("error".into());
    snap.hosts[0].sessions[0].blocks[0].program_detail = Some("Exit 1".into());
    let errored = group_sessions(&snap);
    assert!(!acked.acknowledge_session("host-a", &errored[0], false));
    assert_eq!(acked.effective_session_state("host-a", &errored[0]), RexRowState::Error);
    assert!(acked.acknowledge_session("host-a", &errored[0], true));
    assert_eq!(acked.effective_session_state("host-a", &errored[0]), RexRowState::Idle);
}

#[test]
fn exited_tab_selects_neighbor_even_after_list_refresh() {
    let mut panes = super::session_panes(&sample_snapshot(), "studio", "Studio", "sess:1");
    let exited = panes[1].target.block_id.clone();
    assert_eq!(super::sibling_after_close(&panes, &exited), Some(panes[0].target.clone()));
    panes.remove(1);
    assert_eq!(super::sibling_after_close(&panes, &exited), Some(panes[0].target.clone()));
    assert_eq!(super::sibling_after_close(&panes[..1], &panes[0].target.block_id), None);
}

#[test]
fn rex_url_hits_only_visible_http_text() {
    use super::view::terminal_url_at;
    let url = "https://github.com/longbridge/nsh/pull/5901";
    let line = format!("链接 ({url}). http://localhost:8080/a(b)");
    let start = line.find(url).unwrap();
    for i in start..start + url.len() {
        assert_eq!(terminal_url_at(&line, i), Some(url));
    }
    assert_eq!(terminal_url_at(&line, start - 1), None);
    assert_eq!(terminal_url_at(&line, start + url.len()), None);
    assert_eq!(terminal_url_at(&line, line.len() - 1), Some("http://localhost:8080/a(b)"));
    assert_eq!(terminal_url_at("file:///tmp/log", 5), None);
}

#[test]
fn rex_command_click_maps_scrolled_terminal_cells_to_url() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_base::{TerminalApi, TerminalEvent};
    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static HITS: AtomicUsize = AtomicUsize::new(0);
    #[component]
    fn LinkBench() -> impl IntoElement {
        crate::screens::terminal::emulators();
        let terminal = component_ref::<nsh_base::Terminal>();
        view().w(px(480.0)).h(px(84.0)).child(
            nsh_base::terminal()
                .component_ref(&terminal)
                .test_id("link-term")
                .auto_resize(false)
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .answers(false)
                .px(px(14.0))
                .py(px(8.0))
                .font_size(px(13.0))
                .line_height(px(17.0))
                .on_resize(move |_: &TerminalEvent| {
                    let api = terminal.api::<TerminalApi>().unwrap();
                    api.set_grid_size(54, 4);
                    api.write_bytes("1\r\n2\r\n3\r\n4\r\n5\r\n链接 \x1b[4mhttps://example.org/test\x1b[0m".as_bytes());
                })
                .on_command_click(move |ev: &TerminalEvent| {
                    if let TerminalEvent::CommandClick(line, offset) = ev {
                        assert_eq!(
                            super::view::terminal_url_at(line, *offset as usize),
                            Some("https://example.org/test")
                        );
                        HITS.fetch_add(1, Ordering::Relaxed);
                    }
                }),
        )
    }
    let mut cfg = EngineConfig::new(Root::of::<LinkBench>());
    cfg.environment.os = Os::Ios;
    cfg.viewport = nsh_core::Size::new(Points(700.0), Points(400.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    let term = "id:link-term";
    app.wait_for(term)?;
    app.hold_keys("cmd", true)?;
    app.press_at(term, point(px(100.0), px(67.0)))?;
    assert_eq!(HITS.load(Ordering::Relaxed), 1);
    app.hold_keys("cmd", false)?;
    app.press_at(term, point(px(110.0), px(67.0)))?;
    assert_eq!(HITS.load(Ordering::Relaxed), 1);
    Ok(())
}

#[test]
fn split_layout_computes_slots_dividers_zoom_and_spatial_neighbors() {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};

    let mut snap = sample_snapshot();
    snap.hosts[0].sessions[0].active_window_id = Some("win:1".into());
    snap.hosts[0].sessions[0].windows = vec![
        RexWindowInfo {
            window_id: "win:1".into(),
            label: "Window 1234abcd".into(),
            focused_block_id: Some("block:blocked".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:h".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.4,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Split {
                    split_id: "split:v".into(),
                    direction: RexSplitDirection::Vertical,
                    ratio: 0.5,
                    before: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
                    after: Box::new(RexLayoutNode::Block { block_id: "block:blocked".into() }),
                }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into(), "block:blocked".into()],
            floating_layers: Vec::new(),
        },
        RexWindowInfo {
            window_id: "win:2".into(),
            label: "logs".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
            block_ids: vec!["block:idle".into()],
            floating_layers: Vec::new(),
        },
    ];

    let windows = super::session_windows(&snap, "studio", "Studio", "sess:1");
    assert_eq!(windows.len(), 2);

    // Window titles ignore default `Window <hex>` labels and append `+N` for split windows.
    let titles = super::disambiguate_window_titles(&windows);
    assert_eq!(titles[0], "claude +2");
    assert_eq!(titles[1], "logs");

    let (slots, dividers) = super::compute_window_slots(&windows[0], "block:blocked");
    assert_eq!(slots.len(), 3);
    assert_eq!(dividers.len(), 2);
    assert_eq!(dividers[0].direction, RexSplitDirection::Horizontal);
    assert_eq!(dividers[0].before_block_id, "block:idle");
    assert_eq!(dividers[0].after_block_id, "block:working");
    assert_eq!(dividers[1].direction, RexSplitDirection::Vertical);
    assert_eq!(dividers[1].before_block_id, "block:working");
    assert_eq!(dividers[1].after_block_id, "block:blocked");

    // Spatial focus moves cleanly left/right/up/down.
    assert_eq!(
        super::neighbor_in_direction(&slots, "block:blocked", super::FocusDir::Up).map(|t| t.block_id),
        Some("block:working".into())
    );
    assert_eq!(
        super::neighbor_in_direction(&slots, "block:blocked", super::FocusDir::Left).map(|t| t.block_id),
        Some("block:idle".into())
    );
    assert_eq!(
        super::neighbor_in_direction(&slots, "block:idle", super::FocusDir::Right).map(|t| t.block_id),
        Some("block:working".into())
    );

    // Zoomed state hides sibling panes and clears dividers while preserving `split = true`.
    let mut zoomed_win = windows[0].clone();
    zoomed_win.zoomed_block_id = Some("block:blocked".into());
    let (z_slots, z_divs) = super::compute_window_slots(&zoomed_win, "block:blocked");
    assert!(z_divs.is_empty());
    let visible: Vec<_> = z_slots.iter().filter(|s| s.visible).collect();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].pane.target.block_id, "block:blocked");
    assert!(visible[0].zoomed);
    assert!(visible[0].split);
    assert_eq!(visible[0].rect, super::layout::Rect::WHOLE);
}

#[test]
fn drop_zone_hit_test_detects_all_five_zones_and_ignores_self() {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};

    let mut snap = sample_snapshot();
    snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
        window_id: "win:1".into(),
        label: String::new(),
        focused_block_id: Some("block:idle".into()),
        zoomed_block_id: None,
        layout: Some(RexLayoutNode::Split {
            split_id: "split:h".into(),
            direction: RexSplitDirection::Horizontal,
            ratio: 0.5,
            before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
            after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
        }),
        block_ids: vec!["block:idle".into(), "block:working".into()],
        floating_layers: Vec::new(),
    }];
    let windows = super::session_windows(&snap, "studio", "Studio", "sess:1");
    let (slots, _) = super::compute_window_slots(&windows[0], "block:idle");

    // Hovering over the dragged pane itself yields no drop target.
    assert!(super::hit_test_drop_target(&slots, "block:idle", 0.25, 0.5).is_none());

    // Hovering over the right pane's 5 zones: Left, Right, Top, Bottom, Center (Swap).
    let left = super::hit_test_drop_target(&slots, "block:idle", 0.55, 0.5).unwrap();
    assert_eq!(left.anchor_block_id, "block:working");
    assert_eq!(left.zone, super::layout::DropZone::Left);
    assert!((left.preview_rect.x - 0.5).abs() < 0.001);
    assert!((left.preview_rect.w - 0.25).abs() < 0.001);

    let right = super::hit_test_drop_target(&slots, "block:idle", 0.95, 0.5).unwrap();
    assert_eq!(right.zone, super::layout::DropZone::Right);
    assert!((right.preview_rect.x - 0.75).abs() < 0.001);

    let top = super::hit_test_drop_target(&slots, "block:idle", 0.75, 0.1).unwrap();
    assert_eq!(top.zone, super::layout::DropZone::Top);
    assert!((top.preview_rect.h - 0.5).abs() < 0.001);

    let bottom = super::hit_test_drop_target(&slots, "block:idle", 0.75, 0.9).unwrap();
    assert_eq!(bottom.zone, super::layout::DropZone::Bottom);
    assert!((bottom.preview_rect.y - 0.5).abs() < 0.001);

    let swap = super::hit_test_drop_target(&slots, "block:idle", 0.75, 0.5).unwrap();
    assert_eq!(swap.zone, super::layout::DropZone::Swap);
    assert!((swap.preview_rect.w - 0.5).abs() < 0.001);
    assert!((swap.preview_rect.h - 1.0).abs() < 0.001);
}

#[test]
fn desktop_context_strip_exposes_split_right_split_down_and_disabled_float_on_single_pane()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{
        rc::Rc,
        sync::{
            Arc, OnceLock,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static SPLIT_R: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    static SPLIT_D: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    static FLOAT: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    let split_r = SPLIT_R.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    let split_d = SPLIT_D.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    let floated = FLOAT.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    split_r.store(0, Ordering::Relaxed);
    split_d.store(0, Ordering::Relaxed);
    floated.store(0, Ordering::Relaxed);

    #[component]
    fn SplitButtonsBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let sr = SPLIT_R.get().unwrap().clone();
            let sd = SPLIT_D.get().unwrap().clone();
            let fl = FLOAT.get().unwrap().clone();
            let copied = signal(false);
            let sessions = group_sessions(&sample_snapshot());
            let panes = sessions[0].panes.clone();
            let tabs = computed(move || panes.clone());
            view().w(px(720.0)).h(px(80.0)).child(context_strip_view(
                true,
                true,
                "~/code/icebow".into(),
                false,
                false,
                false,
                false,
                None,
                copied,
                || false,
                || true,
                || {},
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                "block:idle".into(),
                tabs,
                Rc::new(|_| {}),
                Rc::new(|| {}),
                Rc::new(move || {
                    sr.fetch_add(1, Ordering::Relaxed);
                }),
                Rc::new(move || {
                    sd.fetch_add(1, Ordering::Relaxed);
                }),
                Rc::new(move || {
                    fl.fetch_add(1, Ordering::Relaxed);
                }),
                Rc::new(|| {}),
                Rc::new(|| {}),
            ))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<SplitButtonsBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = nsh_core::Size::new(Points(720.0), Points(120.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-right")?;
    app.wait_for("id:rex-split-down")?;
    assert!(app.screen().layout("id:rex-float-pane")?.is_none(), "float button must stay hidden on a single pane");
    app.press("id:rex-split-right")?;
    app.press("id:rex-split-down")?;
    assert_eq!(split_r.load(Ordering::Relaxed), 1);
    assert_eq!(split_d.load(Ordering::Relaxed), 1);
    assert_eq!(floated.load(Ordering::Relaxed), 0);
    Ok(())
}

#[test]
fn swipe_tab_step_handles_left_right_edge_guard_and_bounds() {
    // Swipe left advances from tab 0 -> tab 1 (negative destination width).
    assert_eq!(resolve_swipe_tab_step(200.0, -120.0, -100.0, false, 840.0, 0, 3, true), Some((1, -840.0)));
    // Swipe right returns from tab 1 -> tab 0 (positive destination width).
    assert_eq!(resolve_swipe_tab_step(200.0, 120.0, 100.0, false, 840.0, 1, 3, true), Some((0, 840.0)));
    // Quick horizontal flick commits even on a shorter drag.
    assert_eq!(resolve_swipe_tab_step(300.0, -32.0, -680.0, false, 840.0, 1, 3, true), Some((2, -840.0)));
    // Leading 24pt edge is reserved when system/sidebar edge gestures own it (tablet, or first phone pane).
    assert_eq!(resolve_swipe_tab_step(20.0, 140.0, 200.0, false, 840.0, 1, 3, true), None);
    // On non-first phone panes (`pop_on_swipe` disabled), leading-edge rightward drags switch to the left pane.
    assert_eq!(resolve_swipe_tab_step(12.0, 140.0, 200.0, false, 840.0, 1, 3, false), Some((0, 840.0)));
    // Out-of-bounds swipes (right at first tab, left at last tab) and cancelled swipes snap back.
    assert_eq!(resolve_swipe_tab_step(200.0, 140.0, 200.0, false, 840.0, 0, 3, true), None);
    assert_eq!(resolve_swipe_tab_step(200.0, -140.0, -200.0, false, 840.0, 2, 3, true), None);
    assert_eq!(resolve_swipe_tab_step(200.0, -140.0, -200.0, true, 840.0, 0, 3, true), None);
    assert_eq!(resolve_swipe_tab_step(200.0, -140.0, -200.0, false, 840.0, 0, 1, true), None);
}

#[test]
fn split_and_floating_pane_header_actions_keep_consistent_order_and_float_controls()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{
        rc::Rc,
        sync::{
            Arc, OnceLock,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    struct Counters {
        continued: Arc<AtomicUsize>,
        reconnected: Arc<AtomicUsize>,
        split_right: Arc<AtomicUsize>,
        split_down: Arc<AtomicUsize>,
        floated: Arc<AtomicUsize>,
        minimized: Arc<AtomicUsize>,
        zoomed: Arc<AtomicUsize>,
        closed: Arc<AtomicUsize>,
    }

    static COUNTERS: OnceLock<Counters> = OnceLock::new();
    let c = COUNTERS.get_or_init(|| Counters {
        continued: Arc::new(AtomicUsize::new(0)),
        reconnected: Arc::new(AtomicUsize::new(0)),
        split_right: Arc::new(AtomicUsize::new(0)),
        split_down: Arc::new(AtomicUsize::new(0)),
        floated: Arc::new(AtomicUsize::new(0)),
        minimized: Arc::new(AtomicUsize::new(0)),
        zoomed: Arc::new(AtomicUsize::new(0)),
        closed: Arc::new(AtomicUsize::new(0)),
    });
    let reset = || {
        c.continued.store(0, Ordering::Relaxed);
        c.reconnected.store(0, Ordering::Relaxed);
        c.split_right.store(0, Ordering::Relaxed);
        c.split_down.store(0, Ordering::Relaxed);
        c.floated.store(0, Ordering::Relaxed);
        c.minimized.store(0, Ordering::Relaxed);
        c.zoomed.store(0, Ordering::Relaxed);
        c.closed.store(0, Ordering::Relaxed);
    };

    fn make_header(width: f32, zoomed: bool, show_continue: bool, floating: bool, can_float: bool) -> View {
        let c = COUNTERS.get().unwrap();
        let cont = c.continued.clone();
        let recon = c.reconnected.clone();
        let sr = c.split_right.clone();
        let sd = c.split_down.clone();
        let fl = c.floated.clone();
        let min = c.minimized.clone();
        let zm = c.zoomed.clone();
        let cl = c.closed.clone();
        let actions = PaneHeaderActions {
            block_id: "b1".into(),
            show_continue: Rc::new(move || show_continue),
            adding: Rc::new(|| false),
            loading: Rc::new(|| false),
            is_floating: Rc::new(move || floating),
            can_float: Rc::new(move || can_float),
            can_zoom: Rc::new(move || !floating && can_float),
            on_copy: Rc::new(|| {}),
            on_add_window: Rc::new(|| {}),
            on_continue: Rc::new(move || {
                cont.fetch_add(1, Ordering::Relaxed);
            }),
            on_reconnect: Rc::new(move || {
                recon.fetch_add(1, Ordering::Relaxed);
            }),
            on_split_right: Rc::new(move || {
                sr.fetch_add(1, Ordering::Relaxed);
            }),
            on_split_down: Rc::new(move || {
                sd.fetch_add(1, Ordering::Relaxed);
            }),
            on_float: Rc::new(move || {
                fl.fetch_add(1, Ordering::Relaxed);
            }),
            on_minimize: Rc::new(move || {
                min.fetch_add(1, Ordering::Relaxed);
            }),
            on_zoom: Rc::new(move || {
                zm.fetch_add(1, Ordering::Relaxed);
            }),
            on_close: Rc::new(move || {
                cl.fetch_add(1, Ordering::Relaxed);
            }),
        };
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .w(px(width))
            .h(px(pane_head_height()))
            .px_2()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .test_id("rex-test-drag-pill")
                    .child(
                        crate::ui::label("shibang@RockyMac:~/Code/personal/rust/Icebow", crate::ui::Type::Micro)
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w(px(0.0)),
                    ),
            )
            .child(view().flex_1().min_w(px(0.0)))
            .child(pane_actions_view(move || zoomed, || true, actions))
    }

    #[component]
    fn DesktopSplitPaneHeaderBench() -> impl IntoElement {
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(|| make_header(320.0, false, true, false, true))
    }

    #[component]
    fn DesktopSplitShellPaneHeaderBench() -> impl IntoElement {
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(|| make_header(320.0, false, false, false, false))
    }

    #[component]
    fn DesktopFloatingPaneHeaderBench() -> impl IntoElement {
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(|| make_header(420.0, false, true, true, true))
    }

    #[component]
    fn DesktopZoomedPaneHeaderBench() -> impl IntoElement {
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(|| make_header(720.0, true, true, false, true))
    }

    #[component]
    fn IpadSplitPaneHeaderBench() -> impl IntoElement {
        make_header(460.0, false, true, false, true)
    }

    // Desktop split (narrow 320px pane): Continue, Refresh | Float, Zoom, Split Right, Split Down, Close.
    reset();
    let mut cfg = EngineConfig::new(Root::of::<DesktopSplitPaneHeaderBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = nsh_core::Size::new(Points(320.0), Points(60.0));
    let mut desktop = Headless::start(cfg).map_err(|e| e.to_string())?;
    desktop.wait_for("id:rex-pane-continue-b1")?;
    assert!(desktop.screen().layout("id:rex-pane-copy-b1")?.is_none());

    let pill_b = desktop.screen().layout("id:rex-test-drag-pill")?.ok_or("missing pill")?.bounds;
    let cont_b = desktop.screen().layout("id:rex-pane-continue-b1")?.ok_or("missing continue")?.bounds;
    let ref_b = desktop.screen().layout("id:rex-pane-refresh-b1")?.ok_or("missing refresh")?.bounds;
    let fl_b = desktop.screen().layout("id:rex-pane-float-b1")?.ok_or("missing float")?.bounds;
    let zm_b = desktop.screen().layout("id:rex-pane-zoom-b1")?.ok_or("missing zoom")?.bounds;
    let sr_b = desktop.screen().layout("id:rex-pane-split-right-b1")?.ok_or("missing split-right")?.bounds;
    let sd_b = desktop.screen().layout("id:rex-pane-split-down-b1")?.ok_or("missing split-down")?.bounds;
    let cl_b = desktop.screen().layout("id:rex-split-close-b1")?.ok_or("missing close")?.bounds;

    assert!(pill_b.origin.x.0 + pill_b.size.width.0 <= cont_b.origin.x.0 + 0.5, "pill overlaps Continue");
    assert!(cont_b.origin.x.0 + cont_b.size.width.0 <= ref_b.origin.x.0 + 0.5, "Continue overlaps Reconnect");
    assert!(ref_b.origin.x.0 + ref_b.size.width.0 <= fl_b.origin.x.0 + 0.5, "Reconnect overlaps Float");
    assert!(fl_b.origin.x.0 + fl_b.size.width.0 <= zm_b.origin.x.0 + 0.5, "Float overlaps Zoom");
    assert!(zm_b.origin.x.0 + zm_b.size.width.0 <= sr_b.origin.x.0 + 0.5, "Zoom overlaps Split right");
    assert!(sr_b.origin.x.0 + sr_b.size.width.0 <= sd_b.origin.x.0 + 0.5, "Split right overlaps Split down");
    assert!(sd_b.origin.x.0 + sd_b.size.width.0 <= cl_b.origin.x.0 + 0.5, "Split down overlaps Close");
    assert!(cl_b.origin.x.0 + cl_b.size.width.0 <= 320.5, "actions overflow 320px split pane: {cl_b:?}");
    assert!(cont_b.size.height.0 <= 23.0 && fl_b.size.height.0 <= 23.0, "buttons must stay 22px compact");

    desktop.press("id:rex-pane-continue-b1")?;
    desktop.press("id:rex-pane-refresh-b1")?;
    desktop.press("id:rex-pane-split-right-b1")?;
    desktop.press("id:rex-pane-split-down-b1")?;
    desktop.press("id:rex-pane-float-b1")?;
    desktop.press("id:rex-pane-zoom-b1")?;
    desktop.press("id:rex-split-close-b1")?;
    assert_eq!(c.continued.load(Ordering::Relaxed), 1);
    assert_eq!(c.reconnected.load(Ordering::Relaxed), 1);
    assert_eq!(c.split_right.load(Ordering::Relaxed), 1);
    assert_eq!(c.split_down.load(Ordering::Relaxed), 1);
    assert_eq!(c.floated.load(Ordering::Relaxed), 1);
    assert_eq!(c.zoomed.load(Ordering::Relaxed), 1);
    assert_eq!(c.closed.load(Ordering::Relaxed), 1);

    // Desktop split shell pane with can_float=false (last remaining tiled pane): omits Continue & Float.
    reset();
    let mut scfg = EngineConfig::new(Root::of::<DesktopSplitShellPaneHeaderBench>());
    scfg.environment.os = Os::MacOs;
    scfg.viewport = nsh_core::Size::new(Points(320.0), Points(60.0));
    let mut shell_split = Headless::start(scfg).map_err(|e| e.to_string())?;
    shell_split.wait_for("id:rex-pane-refresh-b1")?;
    assert!(shell_split.screen().layout("id:rex-pane-continue-b1")?.is_none());
    assert!(
        shell_split.screen().layout("id:rex-pane-float-b1")?.is_none(),
        "float button should be hidden when only one tiled pane remains"
    );

    // Desktop floating pane: Continue, Refresh | Minimize, Dock (Float), Close.
    reset();
    let mut fcfg = EngineConfig::new(Root::of::<DesktopFloatingPaneHeaderBench>());
    fcfg.environment.os = Os::MacOs;
    fcfg.viewport = nsh_core::Size::new(Points(420.0), Points(60.0));
    let mut floating = Headless::start(fcfg).map_err(|e| e.to_string())?;
    floating.wait_for("id:rex-pane-minimize-b1")?;
    assert!(floating.screen().layout("id:rex-pane-split-right-b1")?.is_none());
    assert!(floating.screen().layout("id:rex-pane-zoom-b1")?.is_none());
    let f_ref = floating.screen().layout("id:rex-pane-refresh-b1")?.ok_or("missing floating refresh")?.bounds;
    let f_min = floating.screen().layout("id:rex-pane-minimize-b1")?.ok_or("missing floating minimize")?.bounds;
    let f_dock = floating.screen().layout("id:rex-pane-float-b1")?.ok_or("missing floating dock")?.bounds;
    let f_cls = floating.screen().layout("id:rex-split-close-b1")?.ok_or("missing floating close")?.bounds;
    assert!(f_ref.origin.x.0 + f_ref.size.width.0 <= f_min.origin.x.0 + 0.5);
    assert!(f_min.origin.x.0 + f_min.size.width.0 <= f_dock.origin.x.0 + 0.5);
    assert!(f_dock.origin.x.0 + f_dock.size.width.0 <= f_cls.origin.x.0 + 0.5);
    floating.press("id:rex-pane-minimize-b1")?;
    floating.press("id:rex-pane-float-b1")?;
    assert_eq!(c.minimized.load(Ordering::Relaxed), 1);
    assert_eq!(c.floated.load(Ordering::Relaxed), 1);

    // Desktop zoomed: Continue, Refresh stay available beside Restore split & Close.
    reset();
    let mut zcfg = EngineConfig::new(Root::of::<DesktopZoomedPaneHeaderBench>());
    zcfg.environment.os = Os::MacOs;
    zcfg.viewport = nsh_core::Size::new(Points(720.0), Points(60.0));
    let mut zoomed = Headless::start(zcfg).map_err(|e| e.to_string())?;
    zoomed.wait_for("id:rex-pane-zoom-restore")?;

    assert!(zoomed.screen().layout("id:rex-pane-split-right-b1")?.is_none());
    assert!(zoomed.screen().layout("id:rex-pane-split-down-b1")?.is_none());
    assert!(zoomed.screen().layout("id:rex-pane-float-b1")?.is_none());
    let z_cont = zoomed.screen().layout("id:rex-pane-continue-b1")?.ok_or("missing zoomed continue")?.bounds;
    let z_ref = zoomed.screen().layout("id:rex-pane-refresh-b1")?.ok_or("missing zoomed refresh")?.bounds;
    let z_res = zoomed.screen().layout("id:rex-pane-zoom-restore")?.ok_or("missing restore")?.bounds;
    let z_cls = zoomed.screen().layout("id:rex-split-close-b1")?.ok_or("missing zoomed close")?.bounds;
    assert!(z_cont.origin.x.0 + z_cont.size.width.0 <= z_ref.origin.x.0 + 0.5);
    assert!(z_ref.origin.x.0 + z_ref.size.width.0 <= z_res.origin.x.0 + 0.5);
    assert!(z_res.origin.x.0 + z_res.size.width.0 <= z_cls.origin.x.0 + 0.5);

    zoomed.press("id:rex-pane-continue-b1")?;
    zoomed.press("id:rex-pane-refresh-b1")?;
    zoomed.press("id:rex-pane-zoom-restore")?;
    zoomed.press("id:rex-split-close-b1")?;
    assert_eq!(c.continued.load(Ordering::Relaxed), 1);
    assert_eq!(c.reconnected.load(Ordering::Relaxed), 1);
    assert_eq!(c.zoomed.load(Ordering::Relaxed), 1);
    assert_eq!(c.closed.load(Ordering::Relaxed), 1);

    // iPad split: larger 36pt touch buttons (`•••` + layout tools) inside a 44pt header without overlapping the title.
    let mut icfg = EngineConfig::new(Root::of::<IpadSplitPaneHeaderBench>());
    icfg.environment.os = Os::Ios;
    icfg.viewport = nsh_core::Size::new(Points(920.0), Points(60.0));
    let mut ipad = Headless::start(icfg).map_err(|e| e.to_string())?;
    ipad.wait_for("id:rex-pane-more-b1")?;
    ipad.wait_for("id:rex-pane-split-right-b1")?;
    assert!(ipad.screen().layout("id:rex-pane-continue-b1")?.is_none());
    assert!(ipad.screen().layout("id:rex-pane-refresh-b1")?.is_none());
    let i_pill = ipad.screen().layout("id:rex-test-drag-pill")?.ok_or("missing ipad pill")?.bounds;
    let i_more = ipad.screen().layout("id:rex-pane-more-b1")?.ok_or("missing ipad more")?.bounds;
    let i_sr = ipad.screen().layout("id:rex-pane-split-right-b1")?.ok_or("missing ipad split-right")?.bounds;
    let i_sd = ipad.screen().layout("id:rex-pane-split-down-b1")?.ok_or("missing ipad split-down")?.bounds;
    let i_fl = ipad.screen().layout("id:rex-pane-float-b1")?.ok_or("missing ipad float")?.bounds;
    let i_zm = ipad.screen().layout("id:rex-pane-zoom-b1")?.ok_or("missing ipad zoom")?.bounds;
    let i_cl = ipad.screen().layout("id:rex-split-close-b1")?.ok_or("missing ipad close")?.bounds;
    assert!(
        i_sr.size.width.0 >= 35.5 && i_sr.size.height.0 >= 35.5,
        "iPad header buttons should be touch-sized: {i_sr:?}"
    );
    assert!(i_pill.origin.x.0 + i_pill.size.width.0 <= i_more.origin.x.0 + 0.5, "iPad pill overlaps more");
    assert!(i_more.origin.x.0 + i_more.size.width.0 <= i_fl.origin.x.0 + 0.5, "iPad more overlaps float");
    assert!(i_fl.origin.x.0 + i_fl.size.width.0 <= i_zm.origin.x.0 + 0.5, "iPad float overlaps zoom");
    assert!(i_zm.origin.x.0 + i_zm.size.width.0 <= i_sr.origin.x.0 + 0.5, "iPad zoom overlaps split-right");
    assert!(i_sr.origin.x.0 + i_sr.size.width.0 <= i_sd.origin.x.0 + 0.5, "iPad split-right overlaps split-down");
    assert!(i_sd.origin.x.0 + i_sd.size.width.0 <= i_cl.origin.x.0 + 0.5, "iPad split-down overlaps close");
    assert!(i_cl.origin.x.0 + i_cl.size.width.0 <= 460.5, "iPad actions overflow 460pt split pane: {i_cl:?}");
    Ok(())
}

#[test]
fn floating_layout_slots_enforce_single_tiled_pane_guard_and_track_minimized_layers() {
    use icebow_proto::{RexFloatingLayerInfo, RexLayoutNode, RexWindowInfo};

    let mut snap = sample_snapshot();
    // Single tiled pane: cannot float or zoom.
    snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
        window_id: "win:1".into(),
        label: String::new(),
        focused_block_id: Some("block:idle".into()),
        zoomed_block_id: None,
        layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
        block_ids: vec!["block:idle".into()],
        floating_layers: Vec::new(),
    }];
    let single = super::session_windows(&snap, "studio", "Studio", "sess:1");
    let (single_slots, _) = super::compute_window_slots(&single[0], "block:idle");
    assert_eq!(single_slots.len(), 1);
    assert!(!single_slots[0].can_float, "single pane cannot float");
    assert!(!single_slots[0].can_zoom, "single pane cannot zoom");

    // 1 tiled pane + 2 floating layers (one visible, one minimized).
    snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
        window_id: "win:1".into(),
        label: String::new(),
        focused_block_id: Some("block:working".into()),
        zoomed_block_id: None,
        layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
        block_ids: vec!["block:idle".into(), "block:working".into(), "block:blocked".into()],
        floating_layers: vec![
            RexFloatingLayerInfo {
                layer_id: "layer:f1".into(),
                bounds: [0.16, 0.14, 0.68, 0.70],
                minimized: false,
                layout: Some(RexLayoutNode::Block { block_id: "block:working".into() }),
                block_ids: vec!["block:working".into()],
            },
            RexFloatingLayerInfo {
                layer_id: "layer:f2".into(),
                bounds: [0.20, 0.18, 0.60, 0.60],
                minimized: true,
                layout: Some(RexLayoutNode::Block { block_id: "block:blocked".into() }),
                block_ids: vec!["block:blocked".into()],
            },
        ],
    }];
    let mixed = super::session_windows(&snap, "studio", "Studio", "sess:1");
    assert_eq!(mixed[0].tiled_pane_count(), 1);
    let (slots, divs) = super::compute_window_slots(&mixed[0], "block:working");
    assert!(divs.is_empty());
    assert_eq!(slots.len(), 3);

    let tiled = slots.iter().find(|s| s.pane.target.block_id == "block:idle").unwrap();
    assert!(tiled.floating.is_none());
    assert!(tiled.split, "multi-pane window frames tiled pane header");
    assert!(!tiled.can_float, "sole remaining tiled pane cannot float");
    assert!(!tiled.can_zoom);

    let f1 = slots.iter().find(|s| s.pane.target.block_id == "block:working").unwrap();
    assert!(f1.visible);
    assert!(f1.can_float, "floating pane can dock back into tiled");
    assert_eq!(f1.floating.as_ref().unwrap().layer_id, "layer:f1");
    assert!((f1.rect.x - 0.16).abs() < 0.001 && (f1.rect.w - 0.68).abs() < 0.001);

    let f2 = slots.iter().find(|s| s.pane.target.block_id == "block:blocked").unwrap();
    assert!(!f2.visible, "minimized floating layer is hidden from main canvas");
    assert!(f2.floating.as_ref().unwrap().minimized);
}

#[test]
fn phone_single_tab_add_button_stays_visible_with_keyboard_open_and_dismissed() -> Result<(), Box<dyn std::error::Error>>
{
    use nsh_core::{geometry::Points, platform::Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::{
        screens::terminal::keys,
        ui::{
            Icon, PageBar, TerminalDockTab, Top, frame, leave_room_underneath, stack, stacked, steps_aside,
            terminal_tab_dock,
        },
    };

    #[component]
    fn SingleTabPhoneDockBench() -> impl IntoElement {
        leave_room_underneath();
        let modifiers = signal(keys::Modifiers::default());
        let tabs = computed(|| {
            vec![TerminalDockTab {
                key: "p1".into(),
                title: "shell 1".into(),
                icon: Icon::Terminal,
                status_dot: None,
                pinned: false,
                panes: 1,
                split_rects: Vec::new(),
                test_id: Some("rex-pane-tab-p1".into()),
            }]
        });
        let dock = terminal_tab_dock(
            move || tabs.get(),
            || 0,
            || false,
            "Session panes",
            "New tab",
            "rex-pane-add",
            |_| {},
            |_| {},
            || {},
        );
        let bar = keys::bar_for(|_| {}, || false, modifiers);
        let rex_body = view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(nsh_base::terminal().test_id("phone-term").flex_1().min_h(px(0.0)))
            .child(dock)
            .child(bar);
        let under = stacked("under", None, || {}, view().flex_1());
        let over = stacked("rex-page", Some(PageBar::new(|| "Icebow".into())), || {}, rex_body);
        let foot = steps_aside(|| true, view().h(px(56.0)));
        frame(
            Top::<View>::System,
            stack(under, Some(over)),
            None::<View>,
            || true,
            None::<View>,
            || false,
            None::<View>,
            foot,
            None::<View>,
        )
    }

    let mut cfg = EngineConfig::new(Root::of::<SingleTabPhoneDockBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.keyboard_height = Points(327.0);
    cfg.viewport = nsh_core::Size::new(Points(393.0), Points(852.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-pane-add")?;
    app.wait_for("id:terminal-key-bar")?;

    let add_open = app.screen().layout("id:rex-pane-add")?.ok_or("missing + with keyboard")?.bounds;
    let bar_open = app.screen().layout("id:terminal-key-bar")?.ok_or("missing key bar")?.bounds;
    assert!(
        add_open.origin.y.0 + add_open.size.height.0 <= bar_open.origin.y.0 + 0.5,
        "+ must sit cleanly above key bar while keyboard is open: add={add_open:?}, bar={bar_open:?}"
    );

    app.set_environment("Dismiss keyboard", |env| env.keyboard_height = Points(0.0))?;
    app.wait_for_gone("id:terminal-key-bar", std::time::Duration::from_secs(1))?;
    let add_closed = app.screen().layout("id:rex-pane-add")?.ok_or("missing + when keyboard dismissed")?.bounds;
    assert!(add_closed.origin.y.0 > add_open.origin.y.0, "+ drops down cleanly once keyboard dismisses");
    Ok(())
}

#[test]
fn blocked_prompt_stabilizer_prevents_sigwinch_redraw_oscillation() {
    let key = ("rockymac-rex".to_owned(), "session:1".to_owned(), "block:1".to_owned());
    let detail_text = "Approve Bash: rex -C icebow-rockymac do icebow.message_session session=w1361";
    let detail = Some(detail_text);
    let full_agy = concat!(
        "Run this command?\n",
        "> 1. Yes, run command\n",
        "  2. Yes, and always allow in this conversation for commands that start with 'rex'\n",
        "  3. Yes, and always allow for commands that start with 'rex' (Persist to settings.json)\n",
        "  4. No, cancel\n",
        "\n",
        "  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command\n",
        "esc to cancel                                              auto · Gemini 4 Neon · high\n",
    );
    let cleared_mid_sigwinch =
        "esc to cancel                                              auto · Gemini 4 Neon · high\n";
    let partial_top_half = "\
Command\n\
────────────────────────────────────────────────────────────\n\
Reason: The command sends a message to a pre-existing session.\n\
Requesting permission for:\n\
  rex -C icebow-rockymac do icebow.message_session session=w1361\n";

    let mut stabilizer = BlockedPromptStabilizer::default();

    // 1. Initial blocked prompt resolves to VerifiedChoices with 4 options.
    let initial = stabilizer
        .resolve(&key, Some("permission"), detail, Some(full_agy), Some(full_agy))
        .expect("initial blocked state");
    assert_eq!(initial.caption, format!("Permission \u{00b7} {detail_text}"));
    match &initial.mode {
        BlockedMode::VerifiedChoices { options } => {
            assert_eq!(options.len(), 4);
            assert!(options[0].is_primary);
        }
        other => panic!("expected VerifiedChoices, got {other:?}"),
    }

    // 2. Mid-SIGWINCH screen clear (only `esc to cancel` footer chrome left on live & snap)
    //    must keep the exact same VerifiedChoices state (same mode, caption, and signature)
    //    instead of downgrading to OpenReply and triggering a resize feedback loop.
    let during_clear = stabilizer
        .resolve(&key, Some("permission"), detail, Some(cleared_mid_sigwinch), Some(cleared_mid_sigwinch))
        .expect("retained during clear");
    assert_eq!(during_clear, initial);

    // 3. Partial top-half repaint before the bottom selector lines arrive must also retain
    //    VerifiedChoices with zero banner churn.
    let during_partial = stabilizer
        .resolve(&key, Some("permission"), detail, Some(partial_top_half), Some(cleared_mid_sigwinch))
        .expect("retained during partial repaint");
    assert_eq!(during_partial, initial);

    // 4. Footer chrome text changes (e.g. timer or model suffix) must not churn blocked_signature.
    let different_footer = full_agy.replace("auto · Gemini 4 Neon · high", "12s · Gemini 4 Neon · high");
    assert_eq!(
        blocked_signature(Some("permission"), detail, Some(full_agy)),
        blocked_signature(Some("permission"), detail, Some(&different_footer))
    );

    // 5. Moving selection highlight in the TUI (`> 2.`) updates VerifiedChoices immediately.
    let moved_agy = full_agy
        .replace("> 1. Yes, run command", "  1. Yes, run command")
        .replace("  2. Yes, and always allow in this conversation", "> 2. Yes, and always allow in this conversation");
    let moved = stabilizer
        .resolve(&key, Some("permission"), detail, Some(&moved_agy), Some(full_agy))
        .expect("moved selection");
    match &moved.mode {
        BlockedMode::VerifiedChoices { options } => {
            assert!(!options[0].is_primary);
            assert!(options[1].is_primary);
        }
        other => panic!("expected updated VerifiedChoices, got {other:?}"),
    }

    // 6. Explicit open free-text prompt (e.g. user switched to free-text reply) cleanly
    //    transitions back to OpenReply even under the same (kind, detail).
    let open_prompt = "Amend command:\n> █\nesc to cancel\n";
    let downgraded = stabilizer
        .resolve(&key, Some("permission"), detail, Some(open_prompt), Some(open_prompt))
        .expect("explicit open prompt");
    assert_eq!(downgraded.mode, BlockedMode::OpenReply);

    // 7. A new (kind, detail) prompt resets retained state immediately.
    let _ = stabilizer.resolve(&key, Some("permission"), detail, Some(full_agy), Some(full_agy));
    let next_prompt = stabilizer
        .resolve(&key, Some("question"), Some("Which branch?"), Some(cleared_mid_sigwinch), None)
        .expect("new question prompt");
    assert_eq!(next_prompt.mode, BlockedMode::OpenReply);
    assert_eq!(next_prompt.caption, "Question \u{00b7} Which branch?");

    // 8. `select_blocked_screen` prefers meaningful snapshot text when live_text is chrome-only
    //    (and prefers live_text when live_text is meaningful and snapshot is chrome-only).
    assert_eq!(select_blocked_screen(Some(cleared_mid_sigwinch), Some(full_agy)), Some(full_agy));
    assert_eq!(select_blocked_screen(Some(full_agy), Some(cleared_mid_sigwinch)), Some(full_agy));
}

#[test]
fn picking_rex_session_keeps_current_and_stage_terminal_host_unchanged() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    use icebow_proto::SessionId;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    use crate::{desk::Desk, host::Host};

    type BenchOutcome = Mutex<Option<Result<(), String>>>;
    static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
    let result = RESULT.get_or_init(|| Mutex::new(None));
    *result.lock().unwrap() = None;

    #[component]
    fn RexHostPreservationBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-rex-host-keep-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);

            let outcome = (|| -> Result<(), String> {
                let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
                let rex_open = super::Open::new();
                let hosts = untracked(|| desk.hosts());
                let (mac, pc) = (hosts[0], hosts[1]);
                let terminal_host: Signal<Option<Host>> = signal(None);
                let active_terminal = computed(move || terminal_host.get().unwrap_or_else(|| desk.current()));

                // Open an Icebow session on PC so both `desk.current()` and Stage Terminal default
                // to PC (`terminal_host` is None, following `desk.current()`).
                desk.open_on(&pc, &SessionId("w213".into()));
                if untracked(|| desk.current()) != pc || active_terminal.get_untracked() != pc {
                    return Err("expected PC to be current and active terminal host before picking Rex".to_owned());
                }

                // Clicking a Rex session hosted on Mac must open Rex without switching `desk.current()`
                // or the Stage Terminal tab away from PC.
                let row = super::RexSessionRow {
                    host_id: "rockymac-rex".into(),
                    host_label: "rockymac-rex".into(),
                    host_icon: None,
                    session_id: "icebow".into(),
                    session_label: "Icebow".into(),
                    panes: vec![RexPaneRow {
                        target: RexTarget {
                            host_id: "rockymac-rex".into(),
                            host_label: "rockymac-rex".into(),
                            session_id: "icebow".into(),
                            session_label: "Icebow".into(),
                            block_id: "b1".into(),
                            block_label: "shell".into(),
                        },
                        title: Some("shell".into()),
                        pwd: Some("~/Code/personal/rust/Icebow".into()),
                        program_state: None,
                        program_kind: None,
                        program_detail: None,
                        process: None,
                        process_ancestors: Vec::new(),
                    }],
                    tabs: Vec::new(),
                };
                rex_open.pick_session(desk, mac, &row);

                if !untracked(|| rex_open.is_session_picked(mac, "rockymac-rex", "icebow")) {
                    return Err("expected Rex session on Mac to be active".to_owned());
                }
                if untracked(|| desk.current()) != pc {
                    return Err("picking Rex session must not switch desk.current() to the Rex host".to_owned());
                }
                if active_terminal.get_untracked() != pc {
                    return Err("picking Rex session must not auto-switch Stage Terminal host".to_owned());
                }
                if untracked(|| pc.shown_page().is_some() || mac.shown_page().is_some()) {
                    return Err("picking Rex session must still close open Icebow sessions".to_owned());
                }

                // Starting a new Rex session on Mac must also preserve the current/terminal host.
                rex_open.start_creating(desk, mac);
                if !untracked(|| rex_open.is_creating()) {
                    return Err("expected Rex creation view to be active".to_owned());
                }
                if untracked(|| desk.current()) != pc || active_terminal.get_untracked() != pc {
                    return Err("starting a new Rex session must not auto-switch Stage Terminal host".to_owned());
                }

                let hosts_to_end = (mac, pc);
                let dir_to_clean = root.clone();
                cleanup(move || {
                    hosts_to_end.0.end();
                    hosts_to_end.1.end();
                    let _ = std::fs::remove_dir_all(&dir_to_clean);
                });
                Ok(())
            })();

            *RESULT.get().unwrap().lock().unwrap() = Some(outcome);
            view().w(px(40.0)).h(px(20.0)).test_id("rex-host-keep-bench-done").child(text("done"))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<RexHostPreservationBench>());
    cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-host-keep-bench-done")?;
    drop(app);
    result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
}

#[test]
fn group_by_server_preserves_empty_connected_servers_and_sorts_by_urgency() {
    let mut snap = sample_snapshot();
    // Add an empty connected server (no sessions yet) and a disconnected server.
    snap.hosts.push(RexHostDetail {
        id: "empty-srv".into(),
        label: "EmptyBox".into(),
        state: RexHostState::Connected,
        sessions: Vec::new(),
        ..RexHostDetail::default()
    });
    snap.hosts.push(RexHostDetail {
        id: "offline-srv".into(),
        label: "OfflineBox".into(),
        state: RexHostState::Disconnected,
        sessions: Vec::new(),
        ..RexHostDetail::default()
    });
    // Add a working session on BWG and an idle session on Studio.
    snap.hosts[0].sessions.push(RexSessionInfo {
        session_id: "sess:aaa-idle".into(),
        label: "aaa-idle".into(),
        blocks: vec![RexBlockInfo {
            block_id: "blk:idle".into(),
            label: "zsh".into(),
            creator_name: "com.superlogical.terminal".into(),
            program_state: Some("idle".into()),
            ..RexBlockInfo::default()
        }],
        ..RexSessionInfo::default()
    });
    snap.hosts[1].sessions.push(RexSessionInfo {
        session_id: "sess:work".into(),
        label: "build".into(),
        blocks: vec![RexBlockInfo {
            block_id: "blk:work".into(),
            label: "cargo".into(),
            creator_name: "com.superlogical.terminal".into(),
            program_state: Some("working".into()),
            ..RexBlockInfo::default()
        }],
        ..RexSessionInfo::default()
    });

    let groups = super::group_by_server(&snap);
    let ids: Vec<&str> = groups.iter().map(|g| g.host_id.as_str()).collect();
    // Studio (blocked) > BWG (working) > EmptyBox (connected with 0 sessions); OfflineBox excluded.
    assert_eq!(ids, vec!["studio", "bwg", "empty-srv"]);
    assert_eq!(
        groups[0].sessions.iter().map(|s| s.session_id.as_str()).collect::<Vec<_>>(),
        vec!["sess:1", "sess:aaa-idle"]
    );
    assert_eq!(groups[2].sessions.len(), 0);
}

#[test]
fn sidebar_tabs_switches_between_sessions_and_rex_and_renders_badges() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Arc, Mutex, OnceLock};

    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::ui::{Icon, SidebarTabBadge, Tone, section_icon_button, server_group, sidebar_tabs};

    static ADDED: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    let added = ADDED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    added.lock().unwrap().clear();

    #[component]
    fn SidebarTabsBench() -> impl IntoElement {
        let on_rex = signal(false);
        let badge = signal(Some(SidebarTabBadge { count: 2, tone: Tone::Attention }));
        let added = ADDED.get().unwrap().clone();
        let added_for_btn = added.clone();

        view()
            .w(px(320.0))
            .h(px(400.0))
            .p_2()
            .gap_2()
            .child(sidebar_tabs(move || on_rex.get(), move || badge.get(), move |next| on_rex.set(next)))
            .child(when(move || !on_rex.get(), move || view().test_id("sessions-body").child(text("All caught up"))))
            .child(when(
                move || on_rex.get(),
                move || {
                    let added_for_btn = added_for_btn.clone();
                    let add = section_icon_button(Icon::Plus, || "New Rex session on rockymac-rex".into())
                        .test_id("rex-server-add-rockymac")
                        .on_press(move || {
                            added_for_btn.lock().unwrap().push("rockymac".to_owned());
                        });
                    view().test_id("rex-body").child(server_group(
                        "rockymac-rex",
                        || true,
                        || 1,
                        add,
                        Some("No sessions"),
                        text("default-session"),
                    ))
                },
            ))
    }

    let mut cfg = EngineConfig::new(Root::of::<SidebarTabsBench>());
    cfg.viewport = nsh_core::Size::new(Points(320.0), Points(400.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:sidebar-tabs")?;
    app.wait_for("id:sessions-body")?;
    app.wait_for("id:sidebar-tab-rex-badge")?;

    // Switch to Rex tab -> server header and inline `+` appear.
    app.press("id:sidebar-tab-rex")?;
    app.wait_for("id:rex-body")?;
    app.wait_for("rockymac-rex")?;
    app.press("id:rex-server-add-rockymac")?;
    assert_eq!(added.lock().unwrap().as_slice(), &["rockymac"]);

    // Switch back to Sessions tab -> Sessions body returns.
    app.press("id:sidebar-tab-sessions")?;
    app.wait_for("id:sessions-body")?;
    Ok(())
}

#[test]
fn rex_sidebar_context_menu_exposes_destructive_delete_session() {
    let normal = super::sidebar::session_context_acts(false);
    let keys: Vec<&str> = normal.iter().map(|a| a.key).collect();
    assert_eq!(keys, vec!["continue", "rename", "refresh", "delete"]);
    let delete = normal.last().unwrap();
    assert_eq!(delete.name, "Delete session");
    assert_eq!(delete.symbol, "trash");
    assert!(delete.destructive);
    assert!(normal[..3].iter().all(|a| !a.destructive));

    let with_ack = super::sidebar::session_context_acts(true);
    let ack_keys: Vec<&str> = with_ack.iter().map(|a| a.key).collect();
    assert_eq!(ack_keys, vec!["acknowledge", "continue", "rename", "refresh", "delete"]);
    assert!(with_ack.last().unwrap().destructive);
}

#[test]
fn swipe_pane_switch_preserves_keyboard_open_and_dismissed_states() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Arc, Mutex, OnceLock};

    use nsh_base::TerminalEvent;
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    type TypedLog = Arc<Mutex<Vec<(usize, String)>>>;
    static TYPED: OnceLock<TypedLog> = OnceLock::new();
    let typed = TYPED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    typed.lock().unwrap().clear();

    #[component]
    fn SwipeKeyboardStateBench() -> impl IntoElement {
        let open = super::Open::new();
        let active_pane = signal(0_usize);
        let surface_ref = element_ref();
        let surface_focused = signal(false);
        surface_ref.on_focus_in(move || surface_focused.set(true));
        surface_ref.on_focus_out(move || surface_focused.set(false));

        let term_ref = component_ref::<nsh_base::Terminal>();
        let wants_focus = move || open.autofocus_allowed_untracked() && !surface_focused.get_untracked();
        let focus_terminal = bind_terminal_autofocus(term_ref, move || open.focus_tick(), wants_focus);
        let first_size = std::cell::Cell::new(true);
        let log = TYPED.get().unwrap().clone();

        let swipe_to = move |next: usize| {
            let keep_focus = surface_focused.get_untracked();
            batch(|| {
                active_pane.set(next);
                open.autofocus_allowed.set(keep_focus);
                if keep_focus {
                    open.refocus();
                }
            });
        };

        let term = nsh_base::terminal()
            .component_ref(&term_ref)
            .answers(false)
            .auto_resize(false)
            .test_id("persistent-rex-term")
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .on_data(move |data: &SharedString| {
                log.lock().unwrap().push((active_pane.get_untracked(), data.to_string()));
            })
            .on_resize(move |ev: &TerminalEvent| {
                if matches!(ev, TerminalEvent::Resize(cols, rows) if *cols > 0 && *rows > 0)
                    && first_size.replace(false)
                    && wants_focus()
                {
                    focus_terminal();
                }
            });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .test_id("swipe-next")
                            .on_press(move || swipe_to((active_pane.get_untracked() + 1) % 2))
                            .child(text("Swipe")),
                    )
                    .child(nsh_base::button().test_id("dismiss-kb").on_press(dismiss_keyboard).child(text("Hide")))
                    .child(text(move || format!("focused:{}", surface_focused.get())).test_id("focus-state")),
            )
            .child(view().element_ref(&surface_ref).flex_1().min_w(px(0.0)).min_h(px(0.0)).child(term))
    }

    let mut cfg = EngineConfig::new(Root::of::<SwipeKeyboardStateBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:persistent-rex-term")?;
    app.wait_for("text:focused:true")?;

    // 1. Swiping while keyboard is open keeps the persistent terminal focused without dropping it.
    app.press("id:swipe-next")?;
    app.wait_for("text:focused:true")?;
    app.press_keys(&["a"])?;
    assert_eq!(typed.lock().unwrap().as_slice(), &[(1, "a".to_owned())]);

    // 2. Dismissing the keyboard and swiping keeps the keyboard dismissed (does not re-focus).
    app.press("id:dismiss-kb")?;
    app.wait_for("text:focused:false")?;
    app.press("id:swipe-next")?;
    app.wait_for("text:focused:false")?;

    // 3. Tapping back into the terminal restores focus, and swiping keeps it open again.
    app.press("id:persistent-rex-term")?;
    app.wait_for("text:focused:true")?;
    app.press("id:swipe-next")?;
    app.wait_for("text:focused:true")?;
    app.press_keys(&["b"])?;
    assert_eq!(typed.lock().unwrap().as_slice(), &[(1, "a".to_owned()), (1, "b".to_owned())]);
    Ok(())
}

#[test]
fn ipad_dragging_floating_pane_does_not_pan_or_switch_pane_beneath() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexFloatingLayerInfo, RexLayoutNode, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IpadFloatingDragBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-float-drag-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![
            RexWindowInfo {
                window_id: "win:1".into(),
                label: "first".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: vec![RexFloatingLayerInfo {
                    layer_id: "layer:f1".into(),
                    bounds: [0.20, 0.15, 0.50, 0.60],
                    minimized: false,
                    layout: Some(RexLayoutNode::Block { block_id: "block:working".into() }),
                    block_ids: vec!["block:working".into()],
                }],
            },
            RexWindowInfo {
                window_id: "win:2".into(),
                label: "second".into(),
                focused_block_id: Some("block:blocked".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:blocked".into() }),
                block_ids: vec!["block:blocked".into()],
                floating_layers: Vec::new(),
            },
        ];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadFloatingDragBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-terminal-pager")?;
    app.wait_for("id:rex-floating-pane-block:working")?;
    app.wait_for("id:rex-pane-drag-block:working")?;

    let tiled_before = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing tiled pane")?.bounds;
    let float_before =
        app.screen().layout("id:rex-floating-pane-block:working")?.ok_or("missing floating pane")?.bounds;

    // 1. Dragging the floating pane right moves only the floating pane; the tiled pane beneath stays put.
    app.drag("id:rex-pane-drag-block:working", Point::new(Points(180.0), Points(20.0)), DragOptions::default())?;
    let tiled_after_right =
        app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("tiled pane vanished after right drag")?.bounds;
    let float_after_right =
        app.screen().layout("id:rex-floating-pane-block:working")?.ok_or("missing floating pane")?.bounds;
    assert!(
        float_after_right.origin.x.0 > float_before.origin.x.0 + 100.0,
        "expected floating pane to move right: before={float_before:?}, after={float_after_right:?}"
    );
    assert!(
        (tiled_after_right.origin.x.0 - tiled_before.origin.x.0).abs() < 1.0
            && (tiled_after_right.origin.y.0 - tiled_before.origin.y.0).abs() < 1.0,
        "tiled pane beneath should not move during floating pane drag: before={tiled_before:?}, after={tiled_after_right:?}"
    );

    // 2. Dragging the floating pane left (past the horizontal tab-swipe threshold) must NOT switch windows.
    app.drag("id:rex-pane-drag-block:working", Point::new(Points(-240.0), Points(0.0)), DragOptions::default())?;
    let tiled_after_left =
        app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("tiled pane switched away on left drag")?.bounds;
    let float_after_left =
        app.screen().layout("id:rex-floating-pane-block:working")?.ok_or("missing floating pane")?.bounds;
    assert!(
        float_after_left.origin.x.0 < float_after_right.origin.x.0 - 100.0,
        "expected floating pane to move left: before={float_after_right:?}, after={float_after_left:?}"
    );
    assert!(
        (tiled_after_left.origin.x.0 - tiled_before.origin.x.0).abs() < 1.0
            && (tiled_after_left.origin.y.0 - tiled_before.origin.y.0).abs() < 1.0,
        "tiled pane beneath should stay fixed after left drag: before={tiled_before:?}, after={tiled_after_left:?}"
    );

    // 3. After releasing the floating pane, swiping on the pager itself still switches to window 2.
    app.drag("id:rex-split-pane-block:idle", Point::new(Points(-360.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("id:rex-split-pane-block:blocked")?;
    Ok(())
}

#[test]
fn ipad_floating_and_docking_rex_pane_keeps_terminal_mounted_in_place() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexFloatingLayerInfo, RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn IpadRexFloatMountBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-float-mount-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let tiled_snap = || {
            let mut snap = sample_snapshot();
            snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
                window_id: "win:1".into(),
                label: "first".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Split {
                    split_id: "split:1".into(),
                    direction: RexSplitDirection::Horizontal,
                    ratio: 0.5,
                    before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                    after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
                }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: Vec::new(),
            }];
            snap
        };
        let floating_snap = || {
            let mut snap = sample_snapshot();
            snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
                window_id: "win:1".into(),
                label: "first".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: vec![RexFloatingLayerInfo {
                    layer_id: "layer:f1".into(),
                    bounds: [0.18, 0.14, 0.64, 0.70],
                    minimized: false,
                    layout: Some(RexLayoutNode::Block { block_id: "block:working".into() }),
                    block_ids: vec!["block:working".into()],
                }],
            }];
            snap
        };

        host.rex_list().set(Some(tiled_snap()));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        let floated = signal(false);
        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                nsh_base::button()
                    .test_id("toggle-rex-float")
                    .on_press(move || {
                        let next = !floated.get_untracked();
                        floated.set(next);
                        host.rex_list().set(Some(if next { floating_snap() } else { tiled_snap() }));
                    })
                    .child(text("toggle")),
            )
            .child(super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadRexFloatMountBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-pane-block:working")?;

    let term_before = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("rex-terminal-block:working"))
        .ok_or("missing rex terminal before float")?
        .id;

    // Float block:working — must keep the exact same mounted Terminal node and stack above block:idle.
    app.press("id:toggle-rex-float")?;
    app.wait_for("id:rex-floating-pane-block:working")?;
    let nodes_floating = app.screen().layout_nodes();
    let term_floating = nodes_floating
        .iter()
        .find(|n| n.test_id.as_deref() == Some("rex-terminal-block:working"))
        .ok_or("missing rex terminal while floating")?
        .id;
    assert_eq!(
        term_floating, term_before,
        "floating a Rex pane must keep its Terminal node mounted in place without remounting"
    );
    let pos_idle = nodes_floating
        .iter()
        .position(|n| n.test_id.as_deref() == Some("rex-terminal-block:idle"))
        .ok_or("missing idle terminal while floating")?;
    let pos_working = nodes_floating
        .iter()
        .position(|n| n.test_id.as_deref() == Some("rex-terminal-block:working"))
        .ok_or("missing working terminal while floating")?;
    assert!(pos_working > pos_idle, "floating Rex pane must stack above tiled pane in paint order");

    // Dock block:working — must still keep the exact same mounted Terminal node.
    app.press("id:toggle-rex-float")?;
    app.wait_for("id:rex-split-pane-block:working")?;
    let term_docked = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("rex-terminal-block:working"))
        .ok_or("missing rex terminal after dock")?
        .id;
    assert_eq!(
        term_docked, term_before,
        "docking a Rex pane must keep its Terminal node mounted in place without remounting"
    );
    Ok(())
}

#[test]
fn ipad_tapping_split_pane_body_or_header_focuses_pane_and_moves_toolbar() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use crate::desk::Desk;

    #[component]
    fn IpadSplitPaneTapFocusBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-tap-focus-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "shell".into(),
            focused_block_id: Some("block:working".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into()],
            floating_layers: Vec::new(),
        }];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(
                text(move || {
                    let active = rex_open.picked().map(|(_, t)| t.block_id).unwrap_or_default();
                    format!("active:{active}")
                })
                .test_id("active-pane-probe"),
            )
            .child(super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadSplitPaneTapFocusBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-terminal-block:idle")?;
    app.wait_for("id:rex-terminal-block:working")?;
    app.wait_for("text:active:block:working")?;

    // 1. Tapping inside the unfocused left pane's terminal body (not its titlebar) must focus
    //    that pane so the active selection and pane header toolbar move to it.
    app.press("id:rex-terminal-block:idle")?;
    app.wait_for("text:active:block:idle")?;
    assert!(
        app.screen().layout("id:rex-pane-actions-block:idle")?.is_some(),
        "focused left pane must show its header actions toolbar"
    );

    // 2. Tapping the unfocused right pane's header (outside its drag pill) focuses the right pane
    //    without accidentally triggering its hidden Close button.
    app.press("id:rex-pane-header-block:working")?;
    app.wait_for("text:active:block:working")?;
    assert!(
        app.screen().layout("id:rex-split-pane-block:working")?.is_some(),
        "tapping an unfocused pane header must focus it rather than trigger hidden actions"
    );

    // 3. Tapping back inside the left terminal body focuses the left pane again.
    app.press("id:rex-terminal-block:idle")?;
    app.wait_for("text:active:block:idle")?;
    Ok(())
}

#[test]
fn desktop_dragging_split_divider_reflows_both_terminals() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        keymap::When,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn DesktopSplitReflowBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(desktop_split_reflow_content)
    }

    fn desktop_split_reflow_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-split-reflow-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "split".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into()],
            floating_layers: Vec::new(),
        }];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let sizes = signal(SharedString::from("sizes:none"));
        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("f8", opts, move |_| {
            let fmt = |block: &str| {
                host.rex_viewport_size_for(&("studio".into(), "sess:1".into(), block.into()))
                    .map_or("none".to_owned(), |(c, r)| format!("{c}x{r}"))
            };
            sizes.set(format!("sizes:{}|{}", fmt("block:idle"), fmt("block:working")).into());
        });

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(text(move || sizes.get()).test_id("split-sizes"))
            .child(super::main_view(desk, rex_open))
    }

    fn read_sizes(app: &mut Headless) -> Result<String, Box<dyn std::error::Error>> {
        app.press_keys(&["f8"])?;
        Ok(app.screen().texts().into_iter().find(|s| s.starts_with("sizes:")).ok_or("missing sizes label")?.to_owned())
    }

    let mut cfg = EngineConfig::new(Root::of::<DesktopSplitReflowBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(1400.0), Points(900.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-divider")?;
    app.wait_for("id:rex-terminal-block:idle")?;
    app.wait_for("id:rex-terminal-block:working")?;
    app.wait(std::time::Duration::from_millis(300))?;
    let before = read_sizes(&mut app)?;

    app.drag_and_hold("id:rex-split-divider", Point::new(Points(-250.0), Points(0.0)), DragOptions::default())?;
    app.wait(std::time::Duration::from_millis(300))?;
    let mid = read_sizes(&mut app)?;
    app.drop_held()?;
    app.wait(std::time::Duration::from_millis(400))?;
    let after = read_sizes(&mut app)?;
    eprintln!("before={before} mid={mid} after={after}");
    assert_ne!(before, after, "terminal viewports must reflow after dragging the divider");
    Ok(())
}

#[test]
fn desktop_dragging_split_divider_does_not_reframe_terminal_rows() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        keymap::When,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn DesktopSplitDragBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-split-bench-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "split".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into()],
            floating_layers: Vec::new(),
        }];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let filled = signal(SharedString::from("filled:no"));
        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("f7", opts, move |_| {
            let mut bytes = Vec::new();
            for i in 0..400 {
                bytes.extend_from_slice(
                    format!(
                        "\x1b[3{}m{i:04}\x1b[0m drwxr-xr-x  12 rocky staff  384 Dec 16 09:{:02} \x1b[1;34msrc/screens/panels/rex/split\x1b[0m some more text to fill the row out\r\n",
                        i % 7 + 1,
                        i % 60
                    )
                    .as_bytes(),
                );
            }
            let a = host.rex_test_write(&("studio".into(), "sess:1".into(), "block:idle".into()), &bytes);
            let b = host.rex_test_write(&("studio".into(), "sess:1".into(), "block:working".into()), &bytes);
            filled.set(format!("filled:{a}{b}").into());
        });

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(text(move || filled.get()).test_id("bench-filled"))
            .child(super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<DesktopSplitDragBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(1600.0), Points(1000.0));
    cfg.content_culling = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-divider")?;
    app.wait_for("id:rex-terminal-block:idle")?;
    app.wait_for("id:rex-terminal-block:working")?;
    app.wait(std::time::Duration::from_millis(300))?;
    app.press_keys(&["f7"])?;
    app.wait_for("text:filled:truetrue")?;
    app.wait(std::time::Duration::from_millis(300))?;

    let frames = Arc::new(AtomicUsize::new(0));
    let sink = frames.clone();
    app.observe(move |_step, batch| {
        let n = batch.items.iter().filter(|item| matches!(item, nsh_core::MountItem::Frame { .. })).count();
        sink.fetch_add(n, Ordering::Relaxed);
    });

    // 400pt is 40 pointer moves. The pane boxes, headers and divider move each time, but the
    // terminals (hundreds of row views each) must hold still until the drag ends.
    app.drag_and_hold("id:rex-split-divider", Point::new(Points(-400.0), Points(0.0)), DragOptions::default())?;
    let during = frames.swap(0, Ordering::Relaxed);
    app.drop_held()?;
    app.wait(std::time::Duration::from_millis(300))?;
    let after = frames.swap(0, Ordering::Relaxed);
    assert!(during < 40 * 30, "dragging the divider re-framed {during} views (terminal rows re-laid out every move)");
    assert!(after > 200, "releasing the divider must re-fit the terminals' rows once, re-framed only {after}");
    Ok(())
}

#[test]
fn ipad_dragging_split_divider_stays_smooth_across_stale_list_refreshes() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        keymap::When,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IpadSplitDragBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-split-drag-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let make_snap = |ratio: f32, title: &str| {
            let mut snap = sample_snapshot();
            snap.hosts[0].sessions[0].blocks[0].title = Some(title.to_owned());
            snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
                window_id: "win:1".into(),
                label: "split".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Split {
                    split_id: "split:1".into(),
                    direction: RexSplitDirection::Horizontal,
                    ratio,
                    before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                    after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
                }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: Vec::new(),
            }];
            snap
        };

        host.rex_list().set(Some(make_snap(0.50, "shell-initial")));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let cached_ratio_label = move || {
            let r = host.rex_list().with(|list| {
                list.as_ref()
                    .and_then(|l| l.hosts.first())
                    .and_then(|h| h.sessions.first())
                    .and_then(|s| s.windows.first())
                    .and_then(|w| match w.layout.as_ref() {
                        Some(RexLayoutNode::Split { ratio, .. }) => Some(*ratio),
                        _ => None,
                    })
                    .unwrap_or(-1.0)
            });
            SharedString::from(format!("cached-ratio:{r:.2}"))
        };

        let opts = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
        on_key_with("f9", opts, move |_| {
            host.rex_list().set(Some(make_snap(0.50, "shell-stale-refresh")));
        });

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(text(cached_ratio_label).test_id("split-cached-ratio"))
            .child(super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadSplitDragBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-divider")?;
    app.wait_for("id:rex-split-pane-block:idle")?;
    app.wait_for("id:rex-split-pane-block:working")?;
    app.wait_for("text:cached-ratio:0.50")?;

    let div_before = app.screen().layout("id:rex-split-divider")?.ok_or("missing divider")?.bounds;
    let left_before = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing left pane")?.bounds;
    let right_before = app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing right pane")?.bounds;

    // 1. Drag divider right and hold: divider & panes follow immediately via local draft,
    //    without mutating Host's cached RexList mid-drag.
    app.drag_and_hold("id:rex-split-divider", Point::new(Points(160.0), Points(0.0)), DragOptions::default())?;
    let div_mid = app.screen().layout("id:rex-split-divider")?.ok_or("missing divider mid-drag")?.bounds;
    let left_mid = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing left pane mid-drag")?.bounds;
    let right_mid =
        app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing right pane mid-drag")?.bounds;
    assert!(
        div_mid.origin.x.0 > div_before.origin.x.0 + 130.0,
        "expected divider to move right during drag: before={div_before:?}, mid={div_mid:?}"
    );
    assert!(
        left_mid.size.width.0 > left_before.size.width.0 + 130.0
            && right_mid.size.width.0 < right_before.size.width.0 - 130.0,
        "expected split panes to resize with divider: left=({left_before:?} -> {left_mid:?}), right=({right_before:?} -> {right_mid:?})"
    );
    app.wait_for("text:cached-ratio:0.50")?;

    // 2. A background stale RexList refresh (still at 0.50) arriving mid-drag must NOT snap back.
    app.press_keys(&["f9"])?;
    let div_after_stale =
        app.screen().layout("id:rex-split-divider")?.ok_or("missing divider after stale refresh")?.bounds;
    let left_after_stale =
        app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing left pane after stale refresh")?.bounds;
    assert!(
        (div_after_stale.origin.x.0 - div_mid.origin.x.0).abs() < 1.0
            && (left_after_stale.size.width.0 - left_mid.size.width.0).abs() < 1.0,
        "stale RexList refresh snapped divider back mid-drag: mid={div_mid:?}, after_stale={div_after_stale:?}"
    );

    // 3. Releasing commits the final ratio once and keeps the divider & panes in place without flashing.
    app.drop_held()?;
    let div_released = app.screen().layout("id:rex-split-divider")?.ok_or("missing divider after drop")?.bounds;
    let left_released = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing left after drop")?.bounds;
    assert!(
        (div_released.origin.x.0 - div_mid.origin.x.0).abs() < 1.0
            && (left_released.size.width.0 - left_mid.size.width.0).abs() < 1.0,
        "divider jumped on release: mid={div_mid:?}, released={div_released:?}"
    );
    let committed_ratio: f32 = app
        .screen()
        .texts()
        .into_iter()
        .find_map(|s| s.strip_prefix("cached-ratio:"))
        .ok_or("missing cached ratio label")?
        .parse()?;
    assert!(
        committed_ratio > 0.62,
        "expected release to commit updated ratio into Host RexCache, got {committed_ratio}"
    );
    Ok(())
}

#[test]
fn ipad_dragging_pane_pill_shows_gpu_ghost_and_swaps_on_drop() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IpadRearrangeBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-rearrange-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![RexWindowInfo {
            window_id: "win:1".into(),
            label: "split".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Split {
                split_id: "split:1".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: 0.5,
                before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
            }),
            block_ids: vec!["block:idle".into(), "block:working".into()],
            floating_layers: Vec::new(),
        }];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadRearrangeBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-pane-drag-block:idle")?;
    app.wait_for("id:rex-split-pane-block:working")?;

    let idle_before = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing idle pane")?.bounds;
    let working_before = app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing working pane")?.bounds;
    assert!(idle_before.origin.x.0 < working_before.origin.x.0);

    // Drag left pane's pill into the center of the right pane: ghost pill + swap preview appear.
    app.drag_and_hold("id:rex-pane-drag-block:idle", Point::new(Points(620.0), Points(320.0)), DragOptions::default())?;
    app.wait_for("id:rex-drag-ghost")?;
    app.wait_for("id:rex-drop-preview")?;

    // Drop commits the swap cleanly and clears ghost & drop preview.
    app.drop_held()?;
    let idle_after = app.screen().layout("id:rex-split-pane-block:idle")?.ok_or("missing idle pane after")?.bounds;
    let working_after =
        app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing working pane after")?.bounds;
    assert!(
        idle_after.origin.x.0 > working_after.origin.x.0,
        "expected panes to swap on drop: idle={idle_after:?}, working={working_after:?}"
    );
    assert!(app.screen().layout("id:rex-drag-ghost")?.is_none());
    assert!(app.screen().layout("id:rex-drop-preview")?.is_none());
    Ok(())
}

#[test]
fn ipad_and_desktop_keep_consistent_pane_height_top_gap_tools_dock_and_minimap_across_split_and_single_tabs()
-> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexSplitDirection, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    fn make_mixed_windows_session() -> View {
        let root = std::env::temp_dir().join(format!(
            "icebow-rex-consistent-{}-{}",
            std::process::id(),
            nsh_core::time::unix_ms() as u64
        ));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![
            RexWindowInfo {
                window_id: "win:split".into(),
                label: "split".into(),
                focused_block_id: Some("block:working".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Split {
                    split_id: "split:h".into(),
                    direction: RexSplitDirection::Horizontal,
                    ratio: 0.4,
                    before: Box::new(RexLayoutNode::Block { block_id: "block:idle".into() }),
                    after: Box::new(RexLayoutNode::Block { block_id: "block:working".into() }),
                }),
                block_ids: vec!["block:idle".into(), "block:working".into()],
                floating_layers: Vec::new(),
            },
            RexWindowInfo {
                window_id: "win:single".into(),
                label: "single".into(),
                focused_block_id: Some("block:blocked".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:blocked".into() }),
                block_ids: vec!["block:blocked".into()],
                floating_layers: Vec::new(),
            },
        ];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:working".into(),
                block_label: "build".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::main_view(desk, rex_open)).child(
            nsh_base::button().test_id("test-switch-single").h(px(1.0)).w(px(1.0)).on_press(move || {
                rex_open.focus_pane(
                    desk,
                    host,
                    RexTarget {
                        host_id: "studio".into(),
                        host_label: "Studio".into(),
                        session_id: "sess:1".into(),
                        session_label: "main".into(),
                        block_id: "block:blocked".into(),
                        block_label: "claude".into(),
                    },
                );
            }),
        )
    }

    #[component]
    fn IpadMixedBench() -> impl IntoElement {
        make_mixed_windows_session()
    }

    #[component]
    fn DesktopMixedBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(make_mixed_windows_session)
    }

    // 1. iPad: split tab vs single-pane tab after swiping.
    let mut ipad_cfg = EngineConfig::new(Root::of::<IpadMixedBench>());
    ipad_cfg.environment.os = Os::Ios;
    ipad_cfg.environment.idiom = Idiom::Pad;
    ipad_cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut ipad = Headless::start(ipad_cfg).map_err(|e| e.to_string())?;
    ipad.wait_for("id:rex-split-pane-block:working")?;
    ipad.wait_for("id:rex-pane-header-block:working")?;
    ipad.wait_for("id:terminal-tab-pill")?;
    ipad.wait_for("id:rex-pane-add")?;

    // Tap active tab pill to pulse the minimap on Tab 1 (split).
    ipad.press("id:rex-pane-tab-win:split")?;
    ipad.wait_for("id:terminal-minimap-hud")?;

    let split_pane = ipad.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing split pane")?.bounds;
    let split_hdr = ipad.screen().layout("id:rex-pane-header-block:working")?.ok_or("missing split header")?.bounds;
    let split_more = ipad.screen().layout("id:rex-pane-more-block:working")?.ok_or("missing split more")?.bounds;
    let split_sr =
        ipad.screen().layout("id:rex-pane-split-right-block:working")?.ok_or("missing split split-right")?.bounds;
    let split_sd =
        ipad.screen().layout("id:rex-pane-split-down-block:working")?.ok_or("missing split split-down")?.bounds;
    let split_close = ipad.screen().layout("id:rex-split-close-block:working")?.ok_or("missing split close")?.bounds;
    let split_pill = ipad.screen().layout("id:terminal-tab-pill")?.ok_or("missing split pill")?.bounds;
    let split_add = ipad.screen().layout("id:rex-pane-add")?.ok_or("missing split add")?.bounds;
    let split_hud = ipad.screen().layout("id:terminal-minimap-hud")?.ok_or("missing split hud")?.bounds;

    assert!(
        split_hud.origin.y.0 >= split_hdr.origin.y.0 + split_hdr.size.height.0 + 6.0,
        "minimap HUD must sit cleanly below split pane header without overlapping tools: hud={split_hud:?}, hdr={split_hdr:?}"
    );
    assert!(
        split_hud.origin.y.0 >= split_close.origin.y.0 + split_close.size.height.0,
        "minimap HUD must never overlap Close button: hud={split_hud:?}, close={split_close:?}"
    );

    // Swipe horizontally from split tab -> single-pane tab.
    ipad.drag("id:rex-split-pane-block:working", Point::new(Points(-360.0), Points(0.0)), DragOptions::default())?;
    ipad.wait_for("id:rex-split-pane-block:blocked")?;
    ipad.wait_for("id:rex-pane-header-block:blocked")?;
    ipad.wait_for("id:terminal-minimap-hud")?;

    let single_pane = ipad.screen().layout("id:rex-split-pane-block:blocked")?.ok_or("missing single pane")?.bounds;
    let single_hdr = ipad.screen().layout("id:rex-pane-header-block:blocked")?.ok_or("missing single header")?.bounds;
    let single_more = ipad.screen().layout("id:rex-pane-more-block:blocked")?.ok_or("missing single more")?.bounds;
    let single_sr =
        ipad.screen().layout("id:rex-pane-split-right-block:blocked")?.ok_or("missing single split-right")?.bounds;
    let single_sd =
        ipad.screen().layout("id:rex-pane-split-down-block:blocked")?.ok_or("missing single split-down")?.bounds;
    let single_close = ipad.screen().layout("id:rex-split-close-block:blocked")?.ok_or("missing single close")?.bounds;
    let single_pill = ipad.screen().layout("id:terminal-tab-pill")?.ok_or("missing single pill")?.bounds;
    let single_add = ipad.screen().layout("id:rex-pane-add")?.ok_or("missing single add")?.bounds;
    let single_hud = ipad.screen().layout("id:terminal-minimap-hud")?.ok_or("missing single hud")?.bounds;

    // Exact same pane top gap, pane height, and header height across split and single tabs.
    assert!(
        (split_pane.origin.y.0 - single_pane.origin.y.0).abs() < 0.5,
        "top gap jumped between split and single tab: split={split_pane:?}, single={single_pane:?}"
    );
    assert!(
        (split_pane.size.height.0 - single_pane.size.height.0).abs() < 0.5,
        "pane height jumped between split and single tab: split={split_pane:?}, single={single_pane:?}"
    );
    assert!(
        (split_hdr.origin.y.0 - single_hdr.origin.y.0).abs() < 0.5
            && (split_hdr.size.height.0 - single_hdr.size.height.0).abs() < 0.5,
        "pane titlebar geometry jumped: split={split_hdr:?}, single={single_hdr:?}"
    );
    // Exact same trailing tools vertical alignment and right edge; single-pane hides Float & Zoom.
    assert!(
        (split_close.origin.y.0 - single_close.origin.y.0).abs() < 0.5
            && ((split_close.origin.x.0 + split_close.size.width.0)
                - (single_close.origin.x.0 + single_close.size.width.0))
                .abs()
                < 0.5,
        "trailing pane tools moved between split and single tab: split={split_close:?}, single={single_close:?}"
    );
    assert!(
        (split_sr.origin.x.0 - single_sr.origin.x.0).abs() < 0.5
            && (split_sr.origin.y.0 - single_sr.origin.y.0).abs() < 0.5
            && (split_sd.origin.x.0 - single_sd.origin.x.0).abs() < 0.5
            && (split_sd.origin.y.0 - single_sd.origin.y.0).abs() < 0.5,
        "Split right / Split down must stay anchored when Float & Zoom show/hide: split=({split_sr:?}, {split_sd:?}), single=({single_sr:?}, {single_sd:?})"
    );
    assert!(
        (split_more.origin.y.0 - single_more.origin.y.0).abs() < 0.5 && single_more.origin.x.0 > split_more.origin.x.0,
        "single-pane more menu stays aligned vertically and shifts right when Float/Zoom hide: split={split_more:?}, single={single_more:?}"
    );
    assert!(ipad.screen().layout("id:rex-pane-float-block:blocked")?.is_none(), "single pane hides Float");
    assert!(ipad.screen().layout("id:rex-pane-zoom-block:blocked")?.is_none(), "single pane hides Zoom");
    // Exact same bottom dock pill & `+` position (zero horizontal shift, zero `+` teleport).
    assert!(
        (split_pill.origin.x.0 - single_pill.origin.x.0).abs() < 0.5
            && (split_pill.origin.y.0 - single_pill.origin.y.0).abs() < 0.5,
        "bottom tab pill jumped between split and single tab: split={split_pill:?}, single={single_pill:?}"
    );
    assert!(
        (split_add.origin.x.0 - single_add.origin.x.0).abs() < 0.5
            && (split_add.origin.y.0 - single_add.origin.y.0).abs() < 0.5,
        "+ button moved between split and single tab: split={split_add:?}, single={single_add:?}"
    );
    // Exact same minimap HUD position without overlap.
    assert!(
        (split_hud.origin.x.0 - single_hud.origin.x.0).abs() < 0.5
            && (split_hud.origin.y.0 - single_hud.origin.y.0).abs() < 0.5,
        "minimap HUD jumped between split and single tab: split={split_hud:?}, single={single_hud:?}"
    );
    assert!(
        single_hud.origin.y.0 >= single_hdr.origin.y.0 + single_hdr.size.height.0 + 6.0,
        "minimap HUD overlaps single-pane header: hud={single_hud:?}, hdr={single_hdr:?}"
    );
    drop(ipad);

    // 2. Desktop: split tab vs single-pane tab keep identical 30pt titlebar height and 3pt top gap.
    let mut desk_cfg = EngineConfig::new(Root::of::<DesktopMixedBench>());
    desk_cfg.environment.os = Os::MacOs;
    desk_cfg.environment.idiom = Idiom::Desktop;
    desk_cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(720.0));
    let mut desk_app = Headless::start(desk_cfg).map_err(|e| e.to_string())?;
    desk_app.wait_for("id:rex-pane-header-block:working")?;

    let d_split_pane =
        desk_app.screen().layout("id:rex-split-pane-block:working")?.ok_or("missing desktop split pane")?.bounds;
    let d_split_hdr =
        desk_app.screen().layout("id:rex-pane-header-block:working")?.ok_or("missing desktop split hdr")?.bounds;
    let d_split_close =
        desk_app.screen().layout("id:rex-split-close-block:working")?.ok_or("missing desktop split close")?.bounds;

    desk_app.press("id:test-switch-single")?;
    desk_app.wait_for("id:rex-pane-header-block:blocked")?;

    let d_single_pane =
        desk_app.screen().layout("id:rex-split-pane-block:blocked")?.ok_or("missing desktop single pane")?.bounds;
    let d_single_hdr =
        desk_app.screen().layout("id:rex-pane-header-block:blocked")?.ok_or("missing desktop single hdr")?.bounds;
    let d_single_close =
        desk_app.screen().layout("id:rex-split-close-block:blocked")?.ok_or("missing desktop single close")?.bounds;

    assert!(
        (d_split_pane.origin.y.0 - d_single_pane.origin.y.0).abs() < 0.5,
        "desktop top gap differed between split and single pane: split={d_split_pane:?}, single={d_single_pane:?}"
    );
    assert!(
        (d_split_pane.size.height.0 - d_single_pane.size.height.0).abs() < 0.5,
        "desktop pane height differed: split={d_split_pane:?}, single={d_single_pane:?}"
    );
    assert!(
        (d_split_hdr.origin.y.0 - d_single_hdr.origin.y.0).abs() < 0.5
            && (d_split_hdr.size.height.0 - d_single_hdr.size.height.0).abs() < 0.5
            && (d_single_hdr.size.height.0 - 30.0).abs() < 0.5,
        "desktop titlebar height/top differed: split={d_split_hdr:?}, single={d_single_hdr:?}"
    );
    assert!(
        (d_split_close.origin.y.0 - d_single_close.origin.y.0).abs() < 0.5
            && ((d_split_close.origin.x.0 + d_split_close.size.width.0)
                - (d_single_close.origin.x.0 + d_single_close.size.width.0))
                .abs()
                < 0.5,
        "desktop trailing tools shifted: split={d_split_close:?}, single={d_single_close:?}"
    );
    Ok(())
}

#[test]
fn watched_blocks_for_list_includes_adjacent_windows_on_tablet_and_adjacent_panes_on_phone() {
    use icebow_proto::{RexLayoutNode, RexWindowInfo};

    let mut snap = sample_snapshot();
    // Add a fourth terminal block so we can test 3+ windows/panes and confirm non-adjacent ones stay excluded.
    snap.hosts[0].sessions[0].blocks.push(RexBlockInfo {
        block_id: "block:fourth".into(),
        label: "fourth".into(),
        creator_name: "com.superlogical.terminal".into(),
        title: Some("zsh".into()),
        pwd: Some("/tmp".into()),
        program_state: Some("idle".into()),
        program_kind: None,
        program_detail: None,
        ..RexBlockInfo::default()
    });
    snap.hosts[0].sessions[0].windows = vec![
        RexWindowInfo {
            window_id: "win:0".into(),
            label: "w0".into(),
            focused_block_id: Some("block:idle".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
            block_ids: vec!["block:idle".into()],
            floating_layers: Vec::new(),
        },
        RexWindowInfo {
            window_id: "win:1".into(),
            label: "w1".into(),
            focused_block_id: Some("block:working".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:working".into() }),
            block_ids: vec!["block:working".into()],
            floating_layers: Vec::new(),
        },
        RexWindowInfo {
            window_id: "win:2".into(),
            label: "w2".into(),
            focused_block_id: Some("block:blocked".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:blocked".into() }),
            block_ids: vec!["block:blocked".into()],
            floating_layers: Vec::new(),
        },
        RexWindowInfo {
            window_id: "win:3".into(),
            label: "w3".into(),
            focused_block_id: Some("block:fourth".into()),
            zoomed_block_id: None,
            layout: Some(RexLayoutNode::Block { block_id: "block:fourth".into() }),
            block_ids: vec!["block:fourth".into()],
            floating_layers: Vec::new(),
        },
    ];

    let target_w0 = RexTarget {
        host_id: "studio".into(),
        host_label: "Studio".into(),
        session_id: "sess:1".into(),
        session_label: "main".into(),
        block_id: "block:idle".into(),
        block_label: "shell".into(),
    };
    let target_w1 = RexTarget { block_id: "block:working".into(), ..target_w0.clone() };

    // Desktop only watches the active window.
    assert_eq!(watched_blocks_for_list(&snap, &target_w0, true, true), vec!["block:idle"]);
    assert_eq!(watched_blocks_for_list(&snap, &target_w1, true, true), vec!["block:working"]);

    // Tablet watches active window + immediate prev & next windows (not win:3 when on win:1).
    assert_eq!(watched_blocks_for_list(&snap, &target_w0, false, true), vec!["block:idle", "block:working"]);
    assert_eq!(
        watched_blocks_for_list(&snap, &target_w1, false, true),
        vec!["block:working", "block:idle", "block:blocked"]
    );

    // Phone watches active pane + immediate prev & next panes (session block order: idle, blocked, working, fourth).
    assert_eq!(watched_blocks_for_list(&snap, &target_w0, false, false), vec!["block:idle", "block:blocked"]);
    let target_p1 = RexTarget { block_id: "block:blocked".into(), ..target_w0 };
    assert_eq!(
        watched_blocks_for_list(&snap, &target_p1, false, false),
        vec!["block:blocked", "block:idle", "block:working"]
    );
}

#[test]
fn ipad_swipe_reveals_next_pane_side_by_side_without_clipping() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_proto::{RexLayoutNode, RexWindowInfo};
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IpadSideBySideSwipeBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-side-by-side-ipad-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        let mut snap = sample_snapshot();
        snap.hosts[0].sessions[0].windows = vec![
            RexWindowInfo {
                window_id: "win:1".into(),
                label: "first".into(),
                focused_block_id: Some("block:idle".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:idle".into() }),
                block_ids: vec!["block:idle".into()],
                floating_layers: Vec::new(),
            },
            RexWindowInfo {
                window_id: "win:2".into(),
                label: "second".into(),
                focused_block_id: Some("block:blocked".into()),
                zoomed_block_id: None,
                layout: Some(RexLayoutNode::Block { block_id: "block:blocked".into() }),
                block_ids: vec!["block:blocked".into()],
                floating_layers: Vec::new(),
            },
        ];
        host.rex_list().set(Some(snap));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IpadSideBySideSwipeBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Pad;
    cfg.viewport = nsh_core::Size::new(Points(1024.0), Points(768.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-split-pane-block:idle")?;

    let nodes = app.screen().layout_nodes();
    let find_node = |id: &str| {
        nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .cloned()
            .ok_or_else(|| format!("missing layout node `{id}`"))
    };
    let pager = find_node("rex-terminal-pager")?;
    let stage = find_node("rex-split-stage")?;
    let first_before = find_node("rex-split-pane-block:idle")?;
    let next_before = find_node("rex-split-pane-block:blocked")?;

    assert!(pager.clips, "outer pager must clip to the viewport");
    assert!(!stage.clips, "sliding rex-split-stage must NOT clip adjacent panes (overflow_hidden regression)");
    assert!(!next_before.hidden, "immediate next pane must be pre-laid-out offscreen, not display:none");

    let expected_gap = SPLIT_GUTTER + PAGER_PAGE_GAP;
    let actual_gap =
        next_before.bounds.origin.x.0 - (first_before.bounds.origin.x.0 + first_before.bounds.size.width.0);
    assert!(
        (actual_gap - expected_gap).abs() < 1.5,
        "next pane must sit right next to current pane across gap={expected_gap}: actual_gap={actual_gap}, first={:?}, next={:?}",
        first_before.bounds,
        next_before.bounds
    );
    assert!(
        (next_before.bounds.origin.y.0 - first_before.bounds.origin.y.0).abs() < 0.5
            && (next_before.bounds.size.width.0 - first_before.bounds.size.width.0).abs() < 0.5
            && (next_before.bounds.size.height.0 - first_before.bounds.size.height.0).abs() < 0.5,
        "next pane size & vertical alignment must match current pane: first={:?}, next={:?}",
        first_before.bounds,
        next_before.bounds
    );

    // Swiping left settles the next pane seamlessly onto the active slot and parks the previous pane to its left.
    app.drag("id:rex-split-pane-block:idle", Point::new(Points(-320.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("id:rex-split-pane-block:blocked")?;
    let after_nodes = app.screen().layout_nodes();
    let settled = after_nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("rex-split-pane-block:blocked"))
        .ok_or("missing settled next pane")?;
    let prev_after = after_nodes
        .iter()
        .find(|n| n.test_id.as_deref() == Some("rex-split-pane-block:idle"))
        .ok_or("missing previous pane after swipe")?;
    assert!(
        (settled.bounds.origin.x.0 - first_before.bounds.origin.x.0).abs() < 1.0,
        "settled next pane did not land on active origin: expected={}, got={:?}",
        first_before.bounds.origin.x.0,
        settled.bounds
    );
    let prev_gap = settled.bounds.origin.x.0 - (prev_after.bounds.origin.x.0 + prev_after.bounds.size.width.0);
    assert!(
        !prev_after.hidden && (prev_gap - expected_gap).abs() < 1.5,
        "previous pane must stay parked immediately to the left across gap={expected_gap}: prev_gap={prev_gap}, prev={:?}, settled={:?}",
        prev_after.bounds,
        settled.bounds
    );
    Ok(())
}

#[test]
fn iphone_swipe_reveals_next_pane_side_by_side_and_settles() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::desk::Desk;

    #[component]
    fn IphoneSideBySideSwipeBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-side-by-side-iphone-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        host.rex_list().set(Some(sample_snapshot()));
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(super::main_view(desk, rex_open))
    }

    let mut cfg = EngineConfig::new(Root::of::<IphoneSideBySideSwipeBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-phone-pane-block:idle")?;

    let nodes = app.screen().layout_nodes();
    let find_node = |id: &str| {
        nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .cloned()
            .ok_or_else(|| format!("missing phone layout node `{id}`"))
    };
    let pager = find_node("rex-terminal-pager")?;
    let first_before = find_node("rex-phone-pane-block:idle")?;
    let next_before = find_node("rex-phone-pane-block:blocked")?;
    let stage = nodes.iter().find(|n| n.id == first_before.parent).ok_or("missing phone pager stage")?;

    assert!(pager.clips, "phone outer pager must clip to viewport");
    assert!(!stage.clips, "phone sliding stage must NOT clip adjacent panes");
    assert!(!next_before.hidden, "immediate next phone pane must be laid out offscreen right next to current pane");
    let actual_gap =
        next_before.bounds.origin.x.0 - (first_before.bounds.origin.x.0 + first_before.bounds.size.width.0);
    assert!(
        (actual_gap - PAGER_PAGE_GAP).abs() < 1.5,
        "next phone pane must sit right next to current pane across PAGER_PAGE_GAP={PAGER_PAGE_GAP}: actual_gap={actual_gap}, first={:?}, next={:?}",
        first_before.bounds,
        next_before.bounds
    );
    assert!(
        (next_before.bounds.size.width.0 - first_before.bounds.size.width.0).abs() < 0.5
            && (next_before.bounds.size.height.0 - first_before.bounds.size.height.0).abs() < 0.5,
        "next phone pane size must match current pane: first={:?}, next={:?}",
        first_before.bounds,
        next_before.bounds
    );

    // Swiping left settles `block:blocked` onto active origin and lines up both prev (`idle`) and next (`working`).
    app.drag("id:rex-phone-pane-block:idle", Point::new(Points(-160.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("id:rex-phone-pane-block:blocked")?;
    let after_nodes = app.screen().layout_nodes();
    let find_after = |id: &str| {
        after_nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .cloned()
            .ok_or_else(|| format!("missing phone node `{id}` after swipe"))
    };
    let settled = find_after("rex-phone-pane-block:blocked")?;
    let prev_after = find_after("rex-phone-pane-block:idle")?;
    let next_after = find_after("rex-phone-pane-block:working")?;
    assert!(
        (settled.bounds.origin.x.0 - first_before.bounds.origin.x.0).abs() < 1.0,
        "settled phone pane did not land at active origin: expected={}, got={:?}",
        first_before.bounds.origin.x.0,
        settled.bounds
    );
    let prev_gap = settled.bounds.origin.x.0 - (prev_after.bounds.origin.x.0 + prev_after.bounds.size.width.0);
    let next_gap = next_after.bounds.origin.x.0 - (settled.bounds.origin.x.0 + settled.bounds.size.width.0);
    assert!(
        !prev_after.hidden && (prev_gap - PAGER_PAGE_GAP).abs() < 1.5,
        "previous phone pane must park to the left across PAGER_PAGE_GAP: prev_gap={prev_gap}"
    );
    assert!(
        !next_after.hidden && (next_gap - PAGER_PAGE_GAP).abs() < 1.5,
        "new next phone pane must line up to the right across PAGER_PAGE_GAP: next_gap={next_gap}"
    );
    Ok(())
}

#[test]
fn context_strip_fit_chip_shows_server_cols_without_fit_text_and_triggers_claim() -> Result<(), String> {
    use std::{
        rc::Rc,
        sync::{
            Arc, OnceLock,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use nsh_core::platform::{Idiom, Os};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static FITTED: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    let fitted = FITTED.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    fitted.store(0, Ordering::Relaxed);

    #[component]
    fn MobileFitChipBench() -> impl IntoElement {
        let fit_count = FITTED.get().unwrap().clone();
        let mismatch = signal(Some(crate::host::RexSizeMismatch { server: (120, 40), viewport: (48, 38) }));
        let copied = signal(false);
        let sessions = group_sessions(&sample_snapshot());
        let panes = sessions[0].panes.clone();
        let tabs = computed(move || panes.clone());
        view().w(px(390.0)).h(px(80.0)).child(dynamic(move || {
            let fit_count = fit_count.clone();
            context_strip_view(
                true,
                false,
                "~/Code/personal/rust/Icebow".into(),
                false,
                false,
                false,
                false,
                mismatch.get(),
                copied,
                || false,
                || true,
                || {},
                Rc::new(move || {
                    fit_count.fetch_add(1, Ordering::Relaxed);
                    mismatch.set(None);
                }),
                Rc::new(|| {}),
                Rc::new(|| {}),
                "block:idle".into(),
                tabs,
                Rc::new(|_| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
                Rc::new(|| {}),
            )
        }))
    }

    let mut cfg = EngineConfig::new(Root::of::<MobileFitChipBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(120.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-fit-size")?;

    let screen = app.screen();
    let texts = screen.texts();
    assert!(texts.contains(&"120c"), "expected server column label `120c`, got: {texts:?}");
    assert!(!texts.iter().any(|t| t.contains("Fit")), "fit chip must not render visible `Fit` text: {texts:?}");
    app.wait_for("label:Fit terminal to this screen (120 by 40)")?;

    app.press("id:rex-fit-size")?;
    assert_eq!(fitted.load(Ordering::Relaxed), 1);
    app.wait_for_gone("id:rex-fit-size", Duration::from_secs(2))?;
    Ok(())
}

#[test]
fn group_by_server_preserves_empty_sessions_and_populates_tabs() {
    let mut snap = sample_snapshot();
    snap.hosts[0].sessions.push(RexSessionInfo {
        session_id: "sess:empty".into(),
        label: "default-session".into(),
        blocks: Vec::new(),
        ..RexSessionInfo::default()
    });

    let groups = super::group_by_server(&snap);
    let studio = groups.iter().find(|g| g.host_id == "studio").expect("studio server present");
    let ids: Vec<&str> = studio.sessions.iter().map(|s| s.session_id.as_str()).collect();
    assert_eq!(ids, vec!["sess:1", "sess:empty"]);
    assert_eq!(studio.sessions[0].tabs.len(), 3, "non-terminal blocks filtered out of tabs");
    assert!(studio.sessions[1].is_empty(), "empty session preserved for No tabs pill");
    assert!(studio.sessions[1].tabs.is_empty());
}

#[test]
fn filter_server_group_filters_active_tabs_and_hides_empty_sessions() {
    let mut snap = sample_snapshot();
    snap.hosts[0].sessions.push(RexSessionInfo {
        session_id: "sess:empty".into(),
        label: "default-session".into(),
        blocks: Vec::new(),
        ..RexSessionInfo::default()
    });
    let studio = super::group_by_server(&snap).into_iter().find(|g| g.host_id == "studio").unwrap();

    // All + show empty -> both sessions, all 3 tabs in sess:1.
    let all = super::filter_server_group(&studio, super::RexFilter::All, false, |t| t.aggregate_state());
    assert_eq!(all.sessions.len(), 2);
    assert_eq!(all.sessions[0].tabs.len(), 3);

    // All + hide empty -> drops default-session, keeps all 3 tabs in sess:1.
    let no_empty = super::filter_server_group(&studio, super::RexFilter::All, true, |t| t.aggregate_state());
    assert_eq!(no_empty.sessions.len(), 1);
    assert_eq!(no_empty.sessions[0].tabs.len(), 3);

    // Active -> drops empty session AND idle tab, keeping only blocked + working tabs.
    let active = super::filter_server_group(&studio, super::RexFilter::Active, false, |t| t.aggregate_state());
    assert_eq!(active.sessions.len(), 1);
    let active_ids: Vec<&str> = active.sessions[0].tabs.iter().map(|t| t.window_id.as_str()).collect();
    assert_eq!(active_ids, vec!["block:blocked", "block:working"]);
}

#[test]
fn tab_primary_detail_and_icon_resolve_shell_vs_agent_without_duplicating_pwd() {
    use crate::ui::Icon;

    let shell_tab = super::RexTabRow {
        window_id: "w1".into(),
        window_label: String::new(),
        focused_block_id: Some("b1".into()),
        server_window: true,
        panes: vec![RexPaneRow {
            target: RexTarget {
                host_id: "rockymac".into(),
                host_label: "Rockymac".into(),
                session_id: "default".into(),
                session_label: "default".into(),
                block_id: "b1".into(),
                block_label: String::new(),
            },
            title: Some("zsh ~/Code/personal/rust/Icebow".into()),
            pwd: Some("/Users/shibang/Code/personal/rust/Icebow".into()),
            program_state: Some("idle".into()),
            program_kind: None,
            program_detail: None,
            process: None,
            process_ancestors: Vec::new(),
        }],
    };
    let (primary, detail, attention) =
        super::sidebar::tab_primary_and_detail(&shell_tab, |p| p.replace("/Users/shibang", "~"));
    assert_eq!(primary, "zsh");
    assert_eq!(detail, "~/Code/personal/rust/Icebow");
    assert!(!attention);
    assert_eq!(super::sidebar::tab_icon_for_pane(&shell_tab.panes[0]), (Icon::Terminal, false));

    let claude_tab = super::RexTabRow {
        window_id: "w2".into(),
        window_label: String::new(),
        focused_block_id: Some("b2".into()),
        server_window: true,
        panes: vec![RexPaneRow {
            target: RexTarget {
                host_id: "rockymac".into(),
                host_label: "Rockymac".into(),
                session_id: "default".into(),
                session_label: "default".into(),
                block_id: "b2".into(),
                block_label: "claude".into(),
            },
            title: Some("claude".into()),
            pwd: Some("~/Code/Icebow".into()),
            program_state: Some("blocked".into()),
            program_kind: Some("permission".into()),
            program_detail: Some("Allow cargo test?".into()),
            process: None,
            process_ancestors: Vec::new(),
        }],
    };
    let (primary, detail, attention) = super::sidebar::tab_primary_and_detail(&claude_tab, |p| p.to_owned());
    assert_eq!(primary, "claude");
    assert_eq!(detail, "Allow cargo test?");
    assert!(attention);
    assert_eq!(
        super::sidebar::tab_icon_for_pane(&claude_tab.panes[0]),
        (Icon::Tool(crate::ui::ToolIcon::Claude), true)
    );
}

#[test]
fn rex_tab_badges_stack_running_tools_front_to_back_and_resolve_homebrew_title() {
    use crate::ui::{RexIconBadge, ToolIcon};

    let make_pane = |id: &str, process: Option<&str>, ancestors: &[&str]| RexPaneRow {
        target: RexTarget {
            host_id: "rockymac".into(),
            host_label: "This Mac".into(),
            session_id: "default".into(),
            session_label: "default".into(),
            block_id: id.into(),
            block_label: "shell".into(),
        },
        title: Some("shibang@RockyMac:~/Code/personal/rust/Icebow".into()),
        pwd: Some("/Users/shibang/Code/personal/rust/Icebow".into()),
        program_state: Some("idle".into()),
        program_kind: None,
        program_detail: None,
        process: process.map(str::to_owned),
        process_ancestors: ancestors.iter().map(|s| (*s).to_owned()).collect(),
    };

    // Mirrors Rex official client: left zsh pane + right focused Homebrew pane under default `Window <hex>` label.
    let mut split_tab = super::RexTabRow {
        window_id: "w1".into(),
        window_label: "Window aa19428e".into(),
        focused_block_id: Some("b-brew".into()),
        server_window: true,
        panes: vec![make_pane("b-zsh", Some("zsh"), &[]), make_pane("b-brew", Some("ruby"), &["brew.rb", "brew"])],
    };

    assert_eq!(
        super::sidebar::tab_badges(&split_tab),
        vec![RexIconBadge::Tool(ToolIcon::Homebrew), RexIconBadge::Terminal]
    );
    let (primary, detail, attention) =
        super::sidebar::tab_primary_and_detail(&split_tab, |p| p.replace("/Users/shibang", "~"));
    assert_eq!(primary, "Homebrew");
    assert_eq!(detail, "~/Code/personal/rust/Icebow");
    assert!(!attention);

    // Switching focus to the zsh pane lifts Terminal to the front and tucks Homebrew behind it.
    split_tab.focused_block_id = Some("b-zsh".into());
    assert_eq!(
        super::sidebar::tab_badges(&split_tab),
        vec![RexIconBadge::Terminal, RexIconBadge::Tool(ToolIcon::Homebrew)]
    );
    let (primary, detail, _) = super::sidebar::tab_primary_and_detail(&split_tab, |p| p.replace("/Users/shibang", "~"));
    assert_eq!(primary, "zsh");
    assert_eq!(detail, "~/Code/personal/rust/Icebow");

    // 4-pane window caps stacked badges at 3 and prefers tool siblings ahead of duplicate shells.
    let four_pane_tab = super::RexTabRow {
        window_id: "w4".into(),
        window_label: "Window deadbeef".into(),
        focused_block_id: Some("b1".into()),
        server_window: true,
        panes: vec![
            make_pane("b1", Some("zsh"), &[]),
            make_pane("b2", Some("zsh"), &[]),
            make_pane("b3", Some("docker"), &[]),
            make_pane("b4", Some("cargo"), &[]),
        ],
    };
    assert_eq!(
        super::sidebar::tab_badges(&four_pane_tab),
        vec![RexIconBadge::Terminal, RexIconBadge::Tool(ToolIcon::Docker), RexIconBadge::Tool(ToolIcon::Cargo)]
    );
}

#[test]
fn tab_context_menu_exposes_acknowledge_continue_refresh_and_close_tab() {
    let idle = super::sidebar::tab_context_acts(false);
    let keys: Vec<&str> = idle.iter().map(|a| a.key).collect();
    assert_eq!(keys, vec!["continue", "refresh", "close"]);
    assert!(idle.last().unwrap().destructive);

    let done = super::sidebar::tab_context_acts(true);
    let keys: Vec<&str> = done.iter().map(|a| a.key).collect();
    assert_eq!(keys, vec!["acknowledge", "continue", "refresh", "close"]);
}

#[test]
fn iphone_rex_has_prev_pane_gates_nav_swipe_back_and_switches_to_left_pane() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::{
        desk::Desk,
        ui::{stack, stacked},
    };

    #[component]
    fn IphoneSwipeBackGateBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-swipe-back-gate-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        host.rex_list().set(Some(sample_snapshot()));
        // Start on pane index 1 (`block:blocked`) so pane index 0 (`block:idle`) sits to its left.
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:blocked".into(),
                block_label: "claude".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        let under = stacked("under", None, || {}, view().flex_1().child(text("REX_LIST_PAGE")));
        let over = dynamic(move || {
            let active = rex_open.active()?;
            let key = active.page_key();
            Some(untracked(move || {
                stacked(key, None, move || rex_open.close(), super::main_view(desk, rex_open))
                    .pop_on_back(true)
                    .pop_on_swipe(move || !rex_open.has_prev_pane())
            }))
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(stack(under, over)).child(text(move || {
            let block = rex_open.picked().map(|(_, t)| t.block_id).unwrap_or_else(|| "none".into());
            let prev = rex_open.has_prev_pane();
            format!("STATE:{block}:prev={prev}")
        }))
    }

    let mut cfg = EngineConfig::new(Root::of::<IphoneSwipeBackGateBench>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    // On pane 1 (`block:blocked`), a left pane exists so `has_prev_pane()` is true (`pop_on_swipe` disabled).
    app.wait_for("STATE:block:blocked:prev=true")?;

    // Swiping rightward switches to the left pane (`block:idle`) instead of quitting to the list,
    // and once on pane 0, `has_prev_pane()` flips to false so swipe-back re-enables.
    app.drag("id:rex-phone-pane-block:blocked", Point::new(Points(160.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("STATE:block:idle:prev=false")?;

    // Swiping leftward returns to pane 1 (`block:blocked`) and disables swipe-back again.
    app.drag("id:rex-phone-pane-block:idle", Point::new(Points(-160.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("STATE:block:blocked:prev=true")?;

    // Back button (`pop_on_back`) still returns to the session list even while `pop_on_swipe` is disabled.
    app.back()?;
    app.wait_for("REX_LIST_PAGE")?;
    app.wait_for("STATE:none:prev=false")?;
    Ok(())
}

#[test]
fn iphone_rex_swipe_commits_immediately_so_rapid_back_swipe_switches_pane_instead_of_quitting()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{
        geometry::{Point, Points},
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};

    use crate::{
        desk::Desk,
        ui::{stack, stacked},
    };

    #[component]
    fn IphoneRapidBackSwipeBench() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-rex-rapid-back-swipe-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = untracked(|| desk.hosts())[0];
        let rex_open = super::Open::new();

        host.rex_list().set(Some(sample_snapshot()));
        // Start on pane 0 (`block:idle`), where `has_prev_pane()` is false and `pop_on_swipe` is enabled.
        rex_open.pick(
            desk,
            host,
            RexTarget {
                host_id: "studio".into(),
                host_label: "Studio".into(),
                session_id: "sess:1".into(),
                session_label: "main".into(),
                block_id: "block:idle".into(),
                block_label: "shell".into(),
            },
        );

        let dir_to_clean = root;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });

        let under = stacked("under", None, || {}, view().flex_1().child(text("REX_LIST_PAGE")));
        let over = dynamic(move || {
            let active = rex_open.active()?;
            let key = active.page_key();
            Some(untracked(move || {
                stacked(key, None, move || rex_open.close(), super::main_view(desk, rex_open))
                    .pop_on_back(true)
                    .pop_on_swipe(move || !rex_open.has_prev_pane())
            }))
        });

        view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(stack(under, over)).child(text(move || {
            let block = rex_open.picked().map(|(_, t)| t.block_id).unwrap_or_else(|| "none".into());
            let prev = rex_open.has_prev_pane();
            format!("STATE:{block}:prev={prev}")
        }))
    }

    let mut cfg = EngineConfig::new(Root::of::<IphoneRapidBackSwipeBench>());
    cfg.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("STATE:block:idle:prev=false")?;

    // Pause the manual clock so the commit spring stays mid-flight after release instead of running
    // to rest: `open.switch_pane`, `has_prev_pane()`, the bottom tab pill, and `pop_on_swipe` must
    // ALL update immediately on release without waiting for the spring's ~0.8s sub-pixel tail.
    app.pause_clock()?;
    app.drag("id:rex-terminal-pager", Point::new(Points(-160.0), Points(0.0)), DragOptions::default())?;
    assert!(
        app.screen().texts().contains(&"STATE:block:blocked:prev=true"),
        "pane switch and has_prev_pane() must commit immediately on swipe release while spring is still running; got {:?}",
        app.screen().texts()
    );

    // Advance only 100ms (still mid-spring, well short of the ~800ms spring tail) and immediately
    // swipe rightward: `pan_enabled` must stay active so the pager catches the mid-flight spring
    // and switches back to `block:idle` instead of dropping the gesture to iOS content swipe-back.
    app.run_for(std::time::Duration::from_millis(100))?;
    app.drag("id:rex-terminal-pager", Point::new(Points(160.0), Points(0.0)), DragOptions::default())?;
    assert!(
        app.screen().texts().contains(&"STATE:block:idle:prev=false"),
        "rapid rightward swipe during mid-flight spring must switch back to pane 0 immediately; got {:?}",
        app.screen().texts()
    );

    // Resume the clock and confirm a normal swipe still settles cleanly onto pane 1.
    app.resume_clock()?;
    app.drag("id:rex-terminal-pager", Point::new(Points(-160.0), Points(0.0)), DragOptions::default())?;
    app.wait_for("STATE:block:blocked:prev=true")?;
    Ok(())
}

#[test]
fn cross_host_rex_dedup_collapses_same_server_and_prefers_local_connected_host() {
    use super::dedup::{DedupCandidate, RexServerIdentity, dedup_blocked_fallback, dedup_candidates, same_rex_server};

    let mac_detail = RexHostDetail {
        id: "rockymac-rex".into(),
        label: "rockymac-rex".into(),
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        enabled: true,
        state: RexHostState::Connected,
        sessions: vec![RexSessionInfo {
            session_id: "session:01a26a22-9f34-7822-80ac-44c89a39ff7a".into(),
            label: "default".into(),
            ..RexSessionInfo::default()
        }],
        ..RexHostDetail::default()
    };
    // Remote PC running an older icebowd without `server_host_id` connecting to the same Rex server.
    let pc_detail = RexHostDetail {
        id: "rockymac-rex".into(),
        label: "rockymac-rex".into(),
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        enabled: true,
        state: RexHostState::Connected,
        sessions: vec![RexSessionInfo {
            session_id: "session:01a26a22-9f34-7822-80ac-44c89a39ff7a".into(),
            label: "default".into(),
            ..RexSessionInfo::default()
        }],
        ..RexHostDetail::default()
    };

    // Put remote PC first in the raw input to prove priority prefers local RockyMac (`elsewhere = false`).
    let (kept, seen) = dedup_candidates(vec![
        DedupCandidate {
            priority: (false, true, true, false, 0, 0),
            identity: RexServerIdentity::from_detail(&pc_detail, Some("taild4099.ts.net".into())),
            value: "ROCKYPC",
        },
        DedupCandidate {
            priority: (false, false, true, false, 1, 0),
            identity: RexServerIdentity::from_detail(&mac_detail, Some("taild4099.ts.net".into())),
            value: "RockyMac",
        },
    ]);
    assert_eq!(kept, vec!["RockyMac"]);

    // Short MagicDNS name vs full `.ts.net` FQDN on the same port collapses even with 0 sessions.
    let short_id = RexServerIdentity {
        server_host_id: None,
        host: "rockymac-rex".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    let fqdn_id = RexServerIdentity {
        server_host_id: None,
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    assert!(same_rex_server(&short_id, &fqdn_id));

    // Mixed local unix:// socket and remote Tailscale endpoint collapse when sharing a session UUID
    // or matching `server_host_id`.
    let unix_same_sess = RexServerIdentity {
        server_host_id: None,
        host: "unix:///tmp/rex.sock".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: vec!["session:01a26a22-9f34-7822-80ac-44c89a39ff7a".into()],
    };
    assert!(same_rex_server(&unix_same_sess, &seen[0]));

    let unix_same_host_id = RexServerIdentity {
        server_host_id: Some("rex-host-abc".into()),
        host: "unix:///tmp/rex.sock".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    let ts_same_host_id = RexServerIdentity {
        server_host_id: Some("rex-host-abc".into()),
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    assert!(same_rex_server(&unix_same_host_id, &ts_same_host_id));

    // Two distinct local unix:// Rex servers on different machines MUST NOT collapse.
    let unix_mac = RexServerIdentity {
        server_host_id: None,
        host: "unix:///tmp/rex.sock".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: vec!["session:mac-1".into()],
    };
    let unix_linux = RexServerIdentity {
        server_host_id: None,
        host: "unix:///tmp/rex.sock".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: vec!["session:linux-1".into()],
    };
    assert!(!same_rex_server(&unix_mac, &unix_linux));

    // Distinct explicit `server_host_id`s never collapse even if they somehow shared anything else.
    let diff_a = RexServerIdentity {
        server_host_id: Some("host-a".into()),
        host: "rex.taild4099.ts.net".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    let diff_b = RexServerIdentity {
        server_host_id: Some("host-b".into()),
        host: "rex.taild4099.ts.net".into(),
        port: 443,
        magic_dns_suffix: None,
        session_ids: Vec::new(),
    };
    assert!(!same_rex_server(&diff_a, &diff_b));

    // Connected remote host beats a disconnected local host with stale cached data.
    let (kept_conn, _) = dedup_candidates(vec![
        DedupCandidate {
            priority: (true, false, true, false, 0, 0),
            identity: RexServerIdentity::from_detail(&mac_detail, None),
            value: "OfflineMac",
        },
        DedupCandidate {
            priority: (false, true, true, false, 1, 0),
            identity: RexServerIdentity::from_detail(&pc_detail, None),
            value: "OnlinePC",
        },
    ]);
    assert_eq!(kept_conn, vec!["OnlinePC"]);

    // Fallback blocked counts ignore servers already represented in loaded lists and deduplicate
    // remaining unloaded hosts pointing at the same Rex server.
    let extra_status = icebow_proto::RexHostStatus {
        id: "linux-rex".into(),
        label: "linux-rex".into(),
        host: "linux-rex.taild4099.ts.net".into(),
        port: 443,
        enabled: true,
        blocked_count: 2,
        ..icebow_proto::RexHostStatus::default()
    };
    let dup_seen_status = icebow_proto::RexHostStatus {
        id: "rockymac-rex".into(),
        label: "rockymac-rex".into(),
        host: "rockymac-rex.taild4099.ts.net".into(),
        port: 443,
        enabled: true,
        blocked_count: 1,
        ..icebow_proto::RexHostStatus::default()
    };
    let fallback = dedup_blocked_fallback(
        &seen,
        vec![
            DedupCandidate {
                priority: (false, true, true, false, 1, 0),
                identity: RexServerIdentity::from_status(&dup_seen_status, None),
                value: 1,
            },
            DedupCandidate {
                priority: (false, false, true, false, 0, 1),
                identity: RexServerIdentity::from_status(&extra_status, None),
                value: 2,
            },
            DedupCandidate {
                priority: (false, true, true, false, 1, 1),
                identity: RexServerIdentity::from_status(&extra_status, None),
                value: 2,
            },
        ],
    );
    assert_eq!(fallback, 2);
}

#[test]
fn resolve_rex_host_presentation_uses_this_mac_on_desktop_and_real_name_on_mobile() {
    let names = ["RockyMac", "icebow-rockymac.taild4099.ts.net"];

    // Desktop local host: Tailscale client name becomes "This Mac" with computer icon.
    let (label, icon, local) = super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "rockymac-rex.taild4099.ts.net",
        "rockymac-rex",
        None,
        None,
        false,
    );
    assert_eq!(label, "This Mac");
    assert_eq!(icon.as_deref(), Some("computer"));
    assert!(local);

    // Mobile (elsewhere = true): displays the real computer name "RockyMac" with computer icon.
    let (label, icon, local) = super::resolve_rex_host_presentation(
        true,
        "RockyMac",
        &names,
        "rockymac-rex.taild4099.ts.net",
        "rockymac-rex",
        None,
        None,
        false,
    );
    assert_eq!(label, "RockyMac");
    assert_eq!(icon.as_deref(), Some("computer"));
    assert!(local);

    // Local Unix socket with default label "server" resolves cleanly too.
    let (label, icon, local) = super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "unix:///Users/shibang/Library/Application Support/rex/server.sock",
        "server",
        None,
        None,
        true,
    );
    assert_eq!(label, "This Mac");
    assert_eq!(icon.as_deref(), Some("computer"));
    assert!(local);

    // Explicit custom label on local server is respected while still keeping the computer icon.
    let (label, icon, local) = super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "rockymac-rex.taild4099.ts.net",
        "Work Rig",
        None,
        None,
        true,
    );
    assert_eq!(label, "Work Rig");
    assert_eq!(icon.as_deref(), Some("computer"));
    assert!(local);

    // Remote cloud server discovered via hosts.list stays untouched.
    let (label, icon, local) = super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "ssh://shibang@66.112.219.194",
        "BWG",
        Some("cloud"),
        Some("rockymac-rex"),
        false,
    );
    assert_eq!(label, "BWG");
    assert_eq!(icon.as_deref(), Some("cloud"));
    assert!(!local);

    // Different Tailscale peer on the same tailnet stays untouched.
    let (label, icon, local) = super::resolve_rex_host_presentation(
        false,
        "This Mac",
        &names,
        "studio-rex.taild4099.ts.net",
        "studio-rex",
        None,
        None,
        false,
    );
    assert_eq!(label, "studio-rex");
    assert_eq!(icon, None);
    assert!(!local);

    // Handoff prompt keeps host_id for tool calls even when host_label is "This Mac".
    let target = RexTarget {
        host_id: "rockymac-rex".into(),
        host_label: "This Mac".into(),
        session_id: "sess:1".into(),
        session_label: "default".into(),
        block_id: "blk:1".into(),
        block_label: "shell".into(),
    };
    let prompt = super::build_handoff_prompt(&target, None);
    assert!(prompt.contains("on This Mac."), "{prompt}");
    assert!(prompt.contains("host=\"rockymac-rex\""), "{prompt}");
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
#[test]
fn rex_terminal_cursor_blinks_after_ghostty_snapshot_restore_and_respects_live_modes()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_base::{TerminalApi, TerminalEvent};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    fn encode_snap(bytes: &[u8]) -> Vec<u8> {
        let mut server = ghostty_vt::terminal::Terminal::new(ghostty_vt::terminal::Options {
            cols: 40,
            rows: 10,
            max_scrollback: 100,
        })
        .unwrap();
        server.vt_write(bytes);
        ghostty_vt::snapshot::encode(&server).unwrap().as_ref().to_vec()
    }

    #[component]
    fn RexCursorBlinkBench() -> impl IntoElement {
        crate::screens::terminal::emulators();
        let root = std::env::temp_dir().join(format!(
            "icebow-rex-blink-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        let prefs = crate::prefs::Prefs::start(root.clone());
        let term = component_ref::<nsh_base::Terminal>();
        let status = signal(String::from("init"));
        let refresh = move || {
            let blinking = term.api::<TerminalApi>().is_some_and(|api| api.cursor_blinking());
            status.set(format!("REX_BLINK:{blinking}"));
        };
        let cleanup_root = root;
        cleanup(move || {
            prefs.set_terminal_cursor_blink(true);
            let _ = std::fs::remove_dir_all(&cleanup_root);
        });
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .w(px(640.0))
                .h(px(280.0))
                .child(text(move || status.get()))
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-restore-shell").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let snap = encode_snap(b"zsh% ");
                                    let _ = api.restore_snapshot(&snap);
                                    api.focus();
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-restore-hidden").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    let snap = encode_snap(b"\x1b[?25l> \x1b[7m \x1b[0m");
                                    let _ = api.restore_snapshot(&snap);
                                    api.focus();
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-live-steady").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[2 q");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-live-reset").on_press(
                            move || {
                                if let Some(api) = term.api::<TerminalApi>() {
                                    api.write_bytes(b"\x1b[0 q");
                                }
                                refresh();
                            },
                        ))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-pref-off").on_press(move || {
                            prefs.set_terminal_cursor_blink(false);
                            refresh();
                        }))
                        .child(nsh_base::button().w(px(20.0)).h(px(20.0)).test_id("rex-poll").on_press(refresh)),
                )
                .child(
                    nsh_base::terminal()
                        .component_ref(&term)
                        .answers(false)
                        .auto_resize(false)
                        .scrollback(5000)
                        .font_size(px(13.0))
                        .line_height(px(17.0))
                        .cursor_class("bg-foreground/60")
                        .cursor_blink(crate::prefs::terminal_cursor_blink)
                        .test_id("rex-blink-term")
                        .flex_1()
                        .min_h(px(0.0))
                        .on_resize(|_: &TerminalEvent| {}),
                )
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<RexCursorBlinkBench>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = nsh_core::Size::new(Points(700.0), Points(320.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-blink-term")?;

    // Restoring a default non-blinking Rex server GHOSTSNP snapshot still blinks when focused.
    app.press("id:rex-restore-shell")?;
    app.wait_for("text:/zsh%/")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:true")?;
    assert_eq!(app.screen().count("id:terminal-cursor")?, 1);

    // Live DECSCUSR steady / reset sequences after snapshot take effect immediately.
    app.press("id:rex-live-steady")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:false")?;
    app.press("id:rex-live-reset")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:true")?;

    // Disabling the preference turns off blinking in Rex immediately.
    app.press("id:rex-pref-off")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:false")?;

    // Hidden-cursor TUI snapshot (DECTCEM off) never renders or blinks the hardware cursor.
    app.press("id:rex-restore-hidden")?;
    app.press("id:rex-poll")?;
    app.wait_for("REX_BLINK:false")?;
    assert_eq!(app.screen().count("id:terminal-cursor")?, 0);

    Ok(())
}
