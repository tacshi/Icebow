//! Permission requests, agent questions, "always" approvals, guardian auto-allow, and queued asks.

use super::*;

fn asked(updates: &Receiver<Update>, session: &SessionId) -> Request {
    ended(updates, session, SessionState::Waiting).request.expect("a waiting session says what it waits for")
}

#[test]
fn what_the_agent_asks_reaches_every_device_and_the_first_answer_is_the_answer() {
    let (home, _host, device, updates, storefront) = bench("allow");
    let (other, other_updates) = common::device(&home);
    device.send("Please allow it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    assert_eq!(request.what.as_deref(), Some("npm install lru-cache"));
    let offered: Vec<_> = request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
    let always = "Yes, and allow npm install commands in this folder";
    assert_eq!(
        offered,
        [("Yes", ChoiceKind::AllowOnce), (always, ChoiceKind::AllowAlways), ("No", ChoiceKind::RejectOnce)]
    );
    assert_eq!(asked(&other_updates, &session), request);
    assert!(other.choose(&session, &request.id, "yes"));
    let steps = steps_when(&updates, |steps| !steps.is_empty());
    assert_eq!(steps[0].text, "You chose \u{201c}Yes\u{201d} \u{2014} npm install lru-cache");
    let prompt = steps[0].detail.as_ref().and_then(|d| d.prompt.as_deref()).expect("resolved card prompt detail");
    assert_eq!(prompt.title, "npm install lru-cache");
    assert_eq!(prompt.choice.as_deref(), Some("Yes"));
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!((done.says.as_str(), done.request), ("I was told yes.", None));
    device.choose(&session, &request.id, "no");
    assert_eq!(refused(&updates), "That has already been answered.");
}

#[test]
fn an_agent_that_asks_only_this_once_gets_icebows_always_and_alike_commands_run_unasked_from_then_on() {
    let (home, first, device, updates, storefront) = bench("always");
    let run = "Run these as Antigravity asks:\ngh api repos/a --jq '.name' | head -n 5\ngh api repos/b | head -n 9\n\
               gh pr merge 3";
    device.send(run, std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    let offered: Vec<_> = request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
    let always = "Allow, and let it run gh api and head commands without asking, for the rest of this session";
    assert_eq!(
        offered,
        [("Allow", ChoiceKind::AllowOnce), (always, ChoiceKind::AllowAlways), ("Deny", ChoiceKind::RejectOnce)]
    );
    assert!(device.choose(&session, &request.id, &request.choices[1].id));
    let merge = until(&updates, |update| match update {
        Update::Sessions(all) => all
            .iter()
            .find(|known| known.id == session)
            .and_then(|known| known.request.clone())
            .filter(|asked| asked.what.as_deref() == Some("gh pr merge 3")),
        _ => None,
    });
    assert_eq!(merge.choices.len(), 3, "another subcommand is asked about, with its own always");
    assert!(device.choose(&session, &merge.id, "deny"));
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I was told allow, then allow, then deny.");
    drop(first);
    let _second = host_with_agent(&home);
    connected(&updates);
    device.send("Run these as Antigravity asks:\ngh api repos/c | head -n 1", &[], Some(&session), None);
    assert_eq!(answer_of(&updates, &session, "I was told allow."), "I was told allow.", "it outlasts the host");
}

/// A session set to plan mode, whose agent then asks to carry out its plan in its second turn.
fn propose(device: &Client, updates: &Receiver<Update>, project: &Project) -> (SessionId, Request) {
    device.send("Look around", std::slice::from_ref(&project.id), None, None);
    let session = started(updates);
    ended(updates, &session, SessionState::Done);
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "plan".into() }));
    sessions_when(updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    device.send("Please propose how to fix the tides", &[], Some(&session), None);
    let request = asked(updates, &session);
    (session, request)
}

