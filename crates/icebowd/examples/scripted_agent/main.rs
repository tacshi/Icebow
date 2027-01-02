mod subagents;

use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

use serde_json::{Value, json};

struct Agent {
    session: String,
    place: String,
    folder: String,
    more: usize,
    outbox: Option<String>,
    tools: Option<(String, Vec<String>)>,
    errands: Vec<(String, Value)>,
    holds_on: bool,
    waits: bool,
    resumed: bool,
    turns: u32,
    waiting: Option<Value>,
    asked: usize,
    told: Vec<(String, String)>,
    /// The command lines it still asks to run, one at a time.
    running: std::collections::VecDeque<String>,
    /// Whether `ask_to_run` offers `allow_always` (Claude Code shape) instead of `allow_once` only.
    run_with_always: bool,
    later: Option<String>,
    finishing: bool,
    switching: bool,
    model: String,
    model_sets: u32,
    mode: String,
    effort: String,
    has_effort: bool,
    predicts: bool,
    compacts: bool,
    tasks: bool,
    terminals: bool,
    cursors: bool,
    rewinds: bool,
    forks: u32,
    /// Given `--sign-in-at <file>`, it is signed out until the file is there; `--login` puts it
    /// there, as a sign-in in a terminal would.
    signs_in: Option<std::path::PathBuf>,
    terminal_auth: bool,
    /// Given `--antigravity`, it hears what is said while it works as Antigravity does: it offers
    /// no steering request, and a prompt that comes while a turn runs ends that turn's prompt at
    /// once and carries the work on.
    antigravity: bool,
    /// Given `--grok`, it answers every prompt by delegating to two subagents and tells of them as
    /// Grok Build does: it waits for the first, and the second ends after its turn did.
    grok: bool,
    /// Given `--opencode`, it answers every prompt by delegating to a subagent and tells what that does
    /// as OpenCode does, if it is asked to: beside ACP, in `opencode/session/child_update`.
    opencode: bool,
    /// Given `--qwen`, it answers every prompt by delegating to two subagents and tells of them as Qwen
    /// Code does, in its own session: it waits for the first, and the second ends after its turn did.
    qwen: bool,
    /// Given `--kimi`, it delegates alike and tells only of the calls that start the two, as Kimi Code
    /// does. What they do is in the logs it keeps where `KIMI_CODE_HOME` says.
    kimi: bool,
    /// Given `--no-models`, `session/new` omits the `model` option and drops `auto` mode, matching
    /// Antigravity when its remote model catalog cannot be loaded (e.g. network/region failure).
    no_models: bool,
    /// Given `--no-steering`, it takes nothing that is said while it works, so that waits for its turn
    /// to end.
    no_steering: bool,
    /// What it was told of each command it asked to run while it planned, in the order told.
    looked: Vec<String>,
    /// What Icebow told it as its session began, after its own system prompt.
    prompted: String,
    /// Given `--v2`, negotiates ACP v2 (`protocolVersion: 2`), acknowledges `session/prompt`
    /// immediately with `{ messageId }`, emits v2 `plan_update` / `tool_call_update` /
    /// `agent_message` updates, and ends turns via `state_update { state: "idle" }`.
    v2: bool,
    /// Given `--strict-v1`, rejects any `initialize` requesting `protocolVersion > 1` with
    /// JSON-RPC error `-32022` so fallback negotiation to v1 is exercised end-to-end.
    strict_v1: bool,
    /// Given `--slow-open`, pauses briefly in `initialize` so startup-held steering can be tested.
    slow_open: bool,
    /// Given `--slow-cancel`, delays `session/cancel` completion while emitting a stale
    /// `config_option_update` carrying the pre-cancel model and effort, matching async agents that
    /// unwind a cancelled turn before settling idle.
    slow_cancel: bool,
    /// True while a `--slow-cancel` turn is still unwinding; any `set_config_option` arriving in
    /// that window is acknowledged without sticking, as in an agent that drops changes mid-cancel.
    cancelling: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether an ACP v2 turn is currently open and awaiting a mid-turn steering prompt.
    v2_running: bool,
    /// Whether the client takes the tokens of each model call.
    counts_tokens: bool,
    /// Whether the main session has been opened, and the separate side session id when one is opened.
    opened: bool,
}

const LOGIN: &str = "--login";
const ANTIGRAVITY: &str = "--antigravity";
const GROK: &str = "--grok";
const OPENCODE: &str = "--opencode";
const QWEN: &str = "--qwen";
const KIMI: &str = "--kimi";
const NO_MODELS: &str = "--no-models";
const NO_STEERING: &str = "--no-steering";
const V2: &str = "--v2";
const STRICT_V1: &str = "--strict-v1";
const SLOW_OPEN: &str = "--slow-open";
const SLOW_CANCEL: &str = "--slow-cancel";
const EFFORT: &str = "--effort";
const SIGN_IN_AT: &str = "--sign-in-at";
/// Keeps what it remembers where Claude Code does: by the folder it works in, in `CLAUDE_CONFIG_DIR`.
const CLAUDE: &str = "--claude-acp";
/// Keeps what it remembers as Antigravity does: in a database for each session, in the folder that
/// comes after.
const GEMINI_DIR: &str = "--gemini-dir";

