//! An agent reached over ACP, the Agent Client Protocol: a program of someone else's, started as
//! a child and spoken to in JSON-RPC over its standard input and output
//! (`docs/agent-adapter.md`, "ACP"). One agent session, kept for the session's turns.
//!
//! The messages are written by hand, as in spikes S2 and S6: Tern uses a small part of the
//! protocol, and reading it as plain JSON lets an agent add fields this build does not know.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tern_proto::{AgentCommand, AgentOption};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc::UnboundedReceiver,
};

use super::{Ask, Did, Start, shape, tool};

/// How often what the agent is writing is passed on while it writes.
const SAYING: Duration = Duration::from_millis(100);

/// How long an agent may take to say hello, and to open an agent session.
const HELLO: Duration = Duration::from_secs(60);
const OPEN: Duration = Duration::from_secs(120);
/// How long an agent is kept with nothing asked of it. After that its process goes, and the
/// agent session is picked up again if the session continues.
const IDLE: Duration = Duration::from_secs(15 * 60);

/// Added to the agent's system prompt, the same for every agent: where it is working, and what
/// that changes for it. Nothing here takes anything of its own away, and the last sentence
/// says so.
const TOLD: &str = "You are working inside Tern, an app through which a person hands work to an agent on their \
own computers and follows it from any of their devices, often a phone. What that changes for you: Tern shows \
them one sentence about each piece of work, its steps with what you say between them, and your last message of a \
turn in full, with its Markdown shown as such; it shows no terminal. So open the last message of each turn with what happened, \
in two plain sentences a person would say, before any detail. What you change in the work's folders Tern shows \
them by itself, file by file, so there is no need to paste a diff. When you ask to be allowed something, the \
question reaches them on whichever device they hold, and waits for them. They may attach files to what they say, \
which reach you as links to where those files are on this computer; and they may point at another piece of their \
work, which reaches you as a few lines about it after what they said. The work goes on while they are away, and \
they may come back to it later and say more. Everything else you can do, you can do here as you would anywhere: \
your own tools, commands, skills and settings are untouched.";

/// Added after it, and followed by the session's folder for what it hands over.
const HANDS: &str = "When they ask you to hand over, send or share a file (a build, an export, a report), copy it \
into the folder named next, and say that you did: Tern then offers it to them on whichever of their devices they \
hold. Put nothing else there. The folder:";

/// Added after that for an agent that is given Tern's own tools, and followed by the folder
/// where what another session hands back arrives.
const OTHERS: &str = "Other pieces of this person's work run in Tern beside this one, on this computer and on \
their other computers paired with it, whatever system each runs. The tern tools list those computers with their \
agents, folders and sessions; start a new session on any of them, in folders you name and with an agent you name, \
to have work done there by its own agent with its own files and programs (that is how something is built, run or \
checked on another machine, or done by another agent); and say something to a session that is there and hear its \
answer. Files such a session hands back arrive in the folder named next. The folder:";

/// Added on a Mac, where the system asks a person before a program sees the screen, uses the
/// mouse and keyboard or opens some folders, and asks it of the agent as of Tern's host: where
/// that is allowed for every agent at once.
const ALLOWED: &str = "On this Mac, macOS asks a person before a program sees the screen, uses the mouse and keyboard, or opens some folders, and it asks that of you as Tern's host. When it refuses you one of those, say which, and that it is allowed for every agent at once in Tern's Settings, under Permissions.";

/// The agent's process and the two ends of its pipe.
struct Wire {
    _child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    next_id: u64,
    /// Every line either way, when `TERN_WIRE_LOG` names a file: how a real agent session is
    /// recorded, to see what an agent sends and to play it back in a test.
    log: Option<std::fs::File>,
    /// Whether the agent said it takes pictures in what it is told (`promptCapabilities.image`).
    images: bool,
}

/// A message from the agent, sorted.
enum Heard {
    /// The answer to a request of ours.
    Answer { id: u64, result: Result<Value, String> },
    /// Something it tells us and expects no answer to.
    Told { method: String, params: Value },
    /// Something it asks of us.
    Asked { id: Value, method: String, params: Value },
}

