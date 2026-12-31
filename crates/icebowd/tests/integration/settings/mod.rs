use crate::common;
mod sidecar_returns;
mod sidecars;

use std::time::Duration;

use common::{Person, connected, device, home, scripted_agent, sessions_when, until};
use icebow_client::Update;
use icebow_proto::{AGENT_AUTO, AGENT_CUSTOM, Call, Chosen, HostSettings, SessionState, SessionSummary};
use icebowd::{Config, KnownAgent, Listing, Program};

/// The next settings heard: those asked for, or any the host sent unasked just before. A test that
/// needs what its own call changed waits for that with [`settings_where`].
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

fn host_that_knows_two(home: &std::path::Path) -> icebowd::Running {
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
    icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![absent, quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
    assert_eq!(first.name, icebow_link::machine_name().unwrap_or_default());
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
    settings_where(&updates, |settings| settings.name == icebow_link::machine_name().unwrap_or_default());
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
    settings_where(&updates, |settings| settings.agent == "absent-acp");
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
    let _host = icebowd::start(Config {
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
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    let with = |text: &str, agent: &str| {
        Call::Send(icebow_proto::Saying { text: text.into(), agent: Some(agent.into()), ..Default::default() })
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
    let saved = icebow_client::save(&from, &files[0].name, &downloads).unwrap();
    assert_eq!(saved, downloads.join("tide tables 1.txt"));
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), "Built in turn 1.\n");
    let again = icebow_client::save(&from, &files[0].name, &downloads).unwrap();
    assert_eq!(again, downloads.join("tide tables 1 (2).txt"));
    assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 2);
    assert!(icebow_client::save(&from, "state.sqlite", &downloads).is_err());
    assert!(icebow_client::save(&from, "../state.sqlite", &downloads).is_err());
    assert!(own.send("Now deliver the second build", &[], Some(&built.id), None));
    let two = sessions_when(&updates, |sessions| {
        ended(sessions) && sessions[0].handed.as_ref().is_some_and(|h| h.files == 2)
    });
    assert_eq!(two[0].handed.as_ref().unwrap().bytes, 34);
}

#[test]
fn scoped_words_apply_once_to_mid_turn_steering() {
    let home = home("scoped-steering");
    let mut cmd = scripted_agent();
    cmd.push("--v2".into());
    let _host = common::host_with(&home, cmd);
    let (own, updates) = device(&home);
    connected(&updates);
    let mut config = icebow_proto::SharedConfig::default();
    config
        .scoped_words
        .entry(AGENT_CUSTOM.into())
        .or_default()
        .models
        .insert("default".into(), icebow_proto::SyncedText { updated_ms: 1, text: "Use rg.".into() });
    assert!(own.does(Call::SyncConfig { config }));
    settings_where(&updates, |s| {
        s.shared_config.as_ref().is_some_and(|cfg| cfg.scoped_words.contains_key(AGENT_CUSTOM))
    });
    assert!(own.send("Work steadily", &[], None, None));
    let session = until(&updates, |update| match update {
        Update::Saying { session, text } if text.contains("Waiting") => Some(session.clone()),
        _ => None,
    });
    assert!(own.send("Adjust the plan now", &[], Some(&session), None));
    let heard = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("Heard while working") => Some(text.clone()),
        _ => None,
    });
    assert_eq!(heard.matches("Use rg.").count(), 1, "{heard}");
    assert!(heard.ends_with("Adjust the plan now"), "{heard}");
}

