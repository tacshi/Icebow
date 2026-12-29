//! Lightweight incremental tailer for Antigravity (`agy`) session transcripts
//! (`<app_data_dir>/brain/<session_id>/.system_generated/logs/transcript.jsonl`).
//!
//! `agy acp` completes `invoke_subagent` tool calls immediately upon launch (often omitting
//! `rawOutput`) and does not emit ACP `async_task_*` notifications when subagents finish via
//! reactive wake-up. Watching only newly appended lines of the session's `transcript.jsonl`
//! while non-swarm async subagents are running lets Icebow correlate `conversationId`s and mark
//! each subagent `Done` (with its response text) the moment it finishes. What a subagent does until
//! then is in a transcript of its own, kept beside that of the session.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};

use super::journal::{self, Tail};
use crate::agent::shape::Glimpse;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TranscriptEvent {
    /// A `invoke_subagent` tool call produced a child `conversationId`.
    Spawned { agent_id: String, role: Option<String> },
    /// A child subagent at work made a call, which reads as `doing`.
    Doing { agent_id: String, doing: String },
    /// A child subagent went idle or sent a completion message back to the parent.
    Completed { agent_id: String, role: Option<String>, result: Option<String> },
}

/// The update that says the subagent `agent_id` is at `doing`.
pub(super) fn progress(agent_id: &str, doing: &str) -> Value {
    json!({ "sessionUpdate": "async_task_progress", "asyncTaskId": agent_id, "description": doing })
}

/// A subagent at work, followed in its own transcript.
struct Child {
    agent_id: String,
    tail: Tail,
    work: Glimpse,
    calls: usize,
}

pub(super) struct AgyTranscript {
    tail: Tail,
    /// Maps expected tool-result `step_index` -> delegated `Role` from `PLANNER_RESPONSE.tool_calls`.
    pending_spawns: HashMap<u64, String>,
    /// FIFO fallback of recent `invoke_subagent` roles in case `step_index` numbering ever shifts.
    pending_roles_fifo: VecDeque<String>,
    /// Known `conversationId` -> `Role` observed during this watcher's lifetime.
    conv_to_role: HashMap<String, String>,
    children: Vec<Child>,
    /// Where the transcripts of the session and its subagents are kept, each by its id.
    brain: PathBuf,
    /// Where the session works, which paths are told from.
    folder: PathBuf,
}

impl Child {
    fn poll(&mut self, folder: &Path, events: &mut Vec<TranscriptEvent>) {
        for line in self.tail.lines() {
            let Ok(entry) = serde_json::from_str::<Value>(&line) else { continue };
            for call in entry["tool_calls"].as_array().into_iter().flatten() {
                // What it sends is its answer, which the session it works for hears.
                let Some(name) = call["name"].as_str().filter(|name| *name != "send_message") else { continue };
                self.calls += 1;
                let made = json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": self.calls.to_string(),
                    "name": name,
                    "title": name,
                    "status": "in_progress",
                    "rawInput": given(&call["args"], folder),
                });
                if let Some(doing) = self.work.doing(&made) {
                    events.push(TranscriptEvent::Doing { agent_id: self.agent_id.clone(), doing });
                }
            }
        }
    }
}

/// The input of a call as the agent gave it, with paths as they are from `folder`: a transcript keeps
/// each argument as JSON of its own.
fn given(args: &Value, folder: &Path) -> Map<String, Value> {
    let read = |arg: &Value| {
        let arg = arg.as_str().and_then(|arg| serde_json::from_str(arg).ok()).unwrap_or_else(|| arg.clone());
        journal::from_folder(&arg, folder)
    };
    args.as_object().into_iter().flatten().map(|(key, arg)| (key.clone(), read(arg))).collect()
}