fn kept(session: &str) -> std::path::PathBuf {
    if let Some(gemini) = std::env::args().skip_while(|arg| arg != GEMINI_DIR).nth(1) {
        let conversations = std::path::Path::new(&gemini).join("antigravity-cli").join("conversations");
        return conversations.join(format!("{session}.db"));
    }
    if std::env::args().any(|arg| arg == CLAUDE)
        && let (Some(claude), Ok(folder)) = (std::env::var_os("CLAUDE_CONFIG_DIR"), std::env::current_dir())
    {
        let named = |letter: char| if letter.is_ascii_alphanumeric() { letter } else { '-' };
        let folder: String = folder.to_string_lossy().trim_start_matches(r"\\?\").chars().map(named).collect();
        return std::path::Path::new(&claude).join("projects").join(folder).join(format!("{session}.jsonl"));
    }
    std::env::temp_dir().join("icebow-scripted").join(format!("{session}.json"))
}

fn is_database(kept: &std::path::Path) -> bool {
    kept.extension().is_some_and(|kind| kind == "db")
}

/// Does `work` with the database at `path`. It is never closed, so what was written last stays in the file
/// beside it when the agent is stopped.
fn with_database<T>(path: &std::path::Path, work: impl FnOnce(&rusqlite::Connection) -> T) -> T {
    let db = rusqlite::Connection::open(path).unwrap();
    db.pragma_update(None, "journal_mode", "wal").unwrap();
    db.execute_batch("CREATE TABLE IF NOT EXISTS steps (idx INTEGER PRIMARY KEY, words TEXT)").unwrap();
    let done = work(&db);
    std::mem::forget(db);
    done
}

fn remembered(session: &str) -> Vec<String> {
    let path = kept(session);
    if !path.is_file() {
        return Vec::new();
    }
    if is_database(&path) {
        return with_database(&path, |db| {
            let mut all = db.prepare("SELECT words FROM steps ORDER BY idx").unwrap();
            all.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
        });
    }
    std::fs::read(path).ok().and_then(|kept| serde_json::from_slice(&kept).ok()).unwrap_or_default()
}

fn remember(session: &str, said: &[String]) {
    let path = kept(session);
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    if is_database(&path) {
        return with_database(&path, |db| {
            db.execute("DELETE FROM steps", []).unwrap();
            for words in said {
                db.execute("INSERT INTO steps (words) VALUES (?1)", [words]).unwrap();
            }
        });
    }
    let _ = std::fs::write(path, serde_json::to_vec(said).unwrap_or_default());
}

fn base64_bytes(text: &str) -> Vec<u8> {
    let value = |letter: u8| match letter {
        b'A'..=b'Z' => Some(letter - b'A'),
        b'a'..=b'z' => Some(letter - b'a' + 26),
        b'0'..=b'9' => Some(letter - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let sixes: Vec<u8> = text.bytes().filter_map(value).collect();
    sixes
        .chunks(4)
        .flat_map(|four| {
            let whole = four.iter().fold(0u32, |all, six| (all << 6) | u32::from(*six)) << (6 * (4 - four.len()));
            let bytes = [(whole >> 16) as u8, (whole >> 8) as u8, whole as u8];
            bytes.into_iter().take(four.len().saturating_sub(1))
        })
        .collect()
}

fn cut_at(cursor: &str) -> Option<usize> {
    cursor.strip_prefix("before:")?.parse().ok()
}

const CHILDREN: &str = "opencode/child-session-updates";
const DOT: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

fn send(message: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

fn path_of(uri: &str) -> String {
    let path = uri.trim_start_matches("file://");
    let path = match path.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => &path[1..],
        _ => path,
    };
    let (mut bytes, mut rest) = (Vec::new(), path.as_bytes());
    while let [first, more @ ..] = rest {
        let escaped = (*first == b'%').then(|| more.get(..2)).flatten();
        match escaped.and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()) {
            Some(byte) => (bytes.push(byte), rest = &more[2..]),
            None => (bytes.push(*first), rest = more),
        };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn config_options(model: &str, mode: &str) -> Value {
    config_options_for(model, mode, false)
}

fn config_options_with_effort(model: &str, mode: &str, effort: Option<&str>, v2: bool) -> Value {
    let choice = |value: &str, name: &str, about: &str| json!({ "value": value, "name": name, "description": about });
    let id_key = if v2 { "configId" } else { "id" };
    let mut items = Vec::new();
    // Deliberately list `thought_level` ahead of `model` when enabled so tests exercise
    // model-before-effort ordering against providers that reset effort on model switches.
    if let Some(effort) = effort {
        items.push(json!({
            id_key: "thought_level", "name": "Reasoning effort", "description": "How hard it thinks",
            "category": "thought_level", "type": "select", "currentValue": effort,
            "options": [
                choice("low", "Low", "Fastest replies"),
                choice("medium", "Medium", "Balanced reasoning"),
                choice("high", "High", "Deepest reasoning")
            ]
        }));
    }
    items.push(json!({
        id_key: "model", "name": "Model", "description": "Which model answers", "category": "model",
        "type": "select", "currentValue": model,
        "options": [choice("default", "Default", "The one recommended"), choice("large", "Large", "Slower, for hard work")]
    }));
    items.push(json!({
        id_key: "mode", "name": "Mode", "description": "How much it asks before it acts", "category": "mode",
        "type": "select", "currentValue": mode,
        "options": [
            choice("ask", "Ask first", "Asks before it changes anything"),
            choice("plan", "Plan only", "Changes nothing"),
            choice("auto", "Auto", "Asks only before what looks risky"),
            choice("bypass", "Bypass", "Never asks")
        ]
    }));
    Value::Array(items)
}

fn config_options_for(model: &str, mode: &str, v2: bool) -> Value {
    config_options_with_effort(model, mode, None, v2)
}

fn valid_v2_mcp_servers(params: &Value) -> bool {
    params["mcpServers"]
        .as_array()
        .is_none_or(|all| all.iter().all(|server| matches!(server["type"].as_str(), Some("stdio" | "http" | "acp"))))
}

/// Claude's choices on a plan, in the order its adapter gives them: each "once" first.
fn plan_choices() -> Value {
    json!([
        { "optionId": "exit-plan-default", "name": "Yes, manually approve edits", "kind": "allow_once" },
        { "optionId": "exit-plan-auto", "name": "Yes, and use auto mode", "kind": "allow_always" },
        { "optionId": "exit-plan-bypass", "name": "Yes, and bypass permissions", "kind": "allow_always" },
        { "optionId": "reject", "name": "No, keep planning", "kind": "reject_once" }
    ])
}

fn answer(id: &Value, result: Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn use_tool(program: &str, arguments: &[String], tool: &str, mut given: Value, waits: bool) -> Result<String, String> {
    let gone = |_| "Icebow\u{2019}s tools went.".to_owned();
    let mut tools =
        Command::new(program).args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(gone)?;
    let mut input = tools.stdin.take().ok_or("the tools take no input")?;
    let mut lines = BufReader::new(tools.stdout.take().ok_or("the tools say nothing")?).lines();
    let mut asked = 0;
    let mut call = |method: &str, params: Value| -> Result<Value, String> {
        asked += 1;
        let message = json!({ "jsonrpc": "2.0", "id": asked, "method": method, "params": params });
        writeln!(input, "{message}").map_err(gone)?;
        loop {
            let line = lines.next().ok_or("Icebow\u{2019}s tools went.")?.map_err(gone)?;
            let Ok(heard) = serde_json::from_str::<Value>(&line) else { continue };
            if heard["id"] == asked {
                return match heard.get("error") {
                    Some(error) => Err(error["message"].as_str().unwrap_or("it gave no reason").to_owned()),
                    None => Ok(heard["result"].clone()),
                };
            }
        }
    };
    let info = json!({ "name": "scripted", "version": "0" });
    call("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": info }))?;
    let offered = call("tools/list", json!({}))?;
    let has = |name: &str| offered["tools"].as_array().is_some_and(|all| all.iter().any(|tool| tool["name"] == name));
    if !has(tool) || !has("wait_for_session") {
        return Err(format!("Icebow\u{2019}s tools offer no {tool}."));
    }
    call("tools/call", json!({ "name": "list_computers", "arguments": {} }))?;
    // Only errand tools loop with `wait_for_session`; other tools keep their own default wait.
    if matches!(tool, "start_session" | "message_session") && given["seconds"].is_null() {
        given["seconds"] = json!(1);
    }
    let mut said = call("tools/call", json!({ "name": tool, "arguments": given }))?;
    loop {
        let errand = &said["_meta"]["icebow"];
        let over = errand.is_null() || matches!(errand["state"].as_str(), Some("done" | "refused" | "failed"));
        if over || said["isError"] == true || !waits {
            return Ok(said["content"][0]["text"].as_str().unwrap_or_default().to_owned());
        }
        let given = json!({ "errand": errand["id"], "seconds": 1 });
        said = call("tools/call", json!({ "name": "wait_for_session", "arguments": given }))?;
    }
}

impl Agent {
    fn update_for(&self, session: &str, update: Value) {
        send(
            &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } }),
        );
    }

    fn update(&self, update: Value) {
        self.update_for(&self.session, update);
    }

    fn says(&self, text: &str) {
        self.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }));
    }

    fn tool(&self, id: &str, kind: &str, placeholder: &str, title: &str) {
        self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": placeholder, "kind": kind, "rawInput": {}, "status": "pending" }));
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "title": title, "rawInput": { "named": true } }));
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "in_progress" }));
    }

    fn place(&mut self, params: &Value) {
        self.place = params["cwd"].as_str().unwrap_or("").to_owned();
        let prompted = if self.antigravity {
            &params["_meta"]["antigravity"]["systemPrompt"]["append"]
        } else {
            &params["systemPrompt"]["content"][0]["text"]
        };
        self.prompted = prompted.as_str().unwrap_or_default().to_owned();
        self.folder = self.place.rsplit(['/', '\\']).next().unwrap_or("").to_owned();
        let more: Vec<&str> =
            params["additionalDirectories"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let hands = |folder: &str| folder.replace('\\', "/").contains("/handed/");
        let own = |folder: &str| {
            let folder = folder.replace('\\', "/");
            hands(&folder) || folder.contains("/received/") || folder.ends_with("/attached")
        };
        self.outbox = more.iter().copied().find(|folder| hands(folder)).map(str::to_owned);
        self.more = more.iter().filter(|folder| !own(folder)).count();
        let tools = params["mcpServers"].as_array().and_then(|all| all.iter().find(|tools| tools["name"] == "icebow"));
        self.tools = tools.and_then(|tools| {
            let arguments = tools["args"].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect();
            Some((tools["command"].as_str()?.to_owned(), arguments))
        });
    }

    /// Uses each of Icebow's tools it was told to, in turn, then ends its turn, or else holds on
    /// until it is stopped.
    fn run_errand(&mut self, prompt: &Value) {
        for (at, (tool, given)) in std::mem::take(&mut self.errands).into_iter().enumerate() {
            let named = format!("mcp__icebow__{tool}");
            let id = if at == 0 { "t-errand".to_owned() } else { format!("t-errand-{at}") };
            self.update(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": id,
                "title": named,
                "kind": "other",
                "rawInput": given,
                "status": "in_progress"
            }));
            let came = match &self.tools {
                Some((program, arguments)) => use_tool(program, arguments, &tool, given, self.waits),
                None => Err("I was given no tools of Icebow\u{2019}s.".to_owned()),
            };
            let between = if at == 0 { "" } else { "\n\n" };
            match came {
                Ok(said) => {
                    self.update(json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": id,
                        "status": "completed",
                        "rawOutput": said
                    }));
                    self.says(&format!("{between}**Asked.** {said}"));
                }
                Err(why) => {
                    self.update(json!({
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": id,
                        "status": "failed",
                        "rawOutput": why
                    }));
                    self.says(&format!("{between}**Could not ask.** {why}"));
                }
            }
        }
        if std::mem::take(&mut self.holds_on) {
            self.waiting = Some(prompt.clone());
            return;
        }
        answer(prompt, json!({ "stopReason": "end_turn" }));
    }

    fn prompt(&mut self, id: &Value, params: &Value) {
        let asked = params["prompt"][0]["text"].as_str().unwrap_or("").to_owned();
        if self.grok {
            self.delegate_as_grok(id);
            return;
        }
        if self.opencode {
            self.delegate_as_opencode(id);
            return;
        }
        if self.qwen {
            self.delegate_as_qwen(id);
            return;
        }
        if self.kimi {
            self.delegate_as_kimi(id);
            return;
        }
        if self.antigravity
            && let Some(earlier) = self.waiting.take()
        {
            answer(&earlier, json!({ "stopReason": "end_turn" }));
            let said = asked.rsplit("\n\n").next().unwrap_or_default();
            if let Some((_, name)) = said.split_once("call it ") {
                self.update(json!({ "sessionUpdate": "session_info_update", "title": name.trim() }));
            }
            self.tool("t-heard", "read", "Read", "Read the message");
            self.says(&format!("**Carried on.** Heard while working: {said}"));
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        // Given "fail always", its session fails each prompt from then on, also once picked up again
        // by a new process, as a provider that keeps being overloaded would.
        let failing = kept(&self.session).with_extension("failing");
        if asked.contains("fail always") && !asked.contains("Continue where the previous agent stopped") {
            if let Some(folder) = failing.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            let _ = std::fs::write(&failing, "");
        }
        if failing.exists() {
            let error = json!({ "code": -32603, "message": "Internal error: Overloaded" });
            send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
            return;
        }
        if asked.contains("confirm model") {
            self.says(&format!("Model set calls: {} ({})", self.model_sets, self.model));
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("missing plan model once") {
            if self.model_sets < 2 {
                self.says(
                    "\u{26a0} failed to construct executor: plan model not specified; you must specify a valid model",
                );
            } else {
                self.says("Recovered after model re-apply.");
            }
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("missing plan model always") {
            self.says(
                "\u{26a0} failed to construct executor: plan model not specified; you must specify a valid model",
            );
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("unknown model key once") {
            if !self.resumed {
                self.says(
                    "\u{26a0} failed to construct executor: unknown model key MODEL_PLACEHOLDER_M427: model not found",
                );
            } else {
                self.says(&format!(
                    "Recovered on fresh process (model={}, mode={}, sets={}).",
                    self.model, self.mode, self.model_sets
                ));
            }
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("unknown model key mid turn once") {
            let mut prior = remembered(&self.session);
            prior.push(asked.clone());
            remember(&self.session, &prior);
            self.update(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "mid-turn-1",
                "title": "Inspect workspace",
                "status": "in_progress"
            }));
            self.update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "mid-turn-1",
                "title": "Inspect workspace",
                "status": "completed"
            }));
            self.says(
                "\u{26a0} agent executor error: generating and executing: unknown model key MODEL_PLACEHOLDER_M427: model not found",
            );
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if self.resumed
            && asked.trim() == "Continue where you stopped."
            && remembered(&self.session).iter().any(|s| s.contains("unknown model key mid turn once"))
        {
            self.says(&format!(
                "Continued mid-turn on fresh process (model={}, mode={}, sets={}).",
                self.model, self.mode, self.model_sets
            ));
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("unknown model key always") {
            self.says(
                "\u{26a0} failed to construct executor: unknown model key MODEL_PLACEHOLDER_M427: model not found",
            );
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("vpn down mid turn once") {
            let mut prior = remembered(&self.session);
            prior.push(asked.clone());
            remember(&self.session, &prior);
            self.update(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "vpn-step-1",
                "title": "Run tests",
                "status": "in_progress"
            }));
            self.update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "vpn-step-1",
                "title": "Run tests",
                "status": "completed"
            }));
            self.says(
                "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": Service Unavailable",
            );
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("your previous turn stopped before it finished")
            && remembered(&self.session).iter().any(|s| s.contains("vpn down mid turn once"))
        {
            self.says("Recovered after VPN came back.");
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("vpn down always")
            || (asked.contains("your previous turn stopped before it finished")
                && remembered(&self.session).iter().any(|s| s.contains("vpn down always")))
        {
            let mut prior = remembered(&self.session);
            if !prior.iter().any(|s| s.contains("vpn down always")) {
                prior.push("vpn down always".to_owned());
                remember(&self.session, &prior);
            }
            self.says(
                "\u{26a0} agent executor error: generating and executing: request failed: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse\": Service Unavailable",
            );
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.ends_with("region blocked") {
            self.says("\u{26a0} FAILED_PRECONDITION (code 400): User location is not supported for the API use.");
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("what were you told") {
            self.says(&format!("Told: {}", self.prompted));
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("show the command") {
            self.says(
                "Run this from any terminal:\n\n```sh\ngit -C ~/Code/storefront worktree remove \
                 ~/.icebow/worktrees/w24/storefront && git -C ~/Code/storefront branch -d icebow/w24\n```\n",
            );
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.starts_with("/compact") {
            let focus = asked.strip_prefix("/compact").unwrap_or_default().trim();
            self.update(
                json!({ "sessionUpdate": "compaction_update", "compactionId": "slash-1", "status": "in_progress" }),
            );
            let summary = if focus.is_empty() {
                "Compacted session via native slash command.".to_owned()
            } else {
                format!("Compacted session keeping focus: {focus}")
            };
            self.update(json!({
                "sessionUpdate": "compaction_summary_chunk",
                "compactionId": "slash-1",
                "content": { "type": "text", "text": summary }
            }));
            self.update(
                json!({ "sessionUpdate": "compaction_update", "compactionId": "slash-1", "status": "completed" }),
            );
            self.update(json!({
                "sessionUpdate": "usage_update",
                "used": 24_000,
                "size": 200_000,
                "cost": { "amount": 0.03, "currency": "USD" }
            }));
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("Compact this session into a concise, self-contained handoff summary") {
            let focus =
                asked.split("Pay special attention to preserving:").nth(1).map(str::trim).filter(|s| !s.is_empty());
            let summary = match focus {
                Some(focus) => format!("Handoff summary preserving: {focus}. Active file: tides.csv."),
                None => "Handoff summary of prior session. Active file: tides.csv.".to_owned(),
            };
            self.says(&summary);
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("echo prompt")
            || asked.contains("The user stopped background task")
            || asked.contains("Continue where the previous agent stopped")
        {
            self.says(&asked);
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        self.turns += 1;
        let mut before = remembered(&self.session);
        if self.cursors && !before.is_empty() {
            let can = if self.rewinds { json!({ "fork": {}, "rewind": {} }) } else { json!({ "fork": {} }) };
            let anchor = json!({ "type": "agent_message", "messageId": "a", "position": "after" });
            let cursor = format!("before:{}", before.len());
            self.update(
                json!({ "sessionUpdate": "cursor_update", "cursorId": cursor, "capabilities": can, "anchor": anchor }),
            );
        }
        let earlier = before.join(" / ");
        before.push(asked.clone());
        remember(&self.session, &before);
        let said = asked.rsplit("\n\n").next().unwrap_or_default();
        if let Some((_, name)) = said.split_once("call it ") {
            self.update(json!({ "sessionUpdate": "session_info_update", "title": name.trim() }));
        } else if asked.contains("your previous turn stopped before it finished")
            && let Some((_, rest)) = earlier.split_once("retry-name: ")
            && let Some(name) = rest.lines().next().map(str::trim).filter(|name| !name.is_empty())
        {
            self.update(json!({ "sessionUpdate": "session_info_update", "title": name }));
        }
        let delegated =
            said.split_once("delegate to ").and_then(|(_, rest)| rest.split_once(": ")).map(|(computer, request)| {
                ("start_session".to_owned(), json!({ "computer": computer.trim(), "request": request.trim() }))
            });
        // A request in a project or detached team can be wrapped by host context paragraphs.
        let instructions = if asked.starts_with("use icebow.") {
            asked.split("\n\n").next().unwrap_or_default()
        } else if let Some(para) = asked.split("\n\n").find(|p| p.trim_start().starts_with("use icebow.")) {
            para
        } else {
            said
        };
        let used = instructions.lines().filter_map(|line| {
            let (_, rest) = line.split_once("use icebow.")?;
            let (tool, given) = rest.split_once(' ')?;
            Some((tool.to_owned(), serde_json::from_str::<Value>(given.trim()).ok()?))
        });
        let errands: Vec<(String, Value)> = match delegated {
            Some(delegated) => vec![delegated],
            None => used.collect(),
        };
        if let Some((tool, given)) = errands.first().cloned() {
            self.errands = errands;
            self.holds_on = instructions.contains("and hold on") || said.contains("and hold on");
            self.waits = !instructions.contains("without waiting") && !said.contains("without waiting");
            let title = format!("mcp__icebow__{tool}");
            let call = json!({ "toolCallId": "t-errand", "title": title, "kind": "other", "rawInput": given });
            let options = json!([
                { "optionId": "yes", "name": "Yes", "kind": "allow_once" },
                { "optionId": "no", "name": "No", "kind": "reject_once" }
            ]);
            let params = json!({ "sessionId": self.session, "toolCall": call, "options": options });
            send(
                &json!({ "jsonrpc": "2.0", "id": "ask-tool", "method": "session/request_permission", "params": params }),
            );
            self.waiting = Some(id.clone());
            return;
        }
        if asked.contains("deliver")
            && let Some(outbox) = &self.outbox
        {
            let built = std::path::Path::new(outbox).join(format!("tide tables {}.txt", self.turns));
            let _ = std::fs::write(built, format!("Built in turn {}.\n", self.turns));
        }
        if asked.contains("note before crash") {
            let notes = std::path::Path::new(&self.place).join("notes.txt");
            let _ = std::fs::write(&notes, format!("Noted before crash in turn {}.\n", self.turns));
        }
        if asked.contains("speak before crash") {
            self.says("Partial aborted output from crashed turn.");
            std::process::exit(3);
        }
        if asked.contains("crash") {
            std::process::exit(3);
        }
        if asked.contains("your previous turn stopped before it finished")
            && earlier.contains("delegate after crash")
            && let Some((program, arguments)) = &self.tools
        {
            let out = use_tool(program, arguments, "start_session", json!({ "request": "Too far" }), true);
            self.says(&format!("Retry delegation: {}", out.unwrap_or_else(|e| e)));
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("propose") {
            self.propose(id);
            return;
        }
        if asked.contains("ask me") {
            self.ask_questions(id);
            return;
        }
        if asked.contains("look around while planning") && self.mode == "plan" {
            self.looked.clear();
            self.ask_while_planning("plan-ask-1", "ls -la");
            self.ask_while_planning("plan-ask-2", "cat notes.md");
            self.waiting = Some(id.clone());
            return;
        }
        if asked.contains("in words") && self.mode == "plan" {
            self.plan_in_words(id);
            return;
        }
        if asked.contains("ponder") {
            for words in ["Thinking it", " over, one", " word at a time.", " Done pondering."] {
                self.says(words);
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("wind down") {
            self.tool("t-wind", "read", "Read", "Read notes.md");
            self.waiting = Some(id.clone());
            self.finishing = true;
            return;
        }
        if asked.contains("plan") {
            let plan = |second: &str, third: &str| {
                json!({ "sessionUpdate": "plan", "entries": [
                    { "content": "Read the tide tables", "status": "completed", "priority": "high" },
                    { "content": "Fix the Tuesday times", "status": second, "priority": "high" },
                    { "content": "Run the tests", "status": third, "priority": "medium" } ] })
            };
            self.update(plan("in_progress", "pending"));
            self.tool("t-fix", "edit", "Edit", "Edit tides.csv");
            self.update(plan("completed", "in_progress"));
        }
        if asked.contains("until the model changes") {
            self.tool("t-slow", "execute", "Terminal", "sleep 600");
            self.waiting = Some(id.clone());
            self.switching = true;
            return;
        }
        if asked.contains("slow") || asked.contains("steadily") {
            if asked.contains("note") {
                let notes = std::path::Path::new(&self.place).join("notes.txt");
                let _ = std::fs::write(&notes, format!("Noted slowly in turn {}.\n", self.turns));
            }
            self.tool("t-slow", "execute", "Terminal", "sleep 600");
            if self.antigravity {
                self.says("Waiting for it to finish.");
            }
            self.waiting = Some(id.clone());
            return;
        }
        if asked.contains("on its own") && self.tasks {
            self.says("**Started.** Running on my own.");
            answer(id, json!({ "stopReason": "end_turn" }));
            let session = self.session.clone();
            std::thread::spawn(move || {
                let update = |update: Value| {
                    send(
                        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } }),
                    );
                };
                std::thread::sleep(std::time::Duration::from_millis(150));
                update(json!({
                    "sessionUpdate": "async_task_spawned", "asyncTaskId": "own-1", "name": "Working on its own",
                    "taskType": "turn", "description": "Background capture"
                }));
                update(json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Still capturing on my own." }
                }));
            });
            return;
        }
        if asked.contains("background") && self.tasks {
            let script = format!("python3 - <<'E'\n{}E", "print('tide')\n".repeat(80));
            let name = if asked.contains("everything") {
                "Rebuild host and agent, run unit and project session tests"
            } else if asked.contains("script") {
                &script
            } else {
                "Build the app"
            };
            self.background(id, name, asked.contains("keep"));
            return;
        }
        if asked.contains("watch") && self.tasks {
            self.update(json!({
                "sessionUpdate": "async_task_spawned", "asyncTaskId": "watch-1", "name": "Deploy finishing",
                "taskType": "monitor", "canStop": false
            }));
            self.says("Watching the deploy; I will say when it is done.");
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        if asked.contains("ask later") {
            self.says("I will ask in a moment.");
            answer(id, json!({ "stopReason": "end_turn" }));
            let session = self.session.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let call = json!({ "toolCallId": "t-later", "title": "rm -rf build", "kind": "execute" });
                let options = json!([
                    { "optionId": "yes", "name": "Yes", "kind": "allow_once" },
                    { "optionId": "no", "name": "No", "kind": "reject_once" }
                ]);
                let params = json!({ "sessionId": session, "toolCall": call, "options": options });
                send(
                    &json!({ "jsonrpc": "2.0", "id": "ask-later", "method": "session/request_permission", "params": params }),
                );
            });
            return;
        }
        if let Some((_, lines)) = said.split_once("Run these as Antigravity asks:") {
            self.running = lines.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect();
            self.run_with_always = false;
            self.told.clear();
            self.waiting = Some(id.clone());
            return self.ask_to_run();
        }
        if let Some((_, blocks)) = asked.split_once("Run these as Claude asks:") {
            self.running =
                blocks.split("\n---\n").map(str::trim).filter(|block| !block.is_empty()).map(str::to_owned).collect();
            self.run_with_always = true;
            self.told.clear();
            self.waiting = Some(id.clone());
            return self.ask_to_run();
        }
        if let Some((_, lines)) = said.split_once("Call lazy MCP as Antigravity asks:") {
            self.running = lines.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect();
            self.told.clear();
            self.waiting = Some(id.clone());
            return self.ask_lazy_mcp();
        }
        if asked.contains("allow") {
            let mut options = json!([
                { "optionId": "yes", "name": "Yes", "kind": "allow_once" },
                { "optionId": "always", "name": "Yes, and allow npm install commands in this folder", "kind": "allow_always" },
                { "optionId": "no", "name": "No", "kind": "reject_once" }
            ]);
            if asked.contains("permanent denial") {
                options
                    .as_array_mut()
                    .unwrap()
                    .insert(0, json!({"optionId":"never","name":"Never","kind":"reject_always"}));
            }
            let mut asking = vec![("ask-1", "t-ask", "npm install lru-cache")];
            if asked.contains("allow both") {
                asking.push(("ask-2", "t-ask-2", "cargo add serde"));
            }
            self.asked = asking.len();
            self.told.clear();
            for (ask, call, title) in asking {
                let call = json!({ "toolCallId": call, "title": title, "kind": "execute" });
                let params = json!({ "sessionId": self.session, "toolCall": call, "options": options });
                send(&json!({ "jsonrpc": "2.0", "id": ask, "method": "session/request_permission", "params": params }));
            }
            self.waiting = Some(id.clone());
            return;
        }
        if asked.contains("lengthy") && self.compacts {
            self.update(json!({
                "sessionUpdate": "usage_update",
                "used": 168_000,
                "size": 200_000,
                "cost": { "amount": 0.05, "currency": "USD" }
            }));
            self.update(
                json!({ "sessionUpdate": "compaction_update", "compactionId": "c-1", "status": "in_progress" }),
            );
            let kept = json!({ "type": "text", "text": "The person asked for a lengthy thing." });
            self.update(json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c-1", "content": kept }));
            self.update(json!({ "sessionUpdate": "compaction_update", "compactionId": "c-1", "status": "completed" }));
            self.update(json!({
                "sessionUpdate": "usage_update",
                "used": 31_000,
                "size": 200_000,
                "cost": { "amount": 0.06, "currency": "USD" }
            }));
        } else if asked.contains("lengthy") {
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c-1", "title": "Compact conversation", "kind": "think", "status": "in_progress" }));
        }
        if asked.contains("run the tests") && self.terminals {
            let shown = json!({ "terminal_info": { "terminal_id": "t-run" } });
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t-run", "title": "Terminal", "kind": "execute", "rawInput": {}, "status": "pending", "_meta": shown }));
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t-run", "title": "cargo test", "rawInput": { "command": "cargo test" } }));
            let printed = json!({ "terminal_output_delta": { "terminal_id": "t-run", "data": "running 1 test
test tides ... ok
" } });
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t-run", "_meta": printed }));
            let ended = json!({ "terminal_exit": { "terminal_id": "t-run", "exit_code": 0, "signal": null } });
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t-run", "status": "completed", "_meta": ended }));
        }
        if asked.contains("note") {
            let notes = std::path::Path::new(&self.place).join("notes.txt");
            let before = std::fs::read_to_string(&notes).unwrap_or_default();
            let _ = std::fs::write(&notes, format!("{before}Noted in turn {}.\n", self.turns));
            let tides = std::path::Path::new(&self.place).join("tides.csv");
            if let Ok(table) = std::fs::read_to_string(&tides) {
                let _ = std::fs::write(&tides, table.replace("tue,05:03", "tue,05:10") + "wed,05:51\n");
            }
        }
        if asked.contains("push") {
            let notes = std::path::Path::new(&self.place).join("notes.txt");
            let before = std::fs::read_to_string(&notes).unwrap_or_default();
            let _ = std::fs::write(&notes, format!("{before}Pushed in turn {}.\n", self.turns));
            let git = |args: &[&str]| {
                Command::new("git")
                    .arg("-C")
                    .arg(&self.place)
                    .args(["-c", "user.name=Scripted", "-c", "user.email=scripted@example.com"])
                    .args(args)
                    .output()
            };
            let _ = git(&["add", "--all"]);
            let _ = git(&["commit", "--quiet", "-m", "Noted"]);
            let _ = git(&["push", "--quiet", "-u", "origin", "HEAD"]);
        }
        if asked.contains("Open a pull request") {
            let kept = Command::new("git")
                .arg("-C")
                .arg(&self.place)
                .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
                .output();
            let kept = kept.map(|done| String::from_utf8_lossy(&done.stdout).trim().to_owned()).unwrap_or_default();
            let _ = std::fs::write(std::path::Path::new(&kept).join("fake-pr"), "OPEN");
        }
        self.says("I'll look around first.");
        self.update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Look at the folder", "status": "in_progress" }] }));
        self.tool("t-read", "read", "Read", "Read README.md");
        self.tool("t-list", "execute", "Terminal", "ls");
        if asked.contains("screenshot") {
            let shot = std::path::Path::new(&self.place).join("shot.png");
            let read = json!({ "file_path": shot.to_string_lossy() });
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t-shot", "title": "Read shot.png", "kind": "read", "rawInput": read, "status": "in_progress" }));
            let image =
                json!({ "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": DOT } });
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t-shot", "status": "completed", "content": [image] }));
        }
        if asked.contains("view the image") {
            let path = match asked.split_once("view the image at ") {
                Some((_, named)) => named.lines().next().unwrap_or_default().to_owned(),
                None => {
                    let viewed = std::path::Path::new(&self.place).join("viewed.png");
                    let _ = std::fs::write(&viewed, base64_bytes(DOT));
                    viewed.to_string_lossy().into_owned()
                }
            };
            let link = json!({ "type": "content", "content": { "type": "resource_link", "name": path, "uri": path } });
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t-view", "title": format!("View Image {path}"), "kind": "read", "status": "completed", "rawInput": { "path": path }, "content": [link] }));
        }
        if asked.contains("show me the picture") {
            let shot = std::path::Path::new(&self.place).join("shot.png");
            let _ = std::fs::write(&shot, base64_bytes(DOT));
            self.says(&format!("**Shown.** ![The shot]({})\n\n", shot.display()));
        }
        let from = if self.resumed { "a session picked up again" } else { "a new session" };
        self.says(&format!(
            "**Looked.** This is turn {} of {from}, in `{}` with {} more.",
            self.turns, self.folder, self.more
        ));
        if asked.contains("remember") {
            self.says(&format!("\n\nRemembered: {earlier}"));
        }
        self.says(&format!("\n\nYou said: {asked}"));
        if let Some(later) = self.later.take() {
            self.says(&format!("\n\nAfter my last turn I was told {later}."));
        }
        let links = params["prompt"].as_array().into_iter().flatten().filter(|block| block["type"] == "resource_link");
        for link in links {
            let path = path_of(link["uri"].as_str().unwrap_or_default());
            let holds = match std::fs::read(&path) {
                Err(_) => "a folder".to_owned(),
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(text) if text.len() <= 200 => text.trim().to_owned(),
                    Ok(text) => format!("{} bytes", text.len()),
                    Err(not_text) => format!("{} bytes", not_text.as_bytes().len()),
                },
            };
            self.says(&format!("\n\nWith {}: {holds}", link["name"].as_str().unwrap_or_default()));
        }
        let shown = params["prompt"].as_array().into_iter().flatten().filter(|block| block["type"] == "image");
        for picture in shown {
            let (kind, data) = (picture["mimeType"].as_str().unwrap_or_default(), picture["data"].as_str());
            self.says(&format!("\n\nShown a picture: {kind}, {} letters.", data.map_or(0, str::len)));
        }
        if self.has_effort {
            if (self.model.as_str(), self.mode.as_str(), self.effort.as_str()) != ("default", "ask", "high") {
                self.says(&format!("\n\nSet to: model {}, mode {}, effort {}.", self.model, self.mode, self.effort));
            }
        } else if (self.model.as_str(), self.mode.as_str()) != ("default", "ask") {
            self.says(&format!("\n\nSet to: model {}, mode {}.", self.model, self.mode));
        }
        answer(id, json!({ "stopReason": "end_turn" }));
        if self.predicts && !asked.contains("quiet") {
            let next = json!([{ "prompt": [{ "type": "text", "text": "Show me the largest file" }] }]);
            self.update(json!({ "sessionUpdate": "prompt_suggestions_update", "suggestions": next }));
        }
    }

    /// Asks to carry out a plan as Claude does when it leaves plan mode: the plan is the input of the
    /// call that asks.
    fn propose(&mut self, prompt: &Value) {
        let plan = format!(
            "# Plan: Fix the Tuesday times\n\nThe Tuesday high tide is seven minutes early.\n\n1. Read the tide \
             tables\n2. Fix the Tuesday times\n3. Run the tests\n\nProposed in turn {}.",
            self.turns
        );
        let input = json!({ "plan": plan, "planFilePath": "/tmp/plans/tides.md" });
        self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t-plan", "title": "Approve Plan", "kind": "switch_mode", "rawInput": input, "status": "pending" }));
        let call = json!({ "toolCallId": "t-plan", "title": "Approve Plan", "rawInput": input });
        let params = json!({ "sessionId": self.session, "toolCall": call, "options": plan_choices() });
        send(&json!({ "jsonrpc": "2.0", "id": "ask-plan", "method": "session/request_permission", "params": params }));
        self.waiting = Some(prompt.clone());
    }

    /// Leaves plan mode for the mode the plan was approved with, telling its options as Claude does;
    /// kept planning, it ends its turn as stopped, as Claude does.
    fn planned(&mut self, chose: Option<&str>) {
        let Some(prompt) = self.waiting.take() else { return };
        let mode = match chose {
            Some("exit-plan-auto") => "auto",
            Some("exit-plan-bypass") => "bypass",
            Some("exit-plan-default") => "ask",
            _ => {
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t-plan", "status": "failed" }));
                return answer(&prompt, json!({ "stopReason": "cancelled" }));
            }
        };
        mode.clone_into(&mut self.mode);
        self.update(json!({ "sessionUpdate": "current_mode_update", "currentModeId": mode }));
        let options = config_options(&self.model, &self.mode);
        self.update(json!({ "sessionUpdate": "config_option_update", "configOptions": options }));
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t-plan", "title": "Exited Plan Mode", "status": "completed" }));
        self.says(&format!("**Building.** In mode {mode} from here on."));
        answer(&prompt, json!({ "stopReason": "end_turn" }));
    }

    /// Plans as Antigravity does in plan mode: writes its plan to a file of its own for the person to
    /// review, then asks for their approval only in words, and ends its turn.
    fn plan_in_words(&mut self, prompt: &Value) {
        let plan = format!(
            "# Plan: Chart Staithes\n\nAdd Staithes to the tide chart.\n\n1. Read the Staithes table\n2. Chart it\n\n\
             Written in turn {}.",
            self.turns
        );
        let input = json!({ "ArtifactMetadata": { "RequestFeedback": true, "Summary": "Plan to chart Staithes", "UserFacing": true },
            "Content": plan, "Overwrite": true, "Path": "/tmp/brain/implementation_plan.md" });
        let call = |kind: &str, status: &str| {
            json!({ "sessionUpdate": kind, "toolCallId": format!("t-artifact-{}", self.turns), "name": "write_file",
                "status": status, "kind": "edit", "title": "File ../brain/implementation_plan.md", "rawInput": input })
        };
        self.update(call("tool_call", "in_progress"));
        self.update(call("tool_call_update", "completed"));
        self.says(
            "I've written the plan for your review. No files have changed yet: please approve it and I'll proceed.",
        );
        answer(prompt, json!({ "stopReason": "end_turn" }));
    }

    /// Asks two questions as Claude asks with its AskUserQuestion tool: as a form, one pick of a
    /// database and any number of ports, each with a field for the person's own words.
    fn ask_questions(&mut self, prompt: &Value) {
        let mine = |question: &str| json!({ "type": "string", "title": "Other", "_meta": { "jetbrains": { "air": { "customAnswer": { "questionId": question, "isCustomAnswer": true } } } } });
        let picks =
            |names: &[&str]| names.iter().map(|name| json!({ "const": name, "title": name })).collect::<Vec<_>>();
        let schema = format!(
            r#"{{"type":"object","properties":{{"question_0":{},"question_0_custom":{},"question_1":{},"question_1_custom":{}}}}}"#,
            json!({ "type": "string", "title": "Database", "description": "Which database should hold the tide tables?", "oneOf": [
                { "const": "Postgres", "title": "Postgres (Recommended)", "description": "The one in production, so the tables sit beside the rest" },
                { "const": "SQLite", "title": "SQLite", "description": "A file next to tides.csv" }] }),
            mine("question_0"),
            json!({ "type": "array", "title": "Ports", "description": "Which ports should it chart?", "items": { "anyOf": picks(&["Whitby", "Staithes", "Robin Hood's Bay"]) } }),
            mine("question_1"),
        );
        self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t-ask", "title": "Asking for your input", "kind": "other", "rawInput": {}, "status": "pending" }));
        let line = format!(
            r#"{{"jsonrpc":"2.0","id":"ask-form","method":"elicitation/create","params":{{"mode":"form","sessionId":"{}","toolCallId":"t-ask","message":"Please answer the following questions.","requestedSchema":{schema}}}}}"#,
            self.session
        );
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
        self.waiting = Some(prompt.clone());
    }

    /// Asks to run the next of its command lines as Antigravity asks, for this once only; with
    /// none left, says what it was told to each and ends its turn.
    fn ask_to_run(&mut self) {
        let Some(line) = self.running.front() else {
            let Some(prompt) = self.waiting.take() else { return };
            let told: Vec<&str> = self.told.iter().map(|(_, chose)| chose.as_str()).collect();
            self.says(&format!("I was told {}.", told.join(", then ")));
            return answer(&prompt, json!({ "stopReason": "end_turn" }));
        };
        let (call, options) = if self.run_with_always {
            (
                json!({ "sessionUpdate": "tool_call", "toolCallId": format!("call_{}", self.told.len() + 1),
                    "name": "Bash", "status": "pending", "kind": "execute", "title": line,
                    "rawInput": { "command": line, "description": "Run git/gh command" } }),
                json!([
                    { "optionId": "allow", "name": "Yes", "kind": "allow_once" },
                    { "optionId": "always", "name": "Yes, always", "kind": "allow_always" },
                    { "optionId": "deny", "name": "No", "kind": "reject_once" }
                ]),
            )
        } else {
            (
                json!({ "sessionUpdate": "tool_call", "toolCallId": format!("call_{}", self.told.len() + 1),
                    "name": "run_command", "status": "pending", "kind": "execute", "title": line,
                    "rawInput": { "CommandLine": line, "WaitMsBeforeAsync": 5000, "toolSummary": "Look at the repository" } }),
                json!([
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
                ]),
            )
        };
        let params = json!({ "sessionId": self.session, "toolCall": call, "options": options });
        send(&json!({ "jsonrpc": "2.0", "id": "ask-run", "method": "session/request_permission", "params": params }));
    }

    /// Asks to call lazy-loaded MCP tools via `call_mcp_tool` as Antigravity does: either with a
    /// preceding `tool_call` + minimal permission payload (`split`) or inline `rawInput` (`inline`).
    fn ask_lazy_mcp(&mut self) {
        let Some(spec) = self.running.front() else {
            let Some(prompt) = self.waiting.take() else { return };
            let told: Vec<&str> = self.told.iter().map(|(_, chose)| chose.as_str()).collect();
            self.says(&format!("I was told {}.", told.join(", then ")));
            return answer(&prompt, json!({ "stopReason": "end_turn" }));
        };
        let parts: Vec<&str> = spec.split(':').collect();
        let (server, tool, mode) = (
            parts.first().copied().unwrap_or("icebow"),
            parts.get(1).copied().unwrap_or("claim"),
            parts.get(2).copied().unwrap_or("split"),
        );
        let id = format!("mcp_{}", self.told.len() + 1);
        let title = format!("MCP Tool {tool}");
        let raw_input = json!({ "ServerName": server, "ToolName": tool, "Arguments": {} });
        let call = if mode == "split" {
            self.update(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": id,
                "name": "call_mcp_tool",
                "status": "pending",
                "kind": "other",
                "title": title,
                "rawInput": raw_input
            }));
            json!({ "toolCallId": id, "kind": "other", "title": title })
        } else {
            json!({
                "toolCallId": id,
                "name": "call_mcp_tool",
                "kind": "other",
                "title": title,
                "rawInput": raw_input
            })
        };
        let options = json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]);
        let params = json!({ "sessionId": self.session, "toolCall": call, "options": options });
        send(&json!({ "jsonrpc": "2.0", "id": "ask-mcp", "method": "session/request_permission", "params": params }));
    }

    /// Says what the form came back with, and ends its turn; called off, its turn stops.
    fn answered(&mut self, result: &Value) {
        let Some(prompt) = self.waiting.take() else { return };
        match result["action"].as_str() {
            Some("accept") => self.says(&format!("**Answered.** {}", result["content"])),
            Some("decline") => self.says("**Skipped.** I will choose for myself."),
            _ => return answer(&prompt, json!({ "stopReason": "cancelled" })),
        }
        answer(&prompt, json!({ "stopReason": "end_turn" }));
    }

    fn logins(&self) -> Value {
        if !self.terminal_auth || self.signs_in.is_none() {
            return json!([]);
        }
        let id_key = if self.v2 { "methodId" } else { "id" };
        json!([
            { id_key: "scripted-key", "name": "Key", "description": "Not one Icebow runs" },
            { id_key: "scripted-login", "name": "Scripted account", "description": "Signs in from a terminal",
              "type": "terminal", "args": [LOGIN] },
        ])
    }

    fn hello(&self, id: &Value) {
        if self.v2 {
            answer(
                id,
                json!({
                    "protocolVersion": 2,
                    "capabilities": {
                        "session": {
                            "prompt": { "image": {} },
                            "mcp": { "stdio": {} },
                            "additionalDirectories": {},
                            "fork": {}
                        }
                    },
                    "info": { "name": "scripted-v2", "version": "2.0.0" },
                    "authMethods": self.logins()
                }),
            );
            return;
        }
        let name = match (self.qwen, self.kimi) {
            (true, _) => "qwen-code",
            (_, true) => "Kimi Code CLI",
            _ => "scripted",
        };
        answer(
            id,
            json!({
                "protocolVersion": 1,
                "agentCapabilities": {
                    "promptCapabilities": { "image": true },
                    "sessionCapabilities": { "additionalDirectories": {}, "resume": {}, "fork": {} },
                    "_meta": if self.antigravity {
                        json!({ "antigravity": { "tier": true, "systemPrompt": { "append": true } } })
                    } else if self.opencode {
                        json!({ CHILDREN: true })
                    } else {
                        json!({})
                    }
                },
                "agentInfo": { "name": name, "version": "0" },
                "authMethods": self.logins(),
                "_meta": if self.antigravity || self.no_steering {
                    json!({})
                } else if self.grok {
                    json!({ "grokShell": true })
                } else {
                    json!({ "steering": { "supported": true } })
                }
            }),
        );
    }

    /// Tells what the person said in the session over again, and where it can be cut.
    fn tell_over(&self) {
        for (at, said) in remembered(&self.session).iter().enumerate() {
            let message = format!("m{at}");
            let content = json!({ "type": "text", "text": said });
            self.update(json!({ "sessionUpdate": "user_message_chunk", "messageId": message, "content": content }));
            self.tell_cut(at, &message);
        }
    }

    /// Tells that the session can be cut before `message`, which `at` others came before.
    fn tell_cut(&self, at: usize, message: &str) {
        if at == 0 || !self.cursors {
            return;
        }
        let can = if self.rewinds { json!({ "fork": {}, "rewind": {} }) } else { json!({ "fork": {} }) };
        let anchor = json!({ "type": "user_message", "messageId": message, "position": "before" });
        self.update(json!({ "sessionUpdate": "cursor_update", "cursorId": format!("before:{at}"), "capabilities": can, "anchor": anchor }));
    }

    fn prompt_v2(&mut self, id: &Value, params: &Value) {
        self.turns += 1;
        let msg_id = format!("usr-{}", self.turns);
        answer(id, json!({ "messageId": msg_id }));
        let asked = params["prompt"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if self.v2_running {
            self.v2_running = false;
            let reply_id = format!("agent-{}", self.turns);
            self.update(json!({
                "sessionUpdate": "agent_message",
                "messageId": reply_id,
                "content": [{ "type": "text", "text": format!("**Carried on.** Heard while working: {asked}") }]
            }));
            self.update(json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }));
            return;
        }
        self.update(json!({ "sessionUpdate": "state_update", "state": "running" }));
        if asked.contains("Work steadily") {
            self.v2_running = true;
            let reply_id = format!("agent-{}", self.turns);
            self.update(json!({
                "sessionUpdate": "agent_message_chunk",
                "messageId": reply_id,
                "content": { "type": "text", "text": "Waiting for it." }
            }));
            return;
        }
        if asked.contains("v2 plan") {
            self.update(json!({
                "sessionUpdate": "plan_update",
                "plan": {
                    "type": "items",
                    "planId": "codex-structured-plan",
                    "entries": [
                        { "content": "Inspect v2 wire", "status": "completed", "priority": "medium" },
                        { "content": "Emit v2 plan", "status": "in_progress", "priority": "high" },
                        { "content": "Obsolete item", "status": "cancelled", "priority": "low" }
                    ]
                }
            }));
            self.update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "v2-call-1",
                "name": "update_plan",
                "title": "Sync plan",
                "status": "completed"
            }));
        }
        if asked.contains("Delegate with care") {
            return self.ask_from_a_subagent();
        }
        if asked.contains("Delegate") {
            return self.delegate_in_v2();
        }
        let mut past = remembered(&self.session);
        self.update(json!({ "sessionUpdate": "user_message", "messageId": msg_id,
            "content": [{ "type": "text", "text": asked }] }));
        self.tell_cut(past.len(), &msg_id);
        let prior = past.join(", ");
        past.push(asked.clone());
        remember(&self.session, &past);
        let reply_id = format!("agent-{}", self.turns);
        let mode_line = format!(
            "{}Set to: model {}, mode {}.",
            if self.resumed { format!("Resumed (remembered: {prior}). ") } else { String::new() },
            self.model,
            self.mode
        );
        self.update(json!({
            "sessionUpdate": "agent_message_chunk",
            "messageId": reply_id,
            "content": { "type": "text", "text": "**V2 reply.** " }
        }));
        self.update(json!({
            "sessionUpdate": "agent_message",
            "messageId": reply_id,
            "content": [{ "type": "text", "text": format!("**V2 reply.** Handled: {asked}. {mode_line}") }]
        }));
        if self.cursors {
            let anchor = json!({ "type": "agent_message", "messageId": reply_id, "position": "after" });
            self.update(json!({ "sessionUpdate": "cursor_update", "cursorId": format!("after:{}", past.len() - 1),
                "capabilities": { "fork": {} }, "anchor": anchor }));
        }
        self.update(json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }));
    }

    fn background(&mut self, id: &Value, name: &str, keep: bool) {
        let log = std::path::Path::new(&self.place).join("build.log");
        let _ = std::fs::write(&log, "Compiling tide-tables\nLinking\n");
        self.update(json!({
            "sessionUpdate": "async_task_spawned", "asyncTaskId": "bg-1", "name": name, "taskType": "shell",
            "canStop": true, "outputFilePath": log
        }));
        self.says("**Started.** The build runs in the background; I will carry on when it finishes.");
        answer(id, json!({ "stopReason": "end_turn" }));
        if keep {
            return;
        }
        let session = self.session.clone();
        std::thread::spawn(move || {
            let update = |update: Value| {
                send(
                    &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } }),
                );
            };
            std::thread::sleep(std::time::Duration::from_millis(400));
            let _ = std::fs::write(&log, "Compiling tide-tables\nLinking\nBuilt in 0.4s\n");
            update(
                json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "bg-1", "state": "completed", "summary": "Built" }),
            );
            update(
                json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "turn-1", "name": "Claude is working", "taskType": "turn", "description": "The build finished" }),
            );
            update(
                json!({ "sessionUpdate": "tool_call", "toolCallId": "t-log", "title": "Read build.log", "kind": "read", "rawInput": { "path": "build.log" }, "status": "in_progress" }),
            );
            update(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "**Built.** The build finished, so I went on and checked it." } }),
            );
            update(
                json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "turn-1", "state": "completed" }),
            );
        });
    }

    /// Asks to run `command` as Antigravity does while it plans, even one that only reads: allow
    /// or deny, with no "always".
    fn ask_while_planning(&self, ask: &str, command: &str) {
        let call = json!({ "toolCallId": format!("t-{ask}"), "title": command, "kind": "execute" });
        let options = json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]);
        let params = json!({ "sessionId": self.session, "toolCall": call, "options": options });
        send(&json!({ "jsonrpc": "2.0", "id": ask, "method": "session/request_permission", "params": params }));
    }

    /// Hears what it was told of a command it asked to run while it planned: once told of the
    /// first two, it asks to run one more, and once told of that, it ends its turn.
    fn looked_around(&mut self, result: &Value) {
        self.looked.push(result["outcome"]["optionId"].as_str().unwrap_or("nothing").to_owned());
        match self.looked.len() {
            2 => self.ask_while_planning("plan-ask-3", "git log"),
            3 => {
                let Some(prompt) = self.waiting.take() else { return };
                self.says(&format!("Allowed: {}.", self.looked.join(", ")));
                answer(&prompt, json!({ "stopReason": "end_turn" }));
            }
            _ => {}
        }
    }

    fn steer(&mut self, id: &Value, params: &Value) {
        if std::mem::take(&mut self.finishing)
            && let Some(prompt) = self.waiting.take()
        {
            self.says("**Wound down.**");
            answer(&prompt, json!({ "stopReason": "end_turn" }));
        }
        let asked = params["prompt"][0]["text"].as_str().unwrap_or("");
        if self.waiting.is_some() && asked.contains("answer later") {
            return answer(id, json!({ "outcome": "injected" }));
        }
        let Some(prompt) = self.waiting.take() else {
            return answer(id, json!({ "outcome": "promptRequired", "reason": "noRunningTurn" }));
        };
        answer(id, json!({ "outcome": "injected" }));
        let last = asked.rsplit("\n\n").next().unwrap_or_default();
        let said = if last.contains("echo prompt") { asked } else { last };
        if let Some((_, name)) = last.split_once("call it ") {
            self.update(json!({ "sessionUpdate": "session_info_update", "title": name.trim() }));
        }
        self.tool("t-heard", "read", "Read", "Read the message");
        self.says(&format!("**Carried on.** Heard while working: {said}"));
        answer(&prompt, json!({ "stopReason": "end_turn" }));
    }

    fn hear(&mut self, message: &Value) {
        let (id, params) = (&message["id"], &message["params"]);
        match message["method"].as_str() {
            Some("initialize") => {
                self.counts_tokens = params["capabilities"]["session"]["tokenUsage"].is_object();
                if self.slow_open {
                    std::thread::sleep(std::time::Duration::from_millis(700));
                }
                if self.strict_v1 && params["protocolVersion"].as_u64().unwrap_or(1) > 1 {
                    let error = json!({
                        "code": -32022,
                        "message": "Unsupported protocol version",
                        "data": { "requested": params["protocolVersion"], "supported": [1] }
                    });
                    return send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                }
                self.predicts =
                    !self.antigravity && !params["clientCapabilities"]["session"]["promptSuggestions"].is_null();
                self.compacts = params["clientCapabilities"]["session"]["compaction"].is_object();
                let air = &params["clientCapabilities"]["_meta"]["jetbrains"]["air"]["capabilities"];
                self.tasks = air.as_array().is_some_and(|all| all.iter().any(|said| said == "asyncTasks"));
                self.terminals = params["clientCapabilities"]["_meta"]["terminal_output_delta"] == true;
                self.rewinds = air.as_array().is_some_and(|all| all.iter().any(|said| said == "sessionRewind"));
                self.cursors = params["clientCapabilities"]["session"]["cursors"].is_object();
                if self.v2 {
                    self.rewinds = params["capabilities"]["session"]["rewind"].is_object();
                    self.cursors = params["capabilities"]["session"]["cursors"].is_object();
                }
                self.opencode &= params["clientCapabilities"]["_meta"][CHILDREN] == true;
                self.terminal_auth = params["clientCapabilities"]["auth"]["terminal"] == true;
                self.hello(id);
            }
            Some("session/new") => {
                if self.v2 && !valid_v2_mcp_servers(params) {
                    let error = json!({ "code": -32602, "message": "Invalid params" });
                    return send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                }
                self.opened = true;
                self.place(params);
                if self.folder == "signed-out" || self.signs_in.as_ref().is_some_and(|at| !at.exists()) {
                    let error = json!({ "code": -32000, "message": "Authentication required" });
                    return send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                }
                let options = if self.no_models {
                    let id_key = if self.v2 { "configId" } else { "id" };
                    json!([{
                        id_key: "mode", "name": "Mode", "description": "How much it asks before it acts",
                        "category": "mode", "type": "select", "currentValue": self.mode,
                        "options": [
                            { "value": "ask", "name": "Ask first", "description": "Asks before it changes anything" },
                            { "value": "plan", "name": "Plan only", "description": "Changes nothing" }
                        ]
                    }])
                } else {
                    config_options_with_effort(
                        &self.model,
                        &self.mode,
                        self.has_effort.then_some(self.effort.as_str()),
                        self.v2,
                    )
                };
                let commands = [
                    json!({ "name": "compact", "description": "Sum up the session so far", "input": null }),
                    json!({ "name": "review", "description": "Review the changes", "input": { "hint": "what to review" } }),
                ];
                if self.v2 {
                    answer(
                        id,
                        json!({
                            "sessionId": self.session,
                            "configOptions": options,
                            "availableCommands": commands
                        }),
                    );
                } else {
                    answer(id, json!({ "sessionId": self.session, "configOptions": options }));
                    self.update(json!({ "sessionUpdate": "available_commands_update", "availableCommands": commands }));
                }
            }
            Some("session/set_config_option") => {
                if self.v2 && params["type"].as_str() != Some("id") {
                    let error = json!({ "code": -32602, "message": "Invalid params" });
                    return send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                }
                let value = params["value"].as_str().unwrap_or_default().to_owned();
                let mut shown_model = self.model.clone();
                let mut shown_mode = self.mode.clone();
                let mut shown_effort = self.effort.clone();
                match (params["configId"].as_str(), value.as_str()) {
                    (Some("model"), _) if self.no_models => {
                        let error = json!({ "code": -32602, "message": format!("Unknown model ID: {value}") });
                        return send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                    }
                    (Some("model"), "default" | "large") => {
                        shown_model = value;
                        if self.has_effort {
                            shown_effort = "high".to_owned();
                        }
                    }
                    (Some("thought_level"), "low" | "medium" | "high") if self.has_effort => shown_effort = value,
                    (Some("mode"), "ask" | "plan" | "auto" | "bypass") => shown_mode = value,
                    _ => {
                        let error = json!({ "code": -32602, "message": "not a value this option takes" });
                        return send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                    }
                }
                if !self.cancelling.load(std::sync::atomic::Ordering::Acquire) {
                    if shown_model != self.model || params["configId"] == "model" {
                        self.model = shown_model.clone();
                        self.model_sets += 1;
                    }
                    self.mode = shown_mode.clone();
                    self.effort = shown_effort.clone();
                }
                answer(
                    id,
                    json!({
                        "configOptions": config_options_with_effort(
                            &shown_model,
                            &shown_mode,
                            self.has_effort.then_some(shown_effort.as_str()),
                            self.v2
                        )
                    }),
                );
                if params["configId"] == "model"
                    && std::mem::take(&mut self.switching)
                    && let Some(prompt) = self.waiting.take()
                {
                    self.says(&format!("**Switched.** Model {} from here on.", self.model));
                    answer(&prompt, json!({ "stopReason": "end_turn" }));
                }
            }
            // As Antigravity does, which has nothing to go on from without its database.
            Some("session/load" | "session/resume")
                if params["sessionId"].as_str().map(kept).is_some_and(|kept| is_database(&kept) && !kept.is_file()) =>
            {
                let error = json!({ "code": -32603, "message": "conversation not found" });
                send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
            }
            Some("session/resume")
                if params["sessionId"].as_str().is_some_and(|session| session.starts_with("scripted-")) =>
            {
                if self.v2 && !valid_v2_mcp_servers(params) {
                    let error = json!({ "code": -32602, "message": "Invalid params" });
                    return send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                }
                self.opened = true;
                self.place(params);
                self.session = params["sessionId"].as_str().unwrap_or_default().to_owned();
                self.resumed = true;
                if self.v2 {
                    if params["replayFrom"]["type"] == "start" {
                        self.tell_over();
                    }
                    let commands = [
                        json!({ "name": "compact", "description": "Sum up the session so far", "input": null }),
                        json!({ "name": "review", "description": "Review the changes", "input": { "hint": "what to review" } }),
                    ];
                    answer(
                        id,
                        json!({
                            "configOptions": config_options_for(&self.model, &self.mode, true),
                            "availableCommands": commands
                        }),
                    );
                } else {
                    answer(id, json!({}));
                }
            }
            Some("session/load") if self.v2 => {
                let error = json!({ "code": -32601, "message": "\"Method not found\": session/load" });
                send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
            }
            Some("session/load")
                if params["sessionId"].as_str().is_some_and(|session| session.starts_with("scripted-")) =>
            {
                self.opened = true;
                self.place(params);
                self.session = params["sessionId"].as_str().unwrap_or_default().to_owned();
                self.resumed = true;
                self.tell_over();
                answer(id, json!({}));
            }
            Some("session/fork") => {
                let said = remembered(params["sessionId"].as_str().unwrap_or_default());
                let cut = params["cursorId"].as_str().and_then(cut_at).unwrap_or(said.len()).min(said.len());
                self.forks += 1;
                let fork = format!("scripted-fork-{}-{}", std::process::id(), self.forks);
                remember(&fork, &said[..cut]);
                answer(id, json!({ "sessionId": fork }));
            }
            Some("session/rewind") if self.v2 && params["sessionId"] == self.session.as_str() => {
                let mut said = remembered(&self.session);
                match params["cursorId"].as_str().and_then(cut_at) {
                    Some(cut) if self.rewinds && cut > 0 && cut < said.len() => {
                        said.truncate(cut);
                        remember(&self.session, &said);
                        answer(id, json!({}));
                    }
                    _ => {
                        let error = json!({ "code": -32602, "message": "Not a session cursor" });
                        send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                    }
                }
            }
            Some("_session/rewind") if !self.v2 && params["sessionId"] == self.session.as_str() => {
                let folder = std::path::Path::new(&self.place);
                let gate = folder.join("hold-rewind");
                if gate.is_file() {
                    std::fs::write(folder.join("rewind-received"), "").unwrap();
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while gate.is_file() && std::time::Instant::now() < until {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                let mut said = remembered(&self.session);
                match params["cursorId"].as_str().and_then(cut_at) {
                    Some(cut) if cut > 0 && cut < said.len() && self.waiting.is_none() => {
                        said.truncate(cut);
                        remember(&self.session, &said);
                        answer(id, json!({ "rewound": true }));
                    }
                    _ if self.waiting.is_some() => answer(id, json!({ "rewound": false, "reason": "busy" })),
                    _ => answer(id, json!({ "rewound": false, "reason": "no such point" })),
                }
            }
            Some("session/prompt") => {
                if self.v2 {
                    self.prompt_v2(id, params);
                } else {
                    self.prompt(id, params);
                }
            }
            Some("_session/steering") => self.steer(id, params),
            Some("_session/async_task/stop") => {
                answer(id, json!({ "stopped": true }));
                self.update(json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": params["asyncTaskId"], "state": "stopped" }));
            }
            Some("session/cancel") if params["sessionId"] == "child-left" => {
                let state = json!({ "state": "idle", "stopReason": "cancelled" });
                self.update(json!({ "sessionUpdate": "subagent_update", "sessionId": "child-left", "state": state }));
            }
            Some("session/cancel") => {
                if let Some(prompt) = self.waiting.take() {
                    if self.slow_cancel {
                        let cancelling = std::sync::Arc::clone(&self.cancelling);
                        cancelling.store(true, std::sync::atomic::Ordering::Release);
                        let session = self.session.clone();
                        let stale = config_options_with_effort(
                            &self.model,
                            &self.mode,
                            self.has_effort.then_some(self.effort.as_str()),
                            self.v2,
                        );
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(250));
                            send(&json!({
                                "jsonrpc": "2.0",
                                "method": "session/update",
                                "params": {
                                    "sessionId": session,
                                    "update": { "sessionUpdate": "config_option_update", "configOptions": stale }
                                }
                            }));
                            cancelling.store(false, std::sync::atomic::Ordering::Release);
                            answer(&prompt, json!({ "stopReason": "cancelled" }));
                        });
                    } else {
                        answer(&prompt, json!({ "stopReason": "cancelled" }));
                    }
                }
            }
            Some(_) if !id.is_null() => {
                send(
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not in the script" } }),
                );
            }
            Some(_) => {}
            None if *id == "ask-tool" => {
                let allowed = message["result"]["outcome"]["optionId"] == "yes";
                let Some(prompt) = self.waiting.take() else { return };
                if allowed {
                    return self.run_errand(&prompt);
                }
                self.errands.clear();
                self.says("I was not allowed Icebow\u{2019}s tool.");
                answer(&prompt, json!({ "stopReason": "end_turn" }));
            }
            None if *id == "ask-plan" => self.planned(message["result"]["outcome"]["optionId"].as_str()),
            None if *id == "ask-run" => {
                let chose = message["result"]["outcome"]["optionId"].as_str().unwrap_or("nothing").to_owned();
                if let Some(line) = self.running.pop_front() {
                    self.told.push((line, chose));
                }
                self.ask_to_run();
            }
            None if *id == "ask-mcp" => {
                let chose = message["result"]["outcome"]["optionId"].as_str().unwrap_or("nothing").to_owned();
                if let Some(spec) = self.running.pop_front() {
                    self.told.push((spec, chose));
                }
                self.ask_lazy_mcp();
            }
            None if id.as_str().is_some_and(|id| id.starts_with("plan-ask-")) => self.looked_around(&message["result"]),
            None if *id == "ask-form" => self.answered(&message["result"]),
            None if *id == "ask-child" => self.subagent_heard(&message["result"]["outcome"]),
            None if *id == "ask-later" => {
                let chose = message["result"]["outcome"]["optionId"].as_str().unwrap_or("nothing");
                self.later = Some(chose.to_owned());
            }
            None if *id == "ask-1" || *id == "ask-2" => {
                let outcome = &message["result"]["outcome"];
                if outcome["outcome"] == "cancelled" {
                    self.told.clear();
                    if let Some(prompt) = self.waiting.take() {
                        answer(&prompt, json!({ "stopReason": "cancelled" }));
                    }
                    return;
                }
                let chose = outcome["optionId"].as_str().unwrap_or("nothing").to_owned();
                self.told.push((id.as_str().unwrap_or_default().to_owned(), chose));
                if self.told.len() < self.asked {
                    return;
                }
                let Some(prompt) = self.waiting.take() else { return };
                self.told.sort();
                let told: Vec<&str> = self.told.iter().map(|(_, chose)| chose.as_str()).collect();
                self.says(&format!("I was told {}.", told.join(", then ")));
                answer(&prompt, json!({ "stopReason": "end_turn" }));
            }
            None => {}
        }
    }
}

