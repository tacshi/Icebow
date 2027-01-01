use nsh_core::prelude::PastedFile;

use icebow_proto::{AgentCommand, Project, ProjectId};

use super::{
    composer::{
        OwnCommand, ProviderOffer, artifact_asked, asked_for, command_asked, finish_staged, found_by, fresh_slot,
        merge_non_empty_offers, named_offer_rank, pasted_name, pick_bare_session, pick_empty_at_offers,
        pick_empty_offers, picked_name, provider_offer_rank, session_mention_rank, session_offer_tier, with_own,
        without_active_query, written_in,
    },
    hosts::{
        MeetTracker, PeerReachSlot, dev_daemon_candidates, host_retry_delay, meet_retry_delay,
        pick_failover_host_index, stale_peer_reach_updates,
    },
    in_order_added, last_used,
    list::{about, found_in, search_words},
    most_recent_first,
};

fn project(name: &str, added_ms: u64) -> Project {
    Project {
        id: ProjectId(name.into()),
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
    }
}

pub(super) fn make_session(
    id: &str,
    title: &str,
    state: icebow_proto::SessionState,
    turns: u64,
    updated_ms: u64,
) -> icebow_proto::SessionSummary {
    icebow_proto::SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        stall_warning: None,
        project_paths: Vec::new(),
        id: icebow_proto::SessionId(id.into()),
        title: title.into(),
        asked: None,
        projects: vec!["Icebow".into()],
        state,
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
        agent: "Antigravity".into(),
        agents: vec!["Antigravity".into()],
        since_ms: updated_ms,
        turns,
        archived: false,
        created_ms: updated_ms,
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
    }
}

pub(super) fn make_sidecar(
    id: &str,
    parent: &str,
    handle: &str,
    label: &str,
    state: icebow_proto::SessionState,
    updated_ms: u64,
) -> icebow_proto::SessionSummary {
    let mut s = make_session(id, label, state, 1, updated_ms);
    s.agent = label.into();
    s.agents = vec![label.into()];
    s.role = Some(icebow_proto::SessionSidecar {
        parent: icebow_proto::SessionId(parent.into()),
        parent_host: None,
        agent_id: handle.into(),
        handle: handle.into(),
        label: label.into(),
        access: icebow_proto::SidecarAccess::ReadOnly,
        model: None,
        effort: None,
    });
    s
}

#[test]
fn quota_link_opens_the_quota_sheet() {
    assert!(super::is_quota_link("icebow1://quota"));
    assert!(super::is_quota_link("icebow1://quota/"));
    assert!(super::is_quota_link("ICEBOW1://QUOTA?source=widget"));
    assert!(!super::is_quota_link("icebow1://quotas"));
    assert!(!super::is_quota_link("icebow1://pair/abc"));
}

#[test]
fn oauth_callback_link_brings_back_a_code_or_why_there_is_none() {
    use super::sign_in::{SignInLink, parse};
    let link = |state: &str, answer: Result<&str, &str>| {
        Some(SignInLink { state: state.into(), answer: answer.map(str::to_owned).map_err(str::to_owned) })
    };
    assert_eq!(parse("icebow1://oauth/callback?code=4%2Fabc&state=st_1"), link("st_1", Ok("4/abc")));
    assert_eq!(parse("icebow://oauth/callback?state=s&code=c#frag"), link("s", Ok("c")));
    assert_eq!(parse("icebow1://oauth/callback?state=s&error=access_denied"), link("s", Err("access_denied")));
    assert_eq!(parse("icebow1://oauth/callback?code=only"), None);
    assert_eq!(parse("icebow1://pair/abc"), None);
}

#[test]
fn a_project_was_last_used_when_a_session_in_it_last_changed_or_else_when_it_was_added() {
    let session = |projects: &[&str], updated_ms| icebow_proto::SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
        id: icebow_proto::SessionId(format!("w{updated_ms}")),
        title: String::new(),
        asked: None,
        projects: projects.iter().map(|name| (*name).to_owned()).collect(),
        state: icebow_proto::SessionState::Done,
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
    let sessions = [session(&["tides"], 500), session(&["tides", "harbour"], 900), session(&[], 950)];
    assert_eq!(last_used(&project("tides", 100), &sessions), 900, "its latest session");
    assert_eq!(last_used(&project("harbour", 100), &sessions), 900, "one of several folders a session works in");
    assert_eq!(last_used(&project("build", 300), &sessions), 300, "no session yet: when it was added");
    assert_eq!(last_used(&project("icebow", 1000), &sessions), 1000, "added after its last session");
    let ranked = most_recent_first(vec![
        ("mac", project("build", 300), 300),
        ("mac", project("tides", 100), 900),
        ("pc", project("harbour", 100), 900),
        ("pc", project("icebow", 1000), 1000),
    ]);
    let names: Vec<String> = ranked.into_iter().map(|(_, project, _)| project.name).collect();
    assert_eq!(names, ["icebow", "tides", "harbour", "build"], "used at once, they keep their order");
}

#[test]
fn projects_keep_the_order_they_were_added_in_whichever_computer_added_them() {
    // As the computers list them: this Mac's, then the PC's. Icebow and build came before
    // hosts kept when a project was added.
    let listed = vec![
        ("mac", project("icebow", 0)),
        ("mac", project("tides", 300)),
        ("pc", project("build", 0)),
        ("pc", project("harbour", 200)),
    ];
    let names: Vec<String> = in_order_added(listed).into_iter().map(|(_, project)| project.name).collect();
    assert_eq!(names, ["icebow", "build", "harbour", "tides"]);
}

#[test]
fn a_command_is_found_by_how_its_name_begins_then_by_its_name_then_by_what_it_does() {
    let command =
        |name: &str, about: &str| AgentCommand { name: name.into(), about: about.into(), hint: String::new() };
    let review = command("code-review", "Review the changes since a fixed point");
    assert_eq!(found_by(&review, "code"), Some(0));
    assert_eq!(found_by(&review, "review"), Some(1));
    assert_eq!(found_by(&review, "fixed point"), Some(2));
    assert_eq!(found_by(&review, "deploy"), None);
}

#[test]
fn a_command_is_asked_for_at_the_start_or_after_the_one_provider_it_is_for() {
    assert_eq!(command_asked("/"), Some(("", "")));
    assert_eq!(command_asked("/re"), Some(("", "re")));
    assert_eq!(command_asked("@claude /"), Some(("@claude ", "")));
    assert_eq!(command_asked(" @claude:  /Re"), Some((" @claude:  ", "Re")));
    for other in
        ["", "re", "/review ", "/usr/bin", "see /re", "@claude", "@claude/re", "@claude /re the", "@claude see /re"]
    {
        assert_eq!(command_asked(other), None, "{other}");
    }
}

#[test]
fn icebows_own_commands_are_told_from_the_agents_by_their_whole_name() {
    assert_eq!(OwnCommand::parse("/artifact"), Some((OwnCommand::Artifact, "")));
    assert_eq!(OwnCommand::parse("  /ARTIFACT\tplan.md "), Some((OwnCommand::Artifact, "\tplan.md ")));
    assert_eq!(OwnCommand::parse("/btw why a queue?"), Some((OwnCommand::Btw, " why a queue?")));
    assert_eq!(OwnCommand::parse("/btw\nwhy?"), Some((OwnCommand::Btw, "\nwhy?")));
    for agents in ["/artifacts", "/artifact-list", "/btws", "/review btw", "/", "btw", "see /btw", "/\u{e9}t\u{e9}"] {
        assert_eq!(OwnCommand::parse(agents), None, "{agents}");
    }
}

#[test]
fn artifacts_are_looked_for_once_a_space_follows_the_command() {
    assert_eq!(artifact_asked("/artifact"), None);
    assert_eq!(artifact_asked("/artifact "), Some(""));
    assert_eq!(artifact_asked("/ARTIFACT   plan "), Some("plan"));
    assert_eq!(artifact_asked("/artifacts plan"), None);
    assert_eq!(artifact_asked("/btw plan"), None);
    assert_eq!(artifact_asked("hello /artifact plan"), None);
}

#[test]
fn icebows_own_commands_come_before_the_agents_and_take_the_place_of_their_namesakes() {
    let agents = || ["review", "BTW"].map(|name| AgentCommand { name: name.into(), ..Default::default() }).to_vec();
    let names = |session: Option<&icebow_proto::SessionSummary>| {
        with_own(agents(), session).into_iter().map(|command| command.name).collect::<Vec<_>>()
    };
    let main = make_session("w-main", "Main", icebow_proto::SessionState::Done, 1, 1);
    let sidecar = make_sidecar("w-side", "w-main", "codex", "Codex", icebow_proto::SessionState::Done, 1);
    assert_eq!(names(Some(&main)), ["artifact", "btw", "review"]);
    assert_eq!(names(Some(&sidecar)), ["artifact", "review"], "a sidecar has no side of its own");
    assert_eq!(names(None), ["review"]);
}

#[test]
fn a_pasted_picture_or_video_with_no_name_of_its_own_is_numbered_beside_the_others() {
    let shot = PastedFile::image(vec![0x89, b'P', b'N', b'G']);
    assert_eq!(pasted_name(&shot, &[]), "Pasted image.png");
    let taken = ["Pasted image.png".to_owned(), "Pasted image 2.png".to_owned()];
    assert_eq!(pasted_name(&shot, &taken[..1]), "Pasted image 2.png");
    assert_eq!(pasted_name(&shot, &taken), "Pasted image 3.png");
    let clip = PastedFile::new("video.mov", "video/quicktime", Vec::new());
    assert_eq!(pasted_name(&clip, &[]), "Pasted video.mov");
    assert_eq!(pasted_name(&clip, &["Pasted video.mov".to_owned()]), "Pasted video 2.mov");
    let named_clip = PastedFile::new("demo.mp4", "video/mp4", Vec::new());
    assert_eq!(pasted_name(&named_clip, &[]), "demo.mp4");
    let chart = PastedFile::new("tide chart.png", "image/png", Vec::new());
    assert_eq!(pasted_name(&chart, &[]), "tide chart.png");
    let document = PastedFile::new("tides.pdf", "application/pdf", Vec::new());
    assert_eq!(pasted_name(&document, &["tides.pdf".to_owned()]), "tides 2.pdf");
    let nameless = PastedFile::new("", "application/octet-stream", Vec::new());
    assert_eq!(pasted_name(&nameless, &[]), "Pasted file");
}

