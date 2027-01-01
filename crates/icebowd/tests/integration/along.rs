use crate::common;

use std::{path::Path, sync::mpsc::Receiver};

use common::{Person, connected, device, home, host_with_agent, sessions_when, until};
use icebow_client::{By, Update};
use icebow_proto::{Brought, Call, SessionId, SessionState, SessionSummary};

fn done(sessions: &[SessionSummary]) -> bool {
    sessions.first().is_some_and(|session| session.state == SessionState::Done)
}

fn answer(updates: &Receiver<Update>) -> (SessionId, String) {
    until(updates, |update| match update {
        Update::Message { session, text, .. } => Some((session.clone(), text.clone())),
        _ => None,
    })
}

fn refused(updates: &Receiver<Update>) -> String {
    until(updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    })
}

/// Whether the conversation of `session` keeps a list of the sessions pointed at beside what was
/// said, as it did before the words named them.
fn lists_mentions(home: &Path, session: &SessionId) -> bool {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if of == session && !steps.is_empty() => {
            Some(steps.iter().any(|step| step.by == By::Mentions))
        }
        _ => None,
    })
}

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

/// The names of what each message after the first sent, as the conversation keeps them.
fn sent_later(home: &Path, session: &SessionId) -> Vec<Vec<String>> {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(session));
    let later = |steps: &[icebow_client::Step]| -> Vec<Vec<String>> {
        let said = steps.iter().filter(|step| step.by == By::Person);
        said.map(|step| step.files.iter().map(|file| file.name.clone()).collect()).collect()
    };
    until(&updates, |update| match update {
        Update::Steps { session: of, steps } if of == session && !later(steps).is_empty() => Some(later(steps)),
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
    assert!(said.contains("With tide notes.txt: High water at 04:12."), "{said}");
    assert!(said.contains("With photos: a folder"), "{said}");
    assert!(said.contains("with 0 more"), "{said}");
    sessions_when(&updates, done);
    assert_eq!(steps(&home, &session, 1)[0], "Attached tide notes.txt and photos");
    let attached = sessions_when(&updates, |sessions| sessions[0].attached.is_some()).remove(0).attached.unwrap();
    assert_eq!(attached.files, 2);
    assert!(own.does(Call::Attached { session: session.clone() }));
    let (from, listed) = until(&updates, |update| match update {
        Update::Attached { from, files, .. } => Some((from.clone(), files.clone())),
        _ => None,
    });
    assert_eq!(listed.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["tide notes.txt", "photos"]);
    assert!(listed[0].place.is_empty() && Path::new(&listed[1].place).ends_with("desk/photos"), "{listed:?}");
    let saved = icebow_client::save(&from, &icebow_client::asked_by(&listed[0]), &home.join("downloads")).unwrap();
    assert_eq!(saved.file_name().unwrap(), "tide notes.txt");
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "High water at 04:12.\n");
    assert!(icebow_client::save(&from, &icebow_client::asked_by(&listed[1]), &home.join("downloads")).is_err());
    std::fs::write(desk.join("chart.png"), b"PNG, though not a real one").unwrap();
    std::fs::create_dir_all(desk.join("maps")).unwrap();
    let (chart, maps) = (desk.join("chart.png"), desk.join("maps"));
    let (chart, maps) = (chart.to_string_lossy().into_owned(), maps.to_string_lossy().into_owned());
    assert!(own.send_with("And this chart", Some(&session), &[&chart, &maps], &[]));
    let shown = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(text.clone()),
        _ => None,
    });
    assert!(shown.contains("With chart.png: PNG, though not a real one"), "{shown}");
    assert!(shown.contains("With maps: a folder"), "{shown}");
    assert!(shown.contains("Shown a picture: image/png, 36 letters."), "{shown}");
    assert!(!said.contains("Shown a picture"), "{said}");
    sessions_when(&updates, |sessions| {
        done(sessions) && sessions[0].attached.as_ref().is_some_and(|all| all.files == 4)
    });
    assert_eq!(sent_later(&home, &session), [["chart.png", "maps"]], "a folder stays with its own message");
    assert!(own.does(Call::Attached { session: session.clone() }));
    let (from, listed) = until(&updates, |update| match update {
        Update::Attached { from, files, .. } if files.len() == 4 => Some((from.clone(), files.clone())),
        _ => None,
    });
    let path = |file: &icebow_proto::HandedFile| {
        format!("/{}", icebow_client::address(&from, file).splitn(4, '/').nth(3).unwrap())
    };
    let chart = listed.iter().find(|file| file.name == "chart.png").unwrap();
    let served = common::send("GET", &from, &path(chart), &[]);
    assert!(served.starts_with("HTTP/1.1 200") && served.contains("Content-Type: image/png"), "{served}");
    let other =
        icebow_proto::HandedFile { name: "host.key".into(), bytes: 0, at: chart.at.clone(), place: String::new() };
    assert!(common::send("GET", &from, &path(&other), &[]).starts_with("HTTP/1.1 404"));
    let gone = desk.join("gone.txt").to_string_lossy().into_owned();
    assert!(own.send_with("Read this too", None, &[&gone], &[]));
    assert!(refused(&updates).ends_with("gone.txt is not there to attach."));
    let (_reader, fresh) = device(&home);
    assert_eq!(sessions_when(&fresh, |_| true).len(), 1);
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
    assert!(own.send_with(&format!("Do the same for Staithes as {}", first.0), None, &[], &[&first]));
    let (second, said) = answer(&updates);
    assert_ne!(first, second);
    let told = format!(
        "The person points at another piece of their work in Icebow, {}, which began with this request: \
         \u{201c}Chart the tides for Whitby\u{201d}",
        first.0
    );
    assert!(said.contains(&told), "{said}");
    assert!(said.contains("Its agent\u{2019}s last words were:\n\n**Looked.** This is turn 1"), "{said}");
    sessions_when(&updates, |sessions| done(sessions) && sessions[0].id == second);
    assert!(!lists_mentions(&home, &second));
    let unknown = SessionId("w-404404".into());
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
    assert!(pc.send("Build the Windows version", &[], None, None));
    let (built, _) = answer(&pc_updates);
    sessions_when(&pc_updates, done);
    let (title, told) = icebow_client::describe(&icebow_client::Host::Here(pc_home.clone()), &built).unwrap();
    assert_eq!(title, "Build the Windows version");
    assert!(told.starts_with("The person points at another piece of their work in Icebow"), "{told}");
    let brought = vec![Brought { title, on: "The studio PC".into(), text: told }];
    let text = "Write the release notes for that build".to_owned();
    assert!(mac.does(Call::Send(icebow_proto::Saying { text, brought, ..Default::default() })));
    let (session, said) = answer(&mac_updates);
    assert!(said.contains("which began with this request: \u{201c}Build the Windows version\u{201d}"), "{said}");
    let there = "That work is on another of their computers, The studio PC: its folders are there, not on this one.";
    assert!(said.contains(there), "{said}");
    sessions_when(&mac_updates, done);
    assert!(!lists_mentions(&mac_home, &session));
    let unknown =
        icebow_client::describe(&icebow_client::Host::Here(pc_home), &SessionId("w-404404".into())).unwrap_err();
    assert_eq!(unknown, "A session that was pointed at is not on this host.");
}