#[test]
fn scoped_words_reach_only_the_selected_provider_and_model() {
    let home = home("scoped-words");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    let mut config = icebow_proto::SharedConfig::default();
    let words = |text: &str| icebow_proto::SyncedText { updated_ms: 123, text: text.to_owned() };
    config.own_words = words("Global rule.");
    let custom = config.scoped_words.entry(AGENT_CUSTOM.into()).or_default();
    custom.all_models = words("Provider rule.");
    custom.models.insert("default".into(), words("Use rg."));
    custom.models.insert("unused".into(), words("Wrong model."));
    custom.models.insert("invalid".into(), words(&"x".repeat(icebow_proto::MAX_INSTRUCTION_CHARS + 1)));
    config.scoped_words.entry("other".into()).or_default().all_models = words("Wrong provider.");
    assert!(own.does(Call::SyncConfig { config }));
    let snapshot = settings_where(&updates, |s| s.own_words == "Global rule.");
    let mut config = snapshot.shared_config.unwrap();
    assert!(!config.scoped_words[AGENT_CUSTOM].models.contains_key("invalid"));
    assert!(own.send("Say what were you told", &[], None, None));
    let told = until(&updates, |update| match update {
        Update::Message { text, .. } if text.starts_with("Told: ") => Some(text.clone()),
        _ => None,
    });
    assert!(told.contains("Global rule.\n\nProvider rule.") && !told.contains("Wrong provider."), "{told}");
    let session = sessions_when(&updates, ended).remove(0).id;
    assert!(own.send("echo prompt", &[], Some(&session), None));
    let prompt = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("echo prompt") => Some(text.clone()),
        _ => None,
    });
    assert!(prompt.contains("Use rg.") && !prompt.contains("Wrong model."), "{prompt}");
    sessions_when(&updates, ended);
    for (updated_ms, text) in [(124, "Use grep."), (125, "")] {
        let scope = config.scoped_words.get_mut(AGENT_CUSTOM).unwrap();
        scope.models.insert("default".into(), icebow_proto::SyncedText { updated_ms, text: text.into() });
        assert!(own.does(Call::SyncConfig { config: config.clone() }));
        settings_where(&updates, |s| {
            s.shared_config
                .as_ref()
                .is_some_and(|cfg| cfg.scoped_words[AGENT_CUSTOM].models["default"].updated_ms == updated_ms)
        });
        assert!(own.send("echo prompt", &[], Some(&session), None));
        let prompt = until(&updates, |update| match update {
            Update::Message { text, .. } if text.contains("echo prompt") => Some(text.clone()),
            _ => None,
        });
        assert!(!prompt.contains("Use rg."), "{prompt}");
        assert_eq!(prompt.contains("Use grep."), !text.is_empty(), "{prompt}");
        sessions_when(&updates, ended);
    }
}

#[test]
fn the_persons_words_reach_each_new_session_in_place_of_icebows_and_after_them() {
    let home = home("words");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(set("instruction:tidying", "Leave every branch as it is.")));
    assert!(own.does(set("instruction-off:tools", "true")));
    assert!(own.does(set("own-words", "  Answer in French.\n")));
    let listed = settings_where(&updates, |settings| settings.own_words == "Answer in French.");
    let piece = |id: &str| listed.instructions.iter().find(|piece| piece.id == id).cloned().unwrap();
    assert_eq!(piece("tidying").yours.as_deref(), Some("Leave every branch as it is."));
    assert!(piece("tidying").changeable && !piece("handing").changeable && piece("tools").off);
    assert!(own.does(set("instruction:handing", "Keep files to yourself.")));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "Handing over files is how Icebow works, so it stays in Icebow\u{2019}s words.");
    std::fs::write(home.join("AGENTS.md"), "Use British spelling.\n").unwrap();
    assert!(own.send("Say what were you told", &[], None, None));
    let told = until(&updates, |update| match update {
        Update::Message { text, .. } if text.starts_with("Told: ") => Some(text.clone()),
        _ => None,
    });
    assert!(!told.contains("Icebow removes this session"), "{told}");
    assert!(told.contains(&piece("handing").icebows[..40]) && !told.contains(&piece("tools").icebows[..30]), "{told}");
    assert!(told.contains("\n\nAnswer in French.\n\nUse British spelling."), "{told}");
    assert!(own.does(set("instruction:tidying", &piece("tidying").icebows)));
    assert!(own.does(set("instruction:tools", &piece("tools").icebows)));
    let back = settings_where(&updates, |settings| {
        settings.instructions.iter().all(|piece| piece.yours.is_none() && !piece.deleted && !piece.off)
    });
    assert_eq!(back.own_words, "Answer in French.");
    // Removing a template hides it from agents; restoring brings it back in Icebow's default words.
    assert!(own.does(set("instruction-deleted:tidying", "true")));
    assert!(own.does(set("instruction-deleted:tools", "true")));
    let removed = settings_where(&updates, |settings| {
        settings.instructions.iter().any(|p| p.id == "tidying" && p.deleted)
            && settings.instructions.iter().any(|p| p.id == "tools" && p.deleted)
    });
    assert!(removed.instructions.iter().find(|p| p.id == "tidying").unwrap().deleted);
    assert!(own.does(set("instruction-deleted:handing", "true")));
    let refused_del = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused_del, "Handing over files is how Icebow works, so it stays in Icebow\u{2019}s words.");
    assert!(own.does(set("instruction-deleted:*", "")));
    let restored =
        settings_where(&updates, |settings| settings.instructions.iter().all(|piece| !piece.deleted && !piece.off));
    assert!(!restored.instructions.iter().find(|p| p.id == "tidying").unwrap().deleted);
}