impl AgyTranscript {
    /// Resolves the Antigravity `transcript.jsonl` path for `session_id` from the launched `agy`
    /// command flags and user home directory, positioning the cursor at EOF if the file exists.
    pub(super) fn for_session(command: &[String], session_id: &str, folder: &Path) -> Option<Self> {
        let brain = brain_of(command, crate::projects::home_dir().as_deref())?;
        let path = transcript_in(&brain, session_id)?;
        Some(Self { brain, folder: folder.to_owned(), ..Self::at_path(path, true) })
    }

    pub(super) fn at_path(path: PathBuf, start_at_eof: bool) -> Self {
        let mut tail = Tail::new(path);
        if start_at_eof {
            tail.skip_to_end();
        }
        Self {
            tail,
            pending_spawns: HashMap::new(),
            pending_roles_fifo: VecDeque::new(),
            conv_to_role: HashMap::new(),
            children: Vec::new(),
            brain: PathBuf::new(),
            folder: PathBuf::new(),
        }
    }

    /// Advances the tail cursor to the current end of `transcript.jsonl` before a fresh turn with
    /// no carried subagents, preventing historical turns from being re-read or mis-correlated.
    pub(super) fn seek_to_eof(&mut self) {
        self.tail.skip_to_end();
        self.pending_spawns.clear();
        self.pending_roles_fifo.clear();
        self.children.clear();
    }

    /// Reads any newly appended complete JSONL lines and returns subagent lifecycle events in order,
    /// with what each subagent did before the last of them.
    pub(super) fn poll(&mut self) -> Vec<TranscriptEvent> {
        let mut told = Vec::new();
        for line in self.tail.lines() {
            self.parse_line(&line, &mut told);
        }
        let (mut events, ended): (Vec<_>, Vec<_>) =
            told.into_iter().partition(|event| matches!(event, TranscriptEvent::Spawned { .. }));
        for event in &events {
            if let TranscriptEvent::Spawned { agent_id, .. } = event
                && let Some(path) = transcript_in(&self.brain, agent_id)
            {
                let (tail, work) = (Tail::new(path), Glimpse::default());
                self.children.push(Child { agent_id: agent_id.clone(), tail, work, calls: 0 });
            }
        }
        for child in &mut self.children {
            child.poll(&self.folder, &mut events);
        }
        self.children.retain(|child| {
            !ended.iter().any(
                |event| matches!(event, TranscriptEvent::Completed { agent_id, .. } if *agent_id == child.agent_id),
            )
        });
        events.extend(ended);
        events
    }

    fn parse_line(&mut self, line: &str, events: &mut Vec<TranscriptEvent>) {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let step_type = entry["type"].as_str().unwrap_or_default();
        let step_index = entry["step_index"].as_u64();

        match step_type {
            "PLANNER_RESPONSE" => {
                let Some(calls) = entry["tool_calls"].as_array() else {
                    return;
                };
                for (i, tc) in calls.iter().enumerate() {
                    if tc["name"].as_str() != Some("invoke_subagent") {
                        continue;
                    }
                    let role = extract_tool_call_role(&tc["args"]).unwrap_or_default();
                    if let Some(base) = step_index {
                        self.pending_spawns.insert(base + 1 + i as u64, role.clone());
                    }
                    if !role.is_empty() {
                        self.pending_roles_fifo.push_back(role);
                    }
                }
            }
            "GENERIC" => {
                let Some(content) = entry["content"].as_str() else {
                    return;
                };
                if let Some(agent_id) = crate::agent::shape::subagent::parse_spawn_receipt(content) {
                    let role = step_index
                        .and_then(|idx| self.pending_spawns.remove(&idx))
                        .filter(|r| !r.is_empty())
                        .or_else(|| self.pending_roles_fifo.pop_front());
                    if let Some(r) = role.as_ref() {
                        // Keep FIFO aligned when exact step_index matched.
                        if self.pending_roles_fifo.front().is_some_and(|front| front == r) {
                            self.pending_roles_fifo.pop_front();
                        }
                        self.conv_to_role.insert(agent_id.clone(), r.clone());
                    }
                    events.push(TranscriptEvent::Spawned { agent_id, role });
                }
            }
            "SYSTEM_MESSAGE" => {
                let Some(content) = entry["content"].as_str() else {
                    return;
                };
                for (agent_id, result) in parse_system_message_completions(content, &self.conv_to_role) {
                    let role = self.conv_to_role.get(&agent_id).cloned();
                    events.push(TranscriptEvent::Completed { agent_id, role, result });
                }
            }
            _ => {}
        }
    }
}

