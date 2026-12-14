mod common;

use std::time::Duration;

use alton_client::Update;
use alton_proto::{AGENT_AUTO, AGENT_CUSTOM, Call, HostSettings, SessionState, SessionSummary};
use altond::{Config, KnownAgent, Listing, Program};
use common::{Person, connected, device, home, scripted_agent, sessions_when, until};

fn settings(updates: &std::sync::mpsc::Receiver<Update>) -> HostSettings {
    until(updates, |update| match update {
        Update::Settings(settings) => Some((**settings).clone()),
        _ => None,
    })
}

fn settings_where(updates: &std::sync::mpsc::Receiver<Update>, wanted: impl Fn(&HostSettings) -> bool) -> HostSettings {
    until(updates, |update| match update {
        Update::Settings(settings) if wanted(settings) => Some((**settings).clone()),
        _ => None,
    })
}

fn set(key: &str, value: &str) -> Call {
    Call::Set { key: key.to_owned(), value: value.to_owned() }
}

fn ended(sessions: &[SessionSummary]) -> bool {
    sessions.first().is_some_and(|session| session.state == SessionState::Done)
}

fn host_that_knows_two(home: &std::path::Path) -> altond::Running {
    let quill = KnownAgent {
        id: "quill-acp".into(),
        name: "Quill".into(),
        command: scripted_agent(),
        found: true,
        listed: None,
    };
    let absent = KnownAgent {
        id: "absent-acp".into(),
        name: "Absent".into(),
        command: vec!["absent-acp".into()],
        found: false,
        listed: None,
    };
    altond::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![absent, quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap()
}

#[test]
fn a_host_says_what_was_chosen_for_it_and_its_own_screen_changes_that() {
    let home = home("settings");
    let _host = host_that_knows_two(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let first = settings(&updates);
    assert_eq!((first.agent.as_str(), first.taking.as_deref()), (AGENT_AUTO, Some("Quill")));
    assert_eq!(
        first.agents.iter().map(|agent| (agent.name.as_str(), agent.found)).collect::<Vec<_>>(),
        [("Absent", false), ("Quill", true)]
    );
    assert_eq!(first.name, alton_link::machine_name().unwrap_or_default());
    assert_eq!(first.relays, "public");
    assert!(!first.build.is_empty() && !first.system.is_empty() && first.home.contains("mf-settings"), "{first:?}");
    assert!(own.does(set("name", "  The studio Mac ")));
    settings_where(&updates, |settings| settings.name == "The studio Mac");
    drop(own);
    let (own, updates) = device(&home);
    assert_eq!(
        until(&updates, |update| match update {
            Update::Host(name) => Some(name.clone()),
            _ => None,
        }),
        "The studio Mac"
    );
    connected(&updates);
    assert!(own.does(set("name", "")));
    settings_where(&updates, |settings| settings.name == alton_link::machine_name().unwrap_or_default());
    assert!(own.does(set("agent", "absent-acp")));
    settings_where(&updates, |settings| settings.taking.is_none());
    assert!(own.does(set("agent", "made-up")));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.contains("does not know an agent called made-up"), "{refused}");
    let own_command = scripted_agent().join(" ");
    assert!(own.does(set("command", &own_command)));
    settings_where(&updates, |settings| settings.taking.is_none());
    assert!(own.does(set("agent", AGENT_CUSTOM)));
    settings_where(&updates, |settings| settings.taking.as_deref() == Some("scripted_agent"));
    assert!(own.does(set("relays", "tailscale")));
    settings_where(&updates, |settings| settings.relays == "tailscale");
    assert!(own.does(set("relays", "off")));
    settings_where(&updates, |settings| settings.relays == "off");
    assert!(own.does(set("relays", "somewhere")));
    until(&updates, |update| matches!(update, Update::Refused(_)).then_some(()));
    assert!(own.does(set("volume", "11")));
    let unknown = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(unknown.contains("no setting called volume"), "{unknown}");
}

#[test]
fn the_agent_chosen_takes_the_next_sessions_turns() {
    let home = home("settings-agent");
    let _host = host_that_knows_two(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(set("agent", "absent-acp")));
    settings(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done = sessions_when(&updates, ended);
    assert!(done[0].says.starts_with("Nothing was done"), "{}", done[0].says);
    assert!(done[0].agent.is_empty() && done[0].since_ms > 0, "{:?}", done[0]);
    assert!(own.does(set("agent", "quill-acp")));
    settings_where(&updates, |settings| settings.taking.as_deref() == Some("Quill"));
    assert!(own.send("Look again", &[], None, None));
    let done = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "Look again");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
    assert_eq!(done[0].agent, "Quill");
}

#[test]
fn a_session_keeps_the_agent_it_began_with_whatever_settings_say_later() {
    let home = home("settings-own-agent");
    let known = |id: &str, name: &str, found: bool| KnownAgent {
        id: id.into(),
        name: name.into(),
        command: if found { scripted_agent() } else { vec![id.into()] },
        found,
        listed: None,
    };
    let _host = altond::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![
            known("quill-acp", "Quill", true),
            known("wren-acp", "Wren", true),
            known("absent-acp", "Absent", false),
        ],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    let with = |text: &str, agent: &str| {
        Call::Send(alton_proto::Saying { text: text.into(), agent: Some(agent.into()), ..Default::default() })
    };
    assert!(own.does(with("Look around", "wren")));
    let first = sessions_when(&updates, ended).remove(0);
    assert_eq!(first.agent, "Wren");
    assert!(own.send("Look again", &[], None, None));
    let usual = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "Look again").remove(0);
    assert_eq!(usual.agent, "Quill");
    assert!(own.does(set("agent", "wren-acp")));
    settings_where(&updates, |settings| settings.taking.as_deref() == Some("Wren"));
    assert!(own.send("And once more", &[], Some(&usual.id), None));
    let went_on = sessions_when(&updates, |sessions| {
        ended(sessions) && sessions[0].id == usual.id && sessions[0].says != usual.says
    });
    assert_eq!(went_on[0].agent, "Quill");
    let refused = |call: Call| {
        assert!(own.does(call));
        until(&updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        })
    };
    let absent = refused(with("Look", "Absent"));
    assert_eq!(absent, "Absent is not installed on this computer. Enabled on it: Quill, Wren.");
    let unknown = refused(with("Look", "Gemini"));
    assert_eq!(unknown, "This computer has no agent called Gemini. Enabled on it: Quill, Wren.");
    let mut again = with("Look", "Wren");
    if let Call::Send(said) = &mut again {
        said.session = Some(first.id.clone());
    }
    assert!(refused(again).starts_with("A session keeps the agent it began with"));
}

#[test]
fn a_session_hands_over_files_and_a_device_saves_them() {
    let home = home("handed");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Look around", &[], None, None));
    let plain = sessions_when(&updates, ended).remove(0);
    assert_eq!(plain.handed, None);
    assert!(own.does(Call::Files { session: plain.id.clone() }));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "That session has handed over no files.");
    assert!(own.send("Build it and deliver the build", &[], None, None));
    let built = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].handed.is_some()).remove(0);
    let handed = built.handed.clone().unwrap();
    assert_eq!((handed.files, handed.bytes), (1, 17));
    assert!(own.does(Call::Files { session: built.id.clone() }));
    let (from, files) = until(&updates, |update| match update {
        Update::Files { session, from, files } if *session == built.id => Some((from.clone(), files.clone())),
        _ => None,
    });
    assert_eq!(files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["tide tables 1.txt"]);
    let downloads = home.join("downloads");
    let saved = alton_client::save(&from, &files[0].name, &downloads).unwrap();
    assert_eq!(saved, downloads.join("tide tables 1.txt"));
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), "Built in turn 1.\n");
    let again = alton_client::save(&from, &files[0].name, &downloads).unwrap();
    assert_eq!(again, downloads.join("tide tables 1 (2).txt"));
    assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 2);
    assert!(alton_client::save(&from, "state.sqlite", &downloads).is_err());
    assert!(alton_client::save(&from, "../state.sqlite", &downloads).is_err());
    assert!(own.send("Now deliver the second build", &[], Some(&built.id), None));
    let two = sessions_when(&updates, |sessions| {
        ended(sessions) && sessions[0].handed.as_ref().is_some_and(|h| h.files == 2)
    });
    assert_eq!(two[0].handed.as_ref().unwrap().bytes, 34);
}

#[test]
fn the_persons_words_reach_each_new_session_in_place_of_altons_and_after_them() {
    let home = home("words");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(set("instruction:tidying", "Leave every branch as it is.")));
    assert!(own.does(set("instruction-off:pictures", "true")));
    assert!(own.does(set("own-words", "  Answer in French.\n")));
    let listed = settings_where(&updates, |settings| settings.own_words == "Answer in French.");
    let piece = |id: &str| listed.instructions.iter().find(|piece| piece.id == id).cloned().unwrap();
    assert_eq!(piece("tidying").yours.as_deref(), Some("Leave every branch as it is."));
    assert!(piece("tidying").changeable && !piece("handing").changeable && piece("pictures").off);
    assert!(own.does(set("instruction:handing", "Keep files to yourself.")));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "Handing over files is how Alton works, so it stays in Alton\u{2019}s words.");
    std::fs::write(home.join("AGENTS.md"), "Use British spelling.\n").unwrap();
    assert!(own.send("Say what were you told", &[], None, None));
    let told = until(&updates, |update| match update {
        Update::Message { text, .. } if text.starts_with("Told: ") => Some(text.clone()),
        _ => None,
    });
    assert!(!told.contains("Alton removes this session"), "{told}");
    assert!(told.contains(&piece("handing").altons[..40]) && !told.contains(&piece("pictures").altons[..30]), "{told}");
    assert!(told.contains("\n\nAnswer in French.\n\nUse British spelling."), "{told}");
    assert!(own.does(set("instruction:tidying", &piece("tidying").altons)));
    assert!(own.does(set("instruction:pictures", &piece("pictures").altons)));
    let back = settings_where(&updates, |settings| {
        settings.instructions.iter().all(|piece| piece.yours.is_none() && !piece.off && !piece.deleted)
    });
    assert_eq!(back.own_words, "Answer in French.");
    // Removing a template hides it from agents; restoring brings it back in Alton's default words.
    assert!(own.does(set("instruction-deleted:pictures", "true")));
    assert!(own.does(set("instruction-deleted:tools", "true")));
    let removed = settings_where(&updates, |settings| {
        settings.instructions.iter().any(|p| p.id == "pictures" && p.deleted)
            && settings.instructions.iter().any(|p| p.id == "tools" && p.deleted)
    });
    assert!(removed.instructions.iter().find(|p| p.id == "pictures").unwrap().deleted);
    assert!(own.does(set("instruction-deleted:handing", "true")));
    let refused_del = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused_del, "Handing over files is how Alton works, so it stays in Alton\u{2019}s words.");
    assert!(own.does(set("instruction-deleted:*", "")));
    let restored =
        settings_where(&updates, |settings| settings.instructions.iter().all(|piece| !piece.deleted && !piece.off));
    assert!(!restored.instructions.iter().find(|p| p.id == "pictures").unwrap().deleted);
}

