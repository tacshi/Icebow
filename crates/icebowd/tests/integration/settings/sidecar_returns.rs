//! Automatic return of agent-assigned `@provider` sidecar consults (local, queued, steered,
//! Ask-approved, typed-reply, failed, host-restarted, and cross-host paired).
use std::{path::Path, time::Duration};

use super::common::{Person, connected, device, eventually, home, scripted_agent, sessions_when, until};
use icebow_client::{By, Update};
use icebow_proto::{Call, ConsultSidecar, Saying, SessionState, SessionSummary, SidecarAccess, SidecarContextMode};
use icebowd::{Config, KnownAgent, Running};

fn sidecar_host(home: &Path) -> Running {
    sidecar_host_with_pace(home, Duration::from_millis(5))
}

fn sidecar_host_with_pace(home: &Path, pace: Duration) -> Running {
    let builder = KnownAgent {
        id: "builder-acp".into(),
        name: "Builder".into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    let second = KnownAgent {
        id: "second-acp".into(),
        name: "Second".into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    icebowd::start(Config {
        home: home.to_path_buf(),
        pace,
        agent: None,
        agents: vec![builder, second],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap()
}

#[track_caller]
fn sessions_once(home: &Path, done: impl Fn(&[SessionSummary]) -> bool) -> Vec<SessionSummary> {
    let (_client, updates) = device(home);
    sessions_when(&updates, done)
}

#[test]
fn agent_consult_brings_unfinished_review_back_automatically_without_affecting_human_followups() {
    let home = home("sidecars-auto-return");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    // Start Main session and wait for turn 1 to rest.
    assert!(client.send("echo prompt: Implement Duo layout", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // 1. Synchronous consult finishing within `wait_seconds` returns inline and does NOT double-wake Main.
    let sync_reply = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Quick sync check".into(),
            wait_seconds: Some(30),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(sync_reply["state"], "done", "{sync_reply}");
    assert!(sync_reply.get("auto_return").is_none(), "{sync_reply}");
    assert!(sync_reply["reply"].as_str().unwrap_or_default().contains("Quick sync check"), "{sync_reply}");
    let child = icebow_proto::SessionId(sync_reply["child"].as_str().unwrap().to_owned());
    std::thread::sleep(Duration::from_millis(200));
    let after_sync = sessions_once(&home, |list| list.iter().any(|s| s.id == parent));
    assert_eq!(
        after_sync.iter().find(|s| s.id == parent).unwrap().turns,
        1,
        "synchronous consult reply must not also trigger an automatic wake"
    );

    // 2. Follow-up consult that pauses on user input (`Waiting`) returns immediately with
    //    `auto_return: true` and empty `reply` (never leaking turn 1's stale reply!).
    let waiting = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            access: SidecarAccess::Workspace,
            context_mode: SidecarContextMode::RepoOnly,
            text: "Review and allow install".into(),
            wait_seconds: Some(30),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(waiting["state"], "waiting", "{waiting}");
    assert_eq!(waiting["auto_return"], true, "{waiting}");
    assert_eq!(waiting["reply"], "", "unfinished turn 2 must not return stale turn 1 reply: {waiting}");
    assert!(waiting["note"].as_str().unwrap_or_default().contains("@second"), "{waiting}");

    // Approve the sidecar's pending permission so turn 2 finishes.
    let child_waiting = sessions_once(&home, |list| {
        list.iter().any(|s| s.id == child && s.state == SessionState::Waiting && s.request.is_some())
    });
    let req_id = child_waiting.iter().find(|s| s.id == child).unwrap().request.as_ref().unwrap().id.clone();
    assert!(client.choose(&child, &req_id, "yes"));

    // Main automatically receives @second's completed review as a quoted sidecar message and runs turn 2.
    let parent_after = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 2 && s.state == SessionState::Done)
    });
    assert_eq!(parent_after.iter().find(|s| s.id == parent).unwrap().turns, 2);
    let (viewer, viewer_updates) = device(&home);
    connected(&viewer_updates);
    assert!(viewer.watch(&parent));
    let steps = until(&viewer_updates, |u| match u {
        Update::Steps { session, steps } if *session == parent => Some(steps.clone()),
        _ => None,
    });
    let has_sidecar_quote = steps.iter().any(|step| {
        step.by == By::Person
            && step.about.iter().any(|q| q.quoted_sidecar().is_some_and(|(h, body)| h == "second" && !body.is_empty()))
    });
    assert!(has_sidecar_quote, "Main should receive @second's finished review as a quoted sidecar turn: {steps:#?}");

    // 3. A subsequent manual human follow-up directly in the sidecar must NOT auto-wake Main.
    assert!(client.does(Call::Send(Saying {
        session: Some(child.clone()),
        text: "Just a manual side question".into(),
        ..Saying::default()
    })));
    sessions_once(&home, |list| list.iter().any(|s| s.id == child && s.turns >= 3 && s.state == SessionState::Done));
    std::thread::sleep(Duration::from_millis(200));
    let parent_final = sessions_once(&home, |list| list.iter().any(|s| s.id == parent));
    assert_eq!(
        parent_final.iter().find(|s| s.id == parent).unwrap().turns,
        2,
        "manual human follow-up in sidecar must not wake Main"
    );
}

#[test]
fn agent_consult_queues_behind_waiting_main_without_dismissing_approval_and_ignores_opt_out_or_user_stop() {
    let home = home("sidecars-auto-return-edges");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("Initial task", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // Put Main into Waiting on a permission approval card (turn 2).
    assert!(client.does(Call::Send(Saying {
        session: Some(parent.clone()),
        text: "Please allow npm install".into(),
        ..Saying::default()
    })));
    let main_waiting = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.state == SessionState::Waiting && s.request.is_some())
    });
    let main_req_id = main_waiting.iter().find(|s| s.id == parent).unwrap().request.as_ref().unwrap().id.clone();

    // Launch a non-blocking (`seconds: 0`) agent consult with `report: true` while Main waits on approval.
    let async_consult = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Please ponder security while main waits".into(),
            wait_seconds: Some(0),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(async_consult["state"], "running", "{async_consult}");
    assert_eq!(async_consult["auto_return"], true, "{async_consult}");
    let child = icebow_proto::SessionId(async_consult["child"].as_str().unwrap().to_owned());

    // Sidecar finishes -> its review queues into Main's `held` with a readable `@second:` preview
    // and MUST NOT dismiss Main's open approval card!
    let queued_state = sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && !s.held.is_empty()));
    let parent_waiting = queued_state.iter().find(|s| s.id == parent).unwrap();
    assert_eq!(parent_waiting.state, SessionState::Waiting, "auto-return must not dismiss Main's approval card");
    assert_eq!(parent_waiting.request.as_ref().map(|r| r.id.as_str()), Some(main_req_id.as_str()));
    assert!(
        parent_waiting.held[0].text.starts_with("@second:"),
        "held sidecar quote preview should name @second: {:?}",
        parent_waiting.held
    );

    // Approving Main's card lets turn 2 finish, then automatically releases @second's queued review as turn 3.
    assert!(client.choose(&parent, &main_req_id, "yes"));
    let after_release = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 3 && s.state == SessionState::Done && s.held.is_empty())
    });
    assert_eq!(after_release.iter().find(|s| s.id == parent).unwrap().turns, 3);

    // Opting out with `report: false` leaves Main at turn 3 even after a background consult finishes.
    let opted_out = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Please ponder quietly".into(),
            wait_seconds: Some(0),
            from_agent: true,
            report: false,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(opted_out["state"], "running", "{opted_out}");
    assert!(opted_out.get("auto_return").is_none(), "{opted_out}");
    sessions_once(&home, |list| list.iter().any(|s| s.id == child && s.turns >= 2 && s.state == SessionState::Done));
    std::thread::sleep(Duration::from_millis(200));
    let still_three = sessions_once(&home, |list| list.iter().any(|s| s.id == parent));
    assert_eq!(still_three.iter().find(|s| s.id == parent).unwrap().turns, 3);

    // A slow consult explicitly stopped by the user (`Stopped by you.`) must NOT wake Main.
    let slow = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Inspect slowly".into(),
            wait_seconds: Some(0),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(slow["state"], "running", "{slow}");
    assert_eq!(slow["auto_return"], true, "{slow}");
    assert!(client.stop(&child));
    sessions_once(&home, |list| list.iter().any(|s| s.id == child && s.state == SessionState::Stopped));
    std::thread::sleep(Duration::from_millis(200));
    let after_stop = sessions_once(&home, |list| list.iter().any(|s| s.id == parent));
    assert_eq!(
        after_stop.iter().find(|s| s.id == parent).unwrap().turns,
        3,
        "a user-stopped sidecar must not wake Main"
    );
}