#[test]
fn a_plan_comes_whole_with_auto_mode_offered_first_and_the_session_keeps_the_mode_it_was_approved_with() {
    let (_home, _host, device, updates, storefront) = bench("plan-approved");
    let (session, plan) = propose(&device, &updates, &storefront);
    assert_eq!(plan.title, "It has a plan for you to approve.");
    assert_eq!(plan.what.as_deref(), Some("Fix the Tuesday times"));
    assert!(plan.plan.as_deref().is_some_and(|plan| plan.contains("1. Read the tide tables")), "{plan:?}");
    let ids: Vec<&str> = plan.choices.iter().map(|choice| choice.id.as_str()).collect();
    assert_eq!(ids, ["exit-plan-auto", "exit-plan-default", "exit-plan-bypass", "reject"]);
    assert_eq!(plan.choices[0].name, "Yes, and use auto mode", "auto mode is offered first");
    assert!(device.choose(&session, &plan.id, "exit-plan-auto"));
    let chose = |step: &Step| step.by == By::Moment && step.text.starts_with("You chose");
    let steps = steps_of(&updates, &session, |steps| steps.iter().any(chose));
    let at = steps.iter().position(chose).unwrap();
    assert_eq!(steps[at - 1].by, By::Proposal, "the plan stays in the conversation, before the answer to it");
    assert_eq!(Some(steps[at - 1].text.as_str()), plan.plan.as_deref());
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.says, "Building. In mode auto from here on.");
    let mode: Vec<(&str, &str)> =
        done.chosen.iter().map(|chosen| (chosen.id.as_str(), chosen.value.as_str())).collect();
    assert_eq!(mode, [("mode", "auto")], "the session's mode follows the agent out of plan mode");
    device.send("Look again", &[], Some(&session), None);
    let again = answer_of(&updates, &session, "turn 3");
    assert!(again.ends_with("Set to: model default, mode auto."), "the next turn stays out of plan mode: {again}");
}

#[test]
fn keeping_the_agent_planning_ends_its_turn_and_the_session_rests_in_plan_mode() {
    let (_home, _host, device, updates, storefront) = bench("plan-kept");
    let (session, plan) = propose(&device, &updates, &storefront);
    assert!(device.choose(&session, &plan.id, "reject"));
    let mut moment_steps: Option<Vec<Step>> = None;
    let mut rested: Option<SessionSummary> = None;
    until(&updates, |update| {
        match update {
            Update::Steps { session: of, steps } if *of == session && steps.iter().any(|s| s.by == By::Moment) => {
                moment_steps = Some(steps.clone());
            }
            Update::Sessions(sessions) => {
                if let Some(found) = sessions.iter().find(|s| s.id == session && s.state == SessionState::Done) {
                    rested = Some(found.clone());
                }
            }
            _ => {}
        }
        (moment_steps.is_some() && rested.is_some()).then_some(())
    });
    let steps = moment_steps.unwrap();
    assert!(steps.iter().any(|step| step.text == "You chose \u{201c}No, keep planning\u{201d}"), "{steps:?}");
    let rests = rested.unwrap();
    assert_eq!(rests.request, None);
    assert_eq!(rests.chosen.iter().map(|chosen| chosen.value.as_str()).collect::<Vec<_>>(), ["plan"]);
    device.send("Look again", &[], Some(&session), None);
    assert!(answer_of(&updates, &session, "turn 3").ends_with("Set to: model default, mode plan."));
}

#[test]
fn what_the_person_says_while_a_plan_waits_sends_the_agent_back_to_planning_and_goes_to_it_next() {
    let (_home, _host, device, updates, storefront) = bench("plan-revised");
    let (session, plan) = propose(&device, &updates, &storefront);
    let about = Quote { words: "Fix the Tuesday times".into(), reply: "Monday too".into() };
    let said = icebow_proto::Saying {
        text: "Keep the old Wednesday times".into(),
        session: Some(session.clone()),
        about: vec![about],
        ..Default::default()
    };
    assert!(device.does(Call::Send(said)));
    let revised = answer_of(&updates, &session, "turn 3");
    assert!(revised.contains("> Fix the Tuesday times\n\nMonday too"), "{revised}");
    assert!(revised.contains("Keep the old Wednesday times"), "{revised}");
    let answered = |step: &Step| step.by == By::Answer && step.text.contains("Wednesday");
    let steps = steps_of(&updates, &session, |steps| steps.iter().any(answered));
    let chose: Vec<&str> = steps.iter().filter(|step| step.by == By::Moment).map(|step| step.text.as_str()).collect();
    assert_eq!(chose, ["You chose \u{201c}No, keep planning\u{201d}"]);
    let rests = ended(&updates, &session, SessionState::Done);
    assert!(rests.held.is_empty() && rests.request.is_none(), "{rests:?}");
    device.choose(&session, &plan.id, "exit-plan-auto");
    assert_eq!(refused(&updates), "That has already been answered.");
}

