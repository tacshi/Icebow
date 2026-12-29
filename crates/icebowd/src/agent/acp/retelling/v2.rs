//! What an ACP v2 agent tells of its tool calls, told again the way ACP v1 does, which is how the
//! rest of Icebow reads them. In v1 a call is announced (`tool_call`) before it is updated, what its
//! command prints comes with the call (`_meta.terminal_*`), and a changed file comes as the lines it
//! had and has. In v2 the first update of a call announces it, what it shows may come a part at a time,
//! a command prints to a terminal the call only names, and a changed file comes as a patch.

use std::collections::HashMap;

use icebow_proto::Bytes;
use serde_json::{Map, Value, json};

/// How much a terminal printed is kept for a call that may yet turn out to run in it.
const KEPT: usize = 256 * 1024;

/// The tool calls of an agent's sessions.
#[derive(Default)]
pub(super) struct Calls {
    /// By the session of the subagent they are made in, or none for the agent's own: an id is a call's
    /// own only there.
    sessions: HashMap<Option<String>, SessionCalls>,
}

#[derive(Default)]
struct SessionCalls {
    /// Each call told of, by its id.
    calls: HashMap<String, Call>,
    terminals: HashMap<String, Terminal>,
}

#[derive(Default)]
struct Call {
    ended: bool,
    /// What it shows so far, to which more may be added a part at a time.
    content: Vec<Value>,
}

#[derive(Default)]
struct Terminal {
    /// The call whose command runs in it, which may be told of only after it.
    call: Option<String>,
    cwd: Option<String>,
    /// How many bytes of what it printed were heard.
    printed: usize,
    /// Those of them that were not told yet.
    untold: Vec<u8>,
    /// How its command ended, until that is told.
    exit: Option<Value>,
}

impl Calls {
    /// What to hear in place of `update` in the session of the subagent `of`, or in the agent's own, or
    /// none when it is heard as it is.
    pub(super) fn hear(&mut self, of: Option<&str>, update: &Value) -> Option<Vec<Value>> {
        match update["sessionUpdate"].as_str()? {
            "tool_call_update" => Some(vec![self.of(of).called(update)?]),
            "tool_call_content_chunk" => Some(self.of(of).added(update).into_iter().collect()),
            // Heard as it is too: a command left in the background is known by its terminal.
            "terminal_update" | "terminal_output_chunk" => {
                let printed = self.of(of).printed(update)?;
                Some(vec![update.clone(), printed])
            }
            _ => None,
        }
    }

    fn of(&mut self, session: Option<&str>) -> &mut SessionCalls {
        self.sessions.entry(session.map(str::to_owned)).or_default()
    }
}

impl SessionCalls {
    fn called(&mut self, update: &Value) -> Option<Value> {
        let id = update["toolCallId"].as_str()?;
        let mut told = update.as_object()?.clone();
        // It takes back what was said before, which v1 has no way to do.
        told.retain(|_, value| !value.is_null());
        if !self.calls.contains_key(id) {
            told.insert("sessionUpdate".to_owned(), json!("tool_call"));
        }
        match update["status"].as_str() {
            Some("cancelled") => drop(told.insert("status".to_owned(), json!("failed"))),
            Some("paused") => drop(told.insert("status".to_owned(), json!("in_progress"))),
            _ => {}
        }
        let call = self.calls.entry(id.to_owned()).or_default();
        if let Some(status) = told.get("status").and_then(Value::as_str) {
            call.ended = matches!(status, "completed" | "failed");
        }
        if let Some(content) = told.get_mut("content").and_then(Value::as_array_mut) {
            call.content.clone_from(content);
            *content = std::mem::take(content).into_iter().flat_map(changed_lines).collect();
        }
        if call.ended {
            call.content.clear();
        }
        if let Some(ran) = self.runs_in(id, &update["content"])
            && let Some(meta) = told.entry("_meta").or_insert_with(|| json!({})).as_object_mut()
        {
            meta.extend(ran);
        }
        Some(Value::Object(told))
    }