#[test]
fn a_file_handed_over_is_offered_while_the_turn_still_goes_on() {
    let home = home("handing");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Now deliver the build, then go on slowly", &[], None, None));
    let working = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|session| session.state == SessionState::Running && session.handed.is_some())
    });
    assert_eq!(working[0].handed.as_ref().map(|handed| handed.files), Some(1));
}

#[test]
fn a_file_handed_over_after_a_turn_is_seen_when_the_session_is_opened() {
    let home = home("handed-later");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done = sessions_when(&updates, ended).remove(0);
    assert_eq!(done.handed, None);
    let outbox = home.join("handed").join(&done.id.0);
    std::fs::create_dir_all(&outbox).unwrap();
    std::fs::write(outbox.join("report.txt"), b"done").unwrap();
    let (later, later_updates) = device(&home);
    connected(&later_updates);
    assert!(later.watch(&done.id));
    let seen = sessions_when(&later_updates, |sessions| {
        sessions.iter().any(|session| session.id == done.id && session.handed.is_some())
    });
    assert_eq!(seen.iter().find(|s| s.id == done.id).and_then(|s| s.handed.as_ref()).map(|h| h.files), Some(1));
}

#[test]
fn what_an_agent_lets_its_owner_choose_is_listed_once_it_has_started_and_set_at_each_turn() {
    let home = home("options");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let before = settings(&updates);
    assert!(before.options.is_empty() && before.commands.is_empty() && before.asking, "{before:?}");
    let probed = until(&updates, |update| match update {
        Update::Settings(settings) if !settings.options.is_empty() => Some((**settings).clone()),
        _ => None,
    });
    assert!(!probed.asking && probed.unheard.is_empty(), "{probed:?}");
    assert_eq!(probed.options.iter().map(|option| option.name.as_str()).collect::<Vec<_>>(), ["Model", "Mode"]);
    assert_eq!(probed.commands.len(), 2);
    assert!(own.send("What is in here?", &[], None, None));
    let first = sessions_when(&updates, ended).remove(0);
    assert!(own.does(Call::Settings {}));
    let offered = settings(&updates).options;
    let names: Vec<(&str, &str, &str)> =
        offered.iter().map(|option| (option.name.as_str(), option.current.as_str(), option.chosen.as_str())).collect();
    assert_eq!(names, [("Model", "default", ""), ("Mode", "ask", "")]);
    let models: Vec<&str> = offered[0].choices.iter().map(|choice| choice.name.as_str()).collect();
    assert_eq!(models, ["Default", "Large"]);
    assert!(own.does(Call::Settings {}));
    let commands = settings(&updates).commands;
    let said: Vec<(&str, &str, &str)> =
        commands.iter().map(|command| (command.name.as_str(), command.about.as_str(), command.hint.as_str())).collect();
    assert_eq!(
        said,
        [("compact", "Sum up the session so far", ""), ("review", "Review the changes", "what to review")]
    );
    assert!(own.does(set("option:model", "large")));
    settings_where(&updates, |settings| settings.options.first().is_some_and(|o| o.chosen == "large"));
    assert!(own.does(set("option:model", "enormous")));
    let refused = |updates: &std::sync::mpsc::Receiver<Update>| {
        until(updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        })
    };
    assert_eq!(refused(&updates), "Model cannot be set to that.");
    assert!(own.does(set("option:voice", "loud")));
    assert_eq!(refused(&updates), "The agent on this host has not offered that to choose.");
    assert!(own.send("And now?", &[], Some(&first.id), None));
    let again = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(text.clone()),
        _ => None,
    });
    assert!(again.ends_with("Set to: model large, mode ask."), "{again}");
    sessions_when(&updates, ended);
    assert!(own.does(Call::Settings {}));
    assert_eq!(settings(&updates).options[0].current, "large");
    assert!(own.does(set("option:mode", "plan")));
    settings_where(&updates, |settings| settings.options.get(1).is_some_and(|o| o.chosen == "plan"));
    assert!(own.send("A new one", &[], None, None));
    let new = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 1") => Some(text.clone()),
        _ => None,
    });
    assert!(new.ends_with("Set to: model large, mode plan."), "{new}");
    assert!(own.does(set("option:model", "")));
    settings_where(&updates, |settings| settings.options.first().is_some_and(|o| o.chosen.is_empty()));
}

#[test]
fn an_agent_not_signed_in_runs_its_own_sign_in_in_a_terminal_and_another_agents_options_are_set_by_name() {
    let home = home("sign-in");
    let signed = home.join("signed-in");
    let known = |id: &str, name: &str, signs_in: bool| {
        let mut command = common::scripted_agent();
        if signs_in {
            command.extend(["--sign-in-at".to_owned(), signed.to_string_lossy().into_owned()]);
        }
        altond::KnownAgent { id: id.into(), name: name.into(), command, found: true, listed: None }
    };
    let _host = altond::start(altond::Config {
        home: home.clone(),
        pace: std::time::Duration::ZERO,
        agent: None,
        agents: vec![known("ink-acp", "Ink", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    let quill = |updates: &std::sync::mpsc::Receiver<Update>, wanted: &dyn Fn(&alton_proto::AgentOffer) -> bool| {
        until(updates, |update| match update {
            Update::Settings(settings) => {
                settings.agents.iter().find(|agent| agent.id == "quill-acp").filter(|agent| wanted(agent)).cloned()
            }
            _ => None,
        })
    };
    assert!(own.does(Call::Settings {}));
    let out = quill(&updates, &|agent| agent.signed_in == Some(false));
    let ways: Vec<(&str, &str)> = out.sign_ins.iter().map(|way| (way.id.as_str(), way.name.as_str())).collect();
    assert_eq!(ways, [("scripted-login", "Scripted account")], "only a way run in a terminal is offered");
    assert!(out.options.is_empty());
    let size = alton_proto::Cells { cols: 80, rows: 24 };
    assert!(own.does(Call::SignIn { agent: "quill-acp".into(), way: "scripted-login".into(), size, tag: None }));
    let signed_in = quill(&updates, &|agent| agent.signed_in == Some(true) && !agent.options.is_empty());
    assert!(signed.exists(), "the agent's own sign-in ran");
    assert_eq!(signed_in.options[0].chosen, "");
    assert!(own.does(set("option:quill-acp:model", "large")));
    quill(&updates, &|agent| agent.options.first().is_some_and(|model| model.chosen == "large"));
    assert!(own.does(Call::Settings {}));
    let usual = settings(&updates);
    assert_eq!(usual.taking.as_deref(), Some("Ink"), "the first agent found is the one sessions start with");
    assert_eq!(usual.options[0].chosen, "", "its own model stays as it was");
}

#[test]
fn a_session_chooses_among_its_agents_options_for_itself_and_the_rest_keep_what_settings_has() {
    let home = home("per-session");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    let said = |turn: &str| {
        until(&updates, |update| match update {
            Update::Message { text, .. } if text.contains(turn) => Some(text.clone()),
            _ => None,
        })
    };
    assert!(own.send("What is in here?", &[], None, None));
    let first = sessions_when(&updates, ended).remove(0);
    assert!(own.does(set("option:model", "large")));
    settings(&updates);
    assert!(own.does(Call::Prefer { session: first.id.clone(), option: "mode".into(), value: "plan".into() }));
    let chose = sessions_when(&updates, |sessions| !sessions[0].chosen.is_empty()).remove(0);
    assert_eq!((chose.chosen[0].id.as_str(), chose.chosen[0].value.as_str()), ("mode", "plan"));
    assert!(own.send("And now?", &[], Some(&first.id), None));
    assert!(said("turn 2").ends_with("Set to: model large, mode plan."));
    sessions_when(&updates, ended);
    assert!(own.send("A second one", &[], None, None));
    assert!(said("You said: A second one").ends_with("Set to: model large, mode ask."));
    sessions_when(&updates, |sessions| ended(sessions) && sessions[0].id != first.id);
    let chosen = vec![alton_proto::Chosen { id: "model".into(), value: "default".into() }];
    assert!(own.does(Call::Send(alton_proto::Saying { text: "A third one".to_owned(), chosen, ..Default::default() })));
    let third = said("You said: A third one");
    assert!(!third.contains("Set to:"), "{third}");
    let third = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "A third one").remove(0);
    assert_eq!(third.chosen.len(), 1);
    let refused = |updates: &std::sync::mpsc::Receiver<Update>| {
        until(updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        })
    };
    assert!(own.does(Call::Prefer { session: first.id.clone(), option: "mode".into(), value: "reckless".into() }));
    assert_eq!(refused(&updates), "Mode cannot be set to that.");
    assert!(own.does(Call::Prefer { session: first.id.clone(), option: "mode".into(), value: String::new() }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|session| session.id == first.id && session.chosen.is_empty())
    });
}

#[test]
fn a_model_chosen_for_a_session_reaches_its_agent_at_once_even_while_it_works() {
    let home = home("at-once");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Work until the model changes", &[], None, None));
    let session = until(&updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let underway = |steps: &[alton_client::Step]| steps.iter().any(|step| step.text == "Run sleep 600");
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if *of == session && underway(steps) => Some(()),
        _ => None,
    });
    assert!(own.does(Call::Prefer { session: session.clone(), option: "model".into(), value: "large".into() }));
    let said = until(&updates, |update| match update {
        Update::Message { session: of, text, .. } if *of == session => Some(text.clone()),
        _ => None,
    });
    assert!(said.ends_with("Model large from here on."), "{said}");
    sessions_when(&updates, ended);
    assert!(own.does(Call::Settings {}));
    assert_eq!(settings(&updates).options[0].current, "large");
}

