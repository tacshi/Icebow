//! Tool calls on their way: how long one may wait, and how the agent calls one off.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc},
    time::Duration,
};

use icebow_link::reach_locally;
use icebow_proto::{Answer, Call, Frame, Hello, Reader, agree, try_encode_wire};
use serde_json::Value;

/// How many of an agent's tool calls run at once. The rest wait their turn.
const MOST_AT_ONCE: usize = 32;

const USUAL_WAIT: u64 = 50;
/// Agents give up on a tool call after three minutes, and some end their turn with it. A call that
/// waits for something says how it stands well before that, and can be made again.
pub(crate) const LONGEST_WAIT: u64 = 120;
const ANSWERS_WITHIN: Duration = Duration::from_secs(120);
/// What the host may take besides a wait, as to reach another computer first.
const ANSWERS_AFTER: Duration = Duration::from_secs(50);
/// No answer comes after this, whatever it was for: the agent would have given up.
const ANSWERS_AT_LAST: Duration = Duration::from_secs(170);

/// How long a tool call that asked to wait `seconds` does: the usual while where it named none.
pub(crate) fn waits_for(seconds: u64) -> Duration {
    Duration::from_secs(if seconds == 0 { USUAL_WAIT } else { seconds.min(LONGEST_WAIT) })
}

/// The `seconds` that a tool call was `given` to wait, as the host is asked them.
pub(super) fn seconds(given: &Value) -> u64 {
    waits_for(given["seconds"].as_u64().unwrap_or(0)).as_secs()
}

/// How `seconds` is told to agents in a tool's schema.
pub(super) fn seconds_schema() -> Value {
    serde_json::json!({
        "type": "integer",
        "description": format!("Max wait (default {USUAL_WAIT}, max {LONGEST_WAIT}).")
    })
}

/// How long the host has to answer `call`, for which it may wait `seconds`. What the person may have to
/// allow first has all the time there is: hung up on, it would end with the card still open.
fn answers_within(call: &Call, seconds: u64) -> Duration {
    match call {
        Call::Consult(_)
        | Call::PluginToolCall { .. }
        | Call::RexSend { .. }
        | Call::RexStart { .. }
        | Call::StartDevServer { .. } => ANSWERS_AT_LAST,
        _ => (Duration::from_secs(seconds) + ANSWERS_AFTER).min(ANSWERS_AT_LAST),
    }
}

enum Told {
    Answer(Result<Value, String>),
    CalledOff,
}

enum Standing {
    /// Where the host is asked now, if it is.
    Goes(Option<mpsc::Sender<Told>>),
    CalledOff,
}

/// One tool call, and its way to the host.
pub(super) struct ToolCall {
    home: PathBuf,
    standing: Mutex<Standing>,
}

/// Ends the connection it is for, and with it what the host still does for it.
struct Line(Box<dyn Fn() + Send + Sync>);

impl Drop for Line {
    fn drop(&mut self) {
        (self.0)();
    }
}

impl ToolCall {
    pub(super) fn new(home: &Path) -> Arc<Self> {
        Arc::new(Self { home: home.to_owned(), standing: Mutex::new(Standing::Goes(None)) })
    }

    pub(super) fn home(&self) -> &Path {
        &self.home
    }

    fn standing(&self) -> MutexGuard<'_, Standing> {
        self.standing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn call_off(&self) {
        if let Standing::Goes(Some(asking)) = std::mem::replace(&mut *self.standing(), Standing::CalledOff) {
            let _ = asking.send(Told::CalledOff);
        }
    }

    pub(super) fn is_called_off(&self) -> bool {
        matches!(*self.standing(), Standing::CalledOff)
    }

    pub(super) fn ask(&self, call: Call) -> Result<Value, String> {
        self.ask_within(call, ANSWERS_WITHIN)
    }

    /// Asks the host something that it may take `seconds` to answer.
    pub(super) fn ask_waiting(&self, call: Call, seconds: u64) -> Result<Value, String> {
        let time = answers_within(&call, seconds);
        self.ask_within(call, time)
    }

