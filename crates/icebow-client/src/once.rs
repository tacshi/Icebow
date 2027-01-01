use std::{
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use web_time::Instant;

use icebow_link::{DialError, Doors};
use icebow_proto::{
    Answer, Call, Described, Feature, FileTaking, Frame, Hello, HostId, HostSettings, Reader, SessionId, agree,
    try_encode_wire,
};
use serde_json::Value;

use crate::{
    client::{Host, VERSIONS, next, reached},
    fetch::hand,
};

const ONCE_HELLO_TIMEOUT: Duration = Duration::from_secs(15);
const ONCE_CALL_TIMEOUT: Duration = Duration::from_secs(120);

struct TimerState {
    deadline: Option<Instant>,
    closed: bool,
}

/// Reusable single-thread deadline watchdog for one `Asking` connection, so that it takes one thread
/// however much it asks.
struct DeadlineTimer {
    state: Arc<(Mutex<TimerState>, Condvar)>,
}

impl DeadlineTimer {
    fn new(hang_up: Arc<dyn Fn() + Send + Sync>) -> Self {
        let state = Arc::new((Mutex::new(TimerState { deadline: None, closed: false }), Condvar::new()));
        let bg = Arc::clone(&state);
        std::thread::spawn(move || {
            let (lock, cv) = &*bg;
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if guard.closed {
                    return;
                }
                match guard.deadline {
                    None => {
                        guard = cv.wait(guard).unwrap_or_else(|p| p.into_inner());
                    }
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            guard.deadline = None;
                            drop(guard);
                            hang_up();
                            return;
                        }
                        let wait = deadline.saturating_duration_since(now);
                        let (next_guard, _) = cv.wait_timeout(guard, wait).unwrap_or_else(|p| p.into_inner());
                        guard = next_guard;
                    }
                }
            }
        });
        Self { state }
    }

    fn arm(&self, timeout: Duration) -> DeadlineScope<'_> {
        let (lock, cv) = &*self.state;
        lock.lock().unwrap_or_else(|p| p.into_inner()).deadline = Some(Instant::now() + timeout);
        cv.notify_all();
        DeadlineScope { timer: self }
    }

    fn disarm(&self) {
        let (lock, cv) = &*self.state;
        lock.lock().unwrap_or_else(|p| p.into_inner()).deadline = None;
        cv.notify_all();
    }
}

impl Drop for DeadlineTimer {
    fn drop(&mut self) {
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        guard.closed = true;
        guard.deadline = None;
        cv.notify_all();
    }
}

struct DeadlineScope<'a> {
    timer: &'a DeadlineTimer,
}

impl Drop for DeadlineScope<'_> {
    fn drop(&mut self) {
        self.timer.disarm();
    }
}

struct Asking {
    line: icebow_link::Line,
    hang_up: Arc<dyn Fn() + Send + Sync>,
    timer: DeadlineTimer,
    reader: Reader,
    asked: u64,
    linked_home: Option<(PathBuf, HostId)>,
    compress: bool,
    light_errand: bool,
    supports_board: bool,
}

impl Drop for Asking {
    fn drop(&mut self) {
        (self.hang_up)();
    }
}

impl Asking {
    fn open(host: &Host) -> Result<Self, String> {
        Self::open_with_timeout(host, ONCE_HELLO_TIMEOUT)
    }

    fn open_with_timeout(host: &Host, hello_timeout: Duration) -> Result<Self, String> {
        let gone = |_| "The connection to the host was lost.".to_owned();
        let (mut line, linked_home) = match host {
            Host::Here(home) => (
                icebow_link::reach_locally(home)
                    .map_err(|_| "Icebow\u{2019}s host is not running on this computer.".to_owned())?,
                None,
            ),
            Host::Linked { home, .. } => {
                let target = icebow_link::host_of(home).map(|id| (home.clone(), id));
                let line = match icebow_link::dial_via_local_daemon(home) {
                    Some(bridged) => bridged,
                    None => icebow_link::dial(home).map_err(|why| match why {
                        DialError::Unpaired => "This device is not paired with that computer.".to_owned(),
                        DialError::Device(why) => format!("This device could not start: {why}."),
                        _ => "That computer did not answer. It may be asleep, or on another network.".to_owned(),
                    })?,
                };
                (line, target)
            }
        };
        let raw_hang_up = std::mem::replace(&mut line.hang_up, Box::new(|| {}));
        let hang_up: Arc<dyn Fn() + Send + Sync> = raw_hang_up.into();
        let timer = DeadlineTimer::new(hang_up.clone());
        let mut asking = Self {
            line,
            hang_up,
            timer,
            reader: Reader::default(),
            asked: 0,
            linked_home,
            compress: false,
            light_errand: false,
            supports_board: false,
        };
        let ours = Hello::ours(env!("CARGO_PKG_VERSION"));
        let hello = serde_json::to_value(Frame::Hello(ours.clone())).map_err(|why| why.to_string())?;
        let hello_bytes = try_encode_wire(&hello, false).map_err(|why| why.to_string())?;
        asking.line.write.write_all(&hello_bytes).map_err(gone)?;
        let _guard = asking.timer.arm(hello_timeout);
        match next(&mut *asking.line.read, &mut asking.reader)? {
            Frame::Hello(theirs) if agree(&ours, &theirs).is_some() => {
                asking.compress = theirs.has(Feature::Deflate);
                asking.light_errand = theirs.has(Feature::LightErrand);
                asking.supports_board = theirs.has(Feature::Board);
                drop(_guard);
                Ok(asking)
            }
            Frame::Bye { reason } => Err(reason),
            _ => Err(VERSIONS.into()),
        }
    }

