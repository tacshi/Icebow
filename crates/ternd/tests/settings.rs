//! What a host's owner chooses for it: its name, which agent takes its Works' turns, and how
//! it is reached. Its own screen changes them; every device may read them.

mod common;

use std::time::Duration;

use common::{Person, connected, device, home, scripted_agent, until, works_when};
use tern_client::Update;
use tern_proto::{AGENT_AUTO, AGENT_CUSTOM, Call, HostSettings, WorkState, WorkSummary};
use ternd::{Config, KnownAgent};
// Only the tests of installing an agent use it, and they run on macOS and Linux.
#[cfg(unix)]
use ternd::Listing;

fn settings(updates: &std::sync::mpsc::Receiver<Update>) -> HostSettings {
    until(updates, |update| match update {
        Update::Settings(settings) => Some(settings.clone()),
        _ => None,
    })
}

fn set(key: &str, value: &str) -> Call {
    Call::Set { key: key.to_owned(), value: value.to_owned() }
}

fn ended(works: &[WorkSummary]) -> bool {
    works.first().is_some_and(|work| work.state == WorkState::Done)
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
    assert_eq!(settings(&updates).name, "The studio Mac");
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
    assert_eq!(settings(&updates).name, tern_link::machine_name().unwrap_or_default());
    // An agent that is not installed takes no turns, and one the host never heard of is no
    // choice at all.
    assert!(own.does(set("agent", "absent-acp")));
    assert_eq!(settings(&updates).taking, None);
    assert!(own.does(set("agent", "made-up")));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.contains("does not know an agent called made-up"), "{refused}");
    // A command of the owner's own is an agent like any other.
    let own_command = scripted_agent().join(" ");
    assert!(own.does(set("command", &own_command)));
    assert_eq!(settings(&updates).taking, None);
    assert!(own.does(set("agent", AGENT_CUSTOM)));
    // It goes by its program's name, without where the program is.
    assert_eq!(settings(&updates).taking.as_deref(), Some("scripted_agent"));
    // Relays are the same choice `ternd relay` makes.
    assert!(own.does(set("relays", "off")));
    assert_eq!(settings(&updates).relays, "off");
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
fn the_agent_chosen_takes_the_next_works_turns() {
    let home = home("settings-agent");
    let _host = host_that_knows_two(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    // The agent that is not installed: the stand-in takes the turn, and says nothing was done.
    assert!(own.does(set("agent", "absent-acp")));
    settings(&updates);
    assert!(own.send("Look around", &[], None, None));
    let done = works_when(&updates, ended);
    assert!(done[0].says.starts_with("Nothing was done"), "{}", done[0].says);
    // The stand-in is no agent: the Work says none took its turn, and when the turn began.
    assert!(done[0].agent.is_empty() && done[0].since_ms > 0, "{:?}", done[0]);
    // Chosen by name, the installed one takes the next Work's.
    assert!(own.does(set("agent", "quill-acp")));
    assert_eq!(settings(&updates).taking.as_deref(), Some("Quill"));
    assert!(own.send("Look again", &[], None, None));
    let done = works_when(&updates, |works| ended(works) && works[0].title == "Look again");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
    // Each Work says which agent took its latest turn.
    assert_eq!(done[0].agent, "Quill");
}

#[test]
fn a_work_hands_over_files_and_a_device_saves_them() {
    let home = home("handed");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    // A Work that hands nothing over has no files, and says so when asked.
    assert!(own.send("Look around", &[], None, None));
    let plain = works_when(&updates, ended).remove(0);
    assert_eq!(plain.handed, None);
    assert!(own.does(Call::Files { work: plain.id.clone() }));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "That Work has handed over no files.");
    // Asked to deliver, the agent puts a file where it was told to, and the Work shows it.
    assert!(own.send("Build it and deliver the build", &[], None, None));
    let built = works_when(&updates, |works| ended(works) && works[0].handed.is_some()).remove(0);
    let handed = built.handed.clone().unwrap();
    assert_eq!((handed.files, handed.name.as_str(), handed.bytes), (1, "tide tables 1.txt", 17));
    // Asked for, they come with where the host serves them, and a device saves one.
    assert!(own.does(Call::Files { work: built.id.clone() }));
    let (from, files) = until(&updates, |update| match update {
        Update::Files { work, from, files } if *work == built.id => Some((from.clone(), files.clone())),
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
    // What the Work did not hand over is not served, whatever it is called.
    assert!(tern_client::save(&from, "state.sqlite", &downloads).is_err());
    assert!(tern_client::save(&from, "../state.sqlite", &downloads).is_err());
    // Going on, it hands over another: the Work then has two.
    assert!(own.send("Now deliver the second build", &[], Some(&built.id), None));
    let two = works_when(&updates, |works| ended(works) && works[0].handed.as_ref().is_some_and(|h| h.files == 2));
    assert_eq!(two[0].handed.as_ref().unwrap().bytes, 34);
}

#[test]
fn what_an_agent_lets_its_owner_choose_is_listed_once_it_has_started_and_set_at_each_turn() {
    let home = home("options");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    // Until a Work of the agent's has started, the host has not heard what it offers.
    assert!(own.does(Call::Settings {}));
    let before = settings(&updates);
    assert!(before.options.is_empty() && before.commands.is_empty());
    assert!(own.send("What is in here?", &[], None, None));
    let first = works_when(&updates, ended).remove(0);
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
    // It is set at the start of the next turn, in a Work that goes on and in a new one.
    assert!(own.send("And now?", &[], Some(&first.id), None));
    let again = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(text.clone()),
        _ => None,
    });
    assert!(again.ends_with("Set to: model large, mode ask."), "{again}");
    works_when(&updates, ended);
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
fn a_work_chooses_among_its_agents_options_for_itself_and_the_rest_keep_what_settings_has() {
    let home = home("per-work");
    let _host = common::host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    let said = |turn: &str| {
        until(&updates, |update| match update {
            Update::Message { text, .. } if text.contains(turn) => Some(text.clone()),
            _ => None,
        })
    };
    // The agent says what it offers with its first Work. For every Work, the owner chooses a model.
    assert!(own.send("What is in here?", &[], None, None));
    let first = works_when(&updates, ended).remove(0);
    assert!(own.does(set("option:model", "large")));
    settings(&updates);
    // For this Work alone, a mode: it is the Work's own from then on, on every device.
    assert!(own.does(Call::Prefer { work: first.id.clone(), option: "mode".into(), value: "plan".into() }));
    let chose = works_when(&updates, |works| !works[0].chosen.is_empty()).remove(0);
    assert_eq!((chose.chosen[0].id.as_str(), chose.chosen[0].value.as_str()), ("mode", "plan"));
    assert!(own.send("And now?", &[], Some(&first.id), None));
    assert!(said("turn 2").ends_with("Set to: model large, mode plan."));
    works_when(&updates, ended);
    // Another Work has what Settings has, and can start with a choice of its own.
    assert!(own.send("A second one", &[], None, None));
    assert!(said("You said: A second one").ends_with("Set to: model large, mode ask."));
    works_when(&updates, |works| ended(works) && works[0].id != first.id);
    let chosen = vec![tern_proto::Chosen { id: "model".into(), value: "default".into() }];
    assert!(own.does(Call::Send {
        text: "A third one".to_owned(),
        projects: Vec::new(),
        work: None,
        about: None,
        files: Vec::new(),
        mentions: Vec::new(),
        brought: Vec::new(),
        chosen,
    }));
    let third = said("You said: A third one");
    assert!(!third.contains("Set to:"), "{third}");
    let third = works_when(&updates, |works| ended(works) && works[0].title == "A third one").remove(0);
    assert_eq!(third.chosen.len(), 1);
    // Only what the agent offers, and going back to what Settings has takes the choice away.
    let refused = |updates: &std::sync::mpsc::Receiver<Update>| {
        until(updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        })
    };
    assert!(own.does(Call::Prefer { work: first.id.clone(), option: "mode".into(), value: "reckless".into() }));
    assert_eq!(refused(&updates), "Mode cannot be set to that.");
    assert!(own.does(Call::Prefer { work: first.id.clone(), option: "mode".into(), value: String::new() }));
    works_when(&updates, |works| works.iter().any(|work| work.id == first.id && work.chosen.is_empty()));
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
        Update::Settings(settings) if settings.agents.first().is_some_and(&wanted) => Some(settings.clone()),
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
    let done = works_when(&updates, ended);
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
    // A newer version: installing again brings it. The version before stays, for a Work whose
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
            Some(settings.clone())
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
