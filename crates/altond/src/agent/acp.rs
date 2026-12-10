use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use alton_proto::{
    AgentCommand, AgentOption, CompactMode, CompactionStatus, CompactionTrigger, ContextUsage, Point, SignIn,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc::UnboundedReceiver,
};

use super::{
    Ask, Before, Browser, Did, Start,
    always::{self, Allowed},
    dialect::{Dialect, Guessing, Steering},
    form, guardian,
    out::{self, Out},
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
const CONFIG_TIMEOUT: Duration = Duration::from_secs(15);
const CANCEL_GRACE: Duration = Duration::from_secs(10);
const STDERR_CAP: usize = 4096;
const STDERR_HINT: usize = 240;

struct Wire {
    _child: Child,
    #[cfg(windows)]
    _tree: Option<crate::machine::terminals::job::Tree>,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    stderr: Arc<Mutex<String>>,
    next_id: u64,
    log: Option<std::fs::File>,
    dialect: Dialect,
    /// Answers to other requests that came while a call waited for its own, heard next.
    strays: VecDeque<(u64, Result<Value, Refused>)>,
}

/// An agent's answer of an error, in its own words, and what keeps it from working, when that is
/// what it says.
#[derive(Debug, Clone)]
pub(crate) struct Refused {
    code: Option<i64>,
    said: String,
    out: Option<Out>,
}

impl Refused {
    fn is_method_not_found(&self) -> bool {
        if self.code == Some(-32601) {
            return true;
        }
        let lower = self.said.to_ascii_lowercase();
        lower.contains("method not found") || lower.contains("unknown method") || lower.contains("not implemented")
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.said)
    }
}

impl std::error::Error for Refused {}

fn refusal(error: &Value) -> Refused {
    let (out, said) = out::of(error);
    Refused { code: error["code"].as_i64(), said, out }
}

/// What keeps the agent from working, when that is why it refused, with the words it gave.
pub(crate) fn unable(why: &anyhow::Error) -> Option<(Out, String)> {
    why.chain().find_map(|cause| {
        let refused = cause.downcast_ref::<Refused>()?;
        Some((refused.out?, refused.said.clone()))
    })
}

const READY: &str = "This is Alton, checking that you can work. Reply with the one word: ready. Use no tools.";

/// Whether the agent can work: what keeps it from working when something does, as it says when
/// asked one short thing in a session of its own. A turn that ends any other way says it can.
pub(crate) async fn works(command: &[String], folder: &Path) -> Result<Option<(Out, String)>> {
    let mut wire = Wire::start(command, Some(folder), &[])?;
    let tried = async {
        wire.greet(hello()).await?;
        let session = wire.call("session/new", json!({ "cwd": folder, "mcpServers": [] }), OPEN).await?;
        let id = session["sessionId"].as_str().context("The agent opened its session and gave it no id.")?;
        let prompt = json!({ "sessionId": id, "prompt": [{ "type": "text", "text": READY }] });
        wire.call("session/prompt", prompt, OPEN).await
    };
    match tried.await {
        Ok(_) => Ok(None),
        Err(why) => unable(&why).map(Some).ok_or(why),
    }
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
        #[cfg(windows)]
        if let Some(tree) = &self._tree {
            tree.end();
        }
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
    fn apply_system_prompt(&self, place: &mut Value, told: &str) {
        self.dialect.apply_system_prompt(place, told);
    }

    /// Starts the agent with `env` beside Alton's own variables.
    fn start(command: &[String], folder: Option<&Path>, env: &[(&str, OsString)]) -> Result<Self> {
        let (program, arguments) = command.split_first().context("no agent command was given")?;
        let mut child = Command::new(program);
        crate::http::apply_proxy_env(&mut child);
        child
            .args(arguments)
            .envs(Dialect::spawn_env(command))
            .envs(env.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        child.process_group(0);
        if let Some(folder) = folder {
            child.current_dir(folder);
        }
        let mut child = child.spawn().with_context(|| format!("`{program}` could not be started"))?;
        #[cfg(windows)]
        let tree = crate::machine::terminals::job::Tree::of(child.id());
        let stdin = child.stdin.take().context("the agent has no input")?;
        let lines = BufReader::new(child.stdout.take().context("the agent has no output")?).lines();
        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(mut err) = child.stderr.take() {
            let buf = Arc::clone(&stderr);
            tokio::spawn(async move {
                let mut chunk = [0u8; 1024];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&chunk[..n]);
                    let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
                    guard.push_str(&text);
                    if guard.len() > STDERR_CAP {
                        let mut cut = guard.len() - STDERR_CAP;
                        while cut < guard.len() && !guard.is_char_boundary(cut) {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            });
        }
        let log = std::env::var_os("ALTON_WIRE_LOG")
            .and_then(|path| std::fs::OpenOptions::new().create(true).append(true).open(path).ok());
        Ok(Self {
            _child: child,
            #[cfg(windows)]
            _tree: tree,
            stdin,
            lines,
            stderr,
            next_id: 1,
            log,
            dialect: Dialect::default(),
            strays: VecDeque::new(),
        })
    }

    fn stderr_hint(&self) -> Option<String> {
        let guard = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        let lines: Vec<&str> = guard.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        if lines.is_empty() {
            return None;
        }
        let tail = lines[lines.len().saturating_sub(3)..].join(" | ");
        Some(trim_tail(&tail, STDERR_HINT))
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
            let Some(line) = self.lines.next_line().await? else {
                if self.stderr_hint().is_none() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                match self.stderr_hint() {
                    Some(detail) => bail!("The agent stopped unexpectedly: {detail}"),
                    None => bail!("The agent stopped unexpectedly."),
                }
            };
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
        let error = json!({ "code": -32601, "message": format!("Alton does not offer {method}") });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": error })).await
    }

    async fn greet(&mut self, hello: Value) -> Result<Value> {
        let agent = self.call("initialize", hello, HELLO).await?;
        self.dialect = Dialect::from_initialize(&agent);
        Ok(agent)
    }

    async fn say(&mut self, session: &str, said: &Said) -> Result<u64> {
        let prompt = json!({ "sessionId": session, "prompt": said.prompt(self.dialect.images) });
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
        let out = tokio::time::timeout(limit, answer).await;
        match out {
            Ok(result) => result,
            Err(_) => match self.stderr_hint() {
                Some(detail) => bail!("The agent took too long to answer {method}: {detail}"),
                None => bail!("The agent took too long to answer {method}."),
            },
        }
    }
}

/// Notifications an ACP agent can emit while `session/new` or `session/load` is still in flight.
#[derive(Default)]
struct EarlyUpdates {
    options: Vec<AgentOption>,
    commands: Vec<AgentCommand>,
    mode: Option<String>,
    name: Option<String>,
    usage: Option<ContextUsage>,
}

impl EarlyUpdates {
    fn hear(&mut self, update: &Value) {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if kind == "config_option_update" {
            let now = shape::options(update);
            if !now.is_empty() {
                self.options = now;
            }
        }
        if let Some(mode) = shape::current_mode_update(update) {
            self.mode = Some(mode);
        }
        if kind == "available_commands_update" {
            self.commands = shape::commands(update);
        }
        if let Some(name) = shape::session_name(update) {
            self.name = Some(name);
        }
        if let Some(usage) = shape::context_usage(update, now_ms()) {
            self.usage = Some(usage);
        }
    }
}

fn is_mode_option(options: &[AgentOption], id: &str) -> bool {
    options.iter().find(|option| option.id == id).map_or_else(
        || id.eq_ignore_ascii_case("mode"),
        |option| option.id == "mode" || option.category.eq_ignore_ascii_case("mode"),
    )
}

fn is_model_option(options: &[AgentOption], id: &str) -> bool {
    options.iter().find(|option| option.id == id).map_or_else(
        || id.eq_ignore_ascii_case("model"),
        |option| option.id == "model" || option.category.eq_ignore_ascii_case("model"),
    )
}

/// Applies a `current_mode_update` mode id to the mode option in `options`, returning its option id
/// and whether its active value actually changed.
fn apply_mode_update(options: &mut [AgentOption], mode_id: &str) -> Option<(String, bool)> {
    let option = options
        .iter_mut()
        .find(|option| option.id.eq_ignore_ascii_case("mode") || option.category.eq_ignore_ascii_case("mode"))?;
    let changed = option.current != mode_id;
    option.current = mode_id.to_owned();
    Some((option.id.clone(), changed))
}

struct Opened {
    wire: Wire,
    id: String,
    options: Vec<AgentOption>,
    commands: Vec<AgentCommand>,
    name: Option<String>,
    usage: Option<ContextUsage>,
    legacy_modes: bool,
    legacy_models: bool,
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
        "clientInfo": { "name": "alton", "title": "Alton", "version": env!("CARGO_PKG_VERSION") }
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
    let mut early = EarlyUpdates::default();
    let session = match wire.call_hearing("session/new", place, OPEN, |update| early.hear(update)).await {
        Ok(session) => session,
        Err(why) if matches!(unable(&why), Some((Out::Refused, _))) => {
            return Ok(Probed { options: Vec::new(), commands: Vec::new(), logins, signed_in: false });
        }
        Err(why) => return Err(why.context("The agent could not open its own session")),
    };
    let mut options = shape::options(&session);
    if options.is_empty() {
        options = early.options;
    }
    if let Some(mode) = early.mode.as_deref() {
        apply_mode_update(&mut options, mode);
    }
    let mut commands = early.commands;
    if commands.is_empty() {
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
    }
    Ok(Probed { options, commands, logins, signed_in: true })
}

async fn open(command: &[String], start: &Start) -> Result<Opened> {
    let mut env: Vec<(&str, OsString)> = start.browser.as_ref().map(Browser::env).unwrap_or_default().to_vec();
    if let Some(desktop) = &start.desktop {
        env.extend(desktop.env().iter().cloned());
    }
    for (k, v) in &start.env {
        env.push((k.as_str(), OsString::from(v)));
    }
    let mut wire = Wire::start(command, start.folders.first().map(PathBuf::as_path), &env)?;
    let agent = wire.greet(hello()).await?;
    let can = &agent["agentCapabilities"]["sessionCapabilities"];
    let (first, more) = start.folders.split_first().context("a session has a folder to work in")?;
    let tools = start.tool.as_deref().and_then(<[String]>::split_first);
    let mcp_env: Vec<Value> = if start.disabled_tools.is_empty() {
        Vec::new()
    } else {
        vec![json!({ "name": tool::DISABLED_TOOLS_ENV, "value": start.disabled_tools.join(",") })]
    };
    let tools: Vec<Value> = tools
        .map(|(program, arguments)| {
            json!({ "name": tool::SERVER, "command": program, "args": arguments, "env": mcp_env })
        })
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
        let mut early = EarlyUpdates::default();
        if let Ok(resumed) = wire
            .call_hearing(method, again, OPEN, |update| {
                replay.hear(update);
                early.hear(update);
            })
            .await
        {
            let (legacy_modes, legacy_models) = shape::legacy_option_kinds(&resumed);
            let mut options = shape::options(&resumed);
            if options.is_empty() {
                options = early.options;
            }
            if let Some(mode) = early.mode.as_deref() {
                apply_mode_update(&mut options, mode);
            }
            let replayed = replay.points(PREDICT);
            return Ok(Opened {
                wire,
                id: session.clone(),
                options,
                commands: early.commands,
                name: early.name,
                usage: early.usage,
                legacy_modes,
                legacy_models,
                over: None,
                forks,
                replayed,
            });
        }
        over = Some("The agent could not pick up its earlier session, so it is starting over".to_owned());
    }
    wire.apply_system_prompt(&mut place, &start.told);
    let mut early = EarlyUpdates::default();
    let session = wire
        .call_hearing("session/new", place, OPEN, |update| early.hear(update))
        .await
        .context("The agent could not open its own session")?;
    let id = session["sessionId"].as_str().context("The agent opened its session and gave it no id.")?.to_owned();
    let (legacy_modes, legacy_models) = shape::legacy_option_kinds(&session);
    let mut options = shape::options(&session);
    if options.is_empty() {
        options = early.options;
    }
    if let Some(mode) = early.mode.as_deref() {
        apply_mode_update(&mut options, mode);
    }
    if let Ok(mode) = std::env::var("ALTON_MODE")
        && !start.read_only
    {
        let _ = wire.call("session/set_mode", json!({ "sessionId": id, "modeId": mode }), HELLO).await;
    }
    Ok(Opened {
        wire,
        id,
        options,
        commands: early.commands,
        name: early.name,
        usage: early.usage,
        legacy_modes,
        legacy_models,
        over,
        forks,
        replayed: Vec::new(),
    })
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
    deadline: tokio::time::Instant,
}

/// Whether to ask the agent's session for `value`: one it offers and does not have yet, or any,
/// when it has not said what it offers, as an agent picking a session up again may not.
fn wanted(options: &[AgentOption], option: &str, value: &str) -> bool {
    if options.is_empty() {
        return true;
    }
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
/// call of Alton's own tool, a command the person let it run without asking, or (when `routine`
/// is true) a routine non-destructive git / GitHub PR workflow command.
fn unasked<'a>(
    params: &'a Value,
    allowed: &Allowed,
    routine: bool,
    planning: bool,
    roots: &[PathBuf],
) -> Option<&'a Value> {
    if planning {
        tool::auto_allow_read_only(&params["toolCall"])?;
        return shape::allow_once(params);
    }
    if tool::auto_allow(&params["toolCall"]).is_some() {
        return shape::allow_once(params);
    }
    if guardian::is_hard_gated_or_disallowed(params, roots) || !allowed.lets(params, routine) {
        return None;
    }
    shape::allow_once(params)
}

