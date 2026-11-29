//! What goes along with what a person says: files they attach, from the host's own screen and
//! from a device elsewhere, and other sessions they point at. The scripted agent says back what
//! it was given.

mod common;

use std::{path::Path, sync::mpsc::Receiver, time::Duration};

use common::{Person, connected, device, elsewhere, home, host_with_agent, invited, sessions_when, until};
use tern_client::Update;
use tern_proto::{Brought, Call, SessionId, SessionState, SessionSummary};
use ternd::Config;

fn done(sessions: &[SessionSummary]) -> bool {
    sessions.first().is_some_and(|session| session.state == SessionState::Done)
}

/// What the agent of the newest session said when it finished, in full.
fn answer(updates: &Receiver<Update>) -> (SessionId, String) {
    until(updates, |update| match update {
        Update::Message { session, text } => Some((session.clone(), text.clone())),
        _ => None,
    })
}

fn refused(updates: &Receiver<Update>) -> String {
    until(updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    })
}

/// A session's steps, read on a connection of its own.
fn steps(home: &Path, session: &SessionId, at_least: usize) -> Vec<String> {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if of == session && steps.len() >= at_least => {
            Some(steps.iter().map(|step| step.text.clone()).collect())
        }
        _ => None,
    })
}

#[test]
fn a_file_attached_on_the_hosts_own_screen_reaches_the_agent_and_is_said_in_the_session() {
    let home = home("along");
    let _host = host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    let desk = home.join("desk");
    std::fs::create_dir_all(desk.join("photos")).unwrap();
    std::fs::write(desk.join("tide notes.txt"), "High water at 04:12.\n").unwrap();
    let (notes, photos) = (desk.join("tide notes.txt"), desk.join("photos"));
    let (notes, photos) = (notes.to_string_lossy().into_owned(), photos.to_string_lossy().into_owned());
    assert!(own.send_with("Read what I attached", None, &[&notes, &photos], &[]));
    let (session, said) = answer(&updates);
    // The agent was given the file where it may read it, and the folder where it is.
    assert!(said.contains("With tide notes.txt: High water at 04:12."), "{said}");
    assert!(said.contains("With photos: a folder"), "{said}");
    // The folders it works in are still only the session's own: what is attached is not one.
    assert!(said.contains("with 0 more"), "{said}");
    sessions_when(&updates, done);
    assert_eq!(steps(&home, &session, 1)[0], "Attached tide notes.txt and photos");
    // What was attached is the session's: any device that sees it is told which files, and
    // where the host serves them. The folder, attached where it is, is listed with where
    // that is, and has nothing to fetch.
    let attached = sessions_when(&updates, |sessions| sessions[0].attached.is_some()).remove(0).attached.unwrap();
    assert_eq!((attached.files, attached.name.as_str()), (2, "tide notes.txt"));
    assert!(own.does(Call::Attached { session: session.clone() }));
    let (from, listed) = until(&updates, |update| match update {
        Update::Attached { from, files, .. } => Some((from.clone(), files.clone())),
        _ => None,
    });
    assert_eq!(listed.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["tide notes.txt", "photos"]);
    assert!(listed[0].place.is_empty() && Path::new(&listed[1].place).ends_with("desk/photos"), "{listed:?}");
    let saved = tern_client::save(&from, &tern_client::asked_by(&listed[0]), &home.join("downloads")).unwrap();
    assert_eq!(saved.file_name().unwrap(), "tide notes.txt");
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "High water at 04:12.\n");
    assert!(tern_client::save(&from, &tern_client::asked_by(&listed[1]), &home.join("downloads")).is_err());
    // A picture reaches the agent as a picture too, since it says it takes them: its model
    // sees it without opening the file.
    std::fs::write(desk.join("chart.png"), b"PNG, though not a real one").unwrap();
    let chart = desk.join("chart.png").to_string_lossy().into_owned();
    assert!(own.send_with("And this chart", Some(&session), &[&chart], &[]));
    let shown = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(text.clone()),
        _ => None,
    });
    assert!(shown.contains("With chart.png: PNG, though not a real one"), "{shown}");
    assert!(shown.contains("Shown a picture: image/png, 36 letters."), "{shown}");
    assert!(!said.contains("Shown a picture"), "{said}");
    // It is answered as a picture to a device that shows it, and no file is served that
    // was not attached.
    sessions_when(&updates, |sessions| {
        done(sessions) && sessions[0].attached.as_ref().is_some_and(|all| all.files == 3)
    });
    assert!(own.does(Call::Attached { session: session.clone() }));
    let (from, listed) = until(&updates, |update| match update {
        Update::Attached { from, files, .. } if files.len() == 3 => Some((from.clone(), files.clone())),
        _ => None,
    });
    let path = |file: &tern_proto::HandedFile| {
        format!("/{}", tern_client::address(&from, file).splitn(4, '/').nth(3).unwrap())
    };
    let chart = listed.iter().find(|file| file.name == "chart.png").unwrap();
    let served = common::send("GET", &from, &path(chart), &[]);
    assert!(served.starts_with("HTTP/1.1 200") && served.contains("Content-Type: image/png"), "{served}");
    let other =
        tern_proto::HandedFile { name: "host.key".into(), bytes: 0, at: chart.at.clone(), place: String::new() };
    assert!(common::send("GET", &from, &path(&other), &[]).starts_with("HTTP/1.1 404"));
    // What is not there cannot be attached, and nothing is started for it.
    let gone = desk.join("gone.txt").to_string_lossy().into_owned();
    assert!(own.send_with("Read this too", None, &[&gone], &[]));
    assert!(refused(&updates).ends_with("gone.txt is not there to attach."));
    let (_reader, fresh) = device(&home);
    assert_eq!(sessions_when(&fresh, |_| true).len(), 1);
}

