//! The client in a browser: one thread, and a WebSocket to the host that its page came from. Each
//! message is one frame, after the first ones, with which the browser is let in.

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Weak, atomic::Ordering, mpsc::TrySendError},
    time::Duration,
};

use icebow_link::{Doors, Given, Kept, PairError};
use icebow_proto::{Call, DeviceId, Feature, Frame, Hello, HostId, agree};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{
    mpsc::{UnboundedReceiver, unbounded_channel},
    oneshot,
};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{Event, MessageEvent, WebSocket};

use super::{
    Asking, BestEffortSend, Host, Keeper, NO_ANSWER, NOT_OPEN, Next, Out, Shared, SubscribeMode, UNANSWERED, VERSIONS,
    emit,
    frames::Parts,
    patience::{ANSWERS, Rested, Watched, wall_now_ms},
};
use crate::{
    link::{Link, Update},
    pair,
};

const LOST: &str = "The connection to the host was lost.";
const SPENT: &str = "That address let a browser in already, or is too old. Type a code from the computer instead.";

/// An open socket and what it calls when something comes. A page has one thread, so its sockets stay
/// on it, and what may be sent to another names one by its number.
struct Open {
    socket: WebSocket,
    _calls: [Closure<dyn FnMut(Event)>; 3],
    _hears: Closure<dyn FnMut(MessageEvent)>,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onerror(None);
        self.socket.set_onclose(None);
        let _ = self.socket.close();
    }
}

thread_local! {
    static OPEN: RefCell<HashMap<u64, Open>> = RefCell::default();
    /// What this browser shows the host with a result it asks for.
    static PASS: RefCell<Option<String>> = RefCell::default();
}

fn hang_up(socket: u64) {
    // Taken out before it is dropped, as closing it may call back.
    let open = OPEN.with(|all| all.borrow_mut().remove(&socket));
    drop(open);
}

/// Writes to the socket of this number.
pub(super) struct Says(u64);

impl Says {
    /// Sends a frame as the host's other links carry it: behind four bytes that say its length.
    pub(super) fn try_send(&self, frame: Vec<u8>) -> Result<(), TrySendError<Vec<u8>>> {
        let sent = frame.get(4..).and_then(|text| std::str::from_utf8(text).ok()).is_some_and(|text| self.say(text));
        if sent { Ok(()) } else { Err(TrySendError::Disconnected(frame)) }
    }

    fn say(&self, text: &str) -> bool {
        OPEN.with(|all| all.borrow().get(&self.0).is_some_and(|open| open.socket.send_with_str(text).is_ok()))
    }
}

enum Came {
    Open,
    Text(String),
}

/// What a connection that is open waits for.
enum Happened {
    Came(Option<Came>),
    /// The app asks whether the host is still there.
    Look,
    Rested,
}

struct Socket {
    number: u64,
    comes: UnboundedReceiver<Came>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        hang_up(self.number);
    }
}

impl Socket {
    fn open(number: u64) -> Option<Self> {
        let page = web_sys::window()?.location();
        let scheme = if page.protocol().ok()? == "https:" { "wss" } else { "ws" };
        let socket = WebSocket::new(&format!("{scheme}://{}/speak", page.host().ok()?)).ok()?;
        let (came, comes) = unbounded_channel();
        let opened = came.clone();
        let opens = Closure::new(move |_: Event| drop(opened.send(Came::Open)));
        let hears = Closure::new(move |message: MessageEvent| {
            if let Some(text) = message.data().as_string() {
                let _ = came.send(Came::Text(text));
            }
        });
        // The next turn of the page, as a socket's own call must not drop what is being called.
        let ends = move || Closure::new(move |_: Event| spawn_local(async move { hang_up(number) }));
        let (fails, closes) = (ends(), ends());
        socket.set_onopen(Some(opens.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(hears.as_ref().unchecked_ref()));
        socket.set_onerror(Some(fails.as_ref().unchecked_ref()));
        socket.set_onclose(Some(closes.as_ref().unchecked_ref()));
        let open = Open { socket, _calls: [opens, fails, closes], _hears: hears };
        OPEN.with(|all| all.borrow_mut().insert(number, open));
        Some(Self { number, comes })
    }

    async fn within(&mut self, patience: Duration) -> Option<Came> {
        tokio::select! {
            came = self.comes.recv() => came,
            () = sleep(patience) => None,
        }
    }

    async fn text_within(&mut self, patience: Duration) -> Option<String> {
        match self.within(patience).await? {
            Came::Text(text) => Some(text),
            Came::Open => None,
        }
    }
}

struct TimeoutGuard(Option<i32>);

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        if let Some(id) = self.0.take()
            && let Some(window) = web_sys::window()
        {
            window.clear_timeout_with_handle(id);
        }
    }
}