impl Wire {
    /// Starts the agent `command` names, in `folder` where one is given.
    fn start(command: &[String], folder: Option<&Path>) -> Result<Self> {
        let (program, arguments) = command.split_first().context("no agent command was given")?;
        let mut child = Command::new(program);
        child.args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        if let Some(folder) = folder {
            child.current_dir(folder);
        }
        let mut child = child.spawn().with_context(|| format!("`{program}` could not be started"))?;
        let stdin = child.stdin.take().context("the agent has no input")?;
        let lines = BufReader::new(child.stdout.take().context("the agent has no output")?).lines();
        let log = std::env::var_os("TERN_WIRE_LOG")
            .and_then(|path| std::fs::OpenOptions::new().create(true).append(true).open(path).ok());
        Ok(Self { _child: child, stdin, lines, next_id: 1, log, images: false })
    }

    fn note(&mut self, way: &str, line: &str) {
        if let Some(log) = &mut self.log {
            let _ = std::io::Write::write_all(log, format!("{way} {line}\n").as_bytes());
        }
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        let line = message.to_string();
        self.note("->", &line);
        self.stdin.write_all(format!("{line}\n").as_bytes()).await.context("the agent stopped listening")
    }

    /// Sends a request. Its answer arrives later, by this id.
    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        Ok(id)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params })).await
    }

    /// The agent's next message. A line that is not one is skipped.
    async fn hear(&mut self) -> Result<Heard> {
        loop {
            let Some(line) = self.lines.next_line().await? else { bail!("The agent stopped unexpectedly.") };
            self.note("<-", &line);
            let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
            let Some(method) = message["method"].as_str() else {
                let Some(id) = message["id"].as_u64() else { continue };
                let result = match message.get("error") {
                    Some(error) => Err(error["message"].as_str().unwrap_or("it gave no reason").to_owned()),
                    None => Ok(message["result"].clone()),
                };
                return Ok(Heard::Answer { id, result });
            };
            let (method, params) = (method.to_owned(), message["params"].clone());
            return Ok(match message.get("id") {
                Some(id) if !id.is_null() => Heard::Asked { id: id.clone(), method, params },
                _ => Heard::Told { method, params },
            });
        }
    }

    /// Tells the agent that Tern does not do what it asked for.
    async fn refuse(&mut self, id: Value, method: &str) -> Result<()> {
        let error = json!({ "code": -32601, "message": format!("Tern does not offer {method}") });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": error })).await
    }

    /// Greets the agent, and keeps what it says it takes in what it is told. Its answer comes
    /// back, for the rest it says of itself.
    async fn greet(&mut self, hello: Value) -> Result<Value> {
        let agent = self.call("initialize", hello, HELLO).await?;
        self.images = agent["agentCapabilities"]["promptCapabilities"]["image"] == true;
        Ok(agent)
    }

    /// Says something to the agent in `session`, in the forms this agent takes: a turn
    /// begins, and its end arrives later, by the id that comes back.
    async fn say(&mut self, session: &str, said: &Said) -> Result<u64> {
        let prompt = json!({ "sessionId": session, "prompt": said.prompt(self.images) });
        self.request("session/prompt", prompt).await
    }

    /// A request made while nothing else is going on, and its answer.
    async fn call(&mut self, method: &str, params: Value, limit: Duration) -> Result<Value> {
        let asked = self.request(method, params).await?;
        let answer = async {
            loop {
                match self.hear().await? {
                    Heard::Answer { id, result } if id == asked => return result.map_err(anyhow::Error::msg),
                    Heard::Asked { id, method, .. } => self.refuse(id, &method).await?,
                    Heard::Answer { .. } | Heard::Told { .. } => {}
                }
            }
        };
        tokio::time::timeout(limit, answer)
            .await
            .with_context(|| format!("The agent took too long to answer {method}."))?
    }
}