#[test]
fn browsing_and_attaching_host_files_reaches_the_agent_without_uploading() {
    let home = home("along-host-files");
    let _host = host_with_agent(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    let desk = home.join("desk");
    std::fs::create_dir_all(desk.join("exports")).unwrap();
    std::fs::write(desk.join("notes.txt"), "Host-side file content.\n").unwrap();

    // Browse quick places first.
    assert!(client.does(Call::BrowseFiles {
        path: None,
        session: None,
        show_hidden: false,
        sort: icebow_proto::BrowseSort::Recent,
    }));
    let places = until(&updates, |update| match update {
        Update::BrowsedFiles(listing) => Some(listing.clone()),
        _ => None,
    });
    assert!(places.at.is_none());

    // Browse the created directory.
    let desk_path = desk.to_string_lossy().into_owned();
    assert!(client.does(Call::BrowseFiles {
        path: Some(desk_path),
        session: None,
        show_hidden: false,
        sort: icebow_proto::BrowseSort::Name,
    }));
    let listing = until(&updates, |update| match update {
        Update::BrowsedFiles(listing) if listing.at.is_some() => Some(listing.clone()),
        _ => None,
    });
    let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["exports", "notes.txt"]);

    // Send using `host_files` directly (no `files.put` upload).
    let host_files: Vec<String> = listing.entries.iter().map(|e| e.path.clone()).collect();
    assert!(client.does(Call::Send(icebow_proto::Saying {
        text: "Check host files".into(),
        host_files,
        ..Default::default()
    })));
    let (session, said) = answer(&updates);
    assert!(said.contains("With notes.txt: Host-side file content."), "{said}");
    assert!(said.contains("With exports: a folder"), "{said}");
    sessions_when(&updates, done);
    assert_eq!(steps(&home, &session, 1)[0], "Attached exports and notes.txt");
}

#[test]
fn browsing_with_a_session_serves_pictures_for_preview_before_attach() {
    let home = home("along-host-preview");
    let _host = host_with_agent(&home);
    let (client, updates) = device(&home);
    connected(&updates);

    // A session to serve the previews under, as the composer picker has when it opens.
    assert!(client.does(Call::Send(icebow_proto::Saying { text: "hi".into(), ..Default::default() })));
    let (session, _said) = answer(&updates);
    sessions_when(&updates, done);

    let desk = home.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    std::fs::write(desk.join("notes.txt"), "notes\n").unwrap();
    let chart = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
    std::fs::write(desk.join("chart.png"), chart).unwrap();

    assert!(client.does(Call::BrowseFiles {
        path: Some(desk.to_string_lossy().into_owned()),
        session: Some(session.clone()),
        show_hidden: false,
        sort: icebow_proto::BrowseSort::Name,
    }));
    let listing = until(&updates, |update| match update {
        Update::BrowsedFiles(listing)
            if listing.at.is_some()
                && listing.entries.iter().any(|e| e.name == "chart.png" && !e.preview.is_empty()) =>
        {
            Some(listing.clone())
        }
        _ => None,
    });
    let chart_entry = listing.entries.iter().find(|e| e.name == "chart.png").unwrap();
    assert!(chart_entry.preview.starts_with("linked/"), "{}", chart_entry.preview);
    assert!(!listing.from.is_empty());
    assert_eq!(listing.session, Some(session), "a listing names the session it was asked for");
    let notes = listing.entries.iter().find(|e| e.name == "notes.txt").unwrap();
    assert!(notes.preview.is_empty());

    // The key under the listing's door base serves the picture itself, before any attach.
    let url = icebow_client::file_url(&listing.from, &chart_entry.preview).expect("preview URL");
    assert_eq!(icebow_client::fetch_bytes(&url, 1024).unwrap(), chart);
}
