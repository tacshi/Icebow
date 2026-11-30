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
    errand: Option<(String, Value)>,
    resumed: bool,
    turns: u32,
    waiting: Option<Value>,
    finishing: bool,
    model: String,
    mode: String,
    predicts: bool,
    compacts: bool,
    tasks: bool,
    terminals: bool,
}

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
    let choice = |value: &str, name: &str, about: &str| json!({ "value": value, "name": name, "description": about });
    json!([
        {
            "id": "model", "name": "Model", "description": "Which model answers", "category": "model",
            "type": "select", "currentValue": model,
            "options": [choice("default", "Default", "The one recommended"), choice("large", "Large", "Slower, for hard work")]
        },
        {
            "id": "mode", "name": "Mode", "description": "How much it asks before it acts", "category": "mode",
            "type": "select", "currentValue": mode,
            "options": [choice("ask", "Ask first", "Asks before it changes anything"), choice("plan", "Plan only", "Changes nothing")]
        }
    ])
}

fn answer(id: &Value, result: Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn use_tool(program: &str, arguments: &[String], tool: &str, mut given: Value) -> Result<String, String> {
    let gone = |_| "Tern\u{2019}s tools went.".to_owned();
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
            let line = lines.next().ok_or("Tern\u{2019}s tools went.")?.map_err(gone)?;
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
        return Err(format!("Tern\u{2019}s tools offer no {tool}."));
    }
    call("tools/call", json!({ "name": "list_computers", "arguments": {} }))?;
    given["seconds"] = json!(1);
    let mut said = call("tools/call", json!({ "name": tool, "arguments": given }))?;
    loop {
        let errand = &said["_meta"]["tern"];
        let over = errand.is_null() || matches!(errand["state"].as_str(), Some("done" | "refused" | "failed"));
        if over || said["isError"] == true {
            return Ok(said["content"][0]["text"].as_str().unwrap_or_default().to_owned());
        }
        let given = json!({ "errand": errand["id"], "seconds": 1 });
        said = call("tools/call", json!({ "name": "wait_for_session", "arguments": given }))?;
    }
}

impl Agent {
    fn update(&self, update: Value) {
        send(
            &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": self.session, "update": update } }),
        );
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
        let tools = params["mcpServers"].as_array().and_then(|all| all.iter().find(|tools| tools["name"] == "tern"));
        self.tools = tools.and_then(|tools| {
            let arguments = tools["args"].as_array()?.iter().filter_map(Value::as_str).map(str::to_owned).collect();
            Some((tools["command"].as_str()?.to_owned(), arguments))
        });
    }

    fn run_errand(&mut self, prompt: &Value) {
        let Some((tool, given)) = self.errand.take() else { return };
        let named = format!("mcp__tern__{tool}");
        self.tool("t-errand", "other", &named, &named);
        let came = match &self.tools {
            Some((program, arguments)) => use_tool(program, arguments, &tool, given),
            None => Err("I was given no tools of Tern\u{2019}s.".to_owned()),
        };
        match came {
            Ok(said) => self.says(&format!("**Asked.** {said}")),
            Err(why) => self.says(&format!("**Could not ask.** {why}")),
        }
        answer(prompt, json!({ "stopReason": "end_turn" }));
    }