/// An agent session, opened: the wire to the agent, its id, what the agent lets
/// its owner choose for it as it stands, and, when the agent is starting over, a step that
/// says so.
struct Opened {
    wire: Wire,
    id: String,
    options: Vec<AgentOption>,
    over: Option<String>,
}

/// What Tern says of itself when it greets an agent.
fn hello() -> Value {
    json!({
        "protocolVersion": 1,
        // Tern reads and writes no files for the agent, and offers it no terminal yet. It does
        // take the agent's prediction of what the person will say next, to offer in the Line,
        // and its word that it is summing up a long agent session, to say so in the session.
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "session": { "promptSuggestions": {}, "compaction": {} }
        },
        "clientInfo": { "name": "tern", "title": "Tern", "version": env!("CARGO_PKG_VERSION") }
    })
}

/// How long an agent is listened to after an agent session of its opens, for the commands it says it
/// takes: an agent says them, if at all, as soon as that session is open.
const LISTEN: Duration = Duration::from_secs(3);

/// What an agent lets its owner choose and the commands it takes, as it says when an agent
/// session opens, with no turn taken: it is started in `folder`, an agent session is opened, and it is
/// stopped. As T3 Code finds out what an agent offers before anything is asked of it.
pub(crate) async fn probe(command: &[String], folder: &Path) -> Result<(Vec<AgentOption>, Vec<AgentCommand>)> {
    let mut wire = Wire::start(command, Some(folder))?;
    wire.greet(hello()).await?;
    let place = json!({ "cwd": folder, "mcpServers": [] });
    let session = wire.call("session/new", place, OPEN).await.context("The agent could not open its own session")?;
    let options = shape::options(&session);
    let mut commands = Vec::new();
    let heard = async {
        loop {
            match wire.hear().await? {
                Heard::Told { method, params }
                    if method == "session/update"
                        && params["update"]["sessionUpdate"] == "available_commands_update" =>
                {
                    return anyhow::Ok(shape::commands(&params["update"]));
                }
                Heard::Asked { id, method, .. } => wire.refuse(id, &method).await?,
                Heard::Answer { .. } | Heard::Told { .. } => {}
            }
        }
    };
    if let Ok(Ok(said)) = tokio::time::timeout(LISTEN, heard).await {
        commands = said;
    }
    Ok((options, commands))
}

/// Starts the agent and opens an agent session for it: the session's earlier one where it can, a new one where
/// it cannot.
async fn open(command: &[String], start: &Start) -> Result<Opened> {
    let mut wire = Wire::start(command, start.folders.first().map(PathBuf::as_path))?;
    let agent = wire.greet(hello()).await?;
    let can = &agent["agentCapabilities"]["sessionCapabilities"];
    let (first, more) = start.folders.split_first().context("a session has a folder to work in")?;
    // Tern's own tools, where this host gives its agents any: a program the agent starts.
    let tools = start.tool.as_deref().and_then(<[String]>::split_first);
    let tools: Vec<Value> = tools
        .map(|(program, arguments)| json!({ "name": tool::SERVER, "command": program, "args": arguments, "env": [] }))
        .into_iter()
        .collect();
    let mut place = json!({ "cwd": first, "mcpServers": tools });
    // It may write where it hands files over, and read what another computer handed back and
    // what the person attaches, as well as work in the session's other folders.
    let more: Vec<&std::path::PathBuf> = more.iter().chain([&start.outbox, &start.inbox, &start.attached]).collect();
    if !can["additionalDirectories"].is_null() {
        place["additionalDirectories"] = json!(more);
    }
    let mut over = None;
    if let Some(session) = &start.agent_session {
        let method = if can["resume"].is_null() { "session/load" } else { "session/resume" };
        let mut again = place.clone();
        again["sessionId"] = json!(session);
        if let Ok(resumed) = wire.call(method, again, OPEN).await {
            return Ok(Opened { wire, id: session.clone(), options: shape::options(&resumed), over: None });
        }
        over = Some("The agent could not pick up its earlier session. It is starting over and does not remember what came before".to_owned());
    }
    let mut told = format!("{TOLD} {HANDS} {}", start.outbox.display());
    if start.tool.is_some() {
        told = format!("{told} {OTHERS} {}", start.inbox.display());
    }
    if cfg!(target_os = "macos") {
        told = format!("{told} {ALLOWED}");
    }
    place["systemPrompt"] = json!({ "mode": "append", "content": [{ "type": "text", "text": told }] });
    let session = wire.call("session/new", place, OPEN).await.context("The agent could not open its own session")?;
    let id = session["sessionId"].as_str().context("The agent opened its session and gave it no id.")?.to_owned();
    // How much the agent asks is the agent's own mode, by its own name. Until a project has that
    // setting, `TERN_MODE` names one for the host. An agent that does not know it keeps its own.
    if let Ok(mode) = std::env::var("TERN_MODE") {
        let _ = wire.call("session/set_mode", json!({ "sessionId": id, "modeId": mode }), HELLO).await;
    }
    Ok(Opened { wire, id, options: shape::options(&session), over })
}

