//! Risk-based Guardian permission reviewer layered over [`super::always`].
//!
//! Three layers:
//! 1. **Hard deterministic gates** — irreversible, destructive, privileged, or out-of-workspace
//!    actions ALWAYS escalate to the person (`Classification::HardGate`).
//! 2. **Deterministic safe fast-path** — read-only inspection, standard local dev/build/test/lint
//!    commands, routine git/gh workflows, and workspace-scoped file reads/edits auto-approve
//!    immediately with an audit summary (`Classification::Safe`).
//! 3. **Optional external classifier** (`ICEBOW_GUARDIAN_CMD`) — invoked only for
//!    `Classification::Ambiguous` requests with a hard timeout, failing closed to `Verdict::Ask`.

mod classifier;

use std::path::PathBuf;

use serde_json::Value;

use self::classifier::run_classifier;
pub(crate) use self::classifier::{AmbiguousClassifier, ClassifierFuture, PluginClassifier};
use super::{
    line::{ParsedCommand, Shell, command_line, is_mcp_call, parse_line_for},
    paths::Place,
    programs,
    walk::start,
};
use crate::agent::{shape, tool};

const CLASSIFIER_ENV: &str = "ICEBOW_GUARDIAN_CMD";
const SUMMARY_MAX: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Allow(String),
    Ask,
    Deny(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::agent) enum Classification {
    Safe(String),
    HardGate,
    Ambiguous,
}

/// Evaluates an ACP permission request under deterministic read-only policy for `@role` sidecars.
/// Allows workspace-scoped reads, search, read-only shell inspection, and read-only `git`/`gh`
/// commands; denies edits, file writes, redirects, and mutating commands.
pub(in crate::agent) fn review_read_only_for(params: &Value, allowed_roots: &[PathBuf], shell: Shell) -> Verdict {
    review_read_only_inner(params, allowed_roots, false, shell)
}

#[cfg(test)]
pub(in crate::agent) fn review_read_only(params: &Value, allowed_roots: &[PathBuf]) -> Verdict {
    review_read_only_for(params, allowed_roots, Shell::Posix)
}

/// Evaluates whether a permission request while the agent is in Plan Mode may be covered by
/// `"Allow all while it plans"` (`ALLOW_WHILE_PLANNING`). Plan exit / mode-switch cards and
/// mutating commands or file writes are never auto-approved while planning.
pub(in crate::agent) fn review_while_planning_for(params: &Value, allowed_roots: &[PathBuf], shell: Shell) -> bool {
    let call = &params["toolCall"];
    if call["rawInput"]["plan"].as_str().is_some_and(|p| !p.trim().is_empty())
        || call["kind"].as_str() == Some("switch_mode")
        || call["name"].as_str() == Some("ExitPlanMode")
    {
        return false;
    }
    matches!(review_read_only_inner(params, allowed_roots, true, shell), Verdict::Allow(_))
}

/// Whether `params` edits/writes files or runs a non-read-only command that could collide with an
/// actively running parent session in the same local workspace.
pub(in crate::agent) fn is_workspace_mutating_for(params: &Value, allowed_roots: &[PathBuf], shell: Shell) -> bool {
    let call = &params["toolCall"];
    let kind = call["kind"].as_str().unwrap_or("");
    if tool::auto_allow(call).is_some()
        || mcp_read_only_summary(call).is_some()
        || read_only_web_summary(call, kind).is_some()
    {
        return false;
    }
    let effective_kind = if kind.is_empty() && command_line(call).is_some() { "execute" } else { kind };
    match effective_kind {
        "edit" | "write" | "delete" | "move" => true,
        "execute" => !matches!(review_read_only_for(params, allowed_roots, shell), Verdict::Allow(_)),
        _ => false,
    }
}