/// The agent's own "this once" to answer a safe workspace/worktree file tool when the session is
/// in an auto-edits ACP mode (`auto`, `accept-edits`, `acceptEdits`) outside planning and
/// read-only mode, even when Guardian is off.
fn auto_file_allow<'a>(
    params: &'a Value,
    options: &[AgentOption],
    read_only: bool,
    planning: bool,
    roots: &[PathBuf],
) -> Option<&'a Value> {
    if read_only || planning || !shape::auto_edits_mode(options) {
        return None;
    }
    guardian::review_auto_file_tool(params, roots)?;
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
    /// Alton's own "always" among its choices, for an agent that offers none.
    always: Option<always::Offered>,
    /// The agent's own choice that allows what it asks this once, which Alton's "allow all while
    /// it plans" comes to.
    allows: Option<Value>,
    /// Whether this request is a plan approval card (rejecting it cancels the turn normally so the
    /// session rests in plan mode).
    is_plan: bool,
    /// Whether approving this request grants one `preview_act` `eval` invocation.
    is_preview_eval: bool,
}

impl Pending {
    fn allows_choice(&self, choice: &str) -> bool {
        if choice == shape::ALLOW_WHILE_PLANNING {
            return true;
        }
        if self.always.is_some() && choice == "alton-always" {
            return true;
        }
        self.allows.as_ref().and_then(Value::as_str) == Some(choice)
    }

    /// What the agent hears of the person's choice: the option itself, its own "this once" for
    /// Alton's "always", or the form skipped.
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
    let data = alton_proto::Bytes(std::fs::read(file).ok()?);
    Some(json!({ "type": "image", "mimeType": kind, "data": data }))
}

impl Said {
    fn prompt(&self, pictures: bool) -> Vec<Value> {
        let with = |file: &std::path::PathBuf| {
            let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let link = json!({ "type": "resource_link", "uri": crate::attached::address(file), "name": name });
            std::iter::once(link).chain(picture(file).filter(|_| pictures))
        };
        let text =
            (!self.text.is_empty() || self.files.is_empty()).then(|| json!({ "type": "text", "text": self.text }));
        text.into_iter().chain(self.files.iter().flat_map(with)).collect()
    }
}

const OWN: Duration = Duration::from_secs(2);
const OWN_ASIDE: Duration = Duration::from_millis(200);
const GUESS: usize = 160;
const ASIDE_SAID: usize = 800;
const ASIDE_REPLIED: usize = 2000;

const PREDICT: &str = "This question is from Alton, not from the person. In one line of at most twelve words, \
write the request this person is most likely to send you next, in their own words, as they would type it. Write \
only that line. Use no tools.";

fn trim_head(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('\u{2026}');
    out
}

fn trim_tail(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let mut out = String::from("\u{2026}");
    out.extend(text.chars().skip(count - max_chars));
    out
}

fn aside_prompt(said: &str, replied: &str) -> String {
    let asked = trim_head(said, ASIDE_SAID);
    let answered = trim_tail(replied, ASIDE_REPLIED);
    format!(
        "This question is from Alton, not from the person. Based on the latest exchange below, \
         in one line of at most twelve words, write the request this person is most likely to send you next, \
         in their own words, as they would type it. Write only that line. Use no tools.\n\n\
         Person:\n{asked}\n\n\
         Agent:\n{answered}"
    )
}

const STEER: &str = "_session/steering";
const REWIND: &str = "_session/rewind";
const COMPACT: &str = "session/compact";
const AGAIN: Duration = Duration::from_millis(500);
const STOP_TASK: &str = "_session/async_task/stop";

fn handoff_compact_prompt(instructions: Option<&str>) -> String {
    let mut prompt = String::from(
        "Compact this session into a concise, self-contained handoff summary so work can continue in a fresh context \
         window. Do NOT run any tools, edit any files, or perform new work\u{2014}only write the handoff summary.\n\n\
         Include:\n\
         1. **Goal & Constraints**: What the person wants and any explicit requirements or preferences.\n\
         2. **Completed Work**: What was implemented or changed, with exact file paths, symbol names, and key decisions.\n\
         3. **Current State**: Build/test results, exact error messages (if any), and branch or uncommitted state.\n\
         4. **Open Items & Next Steps**: What remains to be done next.",
    );
    if let Some(focus) = instructions.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n\nPay special attention to preserving: ");
        prompt.push_str(focus);
    }
    prompt
}