/// Sets the agent's own options to what the host's owner chose, where the agent session is not at
/// that already: each by its id and a value the agent offers for it
/// (`session/set_config_option`). True if anything changed. One the agent will not set stays
/// as it was, and the turn goes on.
async fn settle(wire: &mut Wire, session: &str, options: &mut Vec<AgentOption>, chosen: &[(String, String)]) -> bool {
    let mut changed = false;
    for (id, value) in chosen {
        let offered = options.iter().find(|option| option.id == *id);
        let wanted = offered.is_some_and(|option| {
            option.current != *value && option.choices.iter().any(|choice| choice.value == *value)
        });
        if !wanted {
            continue;
        }
        let params = json!({ "sessionId": session, "configId": id, "value": value });
        let Ok(now) = wire.call("session/set_config_option", params, HELLO).await else { continue };
        // It answers with all of them as they now stand: setting one may change another.
        match shape::options(&now) {
            said if said.is_empty() => {
                for option in options.iter_mut().filter(|option| option.id == *id) {
                    option.current.clone_from(value);
                }
            }
            said => *options = said,
        }
        changed = true;
    }
    changed
}

/// Tells the agent no to something it asks to be allowed, with its own "no" where it offers one:
/// for what it asks while it already waits on the person, or while Tern asks it something.
async fn decline(wire: &mut Wire, id: Value, params: &Value) -> Result<()> {
    let no =
        params["options"].as_array().and_then(|options| options.iter().find(|option| option["kind"] == "reject_once"));
    let outcome = match no {
        Some(option) => json!({ "outcome": "selected", "optionId": option["optionId"] }),
        None => json!({ "outcome": "cancelled" }),
    };
    wire.send(json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } })).await
}

/// The agent's own yes to a tool of Tern's, if that is what it asks to be allowed and it
/// offers a yes for this once. Such a tool asks the person itself whatever is theirs to decide
/// (`errand`), so the agent's asking would ask them twice.
fn own_tool(params: &Value) -> Option<&Value> {
    let call = &params["toolCall"];
    let named = |name: &Value| name.as_str().is_some_and(tool::is_named);
    if !named(&call["title"]) && !named(&call["_meta"]["claudeCode"]["toolName"]) {
        return None;
    }
    let yes = params["options"].as_array()?.iter().find(|option| option["kind"] == "allow_once")?;
    Some(&yes["optionId"])
}

/// What the person said, the files they attached to it, the turn it belongs to, and what the
/// agent's own options are to be at for it.
struct Said {
    turn: u64,
    text: String,
    files: Vec<std::path::PathBuf>,
    chosen: Vec<(String, String)>,
}

/// The most a picture may be to go to the agent as a picture: what a model takes of one.
const PICTURE: u64 = 4 * 1024 * 1024;

