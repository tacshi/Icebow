use std::sync::{Mutex, atomic::Ordering};

use icebow_client::{By, Link, StepDelta, Update};
use icebow_proto::{
    Base, Branching, Call, ForgeKind, ForgeRemote, ForgeRepo, ForgeRepos, ForgeReposResponse, HostId, HostSettings,
    Point, PreviewCommand, SessionId, SessionState, SessionSummary, ShownFile, TeamSnapshot,
};
use nsh_core::prelude::*;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;

use super::super::{
    Host, Place, Shared,
    cache::HostCache,
    hear::{coalesce_updates, read_file_path_matches},
    take_all_asked, take_asked, take_no_asked,
};
use crate::test_support::{TempHome, session_summary, step};

fn empty_summary(id: &str) -> SessionSummary {
    SessionSummary { forks: true, ..session_summary(id) }
}

fn temp_host(label: &str) -> (Host, TempHome) {
    let dir = TempHome::new(&format!("host-reg-{label}"));
    let shown = signal(dir.to_path_buf());
    let shared = Shared::new(shown);
    let host = Host::start_test(Place::Elsewhere { home: dir.to_path_buf(), code: None }, shared);
    (host, dir)
}

/// Runs a host test body inside a real `Headless` engine frame so NSH ambient environment
/// (`lifecycle()`, timers, reactive signals) is initialized.
fn run_host_test(body: impl FnOnce() + Send + 'static) {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static NEXT_BODY: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *NEXT_BODY.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(body));

    #[component]
    fn HostTestRunner() -> impl IntoElement {
        if let Some(run) = NEXT_BODY.lock().unwrap_or_else(|e| e.into_inner()).take() {
            run();
        }
        view().child(text("host-reg-done"))
    }

    let mut app = Headless::start(EngineConfig::new(Root::of::<HostTestRunner>())).expect("start host test harness");
    app.wait_for("text:host-reg-done").expect("host regression test failed inside engine");
}

#[test]
fn crit2_host_forget_clears_cross_host_repos_teams_and_capabilities() {
    run_host_test(|| {
        let (host, _dir) = temp_host("crit2");
        host.hear_for_test(Update::Link(Link::Connected));
        let settings_a = HostSettings { name: "HostA".into(), ..HostSettings::default() };
        host.hear_for_test(Update::Settings(Box::new(settings_a)));
        host.hear_for_test(Update::SupportsManagedRepos(true));
        host.hear_for_test(Update::RewindsFiles(true));
        host.hear_for_test(Update::ScreenControl(true));
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::SupportsTeamTasks(true));
        host.hear_for_test(Update::SupportsTeamStart(true));
        host.hear_for_test(Update::MovesSessions(true));
        host.hear_for_test(Update::SupportsAutoMerge(true));
        host.hear_for_test(Update::SwitchesMidTurn(true));

        let secret_remote =
            ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "private-org/secret-repo".into() };
        let secret_repo = ForgeRepo {
            kind: ForgeKind::GitHub,
            host: "github.com".into(),
            full_name: "private-org/secret-repo".into(),
            description: "Host A private repo".into(),
            private: true,
            archived: false,
            default_branch: "main".into(),
            html_url: "https://github.com/private-org/secret-repo".into(),
            updated_ms: 1000,
        };
        host.pick_cloud_repo(secret_remote);
        host.hear_for_test(Update::ForgeRepos {
            search_remote: false,
            response: Box::new(ForgeReposResponse {
                hosts: vec![ForgeRepos { host: "github.com".into(), repos: vec![secret_repo] }],
                failed: Vec::new(),
                stale: false,
                updated_ms: 1000,
            }),
        });
        host.hear_for_test(Update::Team(Box::new(TeamSnapshot {
            root: SessionId("w-team".into()),
            title: "Host A Team".into(),
            members: Vec::new(),
            posts: Vec::new(),
            newest_post: 0,
            tasks: Vec::new(),
            wakes_paused: false,
            updated_ms: 1000,
        })));
        assert!(host.chosen_cloud_repo().is_some());
        assert!(host.forge_repos_state().loaded);

        // Unpair from Host A, then reconnect as Host B.
        host.hear_for_test(Update::Link(Link::Unpaired));
        host.hear_for_test(Update::Link(Link::Connected));
        let settings_b = HostSettings { name: "HostB".into(), ..HostSettings::default() };
        host.hear_for_test(Update::Settings(Box::new(settings_b)));

        assert!(host.chosen_cloud_repo().is_none(), "Host::forget must clear chosen_cloud_repo");
        assert!(!host.forge_repos_state().loaded, "Host::forget must clear forge_repos loaded state");
        assert!(host.forge_repos_state().repos.is_empty(), "Host::forget must clear Host A private repos");
        assert!(host.team_for(&SessionId("w-team".into())).is_none(), "Host::forget must clear teams");
        assert!(!host.rewinds_files(), "Host::forget must clear capability flags");
        assert!(!host.supports_managed_repos(), "Host::forget must clear supports_managed_repos");
        assert!(!host.screen_control(), "Host::forget must clear screen_control");

        host.end();
    });
}