    /// The call that a part of what it shows is added to, with all it shows.
    fn added(&mut self, chunk: &Value) -> Option<Value> {
        let id = chunk["toolCallId"].as_str()?;
        let call = self.calls.get(id).filter(|call| !call.ended)?;
        let content: Vec<&Value> = call.content.iter().chain([&chunk["content"]]).collect();
        let update = json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "content": content });
        self.called(&update)
    }

    /// The terminal the command of `call` runs in, with what it printed by now, the first time it is
    /// known to: the one its `content` names, or one that goes by the call's own id.
    fn runs_in(&mut self, call: &str, content: &Value) -> Option<Map<String, Value>> {
        let mut parts = content.as_array().into_iter().flatten().filter(|part| part["type"] == "terminal");
        let terminal = match parts.find_map(|part| part["terminalId"].as_str()) {
            Some(named) => self.terminals.entry(named.to_owned()).or_default(),
            None => self.terminals.get_mut(call)?,
        };
        if terminal.call.is_some() {
            return None;
        }
        Some(terminal.tell(call))
    }

    fn printed(&mut self, update: &Value) -> Option<Value> {
        let id = update["terminalId"].as_str()?;
        let terminal = self.terminals.entry(id.to_owned()).or_default();
        let runs = terminal.call.clone();
        let call = self.calls.get(runs.as_deref().unwrap_or(id));
        // What a command still does once its call ended, in the background, is a task's.
        if call.is_some_and(|call| call.ended) {
            return None;
        }
        terminal.hear(update);
        // Nothing is told of a call before it is announced.
        call?;
        let call = runs.as_deref().unwrap_or(id);
        let meta = terminal.tell(call);
        (!meta.is_empty()).then(|| json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "_meta": meta }))
    }
}

impl Terminal {
    fn hear(&mut self, update: &Value) {
        if let Some(cwd) = update["cwd"].as_str() {
            self.cwd = Some(cwd.to_owned());
        }
        let bytes = |said: &Value| said.as_str().and_then(Bytes::from_base64).map(|Bytes(bytes)| bytes);
        let fresh = if update["sessionUpdate"] == "terminal_output_chunk" {
            bytes(&update["data"])
        } else {
            // All it printed so far, of which some may have been heard as it came.
            bytes(&update["output"]["data"]).and_then(|all| all.get(self.printed..).map(<[u8]>::to_vec))
        };
        if let Some(fresh) = fresh {
            self.printed += fresh.len();
            self.untold.extend(fresh);
            if self.call.is_none() {
                self.untold.drain(..self.untold.len().saturating_sub(KEPT));
            }
        }
        if update["exitStatus"].is_object() {
            self.exit = Some(update["exitStatus"].clone());
        }
    }

    /// What there is to tell of it with `call`, whose command runs in it: that it does, the first time,
    /// what it printed since, and how the command ended.
    fn tell(&mut self, call: &str) -> Map<String, Value> {
        let mut meta = Map::new();
        if self.call.is_none() {
            self.call = Some(call.to_owned());
            meta.insert("terminal_info".to_owned(), json!({ "terminal_id": call, "cwd": self.cwd }));
        }
        // A letter may come in two parts, of which the first waits for the other.
        let whole = match std::str::from_utf8(&self.untold) {
            Err(cut) if cut.error_len().is_none() && self.exit.is_none() => cut.valid_up_to(),
            _ => self.untold.len(),
        };
        let fresh: Vec<u8> = self.untold.drain(..whole).collect();
        if !fresh.is_empty() {
            let text = String::from_utf8_lossy(&fresh).replace("\r\n", "\n");
            meta.insert("terminal_output_delta".to_owned(), json!({ "terminal_id": call, "data": text }));
        }
        if let Some(exit) = self.exit.take() {
            let exit = json!({ "terminal_id": call, "exit_code": exit["exitCode"], "signal": exit["signal"] });
            meta.insert("terminal_exit".to_owned(), exit);
        }
        meta
    }
}

/// A part of what a call shows, with each place a patch changes as a diff of its own.
fn changed_lines(part: Value) -> Vec<Value> {
    let Some(changes) = part["changes"].as_array().filter(|_| part["type"] == "diff") else { return vec![part] };
    let patch = part["patch"]["text"].as_str().filter(|_| part["patch"]["format"] == "git_patch").unwrap_or_default();
    let files = patched(patch);
    let mut diffs = Vec::new();
    for (nth, change) in changes.iter().enumerate() {
        let diff = json!({ "type": "diff", "path": change["path"] });
        let before = diffs.len();
        let paths = [&change["path"], &change["oldPath"]].into_iter().filter_map(Value::as_str);
        // By name, since a patch may leave out a file that was only moved or that is no text.
        let named =
            paths.flat_map(|path| files.iter().map(move |file| (file.goes_by(path), file))).max_by_key(|(by, _)| *by);
        let file = match named {
            Some((1.., file)) => Some(file),
            _ => files.get(nth).filter(|_| files.len() == changes.len()),
        };
        for hunk in file.into_iter().flat_map(|file| &file.hunks) {
            let mut diff = diff.clone();
            diff["oldText"] = json!(hunk.old);
            diff["newText"] = json!(hunk.new);
            diffs.push(diff);
        }
        // Moved, or not text: which file it is, and no lines.
        if diffs.len() == before {
            diffs.push(diff);
        }
    }
    diffs
}

