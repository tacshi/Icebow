use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use icebow_client::{By, Link, Update};
use icebow_proto::{
    Ci, CiState, DevServer, GitHubKind, GitHubLink, GitWork, SessionId, SessionSidecar, SessionState, SessionSummary,
    SessionTeam, Shell, SidecarAccess, Task, TaskState, TeamMember, TeamMemberState, TeamSnapshot, TerminalId, Todo,
    TodoState,
};
use nsh_core::{
    MountItem,
    geometry::{Points, Size},
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use crate::{
    audio::ONE_TEST_AT_A_TIME,
    desk::Desk,
    i18n::tr_string,
    keybindings::ExternalMicProvider,
    screens::sessions::{inbox::gone, sessions, tests::mk_step},
    ui::pressable,
    voice,
};

fn mk_task(id: &str, name: &str, state: TaskState) -> Task {
    Task {
        id: id.into(),
        name: name.into(),
        kind: "shell".into(),
        state,
        says: String::new(),
        since_ms: 1_000,
        ended_ms: 0,
        can_stop: true,
    }
}

fn mk_pr(number: u64, state: &str) -> GitHubLink {
    GitHubLink {
        kind: GitHubKind::PullRequest,
        number,
        url: format!("https://github.com/o/r/pull/{number}"),
        state: state.into(),
        repo: "o/r".into(),
        ..GitHubLink::default()
    }
}

fn mk_dev_server(session: &SessionId) -> Shell {
    Shell {
        id: TerminalId("t-dev".into()),
        title: "web".into(),
        folder: "/repo".into(),
        session: Some(session.clone()),
        ended: None,
        cols: 120,
        rows: 36,
        agent: false,
        command: Some("npm run dev".into()),
        dev_server: Some(DevServer { name: Some("web".into()), port: Some(5173), url: None }),
        program_status: None,
    }
}

fn mk_branch_ci() -> Ci {
    Ci {
        state: CiState::Running,
        branch: "w-phone-run".into(),
        commit: "abc1234".into(),
        failed: Vec::new(),
        url: "https://github.com/o/r/actions/runs/1".into(),
        since_ms: 1_000,
        pr: None,
    }
}

fn mk_team_member(id: &str) -> TeamMember {
    TeamMember {
        session: SessionId(id.into()),
        parent: None,
        title: "Worker".into(),
        host: None,
        computer: String::new(),
        agent_id: String::new(),
        agent_name: String::new(),
        model: None,
        effort: None,
        branch: None,
        state: TeamMemberState::Waiting,
        activity: String::new(),
        request_title: None,
        tasks: Vec::new(),
        created_ms: 0,
        updated_ms: 0,
    }
}

fn bounds_of(app: &Headless, selector: &str, context: &str) -> Result<nsh_core::geometry::Bounds<Points>, String> {
    let layout = app.screen().layout(selector)?.ok_or_else(|| format!("missing {selector} ({context})"))?;
    Ok(layout.bounds)
}

#[test]
fn what_runs_sits_under_the_line_on_a_phone_and_vanishes_when_finished() -> Result<(), String> {
    #[component]
    fn PhoneRunningHarness() -> impl IntoElement {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("icebow-phone-running-{}-{run}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);

        let desk = Desk::test_with_homes(std::slice::from_ref(&root));
        let host = untracked(|| desk.hosts())[0];
        host.hear_for_test(Update::Host("RockyMac".into()));
        host.hear_for_test(Update::Link(Link::Connected));
        let id = SessionId("w-phone-run".into());
        let with_running = SessionSummary {
            title: "Polishing the Move to panel".into(),
            state: SessionState::Done,
            settled: false,
            projects: vec!["Icebow".into()],
            worktree_branch: Some("w-phone-run".into()),
            git_work: Some(GitWork {
                dirty: true,
                unpushed: false,
                on_trunk: false,
                has_remote: true,
                has_forge: true,
            }),
            tasks: vec![
                mk_task("t1", "cargo test 1", TaskState::Running),
                mk_task("t2", "cargo test 2", TaskState::Running),
                mk_task("t3", "cargo test 3", TaskState::Running),
            ],
            links: vec![mk_pr(742, "open")],
            ..gone(&id)
        };
        let without_running = SessionSummary {
            tasks: vec![mk_task("t1", "cargo test 1", TaskState::Completed)],
            links: Vec::new(),
            ..with_running.clone()
        };
        host.hear_for_test(Update::Sessions(vec![with_running.clone()]));
        let mut todo_step = mk_step(By::Todos, "", 2);
        todo_step.todos = vec![
            Todo { text: "Check layout".into(), state: TodoState::Done },
            Todo { text: "Polishing the Move to panel".into(), state: TodoState::Going },
        ];
        host.hear_for_test(Update::Steps {
            session: id.clone(),
            steps: vec![mk_step(By::Person, "Polish it", 1), todo_step, mk_step(By::Answer, "Working on it.", 3)],
        });
        desk.open_on(&host, &id);

        let clear = without_running;
        let restore = with_running;
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&root);
        });

        view().flex_1().relative().child(sessions(desk)).child(
            view()
                .absolute()
                .top_0()
                .right_0()
                .flex_row()
                .child(
                    pressable()
                        .test_id("clear-running")
                        .size(px(10.0))
                        .on_press(move || host.hear_for_test(Update::Sessions(vec![clear.clone()]))),
                )
                .child(
                    pressable()
                        .test_id("restore-running")
                        .size(px(10.0))
                        .on_press(move || host.hear_for_test(Update::Sessions(vec![restore.clone()]))),
                ),
        )
    }

    for (os, width, height) in
        [(Os::Ios, 390.0_f32, 844.0_f32), (Os::Ios, 320.0_f32, 800.0_f32), (Os::Android, 360.0_f32, 800.0_f32)]
    {
        let label = format!("{os:?}@{width}x{height}");
        let mut cfg = EngineConfig::new(Root::of::<PhoneRunningHarness>());
        cfg.environment.os = os;
        cfg.environment.idiom = Idiom::Phone;
        cfg.environment.reduce_motion = true;
        cfg.viewport = Size::new(Points(width), Points(height));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;

        app.wait_for("id:phone-composer-capsule")?;
        app.wait_for("id:pinned-todos")?;
        app.wait_for("id:quick-actions-bar")?;
        app.wait_for("id:phone-running")?;
        app.wait_for("id:in-background")?;
        app.wait_for("id:open-pull-request")?;
        app.wait_for("id:mobile-composer-blur")?;
        app.settle();

        let todos = bounds_of(&app, "id:pinned-todos", &label)?;
        let quick = bounds_of(&app, "id:quick-actions-bar", &label)?;
        let capsule = bounds_of(&app, "id:phone-composer-capsule", &label)?;
        let running = bounds_of(&app, "id:phone-running", &label)?;
        let blur = bounds_of(&app, "id:mobile-composer-blur", &label)?;
        let bg = bounds_of(&app, "id:in-background", &label)?;
        let pr = bounds_of(&app, "id:open-pull-request", &label)?;

        // Even 6pt rhythm across todos -> quick actions -> capsule -> running strip (no phantom gaps).
        let todos_gap = quick.top().0 - todos.bottom().0;
        assert!(
            (todos_gap - 6.0).abs() <= 0.5,
            "{label}: expected 6pt gap between todos ({todos:?}) and quick-actions ({quick:?}), got {todos_gap}"
        );
        let quick_gap = capsule.top().0 - quick.bottom().0;
        assert!(
            (quick_gap - 6.0).abs() <= 0.5,
            "{label}: expected 6pt gap between quick-actions ({quick:?}) and capsule ({capsule:?}), got {quick_gap}"
        );

        // Running tray chips sit under the capsule with a clean 6pt gap, never wedged above it,
        // and the mobile composer blur covers them down to the bottom edge.
        let under_gap = running.top().0 - capsule.bottom().0;
        assert!(
            (under_gap - 6.0).abs() <= 0.5,
            "{label}: expected phone-running ({running:?}) 6pt under capsule ({capsule:?}), got {under_gap}"
        );
        assert!(
            blur.top().0 <= todos.top().0 && blur.bottom().0 >= running.bottom().0,
            "{label}: mobile-composer-blur ({blur:?}) must span todos ({todos:?}) through phone-running ({running:?})"
        );
        assert!(
            bg.top().0 >= capsule.bottom().0 && pr.top().0 >= capsule.bottom().0,
            "{label}: running chips ({bg:?}, {pr:?}) must sit below capsule ({capsule:?})"
        );
        assert!(
            bg.left().0 >= running.left().0 - 0.5
                && bg.right().0 <= running.right().0 + 0.5
                && pr.left().0 >= running.left().0 - 0.5
                && pr.right().0 <= running.right().0 + 0.5,
            "{label}: chips overflow phone-running ({running:?}): bg={bg:?}, pr={pr:?}"
        );

        // When running items finish, phone-running unmounts cleanly and the capsule drops down to
        // reclaim the entire strip plus its 6pt gap.
        app.press("id:clear-running")?;
        app.wait_for_gone("id:phone-running", Duration::from_secs(2))?;
        app.settle();
        let capsule_after = bounds_of(&app, "id:phone-composer-capsule", &label)?;
        let reclaimed = capsule_after.bottom().0 - capsule.bottom().0;
        let expected = running.size.height.0 + 6.0;
        assert!(
            (reclaimed - expected).abs() <= 1.0,
            "{label}: clearing running strip should reclaim {expected}pt, got {reclaimed}pt (before={capsule:?}, after={capsule_after:?})"
        );

        // Restoring running items mounts phone-running under the capsule again. Opening the
        // software keyboard hides it on any phone (not only short viewports), and starting or
        // ending tasks while typing keeps the capsule completely stationary.
        app.press("id:restore-running")?;
        app.wait_for("id:phone-running")?;
        app.set_environment("software keyboard open", |env| {
            env.keyboard_height = Points(300.0);
        })?;
        app.wait_for_gone("id:phone-running", Duration::from_secs(2))?;
        app.settle();
        let capsule_typing = bounds_of(&app, "id:phone-composer-capsule", &label)?;

        app.press("id:clear-running")?;
        app.settle();
        let capsule_typing_cleared = bounds_of(&app, "id:phone-composer-capsule", &label)?;
        assert!(
            (capsule_typing_cleared.top().0 - capsule_typing.top().0).abs() <= 0.5,
            "{label}: clearing tasks while keyboard is up moved capsule from {capsule_typing:?} to {capsule_typing_cleared:?}"
        );

        app.press("id:restore-running")?;
        app.settle();
        let capsule_typing_restored = bounds_of(&app, "id:phone-composer-capsule", &label)?;
        assert!(
            (capsule_typing_restored.top().0 - capsule_typing.top().0).abs() <= 0.5,
            "{label}: starting tasks while keyboard is up moved capsule from {capsule_typing:?} to {capsule_typing_restored:?}"
        );

        // Dismissing the keyboard brings phone-running back under the capsule.
        app.set_environment("software keyboard closed", |env| {
            env.keyboard_height = Points(0.0);
        })?;
        app.wait_for("id:phone-running")?;
    }
    Ok(())
}

