//! One connection to a host, kept. It reconnects by itself and picks up where it left off: the
//! Works list from its cursor, each watched Work from its last item.

use std::{
    collections::HashMap,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use mayfly_link::DialError;
use mayfly_proto::{Answer, Call, Frame, Hello, Item, Reader, Seq, WorkId, agree, encode};

use crate::{
    link::{By, Link, Step, Update},
    works::{Heard, Works},
};

/// How long to wait before trying a host again.
const RETRY: Duration = Duration::from_millis(1000);

/// Which host a device keeps a connection to, and how it reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// The host on this machine, by its local socket.
    Here(PathBuf),
    /// A host elsewhere, over the link. `home` is this device's own folder, where its key and
    /// the host it paired with are kept. `code` is a pairing code to use first, if it was
    /// given one; `name` is what the device calls itself to the host.
    Linked { home: PathBuf, code: Option<String>, name: String },
}

/// The half of a connection requests are written on, and what ends the connection.
struct Out {
    write: Box<dyn Write + Send>,
    hang_up: Box<dyn Fn() + Send + Sync>,
    /// For a host elsewhere: makes a port here lead to a result's port there.
    tunnel: Option<Box<dyn Fn(u16, u16) -> bool + Send + Sync>>,
}

struct Shared {
    /// The connection to write requests on, while there is one.
    out: Mutex<Option<Out>>,
    /// A pairing code a person gave, for the next try at a host over the link.
    code: Mutex<Option<String>>,
    next_id: AtomicU64,
    /// The Works this device watches. They are asked for again after a reconnect.
    watched: Mutex<Vec<WorkId>>,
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
        if let (Some(port), Some(tunnel)) = (port, out.as_ref().and_then(|out| out.tunnel.as_ref())) {
            tunnel(port, port);
        }
    }

    /// Sends something a person did. Its answer is heard: the Work it started, or why not.
    fn act(&self, call: Call) -> bool {
        // Held across the write, so the answer cannot arrive before its id is noted.
        let mut asked = self.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ask_with_id(call).map(|id| asked.push(id)).is_some()
    }

    /// Follows a Work's timeline, and again after every reconnect.
    fn watch(&self, work: &WorkId) {
        let mut watched = self.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !watched.contains(work) {
            watched.push(work.clone());
            drop(watched);
            self.ask(Call::Watch { work: work.clone(), cursor: None });
        }
    }
}

/// A device's connection to one host. Dropping it ends the connection.
pub struct Client {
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
            host,
            shared: shared.clone(),
            hear: Box::new(hear),
            works: Works::default(),
            timelines: HashMap::new(),
        };
        std::thread::spawn(move || keeper.keep());
        Self { shared }
    }

    /// Gives the connection a pairing code a person was shown on a host's own screen: the next
    /// try at a host uses it, and if the host takes it this device is paired from then on.
    /// How it went is heard as `Update::Link` (connected) or `Update::Refused`.
    pub fn pair(&self, code: &str) {
        *self.shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(code.trim().to_owned());
    }

    /// Asks the host for something, in the protocol's own words (`mayfly_proto::Call`): what a
    /// person did (said something, answered a request, stopped a Work, added a folder, opened a
    /// result), or a Work to follow (`Call::Watch`, which is kept up across reconnects). How it
    /// went is heard as an `Update`: the Work it started and now follows, the address it asked
    /// for, or why not. False if the host is not connected: nothing here is worth doing late.
    pub fn ask(&self, call: Call) -> bool {
        match call {
            // The Works list is the connection's own to ask for.
            Call::Subscribe { .. } => false,
            Call::Watch { work, .. } => {
                self.shared.watch(&work);
                true
            }
            // Nothing is heard back about a Work looked at and left.
            Call::Settle { .. } => self.shared.ask(call),
            call => self.shared.act(call),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        if let Some(out) = self.shared.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
            // Wakes the thread that is reading.
            (out.hang_up)();
        }
    }
}

/// A watched Work's steps, and the last item heard of it.
#[derive(Default)]
struct Timeline {
    cursor: Option<Seq>,
    steps: Vec<Step>,
}

struct Keeper {
    host: Host,
    shared: Arc<Shared>,
    hear: Box<dyn FnMut(Update) + Send>,
    works: Works,
    timelines: HashMap<WorkId, Timeline>,
}

