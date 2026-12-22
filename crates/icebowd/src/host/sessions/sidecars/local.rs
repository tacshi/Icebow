//! Session-bound `@provider` sidecars: invoking, reusing, resetting, packing curated context,
//! syncing Main session follow-ups & diff deltas, injecting inline `@provider` outputs (or consult
//! hints) into the main session, and serving MCP `consult`, `list_sidecars`, `read_sidecar`, and
//! `read_main` tools.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    AGENT_AUTO, AgentOffer, Branching, BrowseSort, Call, ConsultSidecar, Event, HandedFile, HostId, Item, OptionKind,
    Project, ProjectId, ProviderHandle, Quote, SessionId, SessionSidecar, SessionState, SidecarAccess,
    SidecarContextMode, SidecarMirror, match_option_choice, provider_handles, resolve_provider_handle,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::super::{Sessions, recap};
use crate::{
    attached, files,
    host::shared::{Change, Screen, Settings, Shared},
    store::{Kept, Taken},
};

/// Maximum bytes of unified `git diff` packed inline into a sidecar prompt before falling back to
/// changed-file paths (so the sidecar can inspect large diffs directly with read-only tools).
const MAX_INLINE_DIFF_BYTES: usize = 24_576;
/// Maximum bytes of unified `git diff` returned by `read_main_diff` before truncating.
const MAX_READ_MAIN_DIFF_BYTES: usize = 120_000;
/// Maximum commits listed in the diff summary header.
const MAX_DIFF_LOG_COMMITS: usize = 30;
/// Maximum characters kept from a single sidecar reply when injected inline into Main or returned
/// by MCP `consult`/`read_sidecar`/`read_main`.
pub(super) const MAX_SIDECAR_INJECT_CHARS: usize = 16_000;
/// Maximum total characters of Main conversation delta auto-injected into a sidecar follow-up.
const MAX_MAIN_DELTA_CHARS: usize = 12_000;
/// Maximum characters kept for a single Main message inside a sidecar delta or initial goal pack.
const MAX_MAIN_DELTA_ENTRY_CHARS: usize = 6_000;
/// Maximum history entries returned by MCP `read_main(include_history: true)`.
const MAX_READ_MAIN_HISTORY_ENTRIES: usize = 24;
pub(super) const MAX_CONSULT_WAIT_SECS: u64 = 600;
const CONSULT_POLL_MS: u64 = 200;

/// Mutating Icebow MCP tools always hidden from read-only sidecars.
const READ_ONLY_DISABLED_TOOLS: &[&str] = &[
    "start_session",
    "message_session",
    "run_on_computer",
    "remote_job",
    "message_rex",
    "start_rex",
    "request_github_approval",
    "link_github_item",
    "watch_pull_request",
    "watch_background",
];
/// Icebow MCP tools always hidden from every sidecar (including `Workspace` sidecars) so a sidecar
/// cannot recursively consult another sidecar or propose host plugins.
const SIDECAR_DISABLED_TOOLS: &[&str] = &["consult", "propose_plugin"];

pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    let kept: String = text.chars().take(max_chars).collect();
    if kept.len() < text.len() {
        format!("{}\n[\u{2026} truncated; inspect files or use read_sidecar for more]", kept.trim_end())
    } else {
        kept
    }
}

/// Finds a real ancestor commit SHA that represents the branch base for `folder` (commits ahead of
/// trunk/upstream on a worktree or feature branch). Returns `None` when `HEAD` has no commits
/// ahead of its base branch.
pub(super) fn repo_branch_base(folder: &Path) -> Option<String> {
    if !files::is_repository(folder) {
        return None;
    }
    let head = files::git_output(folder, &["rev-parse", "--verify", "HEAD"])?;
    let current_branch = files::git_output(folder, &["symbolic-ref", "--short", "HEAD"]);
    let mut candidates: Vec<String> = Vec::new();
    // Prefer upstream tracking branch when HEAD is ahead of it.
    if let Some(upstream) = files::git_output(folder, &["rev-parse", "--abbrev-ref", "@{upstream}"]) {
        candidates.push(upstream);
    }
    for ref_name in [
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
        "refs/heads/main",
        "refs/heads/master",
    ] {
        // Don't compare a local trunk branch against itself.
        if let Some(ref br) = current_branch
            && ref_name == format!("refs/heads/{br}")
        {
            continue;
        }
        candidates.push(ref_name.to_owned());
    }
    for candidate in candidates {
        let Some(merge_base) = files::git_output(folder, &["merge-base", "HEAD", &candidate]) else {
            continue;
        };
        if merge_base != head {
            return Some(merge_base);
        }
    }
    None
}

/// Resolves the effective diff base for `folder`:
/// 1. `branch_base` (real ancestor commit ahead of trunk/upstream) when `HEAD` has commits ahead;
/// 2. `session_before` (earliest recorded `Kept.before` snapshot commit for the session) when it
///    differs from `HEAD` or the working tree;
/// 3. `None` (diff against `HEAD`).
pub(super) fn resolve_repo_diff_base(folder: &Path, session_before: Option<&str>) -> (Option<String>, Option<String>) {
    let branch_base = repo_branch_base(folder);
    if let Some(ref base) = branch_base {
        return (Some(base.clone()), Some(base.clone()));
    }
    if let Some(before) = session_before.map(str::trim).filter(|s| !s.is_empty())
        && files::git_output(folder, &["rev-parse", "--verify", "--quiet", &format!("{before}^{{commit}}")]).is_some()
        && files::git_output(folder, &["diff", "--name-only", before]).is_some()
    {
        return (Some(before.to_owned()), None);
    }
    (None, None)
}

fn has_repo_changes(folders: &[PathBuf], session_befores: &std::collections::HashMap<PathBuf, String>) -> Option<bool> {
    let mut saw_repo = false;
    for folder in folders {
        if !files::is_repository(folder) {
            continue;
        }
        saw_repo = true;
        if files::git_output(folder, &["status", "--short"]).is_some_and(|s| !s.trim().is_empty()) {
            return Some(true);
        }
        let session_before = session_befores.get(folder).map(String::as_str);
        if resolve_repo_diff_base(folder, session_before).0.is_some() {
            return Some(true);
        }
    }
    saw_repo.then_some(false)
}

#[cfg(test)]
fn resolve_context_mode(mode: SidecarContextMode, folders: &[PathBuf]) -> SidecarContextMode {
    resolve_context_mode_with_bases(mode, folders, &std::collections::HashMap::new())
}

fn resolve_context_mode_with_bases(
    mode: SidecarContextMode,
    folders: &[PathBuf],
    session_befores: &std::collections::HashMap<PathBuf, String>,
) -> SidecarContextMode {
    match mode {
        SidecarContextMode::Auto => match has_repo_changes(folders, session_befores) {
            Some(true) => SidecarContextMode::DiffAndGoal,
            Some(false) => SidecarContextMode::RepoOnly,
            None => SidecarContextMode::RecentSummary,
        },
        explicit => explicit,
    }
}

#[cfg(test)]
fn build_diff_pack(folders: &[PathBuf]) -> String {
    build_diff_pack_with_bases(folders, &std::collections::HashMap::new(), false)
}

fn build_diff_pack_with_bases(
    folders: &[PathBuf],
    session_befores: &std::collections::HashMap<PathBuf, String>,
    remote: bool,
) -> String {
    let mut sections = Vec::new();
    for folder in folders {
        if !files::is_repository(folder) {
            continue;
        }
        let name = folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| folder.display().to_string());
        let branch = files::git_output(folder, &["symbolic-ref", "--short", "HEAD"]);
        let head = files::git_output(folder, &["rev-parse", "--short", "HEAD"]);
        let mut block = format!("Repository: {name} ({})", folder.display());
        match (branch.as_deref(), head.as_deref()) {
            (Some(br), Some(sha)) => block.push_str(&format!("\nBranch: {br} @ {sha}")),
            (None, Some(sha)) => block.push_str(&format!("\nHEAD: {sha}")),
            _ => {}
        }
        let session_before = session_befores.get(folder).map(String::as_str);
        let (diff_base, branch_base) = resolve_repo_diff_base(folder, session_before);
        if let Some(ref base) = branch_base {
            let range = format!("{base}..HEAD");
            let max_arg = format!("-n{MAX_DIFF_LOG_COMMITS}");
            if let Some(log) = files::git_output(folder, &["log", "--oneline", &max_arg, &range]) {
                block.push_str(&format!("\nBranch commits since {}:\n{log}", &base[..base.len().min(10)]));
            }
        }
        if let Some(status) = files::git_output(folder, &["status", "--short"]) {
            block.push_str("\nGit status:\n");
            block.push_str(&status);
        } else {
            block.push_str("\nGit status: clean working tree.");
        }
        let base_ref = diff_base.as_deref().unwrap_or("HEAD");
        if let Some(stat) = files::git_output(folder, &["diff", base_ref, "--stat"])
            .or_else(|| files::git_output(folder, &["diff", "--stat"]))
        {
            block.push_str("\nDiff stat:\n");
            block.push_str(&stat);
        }
        let mut room = MAX_INLINE_DIFF_BYTES;
        if let Some(diff) =
            files::git_output(folder, &["diff", base_ref]).or_else(|| files::git_output(folder, &["diff"]))
        {
            if diff.len() <= room {
                room -= diff.len();
                block.push_str("\nUnified diff:\n```diff\n");
                block.push_str(&diff);
                block.push_str("\n```");
            } else {
                room = 0;
                let preview = truncate_chars(&diff, MAX_INLINE_DIFF_BYTES);
                let hint = if remote {
                    "truncated \u{2014} inspect remaining files in your mirrored workspace or call `read_main_diff` / `read_main_file`"
                } else {
                    "truncated \u{2014} inspect remaining files directly"
                };
                block.push_str(&format!("\nUnified diff ({hint}):\n```diff\n{preview}\n```"));
            }
        }
        block.push_str(&untracked_pack(folder, room));
        sections.push(block);
    }
    sections.join("\n\n")
}

/// New files git does not track yet: `git diff HEAD` leaves them out, and they are often what most
/// needs inspection. Each text file that fits in `room` bytes is shown whole; the rest are named.
fn untracked_pack(folder: &Path, mut room: usize) -> String {
    let Some(listed) = files::git_output(folder, &["ls-files", "--others", "--exclude-standard"]) else {
        return String::new();
    };
    let mut shown = String::new();
    let mut named = Vec::new();
    for path in listed.lines() {
        let text = std::fs::read(folder.join(path)).ok().filter(|bytes| !bytes.contains(&0));
        match text.and_then(|bytes| String::from_utf8(bytes).ok()) {
            Some(text) if text.len() <= room => {
                room -= text.len();
                shown.push_str(&format!("\nNew file (untracked) {path}:\n```\n{}\n```", text.trim_end()));
            }
            _ => named.push(path),
        }
    }
    if !named.is_empty() {
        shown.push_str(&format!("\nMore new files (untracked; inspect directly):\n{}", named.join("\n")));
    }
    shown
}