#[test]
fn phone_running_strip_glides_the_line_when_keyboard_is_down_unless_motion_is_reduced() -> Result<(), String> {
    #[component]
    fn GlideHarness() -> impl IntoElement {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("icebow-phone-glide-{}-{run}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);

        let desk = Desk::test_with_homes(std::slice::from_ref(&root));
        let host = untracked(|| desk.hosts())[0];
        host.hear_for_test(Update::Host("RockyMac".into()));
        host.hear_for_test(Update::Link(Link::Connected));
        let id = SessionId("w-phone-glide".into());
        let idle = SessionSummary { title: "Glide check".into(), state: SessionState::Done, ..gone(&id) };
        let running = SessionSummary { tasks: vec![mk_task("t1", "cargo test", TaskState::Running)], ..idle.clone() };
        host.hear_for_test(Update::Sessions(vec![idle.clone()]));
        desk.open_on(&host, &id);

        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&root);
        });

        view().flex_1().relative().child(sessions(desk)).child(
            view()
                .absolute()
                .top_0()
                .right_0()
                .flex_row()
                .child(
                    pressable()
                        .test_id("start-task")
                        .size(px(10.0))
                        .on_press(move || host.hear_for_test(Update::Sessions(vec![running.clone()]))),
                )
                .child(
                    pressable()
                        .test_id("stop-task")
                        .size(px(10.0))
                        .on_press(move || host.hear_for_test(Update::Sessions(vec![idle.clone()]))),
                ),
        )
    }

    for reduce_motion in [false, true] {
        let mut cfg = EngineConfig::new(Root::of::<GlideHarness>());
        cfg.environment.os = Os::Ios;
        cfg.environment.idiom = Idiom::Phone;
        cfg.environment.reduce_motion = reduce_motion;
        cfg.viewport = Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:phone-composer-capsule")?;
        app.settle();

        let saw_glide = Arc::new(AtomicBool::new(false));
        {
            let saw_glide = Arc::clone(&saw_glide);
            app.observe(move |_, batch| {
                let mut animated = false;
                for item in &batch.items {
                    match item {
                        MountItem::LayoutAnimation(animation) => animated = animation.update.is_some(),
                        MountItem::Frame { .. } if animated => saw_glide.store(true, Ordering::Relaxed),
                        _ => {}
                    }
                }
            });
        }

        // Strip appearing while keyboard is down glides the Line unless Reduce Motion is set.
        saw_glide.store(false, Ordering::Relaxed);
        app.press("id:start-task")?;
        app.wait_for("id:phone-running")?;
        app.settle();
        assert_eq!(
            saw_glide.load(Ordering::Relaxed),
            !reduce_motion,
            "reduce_motion={reduce_motion}: strip appearing should {}glide",
            if reduce_motion { "not " } else { "" }
        );

        // Strip disappearing while keyboard is down also glides the Line unless Reduce Motion is set.
        saw_glide.store(false, Ordering::Relaxed);
        app.press("id:stop-task")?;
        app.wait_for_gone("id:phone-running", Duration::from_secs(2))?;
        app.settle();
        assert_eq!(
            saw_glide.load(Ordering::Relaxed),
            !reduce_motion,
            "reduce_motion={reduce_motion}: strip disappearing should {}glide",
            if reduce_motion { "not " } else { "" }
        );

        // With the keyboard up, starting or stopping tasks never triggers a Line glide.
        if !reduce_motion {
            app.set_environment("keyboard up", |env| env.keyboard_height = Points(300.0))?;
            app.settle();
            saw_glide.store(false, Ordering::Relaxed);
            app.press("id:start-task")?;
            app.settle();
            app.press("id:stop-task")?;
            app.settle();
            assert!(!saw_glide.load(Ordering::Relaxed), "task changes while keyboard is up must not glide the Line");
        }
    }
    Ok(())
}