/// What a patch changes in one file.
#[derive(Default)]
struct Patched {
    /// Before and after, as its header has them.
    names: Vec<String>,
    hunks: Vec<Hunk>,
}

/// A place that a patch changes: the lines there before and after, with those around them.
#[derive(Default)]
struct Hunk {
    old: String,
    new: String,
}

impl Patched {
    /// How much of `path` is the name of this file in the patch, or nothing when it is of another.
    fn goes_by(&self, path: &str) -> usize {
        let path = path.replace('\\', "/");
        let ends = |name: &str| path.strip_suffix(name).is_some_and(|rest| rest.is_empty() || rest.ends_with('/'));
        let names = self.names.iter().flat_map(|name| {
            let short = name.strip_prefix("a/").or_else(|| name.strip_prefix("b/"));
            [Some(name.as_str()), short].into_iter().flatten()
        });
        names.filter(|name| ends(name)).map(str::len).max().unwrap_or(0)
    }
}

fn patched(patch: &str) -> Vec<Patched> {
    /// How many lines one side of a hunk has, as in `-3,2` or `+3`.
    fn length(range: Option<&str>) -> usize {
        range.map_or(0, |range| range.split_once(',').map_or(1, |(_, lines)| lines.parse().unwrap_or(0)))
    }
    let mut files: Vec<Patched> = Vec::new();
    let (mut old_left, mut new_left) = (0_usize, 0_usize);
    for line in patch.split_inclusive('\n') {
        // Counted, since a line that was taken out may itself look like a header.
        if (old_left, new_left) == (0, 0) {
            let begins = line.starts_with("diff --git ")
                || line.starts_with("--- ") && files.last().is_none_or(|file| !file.hunks.is_empty());
            if begins {
                files.push(Patched::default());
            }
            let Some(file) = files.last_mut() else { continue };
            if let Some(name) = line.strip_prefix("--- ").or_else(|| line.strip_prefix("+++ ")) {
                let name = name.trim_end().trim_matches('"').replace('\\', "/");
                if name != "/dev/null" {
                    file.names.push(name);
                }
            } else if let Some(ranges) = line.strip_prefix("@@ ") {
                let mut ranges = ranges.split(' ');
                old_left = length(ranges.next());
                new_left = length(ranges.next());
                file.hunks.push(Hunk::default());
            }
            continue;
        }
        let Some(hunk) = files.last_mut().and_then(|file| file.hunks.last_mut()) else { continue };
        let text = line.get(1..).unwrap_or_default();
        match line.as_bytes().first() {
            Some(b'-') => {
                hunk.old.push_str(text);
                old_left = old_left.saturating_sub(1);
            }
            Some(b'+') => {
                hunk.new.push_str(text);
                new_left = new_left.saturating_sub(1);
            }
            Some(b'\\') => {}
            _ => {
                hunk.old.push_str(text);
                hunk.new.push_str(text);
                old_left = old_left.saturating_sub(1);
                new_left = new_left.saturating_sub(1);
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ran::Ran, shape};

    fn call(rest: Value) -> Value {
        let mut update = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1" });
        update.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
        update
    }

    fn data(text: &str) -> Value {
        json!(Bytes(text.as_bytes().to_vec()).base64())
    }

    fn heard(calls: &mut Calls, updates: &[Value]) -> Vec<Value> {
        updates.iter().flat_map(|update| calls.hear(None, update).unwrap_or_else(|| vec![update.clone()])).collect()
    }

    /// The card of the last call told of in `updates`, as the timeline shows it.
    fn card(calls: &mut Calls, updates: &[Value]) -> (String, icebow_proto::StepDetail) {
        let mut turn = shape::Turn::default();
        let mut card = None;
        for told in heard(calls, updates) {
            for shown in turn.shown(&told) {
                if let shape::Shown::Step { text, detail: Some(detail), .. } = shown {
                    card = Some((text, detail));
                }
            }
        }
        card.expect("a card")
    }

    #[test]
    fn a_call_is_announced_once_in_each_session_and_takes_nothing_back() {
        let mut calls = Calls::default();
        let named = call(json!({ "title": "Read File", "rawInput": {}, "rawOutput": null }));
        let first = calls.hear(None, &named).unwrap();
        assert_eq!(first[0]["sessionUpdate"], "tool_call");
        assert!(first[0].get("rawOutput").is_none());
        assert_eq!(calls.hear(None, &named).unwrap()[0]["sessionUpdate"], "tool_call_update");
        assert_eq!(calls.hear(Some("child"), &named).unwrap()[0]["sessionUpdate"], "tool_call");
        let cancelled = call(json!({ "status": "cancelled" }));
        assert_eq!(calls.hear(None, &cancelled).unwrap()[0]["status"], "failed");
        assert!(calls.hear(None, &json!({ "sessionUpdate": "agent_message_chunk" })).is_none());
    }

    #[test]
    fn what_a_command_prints_to_its_terminal_is_on_its_card_and_told_once() {
        let mut calls = Calls::default();
        let input = json!({ "command": "cargo test" });
        let terminal = json!([{ "type": "terminal", "terminalId": "term-1" }]);
        let told = [
            json!({ "sessionUpdate": "terminal_update", "terminalId": "term-1", "command": "cargo test" }),
            call(json!({ "title": "cargo test", "kind": "execute", "status": "in_progress", "rawInput": input,
                "content": terminal })),
            json!({ "sessionUpdate": "terminal_output_chunk", "terminalId": "term-1", "data": data("running 3 tests\r\n") }),
            json!({ "sessionUpdate": "terminal_update", "terminalId": "term-1",
                "output": { "data": data("running 3 tests\r\nfailed\r\n") }, "exitStatus": { "exitCode": 101 } }),
            call(json!({ "status": "completed" })),
        ];
        let (_, detail) = card(&mut calls, &told);
        assert_eq!(detail.output.as_deref().map(str::trim_end), Some("running 3 tests\nfailed"));
        assert_eq!((detail.exit_code, detail.status), (Some(101), icebow_proto::StepStatus::Failed));

        let (mut calls, mut ran) = (Calls::default(), Ran::default());
        let printed: String = heard(&mut calls, &told).iter().filter_map(|update| ran.hear(update)).collect();
        assert!(printed.contains("cargo test"), "{printed:?}");
        assert!(printed.contains("running 3 tests\r\nfailed\r\n"), "{printed:?}");
        assert_eq!(printed.matches("running 3 tests").count(), 1);
        assert!(printed.contains("[exit 101]"), "{printed:?}");
    }

    #[test]
    fn a_command_that_goes_on_in_the_background_says_nothing_more_on_its_card() {
        let mut calls = Calls::default();
        // Claude and Codex name a terminal after its call.
        let opened = json!({ "sessionUpdate": "terminal_update", "terminalId": "c1", "cwd": "/tides" });
        assert_eq!(calls.hear(None, &opened), None);
        let began = calls.hear(None, &call(json!({ "title": "npm run dev", "status": "in_progress" }))).unwrap();
        assert_eq!(began[0]["_meta"]["terminal_info"], json!({ "terminal_id": "c1", "cwd": "/tides" }));
        calls.hear(None, &call(json!({ "status": "completed" })));
        let ended = json!({ "sessionUpdate": "terminal_update", "terminalId": "c1",
            "output": { "data": data("[exited with code 1]") }, "exitStatus": {} });
        assert_eq!(calls.hear(None, &ended), None);
    }

    #[test]
    fn what_a_command_prints_is_on_its_card_whichever_is_told_of_first() {
        let call = |rest: Value| call(rest);
        let running = call(json!({ "title": "cargo test", "kind": "execute", "status": "in_progress",
            "rawInput": { "command": "cargo test" } }));
        let in_terminal = |id: &str| {
            let mut call = running.clone();
            call["content"] = json!([{ "type": "terminal", "terminalId": id }]);
            call
        };
        let printed = |id: &str| {
            [
                json!({ "sessionUpdate": "terminal_output_chunk", "terminalId": id, "data": data("two tides") }),
                json!({ "sessionUpdate": "terminal_update", "terminalId": id, "exitStatus": { "exitCode": 3 } }),
            ]
        };
        let done = call(json!({ "status": "completed" }));
        let first = [std::slice::from_ref(&running), &printed("c1"), std::slice::from_ref(&done)].concat();
        let last = [&printed("t1")[..], &[in_terminal("t1")], std::slice::from_ref(&done)].concat();
        let mut at_once = in_terminal("t1");
        at_once["status"] = json!("completed");
        let at_once = [&printed("t1")[..], &[at_once]].concat();
        for told in [first, last, at_once] {
            let (_, detail) = card(&mut Calls::default(), &told);
            assert_eq!(detail.output.as_deref().map(str::trim_end), Some("two tides"), "{told:?}");
            assert_eq!((detail.exit_code, detail.status), (Some(3), icebow_proto::StepStatus::Failed));
        }
    }

    #[test]
    fn a_letter_that_comes_in_two_parts_is_told_whole() {
        let mut calls = Calls::default();
        calls.hear(None, &call(json!({ "title": "tides", "status": "in_progress" })));
        let mut chunk = |bytes: &[u8]| {
            let data = Bytes(bytes.to_vec()).base64();
            let update = json!({ "sessionUpdate": "terminal_output_chunk", "terminalId": "c1", "data": data });
            let told = calls.hear(None, &update).unwrap_or_default();
            told.last().map(|told| told["_meta"]["terminal_output_delta"]["data"].clone()).unwrap_or_default()
        };
        assert_eq!(chunk(b"mar\xc3"), "mar");
        assert_eq!(chunk(b"\xa9e"), "\u{e9}e");
    }

    #[test]
    fn what_a_call_shows_may_come_a_part_at_a_time() {
        let mut calls = Calls::default();
        let text = |text: &str| json!({ "type": "content", "content": { "type": "text", "text": text } });
        let chunk =
            |part: Value| json!({ "sessionUpdate": "tool_call_content_chunk", "toolCallId": "c1", "content": part });
        assert_eq!(calls.hear(None, &chunk(text("Lost."))), Some(Vec::new()), "of no call told of");
        let began = call(json!({ "title": "Look up tides", "kind": "other", "status": "in_progress",
            "content": [text("Low at six.")] }));
        let told = [began, chunk(text("High at noon.")), call(json!({ "status": "completed" })), chunk(text("Late."))];
        let (_, detail) = card(&mut calls, &told);
        assert_eq!(detail.output.as_deref(), Some("Low at six.\nHigh at noon."));
    }

    #[test]
    fn a_patch_is_the_lines_each_file_had_and_has() {
        let patch = "diff --git a/tides.rs b/tides.rs\n--- a/tides.rs\n+++ b/tides.rs\n@@ -1,2 +1,3 @@\n fn tide() {\n--- low\n+high\n+higher\n@@ -9 +10 @@ fn moon\n-new\n+full\n\\ No newline at end of file\n";
        let edited = call(json!({ "title": "Edit tides.rs", "kind": "edit", "status": "completed", "content": [
            { "type": "diff", "changes": [{ "operation": "modify", "path": "/w/tides.rs" }],
              "patch": { "format": "git_patch", "text": patch } }
        ] }));
        let content = Calls::default().hear(None, &edited).unwrap()[0]["content"].clone();
        assert_eq!(content[0]["oldText"], "fn tide() {\n-- low\n");
        assert_eq!(content[0]["newText"], "fn tide() {\nhigh\nhigher\n");
        assert_eq!((&content[1]["oldText"], &content[1]["newText"]), (&json!("new\n"), &json!("full\n")));

        let (text, detail) = card(&mut Calls::default(), &[edited]);
        assert!(text.contains("+3") && text.contains('2'), "{text}");
        assert_eq!(detail.file.map(|file| file.path).as_deref(), Some("/w/tides.rs"));

        // The first was only moved, which this patch does not say, and the last has no header but its name.
        let patch = "--- a/src/low.rs\n+++ b/src/low.rs\n@@ -1 +1 @@\n-low\n+lower\n--- /dev/null\n+++ b/low.rs\n@@ -0,0 +1 @@\n+new\n";
        let some = call(json!({ "content": [{ "type": "diff", "patch": { "format": "git_patch", "text": patch },
            "changes": [{ "path": "C:\\w\\moon.png" }, { "path": "C:\\w\\low.rs" }, { "path": "C:\\w\\src\\low.rs" }] }] }));
        let content = Calls::default().hear(None, &some).unwrap()[0]["content"].clone();
        let lines = |nth: usize| (content[nth]["oldText"].as_str(), content[nth]["newText"].as_str());
        assert_eq!(lines(0), (None, None));
        assert_eq!(lines(1), (Some(""), Some("new\n")));
        assert_eq!(lines(2), (Some("low\n"), Some("lower\n")));

        let moved = call(json!({ "content": [{ "type": "diff",
            "changes": [{ "operation": "move", "oldPath": "/w/a.png", "path": "/w/b.png" }] }] }));
        let content = Calls::default().hear(None, &moved).unwrap()[0]["content"].clone();
        assert_eq!(content, json!([{ "type": "diff", "path": "/w/b.png" }]));
    }
}
