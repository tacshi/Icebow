//! One connection to a host, kept. It reconnects by itself and picks up where it left off: the
//! Sessions list from its cursor, each watched session from its last item.

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use tern_link::{Code, DialError, Given, Invitation};
use tern_proto::{Answer, Call, Frame, Hello, HostId, Item, Reader, Seq, SessionId, agree, encode};

use crate::{
    link::{By, Link, Step, Update},
    pair,
    sessions::{Heard, Sessions},
};

/// How long to wait before trying a host again.
const RETRY: Duration = Duration::from_millis(1000);

/// What is said when the two ends cannot agree on a version of the protocol.
pub(crate) const VERSIONS: &str = "This app and this host speak different versions of Tern. Update the older one.";

/// Which host a device keeps a connection to, and how it reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// The host on this machine, by the folder it keeps: its door for its own screen is there.
    Here(PathBuf),
    /// A host elsewhere, over the link. `home` is this device's own folder, where its key and
    /// the host it paired with are kept. `code` is a pairing code to use first, if it was
    /// given one; `name` is what the device calls itself to the host it pairs with.
    Linked { home: PathBuf, code: Option<String>, name: String },
}

/// The half of a connection requests are written on, and what ends the connection.
struct Out {
    write: Box<dyn Write + Send>,
    hang_up: Box<dyn Fn() + Send + Sync>,
    /// Makes a port here lead to a result's port on the host. For the host on this machine
    /// it does nothing: the port is here already.
    tunnel: Box<dyn Fn(u16, u16) -> bool + Send + Sync>,
}

struct Shared {
    /// The connection to write requests on, while there is one.
    out: Mutex<Option<Out>>,
    /// A pairing code a person gave, for the next try at a host over the link.
    code: Mutex<Option<String>>,
    next_id: AtomicU64,
    /// The sessions this device watches. They are asked for again after a reconnect.
    watched: Mutex<Vec<SessionId>>,
    /// The requests still unanswered whose answer a person is waiting to see.
    asked: Mutex<Vec<u64>>,
    closed: AtomicBool,
}

impl Shared {
    /// Sends a request if the host is connected. A request made while it is not is dropped:
    /// nothing here is worth doing late.
    fn ask(&self, call: Call) -> bool {
        self.ask_with_id(call).is_some()
    }

    fn ask_with_id(&self, call: Call) -> Option<u64> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let value = serde_json::to_value(Frame::Req { id, call }).ok()?;
        let mut out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        out.as_mut()?.write.write_all(&encode(&value)).ok().map(|()| id)
    }

    /// A result is served on a port of the host's loopback. From a device elsewhere, the same
    /// port here is made to lead there, so the address the host gave works as it is. A port
    /// that cannot be taken here is one that already leads there: by an earlier asking, or
    /// because the host is this very machine.
    fn reach_result(&self, address: &str) {
        let port =
            address.strip_prefix("http://127.0.0.1:").and_then(|rest| rest.split('/').next()?.parse::<u16>().ok());
        let out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let (Some(port), Some(out)) = (port, out.as_ref()) {
            (out.tunnel)(port, port);
        }
    }

    /// Sends something a person did. Its answer is heard: the session it started, or why not.
    fn act(&self, call: Call) -> bool {
        // Held across the write, so the answer cannot arrive before its id is noted.
        let mut asked = self.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ask_with_id(call).map(|id| asked.push(id)).is_some()
    }

    /// Follows a session's timeline, and again after every reconnect.
    fn watch(&self, session: &SessionId) {
        let mut watched = self.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !watched.contains(session) {
            watched.push(session.clone());
            drop(watched);
            self.ask(Call::Watch { session: session.clone(), cursor: None });
        }
    }
}

/// A device's connection to one host. Dropping it ends the connection.
pub struct Client {
    host: Host,
    shared: Arc<Shared>,
}

impl Client {
    /// Connects to `host` and keeps the connection. `hear` is called from the connection's own
    /// thread with everything the device should show.
    pub fn connect(host: Host, hear: impl FnMut(Update) + Send + 'static) -> Self {
        let code = match &host {
            Host::Linked { code, .. } => code.clone(),
            Host::Here(_) => None,
        };
        let shared = Arc::new(Shared {
            out: Mutex::new(None),
            code: Mutex::new(code),
            next_id: AtomicU64::new(1),
            watched: Mutex::new(Vec::new()),
            asked: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
        });
        let keeper = Keeper {
            host: host.clone(),
            shared: shared.clone(),
            hear: Box::new(hear),
            sessions: Sessions::default(),
            timelines: HashMap::new(),
            dialed: None,
        };
        std::thread::spawn(move || keeper.keep());
        Self { host, shared }
    }

