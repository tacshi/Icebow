//! Helper functions for formatting ACP tool-call titles, file paths, diffs, ANSI-stripped
//! capped output, and provider/MCP tool names.

use std::{collections::HashSet, ops::Range};

use icebow_proto::StepFile;
use imara_diff::{Algorithm, Diff, InternedInput};
use serde_json::Value;

pub(super) const MAX_STEP_OUTPUT: usize = 16 * 1024;
const STEP_OUTPUT_HEAD: usize = 8 * 1024;
const STEP_OUTPUT_TAIL: usize = 7 * 1024;
const DIFF_CONTEXT: usize = 2;

/// Extracts a background task id from an agent receipt such as
/// `"Tool is running as a background task with task id: <id>"`.
pub(super) fn parse_background_task_id(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let needle = "background task with task id:";
    let pos = lower.find(needle)?;
    let rest = &text[pos + needle.len()..];
    let token = rest.split_whitespace().next()?.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | '"' | '\'' | '`'));
    (!token.is_empty()).then(|| token.to_owned())
}

/// What Antigravity's tools for its own work come to as steps: background task checks, subagent
/// delegation, swarm coordination, and its questions (which are no step, since the person answers).
pub(super) fn antigravity_purpose(update: &Value) -> Option<Option<String>> {
    match update["name"].as_str()? {
        "manage_task" => Some(Some(
            match update["rawInput"]["Action"].as_str() {
                Some("kill") => "Stopped a command it ran in the background",
                _ => "Checked on a command it runs in the background",
            }
            .to_owned(),
        )),
        "invoke_subagent" => {
            let role = update["rawInput"]["Role"].as_str().map(str::trim).filter(|role| !role.is_empty())?;
            Some(Some(format!("Subagent: {role}")))
        }
        "manage_subagents" => Some(Some(
            match update["rawInput"]["Action"].as_str() {
                Some("kill" | "kill_all") => "Stopped subagents",
                _ => "Checked on subagents",
            }
            .to_owned(),
        )),
        "swarm" => match update["rawInput"]["action"].as_str()? {
            "add" => {
                let name = update["rawInput"]["name"].as_str().map(str::trim).filter(|name| !name.is_empty())?;
                let count = update["rawInput"]["tasks"]
                    .as_array()
                    .map(Vec::len)
                    .or_else(|| update["rawInput"]["n"].as_u64().map(|n| n as usize))
                    .unwrap_or(1);
                Some(Some(if count > 1 {
                    format!("Start {count} {name} workers")
                } else {
                    format!("Start worker {name}")
                }))
            }
            "status" => Some(Some("Checked on the swarm".to_owned())),
            "kill" => {
                let name = update["rawInput"]["name"].as_str().map(str::trim).filter(|name| !name.is_empty())?;
                Some(Some(format!("Stopped worker {name}")))
            }
            _ => None,
        },
        "schedule" => {
            let label = if update["rawInput"]["CronExpression"].as_str().is_some_and(|s| !s.trim().is_empty()) {
                "Set a recurring schedule"
            } else {
                "Set a timer"
            };
            Some(Some(label.to_owned()))
        }
        "ask_question" => Some(None),
        _ => None,
    }
}

/// Strips OpenCode's projected child-session prefix (`"<child>: "`) when present.
pub(super) fn strip_child_prefix<'a>(title: &'a str, prefix: Option<&str>) -> &'a str {
    prefix
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .and_then(|p| title.strip_prefix(p)?.strip_prefix(": "))
        .unwrap_or(title)
}

pub(super) fn with_child_prefix(text: &str, prefix: Option<&str>) -> String {
    match prefix.map(str::trim).filter(|p| !p.is_empty()) {
        Some(prefix) if !text.starts_with(&format!("{prefix}: ")) => format!("{prefix}: {text}"),
        _ => text.to_owned(),
    }
}

pub(super) fn effective_tool_name<'a>(name: &'a str, title: &'a str, child_prefix: Option<&str>) -> &'a str {
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        return trimmed;
    }
    strip_child_prefix(title.trim(), child_prefix).trim()
}

pub(super) fn is_generic_shell_title(title: &str) -> bool {
    let title = title.trim();
    title.is_empty()
        || title.eq_ignore_ascii_case("terminal")
        || title.eq_ignore_ascii_case("bash")
        || title.eq_ignore_ascii_case("shell")
        || title.eq_ignore_ascii_case("exec")
        || title.eq_ignore_ascii_case("eval")
        || title.eq_ignore_ascii_case("powershell")
        || title.eq_ignore_ascii_case("shell_command")
        || title.eq_ignore_ascii_case("code_exec")
        || title.eq_ignore_ascii_case("run_command")
        || title.eq_ignore_ascii_case("run_shell_command")
        || title.eq_ignore_ascii_case("manage_task")
}

/// Strips redundant shell prefixes from execute titles (`"$ ls -la"` from OMP, `"Bash: ls -la"` /
/// `"shell_command: ls -la"` from Amp).
pub(super) fn clean_execute_title<'a>(title: &'a str, name: &str) -> &'a str {
    let trimmed = title.trim();
    if let Some(rest) = trimmed.strip_prefix("$ ").map(str::trim).filter(|s| !s.is_empty()) {
        return rest;
    }
    if let Some((prefix, rest)) = trimmed.split_once(": ")
        && (is_generic_shell_title(prefix) || (!name.is_empty() && prefix.trim().eq_ignore_ascii_case(name.trim())))
        && !rest.trim().is_empty()
    {
        return rest.trim();
    }
    trimmed
}