fn flag_value<'a>(command: &'a [String], names: &[&str]) -> Option<&'a str> {
    let mut iter = command.iter();
    while let Some(arg) = iter.next() {
        for &name in names {
            if arg == name {
                return iter.next().map(String::as_str).map(str::trim).filter(|s| !s.is_empty());
            }
            if let Some(rest) = arg.strip_prefix(name).and_then(|r| r.strip_prefix('=')) {
                let val = rest.trim();
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn resolve_dir(base: &Path, raw: &str, home: Option<&Path>) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = home
    {
        return home.join(rest);
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() { path } else { base.join(path) }
}

/// The transcript of the session `id` among those kept in `brain`.
fn transcript_in(brain: &Path, id: &str) -> Option<PathBuf> {
    Some(journal::folder_of(brain, id)?.join(".system_generated").join("logs").join("transcript.jsonl"))
}

/// Where the agent run as `command` keeps the transcripts of its sessions.
fn brain_of(command: &[String], home: Option<&Path>) -> Option<PathBuf> {
    let gemini_flag = flag_value(command, &["--gemini-dir", "--gemini_dir"]);
    let app_data_flag = flag_value(command, &["--app-data-dir", "--app_data_dir"]);
    let gemini_dir = match gemini_flag {
        Some(raw) => match home {
            Some(h) => resolve_dir(h, raw, Some(h)),
            None => PathBuf::from(raw),
        },
        None => home?.join(".gemini"),
    };
    let app_data_dir = match app_data_flag {
        Some(raw) => resolve_dir(&gemini_dir, raw, home),
        None => gemini_dir.join("antigravity-cli"),
    };
    Some(app_data_dir.join("brain"))
}

fn unquote_arg(value: &Value) -> Option<String> {
    let raw = value.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with('"')
        && raw.ends_with('"')
        && let Ok(parsed) = serde_json::from_str::<String>(raw)
    {
        let trimmed = parsed.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    Some(raw.to_owned())
}

fn extract_tool_call_role(args: &Value) -> Option<String> {
    for key in ["Role", "role", "Description", "description", "Name", "name"] {
        if let Some(val) = unquote_arg(&args[key]) {
            return Some(val);
        }
    }
    for key in ["TypeName", "type_name", "subagent_type"] {
        if let Some(val) = unquote_arg(&args[key])
            && !val.eq_ignore_ascii_case("self")
        {
            return Some(val);
        }
    }
    for key in ["Prompt", "prompt", "Message", "message"] {
        if let Some(val) = unquote_arg(&args[key])
            && let Some(first) = val.lines().map(str::trim).find(|l| !l.is_empty())
        {
            return Some(first.to_owned());
        }
    }
    None
}

struct ParsedMessage<'a> {
    sender: &'a str,
    content: &'a str,
}

/// Splits a `<SYSTEM_MESSAGE>` step body into individual `[Message] ...` envelopes.
fn parse_message_envelopes(raw: &str) -> Vec<ParsedMessage<'_>> {
    let body = match raw.find("<SYSTEM_MESSAGE>") {
        Some(start) => {
            let after = &raw[start + "<SYSTEM_MESSAGE>".len()..];
            after.rfind("</SYSTEM_MESSAGE>").map_or(after, |end| &after[..end])
        }
        None => raw,
    };

    let mut starts = Vec::new();
    let bytes = body.as_bytes();
    let mut pos = 0;
    while pos < body.len() {
        let line_start = pos;
        let line_end = body[pos..].find('\n').map_or(body.len(), |n| pos + n);
        if body[line_start..line_end].starts_with("[Message] ") {
            starts.push(line_start);
        }
        pos = if line_end < bytes.len() { line_end + 1 } else { body.len() };
    }

    let mut out = Vec::with_capacity(starts.len());
    for (idx, &start) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).copied().unwrap_or(body.len());
        let block = body[start..end].trim();
        let Some(rest) = block.strip_prefix("[Message] ") else {
            continue;
        };
        let Some(sender_pos) = rest.find("sender=") else {
            continue;
        };
        let after_sender = &rest[sender_pos + "sender=".len()..];
        let sender = after_sender.split_whitespace().next().unwrap_or_default();
        let Some(content_pos) = after_sender.find("content=") else {
            continue;
        };
        let content = after_sender[content_pos + "content=".len()..].trim();
        if !sender.is_empty() {
            out.push(ParsedMessage { sender, content });
        }
    }
    out
}

