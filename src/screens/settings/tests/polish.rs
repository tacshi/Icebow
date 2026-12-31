//! Headless UI verification for Settings list polish: Schedules layout and row icon buttons
//! across Schedules, Folders, Archived sessions, and Computers on desktop and phone viewports.

use std::time::Duration;

use icebow_client::{Link, Update};
use icebow_proto::{
    HostSettings, KeepAwake, Missed, Project, ProjectId, RunOutcome, Schedule, SessionId, SessionState, SessionSummary,
    When,
};
use nsh_core::{
    geometry::Points,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use crate::desk::Desk;
use crate::ui::grouped_here;

fn assert_square_icon_button(bounds: nsh_core::Bounds<Points>, expected: f32, label: &str) {
    assert!(
        (bounds.size.width.0 - expected).abs() <= 2.0 && (bounds.size.height.0 - expected).abs() <= 2.0,
        "{label} must be a {expected}x{expected} icon button, got {bounds:?}"
    );
}

fn assert_non_overlapping_horizontal(
    left: nsh_core::Bounds<Points>,
    right: nsh_core::Bounds<Points>,
    left_name: &str,
    right_name: &str,
) {
    assert!(
        left.origin.x.0 + left.size.width.0 <= right.origin.x.0 + 0.5,
        "{left_name} and {right_name} touch targets must not overlap: left={left:?}, right={right:?}"
    );
}

#[test]
fn schedules_page_places_add_in_header_templates_outside_card_and_splits_description() -> Result<(), String> {
    #[component]
    fn SchedulesPolishBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-settings-schedules-polish-{}", std::process::id()));
        let home = root.join("mac");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(&[home]);
        let own = desk.current();
        own.hear_for_test(Update::Link(Link::Connected));
        let long_error = "failed to connect to remote daemon over relay after retrying multiple times: ".repeat(6);
        own.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "RockyMac".into(),
            schedules: Some(vec![
                Schedule {
                    id: "s-checks".into(),
                    title: "Fix main\u{2019}s checks".into(),
                    text: "Check CI and fix any failing check on main.".into(),
                    when: When::Clock { days: Vec::new(), hour: None, minute: 52, every_hours: Some(3), between: None },
                    next_ms: Some(own.now_ms() as u64 + 2 * 3_600_000 + 49 * 60_000),
                    begun_ms: Some(1_000),
                    session: Some(SessionId("w-last1".into())),
                    missed: Some(Missed::SkippedGate),
                    recent: vec![RunOutcome::Attention, RunOutcome::Skipped],
                    ..Schedule::default()
                },
                Schedule {
                    id: "s-autopaused".into(),
                    title: "Nightly audit".into(),
                    text: "Audit dependencies.".into(),
                    when: When::Clock { days: Vec::new(), hour: Some(2), minute: 0, every_hours: None, between: None },
                    paused: true,
                    missed: Some(Missed::PausedAfterFailures),
                    ..Schedule::default()
                },
                Schedule {
                    id: "s-long-err".into(),
                    title: "Long error check".into(),
                    text: "Run checks.".into(),
                    when: When::Clock { days: Vec::new(), hour: Some(8), minute: 0, every_hours: None, between: None },
                    missed: Some(Missed::Failed { why: long_error }),
                    ..Schedule::default()
                },
            ]),
            ..HostSettings::default()
        })));
        let dir_to_clean = root;
        cleanup(move || {
            own.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });
        let open = signal(Some(super::super::SCHEDULES));
        view().w(px(720.0)).h(px(900.0)).p_4().child(super::super::schedules(desk, open, |_| {}))
    }

    let mut cfg = EngineConfig::new(Root::of::<SchedulesPolishBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(760.0), Points(940.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("text:Schedules")?;
    app.wait_for("id:schedule-new")?;
    app.wait_for("id:schedule-templates")?;
    app.wait_for("id:schedule-about")?;

    let heading = app.screen().layout("text:Schedules")?.ok_or("missing Schedules heading")?.bounds;
    let add_btn = app.screen().layout("id:schedule-new")?.ok_or("missing schedule-new button")?.bounds;
    let list_box = app.screen().layout("id:schedules-list")?.ok_or("missing schedules-list")?.bounds;
    let templates = app.screen().layout("id:schedule-templates")?.ok_or("missing schedule-templates")?.bounds;
    let about = app.screen().layout("id:schedule-about")?.ok_or("missing schedule-about")?.bounds;

    assert!(
        add_btn.origin.x.0 > heading.origin.x.0,
        "New schedule icon button must sit to the right of Schedules heading: heading={heading:?}, add={add_btn:?}"
    );
    assert!(
        (add_btn.origin.y.0 - heading.origin.y.0).abs() < 20.0,
        "New schedule icon button must align with Schedules heading row: heading={heading:?}, add={add_btn:?}"
    );
    assert_square_icon_button(add_btn, 30.0, "New schedule");

    assert!(
        templates.origin.y.0 >= list_box.origin.y.0 + list_box.size.height.0,
        "Templates must sit outside and below the schedule list container: list={list_box:?}, templates={templates:?}"
    );
    assert!(
        about.origin.y.0 >= templates.origin.y.0 + templates.size.height.0,
        "Explanatory footnote must sit below templates: templates={templates:?}, about={about:?}"
    );

    // 2-line split description: cadence/next line above the capitalized status line.
    let timing = app.screen().layout("text:/^Every 3 hours at :52/")?.ok_or("missing cadence timing line")?.bounds;
    let status = app
        .screen()
        .layout("text:/^Skipped last time, as its check did not match$/")?
        .ok_or("missing capitalized status line")?
        .bounds;
    assert!(
        status.origin.y.0 >= timing.origin.y.0 + timing.size.height.0 - 1.0,
        "Status note must render on a second line below timing: timing={timing:?}, status={status:?}"
    );

    // Auto-paused schedule must not duplicate "paused" on its cadence line.
    app.wait_for("text:Every day at 02:00")?;
    app.wait_for("text:Auto-paused after 3 failures")?;
    assert_eq!(app.screen().count("text:/Every day at 02:00.*paused/")?, 0);

    // Long failure text is capped at 2 lines instead of stretching the schedule row vertically.
    let long_err_bounds = app
        .screen()
        .layout("text:/^Did not start: failed to connect/")?
        .ok_or("missing long error status line")?
        .bounds;
    assert!(
        long_err_bounds.size.height.0 <= 42.0,
        "Long schedule error status must stay capped at 2 lines: {long_err_bounds:?}"
    );

    // History, Last session, and Start now use compact icon buttons whose accessible names include the schedule title.
    for (selector, name) in [
        ("label:History: Fix main\u{2019}s checks", "History"),
        ("label:Last session: Fix main\u{2019}s checks", "Last session"),
        ("label:Start now: Fix main\u{2019}s checks", "Start now"),
    ] {
        let bounds = app.screen().layout(selector)?.ok_or_else(|| format!("missing {selector}"))?.bounds;
        assert_square_icon_button(bounds, 30.0, name);
    }
    assert_eq!(app.screen().count("text:/^New schedule$/")?, 0);
    assert_eq!(app.screen().count("text:/^History$/")?, 0);
    assert_eq!(app.screen().count("text:/^Last session$/")?, 0);
    assert_eq!(app.screen().count("text:/^Start now$/")?, 0);

    // Pressing the History icon button toggles the inline history panel open and closed;
    // pressing '+' opens the new schedule form.
    app.press("label:History: Fix main\u{2019}s checks")?;
    app.wait_for("text:/Loading history|connection to the host is not open/")?;
    app.press("label:History: Fix main\u{2019}s checks")?;
    app.wait_for_gone("text:/Loading history|connection to the host is not open/", Duration::from_secs(2))?;
    app.press("id:schedule-new")?;
    app.wait_for("text:What should the agent do?")?;

    Ok(())
}

#[test]
fn folders_archived_and_computers_use_icon_buttons_with_accessible_names() -> Result<(), String> {
    #[component]
    fn RowIconsBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-settings-row-icons-{}", std::process::id()));
        let mac_home = root.join("mac");
        let pc_home = root.join("pc");
        let _ = std::fs::create_dir_all(&mac_home);
        let _ = std::fs::create_dir_all(&pc_home);
        let desk = Desk::test_with_homes(&[mac_home, pc_home]);
        let hosts = untracked(|| desk.hosts());
        let mac = hosts[0];
        let pc = hosts[1];

        mac.hear_for_test(Update::Link(Link::Connected));
        mac.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "RockyMac".into(),
            ..HostSettings::default()
        })));
        mac.hear_for_test(Update::Projects(vec![Project {
            id: ProjectId("p-icebow".into()),
            name: "Icebow".into(),
            path: "/Users/me/Icebow".into(),
            repository: true,
            branch: Some("main".into()),
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 1_000,
            logo: None,
            managed: false,
        }]));
        mac.hear_for_test(Update::Sessions(vec![SessionSummary {
            id: SessionId("w-arch1".into()),
            title: "Archived work".into(),
            asked: None,
            projects: vec!["Icebow".into()],
            project_paths: Vec::new(),
            state: SessionState::Done,
            says: "Done.".into(),
            updated_ms: 1_000,
            settled: true,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: "Antigravity".into(),
            agents: vec!["Antigravity".into()],
            since_ms: 0,
            archived: true,
            turns: 1,
            created_ms: 1_000,
            tasks: Vec::new(),
            ci: None,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            team: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            forks: false,
        }]));

        pc.hear_for_test(Update::Link(Link::Connected));
        pc.hear_for_test(Update::Host("ROCKYPC".into()));
        pc.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "ROCKYPC".into(),
            ..HostSettings::default()
        })));

        let dir_to_clean = root;
        cleanup(move || {
            mac.end();
            pc.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });
        let open = signal(Some(super::super::PROJECTS));
        view()
            .w(px(720.0))
            .p_4()
            .gap_4()
            .child(super::super::projects(desk, open))
            .child(super::super::archived(desk, open))
            .child(super::super::paired_here(desk, mac, open))
    }

    let mut cfg = EngineConfig::new(Root::of::<RowIconsBench>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.idiom = Idiom::Desktop;
    cfg.viewport = nsh_core::Size::new(Points(760.0), Points(1600.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("label:Remove Icebow")?;
    app.wait_for("label:Bring back Archived work")?;
    app.wait_for("label:Remove ROCKYPC")?;
    app.wait_for("label:/^Edit .*ROCKYPC$/")?;

    let remove_folder = app.screen().layout("label:Remove Icebow")?.ok_or("missing Remove Icebow")?.bounds;
    let bring_back =
        app.screen().layout("label:Bring back Archived work")?.ok_or("missing Bring back Archived work")?.bounds;
    let edit_pc = app.screen().layout("label:/^Edit .*ROCKYPC$/")?.ok_or("missing Edit ROCKYPC")?.bounds;
    let remove_pc = app.screen().layout("label:Remove ROCKYPC")?.ok_or("missing Remove ROCKYPC")?.bounds;

    assert_square_icon_button(remove_folder, 30.0, "Remove Icebow");
    assert_square_icon_button(bring_back, 30.0, "Bring back Archived work");
    assert_square_icon_button(edit_pc, 30.0, "Edit ROCKYPC");
    assert_square_icon_button(remove_pc, 30.0, "Remove ROCKYPC");
    assert_non_overlapping_horizontal(edit_pc, remove_pc, "Edit ROCKYPC", "Remove ROCKYPC");

    assert_eq!(app.screen().count("text:/^Remove$/")?, 0);
    assert_eq!(app.screen().count("text:/^Bring back$/")?, 0);
    assert_eq!(app.screen().count("text:/^Edit$/")?, 0);

    // Pressing the Edit icon toggles the computer drawer open and switches label to Done editing.
    app.press("label:/^Edit .*ROCKYPC$/")?;
    app.wait_for("label:/^Done editing .*ROCKYPC$/")?;
    let done_pc = app.screen().layout("label:/^Done editing .*ROCKYPC$/")?.ok_or("missing Done editing")?.bounds;
    assert_square_icon_button(done_pc, 30.0, "Done editing ROCKYPC");

    Ok(())
}

#[test]
fn phone_icon_buttons_meet_platform_touch_targets_without_overlapping() -> Result<(), String> {
    #[component]
    fn PhonePolishBench() -> impl IntoElement {
        grouped_here();
        let root = std::env::temp_dir().join(format!("icebow-settings-phone-polish-{}-{:?}", std::process::id(), os()));
        let mac_home = root.join("mac");
        let pc_home = root.join("pc");
        let _ = std::fs::create_dir_all(&mac_home);
        let _ = std::fs::create_dir_all(&pc_home);
        let desk = Desk::test_with_homes(&[mac_home, pc_home]);
        let hosts = untracked(|| desk.hosts());
        let mac = hosts[0];
        let pc = hosts[1];

        mac.hear_for_test(Update::Link(Link::Connected));
        mac.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "RockyMac".into(),
            schedules: Some(vec![Schedule {
                id: "s-phone".into(),
                title: "Fix checks".into(),
                text: "Check CI.".into(),
                when: When::Clock { days: Vec::new(), hour: None, minute: 30, every_hours: Some(2), between: None },
                begun_ms: Some(1_000),
                session: Some(SessionId("w-last".into())),
                missed: Some(Missed::SkippedGate),
                ..Schedule::default()
            }]),
            ..HostSettings::default()
        })));
        pc.hear_for_test(Update::Link(Link::Connected));
        pc.hear_for_test(Update::Host("ROCKYPC".into()));
        pc.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "ROCKYPC".into(),
            ..HostSettings::default()
        })));

        let dir_to_clean = root;
        cleanup(move || {
            mac.end();
            pc.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });
        let open = signal(Some(super::super::SCHEDULES));
        view()
            .w_full()
            .p_4()
            .gap_4()
            .child(super::super::schedules(desk, open, |_| {}))
            .child(super::super::paired_here(desk, mac, open))
    }

    for (platform_os, width, expected_target) in [(Os::Ios, 390.0, 44.0), (Os::Android, 360.0, 48.0)] {
        let mut cfg = EngineConfig::new(Root::of::<PhonePolishBench>());
        cfg.environment.os = platform_os;
        cfg.environment.idiom = Idiom::Phone;
        cfg.viewport = nsh_core::Size::new(Points(width), Points(1400.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

        app.wait_for("id:schedule-new")?;
        app.wait_for("label:History: Fix checks")?;
        app.wait_for("label:Last session: Fix checks")?;
        app.wait_for("label:Start now: Fix checks")?;
        app.wait_for("label:Remove ROCKYPC")?;

        let add = app.screen().layout("id:schedule-new")?.ok_or("missing schedule-new")?.bounds;
        let history = app.screen().layout("label:History: Fix checks")?.ok_or("missing History")?.bounds;
        let last = app.screen().layout("label:Last session: Fix checks")?.ok_or("missing Last session")?.bounds;
        let start = app.screen().layout("label:Start now: Fix checks")?.ok_or("missing Start now")?.bounds;
        let remove_pc = app.screen().layout("label:Remove ROCKYPC")?.ok_or("missing Remove ROCKYPC")?.bounds;

        assert_square_icon_button(add, expected_target, "phone New schedule");
        assert_square_icon_button(history, expected_target, "phone History");
        assert_square_icon_button(last, expected_target, "phone Last session");
        assert_square_icon_button(start, expected_target, "phone Start now");
        assert_square_icon_button(remove_pc, expected_target, "phone Remove ROCKYPC");

        assert_non_overlapping_horizontal(history, last, "phone History", "phone Last session");
        assert_non_overlapping_horizontal(last, start, "phone Last session", "phone Start now");
        if let Some(edit_pc) = app.screen().layout("label:/^Edit .*ROCKYPC$/")?.map(|l| l.bounds) {
            assert_square_icon_button(edit_pc, expected_target, "phone Edit ROCKYPC");
            assert_non_overlapping_horizontal(edit_pc, remove_pc, "phone Edit ROCKYPC", "phone Remove ROCKYPC");
        }
    }

    Ok(())
}

#[test]
fn keep_display_awake_row_tracks_keep_awake_state_and_live_status() -> Result<(), String> {
    #[component]
    fn KeepDisplayAwakeBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(bench_content)
    }

    fn bench_content() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-settings-keep-display-awake-{}", std::process::id()));
        let home = root.join("pc");
        let _ = std::fs::create_dir_all(&home);
        let desk = Desk::test_with_homes(&[home]);
        let own = desk.current();
        own.hear_for_test(Update::Link(Link::Connected));
        own.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "ROCKYPC".into(),
            keep_awake: KeepAwake::Always,
            keep_display_awake: false,
            awake_now: true,
            display_awake_now: false,
            ..HostSettings::default()
        })));
        let dir_to_clean = root;
        cleanup(move || {
            own.end();
            let _ = std::fs::remove_dir_all(&dir_to_clean);
        });
        view()
            .w(px(760.0))
            .h(px(1200.0))
            .p_4()
            .gap_2()
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(
                        nsh_base::button()
                            .accessibility_label("state-display-on")
                            .on_press(move || {
                                own.hear_for_test(Update::Settings(Box::new(HostSettings {
                                    name: "ROCKYPC".into(),
                                    keep_awake: KeepAwake::Always,
                                    keep_display_awake: true,
                                    awake_now: true,
                                    display_awake_now: true,
                                    ..HostSettings::default()
                                })));
                            })
                            .child(text("state-display-on")),
                    )
                    .child(
                        nsh_base::button()
                            .accessibility_label("state-awake-off")
                            .on_press(move || {
                                own.hear_for_test(Update::Settings(Box::new(HostSettings {
                                    name: "ROCKYPC".into(),
                                    keep_awake: KeepAwake::Off,
                                    keep_display_awake: true,
                                    awake_now: false,
                                    display_awake_now: false,
                                    ..HostSettings::default()
                                })));
                            })
                            .child(text("state-awake-off")),
                    ),
            )
            .child(super::super::general(desk, Some(own)))
    }

    let mut cfg = EngineConfig::new(Root::of::<KeepDisplayAwakeBench>());
    cfg.environment.os = Os::Windows;
    cfg.viewport = nsh_core::Size::new(Points(820.0), Points(1200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

    app.wait_for("text:/^Keep awake$/")?;
    app.wait_for("text:/^Keep display awake$/")?;
    app.wait_for("Holding system awake \u{00b7} Always on.")?;
    app.wait_for("Also keeps the display from dimming or sleeping while Keep awake is active.")?;

    let top = |selector: &str| -> Result<f32, String> {
        Ok(app.screen().layout(selector)?.ok_or_else(|| format!("{selector} is not laid out"))?.bounds.origin.y.0)
    };
    let awake_top = top("text:/^Keep awake$/")?;
    let display_top = top("text:/^Keep display awake$/")?;
    let run_here_top = top("label:Run sessions on this computer")?;
    assert!(
        display_top > awake_top && run_here_top > display_top,
        "Keep display awake sits between Keep awake ({awake_top}) and Run sessions ({run_here_top}), got {display_top}"
    );
    assert!(app.screen().layout("label:Keep display awake")?.is_some(), "switch is rendered with accessible name");

    app.press("label:state-display-on >> nth=0")?;
    app.wait_for("Holding system and display awake \u{00b7} Always on.")?;

    app.press("label:state-awake-off >> nth=0")?;
    app.wait_for("Turn on Keep awake above to prevent the display from sleeping.")?;
    assert_eq!(app.screen().count("Holding system and display awake \u{00b7} Always on.")?, 0);

    Ok(())
}