/// Whether `path` uses a non-file URI scheme (such as OMP's `skill://`, `help://`, `proc://`, or
/// `https://`), which is not a local filesystem path.
fn has_non_file_uri_scheme(path: &str) -> bool {
    let Some((scheme, _)) = path.trim().split_once("://") else {
        return false;
    };
    !scheme.is_empty()
        && !scheme.eq_ignore_ascii_case("file")
        && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

pub(super) fn skill_uri_name(raw: &str) -> Option<String> {
    let rest = raw.trim().strip_prefix("skill://")?.trim().trim_matches('/');
    (!rest.is_empty()).then(|| rest.to_owned())
}

pub(super) fn is_question_tool_call(update: &Value, tool_name: &str, kind: &str) -> bool {
    if tool_name == "AskUserQuestion" {
        return true;
    }
    if !tool_name.eq_ignore_ascii_case("question") {
        return false;
    }
    if update["rawInput"]["questions"].is_array() || update["args"]["questions"].is_array() {
        return true;
    }
    matches!(kind, "" | "other") && update["rawInput"].as_object().is_none_or(serde_json::Map::is_empty)
}

pub(super) fn is_codex_web_search(update: &Value, bare_title: &str) -> bool {
    update["rawInput"]["type"] == "webSearch"
        || bare_title.starts_with("Web search:")
        || bare_title == "Web search"
        || bare_title.starts_with("Open page:")
        || bare_title.starts_with("Find in page")
}

pub(super) fn is_codex_subagent_activity(update: &Value) -> bool {
    update["rawInput"]["agentThreadId"].is_string() && update["rawInput"]["activityKind"].is_string()
}

pub(super) fn looks_like_skill_output(text: &str) -> bool {
    text.trim_start().starts_with("<skill_content")
}

fn parse_skill_content_name(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix("<skill_content")?;
    let end = rest.find('>')?;
    let header = &rest[..end];
    let after_name = header.split_once("name=")?.1.trim_start();
    let (quote, after_quote) = if let Some(rest) = after_name.strip_prefix('"') {
        ('"', rest)
    } else {
        ('\'', after_name.strip_prefix('\'')?)
    };
    let value = after_quote.split_once(quote)?.0.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub(super) fn strip_skill_content_tags(text: &str) -> String {
    let mut body = text.trim();
    if let Some(rest) = body.strip_prefix("<skill_content")
        && let Some(close) = rest.find('>')
    {
        body = rest[close + 1..].trim_start_matches(['\r', '\n']);
    }
    if let Some(before) = body.strip_suffix("</skill_content>") {
        body = before.trim_end_matches(['\r', '\n']);
    }
    body.trim().to_owned()
}

pub(super) fn extract_skill_name(
    update: &Value,
    title: &str,
    child_prefix: Option<&str>,
    output: &str,
) -> Option<String> {
    if let Some(name) = input_str(update, &["id", "name", "skill"]) {
        return Some(name.to_owned());
    }
    if let Some(name) = update["rawOutput"]["metadata"]["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(name.to_owned());
    }
    let bare = strip_child_prefix(title.trim(), child_prefix).trim();
    if let Some(rest) = bare
        .strip_prefix("Loaded skill:")
        .or_else(|| bare.strip_prefix("Load skill:"))
        .or_else(|| bare.strip_prefix("Load skill "))
        .or_else(|| bare.strip_prefix("loaded skill:"))
    {
        let clean = rest.trim();
        if !clean.is_empty() {
            return Some(clean.to_owned());
        }
    }
    parse_skill_content_name(output)
}

fn patch_text_files(patch: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in patch.lines() {
        let trimmed = line.trim();
        let path = trimmed
            .strip_prefix("*** Update File:")
            .or_else(|| trimmed.strip_prefix("*** Add File:"))
            .or_else(|| trimmed.strip_prefix("*** Delete File:"))
            .or_else(|| trimmed.strip_prefix("*** Move to:"))
            .map(str::trim)
            .filter(|p| !p.is_empty());
        if let Some(path) = path
            && !files.iter().any(|existing| existing == path)
        {
            files.push(path.to_owned());
        }
    }
    files
}

fn patch_text_changes(patch: &str) -> Option<(usize, usize)> {
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut in_file = false;
    for line in patch.lines() {
        if line.starts_with("*** Update File:")
            || line.starts_with("*** Add File:")
            || line.starts_with("*** Delete File:")
        {
            in_file = true;
            continue;
        }
        if line.starts_with("*** ") || line.starts_with("@@") {
            continue;
        }
        if !in_file {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added > 0 || removed > 0).then_some((added, removed))
}

fn is_bare_file_tool_title(title: &str, name: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    if lower == "file" || (!name.is_empty() && title.trim().eq_ignore_ascii_case(name.trim())) {
        return true;
    }
    matches!(
        lower.as_str(),
        "read"
            | "read_file"
            | "read_many_files"
            | "view"
            | "view_file"
            | "edit"
            | "edit_file"
            | "multiedit"
            | "multi_edit"
            | "str_replace"
            | "str_replace_editor"
            | "str_replace_based_edit_tool"
            | "write"
            | "write_file"
            | "write_to_file"
            | "create"
            | "create_file"
            | "append_file"
            | "patch"
            | "apply_patch"
            | "delete"
            | "delete_file"
            | "remove_file"
            | "move"
            | "move_file"
            | "rename_file"
            | "grep"
            | "ast_grep"
            | "glob"
            | "search"
            | "find"
            | "list"
            | "ls"
            | "list_dir"
            | "list_directory"
            | "search_file_content"
            | "grep_search"
            | "find_by_name"
            | "find_files"
            | "context"
    )
}

fn has_leading_file_verb(title: &str) -> bool {
    let Some((first, rest)) = title.trim().split_once(' ') else {
        return false;
    };
    !rest.trim().is_empty()
        && matches!(
            first,
            "Read"
                | "View"
                | "Viewed"
                | "Analyze"
                | "Analyzed"
                | "Edit"
                | "Edited"
                | "Write"
                | "Wrote"
                | "Append"
                | "Create"
                | "Created"
                | "Update"
                | "Updated"
                | "Delete"
                | "Deleted"
                | "Move"
                | "Moved"
                | "Patch"
                | "File"
                | "Search"
                | "Find"
                | "Grep"
                | "Glob"
                | "List"
        )
}

fn path_matches_bare_title(path: &str, title: &str) -> bool {
    let norm_path = path.trim().replace('\\', "/");
    let norm_title = title.trim().replace('\\', "/");
    let norm_title = norm_title.strip_prefix("./").unwrap_or(&norm_title);
    if norm_title.is_empty() || norm_title.chars().any(char::is_whitespace) {
        return false;
    }
    norm_path == norm_title || norm_path.ends_with(&format!("/{norm_title}"))
}

fn search_verb(tool_name: &str) -> &'static str {
    match tool_name.to_ascii_lowercase().as_str() {
        "glob" | "find" | "find_by_name" | "find_files" => "Find",
        "list" | "ls" | "list_dir" | "list_directory" => "List",
        _ => "Search",
    }
}

pub(super) fn is_web_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "search_web"
            | "web_search"
            | "WebSearch"
            | "websearch"
            | "codesearch"
            | "web_fetch"
            | "WebFetch"
            | "webfetch"
            | "read_url_content"
            | "fetch_url"
            | "open_browser_url"
            | "browser_subagent"
    )
}

