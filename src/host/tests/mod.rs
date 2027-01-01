use icebow_client::By;

use self::pending::{
    PendingStart, has_settled_pending_sends, promote_pending_attachments, reconcile_pending_roles_with_steps,
    reconcile_pending_sends, reconcile_pending_sidecar_messages_with_steps, record_pending_send, resolve_started,
    rollback_pending_send,
};
use super::*;

fn agent(name: &str, version: &str) -> AgentOffer {
    AgentOffer { id: name.to_lowercase(), name: name.to_owned(), version: version.to_owned(), ..AgentOffer::default() }
}

#[test]
fn a_path_under_the_hosts_home_is_written_from_a_tilde_and_any_other_as_it_is() {
    assert_eq!(from_home("/Users/ada/Code/icebow", "/Users/ada"), "~/Code/icebow");
    assert_eq!(from_home("/Users/ada", "/Users/ada/"), "~");
    assert_eq!(from_home("/Users/adam/Code", "/Users/ada"), "/Users/adam/Code");
    assert_eq!(from_home("/opt/work", "/Users/ada"), "/opt/work");
    assert_eq!(from_home(r"C:\Users\Ada\code\icebow", r"C:\Users\Ada"), r"~\code\icebow");
    assert_eq!(from_home(r"E:\projects\icebow", r"C:\Users\Ada"), r"E:\projects\icebow");
    assert_eq!(from_home("/srv/x", "/"), "/srv/x");
}

#[test]
fn once_the_host_has_updated_its_agents_the_screen_says_what_it_brought_or_what_went_wrong() {
    let before = [agent("Claude", "0.113.0"), agent("Codex", "2.12.1")];
    assert_eq!(updated(&before, &before), "The agents Icebow installed are up to date.");
    let now = [agent("Claude", "0.114.0"), agent("Codex", "2.13.0")];
    assert_eq!(updated(&before, &now), "Updated Claude to 0.114.0 and Codex to 2.13.0.");
    let failed = [AgentOffer { trouble: "Icebow could not download Claude.".into(), ..agent("Claude", "0.113.0") }];
    assert_eq!(updated(&before, &failed), "Icebow could not download Claude.");
    assert_eq!(updated(&failed, &failed), "The agents Icebow installed are up to date.");
    let none = [agent("Claude", ""), agent("Codex", "")];
    assert!(updated(&none, &none).starts_with("Icebow has installed no agents here"));
}

#[test]
fn linked_file_names_strip_fragments_and_decode_percent_escapes() {
    assert_eq!(linked_file_name("file:///Users/ada/.gemini/antigravity-cli/brain/id/walkthrough.md"), "walkthrough.md");
    assert_eq!(linked_file_name("file:///Users/ada/my%20notes.md#L10-L20"), "my notes.md");
    assert_eq!(
        linked_file_name("file:///Users/shibang/.icebow/handed/w1322/1796651007-降噪.m4a"),
        "1796651007-降噪.m4a"
    );
    assert_eq!(linked_file_name(r"C:\Users\ada\walkthrough.md#L1"), "walkthrough.md");
}

#[test]
fn artifact_matching_prefers_exact_then_stem_then_prefix_then_substring_preserving_recency() {
    let art = |name: &str, path: &str, modified_ms: u64| ArtifactFile {
        name: name.into(),
        path: path.into(),
        bytes: 128,
        modified_ms,
        source: "artifact".into(),
    };
    // Already sorted most recently modified first (as returned by the host).
    let list = [
        art("walkthrough.md", "/brain/c1/walkthrough.md", 300),
        art("implementation_plan.md", "/brain/c1/implementation_plan.md", 200),
        art("plan_notes.md", "/handed/w1/plan_notes.md", 100),
    ];
    assert_eq!(pick_artifact(&list, None).map(|a| a.name.as_str()), Some("walkthrough.md"));
    assert_eq!(pick_artifact(&list, Some("  ")).map(|a| a.name.as_str()), Some("walkthrough.md"));
    assert_eq!(
        pick_artifact(&list, Some("implementation_plan.md")).map(|a| a.name.as_str()),
        Some("implementation_plan.md")
    );
    assert_eq!(
        pick_artifact(&list, Some("implementation_plan")).map(|a| a.name.as_str()),
        Some("implementation_plan.md")
    );
    // Prefix beats substring: "plan" starts "plan_notes.md" (rank 2) ahead of "implementation_plan.md" (rank 3).
    assert_eq!(pick_artifact(&list, Some("plan")).map(|a| a.name.as_str()), Some("plan_notes.md"));
    assert_eq!(pick_artifact(&list, Some("walk")).map(|a| a.name.as_str()), Some("walkthrough.md"));
    assert_eq!(pick_artifact(&list, Some("handed")).map(|a| a.name.as_str()), Some("plan_notes.md"));
    assert_eq!(pick_artifact(&list, Some("missing")), None);
    assert_eq!(pick_artifact(&[], None), None);
}

#[test]
fn safe_os_open_allows_media_and_documents_while_blocking_executables() {
    for allowed in [
        "1796651007-降噪.m4a",
        "/tmp/clip.MP4",
        "/tmp/report.pdf",
        "/tmp/archive.zip",
        "/tmp/photo.heic",
        "/tmp/deck.pptx",
        "/tmp/notes.md",
    ] {
        assert!(is_safe_os_open(std::path::Path::new(allowed)), "{allowed} should be safe to open");
    }
    for blocked in [
        "/tmp/install.sh",
        "/tmp/run.command",
        "/tmp/setup.exe",
        "/tmp/setup.MSI",
        "/tmp/script.bat",
        "/tmp/script.ps1",
        "/tmp/script.js",
        "/tmp/script.vbs",
        "/tmp/payload.hta",
        "/tmp/payload.sct",
        "/tmp/payload.wsc",
        "/tmp/payload.msc",
        "/tmp/payload.chm",
        "/tmp/payload.application",
        "/tmp/payload.appref-ms",
        "/tmp/payload.msix",
        "/tmp/payload.diagcab",
        "/tmp/payload.iso",
        "/tmp/payload.vhdx",
        "/tmp/payload.mobileconfig",
        "/tmp/macro.docm",
        "/tmp/macro.xlsm",
        "/tmp/page.html",
        "/tmp/payload.pkg",
        "/tmp/Tool.app",
        "/tmp/run.jar",
        "/tmp/a.scpt",
        "/tmp/a.workflow",
        "/tmp/no_extension",
    ] {
        assert!(!is_safe_os_open(std::path::Path::new(blocked)), "{blocked} must not be opened directly");
    }
}

#[test]
fn picture_data_uri_handles_data_and_file_uris() {
    let bg = [0x1D, 0x1D, 0x1B];
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
    let expected = nsh_core::platform::clipboard::data_uri("image/png", &png);
    assert_eq!(picture_data_uri(&expected, bg).unwrap(), expected);

    let path = std::env::temp_dir().join(format!("icebow-copy-test-{}.png", std::process::id()));
    std::fs::write(&path, png).unwrap();
    let file_uri = nsh_core::platform::clipboard::file_url(&path.to_string_lossy());
    assert_eq!(picture_data_uri(&file_uri, bg).unwrap(), expected);
    assert_eq!(picture_data_uri(&path.to_string_lossy(), bg).unwrap(), expected);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn svg_sketches_rasterize_to_png_for_copy_and_save() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 60"><rect x="10" y="10" width="80" height="40" fill="#4f8ef7"/></svg>"##;
    let encoded = format!(
        "data:image/svg+xml,{}",
        svg.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    );
    let (bytes, ext) = picture_bytes(&encoded, [0x1D, 0x1D, 0x1B]).unwrap();
    assert_eq!(ext, "png");
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
    let uri = picture_data_uri(&encoded, [0x1D, 0x1D, 0x1B]).unwrap();
    assert!(uri.starts_with("data:image/png;base64,"));
    assert_eq!(picture_file_name("Architecture: Mobile / Sketch", "png"), "Architecture- Mobile - Sketch.png");
    assert_eq!(picture_file_name("diagram.svg", "png"), "diagram.png");
    assert_eq!(picture_file_name("", "png"), "Picture.png");
}

#[test]
fn a_picture_is_known_as_an_svg_by_its_name_at_an_address() {
    for svg in ["/results/pass/get/key/sketch.svg", "http://localhost:4720/a/b.SVG?size=2", "plan.svg#top"] {
        assert!(drawn_as_svg(svg), "{svg}");
    }
    for other in ["/results/pass/get/key/sketch.png", "/get/key/svg", "a.svg.png", "/get/shot.png?name=a.svg", ""] {
        assert!(!drawn_as_svg(other), "{other}");
    }
}