#[test]
fn agent_consult_steers_finished_review_into_running_main_session() {
    let home = home("sidecars-auto-steer");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("Start feature work", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // Main is actively running a long turn (e.g. auditing @claude's findings) when @second finishes.
    assert!(client.send("Audit other review slowly", &[], Some(&parent), None));
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Running));

    // Start a non-blocking agent review on @second; once @second finishes (~1s ponder), it
    // automatically steers its review straight into Main's active turn!
    let launched = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Please ponder Duo changes".into(),
            wait_seconds: Some(0),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(launched["state"], "running", "{launched}");
    assert_eq!(launched["auto_return"], true, "{launched}");

    // Scripted agent resolves its `slow` turn when steered and echoes `Heard while working: ...`.
    let heard = until(&updates, |u| match u {
        Update::Message { session, text, .. } if *session == parent && text.contains("Heard while working:") => {
            Some(text.clone())
        }
        _ => None,
    });
    assert!(heard.contains("From @second:"), "{heard}");
    assert!(heard.contains("Done pondering."), "{heard}");
}

#[test]
fn agent_consult_reports_failed_review_and_recovers_pending_return_across_host_restart() {
    let home = home("sidecars-auto-return-fail-and-restart");
    let host1 = sidecar_host_with_pace(&home, Duration::ZERO);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("echo prompt: Build feature", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // 1. A background consult that keeps failing (`Overloaded? fail always`) exhausts retries and
    //    automatically reports the failure back into Main as a quoted @second message.
    let failing = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Overloaded? fail always".into(),
            wait_seconds: Some(0),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(failing["auto_return"], true, "{failing}");

    let after_fail = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 2 && s.state == SessionState::Done)
    });
    assert_eq!(after_fail.iter().find(|s| s.id == parent).unwrap().turns, 2);
    let (viewer, viewer_updates) = device(&home);
    connected(&viewer_updates);
    assert!(viewer.watch(&parent));
    let fail_steps = until(&viewer_updates, |u| match u {
        Update::Steps { session, steps } if *session == parent => Some(steps.clone()),
        _ => None,
    });
    assert!(
        fail_steps.iter().any(|step| {
            step.by == By::Person
                && step.about.iter().any(|q| {
                    q.quoted_sidecar().is_some_and(|(h, body)| h == "second" && body.contains("Could not finish:"))
                })
        }),
        "Main should receive @second's failure notice: {fail_steps:#?}"
    );
    drop(viewer);

    // 2. Start a fresh slow review on @second, then restart the host mid-review. The persisted
    //    `report_turn` survives restart, waits for recovery to finish, and brings the result back.
    let slow = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Inspect slowly".into(),
            reset: true,
            wait_seconds: Some(0),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(slow["state"], "running", "{slow}");
    assert_eq!(slow["auto_return"], true, "{slow}");
    let slow_child = icebow_proto::SessionId(slow["child"].as_str().unwrap().to_owned());
    sessions_once(&home, |list| {
        list.iter().any(|s| s.id == slow_child && s.state == SessionState::Running && s.says != "Starting")
    });

    drop(host1);
    let _host2 = sidecar_host_with_pace(&home, Duration::ZERO);
    connected(&updates);

    let after_restart = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 3 && s.state == SessionState::Done)
    });
    assert_eq!(after_restart.iter().find(|s| s.id == parent).unwrap().turns, 3);
    let (viewer2, viewer2_updates) = device(&home);
    connected(&viewer2_updates);
    assert!(viewer2.watch(&parent));
    let restart_steps = until(&viewer2_updates, |u| match u {
        Update::Steps { session, steps } if *session == parent => Some(steps.clone()),
        _ => None,
    });
    let sidecar_quotes: Vec<_> = restart_steps
        .iter()
        .filter(|step| step.by == By::Person)
        .flat_map(|step| step.about.iter().filter_map(|q| q.quoted_sidecar()))
        .collect();
    assert!(
        sidecar_quotes.len() >= 2 && sidecar_quotes.last().is_some_and(|(h, body)| *h == "second" && !body.is_empty()),
        "Recovered sidecar review should be brought back to Main after host restart: {sidecar_quotes:#?}"
    );
}