#[test]
fn coalesce_updates_does_not_collapse_steps_across_saying() {
    let sid = SessionId("w-stream".into());
    let s1 = step("Step 1", By::Agent, 1);
    let s1_updated = step("Step 1 done", By::Agent, 1);
    let batch = vec![
        Update::Steps { session: sid.clone(), steps: vec![s1] },
        Update::Saying { session: sid.clone(), text: "Hello streaming".into() },
        Update::Steps { session: sid.clone(), steps: vec![s1_updated] },
    ];
    let coalesced = coalesce_updates(batch);
    let step_count = coalesced.iter().filter(|u| matches!(u, Update::Steps { .. })).count();
    assert_eq!(
        step_count, 2,
        "Update::Steps before Saying must not be collapsed into Update::Steps after Saying (would wipe streaming saying)"
    );
}

#[test]
fn preview_commands_seq_stays_monotonic_across_forget() {
    run_host_test(|| {
        let (host, _dir) = temp_host("preview-seq");
        let sid = SessionId("w-prev".into());
        host.hear_for_test(Update::PreviewCommand {
            request_id: "r1".into(),
            session: sid.clone(),
            command: PreviewCommand::Console { level: None, clear: false },
        });
        host.hear_for_test(Update::PreviewCommand {
            request_id: "r2".into(),
            session: sid.clone(),
            command: PreviewCommand::Console { level: None, clear: false },
        });
        let before = host.preview_commands().last().unwrap().seq;
        assert!(before >= 2);

        host.hear_for_test(Update::Link(Link::Unpaired));
        host.hear_for_test(Update::PreviewCommand {
            request_id: "r3".into(),
            session: sid,
            command: PreviewCommand::Console { level: None, clear: false },
        });
        let after = host.preview_commands().last().unwrap().seq;
        assert!(after > before, "preview command seq must not reset after forget(): before={before}, after={after}");

        host.end();
    });
}

#[test]
fn follow_up_send_preserves_new_session_branching_and_does_not_leak_quiet_sends() {
    run_host_test(|| {
        let (host, _dir) = temp_host("follow-up");
        let sid = SessionId("w-open".into());
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Sessions(vec![empty_summary("w-open")]));
        host.open(&sid);
        host.choose_branching(Branching::New { from: Base::Trunk });
        let _ = take_asked();

        host.send("follow up message".into(), Vec::new(), Vec::new());
        assert_eq!(
            host.branching(),
            Branching::New { from: Base::Trunk },
            "sending a follow-up to an open session must not wipe the New Session branching setting"
        );

        host.end();
    });
}