fn pending_start(seq: u64, shown: bool) -> PendingStart {
    PendingStart {
        seq,
        session: None,
        summary: SessionSummary {
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            project_paths: Vec::new(),
            id: SessionId(STARTING_ID.to_owned()),
            title: "New chat".to_owned(),
            asked: Some("New chat".to_owned()),
            projects: Vec::new(),
            state: SessionState::Running,
            says: "Starting".to_owned(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            team: None,
        },
        shown,
    }
}

#[test]
fn switching_away_from_a_starting_session_prevents_jumping_back_when_it_starts() {
    let w136 = SessionId("w136".to_owned());

    // Still viewing the optimistic starting session (not yet in sessions list): follow and keep
    // the optimistic summary keyed by the real id until `Update::Sessions` arrives.
    let mut starting = Some(pending_start(1, true));
    assert_eq!(resolve_started(&mut starting, &w136, false), (true, Some(1)));
    let pending = starting.as_ref().expect("pending summary kept until sessions list includes it");
    assert_eq!(pending.session.as_ref(), Some(&w136));
    assert_eq!(pending.summary.id, w136);

    // Still viewing the optimistic starting session, and `Update::Sessions` already included it:
    // follow, preserve the started page sequence, and clear `starting`.
    let mut starting = Some(pending_start(2, true));
    assert_eq!(resolve_started(&mut starting, &w136, true), (true, Some(2)));
    assert!(starting.is_none());

    // Already switched away (`shown == false`) before the host answered: do not jump back, and
    // clear `starting` immediately whether or not `Update::Sessions` has arrived yet.
    let mut starting = Some(pending_start(3, false));
    assert_eq!(resolve_started(&mut starting, &w136, false), (false, None));
    assert!(starting.is_none());

    let mut starting = Some(pending_start(4, false));
    assert_eq!(resolve_started(&mut starting, &w136, true), (false, None));
    assert!(starting.is_none());

    // No pending optimistic start (e.g., fork or GitHub start): follow the started session.
    let mut starting = None;
    assert_eq!(resolve_started(&mut starting, &w136, false), (true, None));
    assert!(starting.is_none());
}

#[test]
fn optimistic_start_keeps_one_stable_page_identity_through_started_and_sessions_updates() {
    let starting_id = SessionId(STARTING_ID.to_owned());
    let w164 = SessionId("w164".to_owned());
    let w200 = SessionId("w200".to_owned());

    // Phase 1: optimistic start before `Update::Started`.
    let mut starting = Some(pending_start(7, true));
    let mut started_view: Option<(SessionId, u64)> = None;
    let page = resolve_shown_page(Some(&starting_id), starting.as_ref(), started_view.as_ref());
    assert_eq!(page, Some(ShownPage::Started(7)));
    assert_eq!(
        resolve_page_session_id(&ShownPage::Started(7), starting.as_ref(), started_view.as_ref()),
        Some(starting_id.clone())
    );

    // Phase 2: `Update::Started(w164)` arrives before `Update::Sessions`.
    let (follow, promoted) = resolve_started(&mut starting, &w164, false);
    assert!(follow);
    assert_eq!(promoted, Some(7));
    started_view = promoted.map(|seq| (w164.clone(), seq));
    assert_eq!(
        resolve_shown_page(Some(&w164), starting.as_ref(), started_view.as_ref()),
        Some(ShownPage::Started(7)),
        "page identity must stay Started(7) so NavStack does not slide a second time"
    );
    assert_eq!(
        resolve_page_session_id(&ShownPage::Started(7), starting.as_ref(), started_view.as_ref()),
        Some(w164.clone())
    );

    // Phase 3: `Update::Sessions` includes w164 and clears `starting`.
    starting = None;
    assert_eq!(
        resolve_shown_page(Some(&w164), starting.as_ref(), started_view.as_ref()),
        Some(ShownPage::Started(7)),
        "clearing starting after Update::Sessions must not change the page identity"
    );
    assert_eq!(
        resolve_page_session_id(&ShownPage::Started(7), starting.as_ref(), started_view.as_ref()),
        Some(w164.clone())
    );

    // Leaving w164 clears `started_view`; opening another session or re-opening w164 uses Session(id).
    started_view = None;
    assert_eq!(resolve_shown_page(None, starting.as_ref(), started_view.as_ref()), None);
    assert_eq!(
        resolve_shown_page(Some(&w164), starting.as_ref(), started_view.as_ref()),
        Some(ShownPage::Session(w164.clone()))
    );
    assert_eq!(
        resolve_shown_page(Some(&w200), starting.as_ref(), started_view.as_ref()),
        Some(ShownPage::Session(w200))
    );

    // Order 2: `Update::Sessions` already included w164 when `Update::Started(w164)` arrives.
    let mut starting = Some(pending_start(8, true));
    let (follow, promoted) = resolve_started(&mut starting, &w164, true);
    assert!(follow);
    assert!(starting.is_none());
    let started_view = promoted.map(|seq| (w164.clone(), seq));
    assert_eq!(resolve_shown_page(Some(&w164), starting.as_ref(), started_view.as_ref()), Some(ShownPage::Started(8)));
    assert_eq!(resolve_page_session_id(&ShownPage::Started(8), starting.as_ref(), started_view.as_ref()), Some(w164));
}

#[test]
fn promote_pending_attachments_moves_starting_entry_to_real_session_and_clears_uploading() {
    let starting_id = SessionId(STARTING_ID.to_owned());
    let w222 = SessionId("w222".to_owned());
    let entry = crate::timeline::PendingFirstAttachments {
        uploading: true,
        items: vec![crate::timeline::LocalAttachment {
            name: "Pasted image.png".into(),
            local_path: "/tmp/pasted.png".into(),
            bytes: Some(12_345),
            is_dir: false,
            is_picture: true,
        }],
    };

    let mut pending = HashMap::from([(starting_id.clone(), entry.clone())]);
    assert!(promote_pending_attachments(&mut pending, &w222, false));
    assert!(!pending.contains_key(&starting_id));
    let promoted = pending.get(&w222).expect("promoted to real session id");
    assert!(!promoted.uploading, "upload completed before host assigned a session id");
    assert_eq!(promoted.items, entry.items);

    // If Update::Attached already landed for the real session, promotion drops the pending entry.
    let mut pending = HashMap::from([(starting_id.clone(), entry)]);
    assert!(!promote_pending_attachments(&mut pending, &w222, true));
    assert!(pending.is_empty());
}

#[test]
fn remote_host_refreshes_computers_even_when_devices_event_keeps_same_ids_after_join() {
    let pc = Device { id: DeviceId("pc".into()), name: "ROCKYPC".into(), added_ms: 1, here: true };
    let prev = vec![pc.clone()];
    let next = vec![pc];

    // Local host only needs to re-query when device IDs actually change.
    assert!(!Host::should_refresh_computers_on_devices(false, &prev, &next));
    // Remote client (e.g. iPhone paired to Mac) must re-query so `Call::Join`'s `Event::Devices`
    // immediately reveals the newly joined computer even though `Open::Pair` already added its ID.
    assert!(Host::should_refresh_computers_on_devices(true, &prev, &next));
}

fn session_summary(id: &str, state: SessionState, turns: u64, next: Option<&str>) -> SessionSummary {
    SessionSummary {
        id: SessionId(id.to_owned()),
        state,
        turns,
        next: next.map(str::to_owned),
        ..pending_start(0, true).summary
    }
}

#[test]
fn pending_follow_up_sends_survive_stale_updates_and_clear_on_active_turn_or_rollback() {
    let w1 = SessionId("w1".to_owned());
    let mut pending = HashMap::new();

    // Already running or waiting sessions do not need optimistic follow-up tracking.
    let running = session_summary("w1", SessionState::Running, 3, None);
    assert!(!record_pending_send(&mut pending, &running));
    assert!(pending.is_empty());

    // A resting Done session with a prompt suggestion records the pending follow-up.
    let done = session_summary("w1", SessionState::Done, 3, Some("Run tests"));
    assert!(record_pending_send(&mut pending, &done));
    assert_eq!(pending.get(&w1), Some(&PendingFollowUp { turns_before: 3, in_flight: 1 }));

    // An unrelated Update::Sessions before the host processes Call::Send keeps it active.
    assert!(!has_settled_pending_sends(&pending, std::slice::from_ref(&done)));
    reconcile_pending_sends(&mut pending, std::slice::from_ref(&done));
    assert!(pending.contains_key(&w1));

    // Once the host reports the session running, reconciliation clears the optimistic entry.
    let started = session_summary("w1", SessionState::Running, 4, None);
    assert!(has_settled_pending_sends(&pending, std::slice::from_ref(&started)));
    reconcile_pending_sends(&mut pending, std::slice::from_ref(&started));
    assert!(pending.is_empty());

    // Fast-finishing turn (already Done on a higher turn count) also clears the optimistic entry.
    assert!(record_pending_send(&mut pending, &done));
    let fast_done = session_summary("w1", SessionState::Done, 4, Some("Ship it"));
    assert!(has_settled_pending_sends(&pending, std::slice::from_ref(&fast_done)));
    reconcile_pending_sends(&mut pending, std::slice::from_ref(&fast_done));
    assert!(pending.is_empty());

    // Concurrent follow-ups decrement cleanly on rollback and clear once all fail.
    assert!(record_pending_send(&mut pending, &done));
    assert!(record_pending_send(&mut pending, &done));
    assert_eq!(pending.get(&w1), Some(&PendingFollowUp { turns_before: 3, in_flight: 2 }));
    rollback_pending_send(&mut pending, &w1);
    assert_eq!(pending.get(&w1), Some(&PendingFollowUp { turns_before: 3, in_flight: 1 }));
    rollback_pending_send(&mut pending, &w1);
    assert!(pending.is_empty());

    // Removed sessions clear any pending entry.
    assert!(record_pending_send(&mut pending, &done));
    assert!(has_settled_pending_sends(&pending, &[]));
    reconcile_pending_sends(&mut pending, &[]);
    assert!(pending.is_empty());
}

#[test]
fn pending_role_reconciles_once_matching_role_step_arrives() {
    let peer = HostId("peer-1".into());
    let role_step = |handle: &str, host: Option<HostId>| Step {
        text: "Review diff".into(),
        at: 100,
        seq: 1,
        turn: None,
        by: By::Role,
        about: Vec::new(),
        from: None,
        drawn: None,
        canvas: None,
        plugin_card: None,
        role: Some(icebow_client::RoleRef {
            handle: handle.into(),
            label: "Claude Code".into(),
            agent: "Claude Code".into(),
            child: SessionId("w20".into()),
            host,
            computer: Some("ROCKYPC".into()),
        }),
        spawned: None,
        compacted: None,
        files: Vec::new(),
        mentions: Vec::new(),
        todos: Vec::new(),
        point: None,
        detail: None,
    };
    let mut pending = vec![PendingRole {
        seq: 1,
        handle: "claude".into(),
        agent: "Claude Code".into(),
        asked: "Review diff".into(),
        read_only: true,
        host: Some(peer.clone()),
        computer: Some("ROCKYPC".into()),
        role_steps_before: 1,
        sending_since_ms: 1_000,
    }];

    // Earlier Role step (before role_steps_before) does not clear the new pending consult.
    assert!(!reconcile_pending_roles_with_steps(&mut pending, &[role_step("claude", Some(peer.clone()))]));
    assert_eq!(pending.len(), 1);

    // Different handle or host does not clear it either.
    assert!(!reconcile_pending_roles_with_steps(&mut pending, &[role_step("codex", None), role_step("claude", None)]));
    assert_eq!(pending.len(), 1);

    // Matching new Role step at index >= role_steps_before reconciles cleanly.
    assert!(reconcile_pending_roles_with_steps(
        &mut pending,
        &[role_step("codex", None), role_step("Claude", Some(peer))]
    ));
    assert!(pending.is_empty());
}

#[test]
fn pending_sidecar_messages_reconcile_only_when_follow_up_person_step_lands() {
    let person_step = |text: &str| Step {
        text: text.to_owned(),
        at: 1,
        seq: 1,
        turn: None,
        by: By::Person,
        about: Vec::new(),
        from: None,
        drawn: None,
        canvas: None,
        plugin_card: None,
        role: None,
        spawned: None,
        compacted: None,
        files: Vec::new(),
        mentions: Vec::new(),
        todos: Vec::new(),
        point: None,
        detail: None,
    };
    let mut pending = vec![PendingSidecarMessage {
        seq: 1,
        text: "Apply the patch".into(),
        at_ms: 1_000,
        busy: "Sending\u{2026}".into(),
        person_steps_before: Some(1),
    }];

    // Only the original person step is present: keep the optimistic follow-up message.
    assert!(!reconcile_pending_sidecar_messages_with_steps(&mut pending, &[person_step("Initial check")]));
    assert_eq!(pending.len(), 1);

    // Once the follow-up By::Person step arrives, reconcile cleanly.
    assert!(reconcile_pending_sidecar_messages_with_steps(
        &mut pending,
        &[person_step("Initial check"), person_step("Apply the patch")]
    ));
    assert!(pending.is_empty());

    // When steps were not loaded yet (person_steps_before: None), match on trailing person text.
    let mut unloaded = vec![PendingSidecarMessage {
        seq: 2,
        text: "Follow up on ROCKYPC".into(),
        at_ms: 2_000,
        busy: "Packing context \u{00b7} ROCKYPC\u{2026}".into(),
        person_steps_before: None,
    }];
    assert!(!reconcile_pending_sidecar_messages_with_steps(&mut unloaded, &[person_step("Earlier question")]));
    assert_eq!(unloaded.len(), 1);
    assert!(reconcile_pending_sidecar_messages_with_steps(
        &mut unloaded,
        &[person_step("Earlier question"), person_step("Follow up on ROCKYPC")]
    ));
    assert!(unloaded.is_empty());
}

#[test]
fn hear_steps_keeps_live_saying_across_moments_and_in_place_updates_but_clears_on_commit() {
    let step = |by: By| Step {
        text: String::new(),
        at: 0,
        seq: 0,
        turn: None,
        by,
        about: Vec::new(),
        from: None,
        drawn: None,
        canvas: None,
        plugin_card: None,
        role: None,
        spawned: None,
        compacted: None,
        files: Vec::new(),
        mentions: Vec::new(),
        todos: Vec::new(),
        point: None,
        detail: None,
    };

    // In-place step update (same length) must not wipe live streamed text.
    assert!(!hear::should_clear_saying_on_steps(2, &[step(By::Person), step(By::Agent)]));
    // Appending a moment, todo list, or picture without committing prose must not wipe live text.
    assert!(!hear::should_clear_saying_on_steps(
        1,
        &[step(By::Person), step(By::Moment), step(By::Todos), step(By::Picture)]
    ));
    // Committing prose (`By::AgentSaid`), finishing (`By::Answer`), steering (`By::Person`),
    // compacting, or rewinding (shorter list) clears the transient live saying buffer.
    assert!(hear::should_clear_saying_on_steps(1, &[step(By::Person), step(By::AgentSaid)]));
    assert!(hear::should_clear_saying_on_steps(1, &[step(By::Person), step(By::Answer)]));
    assert!(hear::should_clear_saying_on_steps(1, &[step(By::Person), step(By::Person)]));
    assert!(hear::should_clear_saying_on_steps(1, &[step(By::Person), step(By::Compacted)]));
    assert!(hear::should_clear_saying_on_steps(3, &[step(By::Person)]));
}

#[test]
fn sort_projects_by_recent_orders_by_latest_session_or_added_time_and_preserves_ties() {
    let project = |id: &str, name: &str, added_ms: u64| Project {
        id: ProjectId(id.into()),
        name: name.into(),
        path: format!("/code/{name}"),
        repository: true,
        branch: None,
        github: false,
        github_repo: None,
        forge: None,
        forge_host: None,
        forge_repo: None,
        added_ms,
        logo: None,
        managed: false,
    };
    let session = |id: &str, projects: &[&str], updated_ms: u64| SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
        id: SessionId(id.into()),
        title: String::new(),
        asked: None,
        projects: projects.iter().map(|p| (*p).to_owned()).collect(),
        state: SessionState::Done,
        says: String::new(),
        updated_ms,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 0,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
    };

    let projects = vec![
        (project("p1", "reactive-resume", 10), false),
        (project("p2", "SelectionBar", 10), false),
        (project("p3", "Leaflet", 50), false),
        (project("p4", "Soflow", 40), false),
        (project("p5", "Icebow", 30), true),
        (project("p6", "BrandNew", 950), false),
    ];
    let sessions = vec![
        session("w1", &["Icebow"], 1000),
        session("w2", &["Soflow", "Leaflet"], 800),
        session("w3", &["Soflow"], 900),
        session("w4", &[], 2000),
    ];

    let ranked = send::sort_projects_by_recent(projects, &sessions);
    let summary: Vec<(&str, bool, u64)> =
        ranked.iter().map(|(p, chosen, used)| (p.name.as_str(), *chosen, *used)).collect();
    assert_eq!(
        summary,
        vec![
            ("Icebow", true, 1000),
            ("BrandNew", false, 950),
            ("Soflow", false, 900),
            ("Leaflet", false, 800),
            ("reactive-resume", false, 10),
            ("SelectionBar", false, 10),
        ]
    );
}

