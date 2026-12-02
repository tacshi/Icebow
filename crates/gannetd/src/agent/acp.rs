use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use gannet_proto::{AgentCommand, AgentOption, Point, SignIn};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc::UnboundedReceiver,
};

use super::{
    Ask, Browser, Did, Start,
    always::{self, Allowed},
    form,
    ran::Ran,
    shape,
    tasks::{Noticed, Tasks},
    tool,
};

const SAYING: Duration = Duration::from_millis(100);
const WROTE: Duration = Duration::from_secs(2);
const THOUGHT: Duration = Duration::from_secs(5);

const HELLO: Duration = Duration::from_secs(60);
const OPEN: Duration = Duration::from_secs(120);
const IDLE: Duration = Duration::from_secs(15 * 60);

const TOLD: &str = "You are working inside Gannet: a person hands you work from any of their devices, often a \
phone, and follows it there. Gannet shows them your last message of a turn in full as Markdown, whose first sentence \
is how their list sums up the work, and your steps and every file you change, so you need not repeat those. Files \
they attach reach you as paths on this computer, and work of theirs they point at as a few lines after what they \
said. Your own tools, commands, skills and settings work here as anywhere.";

const WAITS: &str = "The person's time is precious: keep the total wait short, not just each step. Run only the \
tests covering your change; the full suite, especially in Rust, only when the change spans most of the code or \
they ask. Before a step that may take minutes, check its cost here (what is already built, how long it took last \
time) and take the shortest way to the same answer. Say how long, why, and what it buys, then go on: they can stop \
or redirect you from any device. If it runs well past that, say why and what is left. Question slow plans handed \
over by another session before starting. Run nothing that can stop to ask something or hang where no one sees it: give \
a command the flags that keep it from asking, and one that may run long a time limit.";

const SHOWS: &str = "To show them a picture, such as a screenshot, put it in your message as Markdown with its full \
path, ![what it shows](/path/to/it.png): Gannet shows it on whichever device they hold.";

const TIDIES: &str = "Once work is merged cleanly, tidy up after it: delete its remote branch and any worktree or \
branch you made here for it, leaving the session's own worktree to Gannet, which removes it once the work lands. \
Remove only what holds nothing unmerged or uncommitted, never a branch the person chose; if in doubt, leave it and \
say so.";

const HANDS: &str = "To hand them a file (a build, an export, a report), copy it into the folder named next: Gannet \
offers it on whichever device they hold. The folder:";

const OTHERS: &str = "Gannet's tools also reach the person's other sessions and paired computers: list them, start a \
session on any of those computers with the folders and agent you name, to build, run or check something there, and \
message a session and hear its answer. Name a session you write about by its id, as w7, and one on another computer \
with that computer's name too, as w7 on The studio PC: Gannet shows the person which session each is. Files those \
sessions hand back arrive in the folder named next. The folder:";

const CLAIMS: &str = "Other sessions may be working on this computer too. Before something only one session should do \
at a time (driving the simulator or the screen, a build that shares a target folder, pushing a branch), claim it with \
gannet's claim tool, which waits while another session holds it, and release it with release_claim once done.";

const DRAWS: &str = "When a picture explains something better than words, draw it with gannet's draw tool: Gannet \
shows it in the conversation.";

const GITHUB: &str = "When working on a GitHub issue or pull request, link it with gannet's link_github_item tool so \
the person can follow it in Gannet, and use watch_pull_request or read_ci_logs when watching checks. Prefer normal gh \
commands over per-item gh api REST loops so the person's shared GitHub quota is preserved. Never run gh pr merge or \
gh pr review --approve silently: use request_github_approval with expected_head_sha so the person can approve with \
one tap from any device.";

const ALLOWED: &str = "When macOS refuses you the screen, the mouse and keyboard, or a protected folder, gannet's \
ask_to_allow asks the person for it on the device they hold.";

const BROWSES: &str = "To see a web page as the person would, one you made and serve on this computer or any other, \
use agent-browser (`agent-browser skills get core` shows how) without its `--session`: every command already reaches \
this session's own browser, closed once the session goes quiet. Open each screenshot you take, so the person sees it \
here too.";

const PLAN_TOOLS: [(&str, &str); 2] =
    [("CLAUDE_CODE_ENABLE_TODO_TOOLS", "1"), ("CODEX_CONFIG", r#"{"tools":{"update_plan":{"enabled":true}}}"#)];

struct Wire {
    _child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    next_id: u64,
    log: Option<std::fs::File>,
    images: bool,
    steering: Steering,
    /// Whether Gannet may ask the agent, in its own session, for the person's likely next request:
    /// not Antigravity, which keeps that question in its conversation as the person's own words,
    /// and while it plans wraps it in its planning.
    guesses: bool,
    /// Answers to other requests that came while a call waited for its own, heard next.
    strays: VecDeque<(u64, Result<Value, Refused>)>,
}

/// How an agent hears what the person says while its turn runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Steering {
    /// It does not: what is said waits for the turn to end.
    Waits,
    /// Through the request its adapter adds for it, `_session/steering`, as Claude Code and Codex do.
    Request,
    /// Through a prompt of its own, as Antigravity does: the prompt before it ends at once, and the
    /// work goes on in the new one, which carries the turn's answer.
    Prompt,
}

fn antigravity(agent: &Value) -> bool {
    agent["agentCapabilities"]["_meta"]["antigravity"].is_object()
}

fn steering(agent: &Value) -> Steering {
    if agent["_meta"]["steering"]["supported"] == true {
        Steering::Request
    } else if antigravity(agent) {
        Steering::Prompt
    } else {
        Steering::Waits
    }
}

/// ACP's code for an agent that must be signed in before it does what was asked.
const SIGNED_OUT: i64 = -32000;

/// An agent's answer of an error, in the words the person reads, and whether it asks to be signed
/// in first.
#[derive(Debug, Clone)]
pub(crate) struct Refused {
    said: String,
    signed_out: bool,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.said)
    }
}

impl std::error::Error for Refused {}

fn refusal(error: &Value) -> Refused {
    let said = error["message"].as_str().unwrap_or("it gave no reason");
    let signed_out = error["code"].as_i64() == Some(SIGNED_OUT);
    let said = if signed_out {
        format!(
            "it is not signed in on this computer (\u{201c}{said}\u{201d}). Sign in to it in Settings, under Agents, \
             then try again"
        )
    } else {
        said.to_owned()
    };
    Refused { said, signed_out }
}

