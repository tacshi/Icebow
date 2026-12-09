use std::collections::HashMap;

use alton_proto::{
    AgentCommand, AgentOption, Choice, ChoiceKind, CompactionStatus, CompactionTrigger, ContextUsage, OptionChoice,
    Point, Request, Todo, TodoState,
};
use serde_json::{Value, json};

const STEP: usize = 140;
const SENTENCE: usize = 240;
const COMPACTING: &str = "Compacting context\u{2026}";
const WRITING: &str = "Writing\u{2026}";
const THINKING: &str = "Thinking\u{2026}";
const WORKING: &str = "Working\u{2026}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shown {
    Step(String),
    Moment(String),
    Said(String),
    Picture(super::Picture),
    Todos(Vec<Todo>),
    /// A plan the agent wrote for the person to review.
    Proposal(String),
    Compaction(super::CompactionEvent),
    Busy(Option<String>),
}

#[derive(Default)]
struct Call {
    name: String,
    title: String,
    own: Option<String>,
    kind: String,
    purpose: Option<String>,
    changes: Option<(usize, usize)>,
    append: bool,
    writes: bool,
    patches: bool,
    shown: bool,
    read: Option<String>,
    pictured: usize,
    proposed: bool,
    /// Its place among the turn's calls, first 0.
    order: usize,
    ended: bool,
}

#[derive(Default)]
pub(super) struct Turn {
    calls: HashMap<String, Call>,
    doing: String,
    listed: Vec<Todo>,
    message: super::Words,
    compactions: HashMap<String, String>,
    thought: String,
    thinking: String,
    titled: bool,
    busy: Option<String>,
    /// Whether `busy` is what the turn waits for, to be told again as each command ends.
    waits: bool,
}

const MOST_PICTURE: u64 = 16 * 1024 * 1024;

fn picture_kind(said: Option<&str>, path: Option<&std::path::Path>) -> Option<&'static str> {
    let named = |kind: &str| match kind {
        "image/png" | "png" => Some("image/png"),
        "image/jpeg" | "image/jpg" | "jpeg" | "jpg" => Some("image/jpeg"),
        "image/gif" | "gif" => Some("image/gif"),
        "image/webp" | "webp" => Some("image/webp"),
        _ => None,
    };
    let ending = path.and_then(|path| path.extension()).map(|ending| ending.to_string_lossy().to_lowercase());
    said.and_then(named).or_else(|| named(ending.as_deref()?))
}

fn linked_picture(block: &Value) -> Option<(&'static str, std::path::PathBuf)> {
    let path = crate::attached::path_at(block["uri"].as_str()?)?;
    Some((picture_kind(block["mimeType"].as_str(), Some(&path))?, path))
}

fn bytes_of(data: &Value) -> Option<Vec<u8>> {
    serde_json::from_value::<alton_proto::Bytes>(data.clone()).ok().map(|bytes| bytes.0)
}

fn inline_picture(block: &Value) -> bool {
    match block["type"].as_str() {
        Some("image") => true,
        Some("resource") => picture_kind(block["resource"]["mimeType"].as_str(), None).is_some(),
        _ => false,
    }
}

fn picture(block: &Value, read: Option<&String>) -> Option<super::Picture> {
    let (kind, bytes, read) = match block["type"].as_str()? {
        "image" => {
            let kind = picture_kind(block["mimeType"].as_str(), None)?;
            let bytes = bytes_of(&block["data"])?;
            if bytes.len() as u64 > MOST_PICTURE {
                return None;
            }
            (kind.to_owned(), bytes, read.cloned())
        }
        "resource" => {
            let resource = &block["resource"];
            let kind = picture_kind(resource["mimeType"].as_str(), None)?;
            let bytes = bytes_of(&resource["blob"])?;
            if bytes.len() as u64 > MOST_PICTURE {
                return None;
            }
            let named = resource["uri"].as_str().and_then(crate::attached::path_at);
            let read = named.map(|path| path.to_string_lossy().into_owned()).or_else(|| read.cloned());
            (kind.to_owned(), bytes, read)
        }
        "resource_link" => {
            let (kind, path) = linked_picture(block)?;
            std::fs::metadata(&path).ok().filter(|about| about.is_file() && about.len() <= MOST_PICTURE)?;
            let bytes = std::fs::read(&path).ok()?;
            if !crate::attached::looks_like_image(kind, &bytes) {
                return None;
            }
            (kind.to_owned(), bytes, Some(path.to_string_lossy().into_owned()))
        }
        _ => return None,
    };
    (!bytes.is_empty()).then_some(super::Picture { kind, bytes, read })
}

fn named(thought: &str) -> Option<(String, usize)> {
    let marks: Vec<usize> = thought.match_indices("**").map(|(at, _)| at).collect();
    let (pairs, _) = marks.as_chunks::<2>();
    let end = pairs.last()?[1] + 2;
    let own_line = |start: usize| {
        let before = thought[..start].trim_end_matches([' ', '\t']);
        before.is_empty() || before.ends_with('\n')
    };
    let name = pairs
        .iter()
        .rev()
        .find(|[start, _]| own_line(*start))
        .map(|[start, end]| line(&thought[start + 2..*end], STEP));
    Some((name.unwrap_or_default(), end))
}

fn line(text: &str, most: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= most {
        return one;
    }
    let cut: String = one.chars().take(most).collect();
    let kept = cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept);
    format!("{}…", kept.trim_end_matches([',', ';', ':', '.']))
}

/// What the agent's adapter tells of its own, such as a plugin it could not update, as a moment of
/// the work: it is not the agent's words, and it does not cut them where it lands among them.
fn notice(update: &Value) -> Option<String> {
    if update["sessionUpdate"] != "notice" {
        return None;
    }
    let text = |key: &str| update[key].as_str().map(str::trim).filter(|text| !text.is_empty());
    let told = match (text("title"), text("description")) {
        (Some(title), Some(about)) => format!("{}: {about}", title.trim_end_matches(':')),
        (Some(told), None) | (None, Some(told)) => told.to_owned(),
        (None, None) => return None,
    };
    Some(line(&told.replace("**", "").replace('`', ""), STEP))
}

/// Antigravity keeps its to-do list with a tool of its own, `update_steps`, each call of which
/// carries the whole list: such a call is read as ACP's plan update, which carries to-dos, and is
/// never a step.
fn steps_as_todos(update: &Value) -> Option<Value> {
    let call = matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update"));
    (call && update["name"] == "update_steps").then(|| {
        let entry = |step: &Value| json!({ "content": step["title"], "status": step["status"] });
        let entries = update["rawInput"]["steps"].as_array().map(|steps| steps.iter().map(entry).collect::<Vec<_>>());
        json!({ "sessionUpdate": "plan", "entries": entries })
    })
}

/// The plan Antigravity writes for the person to review, its implementation plan: a file of its
/// own it asks for their feedback on, before it asks in words for their approval.
fn proposed(update: &Value) -> Option<String> {
    let input = &update["rawInput"];
    let asks = input["ArtifactMetadata"]["RequestFeedback"] == true && input["ArtifactMetadata"]["UserFacing"] == true;
    let plan = input["Content"].as_str().map(str::trim).filter(|plan| asks && !plan.is_empty())?;
    Some(plan.to_owned())
}

/// What Antigravity's tools for its own work come to as steps: one that checks on a command it
/// runs in the background says so, and its questions are none, since the person answers them.
fn antigravity_purpose(update: &Value) -> Option<Option<&'static str>> {
    match update["name"].as_str()? {
        "manage_task" => Some(Some(match update["rawInput"]["Action"].as_str() {
            Some("kill") => "Stopped a command it ran in the background",
            _ => "Checked on a command it runs in the background",
        })),
        "ask_question" => Some(None),
        _ => None,
    }
}

/// The verb for a file operation whose ACP title says only `File …`, as Antigravity's does.
fn file_verb(name: &str, kind: &str, append: bool, writes: bool, patches: bool) -> Option<&'static str> {
    match name {
        "read_file" | "read_many_files" | "view_file" | "view_file_outline" | "view_code_item" | "read" | "Read" => {
            Some("Read")
        }
        "edit_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "multi_edit"
        | "apply_patch"
        | "replace"
        | "patch"
        | "edit"
        | "Edit"
        | "MultiEdit"
        | "NotebookEdit" => Some("Edit"),
        "append_file" => Some("Append"),
        "write_file" | "write_to_file" | "create_file" | "write" | "Write" => {
            Some(if append { "Append" } else { "Write" })
        }
        "delete_file" | "remove_file" | "delete" => Some("Delete"),
        "move_file" | "rename_file" | "move" => Some("Move"),
        "list_dir"
        | "list_directory"
        | "find_by_name"
        | "find_files"
        | "grep_search"
        | "grep_files"
        | "search_file_content"
        | "glob"
        | "search"
        | "find"
        | "grep"
        | "Glob"
        | "Grep"
        | "LS" => Some("Search"),
        _ => match kind {
            "read" => Some("Read"),
            "edit" if append => Some("Append"),
            "edit" if writes && !patches => Some("Write"),
            "edit" => Some("Edit"),
            "write" => Some(if append { "Append" } else { "Write" }),
            "delete" => Some("Delete"),
            "move" => Some("Move"),
            "search" => Some("Search"),
            _ if append => Some("Append"),
            _ if patches => Some("Edit"),
            _ if writes => Some("Write"),
            _ => None,
        },
    }
}

/// First file or directory path carried by a tool call's `rawInput` or `locations`.
fn call_path(call: &Value) -> Option<&str> {
    const KEYS: &[&str] =
        &["file_path", "Path", "path", "filePath", "TargetFile", "AbsolutePath", "DirectoryPath", "SearchPath"];
    KEYS.iter().find_map(|key| call["rawInput"][key].as_str().map(str::trim).filter(|path| !path.is_empty())).or_else(
        || {
            call["locations"]
                .as_array()?
                .iter()
                .find_map(|loc| loc["path"].as_str().map(str::trim).filter(|path| !path.is_empty()))
        },
    )
}

/// Whether `call`'s `rawInput` carries diff/patch targets (`Target`, `Edits`, `old_string`, `edits`).
fn patches_file(call: &Value) -> bool {
    let input = &call["rawInput"];
    ["Target", "Edits", "old_string", "edits"].iter().any(|k| !input[k].is_null())
}

/// Whether `call`'s `rawInput` carries whole-file content without diff targets.
fn writes_whole_file(call: &Value) -> bool {
    let input = &call["rawInput"];
    let has_content = input["Content"].is_string() || input["content"].is_string();
    has_content && !patches_file(call)
}

/// Formats a tool call title, replacing generic `File …` or bare `File` titles with a specific
/// verb (`Read`, `Edit`, `Write`, `Append`, `Delete`, `Move`, `Search`) and resolving climbing
/// `../` paths against `path`, home as `~`.
fn format_file_title(
    raw_title: Option<&str>,
    name: &str,
    kind: &str,
    append: bool,
    writes: bool,
    patches: bool,
    path: Option<&str>,
) -> Option<String> {
    let title = raw_title.map(str::trim).filter(|t| !t.is_empty());
    let verb = file_verb(name, kind, append, writes, patches);
    match title {
        Some(title) if !title.eq_ignore_ascii_case("file") => {
            let Some(named) = title.strip_prefix("File ").map(str::trim).filter(|rest| !rest.is_empty()) else {
                return Some(title.to_owned());
            };
            let verb = verb.unwrap_or("File");
            let climbs = named.starts_with("../") || named.starts_with("..\\");
            let file = match path.filter(|_| climbs) {
                Some(path) => homely(path, crate::projects::home_dir().as_deref()),
                None => named.to_owned(),
            };
            Some(format!("{verb} {file}"))
        }
        _ => {
            let verb = verb?;
            Some(match path {
                Some(path) => format!("{verb} {}", homely(path, crate::projects::home_dir().as_deref())),
                None => verb.to_owned(),
            })
        }
    }
}

