//! A second device, over the link: it pairs with a code made on the host's own screen, and
//! from then on is a device like the host's own. Both ends are in this process, on loopback.

mod common;

use std::{path::Path, sync::mpsc::Receiver};

use common::{Person, connected, device, elsewhere, home, invited, link_when, sessions_when, until};
use tern_client::{Link, Update};
use tern_proto::{Call, Device, SessionState};
use ternd::{Config, Running};

/// A host that answers other devices.
fn linked_host(home: &Path) -> Running {
    let config = Config {
        home: home.to_path_buf(),
        pace: std::time::Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(tern_link::Relays::Off),
    };
    ternd::start(config).unwrap()
}

fn devices_when(updates: &Receiver<Update>, done: impl Fn(&[Device]) -> bool) -> Vec<Device> {
    until(updates, |update| match update {
        Update::Devices(devices) if done(devices) => Some(devices.clone()),
        _ => None,
    })
}

#[test]
fn a_device_pairs_with_a_code_and_is_a_device_like_the_hosts_own() {
    let (host_home, phone_home) = (home("link"), home("link-phone"));
    let _host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    // A device that has never paired says so, and keeps saying so.
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Unpaired);
    // The host's own screen makes a code. Given it, the phone is taken and connects.
    assert!(own.does(Call::Invite {}));
    let code = invited(&own_updates);
    assert!(code.starts_with("tern1:"), "{code}");
    phone.pair(&code);
    link_when(&phone_updates, Link::Connected);
    let trusted = devices_when(&own_updates, |devices| devices.iter().any(|device| device.here));
    assert_eq!((trusted.len(), trusted[0].name.as_str()), (1, "Ada's phone"));
    // What it says starts a session on the host, and both devices see it through to its end.
    assert!(phone.send("Look around", &[], None, None));
    let ended =
        |sessions: &[tern_proto::SessionSummary]| sessions.iter().any(|session| session.state == SessionState::Done);
    assert_eq!(sessions_when(&phone_updates, ended)[0].title, "Look around");
    assert_eq!(sessions_when(&own_updates, ended)[0].title, "Look around");
    // It sees which devices there are, and may not add or remove any.
    assert!(phone.does(Call::Invite {}));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "Devices are added and removed on the host's own screen.");
    // It reads what the host's system allows its agents, and asks the system for nothing there:
    // that is answered at the host's own screen.
    assert!(phone.does(Call::Permissions {}));
    until(&phone_updates, |update| matches!(update, Update::Permissions(_)).then_some(()));
    assert!(phone.does(Call::Allow { permission: "screen".into() }));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "What the system allows is asked for on the host's own screen.");

    // The code was spent: another device that brings it is turned away, and told why.
    let (tablet, tablet_updates) = elsewhere(&home("link-tablet"), "A tablet", Some(code));
    let turned_away = until(&tablet_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(turned_away, "That computer is not showing a code now. Make a new one there.");
    link_when(&tablet_updates, Link::Unpaired);
    drop(tablet);

    // The phone comes back without a code: the host knows it, and it knows the host.
    drop(phone);
    devices_when(&own_updates, |devices| devices.iter().all(|device| !device.here));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Connected);
    assert_eq!(sessions_when(&phone_updates, |sessions| !sessions.is_empty())[0].title, "Look around");
    // The host's own screen names it, since a phone can say only what kind of phone it is.
    // The name is the host's to keep: the device coming back does not undo it, an empty one
    // gives the device's own back, and the device itself may not give one.
    let id = trusted[0].id.clone();
    let named = |name: &'static str| move |devices: &[Device]| devices.iter().any(|device| device.name == name);
    assert!(own.does(Call::NameDevice { device: id.clone(), name: "  Ada's iPhone ".into() }));
    devices_when(&own_updates, named("Ada's iPhone"));
    drop(phone);
    devices_when(&own_updates, |devices| devices.iter().all(|device| !device.here));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Connected);
    assert_eq!(devices_when(&own_updates, |devices| devices.iter().any(|device| device.here))[0].name, "Ada's iPhone");
    assert!(phone.does(Call::NameDevice { device: id.clone(), name: "Mine".into() }));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "Devices are added and removed on the host's own screen.");
    assert!(own.does(Call::NameDevice { device: id.clone(), name: String::new() }));
    devices_when(&own_updates, named("Ada's phone"));
    // Removed on the host's own screen, it is disconnected and must pair again.
    assert!(own.does(Call::RemoveDevice { device: id }));
    devices_when(&own_updates, |devices| devices.is_empty());
    link_when(&phone_updates, Link::Unpaired);
    drop(phone);
}