    /// Asks the host on a connection that ends with the answer, after `time`, or once the agent
    /// calls this off.
    fn ask_within(&self, call: Call, time: Duration) -> Result<Value, String> {
        let called_off = || "The call was called off.".to_owned();
        let (tells, told) = mpsc::channel();
        match &mut *self.standing() {
            Standing::CalledOff => return Err(called_off()),
            Standing::Goes(asking) => *asking = Some(tells.clone()),
        }
        let mut line = reach_locally(&self.home)
            .map_err(|_| "Icebow\u{2019}s host is not running on this computer.".to_owned())?;
        let _line = Line(std::mem::replace(&mut line.hang_up, Box::new(|| {})));
        std::thread::spawn(move || tells.send(Told::Answer(answer(line, call))));
        match told.recv_timeout(time) {
            Ok(Told::Answer(answer)) => answer,
            Ok(Told::CalledOff) => Err(called_off()),
            Err(_) => Err("Icebow\u{2019}s host did not answer in time. Try again.".to_owned()),
        }
    }
}

fn answer(mut line: icebow_link::Line, call: Call) -> Result<Value, String> {
    let lost = || "The connection to the host was lost.".to_owned();
    let mut send = |frame: &Frame| {
        let frame = serde_json::to_value(frame).map_err(|why| why.to_string())?;
        let wire = try_encode_wire(&frame, false).map_err(|why| why.to_string())?;
        line.write.write_all(&wire).map_err(|_| lost())
    };
    let ours = Hello::ours(env!("CARGO_PKG_VERSION"));
    send(&Frame::Hello(ours.clone()))?;
    let mut asked = Some(call);
    let (mut reader, mut joined, mut chunk) = (Reader::default(), String::new(), [0; 16 * 1024]);
    loop {
        while let Some(frame) = reader.next_frame_typed::<Frame>().map_err(|why| why.to_string())? {
            let frame = match frame {
                Frame::ResponsePart { text, last } => {
                    joined.push_str(&text);
                    if !last {
                        continue;
                    }
                    serde_json::from_str(&std::mem::take(&mut joined)).map_err(|why| why.to_string())?
                }
                frame => frame,
            };
            match frame {
                Frame::Hello(theirs) if agree(&ours, &theirs).is_some() => {
                    if let Some(call) = asked.take() {
                        send(&Frame::Req { id: 1, call })?;
                    }
                }
                Frame::Hello(_) => {
                    return Err("Icebow\u{2019}s host on this computer is another version. Restart it.".to_owned());
                }
                Frame::Res { answer: Answer::Ok(value), .. } => return Ok(value),
                Frame::Res { answer: Answer::Error(why), .. } | Frame::Bye { reason: why } => return Err(why),
                _ => {}
            }
        }
        match line.read.read(&mut chunk) {
            Ok(0) | Err(_) => return Err(lost()),
            Ok(read) => reader.feed(&chunk[..read]),
        }
    }
}

/// An agent's tool calls that are not over.
#[derive(Default)]
pub(super) struct ToolCalls {
    going: Mutex<Going>,
    changed: Condvar,
}

#[derive(Default)]
struct Going {
    running: usize,
    /// Each with the id the agent gave it, oldest first.
    calls: Vec<(Option<String>, Arc<ToolCall>)>,
}

/// The turn of one call, until it is over.
pub(super) struct Turn<'a>(&'a ToolCalls);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.going().running -= 1;
        self.0.changed.notify_all();
    }
}

impl ToolCalls {
    fn going(&self) -> MutexGuard<'_, Going> {
        self.going.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn begun(&self, home: &Path, id: Option<&str>) -> Arc<ToolCall> {
        let call = ToolCall::new(home);
        self.going().calls.push((id.map(str::to_owned), call.clone()));
        call
    }