#[test]
fn is_syncing_session_steps_waits_for_unsynced_existing_sessions_but_not_optimistic_starts() {
    let mut base = pending_start(1, true).summary;
    // Optimistic placeholder before host assigns an id is never treated as syncing.
    assert!(!is_syncing_session_steps(&base, false, false));

    // Promoted local start stays on its optimistic feed while turn 1 runs.
    base.id = SessionId("w200".into());
    base.state = SessionState::Running;
    base.turns = 1;
    assert!(!is_syncing_session_steps(&base, false, true));

    // A remote/existing session with turns > 0 and no steps yet IS syncing.
    assert!(is_syncing_session_steps(&base, false, false));
    base.state = SessionState::Done;
    assert!(is_syncing_session_steps(&base, false, false));
    assert!(is_syncing_session_steps(&base, false, true), "done session still waits for steps until synced");

    // Once Update::Steps lands, syncing finishes.
    assert!(!is_syncing_session_steps(&base, true, false));

    // Draft / gone sessions with 0 turns do not wait for steps.
    base.turns = 0;
    assert!(!is_syncing_session_steps(&base, false, false));
}

fn test_canvas(scope: CanvasScope, producer: &str, id: &str, focus: CanvasFocus, rev: u64) -> Canvas {
    Canvas {
        id: id.to_owned(),
        producer: producer.to_owned(),
        scope,
        title: id.to_owned(),
        rev,
        html: "<div>ok</div>".to_owned(),
        state: serde_json::json!({}),
        updated_at: rev,
        focus,
        display: icebow_proto::CanvasDisplay::Stage,
        height: None,
        mcp_app: None,
    }
}

#[test]
fn pending_canvas_opens_are_consumed_once_and_never_reopen_after_switching_sessions() {
    let w209 = SessionId("w209".into());
    let w208 = SessionId("w208".into());
    let key_209 = CanvasKey::new(CanvasScope::session(w209.clone()), "agent".into(), "hud".into());
    let key_208 = CanvasKey::new(CanvasScope::session(w208.clone()), "agent".into(), "other".into());
    let canvases = vec![
        test_canvas(CanvasScope::session(w209.clone()), "agent", "hud", CanvasFocus::Auto, 1),
        test_canvas(CanvasScope::session(w208.clone()), "agent", "other", CanvasFocus::Auto, 1),
    ];

    let mut pending = Vec::new();
    queue_pending_canvas(&mut pending, key_209.clone(), false);
    queue_pending_canvas(&mut pending, key_208.clone(), false);

    // Viewing w209 consumes only w209's pending canvas and keeps w208's queued.
    assert_eq!(take_ready_canvases(&mut pending, Some(&w209), &canvases, false), vec![key_209.clone()]);
    assert_eq!(pending, vec![PendingCanvas { key: key_208.clone(), asked: false }]);

    // User closes w209's canvas, switches to w208 (consuming w208's canvas), then switches back to w209:
    // w209 must NOT reopen.
    assert_eq!(take_ready_canvases(&mut pending, Some(&w208), &canvases, false), vec![key_208]);
    assert!(pending.is_empty());
    assert!(take_ready_canvases(&mut pending, Some(&w209), &canvases, false).is_empty());

    // Subsequent updates/replays of an already-known Auto canvas do not re-queue it.
    let mut stored_canvases = canvases;
    let replayed = test_canvas(CanvasScope::session(w209.clone()), "agent", "hud", CanvasFocus::Auto, 2);
    assert_eq!(Host::upsert_canvas(&mut stored_canvases, &replayed), (false, false));
}