#[test]
fn every_running_chip_source_shows_under_the_line_on_its_own_and_vanishes_when_cleared() -> Result<(), String> {
    #[component]
    fn AllSourcesHarness() -> impl IntoElement {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("icebow-phone-sources-{}-{run}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);

        let desk = Desk::test_with_homes(std::slice::from_ref(&root));
        let host = untracked(|| desk.hosts())[0];
        host.hear_for_test(Update::Host("RockyMac".into()));
        host.hear_for_test(Update::Link(Link::Connected));
        let id = SessionId("w-phone-src".into());
        let base = SessionSummary { title: "All running sources".into(), state: SessionState::Done, ..gone(&id) };
        host.hear_for_test(Update::Sessions(vec![base.clone()]));
        desk.open_on(&host, &id);

        let apply = move |kind: &'static str| {
            host.hear_for_test(Update::Terminals(Vec::new()));
            match kind {
                "clear" => {
                    host.hear_for_test(Update::Sessions(vec![base.clone()]));
                }
                "sidecar" => {
                    let sidecar = SessionSummary {
                        state: SessionState::Running,
                        role: Some(SessionSidecar {
                            parent: id.clone(),
                            parent_host: None,
                            agent_id: "agy".into(),
                            handle: "antigravity".into(),
                            label: "Antigravity".into(),
                            access: SidecarAccess::ReadOnly,
                            model: None,
                            effort: None,
                        }),
                        ..gone(&SessionId("w-phone-src-side".into()))
                    };
                    host.hear_for_test(Update::Sessions(vec![base.clone(), sidecar]));
                }
                "dev-server" => {
                    host.hear_for_test(Update::Sessions(vec![base.clone()]));
                    host.hear_for_test(Update::Terminals(vec![mk_dev_server(&id)]));
                }
                "task" => {
                    let with_task =
                        SessionSummary { tasks: vec![mk_task("t1", "cargo test", TaskState::Running)], ..base.clone() };
                    host.hear_for_test(Update::Sessions(vec![with_task]));
                }
                "checks" => {
                    let with_ci = SessionSummary { ci: Some(mk_branch_ci()), ..base.clone() };
                    host.hear_for_test(Update::Sessions(vec![with_ci]));
                }
                "pr" => {
                    let with_pr = SessionSummary { links: vec![mk_pr(901, "open")], ..base.clone() };
                    host.hear_for_test(Update::Sessions(vec![with_pr]));
                }
                "team-pr" => {
                    let root_team = SessionTeam {
                        root: id.clone(),
                        root_host: None,
                        root_computer: None,
                        is_root: true,
                        working: 0,
                        waiting: 1,
                        needs_you: 0,
                        total_members: 2,
                        has_tasks: false,
                        planned: false,
                    };
                    let member_team = SessionTeam { is_root: false, ..root_team.clone() };
                    let lead = SessionSummary { team: Some(root_team), ..base.clone() };
                    let worker = SessionSummary {
                        title: "Worker".into(),
                        state: SessionState::Done,
                        team: Some(member_team),
                        links: vec![mk_pr(902, "open")],
                        ..gone(&SessionId("w-phone-src-worker".into()))
                    };
                    host.hear_for_test(Update::Sessions(vec![lead, worker]));
                    host.hear_for_test(Update::Team(Box::new(TeamSnapshot {
                        root: id.clone(),
                        title: String::new(),
                        members: vec![mk_team_member("w-phone-src-worker")],
                        posts: Vec::new(),
                        newest_post: 0,
                        tasks: Vec::new(),
                        wakes_paused: false,
                        updated_ms: 0,
                    })));
                }
                _ => {}
            }
        };

        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&root);
        });

        let buttons = [
            ("set-clear", "clear"),
            ("set-sidecar", "sidecar"),
            ("set-dev-server", "dev-server"),
            ("set-task", "task"),
            ("set-checks", "checks"),
            ("set-pr", "pr"),
            ("set-team-pr", "team-pr"),
        ]
        .map(|(test_id, name)| {
            let apply = apply.clone();
            pressable().test_id(test_id).size(px(10.0)).on_press(move || apply(name))
        });
        view()
            .flex_1()
            .relative()
            .child(sessions(desk))
            .child(view().absolute().top_0().right_0().flex_row().children(buttons))
    }

    let mut cfg = EngineConfig::new(Root::of::<AllSourcesHarness>());
    cfg.environment.os = Os::Ios;
    cfg.environment.idiom = Idiom::Phone;
    cfg.environment.reduce_motion = true;
    cfg.viewport = Size::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:phone-composer-capsule")?;
    app.settle();
    assert!(app.screen().layout("id:phone-running")?.is_none(), "idle phone session must not mount phone-running");

    let checks_label = format!("text:{}", tr_string("app.screens_tray.checks_running"));
    for (case, chip_selector) in [
        ("sidecar", "id:sidecar-shortcut-chip"),
        ("dev-server", "id:dev-server-chip"),
        ("task", "id:in-background"),
        ("checks", checks_label.as_str()),
        ("pr", "id:open-pull-request"),
        ("team-pr", "id:team-pull-request"),
    ] {
        app.press(&format!("id:set-{case}"))?;
        app.wait_for("id:phone-running")?;
        app.wait_for(chip_selector)?;
        app.settle();

        let capsule = bounds_of(&app, "id:phone-composer-capsule", case)?;
        let running = bounds_of(&app, "id:phone-running", case)?;
        let chip = bounds_of(&app, chip_selector, case)?;
        assert!(
            running.top().0 >= capsule.bottom().0 && chip.top().0 >= capsule.bottom().0,
            "{case}: expected {chip_selector} ({chip:?}) inside phone-running ({running:?}) below capsule ({capsule:?})"
        );

        app.press("id:set-clear")?;
        app.wait_for_gone("id:phone-running", Duration::from_secs(2))?;
        app.settle();
    }
    Ok(())
}

