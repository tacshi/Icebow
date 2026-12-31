//! Starting standalone top-level sessions and brand-new teams from an existing session via
//! `start_session` (`mode: "standalone"` / `"new_team"`).

use std::path::Path;

use icebow_client::Update;
use icebow_proto::{Call, Saying, SessionId, SessionState, StartMode};
use serde_json::json;

use super::{asked, find, first_is, last_message, on_its_own, steps};
use crate::common::{Person, connected, device, sessions_when, until};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.org", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn watch_spawned(home: &Path, session: &SessionId) -> Vec<SessionId> {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if of == session => {
            Some(steps.iter().filter_map(|step| step.spawned.as_ref().map(|card| card.child.clone())).collect())
        }
        _ => None,
    })
}

#[test]
fn new_team_and_standalone_start_separate_top_level_sessions_without_hijacking_the_caller() {
    let (home, _host, own, updates) = on_its_own("errand-detached-new-team");
    let repo = home.join("workspace");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("base.txt"), "main\n").unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "-m", "initial"]);
    let trunk_head = git(&repo, &["rev-parse", "HEAD"]);

    assert!(own.add_project(repo.to_str().unwrap()));
    let project = icebow_proto::ProjectId("p1".into());
    assert!(own.does(Call::Send(Saying {
        projects: vec![project],
        text: "Original speech work".into(),
        ..Default::default()
    })));
    let caller = sessions_when(&updates, first_is(SessionState::Done)).remove(0).id;
    let caller_wt = home.join("worktrees").join(&caller.0).join("workspace");
    std::fs::write(caller_wt.join("speech.txt"), "unmerged speech commit\n").unwrap();
    git(&caller_wt, &["add", "--all"]);
    git(&caller_wt, &["commit", "-m", "speech wip"]);

    // 1. `mode: "new_team"` with `folders` & `worktree` omitted asks to start a new team in the
    //    caller's project, starts a separate top-level planned Team session on a fresh trunk
    //    worktree, returns immediately with its session ID, and leaves the caller solo.
    let launch_team = json!({
        "mode": "new_team",
        "request": "Build the six plugin abilities\nwith full details in plugin-abilities.md",
        "agent": "Wren",
    });
    assert!(own.does(Call::Send(Saying {
        session: Some(caller.clone()),
        text: format!("use icebow.start_session {launch_team}"),
        ..Default::default()
    })));
    let (asking, req) = asked(&updates);
    assert_eq!(asking, caller);
    assert_eq!(req.title, "Start a new team on this computer in workspace with Wren to do this?");
    assert!(own.choose(&caller, &req.id, "always"));

    let after_team = sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == caller && it.state == SessionState::Done)
            && s.iter()
                .any(|it| it.title.starts_with("Build the six plugin abilities") && it.state == SessionState::Done)
    });
    let caller_summary = find(&after_team, &caller);
    assert!(caller_summary.team.is_none(), "caller must not become a team lead: {:?}", caller_summary.team);

    let team_session = after_team.iter().find(|it| it.title.starts_with("Build the six plugin abilities")).unwrap();
    assert_ne!(team_session.id, caller);
    assert!(team_session.from.is_none(), "new team must be a top-level session, not a child");
    assert_eq!(team_session.agent, "Wren");
    let meta = team_session.team.as_ref().expect("new team session must be a planned team lead");
    assert!(meta.is_root && meta.planned && meta.root == team_session.id, "{meta:?}");

    let caller_reply = last_message(&home, &caller);
    assert!(
        caller_reply.contains(&format!("Started a new team in session {} on The Mac.", team_session.id.0)),
        "{caller_reply}"
    );
    let spawned = watch_spawned(&home, &caller);
    assert!(spawned.contains(&team_session.id), "caller timeline should show clickable Spawned card: {spawned:?}");
    let caller_steps = steps(&home, &caller, 1);
    assert!(
        caller_steps.iter().any(|s| s == "Started a new team: Build the six plugin abilities with full details in plugin-abilities.md"),
        "{caller_steps:?}"
    );

    // New team got its own fresh worktree branched from trunk (not caller's unmerged speech commit),
    // received agent-started attribution (not masquerading as direct user text) + Team mode lead
    // instructions, and shows up in search / past_sessions as started by another agent.
    let team_wt = home.join("worktrees").join(&team_session.id.0).join("workspace");
    assert!(team_wt.is_dir(), "expected fresh worktree at {}", team_wt.display());
    assert_eq!(git(&team_wt, &["rev-parse", "HEAD"]), trunk_head, "new team must branch from trunk");
    assert!(!team_wt.join("speech.txt").exists(), "must not include caller's unmerged branch commits");
    let team_reply = last_message(&home, &team_session.id);
    assert!(team_reply.contains("not directly by the person"), "{team_reply}");
    assert!(team_reply.contains("does not report back to"), "{team_reply}");
    assert!(!team_reply.contains("passed back to it by itself"), "{team_reply}");
    assert!(team_reply.contains("Team mode: you are the team lead"), "{team_reply}");
    let team_steps = steps(&home, &team_session.id, 1);
    assert!(
        team_steps.iter().any(|s| s.starts_with("Asked by the agent of")),
        "detached session must record who started it: {team_steps:?}"
    );
    let db = rusqlite::Connection::open(home.join("state.sqlite")).unwrap();
    db.execute("UPDATE sessions SET title = 'Six abilities' WHERE public_id = ?1", [&team_session.id.0]).unwrap();
    let search = icebow_client::ask_once(&home, Call::SearchSessions { query: "plugin-abilities.md".into() }).unwrap();
    let hit = search["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["session"] == team_session.id.0)
        .expect("detached session should appear in search");
    assert_eq!(hit["by_person"], false, "detached opening must not be attributed to the person: {hit}");

    // 2. `mode: "standalone"` with `worktree: "share"` and omitted `folders` inherits the caller's
    //    actual checkout folder directly (`made == false`) without taking worktree ownership.
    let launch_share = json!({
        "mode": "standalone",
        "worktree": "share",
        "request": "Share caller checkout",
    });
    assert!(own.does(Call::Send(Saying {
        session: Some(caller.clone()),
        text: format!("use icebow.start_session {launch_share}"),
        ..Default::default()
    })));
    let after_share = sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == caller && it.state == SessionState::Done && it.turns >= 3)
            && s.iter().any(|it| it.title == "Share caller checkout" && it.state == SessionState::Done)
    });
    let shared_session = after_share.iter().find(|it| it.title == "Share caller checkout").unwrap();
    assert!(shared_session.from.is_none());
    assert!(shared_session.team.is_none());
    let (shared_path, shared_made): (String, bool) = db
        .query_row(
            "SELECT p.path, p.made FROM session_projects p JOIN sessions s ON p.session_id = s.id
             WHERE s.public_id = ?1",
            [&shared_session.id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(Path::new(&shared_path).canonicalize().unwrap(), caller_wt.canonicalize().unwrap());
    assert!(!shared_made, "worktree: share must not take ownership of caller's worktree");

    // 3. `mode: "standalone"` with explicit `folders: []` creates a separate top-level no-project
    //    solo session, and `folders: []` combined with `worktree: "trunk"` is rejected.
    let launch_solo = json!({
        "mode": "standalone",
        "folders": [],
        "request": "Standalone research",
    });
    assert!(own.does(Call::Send(Saying {
        session: Some(caller.clone()),
        text: format!("use icebow.start_session {launch_solo}"),
        ..Default::default()
    })));
    let after_solo = sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == caller && it.state == SessionState::Done && it.turns >= 4)
            && s.iter().any(|it| it.title == "Standalone research" && it.state == SessionState::Done)
    });
    let solo_session = after_solo.iter().find(|it| it.title == "Standalone research").unwrap();
    assert!(solo_session.from.is_none());
    assert!(solo_session.team.is_none());
    assert!(solo_session.projects.is_empty(), "explicit folders: [] must opt out of project inheritance");
    let solo_reply = last_message(&home, &caller);
    assert!(solo_reply.contains(&format!("Started new session {} on The Mac.", solo_session.id.0)), "{solo_reply}");

    let bad_empty_wt = json!({
        "mode": "new_team",
        "folders": [],
        "worktree": "trunk",
        "request": "Should fail",
    });
    assert!(own.does(Call::Send(Saying {
        session: Some(caller.clone()),
        text: format!("use icebow.start_session {bad_empty_wt}"),
        ..Default::default()
    })));
    sessions_when(&updates, |s| s.iter().any(|it| it.id == caller && it.state == SessionState::Done && it.turns >= 5));
    let rejected_reply = last_message(&home, &caller);
    assert!(rejected_reply.contains("folders: []"), "{rejected_reply}");

    assert!(own.settle(&caller));
    let settled = sessions_when(&updates, |s| s.iter().any(|it| it.id == caller && it.settled));
    assert!(!find(&settled, &team_session.id).settled, "settling caller must not cascade to new team");
    assert!(!find(&settled, &solo_session.id).settled, "settling caller must not cascade to standalone session");

    // 4. Detached session carries `hops = 1`, so recursive detached spawning is bounded by
    //    `MOST_HOPS` rather than looping forever.
    let team_hops: u32 =
        db.query_row("SELECT hops FROM sessions WHERE public_id = ?1", [&team_session.id.0], |r| r.get(0)).unwrap();
    assert_eq!(team_hops, 1, "detached session must increment hops for runaway-loop protection");
}