async fn sleep(duration: Duration) {
    let millis = i32::try_from(duration.as_millis()).unwrap_or(i32::MAX);
    let mut guard = TimeoutGuard(None);
    let rings = js_sys::Promise::new(&mut |done, _| {
        if let Some(window) = web_sys::window() {
            guard.0 = window.set_timeout_with_callback_and_timeout_and_arguments_0(&done, millis).ok();
        }
    });
    let _ = JsFuture::from(rings).await;
    guard.0 = None;
}

/// The key of the address the page was opened at, which lets one browser in, and is of no more use
/// after that: it is taken out of the address.
fn key_of_address() -> Option<String> {
    let window = web_sys::window()?;
    let page = window.location();
    let key = page.hash().ok()?.strip_prefix("#key=")?.to_owned();
    let without = page.pathname().ok()? + &page.search().ok()?;
    let _ = window.history().ok()?.replace_state_with_url(&JsValue::NULL, "", Some(&without));
    Some(key)
}

/// By what a browser asks to be let in.
enum By {
    /// The digits typed in it.
    Code,
    /// The key of the address it was opened at.
    Key,
    /// What it kept since it was let in.
    Secret,
}

/// What the host answers to a browser that asks to be let in.
#[derive(Deserialize)]
struct Answer {
    #[serde(rename = "in")]
    let_in: bool,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    host: Option<HostId>,
    #[serde(default)]
    device: Option<DeviceId>,
    #[serde(default)]
    left: Option<u8>,
    #[serde(default)]
    pass: Option<String>,
}

struct HashChangeGuard {
    closure: Closure<dyn FnMut(Event)>,
}

impl Drop for HashChangeGuard {
    fn drop(&mut self) {
        if let Some(window) = web_sys::window() {
            let _ = window.remove_event_listener_with_callback("hashchange", self.closure.as_ref().unchecked_ref());
        }
    }
}

/// Runs the client on the page's own thread.
pub(super) fn start(keeper: Keeper) {
    // A new address for the page that is open changes only what comes after its `#`.
    let weak: Weak<Shared> = Arc::downgrade(&keeper.shared);
    let turns = Closure::<dyn FnMut(Event)>::new(move |_| {
        if let Some(shared) = weak.upgrade() {
            shared.wake_keeper(false);
        }
    });
    let guard = if let Some(window) = web_sys::window()
        && window.add_event_listener_with_callback("hashchange", turns.as_ref().unchecked_ref()).is_ok()
    {
        Some(HashChangeGuard { closure: turns })
    } else {
        None
    };
    spawn_local(async move {
        let _guard = guard;
        keeper.keep().await;
    });
}

/// Opens the page anew, for the host that let it in now. Nothing after this runs.
async fn open_anew() {
    if let Some(window) = web_sys::window() {
        let _ = window.location().reload();
    }
    std::future::pending().await
}

/// Looks whether the host is still there, once the page is in front again. A socket takes what is
/// said to a host that is gone all the same, so the connection waits for an answer.
pub(super) fn awake(shared: Arc<Shared>) {
    let speaks = shared.out.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|out| out.send.is_some());
    if speaks {
        shared.looks.notify_one();
    } else {
        shared.wake_keeper(true);
    }
}

/// Where the answer to a call goes.
pub(super) type Reply = oneshot::Sender<Result<Value, String>>;