/// Whether the agent refused because it must be signed in first.
pub(crate) fn signed_out(why: &anyhow::Error) -> bool {
    why.chain().any(|cause| cause.downcast_ref::<Refused>().is_some_and(|refused| refused.signed_out))
}

/// A way an agent signs in that ACP calls terminal auth: its own program with `args` added, run
/// where the person can answer it, signed in once it exits with 0.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TerminalLogin {
    pub way: SignIn,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

fn terminal_logins(agent: &Value) -> Vec<TerminalLogin> {
    let methods = agent["authMethods"].as_array().map(Vec::as_slice).unwrap_or_default();
    let words = |list: &Value| -> Vec<String> {
        list.as_array()
            .map(|all| all.iter().filter_map(|one| one.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };
    let login = |method: &Value| {
        let id = method["id"].as_str().map(str::trim).filter(|id| !id.is_empty())?;
        let text = |key: &str| method[key].as_str().unwrap_or_default().trim().to_owned();
        let env = method["env"].as_object().into_iter().flatten();
        Some(TerminalLogin {
            way: SignIn {
                id: id.to_owned(),
                name: Some(text("name")).filter(|name| !name.is_empty()).unwrap_or_else(|| id.to_owned()),
                about: text("description"),
            },
            args: words(&method["args"]),
            env: env.filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned()))).collect(),
        })
    };
    methods.iter().filter(|method| method["type"] == "terminal").filter_map(login).collect()
}

enum Heard {
    Answer {
        id: u64,
        result: Result<Value, Refused>,
    },
    Told {
        method: String,
        params: Value,
    },
    /// A request of the agent's, with the line it came in, whose order `params` does not keep.
    Asked {
        id: Value,
        method: String,
        params: Value,
        line: String,
    },
}

impl Drop for Wire {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self._child.id().and_then(|pid| i32::try_from(pid).ok()) {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            unsafe {
                kill(-pid, 9);
            }
        }
    }
}

impl Wire {
    /// Starts the agent with `env` beside Gannet's own variables.
    fn start(command: &[String], folder: Option<&Path>, env: &[(&str, OsString)]) -> Result<Self> {
        let (program, arguments) = command.split_first().context("no agent command was given")?;
        let mut child = Command::new(program);
        child
            .args(arguments)
            .envs(PLAN_TOOLS)
            .envs(env.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        child.process_group(0);
        if let Some(folder) = folder {
            child.current_dir(folder);
        }
        let mut child = child.spawn().with_context(|| format!("`{program}` could not be started"))?;
        let stdin = child.stdin.take().context("the agent has no input")?;
        let lines = BufReader::new(child.stdout.take().context("the agent has no output")?).lines();
        let log = std::env::var_os("GANNET_WIRE_LOG")
            .and_then(|path| std::fs::OpenOptions::new().create(true).append(true).open(path).ok());
        let (steering, guesses, strays) = (Steering::Waits, true, VecDeque::new());
        Ok(Self { _child: child, stdin, lines, next_id: 1, log, images: false, steering, guesses, strays })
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

    async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        Ok(id)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params })).await
    }

    async fn hear(&mut self) -> Result<Heard> {
        match self.strays.pop_front() {
            Some((id, result)) => Ok(Heard::Answer { id, result }),
            None => self.read().await,
        }
    }

    async fn read(&mut self) -> Result<Heard> {
        loop {
            let Some(line) = self.lines.next_line().await? else { bail!("The agent stopped unexpectedly.") };
            self.note("<-", &line);
            let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
            let Some(method) = message["method"].as_str() else {
                let Some(id) = message["id"].as_u64() else { continue };
                let result = match message.get("error") {
                    Some(error) => Err(refusal(error)),
                    None => Ok(message["result"].clone()),
                };
                return Ok(Heard::Answer { id, result });
            };
            let (method, params) = (method.to_owned(), message["params"].clone());
            return Ok(match message.get("id") {
                Some(id) if !id.is_null() => Heard::Asked { id: id.clone(), method, params, line },
                _ => Heard::Told { method, params },
            });
        }
    }

    async fn refuse(&mut self, id: Value, method: &str) -> Result<()> {
        let error = json!({ "code": -32601, "message": format!("Gannet does not offer {method}") });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": error })).await
    }

    async fn greet(&mut self, hello: Value) -> Result<Value> {
        let agent = self.call("initialize", hello, HELLO).await?;
        self.images = agent["agentCapabilities"]["promptCapabilities"]["image"] == true;
        self.steering = steering(&agent);
        self.guesses = !antigravity(&agent);
        Ok(agent)
    }

    async fn say(&mut self, session: &str, said: &Said) -> Result<u64> {
        let prompt = json!({ "sessionId": session, "prompt": said.prompt(self.images) });
        self.request("session/prompt", prompt).await
    }

    async fn call(&mut self, method: &str, params: Value, limit: Duration) -> Result<Value> {
        self.call_hearing(method, params, limit, |_| {}).await
    }

    async fn call_hearing(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
        mut told: impl FnMut(&Value),
    ) -> Result<Value> {
        let asked = self.request(method, params).await?;
        let answer = async {
            loop {
                match self.read().await? {
                    Heard::Answer { id, result } if id == asked => return result.map_err(anyhow::Error::new),
                    Heard::Answer { id, result } => self.strays.push_back((id, result)),
                    Heard::Asked { id, method, .. } => self.refuse(id, &method).await?,
                    Heard::Told { method, params } if method == "session/update" => told(&params["update"]),
                    Heard::Told { .. } => {}
                }
            }
        };
        tokio::time::timeout(limit, answer)
            .await
            .with_context(|| format!("The agent took too long to answer {method}."))?
    }
}

struct Opened {
    wire: Wire,
    id: String,
    options: Vec<AgentOption>,
    over: Option<String>,
    forks: bool,
    replayed: Vec<(String, Point)>,
}

fn hello() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "elicitation": { "form": {} },
            "auth": { "terminal": true },
            "session": { "promptSuggestions": {}, "compaction": {}, "cursors": {}, "notices": {} },
            "_meta": {
                "jetbrains": { "air": { "version": 1, "capabilities": ["asyncTasks", "sessionRewind"] } },
                "terminal_output": true,
                "terminal_output_delta": true
            }
        },
        "clientInfo": { "name": "gannet", "title": "Gannet", "version": env!("CARGO_PKG_VERSION") }
    })
}

const LISTEN: Duration = Duration::from_secs(3);

