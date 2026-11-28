//! What a host's owner chooses for it: its name, which agent takes its Works' turns, and how
//! it is reached. Its own screen changes them; every device may read them.

mod common;

use std::time::Duration;

use common::{Person, connected, device, home, scripted_agent, until, works_when};
use mayfly_client::Update;
use mayfly_proto::{AGENT_AUTO, AGENT_CUSTOM, Call, HostSettings, WorkState, WorkSummary};
use mayflyd::{Config, KnownAgent};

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
fn host_that_knows_two(home: &std::path::Path) -> mayflyd::Running {
    let quill = KnownAgent { id: "quill-acp".into(), name: "Quill".into(), command: scripted_agent(), found: true };
    let absent =
        KnownAgent { id: "absent-acp".into(), name: "Absent".into(), command: vec!["absent-acp".into()], found: false };
    mayflyd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![absent, quill],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(mayfly_link::Relays::Off),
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
    assert_eq!(first.name, mayfly_link::machine_name().unwrap_or_default());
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
    assert_eq!(settings(&updates).name, mayfly_link::machine_name().unwrap_or_default());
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
    // Relays are the same choice `mayflyd relay` makes.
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
    // Chosen by name, the installed one takes the next Work's.
    assert!(own.does(set("agent", "quill-acp")));
    assert_eq!(settings(&updates).taking.as_deref(), Some("Quill"));
    assert!(own.send("Look again", &[], None, None));
    let done = works_when(&updates, |works| ended(works) && works[0].title == "Look again");
    assert!(done[0].says.starts_with("Looked."), "{}", done[0].says);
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
    let saved = mayfly_client::save(&from, &files[0].name, &downloads).unwrap();
    assert_eq!(saved, downloads.join("tide tables 1.txt"));
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), "Built in turn 1.\n");
    // Saved again, it takes a name beside the first, and leaves nothing half written.
    let again = mayfly_client::save(&from, &files[0].name, &downloads).unwrap();
    assert_eq!(again, downloads.join("tide tables 1 (2).txt"));
    assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 2);
    // What the Work did not hand over is not served, whatever it is called.
    assert!(mayfly_client::save(&from, "state.sqlite", &downloads).is_err());
    assert!(mayfly_client::save(&from, "../state.sqlite", &downloads).is_err());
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
    assert!(settings(&updates).options.is_empty());
    assert!(own.send("What is in here?", &[], None, None));
    let first = works_when(&updates, ended).remove(0);
    assert!(own.does(Call::Settings {}));
    let offered = settings(&updates).options;
    let names: Vec<(&str, &str, &str)> =
        offered.iter().map(|option| (option.name.as_str(), option.current.as_str(), option.chosen.as_str())).collect();
    assert_eq!(names, [("Model", "default", ""), ("Mode", "ask", "")]);
    let models: Vec<&str> = offered[0].choices.iter().map(|choice| choice.name.as_str()).collect();
    assert_eq!(models, ["Default", "Large"]);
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
    let chosen = vec![mayfly_proto::Chosen { id: "model".into(), value: "default".into() }];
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