/// The verb for a file operation whose ACP title says only `File …` or a bare tool name.
pub(super) fn file_verb(name: &str, kind: &str, append: bool, writes: bool, patches: bool) -> Option<&'static str> {
    match name {
        "read_file" | "read_many_files" | "view" | "view_file" | "view_file_outline" | "view_code_item" | "read"
        | "Read" => Some("Read"),
        "edit_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "multi_edit"
        | "multiedit"
        | "str_replace"
        | "str_replace_editor"
        | "str_replace_based_edit_tool"
        | "apply_patch"
        | "replace"
        | "patch"
        | "edit"
        | "Edit"
        | "MultiEdit"
        | "NotebookEdit" => Some("Edit"),
        "append_file" => Some("Append"),
        "write_file" | "write_to_file" | "create_file" | "create" | "write" | "Write" => {
            Some(if append { "Append" } else { "Write" })
        }
        "delete_file" | "remove_file" | "delete" => Some("Delete"),
        "move_file" | "rename_file" | "move" => Some("Move"),
        "list_dir"
        | "list_directory"
        | "list"
        | "ls"
        | "find_by_name"
        | "find_files"
        | "grep_search"
        | "grep_files"
        | "search_file_content"
        | "glob"
        | "search"
        | "find"
        | "grep"
        | "ast_grep"
        | "Glob"
        | "Grep"
        | "LS"
        | "context"
        | "context7_resolve_library_id"
        | "context7_get_library_docs" => Some("Search"),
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

/// The files that the diffs a call shows are of.
fn diff_paths(call: &Value) -> impl Iterator<Item = &str> {
    let parts = call["content"].as_array().into_iter().flatten();
    parts.filter(|part| part["type"] == "diff").filter_map(|part| part["path"].as_str())
}

/// The keys agents name a file or folder by in what they give a tool.
const PATH_KEYS: &[&str] =
    &["file_path", "Path", "path", "filePath", "filepath", "TargetFile", "AbsolutePath", "DirectoryPath", "SearchPath"];

/// Every file and folder a tool call names: in what it is given, where it says it works, in its patch
/// and its diffs, each in turn.
pub(in crate::agent) fn call_paths(call: &Value) -> Vec<String> {
    let given = PATH_KEYS.iter().filter_map(|key| call["rawInput"][key].as_str());
    let places = call["locations"].as_array().into_iter().flatten().filter_map(|place| place["path"].as_str());
    let named = given.chain(places).map(str::trim).filter(|path| !path.is_empty()).map(str::to_owned);
    let patched = call["rawInput"]["patchText"].as_str().map(patch_text_files).unwrap_or_default();
    named.chain(patched).chain(diff_paths(call).map(str::to_owned)).collect()
}

/// The first of [`call_paths`].
pub(super) fn call_path(call: &Value) -> Option<String> {
    call_paths(call).into_iter().next()
}

pub(super) fn call_file_count(call: &Value) -> usize {
    if let Some(locs) = call["locations"].as_array() {
        let mut unique = Vec::new();
        for loc in locs {
            if let Some(path) = loc["path"].as_str().map(str::trim).filter(|p| !p.is_empty())
                && !unique.contains(&path)
            {
                unique.push(path);
            }
        }
        if !unique.is_empty() {
            return unique.len();
        }
    }
    if let Some(patch) = call["rawInput"]["patchText"].as_str() {
        return patch_text_files(patch).len();
    }
    if let Some(files) = call["rawOutput"]["metadata"]["files"].as_array() {
        return files.len();
    }
    diff_paths(call).collect::<HashSet<_>>().len()
}

/// Whether `call`'s `rawInput` carries diff/patch targets (`Target`, `Edits`, `old_string`,
/// `oldString`, `old_str`, `oldText`, `edits`, or `patchText`).
pub(super) fn patches_file(call: &Value) -> bool {
    let input = &call["rawInput"];
    ["Target", "Edits", "old_string", "oldString", "old_str", "oldText", "edits", "patchText"]
        .iter()
        .any(|k| !input[k].is_null())
}

/// Whether `call`'s `rawInput` carries whole-file content without diff targets.
pub(super) fn writes_whole_file(call: &Value) -> bool {
    let input = &call["rawInput"];
    let has_content = input["Content"].is_string() || input["content"].is_string() || input["text"].is_string();
    has_content && !patches_file(call)
}

/// Formats a tool call title, replacing generic `File …`, bare tool names (`read`, `edit`,
/// `write`, `patch`, `grep`, `glob`, …), or bare relative paths with a specific verb (`Read`,
/// `Edit`, `Write`, `Append`, `Delete`, `Move`, `Search`, `Find`, `List`) and resolving climbing
/// `../` paths against `path`, home as `~`.
#[allow(clippy::too_many_arguments)]
pub(super) fn format_file_title(
    raw_title: Option<&str>,
    name: &str,
    kind: &str,
    append: bool,
    writes: bool,
    patches: bool,
    path: Option<&str>,
    query: Option<&str>,
    file_count: usize,
) -> Option<String> {
    let title = raw_title.map(str::trim).filter(|t| !t.is_empty());
    let tool = effective_tool_name(name, title.unwrap_or_default(), None);
    let verb = file_verb(tool, kind, append, writes, patches);
    match title {
        Some(title) if verb.is_none() || !is_bare_file_tool_title(title, name) => {
            if let Some(named) = title.strip_prefix("File ").map(str::trim).filter(|rest| !rest.is_empty()) {
                let verb = verb.unwrap_or("File");
                let climbs = named.starts_with("../") || named.starts_with("..\\");
                let file = match path.filter(|_| climbs) {
                    Some(path) => homely(path, crate::projects::home_dir().as_deref()),
                    None => named.to_owned(),
                };
                return Some(format!("{verb} {file}"));
            }
            // Colon-prefixed tool titles from Amp (`read_file: src/main.rs`) and OMP (`edit: src/main.rs`).
            if let Some(verb) = verb
                && let Some((prefix, rest)) = title.split_once(": ")
                && is_bare_file_tool_title(prefix, name)
                && !rest.trim().is_empty()
            {
                let rest = rest.trim();
                if verb == "Search" {
                    let label = search_verb(if !name.is_empty() { name } else { prefix });
                    return Some(match query.map(str::trim).filter(|q| !q.is_empty()) {
                        Some(q) => format!("{label} {q}"),
                        None => format!("{label} {rest}"),
                    });
                }
                let climbs = rest.starts_with("../") || rest.starts_with("..\\");
                let file = match path.filter(|_| climbs) {
                    Some(path) => homely(path, crate::projects::home_dir().as_deref()),
                    None => rest.to_owned(),
                };
                return Some(format!("{verb} {file}"));
            }
            if let Some(verb) = verb
                && verb != "Search"
                && !has_leading_file_verb(title)
                && path.is_some_and(|p| path_matches_bare_title(p, title))
            {
                return Some(format!("{verb} {title}"));
            }
            Some(title.to_owned())
        }
        _ => {
            let verb = verb?;
            if verb == "Search" {
                let label = search_verb(tool);
                return Some(match query.map(str::trim).filter(|q| !q.is_empty()) {
                    Some(q) => format!("{label} {q}"),
                    None => match path {
                        Some(path) => format!("{label} {}", homely(path, crate::projects::home_dir().as_deref())),
                        None => label.to_owned(),
                    },
                });
            }
            if file_count > 1 {
                return Some(format!("{verb} {file_count} files"));
            }
            Some(match path {
                Some(path) => format!("{verb} {}", homely(path, crate::projects::home_dir().as_deref())),
                None => verb.to_owned(),
            })
        }
    }
}

/// Human-readable title for a tool call, turning generic `File …` or bare tool-name titles into a
/// specific verb (`Read`, `Edit`, `Write`, `Append`, `Delete`, `Move`, `Search`, …) and replacing
/// climbing `../` paths with the call's path (or `fallback_path`), home as `~`.
pub(in crate::agent) fn call_title(call: &Value, fallback_path: Option<&str>) -> Option<String> {
    if let Some(sub) = super::super::subagent::title(call) {
        return Some(sub);
    }
    let child_prefix =
        call["_meta"]["opencode/child-session"]["title"].as_str().map(str::trim).filter(|t| !t.is_empty());
    let name = call["name"].as_str().unwrap_or_default();
    let kind = call["kind"].as_str().unwrap_or_default();
    let raw_title = call["title"].as_str().map(|t| strip_child_prefix(t.trim(), child_prefix));
    let tool = effective_tool_name(name, raw_title.unwrap_or_default(), None);
    if tool.eq_ignore_ascii_case("skill") {
        let label = match extract_skill_name(call, call["title"].as_str().unwrap_or_default(), child_prefix, "") {
            Some(skill) => format!("Load skill {skill}"),
            None => "Load skill".to_owned(),
        };
        return Some(with_child_prefix(&label, child_prefix));
    }
    let append = call["rawInput"]["Append"] == true || call["rawInput"]["append"] == true;
    let writes = writes_whole_file(call);
    let patches = patches_file(call);
    let direct = call_path(call);
    let path = direct
        .as_deref()
        .filter(|p| !p.starts_with("../") && !p.starts_with("..\\"))
        .or(fallback_path)
        .or(direct.as_deref());
    let verb = file_verb(tool, kind, append, writes, patches);
    let query = call_command(call, tool, verb, kind);
    let file_count = call_file_count(call);
    let formatted = format_codex_app_title(name, raw_title.unwrap_or_default(), call).or_else(|| {
        format_file_title(raw_title, name, kind, append, writes, patches, path, query.as_deref(), file_count)
    })?;
    Some(with_child_prefix(&formatted, child_prefix))
}

/// `path`, with the home folder it is in as `~`.
#[cfg_attr(test, allow(dead_code))]
pub(in crate::agent::shape) fn homely(path: &str, home: Option<&std::path::Path>) -> String {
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

/// Computes changed `(old_range, new_range)` line hunks between `old` and `new` via histogram
/// diff after stripping identical prefix and suffix lines.
fn diff_hunks(old: &[&str], new: &[&str]) -> Vec<(Range<usize>, Range<usize>)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let old_mid = &old[prefix..];
    let new_mid = &new[prefix..];
    let suffix = old_mid.iter().rev().zip(new_mid.iter().rev()).take_while(|(a, b)| a == b).count();
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    if prefix == old_end && prefix == new_end {
        return Vec::new();
    }
    if prefix == old_end || prefix == new_end {
        return vec![(prefix..old_end, prefix..new_end)];
    }
    let old_slice = &old[prefix..old_end];
    let new_slice = &new[prefix..new_end];
    let mut input = InternedInput::default();
    input.reserve(
        u32::try_from(old_slice.len()).unwrap_or(u32::MAX),
        u32::try_from(new_slice.len()).unwrap_or(u32::MAX),
    );
    input.update_before(old_slice.iter().copied());
    input.update_after(new_slice.iter().copied());
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    diff.hunks()
        .map(|hunk| {
            let before = (prefix + hunk.before.start as usize)..(prefix + hunk.before.end as usize);
            let after = (prefix + hunk.after.start as usize)..(prefix + hunk.after.end as usize);
            (before, after)
        })
        .collect()
}

/// Counts `(added, removed)` lines between `old` and `new` via histogram line diff.
pub(super) fn line_changes(old: &str, new: &str) -> (usize, usize) {
    if old == new {
        return (0, 0);
    }
    let old_lines = lines_of(old);
    let new_lines = lines_of(new);
    let mut added = 0;
    let mut removed = 0;
    for (before, after) in diff_hunks(&old_lines, &new_lines) {
        removed += before.len();
        added += after.len();
    }
    (added, removed)
}

/// `(added, removed)` line counts carried by a file-editing tool call, from ACP `diff` content
/// blocks or from the tool's `rawInput` (`Target`/`Replacement`, `Edits`, `old_string`/`new_string`,
/// or whole-file `Content`).
pub(super) fn diff_changes(update: &Value, name: &str, kind: &str) -> Option<(usize, usize)> {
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
    for (list, old_key, new_key) in [
        ("Edits", "Target", "Replacement"),
        ("edits", "old_string", "new_string"),
        ("edits", "oldString", "newString"),
        ("edits", "old_str", "new_str"),
        ("edits", "oldText", "newText"),
    ] {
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
    for (old_key, new_key) in [
        ("Target", "Replacement"),
        ("old_string", "new_string"),
        ("oldString", "newString"),
        ("old_str", "new_str"),
        ("oldText", "newText"),
    ] {
        if let (Some(old), Some(new)) = (input[old_key].as_str(), input[new_key].as_str()) {
            return Some(line_changes(old, new));
        }
    }
    if let Some(files) = update["rawOutput"]["metadata"]["files"].as_array().filter(|f| !f.is_empty()) {
        let mut added = 0usize;
        let mut removed = 0usize;
        let mut any = false;
        for file in files {
            if let Some(a) = file["additions"].as_u64() {
                added += usize::try_from(a).unwrap_or(0);
                any = true;
            }
            if let Some(r) = file["deletions"].as_u64() {
                removed += usize::try_from(r).unwrap_or(0);
                any = true;
            }
        }
        if any && (added > 0 || removed > 0) {
            return Some((added, removed));
        }
    }
    if let Some(patch) = input["patchText"].as_str()
        && let Some(counts) = patch_text_changes(patch)
    {
        return Some(counts);
    }
    let writes =
        matches!(name, "write_file" | "write_to_file" | "create_file" | "create" | "write" | "Write") || kind == "edit";
    if writes
        && let Some(content) =
            input["Content"].as_str().or_else(|| input["content"].as_str()).or_else(|| input["text"].as_str())
    {
        return Some((lines_of(content).len(), 0));
    }
    None
}

pub(super) fn changes_suffix(changes: Option<(usize, usize)>) -> String {
    match changes {
        Some((added, removed)) if added > 0 && removed > 0 => format!("+{added} -{removed}"),
        Some((added, 0)) if added > 0 => format!("+{added}"),
        Some((0, removed)) if removed > 0 => format!("-{removed}"),
        _ => String::new(),
    }
}

pub(super) fn strip_ansi(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => i += raw[i..].chars().next().map_or(1, char::len_utf8),
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap_or('\0');
        cleaned.push(ch);
        i += ch.len_utf8();
    }
    let normalized = cleaned.replace("\r\n", "\n");
    let mut out = String::with_capacity(normalized.len());
    for (idx, part) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed = part.trim_end_matches('\r');
        let visible = trimmed.rsplit('\r').next().unwrap_or(trimmed);
        out.push_str(visible);
    }
    out
}