#[test]
fn a_session_in_a_repository_subfolder_is_told_the_git_piece() {
    let home = home("subfolder-git");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let tidying = settings(&updates).instructions.into_iter().find(|p| p.id == "tidying").unwrap().icebows;

    let repo = home.join("code/monorepo");
    let app = repo.join("packages/app");
    let notes = home.join("code/notes");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&notes).unwrap();
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=Ada",
                "-c",
                "user.email=ada@example.com",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    };
    git(&["init", "--quiet"]);
    git(&["commit", "--quiet", "--allow-empty", "-m", "first"]);

    assert!(own.add_project(app.to_str().unwrap()));
    assert!(own.add_project(notes.to_str().unwrap()));
    let projects = until(&updates, |update| match update {
        Update::Projects(projects) if projects.len() == 2 => Some(projects.clone()),
        _ => None,
    });
    let app_project = projects.iter().find(|p| p.name == "app").unwrap();
    let notes_project = projects.iter().find(|p| p.name == "notes").unwrap();
    assert!(!app_project.repository && !notes_project.repository);

    assert!(own.send("Say what were you told", std::slice::from_ref(&app_project.id), None, None));
    let (sub_session, told_sub) = until(&updates, |update| match update {
        Update::Message { session, text, .. } if text.starts_with("Told: ") => Some((session.clone(), text.clone())),
        _ => None,
    });
    assert!(told_sub.contains(&tidying), "subfolder session should receive git piece: {told_sub}");
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == sub_session && s.state == SessionState::Done));

    assert!(own.send("Say what were you told", std::slice::from_ref(&notes_project.id), None, None));
    let told_plain = until(&updates, |update| match update {
        Update::Message { session, text, .. } if *session != sub_session && text.starts_with("Told: ") => {
            Some(text.clone())
        }
        _ => None,
    });
    assert!(!told_plain.contains(&tidying), "non-repo session should not receive git piece: {told_plain}");
}

