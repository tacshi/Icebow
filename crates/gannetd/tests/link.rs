mod common;

use std::{path::Path, sync::mpsc::Receiver};

use common::{Person, connected, device, elsewhere, home, invited, link_when, scripted_agent, sessions_when, until};
use gannet_client::{Link, Update};
use gannet_proto::{Call, Device, Key, SessionState};
use gannetd::{Config, Running};

fn linked_host(home: &Path) -> Running {
    linked_host_with(home, None)
}

fn linked_host_with(home: &Path, agent: Option<Vec<String>>) -> Running {
    let config = Config {
        home: home.to_path_buf(),
        pace: std::time::Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(gannet_link::Relays::Off),
    };
    gannetd::start(config).unwrap()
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
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Unpaired);
    assert!(own.does(Call::Invite {}));
    let code = invited(&own_updates);
    assert!(code.starts_with("gannet1:"), "{code}");
    phone.pair(&code);
    link_when(&phone_updates, Link::Connected);
    let trusted = devices_when(&own_updates, |devices| devices.iter().any(|device| device.here));
    assert_eq!((trusted.len(), trusted[0].name.as_str()), (1, "Ada's phone"));
    assert!(phone.send("Look around", &[], None, None));
    let ended =
        |sessions: &[gannet_proto::SessionSummary]| sessions.iter().any(|session| session.state == SessionState::Done);
    assert_eq!(sessions_when(&phone_updates, ended)[0].title, "Look around");
    assert_eq!(sessions_when(&own_updates, ended)[0].title, "Look around");
    assert!(phone.does(Call::Invite {}));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "Devices are added and removed on the host's own screen.");
    assert!(phone.does(Call::Permissions {}));
    until(&phone_updates, |update| matches!(update, Update::Permissions(_)).then_some(()));
    assert!(phone.does(Call::Allow { permission: "screen".into() }));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "What the system allows is asked for on the host's own screen.");

    let (tablet, tablet_updates) = elsewhere(&home("link-tablet"), "A tablet", Some(code));
    let turned_away = until(&tablet_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(turned_away, "That computer is not showing a code now. Make a new one there.");
    link_when(&tablet_updates, Link::Unpaired);
    drop(tablet);

    drop(phone);
    devices_when(&own_updates, |devices| devices.iter().all(|device| !device.here));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Connected);
    assert_eq!(sessions_when(&phone_updates, |sessions| !sessions.is_empty())[0].title, "Look around");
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
    let mut idle = gannet_link::dial(&phone_home).expect("a second connection from the paired device");
    let (closed, observed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let _ = closed.send(matches!(idle.read.read(&mut [0]), Ok(0) | Err(_)));
    });
    assert!(own.does(Call::RemoveDevice { device: id }));
    devices_when(&own_updates, |devices| devices.is_empty());
    assert_eq!(observed.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
    link_when(&phone_updates, Link::Unpaired);
    drop(phone);
}

#[test]
fn a_device_elsewhere_chooses_the_agents_own_settings_and_their_words_and_the_host_alone_which_agent_runs() {
    let (host_home, phone_home) = (home("link-options"), home("link-options-phone"));
    let _host = linked_host_with(&host_home, Some(scripted_agent()));
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Unpaired);
    assert!(own.does(Call::Invite {}));
    phone.pair(&invited(&own_updates));
    link_when(&phone_updates, Link::Connected);
    assert!(phone.does(Call::Settings {}));
    until(&phone_updates, |update| match update {
        Update::Settings(settings) if !settings.options.is_empty() => Some(()),
        _ => None,
    });
    let set = |key: &str, value: &str| Call::Set { key: key.to_owned(), value: value.to_owned() };
    let large = |updates: &Receiver<Update>| {
        until(updates, |update| match update {
            Update::Settings(settings) => settings.options.first().filter(|model| model.chosen == "large").map(drop),
            _ => None,
        });
    };
    assert!(phone.does(set("option:model", "large")));
    large(&phone_updates);
    assert!(own.does(Call::Settings {}));
    large(&own_updates);
    assert!(phone.does(set("own-words", "Answer in French.")));
    until(&phone_updates, |update| match update {
        Update::Settings(settings) => (settings.own_words == "Answer in French.").then_some(()),
        _ => None,
    });
    for key in ["agent", "command", "name"] {
        assert!(phone.does(set(key, "anything")));
        let refused = until(&phone_updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        });
        assert_eq!(refused, "A host's settings are changed on the host's own screen.");
    }
}

