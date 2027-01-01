use icebow_proto::Call;

use super::*;

/// How often a test looks for what a session comes to, 50 ms apart, before it gives up: a minute, as
/// getting a folder ready runs many `git` programs, each slow to start on a busy Windows runner.
const LOOKS: u32 = 1200;

#[tokio::test]
async fn paired_devices_can_toggle_reload_remove_and_restore_plugins_while_installs_and_secrets_stay_own_screen() {
    plugins::allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-host-plugin-elsewhere-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&tmp, Duration::from_millis(50), None, Vec::new(), Vec::new(), None, terminals).unwrap();

    let enabled = host
        .answer_on(
            Call::SetPluginEnabled { plugin: "preview-tunnel".into(), enabled: true, local_only: false },
            None,
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(enabled["plugin"]["enabled"], true);

    let reloaded =
        host.answer_on(Call::ReloadPlugin { plugin: "preview-tunnel".into() }, None, Screen::Elsewhere).await.unwrap();
    assert_eq!(reloaded["plugin"]["enabled"], true);

    let removed =
        host.answer_on(Call::RemovePlugin { plugin: "preview-tunnel".into() }, None, Screen::Elsewhere).await.unwrap();
    assert_eq!(removed["removed"], true);

    let restored = host
        .answer_on(Call::InstallBuiltInPlugin { plugin: "preview-tunnel".into() }, None, Screen::Elsewhere)
        .await
        .unwrap();
    assert_eq!(restored["plugin"]["id"], "preview-tunnel");
    assert_eq!(restored["plugin"]["enabled"], true);

    let checked = host
        .answer_on(Call::CheckPluginUpdates { plugin: Some("preview-tunnel".into()) }, None, Screen::Elsewhere)
        .await
        .unwrap();
    assert!(checked["plugins"].is_array());

    let preview = host
        .answer_on(Call::PreviewPluginUpdate { plugin: "preview-tunnel".into() }, None, Screen::Elsewhere)
        .await
        .unwrap();
    let staged_hash = preview["preview"]["staged_hash"].as_str().unwrap().to_owned();
    let applied = host
        .answer_on(
            Call::ApplyPluginUpdate { plugin: "preview-tunnel".into(), expected_hash: staged_hash },
            None,
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(applied["plugin"]["id"], "preview-tunnel");
    assert_eq!(applied["plugin"]["enabled"], true);

    let add_err =
        host.answer_on(Call::AddPlugin { path: "/tmp/some-plugin".into() }, None, Screen::Elsewhere).await.unwrap_err();
    assert!(add_err.to_string().contains("host's own screen"), "{add_err}");

    let mcp_err = host
        .answer_on(
            Call::AddMcpPlugin {
                id: "demo".into(),
                name: None,
                command: vec!["echo".into()],
                env: Default::default(),
                secret_env: Default::default(),
                url: None,
                auth_provider: None,
            },
            None,
            Screen::Elsewhere,
        )
        .await
        .unwrap_err();
    assert!(mcp_err.to_string().contains("host's own screen"), "{mcp_err}");

    let secret_err = host
        .answer_on(
            Call::SetPluginSecret { plugin: "linear".into(), key: "LINEAR_API_KEY".into(), value: Some("x".into()) },
            None,
            Screen::Elsewhere,
        )
        .await
        .unwrap_err();
    assert!(secret_err.to_string().contains("host's own screen"), "{secret_err}");

    let add_remote_err =
        host.answer_on(Call::AddPlugin { path: "github:acme/demo".into() }, None, Screen::Elsewhere).await.unwrap_err();
    assert!(add_remote_err.to_string().contains("host's own screen"), "{add_remote_err}");

    let rex_toggle_err = host
        .answer_on(Call::RexSetEnabled { id: "rex".into(), enabled: false }, None, Screen::Elsewhere)
        .await
        .unwrap_err();
    assert!(
        !rex_toggle_err.to_string().contains("host's own screen"),
        "paired devices should be allowed to connect/disconnect existing Rex hosts: {rex_toggle_err}"
    );

    let added_rex = host
        .answer_on(
            Call::RexAddHost {
                label: Some("Box".into()),
                host: "rex.tail1234.ts.net".into(),
                port: None,
                endpoints: vec!["ssh://box.ts.net".into()],
                icon: None,
            },
            None,
            Screen::Elsewhere,
        )
        .await
        .expect("paired devices should be allowed to add Rex hosts");
    let added_id = added_rex["rex_host"]["id"].as_str().unwrap().to_owned();

    let updated_rex = host
        .answer_on(
            Call::RexUpdateHost {
                id: added_id.clone(),
                label: Some("Box Renamed".into()),
                icon: Some("cloud".into()),
                endpoints: None,
            },
            None,
            Screen::Elsewhere,
        )
        .await
        .expect("paired devices should be allowed to edit Rex hosts");
    assert_eq!(updated_rex["rex_host"]["label"], "Box Renamed");

    host.answer_on(Call::RexRemoveHost { id: added_id.clone() }, None, Screen::Elsewhere)
        .await
        .expect("paired devices should be allowed to remove Rex hosts");
    assert!(
        !host.settings_for(Screen::Own).rex_hosts.iter().any(|h| h.id == added_id),
        "removed Rex host should disappear from host settings"
    );

    for blocked_call in [
        Call::Set { key: "guardian".into(), value: "true".into() },
        Call::Set { key: "tailscale_embedded".into(), value: "on".into() },
        Call::Set { key: "tailscale_login".into(), value: String::new() },
        Call::Set { key: "tailscale_logout".into(), value: String::new() },
    ] {
        let err = host.answer_on(blocked_call, None, Screen::Elsewhere).await.unwrap_err();
        assert!(err.to_string().contains("host's own screen"), "{err}");
    }

    host.plugins.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn follow_up_after_failed_prepare_reruns_prepare_and_remove_project_refuses_managed() {
    use icebow_proto::{Branching, ForgeKind, ForgeRemote, SessionState};

    let tmp = std::env::temp_dir().join(format!("icebow-host-managed-followup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();

    // Create a bare upstream and clone it as a host-managed `--no-checkout` origin.
    let bare = tmp.join("upstream.git");
    let seed = tmp.join("seed");
    for (dir, args) in [
        (tmp.as_path(), vec!["init", "--bare", "--initial-branch", "main", bare.to_str().unwrap()]),
        (tmp.as_path(), vec!["init", "--initial-branch", "main", seed.to_str().unwrap()]),
        (seed.as_path(), vec!["config", "user.name", "Test"]),
        (seed.as_path(), vec!["config", "user.email", "test@example.com"]),
    ] {
        let out = std::process::Command::new("git").current_dir(dir).args(&args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    std::fs::write(seed.join("README.md"), "# Managed\n").unwrap();
    for args in [
        vec!["add", "README.md"],
        vec!["commit", "-m", "init"],
        vec!["remote", "add", "origin", bare.to_str().unwrap()],
        vec!["push", "-u", "origin", "main"],
    ] {
        let out = std::process::Command::new("git").current_dir(&seed).args(&args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    let remote = ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "acme/managed".into() };
    let url = format!("file://{}", bare.display());
    let locks = crate::files::ManagedRepoLocks::default();
    let repo_dir =
        crate::files::managed::ensure_cloned(&home, &remote, &locks, None, Some(&url), None, |_| {}).await.unwrap();

    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::from_millis(50), None, Vec::new(), Vec::new(), None, terminals).unwrap();
    let (project, _) =
        host.shared.store().add_managed_project("managed", &repo_dir, &remote, Some("main".into())).unwrap();

    // `projects.remove` must refuse managed projects so older clients cannot orphan clones.
    let rm_err =
        host.answer_on(Call::RemoveProject { project: project.id.clone() }, None, Screen::Own).await.unwrap_err();
    assert!(rm_err.to_string().contains("managed repository"), "{rm_err}");

    // Start a session asking for a branch that doesn't exist yet -> worktree prepare fails.
    let sent = host
        .answer_on(
            Call::Send(Saying {
                text: "Check the branch".into(),
                projects: vec![project.id.clone()],
                branching: Some(Branching::Existing { branch: "feature-late".into() }),
                ..Saying::default()
            }),
            None,
            Screen::Own,
        )
        .await
        .unwrap();
    let session = SessionId(sent["session"].as_str().unwrap().to_owned());

    // Wait for preparation failure.
    let mut failed = None;
    for _ in 0..LOOKS {
        if let Ok(Some(summary)) = host.shared.store().summary(&session)
            && summary.state == SessionState::Stopped
            && summary.prepare_failure.is_some()
        {
            failed = Some(summary);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(failed.is_some(), "expected failed worktree preparation");
    assert!(host.shared.store().pending_prepare(&session).unwrap().is_some());

    // Sending a follow-up while the branch still doesn't exist must re-run preparation and fail
    // again instead of running the agent inside the empty managed origin.
    host.answer_on(
        Call::Send(Saying { session: Some(session.clone()), text: "Try again".into(), ..Saying::default() }),
        None,
        Screen::Own,
    )
    .await
    .unwrap();
    let mut failed_again = false;
    for _ in 0..LOOKS {
        if let Ok(Some(summary)) = host.shared.store().summary(&session)
            && summary.state == SessionState::Stopped
            && summary.prepare_failure.is_some()
        {
            failed_again = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(failed_again, "follow-up must re-run failed preparation rather than running in empty clone");
    let places = host.shared.store().places(&session).unwrap();
    assert_eq!(places.len(), 1);
    assert!(places[0].path.join(".git").is_dir(), "worktree should not exist yet");

    // Now create `feature-late` upstream and fetch it; follow-up preparation should succeed and
    // create a linked worktree + clear `session_pending_prepare`.
    for (dir, args) in [
        (seed.as_path(), vec!["checkout", "-b", "feature-late"]),
        (seed.as_path(), vec!["push", "-u", "origin", "feature-late"]),
        (repo_dir.as_path(), vec!["fetch", "origin"]),
    ] {
        let out = std::process::Command::new("git").current_dir(dir).args(&args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    host.answer_on(
        Call::Send(Saying {
            session: Some(session.clone()),
            text: "Now work on feature-late".into(),
            ..Saying::default()
        }),
        None,
        Screen::Own,
    )
    .await
    .unwrap();
    let mut prepared_ok = false;
    for _ in 0..LOOKS {
        if host.shared.store().pending_prepare(&session).unwrap().is_none() {
            prepared_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(prepared_ok, "follow-up should clear pending_prepare once worktree succeeds");
    let places_after = host.shared.store().places(&session).unwrap();
    assert!(
        places_after[0].path.join(".git").is_file(),
        "session must run in a linked worktree, not the empty managed clone: {:?}",
        places_after[0].path
    );

    host.plugins.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn scheduled_work_begins_when_due_and_not_over_what_it_began_before() {
    use icebow_proto::{
        Chosen, Gate, GateVerdict, Missed, OnMiss, OnOverlap, RunOutcome, RunRecord, Schedule, SchedulePolicy, When,
    };

    let home = std::env::temp_dir().join(format!("mf-schedules-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::from_secs(5), None, Vec::new(), Vec::new(), None, terminals).unwrap();
    let only = || host.settings().schedules.unwrap().remove(0);
    let daily = Schedule {
        title: " Morning check ".into(),
        text: " Look for new failures ".into(),
        when: When::Clock { days: Vec::new(), hour: Some(9), minute: 0, every_hours: None, between: None },
        ..Schedule::default()
    };
    host.answer_on(Call::SaveSchedule { schedule: daily.clone() }, None, Screen::Own).await.unwrap();
    let kept = only();
    let due = kept.next_ms.expect("it has a next time");
    assert_eq!(
        (kept.title.as_str(), kept.text.as_str(), kept.begun_ms),
        ("Morning check", "Look for new failures", None)
    );
    let begun_so_far = || {
        host.shared
            .store()
            .read(|tx| Ok(tx.query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get::<_, i64>(0))?))
            .unwrap()
    };
    let begin_due = |now: u64| {
        let schedules = host.schedules.clone();
        tokio::task::spawn_blocking(move || schedules.begin_due_with_power(now, false).unwrap())
    };
    let begin_due_battery = |now: u64| {
        let schedules = host.schedules.clone();
        tokio::task::spawn_blocking(move || schedules.begin_due_with_power(now, true).unwrap())
    };

    begin_due(due - 1).await.unwrap();
    assert_eq!(only(), kept, "nothing begins before its time");
    // Days late, as after the computer slept: once, and the next time is after now.
    let late = due + 3 * 24 * 60 * 60 * 1000;
    begin_due(late).await.unwrap();
    let begun = only();
    let session = begun.session.clone().expect("it began a session");
    assert!(begun.next_ms.unwrap() > late && begun.missed.is_none());
    assert_eq!(begun_so_far(), 1);

    begin_due(begun.next_ms.unwrap()).await.unwrap();
    let passed = only();
    assert_eq!((passed.missed, passed.session), (Some(Missed::StillGoing), Some(session.clone())));
    assert_eq!(begun_so_far(), 1, "the one before was still going");

    // CancelPrevious stops an unattended previous session, unless the human took it over.
    let cancel_prev = Schedule {
        id: kept.id.clone(),
        policy: SchedulePolicy { on_overlap: OnOverlap::CancelPrevious, ..SchedulePolicy::default() },
        ..daily.clone()
    };
    host.answer_on(Call::SaveSchedule { schedule: cancel_prev }, None, Screen::Own).await.unwrap();
    let next_due = only().next_ms.unwrap();
    begin_due(next_due).await.unwrap();
    let replaced = only();
    let session2 = replaced.session.clone().expect("replaced session started");
    assert_ne!(session2, session);
    assert_eq!(begun_so_far(), 2);
    let stopped_prev = host.shared.store().summary(&session).unwrap().unwrap();
    assert_eq!(stopped_prev.state, icebow_proto::SessionState::Stopped);
    assert_eq!(stopped_prev.says, "Stopped for next scheduled run.", "must not falsely say Stopped by you");

    // Once the human takes over `session2`, CancelPrevious and max_mins must NOT stop it.
    host.shared.store().mark_schedule_run_taken_over(&session2).unwrap();
    let next_due = only().next_ms.unwrap();
    begin_due(next_due).await.unwrap();
    assert_eq!(only().missed, Some(Missed::StillGoing), "human-taken-over session is never cancelled");
    assert_eq!(begun_so_far(), 2);

    // Session-end hook records history and resets fail_streak.
    let _ = host.shared.store().settle(&session2, icebow_proto::SessionState::Done, "All checks green.").unwrap();
    assert!(!host.schedules.on_session_done(&session2, "All checks green."));
    let runs_ans =
        host.answer_on(Call::ScheduleRuns { id: kept.id.clone(), limit: Some(10) }, None, Screen::Own).await.unwrap();
    let runs: Vec<RunRecord> = serde_json::from_value(runs_ans["runs"].clone()).unwrap();
    assert!(runs.iter().any(|r| r.session.as_ref() == Some(&session2) && r.outcome == RunOutcome::Attention));
    assert!(only().recent.contains(&RunOutcome::Attention));

    // SkipIfLate skips a wake past its window without starting a new session.
    let skip_late = Schedule {
        id: kept.id.clone(),
        policy: SchedulePolicy { on_miss: OnMiss::SkipIfLate { mins: 30 }, ..SchedulePolicy::default() },
        ..daily.clone()
    };
    host.answer_on(Call::SaveSchedule { schedule: skip_late }, None, Screen::Own).await.unwrap();
    let next_due = only().next_ms.unwrap();
    begin_due(next_due + 31 * 60 * 1000).await.unwrap();
    assert_eq!(only().missed, Some(Missed::Late));
    assert_eq!(begun_so_far(), 2, "missed late window did not start a session");

    // AC power toggle skips when on battery.
    let ac_only = Schedule {
        id: kept.id.clone(),
        policy: SchedulePolicy { on_ac_power: true, ..SchedulePolicy::default() },
        ..daily.clone()
    };
    host.answer_on(Call::SaveSchedule { schedule: ac_only }, None, Screen::Own).await.unwrap();
    let next_due = only().next_ms.unwrap();
    begin_due_battery(next_due).await.unwrap();
    assert_eq!(only().missed, Some(Missed::OnBattery));
    assert_eq!(begun_so_far(), 2);

    // 3 consecutive gate failures auto-pause the schedule.
    let flaky = Schedule { id: kept.id.clone(), gate: Some(Gate::Command { run: "exit 2".into() }), ..daily.clone() };
    host.answer_on(Call::SaveSchedule { schedule: flaky }, None, Screen::Own).await.unwrap();
    for strike in 1..=3 {
        let next_due = only().next_ms.unwrap();
        begin_due(next_due).await.unwrap();
        assert_eq!(only().fail_streak, strike);
    }
    assert!(only().paused && only().next_ms.is_none());
    assert_eq!(only().missed, Some(Missed::PausedAfterFailures));

    // Command gate test call returns Run/Skip/Fail verdicts.
    let check_skip = host
        .answer_on(
            Call::TestScheduleGate {
                id: None,
                projects: Vec::new(),
                branching: None,
                gate: Gate::Command { run: "exit 1".into() },
            },
            None,
            Screen::Own,
        )
        .await
        .unwrap();
    let check: icebow_proto::GateCheck = serde_json::from_value(check_skip["check"].clone()).unwrap();
    assert_eq!(check.verdict, GateVerdict::Skip);

    // One-shot schedule survives transient gate/battery skips, auto-pauses once it runs (or misses
    // SkipIfLate), and refuses past dates on save.
    let past_once = Schedule {
        text: "Too late".into(),
        when: When::Once { year: 2020, month: 1, day: 1, hour: 9, minute: 0 },
        ..Schedule::default()
    };
    assert!(host.answer_on(Call::SaveSchedule { schedule: past_once }, None, Screen::Own).await.is_err());
    let future_once = Schedule {
        text: "Run once".into(),
        when: When::Once { year: 2099, month: 6, day: 15, hour: 12, minute: 0 },
        gate: Some(Gate::Command { run: "exit 1".into() }),
        ..Schedule::default()
    };
    host.answer_on(Call::SaveSchedule { schedule: future_once }, None, Screen::Own).await.unwrap();
    let once_saved = host.settings().schedules.unwrap().into_iter().find(|s| s.text == "Run once").unwrap();
    let once_due = once_saved.next_ms.unwrap();
    begin_due(once_due).await.unwrap();
    let after_skip = host.settings().schedules.unwrap().into_iter().find(|s| s.id == once_saved.id).unwrap();
    assert!(
        !after_skip.paused && after_skip.next_ms.is_some(),
        "a transient gate skip must not permanently consume a one-shot schedule"
    );
    assert_eq!(after_skip.missed, Some(Missed::SkippedGate));

    // Once the gate passes on retry, the one-shot schedule runs and then auto-pauses.
    let once_ready = Schedule { gate: Some(Gate::Command { run: "exit 0".into() }), ..after_skip.clone() };
    host.answer_on(Call::SaveSchedule { schedule: once_ready }, None, Screen::Own).await.unwrap();
    let retry_due =
        host.settings().schedules.unwrap().into_iter().find(|s| s.id == once_saved.id).unwrap().next_ms.unwrap();
    begin_due(retry_due).await.unwrap();
    let after_run = host.settings().schedules.unwrap().into_iter().find(|s| s.id == once_saved.id).unwrap();
    assert!(after_run.paused && after_run.next_ms.is_none() && after_run.session.is_some());
    host.answer_on(Call::RemoveSchedule { id: once_saved.id }, None, Screen::Own).await.unwrap();

    let paused = Schedule { id: kept.id.clone(), paused: true, ..daily.clone() };
    host.answer_on(Call::SaveSchedule { schedule: paused }, None, Screen::Elsewhere).await.unwrap();
    assert_eq!((only().next_ms, only().missed), (None, None));
    let twice = When::Clock { days: vec![4, 1, 4], hour: Some(9), minute: 0, every_hours: None, between: None };
    let twice = Schedule { id: kept.id.clone(), when: twice, ..daily.clone() };
    host.answer_on(Call::SaveSchedule { schedule: twice }, None, Screen::Own).await.unwrap();
    assert_eq!(
        (only().when, only().session),
        (When::Clock { days: vec![1, 4], hour: Some(9), minute: 0, every_hours: None, between: None }, Some(session2)),
        "what it began stays known"
    );
    for text in ["  ".to_owned(), "long ".repeat(5_000)] {
        let refused = Schedule { text, ..daily.clone() };
        assert!(host.answer_on(Call::SaveSchedule { schedule: refused }, None, Screen::Own).await.is_err());
    }
    let bad_chosen = Schedule { chosen: vec![Chosen { id: "model".into(), value: "opus".into() }], ..daily.clone() };
    assert!(host.answer_on(Call::SaveSchedule { schedule: bad_chosen }, None, Screen::Own).await.is_err());
    host.answer_on(Call::RemoveSchedule { id: kept.id }, None, Screen::Own).await.unwrap();
    assert!(host.settings().schedules.unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_plugins_schedules_are_the_persons_to_turn_off_but_not_to_remove() {
    use icebow_proto::{KeeperState, Schedule};

    let home = std::env::temp_dir().join(format!("mf-schedules-plugin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let source = home.join("source");
    std::fs::create_dir_all(&source).unwrap();
    let manifest = json!({
        "id": "planner",
        "name": "Planner",
        "tier": "declarative",
        "inject": ["schedules"],
        "scheduled_sessions": [{ "id": "triage", "request": "Triage new issues", "time": "09:00", "worktree": "new" }],
    });
    std::fs::write(source.join("icebow-plugin.json"), manifest.to_string()).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::from_secs(5), None, Vec::new(), Vec::new(), None, terminals).unwrap();
    host.plugins.add_from_dir(&source).await.unwrap();
    let only = || host.settings().schedules.unwrap().remove(0);
    let ask = |call: Call| host.answer_on(call, None, Screen::Own);
    let kept = only();
    assert_eq!(
        kept.plugin.as_ref().map(|keeper| (keeper.name.as_str(), keeper.state)),
        Some(("Planner", KeeperState::On))
    );

    let refused = ask(Call::RemoveSchedule { id: kept.id.clone() }).await.unwrap_err();
    assert!(refused.to_string().contains("Planner manages this schedule"), "{refused:#}");
    ask(Call::SaveSchedule { schedule: Schedule { text: "Mine".into(), paused: true, ..kept.clone() } }).await.unwrap();
    assert_eq!((only().text.as_str(), only().paused), ("Triage new issues", true));
    ask(Call::SaveSchedule { schedule: kept.clone() }).await.unwrap();

    let begin_due = |now: u64| {
        let schedules = host.schedules.clone();
        tokio::task::spawn_blocking(move || schedules.begin_due_with_power(now, false).unwrap())
    };
    host.plugins.set_enabled("planner", false).await.unwrap();
    let due = only().next_ms.unwrap();
    begin_due(due).await.unwrap();
    let rested = only();
    assert_eq!(rested.plugin.as_ref().unwrap().state, KeeperState::Off);
    assert!(rested.session.is_none() && !rested.paused && rested.next_ms.unwrap() > due);
    assert!(ask(Call::BeginSchedule { id: kept.id.clone() }).await.unwrap_err().to_string().contains("Planner is off"));

    host.plugins.set_enabled("planner", true).await.unwrap();
    begin_due(rested.next_ms.unwrap()).await.unwrap();
    let begun = only();
    let session = begun.session.expect("it began, in no worktree as it has no project");
    assert!(begun.missed.is_none());

    host.plugins.remove("planner").await.unwrap();
    assert!(host.settings().schedules.unwrap().is_empty());
    assert!(host.shared.store().summary(&session).unwrap().is_some(), "what it began stays");
    host.plugins.shutdown().await;
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn scheduled_quiet_runs_and_last_summary_memory() {
    use icebow_proto::{Event, Memory, RunOutcome, RunRecord, Schedule, SchedulePolicy, SessionState, When};

    let home = std::env::temp_dir().join(format!("mf-schedules-quiet-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::from_secs(5), None, Vec::new(), Vec::new(), None, terminals).unwrap();
    let only = || host.settings().schedules.unwrap().remove(0);

    // Reporting outcome on a non-scheduled session is a harmless no-op.
    let nope = host
        .answer_on(
            Call::ReportScheduleOutcome {
                session: SessionId("not-scheduled".into()),
                quiet: true,
                summary: "nothing".into(),
            },
            None,
            Screen::Own,
        )
        .await
        .unwrap();
    assert_eq!(nope["recorded"], false);

    let quiet_sched = Schedule {
        title: "Nightly check".into(),
        text: "Run tests on changed crates.".into(),
        when: When::Clock { days: Vec::new(), hour: Some(2), minute: 0, every_hours: None, between: None },
        policy: SchedulePolicy { quiet_when_clear: true, memory: Memory::LastSummary, ..SchedulePolicy::default() },
        ..Schedule::default()
    };
    host.answer_on(Call::SaveSchedule { schedule: quiet_sched }, None, Screen::Own).await.unwrap();
    let kept = only();
    let begin_due = |now: u64| {
        let schedules = host.schedules.clone();
        tokio::task::spawn_blocking(move || schedules.begin_due_with_power(now, false).unwrap())
    };

    // Run 1: agent reports nothing -> treated as Attention (not quiet).
    begin_due(kept.next_ms.unwrap()).await.unwrap();
    let run1_session = only().session.expect("run 1 session");
    assert!(!host.schedules.on_session_done(&run1_session, "Found 1 flaky test."));
    let _ = host.shared.store().settle(&run1_session, SessionState::Done, "Found 1 flaky test.").unwrap();

    // Prompt for run 2 should include run 1's summary AND quiet-when-clear instruction.
    let next_prompt = host.schedules.build_prompt(&only(), only().next_ms.unwrap());
    assert!(
        next_prompt.contains("[Previous scheduled run")
            && next_prompt.contains("Found 1 flaky test.")
            && next_prompt.contains("schedule_status"),
        "{next_prompt}"
    );

    // Run 2: agent calls schedule_status(quiet: true, summary: "All 42 checks passed.") -> quiet archive!
    // Also verify session title comes from schedule title (never polluted by `[Previous scheduled run...]`).
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let run2_session = only().session.expect("run 2 session");
    let run2_summary = host.shared.store().summary(&run2_session).unwrap().unwrap();
    assert_eq!(run2_summary.title, "Nightly check", "LastSummary header must not pollute session title");
    let run2_sched = run2_summary.schedule.as_ref().expect("scheduled session carries structured provenance");
    assert_eq!(run2_sched.id, kept.id);
    assert_eq!(run2_sched.title, "Nightly check");
    assert_eq!(run2_sched.when, Some(kept.when.clone()));
    assert_eq!(run2_sched.plugin, None);
    let reported = host
        .answer_on(
            Call::ReportScheduleOutcome {
                session: run2_session.clone(),
                quiet: true,
                summary: "All 42 checks passed.".into(),
            },
            None,
            Screen::Own,
        )
        .await
        .unwrap();
    assert_eq!(reported["recorded"], true);
    assert!(host.schedules.on_session_done(&run2_session, "Done."), "quiet run signals pre-notification archive");
    // Atomic settle_archived emits Done with archived=true in one event so pushes.rs suppresses notification.
    let event = host.shared.store().settle_archived(&run2_session, SessionState::Done, "Done.").unwrap();
    match event {
        Some(Event::Session { session, .. }) => {
            assert_eq!(session.state, SessionState::Done);
            assert!(session.archived, "quiet event must already carry archived=true before pushes sees it");
        }
        other => panic!("expected archived Session event, got {other:?}"),
    }

    // Run 3: agent reports quiet: true, BUT human takes over -> must NOT archive quietly!
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let run3_session = only().session.expect("run 3 session");
    host.answer_on(
        Call::ReportScheduleOutcome { session: run3_session.clone(), quiet: true, summary: "Clean.".into() },
        None,
        Screen::Own,
    )
    .await
    .unwrap();
    host.shared.store().mark_schedule_run_taken_over(&run3_session).unwrap();
    assert!(!host.schedules.on_session_done(&run3_session, "Done."), "human-taken-over run must never quiet-archive");
    let _ = host.shared.store().settle(&run3_session, SessionState::Done, "Done.").unwrap();

    // Verify history rows & recent dots reflect [Attention, Quiet, Attention].
    let runs_ans =
        host.answer_on(Call::ScheduleRuns { id: kept.id.clone(), limit: Some(10) }, None, Screen::Own).await.unwrap();
    let runs: Vec<RunRecord> = serde_json::from_value(runs_ans["runs"].clone()).unwrap();
    let run2_rec = runs.iter().find(|r| r.session.as_ref() == Some(&run2_session)).unwrap();
    assert_eq!((run2_rec.outcome, run2_rec.summary.as_str()), (RunOutcome::Quiet, "All 42 checks passed."));
    let run3_rec = runs.iter().find(|r| r.session.as_ref() == Some(&run3_session)).unwrap();
    assert_eq!(run3_rec.outcome, RunOutcome::Attention);
    assert_eq!(only().recent, vec![RunOutcome::Attention, RunOutcome::Quiet, RunOutcome::Attention]);

    // Even an untitled schedule with LastSummary uses the raw request text as title, not the header.
    let untitled = Schedule { id: kept.id.clone(), title: String::new(), ..only() };
    host.answer_on(Call::SaveSchedule { schedule: untitled }, None, Screen::Own).await.unwrap();
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let run4_session = only().session.expect("run 4 session");
    let run4_title = host.shared.store().summary(&run4_session).unwrap().unwrap().title;
    assert_eq!(run4_title, "Run tests on changed crates.");

    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn scheduled_background_tasks_time_limits_stops_quota_pauses_and_restart_reconciliation() {
    use icebow_proto::{
        Missed, Paused, RunOutcome, RunRecord, Schedule, SchedulePolicy, SessionState, Task, TaskState, When,
    };

    let home = std::env::temp_dir().join(format!("mf-schedules-lifecycle-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let host =
        Host::open(&home, Duration::from_secs(5), None, Vec::new(), Vec::new(), None, Arc::new(Terminals::default()))
            .unwrap();
    let only = || host.settings().schedules.unwrap().remove(0);
    let begin_due = |now: u64| {
        let schedules = host.schedules.clone();
        tokio::task::spawn_blocking(move || schedules.begin_due_with_power(now, false).unwrap())
    };

    let sched = Schedule {
        title: "Nightly suite".into(),
        text: "Run background tests.".into(),
        when: When::Clock { days: Vec::new(), hour: Some(3), minute: 0, every_hours: None, between: None },
        policy: SchedulePolicy { quiet_when_clear: true, ..SchedulePolicy::default() },
        ..Schedule::default()
    };
    host.answer_on(Call::SaveSchedule { schedule: sched.clone() }, None, Screen::Own).await.unwrap();
    let id = only().id;

    // 1. Live background tasks keep the scheduled run open when Turn 1 finishes.
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let s1 = only().session.unwrap();
    let running_task = Task {
        id: "watch-1".into(),
        name: "cargo test".into(),
        kind: "shell".into(),
        state: TaskState::Running,
        says: "Running".into(),
        since_ms: 1,
        ended_ms: 0,
        can_stop: true,
    };
    let _ = host.shared.store().keep_tasks(&s1, std::slice::from_ref(&running_task)).unwrap();
    let _ = host.shared.store().settle(&s1, SessionState::Done, "Watching tests in background.").unwrap();
    assert!(
        !host.schedules.on_session_done(&s1, "Watching tests in background."),
        "run must stay open while live background tasks are running"
    );
    assert!(host.shared.store().schedule_run_for_session(&s1).unwrap().unwrap().ended_ms.is_none());

    // Overlap check sees `s1` (Done + live task) as still going!
    begin_due(only().next_ms.unwrap()).await.unwrap();
    assert_eq!(only().missed, Some(Missed::StillGoing));

    // Once the background task finishes, `schedule_status` still works and `on_session_done` closes quietly.
    let done_task = Task { state: TaskState::Completed, ended_ms: 2, can_stop: false, ..running_task };
    let _ = host.shared.store().keep_tasks(&s1, &[done_task]).unwrap();
    let rep = host
        .answer_on(
            Call::ReportScheduleOutcome { session: s1.clone(), quiet: true, summary: "Suite green.".into() },
            None,
            Screen::Own,
        )
        .await
        .unwrap();
    assert_eq!(rep["recorded"], true);
    assert!(host.schedules.on_session_done(&s1, "All tests passed."));

    // 2. `max_mins` stops an unattended overdue session with "Timed out after 15 minutes." (never
    //    "Stopped by you."), and spares a human-taken-over session.
    let timed_sched = Schedule {
        id: id.clone(),
        policy: SchedulePolicy { quiet_when_clear: true, max_mins: Some(15), ..SchedulePolicy::default() },
        ..sched.clone()
    };
    host.answer_on(Call::SaveSchedule { schedule: timed_sched }, None, Screen::Own).await.unwrap();
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let s2 = only().session.unwrap();
    let s2_begun = only().begun_ms.unwrap();
    host.schedules.enforce_time_limits(s2_begun + 16 * 60_000).unwrap();
    let s2_sum = host.shared.store().summary(&s2).unwrap().unwrap();
    assert_eq!(s2_sum.state, SessionState::Stopped);
    assert_eq!(s2_sum.says, "Timed out after 15 minutes.");
    assert_eq!(only().fail_streak, 1);

    begin_due(only().next_ms.unwrap()).await.unwrap();
    let s2_human = only().session.unwrap();
    let s2_human_begun = only().begun_ms.unwrap();
    host.shared.store().mark_schedule_run_taken_over(&s2_human).unwrap();
    host.schedules.enforce_time_limits(s2_human_begun + 60 * 60_000).unwrap();
    assert_eq!(
        host.shared.store().summary(&s2_human).unwrap().unwrap().state,
        SessionState::Running,
        "human-taken-over session must never be killed by max_mins"
    );
    let _ = host.shared.store().settle(&s2_human, SessionState::Done, "Finished together.").unwrap();
    let _ = host.schedules.on_session_done(&s2_human, "Finished together.");
    assert_eq!(only().fail_streak, 0);

    // 3. Quota pause keeps the run open (not a failure); 3 user stops never auto-pause the schedule.
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let s_quota = only().session.unwrap();
    let _ = host
        .shared
        .store()
        .set_paused(
            &s_quota,
            Some(&Paused {
                agent: "codex".into(),
                name: "Codex".into(),
                why: "Waiting for quota reset".into(),
                since_ms: 10,
                until_ms: 99_999,
            }),
        )
        .unwrap();
    let _ = host.shared.store().settle(&s_quota, SessionState::Stopped, "Waiting for quota reset").unwrap();
    host.schedules.on_session_stopped(&s_quota, "Waiting for quota reset");
    assert!(
        host.shared.store().schedule_run_for_session(&s_quota).unwrap().unwrap().ended_ms.is_none(),
        "quota-paused session must keep its schedule run open until it resumes and finishes"
    );
    assert_eq!(only().fail_streak, 0);
    let _ = host.shared.store().set_paused(&s_quota, None).unwrap();
    let _ = host.shared.store().force_stop(&s_quota, "Stopped by you.").unwrap();
    host.schedules.on_session_stopped(&s_quota, "Stopped by you.");

    for _ in 0..3 {
        // Clear max_mins so advancing to tomorrow's daily slot does not trip the 15m limit on a
        // fresh test run.
        let no_cap = Schedule { id: id.clone(), ..sched.clone() };
        host.answer_on(Call::SaveSchedule { schedule: no_cap }, None, Screen::Own).await.unwrap();
        let next = only().next_ms.unwrap();
        begin_due(next).await.unwrap();
        let s_user = only().session.unwrap();
        host.answer_on(Call::Stop { session: s_user.clone() }, None, Screen::Own).await.unwrap();
        host.schedules.on_session_stopped(&s_user, "Stopped by you.");
        assert_eq!(only().fail_streak, 0, "user stop must not increment fail_streak");
        assert!(!only().paused, "3 user stops must not auto-pause the schedule");
    }

    // 4. Startup reconciliation closes open `Running` rows left by an interrupted session that does
    //    not auto-resume on restart (e.g. one that was waiting on an approval card).
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let s_restart = only().session.unwrap();
    assert!(host.shared.store().schedule_run_for_session(&s_restart).unwrap().unwrap().ended_ms.is_none());
    let _rx = host
        .sessions
        .raise(
            &s_restart,
            icebow_proto::Request {
                id: "perm-1".into(),
                title: "Allow?".into(),
                what: None,
                choices: vec![icebow_proto::Choice {
                    id: "yes".into(),
                    name: "Yes".into(),
                    kind: icebow_proto::ChoiceKind::AllowOnce,
                }],
                plan: None,
                questions: Vec::new(),
                details: Vec::new(),
                errand: None,
                url: None,
            },
        )
        .unwrap();
    assert_eq!(host.shared.store().summary(&s_restart).unwrap().unwrap().state, SessionState::Waiting);
    host.plugins.shutdown().await;
    drop(host);

    let host2 =
        Host::open(&home, Duration::from_secs(5), None, Vec::new(), Vec::new(), None, Arc::new(Terminals::default()))
            .unwrap();
    let reconciled = host2.shared.store().schedule_run_for_session(&s_restart).unwrap().unwrap();
    assert!(reconciled.ended_ms.is_some(), "open run must be closed at startup after host restart");
    assert_eq!(reconciled.outcome, RunOutcome::Missed);
    let runs_ans = host2.answer_on(Call::ScheduleRuns { id, limit: Some(20) }, None, Screen::Own).await.unwrap();
    let runs: Vec<RunRecord> = serde_json::from_value(runs_ans["runs"].clone()).unwrap();
    assert!(runs.iter().all(|r| r.outcome != RunOutcome::Running));

    host2.plugins.shutdown().await;
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn scheduled_new_commits_gate_history_pruning_and_live_watcher() {
    use icebow_proto::{Gate, Missed, Project, RunOutcome, RunRecord, Schedule, SessionState, When};

    let tmp = std::env::temp_dir().join(format!("mf-schedules-git-{}", std::process::id()));
    let home = tmp.join("home");
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").current_dir(&repo).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Tester"]);
    std::fs::write(repo.join("README.md"), "v1\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "initial"]);
    let sha1 = git(&["rev-parse", "HEAD"]);

    let host =
        Host::open(&home, Duration::from_secs(5), None, Vec::new(), Vec::new(), None, Arc::new(Terminals::default()))
            .unwrap();
    host.answer_on(Call::AddProject { path: repo.to_string_lossy().into_owned() }, None, Screen::Own).await.unwrap();
    let project: Project = host.shared.store().projects().unwrap().remove(0);

    let only = || host.settings().schedules.unwrap().remove(0);
    let begin_due = |now: u64| {
        let schedules = host.schedules.clone();
        tokio::task::spawn_blocking(move || schedules.begin_due_with_power(now, false).unwrap())
    };

    let commit_sched = Schedule {
        title: "On commits".into(),
        text: "Review new commits.".into(),
        projects: vec![project.id.clone()],
        when: When::Clock { days: Vec::new(), hour: None, minute: 0, every_hours: None, between: None },
        gate: Some(Gate::NewCommits),
        ..Schedule::default()
    };
    host.answer_on(Call::SaveSchedule { schedule: commit_sched }, None, Screen::Own).await.unwrap();
    let sched_id = only().id;

    // First run sees `sha1` and starts.
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let s1 = only().session.expect("first commit run");
    assert_eq!(host.shared.store().last_schedule_commit(&sched_id).unwrap().as_deref(), Some(sha1.as_str()));
    let _ = host.shared.store().settle(&s1, SessionState::Done, "Reviewed v1.").unwrap();
    let _ = host.schedules.on_session_done(&s1, "Reviewed v1.");

    // Second tick with no new commits skips AND does not clutter `schedule_runs` history!
    begin_due(only().next_ms.unwrap()).await.unwrap();
    assert_eq!(only().missed, Some(Missed::SkippedGate));
    let runs_after_skip: Vec<RunRecord> = serde_json::from_value(
        host.answer_on(Call::ScheduleRuns { id: sched_id.clone(), limit: Some(15) }, None, Screen::Own).await.unwrap()
            ["runs"]
            .clone(),
    )
    .unwrap();
    assert_eq!(runs_after_skip.len(), 1, "routine gate skips must not flood schedule_runs history");

    // New commit `sha2` triggers the next tick!
    std::fs::write(repo.join("README.md"), "v2\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "second"]);
    let sha2 = git(&["rev-parse", "HEAD"]);
    begin_due(only().next_ms.unwrap()).await.unwrap();
    let s2 = only().session.expect("second commit run");
    assert_ne!(s2, s1);
    assert_eq!(host.shared.store().last_schedule_commit(&sched_id).unwrap().as_deref(), Some(sha2.as_str()));
    let _ = host.shared.store().settle(&s2, SessionState::Done, "Reviewed v2.").unwrap();
    let _ = host.schedules.on_session_done(&s2, "Reviewed v2.");

    // Inserting >100 finished rows prunes old rows while preserving the latest commit_sha watermark.
    for i in 0..115u64 {
        host.shared
            .store()
            .record_schedule_run(&crate::store::NewScheduleRun {
                schedule_id: &sched_id,
                session_id: None,
                begun_ms: 10_000_000 + i,
                ended_ms: Some(10_000_000 + i),
                outcome: RunOutcome::Missed,
                detail: "Missed late window",
                summary: "",
                commit_sha: "",
            })
            .unwrap();
    }
    let kept_count: i64 = host
        .shared
        .store()
        .read(|tx| {
            Ok(tx.query_row("SELECT COUNT(*) FROM schedule_runs WHERE schedule_id = ?1", [&sched_id], |r| r.get(0))?)
        })
        .unwrap();
    assert!(kept_count <= 101, "expected pruned history <= 101 rows, got {kept_count}");
    assert_eq!(
        host.shared.store().last_schedule_commit(&sched_id).unwrap().as_deref(),
        Some(sha2.as_str()),
        "pruning must never discard the last seen commit SHA"
    );

    // Live `schedules.watch()` loop fires a due schedule and closes its run on `Event::Session`.
    host.answer_on(Call::RemoveSchedule { id: sched_id }, None, Screen::Own).await.unwrap();
    let live_sched = Schedule {
        title: "Live loop".into(),
        text: "Ping from live watcher.".into(),
        when: When::Clock { days: Vec::new(), hour: None, minute: 0, every_hours: None, between: None },
        ..Schedule::default()
    };
    host.answer_on(Call::SaveSchedule { schedule: live_sched }, None, Screen::Own).await.unwrap();
    let mut forced = only();
    forced.next_ms = Some(1);
    let raw = serde_json::to_string(&forced).unwrap();
    crate::host::shared::Settings::write(&host.shared, |s| s.set(&format!("schedule/{}", forced.id), &raw)).unwrap();

    host.schedules.watch();
    let mut launched = None;
    for _ in 0..60 {
        if let Some(sid) = only().session {
            launched = Some(sid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let live_sid = launched.expect("live watch() loop launched due schedule");
    if let Some(ev) = host.shared.store().settle(&live_sid, SessionState::Done, "Live done.").unwrap() {
        host.shared.tell(crate::host::shared::Change::Shell(ev));
    }
    let mut closed = false;
    for _ in 0..60 {
        if host.shared.store().schedule_run_for_session(&live_sid).unwrap().is_some_and(|r| r.ended_ms.is_some()) {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(closed, "live watch() observer closed the run upon Event::Session Done");

    host.plugins.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A host that asks for its store while it has it stops for good, so each is stopped beside the test.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_stopped_while_its_folder_is_made_or_its_tasks_run_and_the_host_goes_on() {
    use icebow_proto::{Branching, Event, SessionState, Task, TaskState};

    let tmp = std::env::temp_dir().join(format!("icebow-host-stops-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&tmp, Duration::from_millis(50), None, Vec::new(), Vec::new(), None, terminals).unwrap();
    let begun = || {
        let taken = crate::store::Taken { agent: "Quill", choice: "quill-acp", hops: 0 };
        let begun = host.shared.store().start("Fix the tides", "Starting", &[], taken, None).unwrap();
        let Event::Session { session, .. } = begun else { panic!("a session begins") };
        session.id
    };
    let stops = |session: &SessionId| {
        let (tell, told) = std::sync::mpsc::channel();
        let (asked, here, call) =
            (Arc::clone(&host), tokio::runtime::Handle::current(), Call::Stop { session: session.clone() });
        std::thread::spawn(move || tell.send(here.block_on(asked.answer_on(call, None, Screen::Own)).map(drop)));
        told.recv_timeout(Duration::from_secs(20)).expect("the host still answers").unwrap();
        host.shared.store().summary(session).unwrap().unwrap()
    };

    let preparing = begun();
    let pending = crate::store::PendingPrepare {
        repos: Vec::new(),
        branching: Branching::Here,
        preferred_base: None,
        prompt: "Fix the tides".into(),
        files: Vec::new(),
        turn: None,
    };
    host.shared.store().set_pending_prepare(&preparing, &pending).unwrap();
    let known = stops(&preparing);
    assert_eq!(known.state, SessionState::Stopped);
    assert_eq!(known.prepare_failure.unwrap().message, "Stopped while preparing the repository.");

    let working = begun();
    let task = Task {
        id: "t1".into(),
        name: "Watch the ebb".into(),
        kind: String::new(),
        state: TaskState::Running,
        says: String::new(),
        since_ms: 1,
        ended_ms: 0,
        can_stop: true,
    };
    host.shared.store().keep_tasks(&working, &[task]).unwrap();
    let known = stops(&working);
    assert_eq!((known.state, known.tasks[0].state), (SessionState::Stopped, TaskState::Stopped));
    let _ = std::fs::remove_dir_all(tmp);
}

#[tokio::test]
async fn resolve_action_item_fills_reply_selection_file_diff_and_enforces_cuts_and_bounds() {
    use icebow_proto::{Event, Item, MAX_ACTION_PATCH_BYTES, MAX_ACTION_TEXT_BYTES, PluginActionItem};

    let tmp = std::env::temp_dir().join(format!("icebow-host-actions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let repo = tmp.join("repo");
    let outside = tmp.join("outside.txt");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(&outside, "secret outside workspace").unwrap();

    // Seed a real git repository with two commits so `diff_for_action` resolves real patches.
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&repo)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("git");
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(&["init"]);
    std::fs::write(repo.join("src/lib.rs"), "pub fn answer() -> u32 { 41 }\n").unwrap();
    std::fs::write(repo.join("big.txt"), "a".repeat(MAX_ACTION_TEXT_BYTES + 1024)).unwrap();
    std::fs::write(repo.join("huge.txt"), "before\n").unwrap();
    std::fs::write(repo.join("pic.png"), [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "initial"]);
    let before = git(&["rev-parse", "HEAD"]);

    std::fs::write(repo.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    let huge_body = format!("{}\n", "z".repeat(MAX_ACTION_PATCH_BYTES + 2048));
    std::fs::write(repo.join("huge.txt"), &huge_body).unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "update"]);
    let after = git(&["rev-parse", "HEAD"]);

    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::from_millis(50), None, Vec::new(), Vec::new(), None, terminals).unwrap();

    // Start a session attached to `repo` with two replies and a diff checkpoint.
    let sid = {
        let mut store = host.shared.store();
        let project = icebow_proto::Project {
            id: icebow_proto::ProjectId("p-act".into()),
            name: "repo".into(),
            path: repo.to_string_lossy().into_owned(),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 1,
            logo: None,
            managed: false,
        };
        let taken = crate::store::Taken { agent: "Quill", choice: "quill-acp", hops: 0 };
        let Event::Session { session, .. } =
            store.start("Inspect", "Working", std::slice::from_ref(&project), taken, None).unwrap()
        else {
            panic!("expected session");
        };
        store.append_any(&session.id, &Item::Message { text: "First reply.".into(), turn: 1 }).unwrap();
        let long_reply = "r".repeat(MAX_ACTION_TEXT_BYTES + 500);
        store.append_any(&session.id, &Item::Message { text: long_reply, turn: 2 }).unwrap();
        let kept = crate::store::Kept {
            position: 0,
            name: "repo".into(),
            path: repo.clone(),
            before: before.clone(),
            after: Some(after.clone()),
            shown: None,
            files: 2,
        };
        store.keep_before(&session.id, 1, None, &kept).unwrap();
        store
            .keep_after(
                &session.id,
                1,
                0,
                &crate::store::Left { after: after.clone(), files: 2, branch: None, head: None },
            )
            .unwrap();
        session.id
    };

    // 1. Reply: exact turn and 64 KB cut.
    let reply1 =
        host.resolve_action_item(&PluginActionItem::Reply { session: sid.clone(), turn: Some(1) }).await.unwrap();
    assert_eq!(reply1["turn"], 1);
    assert_eq!(reply1["text"], "First reply.");
    assert!(reply1.get("cut").is_none());

    let reply2 =
        host.resolve_action_item(&PluginActionItem::Reply { session: sid.clone(), turn: Some(2) }).await.unwrap();
    assert_eq!(reply2["turn"], 2);
    assert_eq!(reply2["text"].as_str().unwrap().len(), MAX_ACTION_TEXT_BYTES);
    assert_eq!(reply2["cut"], true);

    // 2. Selection: includes optional path and cuts at 64 KB; rejects empty.
    let sel = host
        .resolve_action_item(&PluginActionItem::Selection {
            session: sid.clone(),
            text: "s".repeat(MAX_ACTION_TEXT_BYTES + 100),
            path: Some("src/lib.rs".into()),
        })
        .await
        .unwrap();
    assert_eq!(sel["path"], "src/lib.rs");
    assert_eq!(sel["text"].as_str().unwrap().len(), MAX_ACTION_TEXT_BYTES);
    assert_eq!(sel["cut"], true);
    assert!(
        host.resolve_action_item(&PluginActionItem::Selection { session: sid.clone(), text: "   ".into(), path: None })
            .await
            .is_err()
    );

    // 3. File: text, 64 KB cut, binary omits text, outside workspace refused.
    let f_small = host
        .resolve_action_item(&PluginActionItem::File { session: sid.clone(), path: "src/lib.rs".into() })
        .await
        .unwrap();
    assert!(f_small["text"].as_str().unwrap().contains("42"));
    assert!(f_small.get("cut").is_none());

    let f_big = host
        .resolve_action_item(&PluginActionItem::File { session: sid.clone(), path: "big.txt".into() })
        .await
        .unwrap();
    assert_eq!(f_big["text"].as_str().unwrap().len(), MAX_ACTION_TEXT_BYTES);
    assert_eq!(f_big["cut"], true);

    let f_bin = host
        .resolve_action_item(&PluginActionItem::File { session: sid.clone(), path: "pic.png".into() })
        .await
        .unwrap();
    assert!(f_bin.get("text").is_none(), "binary/image file must omit text: {f_bin}");

    assert!(
        host.resolve_action_item(&PluginActionItem::File {
            session: sid.clone(),
            path: outside.to_string_lossy().into_owned(),
        })
        .await
        .is_err(),
        "file outside session folders must be refused"
    );

    // 4. Diff: single-file patch and 256 KB cut; unchanged file refused.
    let d_small = host
        .resolve_action_item(&PluginActionItem::Diff {
            session: sid.clone(),
            path: "src/lib.rs".into(),
            turn: Some(1),
            all_turns: false,
            project: Some(0),
        })
        .await
        .unwrap();
    let patch = d_small["patch"].as_str().unwrap();
    assert!(patch.contains("-pub fn answer() -> u32 { 41 }"), "patch: {patch}");
    assert!(patch.contains("+pub fn answer() -> u32 { 42 }"), "patch: {patch}");
    assert!(d_small.get("cut").is_none());

    let d_huge = host
        .resolve_action_item(&PluginActionItem::Diff {
            session: sid.clone(),
            path: "huge.txt".into(),
            turn: Some(1),
            all_turns: false,
            project: Some(0),
        })
        .await
        .unwrap();
    assert!(d_huge["patch"].as_str().unwrap().len() <= MAX_ACTION_PATCH_BYTES);
    assert_eq!(d_huge["cut"], true);

    assert!(
        host.resolve_action_item(&PluginActionItem::Diff {
            session: sid.clone(),
            path: "big.txt".into(),
            turn: Some(1),
            all_turns: false,
            project: Some(0),
        })
        .await
        .is_err()
    );

    // 5. End-to-end Call::PluginAction and Call::PluginCommand via declarative plugin.
    let plugin_src = tmp.join("decl-plugin");
    std::fs::create_dir_all(&plugin_src).unwrap();
    std::fs::write(
        plugin_src.join("icebow-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "id": "decl-host-test",
            "name": "Declarative Host Test",
            "version": "0.1.0",
            "description": "Tests Call::PluginAction and Call::PluginCommand end to end.",
            "tier": "declarative",
            "actions": [
                { "id": "explain", "label": "Explain", "on": ["file"], "template": "Explain {{path}}:\n{{input}}" }
            ],
            "commands": [
                { "name": "draft-note", "description": "Draft a note", "gives": "draft", "template": "Note: {{args}}" }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    host.answer_on(Call::AddPlugin { path: plugin_src.to_string_lossy().into_owned() }, None, Screen::Own)
        .await
        .unwrap();
    let act_res = host
        .answer_on(
            Call::PluginAction {
                plugin: "decl-host-test".into(),
                action: "explain".into(),
                item: PluginActionItem::File { session: sid.clone(), path: "src/lib.rs".into() },
            },
            None,
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert!(act_res["draft"].as_str().unwrap().contains("pub fn answer() -> u32 { 42 }"), "{act_res}");

    let cmd_res = host
        .answer_on(
            Call::PluginCommand {
                plugin: Some("decl-host-test".into()),
                command: "draft-note".into(),
                args: "ship it".into(),
                session: Some(sid.clone()),
            },
            None,
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(cmd_res["draft"], "Note: ship it");

    host.plugins.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn plugin_actions_and_draft_spells_run_declaratively_and_via_subprocess_with_32kb_cut() {
    use icebow_proto::{
        CanvasScope, MAX_PLUGIN_DRAFT_BYTES, PluginActionAnswer, PluginActionTarget, PluginCommandGives,
    };

    plugins::allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-host-plugin-act-run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::from_millis(50), None, Vec::new(), Vec::new(), None, terminals).unwrap();
    let sid = SessionId("w-act-run".into());

    // 1. Declarative plugin: zero process, 32 KB draft cut, undeclared target refused, prompt fallback.
    let decl_src = tmp.join("decl");
    std::fs::create_dir_all(&decl_src).unwrap();
    std::fs::write(decl_src.join("prompt.md"), "Please explain:\n\n{{input}}\n").unwrap();
    std::fs::write(
        decl_src.join("icebow-plugin.json"),
        r#"{
          "id": "decl-drafts",
          "name": "Declarative Drafts",
          "tier": "declarative",
          "commands": [
            { "name": "standup", "description": "Draft standup", "gives": "draft", "template": "Standup for {{args}}" }
          ],
          "actions": [
            { "id": "explain", "label": "Explain", "on": ["selection", "diff"], "prompt": "prompt.md" }
          ]
        }"#,
    )
    .unwrap();
    let summary = host.plugins.add_from_dir(&decl_src).await.unwrap();
    assert_eq!(summary.actions.len(), 1);
    assert_eq!(summary.commands[0].gives, PluginCommandGives::Draft);

    let huge = "x".repeat(MAX_PLUGIN_DRAFT_BYTES + 2048);
    let ans = host
        .plugins
        .run_action(
            "decl-drafts",
            "explain",
            PluginActionTarget::Selection,
            json!({ "session": sid.0, "text": huge }),
            Some(&sid),
        )
        .await
        .unwrap();
    let draft = ans.draft.expect("declarative action returns draft");
    assert!(draft.starts_with("Please explain:\n\n"));
    assert_eq!(draft.len(), MAX_PLUGIN_DRAFT_BYTES);
    assert!(
        host.plugins.run_action("decl-drafts", "explain", PluginActionTarget::Pull, json!({}), None).await.is_err(),
        "action must reject undeclared target"
    );

    let cmd_ans = host.plugins.run_command(None, "standup", "Friday", Some(&sid)).await.unwrap();
    assert_eq!(cmd_ans.draft.as_deref(), Some("Standup for Friday"));
    assert_eq!(cmd_ans.prompt, None);
    let fallback = host.plugins.expand_leading_spell(&sid, "/standup Friday".into()).await;
    assert_eq!(fallback, "Standup for Friday");

    // 2. Subprocess plugin: all five action answers + own-canvas check + `plugin.command` draft fallback.
    let sub_src = tmp.join("sub");
    std::fs::create_dir_all(&sub_src).unwrap();
    std::fs::write(sub_src.join("panel.html"), "<h1>Own Canvas</h1>").unwrap();
    std::fs::write(
        sub_src.join("server.mjs"),
        r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  const reply = (result) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result }) + '\n');
  const fail = (message) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, error: { code: -32000, message } }) + '\n');
  if (msg.method === 'plugin.initialize') return reply({ ready: true });
  if (msg.method === 'plugin.shutdown') return reply({ ok: true });
  if (msg.method === 'plugin.action') {
    const { action, on, item } = msg.params;
    if (action === 'ok-act') return reply({});
    if (action === 'say-act') return reply({ say: `Seen ${on}: ${item.text || item.path || item.number}` });
    if (action === 'draft-act') return reply({ draft: 'D'.repeat(40000) });
    if (action === 'canvas-act') return reply({ open_canvas: 'panel' });
    if (action === 'bad-canvas') return reply({ open_canvas: 'other-plugins-canvas' });
    if (action === 'err-act') return fail('Something failed');
  }
  if (msg.method === 'plugin.command') {
    const { command, args } = msg.params;
    if (command === 'draft-it') return setTimeout(() => reply({ draft: `Drafted (${args})` }), args === 'slowly' ? 2600 : 0);
  }
  fail(`unknown ${msg.method}`);
});
"#,
    )
    .unwrap();
    std::fs::write(
        sub_src.join("icebow-plugin.json"),
        r#"{
          "id": "act-sub",
          "name": "Action Subprocess",
          "tier": "subprocess",
          "runtime": { "command": ["node", "server.mjs"] },
          "inject": ["canvas"],
          "canvases": [{ "id": "panel", "title": "Panel", "file": "panel.html" }],
          "commands": [
            { "name": "draft-it", "description": "Draft a message", "gives": "draft" }
          ],
          "actions": [
            { "id": "ok-act", "label": "Tick", "on": ["reply"] },
            { "id": "say-act", "label": "Say", "on": ["reply", "selection", "file", "diff", "pull"] },
            { "id": "draft-act", "label": "Draft", "on": ["reply"] },
            { "id": "canvas-act", "label": "Open Panel", "on": ["reply"] },
            { "id": "bad-canvas", "label": "Bad Canvas", "on": ["reply"] },
            { "id": "err-act", "label": "Error", "on": ["reply"] }
          ]
        }"#,
    )
    .unwrap();
    let _ = host.plugins.add_from_dir(&sub_src).await.unwrap();

    let ok_ans = host
        .plugins
        .run_action(
            "act-sub",
            "ok-act",
            PluginActionTarget::Reply,
            json!({ "session": sid.0, "turn": 1, "text": "hi" }),
            Some(&sid),
        )
        .await
        .unwrap();
    assert_eq!(ok_ans, PluginActionAnswer::default());

    let say_ans = host
        .plugins
        .run_action(
            "act-sub",
            "say-act",
            PluginActionTarget::Selection,
            json!({ "session": sid.0, "text": "sel" }),
            Some(&sid),
        )
        .await
        .unwrap();
    assert_eq!(say_ans.say.as_deref(), Some("Seen selection: sel"));

    let draft_ans = host
        .plugins
        .run_action(
            "act-sub",
            "draft-act",
            PluginActionTarget::Reply,
            json!({ "session": sid.0, "turn": 1, "text": "hi" }),
            Some(&sid),
        )
        .await
        .unwrap();
    assert_eq!(draft_ans.draft.as_deref().map(str::len), Some(MAX_PLUGIN_DRAFT_BYTES));

    let canvas_ans = host
        .plugins
        .run_action(
            "act-sub",
            "canvas-act",
            PluginActionTarget::Reply,
            json!({ "session": sid.0, "turn": 1, "text": "hi" }),
            Some(&sid),
        )
        .await
        .unwrap();
    assert_eq!(canvas_ans.open_canvas.as_deref(), Some("panel"));
    assert_eq!(canvas_ans.open_canvas_scope, Some(CanvasScope::Host));
    // It opens again after the person closed it.
    let close = || {
        let panel = Call::CanvasClose { session: None, producer: "act-sub".into(), id: "panel".into() };
        host.answer_on(panel, None, Screen::Elsewhere)
    };
    assert_eq!(close().await.unwrap()["removed"], true);
    host.plugins
        .run_action("act-sub", "canvas-act", PluginActionTarget::Reply, json!({ "session": sid.0 }), Some(&sid))
        .await
        .unwrap();
    assert_eq!(close().await.unwrap()["removed"], true);
    assert!(
        host.plugins
            .run_action(
                "act-sub",
                "bad-canvas",
                PluginActionTarget::Reply,
                json!({ "session": sid.0, "turn": 1, "text": "hi" }),
                Some(&sid)
            )
            .await
            .is_err(),
        "opening another plugin's or undeclared canvas must be refused"
    );

    let err = host
        .plugins
        .run_action(
            "act-sub",
            "err-act",
            PluginActionTarget::Reply,
            json!({ "session": sid.0, "turn": 1, "text": "hi" }),
            Some(&sid),
        )
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("Something failed"), "{err:#}");

    let sub_cmd = host.plugins.run_command(Some("act-sub"), "draft-it", "release notes", Some(&sid)).await.unwrap();
    assert_eq!(sub_cmd.draft.as_deref(), Some("Drafted (release notes)"));
    let expanded = host.plugins.expand_leading_spell(&sid, "/draft-it release notes".into()).await;
    assert_eq!(expanded, "Drafted (release notes)");
    // Sent from where there is no message box to fill, a draft still has the time it has there.
    let slow = host.plugins.prepare_turn_prompt(&sid, 1, "/draft-it slowly".into(), &[], None).await;
    assert_eq!(slow, "Drafted (slowly)");

    host.plugins.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