impl Keeper {
    fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::Relaxed)
    }

    /// Where a device keeps what its host called itself last, beside the host it paired with.
    fn name_kept(&self) -> Option<std::path::PathBuf> {
        match &self.host {
            Host::Linked { home, .. } => Some(home.join("host.name")),
            Host::Here(_) => None,
        }
    }

    /// The host said what it is called. A device whose host is elsewhere keeps the name: it
    /// may next start with the host away, and still say whose Works these are.
    fn named(&mut self, name: Option<String>) {
        let Some(name) = name.filter(|name| !name.trim().is_empty()) else { return };
        if let Some(kept) = self.name_kept() {
            let _ = std::fs::write(kept, &name);
        }
        (self.hear)(Update::Host(name));
    }

    fn keep(mut self) {
        if let Some(name) = self.name_kept().and_then(|kept| std::fs::read_to_string(kept).ok()) {
            (self.hear)(Update::Host(name.trim().to_owned()));
        }
        (self.hear)(Update::Link(Link::Connecting));
        let mut last = None;
        while !self.closed() {
            let link = self.session().unwrap_or_else(Link::Lost);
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
            Host::Here(socket) => {
                let stream = UnixStream::connect(socket).map_err(|_| Link::NoHost)?;
                let (write, end) = (stream.try_clone(), stream.try_clone());
                let (Ok(write), Ok(end)) = (write, end) else { return Err(Link::NoHost) };
                let hang_up = move || drop(end.shutdown(std::net::Shutdown::Both));
                Ok((Box::new(stream), Out { write: Box::new(write), hang_up: Box::new(hang_up), tunnel: None }))
            }
            Host::Linked { home, name, .. } => {
                let code = self.shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                let spent = |shared: &Shared| {
                    *shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                };
                // A code is tried once, whatever comes of it.
                if code.is_some() {
                    spent(&self.shared);
                }
                let (home, name) = (home.clone(), name.clone());
                match mayfly_link::dial(&home, code.as_deref(), &name) {
                    Ok(line) => {
                        Ok((line.read, Out { write: line.write, hang_up: line.hang_up, tunnel: Some(line.tunnel) }))
                    }
                    Err(DialError::Unpaired) => {
                        // What its last host said is nothing of the next one's: the host it
                        // pairs with next is asked from the start.
                        self.works = Works::default();
                        self.timelines.clear();
                        Err(Link::Unpaired)
                    }
                    // The host a code names did not answer: said as what became of the code,
                    // since "out of reach" is said of a host this device has, and it has none
                    // by this code yet.
                    Err(DialError::Unreachable) if code.is_some() => {
                        let why = "The host that made that code did not answer from here. It may be on another \
                                   network, asleep, or stopped.";
                        (self.hear)(Update::Refused(why.to_owned()));
                        self.reach()
                    }
                    Err(DialError::Unreachable) => Err(Link::Unreachable),
                    // Nothing a host did: this device cannot open its own end.
                    Err(DialError::Device(why)) => Err(Link::Lost(format!("This device could not start: {why}."))),
                    // The code was no use: say so, and go on with the host it had, if it had one.
                    Err(DialError::BadCode(why)) => {
                        (self.hear)(Update::Refused(format!("That is not a pairing code: {why}.")));
                        self.reach()
                    }
                    Err(DialError::CodeRefused) => {
                        let why = "The host did not take that pairing code. A code works once, for five minutes.";
                        (self.hear)(Update::Refused(why.to_owned()));
                        self.reach()
                    }
                }
            }
        }
    }

    /// One connection, from hello until it ends. Returns where that leaves the link.
    fn session(&mut self) -> Result<Link, String> {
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
            _ => return Err("This app and this host speak different versions of Mayfly. Update the older one.".into()),
        }
        // What was asked on the last connection will not be answered on this one.
        self.shared.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
        *self.shared.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(out);
        (self.hear)(Update::Link(Link::Connected));
        self.shared.ask(Call::Subscribe { cursor: self.works.cursor() });
        // Which devices the host has is not part of the list: it is asked for.
        self.shared.act(Call::Devices {});
        let watched = self.shared.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        for work in watched {
            let cursor = self.timelines.get(&work).and_then(|timeline| timeline.cursor);
            self.shared.ask(Call::Watch { work, cursor });
        }
        loop {
            match next(&mut stream, &mut reader)? {
                Frame::Event(event) => match self.works.hear(event) {
                    Heard::Works => (self.hear)(Update::Works(self.works.list().to_vec())),
                    Heard::Projects => (self.hear)(Update::Projects(self.works.projects().to_vec())),
                    Heard::Devices(devices) => (self.hear)(Update::Devices(devices)),
                    Heard::Everything => {
                        (self.hear)(Update::Projects(self.works.projects().to_vec()));
                        (self.hear)(Update::Works(self.works.list().to_vec()));
                    }
                    Heard::Stale => {}
                    // Something was missed: ask for everything.
                    Heard::Gap => {
                        self.shared.ask(Call::Subscribe { cursor: None });
                    }
                },
                Frame::Item { work, seq, item } => {
                    let timeline = self.timelines.entry(work.clone()).or_default();
                    if timeline.cursor.is_none_or(|heard| seq > heard) {
                        timeline.cursor = Some(seq);
                        match item {
                            Item::Step { text } => timeline.steps.push(Step { text, by: By::Agent, about: None }),
                            Item::Said { text, about } => timeline.steps.push(Step { text, by: By::Person, about }),
                            Item::Message { text } => {
                                (self.hear)(Update::Message { work, text });
                                continue;
                            }
                            Item::Unknown => continue,
                        }
                        (self.hear)(Update::Steps { work, steps: timeline.steps.clone() });
                    }
                }
                Frame::Res { id, answer } => self.answered(id, answer),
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
                // A send answers with the Work it started.
                if let Some(work) = value.get("work").and_then(|work| work.as_str()) {
                    let work = WorkId(work.to_owned());
                    self.shared.watch(&work);
                    (self.hear)(Update::Started(work));
                }
                // Asking for a Work's Changes answers with where they are served.
                if let (Some(of), Some(url)) = (value["of"].as_str(), value["url"].as_str()) {
                    self.shared.reach_result(url);
                    let openers = serde_json::from_value(value["openers"].clone()).unwrap_or_default();
                    let opener = value["opener"].as_str().map(str::to_owned);
                    (self.hear)(Update::Opened { work: WorkId(of.to_owned()), url: url.to_owned(), openers, opener });
                }
                // Asking about devices answers with them, and with a pairing code if one was made.
                if let Ok(devices) = serde_json::from_value(value["devices"].clone()) {
                    (self.hear)(Update::Devices(devices));
                }
                if let Some(code) = value["code"].as_str() {
                    (self.hear)(Update::Invited(code.to_owned()));
                }
                if let Some(relays) = value["relays"].as_str() {
                    (self.hear)(Update::Relays(relays.to_owned()));
                }
            }
            Answer::Error(why) => (self.hear)(Update::Refused(why)),
        }
    }
}

/// The next frame from the host. A frame this build cannot read is skipped.
fn next(stream: &mut dyn Read, reader: &mut Reader) -> Result<Frame, String> {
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
