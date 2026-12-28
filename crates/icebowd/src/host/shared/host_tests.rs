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
    use icebow_proto::{Missed, Schedule, Times};

    let home = std::env::temp_dir().join(format!("mf-schedules-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let terminals = Arc::new(Terminals::default());
    let host = Host::open(&home, Duration::from_secs(5), None, Vec::new(), Vec::new(), None, terminals).unwrap();
    let only = || host.settings().schedules.unwrap().remove(0);
    let daily = Schedule {
        text: " Look for new failures ".into(),
        times: Times { hour: Some(9), ..Times::default() },
        ..Schedule::default()
    };
    host.answer_on(Call::SaveSchedule { schedule: daily.clone() }, None, Screen::Own).await.unwrap();
    let kept = only();
    let due = kept.next_ms.expect("it has a next time");
    assert_eq!((kept.text.as_str(), kept.begun_ms), ("Look for new failures", None));
    let begun_so_far = || {
        host.shared
            .store()
            .read(|tx| Ok(tx.query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get::<_, i64>(0))?))
            .unwrap()
    };
    let begin_due = |now: u64| {
        let schedules = host.schedules.clone();
        tokio::task::spawn_blocking(move || schedules.begin_due(now).unwrap())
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

    let paused = Schedule { id: kept.id.clone(), paused: true, ..daily.clone() };
    host.answer_on(Call::SaveSchedule { schedule: paused }, None, Screen::Elsewhere).await.unwrap();
    assert_eq!((only().next_ms, only().missed), (None, None));
    let twice = Times { days: vec![4, 1, 4], ..daily.times.clone() };
    let twice = Schedule { id: kept.id.clone(), times: twice, ..daily.clone() };
    host.answer_on(Call::SaveSchedule { schedule: twice }, None, Screen::Own).await.unwrap();
    assert_eq!((only().times.days, only().session), (vec![1, 4], Some(session)), "what it began stays known");
    for text in ["  ".to_owned(), "long ".repeat(5_000)] {
        let refused = Schedule { text, ..daily.clone() };
        assert!(host.answer_on(Call::SaveSchedule { schedule: refused }, None, Screen::Own).await.is_err());
    }
    host.answer_on(Call::RemoveSchedule { id: kept.id }, None, Screen::Own).await.unwrap();
    assert!(host.settings().schedules.unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&home);
}