#[test]
fn pending_canvas_waits_for_canvas_presence_and_clears_on_removal_or_passive_downgrade() {
    let host_key = CanvasKey::new(CanvasScope::Host, "pulse".into(), "diff".into());
    let mut pending = Vec::new();
    queue_pending_canvas(&mut pending, host_key.clone(), false);

    // Queued before Frame::Canvas arrives (e.g. plugin opener): stays pending until present.
    assert!(take_ready_canvases(&mut pending, None, &[], false).is_empty());
    assert_eq!(pending, vec![PendingCanvas { key: host_key.clone(), asked: false }]);

    // Once present in host canvases, it opens once and is removed from pending.
    let canvases = vec![test_canvas(CanvasScope::Host, "pulse", "diff", CanvasFocus::Auto, 1)];
    assert_eq!(take_ready_canvases(&mut pending, None, &canvases, false), vec![host_key.clone()]);
    assert!(pending.is_empty());
    assert!(take_ready_canvases(&mut pending, None, &canvases, false).is_empty());

    // Removing a still-pending key prevents it from opening later.
    queue_pending_canvas(&mut pending, host_key.clone(), false);
    assert!(remove_pending_canvas_key(&mut pending, &host_key));
    assert!(pending.is_empty());
    assert!(!remove_pending_canvas_key(&mut pending, &host_key));

    // Upgrading an existing Passive canvas to Auto signals became_auto = true.
    let mut stored_canvases = vec![test_canvas(CanvasScope::Host, "pulse", "diff", CanvasFocus::Passive, 1)];
    let promoted = test_canvas(CanvasScope::Host, "pulse", "diff", CanvasFocus::Auto, 2);
    assert_eq!(Host::upsert_canvas(&mut stored_canvases, &promoted), (false, true));
}

#[test]
fn while_quoting_only_a_canvas_the_person_asked_for_opens() {
    let main = SessionId("w-main".into());
    let own = CanvasKey::new(CanvasScope::session(main.clone()), "agent".into(), "redesign".into());
    let asked = CanvasKey::new(CanvasScope::Host, "pulse".into(), "diff".into());
    let canvases = vec![
        test_canvas(CanvasScope::session(main.clone()), "agent", "redesign", CanvasFocus::Auto, 1),
        test_canvas(CanvasScope::Host, "pulse", "diff", CanvasFocus::Auto, 1),
    ];

    let mut pending = Vec::new();
    queue_pending_canvas(&mut pending, own, false);
    queue_pending_canvas(&mut pending, asked.clone(), true);
    // The Canvas asked for comes from the host after, set to open by itself: it is still asked for.
    queue_pending_canvas(&mut pending, asked.clone(), false);

    assert_eq!(take_ready_canvases(&mut pending, Some(&main), &canvases, true), vec![asked]);
    assert!(pending.is_empty(), "the other does not open later either, once the quote is sent");
}

#[test]
fn reconcile_pending_layer_bounds_prevents_stale_snapback_and_clears_on_confirm_or_expiry() {
    use icebow_proto::{
        RexFloatingLayerInfo, RexHostDetail, RexHostState, RexLayoutNode, RexListSnapshot, RexSessionInfo,
        RexWindowInfo,
    };

    let make_list = |bounds: Option<[f32; 4]>| RexListSnapshot {
        hosts: vec![RexHostDetail {
            id: "studio".into(),
            label: "Studio".into(),
            state: RexHostState::Connected,
            sessions: vec![RexSessionInfo {
                session_id: "sess:1".into(),
                label: "dev".into(),
                active_window_id: Some("win:1".into()),
                windows: vec![RexWindowInfo {
                    window_id: "win:1".into(),
                    label: String::new(),
                    focused_block_id: Some("b2".into()),
                    zoomed_block_id: None,
                    layout: Some(RexLayoutNode::Block { block_id: "b1".into() }),
                    block_ids: vec!["b1".into(), "b2".into()],
                    floating_layers: bounds
                        .map(|b| {
                            vec![RexFloatingLayerInfo {
                                layer_id: "layer:1".into(),
                                bounds: b,
                                minimized: false,
                                layout: Some(RexLayoutNode::Block { block_id: "b2".into() }),
                                block_ids: vec!["b2".into()],
                            }]
                        })
                        .unwrap_or_default(),
                }],
                blocks: Vec::new(),
            }],
            ..RexHostDetail::default()
        }],
        rex_reply_hint: String::new(),
    };

    let committed = [0.25, 0.20, 0.50, 0.55];
    let mut pending = rex::PendingRexQueue::default();
    pending.push(
        "studio".into(),
        "sess:1".into(),
        1000.0,
        rex::pending::PendingRexOp::ResizeLayer { layer_id: "layer:1".into(), bounds: committed },
    );

    // Stale refresh with older bounds is overridden to keep the committed position.
    let mut stale = make_list(Some([0.10, 0.10, 0.50, 0.55]));
    assert!(pending.reconcile(&mut stale, 1200.0).is_empty());
    assert_eq!(stale.hosts[0].sessions[0].windows[0].floating_layers[0].bounds, committed);
    assert_eq!(pending.len(), 1);

    // Confirmed refresh with matching bounds clears the pending hold.
    let mut confirmed = make_list(Some([0.2504, 0.1997, 0.50, 0.55]));
    assert!(pending.reconcile(&mut confirmed, 1300.0).is_empty());
    assert!(pending.is_empty());

    // Expired hold yields to authoritative server bounds.
    pending.push(
        "studio".into(),
        "sess:1".into(),
        1000.0,
        rex::pending::PendingRexOp::ResizeLayer { layer_id: "layer:1".into(), bounds: committed },
    );
    let mut after_ttl = make_list(Some([0.05, 0.05, 0.50, 0.55]));
    assert!(pending.reconcile(&mut after_ttl, 3000.0).is_empty());
    assert_eq!(after_ttl.hosts[0].sessions[0].windows[0].floating_layers[0].bounds, [0.05, 0.05, 0.50, 0.55]);
    assert!(pending.is_empty());

    // Disappearing layer (docked/closed) drops the pending entry cleanly.
    pending.push(
        "studio".into(),
        "sess:1".into(),
        1000.0,
        rex::pending::PendingRexOp::ResizeLayer { layer_id: "layer:1".into(), bounds: committed },
    );
    let mut docked = make_list(None);
    assert!(pending.reconcile(&mut docked, 1100.0).is_empty());
    assert!(pending.is_empty());
}

#[test]
fn reconcile_pending_split_ratios_prevents_stale_snapback_and_clears_on_confirm_or_expiry() {
    use icebow_proto::{
        RexHostDetail, RexHostState, RexLayoutNode, RexListSnapshot, RexSessionInfo, RexSplitDirection, RexWindowInfo,
    };

    let make_list = |outer_ratio: Option<f32>, inner_ratio: f32| RexListSnapshot {
        hosts: vec![RexHostDetail {
            id: "studio".into(),
            label: "Studio".into(),
            state: RexHostState::Connected,
            sessions: vec![RexSessionInfo {
                session_id: "sess:1".into(),
                label: "dev".into(),
                active_window_id: Some("win:1".into()),
                windows: vec![RexWindowInfo {
                    window_id: "win:1".into(),
                    label: String::new(),
                    focused_block_id: Some("b1".into()),
                    zoomed_block_id: None,
                    layout: Some(match outer_ratio {
                        Some(ratio) => RexLayoutNode::Split {
                            split_id: "sp:outer".into(),
                            direction: RexSplitDirection::Horizontal,
                            ratio,
                            before: Box::new(RexLayoutNode::Block { block_id: "b1".into() }),
                            after: Box::new(RexLayoutNode::Split {
                                split_id: "sp:inner".into(),
                                direction: RexSplitDirection::Vertical,
                                ratio: inner_ratio,
                                before: Box::new(RexLayoutNode::Block { block_id: "b2".into() }),
                                after: Box::new(RexLayoutNode::Block { block_id: "b3".into() }),
                            }),
                        },
                        None => RexLayoutNode::Block { block_id: "b1".into() },
                    }),
                    block_ids: if outer_ratio.is_some() {
                        vec!["b1".into(), "b2".into(), "b3".into()]
                    } else {
                        vec!["b1".into()]
                    },
                    floating_layers: Vec::new(),
                }],
                blocks: Vec::new(),
            }],
            ..RexHostDetail::default()
        }],
        rex_reply_hint: String::new(),
    };

    let outer_ratio_of = |list: &RexListSnapshot| match list.hosts[0].sessions[0].windows[0].layout.as_ref() {
        Some(RexLayoutNode::Split { ratio, .. }) => Some(*ratio),
        _ => None,
    };
    let inner_ratio_of = |list: &RexListSnapshot| match list.hosts[0].sessions[0].windows[0].layout.as_ref() {
        Some(RexLayoutNode::Split { after, .. }) => match after.as_ref() {
            RexLayoutNode::Split { ratio, .. } => Some(*ratio),
            _ => None,
        },
        _ => None,
    };

    let committed = 0.68_f32;
    let mut pending = rex::PendingRexQueue::default();
    let push_split = |q: &mut rex::PendingRexQueue| {
        q.push(
            "studio".into(),
            "sess:1".into(),
            1000.0,
            rex::pending::PendingRexOp::ResizeSplit {
                before_block: "b1".into(),
                after_block: "b2".into(),
                direction: RexSplitDirection::Horizontal,
                ratio: committed,
            },
        );
    };
    push_split(&mut pending);

    // Stale refresh with older ratio is overridden to keep the committed divider position
    // without touching unrelated nested splits.
    let mut stale = make_list(Some(0.45), 0.35);
    assert!(pending.reconcile(&mut stale, 1200.0).is_empty());
    assert_eq!(outer_ratio_of(&stale), Some(committed));
    assert_eq!(inner_ratio_of(&stale), Some(0.35));
    assert_eq!(pending.len(), 1);

    // Confirmed refresh with matching ratio clears the pending hold.
    let mut confirmed = make_list(Some(0.6804), 0.35);
    assert!(pending.reconcile(&mut confirmed, 1300.0).is_empty());
    assert!(pending.is_empty());

    // Expired hold yields to authoritative server ratio.
    push_split(&mut pending);
    let mut after_ttl = make_list(Some(0.30), 0.35);
    assert!(pending.reconcile(&mut after_ttl, 3000.0).is_empty());
    assert_eq!(outer_ratio_of(&after_ttl), Some(0.30));
    assert!(pending.is_empty());

    // Disappearing split (unsplit/closed pane) drops the pending entry cleanly.
    push_split(&mut pending);
    let mut unsplit = make_list(None, 0.35);
    assert!(pending.reconcile(&mut unsplit, 1100.0).is_empty());
    assert!(pending.is_empty());
}

