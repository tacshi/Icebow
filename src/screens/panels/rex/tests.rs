use alton_proto::{
    ProjectId, RexBlockInfo, RexHostDetail, RexHostState, RexListSnapshot, RexPaneSnapshot, RexSessionInfo,
};
use nsh_core::prelude::*;

use super::{
    RexTarget, build_handoff_prompt, choose_initial_target, flatten_panes, match_project_for_pwd, matches_query,
    pane_subtitle,
    sidebar::sidebar_pane_title,
    status_badge,
    view::{QuickReplyMode, new_pane_form, quick_reply_controls},
};
use crate::ui::GitHubTone;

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
                client_label: Some("alton".into()),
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
                        },
                        RexBlockInfo {
                            block_id: "block:blocked".into(),
                            label: "claude".into(),
                            creator_name: "com.superlogical.terminal".into(),
                            title: Some("claude".into()),
                            pwd: Some("~/code/alton".into()),
                            program_state: Some("blocked".into()),
                            program_kind: Some("permission".into()),
                            program_detail: Some("Run `cargo test`?".into()),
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
                        },
                        RexBlockInfo {
                            block_id: "block:nonterm".into(),
                            label: "webview".into(),
                            creator_name: "com.superlogical.browser".into(),
                            ..RexBlockInfo::default()
                        },
                    ],
                }],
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
fn quick_reply_bar_renders_cleanly_on_phone_width_and_dispatches_actions() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Arc, Mutex, OnceLock};

    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static SENT: OnceLock<Arc<Mutex<Vec<(String, bool)>>>> = OnceLock::new();
    let sent = SENT.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    sent.lock().unwrap().clear();

    #[component]
    fn QuickReplyBench() -> impl IntoElement {
        let log = SENT.get().unwrap().clone();
        let draft = signal(String::new());
        view().w(px(390.0)).child(quick_reply_controls(
            draft,
            || QuickReplyMode::Blocked,
            || Some("Permission \u{00b7} Run cargo test?".to_owned()),
            || false,
            move |msg, submit| {
                log.lock().unwrap().push((msg.to_owned(), submit));
            },
        ))
    }

    let mut config = EngineConfig::new(Root::of::<QuickReplyBench>());
    config.viewport = nsh_core::Size::new(Points(390.0), Points(240.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-quick-yes")?;

    let yes = app.screen().layout("id:rex-quick-yes")?.ok_or("missing yes")?.bounds;
    let no = app.screen().layout("id:rex-quick-no")?.ok_or("missing no")?.bounds;
    let enter = app.screen().layout("id:rex-quick-enter")?.ok_or("missing enter")?.bounds;
    let ctrl_c = app.screen().layout("id:rex-quick-ctrl-c")?.ok_or("missing ctrl-c")?.bounds;
    let send = app.screen().layout("id:rex-quick-send")?.ok_or("missing send")?.bounds;

    assert!(yes.origin.x.0 + yes.size.width.0 <= no.origin.x.0 + 0.5, "Yes and No overlap: {yes:?}, {no:?}");
    assert!(no.origin.x.0 + no.size.width.0 <= enter.origin.x.0 + 0.5, "No and Enter overlap");
    assert!(
        enter.origin.x.0 + enter.size.width.0 <= ctrl_c.origin.x.0 + 0.5
            || enter.origin.y.0 + enter.size.height.0 <= ctrl_c.origin.y.0 + 0.5,
        "Enter and Ctrl+C overlap: {enter:?}, {ctrl_c:?}"
    );
    assert!(
        ctrl_c.origin.y.0 + ctrl_c.size.height.0 <= send.origin.y.0 + 0.5,
        "Quick buttons must sit above Send row: {ctrl_c:?}, {send:?}"
    );

    app.press("id:rex-quick-yes")?;
    app.press("id:rex-quick-ctrl-c")?;

    let recorded = sent.lock().unwrap().clone();
    assert_eq!(recorded, vec![("y".to_owned(), true), ("\u{0003}".to_owned(), false)]);
    Ok(())
}

#[test]
fn quick_reply_bar_hides_prompt_buttons_when_idle_and_shows_only_ctrl_c_when_working()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn IdleBench() -> impl IntoElement {
        let draft = signal(String::new());
        view().w(px(390.0)).child(quick_reply_controls(
            draft,
            || QuickReplyMode::Idle,
            || None,
            || false,
            |_, _| {},
        ))
    }

    let mut cfg = EngineConfig::new(Root::of::<IdleBench>());
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(160.0));
    let mut idle_app = Headless::start(cfg).map_err(|e| e.to_string())?;
    idle_app.wait_for("id:rex-quick-send")?;
    assert!(idle_app.screen().layout("id:rex-quick-yes")?.is_none());
    assert!(idle_app.screen().layout("id:rex-quick-no")?.is_none());
    assert!(idle_app.screen().layout("id:rex-quick-enter")?.is_none());
    assert!(idle_app.screen().layout("id:rex-quick-ctrl-c")?.is_none());
    assert!(idle_app.screen().layout("id:rex-quick-return")?.is_some());

    #[component]
    fn WorkingBench() -> impl IntoElement {
        let draft = signal(String::new());
        view().w(px(390.0)).child(quick_reply_controls(
            draft,
            || QuickReplyMode::Working,
            || None,
            || false,
            |_, _| {},
        ))
    }

    let mut cfg = EngineConfig::new(Root::of::<WorkingBench>());
    cfg.viewport = nsh_core::Size::new(Points(390.0), Points(160.0));
    let mut working_app = Headless::start(cfg).map_err(|e| e.to_string())?;
    working_app.wait_for("id:rex-quick-ctrl-c")?;
    assert!(working_app.screen().layout("id:rex-quick-yes")?.is_none());
    assert!(working_app.screen().layout("id:rex-quick-no")?.is_none());
    assert!(working_app.screen().layout("id:rex-quick-enter")?.is_none());
    assert!(working_app.screen().layout("id:rex-quick-ctrl-c")?.is_some());
    assert!(working_app.screen().layout("id:rex-quick-esc")?.is_some());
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
        pwd: Some("/Users/dev/alton".into()),
        program_state: Some("blocked".into()),
        program_kind: Some("permission".into()),
        program_detail: Some("Run `cargo test`?".into()),
        output: "compiling...\nAllow running cargo test? (y/n)\n".into(),
    };
    let prompt = build_handoff_prompt(&target, Some(&snap));
    assert!(prompt.contains("main / claude"));
    assert!(prompt.contains("Studio"));
    assert!(prompt.contains("sess:1"));
    assert!(prompt.contains("block:blocked"));
    assert!(prompt.contains("/Users/dev/alton"));
    assert!(prompt.contains("blocked (permission): Run `cargo test`?"));
    assert!(prompt.contains("Allow running cargo test? (y/n)"));
    assert!(prompt.contains("message_rex"));
}

