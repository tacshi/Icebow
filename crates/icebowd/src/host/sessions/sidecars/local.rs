//! What a sidecar is told of its main session, at first and as that goes on, what each may read of
//! the other, and letting a sidecar go.

mod context;
mod reading;

use context::{ParentHistory, build_main_history_entries, pack_followup_delta, pack_initial_context};
#[cfg(test)]
use context::{build_goal_summary, diff_hash, format_main_delta};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    BrowseSort, Call, HostId, Item, Quote, SessionId, SessionSidecar, SessionState, SidecarAccess, SidecarContextMode,
};
use serde_json::{Value, json};

use super::{
    super::{Sessions, recap},
    MAX_SIDECAR_INJECT_CHARS,
    bindings::{BoundSidecar, SidecarBinding},
    truncate_chars,
};
use crate::{
    agent::{self, Ask},
    files,
    host::shared::{Change, Screen, Settings},
};

/// Maximum bytes of unified `git diff` packed inline into a sidecar prompt before falling back to
/// changed-file paths (so the sidecar can inspect large diffs directly with read-only tools).
const MAX_INLINE_DIFF_BYTES: usize = 24_576;
/// Maximum commits listed in the diff summary header.
const MAX_DIFF_LOG_COMMITS: usize = 30;
/// Maximum total characters of Main conversation delta auto-injected into a sidecar follow-up.
const MAX_MAIN_DELTA_CHARS: usize = 12_000;
/// Maximum characters kept for a single Main message inside a sidecar delta or initial goal pack.
const MAX_MAIN_DELTA_ENTRY_CHARS: usize = 6_000;
/// Maximum characters kept for a sidecar's next words while all it is asked is commands.
const MAX_UNTOLD_CHARS: usize = 64_000;

/// Icebow MCP tools always hidden from read-only sidecars: those that change something, which the
/// host refuses them, and `wait_for_session`, which has nothing to wait for without them.
const READ_ONLY_DISABLED_TOOLS: &[&str] = &[
    "start_session",
    "message_session",
    "wait_for_session",
    "canvas_open",
    "canvas_update",
    "preview_open",
    "preview_act",
    "start_dev_server",
    "stop_dev_server",
    "run_on_computer",
    "remote_job",
    "message_rex",
    "start_rex",
    "request_github_approval",
    "link_github_item",
    "watch_pull_request",
    "watch_background",
    "manage_schedule",
];
/// Icebow MCP tools always hidden from every sidecar (including `Workspace` sidecars) so a sidecar
/// cannot recursively consult another sidecar, move teammates, or propose host plugins.
const SIDECAR_DISABLED_TOOLS: &[&str] = &["consult", "move_session", "propose_plugin"];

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

/// What changed in `folder`, a line for each file as Git writes it: the first line too begins with a
/// space if only the working tree changed, so that the branch is asked for before it, and left out.
fn short_status(folder: &Path) -> Option<String> {
    let said = files::git_output(folder, &["status", "--short", "--branch"])?;
    said.split_once('\n').map(|(_, changes)| changes.to_owned())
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
        if let Some(status) = short_status(folder) {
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
        if let Some(diff) = files::git_output(folder, &[&files::PLAIN_DIFF[..], &[base_ref]].concat())
            .or_else(|| files::git_output(folder, &files::PLAIN_DIFF))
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
        block.push_str(&context::untracked_pack(folder, room));
        sections.push(block);
    }
    sections.join("\n\n")
}

#[derive(Debug, Clone)]
pub(super) struct SidecarSync {
    pub(super) parent: SessionId,
    pub(super) role: String,
    pub(super) addon: String,
    pub(super) next_seen_seq: u64,
    pub(super) next_context_mode: Option<SidecarContextMode>,
    pub(super) next_diff_hash: Option<String>,
}

/// What a sidecar is asked, with what it is told first, and what there is to keep of that once it
/// was asked.
pub(in crate::host::sessions) struct Telling {
    child: SessionId,
    pub(in crate::host::sessions) asked: String,
    /// What it is now left to be told with its next words, when that changes.
    untold: Option<String>,
    sync: Option<SidecarSync>,
}