#[test]
fn pending_rex_queue_reconciles_layout_ops_and_flushes_synthetic_float_edits() {
    use icebow_proto::{
        Call, RexBlockInfo, RexFloatingLayerInfo, RexHostDetail, RexHostState, RexLayoutNode, RexListSnapshot,
        RexSessionInfo, RexSplitDirection, RexSplitSide, RexWindowInfo,
    };

    let make_two_pane_list = |zoomed: Option<&str>, b2_floating: Option<(&str, [f32; 4], bool)>| {
        let (layout, floating_layers) = match b2_floating {
            Some((layer_id, bounds, minimized)) => (
                Some(RexLayoutNode::Block { block_id: "b1".into() }),
                vec![RexFloatingLayerInfo {
                    layer_id: layer_id.into(),
                    bounds,
                    minimized,
                    layout: Some(RexLayoutNode::Block { block_id: "b2".into() }),
                    block_ids: vec!["b2".into()],
                }],
            ),
            None => (
                Some(RexLayoutNode::Split {
                    split_id: "sp:1".into(),
                    direction: RexSplitDirection::Horizontal,
                    ratio: 0.5,
                    before: Box::new(RexLayoutNode::Block { block_id: "b1".into() }),
                    after: Box::new(RexLayoutNode::Block { block_id: "b2".into() }),
                }),
                Vec::new(),
            ),
        };
        RexListSnapshot {
            hosts: vec![RexHostDetail {
                id: "studio".into(),
                label: "Studio".into(),
                state: RexHostState::Connected,
                sessions: vec![RexSessionInfo {
                    session_id: "sess:1".into(),
                    label: "dev".into(),
                    active_window_id: Some("win:1".into()),
                    windows: vec![RexWindowInfo {
                        window_id: "win:1".into(),
                        label: String::new(),
                        focused_block_id: Some("b1".into()),
                        zoomed_block_id: zoomed.map(str::to_owned),
                        layout,
                        block_ids: vec!["b1".into(), "b2".into()],
                        floating_layers,
                    }],
                    blocks: vec![
                        RexBlockInfo { block_id: "b1".into(), ..RexBlockInfo::default() },
                        RexBlockInfo { block_id: "b2".into(), ..RexBlockInfo::default() },
                    ],
                }],
                ..RexHostDetail::default()
            }],
            rex_reply_hint: String::new(),
        }
    };

    // 1. FloatPane + mid-flight bounds & minimize edit on synthetic `pending-float-b2`.
    let mut pending = rex::PendingRexQueue::default();
    let default_bounds = [0.16, 0.14, 0.68, 0.70];
    let dragged_bounds = [0.30, 0.22, 0.50, 0.55];
    pending.push(
        "studio".into(),
        "sess:1".into(),
        1000.0,
        rex::pending::PendingRexOp::FloatPane {
            block: "b2".into(),
            bounds: default_bounds,
            minimized: false,
            dirty_bounds: false,
            dirty_minimized: None,
            dirty_raised: false,
        },
    );
    assert!(pending.update_pending_float_bounds("studio", "sess:1", "b2", dragged_bounds, 1050.0));
    assert!(pending.update_pending_float_state("studio", "sess:1", "b2", true, false, 1080.0));

    // Stale snapshot where b2 is still tiled replays the float with the user's edited bounds/state.
    let mut stale_tiled = make_two_pane_list(None, None);
    assert!(pending.reconcile(&mut stale_tiled, 1100.0).is_empty());
    let win = &stale_tiled.hosts[0].sessions[0].windows[0];
    assert_eq!(win.floating_layers.len(), 1);
    assert_eq!(win.floating_layers[0].bounds, dragged_bounds);
    assert!(win.floating_layers[0].minimized);
    assert_eq!(pending.len(), 1);

    // Server confirms float with real `layer:42` at default bounds -> overrides immediately AND
    // returns follow-up RPCs to commit dragged_bounds + minimized on `layer:42`.
    let mut server_floated = make_two_pane_list(None, Some(("layer:42", default_bounds, false)));
    let follow_ups = pending.reconcile(&mut server_floated, 1150.0);
    let win = &server_floated.hosts[0].sessions[0].windows[0];
    assert_eq!(win.floating_layers[0].layer_id, "layer:42");
    assert_eq!(win.floating_layers[0].bounds, dragged_bounds);
    assert!(win.floating_layers[0].minimized);
    assert_eq!(follow_ups.len(), 2);
    assert!(matches!(
        &follow_ups[0],
        Call::RexResizeLayer { layer_id, bounds, .. } if layer_id == "layer:42" && *bounds == dragged_bounds
    ));
    assert!(matches!(
        &follow_ups[1],
        Call::RexSetLayerState { layer_id, minimized: true, focus: false, .. } if layer_id == "layer:42"
    ));
    assert_eq!(pending.len(), 2);

    // Once server confirms `layer:42` bounds + minimized state, follow-up holds clear.
    let mut confirmed_float = make_two_pane_list(None, Some(("layer:42", dragged_bounds, true)));
    assert!(pending.reconcile(&mut confirmed_float, 1200.0).is_empty());
    assert!(pending.is_empty());

    // 2. ZoomPane prevents stale unzoomed refresh from flashing back.
    pending.push(
        "studio".into(),
        "sess:1".into(),
        2000.0,
        rex::pending::PendingRexOp::ZoomPane { block: "b1".into(), zoomed: Some("b1".into()) },
    );
    let mut stale_unzoomed = make_two_pane_list(None, None);
    pending.reconcile(&mut stale_unzoomed, 2050.0);
    assert_eq!(stale_unzoomed.hosts[0].sessions[0].windows[0].zoomed_block_id.as_deref(), Some("b1"));
    assert_eq!(pending.len(), 1);
    let mut confirmed_zoom = make_two_pane_list(Some("b1"), None);
    pending.reconcile(&mut confirmed_zoom, 2100.0);
    assert!(pending.is_empty());

    // 3. SwapPanes and MovePane replay against stale snapshots and clear on confirm.
    pending.push(
        "studio".into(),
        "sess:1".into(),
        3000.0,
        rex::pending::PendingRexOp::SwapPanes {
            block: "b1".into(),
            other_block: "b2".into(),
            expected_indices: (1, 0),
        },
    );
    let mut stale_order = make_two_pane_list(None, None);
    pending.reconcile(&mut stale_order, 3050.0);
    assert_eq!(stale_order.hosts[0].sessions[0].windows[0].block_ids, vec!["b2", "b1"]);
    assert_eq!(pending.len(), 1);
    pending.reconcile(&mut stale_order, 3100.0);
    assert!(pending.is_empty());

    pending.push(
        "studio".into(),
        "sess:1".into(),
        4000.0,
        rex::pending::PendingRexOp::MovePane {
            block: "b2".into(),
            anchor_block: "b1".into(),
            direction: RexSplitDirection::Vertical,
            side: RexSplitSide::Before,
        },
    );
    let mut stale_horiz = make_two_pane_list(None, None);
    pending.reconcile(&mut stale_horiz, 4050.0);
    assert_eq!(stale_horiz.hosts[0].sessions[0].windows[0].block_ids, vec!["b2", "b1"]);
    assert!(matches!(
        stale_horiz.hosts[0].sessions[0].windows[0].layout,
        Some(RexLayoutNode::Split { direction: RexSplitDirection::Vertical, .. })
    ));
    assert_eq!(pending.len(), 1);
    pending.reconcile(&mut stale_horiz, 4100.0);
    assert!(pending.is_empty());

    // 4. ClosePane keeps closed block hidden across stale refresh and clears once absent.
    pending.push(
        "studio".into(),
        "sess:1".into(),
        5000.0,
        rex::pending::PendingRexOp::ClosePane { block: "b2".into() },
    );
    let mut stale_with_b2 = make_two_pane_list(None, None);
    pending.reconcile(&mut stale_with_b2, 5050.0);
    assert_eq!(stale_with_b2.hosts[0].sessions[0].windows[0].block_ids, vec!["b1"]);
    assert_eq!(pending.len(), 1);
    pending.reconcile(&mut stale_with_b2, 5100.0);
    assert!(pending.is_empty());
}