#[test]
fn a_device_elsewhere_sends_a_file_ahead_and_attaches_it() {
    let (host_home, phone_home) = (home("along-far"), home("along-phone"));
    let _host = ternd::start(Config {
        home: host_home.clone(),
        pace: Duration::ZERO,
        agent: Some(common::scripted_agent()),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let (phone, updates) = elsewhere(&phone_home, "A phone", Some(invited(&own_updates)));
    connected(&updates);
    // Two files on the phone: a note, and one large enough to cross in several parts.
    std::fs::create_dir_all(phone_home.join("files")).unwrap();
    let (note, large) = (phone_home.join("files").join("note.txt"), phone_home.join("files").join("survey.csv"));
    std::fs::write(&note, "From the phone.\n").unwrap();
    std::fs::write(&large, "tue,05:03,11:20\n".repeat(40_000)).unwrap();
    let linked = tern_client::Host::Linked { home: phone_home.clone(), code: None, name: "A phone".into() };
    let sent = tern_client::attach(&linked, &[note, large]).unwrap();
    assert!(sent.iter().all(|path| Path::new(path).starts_with(host_home.join("attached"))), "{sent:?}");
    let on_host: Vec<&str> = sent.iter().map(String::as_str).collect();
    assert!(phone.send_with("Look at these", None, &on_host, &[]));
    let (_, said) = answer(&updates);
    assert!(said.contains("With note.txt: From the phone."), "{said}");
    assert!(said.contains("With survey.csv: 640000 bytes"), "{said}");
    // What the phone attached, the host's own screen can look at: it is the session's now.
    let far_session =
        sessions_when(&own_updates, |sessions| sessions.first().is_some_and(|session| session.attached.is_some()))
            .remove(0);
    assert!(own.does(Call::Attached { session: far_session.id.clone() }));
    let (from, listed) = until(&own_updates, |update| match update {
        Update::Attached { from, files, .. } => Some((from.clone(), files.clone())),
        _ => None,
    });
    assert_eq!(listed.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["note.txt", "survey.csv"]);
    let seen = tern_client::save(&from, &tern_client::asked_by(&listed[0]), &host_home.join("downloads")).unwrap();
    assert_eq!(std::fs::read_to_string(seen).unwrap(), "From the phone.\n");
    // A device elsewhere names only what it sent: no other file of the host's.
    let secret = host_home.join("host.key").to_string_lossy().into_owned();
    assert!(phone.send_with("And this", None, &[&secret], &[]));
    assert_eq!(refused(&updates), "A file is sent to the host before it is attached.");
    // A folder does not cross.
    let folder = tern_client::attach(&linked, &[phone_home.join("files")]).unwrap_err();
    assert_eq!(folder, "files is a folder. A folder is attached only on the computer it is on.");
}

#[test]
fn another_session_pointed_at_is_told_to_the_agent_in_a_few_lines() {
    let home = home("along-point");
    let _host = host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Chart the tides for Whitby", &[], None, None));
    let (first, _) = answer(&updates);
    sessions_when(&updates, done);
    assert!(own.send_with("Do the same for Staithes", None, &[], &[&first]));
    let (second, said) = answer(&updates);
    assert_ne!(first, second);
    let told = "The person points at another piece of their work in Tern, which began with this request: \
                \u{201c}Chart the tides for Whitby\u{201d}";
    assert!(said.contains(told), "{said}");
    assert!(said.contains("Its agent\u{2019}s last words were:\n\n**Looked.** This is turn 1"), "{said}");
    sessions_when(&updates, |sessions| done(sessions) && sessions[0].id == second);
    assert_eq!(steps(&home, &second, 1)[0], "Pointed at \u{201c}Chart the tides for Whitby\u{201d}");
    // A session that is not this host's cannot be pointed at.
    let unknown = SessionId("w404".into());
    assert!(own.send_with("And like that one", None, &[], &[&unknown]));
    assert_eq!(refused(&updates), "A session that was pointed at is not on this host.");
}

#[test]
fn a_session_of_another_computer_is_carried_by_the_device_that_sees_both() {
    let (mac_home, pc_home) = (home("along-mac"), home("along-pc"));
    let (_mac, _pc) = (host_with_agent(&mac_home), host_with_agent(&pc_home));
    let (mac, mac_updates) = device(&mac_home);
    let (pc, pc_updates) = device(&pc_home);
    connected(&mac_updates);
    connected(&pc_updates);
    // A session on the PC, which the PC says a few lines of to whoever it trusts.
    assert!(pc.send("Build the Windows version", &[], None, None));
    let (built, _) = answer(&pc_updates);
    sessions_when(&pc_updates, done);
    let (title, told) = tern_client::describe(&tern_client::Host::Here(pc_home.clone()), &built).unwrap();
    assert_eq!(title, "Build the Windows version");
    assert!(told.starts_with("The person points at another piece of their work in Tern"), "{told}");
    // The device carries them to the Mac with what is said there, and names the computer.
    let brought = vec![Brought { title, on: "The studio PC".into(), text: told }];
    let (text, projects) = ("Write the release notes for that build".to_owned(), Vec::new());
    assert!(mac.does(Call::Send {
        text,
        projects,
        session: None,
        about: None,
        files: Vec::new(),
        mentions: Vec::new(),
        brought,
        chosen: Vec::new(),
    }));
    let (session, said) = answer(&mac_updates);
    assert!(said.contains("which began with this request: \u{201c}Build the Windows version\u{201d}"), "{said}");
    let there = "That work is on another of their computers, The studio PC: its folders are there, not on this one.";
    assert!(said.contains(there), "{said}");
    sessions_when(&mac_updates, done);
    assert_eq!(
        steps(&mac_home, &session, 1)[0],
        "Pointed at \u{201c}Build the Windows version\u{201d} on The studio PC"
    );
    // A session the PC does not have is not described.
    let unknown = tern_client::describe(&tern_client::Host::Here(pc_home), &SessionId("w404".into())).unwrap_err();
    assert_eq!(unknown, "A session that was pointed at is not on this host.");
}