#[test]
fn a_device_on_the_hosts_network_pairs_by_its_eight_digits() {
    let (host_home, phone_home) = (home("link-digits"), home("link-digits-phone"));
    let _host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let (digits, _) = common::offered(&own_updates);
    assert!(digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_digit()), "{digits}");
    // Digits that are not the host's are said to be wrong, with the tries left at the code,
    // and the phone has no host.
    let wrong = format!("{:08}", (digits.parse::<u32>().unwrap() + 1) % 100_000_000);
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(wrong));
    let refused = common::until_within(&phone_updates, common::PAIRING, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "That is not the code the computer shows. 2 tries left.");
    link_when(&phone_updates, Link::Unpaired);
    // The right ones, as a person reads them off the screen, pair it.
    phone.pair(&format!("{} {}", &digits[..4], &digits[4..]));
    common::until_within(&phone_updates, common::PAIRING, |update| {
        matches!(update, Update::Link(Link::Connected)).then_some(())
    });
    let trusted = devices_when(&own_updates, |devices| devices.iter().any(|device| device.here));
    assert_eq!((trusted.len(), trusted[0].name.as_str()), (1, "Ada's phone"));
    // It kept where the host is, and comes back with no code.
    drop(phone);
    devices_when(&own_updates, |devices| devices.iter().all(|device| !device.here));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Connected);
    drop(phone);
    // The digits were used: a host showing no code is not found by them.
    let (tablet, tablet_updates) = elsewhere(&home("link-digits-tablet"), "A tablet", Some(digits));
    let turned_away = common::until_within(&tablet_updates, common::PAIRING, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    let gone = ["No computer on this network is showing a pairing code.", "That is not the code"];
    assert!(gone.iter().any(|said| turned_away.starts_with(said)), "{turned_away}");
    drop(tablet);
}

#[test]
fn text_that_is_no_pairing_code_is_said_not_to_be_one() {
    let (phone, updates) = elsewhere(&home("link-nocode"), "A phone", Some("https://example.com".into()));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "That is not a pairing code. A code is 8 digits.");
    link_when(&updates, Link::Unpaired);
    drop(phone);
}

#[test]
fn a_code_whose_host_does_not_answer_is_said_to_be_that() {
    let (host_home, phone_home) = (home("silent"), home("silent-phone"));
    // A code from a host that has since stopped: its key is real, and nothing answers.
    let host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let code = invited(&own_updates);
    drop(own);
    drop(host);
    // The device is told what became of the code, and is left as it was: with no host, not
    // with one that is out of reach.
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(code));
    let patient = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let said = loop {
        assert!(std::time::Instant::now() < patient, "nothing was said of the code");
        match phone_updates.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(Update::Refused(why)) => break why,
            Ok(Update::Link(Link::Unreachable | Link::Connected)) => panic!("the device took the host as its own"),
            _ => {}
        }
    };
    assert!(said.starts_with("The computer that made that code did not answer from here."), "{said}");
    link_when(&phone_updates, Link::Unpaired);
    drop(phone);
}

/// One request sent to `port` on this machine's loopback as if to `host`, and all that came back.
fn get(port: u16, host: &str, path: &str) -> String {
    use std::io::{Read, Write};
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return String::new() };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let _ = stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes());
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply
}