/// A session set to plan mode whose agent, as Antigravity does, writes its plan for the person to
/// review and asks for their approval only in words, ending its turn on it.
fn planned_in_words(device: &Client, updates: &Receiver<Update>, project: &Project) -> (SessionId, Request) {
    device.send("Look around", std::slice::from_ref(&project.id), None, None);
    let session = started(updates);
    ended(updates, &session, SessionState::Done);
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "plan".into() }));
    sessions_when(updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    device.send("Please plan it in words", &[], Some(&session), None);
    let request = asked(updates, &session);
    (session, request)
}

#[test]
fn allowing_all_while_it_plans_answers_what_it_asks_until_it_is_done_planning_queued_or_still_to_come() {
    let (_home, _host, device, updates, storefront) = bench("plan-allow");
    device.send("Look around", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    assert!(device.does(Call::Prefer { session: session.clone(), option: "mode".into(), value: "plan".into() }));
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && !known.chosen.is_empty()));
    device.send("Please look around while planning", &[], Some(&session), None);
    let request = asked(&updates, &session);
    assert_eq!(request.what.as_deref(), Some("ls -la"));
    let offered: Vec<(&str, ChoiceKind)> =
        request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
    assert_eq!(
        offered,
        [
            ("Allow", ChoiceKind::AllowOnce),
            ("Allow all while it plans", ChoiceKind::AllowAlways),
            ("Deny", ChoiceKind::RejectOnce)
        ]
    );
    assert!(device.choose(&session, &request.id, &request.choices[1].id));
    let said = answer_of(&updates, &session, "Allowed:");
    assert!(said.ends_with("Allowed: allow, allow, allow."), "the one asked behind it and the one asked later: {said}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.request.is_none(), "{done:?}");
}

#[test]
fn a_plan_an_agent_asks_about_only_in_words_is_put_as_a_card_whose_yes_sets_its_mode_and_tells_it_to_go_on() {
    let (_home, _host, device, updates, storefront) = bench("plan-in-words");
    let (session, plan) = planned_in_words(&device, &updates, &storefront);
    assert_eq!(
        (plan.title.as_str(), plan.what.as_deref()),
        ("It has a plan for you to approve.", Some("Chart Staithes"))
    );
    assert!(plan.plan.as_deref().is_some_and(|plan| plan.ends_with("Written in turn 2.")), "{plan:?}");
    let offered: Vec<(&str, &str)> =
        plan.choices.iter().map(|choice| (choice.id.as_str(), choice.name.as_str())).collect();
    assert_eq!(
        offered,
        [
            ("auto", "Yes, and use auto mode"),
            ("ask", "Yes, in ask first mode"),
            ("bypass", "Yes, in bypass mode"),
            ("keep-planning", "No, keep planning")
        ]
    );
    assert!(device.choose(&session, &plan.id, "auto"));
    let went = answer_of(&updates, &session, "turn 3");
    assert!(went.contains("You said: Approved. Go ahead with the plan."), "{went}");
    assert!(went.ends_with("Set to: model default, mode auto."), "the agent left plan mode first: {went}");
    let steps = steps_of(&updates, &session, |steps| steps.iter().any(|step| step.by == By::Proposal));
    let kept = steps.iter().position(|step| step.by == By::Proposal).unwrap();
    assert_eq!(steps[kept + 1].text, "You chose \u{201c}Yes, and use auto mode\u{201d}");
    assert!(steps.iter().all(|step| !step.text.contains("implementation_plan.md")), "the plan is no step: {steps:?}");
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.chosen.iter().map(|chosen| chosen.value.as_str()).collect::<Vec<_>>(), ["auto"]);
}