pub(crate) fn cap_step_output(raw: &str) -> (String, bool) {
    cap_output(&strip_ansi(raw))
}

pub(super) fn cap_output(text: &str) -> (String, bool) {
    let trimmed = text.trim_end_matches(['\n', '\r', ' ', '\t']);
    if trimmed.len() <= MAX_STEP_OUTPUT {
        return (trimmed.to_owned(), false);
    }
    let mut head_end = trimmed.floor_char_boundary(STEP_OUTPUT_HEAD.min(trimmed.len()));
    if let Some(nl) = trimmed[..head_end].rfind('\n')
        && head_end - nl <= 512
    {
        head_end = nl;
    }
    let tail_min = trimmed.len().saturating_sub(STEP_OUTPUT_TAIL);
    let mut tail_start = trimmed.ceil_char_boundary(tail_min);
    if let Some(nl) = trimmed[tail_start..].find('\n')
        && nl <= 512
    {
        tail_start += nl + 1;
    }
    if tail_start <= head_end {
        return (trimmed[..trimmed.floor_char_boundary(MAX_STEP_OUTPUT)].to_owned(), true);
    }
    let joined =
        format!("{}\n\n\u{2026} (output truncated) \u{2026}\n\n{}", &trimmed[..head_end], &trimmed[tail_start..]);
    (joined, true)
}