#[test]
fn a_session_begun_before_its_agent_was_set_up_goes_on_with_that_agent() {
    let home = home("settings-later");
    let _host = common::host(&home, 0);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(set("agent", AGENT_CUSTOM)));
    settings(&updates);
    assert!(own.send("Look around", &[], None, None));
    let first = sessions_when(&updates, ended).remove(0);
    assert!(first.says.starts_with("Nothing was done") && first.agent.is_empty(), "{first:?}");
    assert!(own.does(set("command", &serde_json::to_string(&scripted_agent()).unwrap())));
    settings_where(&updates, |settings| settings.taking.as_deref() == Some("scripted_agent"));
    assert!(own.send("Look again", &[], Some(&first.id), None));
    let went_on = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].says != first.says).remove(0);
    assert!(went_on.says.starts_with("Looked."), "{}", went_on.says);
    assert_eq!((went_on.id, went_on.agent.as_str()), (first.id, "scripted_agent"));
}

#[cfg(unix)]
fn this_computer() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", _) => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        _ => "linux-x86_64",
    }
}

#[cfg(unix)]
fn registry_offering(shelf: &std::path::Path, version: &str, tampered: bool) -> String {
    use sha2::Digest;
    let build = shelf.join(format!("build-{version}"));
    std::fs::create_dir_all(&build).unwrap();
    let program = format!("#!/bin/sh\nexec '{}' \"$@\"\n", scripted_agent()[0]);
    std::fs::write(build.join("quill-acp"), program).unwrap();
    let archive = shelf.join(format!("quill-{version}.tar.gz"));
    let mut tar = std::process::Command::new("tar");
    tar.arg("-czf").arg(&archive).arg("-C").arg(&build).arg("quill-acp");
    assert!(tar.status().unwrap().success());
    let hashed: String =
        sha2::Sha256::digest(std::fs::read(&archive).unwrap()).iter().map(|b| format!("{b:02x}")).collect();
    let sha256 = if tampered { "0".repeat(64) } else { hashed };
    let built = serde_json::json!({ "archive": format!("file://{}", archive.display()), "cmd": "./quill-acp", "sha256": sha256 });
    let quill = serde_json::json!({ "id": "quill", "name": "Quill", "version": version,
        "distribution": { "binary": { this_computer(): built } } });
    let registry = shelf.join("registry.json");
    std::fs::write(&registry, serde_json::json!({ "version": "1.0.0", "agents": [quill] }).to_string()).unwrap();
    format!("file://{}", registry.display())
}

fn agent_when(
    updates: &std::sync::mpsc::Receiver<Update>,
    wanted: impl Fn(&alton_proto::AgentOffer) -> bool,
) -> HostSettings {
    until(updates, |update| match update {
        Update::Settings(settings) if settings.agents.first().is_some_and(&wanted) => Some((**settings).clone()),
        _ => None,
    })
}

#[cfg(unix)]
#[test]
fn the_host_installs_its_own_copy_of_an_agent_from_a_registry_and_updates_it() {
    let home = home("settings-install");
    let shelf = home.with_extension("registry");
    let _ = std::fs::remove_dir_all(&shelf);
    std::fs::create_dir_all(&shelf).unwrap();
    let registry = registry_offering(&shelf, "1.0.0", false);
    let quill = KnownAgent {
        id: "quill-acp".into(),
        name: "Quill".into(),
        command: vec!["quill-acp".into()],
        found: false,
        listed: Some(Listing::Registry { registry, id: "quill".into() }),
    };
    let _host = altond::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let offered = agent_when(&updates, |agent| agent.latest == "1.0.0");
    let quill = &offered.agents[0];
    assert!(!quill.found && quill.installable && quill.version.is_empty() && quill.trouble.is_empty(), "{quill:?}");
    assert_eq!(offered.taking, None);
    let install = || Call::InstallAgent { agent: "quill-acp".into() };
    assert!(own.does(install()));
    let installed = agent_when(&updates, |agent| agent.version == "1.0.0");
    let quill = &installed.agents[0];
    assert!(quill.found && quill.latest.is_empty() && !quill.installing, "{quill:?}");
    assert_eq!(installed.taking.as_deref(), Some("Quill"));
    assert!(home.join("agents").join("quill-acp").join("1.0.0").join("quill-acp").is_file());
    assert!(own.send("Look around", &[], None, None));
    let done = sessions_when(&updates, ended);
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
    let version = |version: &str| home.join("agents").join("quill-acp").join(version);
    registry_offering(&shelf, "1.1.0", false);
    assert!(own.does(install()));
    agent_when(&updates, |agent| agent.version == "1.1.0" && !agent.installing);
    assert!(version("1.0.0").exists());
    registry_offering(&shelf, "1.2.0", true);
    assert!(own.does(install()));
    let refused = agent_when(&updates, |agent| !agent.trouble.is_empty());
    let quill = &refused.agents[0];
    assert!(quill.trouble.contains("not the Quill"), "{}", quill.trouble);
    assert!(quill.version == "1.1.0" && quill.found && !quill.installing, "{quill:?}");
    registry_offering(&shelf, "1.3.0", false);
    assert!(own.does(Call::UpdateAgents {}));
    let updated = until(&updates, |update| match update {
        Update::Settings(settings) if !settings.updating && settings.agents[0].version == "1.3.0" => {
            Some((**settings).clone())
        }
        _ => None,
    });
    assert!(updated.agents[0].trouble.is_empty() && updated.agents[0].latest.is_empty(), "{updated:?}");
    assert!(!version("1.0.0").exists() && version("1.1.0").exists() && version("1.3.0").exists());
    assert!(own.does(Call::UpdateAgents {}));
    until(&updates, |update| matches!(update, Update::Settings(settings) if !settings.updating).then_some(()));
    assert!(own.does(Call::Settings {}));
    assert_eq!(settings(&updates).agents[0].version, "1.3.0");
    assert!(own.does(Call::InstallAgent { agent: "made-up".into() }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.contains("does not know an agent called made-up"), "{why}");
}

#[cfg(unix)]
#[test]
fn global_install_is_prioritized_by_default_and_source_priority_is_configurable() {
    let home = home("settings-copy-first");
    let shelf = home.with_extension("registry");
    let _ = std::fs::remove_dir_all(&shelf);
    std::fs::create_dir_all(&shelf).unwrap();
    let registry = registry_offering(&shelf, "1.0.0", false);
    let quill = KnownAgent {
        id: "quill-acp".into(),
        name: "Quill".into(),
        command: vec!["/nowhere/quill-acp".into()],
        found: true,
        listed: Some(Listing::Registry { registry, id: "quill".into() }),
    };
    let _host = altond::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let theirs = agent_when(&updates, |agent| agent.latest == "1.0.0");
    assert!(theirs.prefers_global_agents());
    assert!(theirs.agents[0].found && theirs.agents[0].global_found && theirs.agents[0].installable);
    assert_eq!(theirs.agents[0].active_source, alton_proto::AgentSource::Global);
    assert_eq!(theirs.agents[0].active_path, "/nowhere/quill-acp");
    assert!(theirs.agents[0].version.is_empty());

    // Installing Alton's managed copy keeps global prioritized by default.
    assert!(own.does(Call::InstallAgent { agent: "quill-acp".into() }));
    let both = agent_when(&updates, |agent| agent.version == "1.0.0" && !agent.installing);
    assert_eq!(both.agents[0].active_source, alton_proto::AgentSource::Global);
    assert!(own.send("Look around", &[], None, None));
    let failed = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|session| session.state == SessionState::Stopped)
    });
    assert!(!failed[0].says.starts_with("Looked."), "{}", failed[0].says);

    // Switching host install priority to Alton's copy runs the managed copy instead.
    assert!(own.does(set("prefer_global_agents", "false")));
    let managed = settings_where(&updates, |s| {
        !s.prefers_global_agents() && s.agents[0].active_source == alton_proto::AgentSource::Managed
    });
    assert!(managed.agents[0].active_path.contains("quill-acp"));
    assert!(own.send("Look again", &[], None, None));
    let done = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "Look again");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);

    // Switching host back to prefer global, then overriding this agent to Custom path.
    assert!(own.does(set("prefer_global_agents", "true")));
    settings_where(&updates, |s| {
        s.prefers_global_agents() && s.agents[0].active_source == alton_proto::AgentSource::Global
    });
    let custom_bin = scripted_agent()[0].clone();
    assert!(own.does(set("agent-path:quill-acp", &custom_bin)));
    assert!(own.does(set("agent-source:quill-acp", "custom")));
    let custom = settings_where(&updates, |s| {
        s.agents[0].source == alton_proto::AgentSource::Custom
            && s.agents[0].active_source == alton_proto::AgentSource::Custom
    });
    assert_eq!(custom.agents[0].active_path, custom_bin);
    assert!(own.send("Look custom", &[], None, None));
    let done = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "Look custom");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
}

/// This computer as releases built with Go name it, as `agy`'s are.
fn go_platform() -> String {
    let os = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
    let musl = std::path::Path::new(&format!("/lib/libc.musl-{}.so.1", std::env::consts::ARCH)).exists();
    format!("{os}_{arch}{}", if os == "linux" && musl { "_musl" } else { "" })
}

fn file_address(path: &std::path::Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") }
}