/// A port on this machine's loopback that nothing listens on.
fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

#[test]
fn a_device_reaches_a_result_through_the_link_and_nothing_else_on_the_host() {
    let (host_home, phone_home) = (home("tunnel"), home("tunnel-phone"));
    let config = Config {
        home: host_home.clone(),
        pace: std::time::Duration::ZERO,
        agent: Some(common::scripted_agent()),
        agents: Vec::new(),
        editors: vec![common::editor(&host_home)],
        tool: None,
        link: true,
        relays: Some(tern_link::Relays::Off),
    };
    let _host = ternd::start(config).unwrap();
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    // A repository in which the agent changes files: the session has Changes, served by the host.
    let repo = host_home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    };
    git(&["init", "--quiet"]);
    std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
    git(&["add", "--all"]);
    git(&["commit", "--quiet", "-m", "first"]);
    own.add_project(repo.to_str().unwrap());
    let project = until(&own_updates, |update| match update {
        Update::Projects(projects) => projects.first().cloned(),
        _ => None,
    });
    own.send("Please note it", std::slice::from_ref(&project.id), None, None);
    let changed = sessions_when(&own_updates, |sessions| sessions.iter().any(|session| session.changes.is_some()));
    let session = changed[0].id.clone();

    // The phone pairs, and asks where the Changes are, as the host's own screen would.
    assert!(own.does(Call::Invite {}));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(invited(&own_updates)));
    link_when(&phone_updates, Link::Connected);
    phone.open_changes(&session);
    let (address, openers, opener) = until(&phone_updates, |update| match update {
        Update::Opened { url, openers, opener, .. } => Some((url.clone(), openers.clone(), opener.clone())),
        _ => None,
    });
    // What the host opens, it opens on its own screen, where nobody at the phone is looking.
    // So the phone is offered none of it: not with the address, not on the page, and not if it
    // asks all the same.
    assert!(openers.is_empty() && opener.is_none(), "{openers:?} {opener:?}");
    let entered = common::enter(&address);
    let turns = common::json(&common::send("GET", &address, "/api/turns", &entered.asking()));
    assert_eq!(turns["turns"][0]["projects"][0]["files"][0]["path"], "notes.txt");
    assert_eq!(turns["editor"], serde_json::Value::Null);
    let open = "/api/do/open?turn=1&at=0&path=tides.csv";
    assert!(common::send("POST", &address, open, &entered.asking()).starts_with("HTTP/1.1 404"));
    assert!(phone.does(Call::OpenIn { session: session.clone(), opener: "quill".into() }));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "This host cannot open things there.");
    assert!(!host_home.join("opened.txt").exists());
    // The host's own screen is offered them for the same session, on a page of its own.
    own.open_changes(&session);
    let (own_address, offered) = until(&own_updates, |update| match update {
        Update::Opened { url, openers, .. } => Some((url.clone(), openers.clone())),
        _ => None,
    });
    assert_eq!(offered.iter().map(|opener| opener.id.as_str()).collect::<Vec<_>>(), ["browser", "quill"]);
    let own_entered = common::enter(&own_address);
    let own_turns = common::json(&common::send("GET", &own_address, "/api/turns", &own_entered.asking()));
    assert_eq!(own_turns["editor"]["name"], "Quill");
    let host = address.strip_prefix("http://").unwrap().split('/').next().unwrap().to_owned();
    let door: u16 = host.rsplit(':').next().unwrap().parse().unwrap();
    let key = format!("/open/{}", address.split_once("/open/").unwrap().1);

    // A port of the device's own, made to lead to the result's port on the host: what a web
    // view on a phone is pointed at. The page answers through it as it does on the host.
    let Ok(line) = tern_link::dial(&phone_home) else { panic!("the paired phone could not dial") };
    let here = free_port();
    assert!((line.tunnel)(here, door));
    let opened = get(here, &host, &key);
    assert!(opened.starts_with("HTTP/1.1 303"), "{opened}");
    assert!(opened.contains("Set-Cookie: tern-"), "{opened}");
    // Only a result's port can be reached: the host's other ports are not open to a device.
    let other = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let elsewhere_here = free_port();
    assert!((line.tunnel)(elsewhere_here, other.local_addr().unwrap().port()));
    assert_eq!(get(elsewhere_here, &host, "/"), "");
    (line.hang_up)();
    drop(phone);
}