    fn ask(&mut self, call: Call) -> Result<Value, String> {
        self.ask_with_timeout(call, ONCE_CALL_TIMEOUT)
    }

    fn ask_with_timeout(&mut self, call: Call, timeout: Duration) -> Result<Value, String> {
        match self.answer_with_timeout(call, timeout) {
            Delivered::Taken(value) => Ok(value),
            Delivered::Refused(why) | Delivered::Unreached(why) => Err(why),
        }
    }

    fn answer(&mut self, call: Call) -> Delivered {
        self.answer_with_timeout(call, ONCE_CALL_TIMEOUT)
    }

    fn answer_with_timeout(&mut self, call: Call, timeout: Duration) -> Delivered {
        self.asked += 1;
        let asked = match serde_json::to_value(Frame::Req { id: self.asked, call }) {
            Ok(asked) => asked,
            Err(why) => return Delivered::Refused(why.to_string()),
        };
        let bytes = match try_encode_wire(&asked, self.compress) {
            Ok(bytes) => bytes,
            Err(why) => return Delivered::Refused(why.to_string()),
        };
        if self.line.write.write_all(&bytes).is_err() {
            return Delivered::Unreached("The connection to the host was lost.".to_owned());
        }
        let _guard = self.timer.arm(timeout);
        loop {
            match next(&mut *self.line.read, &mut self.reader) {
                Ok(Frame::Res { id, answer: Answer::Ok(value) }) if id == self.asked => return Delivered::Taken(value),
                Ok(Frame::Res { id, answer: Answer::Error(why) }) if id == self.asked => {
                    return Delivered::Refused(why);
                }
                Ok(Frame::Reach { reach }) => {
                    if let Some((home, host)) = &self.linked_home {
                        icebow_link::keep_reach(home, host, &reach);
                    }
                }
                Ok(Frame::Bye { reason }) | Err(reason) => return Delivered::Unreached(reason),
                Ok(_) => {}
            }
        }
    }
}

/// What became of a call given on a connection of its own ([`deliver`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Delivered {
    /// The host took it, answering this.
    Taken(Value),
    /// The host refused it, saying why.
    Refused(String),
    /// The host was not reached, or the connection went before it answered.
    Unreached(String),
}

/// Gives `call` to the host on a connection of its own and says what became of it: for what is
/// given while the app's own connection may be down, as an answer from a notice's button.
pub fn deliver(host: &Host, call: Call) -> Delivered {
    match Asking::open(host) {
        Ok(mut asking) => asking.answer(call),
        Err(why) => Delivered::Unreached(why),
    }
}

pub fn ask_once(home: &Path, call: Call) -> Result<Value, String> {
    ask(&Host::Here(home.to_path_buf()), call)
}

pub fn ask_once_with_timeout(home: &Path, call: Call, timeout: Duration) -> Result<Value, String> {
    ask_timeout(&Host::Here(home.to_path_buf()), call, timeout)
}

pub fn ask(host: &Host, call: Call) -> Result<Value, String> {
    Asking::open(host)?.ask(call)
}

pub fn ask_timeout(host: &Host, call: Call, timeout: Duration) -> Result<Value, String> {
    Asking::open(host)?.ask_with_timeout(call, timeout)
}

/// Fetches a compact [`Described`] peer overview in a single round-trip when the remote host
/// supports lightweight errands (`host.overview`). Returns `Ok(None)` when the remote host is an
/// older build that does not advertise `light_errand`, so callers can fall back cleanly.
pub fn peer_overview(host: &Host, timeout: Duration) -> Result<Option<Described>, String> {
    let mut asking = Asking::open_with_timeout(host, timeout)?;
    if !asking.light_errand {
        return Ok(None);
    }
    let said = asking.ask_with_timeout(Call::PeerOverview {}, timeout)?;
    let mut described: Described = serde_json::from_value(said["described"].clone())
        .map_err(|_| "That computer did not return a valid peer overview.".to_owned())?;
    described.supports_board |= asking.supports_board;
    Ok(Some(described))
}