/// Human-readable title for a tool call, turning generic `File …` titles into a specific verb
/// (`Read`, `Edit`, `Write`, `Append`, `Delete`, `Move`, `Search`) and replacing climbing `../`
/// paths with the call's path (or `fallback_path`), home as `~`.
pub(super) fn call_title(call: &Value, fallback_path: Option<&str>) -> Option<String> {
    let name = call["name"].as_str().unwrap_or_default();
    let kind = call["kind"].as_str().unwrap_or_default();
    let append = call["rawInput"]["Append"] == true || call["rawInput"]["append"] == true;
    let writes = writes_whole_file(call);
    let patches = patches_file(call);
    let direct = call_path(call);
    let path = direct.filter(|p| !p.starts_with("../") && !p.starts_with("..\\")).or(fallback_path).or(direct);
    format_file_title(call["title"].as_str(), name, kind, append, writes, patches, path)
}

/// `path`, with the home folder it is in as `~`.
fn homely(path: &str, home: Option<&std::path::Path>) -> String {
    let clean = path.strip_prefix(r"\\?\").unwrap_or(path);
    let inside = home.and_then(|home| std::path::Path::new(clean).strip_prefix(home).ok());
    match inside {
        Some(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        _ => clean.to_owned(),
    }
}

fn lines_of(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.lines().collect() }
}

/// Counts `(added, removed)` lines between `old` and `new`, ignoring unchanged prefix/suffix
/// context lines and computing line-level LCS on the changed middle.
fn line_changes(old: &str, new: &str) -> (usize, usize) {
    let old = lines_of(old);
    let new = lines_of(new);
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let old = &old[prefix..];
    let new = &new[prefix..];
    let suffix = old.iter().rev().zip(new.iter().rev()).take_while(|(a, b)| a == b).count();
    let old = &old[..old.len() - suffix];
    let new = &new[..new.len() - suffix];
    if old.is_empty() || new.is_empty() {
        return (new.len(), old.len());
    }
    if old.len().saturating_mul(new.len()) > 250_000 {
        return (new.len(), old.len());
    }
    let (rows, cols) = if old.len() <= new.len() { (new, old) } else { (old, new) };
    let mut prev = vec![0usize; cols.len() + 1];
    let mut curr = vec![0usize; cols.len() + 1];
    for a in rows {
        for (j, b) in cols.iter().enumerate() {
            curr[j + 1] = if a == b { prev[j] + 1 } else { prev[j + 1].max(curr[j]) };
        }
        std::mem::swap(&mut prev, &mut curr);
        curr.fill(0);
    }
    let common = prev[cols.len()];
    (new.len() - common, old.len() - common)
}

/// `(added, removed)` line counts carried by a file-editing tool call, from ACP `diff` content
/// blocks or from the tool's `rawInput` (`Target`/`Replacement`, `Edits`, `old_string`/`new_string`,
/// or whole-file `Content`).
fn diff_changes(update: &Value, name: &str, kind: &str) -> Option<(usize, usize)> {
    if let Some(parts) = update["content"].as_array() {
        let (mut added, mut removed, mut found) = (0, 0, false);
        for part in parts {
            if part["type"] == "diff"
                && let Some(new) = part["newText"].as_str()
            {
                let old = part["oldText"].as_str().unwrap_or("");
                let (a, r) = line_changes(old, new);
                added += a;
                removed += r;
                found = true;
            }
        }
        if found {
            return Some((added, removed));
        }
    }
    let input = &update["rawInput"];
    for (list, old_key, new_key) in [("Edits", "Target", "Replacement"), ("edits", "old_string", "new_string")] {
        if let Some(edits) = input[list].as_array().filter(|edits| !edits.is_empty()) {
            let (mut added, mut removed, mut any) = (0, 0, false);
            for edit in edits {
                if let (Some(old), Some(new)) = (edit[old_key].as_str(), edit[new_key].as_str()) {
                    let (a, r) = line_changes(old, new);
                    added += a;
                    removed += r;
                    any = true;
                }
            }
            if any {
                return Some((added, removed));
            }
        }
    }
    for (old_key, new_key) in [("Target", "Replacement"), ("old_string", "new_string")] {
        if let (Some(old), Some(new)) = (input[old_key].as_str(), input[new_key].as_str()) {
            return Some(line_changes(old, new));
        }
    }
    let writes = matches!(name, "write_file" | "write_to_file" | "Write") || kind == "edit";
    if writes && let Some(content) = input["Content"].as_str().or_else(|| input["content"].as_str()) {
        return Some((lines_of(content).len(), 0));
    }
    None
}

fn changes_suffix(changes: Option<(usize, usize)>) -> String {
    match changes {
        Some((added, removed)) if added > 0 && removed > 0 => format!("+{added} -{removed}"),
        Some((added, 0)) if added > 0 => format!("+{added}"),
        Some((0, removed)) if removed > 0 => format!("-{removed}"),
        _ => String::new(),
    }
}

fn step(call: &Call) -> Option<String> {
    let title = call.title.trim();
    if title.is_empty() || title == "ToolSearch" || call.own.is_some() {
        return None;
    }
    let words = match (&call.purpose, call.kind.as_str()) {
        (Some(purpose), _) => purpose.clone(),
        (None, "execute") => format!("Run {title}"),
        (None, _) => format_file_title(
            Some(title),
            &call.name,
            &call.kind,
            call.append,
            call.writes,
            call.patches,
            call.read.as_deref(),
        )
        .unwrap_or_else(|| title.to_owned()),
    };
    let suffix = changes_suffix(call.changes);
    if suffix.is_empty() || words.ends_with(&suffix) {
        Some(line(&words, STEP))
    } else {
        let head = line(&words, STEP.saturating_sub(suffix.len() + 1));
        Some(format!("{head} {suffix}"))
    }
}

impl Turn {
    pub(super) fn with_words(words: super::Words) -> Self {
        Self { message: words, ..Self::default() }
    }

    /// The agent's words since its last step, kept as a note of their own: once it goes on to a
    /// step, or once the person speaks into its turn.
    pub(super) fn said(&mut self) -> Option<Shown> {
        self.message.take().map(Shown::Said)
    }

    pub(super) fn saying(&self) -> Option<String> {
        self.message.snapshot()
    }

    pub(super) fn shown(&mut self, update: &Value) -> Vec<Shown> {
        let as_todos = steps_as_todos(update);
        let update = as_todos.as_ref().unwrap_or(update);
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let step = self.step(update);
        let compaction = self.compaction(update);
        let went_on = match kind {
            "tool_call" => true,
            "compaction_update" => update["status"] != "cancelled",
            "plan" | "agent_thought_chunk" => step.is_some(),
            _ => false,
        };
        let said = if went_on { self.said() } else { None };
        let todos = self.todos(update);
        let proposal = self.proposal(update);
        let pictures = self.pictures(update);
        let busy = self.busy(update, step.is_some());
        let noticed = notice(update).map(Shown::Moment);
        let steps = step.map(Shown::Step).into_iter().chain(noticed);
        said.into_iter()
            .chain(todos)
            .chain(proposal)
            .chain(steps)
            .chain(compaction.map(Shown::Compaction))
            .chain(pictures)
            .chain(busy)
            .collect()
    }

    /// A plan the agent wrote for the person to review, once written, and once only.
    fn proposal(&mut self, update: &Value) -> Option<Shown> {
        let plan = proposed(update).filter(|_| update["status"] == "completed")?;
        let call = self.calls.get_mut(update["toolCallId"].as_str()?)?;
        (!std::mem::replace(&mut call.proposed, true)).then_some(Shown::Proposal(plan))
    }

    fn busy(&mut self, update: &Value, stepped: bool) -> Option<Shown> {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let words = update["content"]["text"].as_str().is_some_and(|text| !text.trim().is_empty());
        let busy = match kind {
            "agent_message_chunk" => {
                self.titled = false;
                self.saying()?;
                Some(WRITING.to_owned())
            }
            "agent_thought_chunk" => {
                self.titled |= stepped;
                match (self.titled, words) {
                    (true, _) => None,
                    (false, true) => Some(THINKING.to_owned()),
                    (false, false) => return None,
                }
            }
            "tool_call" | "tool_call_update" => {
                self.titled &= kind != "tool_call";
                let call = update["toolCallId"].as_str().and_then(|id| self.calls.get(id));
                let own = call.and_then(|call| call.own.clone());
                let ended = matches!(update["status"].as_str(), Some("completed" | "failed"));
                match own {
                    Some(own) if !ended => Some(own),
                    Some(_) => return self.wait(),
                    None if stepped => None,
                    None if kind == "tool_call" => Some(WORKING.to_owned()),
                    None if ended && self.waits => return self.wait(),
                    None => return None,
                }
            }
            "compaction_update" => match update["status"].as_str() {
                Some("in_progress") => Some(COMPACTING.to_owned()),
                Some("completed" | "failed" | "cancelled") => None,
                _ => return None,
            },
            _ if stepped => None,
            _ => return None,
        };
        self.become_busy(busy)
    }

    /// What the agent is busy with once it has gone quiet after writing or thinking: waiting for
    /// the first command of the turn that still runs, if one does.
    pub(super) fn quiet(&mut self) -> Option<Shown> {
        if !matches!(self.busy.as_deref(), Some(WRITING | THINKING)) {
            return None;
        }
        self.wait()
    }

    /// Says the turn is busy with what it waits for, and says it again as each command ends.
    fn wait(&mut self) -> Option<Shown> {
        let waiting = self.waiting();
        let shown = self.become_busy(Some(waiting));
        self.waits = true;
        shown
    }

    /// What the turn waits for while nothing newer says what it does: the first of its commands
    /// that still runs, by what it is for where the agent said so, as its step reads, else by the
    /// command itself; Working… while none runs.
    fn waiting(&self) -> String {
        let running = self.calls.values().filter(|call| call.kind == "execute" && !call.ended && call.own.is_none());
        let Some(first) = running.min_by_key(|call| call.order) else { return WORKING.to_owned() };
        match (&first.purpose, first.title.trim()) {
            (Some(purpose), _) => line(purpose, STEP),
            (None, "") => WORKING.to_owned(),
            (None, command) => line(&format!("Waiting for {command} to finish"), STEP),
        }
    }

    fn become_busy(&mut self, busy: Option<String>) -> Option<Shown> {
        self.waits = false;
        (busy != self.busy).then(|| {
            self.busy.clone_from(&busy);
            Shown::Busy(busy)
        })
    }

    pub(super) fn ours(&mut self, id: &str, busy: &str) -> Option<String> {
        let announced = self.calls.contains_key(id);
        let call = self.calls.entry(id.to_owned()).or_default();
        if call.own.is_some() {
            return None;
        }
        call.own = Some(busy.to_owned());
        announced.then(|| call.title.clone())
    }

    fn todos(&mut self, update: &Value) -> Option<Shown> {
        if update["sessionUpdate"] != "plan" {
            return None;
        }
        // ACP's plan says a step is completed; Antigravity's steps say done, skipped or failed.
        let item = |entry: &Value| {
            let text = line(entry["content"].as_str()?, SENTENCE);
            let state = match entry["status"].as_str() {
                Some("completed" | "done") => TodoState::Done,
                Some("in_progress") => TodoState::Going,
                Some("skipped") => TodoState::Skipped,
                Some("failed") => TodoState::Failed,
                _ => TodoState::Waiting,
            };
            (!text.is_empty()).then_some(Todo { text, state })
        };
        let items: Vec<Todo> = update["entries"].as_array()?.iter().filter_map(item).collect();
        (items != self.listed).then(|| {
            self.listed.clone_from(&items);
            Shown::Todos(items)
        })
    }

    fn pictures(&mut self, update: &Value) -> Vec<Shown> {
        let Some(call) = update["toolCallId"].as_str().and_then(|id| self.calls.get_mut(id)) else {
            return Vec::new();
        };
        let blocks: Vec<&Value> =
            update["content"].as_array().into_iter().flatten().map(|part| &part["content"]).collect();
        let inline = blocks.iter().any(|block| inline_picture(block));
        let shows = |block: &&Value| match inline {
            true => inline_picture(block),
            false => block["type"] == "resource_link" && linked_picture(block).is_some(),
        };
        let pictures: Vec<&Value> = blocks.into_iter().filter(shows).collect();
        let read = call.read.clone();
        let fresh = pictures.iter().skip(call.pictured).filter_map(|block| picture(block, read.as_ref()));
        let fresh = fresh.map(Shown::Picture).collect();
        call.pictured = call.pictured.max(pictures.len());
        fresh
    }

    fn step(&mut self, update: &Value) -> Option<String> {
        match update["sessionUpdate"].as_str()? {
            "agent_message_chunk" => {
                self.message.push(update["content"]["text"].as_str().unwrap_or(""));
                None
            }
            "agent_thought_chunk" => {
                self.thought.push_str(update["content"]["text"].as_str().unwrap_or(""));
                let Some((name, end)) = named(&self.thought) else {
                    if !self.thought.contains("**") || self.thought.len() > 8192 {
                        self.thought.clear();
                    }
                    return None;
                };
                self.thought.drain(..end);
                (!name.is_empty() && name != self.thinking).then(|| {
                    self.thinking.clone_from(&name);
                    name
                })
            }
            "plan" => {
                let doing = update["entries"].as_array()?.iter().find(|entry| entry["status"] == "in_progress")?;
                let doing = line(doing["content"].as_str()?, STEP);
                (doing != self.doing && !doing.is_empty()).then(|| {
                    self.doing.clone_from(&doing);
                    doing
                })
            }
            kind @ ("tool_call" | "tool_call_update") => {
                let order = self.calls.len();
                let call = self
                    .calls
                    .entry(update["toolCallId"].as_str()?.to_owned())
                    .or_insert_with(|| Call { order, ..Call::default() });
                call.ended |= matches!(update["status"].as_str(), Some("completed" | "failed"));
                if call.own.is_none() {
                    call.own = super::tool::own(update).map(str::to_owned);
                }
                if let Some(name) = update["name"].as_str() {
                    name.clone_into(&mut call.name);
                }
                if let Some(of) = update["kind"].as_str() {
                    of.clone_into(&mut call.kind);
                }
                if let Some(title) = update["title"].as_str() {
                    title.clone_into(&mut call.title);
                }
                if update["rawInput"]["Append"] == true || update["rawInput"]["append"] == true {
                    call.append = true;
                }
                if patches_file(update) {
                    call.patches = true;
                }
                if writes_whole_file(update) {
                    call.writes = true;
                }
                if let Some(changes) = diff_changes(update, &call.name, &call.kind) {
                    call.changes = Some(changes);
                }
                let described =
                    ["description", "toolSummary"].into_iter().find_map(|key| update["rawInput"][key].as_str());
                if let Some(purpose) = described.filter(|said| !said.trim().is_empty()) {
                    call.purpose = Some(purpose.to_owned());
                }
                match antigravity_purpose(update) {
                    Some(Some(purpose)) => call.purpose = Some(purpose.to_owned()),
                    Some(None) => call.shown = true,
                    None => {}
                }
                if let Some(read) = call_path(update) {
                    call.read = Some(read.to_owned());
                }
                let named = update["title"].is_string()
                    && (kind == "tool_call_update"
                        || update["rawInput"].as_object().is_some_and(|input| !input.is_empty()));
                let waits = kind == "tool_call_update" && call.kind == "execute" && call.purpose.is_none();
                let going = matches!(update["status"].as_str(), Some("in_progress" | "completed" | "failed"));
                // A plan written for the person to review shows as itself, not as the file written.
                call.shown |= proposed(update).is_some();
                if call.shown || !(going || named && !waits) {
                    return None;
                }
                call.shown = true;
                step(call)
            }
            _ => None,
        }
    }

    fn compaction(&mut self, update: &Value) -> Option<super::CompactionEvent> {
        let kind = update["sessionUpdate"].as_str()?;
        match kind {
            "compaction_summary_chunk" => {
                let id = compaction_id(update);
                if let Some(text) = update["content"]["text"].as_str().or_else(|| update["text"].as_str()) {
                    self.compactions.entry(id).or_default().push_str(text);
                }
                None
            }
            "compaction_update" => {
                let status = match update["status"].as_str()? {
                    "in_progress" => CompactionStatus::InProgress,
                    "completed" => CompactionStatus::Completed,
                    "failed" => CompactionStatus::Failed,
                    "cancelled" => CompactionStatus::Cancelled,
                    _ => return None,
                };
                let id = compaction_id(update);
                let buffered = match status {
                    CompactionStatus::InProgress => String::new(),
                    _ => self.compactions.remove(&id).unwrap_or_default(),
                };
                let summary = match status {
                    CompactionStatus::Completed => {
                        let explicit = extract_compaction_summary(&update["summary"]);
                        if !explicit.is_empty() { explicit } else { buffered.trim().to_owned() }
                    }
                    _ => String::new(),
                };
                let error = match status {
                    CompactionStatus::Failed => {
                        update["error"].as_str().map(str::trim).filter(|why| !why.is_empty()).map(str::to_owned)
                    }
                    _ => None,
                };
                Some(super::CompactionEvent { id, status, trigger: CompactionTrigger::Auto, summary, error })
            }
            _ => None,
        }
    }

    pub(super) fn message(&self) -> String {
        self.message.snapshot().unwrap_or_default()
    }

    pub(super) fn take_message(&mut self) -> String {
        self.message.take().unwrap_or_default()
    }
}

pub(crate) fn opening(message: &str) -> String {
    let parts = || message.split("\n\n").map(str::trim).filter(|part| !part.is_empty() && !part.starts_with("```"));
    let Some(first) = parts().find(|part| !part.starts_with('#')).or_else(|| parts().next()) else {
        return String::new();
    };
    let plain = first.trim_start_matches(['#', '>', '-', '*', ' ']).replace("**", "").replace('`', "");
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut ends = plain
        .match_indices(['.', '!', '?'])
        .filter(|(at, _)| plain[at + 1..].chars().next().is_none_or(char::is_whitespace));
    let cut = ends.nth(1).map_or(plain.len(), |(at, _)| at + 1);
    line(&plain[..cut], SENTENCE)
}

const ASKS: &str = "It asks to be allowed this.";
const PLANNED: &str = "It has a plan for you to approve.";

/// Claude's choice on a plan that carries it out in auto mode, which asks the person only before
/// what looks risky. Claude puts each choice for this once first, so "manually approve edits"
/// would lead; Alton offers auto mode first instead.
const AUTO_MODE: &str = "exit-plan-auto";

/// What a plan is called: its first line, without the marks of a heading.
fn plan_name(plan: &str) -> Option<String> {
    let first = plan.lines().map(str::trim).find(|line| !line.is_empty())?;
    let plain = first.trim_start_matches('#').trim().replace("**", "").replace('`', "");
    let plain = match plain.get(..5) {
        Some(lead) if lead.eq_ignore_ascii_case("plan:") => plain[5..].trim(),
        _ => plain.as_str(),
    };
    Some(line(plain, STEP)).filter(|name| !name.is_empty())
}

pub(super) fn request(params: &Value, nth: u32) -> Request {
    let call = &params["toolCall"];
    let mut choices: Vec<Choice> = params["options"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|option| {
            Some(Choice {
                id: option["optionId"].as_str()?.to_owned(),
                name: option["name"].as_str()?.to_owned(),
                kind: serde_json::from_value(option["kind"].clone()).unwrap_or(ChoiceKind::Other),
            })
        })
        .collect();
    let plan = call["rawInput"]["plan"].as_str().map(str::trim).filter(|plan| !plan.is_empty()).map(str::to_owned);
    if plan.is_some()
        && let Some(auto) = choices.iter().position(|choice| choice.id == AUTO_MODE)
    {
        choices[..=auto].rotate_right(1);
    }
    let named = call_title(call, None);
    // What the call is for, as Claude and Codex describe it, and Antigravity sums it up.
    let purpose = ["description", "toolSummary"]
        .iter()
        .find_map(|said| call["rawInput"][said].as_str().map(str::trim).filter(|said| !said.is_empty()));
    let (title, what) = match plan.as_deref() {
        Some(plan) => (PLANNED.to_owned(), plan_name(plan).or(named)),
        None => (purpose.map_or_else(|| ASKS.to_owned(), |said| line(said, SENTENCE)), named),
    };
    Request {
        id: call["toolCallId"].as_str().map_or_else(|| format!("r{nth}"), str::to_owned),
        title,
        what,
        choices,
        plan,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
    }
}

/// Alton's own choice on what the agent asks while it plans: Antigravity then asks before each
/// command it runs, even one that only reads, and offers no "always", so the person can allow them
/// all at once, until it is done planning.
pub(crate) const ALLOW_WHILE_PLANNING: &str = "alton-allow-while-planning";

/// The agent's choice that allows what it asks, this once.
pub(super) fn allow_once(params: &Value) -> Option<&Value> {
    let yes = params["options"].as_array()?.iter().find(|option| option["kind"] == "allow_once")?;
    Some(&yes["optionId"])
}

/// The agent's choice that denies what it asks, this once.
pub(super) fn reject_once(params: &Value) -> Option<&Value> {
    let no = params["options"].as_array()?.iter().find(|option| option["kind"] == "reject_once")?;
    Some(&no["optionId"])
}

/// What the agent asks while it plans, with Alton's choice to allow all it asks until it is done
/// planning after its own "allow", when it offers no "always" of its own.
pub(super) fn while_planning(mut request: Request) -> Request {
    let always = request.choices.iter().any(|choice| choice.kind == ChoiceKind::AllowAlways);
    let once = request.choices.iter().position(|choice| choice.kind == ChoiceKind::AllowOnce);
    if let Some(once) = once.filter(|_| !always) {
        let all = Choice {
            id: ALLOW_WHILE_PLANNING.to_owned(),
            name: "Allow all while it plans".to_owned(),
            kind: ChoiceKind::AllowAlways,
        };
        request.choices.insert(once + 1, all);
    }
    request
}

/// The option through which the agent plans, while it is set to plan: as Antigravity's mode is.
pub(super) fn planning(options: &[AgentOption]) -> Option<&AgentOption> {
    let plans = |value: &str| value.to_lowercase().contains("plan");
    options
        .iter()
        .find(|option| plans(&option.current) && option.choices.iter().any(|choice| choice.value == option.current))
}

/// The agent's mode option and the value of it in which the agent asks before it edits or runs
/// anything, for a read-only role: Codex's read-only, else the agent's default mode (Claude Code's,
/// as against accept-edits or bypass). None when the agent offers no such mode.
pub(super) fn asking_mode(options: &[AgentOption]) -> Option<(String, String)> {
    let flat = |value: &str| value.to_lowercase().replace(['-', '_', ' '], "");
    let modes = options.iter().find(|option| option.id == "mode" || flat(&option.category) == "mode")?;
    let pick = |wanted: &str| modes.choices.iter().find(|choice| flat(&choice.value) == wanted);
    let asks = pick("readonly").or_else(|| pick("default"))?;
    Some((modes.id.clone(), asks.value.clone()))
}

/// Whether the agent's mode option is currently set to a mode that auto-accepts workspace edits
/// (`auto`, `accept-edits`, `acceptEdits`).
pub(super) fn auto_edits_mode(options: &[AgentOption]) -> bool {
    let flat = |value: &str| value.to_lowercase().replace(['-', '_', ' '], "");
    let Some(modes) = options.iter().find(|option| option.id == "mode" || flat(&option.category) == "mode") else {
        return false;
    };
    matches!(flat(&modes.current).as_str(), "auto" | "acceptedits")
}

/// The choice on a plan put to the person for an agent that asks only in words: no to keep it
/// planning.
pub(super) const KEEP_PLANNING: &str = "keep-planning";

/// A plan the agent wrote for the person to approve and asked about only in words, put to them as
/// an agent that asks would put it: each yes leaves planning for one of the agent's other modes,
/// auto mode first, which the choice's id names; no keeps it planning.
pub(super) fn approval(plan: &str, modes: &AgentOption, turn: u64) -> Request {
    let yes = |offered: &OptionChoice| {
        let flat = offered.value.to_lowercase().replace(['-', '_'], "");
        let (rank, name, kind) = match flat.as_str() {
            "auto" => (0, "Yes, and use auto mode".to_owned(), ChoiceKind::AllowAlways),
            "acceptedits" => (1, "Yes, and auto-accept edits".to_owned(), ChoiceKind::AllowAlways),
            "default" => (2, "Yes, manually approve edits".to_owned(), ChoiceKind::AllowOnce),
            _ => (3, format!("Yes, in {} mode", offered.name.to_lowercase()), ChoiceKind::AllowAlways),
        };
        (rank, Choice { id: offered.value.clone(), name, kind })
    };
    let mut yeses: Vec<(u8, Choice)> =
        modes.choices.iter().filter(|offered| offered.value != modes.current).map(yes).collect();
    yeses.sort_by_key(|(rank, _)| *rank);
    let no =
        Choice { id: KEEP_PLANNING.to_owned(), name: "No, keep planning".to_owned(), kind: ChoiceKind::RejectOnce };
    Request {
        id: format!("plan-{turn}"),
        title: PLANNED.to_owned(),
        what: plan_name(plan),
        choices: yeses.into_iter().map(|(_, yes)| yes).chain([no]).collect(),
        plan: Some(plan.to_owned()),
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
    }
}

pub(super) fn commands(said: &Value) -> Vec<AgentCommand> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let command = |offered: &Value| {
        let name = text(&offered["name"]);
        let name = name.trim_start_matches('/').to_owned();
        (!name.is_empty()).then(|| AgentCommand {
            name,
            about: text(&offered["description"]),
            hint: text(&offered["input"]["hint"]),
        })
    };
    said["availableCommands"].as_array().map(|all| all.iter().filter_map(command).collect()).unwrap_or_default()
}

