use icebow_proto::{TeamTask, TeamTaskEdit, TeamTaskStatus};

use super::*;
use crate::{host::shared::Screen, store::Taken};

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
        None,
    );

    // Live limit check respects Settings (`team_max_live`) both locally and across computers via `TeamRead`.
    host.answer_on(Call::Set { key: "team_max_live".into(), value: "2".into() }, None, Screen::Own).await.unwrap();
    let limit_err = host.check_team_live_limit(&root_id).unwrap_err();
    assert!(limit_err.to_string().contains("Team live session limit reached (2/2)"), "{limit_err:#}");
    let read_val = host
        .answer_on(
            Call::TeamRead { session: root_id.clone(), since_post: NO_POSTS },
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
                completed: None,
                completed_summary: None,
                told: false,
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
                completed: None,
                completed_summary: None,
                told: false,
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
                completed: None,
                completed_summary: None,
                told: false,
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
    //    Notes that wake nobody take nothing from the wakes.
    host.answer_on(Call::Set { key: "team_max_wakes".into(), value: "2".into() }, None, Screen::Own).await.unwrap();
    for _ in 0..5 {
        host.answer_on(post_by(&root_id, "progress"), None, Screen::Elsewhere).await.unwrap();
    }
    for _ in 0..2 {
        host.shared.store().team_mutate(TeamOp::CountWake(&root_id)).unwrap();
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
                completed: None,
                completed_summary: None,
                told: false,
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
                task: None,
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
            task: None,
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
                completed: None,
                completed_summary: None,
                told: false,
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
            task: None,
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

#[tokio::test]
async fn a_wake_that_woke_nobody_is_not_counted() {
    let (home, host, parent, child) = parent_and_child("uncounted");
    host.answer_on(Call::Set { key: "team_max_wakes".into(), value: "2".into() }, None, Screen::Own).await.unwrap();
    // The child has a turn going that takes no messages.
    for _ in 0..4 {
        let wake = post_by(&parent, &format!("@{} are you there?", child.0));
        let failed = host.answer_on(wake, None, Screen::Own).await.unwrap();
        assert_eq!((&failed["woken"], &failed["wake_capped"]), (&json!([]), &json!(false)));
    }
    assert!(!host.sessions.team_snapshot_for(&parent).unwrap().unwrap().wakes_paused);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_note_that_comes_while_the_parent_is_given_the_result_stays_unread() {
    let (home, host, parent, child) = parent_and_child("meanwhile");
    ends(&host, &parent, SessionState::Done, "Waiting for the child");
    let errand = host.sessions.awaits(&parent, None);
    errand.answers_in(&child, 1);
    answers(&host, &child, "It works.");
    ends(&host, &child, SessionState::Done, "It works.");
    // The report is logged, and waits for the errand to give the parent its answer.
    board_told(&host, &parent, 0).await;
    assert_eq!(logged(&host, &parent), ["Finished:\nIt works."]);
    // Another wake brings the report meanwhile, and then somebody leaves a note.
    host.answer_on(post_by(&child, "@parent have a look"), None, Screen::Own).await.unwrap();
    assert_eq!(board_told(&host, &parent, 1).await.len(), 1);
    let note = host.sessions.post_to_board(&parent, "w-far2", "Far", "The tests are slow.").unwrap();
    errand.ended(Some("It works."));
    errand.given();
    assert_eq!(board_told(&host, &parent, 1).await.len(), 1, "a note wakes nobody");
    let unread = TeamOp::TakeUnread { root: &parent, member_session: &parent };
    let TeamMut::Unread { posts, .. } = host.shared.store().team_mutate(unread).unwrap() else {
        panic!("expected Unread")
    };
    assert_eq!(posts.iter().map(|post| post.seq).collect::<Vec<_>>(), [note.seq]);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_turn_reported_twice_by_another_computer_is_logged_once() {
    let (home, host, parent, _) = parent_and_child("twice");
    let peer = HostId("a".repeat(64));
    let folder = icebow_link::other(&home, &peer);
    let device = icebow_link::pair_with(&folder, &peer, &["127.0.0.1:4443".into()], "ROCKYPC").unwrap();
    icebow_link::keep_screen(&folder, &device);
    let member = SessionId("w-far1".into());
    host.register_team_child(&parent, &peer, &member, "ROCKYPC", "Far", "codex", "Codex", None, None, None, None);
    for sync_seq in 1..=2 {
        let sync = Call::TeamRemoteSync {
            root: parent.clone(),
            member_session: member.clone(),
            parent_session: Some(parent.clone()),
            sync_seq,
            title: "Far".into(),
            state: TeamMemberState::Waiting,
            activity: "Done".into(),
            branch: None,
            agent_id: None,
            agent_name: None,
            model: None,
            effort: None,
            tasks: Vec::new(),
            request_title: None,
            completed: Some(TurnReport { session: member.clone(), turn: 1, failed: false }),
            completed_summary: Some("Measured.".into()),
            told: false,
            report: true,
            reset_wakes: false,
        };
        let answer = host.answer_on(sync, Some(&device), Screen::Elsewhere).await.unwrap();
        assert_eq!(answer["ok"], true);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(logged(&host, &parent), ["Finished:\nMeasured."]);
    let _ = std::fs::remove_dir_all(&home);
}

fn post_by(session: &SessionId, body: &str) -> Call {
    Call::BoardPost { session: session.clone(), body: body.into(), from_user: false, author_session: None }
}

/// A host with a session that rests and one it started that works, by its name for them.
fn parent_and_child(name: &str) -> (std::path::PathBuf, Arc<crate::host::Host>, SessionId, SessionId) {
    crate::host::plugins::allow_unsandboxed_plugins_on_unsupported_os();
    let home = std::env::temp_dir().join(format!("icebow-team-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let terminals = Arc::new(crate::machine::terminals::Terminals::default());
    let host = crate::host::Host::open(&home, Duration::ZERO, None, Vec::new(), Vec::new(), None, terminals).unwrap();
    let start = |title: &str| {
        let taken = Taken { agent: "Codex", choice: "codex", hops: 0 };
        let started = host.shared.store().start(title, "Working", &[], taken, None).unwrap();
        let Event::Session { session, .. } = started else { panic!("expected a session") };
        session.id
    };
    let (parent, child) = (start("Parent"), start("Child"));
    let here = HostId(THIS_COMPUTER.into());
    host.register_team_child(&parent, &here, &child, "here", "Child", "codex", "Codex", None, None, None, None);
    (home, host, parent, child)
}

fn ends(host: &crate::host::Host, session: &SessionId, state: SessionState, says: &str) {
    let event = host.shared.store().settle(session, state, says).unwrap().expect("it was going");
    host.sessions.tell(Change::Shell(event));
}

/// What the board told `session`, once it was told `at_least` times.
async fn board_told(host: &crate::host::Host, session: &SessionId, at_least: usize) -> Vec<String> {
    let told = || -> Vec<String> {
        let timeline = host.shared.store().conversation(session).unwrap();
        let said = timeline.into_iter().filter_map(|timed| match timed.item {
            Item::Said { text, from: Some(from), .. } if from.starts_with("Team Board") => Some(text),
            _ => None,
        });
        said.collect()
    };
    for _ in 0..100 {
        if told().len() >= at_least {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Whatever else would tell it has had the time to.
    tokio::time::sleep(Duration::from_millis(150)).await;
    told()
}

fn answers(host: &crate::host::Host, session: &SessionId, text: &str) {
    let item = Item::Message { text: text.into(), turn: 1 };
    host.shared.store().append_any(session, &item).unwrap();
}

fn logged(host: &crate::host::Host, session: &SessionId) -> Vec<String> {
    host.sessions.team_snapshot_for(session).unwrap().unwrap().posts.into_iter().map(|post| post.body).collect()
}

#[tokio::test]
async fn a_note_on_the_board_does_not_take_the_place_of_the_result() {
    let (home, host, parent, child) = parent_and_child("note");
    ends(&host, &parent, SessionState::Done, "Waiting for the child");
    let noted = host.answer_on(post_by(&child, "Halfway there"), None, Screen::Own).await.unwrap();
    assert_eq!(noted["woken"], json!([]), "a note wakes nobody");
    answers(&host, &child, "All of it works.");
    ends(&host, &child, SessionState::Done, "All of it works.");
    let told = board_told(&host, &parent, 1).await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Halfway there") && told[0].contains("Finished:\nAll of it works."), "{told:?}");
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_long_result_comes_whole() {
    let (home, host, parent, child) = parent_and_child("whole");
    ends(&host, &parent, SessionState::Done, "Waiting for the child");
    let result = format!("{}The last line.", "Checked one more file, and it holds up.\n".repeat(200));
    answers(&host, &child, &result);
    ends(&host, &child, SessionState::Done, "Checked");
    let told = board_told(&host, &parent, 1).await;
    assert!(told.len() == 1 && told[0].ends_with(&result), "{told:?}");
    assert_eq!(logged(&host, &parent), [format!("Finished:\n{result}")]);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn results_too_long_for_one_message_come_whole_in_the_next() {
    let (home, host, parent, child) = parent_and_child("many");
    ends(&host, &parent, SessionState::Done, "Waiting for the child");
    let result = |of: usize| format!("Result {of}: {}that was {of}.", "it holds up, ".repeat(1200));
    for of in 1..=12 {
        host.sessions.post_to_board(&parent, &child.0, "Child", &result(of)).unwrap();
    }
    host.answer_on(post_by(&child, "@parent have a look"), None, Screen::Own).await.unwrap();
    let told = board_told(&host, &parent, 2).await;
    assert_eq!(told.len(), 2);
    assert!(!told[0].contains("have a look") && told[1].ends_with("@parent have a look"));
    let all = told.concat();
    assert!((1..=12).all(|of| all.matches(&result(of)).count() == 1));
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn what_takes_many_messages_comes_in_one_wake_up_to_the_post_that_wakes() {
    let (home, host, parent, child) = parent_and_child("notes");
    ends(&host, &parent, SessionState::Done, "Waiting for the child");
    let note = |of: usize| format!("Note {of} of the child.");
    for of in 1..=120 {
        host.sessions.post_to_board(&parent, &child.0, "Child", &note(of)).unwrap();
    }
    host.answer_on(post_by(&child, "@parent have a look"), None, Screen::Own).await.unwrap();
    let told = board_told(&host, &parent, 3).await;
    assert_eq!(told.len(), 3);
    assert!(told[2].ends_with("@parent have a look"));
    let all = told.concat();
    assert!((1..=120).all(|of| all.matches(&note(of)).count() == 1));
    let TeamMut::Wakes(wakes) = host.shared.store().team_mutate(TeamOp::CountWake(&parent)).unwrap() else { panic!() };
    assert_eq!(wakes, 2, "all of it was one automatic wake, and this is the next");
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_result_the_child_told_its_parent_itself_is_logged_and_not_told_again() {
    let (home, host, parent, child) = parent_and_child("told");
    ends(&host, &parent, SessionState::Done, "Waiting for the child");
    let sent = host.answer_on(post_by(&child, "@parent It all works"), None, Screen::Own).await.unwrap();
    assert_eq!(sent["woken"], json!([parent.0]));
    answers(&host, &child, "It all works.");
    ends(&host, &child, SessionState::Done, "It all works.");
    let told = board_told(&host, &parent, 1).await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(logged(&host, &parent), ["@parent It all works", "Finished:\nIt all works."]);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_turn_that_failed_is_told_as_failed_and_one_the_person_stopped_is_not_told() {
    let (home, host, parent, child) = parent_and_child("failed");
    ends(&host, &parent, SessionState::Done, "Waiting for the child");
    ends(&host, &child, SessionState::Stopped, "Antigravity isn\u{2019}t available in your region.");
    let told = board_told(&host, &parent, 1).await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Failed:\nAntigravity isn\u{2019}t available"), "{told:?}");
    let shown = |host: &crate::host::Host, of: &SessionId| {
        host.sessions.team_snapshot_for(of).unwrap().unwrap().members[0].state
    };
    assert_eq!(shown(&host, &parent), TeamMemberState::Failed);
    let _ = std::fs::remove_dir_all(&home);

    let (home, host, parent, child) = parent_and_child("stopped");
    ends(&host, &parent, SessionState::Done, "Waiting for the child");
    ends(&host, &child, SessionState::Stopped, "Stopped by you.");
    assert!(board_told(&host, &parent, 0).await.is_empty());
    assert!(logged(&host, &parent).is_empty());
    assert_eq!(shown(&host, &parent), TeamMemberState::Stopped);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn what_could_not_be_delivered_stays_unread_and_comes_once_the_parent_can_take_it() {
    let (home, host, parent, child) = parent_and_child("owed");
    // The parent has a turn going that takes no messages, as while it waits on the person.
    answers(&host, &child, "Ready to merge.");
    ends(&host, &child, SessionState::Done, "Ready to merge.");
    assert!(board_told(&host, &parent, 0).await.is_empty());
    assert_eq!(logged(&host, &parent), ["Finished:\nReady to merge."]);
    ends(&host, &parent, SessionState::Done, "Answered");
    let told = board_told(&host, &parent, 1).await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Ready to merge."), "{told:?}");
    let _ = std::fs::remove_dir_all(&home);
}

fn task_by(session: &SessionId, edit: TeamTaskEdit) -> Call {
    Call::BoardTask { session: session.clone(), edit, from_user: false, author_session: None }
}

fn new_task(title: &str, after: &[u32]) -> TeamTaskEdit {
    TeamTaskEdit { title: Some(title.into()), after: Some(after.to_vec()), ..TeamTaskEdit::default() }
}

/// Hands task `id` of `lead`'s team to `member`, as starting a session for it does.
async fn hands(host: &crate::host::Host, lead: &SessionId, member: &SessionId, id: u32) {
    let task = host.task_to_hand(lead, id).await.unwrap();
    host.take_task(lead, &task).await.unwrap();
    host.sessions.hand_task(lead, lead, member, id);
}

fn done(task: u32) -> TeamTaskEdit {
    TeamTaskEdit { task: Some(task), status: Some(TeamTaskStatus::Done), ..TeamTaskEdit::default() }
}

#[tokio::test]
async fn the_lead_is_told_what_others_made_ready_and_not_what_it_did_itself() {
    let (home, host, lead, member) = parent_and_child("ready");
    ends(&host, &lead, SessionState::Done, "Waiting for the child");
    for (title, after) in [("Store drafts", &[][..]), ("Send drafts", &[1]), ("List drafts", &[1]), ("Test it", &[2])] {
        host.answer_on(task_by(&lead, new_task(title, after)), None, Screen::Own).await.unwrap();
    }
    hands(&host, &lead, &member, 1).await;
    assert!(logged(&host, &lead).is_empty(), "the lead knows what it added");

    let ended = host.answer_on(task_by(&member, done(1)), None, Screen::Own).await.unwrap();
    assert_eq!((&ended["task"]["status"], &ended["ready"]), (&json!("done"), &json!([2, 3])));
    let told = board_told(&host, &lead, 1).await;
    assert_eq!(told.len(), 1, "{told:?}");
    let note = "Done: task 1 (Store drafts). Ready to start: task 2 (Send drafts), task 3 (List drafts).";
    assert!(told[0].contains(note), "{told:?}");

    let not_its = host.answer_on(task_by(&member, done(2)), None, Screen::Own).await.unwrap_err();
    assert!(not_its.to_string().contains("Only the lead"), "{not_its:#}");
    host.answer_on(task_by(&lead, done(2)), None, Screen::Own).await.unwrap();
    assert_eq!(logged(&host, &lead), [note], "nothing more is said to a lead that did it itself");

    // What the person adds is for the lead to hand out, and takes none of its automatic wakes.
    let by_person = Call::BoardTask {
        session: lead.clone(),
        edit: new_task("Write the release note", &[]),
        from_user: true,
        author_session: None,
    };
    let added = host.answer_on(by_person, None, Screen::Own).await.unwrap();
    assert_eq!(added["task"]["added_by"], json!(null));
    assert_eq!(logged(&host, &lead)[1], "Ready to start: task 5 (Write the release note).");
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_task_is_handed_out_once_it_is_ready_and_nobody_works_on_it() {
    let (home, host, lead, member) = parent_and_child("hand");
    for (title, after) in [("Store drafts", &[][..]), ("Send drafts", &[1])] {
        host.answer_on(task_by(&lead, new_task(title, after)), None, Screen::Own).await.unwrap();
    }
    let hand = async |asker: &SessionId, id| {
        host.task_to_hand(asker, id).await.map(|task| task.title).map_err(|why| why.to_string())
    };
    assert_eq!(hand(&lead, 1).await.unwrap(), "Store drafts");
    assert!(hand(&lead, 2).await.unwrap_err().contains("comes after task 1"));
    assert!(hand(&lead, 7).await.unwrap_err().contains("no task 7"));
    assert!(hand(&member, 1).await.unwrap_err().contains("Only the lead"));

    hands(&host, &lead, &member, 1).await;
    let task = host.sessions.team_snapshot_for(&lead).unwrap().unwrap().tasks.remove(0);
    assert_eq!((task.status, task.owner), (TeamTaskStatus::Doing, Some(member.clone())));
    assert!(hand(&lead, 1).await.unwrap_err().contains("works on task 1 now"));
    assert_eq!(hand(&member, 1).await.unwrap(), "Store drafts", "it may pass on its own");

    // One whose owner is no longer at it can be handed to another.
    ends(&host, &member, SessionState::Stopped, "Stopped by you.");
    assert_eq!(hand(&lead, 1).await.unwrap(), "Store drafts");
    host.answer_on(task_by(&lead, done(1)), None, Screen::Own).await.unwrap();
    assert!(hand(&lead, 1).await.unwrap_err().contains("done already"));
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_member_on_another_computer_changes_tasks_through_that_computer_only() {
    let (home, host, lead, _) = parent_and_child("far-task");
    let paired = |letter: &str, port: u16| {
        let peer = HostId(letter.repeat(64));
        let folder = icebow_link::other(&home, &peer);
        let device = icebow_link::pair_with(&folder, &peer, &[format!("127.0.0.1:{port}")], "PC").unwrap();
        icebow_link::keep_screen(&folder, &device);
        (peer, device)
    };
    let ((peer, device), (_, other)) = (paired("a", 4445), paired("b", 4446));
    host.answer_on(task_by(&lead, new_task("Measure it", &[])), None, Screen::Own).await.unwrap();
    let far = SessionId("w-far1".into());
    let measure = host.task_to_hand(&lead, 1).await.unwrap();
    host.take_task(&lead, &measure).await.unwrap();
    host.register_team_child(&lead, &peer, &far, "PC", "Far", "codex", "Codex", None, None, None, Some(1));

    let by_far = || Call::BoardTask {
        session: lead.clone(),
        edit: done(1),
        from_user: false,
        author_session: Some(far.clone()),
    };
    assert!(host.answer_on(by_far(), Some(&other), Screen::Elsewhere).await.is_err());
    assert!(host.answer_on(by_far(), None, Screen::Elsewhere).await.is_err());
    let ended = host.answer_on(by_far(), Some(&device), Screen::Elsewhere).await.unwrap();
    assert_eq!((&ended["task"]["owner"], &ended["task"]["status"]), (&json!("w-far1"), &json!("done")));

    let as_person = Call::BoardTask { session: lead.clone(), edit: done(1), from_user: true, author_session: None };
    assert!(host.answer_on(as_person, Some(&device), Screen::Elsewhere).await.is_err());

    // One that names no session does not speak for the lead, on a task or a post.
    let unnamed = host.answer_on(task_by(&lead, done(1)), Some(&device), Screen::Elsewhere).await.unwrap_err();
    assert!(unnamed.to_string().contains("which of its sessions"), "{unnamed:#}");
    let post = Call::BoardPost { session: lead.clone(), body: "Hi".into(), from_user: false, author_session: None };
    assert!(host.answer_on(post, Some(&device), Screen::Elsewhere).await.is_err());
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_task_is_handed_to_one_session_only_and_given_back_when_none_was_started() {
    let (home, host, lead, member) = parent_and_child("take");
    host.answer_on(task_by(&member, new_task("Store drafts", &[])), None, Screen::Own).await.unwrap();
    let now = || host.sessions.team_snapshot_for(&lead).unwrap().unwrap().tasks.remove(0);

    // Both looked while it was free: the first to take it has it.
    let (by_lead, by_member) =
        (host.task_to_hand(&lead, 1).await.unwrap(), host.task_to_hand(&member, 1).await.unwrap());
    let taken = host.take_task(&lead, &by_lead).await.unwrap();
    assert_eq!((now().status, now().owner), (TeamTaskStatus::Doing, Some(lead.clone())));
    let late = host.take_task(&member, &by_member).await.unwrap_err();
    assert!(late.to_string().contains("changed meanwhile"), "{late:#}");
    let leads = host.task_to_hand(&member, 1).await.unwrap_err();
    assert!(leads.to_string().contains("The lead has task 1"), "{leads:#}");

    host.give_back_task(&lead, &by_lead, &taken).await;
    assert_eq!((now().status, now().owner), (TeamTaskStatus::Todo, None));

    // What the person did with it meanwhile stands.
    let task = host.task_to_hand(&lead, 1).await.unwrap();
    let taken = host.take_task(&lead, &task).await.unwrap();
    let by_person = Call::BoardTask { session: lead.clone(), edit: done(1), from_user: true, author_session: None };
    host.answer_on(by_person, None, Screen::Own).await.unwrap();
    host.sessions.hand_task(&lead, &lead, &member, 1);
    host.give_back_task(&lead, &task, &taken).await;
    assert_eq!((now().status, now().owner), (TeamTaskStatus::Done, Some(lead.clone())));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_change_is_told_by_what_became_of_the_task() {
    let task = |status| TeamTask { id: 1, title: "Store drafts".into(), status, ..TeamTask::default() };
    let told = |was, now| super::tasks::moment_of(was, &task(now));
    assert_eq!(told(None, TeamTaskStatus::Todo), "Added task 1: Store drafts");
    assert_eq!(told(Some(TeamTaskStatus::Todo), TeamTaskStatus::Todo), "Changed task 1: Store drafts");
    assert_eq!(told(Some(TeamTaskStatus::Doing), TeamTaskStatus::Todo), "Moved task 1 back to To do: Store drafts");
    assert_eq!(told(Some(TeamTaskStatus::Todo), TeamTaskStatus::Doing), "Started task 1: Store drafts");
}

#[tokio::test]
async fn a_read_only_sidecar_changes_no_task_and_starts_no_team() {
    let (home, host, lead, _) = parent_and_child("looks");
    let role = icebow_proto::SessionSidecar {
        agent_id: "agy".into(),
        handle: "agy".into(),
        label: "Antigravity".into(),
        parent: lead.clone(),
        parent_host: None,
        access: icebow_proto::SidecarAccess::ReadOnly,
        model: None,
        effort: None,
    };
    let taken = Taken { agent: "Antigravity", choice: "agy", hops: 0 };
    let started = host.shared.store().begin_role("Look", "Starting", &[], taken, &role).unwrap();
    let Event::Session { session: sidecar, .. } = started else { panic!("expected a session") };
    let refused = host.answer_on(task_by(&sidecar.id, new_task("Mine", &[])), None, Screen::Own).await.unwrap_err();
    assert!(refused.to_string().contains("Read-only sidecar `@agy` cannot call `board`"), "{refused:#}");
    assert!(host.sessions.team_snapshot_for(&sidecar.id).unwrap().is_none_or(|team| team.tasks.is_empty()));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn apply_team_start_marks_planned_seeds_focus_tasks_and_rejects_child_member() {
    let (home, host, lead, member) = parent_and_child("start");
    let start = icebow_proto::TeamStart {
        members: vec![
            icebow_proto::TeamStartMember {
                agent: "claude-agent-acp".into(),
                agent_name: "Claude Code".into(),
                model: Some("sonnet".into()),
                effort: Some("high".into()),
                computer: None,
                worktree: false,
                focus: "Review sign-in diff".into(),
            },
            icebow_proto::TeamStartMember {
                agent: "opencode".into(),
                agent_name: "OpenCode".into(),
                model: None,
                effort: None,
                computer: Some("ROCKYPC".into()),
                worktree: true,
                focus: String::new(),
            },
        ],
    };
    let (prompt, moment) = host.sessions.apply_team_start(&lead, &start, false, true).unwrap();
    assert_eq!(moment, "Started team \u{00b7} Claude Code, OpenCode");
    assert!(prompt.contains("board task #1: Review sign-in diff"), "{prompt}");
    assert!(prompt.contains("effort `high`"), "{prompt}");
    assert!(prompt.contains("computer `ROCKYPC`"), "{prompt}");
    assert!(prompt.contains("worktree `new`"), "{prompt}");

    let snap = host.sessions.team_snapshot_for(&lead).unwrap().unwrap();
    assert_eq!(snap.tasks.len(), 1);
    assert_eq!(snap.tasks[0].title, "Review sign-in diff");
    assert_eq!(snap.tasks[0].details, "Claude Code \u{00b7} sonnet \u{00b7} high");
    assert!(!snap.tasks[0].details.contains("Agent:"), "details must not carry hard-coded English labels");
    assert_eq!(snap.tasks[0].status, TeamTaskStatus::Todo);

    // Child members cannot be promoted as a nested root.
    assert!(host.sessions.apply_team_start(&member, &icebow_proto::TeamStart::default(), true, true).is_err());

    // Auto mode generates clean planning instructions.
    let (auto_prompt, auto_moment) =
        host.sessions.apply_team_start(&lead, &icebow_proto::TeamStart::default(), true, false).unwrap();
    assert_eq!(auto_moment, "Started team (Auto)");
    assert!(auto_prompt.contains("continue as the team lead"), "{auto_prompt}");
    assert!(auto_prompt.contains("start_session"), "{auto_prompt}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn apply_team_start_splits_focus_over_200_chars_instead_of_failing() {
    let (home, host, lead, _) = parent_and_child("long-focus");
    let long_focus = format!("Audit every endpoint carefully: {}", "word ".repeat(60));
    assert!(long_focus.chars().count() > icebow_proto::MAX_TASK_TITLE_CHARS);
    let start = icebow_proto::TeamStart {
        members: vec![icebow_proto::TeamStartMember {
            agent: "codex".into(),
            agent_name: "Codex".into(),
            model: Some("o3".into()),
            effort: None,
            computer: None,
            worktree: true,
            focus: long_focus.clone(),
        }],
    };
    let (prompt, _) = host.sessions.apply_team_start(&lead, &start, false, true).unwrap();
    assert!(prompt.contains("board task #1:"), "{prompt}");
    let snap = host.sessions.team_snapshot_for(&lead).unwrap().unwrap();
    assert_eq!(snap.tasks.len(), 1);
    assert!(snap.tasks[0].title.chars().count() <= icebow_proto::MAX_TASK_TITLE_CHARS);
    assert!(snap.tasks[0].title.ends_with('\u{2026}'));
    assert!(snap.tasks[0].details.contains(long_focus.trim()));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn start_team_preserves_waiting_approval_card_and_activates_team_immediately() {
    let (home, host, lead, _) = parent_and_child("waiting-approval");
    let request = icebow_proto::Request {
        id: "req-1".into(),
        title: "Run cargo test".into(),
        what: None,
        choices: vec![
            icebow_proto::Choice {
                id: "allow".into(),
                name: "Allow".into(),
                kind: icebow_proto::ChoiceKind::AllowOnce,
            },
            icebow_proto::Choice { id: "deny".into(), name: "Deny".into(), kind: icebow_proto::ChoiceKind::RejectOnce },
        ],
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    };
    assert!(host.sessions.asking.put(&lead, request, crate::host::asking::Answer::Agent).unwrap());
    assert!(host.sessions.asking.dismiss_shown(&lead).is_some(), "approval card should be pending");

    let start = icebow_proto::TeamStart {
        members: vec![icebow_proto::TeamStartMember {
            agent: "claude-agent-acp".into(),
            agent_name: "Claude Code".into(),
            model: Some("sonnet".into()),
            effort: Some("high".into()),
            computer: None,
            worktree: true,
            focus: "Check migrations".into(),
        }],
    };
    let sent = host.sessions.start_team(&lead, &start, crate::host::shared::Screen::Own).unwrap();
    assert!(sent.held.is_some(), "should queue the lead turn while waiting on approval");
    assert!(sent.turn.is_none());
    // Approval card must still be pending and untouched!
    assert!(
        host.sessions.asking.dismiss_shown(&lead).is_some(),
        "start_team must never dismiss a pending approval card"
    );
    // Team and seeded task must already be live!
    let snap = host.sessions.team_snapshot_for(&lead).unwrap().unwrap();
    assert_eq!(snap.tasks.len(), 1);
    assert_eq!(snap.tasks[0].title, "Check migrations");
    let summary = host.shared.store().summary(&lead).unwrap().unwrap();
    assert!(summary.team.as_ref().is_some_and(|t| t.planned), "lead must immediately be marked planned");
    assert_eq!(summary.held.len(), 1);
    assert_eq!(summary.held[0].text, "Started team \u{00b7} Claude Code");
    let _ = std::fs::remove_dir_all(&home);
}