/// Quill's makers release it as Google releases `agy`: its program as it is, or alone in a
/// tarball, named with its SHA-512 in a manifest for this computer. Says where the manifests are.
fn release_offering(shelf: &std::path::Path, version: &str, packed: bool, tampered: bool) -> String {
    use sha2::Digest;
    let build = shelf.join(format!("build-{version}"));
    std::fs::create_dir_all(&build).unwrap();
    let program = build.join(format!("quill-cli{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(&scripted_agent()[0], &program).unwrap();
    let release = if packed {
        let archive = build.join("quill.tar.gz");
        let mut tar = std::process::Command::new("tar");
        tar.arg("-czf").arg(&archive).arg("-C").arg(&build).arg(program.file_name().unwrap());
        assert!(tar.status().unwrap().success());
        archive
    } else {
        program
    };
    let hashed: String =
        sha2::Sha512::digest(std::fs::read(&release).unwrap()).iter().map(|b| format!("{b:02x}")).collect();
    let sha512 = if tampered { "0".repeat(128) } else { hashed };
    let manifests = shelf.join("manifests");
    std::fs::create_dir_all(&manifests).unwrap();
    let manifest = serde_json::json!({ "version": version, "url": file_address(&release), "sha512": sha512 });
    std::fs::write(manifests.join(format!("{}.json", go_platform())), manifest.to_string()).unwrap();
    file_address(&manifests)
}

#[test]
fn the_host_installs_its_own_copy_of_a_program_its_makers_release_and_updates_it() {
    let home = home("settings-releases");
    let shelf = home.with_extension("releases");
    let _ = std::fs::remove_dir_all(&shelf);
    std::fs::create_dir_all(&shelf).unwrap();
    let manifests = release_offering(&shelf, "1.0.0", false, false);
    let packed = format!("quill-cli{}", std::env::consts::EXE_SUFFIX);
    let quill = KnownAgent {
        id: "quill".into(),
        name: "Quill".into(),
        command: vec!["quill".into()],
        found: false,
        listed: Some(Listing::Releases { manifests, packed: packed.clone(), args: Vec::new() }),
    };
    let _host = altond::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let offered = agent_when(&updates, |agent| agent.latest == "1.0.0");
    let quill = &offered.agents[0];
    assert!(!quill.found && quill.installable && quill.version.is_empty() && quill.trouble.is_empty(), "{quill:?}");
    let install = || Call::InstallAgent { agent: "quill".into() };
    assert!(own.does(install()));
    let installed = agent_when(&updates, |agent| agent.version == "1.0.0" && !agent.installing);
    assert!(installed.agents[0].found && installed.agents[0].trouble.is_empty(), "{:?}", installed.agents[0]);
    let copy = |version: &str| home.join("agents").join("quill").join(version);
    let program = format!("quill{}", std::env::consts::EXE_SUFFIX);
    assert!(copy("1.0.0").join(&program).is_file(), "the program is named as Alton runs it");
    assert!(own.send("Look around", &[], None, None));
    let done = sessions_when(&updates, ended);
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
    release_offering(&shelf, "1.1.0", true, false);
    assert!(own.does(Call::UpdateAgents {}));
    let updated = until(&updates, |update| match update {
        Update::Settings(settings) if !settings.updating && settings.agents[0].version == "1.1.0" => {
            Some((**settings).clone())
        }
        _ => None,
    });
    assert!(updated.agents[0].trouble.is_empty() && updated.agents[0].latest.is_empty(), "{updated:?}");
    assert!(
        copy("1.1.0").join(&program).is_file() && !copy("1.1.0").join(&packed).exists(),
        "taken out of its tarball"
    );
    assert!(own.send("Look again", &[], None, None));
    let done = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "Look again");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
    release_offering(&shelf, "1.2.0", false, true);
    assert!(own.does(install()));
    let refused = agent_when(&updates, |agent| !agent.trouble.is_empty());
    let quill = &refused.agents[0];
    assert!(quill.trouble.contains("not the Quill"), "{}", quill.trouble);
    assert!(quill.version == "1.1.0" && quill.found && !quill.installing, "{quill:?}");
    assert!(!copy("1.2.0").exists());
}

#[test]
fn an_agent_that_cannot_be_asked_what_it_offers_says_why() {
    let home = home("settings-unheard");
    let _host = altond::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(vec!["/nowhere/agent".into()]),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let unheard = settings_where(&updates, |settings| !settings.unheard.is_empty());
    assert!(!unheard.asking && unheard.options.is_empty(), "{unheard:?}");
    assert!(unheard.unheard.contains("could not be started"), "{}", unheard.unheard);
}

#[test]
fn a_host_says_what_its_system_allows_its_agents_as_a_program_it_starts_finds_it() {
    let home = home("permissions");
    let _host = altond::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: Some(Program::At(env!("CARGO_BIN_EXE_altond").into())),
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Permissions {}));
    let stand = until(&updates, |update| match update {
        Update::Permissions(stand) => Some(stand.clone()),
        _ => None,
    });
    let ids: Vec<_> = stand.needed.iter().map(|permission| permission.id.as_str()).collect();
    if cfg!(target_os = "macos") {
        assert_eq!(ids, ["accessibility", "screen", "files"]);
        assert!(!stand.program.is_empty() && stand.needed.iter().all(|permission| permission.askable), "{stand:?}");
        return;
    }
    if cfg!(windows) {
        assert_eq!(ids, ["screen", "input"]);
        assert!(stand.needed.iter().all(|permission| permission.allowed == Some(true) && !permission.askable));
    } else {
        assert!(ids.is_empty());
    }
    assert!(own.does(Call::Allow { permission: "screen".into() }));
    until(&updates, |update| matches!(update, Update::Refused(_)).then_some(()));
}

#[test]
fn a_session_whose_agent_cannot_work_waits_goes_on_with_another_agent_or_by_itself_once_it_can() {
    let home = home("waits");
    let signed = home.join("signed-in");
    let known = |id: &str, name: &str, signs_in: bool| {
        let mut command = scripted_agent();
        if signs_in {
            command.extend(["--sign-in-at".to_owned(), signed.to_string_lossy().into_owned()]);
        }
        KnownAgent { id: id.into(), name: name.into(), command, found: true, listed: None }
    };
    let _host = altond::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("ink-acp", "Ink", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(set("agent", "quill-acp")));
    let waits = |asked: &str| {
        own.send(asked, &[], None, None);
        let paused = sessions_when(&updates, |sessions| {
            sessions
                .iter()
                .any(|known| known.title == asked && known.paused.is_some() && known.state == SessionState::Stopped)
        });
        paused.into_iter().find(|known| known.title == asked).unwrap()
    };
    let first = waits("Fix the login page");
    assert_eq!(first.state, SessionState::Stopped);
    let paused = first.paused.clone().unwrap();
    assert_eq!((paused.agent.as_str(), paused.name.as_str()), ("quill-acp", "Quill"));
    assert!(
        first.says.starts_with("Quill turned this down (\u{201c}Authentication required\u{201d})"),
        "{}",
        first.says
    );
    assert!(first.says.contains("goes on by itself once Quill can work again"), "{}", first.says);

    assert!(own.does(Call::SwitchAgent { session: first.id.clone(), agent: "Ink".into(), resume: false }));
    let switched = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == first.id && known.agent == "Ink" && known.paused.is_none())
    });
    assert!(switched.iter().any(|known| known.id == first.id));
    own.send("Go on", &[], Some(&first.id), None);
    let told = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("Go on") => Some(text.clone()),
        _ => None,
    });
    assert!(told.contains("Fix the login page"), "the new agent was not told the opening request: {told}");
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == first.id && known.state == SessionState::Done && known.agent == "Ink")
    });

    let note = home.join("spec.txt");
    std::fs::write(&note, "display agy file").unwrap();
    let note = note.to_string_lossy().into_owned();
    assert!(own.send_with("Support displaying this file of agy", None, &[note.as_str()], &[]));
    let attached_wait = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.title == "Support displaying this file of agy"
                && known.paused.is_some()
                && known.state == SessionState::Stopped
        })
    })
    .into_iter()
    .find(|known| known.title == "Support displaying this file of agy")
    .unwrap();
    assert!(own.does(Call::SwitchAgent { session: attached_wait.id.clone(), agent: "Ink".into(), resume: false }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == attached_wait.id && known.agent == "Ink" && known.paused.is_none())
    });
    assert!(own.send("continue", &[], Some(&attached_wait.id), None));
    let carried = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("continue") => Some(text.clone()),
        _ => None,
    });
    assert!(
        carried.contains("Support displaying this file of agy"),
        "the new agent was not told the first turn: {carried}"
    );
    assert!(
        carried.contains("With spec.txt: display agy file"),
        "the new agent did not receive the first turn's attachment: {carried}"
    );
    sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == attached_wait.id && known.state == SessionState::Done && known.agent == "Ink")
    });

    // One-tap continue (`resume: true`) switches a paused session to another agent and resumes it
    // immediately without requiring a second send.
    let one_tap = waits("Audit the auth middleware");
    assert!(own.does(Call::SwitchAgent { session: one_tap.id.clone(), agent: "Ink".into(), resume: true }));
    let continued = until(&updates, |update| match update {
        Update::Message { session, text, .. } if *session == one_tap.id => Some(text.clone()),
        _ => None,
    });
    assert!(
        continued.contains("Audit the auth middleware"),
        "one-tap continue missed the paused session's opening request: {continued}"
    );
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.id == one_tap.id
                && known.state == SessionState::Done
                && known.agent == "Ink"
                && known.paused.is_none()
        })
    });

    let second = waits("Tidy the README");
    let size = alton_proto::Cells { cols: 80, rows: 24 };
    assert!(own.does(Call::SignIn { agent: "quill-acp".into(), way: "scripted-login".into(), size, tag: None }));
    let resumed_text = until(&updates, |update| match update {
        Update::Message { session, text, .. } if *session == second.id => Some(text.clone()),
        _ => None,
    });
    assert!(resumed_text.contains("Tidy the README"), "auto-resumed agent missed turn 1: {resumed_text}");
    let resumed = until_within_done(&updates, &second.id);
    assert_eq!(resumed.agent, "Quill");
    assert!(resumed.paused.is_none(), "it waits no more");

    // Mid-session switch after a completed turn carries both the opening prompt and the previous
    // provider's answer, while a brand-new turn 1 gets no handover preamble.
    assert!(own.send("Draft the changelog", &[], None, None));
    let first_reply = until(&updates, |update| match update {
        Update::Message { session, text, .. } if text.contains("Draft the changelog") => {
            Some((session.clone(), text.clone()))
        }
        _ => None,
    });
    assert!(!first_reply.1.contains("taking over a session"), "turn 1 should not get handover text: {}", first_reply.1);
    let mid = first_reply.0;
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == mid && known.state == SessionState::Done && known.agent == "Quill")
    });
    assert!(own.does(Call::SwitchAgent { session: mid.clone(), agent: "Ink".into(), resume: false }));
    sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == mid && known.agent == "Ink"));
    assert!(own.send("continue", &[], Some(&mid), None));
    let handoff = until(&updates, |update| match update {
        Update::Message { session, text, .. } if *session == mid && text.contains("continue") => Some(text.clone()),
        _ => None,
    });
    assert!(handoff.contains("Draft the changelog"), "mid-session switch missed turn 1: {handoff}");
    assert!(handoff.contains("Its agent answered:"), "mid-session switch missed previous answer: {handoff}");
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == mid && known.state == SessionState::Done && known.agent == "Ink")
    });
}