#[test]
fn the_hosts_own_screen_chooses_its_relays() {
    let host_home = home("relays");
    let _host = linked_host(&host_home);
    let (own, updates) = device(&host_home);
    connected(&updates);
    // A relay of one's own, by its address: kept for the host's next start.
    assert!(own.does(Call::SetRelays { relays: "https://relay.example.com".into() }));
    let kept = until(&updates, |update| match update {
        Update::Relays(kept) => Some(kept.clone()),
        _ => None,
    });
    assert_eq!(kept, "https://relay.example.com");
    // What is neither a relay's address nor `public` nor `off` is refused, and says what is.
    assert!(own.does(Call::SetRelays { relays: "somewhere".into() }));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "`somewhere` is not `public`, `off` or a relay's address (https://…)");
}

#[test]
fn a_host_that_restarts_is_where_a_paired_device_left_it() {
    let (host_home, phone_home) = (home("again"), home("again-phone"));
    let host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(invited(&own_updates)));
    link_when(&phone_updates, Link::Connected);
    let port = std::fs::read_to_string(host_home.join("host.port")).unwrap();
    // The host stops and starts again: it takes the same port, and the device, which only
    // knows where the host was, finds it there with no new code.
    drop(own);
    drop(host);
    until(&phone_updates, |update| matches!(update, Update::Link(Link::Lost(_) | Link::Unreachable)).then_some(()));
    let _host = linked_host(&host_home);
    // It gives a host that does not answer a while before it tries again.
    let patient = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        assert!(std::time::Instant::now() < patient, "the device never found the host again");
        if let Ok(Update::Link(Link::Connected)) = phone_updates.recv_timeout(std::time::Duration::from_secs(1)) {
            break;
        }
    }
    assert_eq!(std::fs::read_to_string(host_home.join("host.port")).unwrap(), port);
    drop(phone);
}

/// A device paired when the host was somewhere else as well (a stale address beside one that
/// still leads there) is told where the host is now once it connects, and keeps that: the
/// next time, it dials only where the host is.
#[test]
fn a_paired_device_keeps_where_its_host_is_now() {
    let (host_home, phone_home) = (home("moved"), home("moved-phone"));
    let _host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(invited(&own_updates)));
    link_when(&phone_updates, Link::Connected);
    let now = tern_link::reach_of(&phone_home);
    assert!(!now.is_empty());
    drop(phone);
    // As if it paired before: the host's loopback, which still leads there, and an address that
    // leads nowhere.
    let loopback = now.iter().find(|place| place.starts_with("127.0.0.1:")).unwrap().clone();
    let host = tern_link::host_of(&phone_home).unwrap();
    tern_link::pair_with(&phone_home, &host, &[loopback, "192.0.2.1:9".to_owned()], "The studio").unwrap();
    let (_phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Connected);
    common::eventually(|| (tern_link::reach_of(&phone_home) == now).then_some(()));
}

#[test]
fn a_phone_far_away_pairs_through_a_relay_of_ones_own() {
    // The relay a person would run on a server of theirs, here on this machine: nothing else
    // anywhere is talked to.
    let plain = tern_relay::Listens::Plain(([127, 0, 0, 1], 0).into());
    let relay = tern_relay::start(tern_relay::Relay { home: home("own-relay"), listens: plain }).unwrap();
    let own = tern_link::Relays::named(relay.address()).unwrap();
    // The host's code passes the relay on as the relay gave it, token and all: the phone has
    // to be served by it too.
    assert_eq!(common::a_far_phone_pairs_and_works("own-relayed", own), relay.address());
}