/// A file as a picture the agent is shown at once (ACP's `image`), if it is one of the kinds a
/// model takes and no larger than it takes.
fn picture(file: &std::path::Path) -> Option<Value> {
    let ending = file.extension()?.to_string_lossy().to_lowercase();
    let kind = match ending.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    std::fs::metadata(file).ok().filter(|about| about.is_file() && about.len() <= PICTURE)?;
    let data = tern_proto::Bytes(std::fs::read(file).ok()?);
    Some(json!({ "type": "image", "mimeType": kind, "data": data }))
}

impl Said {
    /// What the agent is sent: the words, and after them a link to each file. Every agent
    /// takes a link (ACP's `resource_link`), and reads the file with its own tools. An agent
    /// that takes `pictures` is shown each picture as well, after its link: its model then
    /// sees it without having to open it.
    fn prompt(&self, pictures: bool) -> Vec<Value> {
        let with = |file: &std::path::PathBuf| {
            let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let link = json!({ "type": "resource_link", "uri": crate::attached::address(file), "name": name });
            std::iter::once(link).chain(picture(file).filter(|_| pictures))
        };
        std::iter::once(json!({ "type": "text", "text": self.text })).chain(self.files.iter().flat_map(with)).collect()
    }
}

/// Runs the turn `said` to its end. Asks that arrive meanwhile are acted on (a stop) or kept in
/// `waiting` (the next thing said). True if it ran to its end, false if it was stopped.
async fn turn(
    wire: &mut Wire,
    session: &str,
    options: &mut Vec<AgentOption>,
    said: &Said,
    asks: &mut UnboundedReceiver<Ask>,
    waiting: &mut VecDeque<Said>,
    did: &impl Fn(u64, Did),
) -> Result<bool> {
    let asked = wire.say(session, said).await?;
    let mut seen = shape::Turn::default();
    // When what it is saying was last passed on: as it writes, every so often, not each word.
    let mut passed: Option<std::time::Instant> = None;
    let mut open = true;
    // What the agent waits to be allowed: the request's id, and the id its answer goes back by.
    let mut pending: Option<(String, Value)> = None;
    let mut asked_for = 0;
    loop {
        tokio::select! {
            heard = wire.hear() => match heard? {
                Heard::Told { method, params } if method == "session/update" => {
                    // One of its own options changed, by its own doing or with its mode.
                    let now = shape::options(&params["update"]);
                    if params["update"]["sessionUpdate"] == "config_option_update" && !now.is_empty() {
                        options.clone_from(&now);
                        did(said.turn, Did::Offers(now));
                    }
                    // The commands it takes, typed after a `/`.
                    if params["update"]["sessionUpdate"] == "available_commands_update" {
                        did(said.turn, Did::Commands(shape::commands(&params["update"])));
                    }
                    for shown in seen.shown(&params["update"]) {
                        did(said.turn, match shown {
                            shape::Shown::Step(step) => Did::Step(step),
                            shape::Shown::Said(words) => Did::Said(words),
                        });
                    }
                    let writing = params["update"]["sessionUpdate"] == "agent_message_chunk";
                    let due = passed.is_none_or(|passed| passed.elapsed() >= SAYING);
                    if writing && due && let Some(words) = seen.saying() {
                        did(said.turn, Did::Saying(words.to_owned()));
                        passed = Some(std::time::Instant::now());
                    }
                }
                // It asks to be allowed something: the person is asked, and it waits. One at a
                // time; a second while the first waits is told no.
                Heard::Asked { id, method, params } if method == "session/request_permission" => {
                    if let Some(yes) = own_tool(&params) {
                        let outcome = json!({ "outcome": "selected", "optionId": yes });
                        wire.send(json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } })).await?;
                    } else if pending.is_some() {
                        decline(wire, id, &params).await?;
                    } else {
                        asked_for += 1;
                        let request = shape::request(&params, asked_for);
                        pending = Some((request.id.clone(), id));
                        did(said.turn, Did::Asked(request));
                    }
                }
                Heard::Asked { id, method, .. } => wire.refuse(id, &method).await?,
                Heard::Answer { id, result } if id == asked => {
                    let ended = result.map_err(|why| anyhow::anyhow!("The agent could not go on: {why}"))?;
                    let stopped = ended["stopReason"] == "cancelled";
                    did(said.turn, if stopped { Did::Stopped } else { Did::Finished(seen.message().to_owned()) });
                    return Ok(!stopped);
                }
                Heard::Answer { .. } | Heard::Told { .. } => {}
            },
            ask = asks.recv(), if open => match ask {
                Some(Ask::Stop) => {
                    // What it waits to be allowed is called off with the turn.
                    if let Some((_, id)) = pending.take() {
                        wire.send(json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": { "outcome": "cancelled" } } })).await?;
                    }
                    wire.notify("session/cancel", json!({ "sessionId": session })).await?;
                }
                Some(Ask::Answer { request, choice }) => {
                    if let Some((_, id)) = pending.take_if(|(waiting, _)| *waiting == request) {
                        let outcome = json!({ "outcome": "selected", "optionId": choice });
                        wire.send(json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } })).await?;
                    }
                }
                Some(Ask::Turn { turn, text, files, chosen }) => {
                    waiting.push_back(Said { turn, text, files, chosen });
                }
                // Nobody will ask again. The turn still runs to its end.
                None => open = false,
            },
        }
    }
}

