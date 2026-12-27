//! Session-bound `@provider` sidecars: invoking, reusing, resetting, packing curated context,
//! syncing Main session follow-ups & diff deltas, injecting inline `@provider` outputs (or consult
//! hints) into the main session, and serving MCP `consult`, `list_sidecars`, `read_sidecar`, and
//! `read_main` tools.

mod context;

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
    AGENT_AUTO, AgentOffer, Branching, BrowseSort, Call, ConsultSidecar, Event, HandedFile, HostId, Item, OptionKind,
    Project, ProjectId, ProviderHandle, Quote, SessionId, SessionSidecar, SessionState, SidecarAccess,
    SidecarContextMode, SidecarMirror, match_option_choice, provider_handles, resolve_provider_handle,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::super::{Sessions, recap};
use crate::{
    agent::Ask,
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
            ParentHistory { parent_turns, opening, conversation },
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
                let of = self.again(&child_id, said, 0, None, false)?;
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
                (remote_parent, req.access, child_id, Some(of), full, None)
            } else {
                let access = req.access;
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
            let existing = self.bound_sidecar(&parent, &offer.id, &agent_name)?;
            let (child, of, asked_for_sidecar, pending_sync) = if let Some((child_id, existing_access)) = existing {
                if existing_access != req.access {
                    self.apply_sidecar_access_in_place(&child_id, req.access)?;
                }
                let sync = self.prepare_sidecar_followup(&child_id, Some(req.context_mode))?;
                let said = Item::Said {
                    delivery: None,
                    text: prompt.clone(),
                    about: Vec::new(),
                    from: None,
                    files: kept.clone(),
                };
                let of = self.again(&child_id, said, 0, None, false)?;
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
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
        let mut heard = self.shared.listen();
        let mut final_summary = self.store().summary(&child_id)?;
        loop {
            if let Some(ref summary) = final_summary
                && summary.turns >= target_turns
                && !matches!(summary.state, SessionState::Running)
            {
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
                    if matches!(res, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        break;
                    }
                }
            }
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
mod tests;