#[test]
fn read_file_correlates_by_session_and_path_when_responses_reorder() {
    run_host_test(|| {
        let (host, _dir) = temp_host("read-file-corr");
        let sid = SessionId("w-files".into());
        take_all_asked();
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Sessions(vec![empty_summary("w-files")]));
        host.read_file(&sid, "/repo/first.rs");
        host.read_file(&sid, "/repo/second.rs");
        take_no_asked();
        let _ = take_asked();

        // Suppose `/repo/second.rs` arrives first (out of order).
        host.hear_for_test(Update::FileRead {
            session: sid.clone(),
            requested: Some("/repo/second.rs".into()),
            file: Box::new(ShownFile {
                path: "/repo/second.rs".into(),
                name: "second.rs".into(),
                text: "fn second() {}".into(),
                markdown: false,
                language: "rust".into(),
                cut: false,
                lines: None,
                can_open: true,
                can_edit: true,
                bytes: 14,
                binary: false,
                download: String::new(),
            }),
            from: None,
        });
        assert_eq!(
            host.opened_file().and_then(|f| f.loaded).map(|l| l.path),
            Some("/repo/second.rs".to_owned()),
            "second.rs response must populate opened_file even if first.rs has not answered yet"
        );

        // Then the stale `/repo/first.rs` response arrives later — must NOT overwrite `/repo/second.rs`!
        host.hear_for_test(Update::FileRead {
            session: sid,
            requested: Some("/repo/first.rs".into()),
            file: Box::new(ShownFile {
                path: "/repo/first.rs".into(),
                name: "first.rs".into(),
                text: "fn first() {}".into(),
                markdown: false,
                language: "rust".into(),
                cut: false,
                lines: None,
                can_open: true,
                can_edit: true,
                bytes: 13,
                binary: false,
                download: String::new(),
            }),
            from: None,
        });
        assert_eq!(
            host.opened_file().and_then(|f| f.loaded).map(|l| l.path),
            Some("/repo/second.rs".to_owned()),
            "late response for superseded first.rs must not overwrite second.rs"
        );

        host.end();
    });
}

#[test]
fn crit1_go_back_in_targets_explicit_stage_session_not_main_open() {
    run_host_test(|| {
        let (host, _dir) = temp_host("crit1");
        let main_id = SessionId("w-main".into());
        let stage_id = SessionId("w-stage".into());
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Sessions(vec![empty_summary("w-main"), empty_summary("w-stage")]));
        host.open(&main_id);
        let _ = take_asked();

        host.go_back_in(stage_id.clone(), crate::timeline::Going::Rewind { to: 3, files: false });
        host.go_back_in(stage_id.clone(), crate::timeline::Going::Fork { before: Some(2), words: None });
        let asked = take_asked();
        assert!(
            asked.iter().any(|c| matches!(c, Call::Rewind { session, to: 3, .. } if *session == stage_id)),
            "Stage rewind must target stage session {stage_id:?}, not main open {main_id:?}; got {asked:?}"
        );
        assert!(
            asked.iter().any(|c| matches!(c, Call::Fork { session, before: Some(2) } if *session == stage_id)),
            "Stage fork must target stage session {stage_id:?}, not main open {main_id:?}; got {asked:?}"
        );

        host.end();
    });
}

#[test]
fn incremental_session_update_preserves_unrelated_pending_send() {
    run_host_test(|| {
        let (host, _dir) = temp_host("inc-pending-send");
        let a = SessionSummary { state: SessionState::Done, turns: 1, ..empty_summary("w-a") };
        let b = SessionSummary { state: SessionState::Running, turns: 1, ..empty_summary("w-b") };
        let a_id = a.id.clone();
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Sessions(vec![a.clone(), b.clone()]));
        host.open(&a_id);

        // Record an optimistic pending send on resting session A.
        host.pending_sends.update(|pending| {
            assert!(super::super::pending::record_pending_send(pending, &a));
        });
        assert!(host.is_sending_to(&a_id));

        // Streaming update arrives for unrelated session B.
        let b_tick = SessionSummary { says: "Thinking...".into(), updated_ms: 42, ..b };
        host.hear_for_test(Update::SessionUpdated(Box::new(b_tick)));
        assert!(
            host.is_sending_to(&a_id),
            "incremental update for session B must not settle or clear session A's pending send"
        );

        // Once session A itself transitions to Running, A's pending send settles.
        let a_running = SessionSummary { state: SessionState::Running, ..a };
        host.hear_for_test(Update::SessionUpdated(Box::new(a_running)));
        assert!(!host.is_sending_to(&a_id), "session A transitioning to Running must settle A's pending send");

        host.end();
    });
}

