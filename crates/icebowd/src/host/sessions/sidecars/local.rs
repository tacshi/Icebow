//! Session-bound `@provider` sidecars: invoking, reusing, resetting, packing curated context,
//! syncing Main session follow-ups & diff deltas, injecting inline `@provider` outputs (or consult
//! hints) into the main session, and serving MCP `consult`, `list_sidecars`, `read_sidecar`, and
//! `read_main` tools.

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
    AGENT_AUTO, AgentOffer, AgentTeamAccess, Branching, BrowseSort, Call, Choice, ChoiceKind, ConsultSidecar, Event,
    HandedFile, HostId, Item, MissedMirror, OptionKind, Project, ProjectId, ProviderHandle, Quote, Request,
    RequestDetail, Saying, SessionId, SessionSidecar, SessionState, SidecarAccess, SidecarContextMode, SidecarMirror,
    match_option_choice, provider_handles, resolve_provider_handle,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{
    super::{Sessions, recap},
    MAX_SIDECAR_INJECT_CHARS, truncate_chars,
};
use crate::{
    agent::{self, Ask},
    attached, files,
    host::shared::{Change, Screen, Settings, Shared},
    store::{Kept, Taken},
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
pub(super) const MAX_CONSULT_WAIT_SECS: u64 = 600;
/// Minimum approval window for `Ask`-gated autonomous consults (including `seconds: 0` background
/// consults so the approval card never expires after 1 second).
const CONSULT_APPROVAL_MIN_SECS: u64 = 90;

type ConsultWaitSlot = Arc<std::sync::Mutex<Option<std::result::Result<(SessionId, u64), ()>>>>;

/// Authorization outcome for a `Call::Consult` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConsultAuth {
    /// Human-initiated (direct `@provider` or mid-sentence `@provider` in the person's turn).
    Human,
    /// Agent-initiated on an `Allowed` provider.
    AgentAllowed,
    /// Agent-initiated on an `Ask` provider and approved by the person.
    AgentApproved,
}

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
/// cannot recursively consult another sidecar or propose host plugins.
const SIDECAR_DISABLED_TOOLS: &[&str] = &["consult", "propose_plugin"];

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
    fn telling(&self, child: &SessionId, context: &str, asked: &str) -> Result<Telling> {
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
    /// Returns the mirrored places, what the sidecar is told of all of them, and those there is no
    /// current copy of.
    fn apply_remote_mirrors(
        &self,
        remote_parent: &SessionId,
        existing_child: Option<&SessionId>,
        mirrors: &[SidecarMirror],
    ) -> (Vec<Kept>, Vec<String>, Vec<MissedMirror>) {
        if mirrors.is_empty() {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let home = self.shared.home();
        let mut existing_mirrors = existing_child.map(|id| self.sidecar_mirrors(id)).unwrap_or_default();

        let mut kept = Vec::new();
        let mut notes = Vec::new();
        let mut missed = Vec::new();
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
                        shown: None,
                        files: 0,
                    });
                }
                Err(why) => {
                    crate::host_log!(
                        "could not unpack sidecar mirror for {} ({}): {why:#}",
                        mirror.name,
                        remote_parent.0
                    );
                    let one = MissedMirror { name: label.to_owned(), why: "its copy could not be unpacked".to_owned() };
                    notes.push(files::bundle::told_missed(&one));
                    missed.push(one);
                }
            }
        }
        (kept, notes, missed)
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
                    shown: None,
                    files: 0,
                });
            }
        }
        matched
    }

    /// The session `req` asks beside, and its sidecar when that is still at an earlier question: what
    /// is asked then is said to it as to any session at work, which hears it in its turn or once the
    /// turn ends. Whoever waits for the reply is not given one, as it would hear the earlier answer.
    fn answering_sidecar(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        agent_id: &str,
        agent_name: &str,
    ) -> Result<Option<(SessionId, SessionId)>> {
        let Some(parent) = req.session.as_ref().filter(|_| !req.reset && req.wait_seconds.is_none()) else {
            return Ok(None);
        };
        let Some((child, _)) = self.bound_sidecar(parent, agent_id, agent_name)? else { return Ok(None) };
        let state = self.store().summary(&child)?.map(|summary| summary.state);
        let answering = matches!(state, Some(SessionState::Running | SessionState::Waiting));
        Ok(answering.then(|| (parent.clone(), child)))
    }

    pub(in crate::host::sessions) fn clear_user_consult_grants(&self, parent: &SessionId) {
        self.user_consult_grants.lock().unwrap_or_else(|e| e.into_inner()).remove(parent);
    }

    pub(super) fn grant_user_consult(&self, parent: &SessionId, keys: &[&str]) {
        let mut guard = self.user_consult_grants.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(parent.clone()).or_default();
        for key in keys {
            let norm = key.trim().trim_start_matches('@').to_ascii_lowercase();
            if !norm.is_empty() {
                entry.insert(norm);
            }
        }
    }

    fn take_user_consult_grant(&self, parent: &SessionId, keys: &[&str]) -> bool {
        let mut guard = self.user_consult_grants.lock().unwrap_or_else(|e| e.into_inner());
        let Some(set) = guard.get_mut(parent) else { return false };
        let matched = keys.iter().any(|k| {
            let norm = k.trim().trim_start_matches('@').to_ascii_lowercase();
            !norm.is_empty() && set.contains(&norm)
        });
        if matched {
            for k in keys {
                let norm = k.trim().trim_start_matches('@').to_ascii_lowercase();
                set.remove(&norm);
            }
            if set.is_empty() {
                guard.remove(parent);
            }
        }
        matched
    }

    pub(super) fn allowed_consult_alternatives(&self, skip_id: &str) -> String {
        let enabled = self.setup.enabled_agents();
        let pairs = Self::enabled_provider_handles(&enabled);
        let mut allowed = Vec::new();
        let mut asking = Vec::new();
        for (offer, handle) in pairs {
            if offer.id == skip_id
                || offer.signed_in == Some(false)
                || offer.quota.as_ref().is_some_and(icebow_proto::AgentQuota::is_spent)
                || offer.team_access == AgentTeamAccess::ManualOnly
            {
                continue;
            }
            if offer.team_access == AgentTeamAccess::Ask {
                asking.push(format!("@{} ({}, asks first)", handle.handle, offer.name));
            } else {
                allowed.push(format!("@{} ({})", handle.handle, offer.name));
            }
        }
        allowed.extend(asking);
        if allowed.is_empty() {
            "No other allowed provider is enabled on this computer.".to_owned()
        } else {
            format!("Allowed alternatives: {}.", allowed.join(", "))
        }
    }

    /// Resolves `(id, display_name, team_access)` for a provider query when checking autonomous
    /// `consult` access — also checking uninstalled known agents and raw synced IDs so cross-host
    /// consults enforce synced team restrictions even when the provider is only installed on a peer.
    fn resolve_consult_team_access(&self, query: &str, remote: bool) -> Result<(String, String, AgentTeamAccess)> {
        if !remote {
            let (offer, _) = self.resolve_enabled_provider(query)?;
            return Ok((offer.id, offer.name, offer.team_access));
        }
        let settings = self.setup.settings();
        let handles = provider_handles(settings.agents.iter().map(|a| (a.id.as_str(), a.name.as_str())));
        if let Some(matched) = resolve_provider_handle(query, &handles)
            && let Some(offer) = settings.agents.iter().find(|a| a.id == matched.agent_id)
        {
            return Ok((offer.id.clone(), offer.name.clone(), offer.team_access));
        }
        let trimmed = query.trim().trim_start_matches('@');
        let access = self.setup.team_access_of(trimmed);
        Ok((trimmed.to_owned(), trimmed.to_owned(), access))
    }

    /// Checks whether an autonomous `consult` may proceed immediately (`Ok(true)`), needs
    /// interactive approval (`Ok(false)`), or must be refused (`Err`).
    fn check_consult_access(
        &self,
        provider_id: &str,
        provider_name: &str,
        access: AgentTeamAccess,
        approved_by_person: bool,
    ) -> Result<bool> {
        match access {
            AgentTeamAccess::Allowed => Ok(true),
            AgentTeamAccess::ManualOnly => bail!(
                "{provider_name} is set to manual-only and cannot be consulted by agents. {}",
                self.allowed_consult_alternatives(provider_id)
            ),
            AgentTeamAccess::Ask if approved_by_person => Ok(true),
            AgentTeamAccess::Ask => Ok(false),
        }
    }

    /// Enforces per-provider [`AgentTeamAccess`] for autonomous `consult` calls (`agent_peer` or
    /// `req.from_agent`), refusing `ManualOnly` immediately and pausing for the person's approval on
    /// `Ask`. Human `@provider` consults (including mid-sentence `@provider` mentions from the
    /// person's current turn) bypass this gate completely.
    pub(super) async fn ensure_consult_allowed(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        agent_peer: bool,
        target_computer: Option<&str>,
    ) -> Result<ConsultAuth> {
        if !agent_peer && !req.from_agent {
            return Ok(ConsultAuth::Human);
        }
        let (provider_id, provider_name, access) =
            self.resolve_consult_team_access(&req.agent, target_computer.is_some())?;
        if let Some(ref parent) = req.session
            && self.take_user_consult_grant(parent, &[&provider_id, &provider_name, &req.agent])
        {
            return Ok(ConsultAuth::Human);
        }
        let remote_preapproved = req.approved_by_person && req.remote_parent.is_some();
        if self.check_consult_access(&provider_id, &provider_name, access, remote_preapproved)? {
            return Ok(if remote_preapproved { ConsultAuth::AgentApproved } else { ConsultAuth::AgentAllowed });
        }
        let Some(ref parent) = req.session else {
            bail!("{provider_name} asks for your approval in Teams and cannot be consulted unattended.");
        };
        self.approve_agent_consult(parent, &provider_name, target_computer, &req.text, req.wait_seconds).await?;
        Ok(ConsultAuth::AgentApproved)
    }

    async fn approve_agent_consult(
        self: &Arc<Self>,
        parent: &SessionId,
        provider_name: &str,
        target_computer: Option<&str>,
        text: &str,
        wait_seconds: Option<u64>,
    ) -> Result<()> {
        static CONSULT_APPROVALS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let req_id = format!("consult-{}", CONSULT_APPROVALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let title = match target_computer {
            Some(computer) => format!("Consult {provider_name} on {computer}?"),
            None => format!("Consult {provider_name}?"),
        };
        let preview: String = text.trim().chars().take(600).collect();
        let request = Request {
            id: req_id.clone(),
            title,
            what: (!preview.is_empty()).then_some(preview),
            choices: vec![
                Choice { id: "allow".into(), name: "Allow".into(), kind: ChoiceKind::AllowOnce },
                Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
            ],
            plan: None,
            questions: Vec::new(),
            details: vec![RequestDetail {
                label: "Reason".into(),
                text: format!("{provider_name} asks for your approval in Teams"),
            }],
            errand: None,
            url: None,
        };
        struct OnDrop<F: FnOnce()>(Option<F>);
        impl<F: FnOnce()> Drop for OnDrop<F> {
            fn drop(&mut self) {
                if let Some(f) = self.0.take() {
                    f();
                }
            }
        }
        let expire_id = req_id.clone();
        let pending = OnDrop(Some(|| {
            let _ = self.expire_approval(parent, &expire_id);
        }));
        let mut answered = self.raise(parent, request)?;
        let timeout_secs = wait_seconds.unwrap_or(0).clamp(CONSULT_APPROVAL_MIN_SECS, MAX_CONSULT_WAIT_SECS);
        let choice = match tokio::time::timeout(Duration::from_secs(timeout_secs), &mut answered).await {
            Ok(Ok(choice)) => choice,
            Ok(Err(_)) => bail!("Approval to consult {provider_name} was cancelled."),
            Err(_) => {
                if self.expire_approval(parent, &req_id)? {
                    bail!("Approval to consult {provider_name} expired after {timeout_secs}s.");
                }
                answered.await.context("Approval to consult was cancelled.")?
            }
        };
        drop(pending);
        if choice != "allow" {
            bail!("The person declined consulting {provider_name}.");
        }
        Ok(())
    }

    /// Invokes a `@provider` sidecar bound to `(parent, agent_id)`, creating a draft parent when
    /// invoked from a blank New Session composer.
    pub(in crate::host) fn consult_sidecar(self: &Arc<Self>, req: &ConsultSidecar, screen: Screen) -> Result<Value> {
        self.consult_sidecar_inner(req, screen, None)
    }

    fn consult_sidecar_inner(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        screen: Screen,
        wait_slot: Option<&ConsultWaitSlot>,
    ) -> Result<Value> {
        let (offer, handle) = self.resolve_enabled_provider(&req.agent)?;
        if req.from_agent
            && !self.check_consult_access(&offer.id, &offer.name, offer.team_access, req.approved_by_person)?
        {
            bail!("{} asks for your approval in Teams and cannot be consulted unattended.", offer.name);
        }
        let choice = self.setup.pin(Some(&offer.id))?;
        let Some((agent_name, _)) = self.setup.taking_by(&choice) else {
            bail!("Provider `{}` is not available on this computer.", offer.name);
        };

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
        let invoked = |parent: &SessionId, child: &SessionId, access: SidecarAccess, turn: Option<u64>| {
            let mut body = json!({
                "parent": parent.0,
                "child": child.0,
                "agent": offer.id,
                "handle": handle.handle,
                "name": agent_name,
                "model": resolved_model_name,
                "effort": resolved_effort_name,
                "access": access.as_str(),
            });
            if let Some(turn) = turn {
                body["turn"] = json!(turn);
            }
            json!({ "sidecar_invoked": body })
        };
        if let Some((parent, child)) = self.answering_sidecar(req, &offer.id, &agent_name)? {
            self.apply_sidecar_access_in_place(&child, req.access)?;
            self.apply_sidecar_options(&child, &agent_name, req.model.as_deref(), req.effort.as_deref())?;
            let said = Saying {
                text: req.text.clone(),
                session: Some(child.clone()),
                files: req.files.clone(),
                host_files: req.host_files.clone(),
                ..Saying::default()
            };
            self.send(&said, screen)?;
            if resolved_model_name.is_some() || resolved_effort_name.is_some() {
                self.update_sidecar_options(&child, resolved_model_name.clone(), resolved_effort_name.clone());
            }
            return Ok(invoked(&parent, &child, req.access, None));
        }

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

        let mut missed = req.remote_missed.clone();
        let (parent, effective_access, child, of, telling) = if let Some(remote_parent) = req.remote_parent.clone() {
            let existing = req.remote_child.as_ref().and_then(|id| {
                let summary = self.store().summary(id).ok().flatten()?;
                (!summary.archived && !summary.settled && summary.agent == agent_name).then(|| {
                    let current_access = summary.role.as_ref().map_or(req.access, |r| r.access);
                    (id.clone(), current_access)
                })
            });
            if req.remote_child.is_some() && existing.is_none() {
                return Ok(json!({ "stale_remote_child": true }));
            }
            let remote_ctx = req.remote_context.as_deref().map(str::trim).filter(|s| !s.is_empty());
            if let Some((child_id, existing_access)) = existing {
                if existing_access != req.access {
                    self.apply_sidecar_access_in_place(&child_id, req.access)?;
                }
                let (places, mirror_notes, unpacked) =
                    self.apply_remote_mirrors(&remote_parent, Some(&child_id), &req.remote_mirrors);
                missed.extend(unpacked);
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
                let of = self.again(&child_id, said, 0, None, false)?;
                let mut prefix_parts = Vec::new();
                if !mirror_notes.is_empty() {
                    prefix_parts.push(mirror_notes.join("\n"));
                }
                if let Some(ctx) = remote_ctx {
                    prefix_parts.push(ctx.to_owned());
                }
                let telling = self.telling(&child_id, &prefix_parts.join("\n\n"), &prompt)?;
                (remote_parent, req.access, child_id, Some(of), telling)
            } else {
                let access = req.access;
                let (mut places, mirror_notes, unpacked) =
                    self.apply_remote_mirrors(&remote_parent, None, &req.remote_mirrors);
                missed.extend(unpacked);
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
                let telling = self.telling(&child_id, &prefix, &prompt)?;
                (remote_parent, access, child_id, None, telling)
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
            let existing = self.bound_sidecar(&parent, &offer.id, &agent_name)?;
            let (child, of, telling) = if let Some((child_id, existing_access)) = existing {
                if existing_access != req.access {
                    self.apply_sidecar_access_in_place(&child_id, req.access)?;
                }
                let telling = self.tell_followup(&child_id, Some(req.context_mode), &prompt)?;
                let said = Item::Said {
                    delivery: None,
                    text: prompt.clone(),
                    about: Vec::new(),
                    from: None,
                    files: kept.clone(),
                };
                let of = self.again(&child_id, said, 0, None, false)?;
                (child_id, Some(of), telling)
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

                let telling = self.telling(&child_id, &context, &prompt)?;
                (child_id, None, telling)
            };
            (parent, req.access, child, of, telling)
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
        if agent::is_command(&prompt) {
            for one in &missed {
                self.moment(&child, &files::bundle::shown_missed(one));
            }
        }
        let (turn_of, ask) = self.turn_ask(&child, &telling.asked, files, of, None, None).map_err(fail_back)?;
        let armed_local_report = req.remote_parent.is_none();
        let mut caller_cancelled = false;
        if armed_local_report {
            if req.report {
                let wait_in_flight = match wait_slot {
                    Some(slot) => {
                        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                        if matches!(*guard, Some(Err(()))) {
                            caller_cancelled = true;
                            false
                        } else {
                            let _ = self.arm_local_sidecar_return(&parent, &offer.id, &child, turn_of, true);
                            *guard = Some(Ok((child.clone(), turn_of)));
                            true
                        }
                    }
                    None => req.wait_seconds.is_some(),
                };
                if wait_slot.is_none() || caller_cancelled {
                    let _ = self.arm_local_sidecar_return(&parent, &offer.id, &child, turn_of, wait_in_flight);
                }
            } else {
                self.disarm_local_sidecar_return(&parent, &offer.id, &child, turn_of);
            }
        }
        if let Err(why) = self.hand(&child, turn_of, ask, None) {
            if armed_local_report && req.report {
                if let Some(slot) = wait_slot {
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(()));
                }
                self.disarm_local_sidecar_return(&parent, &offer.id, &child, turn_of);
            }
            return Err(fail_back(why));
        }
        self.commit_telling(&telling);
        if caller_cancelled {
            self.finish_consult_wait(&child, turn_of, false);
        }

        Ok(invoked(&parent, &child, effective_access, Some(turn_of)))
    }

    /// Invokes a provider sidecar and awaits its turn completion up to `wait_secs` (backing MCP
    /// `consult`), while streaming live updates into Right Stage.
    pub(super) async fn consult_sidecar_wait(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        screen: Screen,
        wait_secs: u64,
    ) -> Result<Value> {
        struct WaitDrop<F: FnOnce()>(Option<F>);
        impl<F: FnOnce()> Drop for WaitDrop<F> {
            fn drop(&mut self) {
                if let Some(f) = self.0.take() {
                    f();
                }
            }
        }
        let waiting_local = req.report && req.remote_parent.is_none();
        let wait_slot: Option<ConsultWaitSlot> = waiting_local.then(|| Arc::new(std::sync::Mutex::new(None)));
        let mut wait_drop = wait_slot.as_ref().map(|slot| {
            let slot_drop = Arc::clone(slot);
            let sessions_drop = Arc::clone(self);
            WaitDrop(Some(move || {
                let prev = slot_drop.lock().unwrap_or_else(|e| e.into_inner()).replace(Err(()));
                if let Some(Ok((child, turn))) = prev {
                    sessions_drop.finish_consult_wait(&child, turn, false);
                }
            }))
        });

        let mut heard = self.shared.listen();
        let sessions_bg = Arc::clone(self);
        let req_owned = req.clone();
        let slot_bg = wait_slot.clone();
        let mut invoked = tokio::task::spawn_blocking(move || {
            sessions_bg.consult_sidecar_inner(&req_owned, screen, slot_bg.as_ref())
        })
        .await??;
        // A forwarded follow-up whose `remote_child` is gone started no thread: hand the signal
        // back so the parent host retries with a full context pack.
        if invoked["stale_remote_child"].as_bool() == Some(true) {
            return Ok(invoked);
        }
        let child_id = invoked["sidecar_invoked"]["child"]
            .as_str()
            .map(|s| SessionId(s.to_owned()))
            .context("consult_sidecar did not return child session id")?;
        let parent_id = invoked["sidecar_invoked"]["parent"].as_str().map(|s| SessionId(s.to_owned()));
        let agent_id = invoked["sidecar_invoked"]["agent"].as_str().unwrap_or(&req.agent).to_owned();
        let handle = invoked["sidecar_invoked"]["handle"]
            .as_str()
            .unwrap_or_else(|| req.agent.trim().trim_start_matches('@'))
            .to_owned();
        let target_turn = invoked["sidecar_invoked"]["turn"]
            .as_u64()
            .unwrap_or_else(|| self.store().summary(&child_id).ok().flatten().map_or(1, |s| s.turns));

        let wait = wait_secs.clamp(0, MAX_CONSULT_WAIT_SECS);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
        let mut interrupted_by_user = false;
        let mut final_summary = self.store().summary(&child_id)?;
        loop {
            if let Some(ref summary) = final_summary {
                let done_or_waiting = match summary.state {
                    SessionState::Done => summary.turns >= target_turn,
                    SessionState::Stopped => !summary.recovering(),
                    SessionState::Waiting => true,
                    SessionState::Running => false,
                };
                if done_or_waiting {
                    break;
                }
            }
            if wait == 0 {
                break;
            }
            if parent_id.as_ref().is_some_and(|p| self.store().has_pending_user_steer(p).unwrap_or(false)) {
                interrupted_by_user = true;
                break;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let fallback = (now + Duration::from_secs(2)).min(deadline);
            tokio::select! {
                () = tokio::time::sleep_until(fallback) => {}
                res = heard.recv() => {
                    match res {
                        Ok(Change::UserSteered { session: of }) if parent_id.as_ref() == Some(&of) => {
                            interrupted_by_user = true;
                            final_summary = self.store().summary(&child_id)?;
                            break;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        _ => {}
                    }
                }
            }
            final_summary = self.store().summary(&child_id)?;
        }

        let summary = final_summary.context("Sidecar session disappeared while consulting.")?;
        let still_pending = Self::sidecar_turn_still_pending(&summary, target_turn);
        let reply = if summary.state == SessionState::Done && summary.turns >= target_turn {
            self.sidecar_turn_reply(&child_id, target_turn, summary.turns)?
                .map(|text| truncate_chars(&text, MAX_SIDECAR_INJECT_CHARS))
                .unwrap_or_default()
        } else {
            String::new()
        };

        if !still_pending {
            if let Some(ref mut guard) = wait_drop {
                if let Some(ref slot) = wait_slot {
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(()));
                }
                if let Some(ref parent) = parent_id {
                    let _ = Self::claim_sidecar_report_turn(&self.shared, parent, &agent_id, target_turn);
                }
                self.forget_pending_sidecar(&child_id);
                guard.0.take();
                self.finish_consult_wait(&child_id, target_turn, true);
            }
        } else if waiting_local {
            invoked["auto_return"] = json!(true);
            if interrupted_by_user {
                invoked["interrupted_by_user"] = json!(true);
                invoked["note"] = json!(format!(
                    "Paused waiting because the person sent a new message; respond to them first. \
                     @{handle} is still running and will bring its reply back automatically."
                ));
            } else {
                invoked["note"] = json!(Self::auto_return_note(&handle, summary.state));
            }
        } else if interrupted_by_user {
            invoked["interrupted_by_user"] = json!(true);
            invoked["note"] = json!(format!(
                "Paused waiting because the person sent a new message; respond to them first. \
                 @{handle} is still running (call read_sidecar to check it later)."
            ));
        }
        drop(wait_drop);

        invoked["child"] = json!(child_id.0);
        invoked["agent"] = invoked["sidecar_invoked"]["agent"].clone();
        invoked["handle"] = invoked["sidecar_invoked"]["handle"].clone();
        invoked["name"] = invoked["sidecar_invoked"]["name"].clone();
        invoked["model"] = invoked["sidecar_invoked"]["model"].clone();
        invoked["effort"] = invoked["sidecar_invoked"]["effort"].clone();
        invoked["access"] = invoked["sidecar_invoked"]["access"].clone();
        invoked["state"] = json!(format!("{:?}", summary.state).to_lowercase());
        invoked["turns"] = json!(summary.turns);
        invoked["recovering"] = json!(summary.recovering());
        invoked["says"] = json!(summary.says);
        invoked["reply"] = json!(reply);
        Ok(invoked)
    }

    /// Returns an existing reusable sidecar for `(parent, agent_id)` along with its current access
    /// boundary, resetting it only if its stored session is missing, archived/settled, or uses
    /// another agent. Access changes are applied in place without discarding conversation history.
    fn bound_sidecar(
        self: &Arc<Self>,
        parent: &SessionId,
        agent_id: &str,
        agent_name: &str,
    ) -> Result<Option<(SessionId, SidecarAccess)>> {
        let Some(child) = Self::sidecar_child(&self.shared, parent, agent_id)? else { return Ok(None) };
        let existing = self.store().summary(&child)?.and_then(|summary| {
            (!summary.archived && !summary.settled && summary.agent == agent_name)
                .then(|| summary.role.as_ref().map_or(SidecarAccess::ReadOnly, |meta| meta.access))
        });
        if let Some(current_access) = existing {
            return Ok(Some((child, current_access)));
        }
        self.reset_local_sidecar(parent, agent_id)?;
        Ok(None)
    }

    fn reset_local_sidecar(self: &Arc<Self>, parent: &SessionId, agent_id: &str) -> Result<()> {
        if let Some(child) = Self::unbind_local_sidecar_child(&self.shared, parent, agent_id)? {
            self.forget_pending_sidecar(&child);
            let _ = self.stop(&child);
            let _ = self.archive_with(&child, true, || self.settle_sidecar_children(&child));
        }
        Ok(())
    }

    fn apply_sidecar_access_in_place(&self, session: &SessionId, access: SidecarAccess) -> Result<()> {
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
                     last_diff_hash, remote_host, remote_child_id, remote_computer, report_turn
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', '', '', 0)
                 ON CONFLICT (parent_session_id, role) DO UPDATE SET
                     child_session_id = excluded.child_session_id,
                     parent_seen_seq = excluded.parent_seen_seq,
                     context_mode = excluded.context_mode,
                     last_diff_hash = excluded.last_diff_hash,
                     remote_host = '',
                     remote_child_id = '',
                     remote_computer = '',
                     report_turn = 0",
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
