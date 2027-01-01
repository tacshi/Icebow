use std::process::Command;

use icebow_proto::{
    Event, Item, Quote, Seq, SessionId, SessionSidecar, SidecarAccess, SidecarContextMode, SidecarMirror,
};

use super::{
    MAX_UNTOLD_CHARS, READ_ONLY_DISABLED_TOOLS, SIDECAR_DISABLED_TOOLS, Sessions, build_diff_pack, build_goal_summary,
    diff_hash, format_main_delta, latest_untold, resolve_context_mode,
};
use crate::{
    host::shared::Shared,
    store::{Taken, Timed},
};

fn timed(seq: u64, item: Item) -> Timed {
    Timed { seq: Seq(seq), at: seq * 1_000, item }
}

#[test]
fn auto_context_mode_picks_diff_when_dirty_repo_when_clean_and_summary_when_no_repo() {
    let base = std::env::temp_dir().join(format!("icebow-sidecar-ctx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    assert_eq!(
        resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&base)),
        SidecarContextMode::RecentSummary
    );

    let git = |args: &[&str]| {
        let done = Command::new("git").args(args).current_dir(&base).output().unwrap();
        assert!(done.status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "start"]);

    assert_eq!(
        resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&base)),
        SidecarContextMode::RepoOnly
    );

    std::fs::write(base.join("fresh.rs"), "fn fresh() {}\n").unwrap();
    assert_eq!(
        resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&base)),
        SidecarContextMode::DiffAndGoal
    );
    assert_eq!(
        resolve_context_mode(SidecarContextMode::RepoOnly, std::slice::from_ref(&base)),
        SidecarContextMode::RepoOnly
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_followup_refreshes_each_mirror_by_name_and_keeps_new_ones() {
    let root = std::env::temp_dir().join(format!("icebow-sidecar-mirrors-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let host = crate::host::Host::open(
        &home,
        std::time::Duration::ZERO,
        None,
        vec![],
        vec![],
        None,
        std::sync::Arc::new(crate::host::Terminals::default()),
    )
    .unwrap();
    let sessions = &host.sessions;

    let commit = |name: &str, text: &str| {
        let repo = root.join(name);
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("which.txt"), text).unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", text],
        ] {
            let done = Command::new("git").args(args).current_dir(&repo).output().unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        }
    };
    // Uploads `name` the way a parent host does, as attachment number `id`.
    let sent = |name: &str, id: u64| {
        let id = format!("{id:016x}");
        let packed = crate::files::bundle::pack_incremental(
            &root.join(name),
            &root.join("stage"),
            &[],
            crate::files::bundle::MAX_MIRROR_BUNDLE_BYTES,
        )
        .unwrap();
        let folder = crate::attached::folder(&home).join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::copy(packed.bundle.unwrap(), folder.join("repo.bundle")).unwrap();
        SidecarMirror {
            name: name.into(),
            head: packed.head,
            bundle_id: Some(id),
            bundle_name: Some("repo.bundle".into()),
            ..Default::default()
        }
    };
    for name in ["api", "web", "docs"] {
        commit(name, &format!("{name} one"));
    }

    let parent = SessionId("w-parent".into());
    let (places, ..) = sessions.apply_remote_mirrors(&parent, None, &[sent("api", 1), sent("web", 2)]);
    let role = SessionSidecar {
        agent_id: "agy".into(),
        handle: "agy".into(),
        label: "Antigravity".into(),
        parent: parent.clone(),
        parent_host: None,
        access: SidecarAccess::ReadOnly,
        model: None,
        effort: None,
    };
    let taken = Taken { agent: "Antigravity", choice: "agy", hops: 0 };
    let started = sessions.store().begin_role("Look", "Starting", &places, taken, &role).unwrap();
    let Event::Session { session, .. } = started else { panic!("expected session") };
    let child = session.id;

    // `api` did not change, so only `web` and the newly added `docs` are sent.
    commit("web", "web two");
    let (places, ..) = sessions.apply_remote_mirrors(&parent, Some(&child), &[sent("web", 3), sent("docs", 4)]);
    assert!(sessions.store().add_session_places(&child, &places).unwrap().is_some());
    assert!(sessions.store().add_session_places(&child, &places).unwrap().is_none());

    let mirrors = sessions.sidecar_mirrors(&child);
    let holds: Vec<(&str, String)> =
        mirrors.iter().map(|m| (m.name.as_str(), std::fs::read_to_string(m.path.join("which.txt")).unwrap())).collect();
    assert_eq!(holds, [("api", "api one".to_owned()), ("web", "web two".to_owned()), ("docs", "docs one".to_owned())]);

    // One that cannot be unpacked is told to the sidecar, not left to look current.
    let broken = SidecarMirror { name: "web".into(), head: "0".repeat(40), ..Default::default() };
    let (places, notes, missed) = sessions.apply_remote_mirrors(&parent, Some(&child), &[broken]);
    assert!(places.is_empty());
    assert!(notes[0].contains("may be out of date"), "{notes:?}");
    assert_eq!(missed.iter().map(|one| one.name.as_str()).collect::<Vec<_>>(), ["web"]);

    // The probe answers by name too, and tells a host that sends no names of no mirror.
    let probe = |names: &[String]| {
        let answer = sessions.sidecar_mirror_base(&parent, Some(&child), &["".into()], names).unwrap();
        answer["repos"][0]["mirror_head"].as_str().map(str::to_owned)
    };
    assert_eq!(probe(&["web".into()]), Some(sent("web", 5).head));
    assert_eq!(probe(&[]), None);

    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_diff_pack_shows_new_files_git_does_not_track_yet() {
    let repo = std::env::temp_dir().join(format!("icebow-sidecar-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let done = Command::new("git").args(args).current_dir(&repo).output().unwrap();
        assert!(done.status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "start"]);
    std::fs::write(repo.join("fresh.rs"), "fn fresh() {}\n").unwrap();
    std::fs::write(repo.join("blob.bin"), [0u8, 1, 2]).unwrap();

    let pack = build_diff_pack(std::slice::from_ref(&repo));
    assert!(pack.contains("New file (untracked) fresh.rs"), "{pack}");
    assert!(pack.contains("fn fresh() {}"), "{pack}");
    assert!(pack.contains("More new files (untracked; inspect directly):\nblob.bin"), "{pack}");
    assert_eq!(diff_hash(&pack), diff_hash(&pack));
    assert_ne!(diff_hash(&pack), diff_hash("different"));
    assert!(SIDECAR_DISABLED_TOOLS.contains(&"consult"));
    for hidden in ["message_rex", "start_rex", "canvas_open", "preview_act", "start_dev_server", "wait_for_session"] {
        assert!(READ_ONLY_DISABLED_TOOLS.contains(&hidden), "{hidden}");
    }
    for shown in ["list_rex", "read_rex", "canvas_read", "preview_inspect", "preview_console", "draw"] {
        assert!(!READ_ONLY_DISABLED_TOOLS.contains(&shown), "{shown}");
    }
    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn session_sidecars_binds_lists_replaces_updates_sync_and_unbinds() {
    let home = std::env::temp_dir().join(format!("icebow-session-sidecars-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let make = |title: &str| {
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let icebow_proto::Event::Session { session, .. } = shared.store().start(title, "", &[], taken, None).unwrap()
        else {
            panic!("expected session event");
        };
        session.id
    };
    let parent = make("Parent");
    let first = make("First");
    let second = make("Second");
    let codex = make("Codex");
    assert!(parent.is_valid());

    assert_eq!(Sessions::sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), None);
    Sessions::bind_sidecar_child(&shared, &parent, "codex-acp", &codex, SidecarContextMode::RepoOnly, 0, "").unwrap();
    Sessions::bind_sidecar_child(&shared, &parent, "claude-agent-acp", &first, SidecarContextMode::Auto, 2, "abc")
        .unwrap();
    Sessions::bind_sidecar_child(
        &shared,
        &parent,
        "claude-agent-acp",
        &second,
        SidecarContextMode::DiffAndGoal,
        5,
        "def",
    )
    .unwrap();

    assert_eq!(Sessions::sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), Some(second.clone()));
    assert_eq!(
        Sessions::sidecar_children(&shared, &parent).unwrap(),
        vec![("claude-agent-acp".to_owned(), second.clone()), ("codex-acp".to_owned(), codex.clone())]
    );

    let binding = Sessions::sidecar_binding_by_child(&shared, &second).unwrap().expect("binding for second");
    assert_eq!(binding.parent, parent);
    assert_eq!(binding.parent_seen_seq, 5);
    assert_eq!(binding.context_mode, SidecarContextMode::DiffAndGoal);
    assert_eq!(binding.last_diff_hash, "def");

    // Watermark advances monotonically and never regresses.
    Sessions::update_sidecar_sync(&shared, &parent, "claude-agent-acp", 3, None, Some("ghi")).unwrap();
    let updated = Sessions::sidecar_binding_by_child(&shared, &second).unwrap().unwrap();
    assert_eq!(updated.parent_seen_seq, 5);
    assert_eq!(updated.last_diff_hash, "ghi");

    Sessions::update_sidecar_sync(
        &shared,
        &parent,
        "claude-agent-acp",
        9,
        Some(SidecarContextMode::RecentSummary),
        None,
    )
    .unwrap();
    let advanced = Sessions::sidecar_binding_by_child(&shared, &second).unwrap().unwrap();
    assert_eq!(advanced.parent_seen_seq, 9);
    assert_eq!(advanced.context_mode, SidecarContextMode::RecentSummary);
    assert_eq!(advanced.last_diff_hash, "ghi");

    assert_eq!(Sessions::unbind_local_sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), Some(second));
    assert_eq!(Sessions::unbind_local_sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), None);
    assert_eq!(Sessions::sidecar_children(&shared, &parent).unwrap(), vec![("codex-acp".to_owned(), codex)]);

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn goal_summary_includes_latest_main_reply_and_delta_filters_by_seq_and_collapses_self_quotes() {
    let conv = vec![
        timed(1, Item::Message { text: "Initial proposal v1.".into(), turn: 1 }),
        timed(
            2,
            Item::Role {
                handle: "antigravity".into(),
                label: "Antigravity".into(),
                agent: "Antigravity".into(),
                child: SessionId("w9".into()),
                asked: "Review".into(),
                host: None,
                computer: None,
            },
        ),
        timed(
            3,
            Item::Said {
                delivery: None,
                text: "What do you think?".into(),
                about: vec![Quote::sidecar("antigravity", "Very long critique that the sidecar already wrote.")],
                from: None,
                files: Vec::new(),
            },
        ),
        timed(4, Item::Message { text: "I agree — choosing Option 2 with a plugin.".into(), turn: 2 }),
    ];

    let goal = build_goal_summary("Design Goals", &conv);
    assert!(goal.contains("Session goal:\nDesign Goals"), "{goal}");
    assert!(goal.contains("Latest user request in main session:\nWhat do you think?"), "{goal}");
    assert!(goal.contains("Latest reply in main session:\nI agree — choosing Option 2 with a plugin."), "{goal}");

    let (delta, latest_seq) = format_main_delta(&conv, 2, Some("antigravity"), true);
    assert_eq!(latest_seq, 4);
    assert!(!delta.contains("Initial proposal v1."), "{delta}");
    assert!(delta.contains("[Quoted your earlier reply]"), "{delta}");
    assert!(!delta.contains("Very long critique"), "{delta}");
    assert!(delta.contains("What do you think?"), "{delta}");
    assert!(delta.contains("I agree — choosing Option 2 with a plugin."), "{delta}");
    assert!(delta.contains("main session is currently still running"), "{delta}");

    // No new items after seq 4 produces an empty delta.
    let (empty, seq_same) = format_main_delta(&conv, 4, Some("antigravity"), false);
    assert!(empty.is_empty(), "{empty}");
    assert_eq!(seq_same, 4);
}

#[test]
fn committed_branch_changes_trigger_diff_and_goal_and_pack_commits_and_diff() {
    let repo = std::env::temp_dir().join(format!("icebow-sidecar-branch-diff-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let done = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"])
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    };
    git(&["init", "-q"]);
    std::fs::write(repo.join("lib.rs"), "pub fn v1() {}\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);

    // Clean on main -> RepoOnly.
    assert_eq!(
        resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&repo)),
        SidecarContextMode::RepoOnly
    );

    // Branch off main and commit a change (leaving working tree clean).
    git(&["checkout", "-q", "-b", "w-feature"]);
    std::fs::write(repo.join("lib.rs"), "pub fn v1() {}\npub fn v2() {}\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "add v2 on worktree branch"]);

    // Clean working tree with branch commits must still select DiffAndGoal.
    assert_eq!(
        resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&repo)),
        SidecarContextMode::DiffAndGoal
    );

    let pack = build_diff_pack(std::slice::from_ref(&repo));
    assert!(pack.contains("Branch: w-feature"), "{pack}");
    assert!(pack.contains("Branch commits since"), "{pack}");
    assert!(pack.contains("add v2 on worktree branch"), "{pack}");
    assert!(pack.contains("pub fn v2() {}"), "{pack}");

    // Additional uncommitted edit is combined with branch commits in the same diff pack.
    std::fs::write(repo.join("lib.rs"), "pub fn v1() {}\npub fn v2() {}\npub fn v3() {}\n").unwrap();
    let pack2 = build_diff_pack(std::slice::from_ref(&repo));
    assert!(pack2.contains("pub fn v2() {}"), "{pack2}");
    assert!(pack2.contains("pub fn v3() {}"), "{pack2}");
    assert_ne!(diff_hash(&pack), diff_hash(&pack2));

    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn what_waits_for_the_next_words_keeps_its_latest_when_it_grows_too_long() {
    let short = "Session goal".to_owned();
    assert_eq!(latest_untold(short.clone()), short);
    let long = latest_untold(format!("oldest{}latest", "\u{e9}".repeat(MAX_UNTOLD_CHARS)));
    assert!(long.starts_with("[Earlier updates omitted") && long.ends_with("latest"));
    assert!(!long.contains("oldest"));
}