#[test]
fn a_gallery_pick_keeps_its_suggested_name_and_extension_without_doubling_it() {
    assert_eq!(picked_name("IMG_0349", "/tmp/item/IMG_0349.MOV", "Video"), "IMG_0349.MOV");
    assert_eq!(picked_name("clip.mov", "/tmp/item/clip.mov", "Video"), "clip.mov");
    assert_eq!(picked_name("clip.MOV", "/tmp/item/clip.mov", "Video"), "clip.MOV");
    assert_eq!(picked_name("screen.recording", "/tmp/item/out.mp4", "Video"), "screen.recording.mp4");
    assert_eq!(picked_name("", "/tmp/item/RPReplay_Final.mp4", "Video"), "RPReplay_Final.mp4");
    assert_eq!(picked_name("../clip", "/tmp/item/temp.mov", "Video"), "clip.mov");
    assert_eq!(picked_name("..", "/tmp/item/temp.mov", "Video"), "temp.mov");
    assert_eq!(picked_name("", "", "Video"), "Video");
}

#[test]
fn staged_gallery_picks_keep_their_order_and_number_duplicates() {
    let root = std::env::temp_dir().join(format!("mf-gallery-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut count = 0;
    let first = fresh_slot(&root, 42, &mut count, "IMG_0001.MOV").unwrap();
    let second = fresh_slot(&root, 42, &mut count, "IMG_0001.MOV").unwrap();
    std::fs::write(first.join(".picked"), b"one").unwrap();
    std::fs::write(second.join(".picked"), b"two").unwrap();
    let kept = finish_staged(
        vec![(first, "IMG_0001.MOV".into()), (second, "IMG_0001.MOV".into())],
        vec!["IMG_0001.MOV".into()],
    )
    .unwrap();
    let names: Vec<_> = kept.iter().map(|p| p.file_name().unwrap().to_str().unwrap()).collect();
    assert_eq!(names, ["IMG_0001 2.MOV", "IMG_0001 3.MOV"]);
    assert_eq!(std::fs::read(&kept[0]).unwrap(), b"one");
    assert_eq!(std::fs::read(&kept[1]).unwrap(), b"two");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_search_finds_a_session_by_every_word_typed_its_title_first() {
    let (title, about_text) = ("Fix the tide table", "tide-tables\nHigh water at Whitby is now right.");
    let found = |typed: &str| found_in(title, about_text, &search_words(typed));
    assert_eq!(found("TIDE"), Some(0));
    assert_eq!(found("  fix   table "), Some(0));
    assert_eq!(found("whitby"), Some(1));
    assert_eq!(found("tide whitby"), Some(1));
    assert_eq!(found("tide harbour"), None);

    let session = icebow_proto::SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
        id: icebow_proto::SessionId("w173".into()),
        title: "Debug Screen Recording Issue".into(),
        asked: None,
        projects: vec!["Icebow".into()],
        state: icebow_proto::SessionState::Running,
        says: "Working".into(),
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
    };
    let text = about(&session);
    assert_eq!(found_in(&session.title, &text, &search_words("w173")), Some(1));
    assert_eq!(found_in(&session.title, &text, &search_words("173")), Some(1));

    // Clean-titled plugin chats (prefix stripped from `title`, preserved in `asked`) still match
    // searches for the plugin name ("discord").
    let discord_session = icebow_proto::SessionSummary {
        id: icebow_proto::SessionId("w-0j925y".into()),
        title: "Can you hear me?".into(),
        asked: Some("[Plugin `discord`]\n\nCan you hear me?".into()),
        ..session
    };
    let discord_about = about(&discord_session);
    assert_eq!(found_in(discord_session.clean_title(), &discord_about, &search_words("discord")), Some(1));
}

#[test]
fn session_mentions_match_only_by_id_or_numeric_shorthand() {
    // Empty query and bare `w` list sessions as prefix-rank candidates.
    assert_eq!(session_mention_rank("w1208", ""), Some(1));
    assert_eq!(session_mention_rank("w1208", "w"), Some(1));
    assert_eq!(session_mention_rank("w1208", "W"), Some(1));

    // Exact match ranks 0 for both `w<id>` and `<id>` shorthand (case-insensitive).
    assert_eq!(session_mention_rank("w1208", "w1208"), Some(0));
    assert_eq!(session_mention_rank("w1208", "W1208"), Some(0));
    assert_eq!(session_mention_rank("w1208", "1208"), Some(0));

    // Prefix match ranks 1 for both `w<prefix>` and `<prefix>`.
    assert_eq!(session_mention_rank("w1208", "w12"), Some(1));
    assert_eq!(session_mention_rank("w1208", "12"), Some(1));
    assert_eq!(session_mention_rank("w1208", "1"), Some(1));

    // Non-prefix digits and title words never match.
    assert_eq!(session_mention_rank("w1208", "208"), None);
    assert_eq!(session_mention_rank("w1208", "w208"), None);
    assert_eq!(session_mention_rank("w1208", "fix"), None);
    assert_eq!(session_mention_rank("w1208", "work"), None);
    assert_eq!(session_mention_rank("w1208", "w12a"), None);

    // Non-session placeholder ids (e.g. optimistic starting session) are never offered.
    assert_eq!(session_mention_rank("starting", ""), None);
    assert_eq!(session_mention_rank("starting", "w"), None);

    // Generated `w-<6ch>` Crockford Base32 session IDs support empty, `w`, `w-`, exact, and prefix queries.
    assert_eq!(session_mention_rank("w-4k9m2x", ""), Some(1));
    assert_eq!(session_mention_rank("w-4k9m2x", "w"), Some(1));
    assert_eq!(session_mention_rank("w-4k9m2x", "w-"), Some(1));
    assert_eq!(session_mention_rank("w-4k9m2x", "W-"), Some(1));
    assert_eq!(session_mention_rank("w-4k9m2x", "w-4k9m2x"), Some(0));
    assert_eq!(session_mention_rank("w-4k9m2x", "W-4K9M2X"), Some(0));
    assert_eq!(session_mention_rank("w-4k9m2x", "4k9m2x"), Some(0));
    assert_eq!(session_mention_rank("w-4k9m2x", "w4k9m2x"), Some(0));
    assert_eq!(session_mention_rank("w-4k9m2x", "w-4k9"), Some(1));
    assert_eq!(session_mention_rank("w-4k9m2x", "w4k9"), Some(1));
    assert_eq!(session_mention_rank("w-4k9m2x", "4k9"), Some(1));
    assert_eq!(session_mention_rank("w-4k9m2x", "k9m"), None);
    assert_eq!(session_mention_rank("w-4k9m2x", "fix"), None);
    assert_eq!(session_mention_rank("w-4k9m2x", "w-4k9m2i"), None);
}

#[test]
fn session_offer_priority_orders_roles_files_working_done_and_settled() {
    let base = |state, settled| icebow_proto::SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
        id: icebow_proto::SessionId("w1".into()),
        title: String::new(),
        asked: None,
        projects: Vec::new(),
        state,
        says: String::new(),
        updated_ms: 0,
        settled,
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
    };

    assert_eq!(session_offer_tier(&base(icebow_proto::SessionState::Running, false)), 0);
    assert_eq!(session_offer_tier(&base(icebow_proto::SessionState::Waiting, false)), 0);
    let mut bg = base(icebow_proto::SessionState::Done, false);
    bg.tasks.push(icebow_proto::Task {
        id: "t1".into(),
        name: "dev server".into(),
        kind: String::new(),
        state: icebow_proto::TaskState::Running,
        says: String::new(),
        since_ms: 0,
        ended_ms: 0,
        can_stop: true,
    });
    assert_eq!(session_offer_tier(&bg), 0, "sessions with running background tasks count as working");
    let mut subagent = base(icebow_proto::SessionState::Done, false);
    subagent.tasks.push(icebow_proto::Task {
        id: "t2".into(),
        name: "review".into(),
        kind: "subagent".into(),
        state: icebow_proto::TaskState::Running,
        says: String::new(),
        since_ms: 0,
        ended_ms: 0,
        can_stop: true,
    });
    assert_eq!(session_offer_tier(&subagent), 0, "sessions with running finite tasks count as working");
    let mut monitor_only = base(icebow_proto::SessionState::Done, false);
    monitor_only.tasks.push(icebow_proto::Task {
        id: "m1".into(),
        name: "deploy watch".into(),
        kind: "monitor".into(),
        state: icebow_proto::TaskState::Running,
        says: String::new(),
        since_ms: 0,
        ended_ms: 0,
        can_stop: true,
    });
    assert_eq!(session_offer_tier(&monitor_only), 1, "running monitor tasks do not keep a done session working");
    let mut daemon_only = base(icebow_proto::SessionState::Done, false);
    daemon_only.tasks.push(icebow_proto::Task {
        id: "d1".into(),
        name: "file watcher".into(),
        kind: "daemon".into(),
        state: icebow_proto::TaskState::Running,
        says: String::new(),
        since_ms: 0,
        ended_ms: 0,
        can_stop: true,
    });
    assert_eq!(session_offer_tier(&daemon_only), 1, "running daemon tasks do not keep a done session working");
    assert_eq!(session_offer_tier(&base(icebow_proto::SessionState::Done, false)), 1);
    assert_eq!(session_offer_tier(&base(icebow_proto::SessionState::Stopped, false)), 1);
    assert_eq!(session_offer_tier(&base(icebow_proto::SessionState::Done, true)), 2);

    assert_eq!(named_offer_rank("reviewer", "Code Reviewer", "rev"), Some(0));
    assert_eq!(named_offer_rank("reviewer", "Code Reviewer", "view"), Some(1));
    assert_eq!(named_offer_rank("reviewer", "Code Reviewer", "code"), Some(1));
    assert_eq!(named_offer_rank("reviewer", "Code Reviewer", "deploy"), None);

    // Empty `@` puts roles/plugins first, then files, then sessions, without starving any group.
    assert_eq!(
        pick_empty_offers(vec!["r1", "r2", "r3"], vec!["f1", "f2", "f3"], vec!["s1", "s2", "s3"], 6),
        vec!["r1", "r2", "f1", "f2", "s1", "s2"]
    );
    assert_eq!(
        pick_empty_offers(vec!["r1"], vec!["f1", "f2", "f3"], vec!["s1", "s2", "s3"], 6),
        vec!["r1", "f1", "f2", "f3", "s1", "s2"]
    );
    assert_eq!(
        pick_empty_offers(vec![], vec!["f1", "f2", "f3", "f4"], vec!["s1", "s2", "s3"], 6),
        vec!["f1", "f2", "f3", "s1", "s2", "s3"]
    );
    assert_eq!(
        pick_empty_offers(vec!["r1", "r2", "r3"], vec![], vec!["s1", "s2", "s3", "s4"], 6),
        vec!["r1", "r2", "r3", "s1", "s2", "s3"]
    );

    // Empty `@` always keeps every ready provider (including Main, which sorts after other
    // signed-in providers) while filling remaining slots fairly without starving files/sessions.
    assert_eq!(
        pick_empty_at_offers(
            vec!["@codex", "@opencode", "@antigravity"],
            vec![],
            vec!["DESIGN.md", "stage.rs", "lib.rs"],
            vec!["w1342", "w1341"],
            6,
        ),
        vec!["@codex", "@opencode", "@antigravity", "DESIGN.md", "stage.rs", "w1342"]
    );
    assert_eq!(
        pick_empty_at_offers(
            vec!["@claude", "@codex", "@opencode", "@antigravity"],
            vec![],
            vec!["DESIGN.md", "stage.rs"],
            vec!["w1342", "w1341"],
            6,
        ),
        vec!["@claude", "@codex", "@opencode", "@antigravity", "DESIGN.md", "w1342"]
    );
    assert_eq!(
        pick_empty_at_offers(
            vec!["@p1", "@p2", "@p3", "@p4", "@main"],
            vec!["@linear:"],
            vec!["DESIGN.md", "stage.rs"],
            vec!["w1342", "w1341"],
            6,
        ),
        vec!["@p1", "@p2", "@p3", "@p4", "@main", "@linear:", "DESIGN.md", "w1342"]
    );

    // Non-empty `@w17`: a working or done/unsettled prefix match (`w179`, `w178`) must rank ahead
    // of an old settled exact match (`w17`), while exact still beats prefix within the same tier.
    let working_w179 = session_offer_tier(&base(icebow_proto::SessionState::Running, false));
    let done_w178 = session_offer_tier(&base(icebow_proto::SessionState::Done, false));
    let settled_w17 = session_offer_tier(&base(icebow_proto::SessionState::Done, true));
    let settled_w177 = session_offer_tier(&base(icebow_proto::SessionState::Done, true));
    assert_eq!(
        merge_non_empty_offers(
            vec![],
            vec![],
            vec![
                (working_w179, session_mention_rank("w179", "w17").unwrap(), "ROCKYPC:w179"),
                (done_w178, session_mention_rank("w178", "w17").unwrap(), "ROCKYPC:w178"),
                (settled_w177, session_mention_rank("w177", "w17").unwrap(), "ROCKYPC:w177"),
                (settled_w17, session_mention_rank("w17", "w17").unwrap(), "This Mac:w17"),
            ],
            6,
        ),
        vec!["ROCKYPC:w179", "ROCKYPC:w178", "This Mac:w17", "ROCKYPC:w177"]
    );

    // Within the same lifecycle tier (e.g. both working), exact match wins over prefix match.
    assert_eq!(
        merge_non_empty_offers(
            vec![],
            vec![],
            vec![
                (0, session_mention_rank("w179", "w17").unwrap(), "w179"),
                (0, session_mention_rank("w17", "w17").unwrap(), "w17"),
            ],
            6,
        ),
        vec!["w17", "w179"]
    );

    // Exact `@w179` across two computers puts working ahead of old settled, and roles/files ahead
    // of sessions at equal primary priority.
    assert_eq!(
        merge_non_empty_offers(
            vec![(0, "role:prefix"), (1, "role:sub")],
            vec![(0, "file:prefix"), (1, "file:sub"), (2, "file:path")],
            vec![
                (0, session_mention_rank("w179", "w179").unwrap(), "ROCKYPC:w179"),
                (1, session_mention_rank("w179", "w179").unwrap(), "done:w179"),
                (2, session_mention_rank("w179", "w179").unwrap(), "This Mac:w179"),
            ],
            10,
        ),
        vec![
            "role:prefix",
            "file:prefix",
            "ROCKYPC:w179",
            "role:sub",
            "file:sub",
            "done:w179",
            "file:path",
            "This Mac:w179",
        ]
    );
}

#[test]
fn bare_session_reference_prefers_active_or_recent_cross_machine_session() {
    let make = |id: &str, state, settled, archived, created_ms, updated_ms| icebow_proto::SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
        id: icebow_proto::SessionId(id.into()),
        title: String::new(),
        asked: None,
        projects: Vec::new(),
        state,
        says: String::new(),
        updated_ms,
        settled,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms: created_ms,
        turns: 1,
        archived,
        created_ms,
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

    const OLD_MS: u64 = 1_700_000_000_000;
    const RECENT_MS: u64 = 1_800_000_000_000;
    const NOW_MS: u64 = 1_800_003_600_000;

    // 1. Working remote w191 beats an old settled local w191.
    let local_old = make("w191", icebow_proto::SessionState::Done, true, false, OLD_MS, OLD_MS);
    let remote_working = make("w191", icebow_proto::SessionState::Running, false, false, RECENT_MS, NOW_MS);
    let picked = pick_bare_session(
        vec![("RockyMac", local_old.clone(), true), ("ROCKYPC", remote_working.clone(), false)],
        None,
    );
    assert_eq!(picked.map(|(h, _)| h), Some("ROCKYPC"));

    // 2. Even after remote w191 finishes and settles, it still beats a months-old local w191.
    let remote_settled = make("w191", icebow_proto::SessionState::Done, true, false, RECENT_MS, NOW_MS);
    let picked = pick_bare_session(
        vec![("RockyMac", local_old.clone(), true), ("ROCKYPC", remote_settled, false)],
        Some(NOW_MS),
    );
    assert_eq!(picked.map(|(h, _)| h), Some("ROCKYPC"));

    // 3. When both hosts have an active working session with the same id, own host wins.
    let local_working = make("w5", icebow_proto::SessionState::Running, false, false, RECENT_MS, RECENT_MS);
    let remote_working_newer = make("w5", icebow_proto::SessionState::Running, false, false, RECENT_MS, NOW_MS);
    let picked =
        pick_bare_session(vec![("RockyMac", local_working, true), ("ROCKYPC", remote_working_newer, false)], None);
    assert_eq!(picked.map(|(h, _)| h), Some("RockyMac"));

    // 4. Historical session from OLD_MS cannot resolve bare w191 to a remote session created months later.
    let picked = pick_bare_session(
        vec![("RockyMac", local_old.clone(), true), ("ROCKYPC", remote_working.clone(), false)],
        Some(OLD_MS + 60_000),
    );
    assert_eq!(picked.map(|(h, _)| h), Some("RockyMac"));

    // 5. Only remote has the id: resolves to remote.
    let picked = pick_bare_session(vec![("ROCKYPC", remote_working, false)], None);
    assert_eq!(picked.map(|(h, _)| h), Some("ROCKYPC"));

    // 6. Non-archived remote beats archived local.
    let local_archived = make("w191", icebow_proto::SessionState::Done, false, true, NOW_MS, NOW_MS);
    let remote_done = make("w191", icebow_proto::SessionState::Done, true, false, OLD_MS, OLD_MS);
    let picked = pick_bare_session(vec![("RockyMac", local_archived, true), ("ROCKYPC", remote_done, false)], None);
    assert_eq!(picked.map(|(h, _)| h), Some("ROCKYPC"));
}

#[test]
fn an_at_that_begins_a_word_and_ends_what_is_typed_asks_for_a_session() {
    assert_eq!(asked_for("@"), Some(""));
    assert_eq!(asked_for("Do the same as @Buil"), Some("Buil"));
    assert_eq!(asked_for("line one\n@ti"), Some("ti"));
    assert_eq!(asked_for("write to ada@example.com"), None);
    assert_eq!(asked_for("@Build the"), None);
    assert_eq!(asked_for("no at here"), None);
}

#[test]
fn what_is_picked_is_written_in_place_of_the_at_that_asked_for_it() {
    assert_eq!(written_in("Check @sta", "w12"), "Check w12 ");
    assert_eq!(written_in("@", "[@moon.rs](src/moon.rs)"), "[@moon.rs](src/moon.rs) ");
    assert_eq!(written_in("Check", "w7 on The studio PC"), "Check w7 on The studio PC ");
    assert_eq!(written_in("mail ada@example.com ", "w4"), "mail ada@example.com w4 ");
    assert_eq!(without_active_query("Do the same for Staithes @w1", "@w1"), "Do the same for Staithes ");
    assert_eq!(without_active_query("Check w1 and @w2 next", "@w2"), "Check w1 and  next");
    assert_eq!(without_active_query("Check @w179, please", "@w179"), "Check , please");
    assert_eq!(without_active_query("Check @w179.", "@w179"), "Check .");
    assert_eq!(without_active_query("Check @w179", "@w17"), "Check @w179");
    assert_eq!(without_active_query("mail user@w1", "@w1"), "mail user@w1");
    assert_eq!(without_active_query("Ask w-4k9m2x", "w-4k9m2x"), "Ask ");
    assert_eq!(without_active_query("Ask @", "@"), "Ask @");
}

#[test]
fn provider_offer_rank_matches_handle_alias_and_cached_model_names() {
    let claude = ProviderOffer {
        agent: icebow_proto::AgentOffer {
            id: "claude-agent-acp".into(),
            name: "Claude Code".into(),
            found: true,
            options: vec![icebow_proto::AgentOption {
                id: "model".into(),
                name: "Model".into(),
                category: "model".into(),
                choices: vec![
                    icebow_proto::OptionChoice {
                        value: "sonnet-4-6".into(),
                        name: "Sonnet 4.6".into(),
                        about: String::new(),
                    },
                    icebow_proto::OptionChoice {
                        value: "opus-4-6".into(),
                        name: "Opus 4.6".into(),
                        about: String::new(),
                    },
                ],
                ..icebow_proto::AgentOption::default()
            }],
            ..icebow_proto::AgentOffer::default()
        },
        handle: "claude".into(),
        aliases: vec!["claude-agent-acp".into(), "claude-code".into()],
        is_main: true,
        only_provider: true,
        preset_model: None,
        remote_host: None,
        remote_computer: None,
    };
    let agy = ProviderOffer {
        agent: icebow_proto::AgentOffer {
            id: "agy".into(),
            name: "Antigravity".into(),
            found: true,
            ..icebow_proto::AgentOffer::default()
        },
        handle: "antigravity".into(),
        aliases: vec!["agy".into()],
        is_main: false,
        only_provider: false,
        preset_model: None,
        remote_host: None,
        remote_computer: None,
    };

    assert_eq!(provider_offer_rank(&claude, ""), Some((1, None)));
    assert_eq!(provider_offer_rank(&claude, "cl"), Some((0, None)));
    assert_eq!(provider_offer_rank(&agy, "agy"), Some((0, None)));
    assert_eq!(provider_offer_rank(&claude, "opus"), Some((0, Some(("opus-4-6".into(), "Opus 4.6".into())))));
    assert_eq!(provider_offer_rank(&claude, "gpt"), None);
}

#[test]
fn mobile_failover_switches_away_from_offline_first_computer_to_online_peer() {
    // First computer (idx 0) offline, second computer (idx 1) online -> fails over to idx 1.
    assert_eq!(pick_failover_host_index(false, 0, false, None, &[false, true]), Some(1));
    // Current computer already online -> stays put.
    assert_eq!(pick_failover_host_index(false, 0, false, None, &[true, true]), None);
    // User has an open session on offline computer -> keeps reading transcript without jumping.
    assert_eq!(pick_failover_host_index(false, 0, true, None, &[false, true]), None);
    // User explicitly selected offline computer -> respects manual selection.
    assert_eq!(pick_failover_host_index(false, 0, false, Some(0), &[false, true]), None);
    // Desktop running its own local host -> does not hijack local host view.
    assert_eq!(pick_failover_host_index(true, 0, false, None, &[false, true]), None);
    // All paired computers offline -> stays put.
    assert_eq!(pick_failover_host_index(false, 0, false, None, &[false, false]), None);
}

#[test]
fn local_host_retry_backoff_and_dev_daemon_lookup_cover_windows_and_custom_targets() {
    use std::{path::Path, time::Duration};

    assert_eq!(host_retry_delay(0), Duration::from_secs(2));
    assert_eq!(host_retry_delay(1), Duration::from_secs(4));
    assert_eq!(host_retry_delay(2), Duration::from_secs(8));
    assert_eq!(host_retry_delay(3), Duration::from_secs(16));
    assert_eq!(host_retry_delay(4), Duration::from_secs(30));
    assert_eq!(host_retry_delay(99), Duration::from_secs(30));

    let candidates = dev_daemon_candidates(
        Path::new("/repo/Icebow"),
        Some(Path::new("/custom/targets")),
        Some(Path::new("/repo/Icebow/.nsh/windows/Icebow.exe")),
        "icebowd.exe",
    );
    assert!(candidates.contains(&Path::new("/custom/targets/debug/icebowd.exe").to_path_buf()));
    assert!(candidates.contains(&Path::new("/repo/Icebow/target/debug/icebowd.exe").to_path_buf()));
    assert!(candidates.contains(&Path::new("/repo/Icebow/target/release/icebowd.exe").to_path_buf()));
    assert!(candidates.contains(&Path::new("/repo/Icebow/build/Icebow-x64-debug/icebowd.exe").to_path_buf()));
}

#[test]
fn connected_host_propagates_fresher_reach_to_already_paired_offline_peers() {
    use std::{collections::HashMap, path::PathBuf};

    use icebow_proto::{Computer, HostId};

    let mac_id = HostId("a".repeat(64));
    let pc_id = HostId("b".repeat(64));
    let pc_folder = PathBuf::from("/phone/hosts/rockypc");
    let peers = vec![
        PeerReachSlot { folder: PathBuf::from("/phone"), host: mac_id.clone(), connected: true, awaiting_vouch: false },
        PeerReachSlot { folder: pc_folder.clone(), host: pc_id.clone(), connected: false, awaiting_vouch: false },
    ];
    let fresh_reach = vec!["203.211.106.43:61880".to_owned(), "https://aps1-1.relay.n0.iroh.link./".to_owned()];
    let computers =
        vec![Computer { id: pc_id.clone(), name: "ROCKYPC".into(), unasked: true, reach: fresh_reach.clone() }];

    let mut last_synced = HashMap::new();
    let updates = stale_peer_reach_updates(&peers, &computers, &mut last_synced);
    assert_eq!(updates, vec![(pc_folder.clone(), pc_id.clone(), fresh_reach.clone())]);

    // Unchanged reach must not re-schedule disk writes on every periodic look.
    assert!(stale_peer_reach_updates(&peers, &computers, &mut last_synced).is_empty());

    // Once the peer connects directly, last_synced resets so a subsequent offline reach change syncs again.
    let connected_peers = vec![
        PeerReachSlot { folder: PathBuf::from("/phone"), host: mac_id, connected: true, awaiting_vouch: false },
        PeerReachSlot { folder: pc_folder.clone(), host: pc_id.clone(), connected: true, awaiting_vouch: false },
    ];
    assert!(stale_peer_reach_updates(&connected_peers, &computers, &mut last_synced).is_empty());
    assert_eq!(stale_peer_reach_updates(&peers, &computers, &mut last_synced), vec![(pc_folder, pc_id, fresh_reach)]);
}

#[test]
fn meet_tracker_retries_failed_introductions_with_backoff_resets_on_reconnect_and_refreshes_computers() {
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };

    use icebow_proto::HostId;

    assert_eq!(meet_retry_delay(0), Duration::ZERO);
    assert_eq!(meet_retry_delay(1), Duration::from_secs(10));
    assert_eq!(meet_retry_delay(2), Duration::from_secs(20));
    assert_eq!(meet_retry_delay(3), Duration::from_secs(40));
    assert_eq!(meet_retry_delay(6), Duration::from_secs(300));

    let mac_folder = PathBuf::from("/phone");
    let pc_id = HostId("b".repeat(64));
    let t0 = Instant::now();
    let mut tracker = MeetTracker::default();

    // First introduction runs immediately and deduplicates while in-flight.
    assert_eq!(tracker.try_begin(&pc_id, t0), Some(true));
    assert_eq!(tracker.try_begin(&pc_id, t0 + Duration::from_secs(1)), None);

    // Transient failure backs off 10s (not 300s!) and then retries.
    tracker.finish(&pc_id, false, false, t0 + Duration::from_secs(2));
    assert_eq!(tracker.try_begin(&pc_id, t0 + Duration::from_secs(11)), None);
    assert_eq!(tracker.try_begin(&pc_id, t0 + Duration::from_secs(12)), Some(false));

    // Reconnecting the voucher host clears retry backoff immediately.
    tracker.finish(&pc_id, false, false, t0 + Duration::from_secs(13));
    assert_eq!(tracker.try_begin(&pc_id, t0 + Duration::from_secs(14)), None);
    tracker.on_host_connectivity(&mac_folder, false);
    tracker.on_host_connectivity(&mac_folder, true);
    assert_eq!(tracker.try_begin(&pc_id, t0 + Duration::from_secs(14)), Some(true));

    // Pending vouch cools down gently (20s) so awaiting_vouch peers can re-vouch if needed.
    tracker.finish(&pc_id, true, true, t0 + Duration::from_secs(15));
    assert_eq!(tracker.try_begin(&pc_id, t0 + Duration::from_secs(34)), None);
    assert_eq!(tracker.try_begin(&pc_id, t0 + Duration::from_secs(35)), Some(false));

    // Periodic Call::Computers refresh fires after 15s when a peer is offline, 60s when all online.
    assert!(!tracker.due_computers_refresh(&mac_folder, true, t0));
    assert!(!tracker.due_computers_refresh(&mac_folder, true, t0 + Duration::from_secs(14)));
    assert!(tracker.due_computers_refresh(&mac_folder, true, t0 + Duration::from_secs(15)));
    assert!(!tracker.due_computers_refresh(&mac_folder, false, t0 + Duration::from_secs(74)));
    assert!(tracker.due_computers_refresh(&mac_folder, false, t0 + Duration::from_secs(75)));
}