#[test]
fn only_a_session_with_no_project_is_told_to_answer_first() {
    let home = home("no-project-told");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let first = settings(&updates).instructions.into_iter().find(|p| p.id == "no-project").unwrap().icebows;
    let notes = home.join("code/notes");
    std::fs::create_dir_all(&notes).unwrap();
    assert!(own.add_project(notes.to_str().unwrap()));
    let project = until(&updates, |update| match update {
        Update::Projects(projects) => projects.first().map(|project| project.id.clone()),
        _ => None,
    });

    assert!(own.send("Say what were you told", &[], None, None));
    let (bare, told) = until(&updates, |update| match update {
        Update::Message { session, text, .. } if text.starts_with("Told: ") => Some((session.clone(), text.clone())),
        _ => None,
    });
    assert!(told.contains(&first), "a session with no project should be told: {told}");
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == bare && s.state == SessionState::Done));

    assert!(own.send("Say what were you told", std::slice::from_ref(&project), None, None));
    let told = until(&updates, |update| match update {
        Update::Message { session, text, .. } if *session != bare && text.starts_with("Told: ") => Some(text.clone()),
        _ => None,
    });
    assert!(!told.contains(&first), "a session with a project should not be told: {told}");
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
    let before = settings_where(&updates, |settings| settings.asking);
    assert!(before.options.is_empty() && before.commands.is_empty(), "{before:?}");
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
    let after = settings(&updates);
    assert_eq!((after.options[0].current.as_str(), after.options[0].chosen.as_str()), ("default", "large"));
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
        icebowd::KnownAgent { id: id.into(), name: name.into(), command, found: true, listed: None }
    };
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: std::time::Duration::ZERO,
        agent: None,
        agents: vec![known("ink-acp", "Ink", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    let quill = |updates: &std::sync::mpsc::Receiver<Update>, wanted: &dyn Fn(&icebow_proto::AgentOffer) -> bool| {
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
    let size = icebow_proto::Cells { cols: 80, rows: 24 };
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
    settings_where(&updates, |settings| settings.options.first().is_some_and(|o| o.chosen == "large"));
    assert!(own.does(Call::Prefer { session: first.id.clone(), option: "mode".into(), value: "plan".into() }));
    let chose = sessions_when(&updates, |sessions| !sessions[0].chosen.is_empty()).remove(0);
    assert_eq!((chose.chosen[0].id.as_str(), chose.chosen[0].value.as_str()), ("mode", "plan"));
    assert!(own.send("And now?", &[], Some(&first.id), None));
    assert!(said("turn 2").ends_with("Set to: model large, mode plan."));
    sessions_when(&updates, ended);
    assert!(own.does(Call::Settings {}));
    let host_options = settings(&updates).options;
    assert_eq!(
        (host_options[1].current.as_str(), host_options[1].chosen.as_str()),
        ("ask", ""),
        "a per-session mode override must not pollute the host-wide default shown to new sessions"
    );
    assert!(own.send("A second one", &[], None, None));
    assert!(said("You said: A second one").ends_with("Set to: model large, mode ask."));
    sessions_when(&updates, |sessions| ended(sessions) && sessions[0].id != first.id);
    let chosen = vec![Chosen { id: "model".into(), value: "default".into() }];
    assert!(own.does(Call::Send(icebow_proto::Saying {
        text: "A third one".to_owned(),
        chosen,
        ..Default::default()
    })));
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
fn resuming_a_stopped_session_takes_the_model_and_effort_chosen_while_it_was_stopped() {
    let home = home("resume-takes-choices");
    let _host = common::host_with(&home, [scripted_agent(), vec!["--effort".to_owned()]].concat());
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Work slowly", &[], None, None));
    let session = until(&updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let underway = |steps: &[icebow_client::Step]| steps.iter().any(|step| step.text == "Run sleep 600");
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if *of == session && underway(steps) => Some(()),
        _ => None,
    });
    assert!(own.stop(&session));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Stopped)
    });
    assert!(own.does(Call::Prefer { session: session.clone(), option: "model".into(), value: "large".into() }));
    assert!(own.does(Call::Prefer { session: session.clone(), option: "thought_level".into(), value: "low".into() }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| {
            known.id == session
                && known.chosen.iter().any(|c| c.id == "model" && c.value == "large")
                && known.chosen.iter().any(|c| c.id == "thought_level" && c.value == "low")
        })
    });
    assert!(own.does(Call::Resume { session: session.clone() }));
    let said = until(&updates, |update| match update {
        Update::Message { session: of, text, .. } if *of == session => Some(text.clone()),
        _ => None,
    });
    assert!(said.contains("Set to: model large, mode ask, effort low."), "{said}");
}