fn parse_idle_notice(content: &str) -> Option<(String, Option<String>)> {
    let rest = content.trim().strip_prefix("Subagent ")?;
    let mut parts = rest.splitn(2, char::is_whitespace);
    let agent_id = parts.next()?.trim();
    let tail = parts.next()?.trim_start();
    if agent_id.is_empty() || agent_id.contains('/') {
        return None;
    }
    if let Some(after_idle) = tail.strip_prefix("has gone idle.") {
        let after_idle = after_idle.trim_start();
        let result = after_idle
            .strip_prefix("This was the subagent's most recent response:")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        return Some((agent_id.to_owned(), result));
    }
    if tail.starts_with("went idle") {
        return Some((agent_id.to_owned(), None));
    }
    None
}

fn looks_like_subagent_sender(sender: &str, known: &HashMap<String, String>) -> bool {
    if sender.eq_ignore_ascii_case("system") || sender.contains('/') {
        return false;
    }
    if known.contains_key(sender) {
        return true;
    }
    // UUID-shaped subagent conversationId when `invoke_subagent` already supplied it via ACP.
    sender.len() >= 16 && sender.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn parse_system_message_completions(raw: &str, known: &HashMap<String, String>) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for msg in parse_message_envelopes(raw) {
        if let Some((agent_id, result)) = parse_idle_notice(msg.content) {
            out.push((agent_id, result));
        } else if looks_like_subagent_sender(msg.sender, known) {
            let body = (!msg.content.is_empty()).then(|| msg.content.to_owned());
            out.push((msg.sender.to_owned(), body));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::{
        fs::File,
        io::Write,
        sync::atomic::{AtomicU64, Ordering},
    };

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let dir = std::env::temp_dir().join(format!(
                "icebow-agy-transcript-{}-{}-{}",
                label,
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolves_default_and_custom_flag_transcript_paths() {
        let home = PathBuf::from("/Users/ada");
        let path = |command: &[String], id: &str| transcript_in(&brain_of(command, Some(&home))?, id);
        let default_cmd = vec!["agy".into(), "acp".into()];
        assert_eq!(
            path(&default_cmd, "conv-123"),
            Some(PathBuf::from(
                "/Users/ada/.gemini/antigravity-cli/brain/conv-123/.system_generated/logs/transcript.jsonl"
            ))
        );

        let custom_cmd = vec![
            "agy".into(),
            "acp".into(),
            "--gemini-dir".into(),
            "/opt/gemini".into(),
            "--app_data_dir=custom-cli".into(),
        ];
        assert_eq!(
            path(&custom_cmd, "conv-123"),
            Some(PathBuf::from("/opt/gemini/custom-cli/brain/conv-123/.system_generated/logs/transcript.jsonl"))
        );

        assert_eq!(path(&default_cmd, "../escape"), None);
    }

    #[test]
    fn tails_parallel_spawns_idle_notices_and_direct_messages_incrementally() {
        let dir = TempDir::new("tail");
        let path = dir.path().join("transcript.jsonl");
        let mut watch = AgyTranscript::at_path(path.clone(), false);
        assert!(watch.poll().is_empty());

        let mut file = File::create(&path).unwrap();
        writeln!(
            file,
            r#"{{"step_index":10,"type":"PLANNER_RESPONSE","tool_calls":[{{"name":"update_steps","args":{{}}}},{{"name":"invoke_subagent","args":{{"Role":"\"Integration Test Pruner\"","Prompt":"\"Prune bucket 1\""}}}},{{"name":"invoke_subagent","args":{{"Role":"\"Protocol & Relay Test Pruner\"","Prompt":"\"Prune bucket 2\""}}}}]}}"#
        )
        .unwrap();
        writeln!(
            file,
            r#"{{"step_index":12,"type":"GENERIC","content":"Created At: 2026-12-16T13:06:13+08:00\nCreated the following subagent:\n{{\n  \"conversationId\": \"11111111-2222-3333-4444-555555555555\"\n}}\nThe subagent will send you a message."}}"#
        )
        .unwrap();
        writeln!(
            file,
            r#"{{"step_index":13,"type":"GENERIC","content":"Created the following subagent:\n{{\"conversationId\":\"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\"}}"}}"#
        )
        .unwrap();
        file.flush().unwrap();

        let spawned = watch.poll();
        assert_eq!(
            spawned,
            vec![
                TranscriptEvent::Spawned {
                    agent_id: "11111111-2222-3333-4444-555555555555".into(),
                    role: Some("Integration Test Pruner".into()),
                },
                TranscriptEvent::Spawned {
                    agent_id: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
                    role: Some("Protocol & Relay Test Pruner".into()),
                },
            ]
        );
        assert!(watch.poll().is_empty(), "second poll with no new bytes emits nothing");

        // Batched SYSTEM_MESSAGE with both a gone-idle notice, a direct subagent message, and an
        // unrelated background task notification (which must be ignored).
        writeln!(
            file,
            r#"{{"step_index":14,"type":"SYSTEM_MESSAGE","content":"The following is a <SYSTEM_MESSAGE>.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-16T05:06:21Z sender=system priority=MESSAGE_PRIORITY_HIGH content=Subagent 11111111-2222-3333-4444-555555555555 has gone idle. This was the subagent's most recent response: Pruned 12 integration tests.\n[Message] timestamp=2026-12-16T05:06:22Z sender=parent-1/task-9 priority=MESSAGE_PRIORITY_LOW content=Task completed\n[Message] timestamp=2026-12-16T05:06:23Z sender=aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee priority=MESSAGE_PRIORITY_NORMAL content=Removed 9 low-value tests from icebow-proto and icebow-relay.\n</SYSTEM_MESSAGE>"}}"#
        )
        .unwrap();
        file.flush().unwrap();

        let completed = watch.poll();
        assert_eq!(
            completed,
            vec![
                TranscriptEvent::Completed {
                    agent_id: "11111111-2222-3333-4444-555555555555".into(),
                    role: Some("Integration Test Pruner".into()),
                    result: Some("Pruned 12 integration tests.".into()),
                },
                TranscriptEvent::Completed {
                    agent_id: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
                    role: Some("Protocol & Relay Test Pruner".into()),
                    result: Some("Removed 9 low-value tests from icebow-proto and icebow-relay.".into()),
                },
            ]
        );
    }

    #[test]
    fn what_a_subagent_does_is_read_from_its_own_transcript_until_it_ends() {
        let dir = TempDir::new("child");
        let open = |id: &str| {
            let path = transcript_in(dir.path(), id).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            (File::create(&path).unwrap(), path)
        };
        let line = |file: &mut File, entry: Value| writeln!(file, "{entry}").unwrap();
        let (mut parent, path) = open("parent");
        let folder = dir.path().join("work");
        let brain = dir.path().to_owned();
        let mut watch = AgyTranscript { brain, folder: folder.clone(), ..AgyTranscript::at_path(path, false) };
        line(
            &mut parent,
            json!({ "step_index": 1, "type": "PLANNER_RESPONSE",
            "tool_calls": [{ "name": "invoke_subagent", "args": { "Role": "\"Tide counter\"" } }] }),
        );
        line(
            &mut parent,
            json!({ "step_index": 2, "type": "GENERIC",
            "content": "Created the following subagent:\n{\"conversationId\": \"child\"}" }),
        );
        let spawned = TranscriptEvent::Spawned { agent_id: "child".into(), role: Some("Tide counter".into()) };
        assert_eq!(watch.poll(), [spawned], "it has written nothing yet");

        let (mut own, _) = open("child");
        let calls = json!([
            { "name": "read_file", "args": { "Path": json!(folder.join("tides.csv")).to_string() } },
            { "name": "run_command", "args": { "CommandLine": "\"wc -l tides.csv\"", "WaitMsBeforeAsync": "10000",
                "toolSummary": "\"Count the lines\"" } }
        ]);
        line(&mut own, json!({ "type": "PLANNER_RESPONSE", "tool_calls": calls }));
        let doing = |doing: &str| TranscriptEvent::Doing { agent_id: "child".into(), doing: doing.into() };
        assert_eq!(watch.poll(), [doing("Read tides.csv"), doing("Count the lines")]);

        let calls = json!([
            { "name": "edit_file", "args": { "Path": "\"tides.md\"", "Edits": "[]" } },
            { "name": "send_message", "args": { "Recipient": "\"parent\"", "Message": "\"Three.\"" } }
        ]);
        line(&mut own, json!({ "type": "PLANNER_RESPONSE", "tool_calls": calls }));
        line(
            &mut parent,
            json!({ "step_index": 3, "type": "SYSTEM_MESSAGE",
            "content": "<SYSTEM_MESSAGE>\n[Message] sender=child content=Three.\n</SYSTEM_MESSAGE>" }),
        );
        let ended = TranscriptEvent::Completed {
            agent_id: "child".into(),
            role: Some("Tide counter".into()),
            result: Some("Three.".into()),
        };
        assert_eq!(watch.poll(), [doing("Edit tides.md"), ended]);

        line(&mut own, json!({ "type": "PLANNER_RESPONSE", "tool_calls": [{ "name": "read_file", "args": {} }] }));
        assert!(watch.poll().is_empty(), "it is followed no more");
    }

    #[test]
    fn seek_to_eof_skips_prior_turns_and_parses_silent_idle_notice() {
        let dir = TempDir::new("eof");
        let path = dir.path().join("transcript.jsonl");
        let mut file = File::create(&path).unwrap();
        writeln!(
            file,
            r#"{{"step_index":1,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-16T05:00:00Z sender=system priority=MESSAGE_PRIORITY_HIGH content=Subagent old-conv-1 has gone idle. This was the subagent's most recent response: Old.\n</SYSTEM_MESSAGE>"}}"#
        )
        .unwrap();
        file.flush().unwrap();

        let mut watch = AgyTranscript::at_path(path, true);
        assert!(watch.poll().is_empty(), "starting at EOF must skip old turn entries");

        writeln!(
            file,
            r#"{{"step_index":2,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-16T05:07:00Z sender=system priority=MESSAGE_PRIORITY_HIGH content=Subagent 99999999-8888-7777-6666-555555555555 went idle without reporting anything back. Check its work.\n</SYSTEM_MESSAGE>"}}"#
        )
        .unwrap();
        file.flush().unwrap();

        assert_eq!(
            watch.poll(),
            vec![TranscriptEvent::Completed {
                agent_id: "99999999-8888-7777-6666-555555555555".into(),
                role: Some(String::new()).filter(|s| !s.is_empty()),
                result: None,
            }]
        );
    }
}