/// The end of `untold`, within what a sidecar can be told at once: the latest matters most.
fn latest_untold(untold: String) -> String {
    let Some(over) = untold.chars().count().checked_sub(MAX_UNTOLD_CHARS).filter(|over| *over > 0) else {
        return untold;
    };
    let kept: String = untold.chars().skip(over).collect();
    format!(
        "[Earlier updates omitted \u{2014} call `read_main(include_history: true)` and `read_main_diff` for all of them.]\n{kept}"
    )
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
            ParentHistory { parent_turns, opening, conversation },
        )
    }

    /// Computes unseen Main conversation follow-ups and changed workspace diffs for a follow-up
    /// sent to a bound sidecar (from either Right Stage or `@provider` in Main).
    fn prepare_sidecar_followup(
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

    /// Tells sidecar `child` what is new in Main before `asked`, a follow-up. Any other session is
    /// asked it as it is.
    pub(in crate::host::sessions) fn tell_followup(
        &self,
        child: &SessionId,
        requested_mode: Option<SidecarContextMode>,
        asked: &str,
    ) -> Result<Telling> {
        let sync = self.prepare_sidecar_followup(child, requested_mode)?;
        let context = sync.as_ref().map(|sync| sync.addon.clone()).unwrap_or_default();
        Ok(Telling { sync, ..self.telling(child, &context, asked)? })
    }

    /// Tells sidecar `child` what it was left to be told and `context` before `asked`. An agent runs a
    /// command only when nothing comes before it, so one is asked alone and they wait for the next
    /// words.
    pub(super) fn telling(&self, child: &SessionId, context: &str, asked: &str) -> Result<Telling> {
        let kept = self.store().untold(child)?;
        let told =
            [kept.as_str(), context].into_iter().filter(|told| !told.is_empty()).collect::<Vec<_>>().join("\n\n");
        let (asked, left) = if agent::is_command(asked) {
            (asked.to_owned(), latest_untold(told))
        } else if told.is_empty() {
            (asked.to_owned(), String::new())
        } else {
            (format!("{told}\n\nUser request:\n{asked}"), String::new())
        };
        let untold = (left != kept).then_some(left);
        Ok(Telling { child: child.clone(), asked, untold, sync: None })
    }

    /// Keeps what `telling` comes to, once the sidecar was asked it.
    pub(in crate::host::sessions) fn commit_telling(&self, telling: &Telling) {
        if let Some(untold) = &telling.untold {
            let _ = self.store().set_untold(&telling.child, untold);
        }
        let Some(sync) = &telling.sync else { return };
        let _ = Self::update_sidecar_sync(
            &self.shared,
            &sync.parent,
            &sync.role,
            sync.next_seen_seq,
            sync.next_context_mode,
            sync.next_diff_hash.as_deref(),
        );
    }

    pub(super) fn apply_sidecar_access_in_place(&self, session: &SessionId, access: SidecarAccess) -> Result<()> {
        let Some(summary) = self.store().summary(session)? else {
            bail!("That session is no longer on this host.");
        };
        let Some(mut role) = summary.role else {
            bail!("Only sidecar sessions support changing access permissions.");
        };
        if role.access != access {
            role.access = access;
            let event = self.store().set_sidecar_meta(session, &role)?;
            self.tell(Change::Shell(event));
            if let Some(live) = self.live().get(session) {
                let _ = live.asks.send(Ask::SetReadOnly(access == SidecarAccess::ReadOnly));
            }
        }
        Ok(())
    }

    /// Updates an existing sidecar session's [`SidecarAccess`] level in place without resetting
    /// its conversation history, and optionally steers or continues it to retry blocked actions.
    pub(in crate::host) fn set_sidecar_access(
        self: &Arc<Self>,
        session: &SessionId,
        access: SidecarAccess,
        retry: bool,
        screen: Screen,
    ) -> Result<()> {
        self.apply_sidecar_access_in_place(session, access)?;
        if retry {
            let prompt = match access {
                SidecarAccess::Workspace => {
                    "Retry the previously blocked action(s) with Workspace permissions and continue."
                }
                SidecarAccess::ReadOnly => "Continue in Read-only mode without mutating actions.",
            };
            let _ = self.send(
                &icebow_proto::Saying { session: Some(session.clone()), text: prompt.to_owned(), ..Default::default() },
                screen,
            )?;
        }
        Ok(())
    }

    /// Settles every bound sidecar child session (local and remote) of `parent` when `parent` settles.
    pub(in crate::host::sessions) fn settle_sidecar_children(self: &Arc<Self>, parent: &SessionId) {
        let bound = Self::all_bound_sidecars(&self.shared, parent).unwrap_or_default();
        for entry in bound {
            match entry {
                BoundSidecar::Local { child, .. } => {
                    self.forget_pending_sidecar(&child);
                    let _ = self.stop(&child);
                    if let Ok(Some(event)) = self.store().settled(&child) {
                        self.tell(Change::Shell(event));
                    }
                    if !self.retire_settled(&child) {
                        self.prune_empty_session_dirs(&child);
                    }
                }
                BoundSidecar::Remote { key, host, child, .. } => {
                    self.cancel_remote_sidecar_watch(parent, &key);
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
        let (latest, latest_turn) = conversation
            .iter()
            .rev()
            .find_map(|timed| match &timed.item {
                Item::Message { text, turn } if !text.trim().is_empty() => Some((text.trim().to_owned(), *turn)),
                _ => None,
            })
            .or_else(|| {
                conversation.iter().rev().take_while(|t| !matches!(t.item, Item::Said { .. })).find_map(|timed| {
                    match &timed.item {
                        Item::Proposal { text } if !text.trim().is_empty() => {
                            Some((text.trim().to_owned(), summary.turns))
                        }
                        _ => None,
                    }
                })
            })
            .map_or((None, None), |(text, turn)| (Some(text), Some(turn)));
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
            "latest_turn": latest_turn,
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
                    self.forget_pending_sidecar(&child);
                    let _ = self.stop(&child);
                    let _ = self.archive_with(&child, true, || self.settle_sidecar_children(&child));
                }
                BoundSidecar::Remote { host, child, .. } => {
                    self.cancel_remote_sidecar_watch(parent, key);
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
                self.forget_pending_sidecar(&child);
                let _ = self.stop(&child);
                let _ = self.archive_with(&child, true, || self.settle_sidecar_children(&child));
            }
            BoundSidecar::Remote { host, child, .. } if keep_remote != Some((&host, &child)) => {
                self.cancel_remote_sidecar_watch(parent, key);
                self.archive_remote_sidecar(host, child);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