/// A page cannot stop to wait for an answer: it asks for one with [`answer`].
pub(super) fn ask(_: &Shared, _: Call, _: Duration) -> Result<Value, String> {
    Err("A browser cannot do that. Use the Icebow app.".to_owned())
}

pub(super) async fn answer(shared: Arc<Shared>, call: Call, timeout: Duration) -> Result<Value, String> {
    let (reply, answer) = oneshot::channel();
    if shared.awaited(call, Asking::Reply(reply)).is_none() {
        return Err(NOT_OPEN.to_owned());
    }
    tokio::select! {
        answer = answer => answer.map_err(|_| UNANSWERED.to_owned())?,
        () = sleep(timeout) => Err(NO_ANSWER.to_owned()),
    }
}

/// Where the page reaches the result that its host serves at a port of its own, which a browser
/// elsewhere has no way to.
pub(super) fn result_at(_: &Host, _: &Doors, _: u16, path: &str) -> Option<String> {
    let pass = PASS.with(|pass| pass.borrow().clone())?;
    Some(format!("{}/results/{pass}/{path}", web_sys::window()?.location().origin().ok()?))
}

impl Keeper {
    async fn keep(mut self) {
        if let Some(name) = self.kept().and_then(|home| icebow_link::host_name(home)) {
            emit(&self.hear, Update::Host(name));
        }
        self.emit_link(Link::Connecting);
        // The key of the address, until the host says what it is worth.
        let mut key = None;
        let mut failures: u32 = 0;
        while !self.closed() {
            let heard = self.shared.heard.load(Ordering::Relaxed);
            let link = self.connection(&mut key).await.unwrap_or_else(Link::Lost);
            // An unpaired page waits for its code, not for a host.
            let unpaired = link == Link::Unpaired;
            let delay = match self.ended(link, heard, &mut failures) {
                Next::Closed => return,
                Next::Again => continue,
                Next::After(delay) => delay,
            };
            let shared = self.shared.clone();
            tokio::select! {
                () = shared.woken.notified() => failures = 0,
                () = sleep(delay), if !unpaired => {}
            }
        }
    }