/// What an agent says of itself before its first session: what it lets the person choose, its
/// commands, the ways it signs in from a terminal, and whether it is signed in.
pub(crate) struct Probed {
    pub options: Vec<AgentOption>,
    pub commands: Vec<AgentCommand>,
    pub logins: Vec<TerminalLogin>,
    /// It opened a session: not when it said it must be signed in first.
    pub signed_in: bool,
}

pub(crate) async fn probe(command: &[String], folder: &Path) -> Result<Probed> {
    let mut wire = Wire::start(command, Some(folder), &[])?;
    let agent = wire.greet(hello()).await?;
    let logins = terminal_logins(&agent);
    let place = json!({ "cwd": folder, "mcpServers": [] });
    let session = match wire.call("session/new", place, OPEN).await {
        Ok(session) => session,
        Err(why) if signed_out(&why) => {
            return Ok(Probed { options: Vec::new(), commands: Vec::new(), logins, signed_in: false });
        }
        Err(why) => return Err(why.context("The agent could not open its own session")),
    };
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
    Ok(Probed { options, commands, logins, signed_in: true })
}

async fn open(command: &[String], start: &Start) -> Result<Opened> {
    let env = start.browser.as_ref().map(Browser::env).unwrap_or_default();
    let mut wire = Wire::start(command, start.folders.first().map(PathBuf::as_path), env)?;
    let agent = wire.greet(hello()).await?;
    let can = &agent["agentCapabilities"]["sessionCapabilities"];
    let (first, more) = start.folders.split_first().context("a session has a folder to work in")?;
    let tools = start.tool.as_deref().and_then(<[String]>::split_first);
    let tools: Vec<Value> = tools
        .map(|(program, arguments)| json!({ "name": tool::SERVER, "command": program, "args": arguments, "env": [] }))
        .into_iter()
        .collect();
    let mut place = json!({ "cwd": first, "mcpServers": tools });
    let more: Vec<&std::path::PathBuf> = more.iter().chain([&start.outbox, &start.inbox, &start.attached]).collect();
    if !can["additionalDirectories"].is_null() {
        place["additionalDirectories"] = json!(more);
    }
    let forks = !can["fork"].is_null();
    let mut over = None;
    if let Some(session) = &start.agent_session {
        let method = if forks || can["resume"].is_null() { "session/load" } else { "session/resume" };
        let mut again = place.clone();
        again["sessionId"] = json!(session);
        let mut replay = shape::Replay::default();
        if let Ok(resumed) = wire.call_hearing(method, again, OPEN, |update| replay.hear(update)).await {
            let (options, replayed) = (shape::options(&resumed), replay.points(PREDICT));
            return Ok(Opened { wire, id: session.clone(), options, over: None, forks, replayed });
        }
        over = Some("The agent could not pick up its earlier session. It is starting over and does not remember what came before".to_owned());
    }
    tell(&mut place, &agent, &told(start));
    let session = wire.call("session/new", place, OPEN).await.context("The agent could not open its own session")?;
    let id = session["sessionId"].as_str().context("The agent opened its session and gave it no id.")?.to_owned();
    if let Ok(mode) = std::env::var("GANNET_MODE") {
        let _ = wire.call("session/set_mode", json!({ "sessionId": id, "modeId": mode }), HELLO).await;
    }
    Ok(Opened { wire, id, options: shape::options(&session), over, forks, replayed: Vec::new() })
}

/// Gannet's words to the agent about where it works and what it has there.
fn told(start: &Start) -> String {
    let mut told = format!("{TOLD} {SHOWS} {WAITS} {TIDIES} {HANDS} {}", start.outbox.display());
    if start.tool.is_some() {
        told = format!("{told} {OTHERS} {} {CLAIMS} {DRAWS} {GITHUB}", start.inbox.display());
        if cfg!(target_os = "macos") {
            told = format!("{told} {ALLOWED}");
        }
    }
    if start.browser.is_some() {
        told = format!("{told} {BROWSES}");
    }
    told
}

/// Adds Gannet's words to the end of the agent's system prompt: as the session's `systemPrompt`,
/// and under `_meta.antigravity` for an agent that says it takes them there, as Antigravity does.
fn tell(place: &mut Value, agent: &Value, told: &str) {
    place["systemPrompt"] = json!({ "mode": "append", "content": [{ "type": "text", "text": told }] });
    if agent["agentCapabilities"]["_meta"]["antigravity"]["systemPrompt"]["append"] == true {
        place["_meta"]["antigravity"]["systemPrompt"]["append"] = json!(told);
    }
}

pub(super) async fn fork(command: &[String], folder: &Path, session: &str, cursor: Option<&str>) -> Result<String> {
    let mut wire = Wire::start(command, Some(folder), &[])?;
    wire.greet(hello()).await?;
    let mut asked = json!({ "sessionId": session, "cwd": folder, "mcpServers": [] });
    if let Some(cursor) = cursor {
        asked["cursorId"] = json!(cursor);
    }
    let forked = wire.call("session/fork", asked, OPEN).await.context("The agent could not fork its session")?;
    let id = forked["sessionId"].as_str().context("The agent forked its session and gave the fork no id.")?;
    Ok(id.to_owned())
}

fn refused(reason: &str) -> String {
    match reason {
        "busy" => "It is still working. Wait for it to finish, then try again.".to_owned(),
        "backgroundWork" => "Something it started still runs in the background. Stop that first.".to_owned(),
        "clearedContext" => "It cleared what it remembers since then, so it cannot go back that far.".to_owned(),
        "beforeCompaction" => "It summed up the conversation since then, so it cannot go back that far.".to_owned(),
        "" => "It could not go back.".to_owned(),
        other => format!("It could not go back: {other}."),
    }
}

/// One of the agent's own options being set in its session, whose answer is awaited.
struct Choosing {
    asked: u64,
    option: String,
    value: String,
}

fn wanted(options: &[AgentOption], option: &str, value: &str) -> bool {
    let offered = options.iter().find(|offered| offered.id == option);
    offered
        .is_some_and(|offered| offered.current != value && offered.choices.iter().any(|choice| choice.value == value))
}

/// Each option whose value `now` differs from the one known `before`, with its new value.
fn switched(before: &[AgentOption], now: &[AgentOption]) -> Vec<(String, String)> {
    let changed = |option: &&AgentOption| before.iter().any(|was| was.id == option.id && was.current != option.current);
    now.iter()
        .filter(changed)
        .filter(|option| !option.current.is_empty())
        .map(|option| (option.id.clone(), option.current.clone()))
        .collect()
}

