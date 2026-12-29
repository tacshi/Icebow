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

use std::{
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command};

use super::always::{self, expanded_roots, is_sensitive_path, normalize_lexical, resolve_target_path};

const CLASSIFIER_ENV: &str = "ICEBOW_GUARDIAN_CMD";
const CLASSIFIER_TIMEOUT: Duration = Duration::from_secs(8);
const SUMMARY_MAX: usize = 96;

pub(crate) type ClassifierFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Option<Verdict>> + Send + 'a>>;

pub(crate) trait AmbiguousClassifier: Send + Sync + 'static {
    fn classify<'a>(&'a self, params: &'a Value, allowed_roots: &'a [PathBuf]) -> ClassifierFuture<'a>;
}

#[derive(Clone)]
pub(crate) struct PluginClassifier(pub Arc<dyn AmbiguousClassifier>);

impl std::fmt::Debug for PluginClassifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PluginClassifier(..)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Allow(String),
    Ask,
    Deny(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Classification {
    Safe(String),
    HardGate,
    Ambiguous,
}

const READ_ONLY_PROGRAMS: &[&str] = &[
    "ls", "ll", "pwd", "cat", "head", "tail", "wc", "file", "stat", "which", "where", "type", "rg", "grep", "egrep",
    "fgrep", "ag", "fd", "tree", "jq", "yq", "diff", "cmp", "sort", "uniq", "cut", "tr", "echo", "printf", "date",
    "uname", "whoami", "du", "df", "ps", "lsof", "basename", "dirname", "realpath", "readlink", "true", "false",
];

const HARD_GATED_PROGRAMS: &[&str] = &[
    "rm",
    "rmdir",
    "chmod",
    "chown",
    "chgrp",
    "kill",
    "pkill",
    "killall",
    "dd",
    "mkfs",
    "diskutil",
    "launchctl",
    "systemctl",
    "shutdown",
    "reboot",
    "halt",
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "nc",
    "ncat",
    "netcat",
    "telnet",
    "ftp",
    "crontab",
    "passwd",
    "visudo",
    "useradd",
    "userdel",
    "usermod",
    "sudo",
    "doas",
    "su",
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "csh",
    "tcsh",
    "env",
    "xargs",
    "eval",
    "exec",
    "osascript",
    "pwsh",
    "powershell",
    "cmd",
];

const SAFE_JS_BINARIES: &[&str] = &[
    "tsc",
    "eslint",
    "prettier",
    "biome",
    "oxlint",
    "vitest",
    "jest",
    "mocha",
    "playwright",
    "svelte-check",
    "astro",
    "next",
    "vite",
];

/// Evaluates an ACP permission request under deterministic read-only policy for `@role` sidecars.
/// Allows workspace-scoped reads, search, read-only shell inspection, and read-only `git`/`gh`
/// commands; denies edits, file writes, redirects, and mutating commands.
pub(super) fn review_read_only_for(params: &Value, allowed_roots: &[PathBuf], shell: always::Shell) -> Verdict {
    review_read_only_inner(params, allowed_roots, false, shell)
}

#[cfg(test)]
pub(super) fn review_read_only(params: &Value, allowed_roots: &[PathBuf]) -> Verdict {
    review_read_only_for(params, allowed_roots, always::Shell::Posix)
}

/// Evaluates whether a permission request while the agent is in Plan Mode may be covered by
/// `"Allow all while it plans"` (`ALLOW_WHILE_PLANNING`). Plan exit / mode-switch cards and
/// mutating commands or file writes are never auto-approved while planning.
pub(super) fn review_while_planning_for(params: &Value, allowed_roots: &[PathBuf], shell: always::Shell) -> bool {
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
pub(super) fn is_workspace_mutating_for(params: &Value, allowed_roots: &[PathBuf], shell: always::Shell) -> bool {
    let call = &params["toolCall"];
    let kind = call["kind"].as_str().unwrap_or("");
    if super::tool::auto_allow(call).is_some()
        || mcp_read_only_summary(call).is_some()
        || read_only_web_summary(call, kind).is_some()
    {
        return false;
    }
    let effective_kind = if kind.is_empty() && always::command_line(params).is_some() { "execute" } else { kind };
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
    shell: always::Shell,
) -> Verdict {
    let call = &params["toolCall"];
    let kind = call["kind"].as_str().unwrap_or("");
    if let Some(summary) = super::tool::auto_allow_read_only(call) {
        return Verdict::Allow(summary.to_owned());
    }
    if super::tool::auto_allow(call).is_some() {
        return Verdict::Deny("This role runs read-only; mutating Icebow tools are blocked.".into());
    }
    if let Some(summary) = mcp_read_only_summary(call) {
        return Verdict::Allow(summary);
    }
    if is_mcp_tool_call(call) {
        let label = super::shape::mcp_tool_identity(call)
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
    let effective_kind = if kind.is_empty() && always::command_line(params).is_some() { "execute" } else { kind };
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
            let line =
                always::command_line(params).or_else(|| allow_title_fallback.then(|| call["title"].as_str()).flatten());
            let Some(line) = line else {
                return Verdict::Deny("Unrecognized shell command blocked in read-only role.".into());
            };
            let Some(parsed) = always::parse_line_for(line, shell) else {
                return Verdict::Deny("Shell redirections or subshells are blocked in read-only role.".into());
            };
            if parsed.is_empty() {
                return Verdict::Deny("Empty shell command blocked in read-only role.".into());
            }
            let roots = expanded_roots(allowed_roots);
            if line_escapes_or_hard_gates(&parsed, &roots) {
                return Verdict::Deny("Sensitive or out-of-workspace command blocked in read-only role.".into());
            }
            let mut effective_cwd = roots.first().cloned();
            let mut has_substantive = false;
            for entry in &parsed {
                let cmd = &entry.words;
                if always::is_cd(cmd) {
                    if let Some(base) = effective_cwd.as_deref() {
                        effective_cwd = resolve_target_path(&cmd[1], base);
                    }
                    continue;
                }
                has_substantive = true;
                if !is_strictly_read_only_command(cmd, effective_cwd.as_deref(), &roots) {
                    return Verdict::Deny(
                        "This role runs read-only; only read-only inspection and read-only git/gh commands are allowed."
                            .into(),
                    );
                }
            }
            if has_substantive {
                Verdict::Allow(compact_summary(line))
            } else {
                Verdict::Deny(
                    "This role runs read-only; only read-only inspection and read-only git/gh commands are allowed."
                        .into(),
                )
            }
        }
        _ => {
            let detail = super::shape::call_title(call, None)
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
    let summary = super::shape::call_title(call, None)
        .or_else(|| {
            call["rawInput"]["query"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|q| format!("Search {q}"))
        })
        .or_else(|| {
            call["rawInput"]["url"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|u| format!("Fetch {u}"))
        })
        .unwrap_or_else(|| if tool_name.is_empty() { "Web fetch".to_owned() } else { tool_name.to_owned() });
    Some(compact_summary(&summary))
}

fn is_trusted_program_token(
    raw: &str,
    effective_cwd: Option<&Path>,
    roots: &[PathBuf],
    allow_workspace_gradlew: bool,
) -> bool {
    if !raw.contains('/') && !raw.contains('\\') {
        return true;
    }
    if allow_workspace_gradlew && matches!(raw, "./gradlew" | ".\\gradlew" | "./gradlew.bat" | ".\\gradlew.bat") {
        let Some(base) = effective_cwd else { return false };
        return resolve_target_path(raw, base)
            .is_some_and(|p| !is_sensitive_path(&p) && roots.iter().any(|r| p.starts_with(r)));
    }
    let path = Path::new(raw);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return false;
    }
    let Some(parent) = path.parent().and_then(|p| p.to_str()) else { return false };
    matches!(parent, "/bin" | "/usr/bin" | "/usr/local/bin" | "/opt/homebrew/bin")
}

fn is_strictly_read_only_command(command: &[String], effective_cwd: Option<&Path>, roots: &[PathBuf]) -> bool {
    let Some(raw) = command.first() else { return false };
    if !is_trusted_program_token(raw, effective_cwd, roots, false) {
        return false;
    }
    let prog = base_program(raw);
    let args = &command[1..];
    match prog.as_str() {
        "git" => is_read_only_git(command),
        "gh" => is_read_only_gh(command),
        "glab" => is_read_only_glab(command),
        "tea" => is_read_only_tea(command),
        "az" => is_read_only_az(command),
        "find" => !args.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fprintf" | "-fprint0" | "-fls"
            )
        }),
        _ => READ_ONLY_PROGRAMS.contains(&prog.as_str()) && !writes_or_runs(&prog, args),
    }
}