/// The session `id` once it is done again, waiting for a minute at most.
fn until_within_done(updates: &std::sync::mpsc::Receiver<Update>, id: &alton_proto::SessionId) -> SessionSummary {
    common::until_within(updates, Duration::from_secs(60), |update| match update {
        Update::Sessions(sessions) => {
            sessions.iter().find(|known| known.id == *id && known.state == SessionState::Done).cloned()
        }
        _ => None,
    })
}

#[test]
fn keep_awake_setting_persists_and_rejects_invalid_values() {
    use alton_proto::KeepAwake;

    let home = home("settings-keep-awake");
    let _host = host_that_knows_two(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let first = settings(&updates);
    assert_eq!(first.keep_awake, KeepAwake::WhileBusy);
    assert!(!first.awake_now);

    assert!(own.does(set("keep_awake", "always")));
    let always = settings_where(&updates, |s| s.keep_awake == KeepAwake::Always);
    assert_eq!(always.keep_awake, KeepAwake::Always);

    assert!(own.does(set("keep_awake", "off")));
    let off = settings_where(&updates, |s| s.keep_awake == KeepAwake::Off);
    assert!(!off.awake_now);

    assert!(own.does(set("keep_awake", "invalid")));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.contains("Keep awake must be"), "{refused}");
}

#[test]
fn auto_failover_hands_over_automatically_and_respects_order() {
    let home = home("auto-failover");
    let signed = home.join("signed-in");
    let known = |id: &str, name: &str, signs_in: bool| {
        let mut command = scripted_agent();
        if signs_in {
            command.extend(["--sign-in-at".to_owned(), signed.to_string_lossy().into_owned()]);
        }
        KnownAgent { id: id.into(), name: name.into(), command, found: true, listed: None }
    };
    let _host = altond::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("ink-acp", "Ink", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let initial = settings(&updates);
    assert!(!initial.auto_failover, "auto_failover must default to off");
    assert!(initial.failover_order.is_empty());

    // Invalid values are refused.
    assert!(own.does(set("auto_failover", "maybe")));
    let bad_toggle = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(bad_toggle.contains("Auto failover must be"), "{bad_toggle}");

    assert!(own.does(set("failover_order", "unknown-acp")));
    let bad_order = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(bad_order.contains("does not know an agent"), "{bad_order}");

    // Enable auto-failover with explicit fallback order pointing at Ink.
    assert!(own.does(set("agent", "quill-acp")));
    assert!(own.does(set("auto_failover", "true")));
    assert!(own.does(set("failover_order", "quill-acp,ink-acp")));
    let enabled = settings_where(&updates, |s| s.auto_failover && s.failover_order == vec!["quill-acp", "ink-acp"]);
    assert!(enabled.auto_failover);

    // Quill refuses, so Alton automatically hands over to Ink and completes the turn.
    assert!(own.send("Ship the release notes", &[], None, None));
    let reply = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("Ship the release notes") => Some(text.clone()),
        _ => None,
    });
    assert!(reply.contains("Ship the release notes"), "{reply}");
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.title == "Ship the release notes"
                && known.state == SessionState::Done
                && known.agent == "Ink"
                && known.paused.is_none()
        })
    });

    // When failover_order excludes Ink, auto-failover does not touch Ink and pauses instead.
    assert!(own.does(set("failover_order", "quill-acp")));
    settings_where(&updates, |s| s.failover_order == vec!["quill-acp"]);
    assert!(own.send("Check billing logs", &[], None, None));
    let paused = sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.title == "Check billing logs"
                && known.state == SessionState::Stopped
                && known.agent == "Quill"
                && known.paused.is_some()
        })
    });
    assert!(paused.iter().any(|known| known.title == "Check billing logs"));
}

/// Writes a session file an agent's own app keeps, last written ten minutes ago.
fn kept_file(file: &std::path::Path, lines: &[serde_json::Value]) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let text: Vec<String> = lines.iter().map(serde_json::Value::to_string).collect();
    std::fs::write(file, text.join("\n") + "\n").unwrap();
    let then = std::time::SystemTime::now() - Duration::from_secs(600);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(then).unwrap();
}