    async fn connection(&mut self, key: &mut Option<String>) -> Result<Link, String> {
        self.shared.subscribe_full.store(matches!(self.subscribe, SubscribeMode::Full), Ordering::Release);
        self.shared.subscribe_synced.store(false, Ordering::Release);
        let Host::Linked { home, name, .. } = self.host.clone() else { return Ok(Link::NoHost) };
        let code = self.shared.code.lock().unwrap_or_else(|p| p.into_inner()).take();
        let code = match code.map(|code| pair::given(&code)) {
            Some(Ok(Given::Near(code))) => Some(code.digits().to_owned()),
            Some(Ok(Given::Far(_))) => {
                emit(&self.hear, Update::Refused(pair::said(&PairError::NotFromHere)));
                None
            }
            Some(Err(why)) => {
                emit(&self.hear, Update::Refused(why));
                None
            }
            None => None,
        };
        if let Some(new) = key_of_address() {
            *key = Some(new);
        }
        // A browser that is known does not spend the key: the address may be opened in another.
        let (who, by) = match (code, icebow_link::kept(&home), &*key) {
            (Some(code), ..) => (json!({ "code": code, "name": name }), By::Code),
            (None, Some(kept), _) => (json!({ "secret": kept.secret }), By::Secret),
            (None, None, Some(key)) => (json!({ "key": key, "name": name }), By::Key),
            (None, None, None) => return Ok(Link::Unpaired),
        };
        let patience = self.watchdog.hello_timeout;
        let number = self.shared.conn_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1).max(1);
        let Some(mut socket) = Socket::open(number) else { return Ok(Link::Unreachable) };
        *self.shared.out.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(Out { send: None, hang_up: Arc::new(move || hang_up(number)) });
        if !matches!(socket.within(patience).await, Some(Came::Open)) || !Says(number).say(&who.to_string()) {
            return Ok(Link::Unreachable);
        }
        let Some(answer) = socket.text_within(patience).await else { return Ok(Link::Unreachable) };
        let answer: Answer = serde_json::from_str(&answer).map_err(|_| VERSIONS.to_owned())?;
        if !answer.let_in {
            let why = match by {
                By::Code => pair::said(&PairError::Wrong { left: answer.left.unwrap_or(0) }),
                By::Key => {
                    *key = None;
                    SPENT.to_owned()
                }
                By::Secret => {
                    icebow_link::unpair(&home);
                    self.start_over();
                    // The address may let it in anew.
                    if key.is_some() {
                        self.shared.again.store(true, Ordering::Relaxed);
                    }
                    return Ok(Link::Unpaired);
                }
            };
            emit(&self.hear, Update::Refused(why));
            return Ok(if icebow_link::paired(&home) { Link::Unreachable } else { Link::Unpaired });
        }
        *key = None;
        PASS.with(|pass| pass.replace(answer.pass));
        if let (Some(secret), Some(host), Some(device)) = (answer.secret, answer.host, answer.device) {
            icebow_link::keep(&home, &Kept { host, device, secret, name: None });
        }
        if icebow_link::opened_for_another() {
            open_anew().await;
        }
        let now = icebow_link::host_of(&home);
        if self.dialed.is_some() && self.dialed != now {
            self.start_over();
        }
        self.dialed = now;
        self.greet(&mut socket, patience).await?;
        if let Some(out) = self.shared.out.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            out.send = Some(Says(number));
        } else {
            return Err(UNANSWERED.into());
        }
        self.shared.heard.fetch_add(1, Ordering::Relaxed);
        self.begin()?;
        let mut parts = Parts::default();
        // A page is not told of a host that is gone without a word, as when the network changed or
        // this device slept, and the host's own asking never reaches a page: it asks one gone quiet.
        let (patience, shared) = (self.watchdog, self.shared.clone());
        let quiet = || patience.quiet(false, shared.background.load(Ordering::Acquire));
        let mut watched = Watched::since(wall_now_ms());
        // One rest at a time, however much comes during it.
        let mut rest = Box::pin(sleep(quiet()));
        loop {
            let happened = tokio::select! {
                biased;
                came = socket.comes.recv() => Happened::Came(came),
                () = shared.looks.notified() => Happened::Look,
                () = &mut rest => Happened::Rested,
            };
            let (resync, answer) = match happened {
                Happened::Came(None) => break,
                Happened::Came(Some(Came::Open)) => continue,
                Happened::Came(Some(Came::Text(text))) => {
                    watched.heard(wall_now_ms());
                    if let Some(frame) = parts.take_text(&text)? {
                        self.take(frame)?;
                    }
                    continue;
                }
                Happened::Look => {
                    watched.asked();
                    (true, ANSWERS)
                }
                Happened::Rested => match watched.rested(wall_now_ms(), quiet(), patience.keepalive_response) {
                    Rested::Wait(more) => {
                        rest = Box::pin(sleep(more));
                        continue;
                    }
                    Rested::Ask(answer) => (false, answer),
                    Rested::Gone => break,
                },
            };
            if matches!(shared.probe_connection(resync), BestEffortSend::Disconnected) {
                break;
            }
            rest = Box::pin(sleep(answer));
        }
        Err(LOST.to_owned())
    }

    /// Says hello, and takes in the host's.
    async fn greet(&mut self, socket: &mut Socket, patience: Duration) -> Result<(), String> {
        // What passes over a socket of a page is text, both ways.
        let ours = Hello::ours(env!("CARGO_PKG_VERSION")).without(Feature::Deflate);
        let hello = serde_json::to_string(&Frame::Hello(ours.clone())).map_err(|why| why.to_string())?;
        let asked_ms = wall_now_ms();
        if !Says(socket.number).say(&hello) {
            return Err(LOST.to_owned());
        }
        let theirs = socket.text_within(patience).await.ok_or(LOST)?;
        match serde_json::from_str(&theirs) {
            Ok(Frame::Hello(theirs)) if agree(&ours, &theirs).is_some() => {
                self.greeted(theirs.without(Feature::Deflate), asked_ms, wall_now_ms());
                Ok(())
            }
            Ok(Frame::Bye { reason }) => Err(reason),
            _ => Err(VERSIONS.to_owned()),
        }
    }
}
