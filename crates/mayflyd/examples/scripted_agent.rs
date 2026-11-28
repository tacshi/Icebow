//! An agent that speaks ACP and follows a script, for the daemon's tests: no model, no network.
//! What it does in a turn depends on a word in what it is asked:
//!
//! - `slow`: starts a step and waits to be cancelled;
//! - `allow`: asks to be allowed a command, and says what it was told;
//! - `crash`: goes without a word;
//! - `quiet`: does as below, and predicts nothing afterwards;
//! - anything else: reads a file, runs a command, says where it is and which turn this is, and
//!   then predicts what will be said next.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

struct Agent {
    session: String,
    /// Where it works, in full, and that folder's own name.
    place: String,
    folder: String,
    more: usize,
    resumed: bool,
    turns: u32,
    /// The prompt waiting on a cancel or on the person's answer.
    waiting: Option<Value>,
    /// Whether the client said it takes predictions of the next prompt.
    predicts: bool,
    /// Whether the client said it takes word of a session being summed up.
    compacts: bool,
}

fn send(message: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

fn answer(id: &Value, result: Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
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

    /// A tool call the way Claude Code's adapter reports one: a placeholder, then its name.
    fn tool(&self, id: &str, kind: &str, placeholder: &str, title: &str) {
        self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": placeholder, "kind": kind, "rawInput": {}, "status": "pending" }));
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "title": title, "rawInput": { "named": true } }));
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "in_progress" }));
    }

    fn place(&mut self, params: &Value) {
        self.place = params["cwd"].as_str().unwrap_or("").to_owned();
        self.folder = self.place.rsplit('/').next().unwrap_or("").to_owned();
        self.more = params["additionalDirectories"].as_array().map_or(0, Vec::len);
    }

    fn prompt(&mut self, id: &Value, params: &Value) {
        let asked = params["prompt"][0]["text"].as_str().unwrap_or("").to_owned();
        // Mayfly's own question about what comes next, which it asks an agent that did not
        // predict by itself: one line, and no turn of the person's.
        if asked.contains("most likely to send you next") {
            self.says("\"Run the tests again\"\n");
            answer(id, json!({ "stopReason": "end_turn" }));
            return;
        }
        self.turns += 1;
        if asked.contains("crash") {
            std::process::exit(3);
        }
        if asked.contains("slow") {
            self.tool("t-slow", "execute", "Terminal", "sleep 600");
            self.waiting = Some(id.clone());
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
        // A session grown long: it is summed up before the turn goes on, the way Claude Code's
        // adapter reports it to a client that takes that, and as a tool call to one that does not.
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
        // Asked to note something, it does: a line more in `notes.txt` where it works, and a
        // line of the first file it was given changed, if it was given one.
        if asked.contains("note") {
            let notes = std::path::Path::new(&self.place).join("notes.txt");
            let before = std::fs::read_to_string(&notes).unwrap_or_default();
            let _ = std::fs::write(&notes, format!("{before}Noted in turn {}.\n", self.turns));
            let tides = std::path::Path::new(&self.place).join("tides.csv");
            if let Ok(table) = std::fs::read_to_string(&tides) {
                let _ = std::fs::write(&tides, table.replace("tue,05:03", "tue,05:10") + "wed,05:51\n");
            }
        }
        self.says("I'll look around first.");
        self.update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Look at the folder", "status": "in_progress" }] }));
        self.tool("t-read", "read", "Read", "Read README.md");
        self.tool("t-run", "execute", "Terminal", "ls");
        let from = if self.resumed { "a session picked up again" } else { "a new session" };
        self.says(&format!(
            "**Looked.** This is turn {} of {from}, in `{}` with {} more.",
            self.turns, self.folder, self.more
        ));
        self.says(&format!("\n\nYou said: {asked}"));
        answer(id, json!({ "stopReason": "end_turn" }));
        // What it predicts comes next, after the turn's answer, for a client that takes it.
        // Asked to be `quiet`, it predicts nothing, as some agents never do.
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
                "agentCapabilities": { "sessionCapabilities": { "additionalDirectories": {}, "resume": {} } },
                "agentInfo": { "name": "scripted", "version": "0" }
            }),
        );
    }

    fn hear(&mut self, message: &Value) {
        let (id, params) = (&message["id"], &message["params"]);
        match message["method"].as_str() {
            Some("initialize") => {
                self.predicts = !params["clientCapabilities"]["session"]["promptSuggestions"].is_null();
                self.compacts = params["clientCapabilities"]["session"]["compaction"].is_object();
                self.hello(id);
            }
            Some("session/new") => {
                self.place(params);
                answer(id, json!({ "sessionId": self.session }));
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
            // The person's answer to the one thing this agent asks.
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
        resumed: false,
        turns: 0,
        waiting: None,
        predicts: false,
        compacts: false,
    };
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        if let Ok(message) = serde_json::from_str::<Value>(&line) {
            agent.hear(&message);
        }
    }
}