#[test]
fn remote_host_hydrates_local_cache_on_cold_start_and_clears_on_unpair() -> Result<(), String> {
    use icebow_client::{By, Link, Step, Update};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn CacheHydrationHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-host-hydrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();

        let host_id = HostId("c".repeat(64));
        icebow_link::pair_with(&home, &host_id, &["127.0.0.1:4433".into()], "RockyMac").unwrap();

        let sid = SessionId("w77".into());
        let cached_summary = SessionSummary {
            id: sid.clone(),
            title: "Cached session".into(),
            asked: None,
            projects: vec!["Icebow".into()],
            state: SessionState::Done,
            says: "All done.".into(),
            updated_ms: 5_000,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: "Antigravity".into(),
            agents: Vec::new(),
            since_ms: 4_000,
            turns: 1,
            archived: false,
            created_ms: 1_000,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            team: None,
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            project_paths: Vec::new(),
        };
        let cached_project = Project {
            id: ProjectId("p1".into()),
            name: "Icebow".into(),
            path: "/code/Icebow".into(),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 100,
            logo: None,
            managed: false,
        };
        let cached_step = Step {
            text: "Cached reply".into(),
            by: By::AgentSaid,
            about: Vec::new(),
            from: None,
            drawn: None,
            canvas: None,
            plugin_card: None,
            role: None,
            spawned: None,
            compacted: None,
            detail: None,
            files: Vec::new(),
            mentions: Vec::new(),
            todos: Vec::new(),
            at: 2_000,
            seq: 1,
            turn: None,
            point: None,
        };
        let mut steps = HashMap::new();
        steps.insert(sid.clone(), Arc::new(vec![cached_step]));
        let guard = AtomicU64::new(1);
        let step_cache = cache::StepJsonCache::default();
        cache::build_and_save_if_current(
            &step_cache,
            &home,
            Some(host_id.clone()),
            Some("RockyMac".into()),
            vec![cached_summary.clone()],
            vec![cached_project],
            None,
            steps,
            &guard,
            1,
        );

        let shown = signal(home.clone());
        let shared = Shared::new(shown);
        let host = Host::start_test_with_cache(Place::Elsewhere { home: home.clone(), code: None }, shared);

        // Immediately hydrated before any network connection.
        assert!(!host.connected());
        assert!(!host.sessions_heard());
        assert_eq!(host.host_name().as_deref(), Some("RockyMac"));
        assert!(host.has_sessions());
        assert_eq!(host.sessions().len(), 1);
        assert_eq!(host.sessions()[0].title, "Cached session");
        assert_eq!(host.projects().len(), 1);
        assert!(!host.is_syncing_steps(&cached_summary), "cached timeline skips loading state");

        // Live snapshot replaces cached sessions cleanly and marks sessions_heard = true.
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            title: "Live session".into(),
            ..cached_summary.clone()
        }]));
        assert!(host.sessions_heard());
        assert_eq!(host.sessions()[0].title, "Live session");

        // Unpairing clears in-memory state and removes the disk cache file.
        host.hear_for_test(Update::Link(Link::Unpaired));
        assert!(!host.has_sessions());
        assert_eq!(cache::load(&home, Some(&host_id)), None);

        host.end();
        let _ = std::fs::remove_dir_all(&home);
        view().child(text("hydrated-ok"))
    }

    let mut cfg = EngineConfig::new(Root::of::<CacheHydrationHarness>());
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:hydrated-ok")?;
    Ok(())
}

#[test]
fn a_session_that_stops_or_goes_is_heard_by_what_looks_it_up_again() -> Result<(), String> {
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn StoppedSessionHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-stopped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::new(signal(home.clone()));
        let host = Host::start_test_with_cache(Place::Elsewhere { home: home.clone(), code: None }, shared);

        let id = SessionId("w1".to_owned());
        let hear = move |state| host.hear_for_test(Update::Sessions(vec![session_summary("w1", state, 1, None)]));
        let busy = {
            let id = id.clone();
            move |doing: &str| {
                host.fleeting_signal(&id).set(Fleeting { busy: Some(doing.to_owned()), ..Fleeting::default() })
            }
        };
        hear(SessionState::Running);
        busy("Making its worktree");

        // As a page of the session does, this finds its signals anew each time one of them changes. One
        // that panics is caught here, while in a browser it ends the app, so those cut short are counted.
        let seen = signal(None);
        let cut_short = stored(0);
        effect(move || {
            cut_short.with(|n| *n += 1);
            let state = host.session_signal(&id).get().map(|session| session.state);
            let busy = host.fleeting_signal(&id).get().busy.is_some();
            let steps = host.steps_signal(&id).get().is_some();
            seen.set(Some((state, busy, steps)));
            cut_short.with(|n| *n -= 1);
        });

        // Heard as from a host, once what is shown is up.
        let heard = signal(false);
        host.spawn_task(async move {
            let last = move || seen.get_untracked();
            assert_eq!(last(), Some((Some(SessionState::Running), true, false)));

            hear(SessionState::Stopped);
            assert_eq!(last(), Some((Some(SessionState::Stopped), false, false)));

            hear(SessionState::Running);
            busy("Working");
            host.hear_for_test(Update::Sessions(Vec::new()));
            assert_eq!(last(), Some((None, false, false)));

            hear(SessionState::Running);
            assert_eq!(last(), Some((Some(SessionState::Running), false, false)), "followed again once it is back");

            host.forget_sessions_and_drafts();
            assert_eq!(last(), Some((None, false, false)));
            assert_eq!(cut_short.get(), 0);
            host.end();
            let _ = std::fs::remove_dir_all(&home);
            heard.set(true);
        });
        view().child(when(move || heard.get(), || text("stopped-ok")))
    }

    let mut cfg = EngineConfig::new(Root::of::<StoppedSessionHarness>());
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:stopped-ok")
}

#[test]
fn rex_watch_resync_and_dropped_unwatch_force_fresh_snapshot() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn RexWatchResyncHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-rex-resync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host_id = HostId("d".repeat(64));
        icebow_link::pair_with(&home, &host_id, &["127.0.0.1:4433".into()], "RockyMac").unwrap();

        let shown = signal(home.clone());
        let shared = Shared::new(shown);
        let host = Host::start_test_with_cache(Place::Elsewhere { home: home.clone(), code: None }, shared);
        host.hear_for_test(Update::Link(Link::Connected));

        let key = ("rockymac-rex".to_owned(), "default".to_owned(), "block:1".to_owned());

        // Simulate a live watch whose unwatch fails to flush (e.g. mobile background suspension):
        // `rex_watch(None)` must mark `unwatch_may_have_dropped = true` so the next watch forces a
        // fresh `GHOSTSNP` snapshot instead of hitting a stale `Connection.rex_watches` entry.
        host.rex_cache().update(|r| {
            r.pane_live = true;
            r.pane_target = Some(key.clone());
            r.watched_keys = vec![key.clone()];
        });
        host.rex_watch(None);
        assert!(host.rex_cache().with_untracked(|r| !r.pane_live && r.unwatch_may_have_dropped));

        // The next watch consumes `unwatch_may_have_dropped` (upgrading to `force_refresh: true`)
        // and records `pane_target` / `watched_keys`.
        host.rex_watch_window(Some((key.0.clone(), key.1.clone(), key.2.clone(), vec![key.2.clone()], Some(120))));
        assert!(
            host.rex_cache().with_untracked(|r| !r.unwatch_may_have_dropped && r.pane_target.as_ref() == Some(&key))
        );

        // `rex_resync_watch` clears `unwatch_may_have_dropped` and re-triggers `start_rex_watch`
        // even when `pane_live` is already true with the same target and watched keys.
        host.rex_cache().update(|r| {
            r.pane_live = true;
            r.unwatch_may_have_dropped = true;
        });
        host.rex_resync_watch();
        assert!(host.rex_cache().with_untracked(|r| !r.unwatch_may_have_dropped));

        // Disconnecting clears transient flags cleanly.
        host.rex_cache().update(|r| {
            r.pane_live = true;
            r.unwatch_may_have_dropped = true;
        });
        host.hear_for_test(Update::Link(Link::Lost("sleep".into())));
        assert!(host.rex_cache().with_untracked(|r| !r.pane_live && !r.unwatch_may_have_dropped));

        host.end();
        let _ = std::fs::remove_dir_all(&home);
        view().child(text("rex-resync-ok"))
    }

    let mut cfg = EngineConfig::new(Root::of::<RexWatchResyncHarness>());
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:rex-resync-ok")?;
    Ok(())
}