#[test]
fn async_cache_hydration_is_discarded_after_unpair_forget() {
    run_host_test(|| {
        let (host, _dir) = temp_host("stale-hydrate");
        let stale_host_id = HostId("host-old".into());
        let hydrate_gen = host.cache_gen.with(|g| g.load(Ordering::Acquire));

        // Unpairing triggers `forget()`, which bumps `cache_gen` and transitions to `Link::Unpaired`.
        host.hear_for_test(Update::Link(Link::Unpaired));
        assert!(host.sessions().is_empty());

        // A delayed background `snapshot_cache.json` read completes after unpair.
        let cached = HostCache {
            version: 1,
            host_id: Some(stale_host_id.clone()),
            host_name: Some("Stale Mac".into()),
            sessions: vec![empty_summary("w-stale")],
            projects: Vec::new(),
            steps: std::collections::HashMap::new(),
        };
        host.hydrate_cached_snapshot(cached, hydrate_gen, &stale_host_id);
        assert!(
            host.sessions().is_empty(),
            "stale async cache hydration finishing after unpair/forget must not repopulate sessions"
        );
        assert_eq!(host.host_name(), None, "stale async cache hydration must not repopulate host name");

        host.end();
    });
}

#[test]
fn read_file_matches_file_urls_percent_encoding_fragments_and_rejects_wrong_same_named_dirs() {
    let shown = |path: &str, name: &str| ShownFile {
        path: path.into(),
        name: name.into(),
        text: String::new(),
        markdown: false,
        language: String::new(),
        cut: false,
        lines: None,
        can_open: true,
        can_edit: true,
        bytes: 0,
        binary: false,
        download: String::new(),
    };

    // Valid linked `file://` URL with percent-encoded space and `#L10` line fragment matches resolved path.
    let notes = shown("/Users/ada/my notes.md", "my notes.md");
    assert!(read_file_path_matches("file:///Users/ada/my%20notes.md#L10", &notes, Some("/Users/ada")));
    assert!(read_file_path_matches(
        "file://localhost/Users/ada/my%20notes.md?tab=1#L10-L20",
        &notes,
        Some("/Users/ada")
    ));
    assert!(read_file_path_matches("~/my notes.md#L3", &notes, Some("/Users/ada")));

    // Two same-named files in different directories must NOT cross-match!
    let dir_a = shown("/repo/alpha/mod.rs", "mod.rs");
    let dir_b = shown("/repo/beta/mod.rs", "mod.rs");
    assert!(read_file_path_matches("/repo/alpha/mod.rs", &dir_a, None));
    assert!(!read_file_path_matches("/repo/alpha/mod.rs", &dir_b, None));
    assert!(read_file_path_matches("alpha/mod.rs", &dir_a, None));
    assert!(!read_file_path_matches("alpha/mod.rs", &dir_b, None));
    assert!(!read_file_path_matches("pha/mod.rs", &dir_a, None), "partial directory name suffix must not match");
}