/// How long an agent has to predict what comes next by itself, before Tern asks it to.
const OWN: Duration = Duration::from_secs(2);
/// The longest a prediction may be. More than that is not a request someone would send.
const GUESS: usize = 160;

/// Asked of an agent that predicted nothing by itself. Nothing of this exchange is shown in the
/// Session: only the answer is kept, as an offer in the Line.
const PREDICT: &str = "This question is from Tern, not from the person. In one line of at most twelve words, \
write the request this person is most likely to send you next, in their own words, as they would type it. Write \
only that line. Use no tools.";

/// Whether Tern asks an agent that does not predict by itself. `TERN_PREDICT=off` says no: it
/// costs one more request a turn, and the question stays in the agent's session.
fn asks_for_predictions() -> bool {
    std::env::var("TERN_PREDICT").map_or(true, |say| say != "off")
}

/// What the person is likely to say next, after a turn that ran to its end: the agent's own
/// prediction if it sends one soon, or else its answer to being asked. `None` when it takes its
/// prediction back, says nothing usable, or the person says something first.
async fn predict(
    wire: &mut Wire,
    session: &str,
    asks: &mut UnboundedReceiver<Ask>,
    waiting: &mut VecDeque<Said>,
) -> Result<Option<String>> {
    let own = tokio::time::sleep(OWN);
    tokio::pin!(own);
    // The hidden question, once it has been asked, and what the agent has said to it.
    let mut asked = None;
    let mut seen = shape::Turn::default();
    loop {
        tokio::select! {
            heard = wire.hear() => match heard? {
                Heard::Told { method, params } if method == "session/update" => match asked {
                    // Before the question, a prediction of its own settles it.
                    None => {
                        if let Some(own) = shape::predicted(&params["update"]) {
                            return Ok(own);
                        }
                    }
                    Some(_) => drop(seen.shown(&params["update"])),
                },
                // It was told to use no tools. If it asks for one anyway, the answer is no.
                Heard::Asked { id, method, params } if method == "session/request_permission" => {
                    decline(wire, id, &params).await?;
                }
                Heard::Asked { id, method, .. } => wire.refuse(id, &method).await?,
                Heard::Answer { id, result } if Some(id) == asked => {
                    let ended = result.map_err(anyhow::Error::msg)?;
                    let guess = seen.message().lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
                    let guess = guess.trim_matches(['"', '\'', '`', '*', '\u{201c}', '\u{201d}']).trim();
                    let usable = ended["stopReason"] != "cancelled" && !guess.is_empty() && guess.chars().count() <= GUESS;
                    return Ok(usable.then(|| guess.to_owned()));
                }
                Heard::Answer { .. } | Heard::Told { .. } => {}
            },
            () = &mut own, if asked.is_none() => {
                if !asks_for_predictions() {
                    return Ok(None);
                }
                let prompt = json!({ "sessionId": session, "prompt": [{ "type": "text", "text": PREDICT }] });
                asked = Some(wire.request("session/prompt", prompt).await?);
            }
            ask = asks.recv() => match ask {
                // The person said something: that comes first. A question already asked is
                // called off, and its answer, when it comes, is not used.
                Some(Ask::Turn { turn, text, files, chosen }) => {
                    waiting.push_back(Said { turn, text, files, chosen });
                    if asked.is_none() {
                        return Ok(None);
                    }
                    wire.notify("session/cancel", json!({ "sessionId": session })).await?;
                }
                Some(Ask::Stop | Ask::Answer { .. }) => {}
                None => return Ok(None),
            },
        }
    }
}