#[test]
fn no_to_a_plan_asked_about_in_words_leaves_the_agent_planning_and_words_said_instead_go_to_it() {
    let (_home, _host, device, updates, storefront) = bench("plan-in-words-no");
    let (session, plan) = planned_in_words(&device, &updates, &storefront);
    assert!(device.choose(&session, &plan.id, "keep-planning"));
    let rests = ended(&updates, &session, SessionState::Done);
    assert_eq!(rests.chosen.iter().map(|chosen| chosen.value.as_str()).collect::<Vec<_>>(), ["plan"]);
    device.send("Please plan it in words", &[], Some(&session), None);
    let again = asked(&updates, &session);
    assert!(
        again.plan.as_deref().is_some_and(|plan| plan.ends_with("Written in turn 3.")),
        "no turn went on: {again:?}"
    );
    device.send("Chart Whitby instead", &[], Some(&session), None);
    let revised = answer_of(&updates, &session, "turn 4");
    assert!(revised.contains("You said: Chart Whitby instead"), "{revised}");
    assert!(revised.ends_with("Set to: model default, mode plan."), "{revised}");
}

#[test]
fn the_agents_questions_are_asked_whole_and_the_answers_go_back_in_its_own_form() {
    let (_home, _host, device, updates, storefront) = bench("questions");
    device.send("Please ask me where the tides go", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let asked = asked(&updates, &session);
    assert_eq!(asked.title, "Please answer the following questions.");
    let shown: Vec<(&str, &str, bool, bool)> = asked
        .questions
        .iter()
        .map(|question| (question.header.as_str(), question.text.as_str(), question.many, question.own))
        .collect();
    assert_eq!(
        shown,
        [
            ("Database", "Which database should hold the tide tables?", false, true),
            ("Ports", "Which ports should it chart?", true, true)
        ]
    );
    let choose = Call::Choose {
        session: session.clone(),
        request: asked.id.clone(),
        choice: "nothing".into(),
        override_agent: None,
        override_chosen: Vec::new(),
    };
    assert!(device.does(choose));
    assert_eq!(refused(&updates), "That is not one of the choices.");
    let answers = vec![
        icebow_proto::QuestionAnswer {
            question: "question_0".into(),
            picked: vec!["SQLite".into()],
            written: "for now".into(),
        },
        icebow_proto::QuestionAnswer {
            question: "question_1".into(),
            picked: vec!["Whitby".into(), "Staithes".into()],
            written: String::new(),
        },
    ];
    assert!(device.does(Call::Reply { session: session.clone(), request: asked.id.clone(), answers }));
    let heard = answer_of(&updates, &session, "Answered.");
    assert!(
        heard.contains(r#""question_0":"SQLite""#) && heard.contains(r#""question_0_custom":"for now""#),
        "{heard}"
    );
    assert!(heard.contains(r#""question_1":["Whitby","Staithes"]"#), "{heard}");
    let steps = steps_of(&updates, &session, |steps| steps.iter().any(|step| step.by == By::Moment));
    let moment = steps.iter().find(|step| step.by == By::Moment).expect("answered moment");
    assert_eq!(
        moment.text,
        "You answered Database: \u{201c}SQLite, for now\u{201d} and Ports: \u{201c}Whitby, Staithes\u{201d}"
    );
    let prompt = moment.detail.as_ref().and_then(|d| d.prompt.as_deref()).expect("structured Q&A prompt");
    assert_eq!(prompt.answers.len(), 2);
    assert_eq!(prompt.answers[0].question, "Which database should hold the tide tables?");
    assert_eq!(prompt.answers[0].answer, "SQLite, for now");
    assert_eq!(prompt.answers[1].question, "Which ports should it chart?");
    assert_eq!(prompt.answers[1].answer, "Whitby, Staithes");
}

#[test]
fn questions_skipped_tell_the_agent_so_and_a_request_to_allow_takes_no_answers() {
    let (_home, _host, device, updates, storefront) = bench("questions-skipped");
    device.send("Please ask me where the tides go", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let asked = asked(&updates, &session);
    assert!(device.choose(&session, &asked.id, "skip"));
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "Skipped. I will choose for myself.");
    device.send("Please allow it", &[], Some(&session), None);
    let allow = self::asked(&updates, &session);
    assert!(allow.questions.is_empty());
    assert!(device.does(Call::Reply { session: session.clone(), request: allow.id.clone(), answers: Vec::new() }));
    assert_eq!(refused(&updates), "That asks for a choice, not answers.");
}

#[test]
fn ignoring_a_card_and_sending_an_instruction_dismisses_the_card_and_continues() {
    let home = home("ignore-card");
    let _host = host_with(&home, [scripted_agent(), vec!["--antigravity".to_owned()]].concat());
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder(&home, "storefront", true).to_str().unwrap()));
    let storefront = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // Sending an instruction can decline once even when the first choice would persist.
    device.send(
        "Please allow it with permanent denial offered first",
        std::slice::from_ref(&storefront.id),
        None,
        None,
    );
    let session = started(&updates);
    let allow = asked(&updates, &session);
    assert!(allow.questions.is_empty());
    assert!(device.send("Keep the fmt. Continue", &[], Some(&session), None));
    assert_eq!(answer_of(&updates, &session, "I was told"), "I was told no.");
    let reply = answer_of(&updates, &session, "Keep the fmt. Continue");
    assert!(reply.contains("Keep the fmt. Continue"), "{reply}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty() && done.request.is_none(), "{done:?}");

    // 2. Question form card ignored -> skipped and user's instruction runs next.
    device.send("Please ask me where the tides go", &[], Some(&session), None);
    let question = asked(&updates, &session);
    assert!(!question.questions.is_empty());
    assert!(device.send("Use Whitby", &[], Some(&session), None));
    let reply = answer_of(&updates, &session, "Use Whitby");
    assert!(reply.contains("Use Whitby"), "{reply}");
    let done = ended(&updates, &session, SessionState::Done);
    assert!(done.held.is_empty() && done.request.is_none(), "{done:?}");
}

#[test]
fn what_the_agent_asks_at_once_is_asked_in_turn_and_each_answer_goes_to_what_it_answers() {
    let (_home, _host, device, updates, storefront) = bench("both");
    device.send("Please allow both", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let first = asked(&updates, &session);
    assert_eq!(first.what.as_deref(), Some("npm install lru-cache"));
    assert!(device.choose(&session, &first.id, "no"));
    let next = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.request.as_ref().is_some_and(|it| it.id != first.id))
    });
    let next = next.into_iter().find(|known| known.id == session).unwrap();
    assert_eq!(next.state, SessionState::Waiting);
    let second = next.request.unwrap();
    assert_eq!(second.what.as_deref(), Some("cargo add serde"));
    assert!(device.choose(&session, &second.id, "yes"));
    let chose = |steps: &[Step]| -> Vec<String> {
        steps.iter().filter(|step| step.text.starts_with("You chose")).map(|step| step.text.clone()).collect()
    };
    let steps = steps_when(&updates, |steps| chose(steps).len() == 2);
    assert_eq!(
        chose(&steps),
        [
            "You chose \u{201c}No\u{201d} \u{2014} npm install lru-cache",
            "You chose \u{201c}Yes\u{201d} \u{2014} cargo add serde"
        ]
    );
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I was told no, then yes.");
}

#[test]
fn what_the_agent_asks_after_its_turn_has_ended_is_asked_and_the_session_then_rests_as_it_was() {
    let (_home, _host, device, updates, storefront) = bench("later");
    device.send("Please ask later", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Done).says, "I will ask in a moment.");
    let request = asked(&updates, &session);
    assert_eq!(request.what.as_deref(), Some("rm -rf build"));
    assert!(device.choose(&session, &request.id, "yes"));
    let rested = ended(&updates, &session, SessionState::Done);
    assert_eq!((rested.says.as_str(), rested.request), ("I will ask in a moment.", None));
    device.send("Go on", &[], Some(&session), None);
    let full = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("You said: Go on") => Some(text.clone()),
        _ => None,
    });
    assert!(full.contains("After my last turn I was told yes."), "{full}");
}