/// The agent's own "this once" to answer what it asks with, when the person need not be asked: a
/// call of Gannet's own tool, or a command the person let it run without asking.
fn unasked<'a>(params: &'a Value, allowed: &Allowed) -> Option<&'a Value> {
    if tool::auto_allow(&params["toolCall"]).is_none() && !allowed.lets(params) {
        return None;
    }
    shape::allow_once(params)
}

/// Something the agent asked the person and waits to hear, in or after a turn.
struct Pending {
    /// The id of the request the person sees.
    request: String,
    /// The id of the agent's own call that asked it.
    asked: Value,
    /// For questions asked as a form, how their answers go back into it.
    form: Option<form::Form>,
    /// Gannet's own "always" among its choices, for an agent that offers none.
    always: Option<always::Offered>,
    /// The agent's own choice that allows what it asks this once, which Gannet's "allow all while
    /// it plans" comes to.
    allows: Option<Value>,
}

impl Pending {
    /// What the agent hears of the person's choice: the option itself, its own "this once" for
    /// Gannet's "always", or the form skipped.
    fn chose(&self, choice: &str) -> Value {
        let option = match &self.allows {
            Some(allows) if choice == shape::ALLOW_WHILE_PLANNING => allows.clone(),
            _ => json!(self.always.as_ref().map_or(choice, |always| always.option(choice))),
        };
        match self.form {
            None => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
            Some(_) => json!({ "action": "decline" }),
        }
    }

    /// What the agent hears when the turn that asked is stopped.
    fn called_off(&self) -> Value {
        match self.form {
            None => json!({ "outcome": { "outcome": "cancelled" } }),
            Some(_) => json!({ "action": "cancel" }),
        }
    }
}

struct Said {
    turn: u64,
    of: Option<u64>,
    text: String,
    files: Vec<std::path::PathBuf>,
    wakes: bool,
}

const PICTURE: u64 = 4 * 1024 * 1024;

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
    let data = gannet_proto::Bytes(std::fs::read(file).ok()?);
    Some(json!({ "type": "image", "mimeType": kind, "data": data }))
}

impl Said {
    fn prompt(&self, pictures: bool) -> Vec<Value> {
        let with = |file: &std::path::PathBuf| {
            let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let link = json!({ "type": "resource_link", "uri": crate::attached::address(file), "name": name });
            std::iter::once(link).chain(picture(file).filter(|_| pictures))
        };
        std::iter::once(json!({ "type": "text", "text": self.text })).chain(self.files.iter().flat_map(with)).collect()
    }
}

const OWN: Duration = Duration::from_secs(2);
const GUESS: usize = 160;

const PREDICT: &str = "This question is from Gannet, not from the person. In one line of at most twelve words, \
write the request this person is most likely to send you next, in their own words, as they would type it. Write \
only that line. Use no tools.";

const STEER: &str = "_session/steering";
const REWIND: &str = "_session/rewind";
const AGAIN: Duration = Duration::from_millis(500);
const STOP_TASK: &str = "_session/async_task/stop";

fn asks_for_predictions() -> bool {
    std::env::var("GANNET_PREDICT").map_or(true, |say| say != "off")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

fn did_of(shown: shape::Shown) -> Did {
    match shown {
        shape::Shown::Step(step) => Did::Step(step),
        shape::Shown::Moment(moment) => Did::Moment(moment),
        shape::Shown::Said(words) => Did::Said(words),
        shape::Shown::Picture(picture) => Did::Picture(picture),
        shape::Shown::Todos(items) => Did::Todos(items),
        shape::Shown::Proposal(plan) => Did::Proposal(plan),
        shape::Shown::Busy(busy) => Did::Busy(busy),
    }
}

#[derive(Default)]
struct Speaking {
    seen: shape::Turn,
    passed: Option<std::time::Instant>,
    quiet: Option<tokio::time::Instant>,
    /// A plan the agent wrote for the person to review, held until its turn ends.
    proposed: Option<String>,
}

/// What a turn that ended on a plan the agent wrote for the person to review comes to: while the
/// agent is set to plan, the person is asked to approve it, as an agent that asks would ask them,
/// since it asks only in words; else the plan is kept in the conversation as written.
fn ended_on(plan: String, options: &[AgentOption], turn: u64) -> Did {
    match shape::planning(options) {
        Some(modes) => Did::Planned { request: shape::approval(&plan, modes, turn), option: modes.id.clone() },
        None => Did::Proposal(plan),
    }
}

impl Speaking {
    fn heard(&mut self, turn: u64, update: &Value, did: &impl Fn(u64, Did)) {
        for shown in self.seen.shown(update) {
            match shown {
                shape::Shown::Proposal(plan) => self.proposed = Some(plan),
                shown => did(turn, did_of(shown)),
            }
        }
        let writing = update["sessionUpdate"] == "agent_message_chunk";
        let quiet = match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => Some(WROTE),
            Some("agent_thought_chunk") => Some(THOUGHT),
            _ => None,
        };
        if let Some(quiet) = quiet {
            self.quiet = Some(tokio::time::Instant::now() + quiet);
        }
        let due = self.passed.is_none_or(|passed| passed.elapsed() >= SAYING);
        if writing
            && due
            && let Some(words) = self.seen.saying()
        {
            did(turn, Did::Saying(words.to_owned()));
            self.passed = Some(std::time::Instant::now());
        }
    }

    fn quieted(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        self.quiet = None;
        if let Some(shown) = self.seen.quiet() {
            did(turn, did_of(shown));
        }
    }
}

enum Doing {
    Idle,
    Prompted { turn: u64, asked: Option<u64>, speaking: Speaking },
    OnItsOwn { turn: u64, speaking: Speaking },
    Guessing { turn: u64, asked: Option<u64>, seen: shape::Turn, at: tokio::time::Instant },
}

struct Session {
    wire: Wire,
    id: String,
}

enum Next {
    Ask(Ask),
    Closed,
    Quiet,
}

async fn next(asks: &mut UnboundedReceiver<Ask>, quiet: bool) -> Next {
    let ask = if quiet {
        match tokio::time::timeout(IDLE, asks.recv()).await {
            Ok(ask) => ask,
            Err(_) => return Next::Quiet,
        }
    } else {
        asks.recv().await
    };
    ask.map_or(Next::Closed, Next::Ask)
}

async fn heard(session: &mut Option<Session>) -> Result<Heard> {
    match session {
        Some(session) => session.wire.hear().await,
        None => std::future::pending().await,
    }
}

fn wire(session: &mut Option<Session>) -> Result<&mut Wire> {
    session.as_mut().map(|session| &mut session.wire).context("the agent is not open")
}