fn input_str<'a>(update: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for container in [&update["rawInput"], &update["args"]] {
        for key in keys {
            if let Some(value) = container[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(value);
            }
        }
    }
    None
}

fn input_u32(update: &Value, keys: &[&str]) -> Option<u32> {
    for container in [&update["rawInput"], &update["args"]] {
        for key in keys {
            if let Some(value) = container[key].as_u64().and_then(|v| u32::try_from(v).ok()).filter(|&v| v > 0) {
                return Some(value);
            }
        }
    }
    None
}

pub(super) fn call_command(update: &Value, tool_name: &str, verb: Option<&str>, kind: &str) -> Option<String> {
    if let Some(cmd) = input_str(update, &["command", "CommandLine", "cmd", "shell_command", "shellCommand", "script"])
    {
        return Some(cmd.to_owned());
    }
    if verb == Some("Search") {
        let query = input_str(update, &["Query", "query", "pattern", "Pattern", "glob", "Glob", "regex"]);
        let where_in = input_str(update, &["SearchPath", "DirectoryPath", "path", "Path"]);
        return match (query, where_in) {
            (Some(q), Some(p)) => Some(format!("{q} in {}", homely(p, crate::projects::home_dir().as_deref()))),
            (Some(q), None) => Some(q.to_owned()),
            (None, Some(p)) => Some(homely(p, crate::projects::home_dir().as_deref())),
            (None, None) => None,
        };
    }
    if (kind == "fetch" || is_web_tool(tool_name))
        && let Some(url) = input_str(update, &["url", "Url", "URI", "uri", "query", "Query"])
    {
        return Some(url.to_owned());
    }
    None
}

pub(super) fn call_cwd(update: &Value) -> Option<String> {
    let raw = input_str(update, &["Cwd", "cwd", "workdir", "working_directory", "workingDirectory"])
        .or_else(|| update["_meta"]["terminal_info"]["cwd"].as_str().map(str::trim).filter(|s| !s.is_empty()))?;
    Some(homely(raw, crate::projects::home_dir().as_deref()))
}

fn call_lines(update: &Value) -> Option<(u32, u32)> {
    let start = input_u32(update, &["StartLine", "start_line", "startLine"]);
    let end = input_u32(update, &["EndLine", "end_line", "endLine"]);
    if let Some(start) = start {
        let end = end.unwrap_or(start);
        return Some((start.min(end), start.max(end)));
    }
    let offset = input_u32(update, &["offset", "Offset"]);
    let limit = input_u32(update, &["limit", "Limit"]);
    match (offset, limit) {
        (Some(offset), Some(limit)) => Some((offset, offset.saturating_add(limit.saturating_sub(1)))),
        (Some(offset), None) => Some((offset, offset)),
        (None, Some(limit)) => Some((1, limit)),
        (None, None) => {
            if let Some(line) = input_u32(update, &["line", "Line"]) {
                return Some((line, line));
            }
            let loc_line = update["locations"]
                .as_array()?
                .iter()
                .find_map(|loc| loc["line"].as_u64().and_then(|v| u32::try_from(v).ok()).filter(|&v| v > 0))?;
            Some((loc_line, loc_line))
        }
    }
}