#[test]
fn agent_background_consult_with_ask_approval_waits_for_decision_and_auto_returns() {
    let home = home("sidecars-ask-bg");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("echo prompt: Main work", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // Require explicit human approval before agents can consult @second.
    let _ = icebow_client::ask_once(&home, Call::Set { key: "team-access:second-acp".into(), value: "ask".into() })
        .unwrap();

    // Launch a background (`seconds: 0`) agent consult; approval must use its own timeout (> 1s)
    // and, once allowed, must start with 0s remaining wait and auto-return when finished.
    let home_bg = home.clone();
    let parent_bg = parent.clone();
    let consult_thread = std::thread::spawn(move || {
        icebow_client::ask_once(
            &home_bg,
            Call::Consult(ConsultSidecar {
                session: Some(parent_bg),
                agent: "second".into(),
                context_mode: SidecarContextMode::RepoOnly,
                text: "Please ponder ask-approved review".into(),
                wait_seconds: Some(0),
                from_agent: true,
                report: true,
                ..ConsultSidecar::default()
            }),
        )
    });

    let waiting = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.state == SessionState::Waiting && s.request.is_some())
    });
    let req = waiting.iter().find(|s| s.id == parent).unwrap().request.as_ref().unwrap().clone();
    assert_eq!(req.title, "Consult Second?");
    // Sleep past 1s to prove `seconds: 0` did not clamp the approval timeout to 1 second.
    std::thread::sleep(Duration::from_millis(1200));
    assert!(client.choose(&parent, &req.id, "allow"));

    let launched = consult_thread.join().unwrap().unwrap();
    assert_eq!(launched["state"], "running", "{launched}");
    assert_eq!(launched["auto_return"], true, "{launched}");

    // Once @second finishes pondering, Main automatically receives the quoted review on turn 2.
    let after = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 2 && s.state == SessionState::Done)
    });
    assert_eq!(after.iter().find(|s| s.id == parent).unwrap().turns, 2);
}