#[test]
fn resuming_after_changing_model_and_effort_while_cancel_is_in_flight_adopts_the_new_choices() {
    let home = home("resume-slow-cancel");
    let command = [scripted_agent(), vec!["--effort".to_owned(), "--slow-cancel".to_owned()]].concat();
    let _host = common::host_with(&home, command);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Work slowly", &[], None, None));
    let session = until(&updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let underway = |steps: &[icebow_client::Step]| steps.iter().any(|step| step.text == "Run sleep 600");
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if *of == session && underway(steps) => Some(()),
        _ => None,
    });
    assert!(own.stop(&session));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Stopped)
    });
    // Change model and effort right after stopping, while `session/cancel` is still unwinding,
    // and then wait for the unwinding turn to finish before pressing Resume.
    assert!(own.does(Call::Prefer { session: session.clone(), option: "model".into(), value: "large".into() }));
    assert!(own.does(Call::Prefer { session: session.clone(), option: "thought_level".into(), value: "low".into() }));
    std::thread::sleep(Duration::from_millis(450));
    assert!(own.does(Call::Resume { session: session.clone() }));
    let said = until(&updates, |update| match update {
        Update::Message { session: of, text, .. } if *of == session => Some(text.clone()),
        _ => None,
    });
    assert!(said.contains("Set to: model large, mode ask, effort low."), "{said}");

    // Also cover pressing Resume immediately while `session/cancel` is still unwinding.
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Done)
    });
    assert!(own.send("Work slowly", &[], Some(&session), None));
    until(&updates, |update| match update {
        Update::Steps { session: of, steps }
            if *of == session && steps.iter().filter(|step| step.text == "Run sleep 600").count() >= 2 =>
        {
            Some(())
        }
        _ => None,
    });
    assert!(own.stop(&session));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.state == SessionState::Stopped)
    });
    assert!(own.does(Call::Prefer { session: session.clone(), option: "model".into(), value: "default".into() }));
    assert!(own.does(Call::Prefer {
        session: session.clone(),
        option: "thought_level".into(),
        value: "medium".into()
    }));
    assert!(own.does(Call::Resume { session: session.clone() }));
    let said = until(&updates, |update| match update {
        Update::Message { session: of, text, .. } if *of == session && text.contains("turn 4") => Some(text.clone()),
        _ => None,
    });
    assert!(said.contains("Set to: model default, mode ask, effort medium."), "{said}");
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
    let underway = |steps: &[icebow_client::Step]| steps.iter().any(|step| step.text == "Run sleep 600");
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
    let after = settings(&updates);
    assert_eq!(
        (after.options[0].current.as_str(), after.options[0].chosen.as_str()),
        ("default", ""),
        "a per-session model override must not overwrite the host-wide default"
    );
}