#[test]
fn step_session_follows_visual_sidebar_order_and_respects_settled_fold() {
    let make = |id: &str,
                state: icebow_proto::SessionState,
                settled: bool,
                pinned: bool,
                archived: bool,
                since_ms: u64,
                updated_ms: u64,
                from: Option<&str>| icebow_proto::SessionSummary {
        id: icebow_proto::SessionId(id.into()),
        title: String::new(),
        asked: None,
        projects: Vec::new(),
        state,
        says: String::new(),
        updated_ms,
        settled,
        pinned,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
        project_paths: Vec::new(),
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms,
        turns: 0,
        archived,
        created_ms: since_ms,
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
        from: from.map(|parent| icebow_proto::Asker {
            session: icebow_proto::SessionId(parent.into()),
            title: String::new(),
            on: String::new(),
            hops: 1,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        }),
        role: None,
        team: None,
    };

    // Intentionally ordered by Reverse(updated_ms) (like `Desk::sessions()`), which is opposite to
    // visual sidebar order across NeedsYou, Pinned, Working (by begun), and Done.
    let mut sessions = vec![
        make("done_new", icebow_proto::SessionState::Done, false, false, false, 0, 900, None),
        make("work_old_begun", icebow_proto::SessionState::Running, false, false, false, 100, 800, None),
        make("done_old", icebow_proto::SessionState::Done, false, false, false, 0, 700, None),
        make("work_new_begun", icebow_proto::SessionState::Running, false, false, false, 300, 200, None),
        make("work_child", icebow_proto::SessionState::Running, false, false, false, 250, 250, Some("work_new_begun")),
        make("work_other", icebow_proto::SessionState::Running, false, false, false, 240, 240, Some("work_new_begun")),
        make("pinned", icebow_proto::SessionState::Done, false, true, false, 0, 100, None),
        make("waiting", icebow_proto::SessionState::Waiting, false, false, false, 0, 50, None),
        make("s1", icebow_proto::SessionState::Done, true, false, false, 0, 40, None),
        make("s2", icebow_proto::SessionState::Done, true, false, false, 0, 30, None),
        make("archived", icebow_proto::SessionState::Done, false, false, true, 0, 950, None),
    ];
    sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_ms));

    let step = |cur: Option<&str>, dir: isize, include_settled: bool, expand_threads: bool| -> Option<&str> {
        let cur_owned = cur.map(str::to_owned);
        super::order::pick_step_session(
            &sessions,
            cur_owned.as_ref(),
            dir,
            include_settled,
            |s| s.id.0.clone(),
            |s| s,
            |_, asker| Some(asker.session.0.clone()),
            |_, role| Some(role.parent.0.clone()),
            |_, children| expand_threads && !children.is_empty(),
        )
        .map(|s| s.id.0.as_str())
    };

    // Visual sidebar top-to-bottom order (Settled collapsed, thread expanded):
    // waiting -> pinned -> work_new_begun -> its two children -> work_old_begun -> done_new -> done_old
    let expected =
        ["waiting", "pinned", "work_new_begun", "work_child", "work_other", "work_old_begun", "done_new", "done_old"];

    // Tapping `-` (dir = +1) moves strictly DOWN one row at a time, wrapping from bottom to top.
    for i in 0..expected.len() {
        let next = expected[(i + 1) % expected.len()];
        assert_eq!(step(Some(expected[i]), 1, false, true), Some(next), "down from {}", expected[i]);
    }

    // Tapping `+` (dir = -1) moves strictly UP one row at a time, wrapping from top to bottom.
    for i in 0..expected.len() {
        let prev = expected[(i + expected.len() - 1) % expected.len()];
        assert_eq!(step(Some(expected[i]), -1, false, true), Some(prev), "up from {}", expected[i]);
    }

    // Collapsed thread skips hidden child row.
    assert_eq!(step(Some("work_new_begun"), 1, false, false), Some("work_old_begun"));
    assert_eq!(step(Some("work_old_begun"), -1, false, false), Some("work_new_begun"));

    // Starting inside a collapsed Settled session (below active): `-` wraps to top, `+` moves up to bottom active.
    assert_eq!(step(Some("s1"), 1, false, true), Some("waiting"));
    assert_eq!(step(Some("s2"), -1, false, true), Some("done_old"));

    // When Settled fold is expanded, stepping down from bottom Done enters Settled, and `+` steps back up.
    assert_eq!(step(Some("done_old"), 1, true, true), Some("s1"));
    assert_eq!(step(Some("s1"), 1, true, true), Some("s2"));
    assert_eq!(step(Some("s1"), -1, true, true), Some("done_old"));

    // One started session stays right under the one that started it, however many began in between,
    // and the two hold the newer one's place. Under Done they come as given.
    let mut pairs = vec![
        make("asker", icebow_proto::SessionState::Running, false, false, false, 100, 500, None),
        make("between", icebow_proto::SessionState::Running, false, false, false, 200, 900, None),
        make("started", icebow_proto::SessionState::Running, false, false, false, 300, 950, Some("asker")),
        make("newest", icebow_proto::SessionState::Running, false, false, false, 400, 400, None),
        make("done_asker", icebow_proto::SessionState::Done, false, false, false, 10, 300, None),
        make("done_between", icebow_proto::SessionState::Done, false, false, false, 20, 310, None),
        make("done_started", icebow_proto::SessionState::Done, false, false, false, 30, 320, Some("done_asker")),
    ];
    pairs.sort_by_key(|s| std::cmp::Reverse(s.updated_ms));
    let listed = ["newest", "asker", "started", "between", "done_between", "done_asker", "done_started"];
    for (at, next) in listed.iter().zip(&listed[1..]) {
        let below = super::order::pick_step_session(
            &pairs,
            Some(&(*at).to_owned()),
            1,
            false,
            |s| s.id.0.clone(),
            |s| s,
            |_, asker| Some(asker.session.0.clone()),
            |_, role| Some(role.parent.0.clone()),
            |_, _| false,
        );
        assert_eq!(below.map(|s| s.id.0.as_str()), Some(*next), "down from {at}");
    }

    // When zero active sessions exist, stepping falls back to Settled sessions even when collapsed.
    let only_settled = vec![
        make("s1", icebow_proto::SessionState::Done, true, false, false, 0, 20, None),
        make("s2", icebow_proto::SessionState::Done, true, false, false, 0, 10, None),
    ];
    let picked = super::order::pick_step_session(
        &only_settled,
        Some(&"s1".to_owned()),
        1,
        false,
        |s| s.id.0.clone(),
        |s| s,
        |_, _| None,
        |_, role| Some(role.parent.0.clone()),
        |_, _| false,
    )
    .map(|s| s.id.0.as_str());
    assert_eq!(picked, Some("s2"));

    // A Done parent whose sidecar is Running promotes into Working order for stepping,
    // and a Done parent whose sidecar is Waiting promotes into NeedsYou order.
    let mut with_sidecars = vec![
        make("done_plain", icebow_proto::SessionState::Done, false, false, false, 10, 900, None),
        make("done_sc_work", icebow_proto::SessionState::Done, false, false, false, 20, 800, None),
        make("done_sc_wait", icebow_proto::SessionState::Done, false, false, false, 30, 700, None),
        icebow_proto::SessionSummary {
            role: Some(icebow_proto::SessionSidecar {
                agent_id: "codex-acp".into(),
                handle: "codex".into(),
                label: "Codex".into(),
                parent: icebow_proto::SessionId("done_sc_work".into()),
                parent_host: None,
                access: icebow_proto::SidecarAccess::ReadOnly,
                model: None,
                effort: None,
            }),
            ..make("sc_work", icebow_proto::SessionState::Running, false, false, false, 500, 950, None)
        },
        icebow_proto::SessionSummary {
            role: Some(icebow_proto::SessionSidecar {
                agent_id: "claude-agent-acp".into(),
                handle: "claude".into(),
                label: "Claude".into(),
                parent: icebow_proto::SessionId("done_sc_wait".into()),
                parent_host: None,
                access: icebow_proto::SidecarAccess::ReadOnly,
                model: None,
                effort: None,
            }),
            ..make("sc_wait", icebow_proto::SessionState::Waiting, false, false, false, 600, 960, None)
        },
    ];
    with_sidecars.sort_by_key(|s| std::cmp::Reverse(s.updated_ms));
    let step_sc = |cur: Option<&str>, dir: isize| -> Option<&str> {
        let cur_owned = cur.map(str::to_owned);
        super::order::pick_step_session(
            &with_sidecars,
            cur_owned.as_ref(),
            dir,
            false,
            |s| s.id.0.clone(),
            |s| s,
            |_, asker| Some(asker.session.0.clone()),
            |_, role| Some(role.parent.0.clone()),
            |_, _| false,
        )
        .map(|s| s.id.0.as_str())
    };
    assert_eq!(step_sc(None, 1), Some("done_sc_wait"));
    assert_eq!(step_sc(Some("done_sc_wait"), 1), Some("done_sc_work"));
    assert_eq!(step_sc(Some("done_sc_work"), 1), Some("done_plain"));
    assert_eq!(step_sc(Some("done_plain"), 1), Some("done_sc_wait"));
}