fn diff_hash(diff: &str) -> String {
    if diff.is_empty() {
        return String::new();
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in diff.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn format_main_user_entry(text: &str, about: &[Quote], sidecar_handle: Option<&str>) -> String {
    let text = text.trim();
    if about.is_empty() {
        return text.to_owned();
    }
    let mut parts = Vec::new();
    for quote in about {
        let own_quote =
            sidecar_handle.is_some_and(|own| quote.quoted_sidecar().is_some_and(|(h, _)| h.eq_ignore_ascii_case(own)));
        if own_quote {
            if quote.reply.trim().is_empty() {
                parts.push("[Quoted your earlier reply]".to_owned());
            } else {
                parts.push(format!("[Quoted your earlier reply]\n{}", quote.reply.trim()));
            }
        } else {
            let trimmed_words = truncate_chars(quote.words.trim(), 1_500);
            let quoted = trimmed_words.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
            if quote.reply.trim().is_empty() {
                parts.push(quoted);
            } else {
                parts.push(format!("{quoted}\n\n{}", quote.reply.trim()));
            }
        }
    }
    if !text.is_empty() {
        parts.push(text.to_owned());
    }
    parts.join("\n\n")
}

fn format_main_delta(
    conversation: &[crate::store::Timed],
    after_seq: u64,
    sidecar_handle: Option<&str>,
    parent_running: bool,
) -> (String, u64) {
    let latest_seq = conversation.last().map_or(after_seq, |t| t.seq.0.max(after_seq));
    let mut entries = Vec::new();
    for timed in conversation {
        if timed.seq.0 <= after_seq {
            continue;
        }
        match &timed.item {
            Item::Said { text, about, .. } => {
                let body = format_main_user_entry(text, about, sidecar_handle);
                if !body.is_empty() {
                    entries
                        .push(format!("User in main session:\n{}", truncate_chars(&body, MAX_MAIN_DELTA_ENTRY_CHARS)));
                }
            }
            Item::Message { text, .. } if !text.trim().is_empty() => {
                entries.push(format!(
                    "Main session replied:\n{}",
                    truncate_chars(text.trim(), MAX_MAIN_DELTA_ENTRY_CHARS)
                ));
            }
            Item::Proposal { text } if !text.trim().is_empty() => {
                entries.push(format!(
                    "Main session proposed:\n{}",
                    truncate_chars(text.trim(), MAX_MAIN_DELTA_ENTRY_CHARS)
                ));
            }
            Item::Note { text } if !text.trim().is_empty() => {
                entries
                    .push(format!("Main session noted:\n{}", truncate_chars(text.trim(), MAX_MAIN_DELTA_ENTRY_CHARS)));
            }
            _ => {}
        }
    }
    if entries.is_empty() {
        return (String::new(), latest_seq);
    }
    let total_count = entries.len();
    let mut kept = Vec::new();
    let mut size = 0usize;
    for entry in entries.into_iter().rev() {
        let added = entry.len() + 2;
        if size + added > MAX_MAIN_DELTA_CHARS && !kept.is_empty() {
            break;
        }
        size += added;
        kept.push(entry);
    }
    let omitted = kept.len() < total_count;
    kept.reverse();
    let mut body = Vec::new();
    if omitted {
        body.push(
            "[Earlier main-session messages omitted \u{2014} call `read_main(include_history: true)` for full history.]"
                .to_owned(),
        );
    }
    body.extend(kept);
    if parent_running {
        body.push(
            "[Note: the main session is currently still running; the above reflects its latest completed items so far.]"
                .to_owned(),
        );
    }
    (format!("Updates in main session since your last turn:\n\n{}", body.join("\n\n")), latest_seq)
}

fn build_goal_summary(opening: &str, conversation: &[crate::store::Timed]) -> String {
    let mut parts = Vec::new();
    let opening = opening.trim();
    if !opening.is_empty() {
        parts.push(format!("Session goal:\n{}", truncate_chars(opening, 3_000)));
    }
    if let Some(latest_user) = conversation.iter().rev().find_map(|timed| match &timed.item {
        Item::Said { text, .. } if !text.trim().is_empty() => Some(text.trim()),
        _ => None,
    }) && latest_user != opening
    {
        parts.push(format!("Latest user request in main session:\n{}", truncate_chars(latest_user, 2_000)));
    }
    if let Some((heading, latest_reply)) = conversation.iter().rev().find_map(|timed| match &timed.item {
        Item::Message { text, .. } if !text.trim().is_empty() => Some(("Latest reply in main session:", text.trim())),
        Item::Proposal { text } if !text.trim().is_empty() => Some(("Latest proposal in main session:", text.trim())),
        _ => None,
    }) {
        parts.push(format!("{heading}\n{}", truncate_chars(latest_reply, MAX_MAIN_DELTA_ENTRY_CHARS)));
    }
    parts.join("\n\n")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SidecarBinding {
    pub(super) parent: SessionId,
    pub(super) role: String,
    pub(super) child: SessionId,
    pub(super) parent_seen_seq: u64,
    pub(super) context_mode: SidecarContextMode,
    pub(super) last_diff_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BoundSidecar {
    Local {
        key: String,
        child: SessionId,
    },
    Remote {
        key: String,
        host: HostId,
        computer: String,
        child: SessionId,
        parent_seen_seq: u64,
        context_mode: SidecarContextMode,
        last_diff_hash: String,
    },
}

fn pack_initial_context(
    home: &Path,
    requested_mode: SidecarContextMode,
    folders: &[PathBuf],
    session_befores: &std::collections::HashMap<PathBuf, String>,
    remote: bool,
    parent_turns: u64,
    opening: Option<recap::Opening>,
    conversation: Vec<crate::store::Timed>,
) -> (String, u64, String) {
    if requested_mode == SidecarContextMode::RepoOnly {
        let text = if folders.is_empty() {
            String::new()
        } else {
            let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
            format!("Workspace folders:\n{}", listed.join("\n"))
        };
        return (text, 0, String::new());
    }

    let seen_seq = conversation.last().map_or(0, |t| t.seq.0);
    let has_main_history = parent_turns > 0 || !conversation.is_empty();
    let opening_text = opening.as_ref().map_or("", |o| o.text.as_str());

    match resolve_context_mode_with_bases(requested_mode, folders, session_befores) {
        SidecarContextMode::Auto => (String::new(), seen_seq, String::new()),
        SidecarContextMode::RepoOnly => {
            let mut sections = Vec::new();
            if has_main_history {
                let goal = build_goal_summary(opening_text, &conversation);
                if !goal.is_empty() {
                    sections.push(goal);
                }
            }
            if !folders.is_empty() {
                let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
                sections.push(format!("Workspace folders:\n{}", listed.join("\n")));
            }
            (sections.join("\n\n"), seen_seq, String::new())
        }
        SidecarContextMode::DiffAndGoal => {
            let mut sections = Vec::new();
            if has_main_history {
                let goal = build_goal_summary(opening_text, &conversation);
                if !goal.is_empty() {
                    sections.push(goal);
                }
            }
            let diff = build_diff_pack_with_bases(folders, session_befores, remote);
            let hash = diff_hash(&diff);
            if !diff.is_empty() {
                sections.push(diff);
            } else if !folders.is_empty() {
                let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
                sections.push(format!("Workspace folders:\n{}", listed.join("\n")));
            }
            (sections.join("\n\n"), seen_seq, hash)
        }
        SidecarContextMode::RecentSummary => {
            let text = if has_main_history {
                recap::told(home, opening, conversation, None).map(|before| before.text).unwrap_or_default()
            } else {
                String::new()
            };
            (text, seen_seq, String::new())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn pack_followup_delta(
    binding: &SidecarBinding,
    sidecar_handle: Option<&str>,
    requested_mode: Option<SidecarContextMode>,
    parent_running: bool,
    conversation: &[crate::store::Timed],
    folders: &[PathBuf],
    session_befores: &std::collections::HashMap<PathBuf, String>,
    remote: bool,
) -> SidecarSync {
    let next_context_mode =
        requested_mode.filter(|mode| *mode != SidecarContextMode::Auto && *mode != binding.context_mode);
    let effective_requested = next_context_mode.unwrap_or(binding.context_mode);

    let mut sections = Vec::new();
    let next_seen_seq = if effective_requested == SidecarContextMode::RepoOnly {
        binding.parent_seen_seq
    } else {
        let (delta, latest_seq) =
            format_main_delta(conversation, binding.parent_seen_seq, sidecar_handle, parent_running);
        if !delta.is_empty() {
            sections.push(delta);
        }
        latest_seq
    };

    let resolved = resolve_context_mode_with_bases(effective_requested, folders, session_befores);
    let check_diff = resolved == SidecarContextMode::DiffAndGoal
        || (effective_requested == SidecarContextMode::Auto && !binding.last_diff_hash.is_empty());
    let mut next_diff_hash = None;
    if check_diff {
        let diff = build_diff_pack_with_bases(folders, session_befores, remote);
        let hash = diff_hash(&diff);
        if !diff.is_empty() && hash != binding.last_diff_hash {
            sections.push(format!("Updated workspace state:\n{diff}"));
            next_diff_hash = Some(hash);
        }
    }

    SidecarSync {
        parent: binding.parent.clone(),
        role: binding.role.clone(),
        addon: sections.join("\n\n"),
        next_seen_seq,
        next_context_mode,
        next_diff_hash,
    }
}

fn build_main_history_entries(
    opening: Option<&str>,
    turns: u64,
    conversation: &[crate::store::Timed],
    sidecar_handle: Option<&str>,
) -> Vec<Value> {
    let mut entries = Vec::new();
    if let Some(opening) = opening.map(str::trim).filter(|t| !t.is_empty())
        && (turns > 0 || !conversation.is_empty())
    {
        entries.push(json!({ "by": "user", "text": truncate_chars(opening, 4_000) }));
    }
    for timed in conversation {
        match &timed.item {
            Item::Said { text, about, .. } => {
                let body = format_main_user_entry(text, about, sidecar_handle);
                if !body.is_empty() {
                    entries.push(json!({
                        "seq": timed.seq.0,
                        "by": "user",
                        "text": truncate_chars(&body, 4_000),
                    }));
                }
            }
            Item::Message { text, .. } if !text.trim().is_empty() => {
                entries.push(json!({
                    "seq": timed.seq.0,
                    "by": "main",
                    "text": truncate_chars(text.trim(), 8_000),
                }));
            }
            Item::Proposal { text } if !text.trim().is_empty() => {
                entries.push(json!({
                    "seq": timed.seq.0,
                    "by": "main_proposal",
                    "text": truncate_chars(text.trim(), 8_000),
                }));
            }
            Item::Note { text } if !text.trim().is_empty() => {
                entries.push(json!({
                    "seq": timed.seq.0,
                    "by": "main_note",
                    "text": truncate_chars(text.trim(), 4_000),
                }));
            }
            _ => {}
        }
    }
    if entries.len() > MAX_READ_MAIN_HISTORY_ENTRIES {
        let keep_from = entries.len() - MAX_READ_MAIN_HISTORY_ENTRIES;
        entries = entries.split_off(keep_from);
    }
    entries
}

#[derive(Debug, Clone)]
pub(in crate::host::sessions) struct SidecarSync {
    pub(super) parent: SessionId,
    pub(super) role: String,
    pub(in crate::host::sessions) addon: String,
    pub(super) next_seen_seq: u64,
    pub(super) next_context_mode: Option<SidecarContextMode>,
    pub(super) next_diff_hash: Option<String>,
}

impl Sessions {
    /// Builds the system-prompt appendix and disabled MCP tools for a bound `@provider` sidecar.
    /// No persona prompt is injected — only the access boundary and how to read the main session.
    pub(in crate::host::sessions) fn sidecar_system_prompt(&self, sidecar: &SessionSidecar) -> (String, Vec<String>) {
        let mut extra = String::from(
            "\n\nYou are a right-side sidecar bound to the main session. New main-session follow-ups are synced \
             automatically when you are asked again; call `read_main` if you ever need the main session's full latest \
             reply or earlier history, or `read_main_diff` / `read_main_file` / `browse_main_files` to inspect the \
             parent session's live workspace directly.",
        );
        if sidecar.parent_host.is_some() {
            extra.push_str(
                "\n\nThe main session is running on another paired computer. If a mirrored workspace is attached \
                 here, it mirrors the parent worktree's exact live commits and uncommitted edits so you can inspect \
                 files and run `git diff` locally. You can also call `read_main_diff`, `read_main_file`, and \
                 `browse_main_files` to read the parent computer's live worktree, diffs, and artifacts directly over \
                 Icebow at any time (especially if no mirror is attached or an inline diff was truncated).",
            );
        }
        let mut disabled: Vec<String> = SIDECAR_DISABLED_TOOLS.iter().map(|t| (*t).to_owned()).collect();
        if sidecar.access == SidecarAccess::ReadOnly {
            extra.push_str(
                "\n\nThis sidecar runs in strict read-only mode alongside the main session. Inspect files and git \
                 diffs freely, but never attempt to edit files, create commits, or mutate the workspace.",
            );
            for tool in READ_ONLY_DISABLED_TOOLS {
                if !disabled.iter().any(|existing| existing == tool) {
                    disabled.push((*tool).to_owned());
                }
            }
        }
        (extra, disabled)
    }

    fn enabled_provider_handles(agents: &[AgentOffer]) -> Vec<(AgentOffer, ProviderHandle)> {
        let enabled: Vec<AgentOffer> = agents.iter().filter(|a| a.found && !a.disabled).cloned().collect();
        let handles = provider_handles(enabled.iter().map(|a| (a.id.as_str(), a.name.as_str())));
        enabled.into_iter().zip(handles).collect()
    }

    pub(super) fn resolve_enabled_provider(&self, query: &str) -> Result<(AgentOffer, ProviderHandle)> {
        let enabled = self.setup.enabled_agents();
        let pairs = Self::enabled_provider_handles(&enabled);
        let handles: Vec<ProviderHandle> = pairs.iter().map(|(_, h)| h.clone()).collect();
        if let Some(matched) = resolve_provider_handle(query, &handles)
            && let Some((offer, handle)) = pairs.into_iter().find(|(a, _)| a.id == matched.agent_id)
        {
            return Ok((offer, handle));
        }
        let available: Vec<String> = handles.iter().map(|h| format!("@{} ({})", h.handle, h.name)).collect();
        let trimmed = query.trim().trim_start_matches('@');
        if available.is_empty() {
            bail!("No installed and enabled providers are available on this computer.");
        }
        bail!("Provider `{trimmed}` is not installed or enabled on this computer. Available: {}", available.join(", "))
    }

    pub(super) fn begin_draft_parent(
        &self,
        title: &str,
        projects: &[ProjectId],
        choice: &str,
        branching: Option<Branching>,
    ) -> Result<SessionId> {
        let agent = self.setup.taking_by(choice).map(|(name, _)| name).unwrap_or_default();
        let mut store = self.store();
        let known = store.projects()?;
        let chosen: Vec<Project> = projects
            .iter()
            .map(|id| {
                known
                    .iter()
                    .find(|project| project.id == *id)
                    .cloned()
                    .context("That project is no longer on this host.")
            })
            .collect::<Result<_>>()?;
        let titled = attached::titled(title);
        let started = store.begin_draft(
            &titled,
            "Ready \u{2014} working in the right pane",
            &chosen,
            Taken { agent: &agent, choice, hops: 0 },
        )?;
        let Event::Session { session, .. } = &started else { bail!("a new draft session is a session") };
        let id = session.id.clone();
        drop(store);
        self.tell(Change::Shell(started));
        if let Some(branching) = branching
            && !matches!(branching, Branching::Here)
        {
            let has_repo = self.store().places(&id)?.into_iter().any(|place| files::is_repository(&place.path));
            if has_repo {
                self.work_apart(&id, &branching)?;
            }
        }
        Ok(id)
    }

    /// Maps each folder of `parent` to its earliest recorded `Kept.before` snapshot commit.
    pub(super) fn session_earliest_befores(&self, parent: &SessionId) -> std::collections::HashMap<PathBuf, String> {
        let kept = self.store().kept(parent, None).unwrap_or_default();
        let mut out = std::collections::HashMap::new();
        // `kept` is ordered by turn DESC, so later iterations overwrite with earlier `before` commits.
        for (_, place) in kept {
            if !place.before.trim().is_empty() {
                out.insert(place.path, place.before);
            }
        }
        out
    }

    /// Builds the initial curated context pack for a newly created sidecar, returning
    /// `(context_text, parent_seen_seq, diff_hash)`.
    pub(super) fn build_sidecar_context_pack(
        &self,
        parent: &SessionId,
        requested_mode: SidecarContextMode,
        folders: &[PathBuf],
        remote: bool,
    ) -> (String, u64, String) {
        let (parent_turns, opening, conversation, session_befores) = if requested_mode == SidecarContextMode::RepoOnly {
            (0, None, Vec::new(), std::collections::HashMap::new())
        } else {
            let store = self.store();
            let turns = store.summary(parent).ok().flatten().map_or(0, |s| s.turns);
            let opening = store.opening(parent).map(|(text, files)| recap::Opening { text, files }).ok();
            let conv = store.conversation(parent).unwrap_or_default();
            drop(store);
            let befores = self.session_earliest_befores(parent);
            (turns, opening, conv, befores)
        };
        pack_initial_context(
            self.shared.home(),
            requested_mode,
            folders,
            &session_befores,
            remote,
            parent_turns,
            opening,
            conversation,
        )
    }

    /// Computes unseen Main conversation follow-ups and changed workspace diffs for a follow-up
    /// sent to a bound sidecar (from either Right Stage or `@provider` in Main).
    pub(in crate::host::sessions) fn prepare_sidecar_followup(
        &self,
        child: &SessionId,
        requested_mode: Option<SidecarContextMode>,
    ) -> Result<Option<SidecarSync>> {
        let Some(binding) = Self::sidecar_binding_by_child(&self.shared, child)? else {
            return Ok(None);
        };
        let sidecar_handle = self.store().summary(child)?.and_then(|s| s.role.map(|r| r.handle));
        self.prepare_followup_for_binding(&binding, sidecar_handle.as_deref(), requested_mode, false)
    }

    pub(super) fn prepare_followup_for_binding(
        &self,
        binding: &SidecarBinding,
        sidecar_handle: Option<&str>,
        requested_mode: Option<SidecarContextMode>,
        remote: bool,
    ) -> Result<Option<SidecarSync>> {
        let (parent_summary, conversation) = {
            let store = self.store();
            let parent_summary = store.summary(&binding.parent)?;
            let conversation = if parent_summary.is_some() { store.conversation(&binding.parent)? } else { Vec::new() };
            (parent_summary, conversation)
        };
        let Some(parent_summary) = parent_summary else {
            return Ok(None);
        };
        let folders = self.folders(&binding.parent).unwrap_or_default();
        let session_befores = self.session_earliest_befores(&binding.parent);
        Ok(Some(pack_followup_delta(
            binding,
            sidecar_handle,
            requested_mode,
            parent_summary.state == SessionState::Running,
            &conversation,
            &folders,
            &session_befores,
            remote,
        )))
    }

    pub(in crate::host::sessions) fn commit_sidecar_sync(&self, sync: &SidecarSync) {
        let _ = Self::update_sidecar_sync(
            &self.shared,
            &sync.parent,
            &sync.role,
            sync.next_seen_seq,
            sync.next_context_mode,
            sync.next_diff_hash.as_deref(),
        );
    }

    fn update_sidecar_options(&self, child: &SessionId, model: Option<String>, effort: Option<String>) {
        let Ok(Some(mut summary)) = self.store().summary(child) else { return };
        let Some(ref mut meta) = summary.role else { return };
        let mut changed = false;
        if let Some(model) = model
            && meta.model.as_deref() != Some(model.as_str())
        {
            meta.model = Some(model);
            changed = true;
        }
        if let Some(effort) = effort
            && meta.effort.as_deref() != Some(effort.as_str())
        {
            meta.effort = Some(effort);
            changed = true;
        }
        if !changed {
            return;
        }
        if let Ok(event) = self.store().set_sidecar_meta(child, meta) {
            self.tell(Change::Shell(event));
        }
    }

    fn apply_sidecar_options(
        &self,
        child: &SessionId,
        agent_name: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<()> {
        let options = self.setup.options_of(agent_name);
        if options.is_empty() {
            return Ok(());
        }
        let current_prefs = self.store().preferred(child)?;
        for (option, wanted) in [
            (options.iter().find(|o| o.kind() == Some(OptionKind::Model)), model),
            (options.iter().find(|o| o.kind() == Some(OptionKind::Effort)), effort),
        ] {
            let Some(opt) = option else { continue };
            let Some(raw) = wanted.map(str::trim).filter(|w| !w.is_empty()) else { continue };
            let prev = current_prefs.iter().find(|c| c.id == opt.id).map(|c| c.value.as_str());
            if let Some(choice) = match_option_choice(opt, raw)
                && prev != Some(choice.value.as_str())
            {
                self.setup.offered(agent_name, &opt.id, &choice.value)?;
                if let Some(event) = self.store().prefer(child, &opt.id, Some(&choice.value))? {
                    self.tell(Change::Shell(event));
                }
            }
        }
        Ok(())
    }

    fn matching_local_repo_for_key(&self, repo_key: &str) -> Option<PathBuf> {
        let want = repo_key.trim();
        if want.is_empty() {
            return None;
        }
        let projects = self.store().projects().ok()?;
        projects
            .into_iter()
            .find(|p| p.canonical_repo_key().as_deref().is_some_and(|k| k.eq_ignore_ascii_case(want)))
            .map(|p| PathBuf::from(p.path))
            .filter(|p| files::is_repository(p))
    }

    /// The mirror worktrees `child` already works in. Each is named after the `SidecarMirror` it
    /// was unpacked from.
    pub(super) fn sidecar_mirrors(&self, child: &SessionId) -> Vec<Kept> {
        let root = files::bundle::sidecar_mirrors_root(self.shared.home());
        let mut places = self.store().places(child).unwrap_or_default();
        places.retain(|place| place.path.starts_with(&root));
        places
    }

    /// Unpacks or refreshes ephemeral read-only mirror worktrees for `mirrors` uploaded from a
    /// parent host. Always deletes temporary uploaded bundle/patch files after unpacking.
    /// Returns `(mirrored_places, prompt_notes)`.
    fn apply_remote_mirrors(
        &self,
        remote_parent: &SessionId,
        existing_child: Option<&SessionId>,
        mirrors: &[SidecarMirror],
    ) -> (Vec<Kept>, Vec<String>) {
        if mirrors.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let home = self.shared.home();
        let mut existing_mirrors = existing_child.map(|id| self.sidecar_mirrors(id)).unwrap_or_default();

        let mut kept = Vec::new();
        let mut notes = Vec::new();
        for mirror in mirrors {
            let label = if mirror.name.is_empty() { "repo" } else { mirror.name.as_str() };
            let bundle_path = match (&mirror.bundle_id, &mirror.bundle_name) {
                (Some(id), Some(name)) => attached::kept_file(home, id, name),
                _ => None,
            };
            let patch_path = match (&mirror.patch_id, &mirror.patch_name) {
                (Some(id), Some(name)) => attached::kept_file(home, id, name),
                _ => None,
            };

            let base_repo = self.matching_local_repo_for_key(&mirror.repo_key);
            // Taken out once matched: older hosts may send two repositories under one name.
            let mirror_dir = match existing_mirrors.iter().position(|existing| existing.name == label) {
                Some(at) => existing_mirrors.remove(at).path,
                None => files::bundle::allocate_sidecar_mirror_path(home, &remote_parent.0, &mirror.name),
            };

            let unpacked = files::bundle::unpack_sidecar_mirror(
                &mirror_dir,
                base_repo.as_deref(),
                bundle_path.as_deref(),
                patch_path.as_deref(),
                &mirror.head,
            );

            // Best-effort cleanup of uploaded temporary bundle/patch files.
            if let Some(ref p) = bundle_path {
                let _ = std::fs::remove_file(p);
                if let Some(parent) = p.parent() {
                    let _ = std::fs::remove_dir(parent);
                }
            }
            if let Some(ref p) = patch_path {
                let _ = std::fs::remove_file(p);
                if let Some(parent) = p.parent() {
                    let _ = std::fs::remove_dir(parent);
                }
            }

            match unpacked {
                Ok(dir) => {
                    let short_head = &mirror.head[..mirror.head.len().min(10)];
                    let base_hint = mirror
                        .base
                        .as_deref()
                        .map(|b| {
                            format!(
                                ", base {} — run `git diff {}` to inspect all session changes",
                                &b[..b.len().min(10)],
                                &b[..b.len().min(10)]
                            )
                        })
                        .unwrap_or_default();
                    notes.push(format!(
                        "Mirrored parent workspace \"{label}\" at {} (HEAD {short_head}{base_hint}).",
                        dir.display()
                    ));
                    kept.push(Kept {
                        position: kept.len() as u32,
                        name: label.to_owned(),
                        path: dir,
                        before: String::new(),
                        after: None,
                        files: 0,
                    });
                }
                Err(why) => {
                    crate::host_log!(
                        "could not unpack sidecar mirror for {} ({}): {why:#}",
                        mirror.name,
                        remote_parent.0
                    );
                    notes.push(files::bundle::missed_mirror(label, "its copy could not be unpacked"));
                }
            }
        }
        (kept, notes)
    }

    fn matching_local_projects_for_repos(&self, remote_repos: &[String]) -> Vec<Kept> {
        if remote_repos.is_empty() {
            return Vec::new();
        }
        let Ok(projects) = self.store().projects() else { return Vec::new() };
        let mut matched: Vec<Kept> = Vec::new();
        for want in remote_repos {
            if let Some(project) = projects
                .iter()
                .find(|p| p.canonical_repo_key().as_deref().is_some_and(|k| k.eq_ignore_ascii_case(want)))
                && !matched.iter().any(|existing| existing.path == Path::new(&project.path))
            {
                matched.push(Kept {
                    position: matched.len() as u32,
                    name: project.name.clone(),
                    path: PathBuf::from(&project.path),
                    before: String::new(),
                    after: None,
                    files: 0,
                });
            }
        }
        matched
    }

    /// Invokes a `@provider` sidecar bound to `(parent, agent_id)`, creating a draft parent when
    /// invoked from a blank New Session composer.
    pub(in crate::host) fn consult_sidecar(self: &Arc<Self>, req: &ConsultSidecar, screen: Screen) -> Result<Value> {
        let (offer, handle) = self.resolve_enabled_provider(&req.agent)?;
        let choice = self.setup.pin(Some(&offer.id))?;
        let Some((agent_name, _)) = self.setup.taking_by(&choice) else {
            bail!("Provider `{}` is not available on this computer.", offer.name);
        };

        let mut files = attached::taken(self.shared.home(), &req.files, screen == Screen::Own)?;
        if !req.host_files.is_empty() {
            files.extend(attached::taken_host(self.shared.home(), &req.host_files)?);
        }
        let user_text = req.text.trim();
        if user_text.is_empty() && files.is_empty() {
            bail!("Say what you want to ask @{}.", handle.handle);
        }
        let prompt = if !user_text.is_empty() {
            user_text.to_owned()
        } else {
            format!("Inspect the attached files for @{}.", handle.handle)
        };

        let kept: Vec<HandedFile> =
            files.iter().filter_map(|file| attached::listed_file(self.shared.home(), file)).collect();
        let names: Vec<String> =
            files.iter().filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect();

        let resolve_option_name = |kind: OptionKind, wanted: Option<&str>| {
            wanted.map(str::trim).filter(|v| !v.is_empty()).map(|wanted| {
                offer
                    .options
                    .iter()
                    .find(|o| o.kind() == Some(kind))
                    .and_then(|opt| match_option_choice(opt, wanted))
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| wanted.to_owned())
            })
        };
        let resolved_model_name = resolve_option_name(OptionKind::Model, req.model.as_deref());
        let resolved_effort_name = resolve_option_name(OptionKind::Effort, req.effort.as_deref());

        let (parent, effective_access, child, of, asked_for_sidecar, pending_sync) = if let Some(remote_parent) =
            req.remote_parent.clone()
        {
            let access = SidecarAccess::ReadOnly;
            let existing = req.remote_child.as_ref().and_then(|id| {
                let summary = self.store().summary(id).ok().flatten()?;
                (!summary.archived
                    && !summary.settled
                    && summary.agent == agent_name
                    && summary.role.as_ref().is_some_and(|r| r.access == access))
                .then(|| id.clone())
            });
            if req.remote_child.is_some() && existing.is_none() {
                return Ok(json!({ "stale_remote_child": true }));
            }
            let remote_ctx = req.remote_context.as_deref().map(str::trim).filter(|s| !s.is_empty());
            if let Some(child_id) = existing {
                let (places, mirror_notes) =
                    self.apply_remote_mirrors(&remote_parent, Some(&child_id), &req.remote_mirrors);
                if let Some(event) = self.store().add_session_places(&child_id, &places)? {
                    self.tell(Change::Shell(event));
                }
                let said = Item::Said {
                    delivery: None,
                    text: prompt.clone(),
                    about: Vec::new(),
                    from: None,
                    files: kept.clone(),
                };
                let of = self.again(&child_id, said, 0, None)?;
                let mut prefix_parts = Vec::new();
                if !mirror_notes.is_empty() {
                    prefix_parts.push(mirror_notes.join("\n"));
                }
                if let Some(ctx) = remote_ctx {
                    prefix_parts.push(ctx.to_owned());
                }
                let full = if prefix_parts.is_empty() {
                    prompt.clone()
                } else {
                    format!("{}\n\nUser request:\n{prompt}", prefix_parts.join("\n\n"))
                };
                (remote_parent, access, child_id, Some(of), full, None)
            } else {
                let (mut places, mirror_notes) = self.apply_remote_mirrors(&remote_parent, None, &req.remote_mirrors);
                if places.is_empty() {
                    places = self.matching_local_projects_for_repos(&req.remote_repos);
                }
                let sidecar_meta = SessionSidecar {
                    agent_id: offer.id.clone(),
                    handle: handle.handle.clone(),
                    label: offer.name.clone(),
                    parent: remote_parent.clone(),
                    parent_host: req.remote_parent_host.clone(),
                    access,
                    model: resolved_model_name.clone(),
                    effort: resolved_effort_name.clone(),
                };
                let started = self.store().begin_role(
                    &prompt,
                    "Starting",
                    &places,
                    Taken { agent: &agent_name, choice: &choice, hops: 0 },
                    &sidecar_meta,
                )?;
                let Event::Session { session: child_summary, .. } = &started else {
                    bail!("a new sidecar is a session")
                };
                let child_id = child_summary.id.clone();
                let title = format!("{} (@{})", offer.name, handle.handle);
                let named = self.store().name(&child_id, &title)?;
                self.tell(Change::Shell(named.unwrap_or(started)));
                let mut prefix = String::new();
                if let Some(computer) = req.remote_parent_computer.as_deref().filter(|c| !c.is_empty()) {
                    prefix.push_str(&format!("Parent session {} on {computer}.", remote_parent.0));
                }
                if !mirror_notes.is_empty() {
                    if !prefix.is_empty() {
                        prefix.push_str("\n\n");
                    }
                    prefix.push_str(&mirror_notes.join("\n"));
                }
                if let Some(ctx) = remote_ctx {
                    if !prefix.is_empty() {
                        prefix.push_str("\n\n");
                    }
                    prefix.push_str(ctx);
                }
                let full =
                    if prefix.is_empty() { prompt.clone() } else { format!("{prefix}\n\nUser request:\n{prompt}") };
                (remote_parent, access, child_id, None, full, None)
            }
        } else {
            let parent = match &req.session {
                Some(parent) => {
                    let Some(summary) = self.store().summary(parent)? else {
                        bail!("That session is no longer on this host.");
                    };
                    if summary.role.is_some() {
                        bail!("Sidecar sessions cannot consult another sidecar.");
                    }
                    parent.clone()
                }
                None => {
                    let mut projects = req.projects.clone();
                    for folder in &req.folders {
                        projects.push(self.project_at(folder)?);
                    }
                    let (main_choice, _) = self.setup.route_session(req.main_agent.as_deref())?;
                    let main_choice = if main_choice.is_empty() { AGENT_AUTO.to_owned() } else { main_choice };
                    self.begin_draft_parent(&prompt, &projects, &main_choice, req.branching.clone())?
                }
            };

            if req.reset {
                self.reset_sidecar_by_key(&parent, &offer.id)?;
            }

            let folders = self.folders(&parent)?;
            let existing = self.bound_sidecar(&parent, &offer.id, &agent_name, req.access)?;
            let (child, of, asked_for_sidecar, pending_sync) = if let Some(child_id) = existing {
                let sync = self.prepare_sidecar_followup(&child_id, Some(req.context_mode))?;
                let said = Item::Said {
                    delivery: None,
                    text: prompt.clone(),
                    about: Vec::new(),
                    from: None,
                    files: kept.clone(),
                };
                let of = self.again(&child_id, said, 0, None)?;
                let full = match sync.as_ref().filter(|s| !s.addon.is_empty()) {
                    Some(sync) => format!("{}\n\nUser request:\n{prompt}", sync.addon),
                    None => prompt.clone(),
                };
                (child_id, Some(of), full, sync)
            } else {
                let places = self.store().places(&parent)?;
                let (context, initial_seen_seq, initial_diff_hash) =
                    self.build_sidecar_context_pack(&parent, req.context_mode, &folders, false);
                let sidecar_meta = SessionSidecar {
                    agent_id: offer.id.clone(),
                    handle: handle.handle.clone(),
                    label: offer.name.clone(),
                    parent: parent.clone(),
                    parent_host: None,
                    access: req.access,
                    model: resolved_model_name.clone(),
                    effort: resolved_effort_name.clone(),
                };
                let started = self.store().begin_role(
                    &prompt,
                    "Starting",
                    &places,
                    Taken { agent: &agent_name, choice: &choice, hops: 0 },
                    &sidecar_meta,
                )?;
                let Event::Session { session: child_summary, .. } = &started else {
                    bail!("a new sidecar is a session")
                };
                let child_id = child_summary.id.clone();
                self.retire_replaced_binding(&parent, &offer.id, Some(&child_id), None);
                Self::bind_sidecar_child(
                    &self.shared,
                    &parent,
                    &offer.id,
                    &child_id,
                    req.context_mode,
                    initial_seen_seq,
                    &initial_diff_hash,
                )?;
                let title = format!("{} (@{})", offer.name, handle.handle);
                let named = self.store().name(&child_id, &title)?;
                self.tell(Change::Shell(named.unwrap_or(started)));

                let card = Item::Role {
                    handle: handle.handle.clone(),
                    label: offer.name.clone(),
                    agent: agent_name.clone(),
                    child: child_id.clone(),
                    asked: prompt.clone(),
                    host: None,
                    computer: None,
                };
                if let Some((timed, event)) = self.store().append_any(&parent, &card)? {
                    self.tell(Change::Item { session: parent.clone(), timed });
                    self.tell(Change::Shell(event));
                }

                let full =
                    if context.is_empty() { prompt.clone() } else { format!("{context}\n\nUser request:\n{prompt}") };
                (child_id, None, full, None)
            };
            (parent, req.access, child, of, asked_for_sidecar, pending_sync)
        };

        let fail_back = |why: anyhow::Error| -> anyhow::Error {
            let _ = self.asking.end(&child, SessionState::Stopped, &why.to_string());
            why
        };
        self.apply_sidecar_options(&child, &agent_name, req.model.as_deref(), req.effort.as_deref())
            .map_err(fail_back)?;
        if resolved_model_name.is_some() || resolved_effort_name.is_some() {
            self.update_sidecar_options(&child, resolved_model_name.clone(), resolved_effort_name.clone());
        }
        let attached = self.store().attach(&child, &kept);
        if let Some(event) = attached.map_err(fail_back)? {
            self.tell(Change::Shell(event));
        }
        if !names.is_empty() {
            self.moment(&child, &format!("Attached {}", attached::listed(&names)));
        }
        let (turn_of, ask) = self.turn_ask(&child, &asked_for_sidecar, files, of, None).map_err(fail_back)?;
        self.hand(&child, turn_of, ask, None).map_err(fail_back)?;
        if let Some(ref sync) = pending_sync {
            self.commit_sidecar_sync(sync);
        }

        Ok(json!({
            "sidecar_invoked": {
                "parent": parent.0,
                "child": child.0,
                "agent": offer.id,
                "handle": handle.handle,
                "name": agent_name,
                "model": resolved_model_name,
                "effort": resolved_effort_name,
                "access": effective_access.as_str(),
            }
        }))
    }

    /// Invokes a provider sidecar and awaits its turn completion up to `wait_secs` (backing MCP
    /// `consult`), while streaming live updates into Right Stage.
    pub(super) async fn consult_sidecar_wait(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        screen: Screen,
        wait_secs: u64,
    ) -> Result<Value> {
        let sessions_bg = Arc::clone(self);
        let req_owned = req.clone();
        let mut invoked =
            tokio::task::spawn_blocking(move || sessions_bg.consult_sidecar(&req_owned, screen)).await??;
        // A forwarded follow-up whose `remote_child` is gone started no thread: hand the signal
        // back so the parent host retries with a full context pack.
        if invoked["stale_remote_child"].as_bool() == Some(true) {
            return Ok(invoked);
        }
        let child_id = invoked["sidecar_invoked"]["child"]
            .as_str()
            .map(|s| SessionId(s.to_owned()))
            .context("consult_sidecar did not return child session id")?;
        let target_turns = self.store().summary(&child_id)?.map_or(1, |s| s.turns);

        let wait = wait_secs.clamp(1, MAX_CONSULT_WAIT_SECS);
        let deadline = Instant::now() + Duration::from_secs(wait);
        let mut final_summary = self.store().summary(&child_id)?;
        while Instant::now() < deadline {
            if let Some(ref summary) = final_summary
                && summary.turns >= target_turns
                && !matches!(summary.state, SessionState::Running)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(CONSULT_POLL_MS)).await;
            final_summary = self.store().summary(&child_id)?;
        }

        let summary = final_summary.context("Sidecar session disappeared while consulting.")?;
        let reply = self
            .store()
            .conversation(&child_id)?
            .into_iter()
            .rev()
            .find_map(|timed| match timed.item {
                Item::Message { text, .. } if !text.trim().is_empty() => {
                    Some(truncate_chars(text.trim(), MAX_SIDECAR_INJECT_CHARS))
                }
                _ => None,
            })
            .unwrap_or_default();

        invoked["child"] = json!(child_id.0);
        invoked["agent"] = invoked["sidecar_invoked"]["agent"].clone();
        invoked["handle"] = invoked["sidecar_invoked"]["handle"].clone();
        invoked["name"] = invoked["sidecar_invoked"]["name"].clone();
        invoked["model"] = invoked["sidecar_invoked"]["model"].clone();
        invoked["effort"] = invoked["sidecar_invoked"]["effort"].clone();
        invoked["access"] = invoked["sidecar_invoked"]["access"].clone();
        invoked["state"] = json!(format!("{:?}", summary.state).to_lowercase());
        invoked["says"] = json!(summary.says);
        invoked["reply"] = json!(reply);
        Ok(invoked)
    }

    /// Returns an existing reusable sidecar for `(parent, agent_id)`, resetting it if its stored
    /// session is missing, uses another agent, or has a different access boundary.
    fn bound_sidecar(
        self: &Arc<Self>,
        parent: &SessionId,
        agent_id: &str,
        agent_name: &str,
        access: SidecarAccess,
    ) -> Result<Option<SessionId>> {
        let Some(child) = Self::sidecar_child(&self.shared, parent, agent_id)? else { return Ok(None) };
        let fits = self.store().summary(&child)?.is_some_and(|summary| {
            summary.agent == agent_name && summary.role.as_ref().is_none_or(|meta| meta.access == access)
        });
        if fits {
            return Ok(Some(child));
        }
        self.reset_local_sidecar(parent, agent_id)?;
        Ok(None)
    }

    fn reset_local_sidecar(self: &Arc<Self>, parent: &SessionId, agent_id: &str) -> Result<()> {
        if let Some(child) = Self::unbind_local_sidecar_child(&self.shared, parent, agent_id)? {
            let _ = self.stop(&child);
            let _ = self.archive_with(&child, true, || self.settle_sidecar_children(&child));
        }
        Ok(())
    }

    /// Settles every bound sidecar child session (local and remote) of `parent` when `parent` settles.
    pub(in crate::host::sessions) fn settle_sidecar_children(self: &Arc<Self>, parent: &SessionId) {
        let bound = Self::all_bound_sidecars(&self.shared, parent).unwrap_or_default();
        for entry in bound {
            match entry {
                BoundSidecar::Local { child, .. } => {
                    let _ = self.stop(&child);
                    if let Ok(Some(event)) = self.store().settled(&child) {
                        self.tell(Change::Shell(event));
                    }
                    if !self.retire_settled(&child) {
                        self.prune_empty_session_dirs(&child);
                    }
                }
                BoundSidecar::Remote { host, child, .. } => {
                    self.archive_remote_sidecar(host, child);
                }
            }
        }
    }

    pub(super) fn local_sidecar_list_item(&self, key: &str, child: &SessionId) -> Result<Option<Value>> {
        let Some(summary) = self.store().summary(child)? else {
            return Ok(None);
        };
        let latest_preview = self
            .store()
            .conversation(child)
            .ok()
            .and_then(|conv| {
                conv.into_iter().rev().find_map(|t| match t.item {
                    Item::Message { text, .. } if !text.trim().is_empty() => Some(truncate_chars(text.trim(), 240)),
                    _ => None,
                })
            })
            .unwrap_or_default();
        let handle = summary.role.as_ref().map(|m| m.handle.as_str()).unwrap_or(key);
        let label = summary.role.as_ref().map(|m| m.label.as_str()).unwrap_or(&summary.agent);
        let access = summary.role.as_ref().map(|m| m.access.as_str()).unwrap_or("read_only");
        let model = summary.role.as_ref().and_then(|m| m.model.as_deref());
        let effort = summary.role.as_ref().and_then(|m| m.effort.as_deref());
        Ok(Some(json!({
            "agent_id": key,
            "handle": handle,
            "label": label,
            "agent": summary.agent,
            "model": model,
            "effort": effort,
            "access": access,
            "child": child.0,
            "state": format!("{:?}", summary.state).to_lowercase(),
            "says": summary.says,
            "updated_ms": summary.updated_ms,
            "preview": latest_preview,
        })))
    }

    pub(super) fn read_local_sidecar_child(
        &self,
        key: &str,
        child: &SessionId,
        include_history: bool,
    ) -> Result<Value> {
        let Some(summary) = self.store().summary(child)? else {
            return Ok(json!({
                "found": false,
                "agent": key,
                "message": format!("Sidecar session {} is no longer available.", child.0),
            }));
        };
        let conversation = self.store().conversation(child)?;
        let latest = conversation.iter().rev().find_map(|timed| match &timed.item {
            Item::Message { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
            _ => None,
        });
        let handle = summary.role.as_ref().map(|m| m.handle.as_str()).unwrap_or(key);
        let label = summary.role.as_ref().map(|m| m.label.as_str()).unwrap_or(&summary.agent);
        let access = summary.role.as_ref().map(|m| m.access.as_str()).unwrap_or("read_only");
        let model = summary.role.as_ref().and_then(|m| m.model.as_deref());
        let effort = summary.role.as_ref().and_then(|m| m.effort.as_deref());
        let mut result = json!({
            "found": true,
            "agent_id": key,
            "handle": handle,
            "label": label,
            "agent": summary.agent,
            "model": model,
            "effort": effort,
            "access": access,
            "child": child.0,
            "state": format!("{:?}", summary.state).to_lowercase(),
            "says": summary.says,
            "turns": summary.turns,
            "latest": latest.as_deref().map(|t| truncate_chars(t, MAX_SIDECAR_INJECT_CHARS)).unwrap_or_default(),
        });
        if include_history {
            let mut entries = Vec::new();
            if let Ok((opening, _)) = self.store().opening(child)
                && !opening.trim().is_empty()
            {
                entries.push(json!({ "by": "user", "text": truncate_chars(opening.trim(), 2_000) }));
            }
            for timed in &conversation {
                match &timed.item {
                    Item::Said { text, .. } if !text.trim().is_empty() => {
                        entries.push(json!({ "by": "user", "text": truncate_chars(text.trim(), 2_000) }));
                    }
                    Item::Message { text, .. } if !text.trim().is_empty() => {
                        entries.push(json!({ "by": "sidecar", "text": truncate_chars(text.trim(), 4_000) }));
                    }
                    _ => {}
                }
            }
            result["history"] = Value::Array(entries);
        }
        Ok(result)
    }

    /// Reads the latest reply (and optional conversation history) of the parent Main session for
    /// a bound sidecar (backing MCP `read_main`).
    pub(super) fn read_main(&self, child: &SessionId, include_history: bool) -> Result<Value> {
        let binding = Self::sidecar_binding_by_child(&self.shared, child)?;
        let (parent, sidecar_handle) = {
            let child_summary = self.store().summary(child)?;
            let from_meta = child_summary.and_then(|s| s.role.map(|r| (r.parent, Some(r.handle))));
            match (from_meta, &binding) {
                (Some((p, h)), _) => (p, h),
                (None, Some(b)) => (b.parent.clone(), None),
                (None, None) => {
                    return Ok(json!({
                        "found": false,
                        "message": "This session is not a sidecar bound to a main session.",
                    }));
                }
            }
        };
        self.read_main_direct(&parent, sidecar_handle.as_deref(), binding.as_ref(), include_history)
    }

    pub(super) fn read_main_direct(
        &self,
        parent: &SessionId,
        sidecar_handle: Option<&str>,
        binding: Option<&SidecarBinding>,
        include_history: bool,
    ) -> Result<Value> {
        let (summary, opening, conversation) = {
            let store = self.store();
            let summary = store.summary(parent)?;
            let opening = if summary.is_some() { store.opening(parent).map(|(t, _)| t).ok() } else { None };
            let conversation = if summary.is_some() { store.conversation(parent)? } else { Vec::new() };
            (summary, opening, conversation)
        };
        let Some(summary) = summary else {
            return Ok(json!({
                "found": false,
                "session": parent.0,
                "message": format!("Main session {} is no longer available.", parent.0),
            }));
        };

        let latest_seq = conversation.last().map_or(0, |t| t.seq.0);
        let latest = conversation.iter().rev().find_map(|timed| match &timed.item {
            Item::Message { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
            Item::Proposal { text } if !text.trim().is_empty() => Some(text.trim().to_owned()),
            _ => None,
        });

        let mut result = json!({
            "found": true,
            "session": parent.0,
            "title": summary.title,
            "agent": summary.agent,
            "state": format!("{:?}", summary.state).to_lowercase(),
            "says": summary.says,
            "turns": summary.turns,
            "latest_seq": latest_seq,
            "latest": latest.as_deref().map(|t| truncate_chars(t, MAX_SIDECAR_INJECT_CHARS)).unwrap_or_default(),
        });

        if include_history {
            result["history"] = Value::Array(build_main_history_entries(
                opening.as_deref(),
                summary.turns,
                &conversation,
                sidecar_handle,
            ));
        }

        if let Some(b) = binding
            && latest_seq > b.parent_seen_seq
        {
            let _ = Self::update_sidecar_sync(&self.shared, &b.parent, &b.role, latest_seq, None, None);
        }
        Ok(result)
    }

    /// Resolves the local parent session ID for a local sidecar `child`.
    pub(super) fn resolve_local_sidecar_parent(&self, child: &SessionId) -> Result<Option<SessionId>> {
        if let Some(summary) = self.store().summary(child)?
            && let Some(role) = summary.role
        {
            return Ok(Some(role.parent));
        }
        Ok(Self::sidecar_binding_by_child(&self.shared, child)?.map(|b| b.parent))
    }

    /// Reads the live workspace diff (branch commits + uncommitted + untracked changes) for
    /// `parent` directly on this host (backing MCP `read_main_diff`).
    pub(super) async fn read_main_diff_direct(
        &self,
        parent: &SessionId,
        file: Option<String>,
        project: Option<u32>,
        turn: Option<u64>,
    ) -> Result<Value> {
        if self.store().summary(parent)?.is_none() {
            return Ok(json!({
                "found": false,
                "session": parent.0,
                "message": format!("Main session {} is no longer available.", parent.0),
            }));
        }
        if let Some(turn_no) = turn {
            let mut val = self.results.patched(parent, Some(turn_no), false, project, file).await?;
            val["found"] = json!(true);
            return Ok(val);
        }
        let folders = self.folders(parent)?;
        let session_befores = self.session_earliest_befores(parent);
        let parent_id = parent.0.clone();
        tokio::task::spawn_blocking(move || -> Result<Value> {
            let mut repo_entries = Vec::new();
            for (pos, folder) in folders.iter().enumerate() {
                let pos_u32 = pos as u32;
                if let Some(want_pos) = project
                    && want_pos != pos_u32
                {
                    continue;
                }
                if !files::is_repository(folder) {
                    continue;
                }
                let name = folder
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| folder.display().to_string());
                let branch = files::git_output(folder, &["symbolic-ref", "--short", "HEAD"]);
                let head = files::git_output(folder, &["rev-parse", "HEAD"]);
                let session_before = session_befores.get(folder).map(String::as_str);
                let (diff_base, branch_base) = resolve_repo_diff_base(folder, session_before);
                let base_ref = diff_base.as_deref().unwrap_or("HEAD");
                let commits: Vec<String> = branch_base
                    .as_deref()
                    .and_then(|base| {
                        let range = format!("{base}..HEAD");
                        let max_arg = format!("-n{MAX_DIFF_LOG_COMMITS}");
                        files::git_output(folder, &["log", "--oneline", &max_arg, &range])
                    })
                    .map(|log| log.lines().map(str::to_owned).collect())
                    .unwrap_or_default();
                let status = files::git_output(folder, &["status", "--short"]).unwrap_or_default();

                // Gather changed files (tracked diffs from `base_ref` to working tree + untracked).
                let mut changed_files: Vec<Value> = Vec::new();
                if let Some(name_status) =
                    files::git_output(folder, &["diff", "--no-renames", "--name-status", base_ref])
                {
                    let mut numstats = std::collections::HashMap::<String, (Option<u32>, Option<u32>)>::new();
                    if let Some(ns) = files::git_output(folder, &["diff", "--no-renames", "--numstat", base_ref]) {
                        for line in ns.lines() {
                            let mut parts = line.splitn(3, '\t');
                            if let (Some(a), Some(r), Some(p)) = (parts.next(), parts.next(), parts.next()) {
                                numstats.insert(p.to_owned(), (a.parse().ok(), r.parse().ok()));
                            }
                        }
                    }
                    for line in name_status.lines() {
                        let mut parts = line.splitn(2, '\t');
                        let (Some(code), Some(path)) = (parts.next(), parts.next()) else { continue };
                        let kind = match code.chars().next().unwrap_or('M') {
                            'A' => "added",
                            'D' => "removed",
                            _ => "changed",
                        };
                        let (added, removed) = numstats.get(path).copied().unwrap_or((None, None));
                        changed_files.push(json!({
                            "path": path,
                            "kind": kind,
                            "added": added,
                            "removed": removed,
                        }));
                    }
                }
                if let Some(untracked) = files::git_output(folder, &["ls-files", "--others", "--exclude-standard"]) {
                    for path in untracked.lines().map(str::trim).filter(|p| !p.is_empty()) {
                        changed_files.push(json!({
                            "path": path,
                            "kind": "untracked",
                        }));
                    }
                }

                let (diff_text, truncated) = if let Some(ref only_file) = file {
                    let tracked = files::git_output(
                        folder,
                        &[
                            "diff",
                            "--no-renames",
                            "--no-color",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--unified=3",
                            base_ref,
                            "--",
                            only_file.as_str(),
                        ],
                    );
                    if let Some(diff) = tracked {
                        if diff.len() > MAX_READ_MAIN_DIFF_BYTES {
                            (truncate_chars(&diff, MAX_READ_MAIN_DIFF_BYTES), true)
                        } else {
                            (diff, false)
                        }
                    } else {
                        // Fall back to reading untracked file contents safely inside `folder`.
                        let candidate = folder.join(only_file);
                        let within = folder
                            .canonicalize()
                            .ok()
                            .zip(candidate.canonicalize().ok())
                            .filter(|(root, f)| f.starts_with(root) && f.is_file());
                        match within.and_then(|(_, f)| std::fs::read(f).ok()) {
                            Some(bytes) if bytes.contains(&0) => ("[binary untracked file]".to_owned(), false),
                            Some(bytes) => {
                                let text = String::from_utf8_lossy(&bytes);
                                if text.len() > MAX_READ_MAIN_DIFF_BYTES {
                                    (
                                        format!(
                                            "New untracked file {only_file}:\n{}",
                                            truncate_chars(&text, MAX_READ_MAIN_DIFF_BYTES)
                                        ),
                                        true,
                                    )
                                } else {
                                    (format!("New untracked file {only_file}:\n{text}"), false)
                                }
                            }
                            None => (String::new(), false),
                        }
                    }
                } else {
                    let raw = files::git_output(
                        folder,
                        &[
                            "diff",
                            "--no-renames",
                            "--no-color",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--unified=3",
                            base_ref,
                        ],
                    )
                    .unwrap_or_default();
                    let (mut body, cut) = if raw.len() > MAX_READ_MAIN_DIFF_BYTES {
                        (truncate_chars(&raw, MAX_READ_MAIN_DIFF_BYTES), true)
                    } else {
                        (raw, false)
                    };
                    let room = MAX_READ_MAIN_DIFF_BYTES.saturating_sub(body.len());
                    if room > 0 {
                        let extra = untracked_pack(folder, room);
                        if !extra.is_empty() {
                            if !body.is_empty() {
                                body.push('\n');
                            }
                            body.push_str(&extra);
                        }
                    }
                    (body, cut)
                };

                repo_entries.push(json!({
                    "position": pos_u32,
                    "name": name,
                    "branch": branch,
                    "head": head,
                    "base": diff_base,
                    "commits": commits,
                    "status": status,
                    "files": changed_files,
                    "file": file,
                    "diff": diff_text,
                    "truncated": truncated,
                }));
            }
            Ok(json!({
                "found": true,
                "session": parent_id,
                "folders": repo_entries,
            }))
        })
        .await?
    }

    /// Reads a file from `parent`'s live workspace or artifacts directly on this host (backing MCP
    /// `read_main_file`).
    pub(super) fn read_main_file_direct(
        &self,
        parent: &SessionId,
        path: &str,
        start_line: Option<u32>,
        end_line: Option<u32>,
    ) -> Result<Value> {
        if self.store().summary(parent)?.is_none() {
            return Ok(json!({
                "found": false,
                "session": parent.0,
                "message": format!("Main session {} is no longer available.", parent.0),
            }));
        }
        let shown = self.results.read_file(parent, path, Screen::Elsewhere)?;
        if shown.binary {
            return Ok(json!({
                "found": true,
                "session": parent.0,
                "name": shown.name,
                "path": shown.path,
                "binary": true,
                "bytes": shown.bytes,
            }));
        }
        let all_lines: Vec<&str> = shown.text.lines().collect();
        let total_lines = all_lines.len() as u32;
        let requested_range = match (start_line, end_line, shown.lines) {
            (Some(s), Some(e), _) => Some((s.max(1), e.max(s.max(1)))),
            (Some(s), None, _) => Some((s.max(1), total_lines.max(s.max(1)))),
            (None, Some(e), _) => Some((1, e.max(1))),
            (None, None, Some((s, e))) => Some((s.max(1), e.max(s.max(1)))),
            (None, None, None) => None,
        };
        if let Some((start, end)) = requested_range {
            let start_idx = (start as usize).saturating_sub(1).min(all_lines.len());
            let end_idx = (end as usize).min(all_lines.len());
            let slice = if start_idx < end_idx {
                all_lines[start_idx..end_idx]
                    .iter()
                    .enumerate()
                    .map(|(i, line)| format!("{}: {line}", start_idx + i + 1))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                String::new()
            };
            return Ok(json!({
                "found": true,
                "session": parent.0,
                "name": shown.name,
                "path": shown.path,
                "total_lines": total_lines,
                "start_line": start,
                "end_line": end.min(total_lines.max(start)),
                "truncated": shown.cut,
                "content": slice,
            }));
        }
        Ok(json!({
            "found": true,
            "session": parent.0,
            "name": shown.name,
            "path": shown.path,
            "total_lines": total_lines,
            "truncated": shown.cut,
            "content": shown.text,
        }))
    }

    /// Lists directory contents or searches files inside `parent`'s live workspace (backing MCP
    /// `browse_main_files`).
    pub(super) async fn browse_main_files_direct(
        &self,
        parent: &SessionId,
        path: Option<String>,
        query: Option<String>,
    ) -> Result<Value> {
        if self.store().summary(parent)?.is_none() {
            return Ok(json!({
                "found": false,
                "session": parent.0,
                "message": format!("Main session {} is no longer available.", parent.0),
            }));
        }
        if let Some(q) = query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            let found = self.find(Some(parent), &[], q.to_owned()).await?;
            return Ok(json!({
                "found": true,
                "session": parent.0,
                "query": q,
                "matches": found["found"]["files"],
            }));
        }
        let folders = self.folders(parent)?;
        let Some(primary) = folders.first() else {
            return Ok(json!({
                "found": true,
                "session": parent.0,
                "entries": [],
                "message": "Main session has no workspace folders.",
            }));
        };
        let requested = path.as_deref().map(str::trim).filter(|p| !p.is_empty() && *p != ".");
        let target_dir = match requested {
            None => primary.clone(),
            Some(rel) => {
                let candidate = {
                    let p = Path::new(rel);
                    if p.is_absolute() { p.to_path_buf() } else { primary.join(p) }
                };
                let canon = candidate.canonicalize().with_context(|| format!("Folder `{rel}` was not found."))?;
                let allowed = folders
                    .iter()
                    .any(|root| root.canonicalize().ok().is_some_and(|canon_root| canon.starts_with(&canon_root)));
                if !allowed || !canon.is_dir() {
                    bail!("Folder `{rel}` is outside the main session's workspace.");
                }
                canon
            }
        };
        let listing = self
            .browse_files(Some(target_dir.to_string_lossy().into_owned()), Some(parent), false, BrowseSort::Name)
            .await?;
        let entries: Vec<Value> = listing
            .entries
            .into_iter()
            .map(|e| {
                json!({
                    "name": e.name,
                    "is_dir": e.is_dir,
                    "bytes": e.bytes,
                    "status": e.status,
                })
            })
            .collect();
        Ok(json!({
            "found": true,
            "session": parent.0,
            "path": requested.unwrap_or("."),
            "entries": entries,
            "unreadable": listing.unreadable,
        }))
    }

    pub(super) fn bind_sidecar_child(
        shared: &Shared,
        parent: &SessionId,
        key: &str,
        child: &SessionId,
        context_mode: SidecarContextMode,
        parent_seen_seq: u64,
        last_diff_hash: &str,
    ) -> Result<()> {
        let seen = i64::try_from(parent_seen_seq).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let p = crate::store::row_in(tx, parent)?;
            let c = crate::store::row_in(tx, child)?;
            tx.execute(
                "INSERT INTO session_roles (
                     parent_session_id, role, child_session_id, parent_seen_seq, context_mode,
                     last_diff_hash, remote_host, remote_child_id, remote_computer
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', '', '')
                 ON CONFLICT (parent_session_id, role) DO UPDATE SET
                     child_session_id = excluded.child_session_id,
                     parent_seen_seq = excluded.parent_seen_seq,
                     context_mode = excluded.context_mode,
                     last_diff_hash = excluded.last_diff_hash,
                     remote_host = '',
                     remote_child_id = '',
                     remote_computer = ''",
                params![p, key, c, seen, context_mode.as_str(), last_diff_hash],
            )?;
            Ok(())
        })
    }

    fn sidecar_binding_by_child(shared: &Shared, child: &SessionId) -> Result<Option<SidecarBinding>> {
        shared.store().read(|db| {
            let Some(c) = crate::store::lookup_row(db, child)? else { return Ok(None) };
            db.query_row(
                "SELECT COALESCE(p.public_id, 'w' || r.parent_session_id),
                        r.role,
                        COALESCE(c.public_id, 'w' || r.child_session_id),
                        r.parent_seen_seq,
                        r.context_mode,
                        r.last_diff_hash
                 FROM session_roles r
                 LEFT JOIN sessions p ON p.id = r.parent_session_id
                 LEFT JOIN sessions c ON c.id = r.child_session_id
                 WHERE r.child_session_id = ?1 AND r.remote_host = '' LIMIT 1",
                params![c],
                |r| {
                    let parent_id: String = r.get(0)?;
                    let role: String = r.get(1)?;
                    let child_id: String = r.get(2)?;
                    let seen: i64 = r.get(3)?;
                    let mode_str: String = r.get(4)?;
                    let hash: String = r.get(5)?;
                    Ok(SidecarBinding {
                        parent: SessionId(parent_id),
                        role,
                        child: SessionId(child_id),
                        parent_seen_seq: u64::try_from(seen).unwrap_or(0),
                        context_mode: SidecarContextMode::parse(&mode_str).unwrap_or_default(),
                        last_diff_hash: hash,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub(super) fn update_sidecar_sync(
        shared: &Shared,
        parent: &SessionId,
        role: &str,
        parent_seen_seq: u64,
        context_mode: Option<SidecarContextMode>,
        last_diff_hash: Option<&str>,
    ) -> Result<()> {
        let seen = i64::try_from(parent_seen_seq).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let p = crate::store::row_in(tx, parent)?;
            tx.execute(
                "UPDATE session_roles
                 SET parent_seen_seq = MAX(parent_seen_seq, ?3),
                     context_mode = COALESCE(?4, context_mode),
                     last_diff_hash = COALESCE(?5, last_diff_hash)
                 WHERE parent_session_id = ?1 AND role = ?2",
                params![p, role, seen, context_mode.map(SidecarContextMode::as_str), last_diff_hash],
            )?;
            Ok(())
        })
    }

    fn sidecar_child(shared: &Shared, parent: &SessionId, key: &str) -> Result<Option<SessionId>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(None) };
            let id: Option<String> = db
                .query_row(
                    "SELECT COALESCE(s.public_id, 'w' || r.child_session_id)
                     FROM session_roles r
                     LEFT JOIN sessions s ON s.id = r.child_session_id
                     WHERE r.parent_session_id = ?1 AND r.role = ?2 AND r.remote_host = ''",
                    params![p, key],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(id.map(SessionId))
        })
    }

    #[cfg(test)]
    fn sidecar_children(shared: &Shared, parent: &SessionId) -> Result<Vec<(String, SessionId)>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(Vec::new()) };
            let mut bound = db.prepare(
                "SELECT r.role, COALESCE(s.public_id, 'w' || r.child_session_id)
                 FROM session_roles r
                 LEFT JOIN sessions s ON s.id = r.child_session_id
                 WHERE r.parent_session_id = ?1 AND r.remote_host = ''
                 ORDER BY r.role",
            )?;
            let rows = bound.query_map([p], |r| Ok((r.get::<_, String>(0)?, SessionId(r.get(1)?))))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    fn unbind_local_sidecar_child(shared: &Shared, parent: &SessionId, key: &str) -> Result<Option<SessionId>> {
        shared.store().write(|tx| {
            let Some(parent_row) = crate::store::lookup_row(tx, parent)? else { return Ok(None) };
            let was: Option<String> = tx
                .query_row(
                    "SELECT COALESCE(s.public_id, 'w' || r.child_session_id)
                     FROM session_roles r
                     LEFT JOIN sessions s ON s.id = r.child_session_id
                     WHERE r.parent_session_id = ?1 AND r.role = ?2 AND r.remote_host = ''",
                    params![parent_row, key],
                    |r| r.get(0),
                )
                .optional()?;
            if was.is_some() {
                tx.execute(
                    "DELETE FROM session_roles WHERE parent_session_id = ?1 AND role = ?2 AND remote_host = ''",
                    params![parent_row, key],
                )?;
            }
            Ok(was.map(SessionId))
        })
    }

    pub(super) fn all_bound_sidecars(shared: &Shared, parent: &SessionId) -> Result<Vec<BoundSidecar>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(Vec::new()) };
            let mut stmt = db.prepare(
                "SELECT r.role,
                        COALESCE(s.public_id, 'w' || r.child_session_id),
                        r.parent_seen_seq,
                        r.context_mode,
                        r.last_diff_hash,
                        r.remote_host,
                        r.remote_child_id,
                        r.remote_computer
                 FROM session_roles r
                 LEFT JOIN sessions s ON s.id = r.child_session_id
                 WHERE r.parent_session_id = ?1
                 ORDER BY r.role",
            )?;
            let rows = stmt.query_map([p], |r| {
                let key: String = r.get(0)?;
                let local_child: String = r.get(1)?;
                let seen: i64 = r.get(2)?;
                let mode: String = r.get(3)?;
                let hash: String = r.get(4)?;
                let remote_host: String = r.get(5)?;
                let remote_child: String = r.get(6)?;
                let remote_computer: String = r.get(7)?;
                if !remote_host.is_empty() && !remote_child.is_empty() {
                    Ok(BoundSidecar::Remote {
                        key,
                        host: HostId(remote_host),
                        computer: remote_computer,
                        child: SessionId(remote_child),
                        parent_seen_seq: u64::try_from(seen).unwrap_or(0),
                        context_mode: SidecarContextMode::parse(&mode).unwrap_or_default(),
                        last_diff_hash: hash,
                    })
                } else {
                    Ok(BoundSidecar::Local { key, child: SessionId(local_child) })
                }
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub(super) fn unbind_bound_sidecar(shared: &Shared, parent: &SessionId, key: &str) -> Result<Option<BoundSidecar>> {
        shared.store().write(|tx| {
            let Some(parent_row) = crate::store::lookup_row(tx, parent)? else { return Ok(None) };
            let found: Option<BoundSidecar> = tx
                .query_row(
                    "SELECT r.role,
                            COALESCE(s.public_id, 'w' || r.child_session_id),
                            r.parent_seen_seq,
                            r.context_mode,
                            r.last_diff_hash,
                            r.remote_host,
                            r.remote_child_id,
                            r.remote_computer
                     FROM session_roles r
                     LEFT JOIN sessions s ON s.id = r.child_session_id
                     WHERE r.parent_session_id = ?1 AND r.role = ?2",
                    params![parent_row, key],
                    |r| {
                        let role: String = r.get(0)?;
                        let local_child: String = r.get(1)?;
                        let seen: i64 = r.get(2)?;
                        let mode: String = r.get(3)?;
                        let hash: String = r.get(4)?;
                        let remote_host: String = r.get(5)?;
                        let remote_child: String = r.get(6)?;
                        let remote_computer: String = r.get(7)?;
                        if !remote_host.is_empty() && !remote_child.is_empty() {
                            Ok(BoundSidecar::Remote {
                                key: role,
                                host: HostId(remote_host),
                                computer: remote_computer,
                                child: SessionId(remote_child),
                                parent_seen_seq: u64::try_from(seen).unwrap_or(0),
                                context_mode: SidecarContextMode::parse(&mode).unwrap_or_default(),
                                last_diff_hash: hash,
                            })
                        } else {
                            Ok(BoundSidecar::Local { key: role, child: SessionId(local_child) })
                        }
                    },
                )
                .optional()?;
            if found.is_some() {
                tx.execute(
                    "DELETE FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                    params![parent_row, key],
                )?;
            }
            Ok(found)
        })
    }

    pub(super) fn archive_remote_sidecar(&self, peer_id: HostId, child: SessionId) {
        let home = self.shared.home().to_path_buf();
        if !icebow_link::paired(&icebow_link::other(&home, &peer_id)) {
            return;
        }
        let name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = crate::vouch::ask_timeout(
                    &home,
                    &peer_id,
                    name,
                    Call::Archive { session: child, archived: true },
                    Duration::from_secs(10),
                )
                .await;
            });
        }
    }

    pub(super) fn reset_sidecar_by_key(self: &Arc<Self>, parent: &SessionId, key: &str) -> Result<()> {
        if let Some(removed) = Self::unbind_bound_sidecar(&self.shared, parent, key)? {
            match removed {
                BoundSidecar::Local { child, .. } => {
                    let _ = self.stop(&child);
                    let _ = self.archive_with(&child, true, || self.settle_sidecar_children(&child));
                }
                BoundSidecar::Remote { host, child, .. } => {
                    self.archive_remote_sidecar(host, child);
                }
            }
        }
        Ok(())
    }

    /// Stops and archives any previously bound sidecar (local or remote) for `(parent, key)`
    /// that is about to be replaced by a different child session.
    pub(super) fn retire_replaced_binding(
        self: &Arc<Self>,
        parent: &SessionId,
        key: &str,
        keep_local: Option<&SessionId>,
        keep_remote: Option<(&HostId, &SessionId)>,
    ) {
        let Ok(all) = Self::all_bound_sidecars(&self.shared, parent) else { return };
        let Some(existing) = all.into_iter().find(|entry| match entry {
            BoundSidecar::Local { key: k, .. } | BoundSidecar::Remote { key: k, .. } => k == key,
        }) else {
            return;
        };
        match existing {
            BoundSidecar::Local { child, .. } if keep_local != Some(&child) => {
                let _ = self.stop(&child);
                let _ = self.archive_with(&child, true, || self.settle_sidecar_children(&child));
            }
            BoundSidecar::Remote { host, child, .. } if keep_remote != Some((&host, &child)) => {
                self.archive_remote_sidecar(host, child);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use icebow_proto::{
        Event, Item, Quote, Seq, SessionId, SessionSidecar, SidecarAccess, SidecarContextMode, SidecarMirror,
    };

    use super::{
        READ_ONLY_DISABLED_TOOLS, SIDECAR_DISABLED_TOOLS, Sessions, Shared, build_diff_pack, build_goal_summary,
        diff_hash, format_main_delta, resolve_context_mode,
    };
    use crate::store::{Taken, Timed};

    fn timed(seq: u64, item: Item) -> Timed {
        Timed { seq: Seq(seq), at: seq * 1_000, item }
    }

    #[test]
    fn auto_context_mode_picks_diff_when_dirty_repo_when_clean_and_summary_when_no_repo() {
        let base = std::env::temp_dir().join(format!("icebow-sidecar-ctx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        assert_eq!(
            resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&base)),
            SidecarContextMode::RecentSummary
        );

        let git = |args: &[&str]| {
            let done = Command::new("git").args(args).current_dir(&base).output().unwrap();
            assert!(done.status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "start"]);

        assert_eq!(
            resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&base)),
            SidecarContextMode::RepoOnly
        );

        std::fs::write(base.join("fresh.rs"), "fn fresh() {}\n").unwrap();
        assert_eq!(
            resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&base)),
            SidecarContextMode::DiffAndGoal
        );
        assert_eq!(
            resolve_context_mode(SidecarContextMode::RepoOnly, std::slice::from_ref(&base)),
            SidecarContextMode::RepoOnly
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_followup_refreshes_each_mirror_by_name_and_keeps_new_ones() {
        let root = std::env::temp_dir().join(format!("icebow-sidecar-mirrors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let host = crate::host::Host::open(
            &home,
            std::time::Duration::ZERO,
            None,
            vec![],
            vec![],
            None,
            std::sync::Arc::new(crate::host::Terminals::default()),
        )
        .unwrap();
        let sessions = &host.sessions;

        let commit = |name: &str, text: &str| {
            let repo = root.join(name);
            std::fs::create_dir_all(&repo).unwrap();
            std::fs::write(repo.join("which.txt"), text).unwrap();
            for args in [
                &["init", "-q"][..],
                &["add", "."],
                &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", text],
            ] {
                let done = Command::new("git").args(args).current_dir(&repo).output().unwrap();
                assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
            }
        };
        // Uploads `name` the way a parent host does, as attachment number `id`.
        let sent = |name: &str, id: u64| {
            let id = format!("{id:016x}");
            let packed = crate::files::bundle::pack_incremental(
                &root.join(name),
                &root.join("stage"),
                &[],
                crate::files::bundle::MAX_MIRROR_BUNDLE_BYTES,
            )
            .unwrap();
            let folder = crate::attached::folder(&home).join(&id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::copy(packed.bundle.unwrap(), folder.join("repo.bundle")).unwrap();
            SidecarMirror {
                name: name.into(),
                head: packed.head,
                bundle_id: Some(id),
                bundle_name: Some("repo.bundle".into()),
                ..Default::default()
            }
        };
        for name in ["api", "web", "docs"] {
            commit(name, &format!("{name} one"));
        }

        let parent = SessionId("w-parent".into());
        let (places, _) = sessions.apply_remote_mirrors(&parent, None, &[sent("api", 1), sent("web", 2)]);
        let role = SessionSidecar {
            agent_id: "agy".into(),
            handle: "agy".into(),
            label: "Antigravity".into(),
            parent: parent.clone(),
            parent_host: None,
            access: SidecarAccess::ReadOnly,
            model: None,
            effort: None,
        };
        let taken = Taken { agent: "Antigravity", choice: "agy", hops: 0 };
        let started = sessions.store().begin_role("Look", "Starting", &places, taken, &role).unwrap();
        let Event::Session { session, .. } = started else { panic!("expected session") };
        let child = session.id;

        // `api` did not change, so only `web` and the newly added `docs` are sent.
        commit("web", "web two");
        let (places, _) = sessions.apply_remote_mirrors(&parent, Some(&child), &[sent("web", 3), sent("docs", 4)]);
        assert!(sessions.store().add_session_places(&child, &places).unwrap().is_some());
        assert!(sessions.store().add_session_places(&child, &places).unwrap().is_none());

        let mirrors = sessions.sidecar_mirrors(&child);
        let holds: Vec<(&str, String)> = mirrors
            .iter()
            .map(|m| (m.name.as_str(), std::fs::read_to_string(m.path.join("which.txt")).unwrap()))
            .collect();
        assert_eq!(
            holds,
            [("api", "api one".to_owned()), ("web", "web two".to_owned()), ("docs", "docs one".to_owned())]
        );

        // One that cannot be unpacked is told to the sidecar, not left to look current.
        let broken = SidecarMirror { name: "web".into(), head: "0".repeat(40), ..Default::default() };
        let (places, notes) = sessions.apply_remote_mirrors(&parent, Some(&child), &[broken]);
        assert!(places.is_empty());
        assert!(notes[0].contains("may be out of date"), "{notes:?}");

        // The probe answers by name too, and tells a host that sends no names of no mirror.
        let probe = |names: &[String]| {
            let answer = sessions.sidecar_mirror_base(&parent, Some(&child), &["".into()], names).unwrap();
            answer["repos"][0]["mirror_head"].as_str().map(str::to_owned)
        };
        assert_eq!(probe(&["web".into()]), Some(sent("web", 5).head));
        assert_eq!(probe(&[]), None);

        drop(host);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_diff_pack_shows_new_files_git_does_not_track_yet() {
        let repo = std::env::temp_dir().join(format!("icebow-sidecar-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let done = Command::new("git").args(args).current_dir(&repo).output().unwrap();
            assert!(done.status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "start"]);
        std::fs::write(repo.join("fresh.rs"), "fn fresh() {}\n").unwrap();
        std::fs::write(repo.join("blob.bin"), [0u8, 1, 2]).unwrap();

        let pack = build_diff_pack(std::slice::from_ref(&repo));
        assert!(pack.contains("New file (untracked) fresh.rs"), "{pack}");
        assert!(pack.contains("fn fresh() {}"), "{pack}");
        assert!(pack.contains("More new files (untracked; inspect directly):\nblob.bin"), "{pack}");
        assert_eq!(diff_hash(&pack), diff_hash(&pack));
        assert_ne!(diff_hash(&pack), diff_hash("different"));
        assert!(SIDECAR_DISABLED_TOOLS.contains(&"consult"));
        assert!(READ_ONLY_DISABLED_TOOLS.contains(&"message_rex"));
        assert!(READ_ONLY_DISABLED_TOOLS.contains(&"start_rex"));
        assert!(!READ_ONLY_DISABLED_TOOLS.contains(&"list_rex"));
        assert!(!READ_ONLY_DISABLED_TOOLS.contains(&"read_rex"));
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn session_sidecars_binds_lists_replaces_updates_sync_and_unbinds() {
        let home = std::env::temp_dir().join(format!("icebow-session-sidecars-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let make = |title: &str| {
            let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
            let icebow_proto::Event::Session { session, .. } =
                shared.store().start(title, "", &[], taken, None).unwrap()
            else {
                panic!("expected session event");
            };
            session.id
        };
        let parent = make("Parent");
        let first = make("First");
        let second = make("Second");
        let codex = make("Codex");
        assert!(parent.is_generated());

        assert_eq!(Sessions::sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), None);
        Sessions::bind_sidecar_child(&shared, &parent, "codex-acp", &codex, SidecarContextMode::RepoOnly, 0, "")
            .unwrap();
        Sessions::bind_sidecar_child(&shared, &parent, "claude-agent-acp", &first, SidecarContextMode::Auto, 2, "abc")
            .unwrap();
        Sessions::bind_sidecar_child(
            &shared,
            &parent,
            "claude-agent-acp",
            &second,
            SidecarContextMode::DiffAndGoal,
            5,
            "def",
        )
        .unwrap();

        assert_eq!(Sessions::sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), Some(second.clone()));
        assert_eq!(
            Sessions::sidecar_children(&shared, &parent).unwrap(),
            vec![("claude-agent-acp".to_owned(), second.clone()), ("codex-acp".to_owned(), codex.clone())]
        );

        let binding = Sessions::sidecar_binding_by_child(&shared, &second).unwrap().expect("binding for second");
        assert_eq!(binding.parent, parent);
        assert_eq!(binding.parent_seen_seq, 5);
        assert_eq!(binding.context_mode, SidecarContextMode::DiffAndGoal);
        assert_eq!(binding.last_diff_hash, "def");

        // Watermark advances monotonically and never regresses.
        Sessions::update_sidecar_sync(&shared, &parent, "claude-agent-acp", 3, None, Some("ghi")).unwrap();
        let updated = Sessions::sidecar_binding_by_child(&shared, &second).unwrap().unwrap();
        assert_eq!(updated.parent_seen_seq, 5);
        assert_eq!(updated.last_diff_hash, "ghi");

        Sessions::update_sidecar_sync(
            &shared,
            &parent,
            "claude-agent-acp",
            9,
            Some(SidecarContextMode::RecentSummary),
            None,
        )
        .unwrap();
        let advanced = Sessions::sidecar_binding_by_child(&shared, &second).unwrap().unwrap();
        assert_eq!(advanced.parent_seen_seq, 9);
        assert_eq!(advanced.context_mode, SidecarContextMode::RecentSummary);
        assert_eq!(advanced.last_diff_hash, "ghi");

        assert_eq!(Sessions::unbind_local_sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), Some(second));
        assert_eq!(Sessions::unbind_local_sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), None);
        assert_eq!(Sessions::sidecar_children(&shared, &parent).unwrap(), vec![("codex-acp".to_owned(), codex)]);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn goal_summary_includes_latest_main_reply_and_delta_filters_by_seq_and_collapses_self_quotes() {
        let conv = vec![
            timed(1, Item::Message { text: "Initial proposal v1.".into(), turn: 1 }),
            timed(
                2,
                Item::Role {
                    handle: "antigravity".into(),
                    label: "Antigravity".into(),
                    agent: "Antigravity".into(),
                    child: SessionId("w9".into()),
                    asked: "Review".into(),
                    host: None,
                    computer: None,
                },
            ),
            timed(
                3,
                Item::Said {
                    delivery: None,
                    text: "What do you think?".into(),
                    about: vec![Quote::sidecar("antigravity", "Very long critique that the sidecar already wrote.")],
                    from: None,
                    files: Vec::new(),
                },
            ),
            timed(4, Item::Message { text: "I agree — choosing Option 2 with a plugin.".into(), turn: 2 }),
        ];

        let goal = build_goal_summary("Design Goals", &conv);
        assert!(goal.contains("Session goal:\nDesign Goals"), "{goal}");
        assert!(goal.contains("Latest user request in main session:\nWhat do you think?"), "{goal}");
        assert!(goal.contains("Latest reply in main session:\nI agree — choosing Option 2 with a plugin."), "{goal}");

        let (delta, latest_seq) = format_main_delta(&conv, 2, Some("antigravity"), true);
        assert_eq!(latest_seq, 4);
        assert!(!delta.contains("Initial proposal v1."), "{delta}");
        assert!(delta.contains("[Quoted your earlier reply]"), "{delta}");
        assert!(!delta.contains("Very long critique"), "{delta}");
        assert!(delta.contains("What do you think?"), "{delta}");
        assert!(delta.contains("I agree — choosing Option 2 with a plugin."), "{delta}");
        assert!(delta.contains("main session is currently still running"), "{delta}");

        // No new items after seq 4 produces an empty delta.
        let (empty, seq_same) = format_main_delta(&conv, 4, Some("antigravity"), false);
        assert!(empty.is_empty(), "{empty}");
        assert_eq!(seq_same, 4);
    }

    #[test]
    fn committed_branch_changes_trigger_diff_and_goal_and_pack_commits_and_diff() {
        let repo = std::env::temp_dir().join(format!("icebow-sidecar-branch-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let done = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"])
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("lib.rs"), "pub fn v1() {}\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "base"]);

        // Clean on main -> RepoOnly.
        assert_eq!(
            resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&repo)),
            SidecarContextMode::RepoOnly
        );

        // Branch off main and commit a change (leaving working tree clean).
        git(&["checkout", "-q", "-b", "w-feature"]);
        std::fs::write(repo.join("lib.rs"), "pub fn v1() {}\npub fn v2() {}\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "add v2 on worktree branch"]);

        // Clean working tree with branch commits must still select DiffAndGoal.
        assert_eq!(
            resolve_context_mode(SidecarContextMode::Auto, std::slice::from_ref(&repo)),
            SidecarContextMode::DiffAndGoal
        );

        let pack = build_diff_pack(std::slice::from_ref(&repo));
        assert!(pack.contains("Branch: w-feature"), "{pack}");
        assert!(pack.contains("Branch commits since"), "{pack}");
        assert!(pack.contains("add v2 on worktree branch"), "{pack}");
        assert!(pack.contains("pub fn v2() {}"), "{pack}");

        // Additional uncommitted edit is combined with branch commits in the same diff pack.
        std::fs::write(repo.join("lib.rs"), "pub fn v1() {}\npub fn v2() {}\npub fn v3() {}\n").unwrap();
        let pack2 = build_diff_pack(std::slice::from_ref(&repo));
        assert!(pack2.contains("pub fn v2() {}"), "{pack2}");
        assert!(pack2.contains("pub fn v3() {}"), "{pack2}");
        assert_ne!(diff_hash(&pack), diff_hash(&pack2));

        let _ = std::fs::remove_dir_all(&repo);
    }
}
