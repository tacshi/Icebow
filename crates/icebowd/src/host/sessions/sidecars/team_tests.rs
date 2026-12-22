use super::*;
use crate::store::Taken;

#[tokio::test]
async fn team_board_deadlock_safety_peer_auth_ordered_sync_limits_and_attribution() {
    crate::host::plugins::allow_unsandboxed_plugins_on_unsupported_os();
    let tmp = std::env::temp_dir().join(format!("icebow-team-sec-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let peer_a_host = HostId("a".repeat(64));
    let peer_a_folder = icebow_link::other(&tmp, &peer_a_host);
    let peer_a_dev =
        icebow_link::pair_with(&peer_a_folder, &peer_a_host, &["127.0.0.1:4441".into()], "ROCKYPC").unwrap();
    icebow_link::keep_screen(&peer_a_folder, &peer_a_dev);

    let peer_b_host = HostId("b".repeat(64));
    let peer_b_folder = icebow_link::other(&tmp, &peer_b_host);
    let peer_b_dev =
        icebow_link::pair_with(&peer_b_folder, &peer_b_host, &["127.0.0.1:4442".into()], "OTHERPC").unwrap();
    icebow_link::keep_screen(&peer_b_folder, &peer_b_dev);

    let terminals = Arc::new(crate::machine::terminals::Terminals::default());
    let host = crate::host::Host::open(&tmp, Duration::from_millis(50), None, Vec::new(), Vec::new(), None, terminals)
        .unwrap();

    // 1. Start a root session and a local child session; register child in the team.
    let Event::Session { session: root_s, .. } = host
        .shared
        .store()
        .start("Ship search", "Working", &[], Taken { agent: "Antigravity", choice: "agy", hops: 0 }, None)
        .unwrap()
    else {
        panic!("expected root session");
    };
    let root_id = root_s.id.clone();

    let Event::Session { session: child_s, .. } = host
        .shared
        .store()
        .start("Audit index", "Working", &[], Taken { agent: "Codex", choice: "codex", hops: 1 }, None)
        .unwrap()
    else {
        panic!("expected child session");
    };
    let child_id = child_s.id.clone();

    host.register_team_child(
        &root_id,
        &HostId(THIS_COMPUTER.into()),
        &child_id,
        "here",
        "Audit index",
        "codex",
        "Codex",
        None,
        None,
        None,
    );

    // Deadlock test: holding `self.store()` across `self.tell()` for a team child must NEVER hang.
    if let Some(ev) = host.sessions.store().prefer(&child_id, "model", Some("sonnet")).unwrap() {
        host.sessions.tell(Change::Shell(ev));
    }
    host.sessions.keep_tasks(&child_id, &[]).unwrap();

    // `latest_answer_for_turn` must strictly match `completed_turn`, never re-posting an older answer.
    host.shared.store().append_any(&child_id, &Item::Message { text: "Turn 1 answer".into(), turn: 1 }).unwrap();
    assert_eq!(host.sessions.latest_answer_for_turn(&child_id, 1).as_deref(), Some("Turn 1 answer"));
    assert_eq!(host.sessions.latest_answer_for_turn(&child_id, 2), None);

    // 2. Register a remote child owned by `peer_a_host` (`ROCKYPC`).
    let remote_id = SessionId("w-gpu1".into());
    host.register_team_child(
        &root_id,
        &peer_a_host,
        &remote_id,
        "ROCKYPC",
        "Benchmark CUDA",
        "claude-agent-acp",
        "Claude Code",
        Some("Sonnet"),
        Some("High"),
        Some("w-gpu1"),
    );

    // Live limit check respects Settings (`team_max_live`) both locally and across computers via `TeamRead`.
    host.answer_on(Call::Set { key: "team_max_live".into(), value: "2".into() }, None, Screen::Own).await.unwrap();
    let limit_err = host.check_team_live_limit(&root_id).unwrap_err();
    assert!(limit_err.to_string().contains("Team live session limit reached (2/2)"), "{limit_err:#}");
    let read_val = host
        .answer_on(
            Call::TeamRead { session: root_id.clone(), since_post: Some(u64::MAX) },
            Some(&peer_a_dev),
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(read_val["live_count"], 2);
    assert_eq!(read_val["max_live"], 2);
    let remote_limit_err = Sessions::enforce_remote_team_live_limit(&read_val, 8).unwrap_err();
    assert!(remote_limit_err.to_string().contains("Team live session limit reached (2/2)"), "{remote_limit_err:#}");
    host.answer_on(Call::Set { key: "team_max_live".into(), value: "8".into() }, None, Screen::Own).await.unwrap();

    // Peer auth on `BoardPost`:
    // - Local/unauthenticated `author_session` is rejected.
    assert!(
        host.answer_on(
            Call::BoardPost {
                session: root_id.clone(),
                body: "spoof".into(),
                from_user: false,
                author_session: Some(remote_id.clone()),
            },
            None,
            Screen::Elsewhere,
        )
        .await
        .is_err()
    );
    // - Wrong paired computer (`peer_b`) cannot post as `peer_a`'s member.
    assert!(
        host.answer_on(
            Call::BoardPost {
                session: root_id.clone(),
                body: "spoof from peer B".into(),
                from_user: false,
                author_session: Some(remote_id.clone()),
            },
            Some(&peer_b_dev),
            Screen::Elsewhere,
        )
        .await
        .is_err()
    );
    // - Headless peer daemon RPC (`ui_client = false`) cannot post as `user`.
    assert!(
        host.answer_on(
            Call::BoardPost {
                session: root_id.clone(),
                body: "spoof user".into(),
                from_user: true,
                author_session: None
            },
            Some(&peer_a_dev),
            Screen::Elsewhere,
        )
        .await
        .is_err()
    );
    // - Local agent subprocess (`agent_peer = true`) cannot post as `user`.
    assert!(
        host.answer_team_on(
            Call::BoardPost {
                session: root_id.clone(),
                body: "agent spoof user".into(),
                from_user: true,
                author_session: None
            },
            None,
            Screen::Own,
            true,
            false,
        )
        .await
        .is_err()
    );
    // - Subscribed desktop UI on paired computer `ROCKYPC` (`ui_client = true`) CAN post as `user`!
    let ui_post = host
        .answer_team_on(
            Call::BoardPost {
                session: root_id.clone(),
                body: "Reply from ROCKYPC desktop app".into(),
                from_user: true,
                author_session: None,
            },
            Some(&peer_a_dev),
            Screen::Elsewhere,
            false,
            true,
        )
        .await
        .unwrap();
    assert_eq!(ui_post["post"]["author"], "user");

    // - Owning peer (`peer_a`) CAN post as its remote member.
    let peer_post = host
        .answer_on(
            Call::BoardPost {
                session: root_id.clone(),
                body: "Benchmark complete: 9.4 GB/s".into(),
                from_user: false,
                author_session: Some(remote_id.clone()),
            },
            Some(&peer_a_dev),
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(peer_post["post"]["author"], remote_id.0);

    // 3. Ordered `TeamRemoteSync` rejects wrong peer and rejects older `sync_seq`.
    let ignored_peer = host
        .answer_on(
            Call::TeamRemoteSync {
                root: root_id.clone(),
                member_session: remote_id.clone(),
                parent_session: Some(root_id.clone()),
                sync_seq: 100,
                title: "Spoof".into(),
                state: TeamMemberState::Failed,
                activity: "Spoof".into(),
                branch: None,
                agent_id: None,
                agent_name: None,
                model: None,
                effort: None,
                tasks: Vec::new(),
                request_title: None,
                turn_since_ms: None,
                completed_summary: None,
                report: true,
                reset_wakes: false,
            },
            Some(&peer_b_dev),
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(ignored_peer["ignored"], true);

    let accepted = host
        .answer_on(
            Call::TeamRemoteSync {
                root: root_id.clone(),
                member_session: remote_id.clone(),
                parent_session: Some(root_id.clone()),
                sync_seq: 50,
                title: "Benchmark CUDA".into(),
                state: TeamMemberState::Waiting,
                activity: "Done".into(),
                branch: None,
                agent_id: None,
                agent_name: None,
                model: None,
                effort: None,
                tasks: Vec::new(),
                request_title: None,
                turn_since_ms: None,
                completed_summary: None,
                report: true,
                reset_wakes: false,
            },
            Some(&peer_a_dev),
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(accepted["ok"], true);

    let stale = host
        .answer_on(
            Call::TeamRemoteSync {
                root: root_id.clone(),
                member_session: remote_id.clone(),
                parent_session: Some(root_id.clone()),
                sync_seq: 49,
                title: "Benchmark CUDA".into(),
                state: TeamMemberState::Working,
                activity: "Late working".into(),
                branch: None,
                agent_id: None,
                agent_name: None,
                model: None,
                effort: None,
                tasks: Vec::new(),
                request_title: None,
                turn_since_ms: None,
                completed_summary: None,
                report: true,
                reset_wakes: false,
            },
            Some(&peer_a_dev),
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(stale["ignored"], true);
    let snap = host.sessions.team_snapshot_for(&root_id).unwrap().unwrap();
    let rem = snap.members.iter().find(|m| m.session == remote_id).unwrap();
    assert_eq!(rem.state, TeamMemberState::Waiting);

    // 4. Configurable `team_max_wakes` cap + `ResetAutoWakes` + `Item::Said.from` attribution!
    host.answer_on(Call::Set { key: "team_max_wakes".into(), value: "2".into() }, None, Screen::Own).await.unwrap();
    for _ in 0..2 {
        let _ = host
            .answer_on(
                Call::BoardPost {
                    session: root_id.clone(),
                    body: "progress".into(),
                    from_user: false,
                    author_session: None,
                },
                None,
                Screen::Elsewhere,
            )
            .await
            .unwrap();
    }
    let capped = host
        .answer_on(
            Call::BoardPost {
                session: root_id.clone(),
                body: format!("@{} wake me", remote_id.0),
                from_user: false,
                author_session: None,
            },
            None,
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(capped["wake_capped"], true);

    host.shared.store().settle(&child_id, SessionState::Done, "Done").unwrap();
    // Resetting wakes via a child session (or remote `reset_wakes: true`) lifts the pause on the root team!
    let _ = host
        .answer_on(
            Call::TeamRemoteSync {
                root: root_id.clone(),
                member_session: remote_id.clone(),
                parent_session: Some(root_id.clone()),
                sync_seq: 51,
                title: "Benchmark CUDA".into(),
                state: TeamMemberState::Working,
                activity: "Resumed by user".into(),
                branch: None,
                agent_id: None,
                agent_name: None,
                model: None,
                effort: None,
                tasks: Vec::new(),
                request_title: None,
                turn_since_ms: None,
                completed_summary: None,
                report: true,
                reset_wakes: true,
            },
            Some(&peer_a_dev),
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    let resumed = host
        .answer_on(
            Call::BoardPost {
                session: root_id.clone(),
                body: format!("@{} please review", child_id.0),
                from_user: false,
                author_session: None,
            },
            None,
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(resumed["wake_capped"], false);

    let child_items = host.shared.store().conversation(&child_id).unwrap();
    let board_saids: Vec<_> = child_items
        .into_iter()
        .filter_map(|t| match t.item {
            Item::Said { text, from, .. } if text.contains("please review") => Some(from),
            _ => None,
        })
        .collect();
    assert_eq!(board_saids.len(), 1, "board wake must record Item::Said strictly once");
    assert!(
        board_saids[0].as_deref().is_some_and(|s| s.starts_with("Team Board (")),
        "board wake must carry sender attribution, got {:?}",
        board_saids[0]
    );

    // 5. `TeamRegisterRemote` validates `parent_session` ownership and records the member's actual
    //    computer (`peer_b_host` 3rd computer, or `THIS_COMPUTER` back on the root computer)!
    // - `peer_b` cannot register a child under `peer_a`'s `remote_id`.
    assert!(
        host.answer_on(
            Call::TeamRegisterRemote {
                root: root_id.clone(),
                member_session: SessionId("w-spoof-gc".into()),
                parent_session: remote_id.clone(),
                member_host: None,
                title: "Spoof".into(),
                computer: "OTHERPC".into(),
                agent_id: "codex".into(),
                agent_name: "Codex".into(),
                model: None,
                effort: None,
                branch: None,
            },
            Some(&peer_b_dev),
            Screen::Elsewhere,
        )
        .await
        .is_err()
    );

    // - `peer_a` starts a grandchild on 3rd computer `peer_b_host` (`OTHERPC`): root records `peer_b_host`
    //   as owner so `peer_b` can sync status and `peer_a` cannot spoof `peer_b`'s member!
    let third_id = SessionId("w-third1".into());
    host.answer_on(
        Call::TeamRegisterRemote {
            root: root_id.clone(),
            member_session: third_id.clone(),
            parent_session: remote_id.clone(),
            member_host: Some(peer_b_host.clone()),
            title: "Verify on OTHERPC".into(),
            computer: "OTHERPC".into(),
            agent_id: "codex".into(),
            agent_name: "Codex".into(),
            model: None,
            effort: None,
            branch: None,
        },
        Some(&peer_a_dev),
        Screen::Elsewhere,
    )
    .await
    .unwrap();
    let sync_from_third = host
        .answer_on(
            Call::TeamRemoteSync {
                root: root_id.clone(),
                member_session: third_id.clone(),
                parent_session: Some(remote_id.clone()),
                sync_seq: 1,
                title: "Verify on OTHERPC".into(),
                state: TeamMemberState::Waiting,
                activity: "Verified".into(),
                branch: None,
                agent_id: None,
                agent_name: None,
                model: None,
                effort: None,
                tasks: Vec::new(),
                request_title: None,
                turn_since_ms: None,
                completed_summary: None,
                report: true,
                reset_wakes: false,
            },
            Some(&peer_b_dev),
            Screen::Elsewhere,
        )
        .await
        .unwrap();
    assert_eq!(sync_from_third["ok"], true);
    let snap = host.sessions.team_snapshot_for(&root_id).unwrap().unwrap();
    let third_member = snap.members.iter().find(|m| m.session == third_id).unwrap();
    assert_eq!(third_member.host, Some(peer_b_host));
    assert_eq!(third_member.state, TeamMemberState::Waiting);

    // - `peer_a` starts a grandchild BACK on the root computer (`THIS_COMPUTER`): root registers it locally!
    let Event::Session { session: back_local_s, .. } = host
        .shared
        .store()
        .start("Local callback", "Done", &[], Taken { agent: "Codex", choice: "codex", hops: 2 }, None)
        .unwrap()
    else {
        panic!("expected back_local session");
    };
    let back_local_id = back_local_s.id.clone();
    host.answer_on(
        Call::TeamRegisterRemote {
            root: root_id.clone(),
            member_session: back_local_id.clone(),
            parent_session: remote_id.clone(),
            member_host: Some(HostId(THIS_COMPUTER.into())),
            title: "Local callback".into(),
            computer: "here".into(),
            agent_id: "codex".into(),
            agent_name: "Codex".into(),
            model: None,
            effort: None,
            branch: None,
        },
        Some(&peer_a_dev),
        Screen::Elsewhere,
    )
    .await
    .unwrap();
    let snap = host.sessions.team_snapshot_for(&root_id).unwrap().unwrap();
    let back_member = snap.members.iter().find(|m| m.session == back_local_id).unwrap();
    assert_eq!(back_member.host, None, "session started back on root computer must register as local");

    // 6. `reconcile_team_after_lag` posts any missed automatic turn report when a child finished
    //    during a `RecvError::Lagged` window (direct `store().settle` bypasses `tell()` to simulate
    //    a dropped broadcast event)!
    let Event::Session { session: lag_child_s, .. } = host
        .shared
        .store()
        .start("Lag child", "Running", &[], Taken { agent: "Codex", choice: "codex", hops: 1 }, None)
        .unwrap()
    else {
        panic!("expected lag_child session");
    };
    let lag_child_id = lag_child_s.id.clone();
    host.register_team_child(
        &root_id,
        &HostId(THIS_COMPUTER.into()),
        &lag_child_id,
        "here",
        "Lag child",
        "codex",
        "Codex",
        None,
        None,
        None,
    );
    let turn_no = host.shared.store().turn(&lag_child_id).unwrap();
    host.shared
        .store()
        .append_any(&lag_child_id, &Item::Message { text: "Lag recovery turn answer".into(), turn: turn_no })
        .unwrap();
    host.shared.store().settle(&lag_child_id, SessionState::Done, "Finished").unwrap();
    let weak_sessions = Arc::downgrade(&host.sessions);
    let mut lag_queues = HashMap::new();
    host.sessions.reconcile_team_after_lag(&weak_sessions, &mut lag_queues);
    tokio::time::sleep(Duration::from_millis(60)).await;
    let snap_after_lag = host.sessions.team_snapshot_for(&root_id).unwrap().unwrap();
    assert!(
        snap_after_lag.posts.iter().any(|p| p.author == lag_child_id.0 && p.body.contains("Lag recovery turn answer")),
        "reconcile_team_after_lag must post missed turn completion report, posts: {:?}",
        snap_after_lag.posts
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