pub(super) fn call_file(
    update: &Value,
    name: &str,
    kind: &str,
    append: bool,
    writes: bool,
    patches: bool,
) -> Option<StepFile> {
    if kind == "execute" || name.eq_ignore_ascii_case("cd") {
        return None;
    }
    let verb = file_verb(name, kind, append, writes, patches);
    if matches!(verb, Some("Delete" | "Search")) {
        return None;
    }
    let raw_path =
        input_str(update, &["file_path", "Path", "path", "filePath", "filepath", "TargetFile", "AbsolutePath"])
            .map(str::to_owned)
            .or_else(|| {
                update["content"].as_array()?.iter().find_map(|part| {
                    (part["type"] == "diff")
                        .then(|| part["path"].as_str().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned))
                        .flatten()
                })
            })
            .or_else(|| {
                verb.is_some().then(|| {
                    update["locations"].as_array()?.iter().find_map(|loc| {
                        loc["path"].as_str().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned)
                    })
                })?
            })
            .or_else(|| {
                let patch = update["rawInput"]["patchText"].as_str()?;
                let files = patch_text_files(patch);
                (files.len() == 1).then(|| files.into_iter().next()).flatten()
            })?;
    let clean = raw_path.strip_prefix(r"\\?\").unwrap_or(&raw_path).to_owned();
    if has_non_file_uri_scheme(&clean) {
        return None;
    }
    Some(StepFile { path: clean, lines: call_lines(update) })
}

pub(super) fn format_diff_preview(old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines = lines_of(old);
    let new_lines = lines_of(new);
    let hunks = diff_hunks(&old_lines, &new_lines);
    if hunks.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut i = 0;
    while i < hunks.len() {
        if i > 0 {
            out.push_str("\u{22ef}\n");
        }
        let mut group_end = i;
        while group_end + 1 < hunks.len()
            && hunks[group_end + 1].0.start <= hunks[group_end].0.end.saturating_add(2 * DIFF_CONTEXT)
        {
            group_end += 1;
        }
        let ctx_before = hunks[i].0.start.saturating_sub(DIFF_CONTEXT);
        for line in &old_lines[ctx_before..hunks[i].0.start] {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
        for k in i..=group_end {
            let (before, after) = &hunks[k];
            if k > i {
                for line in &old_lines[hunks[k - 1].0.end..before.start] {
                    out.push_str("  ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            for line in &old_lines[before.clone()] {
                out.push_str("- ");
                out.push_str(line);
                out.push('\n');
            }
            for line in &new_lines[after.clone()] {
                out.push_str("+ ");
                out.push_str(line);
                out.push('\n');
            }
        }
        let last_end = hunks[group_end].0.end;
        let ctx_after_end = last_end.saturating_add(DIFF_CONTEXT).min(old_lines.len());
        for line in &old_lines[last_end..ctx_after_end] {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
        i = group_end + 1;
    }
    out.trim_end_matches('\n').to_owned()
}

fn diff_preview_from_input(update: &Value) -> Option<String> {
    let input = &update["rawInput"];
    for (list, old_key, new_key) in [
        ("Edits", "Target", "Replacement"),
        ("edits", "old_string", "new_string"),
        ("edits", "oldString", "newString"),
        ("edits", "old_str", "new_str"),
        ("edits", "oldText", "newText"),
    ] {
        if let Some(edits) = input[list].as_array().filter(|edits| !edits.is_empty()) {
            let mut blocks = Vec::new();
            for edit in edits {
                if let (Some(old), Some(new)) = (edit[old_key].as_str(), edit[new_key].as_str()) {
                    let preview = format_diff_preview(old, new);
                    if !preview.is_empty() {
                        blocks.push(preview);
                    }
                }
            }
            if !blocks.is_empty() {
                return Some(blocks.join("\n\u{22ef}\n"));
            }
        }
    }
    for (old_key, new_key) in [
        ("Target", "Replacement"),
        ("old_string", "new_string"),
        ("oldString", "newString"),
        ("old_str", "new_str"),
        ("oldText", "newText"),
    ] {
        if let (Some(old), Some(new)) = (input[old_key].as_str(), input[new_key].as_str()) {
            let preview = format_diff_preview(old, new);
            if !preview.is_empty() {
                return Some(preview);
            }
        }
    }
    None
}

fn parse_exit_code_preamble(text: &str) -> (Option<i32>, &str) {
    let Some(rest) = text.strip_prefix("Command exited with code ") else {
        return (None, text);
    };
    let Some((code_str, after)) = rest.split_once('.') else {
        return (None, text);
    };
    let Ok(code) = code_str.trim().parse::<i32>() else {
        return (None, text);
    };
    let body = after.trim_start_matches(['\r', '\n']);
    let body = body.strip_prefix("Command output:").map(|b| b.trim_start_matches(['\r', '\n'])).unwrap_or(body);
    (Some(code), body)
}

pub(super) enum OutputChunk {
    Append(String),
    Replace(String),
    TerminalOutput(String),
}

pub(super) fn extract_output(update: &Value, is_read: bool) -> (Option<OutputChunk>, Option<i32>) {
    let meta = &update["_meta"];
    let mut exit_code = meta["terminal_exit"]["exit_code"]
        .as_i64()
        .or_else(|| update["rawOutput"]["exitCode"].as_i64())
        .or_else(|| update["rawOutput"]["exit_code"].as_i64())
        .or_else(|| update["rawOutput"]["exit"].as_i64())
        .or_else(|| update["rawOutput"]["metadata"]["exit"].as_i64())
        .or_else(|| update["rawOutput"]["metadata"]["exitCode"].as_i64())
        .or_else(|| update["rawOutput"]["metadata"]["exit_code"].as_i64())
        .and_then(|code| i32::try_from(code).ok());

    if let Some(delta) = meta["terminal_output_delta"]["data"].as_str()
        && !delta.is_empty()
    {
        return (Some(OutputChunk::Append(strip_ansi(delta))), exit_code);
    }
    if let Some(full) = meta["terminal_output"]["data"].as_str()
        && !full.is_empty()
    {
        return (Some(OutputChunk::TerminalOutput(strip_ansi(full))), exit_code);
    }
    if is_read {
        return (None, exit_code);
    }
    if let Some(parts) = update["content"].as_array() {
        let mut diffs = Vec::new();
        let mut texts = Vec::new();
        for part in parts {
            if part["type"] == "diff"
                && let Some(new) = part["newText"].as_str()
            {
                let old = part["oldText"].as_str().unwrap_or("");
                let preview = format_diff_preview(old, new);
                if !preview.is_empty() {
                    diffs.push(preview);
                }
            } else if part["type"] == "content"
                && part["content"]["type"] == "text"
                && let Some(text) = part["content"]["text"].as_str()
            {
                texts.push(text);
            } else if part["type"] == "text"
                && let Some(text) = part["text"].as_str()
            {
                texts.push(text);
            }
        }
        if !diffs.is_empty() {
            return (Some(OutputChunk::Replace(diffs.join("\n\u{22ef}\n"))), exit_code);
        }
        if !texts.is_empty() {
            let joined = texts.join("\n");
            let cleaned = strip_ansi(&joined);
            let (parsed_code, body) = parse_exit_code_preamble(&cleaned);
            if exit_code.is_none() {
                exit_code = parsed_code;
            }
            if !body.trim().is_empty() {
                return (Some(OutputChunk::Replace(body.to_owned())), exit_code);
            }
        }
    }
    let raw = &update["rawOutput"];
    if let Some(raw_str) = raw.as_str() {
        let cleaned = strip_ansi(raw_str);
        let (parsed_code, body) = parse_exit_code_preamble(&cleaned);
        if exit_code.is_none() {
            exit_code = parsed_code;
        }
        if !body.trim().is_empty() {
            return (Some(OutputChunk::Replace(body.to_owned())), exit_code);
        }
    } else if let Some(parts) = raw.as_array()
        && let Some(joined) = extract_mcp_content_array(parts)
    {
        let cleaned = strip_ansi(&joined);
        let (parsed_code, body) = parse_exit_code_preamble(&cleaned);
        if exit_code.is_none() {
            exit_code = parsed_code;
        }
        if !body.trim().is_empty() {
            return (Some(OutputChunk::Replace(body.to_owned())), exit_code);
        }
    } else if raw.is_object()
        && let Some(extracted) = extract_mcp_or_object_output(raw, update["status"].as_str() == Some("failed"))
    {
        let cleaned = strip_ansi(&extracted);
        let (parsed_code, body) = parse_exit_code_preamble(&cleaned);
        if exit_code.is_none() {
            exit_code = parsed_code;
        }
        if !body.trim().is_empty() {
            return (Some(OutputChunk::Replace(body.to_owned())), exit_code);
        }
    }
    if let Some(top_err) = extract_error_value(&update["error"]) {
        let cleaned = strip_ansi(&top_err);
        if !cleaned.trim().is_empty() {
            return (Some(OutputChunk::Replace(cleaned)), exit_code);
        }
    }
    if let Some(preview) = diff_preview_from_input(update) {
        return (Some(OutputChunk::Replace(preview)), exit_code);
    }
    (None, exit_code)
}

fn extract_error_value(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_owned());
    }
    if let Some(obj) = val.as_object() {
        for key in ["message", "error", "detail", "reason", "description"] {
            if let Some(s) = obj.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_owned());
            }
        }
        if !obj.is_empty()
            && let Ok(pretty) = serde_json::to_string_pretty(val)
        {
            return Some(pretty);
        }
    }
    None
}