#[test]
fn a_session_begun_before_its_agent_was_set_up_goes_on_with_that_agent() {
    let home = home("settings-later");
    let _host = common::host(&home, 0);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(set("agent", AGENT_CUSTOM)));
    settings_where(&updates, |settings| settings.agent == AGENT_CUSTOM);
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
    wanted: impl Fn(&icebow_proto::AgentOffer) -> bool,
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
    let _host = icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
    let _host = icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let theirs = agent_when(&updates, |agent| agent.latest == "1.0.0");
    assert!(theirs.prefers_global_agents());
    assert!(theirs.agents[0].found && theirs.agents[0].global_found && theirs.agents[0].installable);
    assert_eq!(theirs.agents[0].active_source, icebow_proto::AgentSource::Global);
    assert_eq!(theirs.agents[0].active_path, "/nowhere/quill-acp");
    assert!(theirs.agents[0].version.is_empty());

    // Installing Icebow's managed copy keeps global prioritized by default.
    assert!(own.does(Call::InstallAgent { agent: "quill-acp".into() }));
    let both = agent_when(&updates, |agent| agent.version == "1.0.0" && !agent.installing);
    assert_eq!(both.agents[0].active_source, icebow_proto::AgentSource::Global);
    assert!(own.send("Look around", &[], None, None));
    let failed = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|session| session.state == SessionState::Stopped)
    });
    assert!(!failed[0].says.starts_with("Looked."), "{}", failed[0].says);

    // Switching host install priority to Icebow's copy runs the managed copy instead.
    assert!(own.does(set("prefer_global_agents", "false")));
    let managed = settings_where(&updates, |s| {
        !s.prefers_global_agents() && s.agents[0].active_source == icebow_proto::AgentSource::Managed
    });
    assert!(managed.agents[0].active_path.contains("quill-acp"));
    assert!(own.send("Look again", &[], None, None));
    let done = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "Look again");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);

    // Switching host back to prefer global, then overriding this agent to Custom path.
    assert!(own.does(set("prefer_global_agents", "true")));
    settings_where(&updates, |s| {
        s.prefers_global_agents() && s.agents[0].active_source == icebow_proto::AgentSource::Global
    });
    let custom_bin = scripted_agent()[0].clone();
    assert!(own.does(set("agent-path:quill-acp", &custom_bin)));
    assert!(own.does(set("agent-source:quill-acp", "custom")));
    let custom = settings_where(&updates, |s| {
        s.agents[0].source == icebow_proto::AgentSource::Custom
            && s.agents[0].active_source == icebow_proto::AgentSource::Custom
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
    let _host = icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
    assert!(copy("1.0.0").join(&program).is_file(), "the program is named as Icebow runs it");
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
    let _host = icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(vec!["/nowhere/agent".into()]),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: Some(Program::At(env!("CARGO_BIN_EXE_icebowd").into())),
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
        assert_eq!(ids, ["screen", "input", "uac"]);
        let (uac, open) = stand.needed.split_last().unwrap();
        assert!(open.iter().all(|permission| permission.allowed == Some(true) && !permission.askable));
        assert!(uac.askable, "only the helper for Windows' own prompts is there to ask for");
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
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("ink-acp", "Ink", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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

    assert!(own.does(Call::SwitchAgent {
        session: first.id.clone(),
        agent: "Ink".into(),
        resume: false,
        interrupt: false,
        chosen: Vec::new()
    }));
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
    assert!(own.does(Call::SwitchAgent {
        session: attached_wait.id.clone(),
        agent: "Ink".into(),
        resume: false,
        interrupt: false,
        chosen: Vec::new()
    }));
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
    assert!(own.does(Call::SwitchAgent {
        session: one_tap.id.clone(),
        agent: "Ink".into(),
        resume: true,
        interrupt: false,
        chosen: Vec::new()
    }));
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
    let size = icebow_proto::Cells { cols: 80, rows: 24 };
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
    assert!(own.does(Call::SwitchAgent {
        session: mid.clone(),
        agent: "Ink".into(),
        resume: false,
        interrupt: false,
        chosen: Vec::new()
    }));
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

#[test]
fn another_agent_and_model_taken_in_the_middle_of_a_turn_stop_it_and_go_on_with_it() {
    let home = home("interrupt-with-agent");
    let known = |id: &str, name: &str| KnownAgent {
        id: id.into(),
        name: name.into(),
        // Quill takes a while to stop, which Ink waits for.
        command: [scripted_agent(), vec!["--slow-cancel".to_owned()]].concat(),
        found: true,
        listed: None,
    };
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("ink-acp", "Ink"), known("quill-acp", "Quill")],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    until(&updates, |update| matches!(update, Update::SwitchesMidTurn(true)).then_some(()));
    connected(&updates);
    // Ink works once, so that the host knows which models it has.
    assert!(own.does(set("agent", "ink-acp")));
    assert!(own.send("Greet the harbour", &[], None, None));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.agent == "Ink" && known.state == SessionState::Done)
    });

    assert!(own.does(set("agent", "quill-acp")));
    assert!(own.send("Check the tide tables slowly", &[], None, None));
    let works = |known: &SessionSummary| {
        known.agent == "Quill" && known.state == SessionState::Running && known.says.contains("sleep 600")
    };
    let session = sessions_when(&updates, |sessions| sessions.iter().any(works)).into_iter().find(works).unwrap().id;
    let take = |interrupt: bool, model: &str| Call::SwitchAgent {
        session: session.clone(),
        agent: "ink-acp".into(),
        resume: false,
        interrupt,
        chosen: vec![Chosen { id: "model".into(), value: model.into() }],
    };
    let refused = || until(&updates, |update| matches!(update, Update::Refused(_)).then_some(()));
    assert!(own.does(take(false, "large")));
    refused();
    assert!(own.does(take(true, "no such model")));
    refused();

    assert!(own.does(take(true, "large")));
    let mut busy = Vec::new();
    let told = until(&updates, |update| match update {
        Update::Busy { session: of, text, .. } if *of == session => {
            busy.push(text.clone());
            None
        }
        Update::Message { session: from, text, .. } if *from == session => Some(text.clone()),
        _ => None,
    });
    let waited = [Some("Waiting for the previous agent to stop\u{2026}".to_owned()), None];
    assert!(busy.starts_with(&waited), "Ink did not wait for Quill to stop, or did not say so: {busy:?}");
    assert!(told.contains("Check the tide tables slowly"), "the new agent was not told the request: {told}");
    assert!(told.contains("Continue where the previous agent stopped"), "{told}");
    let done = until_within_done(&updates, &session);
    assert_eq!((done.agent.as_str(), done.turns), ("Ink", 2), "refused switches left Quill's turn alone");
    assert_eq!(done.agents, ["Quill", "Ink"]);
    assert_eq!(done.chosen, [Chosen { id: "model".into(), value: "large".into() }]);
    assert!(done.recovery.is_none());
}