#[test]
fn match_project_for_pwd_picks_most_specific_project() {
    let projects = vec![
        (ProjectId("p1".into()), "/Users/dev/code".into(), "~/code".into()),
        (ProjectId("p2".into()), "/Users/dev/code/alton".into(), "~/code/alton".into()),
    ];
    assert_eq!(match_project_for_pwd(&projects, Some("~/code/alton/crates/altond")), Some(ProjectId("p2".into())));
    assert_eq!(
        match_project_for_pwd(&projects, Some("file://RockyMac.local/Users/dev/code/alton/src")),
        Some(ProjectId("p2".into()))
    );
    assert_eq!(match_project_for_pwd(&projects, Some("/Users/dev/code")), Some(ProjectId("p1".into())));
    assert_eq!(match_project_for_pwd(&projects, Some("/Users/dev/other")), None);
    assert_eq!(match_project_for_pwd(&projects, Some("~/code/alton-extra")), Some(ProjectId("p1".into())));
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
        view().w(px(390.0)).h(px(540.0)).child(new_pane_form(
            vec![("studio".into(), "Studio".into()), ("linux".into(), "Linux".into())],
            false,
            None,
            || {},
            move |host, label, cwd, cmd| {
                log.lock().unwrap().push((host, label, cwd, cmd));
            },
        ))
    }

    let mut config = EngineConfig::new(Root::of::<NewPaneBench>());
    config.viewport = nsh_core::Size::new(Points(390.0), Points(540.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-new-submit")?;

    let cancel = app.screen().layout("id:rex-new-cancel")?.ok_or("missing cancel")?.bounds;
    let submit = app.screen().layout("id:rex-new-submit")?.ok_or("missing submit")?.bounds;
    assert!(
        cancel.origin.x.0 + cancel.size.width.0 <= submit.origin.x.0 + 0.5,
        "Cancel and Submit overlap: {cancel:?}, {submit:?}"
    );

    app.press("id:rex-new-submit")?;
    let recorded = started.lock().unwrap().clone();
    assert_eq!(recorded, vec![("studio".to_owned(), None, None, None)]);
    Ok(())
}