    /// Gives the connection a pairing code a person was shown on a host's own screen: the next
    /// try at a host uses it, and if the host takes it this device is paired from then on.
    /// How it went is heard as `Update::Link` (connected) or `Update::Refused`.
    pub fn pair(&self, code: &str) {
        *self.shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(code.trim().to_owned());
    }

    /// Asks the host for something, in the protocol's own words (`tern_proto::Call`): what a
    /// person did (said something, answered a request, stopped a session, added a folder, opened a
    /// result), or a session to follow (`Call::Watch`, which is kept up across reconnects). How it
    /// went is heard as an `Update`: the session it started and now follows, the address it asked
    /// for, or why not. False if the host is not connected: nothing here is worth doing late.
    pub fn ask(&self, call: Call) -> bool {
        match call {
            // The sessions list is the connection's own to ask for.
            Call::Subscribe { .. } => false,
            Call::Watch { session, .. } => {
                self.shared.watch(&session);
                true
            }
            // Nothing is heard back about a session looked at and left.
            Call::Settle { .. } => self.shared.ask(call),
            call => self.shared.act(call),
        }
    }
}

impl Client {
    /// Ends the connection for good: nothing more is heard, and nothing is tried again.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        self.hang_up();
    }

    /// Forgets the host this device paired with over the link: the connection ends, and the
    /// device is back to having none (`Link::Unpaired`) until it is given a code. The host
    /// goes on trusting the device until its owner removes it there. The host on this
    /// machine is not one a device can forget.
    pub fn forget(&self) {
        if let Host::Linked { home, .. } = &self.host {
            tern_link::unpair(home);
            self.hang_up();
        }
    }

    /// Ends the connection there is now. Wakes the thread that is reading.
    fn hang_up(&self) {
        if let Some(out) = self.shared.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
            (out.hang_up)();
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.close();
    }
}

/// A watched session's steps, and the last item heard of it.
#[derive(Default)]
struct Timeline {
    cursor: Option<Seq>,
    steps: Vec<Step>,
}

struct Keeper {
    host: Host,
    shared: Arc<Shared>,
    hear: Box<dyn FnMut(Update) + Send>,
    sessions: Sessions,
    timelines: HashMap<SessionId, Timeline>,
    /// The host this device last dialed over the link: what it says of where it is now is
    /// kept for that host alone.
    dialed: Option<HostId>,
}