fn main() {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_nanos());
    let mut agent = Agent {
        session: format!("scripted-{}-{stamp}", std::process::id()),
        place: String::new(),
        folder: String::new(),
        more: 0,
        outbox: None,
        tools: None,
        errands: Vec::new(),
        holds_on: false,
        waits: true,
        resumed: false,
        turns: 0,
        waiting: None,
        asked: 0,
        told: Vec::new(),
        running: std::collections::VecDeque::new(),
        run_with_always: false,
        later: None,
        finishing: false,
        switching: false,
        model: "default".to_owned(),
        model_sets: 0,
        mode: "ask".to_owned(),
        effort: "high".to_owned(),
        has_effort: false,
        predicts: false,
        compacts: false,
        tasks: false,
        terminals: false,
        cursors: false,
        rewinds: false,
        forks: 0,
        signs_in: None,
        terminal_auth: false,
        antigravity: false,
        grok: false,
        opencode: false,
        qwen: false,
        kimi: false,
        no_models: false,
        no_steering: false,
        v2: false,
        strict_v1: false,
        slow_open: false,
        slow_cancel: false,
        cancelling: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        v2_running: false,
        counts_tokens: false,
        looked: Vec::new(),
        prompted: String::new(),
        opened: false,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    agent.antigravity = args.iter().any(|arg| arg == ANTIGRAVITY);
    agent.grok = args.iter().any(|arg| arg == GROK);
    agent.opencode = args.iter().any(|arg| arg == OPENCODE);
    agent.qwen = args.iter().any(|arg| arg == QWEN);
    agent.kimi = args.iter().any(|arg| arg == KIMI);
    agent.no_models = args.iter().any(|arg| arg == NO_MODELS);
    agent.no_steering = args.iter().any(|arg| arg == NO_STEERING);
    agent.v2 = args.iter().any(|arg| arg == V2);
    agent.strict_v1 = args.iter().any(|arg| arg == STRICT_V1);
    agent.slow_open = args.iter().any(|arg| arg == SLOW_OPEN);
    agent.slow_cancel = args.iter().any(|arg| arg == SLOW_CANCEL);
    agent.has_effort = args.iter().any(|arg| arg == EFFORT);
    let at = args.iter().position(|arg| arg == SIGN_IN_AT).and_then(|at| args.get(at + 1));
    agent.signs_in = at.map(std::path::PathBuf::from);
    if args.iter().any(|arg| arg == LOGIN) {
        if let Some(at) = &agent.signs_in {
            std::fs::write(at, "signed in").expect("the sign-in is kept");
        }
        println!("Signed in as ada@example.com.");
        return;
    }
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        if let Ok(message) = serde_json::from_str::<Value>(&line) {
            agent.hear(&message);
        }
    }
}
