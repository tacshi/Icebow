//! The projects a session has, or has none of, and what its agent hears as they are added and removed.

use super::*;

#[test]
fn sessions_with_no_project_share_one_folder() {
    let (home, _host, device, updates, _storefront) = bench("general");
    for asked in ["Nowhere in particular", "Nowhere either"] {
        device.send(asked, &[], None, None);
        let session = started(&updates);
        let full = message(&updates);
        assert!(full.contains("in `general` with 0 more"), "{full}");
        assert!(ended(&updates, &session, SessionState::Done).projects.is_empty());
    }
    assert!(home.join("general").is_dir());
}

#[test]
fn mid_turn_context_repo_add_and_remove_updates_immediately_and_auto_reconnects_after_turn() {
    let home = home("mid-turn-context-repo");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);

    let storefront_path = folder(&home, "storefront", true);
    let blutter_path = folder(&home, "blutter", true);
    assert!(device.add_project(storefront_path.to_str().unwrap()));
    assert!(device.add_project(blutter_path.to_str().unwrap()));
    let projects = projects_when(&updates, |projects| projects.len() == 2);
    let storefront = projects.iter().find(|p| p.name == "storefront").unwrap().clone();
    let blutter = projects.iter().find(|p| p.name == "blutter").unwrap().clone();

    // Start a session in `storefront` with a mid-turn running prompt.
    device.send("Work steadily", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    until(&updates, |update| match update {
        Update::Saying { session: of, text } if *of == session && text.contains("Waiting") => Some(()),
        _ => None,
    });

    // Add `blutter` mid-turn: summary updates immediately while turn 1 keeps running.
    assert!(device.does(Call::SessionProject { session: session.clone(), project: blutter.id.clone(), include: true }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.id == session
                && known.state == SessionState::Running
                && known.projects == vec!["storefront", "blutter"]
        })
    });

    // Finish turn 1 via steering — turn 1 completes cleanly without being interrupted by the folder add.
    assert!(device.send("wrap up", &[], Some(&session), None));
    let heard = answer_of(&updates, &session, "Heard while working");
    assert!(heard.contains("Heard while working: wrap up"), "{heard}");
    ended(&updates, &session, SessionState::Done);

    // After turn 1 finishes, ACP auto-reconnects via `session/load` or `session/resume` with
    // `blutter` in `additionalDirectories`, so turn 2 sees `with 1 more` on a resumed session.
    assert!(device.send("Check workspace", &[], Some(&session), None));
    let turn2 = answer_of(&updates, &session, "Check workspace");
    assert!(
        turn2.contains("a session picked up again, in `storefront` with 1 more."),
        "expected auto-reconnected session with 1 additional repo: {turn2}"
    );
    ended(&updates, &session, SessionState::Done);

    // Remove the initial `storefront` repo while idle: summary updates and ACP reconnects in `blutter`.
    assert!(device.does(Call::SessionProject {
        session: session.clone(),
        project: storefront.id.clone(),
        include: false,
    }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.projects == vec!["blutter"])
    });

    assert!(device.send("Check switched", &[], Some(&session), None));
    let turn3 = answer_of(&updates, &session, "Check switched");
    assert!(
        turn3.contains("a session picked up again, in `blutter` with 0 more.")
            && turn3.contains("removed repository: storefront"),
        "expected reconnected session in `blutter` with 0 additional repos and removal notice: {turn3}"
    );
    ended(&updates, &session, SessionState::Done);

    // Remove the last remaining repo while idle: falls back to `general` cleanly.
    assert!(device.does(Call::SessionProject {
        session: session.clone(),
        project: blutter.id.clone(),
        include: false,
    }));
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.projects.is_empty()));

    assert!(device.send("Check empty", &[], Some(&session), None));
    let turn4 = answer_of(&updates, &session, "Check empty");
    assert!(
        turn4.contains("a session picked up again, in `general` with 0 more.")
            && turn4.contains("removed repository: blutter")
            && turn4.contains("[Icebow] This session has no project"),
        "expected reconnected session in `general` with removal notice: {turn4}"
    );
    ended(&updates, &session, SessionState::Done);
}