fn extract_mcp_content_array(parts: &[Value]) -> Option<String> {
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|part| {
            if part["type"] == "text" {
                part["text"].as_str()
            } else if part["type"] == "content" && part["content"]["type"] == "text" {
                part["content"]["text"].as_str()
            } else {
                part["text"].as_str()
            }
        })
        .filter(|s| !s.trim().is_empty())
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

fn extract_mcp_or_object_output(raw: &Value, is_failed: bool) -> Option<String> {
    if let Some(output) = raw["output"].as_str().or_else(|| raw["text"].as_str())
        && !output.trim().is_empty()
    {
        return Some(output.to_owned());
    }
    let stdout = raw["stdout"].as_str().map(strip_ansi).unwrap_or_default();
    let stderr = raw["stderr"].as_str().map(strip_ansi).unwrap_or_default();
    match (!stdout.trim().is_empty(), !stderr.trim().is_empty()) {
        (true, true) => {
            let mut combined = stdout;
            if !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&stderr);
            return Some(combined);
        }
        (true, false) => return Some(stdout),
        (false, true) => return Some(stderr),
        (false, false) => {}
    }
    if let Some(err) = extract_error_value(&raw["Err"]).or_else(|| extract_error_value(&raw["error"])) {
        return Some(err);
    }
    if let Some(ok) = raw.get("Ok") {
        if let Some(s) = ok.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(s.to_owned());
        }
        if ok.is_object()
            && let Some(nested) = extract_mcp_or_object_output(ok, is_failed)
        {
            return Some(nested);
        }
    }
    if let Some(parts) = raw["content"].as_array()
        && let Some(joined) = extract_mcp_content_array(parts)
    {
        return Some(joined);
    }
    if let Some(msg) = raw["message"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(msg.to_owned());
    }
    for key in ["structuredContent", "structured_content"] {
        if let Some(structured) = raw.get(key)
            && !structured.is_null()
            && let Ok(pretty) = serde_json::to_string_pretty(structured)
            && !pretty.trim().is_empty()
        {
            return Some(pretty);
        }
    }
    if is_failed
        && raw.as_object().is_some_and(|map| !map.is_empty())
        && let Ok(pretty) = serde_json::to_string_pretty(raw)
    {
        return Some(pretty);
    }
    None
}

