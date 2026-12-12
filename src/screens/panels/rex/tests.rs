use alton_proto::{
    ProjectId, RexBlockInfo, RexHostDetail, RexHostState, RexListSnapshot, RexPaneSnapshot, RexSessionInfo,
};
use nsh_core::prelude::*;

use super::{
    RexPaneRow, RexRowState, RexTarget, build_handoff_prompt, choose_initial_target, disambiguate_pane_titles,
    flatten_panes, group_sessions, match_project_for_pwd, matches_query, matches_session_query, pane_subtitle,
    sidebar::{sidebar_pane_title, sidebar_session_title},
    status_badge,
    view::{blocked_attention_banner, new_pane_form, pane_tabs_bar},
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
fn blocked_attention_banner_renders_cleanly_on_phone_width_without_input_box() -> Result<(), Box<dyn std::error::Error>>
{
    use std::sync::{Arc, Mutex, OnceLock};

    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static WRITTEN: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    let written = WRITTEN.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    written.lock().unwrap().clear();

    #[component]
    fn BlockedBannerBench() -> impl IntoElement {
        let log = WRITTEN.get().unwrap().clone();
        view().w(px(390.0)).child(blocked_attention_banner(
            Some("Permission \u{00b7} Run cargo test?".to_owned()),
            move |bytes| {
                log.lock().unwrap().push(bytes.to_owned());
            },
        ))
    }

    let mut config = EngineConfig::new(Root::of::<BlockedBannerBench>());
    config.viewport = nsh_core::Size::new(Points(390.0), Points(160.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-quick-yes")?;

    let yes = app.screen().layout("id:rex-quick-yes")?.ok_or("missing yes")?.bounds;
    let no = app.screen().layout("id:rex-quick-no")?.ok_or("missing no")?.bounds;
    let enter = app.screen().layout("id:rex-quick-enter")?.ok_or("missing enter")?.bounds;
    let ctrl_c = app.screen().layout("id:rex-quick-ctrl-c")?.ok_or("missing ctrl-c")?.bounds;

    assert!(yes.origin.x.0 + yes.size.width.0 <= no.origin.x.0 + 0.5, "Yes and No overlap: {yes:?}, {no:?}");
    assert!(no.origin.x.0 + no.size.width.0 <= enter.origin.x.0 + 0.5, "No and Enter overlap");
    assert!(
        enter.origin.x.0 + enter.size.width.0 <= ctrl_c.origin.x.0 + 0.5
            || enter.origin.y.0 + enter.size.height.0 <= ctrl_c.origin.y.0 + 0.5,
        "Enter and Ctrl+C overlap: {enter:?}, {ctrl_c:?}"
    );
    // Input box has been removed; input happens directly in the interactive terminal.
    assert!(app.screen().layout("id:rex-quick-input")?.is_none());
    assert!(app.screen().layout("id:rex-quick-send")?.is_none());

    app.press("id:rex-quick-yes")?;
    app.press("id:rex-quick-ctrl-c")?;

    let recorded = written.lock().unwrap().clone();
    assert_eq!(recorded, vec!["y\r".to_owned(), "\u{0003}".to_owned()]);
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

#[test]
fn group_sessions_aggregates_panes_preserves_order_and_picks_blocked_primary() {
    let sessions = group_sessions(&sample_snapshot());
    assert_eq!(sessions.len(), 1);
    let sess = &sessions[0];
    assert_eq!(sess.session_id, "sess:1");
    assert_eq!(sidebar_session_title(sess), "main");
    assert!(sess.is_blocked());
    assert_eq!(sess.aggregate_state(), RexRowState::Blocked);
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
fn pane_tabs_bar_renders_cleanly_on_phone_width_and_switches_adds_and_closes_panes()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_core::geometry::Points;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    static PICKED: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    static CLOSED: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    static ADDED: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
    let picked = PICKED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    let closed = CLOSED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
    let added = ADDED.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();
    picked.lock().unwrap().clear();
    closed.lock().unwrap().clear();
    added.store(0, Ordering::Relaxed);

    #[component]
    fn TabsBench() -> impl IntoElement {
        let pick_log = PICKED.get().unwrap().clone();
        let close_log = CLOSED.get().unwrap().clone();
        let add_count = ADDED.get().unwrap().clone();
        let sessions = group_sessions(&sample_snapshot());
        let panes = sessions[0].panes.clone();
        view().w(px(390.0)).child(pane_tabs_bar(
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
        ))
    }

    let mut config = EngineConfig::new(Root::of::<TabsBench>());
    config.viewport = nsh_core::Size::new(Points(390.0), Points(80.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:rex-pane-tab-block:idle")?;

    let t1 = app.screen().layout("id:rex-pane-tab-block:idle")?.ok_or("missing tab 1")?.bounds;
    let t2 = app.screen().layout("id:rex-pane-tab-block:blocked")?.ok_or("missing tab 2")?.bounds;
    let t3 = app.screen().layout("id:rex-pane-tab-block:working")?.ok_or("missing tab 3")?.bounds;
    let add = app.screen().layout("id:rex-pane-add")?.ok_or("missing add")?.bounds;
    assert!(t1.origin.x.0 + t1.size.width.0 <= t2.origin.x.0 + 0.5, "Tab 1 and 2 overlap: {t1:?}, {t2:?}");
    assert!(t2.origin.x.0 + t2.size.width.0 <= t3.origin.x.0 + 0.5, "Tab 2 and 3 overlap: {t2:?}, {t3:?}");
    assert!(t3.origin.x.0 + t3.size.width.0 <= add.origin.x.0 + 0.5, "Tab 3 and + overlap: {t3:?}, {add:?}");

    app.press("id:rex-pane-tab-block:blocked")?;
    app.press("id:rex-pane-add")?;
    app.press("id:rex-pane-close-block:working")?;

    assert_eq!(picked.lock().unwrap().clone(), vec!["block:blocked".to_owned()]);
    assert_eq!(added.load(Ordering::Relaxed), 1);
    assert_eq!(closed.lock().unwrap().clone(), vec!["block:working".to_owned()]);
    Ok(())
}