#[test]
fn detached_start_returns_without_waiting_ignores_caller_live_limit_and_rejects_team_task() {
    let (home, _host, own, updates) = on_its_own("errand-detached-limits");
    let ask = |call| icebow_client::ask_once(&home, call).unwrap();
    ask(Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true });
    ask(Call::Set { key: "team_max_live".into(), value: "1".into() });

    let sent = ask(Call::Send(Saying {
        text: "use icebow.claim {\"what\":\"hold-lead\",\"why\":\"busy\"}\nand hold on".into(),
        ..Saying::default()
    }));
    let caller = SessionId(sent["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == caller && !it.claims.is_empty() && it.state == SessionState::Running)
    });

    // Starting a teammate is rejected because `team-max-live` is 1 (the running caller itself? No,
    // add 1 live member first, then verify teammate is blocked while `new_team` still succeeds).
    let member = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "use icebow.claim {\"what\":\"hold-member\",\"why\":\"busy\"}\nand hold on".into(),
        to: None,
        folders: Vec::new(),
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: false,
        task: None,
        mode: StartMode::Teammate,
        no_folders: false,
        wait: 1,
    });
    let member_id = SessionId(member["errand"]["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == member_id && !it.claims.is_empty() && it.state == SessionState::Running)
    });

    let blocked = icebow_client::ask_once(
        &home,
        Call::Errand {
            session: caller.clone(),
            computer: String::new(),
            capability: None,
            text: "Another teammate".into(),
            to: None,
            folders: Vec::new(),
            agent: None,
            model: None,
            effort: None,
            chosen: Vec::new(),
            branching: None,
            report: false,
            task: None,
            mode: StartMode::Teammate,
            no_folders: false,
            wait: 1,
        },
    );
    assert!(blocked.is_err(), "teammate must respect caller team-max-live: {blocked:?}");

    // `mode: NewTeam` with a long-running prompt bypasses the caller's live limit AND returns
    // immediately as `done` once the new session starts (while the new session stays running!).
    let detached = ask(Call::Errand {
        session: caller.clone(),
        computer: String::new(),
        capability: None,
        text: "use icebow.claim {\"what\":\"hold-new-team\",\"why\":\"busy\"}\nand hold on".into(),
        to: None,
        folders: Vec::new(),
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: false,
        task: None,
        mode: StartMode::NewTeam,
        no_folders: false,
        wait: 5,
    });
    assert_eq!(detached["errand"]["state"], "done", "{detached}");
    assert_eq!(detached["errand"]["mode"], "new_team", "{detached}");
    let new_team_id = SessionId(detached["errand"]["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == new_team_id && !it.claims.is_empty() && it.state == SessionState::Running)
    });

    // Stopping the caller must NOT stop the detached new-team session.
    assert!(own.stop(&caller));
    let after_stop =
        sessions_when(&updates, |s| s.iter().any(|it| it.id == caller && it.state == SessionState::Stopped));
    assert_eq!(find(&after_stop, &new_team_id).state, SessionState::Running);

    // Passing `task` with a detached mode is rejected cleanly.
    let bad_task = icebow_client::ask_once(
        &home,
        Call::Errand {
            session: new_team_id.clone(),
            computer: String::new(),
            capability: None,
            text: "Wrong".into(),
            to: None,
            folders: Vec::new(),
            agent: None,
            model: None,
            effort: None,
            chosen: Vec::new(),
            branching: None,
            report: false,
            task: Some(1),
            mode: StartMode::NewTeam,
            no_folders: false,
            wait: 1,
        },
    );
    assert!(bad_task.is_err(), "detached mode must reject board task handoff");

    // Automated team board wakes must preserve the stored hop count (not reset it to 0).
    let db = rusqlite::Connection::open(home.join("state.sqlite")).unwrap();
    let hops_of = |sid: &SessionId| -> u32 {
        db.query_row("SELECT hops FROM sessions WHERE public_id = ?1", [&sid.0], |r| r.get(0)).unwrap()
    };
    assert_eq!(hops_of(&new_team_id), 1);
    assert!(own.stop(&new_team_id));
    sessions_when(&updates, |s| s.iter().any(|it| it.id == new_team_id && it.state == SessionState::Stopped));

    // A hop-2 session (`caller` 0 -> `new_team_id` 1 -> `hop2` 2) cannot start a `new_team`
    // because its lead would be at hop 3 and unable to spawn teammates, while `standalone` still
    // succeeds at hop 3 (and a hop-3 session can spawn no further).
    let hop2 = ask(Call::Send(Saying {
        text: "use icebow.claim {\"what\":\"hold-hop2\",\"why\":\"busy\"}\nand hold on".into(),
        started_by: Some(icebow_proto::Asker {
            session: new_team_id.clone(),
            title: "Lead".into(),
            on: "The Mac".into(),
            hops: 1,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: false,
        }),
        ..Saying::default()
    }));
    let hop2_id = SessionId(hop2["session"].as_str().unwrap().into());
    sessions_when(&updates, |s| {
        s.iter().any(|it| it.id == hop2_id && !it.claims.is_empty() && it.state == SessionState::Running)
    });
    assert_eq!(hops_of(&hop2_id), 2);

    let team_at_hop2 = icebow_client::ask_once(
        &home,
        Call::Errand {
            session: hop2_id.clone(),
            computer: String::new(),
            capability: None,
            text: "Too deep for a team".into(),
            to: None,
            folders: Vec::new(),
            agent: None,
            model: None,
            effort: None,
            chosen: Vec::new(),
            branching: None,
            report: false,
            task: None,
            mode: StartMode::NewTeam,
            no_folders: false,
            wait: 1,
        },
    );
    let why = team_at_hop2.expect_err("new_team at hop 2 must be refused");
    assert!(why.contains("hop") && why.contains("teammates"), "{why}");

    let solo_at_hop2 = ask(Call::Errand {
        session: hop2_id.clone(),
        computer: String::new(),
        capability: None,
        text: "Solo at hop 3".into(),
        to: None,
        folders: Vec::new(),
        agent: None,
        model: None,
        effort: None,
        chosen: Vec::new(),
        branching: None,
        report: false,
        task: None,
        mode: StartMode::Standalone,
        no_folders: false,
        wait: 5,
    });
    assert_eq!(solo_at_hop2["errand"]["state"], "done", "{solo_at_hop2}");
    let hop3_id = SessionId(solo_at_hop2["errand"]["session"].as_str().unwrap().into());
    assert_eq!(hops_of(&hop3_id), 3);

    // Real user message resets hops back to 0.
    ask(Call::Send(Saying { session: Some(new_team_id.clone()), text: "Human takeover".into(), ..Saying::default() }));
    sessions_when(&updates, |s| s.iter().any(|it| it.id == new_team_id && it.state == SessionState::Done));
    assert_eq!(hops_of(&new_team_id), 0, "direct human message must reset hops to 0");

    assert!(own.stop(&member_id));
    assert!(own.stop(&hop2_id));
}