#[test]
fn matching_projects_keeps_same_project_across_machines_and_falls_back_to_just_chat() {
    let make = |id: &str, name: &str, repo: Option<&str>| Project {
        id: ProjectId(id.into()),
        name: name.into(),
        path: format!("/code/{name}"),
        repository: repo.is_some(),
        branch: None,
        github: repo.is_some(),
        github_repo: repo.map(str::to_owned),
        forge: repo.map(|_| icebow_proto::ForgeKind::GitHub),
        forge_host: None,
        forge_repo: repo.map(str::to_owned),
        added_ms: 0,
        logo: None,
        managed: false,
    };

    let mac_icebow = make("p1", "Icebow", Some("owner/Icebow"));
    let pc_icebow = make("p9", "Icebow", Some("owner/Icebow"));
    let pc_other = make("p2", "Other", Some("owner/Other"));

    // Same project on both machines stays selected.
    assert_eq!(
        super::matching_projects(std::slice::from_ref(&mac_icebow), &[pc_other.clone(), pc_icebow.clone()]),
        vec![ProjectId("p9".into())]
    );

    // Matching GitHub repo slug wins even when folder names differ across machines.
    let pc_renamed = make("p10", "icebow-win", Some("OWNER/icebow"));
    assert_eq!(
        super::matching_projects(std::slice::from_ref(&mac_icebow), &[pc_other.clone(), pc_renamed.clone()]),
        vec![ProjectId("p10".into())]
    );

    // When multiple checkouts share the same GitHub repo, exact name match beats an arbitrary one,
    // and otherwise recency order (first in `target`) breaks ties.
    assert_eq!(
        super::matching_projects(std::slice::from_ref(&mac_icebow), &[pc_renamed.clone(), pc_icebow.clone()]),
        vec![ProjectId("p9".into())]
    );
    let pc_recent = make("p11", "icebow-dev", Some("owner/Icebow"));
    assert_eq!(
        super::matching_projects(std::slice::from_ref(&mac_icebow), &[pc_recent, pc_renamed]),
        vec![ProjectId("p11".into())]
    );

    // Non-GitHub / local folders match by name (exact first, then case-insensitive).
    let mac_notes = make("p3", "Notes", None);
    let pc_notes_lower = make("p12", "notes", None);
    let pc_notes_exact = make("p13", "Notes", None);
    assert_eq!(
        super::matching_projects(std::slice::from_ref(&mac_notes), std::slice::from_ref(&pc_notes_lower)),
        vec![ProjectId("p12".into())]
    );
    assert_eq!(
        super::matching_projects(std::slice::from_ref(&mac_notes), &[pc_notes_lower, pc_notes_exact.clone()]),
        vec![ProjectId("p13".into())]
    );

    // One side missing github_repo (e.g. older daemon or stale metadata) still matches by name.
    let pc_icebow_no_slug = make("p14", "Icebow", None);
    assert_eq!(
        super::matching_projects(std::slice::from_ref(&mac_icebow), &[pc_icebow_no_slug]),
        vec![ProjectId("p14".into())]
    );

    // Conflicting GitHub repos with the same folder name do NOT falsely match.
    let mac_work_app = make("p4", "app", Some("acme/app"));
    let pc_personal_app = make("p15", "app", Some("me/app"));
    assert!(super::matching_projects(&[mac_work_app], &[pc_personal_app]).is_empty());

    // Missing project on the target machine falls back to empty (No project).
    assert!(super::matching_projects(std::slice::from_ref(&mac_icebow), std::slice::from_ref(&pc_other)).is_empty());

    // No project on the source machine stays No project on the target machine.
    assert!(super::matching_projects(&[], &[pc_icebow.clone(), pc_other.clone()]).is_empty());

    // Multi-project selection keeps all matching projects in order and drops unmatched ones.
    let mac_missing = make("p5", "OnlyOnMac", None);
    assert_eq!(
        super::matching_projects(
            &[mac_icebow.clone(), mac_missing.clone(), mac_notes],
            &[pc_other.clone(), pc_notes_exact, pc_icebow.clone()]
        ),
        vec![ProjectId("p9".into()), ProjectId("p13".into())]
    );

    // Switching computers without a matching project preserves the target computer's own last
    // active selection (or falls back to its most recent project) instead of jumping to No project.
    assert_eq!(
        super::resolve_switched_projects(
            std::slice::from_ref(&mac_missing),
            &[ProjectId("p2".into())],
            &[pc_icebow.clone(), pc_other.clone()],
        ),
        vec![ProjectId("p2".into())]
    );
    assert_eq!(
        super::resolve_switched_projects(
            std::slice::from_ref(&mac_missing),
            &[],
            &[pc_icebow.clone(), pc_other.clone()],
        ),
        vec![ProjectId("p9".into())]
    );
    assert_eq!(
        super::resolve_switched_projects(
            std::slice::from_ref(&mac_icebow),
            &[ProjectId("p2".into())],
            &[pc_other, pc_icebow],
        ),
        vec![ProjectId("p9".into())]
    );
    assert!(super::resolve_switched_projects(std::slice::from_ref(&mac_missing), &[], &[]).is_empty());
}