#[test]
fn typing_reply_or_allow_and_retry_on_waiting_sidecar_preserves_auto_return_without_waking_on_later_followups() {
    let home = home("sidecars-typed-reply");
    let _host = sidecar_host(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    assert!(client.send("echo prompt: Main feature", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // 1. Agent consult enters Waiting (`auto_return: true`), and the person types a reply instead
    //    of clicking a choice button. The typed reply dismisses the card, runs turn 2, and MUST
    //    still bring turn 2's review back to Main automatically.
    let waiting = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            access: SidecarAccess::Workspace,
            context_mode: SidecarContextMode::RepoOnly,
            text: "Review and allow install".into(),
            wait_seconds: Some(30),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(waiting["state"], "waiting", "{waiting}");
    assert_eq!(waiting["auto_return"], true, "{waiting}");
    let child = icebow_proto::SessionId(waiting["child"].as_str().unwrap().to_owned());

    assert!(client.does(Call::Send(Saying {
        session: Some(child.clone()),
        text: "Skip install and review statically".into(),
        ..Saying::default()
    })));

    let after_typed = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 2 && s.state == SessionState::Done)
    });
    assert_eq!(after_typed.iter().find(|s| s.id == parent).unwrap().turns, 2);
    let (viewer, viewer_updates) = device(&home);
    connected(&viewer_updates);
    assert!(viewer.watch(&parent));
    let steps = until(&viewer_updates, |u| match u {
        Update::Steps { session, steps } if *session == parent => Some(steps.clone()),
        _ => None,
    });
    assert!(
        steps.iter().any(|step| {
            step.by == By::Person
                && step.about.iter().any(|q| {
                    q.quoted_sidecar()
                        .is_some_and(|(h, body)| h == "second" && body.contains("Skip install and review statically"))
                })
        }),
        "Main should receive turn 2's review after typing an answer to the waiting sidecar: {steps:#?}"
    );
    drop(viewer);

    // A private manual follow-up sent AFTER delivery must still NOT wake Main.
    assert!(client.does(Call::Send(Saying {
        session: Some(child.clone()),
        text: "Private followup after delivery".into(),
        ..Saying::default()
    })));
    sessions_once(&home, |list| list.iter().any(|s| s.id == child && s.turns >= 3 && s.state == SessionState::Done));
    std::thread::sleep(Duration::from_millis(200));
    let still_two = sessions_once(&home, |list| list.iter().any(|s| s.id == parent));
    assert_eq!(still_two.iter().find(|s| s.id == parent).unwrap().turns, 2);

    // 2. "Allow & retry" (`SetSidecarAccess(Workspace, retry: true)`) on a waiting read-only
    //    sidecar dismisses the open card (rather than queueing behind it) and brings the retry back.
    let waiting_ro = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            access: SidecarAccess::ReadOnly,
            context_mode: SidecarContextMode::RepoOnly,
            text: "Review and ask me".into(),
            wait_seconds: Some(30),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(waiting_ro["state"], "waiting", "{waiting_ro}");
    assert_eq!(waiting_ro["auto_return"], true, "{waiting_ro}");

    assert!(client.does(Call::SetSidecarAccess {
        session: child.clone(),
        access: SidecarAccess::Workspace,
        retry: true,
    }));
    let after_retry = sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 3 && s.state == SessionState::Done)
    });
    assert_eq!(after_retry.iter().find(|s| s.id == parent).unwrap().turns, 3);
}