#[test]
fn coalesce_updates_preserves_session_insertion_order() {
    let a1 = SessionSummary { says: "a1".into(), ..empty_summary("w-a") };
    let b1 = SessionSummary { says: "b1".into(), ..empty_summary("w-b") };
    let a2 = SessionSummary { says: "a2".into(), ..empty_summary("w-a") };

    let out = coalesce_updates(vec![
        Update::SessionUpdated(Box::new(a1)),
        Update::SessionUpdated(Box::new(b1)),
        Update::SessionUpdated(Box::new(a2)),
    ]);
    let ids_and_says: Vec<(String, String)> = out
        .into_iter()
        .filter_map(|u| match u {
            Update::SessionUpdated(s) => Some((s.id.0, s.says)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids_and_says,
        vec![("w-a".into(), "a2".into()), ("w-b".into(), "b1".into())],
        "coalescing [A, B, A-update] must replace A in-place to preserve [A, B] insertion order"
    );
}

#[test]
fn step_delta_point_metadata_replacement_preserves_live_saying() {
    run_host_test(|| {
        let (host, _dir) = temp_host("point-preserves-saying");
        let sid = SessionId("w-live".into());
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            state: SessionState::Running,
            ..empty_summary("w-live")
        }]));
        let person = step("Explain this", By::Person, 1);
        host.hear_for_test(Update::Steps { session: sid.clone(), steps: vec![person.clone()] });
        host.hear_for_test(Update::Saying { session: sid.clone(), text: "Live streamed reply...".into() });
        let current_saying =
            || host.fleeting.with(|all| all.get(&sid).and_then(|sig| sig.with_untracked(|now| now.saying.clone())));
        assert_eq!(current_saying().as_deref(), Some("Live streamed reply..."));

        // In-place `Item::Point` metadata replacement on the existing `By::Person` step (index 0).
        let mut pointed = person;
        pointed.point = Some(Point { cursor: "cp-1".into(), fork: true, rewind: true });
        host.hear_for_test(Update::StepDelta {
            session: sid.clone(),
            delta: StepDelta::Replace { index: 0, step: Box::new(pointed) },
        });
        assert_eq!(
            current_saying().as_deref(),
            Some("Live streamed reply..."),
            "in-place metadata replacement on existing Person step must preserve live saying"
        );

        // A genuinely committed new Answer step still clears live saying.
        let answer = step("Final reply", By::Answer, 2);
        host.hear_for_test(Update::StepDelta { session: sid.clone(), delta: StepDelta::Push(Box::new(answer)) });
        assert_eq!(current_saying(), None, "committed Answer step must clear live saying");

        host.end();
    });
}

#[test]
fn coalesce_updates_keeps_rex_snapshot_continuations_intact_and_caps_terminal_output() {
    let chunk_a = vec![b'a'; 150 * 1024];
    let chunk_b = vec![b'b'; 150 * 1024];
    let mk_rex = |data: Vec<u8>, fresh: bool| Update::RexOutput {
        host_id: "h".into(),
        session_id: "s".into(),
        block_id: "p1".into(),
        data,
        fresh,
        nonce: Some(1),
    };
    // Multi-chunk Rex snapshot (`fresh: true` followed by `fresh: false` continuation) plus
    // trailing live output (`fresh: false`, same nonce): EVERY RexOutput chunk must stay intact so
    // live bytes can never merge onto a snapshot continuation and push it past RexFeed's 4 MiB cap.
    let rex_out = coalesce_updates(vec![
        mk_rex(b"snap-head".to_vec(), true),
        mk_rex(b"snap-cont".to_vec(), false),
        mk_rex(b"live-tail".to_vec(), false),
    ]);
    let rex_chunks: Vec<(bool, Vec<u8>)> = rex_out
        .into_iter()
        .filter_map(|u| match u {
            Update::RexOutput { fresh, data, .. } => Some((fresh, data)),
            _ => None,
        })
        .collect();
    assert_eq!(
        rex_chunks,
        vec![(true, b"snap-head".to_vec()), (false, b"snap-cont".to_vec()), (false, b"live-tail".to_vec())],
        "RexOutput chunk boundaries must stay intact across snapshot continuations and live output"
    );

    // Terminal `Update::Output` still keeps `fresh: true` separate and merges consecutive
    // `fresh: false` chunks up to the 256 KiB cap.
    let term = icebow_proto::TerminalId("t1".into());
    let term_out = coalesce_updates(vec![
        Update::Output { terminal: term.clone(), data: b"snapshot".to_vec(), fresh: true },
        Update::Output { terminal: term.clone(), data: b"stream1".to_vec(), fresh: false },
        Update::Output { terminal: term.clone(), data: b"stream2".to_vec(), fresh: false },
        Update::Output { terminal: term.clone(), data: chunk_a, fresh: false },
        Update::Output { terminal: term, data: chunk_b, fresh: false },
    ]);
    let term_chunks: Vec<(bool, usize)> = term_out
        .into_iter()
        .filter_map(|u| match u {
            Update::Output { fresh, data, .. } => Some((fresh, data.len())),
            _ => None,
        })
        .collect();
    assert_eq!(term_chunks[0], (true, 8), "fresh terminal snapshot must stay separate");
    assert!(
        term_chunks.iter().all(|(_, len)| *len <= 256 * 1024),
        "merged terminal output chunks must stay within the 256 KiB cap: {term_chunks:?}"
    );
    assert_eq!(term_chunks.len(), 3, "stream1+stream2+chunk_a merge while chunk_b starts a new capped chunk");
}