#[test]
fn switching_hosts_and_background_updates_never_leave_two_sessions_open() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    use icebow_client::Update;
    use icebow_proto::{Quote, SessionId};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    type BenchOutcome = Mutex<Option<Result<(), String>>>;
    static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
    let result = RESULT.get_or_init(|| Mutex::new(None));
    *result.lock().unwrap() = None;

    #[component]
    fn MultiHostSelectionBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-multi-sel-{}", std::process::id()));
            let mac_home = root.join("mac");
            let pc_home = root.join("pc");
            let _ = std::fs::create_dir_all(&mac_home);
            let _ = std::fs::create_dir_all(&pc_home);

            let outcome = (|| -> Result<(), String> {
                let desk = super::Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
                let hosts = untracked(|| desk.hosts());
                let (mac, pc) = (hosts[0], hosts[1]);
                let w1365 = SessionId("w1365".into());
                let w213 = SessionId("w213".into());
                let w214 = SessionId("w214".into());

                // 1. Open w213 on remote ROCKYPC, then switch to local Mac via `start_in`
                //    and start w1365 (the exact multi-selection repro).
                desk.open_on(&pc, &w213);
                if !untracked(|| desk.is_open(&pc, &w213) && pc.is_open(&w213) && !mac.is_open(&w1365)) {
                    return Err("expected pc w213 open initially".into());
                }

                desk.start_in(&mac, &ProjectId("icebow".into()));
                if untracked(|| pc.is_open(&w213) || desk.is_open(&pc, &w213)) {
                    return Err("start_in on mac must close pc w213".into());
                }

                mac.hear_for_test(Update::Started(w1365.clone()));
                if !untracked(|| desk.is_open(&mac, &w1365) && mac.is_open(&w1365)) {
                    return Err("mac w1365 should open when started on current host".into());
                }
                if untracked(|| pc.is_open(&w213) || desk.is_open(&pc, &w213)) {
                    return Err("pc w213 must stay closed after mac w1365 starts".into());
                }

                // 2. Switching via `work_on`, `chat_on`, and `show` also clears the previous host.
                desk.work_on(&pc);
                if untracked(|| mac.is_open(&w1365) || desk.is_open(&mac, &w1365)) {
                    return Err("work_on(pc) must close mac w1365".into());
                }

                desk.open_on(&pc, &w213);
                desk.chat_on(&mac);
                if untracked(|| pc.is_open(&w213) || desk.is_open(&pc, &w213)) {
                    return Err("chat_on(mac) must close pc w213".into());
                }

                // A new session sent on another computer than the one shown takes the model picked for
                // the agent it names along, once.
                let model = || untracked(|| desk.sidecar_draft_for("codex").model);
                desk.update_sidecar_draft("codex", |draft| draft.model = Some("deep".into()));
                desk.chat_on(&pc);
                desk.carry_sidecar_draft(mac, pc);
                if model().as_deref() != Some("deep") {
                    return Err("the model picked on mac must go to pc".into());
                }
                desk.chat_on(&mac);
                if model().is_some() {
                    return Err("the model picked must not stay on mac".into());
                }

                desk.open_on(&pc, &w213);
                desk.show(&mac);
                if untracked(|| pc.is_open(&w213) || desk.is_open(&pc, &w213)) {
                    return Err("show(mac) must close pc w213".into());
                }

                // 3. A delayed `Update::Started` on a non-current host must not open a second session.
                desk.open_on(&mac, &w1365);
                pc.hear_for_test(Update::Started(w214.clone()));
                if untracked(|| pc.is_open(&w214) || desk.is_open(&pc, &w214)) {
                    return Err("background host Started must not open a session while another host is shown".into());
                }
                if !untracked(|| desk.is_open(&mac, &w1365)) {
                    return Err("mac w1365 should remain open".into());
                }

                // 4. Opening a plan from a non-current (Beside) host must not open it in the main pane.
                pc.open_plan(&w213);
                if untracked(|| pc.is_open(&w213) || desk.is_open(&pc, &w213)) {
                    return Err("open_plan on non-current host must not set host.open".into());
                }
                if !untracked(|| desk.is_open(&mac, &w1365)) {
                    return Err("mac w1365 should remain the sole open session".into());
                }

                // 5. `desk.ask_about` on another host switches cleanly and attaches the quote there.
                desk.ask_about(&pc, &w213, Quote { words: "check this".into(), reply: "looks good".into() });
                if !untracked(|| desk.is_open(&pc, &w213) && !mac.is_open(&w1365) && !desk.is_open(&mac, &w1365)) {
                    return Err("ask_about on pc must switch to pc w213 and close mac w1365".into());
                }
                let quotes = untracked(|| desk.drafts().quotes().get());
                if quotes.len() != 1 || quotes[0].words != "check this" {
                    return Err(format!("expected quote attached to pc w213, got {quotes:?}"));
                }

                let hosts_to_end = (mac, pc);
                let dir_to_clean = root.clone();
                cleanup(move || {
                    hosts_to_end.0.end();
                    hosts_to_end.1.end();
                    let _ = std::fs::remove_dir_all(&dir_to_clean);
                });
                Ok(())
            })();

            *RESULT.get().unwrap().lock().unwrap() = Some(outcome);
            view().w(px(40.0)).h(px(20.0)).test_id("multi-host-bench-done").child(text("done"))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<MultiHostSelectionBench>());
    cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:multi-host-bench-done")?;
    drop(app);
    result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
}

