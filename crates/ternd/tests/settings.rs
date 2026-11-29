//! What a host's owner chooses for it: its name, which agent takes its sessions' turns, and how
//! it is reached. Its own screen changes them; every device may read them.

mod common;

use std::time::Duration;

use common::{Person, connected, device, home, scripted_agent, sessions_when, until};
use tern_client::Update;
use tern_proto::{AGENT_AUTO, AGENT_CUSTOM, Call, HostSettings, SessionState, SessionSummary};
use ternd::{Config, KnownAgent};
// Only the tests of installing an agent use it, and they run on macOS and Linux.
#[cfg(unix)]
use ternd::Listing;

fn settings(updates: &std::sync::mpsc::Receiver<Update>) -> HostSettings {
    until(updates, |update| match update {
        Update::Settings(settings) => Some((**settings).clone()),
        _ => None,
    })
}

/// The host's settings once they stand as `wanted` says: what it says unasked (what an agent
/// offers, heard when the host asks it) may come between a change and its answer.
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

/// A host that knows two agents by name: one made up and installed (the scripted agent under
/// another name), and one that is not there.
fn host_that_knows_two(home: &std::path::Path) -> ternd::Running {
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
    ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![absent, quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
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
    // Left to the host, the first agent found here takes the turns: not the first it knows.
    assert_eq!((first.agent.as_str(), first.taking.as_deref()), (AGENT_AUTO, Some("Quill")));
    assert_eq!(
        first.agents.iter().map(|agent| (agent.name.as_str(), agent.found)).collect::<Vec<_>>(),
        [("Absent", false), ("Quill", true)]
    );
    assert_eq!(first.name, tern_link::machine_name().unwrap_or_default());
    assert_eq!(first.relays, "public");
    assert!(!first.build.is_empty() && !first.system.is_empty() && first.home.contains("mf-settings"), "{first:?}");
    // Its owner names it, and the name is what a device is told from then on.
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
    // No name gives the machine's own back.
    assert!(own.does(set("name", "")));
    settings_where(&updates, |settings| settings.name == tern_link::machine_name().unwrap_or_default());
    // An agent that is not installed takes no turns, and one the host never heard of is no
    // choice at all.
    assert!(own.does(set("agent", "absent-acp")));
    settings_where(&updates, |settings| settings.taking.is_none());
    assert!(own.does(set("agent", "made-up")));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.contains("does not know an agent called made-up"), "{refused}");
    // A command of the owner's own is an agent like any other.
    let own_command = scripted_agent().join(" ");
    assert!(own.does(set("command", &own_command)));
    settings_where(&updates, |settings| settings.taking.is_none());
    assert!(own.does(set("agent", AGENT_CUSTOM)));
    // It goes by its program's name, without where the program is.
    settings_where(&updates, |settings| settings.taking.as_deref() == Some("scripted_agent"));
    // Relays are the same choice `ternd relay` makes.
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
    // The agent that is not installed: the stand-in takes the turn, and says nothing was done.
    assert!(own.does(set("agent", "absent-acp")));
    settings(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done = sessions_when(&updates, ended);
    assert!(done[0].says.starts_with("Nothing was done"), "{}", done[0].says);
    // The stand-in is no agent: the session says none took its turn, and when the turn began.
    assert!(done[0].agent.is_empty() && done[0].since_ms > 0, "{:?}", done[0]);
    // Chosen by name, the installed one takes the next session's. The host may say its settings
    // by itself first, having asked an installed agent what it offers.
    assert!(own.does(set("agent", "quill-acp")));
    settings_where(&updates, |settings| settings.taking.as_deref() == Some("Quill"));
    assert!(own.send("Look again", &[], None, None));
    let done = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "Look again");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
    // Each session says which agent took its latest turn.
    assert_eq!(done[0].agent, "Quill");
}