/// Whether arguments turn a program that otherwise only reads into one that writes a file or runs
/// another program: `sort -o`, `yq -i`, `tree -o`, `rg --pre`, `uniq in out`, `file -C`.
fn writes_or_runs(prog: &str, args: &[String]) -> bool {
    let flag = |short: &str, long: &str| {
        args.iter().any(|arg| {
            let arg = arg.as_str();
            (!short.is_empty() && arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains(short))
                || (!long.is_empty() && (arg == long || arg.starts_with(&format!("{long}="))))
        })
    };
    match prog {
        "sort" => flag("o", "--output"),
        "yq" => flag("i", "--inplace"),
        "tree" => flag("o", ""),
        "file" => flag("C", "--compile"),
        "rg" => flag("", "--pre"),
        "ag" => flag("", "--pager"),
        "fd" => flag("x", "--exec") || flag("X", "--exec-batch"),
        "uniq" => args.iter().filter(|arg| !arg.starts_with('-')).count() > 1,
        "date" => flag("s", "--set") || args.iter().any(|arg| !arg.starts_with('-') && !arg.starts_with('+')),
        _ => false,
    }
}

fn is_read_only_git(command: &[String]) -> bool {
    // Skip leading git global flags like `-C <dir>` or `--no-pager`; refuse the ones that can make
    // git run another program (`-c core.pager=…`, `-c alias.…`, `--exec-path`).
    let mut i = 1;
    while i < command.len() {
        let arg = command[i].as_str();
        if arg.starts_with("-c")
            || matches!(arg, "--config-env" | "--namespace" | "--super-prefix")
            || arg.starts_with("--config-env=")
            || arg.starts_with("--exec-path")
            || arg.starts_with("--namespace=")
            || arg.starts_with("--super-prefix=")
        {
            return false;
        }
        if matches!(arg, "-C" | "--git-dir" | "--work-tree") {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    let Some(sub) = command.get(i).map(String::as_str) else { return false };
    let rest = &command[i + 1..];
    // `--output=<file>` writes a file; `-O<cmd>` / `--open-files-in-pager` and `--ext-diff` run one.
    // `--no-index` is allowed only for `git diff` after `git_touches_disallowed_path` checks every
    // positional path against `allowed_roots`.
    let runs_or_writes = rest.iter().any(|a| {
        let a = a.as_str();
        (a == "--no-index" && sub != "diff")
            || a.starts_with("--output")
            || a.starts_with("--open-files-in-pager")
            || a == "--ext-diff"
            || (sub == "grep" && a.starts_with("-O"))
    });
    if runs_or_writes {
        return false;
    }
    match sub {
        "status" | "diff" | "log" | "show" | "rev-parse" | "ls-files" | "ls-tree" | "blame" | "describe"
        | "shortlog" | "grep" | "merge-base" | "cat-file" | "rev-list" | "for-each-ref" => true,
        "branch" => !rest.iter().any(|a| {
            matches!(
                a.as_str(),
                "-d" | "-D" | "-m" | "-M" | "-c" | "-C" | "--delete" | "--move" | "--copy" | "--set-upstream-to"
            ) || !a.starts_with('-')
        }),
        _ => false,
    }
}

fn is_read_only_gh(command: &[String]) -> bool {
    let sub = command.get(1).map(String::as_str);
    let action = command.get(2).map(String::as_str);
    matches!(
        (sub, action),
        (Some("pr"), Some("view" | "diff" | "checks" | "list" | "status"))
            | (Some("issue"), Some("view" | "list" | "status"))
            | (Some("run"), Some("view" | "list"))
            | (Some("repo"), Some("view"))
    )
}

fn is_read_only_glab(command: &[String]) -> bool {
    let sub = command.get(1).map(String::as_str);
    let action = command.get(2).map(String::as_str);
    matches!(
        (sub, action),
        (Some("mr"), Some("view" | "diff" | "list" | "ls" | "status"))
            | (Some("issue"), Some("view" | "list" | "ls"))
            | (Some("ci"), Some("view" | "status" | "list" | "get" | "trace"))
            | (Some("repo"), Some("view"))
    )
}

fn is_read_only_tea(command: &[String]) -> bool {
    let sub = command.get(1).map(String::as_str);
    let action = command.get(2).map(String::as_str);
    matches!(
        (sub, action),
        (Some("pr" | "pulls"), Some("list" | "ls" | "detail"))
            | (Some("issues" | "issue" | "i"), Some("list" | "ls"))
            | (Some("repos" | "repo"), Some("list" | "ls"))
    )
}

fn is_read_only_az(command: &[String]) -> bool {
    let pos = az_positionals(command);
    matches!(
        pos.as_slice(),
        ["repos", "pr", "list" | "show"]
            | ["repos", "list" | "show"]
            | ["repos", "ref", "list"]
            | ["repos", "pr", "reviewer" | "policy" | "work-item", "list"]
    )
}

fn az_positionals(command: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut i = 1;
    while i < command.len() {
        let arg = command[i].as_str();
        if arg == "--" {
            break;
        }
        if matches!(
            arg,
            "-o" | "--output"
                | "--query"
                | "--subscription"
                | "--org"
                | "--organization"
                | "-p"
                | "--project"
                | "-r"
                | "--repository"
                | "--id"
                | "--status"
                | "--source-branch"
                | "--target-branch"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        out.push(arg);
        i += 1;
    }
    out
}

/// Evaluates a workspace file tool (`read`, `search`, `edit`, `write`) for ACP modes that
/// auto-accept edits (`auto`, `accept-edits`, `acceptEdits`) when Guardian is otherwise off.
/// Returns `Some(summary)` only for `Classification::Safe`, never auto-approving shell commands,
/// sensitive paths, or paths outside `allowed_roots` (and their linked git worktrees).
pub(super) fn review_auto_file_tool(params: &Value, allowed_roots: &[PathBuf]) -> Option<String> {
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
pub(super) fn will_run_async_classifier_for(
    params: &Value,
    allowed_roots: &[PathBuf],
    plugin_classifier: Option<&PluginClassifier>,
    shell: always::Shell,
) -> bool {
    if classify_for(params, allowed_roots, shell) != Classification::Ambiguous {
        return false;
    }
    plugin_classifier.is_some() || std::env::var(CLASSIFIER_ENV).ok().is_some_and(|cmd| !cmd.trim().is_empty())
}

/// Evaluates an ACP permission request using the layered Guardian policy.
pub(super) async fn review_for(
    params: &Value,
    allowed_roots: &[PathBuf],
    plugin_classifier: Option<&PluginClassifier>,
    shell: always::Shell,
) -> Verdict {
    let reviewer = std::env::var(CLASSIFIER_ENV).ok().filter(|cmd| !cmd.trim().is_empty());
    review_with_plugins_for(params, allowed_roots, reviewer.as_deref(), plugin_classifier, shell).await
}

#[cfg(all(test, unix))]
pub(super) async fn review_with_classifier(
    params: &Value,
    allowed_roots: &[PathBuf],
    reviewer_cmd: Option<&str>,
) -> Verdict {
    review_with_plugins_for(params, allowed_roots, reviewer_cmd, None, always::Shell::Posix).await
}

#[cfg(test)]
pub(super) async fn review_with_plugins(
    params: &Value,
    allowed_roots: &[PathBuf],
    reviewer_cmd: Option<&str>,
    plugin_classifier: Option<&PluginClassifier>,
) -> Verdict {
    review_with_plugins_for(params, allowed_roots, reviewer_cmd, plugin_classifier, always::Shell::Posix).await
}

async fn review_with_plugins_for(
    params: &Value,
    allowed_roots: &[PathBuf],
    reviewer_cmd: Option<&str>,
    plugin_classifier: Option<&PluginClassifier>,
    shell: always::Shell,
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

fn is_mcp_tool_call(call: &Value) -> bool {
    super::shape::is_mcp_call(
        call,
        call["name"].as_str().unwrap_or_default(),
        call["title"].as_str().unwrap_or_default(),
    )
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
    if !is_mcp_tool_call(call) {
        return None;
    }
    if !mcp_annotation_bool(call, "readOnlyHint") || mcp_annotation_bool(call, "destructiveHint") {
        return None;
    }
    let label = super::shape::mcp_tool_identity(call)
        .map(|(_, _, label)| label)
        .or_else(|| call["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
        .unwrap_or_else(|| "MCP read".to_owned());
    Some(compact_summary(&label))
}

/// Deterministic classification into `Safe`, `HardGate`, or `Ambiguous`.
pub(super) fn classify_for(params: &Value, allowed_roots: &[PathBuf], shell: always::Shell) -> Classification {
    let call = &params["toolCall"];
    if super::tool::is_gated_preview_act_call(call) {
        return Classification::HardGate;
    }
    if is_mcp_tool_call(call) {
        return match mcp_read_only_summary(call) {
            Some(summary) => Classification::Safe(summary),
            None => Classification::Ambiguous,
        };
    }
    let kind = call["kind"].as_str().unwrap_or("");
    if kind == "execute" || (kind.is_empty() && always::command_line(params).is_some()) {
        return classify_execute(params, allowed_roots, shell);
    }
    if matches!(kind, "read" | "search" | "edit" | "write") {
        return classify_file_tool(call, kind, allowed_roots);
    }
    Classification::Ambiguous
}

#[cfg(test)]
pub(super) fn classify(params: &Value, allowed_roots: &[PathBuf]) -> Classification {
    classify_for(params, allowed_roots, always::Shell::Posix)
}

/// Whether an execute permission request hits any Layer 1 HardGate or escapes `allowed_roots`
/// (including via compound `cd` or `< file` input redirections). Session-stored `Allowed` prefixes
/// and routine git auto-allow must never bypass this check.
pub(super) fn is_hard_gated_or_disallowed_for(params: &Value, allowed_roots: &[PathBuf], shell: always::Shell) -> bool {
    let call = &params["toolCall"];
    if super::tool::is_gated_preview_act_call(call) {
        return true;
    }
    if is_mcp_tool_call(call) {
        return false;
    }
    let kind = call["kind"].as_str().unwrap_or_default();
    let is_exec = kind == "execute" || (kind.is_empty() && always::command_line(params).is_some());
    if !is_exec {
        return false;
    }
    let Some(line) = always::command_line(params) else { return true };
    let Some(parsed) = always::parse_line_for(line, shell) else { return true };
    if parsed.is_empty() {
        return true;
    }
    let roots = expanded_roots(allowed_roots);
    line_escapes_or_hard_gates(&parsed, &roots)
}

fn has_windows_cmd_metachar_hazard(line: &str) -> bool {
    // `cmd.exe /C` treats single quotes as literal characters (not quoting `&`, `|`, `>`), expands
    // `%VAR%` and `!VAR!`, and treats `^` as an escape character.
    line.chars().any(|c| matches!(c, '\'' | '%' | '^' | '!'))
}

/// Checks whether a `start_dev_server` command string is a deterministic safe workspace dev-server
/// invocation when Guardian is enabled (no subshells, redirections, `UNTOLD` wrappers, hard-gated
/// commands, or out-of-workspace paths).
pub(crate) fn is_safe_dev_server_command(line: &str, allowed_roots: &[PathBuf]) -> bool {
    is_safe_dev_server_command_for(line, allowed_roots, cfg!(windows))
}

pub(super) fn is_safe_dev_server_command_for(line: &str, allowed_roots: &[PathBuf], windows_cmd: bool) -> bool {
    if windows_cmd && has_windows_cmd_metachar_hazard(line) {
        return false;
    }
    let shell = if windows_cmd { always::Shell::PowerShell } else { always::Shell::Posix };
    let Some(parsed) = always::parse_line_for(line, shell) else { return false };
    if parsed.is_empty() {
        return false;
    }
    let roots = expanded_roots(allowed_roots);
    if roots.is_empty() || line_escapes_or_hard_gates(&parsed, &roots) {
        return false;
    }
    let mut effective_cwd = roots.first().cloned();
    let mut has_substantive = false;
    for entry in &parsed {
        let cmd = &entry.words;
        if always::is_cd(cmd) {
            if let Some(base) = effective_cwd.as_deref() {
                effective_cwd = resolve_target_path(&cmd[1], base);
            }
            continue;
        }
        has_substantive = true;
        if !is_safe_command(cmd, effective_cwd.as_deref(), &roots)
            && !is_safe_dev_server_entry(cmd, effective_cwd.as_deref(), &roots)
        {
            return false;
        }
    }
    has_substantive
}

/// Checks whether a background watch command string is deterministically safe within `allowed_roots`
/// when Guardian is enabled (no hard-gated programs, subshells, redirections, or out-of-workspace paths).
pub(crate) fn is_safe_watch_command(line: &str, allowed_roots: &[PathBuf]) -> bool {
    is_safe_watch_command_for(line, allowed_roots, cfg!(windows))
}

pub(super) fn is_safe_watch_command_for(line: &str, allowed_roots: &[PathBuf], windows_cmd: bool) -> bool {
    if windows_cmd && has_windows_cmd_metachar_hazard(line) {
        return false;
    }
    let shell = if windows_cmd { always::Shell::PowerShell } else { always::Shell::Posix };
    let params = json!({ "toolCall": { "kind": "execute", "rawInput": { "command": line } } });
    matches!(classify_for(&params, allowed_roots, shell), Classification::Safe(_))
}

fn is_safe_dev_server_entry(command: &[String], effective_cwd: Option<&Path>, roots: &[PathBuf]) -> bool {
    let Some(raw_prog) = command.first() else { return false };
    if !is_trusted_program_token(raw_prog, effective_cwd, roots, true) {
        return false;
    }
    let prog = base_program(raw_prog);
    let args = if command.len() > 1 { &command[1..] } else { &[] };
    if !safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots) {
        return false;
    }
    let sub = command.get(1).map(String::as_str);
    match prog.as_str() {
        "npm" | "pnpm" | "yarn" | "bun" => match sub {
            Some("dev" | "start" | "serve" | "preview") => true,
            Some("run") => command.get(2).is_some_and(|script| is_safe_package_script_name(script)),
            _ => false,
        },
        "npx" => sub
            .is_some_and(|tool| SAFE_JS_BINARIES.contains(&tool) || matches!(tool, "serve" | "http-server" | "trunk")),
        "trunk" => matches!(sub, Some("serve" | "watch" | "build")),
        "cargo" => matches!(sub, Some("run")),
        "python" | "python3" => sub == Some("-m") && command.get(2).map(String::as_str) == Some("http.server"),
        _ => false,
    }
}

fn line_escapes_or_hard_gates(parsed: &[always::ParsedCommand], roots: &[PathBuf]) -> bool {
    let mut effective_cwd = roots.first().cloned();
    for entry in parsed {
        let cmd = &entry.words;
        for read_target in &entry.reads {
            if is_disallowed_candidate_at(read_target, effective_cwd.as_deref(), roots, true) {
                return true;
            }
        }
        if always::base_program_lower(cmd.first().map_or("", String::as_str)) == "cd" {
            if !always::is_cd(cmd) {
                return true;
            }
            if !roots.is_empty() {
                let Some(base) = effective_cwd.as_deref() else { return true };
                let Some(resolved) = resolve_target_path(&cmd[1], base) else { return true };
                if is_sensitive_path(&resolved) || !roots.iter().any(|r| resolved.starts_with(r)) {
                    return true;
                }
                effective_cwd = Some(resolved);
            } else if is_disallowed_candidate_at(&cmd[1], None, roots, true) {
                return true;
            }
            continue;
        }
        if is_hard_gated_command(cmd) || touches_disallowed_path_at(cmd, effective_cwd.as_deref(), roots) {
            return true;
        }
    }
    false
}

fn classify_execute(params: &Value, allowed_roots: &[PathBuf], shell: always::Shell) -> Classification {
    let Some(line) = always::command_line(params) else { return Classification::HardGate };
    let Some(parsed) = always::parse_line_for(line, shell) else {
        // Contains subshells, unsafe redirects, `sudo`/`sh`/`xargs`/`eval`, or unparsed syntax.
        return Classification::HardGate;
    };
    if parsed.is_empty() {
        return Classification::HardGate;
    }
    let roots = expanded_roots(allowed_roots);
    if line_escapes_or_hard_gates(&parsed, &roots) {
        return Classification::HardGate;
    }
    let mut effective_cwd = roots.first().cloned();
    let mut has_substantive = false;
    for entry in &parsed {
        let cmd = &entry.words;
        if always::is_cd(cmd) {
            if let Some(base) = effective_cwd.as_deref() {
                effective_cwd = resolve_target_path(&cmd[1], base);
            }
            continue;
        }
        has_substantive = true;
        if !is_safe_command(cmd, effective_cwd.as_deref(), &roots) {
            return Classification::Ambiguous;
        }
    }
    if has_substantive {
        return Classification::Safe(compact_summary(line));
    }
    Classification::Ambiguous
}

/// Checks whether a read/inspection shell command references a sensitive path or escapes `allowed_roots`.
fn touches_disallowed_path_at(command: &[String], effective_cwd: Option<&Path>, roots: &[PathBuf]) -> bool {
    let Some(raw_prog) = command.first() else { return false };
    let prog = base_program(raw_prog);
    if prog == "git" {
        return git_touches_disallowed_path_at(command, effective_cwd, roots);
    }
    if matches!(prog.as_str(), "gh" | "glab" | "tea" | "az") {
        return forge_cli_touches_disallowed_path_at(command, effective_cwd, roots);
    }
    if prog == "cargo" {
        return flag_paths_escape_workspace(
            &command[1..],
            &["--manifest-path", "--target-dir", "--out-dir", "-C"],
            effective_cwd,
            roots,
        );
    }
    if prog == "go" {
        return flag_paths_escape_workspace(&command[1..], &["-C", "-o", "-modfile"], effective_cwd, roots);
    }
    let inspects_paths = matches!(
        prog.as_str(),
        "cat"
            | "type"
            | "more"
            | "get-content"
            | "gc"
            | "select-string"
            | "sls"
            | "head"
            | "tail"
            | "wc"
            | "file"
            | "stat"
            | "rg"
            | "grep"
            | "egrep"
            | "fgrep"
            | "ag"
            | "fd"
            | "find"
            | "ls"
            | "ll"
            | "tree"
            | "jq"
            | "yq"
            | "diff"
            | "cmp"
            | "sort"
            | "uniq"
            | "cut"
            | "du"
            | "realpath"
            | "readlink"
            | "sed"
    );
    if !inspects_paths {
        return false;
    }
    for arg in command.iter().skip(1) {
        let candidate = if let Some((_, rhs)) = arg.split_once('=') {
            if arg.starts_with('-') { rhs } else { arg.as_str() }
        } else if arg.starts_with('-') {
            // Check attached path on short flags like `grep -f/etc/passwd`, `grep -rnIf/etc/passwd`, or `-f../outside`.
            let rest = arg
                .strip_prefix('-')
                .filter(|s| !s.starts_with('-'))
                .and_then(|s| s.chars().next().map(|c| &s[c.len_utf8()..]))
                .unwrap_or("");
            if rest.starts_with('~') || rest.starts_with('/') || rest.starts_with('\\') || rest.contains("..") {
                rest
            } else if let Some(idx) = rest.find(['~', '/', '\\']) {
                &rest[idx..]
            } else {
                continue;
            }
        } else {
            arg.as_str()
        };
        if is_disallowed_candidate_at(candidate, effective_cwd, roots, true) {
            return true;
        }
    }
    false
}

fn forge_cli_touches_disallowed_path_at(command: &[String], effective_cwd: Option<&Path>, roots: &[PathBuf]) -> bool {
    let mut i = 1;
    while i < command.len() {
        let arg = command[i].as_str();
        if matches!(arg, "-F" | "--body-file" | "--description-file" | "--input" | "--file") {
            let Some(file) = command.get(i + 1).map(String::as_str) else { return true };
            if file != "-" && is_disallowed_candidate_at(file, effective_cwd, roots, true) {
                return true;
            }
            i += 2;
            continue;
        }
        if let Some(file) = arg
            .strip_prefix("--body-file=")
            .or_else(|| arg.strip_prefix("--description-file="))
            .or_else(|| arg.strip_prefix("--input="))
            .or_else(|| arg.strip_prefix("--file="))
            .or_else(|| (!arg.starts_with("--")).then(|| arg.strip_prefix("-F")).flatten())
            .filter(|rest| !rest.is_empty() && *rest != "-")
            && is_disallowed_candidate_at(file, effective_cwd, roots, true)
        {
            return true;
        }
        i += 1;
    }
    false
}

fn is_git_non_path_value_flag(sub: &str, arg: &str) -> bool {
    match sub {
        "commit" => {
            matches!(
                arg,
                "-m" | "--message"
                    | "--author"
                    | "--date"
                    | "--cleanup"
                    | "--trailer"
                    | "-c"
                    | "-C"
                    | "--reedit-message"
                    | "--reuse-message"
                    | "--fixup"
                    | "--squash"
            ) || (arg.starts_with('-')
                && !arg.starts_with("--")
                && arg.ends_with('m')
                && arg[1..].chars().all(|c| matches!(c, 'a' | 's' | 'n' | 'q' | 'v' | 'e' | 'm')))
        }
        "merge" | "tag" | "stash" | "notes" => {
            matches!(arg, "-m" | "--message" | "-s" | "--strategy" | "-X" | "--strategy-option")
        }
        "log" | "rev-list" | "shortlog" | "show" => matches!(
            arg,
            "-n" | "--max-count"
                | "--grep"
                | "--author"
                | "--committer"
                | "--format"
                | "--pretty"
                | "--since"
                | "--until"
                | "--after"
                | "--before"
                | "-S"
                | "-G"
        ),
        "switch" | "checkout" => matches!(arg, "-c" | "-C" | "-b" | "-B"),
        "push" | "fetch" | "pull" => matches!(
            arg,
            "-o" | "--push-option"
                | "--server-option"
                | "-j"
                | "--jobs"
                | "--depth"
                | "--deepen"
                | "--shallow-since"
                | "--shallow-exclude"
                | "--negotiation-tip"
                | "--refmap"
                | "-s"
                | "--strategy"
                | "-X"
                | "--strategy-option"
        ),
        _ => false,
    }
}

fn git_touches_disallowed_path_at(command: &[String], effective_cwd: Option<&Path>, roots: &[PathBuf]) -> bool {
    let no_index = command.iter().any(|arg| arg == "--no-index");
    let mut cwd = effective_cwd.map(Path::to_path_buf);
    let mut sub: Option<&str> = None;
    let mut i = 1;
    let mut after_double_dash = false;
    while i < command.len() {
        let arg = command[i].as_str();
        if after_double_dash {
            if is_disallowed_candidate_at(arg, cwd.as_deref(), roots, no_index) {
                return true;
            }
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        if sub.is_none() && matches!(arg, "-C" | "--git-dir" | "--work-tree") {
            let Some(target) = command.get(i + 1).map(String::as_str) else { return true };
            if target != "-" && is_disallowed_candidate_at(target, cwd.as_deref(), roots, true) {
                return true;
            }
            if arg == "-C"
                && let Some(base) = cwd.as_deref()
            {
                cwd = resolve_target_path(target, base);
            }
            i += 2;
            continue;
        }
        if sub.is_none()
            && let Some(target) = arg
                .strip_prefix("--git-dir=")
                .or_else(|| arg.strip_prefix("--work-tree="))
                .or_else(|| (!arg.starts_with("--")).then(|| arg.strip_prefix("-C")).flatten())
                .filter(|rest| !rest.is_empty() && *rest != "-")
        {
            if is_disallowed_candidate_at(target, cwd.as_deref(), roots, true) {
                return true;
            }
            if arg.starts_with("-C")
                && let Some(base) = cwd.as_deref()
            {
                cwd = resolve_target_path(target, base);
            }
            i += 1;
            continue;
        }
        if sub.is_some() && matches!(arg, "-F" | "--file" | "--output") {
            let Some(target) = command.get(i + 1).map(String::as_str) else { return true };
            if target != "-" && is_disallowed_candidate_at(target, cwd.as_deref(), roots, true) {
                return true;
            }
            i += 2;
            continue;
        }
        if sub.is_some()
            && let Some(target) = arg
                .strip_prefix("--file=")
                .or_else(|| arg.strip_prefix("--output="))
                .or_else(|| (!arg.starts_with("--")).then(|| arg.strip_prefix("-F")).flatten())
                .filter(|rest| !rest.is_empty() && *rest != "-")
        {
            if is_disallowed_candidate_at(target, cwd.as_deref(), roots, true) {
                return true;
            }
            i += 1;
            continue;
        }
        if let Some(sub_name) = sub
            && is_git_non_path_value_flag(sub_name, arg)
        {
            i += 2;
            continue;
        }
        if !arg.starts_with('-') {
            if sub.is_none() {
                sub = Some(arg);
                i += 1;
                continue;
            }
            if arg != "-" && is_disallowed_candidate_at(arg, cwd.as_deref(), roots, no_index) {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_disallowed_candidate_at(
    candidate: &str,
    effective_cwd: Option<&Path>,
    roots: &[PathBuf],
    check_relative: bool,
) -> bool {
    if candidate.is_empty() || candidate == "/dev/null" {
        return false;
    }
    if candidate.starts_with('~') {
        return true;
    }
    let path = Path::new(candidate);
    if is_sensitive_path(path) {
        return true;
    }
    let has_parent = path.components().any(|c| matches!(c, Component::ParentDir));
    let rooted = path.is_absolute() || path.has_root();
    if rooted || has_parent || check_relative {
        if roots.is_empty() {
            return rooted || has_parent;
        }
        let base = effective_cwd.unwrap_or(&roots[0]);
        let resolved = resolve_target_path(candidate, base)
            .unwrap_or_else(|| if rooted { normalize_lexical(path) } else { normalize_lexical(&base.join(path)) });
        if is_sensitive_path(&resolved) || !roots.iter().any(|root| resolved.starts_with(root)) {
            return true;
        }
    }
    false
}

fn classify_file_tool(call: &Value, kind: &str, allowed_roots: &[PathBuf]) -> Classification {
    let paths = extract_paths(call);
    if paths.is_empty() {
        // Read/search without explicit paths (e.g., workspace-wide grep) is safe; edits require known paths.
        return if matches!(kind, "read" | "search") {
            let summary = super::shape::call_title(call, None).unwrap_or_else(|| kind.to_owned());
            Classification::Safe(compact_summary(&summary))
        } else {
            Classification::Ambiguous
        };
    }
    let roots = expanded_roots(allowed_roots);
    if roots.is_empty() {
        return Classification::Ambiguous;
    }
    let mut first_resolved = None;
    for raw in &paths {
        let Some(resolved) = resolve_target_path(raw, &roots[0]) else {
            return Classification::HardGate;
        };
        if is_sensitive_path(&resolved) {
            return Classification::HardGate;
        }
        if !matches!(kind, "read" | "search")
            && resolved.components().any(|c| c.as_os_str().to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git")))
        {
            return Classification::HardGate;
        }
        if !roots.iter().any(|root| resolved.starts_with(root)) {
            return Classification::HardGate;
        }
        if first_resolved.is_none() {
            first_resolved = Some(resolved);
        }
    }
    let fallback = first_resolved.as_deref().and_then(|p| p.to_str());
    let summary = super::shape::call_title(call, fallback).unwrap_or_else(|| kind.to_owned());
    Classification::Safe(compact_summary(&summary))
}

fn extract_paths(call: &Value) -> Vec<String> {
    let mut found = Vec::new();
    let input = &call["rawInput"];
    for key in ["path", "file_path", "filePath", "Path", "TargetFile", "AbsolutePath", "DirectoryPath", "SearchPath"] {
        if let Some(value) = input[key].as_str().filter(|s| !s.trim().is_empty()) {
            found.push(value.to_owned());
        }
    }
    if let Some(locations) = call["locations"].as_array() {
        for loc in locations {
            if let Some(path) = loc["path"].as_str().filter(|s| !s.trim().is_empty()) {
                found.push(path.to_owned());
            }
        }
    }
    found
}

fn flag_paths_escape_workspace(
    args: &[String],
    path_flags: &[&str],
    effective_cwd: Option<&Path>,
    roots: &[PathBuf],
) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if path_flags.contains(&arg) {
            let Some(val) = args.get(i + 1).map(String::as_str) else { return true };
            if is_disallowed_candidate_at(val, effective_cwd, roots, true) {
                return true;
            }
            i += 2;
            continue;
        }
        for flag in path_flags {
            if let Some(val) = arg.strip_prefix(flag).and_then(|rest| {
                rest.strip_prefix('=').or_else(|| (!flag.starts_with("--") && !rest.is_empty()).then_some(rest))
            }) && (val.is_empty() || is_disallowed_candidate_at(val, effective_cwd, roots, true))
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_hard_gated_command(command: &[String]) -> bool {
    let Some(raw_prog) = command.first() else { return true };
    let prog = base_program(raw_prog);
    if HARD_GATED_PROGRAMS.contains(&prog.as_str()) {
        return true;
    }
    let sub = command.get(1).map(String::as_str);
    let action = command.get(2).map(String::as_str);
    let args = if command.len() > 2 { &command[2..] } else { &[] };
    match prog.as_str() {
        "git" => is_hard_gated_git(command),
        "gh" => {
            let (sub, action, rest) = forge_cli_subcommand(command, &["-R", "--repo", "--hostname"]);
            matches!(
                (sub, action),
                (Some("pr"), Some("merge" | "review" | "close" | "comment"))
                    | (Some("release"), Some("create" | "delete" | "edit" | "upload"))
                    | (Some("repo"), Some("delete" | "archive" | "edit" | "rename"))
                    | (Some("secret" | "variable"), Some("set" | "delete" | "remove"))
                    | (Some("auth"), Some("login" | "logout" | "token" | "refresh" | "switch"))
                    | (Some("issue"), Some("close" | "delete"))
            ) || (sub == Some("api") && is_mutating_gh_api(rest))
        }
        "glab" => {
            let (sub, action, rest) = forge_cli_subcommand(command, &["-R", "--repo"]);
            matches!(
                (sub, action),
                (Some("mr"), Some("merge" | "approve" | "revoke" | "close" | "reopen" | "note" | "delete"))
                    | (Some("release"), Some("create" | "delete" | "upload"))
                    | (Some("repo"), Some("delete" | "archive"))
                    | (Some("variable"), Some("set" | "delete" | "update"))
                    | (Some("auth"), Some("login" | "logout" | "status"))
                    | (Some("issue"), Some("close" | "delete" | "note"))
            ) || (sub == Some("api") && is_mutating_gh_api(rest))
        }
        "tea" => {
            let (sub, action, _) = forge_cli_subcommand(command, &["-l", "--login", "-r", "--repo"]);
            matches!(
                (sub, action),
                (Some("pr" | "pulls"), Some("merge" | "close" | "reopen" | "review" | "approve" | "reject"))
                    | (Some("issues" | "issue" | "i"), Some("close" | "reopen"))
                    | (Some("releases" | "release" | "r"), Some("create" | "delete" | "edit"))
                    | (Some("login" | "logins"), Some("add" | "delete" | "default"))
                    | (Some("repos" | "repo"), Some("delete"))
            )
        }
        "az" => {
            let pos = az_positionals(command);
            matches!(
                pos.as_slice(),
                ["repos", "pr", "update" | "complete" | "abandon" | "set-vote" | "checkout", ..]
                    | ["repos", "pr", "reviewer" | "work-item", "add" | "remove", ..]
                    | ["repos", "pr", "policy", "queue", ..]
                    | ["repos", "delete" | "create" | "update", ..]
                    | ["repos", "ref", "delete" | "create" | "lock" | "unlock", ..]
                    | ["devops", "login" | "logout" | "invoke", ..]
                    | ["login" | "logout", ..]
            )
        }
        // `--config` can name any program for cargo to run (`build.rustc-wrapper`, `target.*.runner`).
        "cargo" => {
            matches!(sub, Some("publish" | "owner" | "yank" | "login" | "logout" | "install"))
                || command.iter().skip(1).any(|a| a == "--config" || a.starts_with("--config="))
        }
        "flutter" | "dart" => sub == Some("pub") && action == Some("publish"),
        // `go env -w`/`-u` rewrite the person's Go settings for every project on the machine;
        // `-exec`/`-toolexec` invoke arbitrary external binaries.
        "go" => {
            (sub == Some("env") && args.iter().any(|a| matches!(a.as_str(), "-w" | "-u")))
                || command.iter().skip(1).any(|a| {
                    matches!(a.as_str(), "-exec" | "--exec" | "-toolexec" | "--toolexec")
                        || a.starts_with("-exec=")
                        || a.starts_with("--exec=")
                        || a.starts_with("-toolexec=")
                        || a.starts_with("--toolexec=")
                })
        }
        "cmake" => {
            (sub == Some("-E")
                && matches!(
                    action,
                    Some("rm" | "remove" | "remove_directory" | "env" | "chdir" | "chroot" | "capabilities")
                ))
                || command.iter().skip(1).any(|a| a == "-P" || (a.starts_with("-P") && !a.starts_with("--")))
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            matches!(sub, Some("publish" | "unpublish" | "login" | "adduser" | "token" | "deprecate"))
                || (matches!(sub, Some("install" | "i" | "add"))
                    && args.iter().any(|a| matches!(a.as_str(), "-g" | "--global")))
        }
        "docker" | "podman" => matches!(sub, Some("push" | "login" | "rm" | "rmi" | "system" | "volume")),
        "kubectl" => matches!(sub, Some("apply" | "delete" | "patch" | "replace" | "exec" | "scale" | "rollout")),
        "terraform" | "tofu" => matches!(sub, Some("apply" | "destroy" | "import" | "taint")),
        "cf" | "cloudflare" => is_hard_gated_cf(command),
        "wrangler" => matches!(sub, Some("deploy" | "publish" | "secret" | "delete" | "d1" | "kv" | "r2")),
        "twine" => matches!(sub, Some("upload")),
        "curl" | "wget" => command.iter().skip(1).any(|arg| {
            matches!(
                arg.as_str(),
                "-X" | "--request"
                    | "-d"
                    | "--data"
                    | "--data-raw"
                    | "--data-binary"
                    | "-F"
                    | "--form"
                    | "-T"
                    | "--upload-file"
            )
        }),
        "find" => command.iter().skip(1).any(|a| {
            matches!(
                a.as_str(),
                "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fprintf" | "-fprint0" | "-fls"
            )
        }),
        "sed" => command
            .iter()
            .skip(1)
            .any(|a| a == "-i" || a.starts_with("-i") || a == "--in-place" || a.starts_with("--in-place=")),
        _ => false,
    }
}

const CF_MUTATING_VERBS: &str = "deploy publish create delete remove update edit patch put set add \
    bulk-edit bulk-delete bulk-write bulk purge revoke reset rollback apply execute raw query upload import \
    enable disable cancel stop restart rotate transfer rename clear flush prune terminate";

const CF_VALUE_FLAGS: &str = "-z --zone --profile -m --mode --persist-to --event-code --worker --script-name \
    --worker-id --account-id --database-id --namespace-id --bucket-name --store-id --body --text --tag \
    --message --secrets-file --command";

fn is_hard_gated_cf(command: &[String]) -> bool {
    let mut at = 1;
    while let Some(arg) = command.get(at).map(String::as_str) {
        if matches!(arg, "-z" | "--zone" | "--profile" | "-m" | "--mode" | "--persist-to" | "--event-code") {
            at += 2;
            continue;
        }
        if arg.starts_with('-') {
            at += 1;
            continue;
        }
        break;
    }
    let Some(sub) = command.get(at).map(String::as_str) else { return false };
    let rest = &command[at + 1..];
    match sub {
        "deploy" | "previews" | "self-update" => true,
        "cli" | "docs" | "schema" | "complete" | "build" | "dev" | "init" | "migrate" => false,
        "auth" => cf_subcommand_tokens(rest).first().is_some_and(|action| {
            matches!(*action, "login" | "logout" | "create" | "delete" | "activate" | "deactivate")
        }),
        _ => cf_subcommand_tokens(rest).into_iter().any(|word| CF_MUTATING_VERBS.split_whitespace().any(|v| v == word)),
    }
}

fn cf_subcommand_tokens(args: &[String]) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if CF_VALUE_FLAGS.split_whitespace().any(|flag| flag == arg) {
            i += 2;
            continue;
        }
        if !arg.starts_with('-') {
            tokens.push(arg);
        }
        i += 1;
    }
    tokens
}

fn is_hard_gated_git(command: &[String]) -> bool {
    let mut at = 1;
    while let Some(arg) = command.get(at).map(String::as_str) {
        if arg.starts_with("-c")
            || arg == "--config-env"
            || arg.starts_with("--config-env=")
            || arg.starts_with("--exec-path")
        {
            return true;
        }
        if matches!(arg, "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix") {
            at += 2;
            continue;
        }
        if arg.starts_with('-') {
            at += 1;
            continue;
        }
        break;
    }
    let Some(sub) = command.get(at).map(String::as_str) else { return false };
    let args = &command[at + 1..];
    match sub {
        "reset" | "clean" | "rebase" | "filter-branch" | "filter-repo" | "restore" => true,
        "push" => args.iter().any(|a| always::is_git_push_unsafe(a)),
        "branch" => args.iter().any(|a| always::is_git_branch_destructive(a)),
        "checkout" | "switch" => {
            args.iter().any(|a| matches!(a.as_str(), "-f" | "--force" | "--discard-changes" | "--"))
        }
        "config" => args.iter().any(|a| matches!(a.as_str(), "--global" | "--system")),
        _ => false,
    }
}

/// Extracts `(subcommand, action, rest_after_subcommand)` for forge CLIs (`gh`, `glab`, `tea`),
/// skipping leading global flags such as `-R owner/repo` so flag reordering cannot bypass gates.
fn forge_cli_subcommand<'a>(
    command: &'a [String],
    value_flags: &[&str],
) -> (Option<&'a str>, Option<&'a str>, &'a [String]) {
    let mut i = 1;
    let mut sub_idx = None;
    while i < command.len() {
        let arg = command[i].as_str();
        if value_flags.contains(&arg) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        if let Some(s) = sub_idx {
            let s: usize = s;
            return (Some(command[s].as_str()), Some(arg), &command[s + 1..]);
        }
        sub_idx = Some(i);
        i += 1;
    }
    match sub_idx {
        Some(s) => (Some(command[s].as_str()), None, &command[s + 1..]),
        None => (None, None, &[]),
    }
}

fn is_mutating_gh_api(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "-f" | "-F" | "--raw-field" | "--field" | "--input")
            || arg.starts_with("-f")
            || arg.starts_with("-F")
            || arg.starts_with("--field=")
            || arg.starts_with("--raw-field=")
            || arg.starts_with("--input=")
        {
            return true;
        }
        if matches!(arg, "-X" | "--method") {
            let method = args.get(i + 1).map(String::as_str).unwrap_or("");
            if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
                return true;
            }
            i += 2;
            continue;
        }
        if let Some(method) = arg.strip_prefix("--method=")
            && !method.eq_ignore_ascii_case("GET")
            && !method.eq_ignore_ascii_case("HEAD")
        {
            return true;
        }
        i += 1;
    }
    false
}

fn is_safe_package_script_name(script: &str) -> bool {
    let s = script.trim();
    if s.is_empty() || s.starts_with('-') || s.contains('/') || s.contains('\\') {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    ![".js", ".mjs", ".cjs", ".ts", ".tsx", ".jsx", ".sh", ".py", ".ps1", ".cmd", ".bat"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Whether an `npm|pnpm|yarn|bun install` installs only what the project already declares: any
/// package named on the line would be fetched from a registry and run its install scripts.
fn installs_only_the_lockfile(args: &[String]) -> bool {
    args.iter().all(|a| {
        matches!(
            a.as_str(),
            "--frozen-lockfile"
                | "--immutable"
                | "--prefer-offline"
                | "--offline"
                | "--no-audit"
                | "--no-fund"
                | "--ignore-scripts"
                | "--silent"
        )
    })
}

/// Verifies that build/test/lint tool arguments contain no inline eval/preload execution flags and
/// no config/manifest/positional paths escaping `roots`.
fn safe_runner_args_stay_in_workspace(
    prog: &str,
    args: &[String],
    effective_cwd: Option<&Path>,
    roots: &[PathBuf],
) -> bool {
    const EXEC_FLAGS: &[&str] = &[
        "-e",
        "--eval",
        "-exec",
        "--exec",
        "-toolexec",
        "--toolexec",
        "-r",
        "--require",
        "--import",
        "--loader",
        "--experimental-loader",
        "--rulesdir",
        "--init-script",
        "--conftest",
    ];
    const STRICT_PATH_FLAGS: &[&str] = &[
        "-c",
        "--config",
        "--manifest-path",
        "--target-dir",
        "--out-dir",
        "--rootdir",
        "--justfile",
        "--working-directory",
        "--package-path",
        "--project-dir",
        "--build-file",
        "--settings-file",
        "-C",
        "--prefix",
    ];

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if EXEC_FLAGS.contains(&arg)
            || EXEC_FLAGS.iter().any(|f| arg.starts_with(&format!("{f}=")))
            || (matches!(prog, "gradle" | "gradlew") && (arg == "-I" || arg.starts_with("-I")))
            || (prog == "pytest" && (arg == "-o" || arg == "--override-ini" || arg.starts_with("--override-ini=")))
        {
            return false;
        }
        if STRICT_PATH_FLAGS.contains(&arg) {
            let Some(val) = args.get(i + 1).map(String::as_str) else { return false };
            if roots.is_empty() || is_disallowed_candidate_at(val, effective_cwd, roots, true) {
                return false;
            }
            i += 2;
            continue;
        }
        let mut matched_strict_eq = false;
        for flag in STRICT_PATH_FLAGS {
            if let Some(val) = arg.strip_prefix(&format!("{flag}=")) {
                if val.is_empty() || roots.is_empty() || is_disallowed_candidate_at(val, effective_cwd, roots, true) {
                    return false;
                }
                matched_strict_eq = true;
                break;
            }
        }
        if matched_strict_eq {
            i += 1;
            continue;
        }
        if let Some((_, rhs)) = arg.split_once('=') {
            if arg.starts_with('-') && is_disallowed_candidate_at(rhs, effective_cwd, roots, false) {
                return false;
            }
        } else if !arg.starts_with('-') && is_disallowed_candidate_at(arg, effective_cwd, roots, false) {
            return false;
        }
        i += 1;
    }
    true
}

fn is_safe_command(command: &[String], effective_cwd: Option<&Path>, roots: &[PathBuf]) -> bool {
    let Some(raw_prog) = command.first() else { return false };
    if !is_trusted_program_token(raw_prog, effective_cwd, roots, true) {
        return false;
    }
    if always::is_routine_git_or_gh_at(command, effective_cwd, roots) {
        return true;
    }
    let prog = base_program(raw_prog);
    let sub = command.get(1).map(String::as_str);
    let args = if command.len() > 1 { &command[1..] } else { &[] };

    if READ_ONLY_PROGRAMS.contains(&prog.as_str()) && !writes_or_runs(&prog, args) {
        return true;
    }
    match prog.as_str() {
        "find" => !args.iter().any(|a| {
            matches!(
                a.as_str(),
                "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fprintf" | "-fprint0" | "-fls"
            )
        }),
        "cargo" => {
            matches!(
                sub,
                Some(
                    "check"
                        | "test"
                        | "build"
                        | "clippy"
                        | "fmt"
                        | "doc"
                        | "metadata"
                        | "tree"
                        | "nextest"
                        | "bench"
                        | "verify-project"
                        | "pkgid"
                        | "--version"
                        | "-V"
                )
            ) && safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
        }
        "rustfmt" | "gofmt" | "golangci-lint" | "pytest" | "ruff" | "mypy" | "pyright" | "black" | "flake8" => {
            safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
        }
        "cmake" | "ninja" => args.len() == 1 && sub == Some("--version"),
        "rustc" => matches!(sub, Some("--version" | "-V" | "--print")) && args.len() <= 2,
        "npm" | "pnpm" | "yarn" | "bun" => {
            safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
                && match sub {
                    Some("run") => command.get(2).is_some_and(|script| is_safe_package_script_name(script)),
                    Some("install" | "i") => installs_only_the_lockfile(&command[2..]),
                    Some(
                        "test" | "lint" | "fmt" | "format" | "check" | "typecheck" | "build" | "ci" | "ls" | "list"
                        | "--version" | "-v",
                    ) => true,
                    _ => false,
                }
        }
        "npx" => {
            sub.is_some_and(|tool| SAFE_JS_BINARIES.contains(&tool))
                && safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
        }
        p if SAFE_JS_BINARIES.contains(&p) => safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots),
        "node" => match args {
            [flag] => matches!(flag.as_str(), "--version" | "-v"),
            [flag, target] if matches!(flag.as_str(), "--check" | "-c") => {
                !target.starts_with('-')
                    && !roots.is_empty()
                    && !is_disallowed_candidate_at(target, effective_cwd, roots, true)
            }
            _ => false,
        },
        "python" | "python3" => {
            safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
                && match sub {
                    Some("--version" | "-V") => args.len() == 1,
                    Some("-m") => matches!(
                        command.get(2).map(String::as_str),
                        Some(
                            "pytest" | "unittest" | "mypy" | "ruff" | "black" | "flake8" | "compileall" | "py_compile"
                        )
                    ),
                    _ => false,
                }
        }
        "uv" => {
            safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
                && match sub {
                    Some("sync" | "test" | "--version") => true,
                    Some("run") => matches!(
                        command.get(2).map(String::as_str),
                        Some("pytest" | "ruff" | "mypy" | "pyright" | "black" | "flake8")
                    ),
                    _ => false,
                }
        }
        "go" => {
            safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
                && (matches!(sub, Some("test" | "vet" | "build" | "fmt" | "list" | "version" | "env"))
                    || (sub == Some("mod")
                        && matches!(command.get(2).map(String::as_str), Some("tidy" | "verify" | "graph"))))
        }
        "make" => args.iter().all(|a| {
            matches!(
                a.as_str(),
                "-j" | "-k"
                    | "-n"
                    | "-s"
                    | "--silent"
                    | "--no-print-directory"
                    | "--dry-run"
                    | "--keep-going"
                    | "test"
                    | "check"
                    | "format"
                    | "check-format"
                    | "lint"
                    | "build"
                    | "help"
                    | "structure"
                    | "pr"
            ) || a.strip_prefix("-j").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        }),
        "just" => {
            matches!(sub, Some("test" | "check" | "lint" | "fmt" | "format" | "build" | "--list"))
                && safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
        }
        "swift" => {
            matches!(sub, Some("test" | "build" | "--version"))
                && safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
        }
        "xcodebuild" => {
            args.iter().any(|a| matches!(a.as_str(), "test" | "build" | "-version" | "-list"))
                && safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
        }
        "flutter" => {
            safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
                && (matches!(sub, Some("test" | "analyze" | "--version"))
                    || (sub == Some("pub") && command.get(2).map(String::as_str) == Some("get")))
        }
        "gradle" | "gradlew" => {
            matches!(sub, Some("test" | "check" | "build" | "assembleDebug" | "tasks"))
                && safe_runner_args_stay_in_workspace(&prog, args, effective_cwd, roots)
        }
        _ => false,
    }
}

fn base_program(raw: &str) -> String {
    always::base_program_lower(raw)
}

fn compact_summary(text: &str) -> String {
    let single: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= SUMMARY_MAX {
        return single;
    }
    let truncated: String = single.chars().take(SUMMARY_MAX - 1).collect();
    format!("{truncated}\u{2026}")
}

#[derive(Deserialize)]
struct ClassifierReply {
    verdict: String,
    #[serde(default)]
    reason: String,
}

async fn run_classifier(script: &str, params: &Value, allowed_roots: &[PathBuf]) -> Verdict {
    #[cfg(unix)]
    let mut command = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(script);
        c
    };
    #[cfg(windows)]
    let mut command = {
        let mut c = Command::new("cmd");
        // `cmd` reads its line as written, so quotes must not be escaped. `/S` strips the outer pair alone.
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{script}\""));
        c
    };

    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let Ok(mut child) = command.spawn() else { return Verdict::Ask };

    let payload = json!({
        "kind": params["toolCall"]["kind"],
        "title": params["toolCall"]["title"],
        "command": always::command_line(params),
        "rawInput": params["toolCall"]["rawInput"],
        "folders": allowed_roots.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
    });
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(payload.to_string().as_bytes()).await;
        let _ = stdin.shutdown().await;
    }

    let Ok(Ok(output)) = tokio::time::timeout(CLASSIFIER_TIMEOUT, child.wait_with_output()).await else {
        return Verdict::Ask;
    };
    if !output.status.success() {
        return Verdict::Ask;
    }
    let Ok(reply) = serde_json::from_slice::<ClassifierReply>(&output.stdout) else {
        return Verdict::Ask;
    };
    let summary = if reply.reason.trim().is_empty() {
        let fallback = always::command_line(params)
            .map(str::to_owned)
            .or_else(|| super::shape::call_title(&params["toolCall"], None));
        compact_summary(fallback.as_deref().unwrap_or("request"))
    } else {
        compact_summary(&reply.reason)
    };
    match reply.verdict.to_ascii_lowercase().as_str() {
        "allow" => Verdict::Allow(summary),
        "deny" => Verdict::Deny(summary),
        _ => Verdict::Ask,
    }
}

#[cfg(test)]
mod tests;