#[test]
fn a_session_that_gets_its_first_project_is_told_so_while_its_agent_runs_or_once_it_is_picked_up_again() {
    const NOW_HAS_ONE: &str = "Guidance for having no project no longer applies.";
    let (home, first, device, updates, storefront) = bench("first-project");
    let begun = |text: &str| {
        device.send(text, &[], None, None);
        let session = started(&updates);
        ended(&updates, &session, SessionState::Done);
        session
    };
    let add = |session: &SessionId| {
        let project = storefront.id.clone();
        assert!(device.does(Call::SessionProject { session: session.clone(), project, include: true }));
        sessions_when(&updates, |known| known.iter().any(|s| s.id == *session && s.projects == ["storefront"]));
    };
    let next = |session: &SessionId, text: &str| {
        assert!(device.send(text, &[], Some(session), None));
        let answer = answer_of(&updates, session, text);
        ended(&updates, session, SessionState::Done);
        answer
    };

    let running = begun("Ask while it runs");
    add(&running);
    let answer = next(&running, "Look at the running one");
    assert!(answer.contains(NOW_HAS_ONE), "{answer}");
    let answer = next(&running, "Look at it once more");
    assert!(!answer.contains(NOW_HAS_ONE), "it is told once: {answer}");

    let stopped = begun("Ask before the restart");
    drop(first);
    let _second = host_with_agent(&home);
    connected(&updates);
    add(&stopped);
    let answer = next(&stopped, "Look at the stopped one");
    assert!(answer.contains("a session picked up again, in `storefront`"), "{answer}");
    assert!(answer.contains("added repository: storefront (") && answer.contains(NOW_HAS_ONE), "{answer}");
    let answer = next(&running, "Look at the first again");
    assert!(!answer.contains(NOW_HAS_ONE), "nor again after a restart: {answer}");
}

#[test]
fn an_agent_that_goes_back_or_is_forked_to_before_a_project_was_added_is_told_of_it_again() {
    const ADDED: &str = "added repository: blutter (";
    let (home, _host, device, updates, storefront) = bench("back-before-project");
    assert!(device.add_project(folder(&home, "blutter", true).to_str().unwrap()));
    let projects = projects_when(&updates, |projects| projects.len() == 2);
    let blutter = projects.into_iter().find(|project| project.name == "blutter").unwrap();
    device.send("First", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    assert!(device.does(Call::SessionProject { session: session.clone(), project: blutter.id, include: true }));
    assert!(device.send("Second", &[], Some(&session), None));
    let pointed = |steps: &[Step]| steps.iter().any(|step| step.by == By::Person && step.point.is_some());
    let steps = steps_of(&updates, &session, pointed);
    let to = steps.iter().find(|step| step.by == By::Person && step.point.is_some()).unwrap().seq;
    let answer = answer_of(&updates, &session, "Second");
    assert!(answer.contains(ADDED), "{answer}");
    ended(&updates, &session, SessionState::Done);

    assert!(device.ask(Call::Fork { session: session.clone(), before: Some(to) }));
    let fork = started(&updates);
    assert!(device.send("Look in the fork", &[], Some(&fork), None));
    let answer = answer_of(&updates, &fork, "Look in the fork");
    assert!(answer.contains(ADDED), "{answer}");

    let instead = icebow_proto::Saying { text: "Look again".into(), ..icebow_proto::Saying::default() };
    assert!(device.ask(Call::Rewind { session: session.clone(), to, then: Some(instead), files: false }));
    let answer = answer_of(&updates, &session, "Look again");
    assert!(answer.contains(ADDED), "{answer}");
    ended(&updates, &session, SessionState::Done);
    assert!(device.send("Look once more", &[], Some(&session), None));
    let answer = answer_of(&updates, &session, "Look once more");
    assert!(!answer.contains(ADDED), "it is told once: {answer}");
}