#[test]
fn what_is_dictated_goes_into_the_message_and_stays_there_when_it_fails() -> Result<(), String> {
    /// Its first dictation is made out to the end, and the next fails midway.
    #[component]
    fn DictatingHarness() -> impl IntoElement {
        let root = std::env::temp_dir().join(format!("icebow-dictating-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        voice::tests::HEARS.set(true);
        let desk = Desk::test_with_homes(std::slice::from_ref(&root));
        let host = untracked(|| desk.hosts())[0];
        host.hear_for_test(Update::Link(Link::Connected));
        let id = SessionId("w-dictating".into());
        host.hear_for_test(Update::Sessions(vec![SessionSummary { state: SessionState::Done, ..gone(&id) }]));
        desk.open_on(&host, &id);

        let works = Rc::new(Cell::new(true));
        voice::choose_by(move || {
            let works = works.replace(false);
            Some(Ok(Box::new(move |mut sound, tell| {
                Box::pin(async move {
                    while sound.recv().await.is_some() {
                        let _ = tell.send(voice::Event::Partial("the build".into()));
                        if !works {
                            timer(Duration::from_millis(50)).await;
                            return voice::Event::ChosenFailed {
                                by: "Sharp ears".into(),
                                why: "Out of memory.".into(),
                            };
                        }
                    }
                    voice::Event::Final("the build and run it".into())
                })
            })))
        });
        let kb = desk.keybindings();
        let says = Rc::new(RefCell::new(None));
        let let_go = Rc::clone(&says);
        let listens = signal(false);
        kb.set_external_mic_provider(
            "remote",
            Some(ExternalMicProvider {
                label: "Remote mic",
                start_pcm: Rc::new(move || {
                    let (say, heard) = tokio::sync::mpsc::unbounded_channel();
                    let _ = say.send(vec![0.5; 800]);
                    says.replace(Some(say));
                    listens.set(true);
                    Some(heard)
                }),
                stop_pcm: Rc::new(move || {
                    drop(let_go.replace(None));
                    listens.set(false);
                }),
                auto_send_on_release: Rc::new(|| false),
            }),
        );
        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&root);
        });
        let mic = move |id: &'static str, pressed: bool| {
            let edge = move || _ = kb.handle_external_mic("remote", "remote:mic".into(), pressed);
            pressable().test_id(id).size(px(10.0)).on_press(edge)
        };
        let draft = desk.drafts().draft();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .size_full()
                .child(view().flex_1().child(sessions(desk)))
                .child(mic("hold", true))
                .child(mic("let-go", false))
                .child(pressable().test_id("write").size(px(10.0)).on_press(move || draft.set("Fix".into())))
                .child(text(move || format!("draft:{}", draft.get())))
                .child(text(move || format!("remote listens:{}", listens.get())))
        })
    }

    let _alone = ONE_TEST_AT_A_TIME.blocking_lock();
    let mut cfg = EngineConfig::new(Root::of::<DictatingHarness>());
    cfg.environment.os = Os::MacOs;
    cfg.viewport = Size::new(Points(1100.0), Points(800.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:write")?;

    app.press("id:write")?;
    app.press("id:hold")?;
    app.wait_for("text:draft:Fix the build")?;
    app.wait_for("text:remote listens:true")?;
    app.press("id:let-go")?;
    app.wait_for("text:draft:Fix the build and run it")?;

    app.press("id:write")?;
    app.press("id:hold")?;
    app.wait_until("why it failed", Duration::from_secs(5), |screen| !screen.dialogs().is_empty())?;
    let [asked] = app.screen().dialogs() else { return Err("asked once".into()) };
    assert_eq!(asked.title.as_deref(), Some("Couldn't dictate with Sharp ears"));
    assert_eq!(asked.message.as_deref(), Some("Out of memory."));
    app.wait_for("text:draft:Fix the build")?;
    // Its button is still held.
    app.wait_for("text:remote listens:false")?;
    Ok(())
}

#[test]
fn plugin_drafts_undo_and_offer_bar_and_reply_actions_menu_work_on_desktop_and_phone() -> Result<(), String> {
    use icebow_proto::{PluginActionSpec, PluginActionTarget, PluginIcon, PluginSummary, PluginTier};

    #[component]
    fn ActionsAndDraftsHarness() -> impl IntoElement {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("icebow-act-draft-ui-{}-{run}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);

        let desk = Desk::test_with_homes(std::slice::from_ref(&root));
        let host = untracked(|| desk.hosts())[0];
        host.hear_for_test(Update::Host("RockyMac".into()));
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Settings(Box::default()));
        let id = SessionId("w-act-ui".into());
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            title: "Actions and drafts".into(),
            state: SessionState::Done,
            ..gone(&id)
        }]));
        let mut reply_step = mk_step(By::Answer, "Here is the reply to act on.", 2);
        reply_step.turn = Some(1);
        host.hear_for_test(Update::Steps {
            session: id.clone(),
            steps: vec![mk_step(By::Person, "Check this", 1), reply_step],
        });
        desk.open_on(&host, &id);

        let line = untracked(|| host.line_of());
        let line_spell = line.clone();
        let line_offer = line;
        let plugin_with_reply_action = PluginSummary {
            id: "reader".into(),
            name: "Reader".into(),
            version: "0.1.0".into(),
            description: String::new(),
            icon: PluginIcon::Sparkles,
            tier: PluginTier::Declarative,
            built_in: false,
            source: icebow_proto::PluginSourceInfo {
                kind: icebow_proto::PluginSourceKind::Custom,
                location: String::new(),
            },
            installed_hash: String::new(),
            update: None,
            enabled: true,
            notices_enabled: true,
            network: None,
            running: false,
            sandboxed: false,
            reads_user_files: false,
            records: false,
            waits_for_node: false,
            single_host: false,
            inject: Vec::new(),
            tools: Vec::new(),
            tool_policies: Vec::new(),
            canvases: Vec::new(),
            hooks: Vec::new(),
            interceptors: Vec::new(),
            commands: Vec::new(),
            actions: vec![PluginActionSpec {
                plugin: "reader".into(),
                id: "read".into(),
                label: "Read aloud".into(),
                icon: PluginIcon::Sparkles,
                on: vec![PluginActionTarget::Reply],
            }],
            skills: Vec::new(),
            sources: Vec::new(),
            config_schema: Vec::new(),
            config_values: Default::default(),
            secrets: Vec::new(),
            schedules: Vec::new(),
            webhooks: Vec::new(),
            webhook_status: None,
            webhook_inbox_version: 0,
            openers: Vec::new(),
            dock: Vec::new(),
            auth: Vec::new(),
            forges: Vec::new(),
            providers: Vec::new(),
            recognizers: Vec::new(),
            trouble: String::new(),
            platforms: Vec::new(),
            local_enabled_override: None,
            scorecard: Default::default(),
        };

        cleanup(move || {
            host.end();
            let _ = std::fs::remove_dir_all(&root);
        });

        let draft = desk.drafts().draft();
        let body = move || {
            let plugin_for_btn = plugin_with_reply_action.clone();
            let line_spell = line_spell.clone();
            let line_offer = line_offer.clone();
            view()
                .flex_1()
                .relative()
                .child(sessions(desk))
                .child(
                    view()
                        .absolute()
                        .top_0()
                        .right_0()
                        .flex_row()
                        .child(pressable().test_id("enable-reply-action").size(px(10.0)).on_press(move || {
                            host.hear_for_test(Update::Plugins(vec![plugin_for_btn.clone()]));
                        }))
                        .child(pressable().test_id("apply-spell-draft").size(px(10.0)).on_press(move || {
                            desk.drafts().draft().set("/standup".into());
                            desk.drafts().receive_plugin_draft(
                                &line_spell,
                                "Yesterday: shipped actions".into(),
                                crate::drafts::DraftPlace::Replace,
                                "/standup".into(),
                                "/standup",
                            );
                        }))
                        .child(pressable().test_id("offer-late-draft").size(px(10.0)).on_press(move || {
                            desk.drafts().draft().set("My own note".into());
                            desk.drafts().receive_plugin_draft(
                                &line_offer,
                                "Appended explanation".into(),
                                crate::drafts::DraftPlace::Append,
                                "Explain this".into(),
                                "stale prior text",
                            );
                        })),
                )
                .child(text(move || format!("draft-val:{}", draft.get())))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    for (os, idiom, width, height) in
        [(Os::MacOs, Idiom::Desktop, 1100.0_f32, 800.0_f32), (Os::Ios, Idiom::Phone, 390.0_f32, 844.0_f32)]
    {
        let mut cfg = EngineConfig::new(Root::of::<ActionsAndDraftsHarness>());
        cfg.environment.os = os;
        cfg.environment.idiom = idiom;
        cfg.environment.reduce_motion = true;
        cfg.viewport = Size::new(Points(width), Points(height));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("text:Here is the reply to act on.")?;

        // 1. Reply actions button is absent when no plugin declares a `reply` action, then appears once enabled.
        assert!(
            app.screen().layout("id:reply-plugin-actions")?.is_none(),
            "{os:?}: reply actions button must be hidden when no plugin declares one"
        );
        app.press("id:enable-reply-action")?;
        app.wait_for("id:reply-plugin-actions")?;

        // 2. Spell draft replaces text and offers one Undo that brings back `/standup`.
        app.press("id:apply-spell-draft")?;
        app.wait_for("id:plugin-draft-undo")?;
        app.wait_for("text:draft-val:Yesterday: shipped actions")?;
        app.press("id:plugin-draft-undo-btn")?;
        app.wait_for("text:draft-val:/standup")?;
        app.wait_for_gone("id:plugin-draft-undo", Duration::from_secs(2))?;

        // 3. Typing meanwhile shows tappable offer bar without overwriting, then inserts & allows Undo.
        app.press("id:offer-late-draft")?;
        app.wait_for("id:plugin-draft-offer")?;
        app.wait_for("text:draft-val:My own note")?;
        app.press("id:plugin-draft-offer")?;
        app.wait_for("text:draft-val:My own note\n\nAppended explanation")?;
        app.wait_for("id:plugin-draft-undo")?;
        app.press("id:plugin-draft-undo-btn")?;
        app.wait_for("text:draft-val:My own note")?;
    }
    Ok(())
}