#[test]
fn enabling_local_host_from_first_run_triggers_host_start() -> Result<(), String> {
    use std::sync::{Mutex, OnceLock};

    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    type BenchOutcome = Mutex<Option<Result<(), String>>>;
    static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
    let result = RESULT.get_or_init(|| Mutex::new(None));
    *result.lock().unwrap() = None;

    #[component]
    fn FirstRunLocalHostBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-first-run-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::create_dir_all(&root);

            let desk = super::Desk::test_first_run(root.clone());
            let start_calls = signal(0_usize);
            let own_changes = signal(0_usize);

            // Holds the placeholder host now, as the top bar does, and must let go of it once it ends.
            let followed = computed(move || desk.current());
            let _ = untracked(|| followed.get());

            // Mirror `Desk::watch_hosts`'s host-start watcher without launching a real `icebowd`.
            desk.watch_local_host_link(move || start_calls.update(|n| *n += 1));
            effect(move || {
                let _ = desk.own();
                own_changes.update(|n| *n += 1);
            });

            let precheck = (|| -> Result<(), String> {
                if untracked(|| desk.local_host_on() || desk.starting_local_host() || desk.own().is_some()) {
                    return Err("fresh first-run desk must start without a local host".into());
                }
                desk.set_local_host(true);
                if !untracked(|| desk.local_host_on() && desk.starting_local_host() && desk.own().is_none()) {
                    return Err("set_local_host(true) must enter starting_local_host handoff immediately".into());
                }
                Ok(())
            })();

            let dir_to_clean = root.clone();
            cleanup(move || {
                for host in untracked(|| desk.hosts()) {
                    host.end();
                }
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            let precheck_ok = precheck.is_ok();
            let ready = computed(move || {
                precheck_ok
                    && start_calls.get() > 0
                    && desk.own().is_some()
                    && !desk.starting_local_host()
                    && desk.local_host_on()
            });

            effect(move || {
                if let Err(why) = &precheck {
                    *RESULT.get().unwrap().lock().unwrap() = Some(Err(why.clone()));
                } else if ready.get() {
                    // Adding an unrelated remote host must not re-fire `desk.own()` subscribers.
                    let before_remote = own_changes.get_untracked();
                    let remote_dir = root.join("remote");
                    let _ = std::fs::create_dir_all(&remote_dir);
                    let remote = desk.owner.run(|| {
                        crate::host::Host::start_test(
                            crate::host::Place::Elsewhere { home: remote_dir, code: None },
                            desk.shared,
                        )
                    });
                    desk.hosts.update(|all| all.push(remote));
                    let after_remote = own_changes.get_untracked();
                    let outcome = if untracked(|| followed.get()).elsewhere() {
                        Err("what follows desk.current() must move to the local host that replaced it".into())
                    } else if after_remote == before_remote {
                        Ok(())
                    } else {
                        Err(format!(
                            "adding an unrelated remote host must not notify desk.own() ({before_remote} -> {after_remote})"
                        ))
                    };
                    *RESULT.get().unwrap().lock().unwrap() = Some(outcome);
                }
            });

            view().w(px(40.0)).h(px(20.0)).child(when(
                move || ready.get(),
                move || view().test_id("first-run-host-started").child(text("started")),
            ))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<FirstRunLocalHostBench>());
    cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    app.wait_for("id:first-run-host-started")?;
    drop(app);
    result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
}

#[test]
fn per_session_sidecar_follows_owner_tracks_background_unread_and_persists() -> Result<(), String> {
    use std::{
        path::PathBuf,
        rc::Rc,
        sync::{Mutex, OnceLock},
    };

    use icebow_client::Update;
    use icebow_proto::{SessionId, SessionState, SidecarContextMode};
    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    type BenchOutcome = Mutex<Option<Result<(), String>>>;
    static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
    let result = RESULT.get_or_init(|| Mutex::new(None));
    *result.lock().unwrap() = None;

    #[component]
    fn PerSessionSidecarBench() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let root = std::env::temp_dir().join(format!("icebow-sidecar-follow-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let home = root.join("local");
            let _ = std::fs::create_dir_all(&home);

            let desk = super::Desk::test_with_homes(std::slice::from_ref(&home));
            let host = untracked(|| desk.hosts()[0]);

            let sess_a = SessionId("w-sessA".into());
            let sess_b = SessionId("w-sessB".into());
            let sess_c = SessionId("w-sessC".into());
            let side_a = SessionId("w-sideA".into());
            let side_b = SessionId("w-sideB".into());

            let initial_sessions = || {
                vec![
                    make_session("w-sessA", "Session A", SessionState::Done, 2, 100),
                    make_session("w-sessB", "Session B", SessionState::Done, 2, 200),
                    make_session("w-sessC", "Session C", SessionState::Done, 1, 300),
                    make_sidecar("w-sideA", "w-sessA", "claude", "Claude Code", SessionState::Running, 150),
                    make_sidecar("w-sideB", "w-sessB", "codex", "Codex", SessionState::Done, 250),
                ]
            };

            let phase_btn = |id: &'static str, run: Box<dyn Fn()>| {
                nsh_base::button().test_id(id).w(px(30.0)).h(px(20.0)).on_press(run).child(text(id))
            };

            let failed = Rc::new(std::cell::Cell::new(false));
            let record_err = {
                let failed = Rc::clone(&failed);
                move |res: Result<(), String>| {
                    if let Err(err) = res
                        && !failed.replace(true)
                    {
                        *RESULT.get().unwrap().lock().unwrap() = Some(Err(err));
                    }
                }
            };

            let home_p1 = home.clone();
            let sess_a_p1 = sess_a.clone();
            let sess_b_p1 = sess_b.clone();
            let sess_c_p1 = sess_c.clone();
            let side_a_p1 = side_a.clone();
            let side_b_p1 = side_b.clone();
            let err_p1 = record_err.clone();
            let run_p1 = move || {
                err_p1((|| -> Result<(), String> {
                    let _ = &home_p1;
                    host.hear_for_test(Update::Sessions(initial_sessions()));
                    // Seed baseline activity tracker on initial snapshot.
                    desk.reconcile_sidecars();

                    // 1. Open Session A and open its @claude sidecar.
                    desk.open_on(&host, &sess_a_p1);
                    desk.open_sidecar(&host, &side_a_p1);
                    if untracked(|| desk.stage().beside()) != Some((host, side_a_p1.clone())) {
                        return Err("Session A sidecar should be open in Right Stage".into());
                    }

                    // Scope inline sidecar draft and reply draft to Session A.
                    desk.update_sidecar_draft("claude", |d| d.context_mode = SidecarContextMode::DiffAndGoal);
                    desk.reply_to(host, &side_a_p1).draft().set("follow up for A".into());

                    // 2. Switch A -> C (no sidecar): Stage auto-collapses cleanly.
                    desk.open_on(&host, &sess_c_p1);
                    if untracked(|| desk.stage().is_open() || desk.stage().beside().is_some()) {
                        return Err("Switching A -> C (no sidecar) must auto-collapse Stage".into());
                    }
                    if untracked(|| desk.sidecar_draft_for("claude").context_mode) != SidecarContextMode::Auto {
                        return Err("Session A sidecar draft override leaked into Session C".into());
                    }

                    // 3. Switch C -> A: Session A's open sidecar restores automatically, along with
                    //    its scoped drafts.
                    desk.open_on(&host, &sess_a_p1);
                    if untracked(|| desk.stage().beside()) != Some((host, side_a_p1.clone())) {
                        return Err("Switching C -> A must restore Session A's open sidecar".into());
                    }
                    if untracked(|| desk.sidecar_draft_for("claude").context_mode) != SidecarContextMode::DiffAndGoal {
                        return Err("Session A inline sidecar draft override should be preserved".into());
                    }
                    if desk.reply_to(host, &side_a_p1).draft().get_untracked() != "follow up for A" {
                        return Err("Session A sidecar reply draft should be preserved".into());
                    }

                    // 4. Open Terminal alongside A's sidecar, then switch to C: sidecar collapses
                    //    while Terminal stays open.
                    desk.stage().open(crate::stage::SurfaceId::terminal());
                    desk.open_on(&host, &sess_c_p1);
                    if !untracked(|| {
                        desk.stage().is_surface_open(&crate::stage::SurfaceId::terminal())
                            && !desk.stage().is_surface_open(&crate::stage::SurfaceId::session())
                            && desk.stage().beside().is_none()
                    }) {
                        return Err("Suspending sidecar on A -> C must preserve Terminal surface".into());
                    }
                    desk.stage().close_surface(&crate::stage::SurfaceId::terminal());

                    // 5. Switch to Session B and open B's @codex sidecar, then verify A <-> B swaps
                    //    strictly between A's @claude and B's @codex.
                    desk.open_on(&host, &sess_b_p1);
                    desk.open_sidecar(&host, &side_b_p1);
                    if untracked(|| desk.stage().beside()) != Some((host, side_b_p1.clone())) {
                        return Err("Session B sidecar should be open".into());
                    }
                    desk.open_on(&host, &sess_a_p1);
                    if untracked(|| desk.stage().beside()) != Some((host, side_a_p1.clone())) {
                        return Err("Switching B -> A must show A's sidecar".into());
                    }
                    desk.open_on(&host, &sess_b_p1);
                    if untracked(|| desk.stage().beside()) != Some((host, side_b_p1.clone())) {
                        return Err("Switching A -> B must show B's sidecar".into());
                    }

                    // 6a. While viewing Session B, Session A's @claude finishes Running -> Done.
                    let mut completed = initial_sessions();
                    completed[3].state = SessionState::Done;
                    completed[3].updated_ms = 500;
                    host.hear_for_test(Update::Sessions(completed));
                    Ok(())
                })());
            };

            let sess_a_p2 = sess_a.clone();
            let side_a_p2 = side_a.clone();
            let side_b_p2 = side_b.clone();
            let err_p2 = record_err.clone();
            let run_p2 = move || {
                err_p2((|| -> Result<(), String> {
                    // 6b. Reactive watch_sidecars marked A's finished sidecar unread.
                    if !untracked(|| desk.is_sidecar_unread(&host, &side_a_p2)) {
                        return Err("A's sidecar finishing while viewing B must be marked unread".into());
                    }
                    if untracked(|| desk.is_sidecar_unread(&host, &side_b_p2)) {
                        return Err("B's viewed sidecar must not be marked unread".into());
                    }
                    let row_a = untracked(|| desk.sidecar_row_activity(host, &sess_a_p2));
                    if row_a != Some(("claude".to_owned(), super::sidecars::SidecarActivityKind::Unread, 1)) {
                        return Err(format!("expected Unread row badge for Session A, got {row_a:?}"));
                    }

                    // Switching back to A auto-restores @claude and clears its unread badge.
                    desk.open_on(&host, &sess_a_p2);
                    if untracked(|| desk.is_sidecar_unread(&host, &side_a_p2)) {
                        return Err("Viewing A's restored sidecar must clear its unread badge".into());
                    }

                    // 7a. Explicitly closing A's sidecar via Stage's header X close_surface.
                    desk.stage().close_surface(&crate::stage::SurfaceId::session());
                    if untracked(|| desk.stage().is_open()) {
                        return Err("Closing A's sole sidecar must close Stage".into());
                    }
                    Ok(())
                })());
            };

            let home_p3 = home.clone();
            let sess_a_p3 = sess_a.clone();
            let sess_b_p3 = sess_b.clone();
            let side_a_p3 = side_a.clone();
            let side_b_p3 = side_b.clone();
            let err_p3 = record_err.clone();
            let run_p3 = move || {
                err_p3((|| -> Result<(), String> {
                    // 7b. Verify explicit close persisted collapsed state across B -> A while
                    //     remembering focused @claude.
                    desk.open_on(&host, &sess_b_p3);
                    if untracked(|| desk.stage().beside()) != Some((host, side_b_p3.clone())) {
                        return Err("Session B's sidecar must still open after closing A's".into());
                    }
                    desk.open_on(&host, &sess_a_p3);
                    if untracked(|| desk.stage().is_open() || desk.stage().beside().is_some()) {
                        return Err("Explicitly closed A sidecar must stay collapsed on B -> A".into());
                    }
                    if untracked(|| desk.focused_sidecar_for(host, &sess_a_p3))
                        != Some((home_p3.clone(), side_a_p3.clone()))
                    {
                        return Err("Closing A's sidecar must still remember focused @claude".into());
                    }

                    // 8a. Invocation arriving for A while user is viewing B.
                    desk.open_on(&host, &sess_b_p3);
                    host.hear_for_test(Update::SidecarInvoked {
                        parent: sess_a_p3.clone(),
                        child: side_a_p3.clone(),
                        host: None,
                        agent: "claude".into(),
                        handle: "claude".into(),
                    });
                    Ok(())
                })());
            };

            let home_p4 = home.clone();
            let sess_a_p4 = sess_a.clone();
            let sess_b_p4 = sess_b.clone();
            let side_a_p4 = side_a.clone();
            let side_b_p4 = side_b.clone();
            let err_p4 = record_err.clone();
            let run_p4 = move || {
                err_p4((|| -> Result<(), String> {
                    // 8b. Background SidecarInvoked for A must not yank user off B.
                    if !untracked(|| desk.is_open(&host, &sess_b_p4)) {
                        return Err("Background SidecarInvoked for A must not yank user off Session B".into());
                    }
                    if untracked(|| desk.stage().beside()) != Some((host, side_b_p4.clone())) {
                        return Err("Stage must remain on B's sidecar while viewing B".into());
                    }
                    desk.open_on(&host, &sess_a_p4);
                    if untracked(|| desk.stage().beside()) != Some((host, side_a_p4.clone())) {
                        return Err("Switching back to A must open the newly invoked A sidecar".into());
                    }

                    // 9. Persistence across restart: a fresh Desk restores B's open sidecar.
                    let mut completed = initial_sessions();
                    completed[3].state = SessionState::Done;
                    completed[3].updated_ms = 500;
                    let desk2 = super::Desk::test_with_homes(std::slice::from_ref(&home_p4));
                    let host2 = untracked(|| desk2.hosts()[0]);
                    host2.hear_for_test(Update::Sessions(completed.clone()));
                    desk2.open_on(&host2, &sess_b_p4);
                    if untracked(|| desk2.stage().beside()) != Some((host2, side_b_p4.clone())) {
                        host2.end();
                        return Err("Fresh Desk must restore persisted open sidecar for Session B".into());
                    }
                    host2.end();

                    // 10. Resetting A's sidecar is strictly scoped to A and leaves B intact.
                    desk.reset_sidecar(host, &sess_a_p4, "claude", host, &side_a_p4);
                    if untracked(|| desk.stage().beside().is_some()) {
                        return Err("Resetting A's active sidecar must hide it".into());
                    }
                    if !desk.reply_to(host, &side_a_p4).draft().get_untracked().is_empty() {
                        return Err("Resetting A's sidecar must clear its reply draft".into());
                    }
                    desk.open_on(&host, &sess_b_p4);
                    if untracked(|| desk.stage().beside()) != Some((host, side_b_p4.clone())) {
                        return Err("Resetting A's sidecar must not affect Session B's sidecar".into());
                    }

                    // 11a. Archive Session B.
                    let mut archived_b = completed;
                    archived_b[1].archived = true;
                    archived_b[4].archived = true;
                    host.hear_for_test(Update::Sessions(archived_b));
                    Ok(())
                })());
            };

            let home_p5 = home.clone();
            let err_p5 = record_err.clone();
            let failed_p5 = Rc::clone(&failed);
            let run_p5 = move || {
                err_p5((|| -> Result<(), String> {
                    // 11b. Archiving Session B pruned B's persisted sidecar pane entry and hid it.
                    if untracked(|| desk.stage().beside().is_some()) {
                        return Err("Archiving Session B must hide B's sidecar".into());
                    }
                    let saved = crate::prefs::Prefs::start(home_p5.clone()).sidecar_panes();
                    if saved.contains_key(&(PathBuf::from(&home_p5), "w-sessB".to_owned())) {
                        return Err("Archiving Session B must prune its persisted sidecar pane state".into());
                    }
                    Ok(())
                })());
                if !failed_p5.get() {
                    *RESULT.get().unwrap().lock().unwrap() = Some(Ok(()));
                }
            };

            let dir_to_clean = root.clone();
            cleanup(move || {
                host.end();
                let _ = std::fs::remove_dir_all(&dir_to_clean);
            });

            view()
                .flex_row()
                .gap_1()
                .child(phase_btn("phase-1", Box::new(run_p1)))
                .child(phase_btn("phase-2", Box::new(run_p2)))
                .child(phase_btn("phase-3", Box::new(run_p3)))
                .child(phase_btn("phase-4", Box::new(run_p4)))
                .child(phase_btn("phase-5", Box::new(run_p5)))
        })
    }

    let mut cfg = EngineConfig::new(Root::of::<PerSessionSidecarBench>());
    cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
    let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
    for id in ["id:phase-1", "id:phase-2", "id:phase-3", "id:phase-4", "id:phase-5"] {
        app.wait_for(id)?;
        app.press(id)?;
    }
    drop(app);
    result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
}