    fn prompt(&mut self, id: &Value, params: &Value) {
        let asked = params["prompt"][0]["text"].as_str().unwrap_or("").to_owned();
        if asked.contains("most likely to send you next") {
            self.says("\"Run the tests again\"\n");
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        self.turns += 1;
        let said = asked.rsplit("\n\n").next().unwrap_or_default();
        if let Some((_, name)) = said.split_once("call it ") {
            self.update(json!({ "sessionUpdate": "session_info_update", "title": name.trim() }));
        }
        let delegated =
            said.split_once("delegate to ").and_then(|(_, rest)| rest.split_once(": ")).map(|(computer, request)| {
                ("start_session".to_owned(), json!({ "computer": computer.trim(), "request": request.trim() }))
            });
        let used = said.split_once("use tern.").and_then(|(_, rest)| {
            let line = rest.lines().next()?;
            let (tool, given) = line.split_once(' ')?;
            Some((tool.to_owned(), serde_json::from_str::<Value>(given.trim()).ok()?))
        });
        if let Some((tool, given)) = delegated.or(used) {
            self.errand = Some((tool.clone(), given.clone()));
            let title = format!("mcp__tern__{tool}");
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
        if asked.contains("crash") {
            std::process::exit(3);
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
        if asked.contains("slow") || asked.contains("steadily") {
            self.tool("t-slow", "execute", "Terminal", "sleep 600");
            self.waiting = Some(id.clone());
            return;
        }
        if asked.contains("background") && self.tasks {
            self.background(id, asked.contains("keep"));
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
        if asked.contains("allow") {
            let call = json!({ "toolCallId": "t-ask", "title": "npm install lru-cache", "kind": "execute" });
            let options = json!([
                { "optionId": "yes", "name": "Yes", "kind": "allow_once" },
                { "optionId": "always", "name": "Yes, and allow npm install commands in this folder", "kind": "allow_always" },
                { "optionId": "no", "name": "No", "kind": "reject_once" }
            ]);
            let params = json!({ "sessionId": self.session, "toolCall": call, "options": options });
            send(&json!({ "jsonrpc": "2.0", "id": "ask-1", "method": "session/request_permission", "params": params }));
            self.waiting = Some(id.clone());
            return;
        }
        if asked.contains("lengthy") && self.compacts {
            self.update(
                json!({ "sessionUpdate": "compaction_update", "compactionId": "c-1", "status": "in_progress" }),
            );
            let kept = json!({ "type": "text", "text": "The person asked for a lengthy thing." });
            self.update(json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c-1", "content": kept }));
            self.update(json!({ "sessionUpdate": "compaction_update", "compactionId": "c-1", "status": "completed" }));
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
            let _ = git(&["push", "--quiet"]);
        }
        if asked.contains("deliver")
            && let Some(outbox) = &self.outbox
        {
            let built = std::path::Path::new(outbox).join(format!("tide tables {}.txt", self.turns));
            let _ = std::fs::write(built, format!("Built in turn {}.\n", self.turns));
        }
        self.says("I'll look around first.");
        self.update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Look at the folder", "status": "in_progress" }] }));
        self.tool("t-read", "read", "Read", "Read README.md");
        self.tool("t-run", "execute", "Terminal", "ls");
        if asked.contains("screenshot") {
            let shot = std::path::Path::new(&self.place).join("shot.png");
            let read = json!({ "file_path": shot.to_string_lossy() });
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t-shot", "title": "Read shot.png", "kind": "read", "rawInput": read, "status": "in_progress" }));
            let image =
                json!({ "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": DOT } });
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t-shot", "status": "completed", "content": [image] }));
        }
        let from = if self.resumed { "a session picked up again" } else { "a new session" };
        self.says(&format!(
            "**Looked.** This is turn {} of {from}, in `{}` with {} more.",
            self.turns, self.folder, self.more
        ));
        self.says(&format!("\n\nYou said: {asked}"));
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
        if (self.model.as_str(), self.mode.as_str()) != ("default", "ask") {
            self.says(&format!("\n\nSet to: model {}, mode {}.", self.model, self.mode));
        }
        answer(id, json!({ "stopReason": "end_turn" }));
        if self.predicts && !asked.contains("quiet") {
            let next = json!([{ "prompt": [{ "type": "text", "text": "Show me the largest file" }] }]);
            self.update(json!({ "sessionUpdate": "prompt_suggestions_update", "suggestions": next }));
        }
    }

    fn hello(&self, id: &Value) {
        answer(
            id,
            json!({
                "protocolVersion": 1,
                "agentCapabilities": {
                    "promptCapabilities": { "image": true },
                    "sessionCapabilities": { "additionalDirectories": {}, "resume": {} }
                },
                "agentInfo": { "name": "scripted", "version": "0" },
                "_meta": { "steering": { "supported": true } }
            }),
        );
    }

    fn background(&mut self, id: &Value, keep: bool) {
        let log = std::path::Path::new(&self.place).join("build.log");
        let _ = std::fs::write(&log, "Compiling tide-tables\nLinking\n");
        self.update(json!({
            "sessionUpdate": "async_task_spawned", "asyncTaskId": "bg-1", "name": "Build the app", "taskType": "shell",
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

    fn steer(&mut self, id: &Value, params: &Value) {
        if std::mem::take(&mut self.finishing)
            && let Some(prompt) = self.waiting.take()
        {
            self.says("**Wound down.**");
            answer(&prompt, json!({ "stopReason": "end_turn" }));
        }
        let Some(prompt) = self.waiting.take() else {
            return answer(id, json!({ "outcome": "promptRequired", "reason": "noRunningTurn" }));
        };
        answer(id, json!({ "outcome": "injected" }));
        let asked = params["prompt"][0]["text"].as_str().unwrap_or("");
        let said = asked.rsplit("\n\n").next().unwrap_or_default();
        self.tool("t-heard", "read", "Read", "Read the message");
        self.says(&format!("**Carried on.** Heard while working: {said}"));
        answer(&prompt, json!({ "stopReason": "end_turn" }));
    }

    fn hear(&mut self, message: &Value) {
        let (id, params) = (&message["id"], &message["params"]);
        match message["method"].as_str() {
            Some("initialize") => {
                self.predicts = !params["clientCapabilities"]["session"]["promptSuggestions"].is_null();
                self.compacts = params["clientCapabilities"]["session"]["compaction"].is_object();
                let air = &params["clientCapabilities"]["_meta"]["jetbrains"]["air"]["capabilities"];
                self.tasks = air.as_array().is_some_and(|all| all.iter().any(|said| said == "asyncTasks"));
                self.terminals = params["clientCapabilities"]["_meta"]["terminal_output_delta"] == true;
                self.hello(id);
            }
            Some("session/new") => {
                self.place(params);
                let options = config_options(&self.model, &self.mode);
                answer(id, json!({ "sessionId": self.session, "configOptions": options }));
                let commands = [
                    json!({ "name": "compact", "description": "Sum up the session so far", "input": null }),
                    json!({ "name": "review", "description": "Review the changes", "input": { "hint": "what to review" } }),
                ];
                self.update(json!({ "sessionUpdate": "available_commands_update", "availableCommands": commands }));
            }
            Some("session/set_config_option") => {
                let value = params["value"].as_str().unwrap_or_default().to_owned();
                match (params["configId"].as_str(), value.as_str()) {
                    (Some("model"), "default" | "large") => self.model = value,
                    (Some("mode"), "ask" | "plan") => self.mode = value,
                    _ => {
                        let error = json!({ "code": -32602, "message": "not a value this option takes" });
                        return send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
                    }
                }
                answer(id, json!({ "configOptions": config_options(&self.model, &self.mode) }));
            }
            Some("session/resume")
                if params["sessionId"].as_str().is_some_and(|session| session.starts_with("scripted-")) =>
            {
                self.place(params);
                self.session = params["sessionId"].as_str().unwrap_or_default().to_owned();
                self.resumed = true;
                answer(id, json!({}));
            }
            Some("session/prompt") => self.prompt(id, params),
            Some("_session/steering") => self.steer(id, params),
            Some("_session/async_task/stop") => {
                answer(id, json!({ "stopped": true }));
                self.update(json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": params["asyncTaskId"], "state": "stopped" }));
            }
            Some("session/cancel") => {
                if let Some(prompt) = self.waiting.take() {
                    answer(&prompt, json!({ "stopReason": "cancelled" }));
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
                self.errand = None;
                self.says("I was not allowed Tern\u{2019}s tool.");
                answer(&prompt, json!({ "stopReason": "end_turn" }));
            }
            None if *id == "ask-1" => {
                let outcome = &message["result"]["outcome"];
                let Some(prompt) = self.waiting.take() else { return };
                if outcome["outcome"] == "cancelled" {
                    return answer(&prompt, json!({ "stopReason": "cancelled" }));
                }
                self.says(&format!("I was told {}.", outcome["optionId"].as_str().unwrap_or("nothing")));
                answer(&prompt, json!({ "stopReason": "end_turn" }));
            }
            None => {}
        }
    }
}

fn main() {
    let mut agent = Agent {
        session: format!("scripted-{}", std::process::id()),
        place: String::new(),
        folder: String::new(),
        more: 0,
        outbox: None,
        tools: None,
        errand: None,
        resumed: false,
        turns: 0,
        waiting: None,
        finishing: false,
        model: "default".to_owned(),
        mode: "ask".to_owned(),
        predicts: false,
        compacts: false,
        tasks: false,
        terminals: false,
    };
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        if let Ok(message) = serde_json::from_str::<Value>(&line) {
            agent.hear(&message);
        }
    }
}