impl Keeper {
    fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::Relaxed)
    }

    /// The folder of a device whose host is elsewhere, where what its host called itself is kept.
    fn kept(&self) -> Option<&PathBuf> {
        match &self.host {
            Host::Linked { home, .. } => Some(home),
            Host::Here(_) => None,
        }
    }

    /// The host said what it is called. A device whose host is elsewhere keeps the name: it
    /// may next start with the host away, and still say whose sessions these are.
    fn named(&mut self, name: Option<String>) {
        let Some(name) = name.filter(|name| !name.trim().is_empty()) else { return };
        if let Some(home) = self.kept() {
            tern_link::keep_host_name(home, &name);
        }
        (self.hear)(Update::Host(name));
    }

    /// The host said where it can be reached now. A device whose host is elsewhere keeps it,
    /// so that it finds the host there the next time it dials, should the host have moved,
    /// gone onto a tailnet or chosen another relay since the device paired.
    fn moved(&self, reach: &[String]) {
        if let (Some(home), Some(host)) = (self.kept(), &self.dialed) {
            tern_link::keep_reach(home, host, reach);
        }
    }

    fn keep(mut self) {
        if let Some(name) = self.kept().and_then(|home| tern_link::host_name(home)) {
            (self.hear)(Update::Host(name));
        }
        (self.hear)(Update::Link(Link::Connecting));
        let mut last = None;
        while !self.closed() {
            let link = self.connection().unwrap_or_else(Link::Lost);
            *self.shared.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            if self.closed() {
                return;
            }
            // Said once, not again on every failed try.
            if last.as_ref() != Some(&link) {
                (self.hear)(Update::Link(link.clone()));
                last = Some(link);
            }
            std::thread::sleep(RETRY);
        }
    }

    /// Reaches the host, by whichever carrier it is on. `Err` is where the link stands when
    /// it cannot be reached.
    fn reach(&mut self) -> Result<(Box<dyn Read + Send>, Out), Link> {
        match &self.host {
            Host::Here(home) => {
                let line = tern_link::reach_locally(home).map_err(|_| Link::NoHost)?;
                Ok((line.read, Out { write: line.write, hang_up: line.hang_up, tunnel: line.tunnel }))
            }
            Host::Linked { home, name, .. } => {
                // A code is tried once, whatever comes of it. One that comes to nothing is said
                // why, and the device goes on with the host it had, if it had one.
                let code = self.shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
                if let Some(code) = code {
                    let paired = pair::given(&code).and_then(|given| pair::pair(&given, name, |_| Ok(home.clone())));
                    if let Err(why) = paired {
                        (self.hear)(Update::Refused(why));
                    }
                }
                self.dialed = tern_link::host_of(home);
                match tern_link::dial(home) {
                    Ok(line) => Ok((line.read, Out { write: line.write, hang_up: line.hang_up, tunnel: line.tunnel })),
                    Err(DialError::Unpaired) => {
                        // What its last host said is nothing of the next one's: the host it
                        // pairs with next is asked from the start.
                        self.sessions = Sessions::default();
                        self.timelines.clear();
                        Err(Link::Unpaired)
                    }
                    Err(DialError::Unreachable) => Err(Link::Unreachable),
                    // Nothing a host did: this device cannot open its own end.
                    Err(DialError::Device(why)) => Err(Link::Lost(format!("This device could not start: {why}."))),
                }
            }
        }
    }

    /// One connection, from hello until it ends. Returns where that leaves the link.
    fn connection(&mut self) -> Result<Link, String> {
        let gone = |_| "The connection to the host was lost.".to_owned();
        let (mut stream, mut out) = match self.reach() {
            Ok(reached) => reached,
            Err(link) => return Ok(link),
        };
        let ours = Hello::ours(env!("CARGO_PKG_VERSION"));
        let hello = serde_json::to_value(Frame::Hello(ours.clone())).map_err(|e| e.to_string())?;
        out.write.write_all(&encode(&hello)).map_err(gone)?;
        let mut reader = Reader::default();
        match next(&mut stream, &mut reader)? {
            Frame::Hello(theirs) if agree(&ours, &theirs).is_some() => self.named(theirs.name),
            Frame::Bye { reason } => return Err(reason),
            _ => return Err(VERSIONS.into()),
        }
        // What was asked on the last connection will not be answered on this one.
        self.shared.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
        *self.shared.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(out);
        (self.hear)(Update::Link(Link::Connected));
        self.shared.ask(Call::Subscribe { cursor: self.sessions.cursor() });
        // Which devices the host has is not part of the list: it is asked for.
        self.shared.act(Call::Devices {});
        let watched = self.shared.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        for session in watched {
            let cursor = self.timelines.get(&session).and_then(|timeline| timeline.cursor);
            self.shared.ask(Call::Watch { session, cursor });
        }
        loop {
            match next(&mut stream, &mut reader)? {
                Frame::Event(event) => match self.sessions.hear(event) {
                    Heard::Sessions => (self.hear)(Update::Sessions(self.sessions.list().to_vec())),
                    Heard::Projects => (self.hear)(Update::Projects(self.sessions.projects().to_vec())),
                    Heard::Devices(devices) => (self.hear)(Update::Devices(devices)),
                    Heard::Everything => {
                        (self.hear)(Update::Projects(self.sessions.projects().to_vec()));
                        (self.hear)(Update::Sessions(self.sessions.list().to_vec()));
                    }
                    Heard::Stale => {}
                    // Something was missed: ask for everything.
                    Heard::Gap => {
                        self.shared.ask(Call::Subscribe { cursor: None });
                    }
                },
                Frame::Item { session, seq, item } => {
                    let timeline = self.timelines.entry(session.clone()).or_default();
                    if timeline.cursor.is_none_or(|heard| seq > heard) {
                        timeline.cursor = Some(seq);
                        match item {
                            Item::Step { text } => {
                                timeline.steps.push(Step { text, by: By::Agent, about: None, from: None });
                            }
                            Item::Said { text, about, from } => {
                                timeline.steps.push(Step { text, by: By::Person, about, from });
                            }
                            Item::Note { text } => {
                                timeline.steps.push(Step { text, by: By::AgentSaid, about: None, from: None });
                            }
                            Item::Message { text, turn } => {
                                (self.hear)(Update::Message { session, text, turn });
                                continue;
                            }
                            Item::Unknown => continue,
                        }
                        (self.hear)(Update::Steps { session, steps: timeline.steps.clone() });
                    }
                }
                Frame::Saying { session, text } => (self.hear)(Update::Saying { session, text }),
                Frame::Res { id, answer } => self.answered(id, answer),
                // What changed in the host's settings without this device asking.
                Frame::Settings(settings) => (self.hear)(Update::Settings(Box::new(settings))),
                Frame::Reach { reach } => self.moved(&reach),
                Frame::Bye { reason } => return Err(reason),
                Frame::Hello(_) | Frame::Req { .. } => {}
            }
        }
    }

    /// The host answered something a person did.
    fn answered(&mut self, id: u64, answer: Answer) {
        let mut asked = self.shared.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(at) = asked.iter().position(|asked| *asked == id) else { return };
        asked.swap_remove(at);
        drop(asked);
        match answer {
            Answer::Ok(value) => {
                // A send answers with the session it started.
                if let Some(session) = value.get("session").and_then(|session| session.as_str()) {
                    let session = SessionId(session.to_owned());
                    self.shared.watch(&session);
                    (self.hear)(Update::Started(session.clone()));
                    let (turn, held) = (value["turn"].as_u64(), value["held"].as_str().map(str::to_owned));
                    if turn.is_some() || held.is_some() {
                        (self.hear)(Update::Sent { session, turn, held });
                    }
                }
                // Asking for a session's Changes answers with where they are served.
                if let (Some(of), Some(url)) = (value["of"].as_str(), value["url"].as_str()) {
                    self.shared.reach_result(url);
                    let openers = serde_json::from_value(value["openers"].clone()).unwrap_or_default();
                    let opener = value["opener"].as_str().map(str::to_owned);
                    (self.hear)(Update::Opened {
                        session: SessionId(of.to_owned()),
                        url: url.to_owned(),
                        openers,
                        opener,
                    });
                }
                // Asking about devices answers with them, and with a pairing if one was offered.
                if let Ok(devices) = serde_json::from_value(value["devices"].clone()) {
                    (self.hear)(Update::Devices(devices));
                }
                let code = value["code"].as_str().and_then(Code::parse);
                let long = value["long"].as_str().and_then(|long| Given::parse(long).ok());
                if let (Some(code), Some(Given::Far(long))) = (code, long) {
                    (self.hear)(Update::Invited(Invitation { code, long }));
                }
                if let Some(relays) = value["relays"].as_str() {
                    (self.hear)(Update::Relays(relays.to_owned()));
                }
                if let Ok(settings) = serde_json::from_value(value["settings"].clone()) {
                    (self.hear)(Update::Settings(Box::new(settings)));
                }
                if let Ok(permissions) = serde_json::from_value(value["permissions"].clone()) {
                    (self.hear)(Update::Permissions(permissions));
                }
                // Asked who it is on the link, a host says, and where it can be reached.
                if let (Ok(host), Ok(reach)) =
                    (serde_json::from_value(value["host"].clone()), serde_json::from_value(value["reach"].clone()))
                {
                    (self.hear)(Update::Reach { host, reach, name: value["name"].as_str().map(str::to_owned) });
                }
                // A host this device brought its own host to says who its own screen will be.
                if let Ok(screen) = serde_json::from_value(value["screen"].clone()) {
                    (self.hear)(Update::Joined { screen, name: value["name"].as_str().map(str::to_owned) });
                }
                // Asking for what was attached in a session answers the same way.
                if let (Some(by), Some(from), Ok(files)) =
                    (value["by"].as_str(), value["from"].as_str(), serde_json::from_value(value["attached"].clone()))
                {
                    self.shared.reach_result(from);
                    (self.hear)(Update::Attached { session: SessionId(by.to_owned()), from: from.to_owned(), files });
                }
                // Asked for the folders in one of its folders, a host lists them.
                if let Some(listing) = value.get("listing")
                    && let Ok(listing) = serde_json::from_value(listing.clone())
                {
                    (self.hear)(Update::Folders(listing));
                }
                // Asked which other computers it can ask, a host lists them.
                if let Ok(computers) = serde_json::from_value(value["computers"].clone()) {
                    (self.hear)(Update::Computers(computers));
                }
                // Asking for a session's files answers with them, and where they are served.
                if let (Some(by), Some(from), Ok(files)) =
                    (value["by"].as_str(), value["from"].as_str(), serde_json::from_value(value["handed"].clone()))
                {
                    self.shared.reach_result(from);
                    (self.hear)(Update::Files { session: SessionId(by.to_owned()), from: from.to_owned(), files });
                }
            }
            Answer::Error(why) => (self.hear)(Update::Refused(why)),
        }
    }
}

/// The next frame from the host. A frame this build cannot read is skipped.
pub(crate) fn next(stream: &mut dyn Read, reader: &mut Reader) -> Result<Frame, String> {
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(value) = reader.next_frame().map_err(|e| e.to_string())? {
            if let Ok(frame) = serde_json::from_value(value) {
                return Ok(frame);
            }
            continue;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return Err("The connection to the host was lost.".into()),
            Ok(n) => reader.feed(&chunk[..n]),
        }
    }
}