#[test]
fn a_session_keeps_the_agent_it_began_with_whatever_settings_say_later() {
    let home = home("settings-own-agent");
    // Two installed agents, both the scripted one under other names, and one that is not there.
    let known = |id: &str, name: &str, found: bool| KnownAgent {
        id: id.into(),
        name: name.into(),
        command: if found { scripted_agent() } else { vec![id.into()] },
        found,
        listed: None,
    };
    let _host = ternd::start(Config {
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
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    let with = |text: &str, agent: &str| {
        Call::Send(tern_proto::Saying { text: text.into(), agent: Some(agent.into()), ..Default::default() })
    };
    // Named by its name, however it is written, the other agent takes the session's turns.
    assert!(own.does(with("Look around", "wren")));
    let first = sessions_when(&updates, ended).remove(0);
    assert_eq!(first.agent, "Wren");
    // With none named, a session has what Settings has, and keeps it once Settings changes.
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
    // An agent that is not installed, or not known, is refused with what there is.
    let refused = |call: Call| {
        assert!(own.does(call));
        until(&updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        })
    };
    let absent = refused(with("Look", "Absent"));
    assert_eq!(absent, "Absent is not installed on this computer. Installed on it: Quill, Wren.");
    let unknown = refused(with("Look", "Gemini"));
    assert_eq!(unknown, "This computer has no agent called Gemini. Installed on it: Quill, Wren.");
    // A session that goes on keeps its own.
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
    // A session that hands nothing over has no files, and says so when asked.
    assert!(own.send("Look around", &[], None, None));
    let plain = sessions_when(&updates, ended).remove(0);
    assert_eq!(plain.handed, None);
    assert!(own.does(Call::Files { session: plain.id.clone() }));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "That session has handed over no files.");
    // Asked to deliver, the agent puts a file where it was told to, and the session shows it.
    assert!(own.send("Build it and deliver the build", &[], None, None));
    let built = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].handed.is_some()).remove(0);
    let handed = built.handed.clone().unwrap();
    assert_eq!((handed.files, handed.name.as_str(), handed.bytes), (1, "tide tables 1.txt", 17));
    // Asked for, they come with where the host serves them, and a device saves one.
    assert!(own.does(Call::Files { session: built.id.clone() }));
    let (from, files) = until(&updates, |update| match update {
        Update::Files { session, from, files } if *session == built.id => Some((from.clone(), files.clone())),
        _ => None,
    });
    assert_eq!(files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["tide tables 1.txt"]);
    let downloads = home.join("downloads");
    let saved = tern_client::save(&from, &files[0].name, &downloads).unwrap();
    assert_eq!(saved, downloads.join("tide tables 1.txt"));
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), "Built in turn 1.\n");
    // Saved again, it takes a name beside the first, and leaves nothing half written.
    let again = tern_client::save(&from, &files[0].name, &downloads).unwrap();
    assert_eq!(again, downloads.join("tide tables 1 (2).txt"));
    assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 2);
    // What the session did not hand over is not served, whatever it is called.
    assert!(tern_client::save(&from, "state.sqlite", &downloads).is_err());
    assert!(tern_client::save(&from, "../state.sqlite", &downloads).is_err());
    // Going on, it hands over another: the session then has two.
    assert!(own.send("Now deliver the second build", &[], Some(&built.id), None));
    let two = sessions_when(&updates, |sessions| {
        ended(sessions) && sessions[0].handed.as_ref().is_some_and(|h| h.files == 2)
    });
    assert_eq!(two[0].handed.as_ref().unwrap().bytes, 34);
}