struct Runner<F> {
    command: Vec<String>,
    start: Start,
    did: F,
    session: Option<Session>,
    options: Vec<AgentOption>,
    /// What the person chose of the agent's options and its session does not have yet, in order.
    chosen: VecDeque<(String, String)>,
    choosing: Option<Choosing>,
    tasks: Tasks,
    ran: Ran,
    waiting: VecDeque<Said>,
    steering: HashMap<u64, Said>,
    follow: VecDeque<Said>,
    doing: Doing,
    last: u64,
    answering: Option<u64>,
    open: bool,
    /// What the agent asked the person and waits to hear, in or after a turn.
    pending: Vec<Pending>,
    asked_for: u32,
    /// What the person let the agent run without asking, for the rest of the session.
    allowed: Allowed,
    /// Whether Gannet asked the agent to stop the turn it is in: a turn the agent ends as stopped
    /// on its own, as Claude does when the person keeps it planning, has simply ended.
    stopping: bool,
    /// Whether the person allowed all the agent asks while it plans, until it is done planning.
    allowed_while_planning: bool,
}

impl<F: Fn(u64, Did)> Runner<F> {
    async fn go(&mut self, asks: &mut UnboundedReceiver<Ask>) -> Result<()> {
        loop {
            if matches!(self.doing, Doing::Idle)
                && self.choosing.is_none()
                && let Some(said) = self.waiting.pop_front()
            {
                self.begin(said).await?;
                continue;
            }
            if !self.open && matches!(self.doing, Doing::Idle) && !self.tasks.busy() && self.choosing.is_none() {
                return Ok(());
            }
            let quiet = matches!(self.doing, Doing::Idle) && !self.tasks.busy() && self.pending.is_empty();
            let guess = match self.doing {
                Doing::Guessing { asked: None, at, .. } => Some(at),
                _ => None,
            };
            let stilled = match &self.doing {
                Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } => speaking.quiet,
                Doing::Idle | Doing::Guessing { .. } => None,
            };
            tokio::select! {
                heard = heard(&mut self.session) => match heard {
                    Ok(heard) => self.heard(heard).await?,
                    Err(why) if self.working() => return Err(why),
                    Err(_) => self.lost(),
                },
                came = next(asks, quiet), if self.open => match came {
                    Next::Ask(ask) => self.asked(ask).await?,
                    Next::Closed => {
                        self.open = false;
                        if !self.working() {
                            return Ok(());
                        }
                    }
                    Next::Quiet => return Ok(()),
                },
                () = tokio::time::sleep_until(guess.unwrap_or_else(tokio::time::Instant::now)), if guess.is_some() => {
                    self.guess().await;
                }
                () = tokio::time::sleep_until(stilled.unwrap_or_else(tokio::time::Instant::now)), if stilled.is_some() => {
                    if let Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking } = &mut self.doing {
                        speaking.quieted(*turn, &self.did);
                    }
                }
            }
        }
    }

    fn working(&self) -> bool {
        matches!(self.doing, Doing::Prompted { .. } | Doing::OnItsOwn { .. })
    }

    fn lost(&mut self) {
        self.session = None;
        self.choosing = None;
        self.stopping = false;
        self.doing = Doing::Idle;
        self.pending.clear();
        self.steering.clear();
        self.follow.clear();
        if !self.tasks.listed().is_empty() {
            self.tasks = Tasks::default();
            (self.did)(self.last, Did::Tasks(Vec::new()));
        }
    }

    fn after(&self, turn: u64) -> Doing {
        match self.waiting.is_empty() {
            true => Doing::Guessing {
                turn,
                asked: None,
                seen: shape::Turn::default(),
                at: tokio::time::Instant::now() + OWN,
            },
            false => Doing::Idle,
        }
    }

    async fn opened(&mut self) -> Result<bool> {
        if self.session.is_some() {
            return Ok(true);
        }
        let opened = open(&self.command, &self.start).await?;
        let turn = self.last;
        (self.did)(turn, Did::AgentSession(opened.id.clone()));
        let kept = opened.over.is_none();
        if let Some(over) = opened.over {
            (self.did)(turn, Did::Step(over));
        }
        (self.did)(turn, Did::Forks(opened.forks));
        if !opened.replayed.is_empty() {
            (self.did)(turn, Did::Replayed(opened.replayed));
        }
        self.offered(opened.options);
        (self.did)(turn, Did::Offers(self.options.clone()));
        (self.did)(turn, Did::Steers(opened.wire.steering != Steering::Waits));
        self.session = Some(Session { wire: opened.wire, id: opened.id });
        Ok(kept)
    }

    async fn rewind(&mut self, cursor: &str) -> Result<(), String> {
        if self.working() {
            return Err(refused("busy"));
        }
        if let Doing::Guessing { asked: Some(_), .. } = self.doing
            && let Some(session) = self.session.as_mut()
        {
            let _ = session.wire.notify("session/cancel", json!({ "sessionId": session.id })).await;
        }
        self.doing = Doing::Idle;
        if !self.opened().await.map_err(|why| format!("{why:#}"))? {
            return Err("The agent could not pick up this session, so it cannot go back in it.".to_owned());
        }
        let session = self.session.as_mut().ok_or_else(|| refused(""))?;
        let asked = json!({ "sessionId": session.id, "cursorId": cursor });
        for tries in 1..=3 {
            let said = session.wire.call(REWIND, asked.clone(), HELLO).await.map_err(|why| format!("{why:#}"))?;
            if said["rewound"] == true {
                return Ok(());
            }
            let reason = said["reason"].as_str().unwrap_or_default();
            if reason != "busy" || tries == 3 {
                return Err(refused(reason));
            }
            tokio::time::sleep(AGAIN).await;
        }
        Err(refused("busy"))
    }

    /// Asks the agent's session for the next of what was chosen that it does not have yet. It is
    /// not waited for, so a choice reaches the agent while it works, as a model chosen in Claude
    /// Code answers from its next request on; a turn begins once what was chosen is set.
    async fn choose(&mut self) {
        if self.choosing.is_some() {
            return;
        }
        let Some(session) = self.session.as_mut() else { return };
        while let Some((option, value)) = self.chosen.pop_front() {
            if !wanted(&self.options, &option, &value) {
                continue;
            }
            let params = json!({ "sessionId": session.id, "configId": option, "value": value });
            if let Ok(asked) = session.wire.request("session/set_config_option", params).await {
                self.choosing = Some(Choosing { asked, option, value });
            }
            return;
        }
    }

    async fn chose(&mut self, choosing: Choosing, result: Result<Value, Refused>) {
        if let Ok(now) = result {
            match shape::options(&now) {
                said if said.is_empty() => {
                    let mut options = std::mem::take(&mut self.options);
                    for option in options.iter_mut().filter(|option| option.id == choosing.option) {
                        option.current = choosing.value.clone();
                    }
                    self.offered(options);
                }
                said => self.offered(said),
            }
            (self.did)(self.last, Did::Offers(self.options.clone()));
        }
        self.choose().await;
    }

    async fn begin(&mut self, said: Said) -> Result<()> {
        self.last = said.turn;
        self.opened().await?;
        self.choose().await;
        if self.choosing.is_some() {
            self.waiting.push_front(said);
            return Ok(());
        }
        let session = self.session.as_mut().context("an agent session was just opened")?;
        if said.wakes {
            (self.did)(said.turn, Did::Woke(String::new()));
        }
        let asked = session.wire.say(&session.id, &said).await?;
        self.answering = said.of;
        self.stopping = false;
        self.doing = Doing::Prompted { turn: said.turn, asked: Some(asked), speaking: Speaking::default() };
        Ok(())
    }

    async fn go_on(&mut self) -> Result<()> {
        let Doing::Prompted { turn, asked: asked @ None, speaking } = &mut self.doing else { return Ok(()) };
        if let Some(said) = self.follow.pop_front() {
            let session = self.session.as_mut().context("a turn goes on in an open agent")?;
            *asked = Some(session.wire.say(&session.id, &said).await?);
            self.answering = said.of;
            return Ok(());
        }
        if self.steering.is_empty() {
            let (turn, message, plan) = (*turn, speaking.seen.message().to_owned(), speaking.proposed.take());
            (self.did)(turn, Did::Finished(message));
            if let Some(plan) = plan {
                (self.did)(turn, ended_on(plan, &self.options, turn));
            }
            self.doing = self.after(turn);
        }
        Ok(())
    }

    async fn heard(&mut self, heard: Heard) -> Result<()> {
        match heard {
            Heard::Told { method, params } if method == "session/update" => {
                self.updated(&params["update"]);
                Ok(())
            }
            Heard::Asked { id, method, params, .. } if method == "session/request_permission" => {
                self.permission(id, &params).await
            }
            Heard::Asked { id, method, line, .. } if method == "elicitation/create" => self.elicited(id, &line).await,
            Heard::Asked { id, method, .. } => wire(&mut self.session)?.refuse(id, &method).await,
            Heard::Answer { id, result } => self.answered(id, result).await,
            Heard::Told { .. } => Ok(()),
        }
    }

    fn updated(&mut self, update: &Value) {
        let did = &self.did;
        if let Some(shown) = self.ran.hear(update) {
            did(self.last, Did::Ran(shown));
        }
        match self.tasks.hear(update, now_ms()) {
            Noticed::Listed => did(self.last, Did::Tasks(self.tasks.listed())),
            Noticed::Woke(why) if matches!(self.doing, Doing::Idle | Doing::Guessing { asked: None, .. }) => {
                self.doing = Doing::OnItsOwn { turn: self.last, speaking: Speaking::default() };
                did(self.last, Did::Woke(why));
            }
            Noticed::Rested => {
                if let Doing::OnItsOwn { turn, speaking } = std::mem::replace(&mut self.doing, Doing::Idle) {
                    did(turn, Did::Finished(speaking.seen.message().to_owned()));
                    if let Some(plan) = speaking.proposed {
                        did(turn, ended_on(plan, &self.options, turn));
                    }
                    self.doing = self.after(turn);
                }
            }
            Noticed::Woke(_) | Noticed::Nothing => {}
        }
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let now = shape::options(update);
        if kind == "config_option_update" && !now.is_empty() {
            let own = if self.choosing.is_none() { switched(&self.options, &now) } else { Vec::new() };
            self.options.clone_from(&now);
            self.allowed_while_planning &= shape::planning(&self.options).is_some();
            did(self.last, Did::Offers(now));
            for (option, value) in own {
                did(self.last, Did::Switched { option, value });
            }
        }
        if kind == "available_commands_update" {
            did(self.last, Did::Commands(shape::commands(update)));
        }
        if let Some(name) = shape::session_name(update) {
            did(self.last, Did::Named(name));
        }
        if let Some(point) = shape::point(update)
            && matches!(self.doing, Doing::Prompted { .. })
            && self.steering.is_empty()
            && let Some(of) = self.answering.take()
        {
            did(self.last, Did::Point { of, point });
        }
        match &mut self.doing {
            Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking } => {
                speaking.heard(*turn, update, did);
            }
            Doing::Guessing { asked: Some(_), seen, .. } => drop(seen.shown(update)),
            Doing::Guessing { turn, asked: None, .. } => {
                if let Some(own) = shape::predicted(update) {
                    did(*turn, Did::Next(own));
                    self.doing = Doing::Idle;
                }
            }
            Doing::Idle => {
                if let Some(own) = shape::predicted(update) {
                    did(self.last, Did::Next(own));
                }
            }
        }
    }

    /// Puts what the agent asks to the person, in a turn or after it: something it still works on
    /// on its own, such as an agent of its own in the background, may ask after the turn ends.
    async fn permission(&mut self, id: Value, params: &Value) -> Result<()> {
        let planning = shape::planning(&self.options).is_some();
        let allowed = unasked(params, &self.allowed)
            .or_else(|| shape::allow_once(params).filter(|_| planning && self.allowed_while_planning));
        if let Some(yes) = allowed {
            let outcome = json!({ "outcome": "selected", "optionId": yes });
            let allowed = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
            return wire(&mut self.session)?.send(allowed).await;
        }
        self.asked_for += 1;
        let mut request = shape::request(params, self.asked_for);
        // While it plans, one tap allows all it asks until it is done planning; else a command
        // line it asks about can be allowed from then on.
        let always = if planning {
            request = shape::while_planning(request);
            None
        } else {
            always::offer(params, &mut request)
        };
        let allows = shape::allow_once(params).cloned();
        self.pending.push(Pending { request: request.id.clone(), asked: id, form: None, always, allows });
        (self.did)(self.last, Did::Asked(request));
        Ok(())
    }

    /// The agent's options, as it now says they are: done planning, what was allowed while it
    /// planned is asked about again.
    fn offered(&mut self, options: Vec<AgentOption>) {
        self.options = options;
        self.allowed_while_planning &= shape::planning(&self.options).is_some();
    }

    /// Puts the questions the agent asks as a form to the person; a form Gannet cannot show is
    /// declined, as if the person had skipped it.
    async fn elicited(&mut self, id: Value, line: &str) -> Result<()> {
        self.asked_for += 1;
        let Some((request, form)) = form::asked(line, self.asked_for) else {
            let declined = json!({ "jsonrpc": "2.0", "id": id, "result": { "action": "decline" } });
            return wire(&mut self.session)?.send(declined).await;
        };
        self.pending.push(Pending {
            request: request.id.clone(),
            asked: id,
            form: Some(form),
            always: None,
            allows: None,
        });
        (self.did)(self.last, Did::Asked(request));
        Ok(())
    }

    /// Answers what the agent asked as `request`, with what `answer` makes of it.
    async fn reply(&mut self, request: &str, answer: impl FnOnce(&Pending) -> Option<Value>) -> Result<()> {
        let Some(at) = self.pending.iter().position(|pending| pending.request == request) else { return Ok(()) };
        let Some(result) = answer(&self.pending[at]) else { return Ok(()) };
        let pending = self.pending.remove(at);
        wire(&mut self.session)?.send(json!({ "jsonrpc": "2.0", "id": pending.asked, "result": result })).await
    }

    async fn answered(&mut self, id: u64, result: Result<Value, Refused>) -> Result<()> {
        if let Some(choosing) = self.choosing.take_if(|choosing| choosing.asked == id) {
            self.chose(choosing, result).await;
            return Ok(());
        }
        if let Some(said) = self.steering.remove(&id) {
            if result.as_ref().is_ok_and(|said| said["outcome"] == "injected") {
                return self.go_on().await;
            }
            match self.doing {
                Doing::Prompted { .. } => self.follow.push_back(said),
                _ => self.queue(said).await?,
            }
            return self.go_on().await;
        }
        match &mut self.doing {
            Doing::Prompted { turn, asked, speaking } if *asked == Some(id) => {
                let ended = result.map_err(|why| anyhow::anyhow!("The agent could not go on: {why}"))?;
                if ended["stopReason"] == "cancelled" && std::mem::take(&mut self.stopping) {
                    if let Some(plan) = speaking.proposed.take() {
                        (self.did)(*turn, Did::Proposal(plan));
                    }
                    (self.did)(*turn, Did::Stopped);
                    self.follow.clear();
                    self.steering.clear();
                    self.doing = Doing::Idle;
                    return Ok(());
                }
                *asked = None;
                return self.go_on().await;
            }
            Doing::Guessing { turn, asked: Some(asked), seen, .. } if *asked == id => {
                let Ok(ended) = result else {
                    self.lost();
                    return Ok(());
                };
                let guess = seen.message().lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
                let guess = guess.trim_matches(['"', '\'', '`', '*', '\u{201c}', '\u{201d}']).trim();
                let usable = ended["stopReason"] != "cancelled" && !guess.is_empty() && guess.chars().count() <= GUESS;
                if usable {
                    (self.did)(*turn, Did::Next(Some(guess.to_owned())));
                }
                self.doing = Doing::Idle;
            }
            _ => {}
        }
        Ok(())
    }

    async fn guess(&mut self) {
        let Some(session) = self.session.as_mut().filter(|session| session.wire.guesses && asks_for_predictions())
        else {
            self.doing = Doing::Idle;
            return;
        };
        let prompt = json!({ "sessionId": session.id, "prompt": [{ "type": "text", "text": PREDICT }] });
        match session.wire.request("session/prompt", prompt).await {
            Ok(id) => {
                if let Doing::Guessing { asked, .. } = &mut self.doing {
                    *asked = Some(id);
                }
            }
            Err(_) => self.lost(),
        }
    }

    async fn asked(&mut self, ask: Ask) -> Result<()> {
        match ask {
            Ask::Turn { turn, of, text, files, chosen } => {
                self.chosen = chosen.into();
                self.queue(Said { turn, of, text, files, wakes: false }).await
            }
            Ask::Choose(chosen) => {
                self.chosen = chosen.into();
                self.choose().await;
                Ok(())
            }
            Ask::Rewind { turn, operation, cursor } => {
                self.last = turn;
                let outcome = self.rewind(&cursor).await;
                (self.did)(turn, Did::Rewound { operation, outcome });
                Ok(())
            }
            Ask::Steer { turn, text, files } => {
                let said = Said { turn, of: None, text, files, wakes: true };
                let steering = self.session.as_ref().map(|session| session.wire.steering);
                match (&mut self.doing, steering) {
                    (Doing::Prompted { .. }, Some(Steering::Request)) => {
                        let session = self.session.as_mut().context("a turn runs in an open agent")?;
                        let steering = json!({ "idleBehavior": "promptRequired" });
                        let params = json!({
                            "sessionId": session.id,
                            "prompt": said.prompt(session.wire.images),
                            "_meta": { "steering": steering }
                        });
                        let id = session.wire.request(STEER, params).await?;
                        self.steering.insert(id, said);
                        Ok(())
                    }
                    (Doing::Prompted { turn, asked: asked @ Some(_), speaking }, Some(Steering::Prompt))
                        if !self.stopping =>
                    {
                        if let Some(before) = speaking.seen.said() {
                            (self.did)(*turn, did_of(before));
                        }
                        let session = self.session.as_mut().context("a turn runs in an open agent")?;
                        *asked = Some(session.wire.say(&session.id, &said).await?);
                        Ok(())
                    }
                    _ => self.queue(said).await,
                }
            }
            Ask::Stop => self.stop().await,
            Ask::Ours { call, busy } => {
                if let Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } = &mut self.doing
                    && let Some(named) = speaking.seen.ours(&call, &busy)
                {
                    eprintln!(
                        "gannetd: the agent named a call of Gannet's own tool {named:?}, a form Gannet does not know"
                    );
                }
                Ok(())
            }
            Ask::Answer { request, choice } => {
                self.allowed_while_planning |= choice == shape::ALLOW_WHILE_PLANNING;
                let offered = self.pending.iter().find(|pending| pending.request == request);
                let offered = offered.and_then(|pending| pending.always.as_ref());
                if let Some(allowed) = offered.and_then(|offered| self.allowed.chose(offered, &choice)) {
                    (self.did)(self.last, Did::Allowed(allowed));
                }
                self.reply(&request, |pending| Some(pending.chose(&choice))).await
            }
            Ask::Reply { request, answers } => {
                self.reply(&request, |pending| pending.form.as_ref().map(|form| form.filled(&answers))).await
            }
            Ask::StopTask(task) => {
                let Some(session) = self.session.as_mut() else { return Ok(()) };
                let params = json!({ "sessionId": session.id, "asyncTaskId": task });
                session.wire.request(STOP_TASK, params).await.map(drop)
            }
        }
    }

    async fn queue(&mut self, said: Said) -> Result<()> {
        self.waiting.push_back(said);
        match &self.doing {
            Doing::Guessing { asked: Some(_), .. } => {
                let session = self.session.as_mut().context("a guess is asked of an open agent")?;
                session.wire.notify("session/cancel", json!({ "sessionId": session.id })).await
            }
            Doing::Guessing { asked: None, .. } => {
                self.doing = Doing::Idle;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn stop(&mut self) -> Result<()> {
        for said in std::mem::take(&mut self.waiting) {
            (self.did)(said.turn, Did::Stopped);
        }
        let working = self.working();
        let Some(session) = self.session.as_mut() else { return Ok(()) };
        for task in self.tasks.stoppable() {
            session.wire.request(STOP_TASK, json!({ "sessionId": session.id, "asyncTaskId": task })).await?;
        }
        for pending in std::mem::take(&mut self.pending) {
            let called_off = pending.called_off();
            session.wire.send(json!({ "jsonrpc": "2.0", "id": pending.asked, "result": called_off })).await?;
        }
        if !working {
            return Ok(());
        }
        session.wire.notify("session/cancel", json!({ "sessionId": session.id })).await?;
        match &mut self.doing {
            Doing::OnItsOwn { turn, speaking } | Doing::Prompted { turn, asked: None, speaking } => {
                let turn = *turn;
                if let Some(plan) = speaking.proposed.take() {
                    (self.did)(turn, Did::Proposal(plan));
                }
                (self.did)(turn, Did::Stopped);
                self.follow.clear();
                self.steering.clear();
                self.doing = Doing::Idle;
            }
            _ => self.stopping = true,
        }
        Ok(())
    }
}

pub(super) async fn run(
    command: Vec<String>,
    mut start: Start,
    mut asks: UnboundedReceiver<Ask>,
    did: impl Fn(u64, Did),
) {
    let allowed = Allowed::new(std::mem::take(&mut start.allowed));
    let mut runner = Runner {
        command,
        start,
        did,
        session: None,
        options: Vec::new(),
        chosen: VecDeque::new(),
        choosing: None,
        tasks: Tasks::default(),
        ran: Ran::default(),
        waiting: VecDeque::new(),
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Idle,
        last: 0,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed,
        stopping: false,
        allowed_while_planning: false,
    };
    if let Err(why) = runner.go(&mut asks).await {
        (runner.did)(runner.last, Did::Failed(format!("{why:#}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_signs_in_from_a_terminal_with_the_words_it_offers_and_gannet_asks_it_for_them() {
        assert_eq!(hello()["clientCapabilities"]["auth"]["terminal"], true);
        let claude = json!({ "authMethods": [
            { "id": "claude-ai-login", "name": "Claude Subscription", "description": "Use Claude subscription ",
              "type": "terminal", "args": ["--cli", "auth", "login", "--claudeai"] },
            { "id": "console-login", "name": "Anthropic Console", "type": "terminal",
              "args": ["--cli", "auth", "login", "--console"], "env": { "NO_BROWSER": "1", "SKIPPED": 3 } },
        ] });
        let logins = terminal_logins(&claude);
        assert_eq!(logins.len(), 2);
        let way = SignIn {
            id: "claude-ai-login".into(),
            name: "Claude Subscription".into(),
            about: "Use Claude subscription".into(),
        };
        assert_eq!(logins[0].way, way);
        assert_eq!(logins[0].args, ["--cli", "auth", "login", "--claudeai"]);
        assert_eq!(logins[1].env, std::collections::BTreeMap::from([("NO_BROWSER".to_owned(), "1".to_owned())]));
        let agy = json!({ "authMethods": [
            { "id": "oauth-personal", "name": "Log in with Google" },
            { "id": "terminal-login", "name": "Log in from the terminal", "type": "terminal", "args": ["--login"] },
            { "id": "", "type": "terminal" },
        ] });
        let logins = terminal_logins(&agy);
        assert_eq!(logins.iter().map(|login| login.way.id.as_str()).collect::<Vec<_>>(), ["terminal-login"]);
        assert!(terminal_logins(&json!({})).is_empty());
    }

    #[test]
    fn an_agent_that_must_be_signed_in_first_says_so_through_the_error_its_words_ride_in() {
        let refused = refusal(&json!({ "code": -32000, "message": "Authentication required" }));
        assert!(refused.to_string().starts_with("it is not signed in on this computer"));
        let why = anyhow::Error::new(refused).context("The agent could not open its own session");
        assert!(signed_out(&why));
        assert!(!signed_out(&anyhow::Error::new(refusal(&json!({ "code": -32603, "message": "Boom" })))));
    }

    #[test]
    fn gannets_words_reach_the_system_prompt_where_each_agent_takes_them() {
        let told = "You are working inside Gannet.";
        let appended = json!({ "mode": "append", "content": [{ "type": "text", "text": told }] });
        let claude = json!({ "agentCapabilities": { "promptCapabilities": { "image": true } } });
        let mut place = json!({ "cwd": "/code/web", "mcpServers": [] });
        tell(&mut place, &claude, told);
        assert_eq!(place["systemPrompt"], appended);
        assert!(place["_meta"].is_null());
        let antigravity = json!({ "agentCapabilities": { "loadSession": true,
            "_meta": { "antigravity": { "tier": true, "systemPrompt": { "append": true } } } } });
        let mut place = json!({ "cwd": "/code/web", "mcpServers": [] });
        tell(&mut place, &antigravity, told);
        assert_eq!(place["_meta"], json!({ "antigravity": { "systemPrompt": { "append": told } } }));
        assert_eq!(place["systemPrompt"], appended);
    }

    #[test]
    fn an_agent_hears_of_its_browser_only_when_its_session_has_one() {
        let mut start = Start {
            folders: vec!["/code/web".into()],
            agent_session: None,
            outbox: "/gannet/handed/w8".into(),
            inbox: "/gannet/received/w8".into(),
            attached: "/gannet/attached".into(),
            tool: Some(vec!["gannetd".into(), "tool".into()]),
            allowed: Vec::new(),
            browser: None,
        };
        let without = told(&start);
        assert!(!without.contains("agent-browser"), "{without}");
        start.browser = Some(Browser::plain("w8"));
        let with = told(&start);
        assert_eq!(with, format!("{without} {BROWSES}"));
        start.tool = None;
        assert!(told(&start).ends_with(BROWSES));
    }
}