#[test]
fn rex_add_pane_splices_split_atomically_and_reconciles_stale_snapshots() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use icebow_proto::{
        RexAddMode, RexBlockInfo, RexHostDetail, RexHostState, RexLayoutNode, RexListSnapshot, RexSessionInfo,
        RexSplitDirection, RexStartOutcome, RexWindowInfo,
    };
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn RexAddSplitHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-rex-add-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host_id = HostId("e".repeat(64));
        icebow_link::pair_with(&home, &host_id, &["127.0.0.1:4433".into()], "RockyMac").unwrap();

        let shown = signal(home.clone());
        let shared = Shared::new(shown);
        let host = Host::start_test_with_cache(Place::Elsewhere { home: home.clone(), code: None }, shared);
        host.hear_for_test(Update::Link(Link::Connected));

        let initial_list = RexListSnapshot {
            hosts: vec![RexHostDetail {
                id: "rockymac-rex".into(),
                label: "RockyMac".into(),
                host: "rockymac-rex.ts.net".into(),
                port: 443,
                enabled: true,
                state: RexHostState::Connected,
                sessions: vec![RexSessionInfo {
                    session_id: "sess:local".into(),
                    label: "Local".into(),
                    blocks: vec![RexBlockInfo {
                        block_id: "block:1".into(),
                        label: "shell".into(),
                        creator_name: "com.superlogical.terminal".into(),
                        pwd: Some("/Users/shibang/Code/Icebow".into()),
                        ..RexBlockInfo::default()
                    }],
                    active_window_id: Some("win:1".into()),
                    windows: vec![RexWindowInfo {
                        window_id: "win:1".into(),
                        label: "shell".into(),
                        focused_block_id: Some("block:1".into()),
                        zoomed_block_id: None,
                        layout: Some(RexLayoutNode::Block { block_id: "block:1".into() }),
                        block_ids: vec!["block:1".into()],
                        floating_layers: Vec::new(),
                    }],
                }],
                ..RexHostDetail::default()
            }],
            rex_reply_hint: String::new(),
        };
        host.rex_list().set(Some(initial_list.clone()));

        // 0. Calling `rex_add_pane` when no daemon socket accepts the call clears `adding_pane`
        // and does not leave a stale pending intent behind.
        host.rex_add_pane(
            "rockymac-rex".into(),
            "sess:local".into(),
            Some("block:1".into()),
            Some("/Users/shibang/Code/Icebow".into()),
            RexAddMode::SplitRight,
        );
        assert!(host.rex_cache().with_untracked(|r| !r.adding_pane));

        // 1. Recording an in-flight SplitRight intent and delivering `Update::RexPaneAdded` with an
        // empty `block_label` (older daemon payload) must splice the split immediately and fill
        // `block_label = "shell"` before `added_seq` increments.
        host.rex_pending_ops.with(|pending| {
            pending.push_add_intent(
                "rockymac-rex".into(),
                "sess:local".into(),
                Some("block:1".into()),
                Some("/Users/shibang/Code/Icebow".into()),
                RexAddMode::SplitRight,
                nsh_core::time::unix_ms(),
            );
        });
        host.hear_for_test(Update::RexPaneAdded(Box::new(RexStartOutcome {
            host_id: "rockymac-rex".into(),
            host: "RockyMac".into(),
            session_id: "sess:local".into(),
            session_label: "Local".into(),
            block_id: "block:23e2a2d5-1d44-79e3-9e34-01a26a47170e".into(),
            block_label: String::new(),
            add_mode: Some(RexAddMode::SplitRight),
            ..RexStartOutcome::default()
        })));

        let last_added = host.rex_cache().with_untracked(|r| r.last_added.clone()).expect("last_added present");
        assert_eq!(last_added.block_label, "shell");

        let assert_two_pane_split = |label: &str| {
            host.rex_list().with_untracked(|list| {
                let s = &list.as_ref().expect(label).hosts[0].sessions[0];
                assert_eq!(s.blocks.len(), 2, "{label}: expected 2 blocks");
                assert_eq!(s.blocks[1].label, "shell", "{label}: new block label");
                let win = &s.windows[0];
                assert_eq!(
                    win.focused_block_id.as_deref(),
                    Some("block:23e2a2d5-1d44-79e3-9e34-01a26a47170e"),
                    "{label}: focus updated"
                );
                assert!(
                    matches!(
                        &win.layout,
                        Some(RexLayoutNode::Split {
                            direction: RexSplitDirection::Horizontal,
                            before,
                            after,
                            ..
                        }) if matches!(before.as_ref(), RexLayoutNode::Block { block_id } if block_id == "block:1")
                            && matches!(after.as_ref(), RexLayoutNode::Block { block_id } if block_id == "block:23e2a2d5-1d44-79e3-9e34-01a26a47170e")
                    ),
                    "{label}: expected horizontal split layout, got {:?}",
                    win.layout
                );
            });
        };
        assert_two_pane_split("immediate after RexPaneAdded");

        // 2. Both a stale `RexList` lacking the block AND a partial `RexList` whose `blocks`
        // already includes the new block while `windows` still holds the old unsplit tree must
        // preserve the spliced split instead of snapping back.
        host.hear_for_test(Update::RexList(Box::new(initial_list.clone())));
        assert_two_pane_split("after stale RexList");

        let mut partial_list = initial_list.clone();
        partial_list.hosts[0].sessions[0].blocks.push(RexBlockInfo {
            block_id: "block:23e2a2d5-1d44-79e3-9e34-01a26a47170e".into(),
            label: "shell".into(),
            creator_name: "com.superlogical.terminal".into(),
            ..RexBlockInfo::default()
        });
        host.hear_for_test(Update::RexList(Box::new(partial_list)));
        assert_two_pane_split("after partial RexList with block but old window layout");

        // 3. Chained SplitDown on the newly added right pane splices cleanly inside the right leaf.
        host.rex_pending_ops.with(|pending| {
            pending.push_add_intent(
                "rockymac-rex".into(),
                "sess:local".into(),
                Some("block:23e2a2d5-1d44-79e3-9e34-01a26a47170e".into()),
                Some("/Users/shibang/Code/Icebow".into()),
                RexAddMode::SplitDown,
                nsh_core::time::unix_ms(),
            );
        });
        host.hear_for_test(Update::RexPaneAdded(Box::new(RexStartOutcome {
            host_id: "rockymac-rex".into(),
            host: "RockyMac".into(),
            session_id: "sess:local".into(),
            session_label: "Local".into(),
            block_id: "block:1a2ae2d5-1674-7742-a47c-4b0a97b9dc4f".into(),
            block_label: "shell".into(),
            add_mode: Some(RexAddMode::SplitDown),
            ..RexStartOutcome::default()
        })));
        host.rex_list().with_untracked(|list| {
            let s = &list.as_ref().unwrap().hosts[0].sessions[0];
            assert_eq!(s.blocks.len(), 3);
            assert_eq!(s.windows[0].block_ids.len(), 3);
            assert!(matches!(
                &s.windows[0].layout,
                Some(RexLayoutNode::Split {
                    direction: RexSplitDirection::Horizontal,
                    after,
                    ..
                }) if matches!(after.as_ref(), RexLayoutNode::Split { direction: RexSplitDirection::Vertical, .. })
            ));
        });

        // 4. Confirming snapshot containing all 3 blocks in `windows` clears pending AddPane ops.
        let confirmed = host.rex_list().get_untracked().unwrap();
        host.hear_for_test(Update::RexList(Box::new(confirmed)));
        assert!(host.rex_pending_ops.with(|p| p.is_empty()));

        // 5. When a requested SplitRight falls back to `session.new_window` on the daemon,
        // `add_mode: Some(RexAddMode::Window)` opens a new tab immediately instead of a fake split,
        // and closing that synthetic `pending-win-*` routes to `rex_close_pane` on the real block.
        host.rex_pending_ops.with(|pending| {
            pending.push_add_intent(
                "rockymac-rex".into(),
                "sess:local".into(),
                Some("block:1".into()),
                None,
                RexAddMode::SplitRight,
                nsh_core::time::unix_ms(),
            );
        });
        host.hear_for_test(Update::RexPaneAdded(Box::new(RexStartOutcome {
            host_id: "rockymac-rex".into(),
            host: "RockyMac".into(),
            session_id: "sess:local".into(),
            session_label: "Local".into(),
            block_id: "block:fallback-win".into(),
            block_label: "shell".into(),
            add_mode: Some(RexAddMode::Window),
            ..RexStartOutcome::default()
        })));
        let pending_win_id = host.rex_list().with_untracked(|list| {
            let s = &list.as_ref().unwrap().hosts[0].sessions[0];
            assert_eq!(s.windows.len(), 2, "fallback must open a new window, not a split");
            assert_eq!(s.windows[1].window_id, "pending-win-block:fallback-win");
            s.windows[1].window_id.clone()
        });
        host.rex_close_window("rockymac-rex".into(), "sess:local".into(), pending_win_id);
        host.rex_list().with_untracked(|list| {
            let s = &list.as_ref().unwrap().hosts[0].sessions[0];
            assert_eq!(s.windows.len(), 1, "closing pending-win removes the fallback window via its block_id");
            assert!(!s.blocks.iter().any(|b| b.block_id == "block:fallback-win"));
        });

        host.end();
        let _ = std::fs::remove_dir_all(&home);
        view().child(text("rex-add-split-ok"))
    }

    let mut cfg = EngineConfig::new(Root::of::<RexAddSplitHarness>());
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:rex-add-split-ok")?;
    Ok(())
}