#[test]
fn what_an_agent_lets_its_owner_choose_is_listed_once_it_has_started_and_set_at_each_turn() {
    let home = home("options");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    // Until it has asked, the host has not heard what the agent offers. Asked to show its
    // settings, it starts the agent on its own for a moment to find out, as T3 Code does, and
    // says so unasked: before any session of the agent's.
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
    // So are its own commands, each with what it does and what goes after it.
    assert!(own.does(Call::Settings {}));
    let commands = settings(&updates).commands;
    let said: Vec<(&str, &str, &str)> =
        commands.iter().map(|command| (command.name.as_str(), command.about.as_str(), command.hint.as_str())).collect();
    assert_eq!(
        said,
        [("compact", "Sum up the session so far", ""), ("review", "Review the changes", "what to review")]
    );
    // The owner chooses, by the agent's own values: only one it offers, of an option it has.
    assert!(own.does(set("option:model", "large")));
    assert_eq!(settings(&updates).options[0].chosen, "large");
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
    // It is set at the start of the next turn, in a session that goes on and in a new one.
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
    settings(&updates);
    assert!(own.send("A new one", &[], None, None));
    let new = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 1") => Some(text.clone()),
        _ => None,
    });
    assert!(new.ends_with("Set to: model large, mode plan."), "{new}");
    // Left to the agent again, it is no longer set, and stays where it is.
    assert!(own.does(set("option:model", "")));
    assert_eq!(settings(&updates).options[0].chosen, "");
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
    // The agent says what it offers with its first session. For every session, the owner chooses a model.
    assert!(own.send("What is in here?", &[], None, None));
    let first = sessions_when(&updates, ended).remove(0);
    assert!(own.does(set("option:model", "large")));
    settings(&updates);
    // For this session alone, a mode: it is the session's own from then on, on every device.
    assert!(own.does(Call::Prefer { session: first.id.clone(), option: "mode".into(), value: "plan".into() }));
    let chose = sessions_when(&updates, |sessions| !sessions[0].chosen.is_empty()).remove(0);
    assert_eq!((chose.chosen[0].id.as_str(), chose.chosen[0].value.as_str()), ("mode", "plan"));
    assert!(own.send("And now?", &[], Some(&first.id), None));
    assert!(said("turn 2").ends_with("Set to: model large, mode plan."));
    sessions_when(&updates, ended);
    // Another session has what Settings has, and can start with a choice of its own.
    assert!(own.send("A second one", &[], None, None));
    assert!(said("You said: A second one").ends_with("Set to: model large, mode ask."));
    sessions_when(&updates, |sessions| ended(sessions) && sessions[0].id != first.id);
    let chosen = vec![tern_proto::Chosen { id: "model".into(), value: "default".into() }];
    assert!(own.does(Call::Send(tern_proto::Saying { text: "A third one".to_owned(), chosen, ..Default::default() })));
    let third = said("You said: A third one");
    assert!(!third.contains("Set to:"), "{third}");
    let third = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "A third one").remove(0);
    assert_eq!(third.chosen.len(), 1);
    // Only what the agent offers, and going back to what Settings has takes the choice away.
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

/// What a registry names this kind of computer's builds.
#[cfg(unix)]
fn this_computer() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", _) => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        _ => "linux-x86_64",
    }
}

/// A registry in `shelf` that offers Quill at `version`: an archive that holds a program that
/// starts the scripted agent, and what the archive hashes to, or a wrong digest if `tampered`.
/// Gives its address.
#[cfg(unix)]
fn registry_offering(shelf: &std::path::Path, version: &str, tampered: bool) -> String {
    use sha2::Digest;
    let build = shelf.join(format!("build-{version}"));
    std::fs::create_dir_all(&build).unwrap();
    // Not made runnable here: the host does that once it has unpacked it.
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

/// The first agent the host knows, once its settings say what `wanted` looks for.
#[cfg(unix)]
fn agent_when(
    updates: &std::sync::mpsc::Receiver<Update>,
    wanted: impl Fn(&tern_proto::AgentOffer) -> bool,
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
        listed: Some(Listing { registry, id: "quill".into() }),
    };
    let _host = ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    // Not installed, and the host can install it: looking at the settings, it finds out which
    // version it would, and says so unasked.
    assert!(own.does(Call::Settings {}));
    let offered = agent_when(&updates, |agent| agent.latest == "1.0.0");
    let quill = &offered.agents[0];
    assert!(!quill.found && quill.installable && quill.version.is_empty() && quill.trouble.is_empty(), "{quill:?}");
    assert_eq!(offered.taking, None);
    // Installed, in the host's own folder, it takes the turns left to the host.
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
    // A newer version: installing again brings it. The version before stays, for a session whose
    // agent still runs from it.
    let version = |version: &str| home.join("agents").join("quill-acp").join(version);
    registry_offering(&shelf, "1.1.0", false);
    assert!(own.does(install()));
    agent_when(&updates, |agent| agent.version == "1.1.0" && !agent.installing);
    assert!(version("1.0.0").exists());
    // An archive that is not what the registry names is not installed, and the host says why.
    registry_offering(&shelf, "1.2.0", true);
    assert!(own.does(install()));
    let refused = agent_when(&updates, |agent| !agent.trouble.is_empty());
    let quill = &refused.agents[0];
    assert!(quill.trouble.contains("not the Quill"), "{}", quill.trouble);
    assert!(quill.version == "1.1.0" && quill.found && !quill.installing, "{quill:?}");
    // Updating every agent finds the newer one and brings it, saying it is busy meanwhile;
    // the version two before is gone then.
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
    // With nothing newer, it looks and changes nothing.
    assert!(own.does(Call::UpdateAgents {}));
    until(&updates, |update| matches!(update, Update::Settings(settings) if !settings.updating).then_some(()));
    assert!(own.does(Call::Settings {}));
    assert_eq!(settings(&updates).agents[0].version, "1.3.0");
    // An agent the host does not install is refused, as is one it never heard of.
    assert!(own.does(Call::InstallAgent { agent: "made-up".into() }));
    let why = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(why.contains("does not know an agent called made-up"), "{why}");
}