#[test]
fn a_request_goes_with_a_stop_and_with_the_host() {
    let (home, first, device, updates, storefront) = bench("gone");
    device.send("Please allow it", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    let request = asked(&updates, &session);
    device.stop(&session);
    assert_eq!(ended(&updates, &session, SessionState::Stopped).request, None);
    device.choose(&session, &request.id, "yes");
    assert_eq!(refused(&updates), "That has already been answered.");
    device.send("Please allow it again", &[], Some(&session), None);
    asked(&updates, &session);
    drop(first);
    let _second = host_with_agent(&home);
    connected(&updates);
    let after = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Stopped)
    });
    assert!(after[0].says.starts_with("Interrupted"), "{}", after[0].says);
    assert_eq!(after[0].request, None);
}

#[test]
fn watching_a_process_that_already_runs_is_never_asked_about_and_wakes_the_session_when_it_ends() {
    let (home, _host, device, updates, storefront) = bench("watch-process");
    device.send("Say hello", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);

    let watch = |pid: u32| {
        let call = Call::WatchBackground {
            session: session.clone(),
            name: "the release".into(),
            kind: "process".into(),
            run_id: None,
            pid: Some(pid.into()),
            workflow: None,
            branch: None,
            repo: None,
            command: None,
            cwd: None,
            on_done: Some("Read the log".into()),
            wake_on_done: true,
            timeout_seconds: None,
            stop: false,
            task: None,
        };
        icebow_client::ask_once(&home, call).map_err(|why| why.to_string())
    };

    // It waits for its input to end.
    let mut runs = std::process::Command::new(if cfg!(windows) { "more" } else { "cat" })
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = runs.id();
    // Were the person asked, the call would wait for them, and then say so.
    let watched = watch(pid).unwrap();
    assert_eq!(watched["status"], "running", "{watched}");

    drop(runs.stdin.take());
    runs.wait().unwrap();
    let woken = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("Background command finished") => Some(text.clone()),
        _ => None,
    });
    assert!(woken.contains("the release ended.") && woken.contains("Read the log"), "{woken}");

    let gone = watch(pid).unwrap_err();
    assert!(gone.contains(&format!("Process {pid} is not running")), "{gone}");
}