#[test]
fn agent_consult_holds_review_when_main_stopped_on_error_and_delivers_on_resume() {
    let home = home("sidecars-main-error-wait");
    let _host = sidecar_host_with_pace(&home, Duration::ZERO);
    let (client, updates) = device(&home);
    connected(&updates);

    // Main stops on a non-retried error (`region blocked` -> Stopped with error).
    assert!(client.send("Go where it is region blocked", &[], None, None));
    let parent = until(&updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&updates, |list| {
        list.iter().any(|s| s.id == parent && s.state == SessionState::Stopped && !s.recovering())
    });

    // Launch an unfinished agent consult on @second while Main is stopped on that error.
    let bg = icebow_client::ask_once(
        &home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Please ponder review while main errored".into(),
            wait_seconds: Some(0),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(bg["auto_return"], true, "{bg}");
    let child = icebow_proto::SessionId(bg["child"].as_str().unwrap().to_owned());

    // Wait for @second to finish; Main must stay untouched while stopped on error (NOT silently dropped).
    sessions_once(&home, |list| list.iter().any(|s| s.id == child && s.turns >= 1 && s.state == SessionState::Done));
    std::thread::sleep(Duration::from_millis(200));
    let still_stopped = sessions_once(&home, |list| list.iter().any(|s| s.id == parent));
    let parent_err = still_stopped.iter().find(|s| s.id == parent).unwrap();
    assert_eq!(parent_err.state, SessionState::Stopped);
    assert_eq!(parent_err.turns, 1);

    // Resuming Main with a fresh message causes Icebow to deliver @second's held review automatically.
    assert!(client.does(Call::Send(Saying {
        session: Some(parent.clone()),
        text: "Continue after error".into(),
        ..Saying::default()
    })));
    eventually(|| {
        let (viewer, viewer_updates) = device(&home);
        connected(&viewer_updates);
        assert!(viewer.watch(&parent));
        let steps = until(&viewer_updates, |u| match u {
            Update::Steps { session, steps } if *session == parent => Some(steps.clone()),
            _ => None,
        });
        let delivered = steps.iter().any(|step| {
            step.by == By::Person
                && step.about.iter().any(|q| {
                    q.quoted_sidecar().is_some_and(|(h, body)| h == "second" && body.contains("Done pondering."))
                })
        });
        delivered.then_some(())
    });
    sessions_once(&home, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));
}