#[test]
fn sessions_the_agents_own_apps_kept_are_offered_by_folder_and_brought_in_settled_with_what_was_said() {
    use serde_json::json;
    let home = home("settings-history");
    // Outside the host's own folder, whose sessions are Alton's and never brought in.
    let apps = home.with_extension("apps");
    let web = apps.join("web");
    let hidden = apps.join(".codex/worktrees/abc/repo");
    let outside = home.with_extension("outside");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::create_dir_all(&hidden).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let at = web.to_string_lossy().into_owned();
    let at_hidden = hidden.to_string_lossy().into_owned();
    let at_outside = outside.to_string_lossy().into_owned();
    // Guard ALTON_AGENT_HISTORY with a static Mutex + RAII Drop guard across parallel tests.
    static HISTORY_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
    struct ResetHistoryEnv(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
    impl Drop for ResetHistoryEnv {
        fn drop(&mut self) {
            unsafe { std::env::remove_var("ALTON_AGENT_HISTORY") };
        }
    }
    let _history_guard = {
        let lock = HISTORY_ENV.lock().unwrap_or_else(|p| p.into_inner());
        unsafe { std::env::set_var("ALTON_AGENT_HISTORY", &apps) };
        ResetHistoryEnv(lock)
    };
    kept_file(
        &apps.join(".claude/projects/-web/c-1.jsonl"),
        &[
            json!({ "type": "ai-title", "aiTitle": "Fix the flaky test" }),
            json!({ "type": "user", "cwd": at, "entrypoint": "cli", "timestamp": "2026-12-01T10:00:00.000Z",
                "message": { "role": "user", "content": "Why does the auth test flake?" } }),
            json!({ "type": "assistant", "timestamp": "2026-12-01T10:00:09.000Z",
                "message": { "role": "assistant", "content": [{ "type": "text", "text": "A race in setup." }] } }),
        ],
    );
    kept_file(
        &apps.join(".claude/projects/-hidden/c-2.jsonl"),
        &[
            json!({ "type": "ai-title", "aiTitle": "Hidden folder session" }),
            json!({ "type": "user", "cwd": at_hidden, "entrypoint": "cli", "timestamp": "2026-12-01T11:00:00.000Z",
                "message": { "role": "user", "content": "Check hidden folder" } }),
        ],
    );
    kept_file(
        &apps.join(".claude/projects/-outside/c-3.jsonl"),
        &[
            json!({ "type": "ai-title", "aiTitle": "Outside home session" }),
            json!({ "type": "user", "cwd": at_outside, "entrypoint": "cli", "timestamp": "2026-12-01T12:00:00.000Z",
                "message": { "role": "user", "content": "Check outside folder" } }),
        ],
    );
    kept_file(
        &apps.join(".claude/projects/-web/sdk.jsonl"),
        &[json!({ "type": "user", "cwd": at, "entrypoint": "sdk-ts", "message": { "content": "Not the person's" } })],
    );
    kept_file(
        &apps.join(".codex/sessions/2026/12/02/rollout-x.jsonl"),
        &[
            json!({ "type": "session_meta", "payload": { "id": "x-1", "cwd": at, "originator": "codex-tui",
                "source": "cli", "timestamp": "2026-12-02T09:00:00.000Z" } }),
            json!({ "type": "event_msg", "payload": { "type": "item_completed",
                "item": { "type": "UserMessage", "content": [{ "type": "text", "text": "Add dark mode" }] } } }),
        ],
    );
    let _host = host_that_knows_two(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    let kept = alton_client::ask_once(&home, Call::Kept { since_ms: 0 }).unwrap();
    let kept: Vec<alton_proto::KeptFolder> = serde_json::from_value(kept["kept"].clone()).unwrap();
    assert_eq!(kept.len(), 3, "{kept:?}");
    let web_kept = kept.iter().find(|k| k.folder == at).expect("web folder offered");
    assert_eq!(web_kept.sessions(), 2);
    let names: Vec<&str> = web_kept.agents.iter().map(|by| by.name.as_str()).collect();
    assert!(names.contains(&"Claude Code") && names.contains(&"Codex"), "{names:?}");
    assert!(own.does(Call::BringIn {
        since_ms: 0,
        folders: vec![at.clone(), at_hidden.clone(), at_outside.clone()],
        passed: Vec::new(),
    }));
    let brought = sessions_when(&updates, |sessions| sessions.len() == 4);
    assert!(brought.iter().all(|session| session.settled && session.state == SessionState::Done), "{brought:?}");
    assert!(brought.iter().any(|s| s.title == "Hidden folder session"), "hidden folder session is still imported");
    assert!(brought.iter().any(|s| s.title == "Outside home session"), "outside home session is still imported");
    let fixed = brought.iter().find(|session| session.title == "Fix the flaky test").expect("titled as Claude did");
    let told = alton_client::ask_once(&home, Call::Describe { session: fixed.id.clone() }).unwrap();
    let told = told["told"].as_str().unwrap_or_default().to_owned();
    assert!(told.contains("Why does the auth test flake?") && told.contains("A race in setup."), "{told}");
    let again = alton_client::ask_once(&home, Call::Kept { since_ms: 0 }).unwrap();
    assert_eq!(again["kept"], json!([]), "none is offered twice");
    settings_where(&updates, |settings| settings.bringing.is_none());
    let (_late, late_updates) = device(&home);
    let projects = until(&late_updates, |update| match update {
        Update::Projects(projects) => Some(projects.clone()),
        _ => None,
    });
    assert_eq!(projects.len(), 1, "only user-created folder under home becomes a project: {projects:?}");
    assert_eq!(projects[0].name, "web");
}

/// `@provider` sidecars: invoking, reusing, resetting, reading, model overrides, and mid-sentence hints.
mod sidecars {
    use std::{path::Path, time::Duration};

    use super::common::{Person, connected, device, home, scripted_agent, sessions_when, until};
    use alton_client::{By, Update};
    use alton_proto::{Call, ConsultSidecar, Quote, Saying, SessionState, SidecarAccess, SidecarContextMode};
    use altond::{Config, KnownAgent, Running};

    fn sidecar_host(home: &Path) -> Running {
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
        altond::start(Config {
            home: home.to_path_buf(),
            pace: Duration::from_millis(5),
            agent: None,
            agents: vec![builder, second],
            editors: Vec::new(),
            tool: None,
            link: false,
            relays: Some(alton_link::Relays::Off),
        })
        .unwrap()
    }

    #[test]
    fn consult_reuse_reset_list_and_read_sidecar_without_touching_main_session() {
        let home = home("sidecars-lifecycle");
        let _host = sidecar_host(&home);
        let (client, updates) = device(&home);
        connected(&updates);

        // Start a normal main session with Builder.
        assert!(client.send("Implement feature X", &[], None, None));
        let parent = until(&updates, |u| match u {
            Update::Started(id) => Some(id.clone()),
            _ => None,
        });
        sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

        // Consult @second directly by handle (no presets configured).
        assert!(client.does(Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            text: "Check for edge cases".into(),
            ..ConsultSidecar::default()
        })));
        let (inv_parent, child1) = until(&updates, |u| match u {
            Update::SidecarInvoked { parent: p, child, handle, .. } if handle == "second" => {
                Some((p.clone(), child.clone()))
            }
            _ => None,
        });
        assert_eq!(inv_parent, parent);

        // Wait for sidecar child to finish; parent turns & agent stay untouched.
        let list = sessions_when(&updates, |list| list.iter().any(|s| s.id == child1 && s.state == SessionState::Done));
        let parent_sum = list.iter().find(|s| s.id == parent).unwrap();
        let child_sum = list.iter().find(|s| s.id == child1).unwrap();
        assert_eq!(parent_sum.turns, 1, "consulting @second must not wake or increment main session");
        assert_eq!(parent_sum.agent, "Builder");
        assert_eq!(child_sum.agent, "Second");
        assert_eq!(child_sum.role.as_ref().map(|r| r.handle.as_str()), Some("second"));
        assert_eq!(child_sum.role.as_ref().map(|r| r.agent_id.as_str()), Some("second-acp"));
        assert_eq!(child_sum.role.as_ref().map(|r| &r.parent), Some(&parent));
        assert_eq!(child_sum.role.as_ref().map(|r| r.access), Some(SidecarAccess::ReadOnly));

        // A fresh watcher on parent sees the durable inline sidecar card pointing at child1.
        let (viewer, viewer_updates) = device(&home);
        connected(&viewer_updates);
        assert!(viewer.watch(&parent));
        let has_card = until(&viewer_updates, |u| match u {
            Update::Steps { session, steps } if *session == parent => steps
                .iter()
                .find(|s| s.by == By::Role && s.role.as_ref().is_some_and(|r| r.child == child1))
                .map(|_| true),
            _ => None,
        });
        assert!(has_card);

        // MCP pull RPCs: list_sidecars & read_sidecar.
        let listed = alton_client::ask_once(&home, Call::ListSidecars { session: parent.clone() }).unwrap();
        assert_eq!(listed["sidecars"].as_array().unwrap().len(), 1);
        assert_eq!(listed["sidecars"][0]["handle"], "second");
        assert_eq!(listed["sidecars"][0]["agent_id"], "second-acp");

        let read = alton_client::ask_once(
            &home,
            Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: true },
        )
        .unwrap();
        assert_eq!(read["found"], true);
        assert_eq!(read["child"], child1.0);
        assert!(!read["latest"].as_str().unwrap_or_default().is_empty());

        // Second consult reuses the same persistent sidecar child.
        assert!(client.does(Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            text: "Check error paths too".into(),
            ..ConsultSidecar::default()
        })));
        let child2 = until(&updates, |u| match u {
            Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
            _ => None,
        });
        assert_eq!(child2, child1, "second consult must reuse existing bound sidecar");
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == child1 && s.turns == 2 && s.state == SessionState::Done)
        });

        // Reset unbinds & archives child1, so next consult spawns a fresh sidecar.
        assert!(client.does(Call::ResetSidecar { session: parent.clone(), agent: "second".into() }));
        sessions_when(&updates, |list| list.iter().any(|s| s.id == child1 && s.archived));

        assert!(client.does(Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second-acp".into(),
            text: "Fresh eyes pass".into(),
            ..ConsultSidecar::default()
        })));
        let child3 = until(&updates, |u| match u {
            Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
            _ => None,
        });
        assert_ne!(child3, child1, "reset must spawn a fresh sidecar session");
        sessions_when(&updates, |list| list.iter().any(|s| s.id == child3 && s.state == SessionState::Done));

        // Escalating access from ReadOnly to Workspace replaces the read-only sidecar with a fresh Workspace one.
        assert!(client.does(Call::Consult(ConsultSidecar {
            session: Some(parent.clone()),
            agent: "second".into(),
            access: SidecarAccess::Workspace,
            text: "Apply the patch directly".into(),
            ..ConsultSidecar::default()
        })));
        let child4 = until(&updates, |u| match u {
            Update::SidecarInvoked { child, handle, .. } if handle == "second" => Some(child.clone()),
            _ => None,
        });
        assert_ne!(child4, child3, "changing access level must spawn a fresh sidecar");
        let list = sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == child3 && s.archived)
                && list.iter().any(|s| s.id == child4 && s.state == SessionState::Done)
        });
        let child4_sum = list.iter().find(|s| s.id == child4).unwrap();
        assert_eq!(child4_sum.role.as_ref().map(|r| r.access), Some(SidecarAccess::Workspace));
    }

    #[test]
    fn blank_new_session_consult_creates_draft_parent_and_injects_or_hints_main() {
        let home = home("sidecars-blank");
        let _host = sidecar_host(&home);
        let (client, updates) = device(&home);
        connected(&updates);

        // Consult @second from a blank New Session (session: None).
        assert!(client.does(Call::Consult(ConsultSidecar {
            session: None,
            agent: "second".into(),
            text: "Compare SQLite vs JSON for storage".into(),
            ..ConsultSidecar::default()
        })));
        let (parent, child) = until(&updates, |u| match u {
            Update::SidecarInvoked { parent, child, handle, .. } if handle == "second" => {
                Some((parent.clone(), child.clone()))
            }
            _ => None,
        });

        let list = sessions_when(&updates, |list| list.iter().any(|s| s.id == child && s.state == SessionState::Done));
        let parent_sum = list.iter().find(|s| s.id == parent).unwrap();
        assert_eq!(parent_sum.turns, 0, "draft parent must start at 0 turns");
        assert_eq!(parent_sum.state, SessionState::Done);

        // Watch parent (wait for initial Steps snapshot so the watch is active before sending).
        assert!(client.watch(&parent));
        until(&updates, |u| match u {
            Update::Steps { session, .. } if *session == parent => Some(()),
            _ => None,
        });

        // Mid-sentence mention of @second (has sidecar -> injects output) and @builder (no sidecar -> consult hint).
        assert!(client.does(Call::Send(Saying {
            session: Some(parent.clone()),
            text: "echo prompt: Implement based on @second and ask @builder if needed".into(),
            providers: vec!["second".into(), "builder".into()],
            ..Saying::default()
        })));
        let main_reply = until(&updates, |u| match u {
            Update::Message { session, text, .. } if *session == parent => Some(text.clone()),
            _ => None,
        });
        assert!(main_reply.contains("Output from right-side sidecar @second"), "{main_reply}");
        assert!(main_reply.contains("call `consult` with `agent: \"builder-acp\"`"), "{main_reply}");
    }

    #[test]
    fn consult_wait_returns_reply_and_applies_model_override() {
        let home = home("sidecars-consult-wait");
        let _host = sidecar_host(&home);
        let (client, updates) = device(&home);
        connected(&updates);

        assert!(client.send("Start main work", &[], None, None));
        let parent = until(&updates, |u| match u {
            Update::Started(id) => Some(id.clone()),
            _ => None,
        });
        sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

        // First synchronous consult primes Second's advertised model options and returns the finished reply.
        let first = alton_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent.clone()),
                agent: "second".into(),
                context_mode: SidecarContextMode::RepoOnly,
                text: "First check".into(),
                wait_seconds: Some(30),
                ..ConsultSidecar::default()
            }),
        )
        .unwrap();
        assert_eq!(first["state"], "done");
        assert!(first["reply"].as_str().unwrap_or_default().contains("First check"), "{first}");

        // Second synchronous consult applies model override `large`.
        let second = alton_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent),
                agent: "second".into(),
                model: Some("large".into()),
                context_mode: SidecarContextMode::RepoOnly,
                text: "Second check".into(),
                wait_seconds: Some(30),
                ..ConsultSidecar::default()
            }),
        )
        .unwrap();
        assert_eq!(second["state"], "done");
        let reply = second["reply"].as_str().unwrap_or_default();
        assert!(reply.contains("Set to: model large,"), "{reply}");
    }

    #[test]
    fn consult_current_main_provider_applies_model_override_without_touching_main() {
        let home = home("sidecars-same-provider");
        let _host = sidecar_host(&home);
        let (client, updates) = device(&home);
        connected(&updates);

        // Start a normal Main session with Builder (this primes Builder's advertised model choices).
        assert!(client.send("Start main work", &[], None, None));
        let parent = until(&updates, |u| match u {
            Update::Started(id) => Some(id.clone()),
            _ => None,
        });
        sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

        // Consult the SAME provider (@builder) with a different model (`large`).
        let consulted = alton_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent.clone()),
                agent: "builder".into(),
                model: Some("large".into()),
                context_mode: SidecarContextMode::RepoOnly,
                text: "Second opinion with large model".into(),
                wait_seconds: Some(30),
                ..ConsultSidecar::default()
            }),
        )
        .unwrap();
        assert_eq!(consulted["state"], "done");
        let child_id = consulted["child"].as_str().unwrap().to_owned();
        assert_ne!(child_id, parent.0, "consulting current provider must spawn a separate sidecar");
        let reply = consulted["reply"].as_str().unwrap_or_default();
        assert!(reply.contains("Set to: model large,"), "{reply}");

        // Main session stays untouched (still 1 turn, no sidecar model leaked into Main).
        let list =
            sessions_when(&updates, |list| list.iter().any(|s| s.id.0 == child_id && s.state == SessionState::Done));
        let parent_sum = list.iter().find(|s| s.id == parent).unwrap();
        let child_sum = list.iter().find(|s| s.id.0 == child_id).unwrap();
        assert_eq!(parent_sum.turns, 1, "consulting @builder must not wake main session");
        assert!(parent_sum.chosen.is_empty(), "sidecar model override must not leak to main session");
        assert_eq!(child_sum.agent, "Builder");
        assert_eq!(child_sum.role.as_ref().and_then(|r| r.model.as_deref()), Some("Large"));
    }

    #[test]
    fn consult_current_main_provider_applies_effort_alone_and_with_model_without_touching_main() {
        let home = home("sidecars-same-provider-effort");
        let mut cmd = scripted_agent();
        cmd.push("--effort".into());
        let builder =
            KnownAgent { id: "builder-acp".into(), name: "Builder".into(), command: cmd, found: true, listed: None };
        let _host = altond::start(Config {
            home: home.clone(),
            pace: Duration::from_millis(5),
            agent: None,
            agents: vec![builder],
            editors: Vec::new(),
            tool: None,
            link: false,
            relays: Some(alton_link::Relays::Off),
        })
        .unwrap();
        let (client, updates) = device(&home);
        connected(&updates);

        // Start a Main session with Builder (primes advertised `thought_level` + `model` options).
        assert!(client.send("Start main work", &[], None, None));
        let parent = until(&updates, |u| match u {
            Update::Started(id) => Some(id.clone()),
            _ => None,
        });
        sessions_when(&updates, |list| list.iter().any(|s| s.id == parent && s.state == SessionState::Done));

        // 1. Change ONLY effort (`low`) on the current provider without changing model.
        let low_only = alton_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent.clone()),
                agent: "builder".into(),
                effort: Some("low".into()),
                context_mode: SidecarContextMode::RepoOnly,
                text: "Quick pass with low effort".into(),
                wait_seconds: Some(30),
                ..ConsultSidecar::default()
            }),
        )
        .unwrap();
        assert_eq!(low_only["state"], "done");
        assert_eq!(low_only["effort"], "Low");
        let child_id = low_only["child"].as_str().unwrap().to_owned();
        assert_ne!(child_id, parent.0);
        let reply = low_only["reply"].as_str().unwrap_or_default();
        assert!(reply.contains("Set to: model default, mode ask, effort low."), "{reply}");

        // 2. Change BOTH model (`large`) AND effort (`medium`) on the reused sidecar. Even though
        // the scripted agent lists `thought_level` before `model` and resets effort on model change,
        // model must be applied first so effort `medium` sticks.
        let both = alton_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent.clone()),
                agent: "builder".into(),
                model: Some("large".into()),
                effort: Some("medium".into()),
                context_mode: SidecarContextMode::RepoOnly,
                text: "Deeper pass with large + medium".into(),
                wait_seconds: Some(30),
                ..ConsultSidecar::default()
            }),
        )
        .unwrap();
        assert_eq!(both["state"], "done");
        assert_eq!(both["model"], "Large");
        assert_eq!(both["effort"], "Medium");
        assert_eq!(both["child"].as_str(), Some(child_id.as_str()));
        let reply = both["reply"].as_str().unwrap_or_default();
        assert!(reply.contains("Set to: model large, mode ask, effort medium."), "{reply}");

        // 3. Change effort back up to `high` on the reused sidecar.
        let high = alton_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent.clone()),
                agent: "builder".into(),
                effort: Some("high".into()),
                context_mode: SidecarContextMode::RepoOnly,
                text: "Full reasoning pass".into(),
                wait_seconds: Some(30),
                ..ConsultSidecar::default()
            }),
        )
        .unwrap();
        assert_eq!(high["state"], "done");
        assert_eq!(high["effort"], "High");
        let reply = high["reply"].as_str().unwrap_or_default();
        assert!(reply.contains("Set to: model large, mode ask, effort high."), "{reply}");

        // Main session stays untouched.
        let list = sessions_when(&updates, |list| {
            list.iter().any(|s| s.id.0 == child_id && s.turns == 3 && s.state == SessionState::Done)
        });
        let parent_sum = list.iter().find(|s| s.id == parent).unwrap();
        let child_sum = list.iter().find(|s| s.id.0 == child_id).unwrap();
        assert_eq!(parent_sum.turns, 1, "consulting @builder must not wake main session");
        assert!(parent_sum.chosen.is_empty(), "sidecar effort/model overrides must not leak to main");
        assert_eq!(child_sum.role.as_ref().and_then(|r| r.model.as_deref()), Some("Large"));
        assert_eq!(child_sum.role.as_ref().and_then(|r| r.effort.as_deref()), Some("High"));
    }

    #[test]
    fn sync_config_merges_instructions_and_own_words() {
        let mac_home = home("sync-mac");
        let pc_home = home("sync-pc");
        let _mac = sidecar_host(&mac_home);
        let _pc = sidecar_host(&pc_home);
        let (mac, mac_updates) = device(&mac_home);
        let (pc, pc_updates) = device(&pc_home);
        connected(&mac_updates);
        connected(&pc_updates);

        assert!(mac.does(super::set("instruction:tidying", "Never delete branches.")));
        assert!(mac.does(super::set("instruction-off:pictures", "true")));
        assert!(mac.does(super::set("own-words", "Answer concisely.")));

        let mac_settings = super::settings_where(&mac_updates, |s| {
            s.own_words == "Answer concisely." && s.instructions.iter().any(|p| p.id == "pictures" && p.off)
        });
        let mac_cfg = mac_settings.shared_config.expect("host advertises shared_config");

        assert!(pc.does(Call::SyncConfig { config: mac_cfg }));
        let pc_settings = super::settings_where(&pc_updates, |s| {
            s.own_words == "Answer concisely."
                && s.instructions
                    .iter()
                    .any(|p| p.id == "tidying" && p.yours.as_deref() == Some("Never delete branches."))
                && s.instructions.iter().any(|p| p.id == "pictures" && p.off)
        });
        assert!(pc_settings.shared_config.is_some());
    }

    #[test]
    fn quoting_sidecar_reply_with_multibyte_utf8_reaches_main_without_stalling() {
        let home = home("sidecars-quote-utf8");
        let plugin_dir = home.join("plugins").join("demo-src");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("alton-plugin.json"),
            r#"{"id":"demo-src","name":"Demo Source","version":"0.1.0","alton":">=0.1.0","tier":"subprocess","runtime":{"command":["sh","-c","exit 0"]},"inject":["sources"],"sources":[{"prefix":"demo","label":"Demo"}]}"#,
        )
        .unwrap();
        let _host = sidecar_host(&home);
        let (client, updates) = device(&home);
        connected(&updates);

        assert!(client.does(Call::Send(Saying { text: "Draft Phase 1 plan".into(), ..Saying::default() })));
        let parent = until(&updates, |u| match u {
            Update::Started(id) => Some(id.clone()),
            _ => None,
        });
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == parent && s.turns == 1 && s.state == SessionState::Done)
        });

        let quote =
            Quote::sidecar("codex", "Yes \u{2014} there are **4 design blockers** and \u{2018}edge cases\u{2019}.");
        assert!(client.does(Call::Send(Saying {
            session: Some(parent.clone()),
            text: String::new(),
            about: vec![quote],
            ..Saying::default()
        })));
        let done = sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == parent && s.turns == 2 && s.state == SessionState::Done)
        });
        let summary = done.iter().find(|s| s.id == parent).unwrap();
        assert_eq!(summary.turns, 2);
        assert_eq!(summary.state, SessionState::Done);
    }

    #[test]
    fn shared_project_context_reaches_spawn_refreshes_on_new_sibling_work_and_respects_off_toggle() {
        let home = super::home("project-intel");
        let repo = home.join("acme-repo");
        std::fs::create_dir_all(&repo).unwrap();
        let _host = super::common::host_with_agent(&home);
        let (own, updates) = super::device(&home);
        super::connected(&updates);

        assert!(own.does(Call::AddProject { path: repo.to_string_lossy().into_owned() }));
        let project = until(&updates, |u| match u {
            Update::Projects(list) => list.first().map(|p| p.id.clone()),
            _ => None,
        });

        // Start session 1 in the project with an open goal so session 1 starts clean, then session 2 sees session 1.
        assert!(own.does(Call::EditGoal {
            project: project.clone(),
            id: 0,
            edit: alton_proto::GoalEdit::Create("Ship offline mode".into()),
        }));
        until(&updates, |u| match u {
            Update::Projects(list) if list.first().is_some_and(|p| !p.goals.is_empty()) => Some(()),
            _ => None,
        });

        assert!(own.send("Say what were you told", std::slice::from_ref(&project), None, None));
        let s1 = until(&updates, |u| match u {
            Update::Started(id) => Some(id.clone()),
            _ => None,
        });
        let told_s1 = until(&updates, |u| match u {
            Update::Message { session, text, .. } if *session == s1 && text.starts_with("Told: ") => Some(text.clone()),
            _ => None,
        });
        assert!(told_s1.contains("Observed context from other sessions in this project"), "{told_s1}");
        assert!(told_s1.contains("Ship offline mode"), "{told_s1}");

        sessions_when(&updates, |list| list.iter().any(|s| s.id == s1 && s.state == SessionState::Done));

        // Now start a sibling session s2 that runs a check command (`show the command`), while s1 stays alive!
        assert!(own.send("show the command", std::slice::from_ref(&project), None, None));
        let s2 = until(&updates, |u| match u {
            Update::Started(id) if *id != s1 => Some(id.clone()),
            _ => None,
        });
        sessions_when(&updates, |list| list.iter().any(|s| s.id == s2 && s.state == SessionState::Done));

        // Add a second project goal while s1 stays alive, then verify Turn 2 on s1 receives a `<project_context>` delta update!
        assert!(own.does(Call::EditGoal {
            project: project.clone(),
            id: 0,
            edit: alton_proto::GoalEdit::Create("Audit latency".into()),
        }));
        until(&updates, |u| match u {
            Update::Projects(list) if list.first().is_some_and(|p| p.goals.len() >= 2) => Some(()),
            _ => None,
        });

        assert!(own.send("echo prompt: check turn 2", &[], Some(&s1), None));
        let echoed_t2 = until(&updates, |u| match u {
            Update::Message { session, text, .. } if *session == s1 && text.contains("check turn 2") => {
                Some(text.clone())
            }
            _ => None,
        });
        assert!(echoed_t2.contains("<project_context>") && echoed_t2.contains("Audit latency"), "{echoed_t2}");
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == s1 && s.turns == 2 && s.state == SessionState::Done)
        });

        // Turn 3 with no project changes does NOT repeat `<project_context>`.
        assert!(own.send("echo prompt: check turn 3", &[], Some(&s1), None));
        let echoed_t3 = until(&updates, |u| match u {
            Update::Message { session, text, .. } if *session == s1 && text.contains("check turn 3") => {
                Some(text.clone())
            }
            _ => None,
        });
        assert!(!echoed_t3.contains("<project_context>"), "unchanged brief must not repeat: {echoed_t3}");
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == s1 && s.turns == 3 && s.state == SessionState::Done)
        });

        // Turning off `instruction-off:project` hides shared project context from new sessions.
        assert!(own.does(super::set("instruction-off:project", "true")));
        super::settings_where(&updates, |st| st.instructions.iter().any(|p| p.id == "project" && p.off));
        assert!(own.send("Say what were you told", std::slice::from_ref(&project), None, None));
        let s3 = until(&updates, |u| match u {
            Update::Started(id) if *id != s1 && *id != s2 => Some(id.clone()),
            _ => None,
        });
        let told_s3 = until(&updates, |u| match u {
            Update::Message { session, text, .. } if *session == s3 && text.starts_with("Told: ") => Some(text.clone()),
            _ => None,
        });
        assert!(!told_s3.contains("Observed context from other sessions"), "{told_s3}");
    }

    #[test]
    fn sidecar_syncs_main_followups_from_right_stage_and_supports_read_main() {
        let home = home("sidecars-main-followup");
        let _host = sidecar_host(&home);
        let (client, updates) = device(&home);
        connected(&updates);

        // Turn 1 in Main.
        assert!(client.send("Draft Goals design v1", &[], None, None));
        let parent = until(&updates, |u| match u {
            Update::Started(id) => Some(id.clone()),
            _ => None,
        });
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == parent && s.turns == 1 && s.state == SessionState::Done)
        });

        // Open @second sidecar (Auto mode).
        let first = alton_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent.clone()),
                agent: "second".into(),
                text: "Review v1".into(),
                wait_seconds: Some(30),
                ..ConsultSidecar::default()
            }),
        )
        .unwrap();
        let child = alton_proto::SessionId(first["child"].as_str().unwrap().to_owned());
        assert_eq!(first["state"], "done");

        // Turn 2 in Main: user shares sidecar's critique and Main updates its proposal.
        let quote = Quote::sidecar("second", "Sidecar critique already in sidecar thread.");
        assert!(client.does(Call::Send(Saying {
            session: Some(parent.clone()),
            text: "Revised proposal: Option 2 with bundled plugin".into(),
            about: vec![quote],
            ..Saying::default()
        })));
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == parent && s.turns == 2 && s.state == SessionState::Done)
        });

        // Follow up directly in Right Stage (plain Call::Send to the sidecar session).
        assert!(client.watch(&child));
        assert!(client.does(Call::Send(Saying {
            session: Some(child.clone()),
            text: "Read the updated proposal".into(),
            ..Saying::default()
        })));
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == child && s.turns == 2 && s.state == SessionState::Done)
        });
        let read_after_right_stage = alton_client::ask_once(
            &home,
            Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: false },
        )
        .unwrap();
        let reply2 = read_after_right_stage["latest"].as_str().unwrap_or_default();
        assert!(reply2.contains("Updates in main session since your last turn:"), "{reply2}");
        assert!(reply2.contains("Option 2 with bundled plugin"), "{reply2}");
        let (user_section, _) = reply2.split_once("Main session replied:").unwrap_or((reply2, ""));
        assert!(user_section.contains("[Quoted your earlier reply]"), "{reply2}");
        assert!(!user_section.contains("Sidecar critique already in sidecar thread."), "{reply2}");
        assert!(reply2.contains("Read the updated proposal"), "{reply2}");

        // Another Right Stage follow-up while Main has not changed should not re-inject the old delta.
        assert!(client.does(Call::Send(Saying {
            session: Some(child.clone()),
            text: "Any edge cases?".into(),
            ..Saying::default()
        })));
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == child && s.turns == 3 && s.state == SessionState::Done)
        });
        let read_no_delta = alton_client::ask_once(
            &home,
            Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: false },
        )
        .unwrap();
        let reply3 = read_no_delta["latest"].as_str().unwrap_or_default();
        assert!(!reply3.contains("Updates in main session since your last turn:"), "{reply3}");
        assert!(reply3.contains("Any edge cases?"), "{reply3}");

        // MCP read_main returns Main's latest reply and history for a sidecar, and found:false for Main itself.
        let main_from_sidecar =
            alton_client::ask_once(&home, Call::ReadMain { session: child.clone(), include_history: true }).unwrap();
        assert_eq!(main_from_sidecar["found"], true);
        assert_eq!(main_from_sidecar["session"], parent.0);
        assert!(
            main_from_sidecar["latest"].as_str().unwrap_or_default().contains("Option 2 with bundled plugin"),
            "{main_from_sidecar}"
        );
        assert!(main_from_sidecar["history"].as_array().is_some_and(|h| h.len() >= 3), "{main_from_sidecar}");

        let main_from_parent =
            alton_client::ask_once(&home, Call::ReadMain { session: parent.clone(), include_history: false }).unwrap();
        assert_eq!(main_from_parent["found"], false);

        // Explicit RepoOnly sidecar does not auto-inject Main chat deltas on follow-up.
        assert!(client.does(Call::ResetSidecar { session: parent.clone(), agent: "second".into() }));
        sessions_when(&updates, |list| list.iter().any(|s| s.id == child && s.archived));

        let ro_first = alton_client::ask_once(
            &home,
            Call::Consult(ConsultSidecar {
                session: Some(parent.clone()),
                agent: "second".into(),
                context_mode: SidecarContextMode::RepoOnly,
                text: "Unbiased check".into(),
                wait_seconds: Some(30),
                ..ConsultSidecar::default()
            }),
        )
        .unwrap();
        let ro_child = alton_proto::SessionId(ro_first["child"].as_str().unwrap().to_owned());

        assert!(client.does(Call::Send(Saying {
            session: Some(parent.clone()),
            text: "Secret main framing".into(),
            ..Saying::default()
        })));
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == parent && s.turns == 3 && s.state == SessionState::Done)
        });

        assert!(client.does(Call::Send(Saying {
            session: Some(ro_child.clone()),
            text: "Check again".into(),
            ..Saying::default()
        })));
        sessions_when(&updates, |list| {
            list.iter().any(|s| s.id == ro_child && s.turns == 2 && s.state == SessionState::Done)
        });
        let ro_reply = alton_client::ask_once(
            &home,
            Call::ReadSidecar { session: parent.clone(), agent: "second".into(), include_history: false },
        )
        .unwrap();
        assert!(
            !ro_reply["latest"].as_str().unwrap_or_default().contains("Secret main framing"),
            "RepoOnly sidecar must not auto-inject Main chat: {ro_reply}"
        );
    }
}