#[test]
fn read_file_accepts_origin_to_worktree_remapped_path_via_request_correlation() {
    run_host_test(|| {
        let (host, _dir) = temp_host("read-file-worktree");
        let sid = SessionId("w-wt".into());
        take_all_asked();
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Sessions(vec![empty_summary("w-wt")]));
        // Person clicks an origin repo path; daemon remaps it to the session's worktree path.
        host.read_file(&sid, "/Users/ada/Code/icebow/src/lib.rs");
        take_no_asked();
        let _ = take_asked();

        host.hear_for_test(Update::FileRead {
            session: sid,
            requested: Some("/Users/ada/Code/icebow/src/lib.rs".into()),
            file: Box::new(ShownFile {
                path: "/Users/ada/.icebow/worktrees/w-wt/icebow/src/lib.rs".into(),
                name: "lib.rs".into(),
                text: "pub fn worktree_version() {}".into(),
                markdown: false,
                language: "rust".into(),
                cut: false,
                lines: None,
                can_open: true,
                can_edit: true,
                bytes: 27,
                binary: false,
                download: String::new(),
            }),
            from: None,
        });
        let opened = host.opened_file().expect("remapped worktree file reply must populate opened_file");
        assert_eq!(opened.path, "/Users/ada/.icebow/worktrees/w-wt/icebow/src/lib.rs");
        assert_eq!(opened.loaded.as_ref().map(|f| f.text.as_str()), Some("pub fn worktree_version() {}"));

        host.end();
    });
}

#[test]
fn coalesce_updates_does_not_reorder_session_done_ahead_of_intervening_saying() {
    run_host_test(|| {
        let (host, _dir) = temp_host("coalesce-done-saying");
        let sid = SessionId("w-turn".into());
        let running = SessionSummary { state: SessionState::Running, ..empty_summary("w-turn") };
        let done = SessionSummary { state: SessionState::Done, ..empty_summary("w-turn") };
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Sessions(vec![running.clone()]));

        // Coalescing `[Running, Saying, Done]` must preserve `Done` AFTER `Saying` so completion
        // cleanup (`self.hush`) clears the live prose instead of leaving stale `saying` behind.
        let batch = coalesce_updates(vec![
            Update::SessionUpdated(Box::new(running)),
            Update::Saying { session: sid.clone(), text: "stale streaming prose".into() },
            Update::SessionUpdated(Box::new(done)),
        ]);
        assert_eq!(batch.len(), 3, "Saying between Running and Done must act as a barrier: {batch:?}");
        assert!(matches!(&batch[0], Update::SessionUpdated(s) if s.state == SessionState::Running));
        assert!(matches!(&batch[1], Update::Saying { .. }));
        assert!(matches!(&batch[2], Update::SessionUpdated(s) if s.state == SessionState::Done));

        for update in batch {
            host.hear_for_test(update);
        }
        let saying =
            host.fleeting.with(|all| all.get(&sid).and_then(|sig| sig.with_untracked(|now| now.saying.clone())));
        assert_eq!(saying, None, "Done after Saying must clear stale live prose");

        host.end();
    });
}
