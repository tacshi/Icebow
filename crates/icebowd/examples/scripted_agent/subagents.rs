//! How each agent tells of the subagents it hands work to, which only those of ACP v2 tell alike.

use std::io::Write;

use serde_json::{Value, json};

use super::{Agent, answer, send};

impl Agent {
    /// Hands work to two subagents in sessions of their own, as the ACP v2 adapters of Claude Code and
    /// Codex tell of it: the turn waits for one, and leaves the other at work until it is called off.
    pub(super) fn delegate_in_v2(&self) {
        let of = |child: &str, state: Value| {
            self.update(json!({ "sessionUpdate": "subagent_update", "sessionId": child, "state": state }));
            let mut own = state;
            own["sessionUpdate"] = json!("state_update");
            self.update_for(child, own);
        };
        let start = |child: &str, name: &str| {
            self.update(json!({ "sessionUpdate": "subagent_update", "sessionId": child, "title": name,
                "description": "Explore", "capabilities": { "cancel": {} } }));
            of(child, json!({ "state": "running" }));
            let task = json!([{ "type": "text", "text": "Count its lines." }]);
            self.update(json!({ "sessionUpdate": "session_message", "messageId": format!("{child}-task"),
                "senderSessionId": self.session, "recipientSessionId": child, "content": task }));
            let call = format!("{child}-read");
            self.update_for(
                child,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "title": "Read File",
                    "kind": "read", "status": "pending", "rawInput": {} }),
            );
            self.update_for(
                child,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "title": "Read tides.csv",
                    "rawInput": { "file_path": "tides.csv" } }),
            );
        };
        start("child-left", "Count the ebbs");
        start("child-waited", "Count the tides");
        self.update_for(
            "child-waited",
            json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1",
                "content": { "type": "text", "text": "Three tides." } }),
        );
        of("child-waited", json!({ "state": "idle", "stopReason": "end_turn" }));
        if self.counts_tokens {
            let call = |tokens: u64| json!({ "sessionUpdate": "token_usage", "usage": { "totalTokens": tokens } });
            self.update(json!({ "sessionUpdate": "usage_update", "used": 24_000, "size": 200_000 }));
            self.update(call(24_000));
            self.update_for("child-waited", call(6_000));
        }
        self.update(json!({ "sessionUpdate": "agent_message", "messageId": "told",
            "content": [{ "type": "text", "text": "Three tides; the ebbs are being counted." }] }));
        self.update(json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }));
    }

    /// Hands work to a subagent that asks, from its own session, whether it may run a command.
    pub(super) fn ask_from_a_subagent(&self) {
        let child = "child-careful";
        let running = json!({ "state": "running" });
        self.update(json!({ "sessionUpdate": "subagent_update", "sessionId": child, "title": "Sweep the harbour",
            "description": "Explore", "state": running }));
        let subject = json!({ "type": "command", "command": "rm -r silt", "cwd": self.place, "toolCallId": "sweep" });
        let options = json!([
            { "optionId": "yes", "name": "Yes", "kind": "allow_once" },
            { "optionId": "no", "name": "No", "kind": "reject_once" }
        ]);
        let params = json!({ "sessionId": child, "title": "Run a command?",
            "description": "Clear the silt", "subject": subject, "options": options });
        send(&json!({ "jsonrpc": "2.0", "id": "ask-child", "method": "session/request_permission", "params": params }));
    }

    /// Says what the subagent was told, once it has heard, and ends the turn.
    pub(super) fn subagent_heard(&self, outcome: &Value) {
        let child = "child-careful";
        let chose = outcome["optionId"].as_str().or(outcome["outcome"].as_str()).unwrap_or("nothing");
        let over = json!({ "state": "idle", "stopReason": "end_turn" });
        self.update(json!({ "sessionUpdate": "subagent_update", "sessionId": child, "state": over }));
        self.update(json!({ "sessionUpdate": "agent_message", "messageId": "swept",
            "content": [{ "type": "text", "text": format!("It was told {chose}.") }] }));
        self.update(json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }));
    }

    pub(super) fn delegate_as_opencode(&self, id: &Value) {
        let child = "ses_child";
        let input = json!({ "agent": "explore", "description": "Count the tides", "prompt": "Count its lines." });
        self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "launch", "name": "subagent",
            "title": "subagent", "kind": "think", "status": "pending", "rawInput": {} }));
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "launch", "title": "subagent",
            "kind": "think", "status": "in_progress", "rawInput": input }));
        let told = move |session: &str, more: Value| {
            let mut params = json!({ "rootSessionId": session, "childSessionId": child, "parentSessionId": session,
                "depth": 1, "title": "Count the tides" });
            params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            send(&json!({ "jsonrpc": "2.0", "method": "opencode/session/child_update", "params": params }));
        };
        told(&self.session, json!({ "type": "status", "status": "created" }));
        told(&self.session, json!({ "type": "status", "status": "running" }));
        let receipt = format!("The subagent is working in the background (sessionID: {child}).");
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "launch", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": receipt } }],
            "rawOutput": { "metadata": { "sessionID": child, "status": "running" } } }));
        self.says("It is being counted.");
        answer(id, json!({ "stopReason": "end_turn" }));
        let session = self.session.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            let of = json!({ "opencode/child-session": { "id": child, "depth": 1, "title": "Count the tides" } });
            told(
                &session,
                json!({ "type": "update", "update": { "sessionUpdate": "tool_call_update",
                    "toolCallId": format!("{child}:read"), "title": "Count the tides: read", "kind": "read",
                    "status": "in_progress", "rawInput": { "path": "tides.csv" }, "_meta": of } }),
            );
            told(
                &session,
                json!({ "type": "update", "update": { "sessionUpdate": "agent_message_chunk", "messageId": "m",
                    "content": { "type": "text", "text": "Three tides." }, "_meta": of } }),
            );
            told(&session, json!({ "type": "status", "status": "completed" }));
        });
    }

    pub(super) fn delegate_as_qwen(&self, id: &Value) {
        let session = self.session.clone();
        let tell = move |update: Value| {
            let params = json!({ "sessionId": session, "update": update });
            send(&json!({ "jsonrpc": "2.0", "method": "session/update", "params": params }));
        };
        let start = |call: &str, name: &str| {
            let mut of = json!({ "toolName": "agent", "provenance": "builtin", "phase": "preparing" });
            tell(json!({ "sessionUpdate": "tool_call", "toolCallId": call, "status": "pending", "title": "Agent",
                "kind": "other", "rawInput": {}, "_meta": of }));
            of.as_object_mut().unwrap().remove("phase");
            let given = json!({ "description": name, "prompt": "Count its lines.", "subagent_type": "Explore" });
            tell(json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "status": "pending",
                "title": format!("Agent: {name}"), "kind": "other", "rawInput": given, "_meta": of }));
        };
        let end = |call: &str, status: &str, text: &str| {
            tell(json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": text } }],
                "rawOutput": { "type": "task_execution", "status": status }, "_meta": { "toolName": "agent" } }));
        };
        fn works(tell: &impl Fn(Value), call: &str, text: &str) {
            let of = json!({ "parentToolCallId": call, "subagentType": "Explore", "provenance": "subagent" });
            tell(json!({ "sessionUpdate": "tool_call", "toolCallId": format!("{call}-read"), "status": "pending",
                "title": "ReadFile: tides.csv", "kind": "read", "rawInput": { "file_path": "tides.csv" }, "_meta": of }));
            tell(json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "status": "in_progress",
                "content": [{ "type": "content", "content": { "type": "text", "text": "ReadFile" } }],
                "_meta": { "subagentProgress": true, "provenance": "subagent" } }));
            tell(
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text }, "_meta": of }),
            );
        }

        start("waited", "Count the tides");
        works(&tell, "waited", "Three tides.");
        end("waited", "completed", "Three tides.");
        start("left", "Count the ebbs");
        end("left", "background", "Launched in the background.");
        self.says("One is still being counted.");
        answer(id, json!({ "stopReason": "end_turn" }));
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            works(&tell, "left", "Four ebbs.");
            for source in ["background_task_completed", "background_notification"] {
                let task = json!({ "taskId": "t1", "kind": "agent", "status": "completed", "toolUseId": "left" });
                let text = "Background agent \"Count the ebbs\" completed.";
                tell(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text },
                    "_meta": { "source": source, "backgroundTask": task } }));
            }
        });
    }

    pub(super) fn delegate_as_kimi(&self, id: &Value) {
        let home = std::path::PathBuf::from(std::env::var_os("KIMI_CODE_HOME").expect("a home of its own"));
        let agents = home.join("sessions").join("wd_storefront").join(&self.session).join("agents");
        let write = move |agent: &str, mut record: Value| {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
            record["time"] = json!(now.as_millis() as u64);
            std::fs::create_dir_all(agents.join(agent)).unwrap();
            let log = agents.join(agent).join("wire.jsonl");
            let mut log = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
            writeln!(log, "{record}").unwrap();
        };
        let start = |call: &str, agent: &str, name: &str, background: bool| {
            let given = json!({ "description": name, "prompt": "Count its lines.", "subagent_type": "Explore",
                "run_in_background": background });
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": format!("1:{call}"), "title": "Agent",
                "kind": "other", "status": "pending", "content": [] }));
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": format!("1:{call}"),
                "title": format!("Launching Explore agent: {name}"), "kind": "other", "status": "in_progress",
                "rawInput": given }));
            write(
                "main",
                json!({ "type": "subagent.spawned", "subagentId": agent, "subagentName": "Explore",
                "parentToolCallId": call, "description": name, "runInBackground": background }),
            );
            write(agent, json!({ "type": "turn.prompt", "input": [{ "type": "text", "text": "Count its lines." }] }));
            let read = json!({ "type": "tool.call", "toolCallId": "read", "name": "Read",
                "args": { "file_path": std::path::Path::new(&self.place).join("tides.csv") } });
            write(agent, json!({ "type": "context.append_loop_event", "event": read }));
        };
        let end = |call: &str, text: &str| {
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": format!("1:{call}"),
                "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": text } }] }));
        };

        write("main", json!({ "type": "turn.prompt", "input": [{ "type": "text", "text": "Count" }] }));
        start("call_1", "agent-0", "Count the tides", false);
        write(
            "main",
            json!({ "type": "subagent.completed", "subagentId": "agent-0", "resultSummary": "Three tides." }),
        );
        end("call_1", "agent_id: agent-0\nstatus: completed\n\n[summary]\nThree tides.");
        start("call_2", "agent-1", "Count the ebbs", true);
        end("call_2", "agent_id: agent-1\nstatus: running");
        self.says("One is still being counted.");
        answer(id, json!({ "stopReason": "end_turn" }));
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(900));
            write(
                "main",
                json!({ "type": "subagent.completed", "subagentId": "agent-1", "resultSummary": "Four ebbs." }),
            );
        });
    }

    pub(super) fn delegate_as_grok(&self, id: &Value) {
        let tool = |name: &str, kind: &str| json!({ "x.ai/tool": { "name": name, "kind": kind } });
        let notify = |session: &str, update: Value| {
            let params = json!({ "sessionId": session, "update": update });
            send(&json!({ "jsonrpc": "2.0", "method": "_x.ai/session_notification", "params": params }));
        };
        let finished = |child: &str, output: &str| {
            json!({ "sessionUpdate": "subagent_finished", "subagent_id": child, "child_session_id": child,
                "status": "completed", "output": output })
        };
        let start = |call: &str, name: &str, background: bool| {
            let input = json!({ "description": name, "prompt": "Count its lines.", "background": background });
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": call, "title": "spawn_subagent",
                "rawInput": input, "_meta": tool("spawn_subagent", "task") }));
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "kind": "other",
                "title": name, "_meta": tool("spawn_subagent", "task"),
                "rawInput": { "variant": "Task", "description": name, "prompt": "Count its lines.",
                    "run_in_background": background } }));
        };
        let reads = |child: &str, name: &str, file: &str| {
            notify(
                &self.session,
                json!({ "sessionUpdate": "subagent_spawned", "subagent_id": child, "child_session_id": child,
                    "subagent_type": "general-purpose", "description": name }),
            );
            let (call, path) = (format!("{child}-read"), std::path::Path::new(&self.place).join(file));
            self.update_for(
                child,
                json!({ "sessionUpdate": "tool_call", "toolCallId": call, "title": "read_file",
                    "rawInput": { "target_file": path }, "_meta": tool("read_file", "read") }),
            );
            self.update_for(
                child,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "kind": "read",
                    "title": format!("Read `{}`", path.display()), "_meta": tool("read_file", "read") }),
            );
        };

        start("call-waited", "Count lines in b.txt", false);
        reads("child-waited", "Count lines in b.txt", "b.txt");
        notify(&self.session, finished("child-waited", "LINES: 3"));
        let notes = "LINES: 3\n\n<subagent_meta>id=child-waited, tool_calls=1</subagent_meta>";
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call-waited", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": notes } }],
            "rawOutput": { "type": "SubagentCompleted", "output": "LINES: 3", "subagent_id": "child-waited" } }));

        start("call-left", "Count lines in a.txt", true);
        let receipt = "Subagent started in background.\nsubagent_id: child-left\ndescription: Count lines in a.txt";
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call-left", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": receipt } }],
            "rawOutput": { "type": "Text", "text": receipt } }));
        reads("child-left", "Count lines in a.txt", "a.txt");
        self.says("Counting the other one.");
        answer(id, json!({ "stopReason": "end_turn" }));

        let (session, ended) = (self.session.clone(), finished("child-left", "LINES: 2"));
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            let params = json!({ "sessionId": session, "update": ended });
            send(&json!({ "jsonrpc": "2.0", "method": "_x.ai/session_notification", "params": params }));
        });
    }
}