#[test]
fn resource_aware_auto_routing_skips_signed_out_provider_and_reports_recommended_agent() {
    let home = home("settings-resource-routing");
    let signed = home.join("signed-in");
    let known = |id: &str, name: &str, signs_in: bool| {
        let mut command = scripted_agent();
        if signs_in {
            command.extend(["--sign-in-at".to_owned(), signed.to_string_lossy().into_owned()]);
        }
        KnownAgent { id: id.into(), name: name.into(), command, found: true, listed: None }
    };
    let _host = altond::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        // Quill is listed first but refuses auth (Probe::SignedOut); Ink is healthy.
        agents: vec![known("quill-acp", "Quill", true), known("ink-acp", "Ink", false)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(alton_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));

    // Wait until probing discovers Quill is signed out; AGENT_AUTO steady default must shift
    // to healthy Ink automatically.
    let probed = settings_where(&updates, |s| {
        s.agents.iter().any(|a| a.id == "quill-acp" && a.signed_in == Some(false)) && s.taking.as_deref() == Some("Ink")
    });
    assert_eq!(probed.agent, alton_proto::AGENT_AUTO);

    // Starting a new session with AGENT_AUTO routes directly to healthy Ink and records a
    // transparent diversion moment explaining why Quill was skipped.
    assert!(own.send("Check routing health", &[], None, None));
    let done = sessions_when(&updates, |list| {
        list.iter().any(|s| s.title == "Check routing health" && s.state == SessionState::Done)
    });
    let session = done.iter().find(|s| s.title == "Check routing health").unwrap();
    assert_eq!(session.agent, "Ink");

    let (viewer, view_updates) = device(&home);
    connected(&view_updates);
    assert!(viewer.watch(&session.id));
    let steps = until(&view_updates, |u| match u {
        Update::Steps { session: sid, steps } if sid == &session.id && !steps.is_empty() => Some(steps.clone()),
        _ => None,
    });
    assert!(
        steps.iter().any(|s| s.text.contains("Started with Ink") && s.text.contains("Quill is signed out")),
        "expected diversion moment in timeline: {steps:?}"
    );

    // Pinning Quill exposes `routing_mode: "pinned"` and `requires_auto: true` on Ink, and
    // switching back to AGENT_AUTO ("auto") restores `routing_mode: "auto"`.
    assert!(own.does(set("agent", "quill-acp")));
    settings_where(&updates, |s| s.agent == "quill-acp");
    let pinned_catalog =
        alton_client::ask_once(&home, Call::ListAgents { computer: String::new(), agent: None, refresh: false })
            .unwrap();
    assert_eq!(pinned_catalog["routing_mode"], "pinned", "{pinned_catalog}");
    assert_eq!(pinned_catalog["recommended_agent"]["id"], "ink-acp", "{pinned_catalog}");
    assert_eq!(pinned_catalog["recommended_agent"]["requires_auto"], true, "{pinned_catalog}");

    assert!(own.does(set("agent", alton_proto::AGENT_AUTO)));
    settings_where(&updates, |s| s.agent == alton_proto::AGENT_AUTO && s.taking.as_deref() == Some("Ink"));

    // `list_agents` exposes `active_sessions`, `routing_mode: "auto"`, and `requires_auto: false`.
    let catalog =
        alton_client::ask_once(&home, Call::ListAgents { computer: String::new(), agent: None, refresh: false })
            .unwrap();
    assert_eq!(catalog["routing_mode"], "auto", "{catalog}");
    assert_eq!(catalog["recommended_agent"]["id"], "ink-acp", "{catalog}");
    assert_eq!(catalog["recommended_agent"]["requires_auto"], false, "{catalog}");
    assert!(
        catalog["agents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a.get("active_sessions").and_then(|v| v.as_u64()).is_some()),
        "{catalog}"
    );
}