#[cfg(unix)]
#[test]
fn the_hosts_own_copy_is_used_before_one_the_person_installed() {
    let home = home("settings-copy-first");
    let shelf = home.with_extension("registry");
    let _ = std::fs::remove_dir_all(&shelf);
    std::fs::create_dir_all(&shelf).unwrap();
    let registry = registry_offering(&shelf, "1.0.0", false);
    // The person's own, found on their path: here one that cannot start, so what it takes on fails.
    let quill = KnownAgent {
        id: "quill-acp".into(),
        name: "Quill".into(),
        command: vec!["/nowhere/quill-acp".into()],
        found: true,
        listed: Some(Listing { registry, id: "quill".into() }),
    };
    let _host = ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    // Theirs is used while the host has none, and the host still offers a copy of its own.
    assert!(own.does(Call::Settings {}));
    let theirs = agent_when(&updates, |agent| agent.latest == "1.0.0");
    assert!(theirs.agents[0].found && theirs.agents[0].installable && theirs.agents[0].version.is_empty());
    assert!(own.send("Look around", &[], None, None));
    let failed = sessions_when(&updates, |sessions| {
        sessions.first().is_some_and(|session| session.state == SessionState::Stopped)
    });
    assert!(!failed[0].says.starts_with("Looked."), "{}", failed[0].says);
    // Once it has one, the copy is used first, and kept up to date.
    assert!(own.does(Call::InstallAgent { agent: "quill-acp".into() }));
    agent_when(&updates, |agent| agent.version == "1.0.0" && !agent.installing);
    assert!(own.send("Look again", &[], None, None));
    let done = sessions_when(&updates, |sessions| ended(sessions) && sessions[0].title == "Look again");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
}

#[test]
fn an_agent_that_cannot_be_asked_what_it_offers_says_why() {
    let home = home("settings-unheard");
    let _host = ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(vec!["/nowhere/agent".into()]),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.does(Call::Settings {}));
    let unheard = settings_where(&updates, |settings| !settings.unheard.is_empty());
    assert!(!unheard.asking && unheard.options.is_empty(), "{unheard:?}");
    assert!(unheard.unheard.contains("could not be started"), "{}", unheard.unheard);
}

/// What the host's system allows its agents, as a program the host starts finds it: the host
/// asks its own program, as an agent's would, and it says.
#[test]
fn a_host_says_what_its_system_allows_its_agents_as_a_program_it_starts_finds_it() {
    let home = home("permissions");
    let _host = ternd::start(Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: Some(vec![env!("CARGO_BIN_EXE_ternd").to_owned(), "tool".to_owned()]),
        link: false,
        relays: Some(tern_link::Relays::Off),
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
        // Each is asked for on this screen, and the system lists the host by its program. Not
        // asked for here: that would open System Settings.
        assert_eq!(ids, ["accessibility", "screen", "files"]);
        assert!(!stand.program.is_empty() && stand.needed.iter().all(|permission| permission.askable), "{stand:?}");
        return;
    }
    if cfg!(windows) {
        // Windows asks nothing for either, so there is nothing to ask for.
        assert_eq!(ids, ["screen", "input"]);
        assert!(stand.needed.iter().all(|permission| permission.allowed == Some(true) && !permission.askable));
    } else {
        assert!(ids.is_empty());
    }
    assert!(own.does(Call::Allow { permission: "screen".into() }));
    until(&updates, |update| matches!(update, Update::Refused(_)).then_some(()));
}