/// Runs `check` on a desk with two computers, this one first, each hearing what it is told.
fn on_two_computers(name: &'static str, check: fn(&super::Desk) -> Result<(), String>) -> Result<(), String> {
    use std::sync::Mutex;

    use nsh_core::prelude::*;
    use nsh_engine::{EngineConfig, Points, Root};
    use nsh_testing::Headless;

    type Check = fn(&super::Desk) -> Result<(), String>;
    // The engine has a thread of its own, so what it runs and what came of it are kept here, one
    // test at a time.
    static TURN: Mutex<()> = Mutex::new(());
    static CHECK: Mutex<Option<(&'static str, Check)>> = Mutex::new(None);
    static OUTCOME: Mutex<Option<Result<(), String>>> = Mutex::new(None);

    #[component]
    fn TwoComputers() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(|| {
            let (name, check) = CHECK.lock().unwrap().take().expect("a check to run");
            let root = std::env::temp_dir().join(format!("icebow-{name}-{}", std::process::id()));
            let homes = [root.join("mac"), root.join("pc")];
            for home in &homes {
                let _ = std::fs::create_dir_all(home);
            }
            let desk = super::Desk::test_with_homes(&homes);
            *OUTCOME.lock().unwrap() = Some(untracked(|| check(&desk)));
            cleanup(move || {
                for host in untracked(|| desk.hosts()) {
                    host.end();
                }
                let _ = std::fs::remove_dir_all(&root);
            });
            view().w(px(40.0)).h(px(20.0)).test_id("checked").child(text("done"))
        })
    }

    let _turn = TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    *CHECK.lock().unwrap() = Some((name, check));
    *OUTCOME.lock().unwrap() = None;
    let mut config = EngineConfig::new(Root::of::<TwoComputers>());
    config.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:checked")?;
    drop(app);
    OUTCOME.lock().unwrap().take().unwrap_or_else(|| Err("nothing was checked".into()))
}