#[test]
fn draft_spell_through_desk_send_waits_ignores_repeat_keeps_extras_and_replaces_spell() -> Result<(), String> {
    use icebow_proto::{
        Call, HostSettings, PluginCommandGives, PluginCommandSpec, PluginIcon, PluginSourceInfo, PluginSourceKind,
        PluginSummary, PluginTier, Quote,
    };

    #[component]
    fn DraftSendHarness() -> impl IntoElement {
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("icebow-draft-send-{}-{run}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let attached_file = root.join("notes.txt");
        std::fs::write(&attached_file, "keep me").unwrap();

        crate::host::take_all_asked();
        let _ = crate::host::take_asked();

        let desk = Desk::test_with_homes(std::slice::from_ref(&root));
        let host = untracked(|| desk.hosts())[0];
        host.hear_for_test(Update::Host("RockyMac".into()));
        host.hear_for_test(Update::Link(Link::Connected));
        let standup_plugin = PluginSummary {
            id: "notes".into(),
            name: "Notes".into(),
            version: "0.1.0".into(),
            description: String::new(),
            icon: PluginIcon::Sparkles,
            tier: PluginTier::Declarative,
            built_in: false,
            source: PluginSourceInfo { kind: PluginSourceKind::Custom, location: String::new() },
            installed_hash: String::new(),
            update: None,
            enabled: true,
            notices_enabled: true,
            network: None,
            running: false,
            sandboxed: false,
            reads_user_files: false,
            records: false,
            waits_for_node: false,
            single_host: false,
            inject: Vec::new(),
            tools: Vec::new(),
            tool_policies: Vec::new(),
            canvases: Vec::new(),
            hooks: Vec::new(),
            interceptors: Vec::new(),
            commands: vec![PluginCommandSpec {
                plugin: "notes".into(),
                name: "standup".into(),
                description: "Draft standup".into(),
                hint: String::new(),
                gives: PluginCommandGives::Draft,
            }],
            actions: Vec::new(),
            skills: Vec::new(),
            sources: Vec::new(),
            config_schema: Vec::new(),
            config_values: Default::default(),
            secrets: Vec::new(),
            schedules: Vec::new(),
            webhooks: Vec::new(),
            webhook_status: None,
            webhook_inbox_version: 0,
            openers: Vec::new(),
            dock: Vec::new(),
            auth: Vec::new(),
            forges: Vec::new(),
            providers: Vec::new(),
            recognizers: Vec::new(),
            trouble: String::new(),
            platforms: Vec::new(),
            local_enabled_override: None,
            scorecard: Default::default(),
        };
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            plugins: vec![standup_plugin],
            ..HostSettings::default()
        })));

        let id = SessionId("w-draft-send".into());
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            title: "Draft send".into(),
            state: SessionState::Done,
            ..gone(&id)
        }]));
        host.hear_for_test(Update::Steps {
            session: id.clone(),
            steps: vec![mk_step(By::Person, "Ready", 1), mk_step(By::Answer, "Ready to draft.", 2)],
        });
        desk.open_on(&host, &id);

        type ReplyTx = tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>;
        let command_calls = signal(0_usize);
        let agent_calls = signal(0_usize);
        let pending_reply: Rc<RefCell<Vec<ReplyTx>>> = Rc::new(RefCell::new(Vec::new()));
        let pending_in = Rc::clone(&pending_reply);
        let guard = crate::desk::plugins::actions::test_host_calls::install(move |call| {
            assert!(matches!(call, Call::PluginCommand { ref command, .. } if command == "standup"), "{call:?}");
            command_calls.update(|n| *n += 1);
            let (tx, rx) = tokio::sync::oneshot::channel();
            pending_in.borrow_mut().push(tx);
            Box::pin(async move { rx.await.unwrap_or_else(|_| Err("dropped".into())) })
        });

        let pending_resolve = Rc::clone(&pending_reply);
        let send_text = move |words: &str| {
            let words = words.to_owned();
            batch(|| {
                desk.drafts().draft().set(String::new());
                desk.send(words);
            });
            let sent = crate::host::take_asked().into_iter().filter(|c| matches!(c, Call::Send(_))).count();
            if sent > 0 {
                agent_calls.update(|n| *n += sent);
            }
        };

        cleanup(move || {
            drop(guard);
            host.end();
            let _ = std::fs::remove_dir_all(&root);
        });

        let draft = desk.drafts().draft();
        let quotes = desk.drafts().quotes();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let pending_resolve = Rc::clone(&pending_resolve);
            let attached_file = attached_file.clone();
            view()
                .size_full()
                .relative()
                .child(sessions(desk))
                .child(
                    view()
                        .absolute()
                        .top_0()
                        .right_0()
                        .flex_row()
                        .child(pressable().test_id("prepare-standup").size(px(10.0)).on_press(move || {
                            desk.drafts().attach(vec![attached_file.clone()]);
                            desk.drafts().quote(Quote { words: "quoted line".into(), reply: "my comment".into() });
                            desk.drafts().draft().set("/standup yesterday".into());
                        }))
                        .child(
                            pressable()
                                .test_id("send-standup")
                                .size(px(10.0))
                                .on_press(move || send_text("/standup yesterday")),
                        )
                        .child(
                            pressable()
                                .test_id("send-other")
                                .size(px(10.0))
                                .on_press(move || send_text("Run cargo test instead")),
                        )
                        .child(pressable().test_id("resolve-standup").size(px(10.0)).on_press(move || {
                            if let Some(tx) = pending_resolve.borrow_mut().pop() {
                                let _ = tx.send(Ok(serde_json::json!({
                                    "draft": "Yesterday: review fixes\nToday: ship"
                                })));
                            }
                        })),
                )
                .child(text(move || {
                    format!(
                        "state:cmd={}|agent={}|att={}|q={}|draft={}",
                        command_calls.get(),
                        agent_calls.get(),
                        desk.drafts().has_attached(),
                        quotes.with(Vec::len),
                        draft.get(),
                    )
                }))
        })
    }

    let _alone = ONE_TEST_AT_A_TIME.blocking_lock();
    let mut cfg = EngineConfig::new(Root::of::<DraftSendHarness>());
    cfg.environment.os = Os::MacOs;
    cfg.environment.reduce_motion = true;
    cfg.viewport = Size::new(Points(1100.0), Points(800.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:Ready to draft.")?;
    app.press("id:prepare-standup")?;
    app.wait_for("text:state:cmd=0|agent=0|att=true|q=1|draft=/standup yesterday")?;

    // 1. First Send on `/standup yesterday`: calls `plugins.command` once, sends nothing to the
    //    agent, keeps spell text + attachments + quotes, and shows the waiting line.
    app.press("id:send-standup")?;
    app.wait_for("id:plugin-draft-waiting")?;
    app.wait_for("text:state:cmd=1|agent=0|att=true|q=1|draft=/standup yesterday")?;

    // 2. Second Send on the same unchanged spell while waiting: does nothing and keeps the text.
    app.press("id:send-standup")?;
    app.settle();
    app.wait_for("id:plugin-draft-waiting")?;
    app.wait_for("text:state:cmd=1|agent=0|att=true|q=1|draft=/standup yesterday")?;

    // 3. Answer arrives: waiting line clears, spell is replaced, attachments & quotes stay, Undo works.
    app.press("id:resolve-standup")?;
    app.wait_for_gone("id:plugin-draft-waiting", Duration::from_secs(2))?;
    app.wait_for("id:plugin-draft-undo")?;
    app.wait_for("text:state:cmd=1|agent=0|att=true|q=1|draft=Yesterday: review fixes\nToday: ship")?;
    app.press("id:plugin-draft-undo-btn")?;
    app.wait_for("text:state:cmd=1|agent=0|att=true|q=1|draft=/standup yesterday")?;

    // 4. While waiting for `/standup`, sending a different message still goes to the agent as usual.
    app.press("id:send-standup")?;
    app.wait_for("id:plugin-draft-waiting")?;
    app.wait_for("text:state:cmd=2|agent=0|att=true|q=1|draft=/standup yesterday")?;
    app.press("id:send-other")?;
    app.wait_for("text:state:cmd=2|agent=1|att=false|q=0|draft=")?;
    app.press("id:resolve-standup")?;
    app.wait_for("id:plugin-draft-offer")?;
    Ok(())
}