#[test]
fn hear_settings_prunes_removed_and_disabled_rex_hosts_immediately() -> Result<(), Box<dyn std::error::Error>> {
    use icebow_client::Update;
    use icebow_proto::{HostSettings, RexHostDetail, RexHostState, RexHostStatus, RexListSnapshot};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn RexPruneHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-rex-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::new(signal(home.clone()));
        let host = Host::start_test(Place::Here(home.clone()), shared);

        let status = |id: &str, enabled: bool| RexHostStatus {
            id: id.into(),
            label: id.into(),
            host: format!("{id}.tail.ts.net"),
            enabled,
            state: if enabled { RexHostState::Connected } else { RexHostState::Disconnected },
            ..RexHostStatus::default()
        };
        let detail = |id: &str| RexHostDetail {
            id: id.into(),
            label: id.into(),
            host: format!("{id}.tail.ts.net"),
            enabled: true,
            state: RexHostState::Connected,
            ..RexHostDetail::default()
        };

        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            rex_hosts: vec![status("mac-rex", true), status("cloud-rex", true)],
            ..HostSettings::default()
        })));
        host.rex_list().set(Some(RexListSnapshot {
            hosts: vec![detail("mac-rex"), detail("cloud-rex")],
            ..RexListSnapshot::default()
        }));
        assert!(host.rex_shown());
        assert!(host.rex_has_host("mac-rex"));
        assert!(host.rex_has_host("cloud-rex"));

        // Removing `mac-rex` and pausing `cloud-rex` prunes `mac-rex` and marks `cloud-rex`
        // disconnected in `rex_list` without waiting for a separate `RexList` round-trip.
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            rex_hosts: vec![status("cloud-rex", false)],
            ..HostSettings::default()
        })));
        assert!(host.rex_shown());
        assert!(!host.rex_has_host("mac-rex"));
        assert!(host.rex_has_host("cloud-rex"));
        assert!(host.rex_host_disabled("cloud-rex"));
        host.rex_list().with_untracked(|list| {
            let hosts = &list.as_ref().expect("remaining host kept in rex_list").hosts;
            assert_eq!(hosts.len(), 1);
            assert_eq!(hosts[0].id, "cloud-rex");
            assert!(!hosts[0].enabled);
            assert_eq!(hosts[0].state, RexHostState::Disconnected);
        });

        // Removing the last Rex host clears `rex_list` to `None` and flips `rex_shown()` off.
        host.hear_for_test(Update::Settings(Box::default()));
        assert!(!host.rex_shown());
        assert!(!host.rex_has_host("cloud-rex"));
        assert!(host.rex_list().with_untracked(Option::is_none));

        host.end();
        let _ = std::fs::remove_dir_all(&home);
        view().child(text("rex-prune-ok"))
    }

    let mut cfg = EngineConfig::new(Root::of::<RexPruneHarness>());
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:rex-prune-ok")?;
    Ok(())
}

#[test]
fn image_file_reads_open_preview_layer_without_disturbing_stage_and_fallback_when_oversized() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    assert!(is_image_path("file:///Users/ada/one.png#L1"));
    assert!(is_image_path(r"C:\Users\ada\AppData\shot%202.JPEG?v=1"));
    assert!(!is_image_path("file:///Users/ada/walkthrough.md#L10"));
    assert!(!is_image_path("/Users/ada/diagram.svg"));

    #[component]
    fn ImagePreviewRoutingHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-image-preview-routing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host_id = HostId("f".repeat(64));
        icebow_link::pair_with(&home, &host_id, &["127.0.0.1:4433".into()], "RockyMac").unwrap();

        let shown = signal(home.clone());
        let shared = Shared::new(shown);
        let host = Host::start_test_with_cache(Place::Elsewhere { home: home.clone(), code: None }, shared);
        host.hear_for_test(Update::Link(Link::Connected));

        let session = SessionId("w-img1".into());
        let existing_doc = OpenedFile {
            session: session.clone(),
            path: "/repo/plan.md".into(),
            name: "plan.md".into(),
            loaded: Some(ShownFile {
                name: "plan.md".into(),
                path: "/repo/plan.md".into(),
                text: "# Plan".into(),
                markdown: true,
                language: "markdown".into(),
                cut: false,
                lines: None,
                can_open: true,
                can_edit: false,
                bytes: 6,
                binary: false,
                download: String::new(),
            }),
            from: None,
        };
        host.opened_file.set(Some(existing_doc.clone()));

        // 1. A previewable image within MAX_AUTO_IMAGE_PREVIEW opens directly in `host.pictures()`
        // without displacing the already-open Stage file.
        host.pending_picture_file.replace(Some((session.clone(), "/repo/one.png#L1".into())));
        host.read_file_target.replace(Some((session.clone(), "/repo/one.png#L1".into())));
        host.hear_for_test(Update::FileRead {
            session: session.clone(),
            requested: Some("/repo/one.png#L1".into()),
            file: Box::new(ShownFile {
                name: "one.png".into(),
                path: "/repo/one.png".into(),
                text: String::new(),
                markdown: false,
                language: String::new(),
                cut: false,
                lines: None,
                can_open: true,
                can_edit: false,
                bytes: 245_000,
                binary: true,
                download: "linked/0123456789abcdef0123456789abcdef/one.png".into(),
            }),
            from: Some("http://127.0.0.1:41234/get/0123456789abcdef/".into()),
        });
        assert_eq!(host.opened_file().as_ref(), Some(&existing_doc), "Stage file must stay untouched");
        let shown_pics = host.pictures().expect("image file should open directly in preview layer");
        assert_eq!(shown_pics.first, 0);
        assert_eq!(shown_pics.said_in.as_ref(), Some(&session));
        assert_eq!(
            shown_pics.all,
            vec![(
                SharedString::from("one.png"),
                SharedString::from(
                    "http://127.0.0.1:41234/get/0123456789abcdef/linked/0123456789abcdef0123456789abcdef/one.png"
                ),
            )]
        );
        host.close_pictures();

        // 2. A problem while an image read is pending clears only the pending image read, keeping
        // the existing Stage file intact.
        host.pending_picture_file.replace(Some((session.clone(), "/repo/missing.png".into())));
        host.read_file_target.replace(Some((session.clone(), "/repo/missing.png".into())));
        host.hear_for_test(Update::Refused("File not found".into()));
        assert!(host.pending_picture_file.with(|slot| slot.is_none()));
        assert_eq!(host.opened_file().as_ref(), Some(&existing_doc));
        assert!(host.pictures().is_none());

        // 3. An oversized image (> MAX_AUTO_IMAGE_PREVIEW) falls back to `opened_file` (Stage) so
        // the explicit opt-in preview/download card can handle it.
        host.pending_picture_file.replace(Some((session.clone(), "/repo/huge.png".into())));
        host.read_file_target.replace(Some((session.clone(), "/repo/huge.png".into())));
        host.hear_for_test(Update::FileRead {
            session: session.clone(),
            requested: Some("/repo/huge.png".into()),
            file: Box::new(ShownFile {
                name: "huge.png".into(),
                path: "/repo/huge.png".into(),
                text: String::new(),
                markdown: false,
                language: String::new(),
                cut: false,
                lines: None,
                can_open: true,
                can_edit: false,
                bytes: MAX_AUTO_IMAGE_PREVIEW + 1,
                binary: true,
                download: "linked/0123456789abcdef0123456789abcdef/huge.png".into(),
            }),
            from: Some("http://127.0.0.1:41234/get/0123456789abcdef/".into()),
        });
        assert!(host.pictures().is_none(), "oversized image must not auto-open in preview layer");
        let fallback = host.opened_file().expect("oversized image should fall back to opened_file");
        assert_eq!(fallback.name.as_ref(), "huge.png");

        host.end();
        let _ = std::fs::remove_dir_all(&home);
        view().child(text("image-preview-routing-ok"))
    }

    let mut cfg = EngineConfig::new(Root::of::<ImagePreviewRoutingHarness>());
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:image-preview-routing-ok")?;
    Ok(())
}

#[test]
fn adding_folder_replaces_existing_selection_unless_register_only() -> Result<(), String> {
    use icebow_client::{Link, Update};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    fn project(id: &str, name: &str, path: &str) -> Project {
        Project {
            id: ProjectId(id.into()),
            name: name.into(),
            path: path.into(),
            repository: true,
            branch: Some("main".into()),
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 0,
            logo: None,
            managed: false,
        }
    }

    #[component]
    fn AddFolderSelectionHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-add-folder-selection-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host_id = HostId("e".repeat(64));
        icebow_link::pair_with(&home, &host_id, &["127.0.0.1:4433".into()], "RockyMac").unwrap();

        let shown = signal(home.clone());
        let shared = Shared::new(shown);
        let host = Host::start_test_with_cache(Place::Elsewhere { home: home.clone(), code: None }, shared);
        host.hear_for_test(Update::Link(Link::Connected));

        let device_online = project("p1", "DeviceOnline", "/code/DeviceOnline");
        let icebow = project("p2", "Icebow", "/code/Icebow");
        let new_folder = project("p3", "NewFolder", "/code/NewFolder");
        let session_extra = project("p4", "SessionExtra", "/code/SessionExtra");

        host.hear_for_test(Update::Projects(vec![device_online.clone(), icebow.clone()]));
        host.work_in_projects(vec![device_online.id.clone(), icebow.id.clone()]);
        assert_eq!(host.chosen_ids(), vec![device_online.id.clone(), icebow.id.clone()]);

        // Default add (`SelectOnly`) replaces the existing selection with only the newly added folder.
        host.adding.set(Some(AddProjectIntent::SelectOnly));
        host.hear_for_test(Update::Projects(vec![device_online.clone(), icebow.clone(), new_folder.clone()]));
        assert_eq!(host.chosen_ids(), vec![new_folder.id.clone()]);
        assert!(!host.chose_none_explicit());
        assert_eq!(host.adding.get_untracked(), None);

        // Register-only add (e.g. from the in-session folder picker) does not disturb next-session selection.
        host.adding.set(Some(AddProjectIntent::RegisterOnly));
        host.hear_for_test(Update::Projects(vec![device_online, icebow, new_folder.clone(), session_extra]));
        assert_eq!(host.chosen_ids(), vec![new_folder.id]);
        assert_eq!(host.adding.get_untracked(), None);

        host.end();
        let _ = std::fs::remove_dir_all(&home);
        view().child(text("add-folder-selection-ok"))
    }

    let mut cfg = EngineConfig::new(Root::of::<AddFolderSelectionHarness>());
    cfg.environment.reduce_motion = true;
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("text:add-folder-selection-ok")?;
    Ok(())
}

mod regressions;