#[test]
fn the_hosts_screen_is_shown_to_a_device_on_the_link_and_never_at_its_own_door() {
    let (host_home, phone_home) = (home("link-screen"), home("link-screen-phone"));
    let _host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    let itself = "A computer\u{2019}s screen is shown to a device elsewhere, not to the computer itself.";
    let look = Call::Look { display: 0, view: None, width: 320 };
    for call in [
        look.clone(),
        Call::Click { display: 0, x: 1.0, y: 1.0 },
        Call::Type { text: "x".into() },
        Call::Press { key: Key::Escape },
    ] {
        assert!(own.does(call));
        let refused = until(&own_updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        });
        assert_eq!(refused, itself);
    }
    assert!(own.does(Call::Invite {}));
    let code = invited(&own_updates);
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(code));
    link_when(&phone_updates, Link::Connected);
    assert!(phone.does(look));
    let answered = until(&phone_updates, |update| match update {
        Update::Picture(picture) => Some(Ok((picture.width, picture.jpeg.0.starts_with(&[0xff, 0xd8])))),
        Update::Refused(why) => Some(Err(why.clone())),
        _ => None,
    });
    match answered {
        Ok((width, jpeg)) => assert!(width > 0 && width <= 320 && jpeg, "{width} wide, a JPEG: {jpeg}"),
        Err(why) => assert_ne!(why, itself),
    }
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
    let wrong = format!("{:08}", (digits.parse::<u32>().unwrap() + 1) % 100_000_000);
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(wrong));
    let refused = common::until_within(&phone_updates, common::PAIRING, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "That is not the code the computer shows. 2 tries left.");
    link_when(&phone_updates, Link::Unpaired);
    phone.pair(&format!("{} {}", &digits[..4], &digits[4..]));
    common::until_within(&phone_updates, common::PAIRING, |update| {
        matches!(update, Update::Link(Link::Connected)).then_some(())
    });
    let trusted = devices_when(&own_updates, |devices| devices.iter().any(|device| device.here));
    assert_eq!((trusted.len(), trusted[0].name.as_str()), (1, "Ada's phone"));
    drop(phone);
    devices_when(&own_updates, |devices| devices.iter().all(|device| !device.here));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Connected);
    drop(phone);
    let (tablet, tablet_updates) = elsewhere(&home("link-digits-tablet"), "A tablet", Some(digits));
    let turned_away = common::until_within(&tablet_updates, common::PAIRING, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    let gone = [
        "No computer on this network is showing a pairing code.",
        "That computer is not showing a code now.",
        "That is not the code",
    ];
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
    let host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let code = invited(&own_updates);
    drop(own);
    drop(host);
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

fn get(port: u16, host: &str, path: &str) -> String {
    use std::io::{Read, Write};
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return String::new() };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let _ = stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes());
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply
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
        relays: Some(gannet_link::Relays::Off),
    };
    let _host = gannetd::start(config).unwrap();
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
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

    assert!(own.does(Call::Invite {}));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(invited(&own_updates)));
    link_when(&phone_updates, Link::Connected);
    phone.open_changes(&session);
    let (openers, opener) = until(&phone_updates, |update| match update {
        Update::Opened { openers, opener, .. } => Some((openers.clone(), opener.clone())),
        _ => None,
    });
    assert!(openers.is_empty() && opener.is_none(), "{openers:?} {opener:?}");
    assert!(phone.does(Call::OpenIn { session: session.clone(), opener: "quill".into() }));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert_eq!(refused, "This host cannot open things there.");
    assert!(!host_home.join("opened.txt").exists());
    own.open_changes(&session);
    let offered = until(&own_updates, |update| match update {
        Update::Opened { openers, .. } => Some(openers.clone()),
        _ => None,
    });
    assert_eq!(offered.iter().map(|opener| opener.id.as_str()).collect::<Vec<_>>(), ["quill"]);

    let handed = host_home.join("handed").join(&session.0);
    std::fs::create_dir_all(&handed).unwrap();
    std::fs::write(handed.join("report.txt"), "spring tide report\n").unwrap();
    assert!(phone.does(Call::Files { session: session.clone() }));
    let address = until(&phone_updates, |update| match update {
        Update::Files { from, .. } => Some(from.clone()),
        _ => None,
    });
    let remote = gannet_client::Host::Linked { home: phone_home.clone(), name: "Phone".into(), code: None };
    let original = gannet_client::ask(&remote, Call::Files { session: session.clone() }).unwrap();
    let original = original["from"].as_str().unwrap();
    assert_ne!(address, original, "the host already owns its port on this test machine");
    assert!(phone.does(Call::Files { session: session.clone() }));
    until(&phone_updates, |u| matches!(u, Update::Files { from, .. } if from == &address).then_some(()));
    let host = original.strip_prefix("http://").unwrap().split('/').next().unwrap().to_owned();
    let door: u16 = host.rsplit(':').next().unwrap().parse().unwrap();
    let key = format!("/get/{}report.txt", original.split_once("/get/").unwrap().1);

    let doors = gannet_link::Doors::default();
    let dial = || {
        let Ok(mut line) = gannet_link::dial(&phone_home) else { panic!("the paired phone could not dial") };
        doors.go(line.way.take().expect("a way to the host's results"));
        line
    };
    let line = dial();
    let here = doors.to(door).unwrap();
    let opened = get(here, &format!("127.0.0.1:{here}"), &key);
    assert!(opened.starts_with("HTTP/1.1 200") && opened.ends_with("spring tide report\n"), "{opened}");
    let other = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let occupied = other.local_addr().unwrap().port();
    let mapped = doors.to(occupied).unwrap();
    assert_ne!(mapped, occupied);
    assert_eq!(get(mapped, &format!("127.0.0.1:{mapped}"), "/"), "");
    other.set_nonblocking(true).unwrap();
    assert_eq!(other.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);

    (line.hang_up)();
    let asked = std::thread::spawn({
        let key = key.clone();
        move || get(here, &format!("127.0.0.1:{here}"), &key)
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    let line = dial();
    let waited = asked.join().unwrap();
    assert!(waited.starts_with("HTTP/1.1 200") && waited.ends_with("spring tide report\n"), "{waited}");
    assert_eq!(doors.to(door).unwrap(), here);
    doors.reopen();
    let reopened = get(here, &format!("127.0.0.1:{here}"), &key);
    assert!(reopened.starts_with("HTTP/1.1 200") && reopened.ends_with("spring tide report\n"), "{reopened}");
    (line.hang_up)();
    drop(phone);
}

#[test]
fn the_hosts_own_screen_chooses_its_relays() {
    let host_home = home("relays");
    let _host = linked_host(&host_home);
    let (own, updates) = device(&host_home);
    connected(&updates);
    assert!(own.does(Call::SetRelays { relays: "https://relay.example.com".into() }));
    let kept = until(&updates, |update| match update {
        Update::Relays(kept) => Some(kept.clone()),
        _ => None,
    });
    assert_eq!(kept, "https://relay.example.com");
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
    drop(own);
    drop(host);
    until(&phone_updates, |update| matches!(update, Update::Link(Link::Lost(_) | Link::Unreachable)).then_some(()));
    let _host = linked_host(&host_home);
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

#[test]
fn a_paired_device_keeps_where_its_host_is_now() {
    let (host_home, phone_home) = (home("moved"), home("moved-phone"));
    let _host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(invited(&own_updates)));
    link_when(&phone_updates, Link::Connected);
    let now = gannet_link::reach_of(&phone_home);
    assert!(!now.is_empty());
    drop(phone);
    let loopback = now.iter().find(|place| place.starts_with("127.0.0.1:")).unwrap().clone();
    let host = gannet_link::host_of(&phone_home).unwrap();
    gannet_link::pair_with(&phone_home, &host, &[loopback, "192.0.2.1:9".to_owned()], "The studio").unwrap();
    let (_phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", None);
    link_when(&phone_updates, Link::Connected);
    common::eventually(|| (gannet_link::reach_of(&phone_home) == now).then_some(()));
}

#[test]
fn a_phone_far_away_pairs_through_a_relay_of_ones_own() {
    let plain = gannet_relay::Listens::Plain(([127, 0, 0, 1], 0).into());
    let relay = gannet_relay::start(gannet_relay::Relay { home: home("own-relay"), listens: plain }).unwrap();
    let own = gannet_link::Relays::named(relay.address()).unwrap();
    assert_eq!(common::a_far_phone_pairs_and_works("own-relayed", own), relay.address());
}

#[cfg(unix)]
#[test]
fn a_host_asked_to_stop_tells_its_devices_and_ends_well() {
    let (host_home, phone_home) = (home("stopped"), home("stopped-phone"));
    let serving = std::process::Command::new(env!("CARGO_BIN_EXE_gannetd"))
        .arg("serve")
        .env("GANNET_HOME", &host_home)
        .env("GANNET_RELAY", "off")
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut daemon = common::Daemon(serving);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(invited(&own_updates)));
    link_when(&phone_updates, Link::Connected);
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
    let places = listing(None);
    assert_eq!(places.folders.first().map(|place| place.name.as_str()), Some("Home"));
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
    assert!(listing(Some(&code)).folders[1].project);
    assert!(listing(None).folders.iter().any(|place| place.name == "code"));
    assert!(phone.does(Call::Folders { path: Some(code.join("gone").to_string_lossy().into_owned()) }));
    let refused = until(&phone_updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.starts_with("There is no folder at"), "{refused}");
}

#[test]
fn a_phone_on_the_link_gives_its_push_token_and_hears_that_its_host_pushes_to_it() {
    let (host_home, phone_home) = (home("link-push"), home("link-push-phone"));
    let _host = linked_host(&host_home);
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    let pushes = |update: &Update| match update {
        Update::Pushes(pushes) => Some(*pushes),
        _ => None,
    };
    let token = Call::Push { token: "ab".repeat(32), sandbox: true, key: Some("2a".repeat(32)) };
    assert!(own.does(token.clone()));
    assert!(!until(&own_updates, pushes), "the host's own screen is not pushed to");
    assert!(own.does(Call::Invite {}));
    let code = invited(&own_updates);
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(code));
    link_when(&phone_updates, Link::Connected);
    assert!(phone.does(token.clone()));
    assert!(until(&phone_updates, pushes));
    assert!(phone.does(Call::Push { token: "not a token".into(), sandbox: true, key: None }));
    let quietly = until(&phone_updates, |update| match update {
        Update::Pushes(false) => Some(true),
        Update::Refused(_) => Some(false),
        _ => None,
    });
    assert!(quietly, "what is no token is refused, and the person is not told of it");
    assert!(phone.does(token));
    assert!(until(&phone_updates, pushes));
    assert!(phone.does(Call::Unpush {}));
    let stopped = until(&phone_updates, |update| match update {
        Update::Pushes(false) => Some(true),
        Update::Refused(_) => Some(false),
        _ => None,
    });
    assert!(stopped, "a phone that takes its token back hears that it is no longer pushed to");
}