/// The daemon as a person runs it, in a process of its own. It is ended when this goes.
#[cfg(unix)]
struct Daemon(std::process::Child);

#[cfg(unix)]
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Asked by a signal, which Windows has no way to send to a program with no window.
#[cfg(unix)]
#[test]
fn a_host_asked_to_stop_tells_its_devices_and_ends_well() {
    let (host_home, phone_home) = (home("stopped"), home("stopped-phone"));
    let serving = std::process::Command::new(env!("CARGO_BIN_EXE_ternd"))
        .arg("serve")
        .env("TERN_HOME", &host_home)
        .env("TERN_RELAY", "off")
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut daemon = Daemon(serving);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(invited(&own_updates)));
    link_when(&phone_updates, Link::Connected);
    // Asked to end, the way a service manager or a person at a terminal asks: the phone hears
    // that the host went, long before the silence would have said so, and the daemon ends well.
    let asked = std::process::Command::new("kill").args(["-TERM", &daemon.0.id().to_string()]).status().unwrap();
    assert!(asked.success());
    until(&phone_updates, |update| matches!(update, Update::Link(Link::Lost(_) | Link::Unreachable)).then_some(()));
    let until_then = std::time::Instant::now() + common::SOON;
    let ended = loop {
        if let Some(ended) = daemon.0.try_wait().unwrap() {
            break ended;
        }
        assert!(std::time::Instant::now() < until_then, "the daemon never ended");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert!(ended.success(), "{ended}");
    drop((own, phone));
}

#[test]
fn a_device_elsewhere_finds_a_folder_of_the_hosts_and_adds_it_as_a_project() {
    let (host_home, phone_home) = (home("link-folders"), home("link-folders-phone"));
    let _host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(invited(&own_updates)));
    link_when(&phone_updates, Link::Connected);
    let listing = |path: Option<&std::path::Path>| {
        assert!(phone.does(Call::Folders { path: path.map(|path| path.to_string_lossy().into_owned()) }));
        until(&phone_updates, |update| match update {
            Update::Folders(listing) => Some(listing.clone()),
            _ => None,
        })
    };
    // With nothing named, the places to begin from, home first.
    let places = listing(None);
    assert_eq!(places.folders.first().map(|place| place.name.as_str()), Some("Home"));
    // A folder of the host's lists its folders, and one of them is added from the phone.
    let code = host_home.join("code");
    std::fs::create_dir_all(code.join("web/.git")).unwrap();
    std::fs::create_dir_all(code.join("notes")).unwrap();
    let inside = listing(Some(&code));
    let names: Vec<(&str, bool)> =
        inside.folders.iter().map(|folder| (folder.name.as_str(), folder.repository)).collect();
    assert_eq!(names, [("notes", false), ("web", true)]);
    assert!(inside.up.is_some() && inside.unreadable.is_none());
    let web = inside.folders[1].path.clone();
    assert!(phone.does(Call::AddProject { path: web.clone() }));
    let added = until(&phone_updates, |update| match update {
        Update::Projects(projects) if !projects.is_empty() => Some(projects.clone()),
        _ => None,
    });
    assert_eq!((added[0].name.as_str(), added[0].path.as_str(), added[0].repository), ("web", web.as_str(), true));
    // Listed again, it says it is a project, and the folder the projects are in is a place.
    assert!(listing(Some(&code)).folders[1].project);
    assert!(listing(None).folders.iter().any(|place| place.name == "code"));
    // A folder that is not there is said not to be.
    assert!(phone.does(Call::Folders { path: Some(code.join("gone").to_string_lossy().into_owned()) }));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.starts_with("There is no folder at"), "{refused}");
}
