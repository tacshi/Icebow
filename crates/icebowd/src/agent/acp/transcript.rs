//! Lightweight incremental tailer for Antigravity (`agy`) session transcripts
//! (`<app_data_dir>/brain/<session_id>/.system_generated/logs/transcript.jsonl`).
//!
//! `agy acp` completes `invoke_subagent` tool calls immediately upon launch (often omitting
//! `rawOutput`) and does not emit ACP `async_task_*` notifications when subagents finish via
//! reactive wake-up. Watching only newly appended lines of the session's `transcript.jsonl`
//! while non-swarm async subagents are running lets Icebow correlate `conversationId`s and mark
//! each subagent `Done` (with its response text) the moment it finishes.

use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use serde_json::Value;

const MAX_READ_BYTES: usize = 2 * 1024 * 1024;
const MAX_PENDING_LINE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TranscriptEvent {
    /// A `invoke_subagent` tool call produced a child `conversationId`.
    Spawned { agent_id: String, role: Option<String> },
    /// A child subagent went idle or sent a completion message back to the parent.
    Completed { agent_id: String, role: Option<String>, result: Option<String> },
}

pub(super) struct AgyTranscript {
    path: PathBuf,
    offset: u64,
    pending_line: String,
    /// Maps expected tool-result `step_index` -> delegated `Role` from `PLANNER_RESPONSE.tool_calls`.
    pending_spawns: HashMap<u64, String>,
    /// FIFO fallback of recent `invoke_subagent` roles in case `step_index` numbering ever shifts.
    pending_roles_fifo: VecDeque<String>,
    /// Known `conversationId` -> `Role` observed during this watcher's lifetime.
    conv_to_role: HashMap<String, String>,
}

impl AgyTranscript {
    /// Resolves the Antigravity `transcript.jsonl` path for `session_id` from the launched `agy`
    /// command flags and user home directory, positioning the cursor at EOF if the file exists.
    pub(super) fn for_session(command: &[String], session_id: &str) -> Option<Self> {
        let path = transcript_path(command, session_id, crate::projects::home_dir().as_deref())?;
        Some(Self::at_path(path, true))
    }

    pub(super) fn at_path(path: PathBuf, start_at_eof: bool) -> Self {
        let offset = if start_at_eof { std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) } else { 0 };
        Self {
            path,
            offset,
            pending_line: String::new(),
            pending_spawns: HashMap::new(),
            pending_roles_fifo: VecDeque::new(),
            conv_to_role: HashMap::new(),
        }
    }

    /// Advances the tail cursor to the current end of `transcript.jsonl` before a fresh turn with
    /// no carried subagents, preventing historical turns from being re-read or mis-correlated.
    pub(super) fn seek_to_eof(&mut self) {
        self.offset = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        self.pending_line.clear();
        self.pending_spawns.clear();
        self.pending_roles_fifo.clear();
    }

    /// Reads any newly appended complete JSONL lines and returns subagent lifecycle events in order.
    pub(super) fn poll(&mut self) -> Vec<TranscriptEvent> {
        let Ok(mut file) = File::open(&self.path) else {
            return Vec::new();
        };
        let Ok(meta) = file.metadata() else {
            return Vec::new();
        };
        let len = meta.len();
        if len < self.offset {
            self.offset = 0;
            self.pending_line.clear();
        }
        if len == self.offset {
            return Vec::new();
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let to_read = usize::try_from(len - self.offset).unwrap_or(MAX_READ_BYTES).min(MAX_READ_BYTES);
        let mut buf = vec![0_u8; to_read];
        let Ok(read) = file.read(&mut buf) else {
            return Vec::new();
        };
        if read == 0 {
            return Vec::new();
        }
        buf.truncate(read);
        self.offset += read as u64;

        let chunk = String::from_utf8_lossy(&buf);
        self.pending_line.push_str(&chunk);
        let mut events = Vec::new();
        while let Some(nl) = self.pending_line.find('\n') {
            let line = self.pending_line[..nl].trim_end_matches('\r').to_owned();
            self.pending_line.drain(..=nl);
            if !line.trim().is_empty() {
                self.parse_line(&line, &mut events);
            }
        }
        if self.pending_line.len() > MAX_PENDING_LINE_BYTES {
            self.pending_line.clear();
        }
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

pub(super) fn transcript_path(command: &[String], session_id: &str, home: Option<&Path>) -> Option<PathBuf> {
    let session_id = session_id.trim();
    if session_id.is_empty() || session_id.contains(['/', '\\']) || session_id == "." || session_id == ".." {
        return None;
    }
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
    Some(app_data_dir.join("brain").join(session_id).join(".system_generated").join("logs").join("transcript.jsonl"))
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
        let default_cmd = vec!["agy".into(), "acp".into()];
        assert_eq!(
            transcript_path(&default_cmd, "conv-123", Some(&home)),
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
            transcript_path(&custom_cmd, "conv-123", Some(&home)),
            Some(PathBuf::from("/opt/gemini/custom-cli/brain/conv-123/.system_generated/logs/transcript.jsonl"))
        );

        assert_eq!(transcript_path(&default_cmd, "../escape", Some(&home)), None);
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