fn done_session(id: &str, title: &str, at: u64) -> icebow_proto::SessionSummary {
    make_session(id, title, icebow_proto::SessionState::Done, 1, at)
}

#[test]
fn sessions_named_in_what_is_said_about_a_quote_go_with_the_message() -> Result<(), String> {
    use icebow_client::Update;
    use icebow_proto::{Quote, SessionId};

    on_two_computers("quote-names", |desk| {
        let hosts = desk.hosts();
        let (mac, pc) = (hosts[0], hosts[1]);
        mac.hear_for_test(Update::Sessions(vec![
            done_session("w-4k9m2x", "Schedules", 100),
            done_session("w-7646zm", "The one open", 200),
            done_session("w-bfyy65", "Only quoted", 300),
        ]));
        pc.hear_for_test(Update::Host("ROCKYPC".into()));
        pc.hear_for_test(Update::Sessions(vec![done_session("w191", "On the PC", 400)]));
        let open = SessionId("w-7646zm".into());
        let quote = |words: &str, reply: &str| Quote { words: words.into(), reply: reply.into() };
        desk.ask_about(&mac, &open, quote("wake a lead", "w-4k9m2x does that, and w-7646zm is here"));
        desk.ask_about(&mac, &open, quote("see w-bfyy65", "w191 did"));

        let (text, pointed) = desk.with_sessions_named("Compare with w-4k9m2x", mac);
        let named: Vec<&str> = pointed.iter().map(|at| at.session.0.as_str()).collect();
        if text != "Compare with w-4k9m2x" || named != ["w-4k9m2x", "w191"] {
            return Err(format!(
                "each session the person names goes along once, not the open one: {text:?}, {named:?}"
            ));
        }
        let replies: Vec<String> = desk.drafts().quotes().get().into_iter().map(|quote| quote.reply).collect();
        if replies != ["w-4k9m2x does that, and w-7646zm is here", "w191 on ROCKYPC did"] {
            return Err(format!("a legacy id on another computer gets its name: {replies:?}"));
        }
        Ok(())
    })
}

#[test]
fn the_session_whose_whole_id_is_written_in_a_quotes_reply_is_offered_first() -> Result<(), String> {
    use icebow_client::Update;

    use crate::ui::Asked;

    on_two_computers("quote-offers", |desk| {
        let hosts = desk.hosts();
        let newer = (170..179).map(|n| done_session(&format!("w{n}"), "Newer", 1000 + n));
        hosts[0].hear_for_test(Update::Sessions(newer.collect()));
        hosts[1].hear_for_test(Update::Sessions(vec![done_session("w17", "The one written", 100)]));
        for (written, asked) in
            [("As in w17", Asked::Session("w17".into())), ("As in @w17", Asked::Mention("w17".into()))]
        {
            let offered = desk.session_offers(written, &asked);
            let ids: Vec<&str> = offered.iter().map(|listed| listed.session.id.0.as_str()).collect();
            if ids != ["w17", "w178", "w177", "w176", "w175", "w174"] {
                return Err(format!("{written:?} offers {ids:?}"));
            }
        }
        Ok(())
    })
}