#[test]
fn an_answer_on_a_connection_of_its_own_is_taken_once_and_says_when_no_host_answers() {
    use gannet_client::Delivered;
    let (host_home, phone_home) = (home("link-answer"), home("link-answer-phone"));
    let _host = linked_host_with(&host_home, Some(scripted_agent()));
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    assert!(own.does(Call::Invite {}));
    let code = invited(&own_updates);
    let (phone, phone_updates) = elsewhere(&phone_home, "Ada's phone", Some(code));
    link_when(&phone_updates, Link::Connected);
    assert!(phone.send("allow this", &[], None, None));
    let asks = |sessions: &[gannet_proto::SessionSummary]| sessions.iter().any(|session| session.request.is_some());
    let waiting = sessions_when(&phone_updates, asks).into_iter().find(|session| session.request.is_some()).unwrap();
    let request = waiting.request.unwrap().id;
    let linked = gannet_client::Host::Linked { home: phone_home.clone(), code: None, name: "Ada's phone".into() };
    let choose = Call::Choose {
        session: waiting.id,
        request,
        choice: "yes".into(),
        override_agent: None,
        override_chosen: Vec::new(),
    };
    assert!(matches!(gannet_client::deliver(&linked, choose.clone()), Delivered::Taken(_)));
    let again = gannet_client::deliver(&linked, choose);
    assert_eq!(again, Delivered::Refused("That has already been answered.".into()));
    let nowhere = gannet_client::Host::Linked { home: home("link-answer-nowhere"), code: None, name: "x".into() };
    assert!(matches!(gannet_client::deliver(&nowhere, Call::Devices {}), Delivered::Unreached(_)));
}