/// The session `id` once it is done again, waiting for a minute at most.
fn until_within_done(updates: &std::sync::mpsc::Receiver<Update>, id: &icebow_proto::SessionId) -> SessionSummary {
    common::until_within(updates, Duration::from_secs(60), |update| match update {
        Update::Sessions(sessions) => {
            sessions.iter().find(|known| known.id == *id && known.state == SessionState::Done).cloned()
        }
        _ => None,
    })
}

#[test]
fn keep_awake_setting_persists_and_rejects_invalid_values() {
    use icebow_proto::KeepAwake;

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
fn keep_display_awake_setting_follows_keep_awake_and_rejects_invalid_values() {
    use icebow_proto::KeepAwake;

    let home = home("settings-keep-display-awake");
    let _host = host_that_knows_two(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let first = settings(&updates);
    assert_eq!(first.keep_awake, KeepAwake::WhileBusy);
    assert!(!first.keep_display_awake);
    assert!(!first.awake_now);
    assert!(!first.display_awake_now);

    assert!(own.does(set("keep_awake", "always")));
    let always = settings_where(&updates, |s| s.keep_awake == KeepAwake::Always);
    assert!(!always.keep_display_awake);
    assert_eq!(always.awake_now, common::stays_awake());
    assert!(!always.display_awake_now);

    assert!(own.does(set("keep_display_awake", "true")));
    let with_display = settings_where(&updates, |s| s.keep_display_awake);
    assert_eq!(with_display.awake_now, common::stays_awake());
    assert_eq!(with_display.display_awake_now, common::display_stays_awake());

    assert!(own.does(set("keep_awake", "off")));
    let off = settings_where(&updates, |s| s.keep_awake == KeepAwake::Off);
    assert!(off.keep_display_awake, "preference is kept even while Keep awake is Off");
    assert!(!off.awake_now);
    assert!(!off.display_awake_now);

    assert!(own.does(set("keep_awake", "always")));
    let restored = settings_where(&updates, |s| s.keep_awake == KeepAwake::Always);
    assert!(restored.keep_display_awake);
    assert_eq!(restored.awake_now, common::stays_awake());
    assert_eq!(restored.display_awake_now, common::display_stays_awake());

    assert!(own.does(set("keep_display_awake", "false")));
    let system_only = settings_where(&updates, |s| !s.keep_display_awake);
    assert_eq!(system_only.awake_now, common::stays_awake());
    assert!(!system_only.display_awake_now);

    assert!(own.does(set("keep_display_awake", "maybe")));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.contains("Keep display awake must be"), "{refused}");
}

#[test]
fn where_sessions_compact_is_left_to_the_agent_until_someone_chooses() {
    let home = home("compact-at");
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    assert_eq!(settings(&updates).compact_at, 0);
    for (value, at) in [("200000", 200_000), ("300000", 300_000), ("0", 0)] {
        assert!(own.does(set("compact_at", value)));
        settings_where(&updates, |settings| settings.compact_at == at);
    }
    assert!(own.does(set("compact_at", "5")));
    until(&updates, |update| match update {
        Update::Refused(why) if why.contains("Compaction must be") => Some(()),
        _ => None,
    });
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
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("ink-acp", "Ink", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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

    // Quill refuses, so Icebow automatically hands over to Ink and completes the turn.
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
    // Outside the host's own folder, whose sessions are Icebow's and never brought in.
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
    let mut overrides = icebowd::HostOverrides::new();
    overrides.isolate_process_proxy = true;
    overrides.no_node_download = true;
    overrides.agent_history = Some(apps.clone());
    icebowd::set_host_overrides(&home, overrides);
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
    let kept = icebow_client::ask_once(&home, Call::Kept { since_ms: 0 }).unwrap();
    let kept: Vec<icebow_proto::KeptFolder> = serde_json::from_value(kept["kept"].clone()).unwrap();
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
    let told = icebow_client::ask_once(&home, Call::Describe { session: fixed.id.clone() }).unwrap();
    let told = told["told"].as_str().unwrap_or_default().to_owned();
    assert!(told.contains("Why does the auth test flake?") && told.contains("A race in setup."), "{told}");
    let again = icebow_client::ask_once(&home, Call::Kept { since_ms: 0 }).unwrap();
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

#[test]
fn a_session_kept_in_several_files_is_brought_in_once_and_one_that_differs_is_not_lost() {
    use serde_json::json;
    let home = home("settings-history-copies");
    let apps = home.with_extension("apps");
    let web = apps.join("web");
    std::fs::create_dir_all(&web).unwrap();
    let at = web.to_string_lossy().into_owned();
    let mut overrides = icebowd::HostOverrides::new();
    overrides.isolate_process_proxy = true;
    overrides.no_node_download = true;
    overrides.agent_history = Some(apps.clone());
    icebowd::set_host_overrides(&home, overrides);
    let file = |id: &str| apps.join(format!(".claude/projects/-web/{id}.jsonl"));
    // Each ends with the same words sent twice, of which Icebow keeps the first.
    let session = |title: &str, answer: &str| {
        let person = |second: u32, text: &str| {
            json!({ "type": "user", "cwd": at, "entrypoint": "cli", "message": { "role": "user", "content": text },
                "timestamp": format!("2026-12-01T10:00:{second:02}.250Z") })
        };
        vec![
            json!({ "type": "ai-title", "aiTitle": title }),
            person(1, "Why does the auth test flake?"),
            json!({ "type": "assistant", "timestamp": "2026-12-01T10:00:09.500Z",
                "message": { "role": "assistant", "content": [{ "type": "text", "text": answer }] } }),
            person(20, "Fix it"),
            person(30, "Fix it"),
        ]
    };
    let copied = session("Flaky test", "A race in setup.");
    kept_file(&file("original"), &copied);
    kept_file(&file("copy"), &copied);
    // Said at the very same times, but not the same.
    kept_file(&file("other"), &session("Slow test", "The network is slow."));
    let _host = host_that_knows_two(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    let kept = || icebow_client::ask_once(&home, Call::Kept { since_ms: 0 }).unwrap()["kept"].clone();
    let bring = || own.does(Call::BringIn { since_ms: 0, folders: vec![at.clone()], passed: Vec::new() });
    assert!(bring());
    let brought = sessions_when(&updates, |sessions| sessions.len() == 2);
    let mut titles: Vec<&str> = brought.iter().map(|session| session.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["Flaky test", "Slow test"]);
    settings_where(&updates, |settings| settings.bringing.is_none());
    assert_eq!(kept(), json!([]), "a copy is not offered again");

    // Both files went on, each its own way, so neither is a copy any more.
    for id in ["original", "copy"] {
        let answer = format!("Fixed in the {id}.");
        let mut went_on = copied.clone();
        went_on.push(json!({ "type": "assistant", "timestamp": "2026-12-01T11:00:00.000Z",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": answer }] } }));
        kept_file(&file(id), &went_on);
    }
    let offered: Vec<icebow_proto::KeptFolder> = serde_json::from_value(kept()).unwrap();
    assert_eq!(offered.iter().map(icebow_proto::KeptFolder::sessions).sum::<u32>(), 1, "{offered:?}");
    assert!(bring());
    let brought = sessions_when(&updates, |sessions| sessions.len() == 3);
    assert_eq!(brought.iter().filter(|session| session.title == "Flaky test").count(), 2);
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
    let _host = icebowd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        // Quill is listed first but refuses auth (Probe::SignedOut); Ink is healthy.
        agents: vec![known("quill-acp", "Quill", true), known("ink-acp", "Ink", false)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
    assert_eq!(probed.agent, icebow_proto::AGENT_AUTO);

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
        icebow_client::ask_once(&home, Call::ListAgents { computer: String::new(), agent: None, refresh: false })
            .unwrap();
    assert_eq!(pinned_catalog["routing_mode"], "pinned", "{pinned_catalog}");
    assert_eq!(pinned_catalog["recommended_agent"]["id"], "ink-acp", "{pinned_catalog}");
    assert_eq!(pinned_catalog["recommended_agent"]["requires_auto"], true, "{pinned_catalog}");

    assert!(own.does(set("agent", icebow_proto::AGENT_AUTO)));
    settings_where(&updates, |s| s.agent == icebow_proto::AGENT_AUTO && s.taking.as_deref() == Some("Ink"));

    // `list_agents` exposes `active_sessions`, `routing_mode: "auto"`, and `requires_auto: false`.
    let catalog =
        icebow_client::ask_once(&home, Call::ListAgents { computer: String::new(), agent: None, refresh: false })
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