pub(super) fn options(said: &Value) -> Vec<AgentOption> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let choice = |offered: &Value| {
        let value = offered["value"].as_str()?.to_owned();
        Some(OptionChoice { name: text(&offered["name"]), about: text(&offered["description"]), value })
    };
    let option = |declared: &Value| {
        if declared["type"].as_str().is_some_and(|kind| kind != "select") {
            return None;
        }
        let listed = declared["options"].as_array()?;
        let choices: Vec<OptionChoice> = listed
            .iter()
            .flat_map(|entry| match entry["options"].as_array() {
                Some(group) => group.iter().filter_map(choice).collect::<Vec<_>>(),
                None => choice(entry).into_iter().collect(),
            })
            .collect();
        let id = declared["id"].as_str().filter(|id| !id.is_empty())?.to_owned();
        (!choices.is_empty()).then(|| AgentOption {
            id,
            name: text(&declared["name"]),
            about: text(&declared["description"]),
            category: text(&declared["category"]),
            choices,
            current: text(&declared["currentValue"]),
            chosen: String::new(),
        })
    };
    let mut all: Vec<AgentOption> =
        said["configOptions"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(option).collect();
    let has_category = |all: &[AgentOption], kind: &str| {
        all.iter().any(|opt| opt.id.eq_ignore_ascii_case(kind) || opt.category.eq_ignore_ascii_case(kind))
    };
    if !has_category(&all, "model")
        && let Some(models) = legacy_models(&said["models"])
    {
        all.push(models);
    }
    if !has_category(&all, "mode")
        && let Some(modes) = legacy_modes(&said["modes"])
    {
        all.push(modes);
    }
    all
}