    /// Waits until fewer than the most run at once. `None` if the agent calls `call` off before.
    pub(super) fn turn_of(&self, call: &ToolCall) -> Option<Turn<'_>> {
        let full = |going: &mut Going| going.running >= MOST_AT_ONCE && !call.is_called_off();
        let mut going = self.changed.wait_while(self.going(), full).unwrap_or_else(PoisonError::into_inner);
        if call.is_called_off() {
            return None;
        }
        going.running += 1;
        Some(Turn(self))
    }

    pub(super) fn call_off(&self, id: &str) {
        let going = self.going();
        if let Some((_, call)) = going.calls.iter().rfind(|(known, _)| known.as_deref() == Some(id)) {
            call.call_off();
            self.changed.notify_all();
        }
    }

    /// Calls off all there are, as the agent is gone and nobody will hear what comes of them.
    pub(super) fn call_off_all(&self) {
        for (_, call) in &self.going().calls {
            call.call_off();
        }
        self.changed.notify_all();
    }

    pub(super) fn over(&self, call: &Arc<ToolCall>) {
        self.going().calls.retain(|(_, known)| !Arc::ptr_eq(known, call));
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashSet,
        io::{BufRead, BufReader, PipeReader, PipeWriter, Write},
        path::{Path, PathBuf},
        sync::mpsc,
        time::Duration,
    };

    use icebow_link::{Local, open_locally};
    use icebow_proto::{Answer, Call, ConsultSidecar, Frame, Hello, Reader, try_encode_wire};
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::{super::serve_on, LONGEST_WAIT, MOST_AT_ONCE, answers_within, seconds, waits_for};

    const SOON: Duration = Duration::from_secs(10);

    #[derive(Debug, PartialEq)]
    enum Heard {
        Waits(String),
        Busy(bool),
        HungUp(String),
    }

    /// A host that says when a wait begins and ends, and never answers one.
    struct Host {
        home: PathBuf,
        heard: mpsc::Receiver<Heard>,
        /// What came before it was asked for.
        early: Vec<Heard>,
        _runtime: tokio::runtime::Runtime,
    }

    impl Host {
        fn new(name: &str) -> Self {
            let home = std::env::temp_dir().join(format!("icebow-tool-calls-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let (tells, heard) = mpsc::channel();
            let _entered = runtime.enter();
            let door = open_locally(&home, Local::Loopback).unwrap();
            runtime.spawn(door.answer(move |mut hears, mut says, _| {
                let tells = tells.clone();
                tokio::spawn(async move {
                    let mut reader = Reader::default();
                    let mut waits = None;
                    let mut chunk = [0; 4096];
                    loop {
                        while let Some(value) = reader.next_frame().unwrap() {
                            let answer = match serde_json::from_value(value).unwrap() {
                                Frame::Hello(_) => Frame::Hello(Hello::ours("test")),
                                Frame::Req { call: Call::AwaitErrand { errand, .. }, .. } => {
                                    waits = Some(errand.clone());
                                    tells.send(Heard::Waits(errand)).unwrap();
                                    continue;
                                }
                                Frame::Req { id, call } => {
                                    if let Call::Busy { text, .. } = call {
                                        tells.send(Heard::Busy(text.is_some())).unwrap();
                                    }
                                    Frame::Res { id, answer: Answer::Ok(Value::Null) }
                                }
                                other => panic!("{other:?}"),
                            };
                            let wire = try_encode_wire(&serde_json::to_value(answer).unwrap(), false).unwrap();
                            says.write_all(&wire).await.unwrap();
                            says.flush().await.unwrap();
                        }
                        match hears.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(read) => reader.feed(&chunk[..read]),
                        }
                    }
                    if let Some(errand) = waits {
                        let _ = tells.send(Heard::HungUp(errand));
                    }
                });
            }));
            Self { home, heard, early: Vec::new(), _runtime: runtime }
        }

        fn hears(&mut self, what: &Heard) {
            if let Some(at) = self.early.iter().position(|heard| heard == what) {
                self.early.remove(at);
                return;
            }
            loop {
                match self.heard.recv_timeout(SOON) {
                    Ok(heard) if heard == *what => return,
                    Ok(heard) => self.early.push(heard),
                    Err(_) => panic!("the host never heard {what:?}, but {:?}", self.early),
                }
            }
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    struct Agent {
        says: Option<PipeWriter>,
        hears: BufReader<PipeReader>,
        serves: Option<std::thread::JoinHandle<()>>,
    }

    impl Agent {
        fn of(home: &Path) -> Self {
            let (stdin, says) = std::io::pipe().unwrap();
            let (hears, stdout) = std::io::pipe().unwrap();
            let home = home.to_owned();
            let serves = std::thread::spawn(move || {
                serve_on(&home, "w-caller", HashSet::new(), BufReader::new(stdin), stdout);
            });
            Self { says: Some(says), hears: BufReader::new(hears), serves: Some(serves) }
        }

        fn say(&mut self, message: &Value) {
            writeln!(self.says.as_mut().unwrap(), "{message}").unwrap();
        }

        fn waits_for(&mut self, id: u64, errand: &str) {
            let params = json!({ "name": "wait_for_session", "arguments": { "errand": errand, "seconds": 100 } });
            self.say(&json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params }));
        }

        fn calls_off(&mut self, id: u64) {
            let params = json!({ "requestId": id, "reason": "timed out" });
            self.say(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": params }));
        }

        fn next_answer(&mut self) -> Value {
            let mut line = String::new();
            self.hears.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn leaves(mut self) {
            drop(self.says.take());
            self.serves.take().unwrap().join().unwrap();
        }
    }

    #[test]
    fn a_wait_ends_before_any_agent_gives_up_on_its_tool_call() {
        assert_eq!(waits_for(0), Duration::from_secs(50));
        assert_eq!(waits_for(600), Duration::from_secs(120));
        assert_eq!(seconds(&json!({ "seconds": 600 })), 120);
        assert_eq!(seconds(&json!({ "seconds": 7 })), 7);
        assert_eq!(seconds(&json!({})), 50);
        for tool in super::super::schema::tools().as_array().unwrap() {
            let told = tool.to_string();
            assert!(!told.contains("max 600") && !told.contains("default 60"), "{told}");
        }
    }

    #[test]
    fn what_the_person_may_have_to_allow_first_is_waited_for_as_long_as_the_card_is_open() {
        let consult = Call::Consult(ConsultSidecar { wait_seconds: Some(0), ..ConsultSidecar::default() });
        assert!(answers_within(&consult, 0) > Duration::from_secs(LONGEST_WAIT));
        assert_eq!(answers_within(&Call::AwaitErrand { errand: "e".into(), wait: 50 }, 50), Duration::from_secs(100));
    }

    #[test]
    fn a_call_the_agent_calls_off_ends_at_once_on_the_host_too_and_is_not_answered() {
        let mut host = Host::new("off");
        let mut agent = Agent::of(&host.home);
        agent.waits_for(1, "e1");
        host.hears(&Heard::Waits("e1".into()));
        agent.calls_off(1);
        host.hears(&Heard::HungUp("e1".into()));
        host.hears(&Heard::Busy(false));
        agent.say(&json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }));
        assert_eq!(agent.next_answer()["id"], 2, "a call called off gets no answer");
        agent.leaves();
    }

    #[test]
    fn an_agent_that_is_gone_leaves_no_call_behind() {
        let mut host = Host::new("gone");
        let mut agent = Agent::of(&host.home);
        for errand in ["e1", "e2"] {
            // The second takes the first one's id while that still waits.
            agent.waits_for(1, errand);
            host.hears(&Heard::Waits(errand.into()));
        }
        let serves = agent.serves.take().unwrap();
        drop(agent.says.take());
        for errand in ["e1", "e2"] {
            host.hears(&Heard::HungUp(errand.into()));
        }
        serves.join().unwrap();
    }

    #[test]
    fn calls_wait_their_turn_without_keeping_the_agent_from_calling_one_off() {
        let mut host = Host::new("full");
        let mut agent = Agent::of(&host.home);
        let most = MOST_AT_ONCE as u64;
        for id in 0..most {
            agent.waits_for(id, &format!("e{id}"));
            host.hears(&Heard::Waits(format!("e{id}")));
        }
        agent.waits_for(most, "never begun");
        agent.waits_for(most + 1, "next");
        agent.calls_off(most);
        agent.calls_off(0);
        host.hears(&Heard::Waits("next".into()));
        for id in 1..=most + 1 {
            agent.calls_off(id);
        }
        agent.leaves();
    }
}