fn review_read_only_inner(
    params: &Value,
    allowed_roots: &[PathBuf],
    allow_title_fallback: bool,
    shell: Shell,
) -> Verdict {
    let call = &params["toolCall"];
    let kind = call["kind"].as_str().unwrap_or("");
    if let Some(summary) = tool::auto_allow_read_only(call) {
        return Verdict::Allow(summary.to_owned());
    }
    if tool::auto_allow(call).is_some() {
        return Verdict::Deny("This role runs read-only; mutating Icebow tools are blocked.".into());
    }
    if let Some(summary) = mcp_read_only_summary(call) {
        return Verdict::Allow(summary);
    }
    if is_mcp_call(call) {
        let label = shape::mcp_tool_identity(call)
            .map(|(_, _, label)| label)
            .or_else(|| call["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned));
        let reason = match label {
            Some(name) => format!("This role runs read-only; {} is blocked.", compact_summary(&name)),
            None => "This role runs read-only; mutating MCP actions are blocked.".to_owned(),
        };
        return Verdict::Deny(reason);
    }
    if let Some(summary) = read_only_web_summary(call, kind) {
        return Verdict::Allow(summary);
    }
    let effective_kind = if kind.is_empty() && command_line(call).is_some() { "execute" } else { kind };
    match effective_kind {
        "read" | "search" => match classify_file_tool(call, kind, allowed_roots) {
            Classification::Safe(summary) => Verdict::Allow(summary),
            _ => {
                Verdict::Deny("Read outside this workspace or of a sensitive file is blocked in read-only mode.".into())
            }
        },
        "edit" | "write" | "delete" | "move" => {
            Verdict::Deny("This role runs read-only; describe the suggested edit instead of modifying files.".into())
        }
        "execute" => {
            let line = command_line(call).or_else(|| allow_title_fallback.then(|| call["title"].as_str()).flatten());
            let Some(line) = line else {
                return Verdict::Deny("Unrecognized shell command blocked in read-only role.".into());
            };
            let Some(parsed) = parse_line_for(line, shell) else {
                return Verdict::Deny("Shell redirections or subshells are blocked in read-only role.".into());
            };
            if parsed.is_empty() {
                return Verdict::Deny("Empty shell command blocked in read-only role.".into());
            }
            let place = start(call, allowed_roots).filter(|place| !programs::is_line_hard_gated(&parsed, place));
            let Some(place) = place else {
                return Verdict::Deny("Sensitive or out-of-workspace command blocked in read-only role.".into());
            };
            if programs::each_does(&parsed, &place, programs::only_reads) {
                Verdict::Allow(compact_summary(line))
            } else {
                Verdict::Deny(
                    "This role runs read-only; only read-only inspection and read-only git/gh commands are allowed."
                        .into(),
                )
            }
        }
        _ => {
            let detail = shape::call_title(call, None)
                .or_else(|| {
                    call["name"]
                        .as_str()
                        .or_else(|| call["_meta"]["claudeCode"]["toolName"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .filter(|s| !s.trim().is_empty());
            let reason = match detail {
                Some(label) => format!("This role runs read-only; {} is blocked.", compact_summary(&label)),
                None => "This role runs read-only; mutating actions are blocked.".to_owned(),
            };
            Verdict::Deny(reason)
        }
    }
}

fn is_read_only_web_tool_name(tool_name: &str) -> bool {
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
    )
}

fn read_only_web_summary(call: &Value, kind: &str) -> Option<String> {
    let tool_name = call["name"]
        .as_str()
        .or_else(|| call["_meta"]["claudeCode"]["toolName"].as_str())
        .map(str::trim)
        .unwrap_or_default();
    let allowed = if tool_name.is_empty() { kind == "fetch" } else { is_read_only_web_tool_name(tool_name) };
    if !allowed {
        return None;
    }
    let summary = shape::call_title(call, None)
        .or_else(|| {
            call["rawInput"]["query"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|q| format!("Search {q}"))
        })
        .or_else(|| {
            call["rawInput"]["url"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|u| format!("Fetch {u}"))
        })
        .unwrap_or_else(|| if tool_name.is_empty() { "Web fetch".to_owned() } else { tool_name.to_owned() });
    Some(compact_summary(&summary))
}

/// Evaluates a workspace file tool (`read`, `search`, `edit`, `write`) for ACP modes that
/// auto-accept edits (`auto`, `accept-edits`, `acceptEdits`) when Guardian is otherwise off.
/// Returns `Some(summary)` only for `Classification::Safe`, never auto-approving shell commands,
/// sensitive paths, or paths outside `allowed_roots` (and their linked git worktrees).
pub(in crate::agent) fn review_auto_file_tool(params: &Value, allowed_roots: &[PathBuf]) -> Option<String> {
    let call = &params["toolCall"];
    let kind = call["kind"].as_str().unwrap_or("");
    if !matches!(kind, "read" | "search" | "edit" | "write") {
        return None;
    }
    match classify_file_tool(call, kind, allowed_roots) {
        Classification::Safe(summary) => Some(summary),
        Classification::HardGate | Classification::Ambiguous => None,
    }
}

/// Returns whether reviewing `params` will invoke an async plugin or external classifier.
pub(in crate::agent) fn will_run_async_classifier_for(
    params: &Value,
    allowed_roots: &[PathBuf],
    plugin_classifier: Option<&PluginClassifier>,
    shell: Shell,
) -> bool {
    if classify_for(params, allowed_roots, shell) != Classification::Ambiguous {
        return false;
    }
    plugin_classifier.is_some() || std::env::var(CLASSIFIER_ENV).ok().is_some_and(|cmd| !cmd.trim().is_empty())
}

/// Evaluates an ACP permission request using the layered Guardian policy.
pub(in crate::agent) async fn review_for(
    params: &Value,
    allowed_roots: &[PathBuf],
    plugin_classifier: Option<&PluginClassifier>,
    shell: Shell,
) -> Verdict {
    let reviewer = std::env::var(CLASSIFIER_ENV).ok().filter(|cmd| !cmd.trim().is_empty());
    review_with_plugins_for(params, allowed_roots, reviewer.as_deref(), plugin_classifier, shell).await
}

#[cfg(test)]
pub(in crate::agent) async fn review_with_classifier(
    params: &Value,
    allowed_roots: &[PathBuf],
    reviewer_cmd: Option<&str>,
) -> Verdict {
    review_with_plugins_for(params, allowed_roots, reviewer_cmd, None, Shell::Posix).await
}

#[cfg(test)]
pub(in crate::agent) async fn review_with_plugins(
    params: &Value,
    allowed_roots: &[PathBuf],
    reviewer_cmd: Option<&str>,
    plugin_classifier: Option<&PluginClassifier>,
) -> Verdict {
    review_with_plugins_for(params, allowed_roots, reviewer_cmd, plugin_classifier, Shell::Posix).await
}

async fn review_with_plugins_for(
    params: &Value,
    allowed_roots: &[PathBuf],
    reviewer_cmd: Option<&str>,
    plugin_classifier: Option<&PluginClassifier>,
    shell: Shell,
) -> Verdict {
    match classify_for(params, allowed_roots, shell) {
        Classification::Safe(summary) => Verdict::Allow(summary),
        // Layer 1 HardGate is immutable: plugins and external classifiers never override it.
        Classification::HardGate => Verdict::Ask,
        Classification::Ambiguous => {
            if let Some(plugin) = plugin_classifier
                && let Some(verdict) = plugin.0.classify(params, allowed_roots).await
            {
                match verdict {
                    Verdict::Deny(reason) => return Verdict::Deny(reason),
                    Verdict::Ask => return Verdict::Ask,
                    Verdict::Allow(summary) => match reviewer_cmd {
                        Some(cmd) => return run_classifier(cmd, params, allowed_roots).await,
                        None => return Verdict::Allow(summary),
                    },
                }
            }
            match reviewer_cmd {
                Some(cmd) => run_classifier(cmd, params, allowed_roots).await,
                None => Verdict::Ask,
            }
        }
    }
}

fn mcp_annotation_bool(call: &Value, key: &str) -> bool {
    [
        &call["_meta"][key],
        &call["_meta"]["annotations"][key],
        &call["annotations"][key],
        &call["_meta"]["mcp"][key],
        &call["_meta"]["mcp"]["annotations"][key],
    ]
    .into_iter()
    .any(|v| v == true)
}

fn mcp_read_only_summary(call: &Value) -> Option<String> {
    if !is_mcp_call(call) {
        return None;
    }
    if !mcp_annotation_bool(call, "readOnlyHint") || mcp_annotation_bool(call, "destructiveHint") {
        return None;
    }
    let label = shape::mcp_tool_identity(call)
        .map(|(_, _, label)| label)
        .or_else(|| call["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
        .unwrap_or_else(|| "MCP read".to_owned());
    Some(compact_summary(&label))
}

/// Deterministic classification into `Safe`, `HardGate`, or `Ambiguous`.
pub(in crate::agent) fn classify_for(params: &Value, allowed_roots: &[PathBuf], shell: Shell) -> Classification {
    let call = &params["toolCall"];
    if tool::is_gated_preview_act_call(call) {
        return Classification::HardGate;
    }
    if is_mcp_call(call) {
        return match mcp_read_only_summary(call) {
            Some(summary) => Classification::Safe(summary),
            None => Classification::Ambiguous,
        };
    }
    let kind = call["kind"].as_str().unwrap_or("");
    if kind == "execute" || (kind.is_empty() && command_line(call).is_some()) {
        return classify_execute(call, allowed_roots, shell);
    }
    if matches!(kind, "read" | "search" | "edit" | "write") {
        return classify_file_tool(call, kind, allowed_roots);
    }
    Classification::Ambiguous
}

#[cfg(test)]
pub(in crate::agent) fn classify(params: &Value, allowed_roots: &[PathBuf]) -> Classification {
    classify_for(params, allowed_roots, Shell::Posix)
}

/// Whether an execute permission request hits any Layer 1 HardGate or escapes `allowed_roots`
/// (including via compound `cd` or `< file` input redirections). Session-stored `Allowed` prefixes
/// and routine git auto-allow must never bypass this check.
pub(in crate::agent) fn is_hard_gated_or_disallowed_for(
    params: &Value,
    allowed_roots: &[PathBuf],
    shell: Shell,
) -> bool {
    let call = &params["toolCall"];
    if tool::is_gated_preview_act_call(call) {
        return true;
    }
    if is_mcp_call(call) {
        return false;
    }
    let kind = call["kind"].as_str().unwrap_or_default();
    let is_exec = kind == "execute" || (kind.is_empty() && command_line(call).is_some());
    if !is_exec {
        return false;
    }
    let Some(parsed) = command_line(call).and_then(|line| read_line(line, shell)) else { return true };
    start(call, allowed_roots).is_none_or(|place| programs::is_line_hard_gated(&parsed, &place))
}

/// Whether a line Icebow itself runs on Windows may do other than its words, read as PowerShell, tell.
/// A watch runs in `cmd`, which quotes with `"` alone, expands `%VAR%` and `!VAR!`, escapes with `^`,
/// ends at a line break, and does not part commands at `;`. A dev server (`serves`) runs in
/// PowerShell, which takes typographic quotes for quotes too, and hands what was quoted on to `.cmd`
/// programs, as `npm`, without its quotes, for `cmd` to read again.
pub(in crate::agent) fn is_misread_on_windows(line: &str, serves: bool) -> bool {
    let mut quoted = false;
    line.chars().any(|c| match c {
        '\'' | '%' | '^' | '!' | '`' | '$' | '\n' | '\r' | '\u{2018}'..='\u{201f}' => true,
        '"' => {
            quoted = !quoted;
            false
        }
        '&' | '|' | '<' | '>' => quoted,
        ';' => !serves,
        _ => false,
    })
}

/// Checks whether a `start_dev_server` command string is a deterministic safe workspace dev-server
/// invocation when Guardian is enabled (no subshells, redirections, `UNTOLD` wrappers, hard-gated
/// commands, or out-of-workspace paths).
pub(in crate::agent) fn is_safe_dev_server_command(line: &str, allowed_roots: &[PathBuf]) -> bool {
    is_safe_dev_server_command_for(line, allowed_roots, cfg!(windows))
}

pub(in crate::agent) fn is_safe_dev_server_command_for(
    line: &str,
    allowed_roots: &[PathBuf],
    windows_cmd: bool,
) -> bool {
    if windows_cmd && is_misread_on_windows(line, true) {
        return false;
    }
    let shell = if windows_cmd { Shell::Pwsh } else { Shell::Posix };
    let Some(parsed) = parse_line_for(line, shell) else { return false };
    if parsed.is_empty() {
        return false;
    }
    let place = Place::first_of(allowed_roots);
    place.has_roots()
        && !programs::is_line_hard_gated(&parsed, &place)
        && programs::each_does(&parsed, &place, programs::serves_safely)
}

fn classify_execute(call: &Value, allowed_roots: &[PathBuf], shell: Shell) -> Classification {
    let Some((line, parsed)) = command_line(call).and_then(|line| Some((line, read_line(line, shell)?))) else {
        // Contains subshells, unsafe redirects, `sudo`/`sh`/`xargs`/`eval`, or unparsed syntax.
        return Classification::HardGate;
    };
    let place = start(call, allowed_roots).filter(|place| !programs::is_line_hard_gated(&parsed, place));
    let Some(place) = place else { return Classification::HardGate };
    if programs::each_does(&parsed, &place, programs::is_safe) {
        Classification::Safe(compact_summary(line))
    } else {
        Classification::Ambiguous
    }
}

/// The commands of `line`, when its words tell all it does and there are any.
fn read_line(line: &str, shell: Shell) -> Option<Vec<ParsedCommand>> {
    parse_line_for(line, shell).filter(|parsed| !parsed.is_empty())
}

fn classify_file_tool(call: &Value, kind: &str, allowed_roots: &[PathBuf]) -> Classification {
    let paths = shape::call_paths(call);
    if paths.is_empty() {
        // Read/search without explicit paths (e.g., workspace-wide grep) is safe; edits require known paths.
        return if matches!(kind, "read" | "search") {
            let summary = shape::call_title(call, None).unwrap_or_else(|| kind.to_owned());
            Classification::Safe(compact_summary(&summary))
        } else {
            Classification::Ambiguous
        };
    }
    let place = Place::first_of(allowed_roots);
    if !place.has_roots() {
        return Classification::Ambiguous;
    }
    let writes = !matches!(kind, "read" | "search");
    let Some(opened) = paths.iter().map(|path| place.open(path, writes)).collect::<Option<Vec<PathBuf>>>() else {
        return Classification::HardGate;
    };
    let fallback = opened.first().and_then(|path| path.to_str());
    let summary = shape::call_title(call, fallback).unwrap_or_else(|| kind.to_owned());
    Classification::Safe(compact_summary(&summary))
}

fn compact_summary(text: &str) -> String {
    let single: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= SUMMARY_MAX {
        return single;
    }
    let truncated: String = single.chars().take(SUMMARY_MAX - 1).collect();
    format!("{truncated}\u{2026}")
}

#[cfg(test)]
mod tests;