#[test]
fn an_always_to_a_background_command_holds_for_later_ones_and_dev_servers_but_not_for_risky_commands() {
    let (home, _host, device, updates, storefront) = bench("always-watch");
    device.send("Say hello", std::slice::from_ref(&storefront.id), None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);

    let watch = |command: &str| {
        let call = Call::WatchBackground {
            session: session.clone(),
            name: String::new(),
            kind: "command".into(),
            run_id: None,
            pid: None,
            workflow: None,
            branch: None,
            repo: None,
            command: Some(command.into()),
            cwd: None,
            on_done: None,
            wake_on_done: false,
            timeout_seconds: None,
            stop: false,
            task: None,
        };
        let home = home.clone();
        std::thread::spawn(move || icebow_client::ask_once(&home, call).map_err(|why| why.to_string()))
    };

    let first = watch("touch first.txt");
    let request = asked(&updates, &session);
    let offered: Vec<_> = request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
    let always = "Run, and let it run touch commands without asking, for the rest of this session";
    assert_eq!(
        offered,
        [("Run", ChoiceKind::AllowOnce), (always, ChoiceKind::AllowAlways), ("Decline", ChoiceKind::RejectOnce)]
    );
    assert!(device.choose(&session, &request.id, &request.choices[1].id));
    assert_eq!(first.join().unwrap().unwrap()["status"], "running");

    assert_eq!(watch("touch second.txt").join().unwrap().unwrap()["status"], "running", "it is not asked about again");
    let serve = Call::StartDevServer {
        session: session.clone(),
        command: "touch third.txt".into(),
        name: None,
        folder: None,
        port: None,
        ready_pattern: None,
        wait: 5,
    };
    let served = icebow_client::ask_once(&home, serve).unwrap();
    assert!(served["terminal_id"].is_string(), "{served}");

    let risky = watch("rm -rf first.txt");
    let request = asked(&updates, &session);
    assert_eq!(request.choices.len(), 2, "a deletion is asked about each time: {:?}", request.choices);
    assert!(device.choose(&session, &request.id, "reject"));
    let why = risky.join().unwrap().unwrap_err();
    assert!(why.contains("The person declined to start `rm -rf first.txt`"), "{why}");

    let made = |name: &str| home.join("code/storefront").join(name).exists();
    common::eventually(|| (made("second.txt") && made("third.txt")).then_some(()));
    assert!(made("first.txt"), "what was declined did not run");
}