fn humanize_app_name(slug: &str) -> String {
    let trimmed = slug.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "github" => "GitHub".to_owned(),
        "gitlab" => "GitLab".to_owned(),
        "gmail" => "Gmail".to_owned(),
        "google_calendar" | "google-calendar" | "gcal" => "Google Calendar".to_owned(),
        "google_drive" | "google-drive" | "gdrive" => "Google Drive".to_owned(),
        "google_docs" | "google-docs" => "Google Docs".to_owned(),
        "slack" => "Slack".to_owned(),
        "linear" => "Linear".to_owned(),
        "notion" => "Notion".to_owned(),
        "jira" => "Jira".to_owned(),
        "figma" => "Figma".to_owned(),
        "sentry" => "Sentry".to_owned(),
        "vercel" => "Vercel".to_owned(),
        "supabase" => "Supabase".to_owned(),
        "cloudflare" => "Cloudflare".to_owned(),
        "asana" => "Asana".to_owned(),
        "trello" => "Trello".to_owned(),
        "dropbox" => "Dropbox".to_owned(),
        "hubspot" => "HubSpot".to_owned(),
        "salesforce" => "Salesforce".to_owned(),
        _ => trimmed
            .split(['_', '-'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn humanize_action_name(action: &str) -> String {
    let words: Vec<&str> = action.trim().split(['_', '-', '.']).filter(|part| !part.is_empty()).collect();
    if words.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (idx, word) in words.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        if idx == 0 {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
        } else if matches!(word.to_ascii_lowercase().as_str(), "pr" | "prs" | "api" | "url" | "id" | "ci") {
            out.push_str(&word.to_ascii_uppercase());
        } else {
            out.push_str(word);
        }
    }
    out
}

fn split_codex_app_tool(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("codex_apps:")
        .or_else(|| trimmed.strip_prefix("codex_apps/"))
        .or_else(|| trimmed.strip_prefix("codex_apps."))
        .or_else(|| trimmed.strip_prefix("mcp__codex_apps__"))?
        .trim();
    if rest.is_empty() {
        return None;
    }
    if let Some((app, action)) = rest.split_once('.').or_else(|| rest.split_once('/')).or_else(|| rest.split_once(':'))
        && !app.trim().is_empty()
        && !action.trim().is_empty()
    {
        return Some((app.trim().to_owned(), action.trim().to_owned()));
    }
    if let Some((app, action)) = rest.split_once("__").or_else(|| rest.split_once('_'))
        && !app.trim().is_empty()
        && !action.trim().is_empty()
    {
        return Some((app.trim().to_owned(), action.trim().to_owned()));
    }
    Some(("Codex App".to_owned(), rest.to_owned()))
}

/// Extracts `(server, tool, human_label)` for an external MCP or Codex Apps tool call so
/// step rendering, permission cards, Guardian, and session-scoped Always-allow share one parser.
pub(in crate::agent) fn mcp_tool_identity(call: &Value) -> Option<(String, String, String)> {
    let name = call["name"].as_str().unwrap_or_default().trim();
    let title = call["title"].as_str().unwrap_or_default().trim();
    let meta = &call["_meta"];
    let server_from_meta = meta["jetbrains"]["air"]["mcp"]["server"]
        .as_str()
        .or_else(|| meta["gemini-cli"]["mcp"]["server"].as_str())
        .or_else(|| meta["gemini-cli"]["mcp"]["server_name"].as_str())
        .or_else(|| meta["mcp"]["server"].as_str())
        .or_else(|| meta["mcp"]["server_name"].as_str())
        .or_else(|| meta["server"].as_str())
        .or_else(|| call["rawInput"]["ServerName"].as_str())
        .or_else(|| call["rawInput"]["server"].as_str())
        .or_else(|| call["args"]["ServerName"].as_str())
        .or_else(|| call["args"]["server"].as_str());
    let tool_from_meta = meta["jetbrains"]["air"]["mcp"]["tool"]
        .as_str()
        .or_else(|| meta["gemini-cli"]["mcp"]["tool"].as_str())
        .or_else(|| meta["gemini-cli"]["mcp"]["tool_name"].as_str())
        .or_else(|| meta["mcp"]["tool"].as_str())
        .or_else(|| meta["mcp"]["tool_name"].as_str())
        .or_else(|| meta["tool"].as_str())
        .or_else(|| call["rawInput"]["ToolName"].as_str())
        .or_else(|| call["rawInput"]["tool"].as_str())
        .or_else(|| call["args"]["ToolName"].as_str())
        .or_else(|| call["args"]["tool"].as_str());
    if let (Some(server), Some(tool)) = (server_from_meta, tool_from_meta)
        && !server.trim().is_empty()
        && !tool.trim().is_empty()
    {
        let label = if server.eq_ignore_ascii_case("codex_apps") {
            let prefixed = format!("codex_apps: {tool}");
            format_codex_app_title(&prefixed, &prefixed, call).unwrap_or_else(|| format!("Codex App \u{00b7} {tool}"))
        } else {
            format!("{server}: {tool}")
        };
        return Some((server.trim().to_owned(), tool.trim().to_owned(), label));
    }
    let claude_name = meta["claudeCode"]["toolName"].as_str().unwrap_or_default().trim();
    if let Some((app, action)) =
        split_codex_app_tool(name).or_else(|| split_codex_app_tool(claude_name)).or_else(|| split_codex_app_tool(title))
    {
        let tool = format!("{app}.{action}");
        let label = format!("{} \u{00b7} {}", humanize_app_name(&app), humanize_action_name(&action));
        return Some(("codex_apps".to_owned(), tool, label));
    }
    for candidate in [claude_name, name, title] {
        if let Some(rest) = candidate.strip_prefix("mcp__")
            && let Some((server, tool)) = rest.split_once("__")
            && !server.is_empty()
            && !tool.is_empty()
        {
            return Some((server.to_owned(), tool.to_owned(), format!("{server}: {tool}")));
        }
        if let Some(rest) = candidate.strip_prefix("mcp.")
            && let Some((server, tool)) = rest.split_once('.')
            && !server.is_empty()
            && !tool.is_empty()
        {
            return Some((server.to_owned(), tool.to_owned(), format!("{server}: {tool}")));
        }
    }
    None
}

pub(super) fn format_codex_app_title(name: &str, title: &str, update: &Value) -> Option<String> {
    if let Some((app, action)) = split_codex_app_tool(name).or_else(|| split_codex_app_tool(title)) {
        return Some(format!("{} \u{00b7} {}", humanize_app_name(&app), humanize_action_name(&action)));
    }
    let meta = &update["_meta"];
    let server = meta["jetbrains"]["air"]["mcp"]["server"]
        .as_str()
        .or_else(|| meta["mcp"]["server"].as_str())
        .or_else(|| meta["server"].as_str())?;
    if !server.eq_ignore_ascii_case("codex_apps") {
        return None;
    }
    let tool = meta["jetbrains"]["air"]["mcp"]["tool"]
        .as_str()
        .or_else(|| meta["mcp"]["tool"].as_str())
        .or_else(|| meta["tool"].as_str())
        .or_else(|| (!name.is_empty()).then_some(name))
        .or_else(|| (!title.is_empty()).then_some(title))?;
    let (app, action) = split_codex_app_tool(&format!("codex_apps: {tool}"))?;
    Some(format!("{} \u{00b7} {}", humanize_app_name(&app), humanize_action_name(&action)))
}

pub(in crate::agent) fn is_mcp_call(update: &Value, name: &str, title: &str) -> bool {
    if update["_meta"]["is_mcp_tool_call"] == true
        || update["_meta"]["jetbrains"]["air"]["mcp"].is_object()
        || update["_meta"]["gemini-cli"]["mcp"].is_object()
        || update["_meta"]["mcp"].is_object()
        || split_codex_app_tool(name).is_some()
        || split_codex_app_tool(title).is_some()
    {
        return true;
    }
    if matches!(name, "call_mcp_tool" | "read_resource" | "list_resources" | "list_mcp_resources" | "read_mcp_resource")
        || name.ends_with("_mcp_resource")
        || name.ends_with("_mcp_resources")
        || ["mcp__", "mcp.", "mcp/", "mcp_"].iter().any(|prefix| name.starts_with(prefix))
    {
        return true;
    }
    let trimmed = title.trim();
    trimmed.starts_with("MCP Tool ") || trimmed.starts_with("mcp__")
}
