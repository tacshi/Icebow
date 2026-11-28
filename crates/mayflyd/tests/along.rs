//! What goes along with what a person says: files they attach, from the host's own screen and
//! from a device elsewhere, and other Works they point at. The scripted agent says back what
//! it was given.

mod common;

use std::{path::Path, sync::mpsc::Receiver, time::Duration};

use common::{Person, connected, device, elsewhere, home, host_with_agent, invited, until, works_when};
use mayfly_client::Update;
use mayfly_proto::{Call, WorkId, WorkState, WorkSummary};
use mayflyd::Config;

fn done(works: &[WorkSummary]) -> bool {
    works.first().is_some_and(|work| work.state == WorkState::Done)
}

/// What the agent of the newest Work said when it finished, in full.
fn answer(updates: &Receiver<Update>) -> (WorkId, String) {
    until(updates, |update| match update {
        Update::Message { work, text } => Some((work.clone(), text.clone())),
        _ => None,
    })
}

fn refused(updates: &Receiver<Update>) -> String {
    until(updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    })
}

/// A Work's steps, read on a connection of its own.
fn steps(home: &Path, work: &WorkId, at_least: usize) -> Vec<String> {
    let (reader, updates) = device(home);
    connected(&updates);
    assert!(reader.watch(work));
    until(&updates, |update| match update {
        Update::Steps { work: of, steps } if of == work && steps.len() >= at_least => {
            Some(steps.iter().map(|step| step.text.clone()).collect())
        }
        _ => None,
    })
}

#[test]
fn a_file_attached_on_the_hosts_own_screen_reaches_the_agent_and_is_said_in_the_work() {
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
    let (work, said) = answer(&updates);
    // The agent was given the file where it may read it, and the folder where it is.
    assert!(said.contains("With tide notes.txt: High water at 04:12."), "{said}");
    assert!(said.contains("With photos: a folder"), "{said}");
    // The folders it works in are still only the Work's own: what is attached is not one.
    assert!(said.contains("with 0 more"), "{said}");
    works_when(&updates, done);
    assert_eq!(steps(&home, &work, 1)[0], "Attached tide notes.txt and photos");
    // What is not there cannot be attached, and nothing is started for it.
    let gone = desk.join("gone.txt").to_string_lossy().into_owned();
    assert!(own.send_with("Read this too", None, &[&gone], &[]));
    assert!(refused(&updates).ends_with("gone.txt is not there to attach."));
    let (_reader, fresh) = device(&home);
    assert_eq!(works_when(&fresh, |_| true).len(), 1);
}

#[test]
fn a_device_elsewhere_sends_a_file_ahead_and_attaches_it() {
    let (host_home, phone_home) = (home("along-far"), home("along-phone"));
    let _host = mayflyd::start(Config {
        home: host_home.clone(),
        pace: Duration::ZERO,
        agent: Some(common::scripted_agent()),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(mayfly_link::Relays::Off),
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
    let linked = mayfly_client::Host::Linked { home: phone_home.clone(), code: None, name: "A phone".into() };
    let sent = mayfly_client::attach(&linked, &[note, large]).unwrap();
    assert!(sent.iter().all(|path| Path::new(path).starts_with(host_home.join("attached"))), "{sent:?}");
    let on_host: Vec<&str> = sent.iter().map(String::as_str).collect();
    assert!(phone.send_with("Look at these", None, &on_host, &[]));
    let (_, said) = answer(&updates);
    assert!(said.contains("With note.txt: From the phone."), "{said}");
    assert!(said.contains("With survey.csv: 640000 bytes"), "{said}");
    // A device elsewhere names only what it sent: no other file of the host's.
    let secret = host_home.join("host.key").to_string_lossy().into_owned();
    assert!(phone.send_with("And this", None, &[&secret], &[]));
    assert_eq!(refused(&updates), "A file is sent to the host before it is attached.");
    // A folder does not cross.
    let folder = mayfly_client::attach(&linked, &[phone_home.join("files")]).unwrap_err();
    assert_eq!(folder, "files is a folder. A folder is attached only on the computer it is on.");
}

#[test]
fn another_work_pointed_at_is_told_to_the_agent_in_a_few_lines() {
    let home = home("along-point");
    let _host = host_with_agent(&home);
    let (own, updates) = device(&home);
    connected(&updates);
    assert!(own.send("Chart the tides for Whitby", &[], None, None));
    let (first, _) = answer(&updates);
    works_when(&updates, done);
    assert!(own.send_with("Do the same for Staithes", None, &[], &[&first]));
    let (second, said) = answer(&updates);
    assert_ne!(first, second);
    let told = "The person points at another piece of their work in Mayfly, which began with this request: \
                \u{201c}Chart the tides for Whitby\u{201d}";
    assert!(said.contains(told), "{said}");
    assert!(said.contains("Its agent\u{2019}s last words were:\n\n**Looked.** This is turn 1"), "{said}");
    works_when(&updates, |works| done(works) && works[0].id == second);
    assert_eq!(steps(&home, &second, 1)[0], "Pointed at \u{201c}Chart the tides for Whitby\u{201d}");
    // A Work that is not this host's cannot be pointed at.
    let unknown = WorkId("w404".into());
    assert!(own.send_with("And like that one", None, &[], &[&unknown]));
    assert_eq!(refused(&updates), "A Work that was pointed at is not on this host.");
}