#[test]
fn remote_agent_consult_auto_returns_across_paired_hosts_even_if_main_pauses_and_resumes() {
    let parent_home = home("sidecars-rem-parent");
    let peer_home = home("sidecars-rem-peer");

    let builder = KnownAgent {
        id: "builder-acp".into(),
        name: "Builder".into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    let second = KnownAgent {
        id: "second-acp".into(),
        name: "Second".into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };

    let _parent_host = icebowd::start(Config {
        home: parent_home.clone(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: vec![builder],
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let _peer_host = icebowd::start(Config {
        home: peer_home.clone(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: vec![second],
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();

    let (parent_client, parent_updates) = device(&parent_home);
    let (peer_client, peer_updates) = device(&peer_home);
    connected(&parent_updates);
    connected(&peer_updates);

    assert!(peer_client.does(Call::Set { key: "name".into(), value: "PeerMac".into() }));
    assert!(peer_client.does(Call::Invite {}));
    let ticket = until(&peer_updates, |u| match u {
        Update::Invited(offered) => Some(offered.long.to_text()),
        _ => None,
    });
    icebow_client::join(&parent_home, &ticket, "ParentMac", true).expect("pair parent and peer hosts");
    let peer_id = icebow_link::own_host(&peer_home).expect("peer host id");

    // Start Main session on ParentMac.
    assert!(parent_client.send("echo prompt: Cross-host work", &[], None, None));
    let parent = until(&parent_updates, |u| match u {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    sessions_when(&parent_updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

    // 1. Background remote consult (`seconds: 0`, `report: true`) returns `auto_return: true`,
    //    watches the remote child, and delivers its finished review back to Main automatically.
    let remote1 = icebow_client::ask_once(
        &parent_home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            target_host: Some(peer_id.clone()),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Please ponder remote review 1".into(),
            wait_seconds: Some(0),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(remote1["auto_return"], true, "{remote1}");

    let after_remote1 = sessions_when(&parent_updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 2 && s.state == SessionState::Done)
    });
    assert_eq!(after_remote1.iter().find(|s| s.id == parent).unwrap().turns, 2);

    // Verify ReadSidecar exposes `latest_turn: 1`.
    let read1 = icebow_client::ask_once(
        &parent_home,
        Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: false, child: None },
    )
    .unwrap();
    assert_eq!(read1["latest_turn"], 1, "{read1}");

    // 2. Start a second remote review while Main runs a slow turn, stop Main temporarily, then
    //    resume Main BEFORE the remote review finishes: the remote watcher must NOT have cancelled
    //    early on Main's stop, and must bring turn 2's review back to Main!
    assert!(parent_client.send("Work slowly before pausing", &[], Some(&parent), None));
    sessions_when(&parent_updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Running));

    let remote2 = icebow_client::ask_once(
        &parent_home,
        Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            target_host: Some(peer_id),
            context_mode: SidecarContextMode::RepoOnly,
            text: "Review and allow install remotely".into(),
            access: SidecarAccess::Workspace,
            wait_seconds: Some(30),
            from_agent: true,
            report: true,
            ..ConsultSidecar::default()
        }),
    )
    .unwrap();
    assert_eq!(remote2["state"], "waiting", "{remote2}");
    assert_eq!(remote2["auto_return"], true, "{remote2}");
    assert_eq!(remote2["reply"], "", "unfinished remote turn 2 must not leak turn 1 reply: {remote2}");
    let remote_child = icebow_proto::SessionId(remote2["child"].as_str().unwrap().to_owned());

    // Stop Main, then resume Main while the remote review is still waiting.
    assert!(parent_client.stop(&parent));
    sessions_when(&parent_updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Stopped));
    assert!(parent_client.send("echo prompt: Resumed main", &[], Some(&parent), None));
    sessions_when(&parent_updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 4 && s.state == SessionState::Done)
    });

    // Now approve the remote sidecar on PeerMac -> turn 2 finishes and automatically lands on Main (turn 5)!
    let peer_waiting = sessions_once(&peer_home, |list| {
        list.iter().any(|s| s.id == remote_child && s.state == SessionState::Waiting && s.request.is_some())
    });
    let peer_req_id = peer_waiting.iter().find(|s| s.id == remote_child).unwrap().request.as_ref().unwrap().id.clone();
    assert!(peer_client.choose(&remote_child, &peer_req_id, "yes"));

    let after_remote2 = sessions_when(&parent_updates, |list| {
        list.iter().any(|s| s.id == parent && s.turns >= 5 && s.state == SessionState::Done)
    });
    assert_eq!(after_remote2.iter().find(|s| s.id == parent).unwrap().turns, 5);

    let read2 = icebow_client::ask_once(
        &parent_home,
        Call::ReadSidecar { session: parent, agent: "second".into(), include_history: false, child: None },
    )
    .unwrap();
    assert_eq!(read2["latest_turn"], 2, "{read2}");
}