/// What an agent says while nothing is asked of it: its prediction of what comes next arrives
/// after the turn it follows. Pends for as long as there is no agent to hear.
async fn afterthought(session: &mut Option<(Wire, String)>) -> Result<Option<Did>> {
    let Some((wire, _)) = session else { return std::future::pending().await };
    Ok(match wire.hear().await? {
        Heard::Told { method, params } if method == "session/update" => {
            shape::predicted(&params["update"]).map(Did::Next)
        }
        Heard::Asked { id, method, .. } => {
            wire.refuse(id, &method).await?;
            None
        }
        Heard::Told { .. } | Heard::Answer { .. } => None,
    })
}

/// One session's agent: opens an agent session at the first thing said and takes turns until it has been
/// idle for a while, or cannot go on.
pub(super) async fn run(command: Vec<String>, start: Start, mut asks: UnboundedReceiver<Ask>, did: impl Fn(u64, Did)) {
    let mut waiting = VecDeque::new();
    let mut session = None;
    // What the agent lets its owner choose, as its agent session last said.
    let mut options = Vec::new();
    let mut last = 0;
    loop {
        let said = match waiting.pop_front() {
            Some(said) => said,
            None => loop {
                tokio::select! {
                    ask = tokio::time::timeout(IDLE, asks.recv()) => match ask {
                        Ok(Some(Ask::Turn { turn, text, files, chosen })) => break Said { turn, text, files, chosen },
                        Ok(Some(Ask::Stop | Ask::Answer { .. })) => {}
                        Ok(None) | Err(_) => return,
                    },
                    heard = afterthought(&mut session) => match heard {
                        Ok(Some(about)) => did(last, about),
                        Ok(None) => {}
                        // The agent went while nothing was asked of it. The next thing said
                        // starts it again, and it picks its session up.
                        Err(_) => session = None,
                    },
                }
            },
        };
        last = said.turn;
        let went = async {
            if session.is_none() {
                let opened = open(&command, &start).await?;
                did(said.turn, Did::AgentSession(opened.id.clone()));
                if let Some(over) = opened.over {
                    did(said.turn, Did::Step(over));
                }
                options = opened.options;
                did(said.turn, Did::Offers(options.clone()));
                session = Some((opened.wire, opened.id));
            }
            let (wire, id) = session.as_mut().context("an agent session was just opened")?;
            // What the host's owner chose for the agent is set before it is asked anything.
            if settle(wire, id, &mut options, &said.chosen).await {
                did(said.turn, Did::Offers(options.clone()));
            }
            turn(wire, id, &mut options, &said, &mut asks, &mut waiting, &did).await
        };
        let finished = match went.await {
            Ok(finished) => finished,
            Err(why) => {
                did(said.turn, Did::Failed(format!("{why:#}")));
                return;
            }
        };
        // A turn that ran to its end, with nothing said since, is followed by a prediction.
        if let Some((wire, id)) = session.as_mut().filter(|_| finished && waiting.is_empty()) {
            match predict(wire, id, &mut asks, &mut waiting).await {
                Ok(Some(next)) => did(said.turn, Did::Next(Some(next))),
                Ok(None) => {}
                // The session is done whatever became of the prediction. The agent is started
                // again, and picks its session up, when the session goes on.
                Err(_) => session = None,
            }
        }
    }
}
