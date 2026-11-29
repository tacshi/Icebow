//! What the daemon's tests share: a host folder of their own, a daemon in this process, and a
//! device that keeps what it hears.
#![allow(dead_code)]

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
    time::Duration,
};

use tern_client::{Client, Link, Update};
use tern_proto::{Call, ProjectId, SessionId, SessionSummary};
use ternd::{Config, Running};

pub const SOON: Duration = Duration::from_secs(5);

/// What `found` finds, looked for until it is there. Panics if it never is.
pub fn eventually<T>(found: impl Fn() -> Option<T>) -> T {
    let until = std::time::Instant::now() + SOON;
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(std::time::Instant::now() < until, "what was waited for never came");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// What a person at a device does, the short way these tests say it. Each is one `Call`
/// through the client's one door, and false if the host was not there to hear.
pub trait Person {
    fn does(&self, call: Call) -> bool;

    fn send(&self, text: &str, projects: &[ProjectId], session: Option<&SessionId>, about: Option<&str>) -> bool {
        let (text, about) = (text.to_owned(), about.map(str::to_owned));
        let (files, mentions, brought) = (Vec::new(), Vec::new(), Vec::new());
        self.does(Call::Send {
            text,
            projects: projects.to_vec(),
            session: session.cloned(),
            about,
            files,
            mentions,
            brought,
            chosen: Vec::new(),
        })
    }

    /// Says something with files attached and other sessions pointed at.
    fn send_with(&self, text: &str, session: Option<&SessionId>, files: &[&str], mentions: &[&SessionId]) -> bool {
        self.does(Call::Send {
            text: text.to_owned(),
            projects: Vec::new(),
            session: session.cloned(),
            about: None,
            files: files.iter().map(|file| (*file).to_owned()).collect(),
            mentions: mentions.iter().map(|session| (*session).clone()).collect(),
            brought: Vec::new(),
            chosen: Vec::new(),
        })
    }

    fn choose(&self, session: &SessionId, request: &str, choice: &str) -> bool {
        self.does(Call::Choose { session: session.clone(), request: request.to_owned(), choice: choice.to_owned() })
    }

    fn settle(&self, session: &SessionId) -> bool {
        self.does(Call::Settle { session: session.clone() })
    }

    fn stop(&self, session: &SessionId) -> bool {
        self.does(Call::Stop { session: session.clone() })
    }

    fn open_changes(&self, session: &SessionId) -> bool {
        self.does(Call::Open { session: session.clone() })
    }

    fn add_project(&self, path: &str) -> bool {
        self.does(Call::AddProject { path: path.to_owned() })
    }

    fn remove_project(&self, project: &ProjectId) -> bool {
        self.does(Call::RemoveProject { project: project.clone() })
    }

    fn watch(&self, session: &SessionId) -> bool {
        self.does(Call::Watch { session: session.clone(), cursor: None })
    }
}

impl Person for Client {
    fn does(&self, call: Call) -> bool {
        self.ask(call)
    }
}

/// A host folder of its own for one test, short enough for a socket's path.
pub fn home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("mf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    home
}

/// A host with no agent: the stand-in takes every turn, `pace_ms` a step.
pub fn host(home: &Path, pace_ms: u64) -> Running {
    ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::from_millis(pace_ms),
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap()
}

/// The command that starts the scripted agent, which cargo builds beside the tests.
pub fn scripted_agent() -> Vec<String> {
    // Somewhere above the test's own program is the folder cargo builds examples into, each a
    // program as the system names one (`.exe` on Windows).
    let tests = std::env::current_exe().unwrap();
    let program = format!("scripted_agent{}", std::env::consts::EXE_SUFFIX);
    let agent = tests
        .ancestors()
        .map(|above| above.join("examples").join(&program))
        .find(|agent| agent.is_file())
        .expect("the scripted agent is built with the tests");
    vec![agent.to_string_lossy().into_owned()]
}

/// An editor for a test's host: a script that writes down what it was asked to open, a thing a
/// line, in `opened.txt` in the host's folder. No real editor is ever started by a test.
pub fn editor(home: &Path) -> ternd::Editor {
    ternd::Editor {
        id: "quill".into(),
        name: "Quill".into(),
        command: writes_down(home),
        at_line: Some("--goto".into()),
    }
}

/// The command of a script in `home` that writes what it is given into `opened.txt` beside it,
/// a thing a line: the shell's, or on Windows a batch file.
pub fn writes_down(home: &Path) -> Vec<String> {
    std::fs::create_dir_all(home).unwrap();
    if cfg!(windows) {
        let script = home.join("editor.cmd");
        // Where it writes is kept before it starts: `shift` moves the script's own name too.
        let lines = [
            "@echo off",
            "set \"kept=%~dp0opened.txt\"",
            ":next",
            "if \"%~1\"==\"\" exit /b 0",
            ">>\"%kept%\" echo(%~1",
            "shift",
            "goto next",
        ];
        std::fs::write(&script, lines.join("\r\n") + "\r\n").unwrap();
        return vec![script.to_string_lossy().into_owned()];
    }
    let script = home.join("editor.sh");
    std::fs::write(&script, "printf '%s\\n' \"$@\" >> \"$(dirname \"$0\")/opened.txt\"\n").unwrap();
    vec!["/bin/sh".into(), script.to_string_lossy().into_owned()]
}

/// A host whose agent is the scripted one (`examples/scripted_agent.rs`), which cargo builds
/// beside the tests. Its one editor is the made-up one above.
pub fn host_with_agent(home: &Path) -> Running {
    let agent = Some(scripted_agent());
    ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: vec![editor(home)],
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap()
}

pub fn device(home: &Path) -> (Client, Receiver<Update>) {
    let (heard, updates) = channel();
    let client = Client::connect(tern_client::Host::Here(home.to_path_buf()), move |update| {
        let _ = heard.send(update);
    });
    (client, updates)
}

/// A device elsewhere, with a folder of its own, given `code` if it has one to pair with.
pub fn elsewhere(home: &Path, name: &str, code: Option<String>) -> (Client, Receiver<Update>) {
    let (heard, updates) = channel();
    let host = tern_client::Host::Linked { home: home.to_path_buf(), code, name: name.to_owned() };
    let client = Client::connect(host, move |update| {
        let _ = heard.send(update);
    });
    (client, updates)
}

/// Waits until the device's link to its host is as `wanted`.
pub fn link_when(updates: &Receiver<Update>, wanted: Link) {
    until(updates, |update| match update {
        Update::Link(link) if *link == wanted => Some(()),
        _ => None,
    });
}

/// The pairing the host's own screen was offered: its eight digits, and its long code.
pub fn offered(updates: &Receiver<Update>) -> (String, String) {
    until(updates, |update| match update {
        Update::Invited(offered) => Some((offered.code.digits().to_owned(), offered.long.to_text())),
        _ => None,
    })
}

/// The long code the host's own screen was given, which pairs a device from anywhere. Tests
/// pair by it unless they are about the digits: a test's device given digits tries them with
/// every host that shows a code on this machine, the other tests' too.
pub fn invited(updates: &Receiver<Update>) -> String {
    offered(updates).1
}

/// How long a device that is given digits may take to pair: it looks on the network for a
/// moment and a half at least, then asks each host it heard.
pub const PAIRING: Duration = Duration::from_secs(20);

/// Waits for an update `wanted` picks something from.
pub fn until<T>(updates: &Receiver<Update>, wanted: impl FnMut(&Update) -> Option<T>) -> T {
    until_within(updates, SOON, wanted)
}

/// The same, giving each update as long as `within` to come.
pub fn until_within<T>(
    updates: &Receiver<Update>,
    within: Duration,
    mut wanted: impl FnMut(&Update) -> Option<T>,
) -> T {
    loop {
        let update = updates.recv_timeout(within).expect("the device heard nothing more");
        if let Some(found) = wanted(&update) {
            return found;
        }
    }
}

pub fn sessions_when(updates: &Receiver<Update>, done: impl Fn(&[SessionSummary]) -> bool) -> Vec<SessionSummary> {
    until(updates, |update| match update {
        Update::Sessions(sessions) if done(sessions) => Some(sessions.clone()),
        _ => None,
    })
}

pub fn connected(updates: &Receiver<Update>) {
    until(updates, |update| (*update == Update::Link(Link::Connected)).then_some(()));
}

/// One request to a result's page at `address` on the host's router, and all that came back.
pub fn send(method: &str, address: &str, path: &str, headers: &[(&str, &str)]) -> String {
    use std::io::{Read, Write};
    let host = address.strip_prefix("http://").unwrap().split('/').next().unwrap();
    let mut stream = std::net::TcpStream::connect(host).unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    stream.write_all(format!("{request}\r\n").as_bytes()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

/// What a reply carried, as the JSON it should be.
pub fn json(reply: &str) -> serde_json::Value {
    serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap_or_else(|_| panic!("not JSON: {reply}"))
}

/// What a result's page asks with, once it is entered the way a web view enters it: the key in
/// `address` for a cookie, then the page for what only the page is told.
pub struct Entered {
    cookie: String,
    token: String,
}

impl Entered {
    pub fn asking(&self) -> [(&str, &str); 2] {
        [("Cookie", &self.cookie), ("X-Tern-Token", &self.token)]
    }
}

pub fn enter(address: &str) -> Entered {
    let key = format!("/open/{}", address.split_once("/open/").unwrap().1);
    let opened = send("GET", address, &key, &[]);
    let cookie = opened.lines().find_map(|line| line.strip_prefix("Set-Cookie: ")).unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let page = send("GET", address, "/", &[("Cookie", &cookie)]);
    let token = page.split("data-token=\"").nth(1).unwrap().split('"').next().unwrap().to_owned();
    Entered { cookie, token }
}

/// A phone on another network, with a host reached through `relays`. The host is asked for a
/// code the moment it starts, and waits for its relay so that the code names it. The phone is
/// given what is of use from far away: the host's key, its relay and the secret, without the
/// host's addresses on this machine and this network, which lead nowhere from there. It pairs,
/// starts a session and sees it done. Returns the relay as the code named it.
pub fn a_far_phone_pairs_and_works(name: &str, relays: tern_link::Relays) -> String {
    use std::time::Instant;

    use tern_link::Ticket;
    let (host_home, phone_home) = (home(name), home(&format!("{name}-phone")));
    let _host = ternd::start(Config {
        home: host_home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(relays),
    })
    .unwrap();
    let (own, own_updates) = device(&host_home);
    connected(&own_updates);
    let started = Instant::now();
    assert!(own.does(Call::Invite {}));
    let code = loop {
        assert!(started.elapsed() < Duration::from_secs(30), "the host never made a code");
        if let Ok(Update::Invited(offered)) = own_updates.recv_timeout(Duration::from_secs(1)) {
            break offered.long;
        }
    };
    let relay: Vec<String> = code.reach.iter().filter(|place| place.starts_with("http")).cloned().collect();
    assert_eq!(relay.len(), 1, "the code names no relay: {:?}", code.reach);
    eprintln!("the first code came {:?} after the host started, with {} places", started.elapsed(), code.reach.len());
    let far = Ticket { reach: relay.clone(), ..code };
    let dialed = Instant::now();
    let (phone, phone_updates) = elsewhere(&phone_home, "A phone far away", Some(far.to_text()));
    loop {
        assert!(dialed.elapsed() < Duration::from_secs(60), "the phone never reached the host");
        match phone_updates.recv_timeout(Duration::from_secs(1)) {
            Ok(Update::Link(Link::Connected)) => break,
            Ok(Update::Refused(why)) => panic!("refused: {why}"),
            _ => {}
        }
    }
    eprintln!("the phone was connected {:?} after it dialed", dialed.elapsed());
    assert!(phone.send("Hello from far away", &[], None, None));
    let done = sessions_when(&phone_updates, |sessions| {
        sessions.iter().any(|session| session.state == tern_proto::SessionState::Done)
    });
    assert_eq!(done[0].title, "Hello from far away");
    drop((own, phone));
    relay.into_iter().next().unwrap()
}