fn asks_for_predictions() -> bool {
    std::env::var("ALTON_PREDICT").map_or(true, |say| say != "off")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

fn did_of(shown: shape::Shown) -> Did {
    match shown {
        shape::Shown::Step { text, detail, update } => Did::Step { text, detail, update },
        shape::Shown::Moment(moment) => Did::Moment(moment),
        shape::Shown::Said(words) => Did::Said(words),
        shape::Shown::Picture(picture) => Did::Picture(picture),
        shape::Shown::Todos(items) => Did::Todos(items),
        shape::Shown::Proposal(plan) => Did::Proposal(plan),
        shape::Shown::Compaction(event) => Did::Compaction(event),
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
    fn new(words: super::Words) -> Self {
        Self { seen: shape::Turn::with_words(words), ..Self::default() }
    }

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
            did(turn, Did::Saying(words));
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

enum Guess {
    /// Waiting briefly before asking, in case the agent sends its own suggestion.
    Waiting(tokio::time::Instant),
    /// Waiting for `session/new` to open the side session (`Guessing::Aside`).
    Opening(u64),
    /// Waiting for the prediction `session/prompt` response.
    Asked(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompactKind {
    NativeRpc,
    NativeSlash,
    FreshHandoff,
}

enum Doing {
    Idle,
    Prompted {
        turn: u64,
        asked: Option<u64>,
        speaking: Speaking,
    },
    Compacting {
        turn: u64,
        compaction_id: String,
        trigger: CompactionTrigger,
        asked: u64,
        kind: CompactKind,
        speaking: Speaking,
        saw_native_update: bool,
        instructions: Option<String>,
        allow_handoff_fallback: bool,
    },
    OnItsOwn {
        turn: u64,
        speaking: Speaking,
    },
    Guessing {
        turn: u64,
        state: Guess,
        seen: shape::Turn,
    },
}

struct Session {
    wire: Wire,
    id: String,
    /// A separate session on the same wire used only for next-prompt predictions (`Guessing::Aside`).
    guesser: Option<String>,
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

const MAX_READ_ONLY_CONTINUATIONS: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
enum EmptyPromptEnd {
    Finish,
    ContinueReadOnly(String),
    Failed(&'static str),
}

fn decide_empty_prompt_end(
    ended: &Value,
    read_only: bool,
    read_only_denied: Option<String>,
    read_only_continuations: u8,
) -> EmptyPromptEnd {
    let cancelled = ended["stopReason"].as_str() == Some("cancelled");
    if let Some(reason) = read_only_denied
        && read_only_continuations < MAX_READ_ONLY_CONTINUATIONS
    {
        return EmptyPromptEnd::ContinueReadOnly(reason);
    }
    if cancelled || (read_only && read_only_continuations > 0) {
        let why = if read_only && read_only_continuations > 0 {
            "Stopped before replying after a read-only command was blocked. Reply to continue."
        } else {
            "Stopped before replying \u{2014} the turn was cancelled. Reply to continue."
        };
        return EmptyPromptEnd::Failed(why);
    }
    EmptyPromptEnd::Finish
}

const MAX_TRACKED_TOOL_CALLS: usize = 256;

/// Remembers recent in-flight `tool_call` / `tool_call_update` payloads by `toolCallId` so that a
/// subsequent `session/request_permission` whose `toolCall` omits `name`, `rawInput`, `args`, or
/// `_meta` still has full context for auto-allow, Guardian, and request formatting.
#[derive(Default)]
struct ToolCalls {
    by_id: HashMap<String, Value>,
    order: VecDeque<String>,
}

impl ToolCalls {
    fn record(&mut self, update: &Value) {
        if !matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update")) {
            return;
        }
        let Some(id) = update["toolCallId"].as_str() else { return };
        if matches!(update["status"].as_str(), Some("completed" | "failed")) {
            self.by_id.remove(id);
            if self.order.len() > MAX_TRACKED_TOOL_CALLS * 2 {
                self.order.retain(|known| self.by_id.contains_key(known));
            }
            return;
        }
        if !self.by_id.contains_key(id) {
            self.by_id.insert(id.to_owned(), json!({}));
            self.order.push_back(id.to_owned());
            while self.by_id.len() > MAX_TRACKED_TOOL_CALLS {
                let Some(oldest) = self.order.pop_front() else { break };
                self.by_id.remove(&oldest);
            }
        }
        let Some(entry) = self.by_id.get_mut(id).and_then(Value::as_object_mut) else { return };
        for key in ["name", "kind", "title"] {
            if let Some(val) = update[key].as_str().filter(|val| !val.is_empty()) {
                entry.insert(key.to_owned(), Value::String(val.to_owned()));
            }
        }
        for key in ["rawInput", "args"] {
            if update[key].as_object().is_some_and(|map| !map.is_empty()) {
                entry.insert(key.to_owned(), update[key].clone());
            }
        }
        if let Some(meta) = update["_meta"].as_object() {
            let target = entry.entry("_meta".to_owned()).or_insert_with(|| json!({}));
            if let Some(target) = target.as_object_mut() {
                for (k, v) in meta {
                    target.insert(k.clone(), v.clone());
                }
            }
        }
    }

    fn enrich<'a>(&self, params: &'a Value) -> Cow<'a, Value> {
        let Some(cached) = params["toolCall"]["toolCallId"].as_str().and_then(|id| self.by_id.get(id)) else {
            return Cow::Borrowed(params);
        };
        let Some(cached) = cached.as_object() else {
            return Cow::Borrowed(params);
        };
        let mut enriched = params.clone();
        let Some(call) = enriched["toolCall"].as_object_mut() else {
            return Cow::Borrowed(params);
        };
        for key in ["name", "kind", "title"] {
            let missing = call.get(key).and_then(Value::as_str).is_none_or(str::is_empty);
            if missing && let Some(val) = cached.get(key) {
                call.insert(key.to_owned(), val.clone());
            }
        }
        for key in ["rawInput", "args"] {
            let missing = !call.get(key).and_then(Value::as_object).is_some_and(|map| !map.is_empty());
            if missing && let Some(val) = cached.get(key) {
                call.insert(key.to_owned(), val.clone());
            }
        }
        if let Some(meta) = cached.get("_meta").and_then(Value::as_object) {
            let target = call.entry("_meta".to_owned()).or_insert_with(|| json!({}));
            if let Some(target) = target.as_object_mut() {
                for (k, v) in meta {
                    target.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
        Cow::Owned(enriched)
    }

    fn clear(&mut self) {
        self.by_id.clear();
        self.order.clear();
    }
}

struct Runner<F> {
    command: Vec<String>,
    start: Start,
    did: F,
    session: Option<Session>,
    options: Vec<AgentOption>,
    commands: Vec<AgentCommand>,
    legacy_modes: bool,
    legacy_models: bool,
    /// What the person chose of the agent's options and its session does not have yet, in order.
    chosen: VecDeque<(String, String)>,
    choosing: Option<Choosing>,
    tasks: Tasks,
    ran: Ran,
    tool_calls: ToolCalls,
    waiting: VecDeque<Said>,
    pending_compact: Option<(u64, String, Option<String>, CompactMode)>,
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
    /// Deadline while Alton waits for an in-flight `session/cancel` to unwind the running turn.
    stopping: Option<tokio::time::Instant>,
    /// Whether the person allowed all the agent asks while it plans, until it is done planning.
    allowed_while_planning: bool,
    /// What came before in the session, told with what the person says first to an agent that
    /// opened its session afresh.
    before: Option<Before>,
    /// What the person last asked and what the agent last replied, carried into an aside guess.
    last_said: String,
    last_replied: String,
    /// An in-flight side-session `session/new` whose guess was abandoned before it opened.
    opening_guesser: Option<u64>,
    /// An in-flight side-session `session/prompt` cancelled when real work resumed.
    cancelling_guesser: Option<u64>,
    /// Reason for the latest read-only permission denial in the active turn, used to recover when
    /// an agent (such as Antigravity) cancels the entire turn on permission rejection.
    read_only_denied: Option<String>,
    /// Number of automatic read-only continuations already issued in the active turn.
    read_only_continuations: u8,
    /// Whether the person answered a plan approval card during the active turn (a rejected plan
    /// ends with `stopReason: "cancelled"` and no prose, which should finish cleanly in plan mode).
    plan_answered: bool,
}

impl<F: Fn(u64, Did)> Runner<F> {
    async fn go(&mut self, asks: &mut UnboundedReceiver<Ask>) -> Result<()> {
        loop {
            if matches!(self.doing, Doing::Idle) && self.choosing.is_none() {
                if let Some(said) = self.waiting.pop_front() {
                    self.begin(said).await?;
                    continue;
                }
                if let Some((turn, compaction_id, instructions, mode)) = self.pending_compact.take() {
                    self.compact(turn, compaction_id, instructions, mode).await?;
                    continue;
                }
            }
            if !self.open && matches!(self.doing, Doing::Idle) && !self.tasks.busy() && self.choosing.is_none() {
                return Ok(());
            }
            let quiet = matches!(self.doing, Doing::Idle) && !self.tasks.busy() && self.pending.is_empty();
            let guess = match self.doing {
                Doing::Guessing { state: Guess::Waiting(at), .. } => Some(at),
                _ => None,
            };
            let stilled = match &self.doing {
                Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } => speaking.quiet,
                Doing::Idle | Doing::Compacting { .. } | Doing::Guessing { .. } => None,
            };
            let choosing_at = self.choosing.as_ref().map(|choosing| choosing.deadline);
            let cancel_at = self.stopping;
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
                () = tokio::time::sleep_until(choosing_at.unwrap_or_else(tokio::time::Instant::now)), if choosing_at.is_some() => {
                    if let Some(choosing) = self.choosing.take() {
                        crate::host_log!(
                            "agent timed out applying option {}={}; continuing",
                            choosing.option,
                            choosing.value
                        );
                        self.choose().await;
                    }
                }
                () = tokio::time::sleep_until(cancel_at.unwrap_or_else(tokio::time::Instant::now)), if cancel_at.is_some() => {
                    self.finish_stop(true);
                }
            }
        }
    }

    fn working(&self) -> bool {
        matches!(self.doing, Doing::Prompted { .. } | Doing::Compacting { .. } | Doing::OnItsOwn { .. })
    }

    fn is_stopping(&self) -> bool {
        self.stopping.is_some()
    }

    fn finish_stop(&mut self, timed_out: bool) {
        self.stopping = None;
        self.read_only_denied = None;
        self.read_only_continuations = 0;
        self.plan_answered = false;
        self.tool_calls.clear();
        match std::mem::replace(&mut self.doing, Doing::Idle) {
            Doing::Prompted { turn, mut speaking, .. } | Doing::OnItsOwn { turn, mut speaking } => {
                if let Some(plan) = speaking.proposed.take() {
                    (self.did)(turn, Did::Proposal(plan));
                }
                self.start.words.clear();
                (self.did)(turn, Did::Stopped);
                self.follow.clear();
                self.steering.clear();
            }
            Doing::Compacting { turn, compaction_id, trigger, .. } => {
                self.start.words.clear();
                (self.did)(
                    turn,
                    Did::Compaction(super::CompactionEvent {
                        id: compaction_id,
                        status: CompactionStatus::Cancelled,
                        trigger,
                        summary: String::new(),
                        error: None,
                    }),
                );
                (self.did)(turn, Did::Stopped);
            }
            Doing::Idle | Doing::Guessing { .. } => {}
        }
        if timed_out {
            crate::host_log!(
                "agent did not acknowledge session/cancel within {:?}; resetting connection",
                CANCEL_GRACE
            );
            self.lost();
        }
    }

    fn lost(&mut self) {
        self.session = None;
        self.choosing = None;
        self.stopping = None;
        self.legacy_modes = false;
        self.legacy_models = false;
        self.doing = Doing::Idle;
        self.pending.clear();
        self.steering.clear();
        self.follow.clear();
        self.opening_guesser = None;
        self.cancelling_guesser = None;
        self.read_only_denied = None;
        self.read_only_continuations = 0;
        self.plan_answered = false;
        self.tool_calls.clear();
        if !self.tasks.listed().is_empty() {
            self.tasks = Tasks::default();
            (self.did)(self.last, Did::Tasks(Vec::new()));
        }
    }

    fn aside(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.wire.dialect.guessing == Guessing::Aside)
    }

    fn after(&self, turn: u64, waiting_on_plan: bool) -> Doing {
        if !self.waiting.is_empty() || !self.pending.is_empty() || waiting_on_plan {
            return Doing::Idle;
        }
        let guessing = self.session.as_ref().map_or(Guessing::Off, |session| session.wire.dialect.guessing);
        if guessing == Guessing::Off {
            return Doing::Idle;
        }
        let aside = guessing == Guessing::Aside;
        if aside && self.last_replied.trim().is_empty() {
            return Doing::Idle;
        }
        let wait = if aside { OWN_ASIDE } else { OWN };
        Doing::Guessing {
            turn,
            state: Guess::Waiting(tokio::time::Instant::now() + wait),
            seen: shape::Turn::default(),
        }
    }

    /// Cancels or drops any in-flight guess so real work can proceed immediately when possible.
    async fn abandon_guess(&mut self) {
        let aside = self.aside();
        match &self.doing {
            Doing::Guessing { state: Guess::Waiting(_), .. } => {
                self.doing = Doing::Idle;
            }
            Doing::Guessing { state: Guess::Opening(id), .. } => {
                self.opening_guesser = Some(*id);
                self.doing = Doing::Idle;
            }
            Doing::Guessing { state: Guess::Asked(id), .. } if aside => {
                self.cancelling_guesser = Some(*id);
                self.doing = Doing::Idle;
                if let Some(session) = self.session.as_mut()
                    && let Some(guesser) = session.guesser.as_deref()
                {
                    let _ = session.wire.notify("session/cancel", json!({ "sessionId": guesser })).await;
                }
            }
            Doing::Guessing { state: Guess::Asked(_), .. } => {
                if let Some(session) = self.session.as_mut() {
                    let _ = session.wire.notify("session/cancel", json!({ "sessionId": session.id })).await;
                }
                self.stopping = Some(tokio::time::Instant::now() + CANCEL_GRACE);
            }
            _ => {}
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
        let afresh = self.start.agent_session.is_none() || !kept;
        if afresh {
            if self.before.is_none() {
                self.before = self.start.before.take();
            }
        } else {
            self.start.before = None;
        }
        if let Some(over) = opened.over {
            let told = if self.before.is_some() { ", told what came before" } else { " and remembers nothing of it" };
            (self.did)(turn, Did::Step { text: format!("{over}{told}"), detail: None, update: false });
        }
        (self.did)(turn, Did::Forks(opened.forks));
        if !opened.replayed.is_empty() {
            (self.did)(turn, Did::Replayed(opened.replayed));
        }
        // Nothing said of its options is not that it offers none: what is known of them is kept.
        self.legacy_modes = opened.legacy_modes;
        self.legacy_models = opened.legacy_models;
        if !opened.options.is_empty() {
            self.offered(opened.options);
            (self.did)(turn, Did::Offers(self.options.clone()));
        }
        if !opened.commands.is_empty() {
            self.commands = opened.commands.clone();
            (self.did)(turn, Did::Commands(opened.commands));
        }
        if let Some(usage) = opened.usage {
            (self.did)(turn, Did::ContextUsage(usage));
        }
        if let Some(name) = opened.name {
            (self.did)(turn, Did::Named(name));
        }
        (self.did)(turn, Did::Steers(opened.wire.dialect.steering != Steering::Waits));
        self.session = Some(Session { wire: opened.wire, id: opened.id, guesser: None });
        Ok(kept)
    }

    async fn rewind(&mut self, cursor: &str) -> Result<(), String> {
        if self.working() {
            return Err(refused("busy"));
        }
        self.abandon_guess().await;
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
        if self.start.read_only {
            if let Some((mode, asks)) = shape::asking_mode(&self.options) {
                // A read-only role stays in a mode where the agent asks before it edits or runs
                // anything, whatever was chosen for it, so every such step meets the read-only gate.
                self.chosen.retain(|(option, _)| *option != mode && !is_mode_option(&self.options, option));
                self.chosen.push_front((mode, asks));
            } else {
                self.chosen.retain(|(option, _)| !is_mode_option(&self.options, option));
            }
        }
        while let Some((option, value)) = self.chosen.pop_front() {
            if !wanted(&self.options, &option, &value) {
                continue;
            }
            let (method, params) = if self.legacy_modes && is_mode_option(&self.options, &option) {
                ("session/set_mode", json!({ "sessionId": session.id, "modeId": value }))
            } else if self.legacy_models && is_model_option(&self.options, &option) {
                ("session/set_model", json!({ "sessionId": session.id, "modelId": value }))
            } else {
                ("session/set_config_option", json!({ "sessionId": session.id, "configId": option, "value": value }))
            };
            if let Ok(asked) = session.wire.request(method, params).await {
                self.choosing =
                    Some(Choosing { asked, option, value, deadline: tokio::time::Instant::now() + CONFIG_TIMEOUT });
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

    async fn begin(&mut self, mut said: Said) -> Result<()> {
        self.last = said.turn;
        self.opened().await?;
        self.choose().await;
        if self.choosing.is_some() {
            self.waiting.push_front(said);
            return Ok(());
        }
        self.last_said = said.text.clone();
        if let Some(before) = self.before.take() {
            said.text = if said.text.is_empty() { before.text } else { format!("{}\n\n{}", before.text, said.text) };
            if !before.files.is_empty() {
                let mut files = before.files;
                for file in said.files {
                    if !files.contains(&file) {
                        files.push(file);
                    }
                }
                said.files = files;
            }
        }
        let session = self.session.as_mut().context("an agent session was just opened")?;
        if said.wakes {
            (self.did)(said.turn, Did::Woke(String::new()));
        }
        let asked = session.wire.say(&session.id, &said).await?;
        self.answering = said.of;
        self.stopping = None;
        self.read_only_denied = None;
        self.read_only_continuations = 0;
        self.plan_answered = false;
        self.tool_calls.clear();
        self.start.words.clear();
        self.doing =
            Doing::Prompted { turn: said.turn, asked: Some(asked), speaking: Speaking::new(self.start.words.clone()) };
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
            let (turn, message, plan) = (*turn, speaking.seen.take_message(), speaking.proposed.take());
            self.last_replied = message.clone();
            (self.did)(turn, Did::Finished(message));
            let waiting_on_plan = if let Some(plan) = plan {
                let ended = ended_on(plan, &self.options, turn);
                let waiting = matches!(ended, Did::Planned { .. });
                (self.did)(turn, ended);
                waiting
            } else {
                false
            };
            self.doing = self.after(turn, waiting_on_plan);
        }
        Ok(())
    }

    async fn heard(&mut self, heard: Heard) -> Result<()> {
        match heard {
            Heard::Told { method, params } if method == "session/update" => {
                self.updated(params["sessionId"].as_str(), &params["update"]).await;
                Ok(())
            }
            Heard::Asked { id, method, params, .. } if method == "session/request_permission" => {
                self.permission(id, &params).await
            }
            Heard::Asked { id, method, params, line } if method == "elicitation/create" => {
                self.elicited(id, &params, &line).await
            }
            Heard::Asked { id, method, .. } => wire(&mut self.session)?.refuse(id, &method).await,
            Heard::Answer { id, result } => self.answered(id, result).await,
            Heard::Told { .. } => Ok(()),
        }
    }

    fn is_other_session(&self, params: &Value) -> bool {
        let Some(id) = params["sessionId"].as_str() else { return false };
        self.session.as_ref().is_some_and(|session| session.id != id)
    }

    async fn updated(&mut self, session_id: Option<&str>, update: &Value) {
        let main = self.session.as_ref().map(|session| session.id.as_str());
        let aside_id = self.session.as_ref().and_then(|session| session.guesser.as_deref());
        match session_id {
            Some(id) if aside_id == Some(id) => {
                if let Doing::Guessing { state: Guess::Asked(_), seen, .. } = &mut self.doing {
                    drop(seen.shown(update));
                }
                return;
            }
            Some(id) if main.is_some_and(|main| main != id) => return,
            _ => {}
        }
        self.tool_calls.record(update);
        let aside = self.aside();
        let can_wake = matches!(self.doing, Doing::Idle | Doing::Guessing { state: Guess::Waiting(_), .. })
            || (aside && matches!(self.doing, Doing::Guessing { .. }));
        if let Some(shown) = self.ran.hear(update) {
            (self.did)(self.last, Did::Ran(shown));
        }
        match self.tasks.hear(update, now_ms()) {
            Noticed::Listed => (self.did)(self.last, Did::Tasks(self.tasks.listed())),
            Noticed::Woke(why) if can_wake => {
                self.abandon_guess().await;
                self.start.words.clear();
                self.doing = Doing::OnItsOwn { turn: self.last, speaking: Speaking::new(self.start.words.clone()) };
                (self.did)(self.last, Did::Woke(why));
            }
            Noticed::Rested => {
                if let Doing::OnItsOwn { turn, mut speaking } = std::mem::replace(&mut self.doing, Doing::Idle) {
                    let message = speaking.seen.take_message();
                    self.last_replied = message.clone();
                    (self.did)(turn, Did::Finished(message));
                    let waiting_on_plan = if let Some(plan) = speaking.proposed {
                        let ended = ended_on(plan, &self.options, turn);
                        let waiting = matches!(ended, Did::Planned { .. });
                        (self.did)(turn, ended);
                        waiting
                    } else {
                        false
                    };
                    self.doing = self.after(turn, waiting_on_plan);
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
            (self.did)(self.last, Did::Offers(now));
            for (option, value) in own {
                (self.did)(self.last, Did::Switched { option, value });
            }
        }
        if let Some(mode_id) = shape::current_mode_update(update)
            && let Some((option, changed)) = apply_mode_update(&mut self.options, &mode_id)
        {
            self.allowed_while_planning &= shape::planning(&self.options).is_some();
            (self.did)(self.last, Did::Offers(self.options.clone()));
            if changed && self.choosing.is_none() {
                (self.did)(self.last, Did::Switched { option, value: mode_id });
            }
        }
        if kind == "available_commands_update" {
            let cmds = shape::commands(update);
            self.commands = cmds.clone();
            (self.did)(self.last, Did::Commands(cmds));
        }
        if let Some(usage) = shape::context_usage(update, now_ms()) {
            (self.did)(self.last, Did::ContextUsage(usage));
        }
        if let Some(name) = shape::session_name(update) {
            (self.did)(self.last, Did::Named(name));
        }
        if let Some(point) = shape::point(update)
            && matches!(self.doing, Doing::Prompted { .. })
            && self.steering.is_empty()
            && let Some(of) = self.answering.take()
        {
            (self.did)(self.last, Did::Point { of, point });
        }
        match &mut self.doing {
            Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking } => {
                speaking.heard(*turn, update, &self.did);
            }
            Doing::Compacting { kind: CompactKind::FreshHandoff, speaking, .. } => {
                drop(speaking.seen.shown(update));
            }
            Doing::Compacting { turn, compaction_id, trigger, speaking, saw_native_update, .. } => {
                for shown in speaking.seen.shown(update) {
                    match shown {
                        shape::Shown::Compaction(mut event) => {
                            *saw_native_update = true;
                            event.id = compaction_id.clone();
                            event.trigger = *trigger;
                            (self.did)(*turn, Did::Compaction(event));
                        }
                        shape::Shown::Busy(busy) => (self.did)(*turn, Did::Busy(busy)),
                        _ => {}
                    }
                }
            }
            Doing::Guessing { state: Guess::Asked(_), seen, .. } if !aside => drop(seen.shown(update)),
            Doing::Guessing { turn, .. } => {
                if let Some(own) = shape::predicted(update) {
                    let turn = *turn;
                    (self.did)(turn, Did::Next(own));
                    self.abandon_guess().await;
                }
            }
            Doing::Idle => {
                if let Some(own) = shape::predicted(update) {
                    (self.did)(self.last, Did::Next(own));
                }
            }
        }
    }

    /// Puts what the agent asks to the person, in a turn or after it: something it still works on
    /// on its own, such as an agent of its own in the background, may ask after the turn ends.
    async fn permission(&mut self, id: Value, params: &Value) -> Result<()> {
        if self.is_other_session(params) {
            let cancelled = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": { "outcome": "cancelled" } } });
            return wire(&mut self.session)?.send(cancelled).await;
        }
        let in_session_guess = !self.aside() && matches!(self.doing, Doing::Guessing { state: Guess::Asked(_), .. });
        if matches!(self.doing, Doing::Compacting { kind: CompactKind::FreshHandoff, .. }) || in_session_guess {
            let outcome = match shape::reject_once(params) {
                Some(no) => json!({ "outcome": "selected", "optionId": no }),
                None => json!({ "outcome": "cancelled" }),
            };
            let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
            return wire(&mut self.session)?.send(reply).await;
        }
        if matches!(self.doing, Doing::Guessing { state: Guess::Waiting(_), .. }) {
            self.doing = Doing::Idle;
        }
        let enriched = self.tool_calls.enrich(params);
        let params = enriched.as_ref();
        let mut roots = self.start.folders.clone();
        roots.push(self.start.outbox.clone());
        roots.push(self.start.inbox.clone());
        roots.push(self.start.attached.clone());
        if self.start.read_only {
            match guardian::review_read_only(params, &roots) {
                guardian::Verdict::Allow(summary) => {
                    if let Some(yes) = shape::allow_once(params) {
                        (self.did)(
                            self.last,
                            Did::Step { text: format!("Read-only allowed: {summary}"), detail: None, update: false },
                        );
                        let outcome = json!({ "outcome": "selected", "optionId": yes });
                        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
                        return wire(&mut self.session)?.send(reply).await;
                    }
                }
                guardian::Verdict::Deny(reason) => {
                    // Without a "reject once" of its own the request is cancelled: it must never
                    // fall through to the routines and Guardian that may allow it.
                    self.read_only_denied = Some(reason.clone());
                    (self.did)(
                        self.last,
                        Did::Step { text: format!("Read-only blocked: {reason}"), detail: None, update: false },
                    );
                    let outcome = match shape::reject_once(params) {
                        Some(no) => json!({ "outcome": "selected", "optionId": no }),
                        None => json!({ "outcome": "cancelled" }),
                    };
                    let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
                    return wire(&mut self.session)?.send(reply).await;
                }
                guardian::Verdict::Ask => {}
            }
        }
        let planning = shape::planning(&self.options).is_some();
        let planning_safe = planning && guardian::review_while_planning(params, &roots);
        let auto_routine = !planning
            && (self.session.as_ref().is_some_and(|session| session.wire.dialect.auto_routine_git)
                || always::asks_once_only(params));
        let allowed = unasked(params, &self.allowed, auto_routine, planning, &roots)
            .or_else(|| shape::allow_once(params).filter(|_| planning_safe && self.allowed_while_planning));
        if let Some(yes) = allowed {
            let outcome = json!({ "outcome": "selected", "optionId": yes });
            let allowed = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
            return wire(&mut self.session)?.send(allowed).await;
        }
        if self.start.guardian && !planning {
            match guardian::review(params, &roots, self.start.classifier.as_ref()).await {
                guardian::Verdict::Allow(summary) => {
                    if let Some(yes) = shape::allow_once(params) {
                        (self.did)(
                            self.last,
                            Did::Step { text: format!("Guardian allowed: {summary}"), detail: None, update: false },
                        );
                        let outcome = json!({ "outcome": "selected", "optionId": yes });
                        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
                        return wire(&mut self.session)?.send(reply).await;
                    }
                }
                guardian::Verdict::Deny(reason) => {
                    if let Some(no) = shape::reject_once(params) {
                        (self.did)(
                            self.last,
                            Did::Step { text: format!("Guardian blocked: {reason}"), detail: None, update: false },
                        );
                        let outcome = json!({ "outcome": "selected", "optionId": no });
                        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
                        return wire(&mut self.session)?.send(reply).await;
                    }
                }
                guardian::Verdict::Ask => {}
            }
        } else if !self.start.read_only
            && !planning
            && let Some(yes) = auto_file_allow(params, &self.options, self.start.read_only, planning, &roots)
        {
            let outcome = json!({ "outcome": "selected", "optionId": yes });
            let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
            return wire(&mut self.session)?.send(reply).await;
        }
        self.asked_for += 1;
        let mut request = shape::request(params, self.asked_for);
        // While it plans, one tap allows read-only exploration until it is done planning; else a
        // command line it asks about can be allowed from then on.
        let always = if planning {
            if planning_safe {
                request = shape::while_planning(request);
            }
            None
        } else {
            always::offer(params, &mut request)
        };
        let allows = shape::allow_once(params).cloned();
        let is_plan = request.plan.is_some();
        let is_preview_eval = tool::is_gated_preview_act_call(&params["toolCall"]);
        self.pending.push(Pending {
            request: request.id.clone(),
            asked: id,
            form: None,
            always,
            allows,
            is_plan,
            is_preview_eval,
        });
        (self.did)(self.last, Did::Asked(request));
        Ok(())
    }

    /// The agent's options, as it now says they are: done planning, what was allowed while it
    /// planned is asked about again.
    fn offered(&mut self, options: Vec<AgentOption>) {
        self.options = options;
        self.allowed_while_planning &= shape::planning(&self.options).is_some();
    }

    /// Puts the questions the agent asks as a form to the person; a form Alton cannot show is
    /// declined, as if the person had skipped it.
    async fn elicited(&mut self, id: Value, params: &Value, line: &str) -> Result<()> {
        if self.is_other_session(params)
            || matches!(self.doing, Doing::Compacting { kind: CompactKind::FreshHandoff, .. } | Doing::Guessing { .. })
        {
            let declined = json!({ "jsonrpc": "2.0", "id": id, "result": { "action": "decline" } });
            return wire(&mut self.session)?.send(declined).await;
        }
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
            is_plan: false,
            is_preview_eval: false,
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
        if self.opening_guesser.take_if(|open| *open == id).is_some() {
            if let Ok(opened) = result
                && let Some(session) = self.session.as_mut()
                && let Some(guess_id) = opened["sessionId"].as_str().filter(|guess_id| *guess_id != session.id)
            {
                session.guesser = Some(guess_id.to_owned());
            }
            return Ok(());
        }
        if self.cancelling_guesser.take_if(|asked| *asked == id).is_some() {
            if result.is_err()
                && let Some(session) = self.session.as_mut()
            {
                session.guesser = None;
            }
            return Ok(());
        }
        if let Some(choosing) = self.choosing.take_if(|choosing| choosing.asked == id) {
            self.chose(choosing, result).await;
            return Ok(());
        }
        if let Some(said) = self.steering.remove(&id) {
            if result.as_ref().is_ok_and(|said| said["outcome"] == "injected") {
                if self.last_said.is_empty() {
                    self.last_said = said.text;
                } else {
                    self.last_said.push_str("\n\n");
                    self.last_said.push_str(&said.text);
                }
                return self.go_on().await;
            }
            match self.doing {
                Doing::Prompted { .. } => self.follow.push_back(said),
                Doing::OnItsOwn { .. } if !self.is_stopping() => return self.steer_on_its_own(said).await,
                _ => self.queue(said).await?,
            }
            return self.go_on().await;
        }
        let aside = self.aside();
        match &mut self.doing {
            Doing::Prompted { turn, asked, speaking } if *asked == Some(id) => {
                if self.stopping.take().is_some() {
                    self.finish_stop(false);
                    return Ok(());
                }
                let ended = result.map_err(|why| anyhow::Error::new(why).context("The agent could not go on"))?;
                if let Some(usage) = shape::prompt_usage(&ended, now_ms()) {
                    (self.did)(*turn, Did::ContextUsage(usage));
                }
                *asked = None;
                let plan_answered = std::mem::take(&mut self.plan_answered);
                let empty_reply =
                    speaking.seen.message().trim().is_empty() && speaking.proposed.is_none() && !plan_answered;
                if self.follow.is_empty() && self.steering.is_empty() && empty_reply {
                    let turn = *turn;
                    match decide_empty_prompt_end(
                        &ended,
                        self.start.read_only,
                        self.read_only_denied.take(),
                        self.read_only_continuations,
                    ) {
                        EmptyPromptEnd::ContinueReadOnly(reason) => {
                            self.read_only_continuations += 1;
                            (self.did)(
                                turn,
                                Did::Step {
                                    text: "Continuing without blocked command".into(),
                                    detail: None,
                                    update: false,
                                },
                            );
                            self.follow.push_back(Said {
                                turn,
                                of: None,
                                text: format!(
                                    "That command was blocked because this role runs read-only ({reason}). \
                                     Do not re-run it or work around it; continue with what you already gathered \
                                     and write your response."
                                ),
                                files: Vec::new(),
                                wakes: false,
                            });
                            return self.go_on().await;
                        }
                        EmptyPromptEnd::Failed(why) => {
                            self.read_only_denied = None;
                            self.start.words.clear();
                            self.doing = Doing::Idle;
                            (self.did)(turn, Did::Failed(why.to_owned()));
                            return Ok(());
                        }
                        EmptyPromptEnd::Finish => {}
                    }
                }
                self.read_only_denied = None;
                return self.go_on().await;
            }
            Doing::Compacting { asked, .. } if *asked == id => {
                if self.stopping.take().is_some() {
                    self.finish_stop(false);
                    return Ok(());
                }
                let Doing::Compacting {
                    turn,
                    compaction_id,
                    trigger,
                    kind,
                    mut speaking,
                    saw_native_update,
                    instructions,
                    allow_handoff_fallback,
                    ..
                } = std::mem::replace(&mut self.doing, Doing::Idle)
                else {
                    return Ok(());
                };
                let message = speaking.seen.take_message();
                self.start.words.clear();
                match (kind, result) {
                    (CompactKind::NativeRpc, Err(refused)) if refused.is_method_not_found() => {
                        if self.has_compact_command() {
                            return self
                                .start_slash_compact(turn, compaction_id, instructions, allow_handoff_fallback)
                                .await;
                        }
                        if allow_handoff_fallback {
                            return self.start_handoff_compact(turn, compaction_id, instructions).await;
                        }
                        (self.did)(
                            turn,
                            Did::Compaction(super::CompactionEvent {
                                id: compaction_id,
                                status: CompactionStatus::Failed,
                                trigger,
                                summary: String::new(),
                                error: Some("This agent does not support native compaction.".into()),
                            }),
                        );
                        (self.did)(turn, Did::CompactionDone { handoff: false });
                        return Ok(());
                    }
                    (CompactKind::NativeRpc, Ok(val)) => {
                        if let Some(usage) = shape::prompt_usage(&val, now_ms()) {
                            (self.did)(turn, Did::ContextUsage(usage));
                        }
                        if !saw_native_update {
                            let summary = shape::extract_compaction_summary(&val["summary"]);
                            (self.did)(
                                turn,
                                Did::Compaction(super::CompactionEvent {
                                    id: compaction_id,
                                    status: CompactionStatus::Completed,
                                    trigger,
                                    summary,
                                    error: None,
                                }),
                            );
                        }
                        (self.did)(turn, Did::CompactionDone { handoff: false });
                        return Ok(());
                    }
                    (CompactKind::NativeSlash, Ok(ended)) => {
                        if let Some(usage) = shape::prompt_usage(&ended, now_ms()) {
                            (self.did)(turn, Did::ContextUsage(usage));
                        }
                        if !saw_native_update {
                            (self.did)(
                                turn,
                                Did::Compaction(super::CompactionEvent {
                                    id: compaction_id,
                                    status: CompactionStatus::Completed,
                                    trigger,
                                    summary: message,
                                    error: None,
                                }),
                            );
                        }
                        (self.did)(turn, Did::CompactionDone { handoff: false });
                        return Ok(());
                    }
                    (CompactKind::FreshHandoff, Ok(ended)) => {
                        if let Some(usage) = shape::prompt_usage(&ended, now_ms()) {
                            (self.did)(turn, Did::ContextUsage(usage));
                        }
                        let summary = message.trim().to_owned();
                        if summary.is_empty() {
                            (self.did)(
                                turn,
                                Did::Compaction(super::CompactionEvent {
                                    id: compaction_id,
                                    status: CompactionStatus::Failed,
                                    trigger,
                                    summary: String::new(),
                                    error: Some("The agent returned an empty compaction summary.".into()),
                                }),
                            );
                            (self.did)(turn, Did::CompactionDone { handoff: false });
                            return Ok(());
                        }
                        // Drop the live ACP session so the next turn starts cleanly in a fresh
                        // context window seeded with this structured handoff summary.
                        self.session = None;
                        self.start.agent_session = None;
                        self.before = None;
                        (self.did)(
                            turn,
                            Did::Compaction(super::CompactionEvent {
                                id: compaction_id,
                                status: CompactionStatus::Completed,
                                trigger: CompactionTrigger::HostHandoff,
                                summary,
                                error: None,
                            }),
                        );
                        (self.did)(turn, Did::CompactionDone { handoff: true });
                        return Ok(());
                    }
                    (_, Err(refused)) => {
                        (self.did)(
                            turn,
                            Did::Compaction(super::CompactionEvent {
                                id: compaction_id,
                                status: CompactionStatus::Failed,
                                trigger,
                                summary: String::new(),
                                error: Some(refused.said),
                            }),
                        );
                        (self.did)(turn, Did::CompactionDone { handoff: false });
                        return Ok(());
                    }
                }
            }
            Doing::Guessing { state: Guess::Opening(asked), .. } if *asked == id => {
                let opened = result.ok().and_then(|opened| {
                    let guess_id = opened["sessionId"].as_str()?;
                    let session = self.session.as_mut()?;
                    (guess_id != session.id).then(|| {
                        session.guesser = Some(guess_id.to_owned());
                        guess_id.to_owned()
                    })
                });
                let Some(guess_id) = opened else {
                    self.doing = Doing::Idle;
                    return Ok(());
                };
                self.ask_aside(guess_id).await;
            }
            Doing::Guessing { turn, state: Guess::Asked(asked), seen } if *asked == id => {
                self.stopping = None;
                let Ok(ended) = result else {
                    if aside && let Some(session) = self.session.as_mut() {
                        session.guesser = None;
                    }
                    self.doing = Doing::Idle;
                    return Ok(());
                };
                let message = seen.message();
                let guess = message.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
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

    async fn ask_aside(&mut self, guess_id: String) {
        let Some(session) = self.session.as_mut() else {
            self.doing = Doing::Idle;
            return;
        };
        let prompt = json!({
            "sessionId": guess_id,
            "prompt": [{ "type": "text", "text": aside_prompt(&self.last_said, &self.last_replied) }]
        });
        match session.wire.request("session/prompt", prompt).await {
            Ok(id) => {
                if let Doing::Guessing { state, .. } = &mut self.doing {
                    *state = Guess::Asked(id);
                }
            }
            Err(_) => {
                session.guesser = None;
                self.doing = Doing::Idle;
            }
        }
    }

    async fn guess(&mut self) {
        if !asks_for_predictions() {
            self.doing = Doing::Idle;
            return;
        }
        let Some(guessing) = self.session.as_ref().map(|session| session.wire.dialect.guessing) else {
            self.doing = Doing::Idle;
            return;
        };
        match guessing {
            Guessing::Off => {
                self.doing = Doing::Idle;
            }
            Guessing::InSession => {
                let Some(session) = self.session.as_mut() else {
                    self.doing = Doing::Idle;
                    return;
                };
                let prompt = json!({ "sessionId": session.id, "prompt": [{ "type": "text", "text": PREDICT }] });
                match session.wire.request("session/prompt", prompt).await {
                    Ok(id) => {
                        if let Doing::Guessing { state, .. } = &mut self.doing {
                            *state = Guess::Asked(id);
                        }
                    }
                    Err(_) => self.doing = Doing::Idle,
                }
            }
            Guessing::Aside => {
                if self.cancelling_guesser.is_some() {
                    self.doing = Doing::Idle;
                    return;
                }
                if let Some(open_id) = self.opening_guesser.take() {
                    if let Doing::Guessing { state, .. } = &mut self.doing {
                        *state = Guess::Opening(open_id);
                    }
                    return;
                }
                if let Some(guess_id) = self.session.as_ref().and_then(|session| session.guesser.clone()) {
                    self.ask_aside(guess_id).await;
                    return;
                }
                let Some(folder) = self.start.folders.first() else {
                    self.doing = Doing::Idle;
                    return;
                };
                let Some(session) = self.session.as_mut() else {
                    self.doing = Doing::Idle;
                    return;
                };
                let place = json!({ "cwd": folder, "mcpServers": [] });
                match session.wire.request("session/new", place).await {
                    Ok(id) => {
                        if let Doing::Guessing { state, .. } = &mut self.doing {
                            *state = Guess::Opening(id);
                        }
                    }
                    Err(_) => self.doing = Doing::Idle,
                }
            }
        }
    }

    async fn asked(&mut self, ask: Ask) -> Result<()> {
        match ask {
            Ask::Turn { turn, of, text, files, chosen, .. } => {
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
            Ask::Compact { turn, compaction_id, instructions, mode, chosen } => {
                self.chosen = chosen.into();
                if matches!(self.doing, Doing::Guessing { .. }) {
                    self.abandon_guess().await;
                }
                if matches!(self.doing, Doing::Guessing { .. }) || self.choosing.is_some() {
                    self.pending_compact = Some((turn, compaction_id, instructions, mode));
                    Ok(())
                } else {
                    self.compact(turn, compaction_id, instructions, mode).await
                }
            }
            Ask::Steer { turn, text, files } => {
                let said = Said { turn, of: None, text, files, wakes: true };
                let steering = self.session.as_ref().map(|session| session.wire.dialect.steering);
                let stopping = self.is_stopping();
                match (&mut self.doing, steering) {
                    (Doing::Prompted { .. } | Doing::OnItsOwn { .. }, Some(Steering::Request))
                        if !stopping && self.pending.is_empty() =>
                    {
                        let session = self.session.as_mut().context("a turn runs in an open agent")?;
                        let steering = json!({ "idleBehavior": "promptRequired" });
                        let params = json!({
                            "sessionId": session.id,
                            "prompt": said.prompt(session.wire.dialect.images),
                            "_meta": { "steering": steering }
                        });
                        let id = session.wire.request(STEER, params).await?;
                        self.steering.insert(id, said);
                        Ok(())
                    }
                    (Doing::Prompted { turn, asked: asked @ Some(_), speaking }, Some(Steering::Prompt))
                        if !stopping && self.pending.is_empty() =>
                    {
                        if let Some(before) = speaking.seen.said() {
                            (self.did)(*turn, did_of(before));
                        }
                        if self.last_said.is_empty() {
                            self.last_said = said.text.clone();
                        } else {
                            self.last_said.push_str("\n\n");
                            self.last_said.push_str(&said.text);
                        }
                        let session = self.session.as_mut().context("a turn runs in an open agent")?;
                        *asked = Some(session.wire.say(&session.id, &said).await?);
                        Ok(())
                    }
                    (Doing::OnItsOwn { .. }, Some(Steering::Prompt)) if !stopping && self.pending.is_empty() => {
                        self.steer_on_its_own(said).await
                    }
                    (Doing::Prompted { asked: Some(_), .. }, _) if !stopping && !self.pending.is_empty() => {
                        self.follow.push_back(said);
                        Ok(())
                    }
                    (Doing::Prompted { asked: None, .. }, _) if !stopping => {
                        self.follow.push_back(said);
                        self.go_on().await
                    }
                    _ => self.queue(said).await,
                }
            }
            Ask::Stop => self.stop().await,
            Ask::Ours { call, busy } => {
                if let Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } = &mut self.doing
                    && let Some(named) = speaking.seen.ours(&call, &busy)
                {
                    crate::host_log!(
                        "the agent named a call of Alton's own tool {named:?}, a form Alton does not know"
                    );
                }
                Ok(())
            }
            Ask::Answer { request, choice } => {
                self.allowed_while_planning |= choice == shape::ALLOW_WHILE_PLANNING;
                let pending = self.pending.iter().find(|pending| pending.request == request);
                if pending.is_some_and(|pending| pending.is_plan) {
                    self.plan_answered = true;
                }
                if pending.is_some_and(|pending| pending.is_preview_eval && pending.allows_choice(&choice)) {
                    (self.did)(self.last, Did::ApprovedPreviewEval);
                }
                let offered = pending.and_then(|pending| pending.always.as_ref());
                if let Some(allowed) = offered.and_then(|offered| self.allowed.chose(offered, &choice)) {
                    (self.did)(self.last, Did::Allowed(allowed));
                }
                self.reply(&request, |pending| Some(pending.chose(&choice))).await
            }
            Ask::Reply { request, answers } => {
                self.reply(&request, |pending| pending.form.as_ref().and_then(|form| form.filled(&answers))).await
            }
            Ask::StopTask(task) => {
                let Some(session) = self.session.as_mut() else { return Ok(()) };
                let params = json!({ "sessionId": session.id, "asyncTaskId": task });
                session.wire.request(STOP_TASK, params).await.map(drop)
            }
        }
    }

    fn has_compact_command(&self) -> bool {
        self.commands.iter().any(|c| c.name.eq_ignore_ascii_case("compact"))
    }

    async fn compact(
        &mut self,
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
        mode: CompactMode,
    ) -> Result<()> {
        if self.working() {
            (self.did)(
                turn,
                Did::Compaction(super::CompactionEvent {
                    id: compaction_id,
                    status: CompactionStatus::Failed,
                    trigger: CompactionTrigger::Manual,
                    summary: String::new(),
                    error: Some("The session is still working. Wait for it to finish, then compact.".into()),
                }),
            );
            (self.did)(turn, Did::CompactionDone { handoff: false });
            return Ok(());
        }
        self.last = turn;
        self.abandon_guess().await;
        self.doing = Doing::Idle;
        self.opened().await?;
        self.choose().await;
        let has_rpc = self.session.as_ref().is_some_and(|s| s.wire.dialect.native_compact_rpc);
        let has_slash = self.has_compact_command();
        match mode {
            CompactMode::FreshHandoff => self.start_handoff_compact(turn, compaction_id, instructions).await,
            CompactMode::Native => {
                if has_rpc {
                    self.start_rpc_compact(turn, compaction_id, instructions, false).await
                } else if has_slash {
                    self.start_slash_compact(turn, compaction_id, instructions, false).await
                } else {
                    (self.did)(
                        turn,
                        Did::Compaction(super::CompactionEvent {
                            id: compaction_id,
                            status: CompactionStatus::Failed,
                            trigger: CompactionTrigger::Manual,
                            summary: String::new(),
                            error: Some("This agent does not support native compaction.".into()),
                        }),
                    );
                    (self.did)(turn, Did::CompactionDone { handoff: false });
                    Ok(())
                }
            }
            CompactMode::Auto => {
                if has_rpc {
                    self.start_rpc_compact(turn, compaction_id, instructions, true).await
                } else if has_slash {
                    self.start_slash_compact(turn, compaction_id, instructions, true).await
                } else {
                    self.start_handoff_compact(turn, compaction_id, instructions).await
                }
            }
        }
    }

    async fn start_rpc_compact(
        &mut self,
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
        allow_handoff_fallback: bool,
    ) -> Result<()> {
        let session = self.session.as_mut().context("an agent session was just opened")?;
        let mut params = json!({ "sessionId": session.id });
        if let Some(focus) = instructions.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            params["instructions"] = json!(focus);
        }
        (self.did)(turn, Did::Busy(Some("Compacting context\u{2026}".into())));
        let asked = session.wire.request(COMPACT, params).await?;
        self.stopping = None;
        self.start.words.clear();
        self.doing = Doing::Compacting {
            turn,
            compaction_id,
            trigger: CompactionTrigger::Manual,
            asked,
            kind: CompactKind::NativeRpc,
            speaking: Speaking::new(self.start.words.clone()),
            saw_native_update: false,
            instructions,
            allow_handoff_fallback,
        };
        Ok(())
    }

    async fn start_slash_compact(
        &mut self,
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
        allow_handoff_fallback: bool,
    ) -> Result<()> {
        let text = match instructions.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(focus) => format!("/compact {focus}"),
            None => "/compact".to_owned(),
        };
        let said = Said { turn, of: None, text, files: Vec::new(), wakes: false };
        let session = self.session.as_mut().context("an agent session was just opened")?;
        (self.did)(turn, Did::Busy(Some("Compacting context\u{2026}".into())));
        let asked = session.wire.say(&session.id, &said).await?;
        self.stopping = None;
        self.start.words.clear();
        self.doing = Doing::Compacting {
            turn,
            compaction_id,
            trigger: CompactionTrigger::Manual,
            asked,
            kind: CompactKind::NativeSlash,
            speaking: Speaking::new(self.start.words.clone()),
            saw_native_update: false,
            instructions,
            allow_handoff_fallback,
        };
        Ok(())
    }

    async fn start_handoff_compact(
        &mut self,
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
    ) -> Result<()> {
        let mut prompt = handoff_compact_prompt(instructions.as_deref());
        let mut files = Vec::new();
        if let Some(before) = self.before.take() {
            prompt = format!("{}\n\n{}", before.text, prompt);
            files = before.files;
        }
        let said = Said { turn, of: None, text: prompt, files, wakes: false };
        let session = self.session.as_mut().context("an agent session was just opened")?;
        (self.did)(
            turn,
            Did::Compaction(super::CompactionEvent {
                id: compaction_id.clone(),
                status: CompactionStatus::InProgress,
                trigger: CompactionTrigger::HostHandoff,
                summary: String::new(),
                error: None,
            }),
        );
        (self.did)(turn, Did::Busy(Some("Compacting context\u{2026}".into())));
        let asked = session.wire.say(&session.id, &said).await?;
        self.stopping = None;
        self.start.words.clear();
        self.doing = Doing::Compacting {
            turn,
            compaction_id,
            trigger: CompactionTrigger::HostHandoff,
            asked,
            kind: CompactKind::FreshHandoff,
            speaking: Speaking::new(self.start.words.clone()),
            saw_native_update: false,
            instructions,
            allow_handoff_fallback: false,
        };
        Ok(())
    }

    async fn steer_on_its_own(&mut self, said: Said) -> Result<()> {
        let Doing::OnItsOwn { turn, mut speaking } = std::mem::replace(&mut self.doing, Doing::Idle) else {
            return self.queue(said).await;
        };
        if let Some(before) = speaking.seen.said() {
            (self.did)(turn, did_of(before));
        }
        if self.last_said.is_empty() {
            self.last_said = said.text.clone();
        } else {
            self.last_said.push_str("\n\n");
            self.last_said.push_str(&said.text);
        }
        let session = self.session.as_mut().context("a turn runs in an open agent")?;
        let asked = session.wire.say(&session.id, &said).await?;
        self.doing = Doing::Prompted { turn, asked: Some(asked), speaking };
        Ok(())
    }

    async fn queue(&mut self, said: Said) -> Result<()> {
        self.waiting.push_back(said);
        if matches!(self.doing, Doing::Guessing { .. }) {
            self.abandon_guess().await;
        }
        Ok(())
    }

    async fn stop(&mut self) -> Result<()> {
        for said in std::mem::take(&mut self.waiting) {
            (self.did)(said.turn, Did::Stopped);
        }
        if matches!(self.doing, Doing::Guessing { .. }) {
            self.abandon_guess().await;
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
        match &self.doing {
            Doing::OnItsOwn { .. } | Doing::Prompted { asked: None, .. } => self.finish_stop(false),
            _ => self.stopping = Some(tokio::time::Instant::now() + CANCEL_GRACE),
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
        commands: Vec::new(),
        legacy_modes: false,
        legacy_models: false,
        chosen: VecDeque::new(),
        choosing: None,
        tasks: Tasks::default(),
        ran: Ran::default(),
        tool_calls: ToolCalls::default(),
        waiting: VecDeque::new(),
        pending_compact: None,
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Idle,
        last: 0,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed,
        stopping: None,
        allowed_while_planning: false,
        before: None,
        last_said: String::new(),
        last_replied: String::new(),
        opening_guesser: None,
        cancelling_guesser: None,
        read_only_denied: None,
        read_only_continuations: 0,
        plan_answered: false,
    };
    if let Err(why) = runner.go(&mut asks).await {
        let did = match unable(&why) {
            Some((out, said)) => Did::Out { out, said },
            None => Did::Failed(format!("{why:#}")),
        };
        (runner.did)(runner.last, did);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_signs_in_from_a_terminal_with_the_words_it_offers_and_alton_asks_it_for_them() {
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
    fn what_keeps_an_agent_from_working_is_found_through_the_error_its_words_ride_in() {
        let refused = refusal(&json!({ "code": -32000, "message": "Authentication required" }));
        let why = anyhow::Error::new(refused).context("The agent could not open its own session");
        assert_eq!(unable(&why), Some((Out::Refused, "Authentication required".to_owned())));
        assert_eq!(unable(&anyhow::Error::new(refusal(&json!({ "code": -32603, "message": "Boom" })))), None);
    }

    #[test]
    fn altons_words_reach_the_system_prompt_where_each_agent_takes_them() {
        let told = "You are working inside Alton.";
        let appended = json!({ "mode": "append", "content": [{ "type": "text", "text": told }] });
        let claude = json!({ "agentCapabilities": { "promptCapabilities": { "image": true } } });
        let mut place = json!({ "cwd": "/code/web", "mcpServers": [] });
        Dialect::from_initialize(&claude).apply_system_prompt(&mut place, told);
        assert_eq!(place["systemPrompt"], appended);
        assert!(place["_meta"].is_null());
        let antigravity = json!({ "agentCapabilities": { "loadSession": true,
            "_meta": { "antigravity": { "tier": true, "systemPrompt": { "append": true } } } } });
        let mut place = json!({ "cwd": "/code/web", "mcpServers": [] });
        Dialect::from_initialize(&antigravity).apply_system_prompt(&mut place, told);
        assert_eq!(place["_meta"], json!({ "antigravity": { "systemPrompt": { "append": told } } }));
        assert_eq!(place["systemPrompt"], appended);
    }

    #[test]
    fn aside_prompt_keeps_utf8_boundaries_and_the_tail_of_long_replies() {
        assert_eq!(trim_head("  hello world  ", 5), "hello\u{2026}");
        assert_eq!(trim_head("short", 10), "short");
        assert_eq!(trim_tail("prefix middle Want me to open a PR?", 21), "\u{2026}Want me to open a PR?");
        assert_eq!(trim_tail("caf\u{00e9} \u{1f986} done", 6), "\u{2026}\u{1f986} done");
        let prompt = aside_prompt("Check cargo speed", "Verification passed. Open a PR?");
        assert!(prompt.contains("most likely to send you next"), "{prompt}");
        assert!(prompt.contains("Person:\nCheck cargo speed"), "{prompt}");
        assert!(prompt.contains("Agent:\nVerification passed. Open a PR?"), "{prompt}");
    }

    #[test]
    fn auto_edits_acp_modes_approve_safe_workspace_and_worktree_file_tools_without_guardian() {
        let tmp = std::env::temp_dir().join(format!("alton-acp-auto-edits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        let linked = tmp.join("worktrees/w1142-hooks");
        let unrelated = tmp.join("worktrees/other");
        std::fs::create_dir_all(repo.join(".git/worktrees/w1142-hooks")).unwrap();
        std::fs::create_dir_all(repo.join(".git/hooks")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(linked.join("src")).unwrap();
        std::fs::create_dir_all(unrelated.join("src")).unwrap();
        std::fs::write(repo.join(".git/worktrees/w1142-hooks/gitdir"), format!("{}\n", linked.join(".git").display()))
            .unwrap();

        let repo_file = repo.join("src/main.rs");
        let wt_file = linked.join("src/role_hooks.rs");
        let unrelated_file = unrelated.join("src/other.rs");
        std::fs::write(&repo_file, "fn main() {}\n").unwrap();
        std::fs::write(&wt_file, "pub fn hook() {}\n").unwrap();
        std::fs::write(&unrelated_file, "pub fn other() {}\n").unwrap();

        let mode_opt = |current: &str| {
            vec![AgentOption {
                id: "mode".into(),
                name: "Mode".into(),
                category: "mode".into(),
                current: current.into(),
                ..AgentOption::default()
            }]
        };
        let file_req = |kind: &str, path: &Path| {
            json!({
                "toolCall": { "kind": kind, "title": format!("{kind} {}", path.display()), "rawInput": { "Path": path.to_string_lossy() } },
                "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
            })
        };
        let roots = vec![repo.clone()];

        for mode in ["auto", "accept-edits", "acceptEdits"] {
            let opts = mode_opt(mode);
            for kind in ["read", "search", "edit", "write"] {
                assert_eq!(
                    auto_file_allow(&file_req(kind, &repo_file), &opts, false, false, &roots),
                    Some(&json!("allow")),
                    "{mode} should allow {kind} in workspace"
                );
                assert_eq!(
                    auto_file_allow(&file_req(kind, &wt_file), &opts, false, false, &roots),
                    Some(&json!("allow")),
                    "{mode} should allow {kind} in linked worktree"
                );
            }
            // Sensitive paths and unrelated worktrees stay blocked.
            assert_eq!(
                auto_file_allow(&file_req("edit", &unrelated_file), &opts, false, false, &roots),
                None,
                "{mode} must block unrelated worktree"
            );
            assert_eq!(
                auto_file_allow(&file_req("write", &repo.join(".git/hooks/pre-commit")), &opts, false, false, &roots),
                None,
                "{mode} must block sensitive .git/hooks"
            );
            // Shell commands are never auto-approved by auto_file_allow.
            let exec_req = json!({
                "toolCall": { "kind": "execute", "rawInput": { "CommandLine": "cargo test" } },
                "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
            });
            assert_eq!(auto_file_allow(&exec_req, &opts, false, false, &roots), None);
        }

        // Default mode, planning, and read-only must not auto-approve.
        assert_eq!(auto_file_allow(&file_req("edit", &wt_file), &mode_opt("default"), false, false, &roots), None);
        assert_eq!(auto_file_allow(&file_req("edit", &wt_file), &mode_opt("auto"), false, true, &roots), None);
        assert_eq!(auto_file_allow(&file_req("edit", &wt_file), &mode_opt("auto"), true, false, &roots), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn early_updates_capture_commands_options_mode_and_title_during_session_open() {
        let mut early = EarlyUpdates::default();
        early.hear(&json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [{ "name": "/review", "description": "Review changes" }]
        }));
        early.hear(&json!({
            "sessionUpdate": "config_option_update",
            "configOptions": [{
                "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": "plan",
                "options": [{ "value": "plan", "name": "Plan" }, { "value": "code", "name": "Code" }]
            }]
        }));
        early.hear(&json!({ "sessionUpdate": "current_mode_update", "currentModeId": "code" }));
        early.hear(&json!({ "sessionUpdate": "session_info_update", "title": "Fix ACP quirks" }));

        assert_eq!(early.commands.len(), 1);
        assert_eq!(early.commands[0].name, "review");
        assert_eq!(early.name.as_deref(), Some("Fix ACP quirks"));
        let mut opts = early.options;
        assert_eq!(apply_mode_update(&mut opts, early.mode.as_deref().unwrap()), Some(("mode".to_owned(), true)));
        assert_eq!(opts[0].current, "code");
        assert_eq!(apply_mode_update(&mut opts, "code"), Some(("mode".to_owned(), false)));
    }

    #[test]
    fn empty_prompt_end_recovers_from_read_only_denials_and_surfaces_cancellations() {
        let cancelled = json!({ "stopReason": "cancelled" });
        let ended = json!({ "stopReason": "end_turn" });

        assert_eq!(
            decide_empty_prompt_end(&cancelled, true, Some("blocked".into()), 0),
            EmptyPromptEnd::ContinueReadOnly("blocked".into())
        );
        assert_eq!(
            decide_empty_prompt_end(&ended, true, Some("blocked".into()), 1),
            EmptyPromptEnd::ContinueReadOnly("blocked".into())
        );
        assert!(matches!(
            decide_empty_prompt_end(&cancelled, true, Some("blocked".into()), MAX_READ_ONLY_CONTINUATIONS),
            EmptyPromptEnd::Failed(msg) if msg.contains("read-only command was blocked")
        ));
        assert!(matches!(
            decide_empty_prompt_end(&cancelled, false, None, 0),
            EmptyPromptEnd::Failed(msg) if msg.contains("turn was cancelled")
        ));
        assert_eq!(decide_empty_prompt_end(&ended, false, None, 0), EmptyPromptEnd::Finish);
    }

    #[test]
    fn permission_request_inherits_tool_call_context_for_lazy_alton_mcp_auto_allow() {
        let mut tracked = ToolCalls::default();
        tracked.record(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_claim_1",
            "name": "call_mcp_tool",
            "kind": "other",
            "title": "MCP Tool claim",
            "status": "pending",
            "rawInput": {
                "ServerName": "alton",
                "ToolName": "claim",
                "Arguments": { "what": "the screen", "why": "capture" }
            }
        }));
        tracked.record(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_other_1",
            "name": "call_mcp_tool",
            "kind": "other",
            "title": "MCP Tool claim",
            "status": "pending",
            "rawInput": {
                "ServerName": "github",
                "ToolName": "claim",
                "Arguments": {}
            }
        }));

        let allowed = Allowed::new(Vec::new());
        let options = json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]);

        // Minimal permission request (exact shape seen in Antigravity: only toolCallId + title).
        let alton_perm = json!({
            "toolCall": { "toolCallId": "call_claim_1", "title": "MCP Tool claim", "kind": "other" },
            "options": options
        });
        assert_eq!(unasked(&alton_perm, &allowed, false, false, &[]), None, "raw minimal payload lacks server proof");
        let enriched = tracked.enrich(&alton_perm);
        assert_eq!(unasked(&enriched, &allowed, false, false, &[]), Some(&json!("allow")));

        // Another MCP server's `claim` tool still prompts.
        let other_perm = json!({
            "toolCall": { "toolCallId": "call_other_1", "title": "MCP Tool claim", "kind": "other" },
            "options": options
        });
        let enriched_other = tracked.enrich(&other_perm);
        assert_eq!(unasked(&enriched_other, &allowed, false, false, &[]), None);

        // Completing a tool call prunes it from the tracker.
        tracked.record(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_claim_1",
            "status": "completed"
        }));
        let after_done = tracked.enrich(&alton_perm);
        assert_eq!(unasked(&after_done, &allowed, false, false, &[]), None);
    }
}