/// Whether `said` fell back to legacy ACP v1 `modes` / `models` blocks (rather than `configOptions`),
/// so the client knows whether to use `session/set_mode` / `session/set_model`.
pub(super) fn legacy_option_kinds(said: &Value) -> (bool, bool) {
    let config = said["configOptions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let has_config = |kind: &str| {
        config.iter().any(|declared| {
            declared["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(kind))
                || declared["category"].as_str().is_some_and(|cat| cat.eq_ignore_ascii_case(kind))
        })
    };
    let modes = !has_config("mode") && legacy_modes(&said["modes"]).is_some();
    let models = !has_config("model") && legacy_models(&said["models"]).is_some();
    (modes, models)
}

fn legacy_modes(modes: &Value) -> Option<AgentOption> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let available = modes["availableModes"].as_array()?;
    let choices: Vec<OptionChoice> = available
        .iter()
        .filter_map(|entry| {
            let value = entry["id"].as_str().or_else(|| entry["value"].as_str())?.trim();
            (!value.is_empty()).then(|| OptionChoice {
                name: Some(text(&entry["name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| value.to_owned()),
                about: text(&entry["description"]),
                value: value.to_owned(),
            })
        })
        .collect();
    (!choices.is_empty()).then(|| AgentOption {
        id: "mode".to_owned(),
        name: "Mode".to_owned(),
        about: String::new(),
        category: "mode".to_owned(),
        choices,
        current: text(&modes["currentModeId"]),
        chosen: String::new(),
    })
}

fn legacy_models(models: &Value) -> Option<AgentOption> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let available = models["availableModels"].as_array()?;
    let choices: Vec<OptionChoice> = available
        .iter()
        .filter_map(|entry| {
            let value =
                entry["modelId"].as_str().or_else(|| entry["id"].as_str()).or_else(|| entry["value"].as_str())?.trim();
            (!value.is_empty()).then(|| OptionChoice {
                name: Some(text(&entry["name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| value.to_owned()),
                about: text(&entry["description"]),
                value: value.to_owned(),
            })
        })
        .collect();
    (!choices.is_empty()).then(|| AgentOption {
        id: "model".to_owned(),
        name: "Model".to_owned(),
        about: String::new(),
        category: "model".to_owned(),
        choices,
        current: text(&models["currentModelId"]),
        chosen: String::new(),
    })
}

/// The active mode id carried by a `current_mode_update` session notification.
pub(super) fn current_mode_update(update: &Value) -> Option<String> {
    if update["sessionUpdate"] != "current_mode_update" {
        return None;
    }
    let id = update["currentModeId"].as_str().or_else(|| update["modeId"].as_str())?.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

const LONGEST_NAME: usize = 80;

pub(super) fn session_name(update: &Value) -> Option<String> {
    if update["sessionUpdate"] != "session_info_update" {
        return None;
    }
    let words: Vec<&str> = update["title"].as_str()?.split_whitespace().collect();
    let name = words.join(" ");
    let name = name.trim_matches(|letter: char| matches!(letter, '"' | '\u{201c}' | '\u{201d}' | '.')).trim();
    match name.char_indices().nth(LONGEST_NAME) {
        _ if name.is_empty() => None,
        Some((cut, _)) => Some(format!("{}\u{2026}", name[..cut].trim_end())),
        None => Some(name.to_owned()),
    }
}

pub(super) fn point(update: &Value) -> Option<Point> {
    if update["sessionUpdate"] != "cursor_update" {
        return None;
    }
    let cursor = update["cursorId"].as_str().filter(|cursor| !cursor.is_empty())?;
    let can = &update["capabilities"];
    let point = Point { cursor: cursor.to_owned(), fork: can["fork"].is_object(), rewind: can["rewind"].is_object() };
    (point.fork || point.rewind).then_some(point)
}

fn before_said(update: &Value) -> Option<&str> {
    let anchor = &update["anchor"];
    (anchor["type"] == "user_message" && anchor["position"] == "before").then(|| anchor["messageId"].as_str())?
}

#[derive(Default)]
pub(super) struct Replay {
    said: Vec<(String, String)>,
    points: HashMap<String, Point>,
}

impl Replay {
    pub(super) fn hear(&mut self, update: &Value) {
        if update["sessionUpdate"] == "user_message_chunk"
            && let (Some(id), Some(text)) = (update["messageId"].as_str(), update["content"]["text"].as_str())
        {
            match self.said.iter_mut().find(|(known, _)| known == id) {
                Some((_, said)) => said.push_str(text),
                None => self.said.push((id.to_owned(), text.to_owned())),
            }
        }
        if let (Some(point), Some(id)) = (point(update), before_said(update)) {
            self.points.insert(id.to_owned(), point);
        }
    }

    pub(super) fn points(mut self, unsaid: &str) -> Vec<(String, Point)> {
        let said = self.said.into_iter().filter(|(_, text)| text.trim() != unsaid);
        said.filter_map(|(id, text)| Some((text, self.points.remove(&id)?))).collect()
    }
}

pub(super) fn predicted(update: &Value) -> Option<Option<String>> {
    if update["sessionUpdate"] != "prompt_suggestions_update" {
        return None;
    }
    let first = update["suggestions"].as_array().and_then(|all| all.first());
    let text = first.and_then(|first| first["prompt"].as_array()).map(|blocks| {
        blocks.iter().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join(" ").trim().to_owned()
    });
    Some(text.filter(|text| !text.is_empty()))
}

fn compaction_id(update: &Value) -> String {
    update["compactionId"].as_str().map(str::trim).filter(|id| !id.is_empty()).unwrap_or("compact").to_owned()
}

pub(super) fn extract_compaction_summary(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.trim().to_owned();
    }
    let Some(blocks) = value.as_array() else { return String::new() };
    let mut parts = Vec::new();
    for block in blocks {
        if let Some(text) = block["text"].as_str().or_else(|| block["content"]["text"].as_str()) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    parts.join("\n\n")
}

fn parse_usage_object(obj: &Value, updated_ms: u64) -> Option<ContextUsage> {
    let used = obj["used"].as_u64().or_else(|| obj["usedTokens"].as_u64())?;
    let size = obj["size"].as_u64().or_else(|| obj["contextWindow"].as_u64()).unwrap_or(0);
    let (cost_micro, currency) = if let Some(cost) = obj["cost"].as_object() {
        let micro = cost
            .get("amount")
            .and_then(Value::as_f64)
            .filter(|amount| amount.is_finite() && *amount >= 0.0)
            .map(|amount| (amount * 1_000_000.0).round() as u64);
        let cur =
            cost.get("currency").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty()).map(str::to_owned);
        (micro, cur)
    } else {
        (None, None)
    };
    Some(ContextUsage { used, size, cost_micro, currency, updated_ms })
}

/// Extracts real-time context window utilization from an ACP `usage_update` session notification.
pub(super) fn context_usage(update: &Value, updated_ms: u64) -> Option<ContextUsage> {
    if update["sessionUpdate"] != "usage_update" {
        return None;
    }
    parse_usage_object(update, updated_ms)
}

/// Extracts context window utilization from a `session/prompt` or `session/compact` result when it
/// carries explicit context `used` (and optional `size`) fields.
pub(super) fn prompt_usage(ended: &Value, updated_ms: u64) -> Option<ContextUsage> {
    parse_usage_object(&ended["usage"], updated_ms)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_replay_gives_each_message_it_can_go_back_before_with_its_words_and_skips_alton_s_own_questions() {
        let said = |id: &str, text: &str| json!({ "sessionUpdate": "user_message_chunk", "messageId": id, "content": { "type": "text", "text": text } });
        let point = |id: &str| {
            json!({ "sessionUpdate": "cursor_update", "cursorId": format!("before:{id}"),
                "capabilities": { "fork": {}, "rewind": {} },
                "anchor": { "type": "user_message", "messageId": id, "position": "before" } })
        };
        let mut replay = super::Replay::default();
        for update in [
            said("a", "Fix the tides"),
            said("b", "Guess what they say next"),
            point("b"),
            said("c", "Now the "),
            said("c", "moon"),
            point("c"),
        ] {
            replay.hear(&update);
        }
        let points = replay.points("Guess what they say next");
        assert_eq!(points.len(), 1);
        assert_eq!((points[0].0.as_str(), points[0].1.cursor.as_str()), ("Now the moon", "before:c"));
        assert!(points[0].1.fork && points[0].1.rewind);
    }

    use super::*;

    #[test]
    fn the_names_codex_gives_its_thoughts_are_steps_and_a_thought_with_none_is_not() {
        let mut turn = Turn::default();
        let thought =
            |text: &str| json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": text } });
        let mut shown = Vec::new();
        for text in [
            "**Checking requ",
            "ired guidance**\n\nI need to look at the **AGENTS.md** first.",
            "\n\n**Reading the docs**\n\nThen",
        ] {
            shown.extend(turn.shown(&thought(text)));
        }
        assert_eq!(
            shown,
            vec![
                Shown::Busy(Some(THINKING.to_owned())),
                Shown::Step("Checking required guidance".to_owned()),
                Shown::Busy(None),
                Shown::Step("Reading the docs".to_owned())
            ]
        );
        assert!(turn.shown(&thought("I should read the file before I change it.")).is_empty());
        assert_eq!(turn.message(), "");
    }

    #[test]
    fn the_name_an_agent_gives_its_session_is_one_plain_line() {
        let info = |title: Value| json!({ "sessionUpdate": "session_info_update", "title": title });
        assert_eq!(session_name(&info(json!("Fix the tax totals"))).as_deref(), Some("Fix the tax totals"));
        assert_eq!(
            session_name(&info(json!("  \u{201c}Fix the\n tax totals.\u{201d} "))).as_deref(),
            Some("Fix the tax totals")
        );
        assert_eq!(session_name(&info(json!("   "))), None);
        assert_eq!(session_name(&info(Value::Null)), None);
        assert_eq!(session_name(&json!({ "sessionUpdate": "session_info_update", "_meta": {} })), None);
        assert_eq!(session_name(&json!({ "sessionUpdate": "plan", "title": "Fix the tax totals" })), None);
        let long = session_name(&info(json!("word ".repeat(40)))).unwrap();
        assert!(long.ends_with('\u{2026}') && long.chars().count() <= LONGEST_NAME + 1, "{long}");
    }

    #[test]
    fn a_call_named_in_an_update_becomes_one_step() {
        let mut turn = Turn::default();
        let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit", "kind": "edit", "rawInput": {}, "status": "pending" });
        assert_eq!(turn.step(&open), None);
        let named = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Edit calc.py", "rawInput": { "file_path": "/repo/calc.py" } });
        assert_eq!(turn.step(&named).as_deref(), Some("Edit calc.py"));
        let more = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Edit calc.py", "status": "completed" });
        assert_eq!(turn.step(&more), None);
    }

    #[test]
    fn a_command_reads_as_what_it_is_for() {
        let mut turn = Turn::default();
        let recorded = [
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call", "name": "Bash", "rawInput": {}, "status": "pending", "title": "Terminal", "kind": "execute" }),
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "rawInput": { "command": "cd /code/tide-tables && ls -la && cat README* && echo ---- && cat tides.csv" }, "title": "cd /code/tide-tables && ls -la && cat README* && echo ---- && cat tides.csv" }),
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "rawInput": { "command": "ls -la && cat README* && echo ---- && cat tides.csv", "description": "List files and show README and tides.csv" }, "title": "ls -la && cat README* && echo ---- && cat tides.csv" }),
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update" }),
            json!({ "toolCallId": "toolu_01Vnn", "sessionUpdate": "tool_call_update", "status": "completed" }),
        ];
        let steps: Vec<String> = recorded.iter().filter_map(|update| turn.step(update)).collect();
        assert_eq!(steps, ["List files and show README and tides.csv"]);
    }

    #[test]
    fn a_command_with_no_purpose_is_said_to_be_run_and_a_long_one_is_cut() {
        let mut turn = Turn::default();
        let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Terminal", "kind": "execute", "rawInput": {} });
        assert_eq!(turn.step(&open), None);
        let named = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "python3 -m unittest", "rawInput": { "command": "python3 -m unittest" } });
        assert_eq!(turn.step(&named), None);
        let going = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "in_progress" });
        assert_eq!(turn.step(&going).as_deref(), Some("Run python3 -m unittest"));
        let long = format!("cargo test {}", "--package one ".repeat(20));
        let at_once = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": long, "kind": "execute", "rawInput": { "command": long } });
        let shown = turn.step(&at_once).unwrap();
        assert!(
            shown.starts_with("Run cargo test --package one")
                && shown.ends_with('…')
                && shown.chars().count() <= STEP + 1,
            "{shown}"
        );
    }

    #[test]
    fn a_picture_a_tool_gives_back_is_shown_once_with_the_file_it_was_read_from() {
        let mut turn = Turn::default();
        let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read shot.png", "kind": "read", "rawInput": { "file_path": "/code/out/shot.png" } });
        assert_eq!(turn.shown(&read), [Shown::Step("Read shot.png".to_owned())]);
        let image =
            json!({ "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": "iVBORw==" } });
        let done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [image] });
        let picture = super::super::Picture {
            kind: "image/png".to_owned(),
            bytes: vec![0x89, b'P', b'N', b'G'],
            read: Some("/code/out/shot.png".to_owned()),
        };
        assert_eq!(turn.shown(&done), [Shown::Picture(picture)]);
        assert_eq!(turn.shown(&done), [], "a picture is not shown again");
    }

    #[test]
    fn a_picture_codex_views_by_its_path_is_taken_from_the_file_at_once_and_a_link_to_other_files_is_not() {
        let folder = std::env::temp_dir().join(format!("alton-viewed-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let shot = folder.join("screen shot.png");
        std::fs::write(&shot, [0x89, b'P', b'N', b'G']).unwrap();
        let notes = folder.join("notes.txt");
        std::fs::write(&notes, "tides").unwrap();
        let path = shot.to_string_lossy().into_owned();
        let viewed = |id: &str, uri: &str| {
            let link = json!({ "type": "content", "content": { "type": "resource_link", "name": uri, "uri": uri } });
            json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": format!("View Image {uri}"), "kind": "read",
                "status": "completed", "rawInput": { "path": uri }, "content": [link] })
        };
        let picture = super::super::Picture {
            kind: "image/png".to_owned(),
            bytes: vec![0x89, b'P', b'N', b'G'],
            read: Some(path.clone()),
        };
        let mut turn = Turn::default();
        let shown = turn.shown(&viewed("v1", &path));
        assert_eq!(shown.last(), Some(&Shown::Picture(picture.clone())), "{shown:?}");
        let address = crate::attached::address(&shot);
        assert!(turn.shown(&viewed("v2", &address)).contains(&Shown::Picture(picture)));
        let other = turn.shown(&viewed("v3", &notes.to_string_lossy()));
        assert!(!other.iter().any(|shown| matches!(shown, Shown::Picture(_))), "{other:?}");
        let gone = turn.shown(&viewed("v4", &folder.join("gone.png").to_string_lossy()));
        assert!(!gone.iter().any(|shown| matches!(shown, Shown::Picture(_))), "{gone:?}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_picture_given_whole_is_not_shown_again_from_the_file_it_names() {
        let mut turn = Turn::default();
        let image =
            json!({ "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": "iVBORw==" } });
        let link = json!({ "type": "content", "content": { "type": "resource_link", "name": "/tmp/x.png", "uri": "/tmp/x.png" } });
        let (uri, path) = if cfg!(windows) {
            ("file:///C:/code/out/plot.png", r"C:\code\out\plot.png")
        } else {
            ("file:///code/out/plot.png", "/code/out/plot.png")
        };
        let embedded = json!({ "type": "content", "content": { "type": "resource",
            "resource": { "uri": uri, "mimeType": "image/png", "blob": "iVBORw==" } } });
        let done = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Plot", "kind": "other",
            "status": "completed", "content": [image, link, embedded] });
        let pictures: Vec<Option<String>> = turn
            .shown(&done)
            .into_iter()
            .filter_map(|shown| match shown {
                Shown::Picture(picture) => Some(picture.read),
                _ => None,
            })
            .collect();
        assert_eq!(pictures, [None, Some(path.to_owned())]);
    }

    #[test]
    fn a_call_never_named_shows_as_it_was_opened_and_a_tool_search_never_shows() {
        let mut turn = Turn::default();
        let open = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Fetch", "kind": "fetch", "rawInput": {} });
        assert_eq!(turn.step(&open), None);
        let done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" });
        assert_eq!(turn.step(&done).as_deref(), Some("Fetch"));
        let search = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "ToolSearch", "kind": "other", "rawInput": {} });
        assert_eq!(turn.step(&search), None);
        let found = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "completed" });
        assert_eq!(turn.step(&found), None);
    }

    #[test]
    fn the_plan_entry_in_progress_is_a_step_once() {
        let mut turn = Turn::default();
        let plan = json!({ "sessionUpdate": "plan", "entries": [
            { "content": "Find every use of postcode", "status": "completed" },
            { "content": "Rename the field", "status": "in_progress" },
            { "content": "Run the tests", "status": "pending" } ] });
        assert_eq!(turn.step(&plan).as_deref(), Some("Rename the field"));
        assert_eq!(turn.step(&plan), None);
    }

    #[test]
    fn a_to_do_list_is_shown_whole_each_time_it_changes() {
        let mut turn = Turn::default();
        let list = |second: &str| {
            json!({ "sessionUpdate": "plan", "entries": [
                { "content": "Find every use of postcode", "status": "completed" },
                { "content": "Rename the field", "status": second },
                { "content": "Run the tests", "status": "pending" } ] })
        };
        let item = |text: &str, state| Todo { text: text.to_owned(), state };
        let shown = turn.shown(&list("in_progress"));
        assert_eq!(
            shown[0],
            Shown::Todos(vec![
                item("Find every use of postcode", TodoState::Done),
                item("Rename the field", TodoState::Going),
                item("Run the tests", TodoState::Waiting),
            ])
        );
        assert_eq!(shown[1], Shown::Step("Rename the field".to_owned()));
        assert_eq!(turn.shown(&list("in_progress")), [], "the same list again shows nothing");
        let done = turn.shown(&list("completed"));
        assert!(matches!(&done[..], [Shown::Todos(items)] if items[1].state == TodoState::Done));
    }

    #[test]
    fn the_steps_antigravity_keeps_with_its_own_tool_are_its_to_dos_and_the_call_no_step() {
        let mut turn = Turn::default();
        let steps = |second: &str| {
            json!({ "steps": [
                { "status": "done", "title": "Create a.txt" },
                { "status": second, "title": "Create b.txt" },
                { "status": "pending", "title": "List the folder" } ] })
        };
        let call = |kind: &str, status: &str, second: &str| {
            json!({ "sessionUpdate": kind, "toolCallId": "call_11128023967374919546", "name": "update_steps",
                "args": steps(second), "status": status, "kind": "other", "title": "Run update_steps",
                "rawInput": steps(second) })
        };
        let item = |text: &str, state| Todo { text: text.to_owned(), state };
        assert_eq!(
            turn.shown(&call("tool_call", "in_progress", "in_progress")),
            [
                Shown::Todos(vec![
                    item("Create a.txt", TodoState::Done),
                    item("Create b.txt", TodoState::Going),
                    item("List the folder", TodoState::Waiting),
                ]),
                Shown::Step("Create b.txt".to_owned()),
            ]
        );
        assert_eq!(turn.shown(&call("tool_call_update", "completed", "in_progress")), []);
        let bare = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call_11128023967374919546",
            "name": "update_steps", "status": "completed", "kind": "other", "title": "Run update_steps" });
        assert_eq!(turn.shown(&bare), []);
        let done = turn.shown(&call("tool_call", "in_progress", "done"));
        assert!(matches!(&done[..], [Shown::Todos(items)] if items[1].state == TodoState::Done), "{done:?}");
        for (status, state) in [("skipped", TodoState::Skipped), ("failed", TodoState::Failed)] {
            let over = turn.shown(&call("tool_call", "in_progress", status));
            assert!(matches!(&over[..], [Shown::Todos(items)] if items[1].state == state), "{status}: {over:?}");
        }
    }

    #[test]
    fn the_last_message_is_what_was_said_after_the_last_tool() {
        let mut turn = Turn::default();
        let says =
            |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
        assert_eq!(turn.shown(&says("I'll look at the tests first.")), [Shown::Busy(Some(WRITING.into()))]);
        let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read cart.spec.ts", "kind": "read", "rawInput": { "path": "cart.spec.ts" } });
        assert_eq!(
            turn.shown(&read),
            [
                Shown::Said("I'll look at the tests first.".into()),
                Shown::Step("Read cart.spec.ts".into()),
                Shown::Busy(None)
            ]
        );
        let run = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Run it", "kind": "other", "rawInput": { "n": 50 } });
        assert_eq!(turn.shown(&run), [Shown::Step("Run it".into())]);
        turn.shown(&says("The timer was the cause. "));
        turn.shown(&says("It is fixed."));
        assert_eq!(turn.message(), "The timer was the cause. It is fixed.");
    }

    #[test]
    fn a_call_of_altons_own_tool_is_no_step_by_its_title_or_by_its_name() {
        let mut turn = Turn::default();
        let by_title = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "mcp__alton__start_session", "kind": "other", "rawInput": { "computer": "The studio PC" } });
        assert_eq!(turn.shown(&by_title), [Shown::Busy(Some("Working in another session\u{2026}".into()))]);
        let named = json!({ "claudeCode": { "toolName": "mcp__alton__list_computers" } });
        let by_name = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "List computers", "kind": "other", "rawInput": { "all": true }, "_meta": named });
        assert_eq!(turn.shown(&by_name), [Shown::Busy(Some("Looking at your computers\u{2026}".into()))]);
        let lazy_claim = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t3",
            "name": "call_mcp_tool",
            "title": "MCP Tool claim",
            "kind": "other",
            "rawInput": { "ServerName": "alton", "ToolName": "claim", "Arguments": { "what": "the screen", "why": "check UI" } }
        });
        assert_eq!(turn.shown(&lazy_claim), [Shown::Busy(Some("Claiming it\u{2026}".into()))]);
    }

    #[test]
    fn what_the_agent_is_busy_with_between_steps_is_told_once_as_it_changes() {
        let mut turn = Turn::default();
        let says = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Here's the sketch:" } });
        assert_eq!(turn.shown(&says), [Shown::Busy(Some("Writing\u{2026}".into()))]);
        assert_eq!(turn.shown(&says), []);
        let named = json!({ "claudeCode": { "toolName": "mcp__alton__draw" } });
        let draw = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "mcp__alton__draw", "kind": "other", "rawInput": {}, "status": "pending", "_meta": named });
        let drawing = Shown::Busy(Some("Drawing\u{2026}".into()));
        assert_eq!(turn.shown(&draw), [Shown::Said("Here's the sketch:Here's the sketch:".into()), drawing]);
        let titled = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "mcp__alton__draw", "rawInput": { "title": "The dialog" } });
        assert_eq!(turn.shown(&titled), []);
        let drawn = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" });
        assert_eq!(turn.shown(&drawn), [Shown::Busy(Some(WORKING.into()))]);
        let thinks =
            json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Now the" } });
        assert_eq!(turn.shown(&thinks), [Shown::Busy(Some(THINKING.into()))]);
        turn.shown(&says);
        let read = json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Read", "kind": "read", "rawInput": {} });
        assert_eq!(turn.shown(&read)[1..], [Shown::Busy(Some(WORKING.into()))]);
    }

    #[test]
    fn a_call_of_altons_own_tool_as_codex_tells_it_is_no_step_and_is_what_the_agent_is_busy_with_until_it_ends() {
        let mut turn = Turn::default();
        let input = json!({ "server": "alton", "tool": "start_session", "arguments": { "request": "Build it" } });
        let begun = json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "mcp.alton.start_session", "kind": "execute", "status": "in_progress", "rawInput": input });
        assert_eq!(turn.shown(&begun), [Shown::Busy(Some("Working in another session\u{2026}".into()))]);
        let done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "rawInput": input });
        assert_eq!(turn.shown(&done), [Shown::Busy(Some(WORKING.into()))]);
    }

    #[test]
    fn a_call_of_altons_own_tool_ended_while_a_command_runs_leaves_that_command_as_what_goes_on() {
        let mut turn = Turn::default();
        let input = |command: &str, description: &str| json!({ "command": command, "description": description });
        let run = |id: &str, input: Value| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": input["command"], "kind": "execute", "status": "in_progress", "rawInput": input });
        let build = "Build the merged app and run its unit tests";
        assert_eq!(turn.shown(&run("t1", input("cargo test -p alton", build))), [Shown::Step(build.into())]);
        let named = json!({ "claudeCode": { "toolName": "mcp__alton__claim" } });
        let claim = |id: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": "mcp__alton__claim", "kind": "other", "rawInput": { "what": "Alton's target folder" }, "_meta": named });
        turn.shown(&claim("t2"));
        let ended = |id: &str| json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" });
        assert_eq!(turn.shown(&ended("t2")), [Shown::Busy(Some(build.into()))], "the build still runs");
        let check = json!({ "sessionUpdate": "tool_call", "toolCallId": "t3", "title": "cargo clippy", "kind": "execute", "status": "in_progress", "rawInput": { "command": "cargo clippy" } });
        turn.shown(&check);
        turn.shown(&claim("t4"));
        turn.shown(&ended("t4"));
        assert_eq!(turn.shown(&ended("t1")), [Shown::Busy(Some("Waiting for cargo clippy to finish".into()))]);
        assert_eq!(turn.shown(&ended("t3")), [Shown::Busy(Some(WORKING.into()))], "nothing runs any more");
    }

    #[test]
    fn writing_and_thinking_are_over_once_the_words_stop_but_a_tool_goes_on() {
        let mut turn = Turn::default();
        assert_eq!(turn.quiet(), None);
        turn.shown(&json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Here:" } }));
        assert_eq!(turn.quiet(), Some(Shown::Busy(Some(WORKING.into()))));
        assert_eq!(turn.quiet(), None);
        let named = json!({ "claudeCode": { "toolName": "mcp__alton__draw" } });
        turn.shown(&json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Draw", "rawInput": {}, "_meta": named }));
        assert_eq!(turn.quiet(), None);
        let thinks = json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Hmm" } });
        assert_eq!(turn.shown(&thinks), [Shown::Busy(Some(THINKING.into()))]);
        assert_eq!(turn.quiet(), Some(Shown::Busy(Some(WORKING.into()))));
    }

    #[test]
    fn an_agent_gone_quiet_while_a_command_of_its_turn_runs_is_waiting_for_that_command() {
        let mut turn = Turn::default();
        let run = |id: &str, command: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "name": "run_command", "title": command, "kind": "execute", "status": "in_progress", "rawInput": { "CommandLine": command } });
        let says = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Waiting on the build." } });
        turn.shown(&run("t1", "bash tests/shots.sh github"));
        turn.shown(&run("t2", "cargo test -p altond"));
        turn.shown(&says);
        let waiting = |command: &str| Some(Shown::Busy(Some(format!("Waiting for {command} to finish"))));
        assert_eq!(turn.quiet(), waiting("bash tests/shots.sh github"), "the first that still runs");
        turn.shown(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }));
        turn.shown(&says);
        assert_eq!(turn.quiet(), waiting("cargo test -p altond"));
        turn.shown(&json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "failed" }));
        turn.shown(&says);
        assert_eq!(turn.quiet(), Some(Shown::Busy(Some(WORKING.into()))));
    }

    #[test]
    fn antigravitys_tools_for_its_own_work_read_as_what_they_do_and_its_questions_are_no_step() {
        let mut turn = Turn::default();
        let call = |id: &str, name: &str, input: Value| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "name": name, "title": name, "kind": "execute", "status": "in_progress", "rawInput": input });
        let checked = call("t1", "manage_task", json!({ "Action": "status", "TaskId": "c/task-642" }));
        let checking = "Checked on a command it runs in the background";
        assert!(turn.shown(&checked).contains(&Shown::Step(checking.into())));
        let stopped = call("t2", "manage_task", json!({ "Action": "kill", "TaskId": "c/task-642" }));
        assert!(turn.shown(&stopped).contains(&Shown::Step("Stopped a command it ran in the background".into())));
        let asked = call("t3", "ask_question", json!({ "questions": "[]" }));
        assert!(!turn.shown(&asked).iter().any(|shown| matches!(shown, Shown::Step(_))));
        let summed = call("t4", "run_command", json!({ "CommandLine": "ls -la", "toolSummary": "List the files" }));
        assert!(turn.shown(&summed).contains(&Shown::Step("List the files".into())));
    }

    #[test]
    fn while_it_plans_an_agent_with_no_always_of_its_own_is_given_altons_after_its_allow() {
        let asked = |options: Value| {
            let call = json!({ "toolCallId": "t1", "title": "ls -la", "kind": "execute" });
            request(&json!({ "toolCall": call, "options": options }), 1)
        };
        let names = |request: Request| request.choices.into_iter().map(|choice| choice.name).collect::<Vec<_>>();
        let antigravity = json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]);
        assert_eq!(names(while_planning(asked(antigravity))), ["Allow", "Allow all while it plans", "Deny"]);
        let claude = json!([
            { "optionId": "allow", "name": "Yes", "kind": "allow_once" },
            { "optionId": "always", "name": "Yes, and don't ask again for ls", "kind": "allow_always" },
            { "optionId": "reject", "name": "No", "kind": "reject_once" }
        ]);
        assert_eq!(names(while_planning(asked(claude))), ["Yes", "Yes, and don't ask again for ls", "No"]);
        assert_eq!(allow_once(&json!({ "options": [{ "optionId": "go", "kind": "allow_once" }] })), Some(&json!("go")));
    }

    #[test]
    fn a_call_altons_tool_owns_by_its_id_is_its_own_from_then_on_and_one_its_name_hid_is_told() {
        let mut turn = Turn::default();
        let drawing = "Drawing\u{2026}";
        assert_eq!(turn.ours("early", drawing), None);
        let call = |id: &str, title: &str| json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "other", "rawInput": { "title": "A circle" } });
        assert_eq!(turn.shown(&call("early", "Draw a picture")), [Shown::Busy(Some(drawing.into()))]);
        assert_eq!(
            turn.shown(&call("late", "Draw a picture")),
            [Shown::Step("Draw a picture".into()), Shown::Busy(None)]
        );
        assert_eq!(turn.ours("late", drawing).as_deref(), Some("Draw a picture"));
        turn.shown(&call("named", "mcp__alton__draw"));
        assert_eq!(turn.ours("named", drawing), None);
    }

    #[test]
    fn a_sessions_sentence_is_the_opening_of_the_message() {
        assert_eq!(
            opening("**Fixed.** The timer in `cart.spec.ts` was the cause. I ran it 50 times.\n\n- one\n- two"),
            "Fixed. The timer in cart.spec.ts was the cause."
        );
        assert_eq!(
            opening("## Summary\n\nIt uses v2.1 of the API. No changes were needed. More."),
            "It uses v2.1 of the API. No changes were needed."
        );
        assert_eq!(opening("# Only a heading"), "Only a heading");
        assert_eq!(opening("One line with no full stop"), "One line with no full stop");
        assert_eq!(opening(""), "");
        assert!(opening(&"word ".repeat(100)).chars().count() <= SENTENCE + 1);
    }

    #[test]
    fn a_prediction_is_the_first_suggestion_and_an_empty_list_withdraws_it() {
        let says = json!({ "sessionUpdate": "prompt_suggestions_update", "suggestions": [{ "prompt": [{ "type": "text", "text": " Add Thursday's times " }] }] });
        assert_eq!(predicted(&says), Some(Some("Add Thursday's times".into())));
        let withdraws = json!({ "sessionUpdate": "prompt_suggestions_update", "suggestions": [] });
        assert_eq!(predicted(&withdraws), Some(None));
        assert_eq!(predicted(&json!({ "sessionUpdate": "plan", "entries": [] })), None);
    }

    #[test]
    fn summing_up_a_long_agent_session_emits_structured_compaction_updates() {
        let mut turn = Turn::default();
        turn.shown(
            &json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Before." } }),
        );
        let begun = json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "in_progress" });
        assert_eq!(
            turn.shown(&begun),
            [
                Shown::Said("Before.".into()),
                Shown::Compaction(super::super::CompactionEvent {
                    id: "c1".into(),
                    status: CompactionStatus::InProgress,
                    trigger: CompactionTrigger::Auto,
                    summary: String::new(),
                    error: None,
                }),
                Shown::Busy(Some(COMPACTING.into())),
            ]
        );
        let chunk_a = json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c1", "content": { "type": "text", "text": "The person " } });
        let chunk_b = json!({ "sessionUpdate": "compaction_summary_chunk", "compactionId": "c1", "content": { "type": "text", "text": "asked for tides." } });
        assert_eq!(turn.shown(&chunk_a), []);
        assert_eq!(turn.shown(&chunk_b), []);
        let done = json!({ "sessionUpdate": "compaction_update", "compactionId": "c1", "status": "completed" });
        assert_eq!(
            turn.shown(&done),
            [
                Shown::Compaction(super::super::CompactionEvent {
                    id: "c1".into(),
                    status: CompactionStatus::Completed,
                    trigger: CompactionTrigger::Auto,
                    summary: "The person asked for tides.".into(),
                    error: None,
                }),
                Shown::Busy(None),
            ]
        );
        assert_eq!(turn.message(), "");
        let explicit = json!({
            "sessionUpdate": "compaction_update",
            "compactionId": "c2",
            "status": "completed",
            "summary": [{ "type": "text", "text": "Explicit summary." }]
        });
        assert_eq!(
            turn.shown(&explicit),
            [Shown::Compaction(super::super::CompactionEvent {
                id: "c2".into(),
                status: CompactionStatus::Completed,
                trigger: CompactionTrigger::Auto,
                summary: "Explicit summary.".into(),
                error: None,
            })]
        );
        let failed = json!({ "sessionUpdate": "compaction_update", "compactionId": "c3", "status": "failed", "error": "Not enough messages to compact." });
        assert_eq!(
            turn.shown(&failed),
            [Shown::Compaction(super::super::CompactionEvent {
                id: "c3".into(),
                status: CompactionStatus::Failed,
                trigger: CompactionTrigger::Auto,
                summary: String::new(),
                error: Some("Not enough messages to compact.".into()),
            })]
        );
        let called_off = json!({ "sessionUpdate": "compaction_update", "compactionId": "c4", "status": "cancelled" });
        assert_eq!(
            turn.shown(&called_off),
            [Shown::Compaction(super::super::CompactionEvent {
                id: "c4".into(),
                status: CompactionStatus::Cancelled,
                trigger: CompactionTrigger::Auto,
                summary: String::new(),
                error: None,
            })]
        );
    }

    #[test]
    fn context_usage_parses_acp_usage_update_and_cost() {
        let update = json!({
            "sessionUpdate": "usage_update",
            "used": 142_500,
            "size": 200_000,
            "cost": { "amount": 0.0425, "currency": "USD" }
        });
        assert_eq!(
            context_usage(&update, 999),
            Some(ContextUsage {
                used: 142_500,
                size: 200_000,
                cost_micro: Some(42_500),
                currency: Some("USD".into()),
                updated_ms: 999,
            })
        );
        assert_eq!(context_usage(&json!({ "sessionUpdate": "plan", "entries": [] }), 999), None);
        let ended = json!({ "stopReason": "end_turn", "usage": { "used": 31_000, "size": 200_000 } });
        assert_eq!(
            prompt_usage(&ended, 1000),
            Some(ContextUsage { used: 31_000, size: 200_000, cost_micro: None, currency: None, updated_ms: 1000 })
        );
        // Per-turn token counters without context window size/used are ignored so we don't confuse
        // cumulative turn tokens with active context occupancy.
        let turn_only = json!({ "stopReason": "end_turn", "usage": { "inputTokens": 500, "outputTokens": 120 } });
        assert_eq!(prompt_usage(&turn_only, 1000), None);
    }

    #[test]
    fn a_notice_is_a_moment_of_the_work_and_never_part_of_the_agents_words() {
        let mut turn = Turn::default();
        let says =
            |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
        turn.shown(&says("I found two places "));
        let warned = json!({ "sessionUpdate": "notice", "severity": "warning", "title": "Codex could not update marketplace `brooks-lint-marketplace`: git clone timed out after 30s" });
        let moment = "Codex could not update marketplace brooks-lint-marketplace: git clone timed out after 30s";
        assert_eq!(turn.shown(&warned), [Shown::Moment(moment.into())]);
        turn.shown(&says("where the code breaks a promise."));
        assert_eq!(turn.message(), "I found two places where the code breaks a promise.");
        let told = json!({ "sessionUpdate": "notice", "severity": "info", "title": "Model rerouted:", "description": "Switched to gpt-5.5-mini." });
        assert_eq!(turn.shown(&told), [Shown::Moment("Model rerouted: Switched to gpt-5.5-mini.".into())]);
        assert_eq!(turn.shown(&json!({ "sessionUpdate": "notice", "severity": "info", "title": " " })), []);
    }

    #[test]
    fn a_request_keeps_the_agents_own_choices() {
        let asked = json!({
            "toolCall": { "toolCallId": "toolu_01Fji", "rawInput": { "command": "echo y > asked.txt", "description": "Create asked.txt containing y" }, "title": "echo y > asked.txt", "kind": "execute" },
            "options": [
                { "optionId": "allow-once", "name": "Yes", "kind": "allow_once" },
                { "optionId": "allow-with-updates", "name": "Yes, and allow access to repo-a/ and echo y * commands", "kind": "allow_always" },
                { "optionId": "reject", "name": "No", "kind": "reject_once" },
                { "optionId": "later", "name": "Ask me later", "kind": "a_kind_added_since" }
            ]
        });
        let request = request(&asked, 1);
        assert_eq!((request.id.as_str(), request.title.as_str()), ("toolu_01Fji", "Create asked.txt containing y"));
        assert_eq!(request.what.as_deref(), Some("echo y > asked.txt"));
        let kinds: Vec<_> = request.choices.iter().map(|choice| choice.kind).collect();
        assert_eq!(kinds, [ChoiceKind::AllowOnce, ChoiceKind::AllowAlways, ChoiceKind::RejectOnce, ChoiceKind::Other]);
        assert_eq!(request.choices[1].name, "Yes, and allow access to repo-a/ and echo y * commands");
        let antigravity = json!({
            "toolCall": { "sessionUpdate": "tool_call", "toolCallId": "call_9233697534692621528", "name": "run_command",
                "status": "pending", "kind": "execute", "title": "ls -la",
                "rawInput": { "CommandLine": "ls -la", "WaitMsBeforeAsync": 5000, "toolSummary": "List workspace directory contents" } },
            "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }, { "optionId": "deny", "name": "Deny", "kind": "reject_once" }]
        });
        let agy = super::request(&antigravity, 2);
        assert_eq!((agy.title.as_str(), agy.what.as_deref()), ("List workspace directory contents", Some("ls -la")));
        let edit = json!({
            "toolCall": { "toolCallId": "call_7", "name": "edit_file", "kind": "edit",
                "title": "File ../../../../.alton/worktrees/w98/Alton/src/screens/tray.rs",
                "rawInput": { "Path": "/srv/.alton/worktrees/w98/Alton/src/screens/tray.rs" } },
            "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
        });
        let edits = super::request(&edit, 3);
        assert_eq!(edits.what.as_deref(), Some("Edit /srv/.alton/worktrees/w98/Alton/src/screens/tray.rs"));
        let read = json!({ "toolCall": { "name": "view_file", "kind": "read", "title": "File src/main.rs" } });
        assert_eq!(super::request(&read, 5).what.as_deref(), Some("Read src/main.rs"));
        let home = std::path::Path::new("/srv");
        assert_eq!(homely("/srv/.alton/w98/a.rs", Some(home)), "~/.alton/w98/a.rs");
        assert_eq!(homely("/elsewhere/a.rs", Some(home)), "/elsewhere/a.rs");
        let bare = super::request(&json!({ "options": [] }), 4);
        assert_eq!((bare.id.as_str(), bare.title.as_str(), bare.what), ("r4", "It asks to be allowed this.", None));
    }

    #[test]
    fn a_read_only_role_takes_the_mode_in_which_the_agent_asks() {
        let mode = |value: &str| OptionChoice { value: value.into(), name: value.into(), about: String::new() };
        let offered = |choices: &[&str], current: &str| AgentOption {
            id: "mode".into(),
            name: "Mode".into(),
            choices: choices.iter().map(|value| mode(value)).collect(),
            current: current.into(),
            ..AgentOption::default()
        };
        let claude = offered(&["default", "acceptEdits", "plan", "bypassPermissions"], "bypassPermissions");
        assert_eq!(asking_mode(&[claude]), Some(("mode".into(), "default".into())));
        let codex = offered(&["read-only", "auto", "full-access"], "full-access");
        assert_eq!(asking_mode(&[codex]), Some(("mode".into(), "read-only".into())));
        assert_eq!(asking_mode(&[offered(&["auto", "plan"], "auto")]), None);
    }

    #[test]
    fn antigravitys_modes_answer_the_plan_it_asks_about_in_words_auto_mode_first() {
        let mode =
            |value: &str, name: &str| OptionChoice { value: value.into(), name: name.into(), about: String::new() };
        let modes = AgentOption {
            id: "mode".into(),
            name: "Mode".into(),
            choices: vec![
                mode("default", "Default"),
                mode("accept-edits", "Accept Edits"),
                mode("auto", "Auto"),
                mode("plan", "Plan"),
            ],
            current: "plan".into(),
            ..AgentOption::default()
        };
        assert_eq!(planning(std::slice::from_ref(&modes)).map(|option| option.id.as_str()), Some("mode"));
        let asked = approval("# Plan: Add notes.md\n\nOne line.", &modes, 3);
        let offered: Vec<(&str, &str, ChoiceKind)> =
            asked.choices.iter().map(|choice| (choice.id.as_str(), choice.name.as_str(), choice.kind)).collect();
        assert_eq!(
            offered,
            [
                ("auto", "Yes, and use auto mode", ChoiceKind::AllowAlways),
                ("accept-edits", "Yes, and auto-accept edits", ChoiceKind::AllowAlways),
                ("default", "Yes, manually approve edits", ChoiceKind::AllowOnce),
                (KEEP_PLANNING, "No, keep planning", ChoiceKind::RejectOnce)
            ]
        );
        assert_eq!(
            (asked.id.as_str(), asked.title.as_str(), asked.what.as_deref()),
            ("plan-3", PLANNED, Some("Add notes.md"))
        );
        let working = AgentOption { current: "default".into(), ..modes };
        assert!(planning(&[working]).is_none(), "out of plan mode, a plan written is only kept");
    }

    #[test]
    fn the_plan_antigravity_writes_for_review_is_kept_once_written_and_is_no_step() {
        // As agy 1.5.20 writes its plan in plan mode, then asks for approval in words.
        let plan = "# Add `notes.md` to Workspace\n\n## Goal Description\nCreate a new file named `notes.md`.\n";
        let input = json!({ "ArtifactMetadata": { "RequestFeedback": true, "Summary": "Implementation plan to create notes.md", "UserFacing": true },
            "Content": plan, "Overwrite": true, "Path": "/Users/ada/.gemini/antigravity-cli/brain/03ca/implementation_plan.md" });
        let write = |status: &str| {
            json!({ "sessionUpdate": if status == "in_progress" { "tool_call" } else { "tool_call_update" },
                "toolCallId": "call_2544", "name": "write_file", "status": status, "kind": "edit",
                "title": "File ../../../Users/ada/.gemini/antigravity-cli/brain/03ca/implementation_plan.md", "rawInput": input })
        };
        let mut turn = Turn::default();
        let shown: Vec<Shown> = [write("in_progress"), write("completed"), write("completed")]
            .iter()
            .flat_map(|update| turn.shown(update))
            .filter(|shown| !matches!(shown, Shown::Busy(_)))
            .collect();
        assert_eq!(shown, [Shown::Proposal(plan.trim().to_owned())]);
        let walkthrough = json!({ "sessionUpdate": "tool_call", "toolCallId": "call_9", "name": "write_file", "status": "completed",
            "kind": "edit", "title": "File walkthrough.md",
            "rawInput": { "ArtifactMetadata": { "RequestFeedback": false, "UserFacing": true }, "Content": "Done." } });
        assert_eq!(Turn::default().shown(&walkthrough)[0], Shown::Step("Write walkthrough.md +1".to_owned()));
    }

    #[test]
    fn antigravity_file_operations_show_their_verb_and_line_changes() {
        let mut turn = Turn::default();
        let read = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "read_file",
            "status": "in_progress", "kind": "read", "title": "File scripts/publish.sh",
            "rawInput": { "Path": "/repo/scripts/publish.sh" }
        });
        assert_eq!(turn.shown(&read), [Shown::Step("Read scripts/publish.sh".to_owned())]);

        let edit = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c2", "name": "edit_file",
            "status": "in_progress", "kind": "edit", "title": "File src/main.rs",
            "rawInput": {
                "Path": "/repo/src/main.rs",
                "Target": "fn main() {\n    old_line();\n}\n",
                "Replacement": "fn main() {\n    new_one();\n    new_two();\n}\n"
            }
        });
        assert_eq!(turn.shown(&edit), [Shown::Step("Edit src/main.rs +2 -1".to_owned())]);

        let multi = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c3", "name": "edit_file",
            "status": "in_progress", "kind": "edit", "title": "File src/lib.rs",
            "rawInput": {
                "Path": "/repo/src/lib.rs",
                "Edits": [
                    { "Target": "a\nb\n", "Replacement": "a\nb\nc\n" },
                    { "Target": "x\ny\n", "Replacement": "x\n" }
                ]
            }
        });
        assert_eq!(turn.shown(&multi), [Shown::Step("Edit src/lib.rs +1 -1".to_owned())]);

        let append = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c4", "name": "write_file",
            "status": "in_progress", "kind": "edit", "title": "File notes.md",
            "rawInput": { "Path": "/repo/notes.md", "Append": true, "Content": "line 1\nline 2\n" }
        });
        assert_eq!(turn.shown(&append), [Shown::Step("Append notes.md +2".to_owned())]);

        let delete = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c5", "name": "delete_file",
            "status": "in_progress", "kind": "delete", "title": "File old.rs",
            "rawInput": { "Path": "/repo/old.rs" }
        });
        assert_eq!(turn.shown(&delete), [Shown::Step("Delete old.rs".to_owned())]);

        let diff_content = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c6", "name": "write_file",
            "status": "completed", "kind": "edit", "title": "File Cargo.toml",
            "rawInput": { "Path": "/repo/Cargo.toml", "Overwrite": true, "Content": "a\nb\nc\n" },
            "content": [{ "type": "diff", "path": "Cargo.toml", "oldText": "a\nold\nc\n", "newText": "a\nb\nc\n" }]
        });
        assert_eq!(turn.shown(&diff_content), [Shown::Step("Write Cargo.toml +1 -1".to_owned())]);

        let bare_file = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c7", "name": "edit_file",
            "status": "in_progress", "kind": "edit", "title": "File",
            "rawInput": { "Path": "/repo/src/a.rs" }
        });
        assert_eq!(turn.shown(&bare_file), [Shown::Step("Edit /repo/src/a.rs".to_owned())]);

        let unnamed_write = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c8",
            "status": "in_progress", "kind": "edit", "title": "File out.txt",
            "rawInput": { "path": "/repo/out.txt", "content": "one\ntwo\n" }
        });
        assert_eq!(turn.shown(&unnamed_write), [Shown::Step("Write out.txt +2".to_owned())]);

        let inferred_patch = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c9",
            "status": "in_progress", "kind": "other", "title": "File src/x.rs",
            "rawInput": { "file_path": "/repo/src/x.rs", "old_string": "a\n", "new_string": "b\n" }
        });
        assert_eq!(turn.shown(&inferred_patch), [Shown::Step("Edit src/x.rs +1 -1".to_owned())]);
    }

    #[test]
    fn a_plan_to_approve_comes_whole_named_by_its_first_line_with_auto_mode_first() {
        let plan = "# Plan: Fix the **Tuesday** times\n\n1. Read the tide tables\n2. Fix Tuesday\n";
        let claude = json!({
            "toolCall": { "toolCallId": "toolu_01Plan", "title": "Approve Plan", "rawInput": { "plan": plan } },
            "options": [
                { "optionId": "exit-plan-default", "name": "Yes, manually approve edits", "kind": "allow_once" },
                { "optionId": "exit-plan-clear-auto", "name": "Yes, clear context and use auto mode", "kind": "allow_always" },
                { "optionId": "exit-plan-auto", "name": "Yes, and use auto mode", "kind": "allow_always" },
                { "optionId": "exit-plan-bypass", "name": "Yes, and bypass permissions", "kind": "allow_always" },
                { "optionId": "reject", "name": "No, keep planning", "kind": "reject_once" }
            ]
        });
        let asked = request(&claude, 1);
        assert_eq!(asked.plan.as_deref(), Some(plan.trim()));
        assert_eq!((asked.title.as_str(), asked.what.as_deref()), (PLANNED, Some("Fix the Tuesday times")));
        let ids: Vec<&str> = asked.choices.iter().map(|choice| choice.id.as_str()).collect();
        assert_eq!(ids, ["exit-plan-auto", "exit-plan-default", "exit-plan-clear-auto", "exit-plan-bypass", "reject"]);
        let codex = json!({
            "toolCall": { "toolCallId": "plan-review:i1", "title": "Implement this plan?", "kind": "switch_mode",
                "rawInput": { "plan": "Rename the field, then run the tests." } },
            "options": [
                { "optionId": "implement_plan", "name": "Yes, implement this plan", "kind": "allow_once" },
                { "optionId": "revise_plan", "name": "No, and tell Codex what to do differently", "kind": "reject_once" }
            ]
        });
        let asked = request(&codex, 2);
        assert_eq!(asked.what.as_deref(), Some("Rename the field, then run the tests."));
        assert_eq!(asked.choices[0].id, "implement_plan");
        let empty = json!({ "toolCall": { "title": "Approve Plan", "rawInput": { "plan": "  " } }, "options": [] });
        let asked = request(&empty, 3);
        assert_eq!((asked.plan, asked.title.as_str(), asked.what.as_deref()), (None, ASKS, Some("Approve Plan")));
    }

    #[test]
    fn legacy_modes_models_and_current_mode_update_parse_cleanly() {
        let legacy = json!({
            "modes": {
                "currentModeId": "plan",
                "availableModes": [
                    { "id": "ask", "name": "Ask", "description": "Ask before acting" },
                    { "id": "plan", "name": "Plan" }
                ]
            },
            "models": {
                "currentModelId": "gpt-5",
                "availableModels": [
                    { "modelId": "gpt-5", "name": "GPT-5" },
                    { "modelId": "sonnet", "name": "Sonnet" }
                ]
            }
        });
        let parsed = options(&legacy);
        assert_eq!(parsed.len(), 2);
        assert_eq!((parsed[0].id.as_str(), parsed[0].current.as_str()), ("model", "gpt-5"));
        assert_eq!((parsed[1].id.as_str(), parsed[1].current.as_str()), ("mode", "plan"));
        assert_eq!(legacy_option_kinds(&legacy), (true, true));

        // configOptions take precedence over legacy modes/models when both exist.
        let both = json!({
            "configOptions": [{
                "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": "auto",
                "options": [{ "value": "auto", "name": "Auto" }]
            }],
            "modes": {
                "currentModeId": "plan",
                "availableModes": [{ "id": "plan", "name": "Plan" }]
            },
            "models": {
                "currentModelId": "sonnet",
                "availableModels": [{ "modelId": "sonnet", "name": "Sonnet" }]
            }
        });
        let parsed_both = options(&both);
        assert_eq!(parsed_both.len(), 2);
        assert_eq!(parsed_both[0].current, "auto");
        assert_eq!(parsed_both[1].id, "model");
        assert_eq!(legacy_option_kinds(&both), (false, true));

        assert_eq!(
            current_mode_update(&json!({ "sessionUpdate": "current_mode_update", "currentModeId": "code" })),
            Some("code".to_owned())
        );
        assert_eq!(
            current_mode_update(&json!({ "sessionUpdate": "current_mode_update", "modeId": "ask" })),
            Some("ask".to_owned())
        );
        assert_eq!(current_mode_update(&json!({ "sessionUpdate": "config_option_update" })), None);
    }
}