/// Fetches brief [`HostSettings`] (without per-agent slash-command catalogs) in a single
/// round-trip when the remote host supports lightweight errands (`host.brief_settings`). Returns
/// `Ok(None)` on older hosts so callers can fall back cleanly.
pub fn brief_settings(host: &Host, timeout: Duration) -> Result<Option<HostSettings>, String> {
    let mut asking = Asking::open_with_timeout(host, timeout)?;
    if !asking.light_errand {
        return Ok(None);
    }
    let said = asking.ask_with_timeout(Call::BriefSettings {}, timeout)?;
    serde_json::from_value(said["settings"].clone())
        .map(Some)
        .map_err(|_| "That computer did not return valid host settings.".to_owned())
}

/// Fetches brief [`HostSettings`] and compact [`Described`] overview over a single connection when
/// the remote host supports lightweight errands, avoiding a second dial/handshake round-trip.
pub fn brief_settings_and_overview(
    host: &Host,
    timeout: Duration,
) -> Result<Option<(HostSettings, Option<Described>)>, String> {
    let mut asking = Asking::open_with_timeout(host, timeout)?;
    if !asking.light_errand {
        return Ok(None);
    }
    let said = asking.ask_with_timeout(Call::BriefSettings {}, timeout)?;
    let settings: HostSettings = serde_json::from_value(said["settings"].clone())
        .map_err(|_| "That computer did not return valid host settings.".to_owned())?;
    let overview = asking
        .ask_with_timeout(Call::PeerOverview {}, timeout)
        .ok()
        .and_then(|res| serde_json::from_value::<Described>(res["described"].clone()).ok())
        .map(|mut d| {
            d.supports_board |= asking.supports_board;
            d
        });
    Ok(Some((settings, overview)))
}

pub fn describe(host: &Host, session: &SessionId) -> Result<(String, String), String> {
    let said = Asking::open(host)?.ask(Call::Describe { session: session.clone() })?;
    match (said["title"].as_str(), said["told"].as_str()) {
        (Some(title), Some(told)) => Ok((title.to_owned(), told.to_owned())),
        _ => Err("That computer did not say what the session is.".to_owned()),
    }
}

/// A file a host was given: what it knows the file by, its name, and where the host keeps it.
struct Given {
    id: String,
    name: String,
    path: String,
}

/// Gives `files` to the host, and says where it keeps each.
pub fn attach(host: &Host, files: &[PathBuf]) -> Result<Vec<String>, String> {
    give(host, files, &|_, _| true).map(|all| all.into_iter().map(|given| given.path).collect())
}

/// Gives `files` to the host, and says by which id and name it knows each.
pub fn attach_ids(host: &Host, files: &[PathBuf]) -> Result<Vec<(String, String)>, String> {
    give(host, files, &|_, _| true).map(|all| all.into_iter().map(|given| (given.id, given.name)).collect())
}

/// Gives the host one large `file`, telling `heard` the id the host has it by before any of it goes,
/// and again with how much of it went after each part. It ends there once `heard` says no.
pub fn attach_heard(host: &Host, file: &Path, heard: &dyn Fn(&str, u64) -> bool) -> Result<(), String> {
    give(host, &[file.to_path_buf()], heard).map(drop)
}

fn give(host: &Host, files: &[PathBuf], heard: &dyn Fn(&str, u64) -> bool) -> Result<Vec<Given>, String> {
    let mut asking = Asking::open(host)?;
    #[cfg_attr(target_arch = "wasm32", allow(clippy::default_constructed_unit_structs))]
    let doors = Doors::default();
    if let Some(way) = asking.line.way.take() {
        doors.go(way);
    }
    let (mut given, mut before) = (Vec::with_capacity(files.len()), 0);
    for file in files {
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let unread = |_| format!("{name} could not be read to attach it.");
        if file.is_dir() {
            return Err(format!("{name} is a folder. A folder is attached only on the computer it is on."));
        }
        let mut from = std::fs::File::open(file).map_err(unread)?;
        let bytes = from.metadata().map_err(unread)?.len();
        let taking = asking.ask(Call::TakeFile { name: name.clone(), bytes })?;
        let FileTaking { id, path, to } =
            serde_json::from_value(taking).map_err(|_| "The host did not say where it takes the file.".to_owned())?;
        let to = reached(host, &doors, &to).ok_or("Could not open a connection to send the file.")?;
        if !heard(&id, before) {
            return Err(format!("{name} was not sent to the end. It was stopped."));
        }
        hand(&to, &mut from, bytes, &|sent| heard(&id, before + sent))
            .map_err(|why| format!("{name} was not sent to the end. {why}"))?;
        before += bytes;
        given.push(Given { id, name, path });
    }
    Ok(given)
}
