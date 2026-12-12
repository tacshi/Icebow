//! Session-bound `@role` sidecars: invoking, reusing, resetting, packing curated context,
//! injecting inline `@role` outputs into the main session, and serving MCP read tools.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use alton_proto::{
    AGENT_AUTO, AgentOffer, Branching, Choice, ChoiceKind, Event, HandedFile, InvokeRole, Item, OptionKind, Project,
    ProjectId, Request, RequestDetail, RoleAccess, RoleAgentChoice, RoleConfigAction, RoleConfigProposal,
    RoleContextMode, RoleHookEvent, RoleHookMode, RoleOptionChoice, RoleSpec, SessionId, SessionRole, SessionState,
    built_in_role_templates, match_option_choice, valid_role_handle,
};
use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{Sessions, recap};
use crate::{
    agent::Ask,
    attached, files,
    host::shared::{Change, Screen, Shared},
    store::Taken,
};

/// Maximum bytes of unified `git diff` packed inline into a role prompt before falling back to
/// changed-file paths (so the reviewer can inspect large diffs directly with read-only tools).
const MAX_INLINE_DIFF_BYTES: usize = 16_384;
/// Maximum characters kept from a single role message when injected inline into Main.
const MAX_ROLE_INJECT_CHARS: usize = 16_000;
/// Mutating Alton MCP tools always hidden from read-only role sidecars.
pub(super) const READ_ONLY_DISABLED_TOOLS: &[&str] = &[
    "start_session",
    "message_session",
    "run_on_computer",
    "remote_job",
    "request_github_approval",
    "link_github_item",
    "watch_pull_request",
];
/// Alton MCP tools always hidden from every `@role` sidecar (including `Workspace` roles)
/// so a sidecar cannot alter its own or sibling roles' prompts or permissions.
pub(super) const ROLE_SIDECAR_DISABLED_TOOLS: &[&str] = &["configure_role", "propose_plugin"];

static ROLE_CONFIG_APPROVALS: AtomicU64 = AtomicU64::new(1);
const DEFAULT_ROLE_APPROVAL_WAIT: u64 = 50;
const MAX_ROLE_APPROVAL_WAIT: u64 = 600;

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let kept: String = text.chars().take(max_chars).collect();
    if kept.len() < text.len() {
        format!("{}\n[… truncated; inspect files or use read_role_result for more]", kept.trim_end())
    } else {
        kept
    }
}

fn build_diff_pack(folders: &[PathBuf]) -> String {
    let mut sections = Vec::new();
    for folder in folders {
        if !files::is_repository(folder) {
            continue;
        }
        let name = folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| folder.display().to_string());
        let mut block = format!("Repository: {name} ({})", folder.display());
        if let Some(status) = files::git_output(folder, &["status", "--short"]) {
            block.push_str("\nGit status:\n");
            block.push_str(&status);
        } else {
            block.push_str("\nGit status: clean working tree.");
        }
        if let Some(stat) = files::git_output(folder, &["diff", "HEAD", "--stat"])
            .or_else(|| files::git_output(folder, &["diff", "--stat"]))
        {
            block.push_str("\nDiff stat:\n");
            block.push_str(&stat);
        }
        let mut room = MAX_INLINE_DIFF_BYTES;
        if let Some(diff) =
            files::git_output(folder, &["diff", "HEAD"]).or_else(|| files::git_output(folder, &["diff"]))
        {
            if diff.len() <= room {
                room -= diff.len();
                block.push_str("\nUnified diff:\n```diff\n");
                block.push_str(&diff);
                block.push_str("\n```");
            } else {
                room = 0;
                let preview = truncate_chars(&diff, MAX_INLINE_DIFF_BYTES);
                block.push_str("\nUnified diff (truncated — inspect remaining files directly):\n```diff\n");
                block.push_str(&preview);
                block.push_str("\n```");
            }
        }
        block.push_str(&untracked_pack(folder, room));
        sections.push(block);
    }
    sections.join("\n\n")
}

/// New files git does not track yet: `git diff HEAD` leaves them out, and they are often what most
/// needs a review. Each text file that fits in `room` bytes is shown whole; the rest are named.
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
    parts.join("\n\n")
}

/// Optional non-default role templates (currently empty now that `@debugger` is built-in).
fn optional_role_templates() -> Vec<(String, RoleSpec)> {
    Vec::new()
}

impl Sessions {
    /// Builds the system-prompt appendix for a bound `@role` sidecar session.
    pub(super) fn role_system_prompt(&self, role: &SessionRole) -> (String, Vec<String>) {
        let spec = self.setup.role(&role.handle).ok().flatten().map(|(_, s)| s);
        let mut extra = String::new();
        let mut disabled = Vec::new();
        if let Some(spec) = spec {
            if !spec.system_prompt.trim().is_empty() {
                extra.push_str("\n\nRole instructions (@");
                extra.push_str(&role.handle);
                extra.push_str(" — ");
                extra.push_str(&role.label);
                extra.push_str("):\n");
                extra.push_str(spec.system_prompt.trim());
            }
            disabled.extend(spec.disabled_tools);
        }
        for tool in ROLE_SIDECAR_DISABLED_TOOLS {
            if !disabled.iter().any(|existing| existing == tool) {
                disabled.push((*tool).to_owned());
            }
        }
        if role.access == RoleAccess::ReadOnly {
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

    fn begin_draft_parent(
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
            "Ready — brainstorming in the right pane",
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

    fn build_role_context_pack(&self, parent: &SessionId, mode: RoleContextMode, folders: &[PathBuf]) -> String {
        match mode {
            RoleContextMode::RepoOnly => {
                if folders.is_empty() {
                    String::new()
                } else {
                    let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
                    format!("Workspace folders:\n{}", listed.join("\n"))
                }
            }
            RoleContextMode::DiffAndGoal => {
                let (opening, conversation) = {
                    let store = self.store();
                    let opening = store.opening(parent).map(|(t, _)| t).unwrap_or_default();
                    let conv = store.conversation(parent).unwrap_or_default();
                    (opening, conv)
                };
                let mut sections = Vec::new();
                let goal = build_goal_summary(&opening, &conversation);
                if !goal.is_empty() {
                    sections.push(goal);
                }
                let diff = build_diff_pack(folders);
                if !diff.is_empty() {
                    sections.push(diff);
                }
                sections.join("\n\n")
            }
            RoleContextMode::RecentSummary => {
                let (opening, conversation) = {
                    let store = self.store();
                    let (text, files) = store.opening(parent).unwrap_or_default();
                    (recap::Opening { text, files }, store.conversation(parent).unwrap_or_default())
                };
                recap::told(self.shared.home(), Some(opening), conversation, None)
                    .map(|before| before.text)
                    .unwrap_or_default()
            }
        }
    }

    /// Invokes a configured `@role` sidecar bound to `req.session` (or creates a draft parent
    /// session first when `req.session` is `None`, e.g. blank New Session `@brainstormer`).
    pub(in crate::host) fn invoke_role(self: &Arc<Self>, req: &InvokeRole, screen: Screen) -> Result<Value> {
        let handle = req.role.trim().to_ascii_lowercase();
        let Some((handle, spec)) = self.setup.role(&handle)? else {
            bail!("No role called `@{handle}` is configured on this computer.");
        };
        let explicit_agent = req.agent.as_deref().map(str::trim).filter(|a| !a.is_empty());
        let preferred_agent = spec.agent.as_deref().map(str::trim).filter(|a| !a.is_empty());
        let (choice, agent_name, using_pinned) = if let Some(explicit) = explicit_agent {
            let choice = self.setup.pin(Some(explicit))?;
            let Some((agent_name, _)) = self.setup.taking_by(&choice) else {
                bail!("The agent requested for `@{handle}` is not available on this computer.");
            };
            (choice, agent_name, false)
        } else if let Some(preferred) = preferred_agent
            && let Ok(choice) = self.setup.pin(Some(preferred))
            && let Some((agent_name, _)) = self.setup.taking_by(&choice)
        {
            (choice, agent_name, true)
        } else {
            let Some(auto_id) = self.auto_pick_role_agent(req) else {
                bail!("No installed agent is available for `@{handle}` on this computer.");
            };
            let choice = self.setup.pin(Some(&auto_id))?;
            let Some((agent_name, _)) = self.setup.taking_by(&choice) else {
                bail!("No installed agent is available for `@{handle}` on this computer.");
            };
            (choice, agent_name, false)
        };

        let user_text = req.text.trim();
        let prompt = if !user_text.is_empty() {
            user_text.to_owned()
        } else if !spec.default_ask.trim().is_empty() {
            spec.default_ask.trim().to_owned()
        } else {
            format!("Help with this session as @{handle}.")
        };

        let parent = match &req.session {
            Some(parent) => {
                if self.store().summary(parent)?.is_none() {
                    bail!("That session is no longer on this host.");
                }
                parent.clone()
            }
            None => {
                let mut projects = req.projects.clone();
                for folder in &req.folders {
                    projects.push(self.project_at(folder)?);
                }
                let main_choice = self.setup.pin(req.main_agent.as_deref())?;
                let main_choice = if main_choice.is_empty() { AGENT_AUTO.to_owned() } else { main_choice };
                self.begin_draft_parent(&prompt, &projects, &main_choice, req.branching.clone())?
            }
        };

        let files = attached::taken(self.shared.home(), &req.files, screen == Screen::Own)?;
        let kept: Vec<HandedFile> =
            files.iter().filter_map(|file| attached::listed_file(self.shared.home(), file)).collect();
        let folders = self.folders(&parent)?;

        let existing = self.bound_role(&parent, &handle, &agent_name)?;
        let (child, of, asked_for_role) = if let Some(child_id) = existing {
            let said = Item::Said { delivery: None, text: prompt.clone(), about: Vec::new(), from: None, files: kept };
            let of = self.again(&child_id, said, 0, None)?;
            let mut full = prompt.clone();
            if spec.context_mode == RoleContextMode::DiffAndGoal {
                let diff = build_diff_pack(&folders);
                if !diff.is_empty() {
                    full = format!("{full}\n\nUpdated workspace state:\n{diff}");
                }
            }
            (child_id, Some(of), full)
        } else {
            let places = self.store().places(&parent)?;
            let role_meta = SessionRole {
                agent_id: choice.clone(),
                handle: handle.clone(),
                label: spec.label.clone(),
                parent: parent.clone(),
                access: spec.access,
                model: None,
            };
            let started = self.store().begin_role(
                &prompt,
                "Starting",
                &places,
                Taken { agent: &agent_name, choice: &choice, hops: 0 },
                &role_meta,
            )?;
            let Event::Session { session: child_summary, .. } = &started else {
                bail!("a new role sidecar is a session")
            };
            let child_id = child_summary.id.clone();
            bind_role_child(&self.shared, &parent, &handle, &child_id)?;
            let role_title = format!("{} (@{})", spec.label, handle);
            let named = self.store().name(&child_id, &role_title)?;
            self.tell(Change::Shell(named.unwrap_or(started)));

            let card = Item::Role {
                handle: handle.clone(),
                label: spec.label.clone(),
                agent: agent_name.clone(),
                child: child_id.clone(),
                asked: prompt.clone(),
            };
            if let Some((timed, event)) = self.store().append_any(&parent, &card)? {
                self.tell(Change::Item { session: parent.clone(), timed });
                self.tell(Change::Shell(event));
            }

            let context = self.build_role_context_pack(&parent, spec.context_mode, &folders);
            let full =
                if context.is_empty() { prompt.clone() } else { format!("{context}\n\nUser request:\n{prompt}") };
            (child_id, None, full)
        };

        let fail_back = |why: anyhow::Error| -> anyhow::Error {
            let _ = self.asking.end(&child, SessionState::Stopped, &why.to_string());
            why
        };
        if using_pinned {
            self.apply_role_options(&child, &agent_name, &spec).map_err(fail_back)?;
        }
        let (turn_of, ask) = self.turn_ask(&child, &asked_for_role, files, of, None).map_err(fail_back)?;
        self.hand(&child, turn_of, ask, None).map_err(fail_back)?;

        Ok(json!({
            "role_invoked": {
                "parent": parent.0,
                "child": child.0,
                "role": handle,
                "agent": agent_name,
            }
        }))
    }

    /// Synchronizes a bound role sidecar's model and effort options with its pinned `RoleSpec`.
    fn apply_role_options(&self, child: &SessionId, agent_name: &str, spec: &RoleSpec) -> Result<()> {
        let options = self.setup.options_of(agent_name);
        if options.is_empty() {
            return Ok(());
        }
        let current_prefs = self.store().preferred(child)?;
        let mut revert_live = Vec::new();
        for (option, wanted) in [
            (options.iter().find(|o| o.kind() == Some(OptionKind::Model)), spec.model.as_deref()),
            (options.iter().find(|o| o.kind() == Some(OptionKind::Effort)), spec.effort.as_deref()),
        ] {
            let Some(opt) = option else { continue };
            let prev = current_prefs.iter().find(|c| c.id == opt.id).map(|c| c.value.as_str());
            match wanted.and_then(|w| match_option_choice(opt, w)) {
                Some(choice) if prev != Some(choice.value.as_str()) => {
                    self.prefer(child, &opt.id, &choice.value)?;
                }
                None if wanted.is_none() && prev.is_some() => {
                    self.prefer(child, &opt.id, "")?;
                    if opt.chosen.is_empty() && !opt.current.is_empty() {
                        revert_live.push((opt.id.clone(), opt.current.clone()));
                    }
                }
                _ => {}
            }
        }
        if !revert_live.is_empty()
            && let Some(live) = self.live().get(child).filter(|live| !live.name.is_empty())
        {
            let _ = live.asks.send(Ask::Choose(revert_live));
        }
        Ok(())
    }

    /// Auto-picks an installed, enabled agent for a role with no pinned provider, preferring a
    /// different signed-in agent than the main session for a cross-provider second opinion.
    fn auto_pick_role_agent(&self, req: &InvokeRole) -> Option<String> {
        let settings = self.setup.settings();
        let main_agent = req
            .session
            .as_ref()
            .and_then(|parent| self.store().summary(parent).ok().flatten())
            .map(|s| s.agent)
            .filter(|a| !a.is_empty())
            .or_else(|| req.main_agent.clone().filter(|a| !a.is_empty()))
            .or(settings.taking)
            .unwrap_or_default();
        let mut candidates: Vec<_> = settings.agents.into_iter().filter(|a| a.found && !a.disabled).collect();
        candidates.sort_by_key(|a| {
            let signed_out = usize::from(a.signed_in == Some(false));
            let same_as_main = usize::from(
                !main_agent.is_empty()
                    && (a.name.eq_ignore_ascii_case(&main_agent) || a.id.eq_ignore_ascii_case(&main_agent)),
            );
            let spent = usize::from(a.quota.as_ref().is_some_and(|q| q.is_spent()));
            let used_pct =
                a.quota.as_ref().and_then(|q| q.binding_window().map(|w| 100 - w.remaining_pct)).unwrap_or(50);
            (signed_out, same_as_main, spent, used_pct)
        });
        candidates.into_iter().next().map(|a| a.id)
    }

    /// The sidecar bound for `(parent, handle)` that can take this ask: one whose session is gone,
    /// or that runs another agent than the role now names, is let go (stopped, archived, unbound)
    /// so a fresh one starts in its place.
    fn bound_role(self: &Arc<Self>, parent: &SessionId, handle: &str, agent: &str) -> Result<Option<SessionId>> {
        let Some(child) = role_child(&self.shared, parent, handle)? else { return Ok(None) };
        let fits = self.store().summary(&child)?.is_some_and(|summary| summary.agent == agent);
        if fits {
            return Ok(Some(child));
        }
        self.reset_role(parent, handle)?;
        Ok(None)
    }

    /// Unbinds and archives the active sidecar for `(parent, handle)` so the next invocation starts
    /// with fresh eyes.
    pub(in crate::host) fn reset_role(self: &Arc<Self>, parent: &SessionId, handle: &str) -> Result<()> {
        let handle = handle.trim().to_ascii_lowercase();
        let prev = unbind_role_child(&self.shared, parent, &handle)?;
        if let Some(old_child) = prev {
            let _ = self.stop(&old_child);
            let _ = self.archive(&old_child, true);
        }
        Ok(())
    }

    /// Settles every bound `@role` child session of `parent` when `parent` settles.
    pub(super) fn settle_role_children(self: &Arc<Self>, parent: &SessionId) {
        let children = role_children(&self.shared, parent).unwrap_or_default();
        for (_, child) in children {
            let _ = self.stop(&child);
            if let Ok(Some(event)) = self.store().settled(&child) {
                self.tell(Change::Shell(event));
            }
        }
    }

    /// Resolves inline `@role` handles referenced in a message sent to Main, returning formatted
    /// blocks containing each role sidecar's latest output.
    pub(super) fn role_context_for_main(&self, parent: &SessionId, handles: &[String]) -> Result<Vec<String>> {
        let mut seen = Vec::new();
        let mut blocks = Vec::new();
        for raw in handles {
            let handle = raw.trim().to_ascii_lowercase();
            if handle.is_empty() || seen.contains(&handle) {
                continue;
            }
            seen.push(handle.clone());
            let Some(child) = role_child(&self.shared, parent, &handle)? else {
                continue;
            };
            let Some(summary) = self.store().summary(&child)? else {
                continue;
            };
            let conversation = self.store().conversation(&child)?;
            let latest = conversation.iter().rev().find_map(|timed| match &timed.item {
                Item::Message { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
                _ => None,
            });
            let who =
                if summary.agent.is_empty() { format!("@{handle}") } else { format!("@{handle} ({})", summary.agent) };
            match latest {
                Some(answer) => {
                    blocks.push(format!(
                        "Output from right-side role {who} (session {}):\n{}",
                        child.0,
                        truncate_chars(&answer, MAX_ROLE_INJECT_CHARS)
                    ));
                }
                None => {
                    blocks.push(format!(
                        "Right-side role {who} (session {}) has no finished answer yet (status: {}).",
                        child.0, summary.says
                    ));
                }
            }
        }
        Ok(blocks)
    }

    /// Lists bound roles and their current state for `parent` (backing MCP `list_roles`).
    pub(in crate::host) fn list_roles(&self, parent: &SessionId) -> Result<Value> {
        let listed = role_children(&self.shared, parent)?;
        let mut items = Vec::new();
        for (handle, child) in listed {
            let Some(summary) = self.store().summary(&child)? else {
                continue;
            };
            let latest_preview = self
                .store()
                .conversation(&child)
                .ok()
                .and_then(|conv| {
                    conv.into_iter().rev().find_map(|t| match t.item {
                        Item::Message { text, .. } if !text.trim().is_empty() => Some(truncate_chars(text.trim(), 240)),
                        _ => None,
                    })
                })
                .unwrap_or_default();
            items.push(json!({
                "handle": handle,
                "label": summary.role.as_ref().map(|r| r.label.as_str()).unwrap_or(&handle),
                "child": child.0,
                "agent": summary.agent,
                "state": format!("{:?}", summary.state).to_lowercase(),
                "says": summary.says,
                "updated_ms": summary.updated_ms,
                "preview": latest_preview,
            }));
        }
        Ok(json!({ "roles": items }))
    }

    /// Reads the latest answer (and optional conversation tail) from a bound `@role` sidecar
    /// (backing MCP `read_role_result`).
    pub(in crate::host) fn read_role_result(
        &self,
        parent: &SessionId,
        handle: &str,
        include_history: bool,
    ) -> Result<Value> {
        let handle = handle.trim().to_ascii_lowercase();
        let Some(child) = role_child(&self.shared, parent, &handle)? else {
            return Ok(json!({
                "found": false,
                "role": handle,
                "message": format!("@{handle} has not been invoked in this session yet."),
            }));
        };
        let Some(summary) = self.store().summary(&child)? else {
            return Ok(json!({
                "found": false,
                "role": handle,
                "message": format!("@{handle} sidecar session {} is no longer available.", child.0),
            }));
        };
        let conversation = self.store().conversation(&child)?;
        let latest = conversation.iter().rev().find_map(|timed| match &timed.item {
            Item::Message { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
            _ => None,
        });
        let mut result = json!({
            "found": true,
            "role": handle,
            "label": summary.role.as_ref().map(|r| r.label.as_str()).unwrap_or(&handle),
            "child": child.0,
            "agent": summary.agent,
            "state": format!("{:?}", summary.state).to_lowercase(),
            "says": summary.says,
            "turns": summary.turns,
            "latest": latest.as_deref().map(|t| truncate_chars(t, MAX_ROLE_INJECT_CHARS)).unwrap_or_default(),
        });
        if include_history {
            let mut entries = Vec::new();
            if let Ok((opening, _)) = self.store().opening(&child)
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
                        entries.push(json!({ "by": "role", "text": truncate_chars(text.trim(), 4_000) }));
                    }
                    _ => {}
                }
            }
            result["history"] = Value::Array(entries);
        }
        Ok(result)
    }

    /// Lists all configured `@role` definitions on this host along with installed/enabled agents
    /// (backing MCP `list_role_configs`).
    pub(in crate::host) fn list_role_configs(&self, include_templates: bool) -> Result<Value> {
        let settings = self.setup.settings();
        let agents: Vec<Value> = settings
            .agents
            .iter()
            .filter(|a| a.found && !a.disabled)
            .map(|a| {
                let mut entry = json!({ "id": a.id, "name": a.name });
                if let Some(opt) =
                    a.options.iter().find(|o| o.kind() == Some(OptionKind::Model) && !o.choices.is_empty())
                {
                    entry["models"] =
                        Value::Array(opt.choices.iter().map(|c| json!({ "value": c.value, "name": c.name })).collect());
                }
                if let Some(opt) =
                    a.options.iter().find(|o| o.kind() == Some(OptionKind::Effort) && !o.choices.is_empty())
                {
                    entry["efforts"] =
                        Value::Array(opt.choices.iter().map(|c| json!({ "value": c.value, "name": c.name })).collect());
                }
                entry
            })
            .collect();
        let existing: Vec<String> = settings.roles.iter().map(|r| r.handle.clone()).collect();
        let mut out = json!({
            "agents": agents,
            "roles": settings.roles,
        });
        if include_templates {
            let templates: Vec<Value> = built_in_role_templates()
                .into_iter()
                .chain(optional_role_templates())
                .filter(|(h, _)| !existing.contains(h))
                .map(|(handle, spec)| json!({ "handle": handle, "spec": spec }))
                .collect();
            out["templates"] = Value::Array(templates);
        }
        Ok(out)
    }

    /// Proposes creating, updating, or deleting a `@role` in `<ALTON_HOME>/roles.json`, gated by
    /// a one-tap confirmation card with expandable prompt details (backing MCP `configure_role`).
    pub(in crate::host) async fn configure_role(
        self: &Arc<Self>,
        session: &SessionId,
        proposal: RoleConfigProposal,
        wait: u64,
    ) -> Result<String> {
        if self.store().summary(session)?.is_some_and(|s| s.role.is_some()) {
            bail!("Role sidecar sessions cannot configure roles.");
        }
        let handle = proposal.handle.trim().trim_start_matches('@').to_ascii_lowercase();
        if !valid_role_handle(&handle) {
            bail!(
                "Invalid role handle `{handle}`: use 1–32 lowercase letters, digits, '-' or '_', starting with a \
                 letter (not w12, all, here, main, auto, or custom)."
            );
        }

        let current = self.setup.role(&handle)?.map(|(_, spec)| spec);
        let all_agents = self.setup.settings().agents;

        let (request, next_spec, verb_done) = match proposal.action {
            RoleConfigAction::Delete => {
                let Some(cur) = current else {
                    return Ok(format!("Role `@{handle}` does not exist. Nothing to delete."));
                };
                let request = delete_role_request(&handle, &cur, &all_agents, &proposal.summary);
                (request, None, format!("Deleted role `@{handle}`."))
            }
            RoleConfigAction::Save => {
                let next = apply_role_proposal(&handle, current.as_ref(), &proposal, &all_agents)?;
                if current.as_ref() == Some(&next) {
                    return Ok(format!("Role `@{handle}` already matches that configuration. No changes needed."));
                }
                let is_new = current.is_none();
                let request = save_role_request(&handle, current.as_ref(), &next, &all_agents, &proposal.summary);
                let verb =
                    if is_new { format!("Created role `@{handle}`.") } else { format!("Updated role `@{handle}`.") };
                (request, Some(next), verb)
            }
        };

        struct OnDrop<F: FnOnce()>(Option<F>);
        impl<F: FnOnce()> Drop for OnDrop<F> {
            fn drop(&mut self) {
                if let Some(f) = self.0.take() {
                    f();
                }
            }
        }
        let request_id = request.id.clone();
        let sessions_ref = self.clone();
        let session_ref = session.clone();
        let req_for_drop = request_id.clone();
        let _pending = OnDrop(Some(move || {
            let _ = sessions_ref.expire_approval(&session_ref, &req_for_drop);
        }));
        let mut answered = self.raise(session, request)?;
        let secs = if wait == 0 { DEFAULT_ROLE_APPROVAL_WAIT } else { wait.min(MAX_ROLE_APPROVAL_WAIT) };
        let choice = match tokio::time::timeout(Duration::from_secs(secs), &mut answered).await {
            Ok(Ok(choice)) => choice,
            Ok(Err(_)) => return Ok("The role configuration request was cancelled. Nothing was changed.".to_owned()),
            Err(_) => {
                if self.expire_approval(session, &request_id)? {
                    return Ok(format!("Approval expired after {secs}s. Role `@{handle}` was not changed."));
                }
                match answered.try_recv() {
                    Ok(choice) => choice,
                    Err(_) => return Ok("The role configuration request was no longer pending.".to_owned()),
                }
            }
        };
        if choice != "allow" {
            return Ok(format!("Declined by the person. Role `@{handle}` was not changed."));
        }
        self.setup.save_role(&handle, next_spec)?;
        Ok(verb_done)
    }
}

fn capitalize_handle(handle: &str) -> String {
    let mut chars = handle.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn agent_display(agent: Option<&str>, all_agents: &[AgentOffer]) -> String {
    match agent.map(str::trim).filter(|a| !a.is_empty()) {
        None => "Auto".to_owned(),
        Some(id) => all_agents
            .iter()
            .find(|offer| offer.id == id || offer.name.eq_ignore_ascii_case(id))
            .map(|offer| offer.name.clone())
            .unwrap_or_else(|| id.to_owned()),
    }
}

fn access_label(access: RoleAccess) -> &'static str {
    match access {
        RoleAccess::ReadOnly => "Read-only",
        RoleAccess::Workspace => "Workspace",
    }
}

fn context_label(mode: RoleContextMode) -> &'static str {
    match mode {
        RoleContextMode::DiffAndGoal => "Diff & goal",
        RoleContextMode::RepoOnly => "Repo only",
        RoleContextMode::RecentSummary => "Recent chat",
    }
}

fn hook_event_label(event: RoleHookEvent) -> &'static str {
    match event {
        RoleHookEvent::AfterTurnWithChanges => "After changes",
        RoleHookEvent::OnPlanProposal => "On a plan",
        RoleHookEvent::OnCiFail => "On CI fail",
    }
}

fn hook_mode_label(mode: RoleHookMode, min_lines: u32) -> String {
    match mode {
        RoleHookMode::Off => "Off".to_owned(),
        RoleHookMode::Offer if min_lines > 0 => format!("Offer ({min_lines}+ lines)"),
        RoleHookMode::Offer => "Offer".to_owned(),
        RoleHookMode::Auto if min_lines > 0 => format!("Run ({min_lines}+ lines)"),
        RoleHookMode::Auto => "Run".to_owned(),
    }
}

fn agent_offer_for<'a>(agent: Option<&str>, all_agents: &'a [AgentOffer]) -> Option<&'a AgentOffer> {
    let id = agent.map(str::trim).filter(|a| !a.is_empty())?;
    all_agents.iter().find(|offer| offer.id == id || offer.name.eq_ignore_ascii_case(id))
}

fn option_display(
    agent: Option<&str>,
    value: Option<&str>,
    kind: alton_proto::OptionKind,
    all_agents: &[AgentOffer],
) -> String {
    let Some(raw) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return "Default".to_owned();
    };
    let Some(offer) = agent_offer_for(agent, all_agents) else {
        return raw.to_owned();
    };
    kind.display_name(&offer.options, Some(raw))
}

fn apply_role_proposal(
    handle: &str,
    current: Option<&RoleSpec>,
    proposal: &RoleConfigProposal,
    all_agents: &[AgentOffer],
) -> Result<RoleSpec> {
    let mut next = match current {
        Some(cur) => cur.clone(),
        None => RoleSpec {
            label: capitalize_handle(handle),
            access: RoleAccess::ReadOnly,
            context_mode: RoleContextMode::DiffAndGoal,
            ..RoleSpec::default()
        },
    };
    if let Some(label) = &proposal.label {
        let trimmed = label.trim();
        next.label = if trimmed.is_empty() { capitalize_handle(handle) } else { trimmed.to_owned() };
    }
    let prev_agent = next.agent.clone();
    if let Some(choice) = &proposal.agent {
        match choice {
            RoleAgentChoice::Auto => next.agent = None,
            RoleAgentChoice::Agent(id) => {
                let raw = id.trim();
                let matched = all_agents.iter().find(|offer| {
                    (offer.id == raw || offer.name.eq_ignore_ascii_case(raw)) && offer.found && !offer.disabled
                });
                match matched {
                    Some(offer) => next.agent = Some(offer.id.clone()),
                    None => {
                        let available: Vec<&str> =
                            all_agents.iter().filter(|a| a.found && !a.disabled).map(|a| a.id.as_str()).collect();
                        bail!(
                            "Agent `{raw}` is not installed or enabled on this computer. Available: {}",
                            if available.is_empty() { "none".to_owned() } else { available.join(", ") }
                        );
                    }
                }
            }
        }
        if next.agent != prev_agent {
            next.model = None;
            next.effort = None;
        }
    }
    if let Some(model_choice) = &proposal.model {
        match model_choice {
            RoleOptionChoice::Default => next.model = None,
            RoleOptionChoice::Value(raw) => {
                let raw = raw.trim();
                let Some(agent_id) = next.agent.as_deref() else {
                    bail!("Cannot set `model` while provider is Auto; pin a provider first.");
                };
                if let Some(offer) = agent_offer_for(Some(agent_id), all_agents)
                    && let Some(opt) =
                        offer.options.iter().find(|o| o.kind() == Some(OptionKind::Model) && !o.choices.is_empty())
                {
                    let matched = match_option_choice(opt, raw).ok_or_else(|| {
                        let valid: Vec<&str> = opt.choices.iter().map(|c| c.value.as_str()).collect();
                        anyhow::anyhow!("Unknown model `{raw}` for {}. Available: {}", offer.name, valid.join(", "))
                    })?;
                    next.model = Some(matched.value.clone());
                } else {
                    next.model = (!raw.is_empty()).then(|| raw.to_owned());
                }
            }
        }
    }
    if let Some(effort_choice) = &proposal.effort {
        match effort_choice {
            RoleOptionChoice::Default => next.effort = None,
            RoleOptionChoice::Value(raw) => {
                let raw = raw.trim();
                let Some(agent_id) = next.agent.as_deref() else {
                    bail!("Cannot set `effort` while provider is Auto; pin a provider first.");
                };
                if let Some(offer) = agent_offer_for(Some(agent_id), all_agents) {
                    if let Some(opt) =
                        offer.options.iter().find(|o| o.kind() == Some(OptionKind::Effort) && !o.choices.is_empty())
                    {
                        let matched = match_option_choice(opt, raw).ok_or_else(|| {
                            let valid: Vec<&str> = opt.choices.iter().map(|c| c.value.as_str()).collect();
                            anyhow::anyhow!(
                                "Unknown effort `{raw}` for {}. Available: {}",
                                offer.name,
                                valid.join(", ")
                            )
                        })?;
                        next.effort = Some(matched.value.clone());
                    } else if !offer.options.is_empty() {
                        bail!("{} does not advertise a reasoning/effort option.", offer.name);
                    } else {
                        next.effort = (!raw.is_empty()).then(|| raw.to_owned());
                    }
                } else {
                    next.effort = (!raw.is_empty()).then(|| raw.to_owned());
                }
            }
        }
    }
    if next.agent.is_none() {
        next.model = None;
        next.effort = None;
    }
    if let Some(access) = proposal.access {
        next.access = access;
    }
    if let Some(mode) = proposal.context_mode {
        next.context_mode = mode;
    }
    if let Some(prompt) = &proposal.system_prompt {
        next.system_prompt = prompt.trim().to_owned();
    }
    if let Some(ask) = &proposal.default_ask {
        next.default_ask = ask.trim().to_owned();
    }
    if let Some(hooks) = &proposal.hooks {
        for hook in hooks {
            next.set_hook(hook.event, hook.mode);
            if hook.mode != RoleHookMode::Off {
                next.set_hook_min_changed_lines(hook.event, hook.min_changed_lines);
            }
        }
    }
    Ok(next)
}

fn save_role_request(
    handle: &str,
    current: Option<&RoleSpec>,
    next: &RoleSpec,
    all_agents: &[AgentOffer],
    summary: &str,
) -> Request {
    let id = format!("role-cfg-{}", ROLE_CONFIG_APPROVALS.fetch_add(1, Ordering::Relaxed));
    let mut lines = Vec::new();
    if !summary.trim().is_empty() {
        lines.push(summary.trim().to_owned());
    }
    let mut details = Vec::new();

    match current {
        None => {
            let mut meta = vec![
                format!("Label: {}", next.label),
                format!("Provider: {}", agent_display(next.agent.as_deref(), all_agents)),
            ];
            if next.model.is_some() {
                meta.push(format!(
                    "Model: {}",
                    option_display(next.agent.as_deref(), next.model.as_deref(), OptionKind::Model, all_agents)
                ));
            }
            if next.effort.is_some() {
                meta.push(format!(
                    "Effort: {}",
                    option_display(next.agent.as_deref(), next.effort.as_deref(), OptionKind::Effort, all_agents)
                ));
            }
            meta.push(format!("Access: {}", access_label(next.access)));
            meta.push(format!("Context: {}", context_label(next.context_mode)));
            lines.push(meta.join(" · "));
            let active_hooks: Vec<String> =
                [RoleHookEvent::AfterTurnWithChanges, RoleHookEvent::OnPlanProposal, RoleHookEvent::OnCiFail]
                    .into_iter()
                    .filter_map(|event| {
                        let mode = next.hook_mode(event);
                        (mode != RoleHookMode::Off).then(|| {
                            format!(
                                "{}: {}",
                                hook_event_label(event),
                                hook_mode_label(mode, next.hook_min_changed_lines(event))
                            )
                        })
                    })
                    .collect();
            if !active_hooks.is_empty() {
                lines.push(format!("Hooks: {}", active_hooks.join(" · ")));
            }
            if !next.default_ask.is_empty() {
                lines.push(format!("Default prompt: {}", next.default_ask));
            }
            if next.access == RoleAccess::Workspace {
                lines.push("\u{26a0} Workspace access allows editing files and running commands.".to_owned());
            }
            if next.hooks.iter().any(|h| h.mode == RoleHookMode::Auto) {
                lines.push("\u{26a0} Auto hook enabled: runs this role automatically without asking.".to_owned());
            }
            if !next.system_prompt.is_empty() {
                details.push(RequestDetail { label: "System prompt".into(), text: next.system_prompt.clone() });
            }
            Request {
                id,
                title: format!("Create @{handle} role?"),
                what: Some(lines.join("\n")),
                choices: vec![
                    Choice { id: "allow".into(), name: format!("Create @{handle}"), kind: ChoiceKind::AllowOnce },
                    Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
                ],
                plan: None,
                questions: Vec::new(),
                details,
                errand: None,
            }
        }
        Some(cur) => {
            if cur.label != next.label {
                lines.push(format!("Label: {} \u{2192} {}", cur.label, next.label));
            }
            if cur.agent != next.agent {
                lines.push(format!(
                    "Provider: {} \u{2192} {}",
                    agent_display(cur.agent.as_deref(), all_agents),
                    agent_display(next.agent.as_deref(), all_agents),
                ));
            }
            if cur.model != next.model {
                lines.push(format!(
                    "Model: {} \u{2192} {}",
                    option_display(cur.agent.as_deref(), cur.model.as_deref(), OptionKind::Model, all_agents),
                    option_display(next.agent.as_deref(), next.model.as_deref(), OptionKind::Model, all_agents),
                ));
            }
            if cur.effort != next.effort {
                lines.push(format!(
                    "Effort: {} \u{2192} {}",
                    option_display(cur.agent.as_deref(), cur.effort.as_deref(), OptionKind::Effort, all_agents),
                    option_display(next.agent.as_deref(), next.effort.as_deref(), OptionKind::Effort, all_agents),
                ));
            }
            if cur.access != next.access {
                lines.push(format!("Access: {} \u{2192} {}", access_label(cur.access), access_label(next.access)));
            }
            if cur.context_mode != next.context_mode {
                lines.push(format!(
                    "Context: {} \u{2192} {}",
                    context_label(cur.context_mode),
                    context_label(next.context_mode),
                ));
            }
            for event in [RoleHookEvent::AfterTurnWithChanges, RoleHookEvent::OnPlanProposal, RoleHookEvent::OnCiFail] {
                let before_mode = cur.hook_mode(event);
                let after_mode = next.hook_mode(event);
                let before_lines = cur.hook_min_changed_lines(event);
                let after_lines = next.hook_min_changed_lines(event);
                if before_mode != after_mode || (after_mode != RoleHookMode::Off && before_lines != after_lines) {
                    lines.push(format!(
                        "{}: {} \u{2192} {}",
                        hook_event_label(event),
                        hook_mode_label(before_mode, before_lines),
                        hook_mode_label(after_mode, after_lines),
                    ));
                }
            }
            if cur.default_ask != next.default_ask {
                let after = if next.default_ask.is_empty() { "(cleared)" } else { next.default_ask.as_str() };
                lines.push(format!("Default prompt: {after}"));
            }
            if cur.system_prompt != next.system_prompt {
                lines.push("System prompt: updated (expand below to review).".to_owned());
                details.push(RequestDetail {
                    label: "Proposed system prompt".into(),
                    text: if next.system_prompt.is_empty() {
                        "(cleared)".to_owned()
                    } else {
                        next.system_prompt.clone()
                    },
                });
                if !cur.system_prompt.is_empty() {
                    details
                        .push(RequestDetail { label: "Current system prompt".into(), text: cur.system_prompt.clone() });
                }
            }
            if next.access == RoleAccess::Workspace && cur.access != RoleAccess::Workspace {
                lines.push("\u{26a0} Workspace access allows editing files and running commands.".to_owned());
            }
            let newly_auto =
                next.hooks.iter().any(|h| h.mode == RoleHookMode::Auto && cur.hook_mode(h.event) != RoleHookMode::Auto);
            if newly_auto {
                lines.push("\u{26a0} Auto hook enabled: runs this role automatically without asking.".to_owned());
            }
            Request {
                id,
                title: format!("Update @{handle} role?"),
                what: Some(lines.join("\n")),
                choices: vec![
                    Choice { id: "allow".into(), name: format!("Save @{handle}"), kind: ChoiceKind::AllowOnce },
                    Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
                ],
                plan: None,
                questions: Vec::new(),
                details,
                errand: None,
            }
        }
    }
}

fn delete_role_request(handle: &str, cur: &RoleSpec, all_agents: &[AgentOffer], summary: &str) -> Request {
    let id = format!("role-cfg-{}", ROLE_CONFIG_APPROVALS.fetch_add(1, Ordering::Relaxed));
    let mut lines = Vec::new();
    if !summary.trim().is_empty() {
        lines.push(summary.trim().to_owned());
    }
    lines.push(format!(
        "{} · {} · {}",
        cur.label,
        agent_display(cur.agent.as_deref(), all_agents),
        access_label(cur.access),
    ));
    lines.push(format!("Removes @{handle} from roles.json."));
    let mut details = Vec::new();
    if !cur.system_prompt.is_empty() {
        details.push(RequestDetail { label: "Current system prompt".into(), text: cur.system_prompt.clone() });
    }
    Request {
        id,
        title: format!("Delete @{handle} role?"),
        what: Some(lines.join("\n")),
        choices: vec![
            Choice { id: "allow".into(), name: format!("Delete @{handle}"), kind: ChoiceKind::AllowOnce },
            Choice { id: "reject".into(), name: "Cancel".into(), kind: ChoiceKind::RejectOnce },
        ],
        plan: None,
        questions: Vec::new(),
        details,
        errand: None,
    }
}

fn session_row(session: &SessionId) -> Result<i64> {
    session.0.strip_prefix('w').and_then(|n| n.parse().ok()).with_context(|| format!("no session {}", session.0))
}

fn bind_role_child(shared: &Shared, parent: &SessionId, role: &str, child: &SessionId) -> Result<()> {
    let (p, c) = (session_row(parent)?, session_row(child)?);
    shared.store().write(|tx| {
        tx.execute(
            "INSERT INTO session_roles (parent_session_id, role, child_session_id) VALUES (?1, ?2, ?3)
             ON CONFLICT (parent_session_id, role) DO UPDATE SET child_session_id = excluded.child_session_id",
            params![p, role, c],
        )?;
        Ok(())
    })
}

fn role_child(shared: &Shared, parent: &SessionId, role: &str) -> Result<Option<SessionId>> {
    let p = session_row(parent)?;
    shared.store().read(|db| {
        let id: Option<i64> = db
            .query_row(
                "SELECT child_session_id FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![p, role],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.map(|id| SessionId(format!("w{id}"))))
    })
}

fn role_children(shared: &Shared, parent: &SessionId) -> Result<Vec<(String, SessionId)>> {
    let p = session_row(parent)?;
    shared.store().read(|db| {
        let mut bound =
            db.prepare("SELECT role, child_session_id FROM session_roles WHERE parent_session_id = ?1 ORDER BY role")?;
        let rows =
            bound.query_map([p], |r| Ok((r.get::<_, String>(0)?, SessionId(format!("w{}", r.get::<_, i64>(1)?)))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

fn unbind_role_child(shared: &Shared, parent: &SessionId, role: &str) -> Result<Option<SessionId>> {
    let parent_row = session_row(parent)?;
    shared.store().write(|tx| {
        let was: Option<i64> = tx
            .query_row(
                "SELECT child_session_id FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![parent_row, role],
                |r| r.get(0),
            )
            .optional()?;
        if was.is_some() {
            tx.execute(
                "DELETE FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![parent_row, role],
            )?;
        }
        Ok(was.map(|id| SessionId(format!("w{id}"))))
    })
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use alton_proto::{
        AgentOffer, AgentOption, OptionChoice, RoleAccess, RoleAgentChoice, RoleConfigAction, RoleConfigProposal,
        RoleContextMode, RoleHook, RoleHookEvent, RoleHookMode, RoleOptionChoice, RoleSpec, SessionId,
    };

    use super::{
        ROLE_SIDECAR_DISABLED_TOOLS, Shared, apply_role_proposal, bind_role_child, build_diff_pack,
        delete_role_request, role_child, role_children, save_role_request, unbind_role_child,
    };

    fn fake_agents() -> Vec<AgentOffer> {
        let model_opt = |choices: &[(&str, &str)]| AgentOption {
            id: "model".into(),
            name: "Model".into(),
            category: "model".into(),
            choices: choices
                .iter()
                .map(|(value, name)| OptionChoice {
                    value: (*value).into(),
                    name: (*name).into(),
                    about: String::new(),
                })
                .collect(),
            current: choices.first().map(|(v, _)| (*v).into()).unwrap_or_default(),
            ..AgentOption::default()
        };
        let effort_opt = |choices: &[(&str, &str)]| AgentOption {
            id: "reasoning_effort".into(),
            name: "Reasoning".into(),
            category: "thought_level".into(),
            choices: choices
                .iter()
                .map(|(value, name)| OptionChoice {
                    value: (*value).into(),
                    name: (*name).into(),
                    about: String::new(),
                })
                .collect(),
            current: choices.first().map(|(v, _)| (*v).into()).unwrap_or_default(),
            ..AgentOption::default()
        };
        vec![
            AgentOffer {
                id: "claude-acp".into(),
                name: "Claude Code".into(),
                found: true,
                options: vec![model_opt(&[("sonnet", "Sonnet 4.6"), ("opus", "Opus 4.6")])],
                ..AgentOffer::default()
            },
            AgentOffer {
                id: "codex-acp".into(),
                name: "Codex".into(),
                found: true,
                options: vec![
                    model_opt(&[("gpt-5.4", "gpt-5.4"), ("o3", "o3")]),
                    effort_opt(&[("medium", "Medium"), ("high", "High"), ("xhigh", "Extra high")]),
                ],
                ..AgentOffer::default()
            },
            AgentOffer {
                id: "disabled-acp".into(),
                name: "Disabled".into(),
                found: true,
                disabled: true,
                ..AgentOffer::default()
            },
        ]
    }

    #[test]
    fn role_proposal_creates_with_safe_defaults_and_validates_agents() {
        let agents = fake_agents();
        let proposal = RoleConfigProposal {
            action: RoleConfigAction::Save,
            handle: "security".into(),
            label: None,
            agent: Some(RoleAgentChoice::Agent("Codex".into())),
            model: None,
            effort: None,
            access: None,
            context_mode: None,
            system_prompt: Some("Audit auth and SQL.".into()),
            default_ask: Some("Audit this diff.".into()),
            hooks: Some(vec![RoleHook {
                event: RoleHookEvent::AfterTurnWithChanges,
                mode: RoleHookMode::Offer,
                min_changed_lines: 20,
            }]),
            summary: "Adds a security auditor.".into(),
        };
        let spec = apply_role_proposal("security", None, &proposal, &agents).unwrap();
        assert_eq!(spec.label, "Security");
        assert_eq!(spec.agent.as_deref(), Some("codex-acp"));
        assert_eq!(spec.access, RoleAccess::ReadOnly);
        assert_eq!(spec.context_mode, RoleContextMode::DiffAndGoal);
        assert_eq!(spec.hook_mode(RoleHookEvent::AfterTurnWithChanges), RoleHookMode::Offer);
        assert_eq!(spec.hook_min_changed_lines(RoleHookEvent::AfterTurnWithChanges), 20);

        let card = save_role_request("security", None, &spec, &agents, &proposal.summary);
        assert_eq!(card.title, "Create @security role?");
        assert_eq!(card.details.len(), 1);
        assert_eq!(card.details[0].label, "System prompt");
        assert_eq!(card.details[0].text, "Audit auth and SQL.");
        assert!(!card.what.as_deref().unwrap_or_default().contains('\u{26a0}'));

        let bad_agent = RoleConfigProposal { agent: Some(RoleAgentChoice::Agent("disabled-acp".into())), ..proposal };
        assert!(apply_role_proposal("security", None, &bad_agent, &agents).is_err());
    }

    #[test]
    fn role_proposal_partial_update_preserves_untouched_fields_and_warns_on_escalation() {
        let agents = fake_agents();
        let existing = RoleSpec {
            label: "Reviewer".into(),
            agent: None,
            model: None,
            effort: None,
            access: RoleAccess::ReadOnly,
            context_mode: RoleContextMode::DiffAndGoal,
            system_prompt: "Old reviewer prompt.".into(),
            default_ask: "Review changes.".into(),
            disabled_tools: vec!["draw".into()],
            hooks: Vec::new(),
        };
        let patch = RoleConfigProposal {
            action: RoleConfigAction::Save,
            handle: "reviewer".into(),
            label: None,
            agent: Some(RoleAgentChoice::Agent("codex-acp".into())),
            model: None,
            effort: None,
            access: Some(RoleAccess::Workspace),
            context_mode: None,
            system_prompt: Some("New reviewer prompt.".into()),
            default_ask: None,
            hooks: Some(vec![RoleHook {
                event: RoleHookEvent::AfterTurnWithChanges,
                mode: RoleHookMode::Auto,
                min_changed_lines: 50,
            }]),
            summary: "Switch reviewer to Codex.".into(),
        };
        let next = apply_role_proposal("reviewer", Some(&existing), &patch, &agents).unwrap();
        assert_eq!(next.label, "Reviewer");
        assert_eq!(next.default_ask, "Review changes.");
        assert_eq!(next.disabled_tools, vec!["draw"]);
        assert_eq!(next.agent.as_deref(), Some("codex-acp"));
        assert_eq!(next.access, RoleAccess::Workspace);

        let card = save_role_request("reviewer", Some(&existing), &next, &agents, &patch.summary);
        assert_eq!(card.title, "Update @reviewer role?");
        let what = card.what.as_deref().unwrap_or_default();
        assert!(what.contains("Provider: Auto \u{2192} Codex"), "{what}");
        assert!(what.contains("Access: Read-only \u{2192} Workspace"), "{what}");
        assert!(what.contains("After changes: Off \u{2192} Run (50+ lines)"), "{what}");
        assert!(what.contains("\u{26a0} Workspace access"), "{what}");
        assert!(what.contains("\u{26a0} Auto hook enabled"), "{what}");
        assert_eq!(card.details.len(), 2);
        assert_eq!(card.details[0].label, "Proposed system prompt");
        assert_eq!(card.details[0].text, "New reviewer prompt.");
        assert_eq!(card.details[1].label, "Current system prompt");
        assert_eq!(card.details[1].text, "Old reviewer prompt.");

        let del = delete_role_request("reviewer", &existing, &agents, "");
        assert_eq!(del.title, "Delete @reviewer role?");
        assert_eq!(del.details.len(), 1);
        assert_eq!(del.details[0].label, "Current system prompt");
        assert!(ROLE_SIDECAR_DISABLED_TOOLS.contains(&"configure_role"));
    }

    #[test]
    fn role_proposal_sets_validates_and_resets_model_and_effort() {
        let agents = fake_agents();
        let create = RoleConfigProposal {
            action: RoleConfigAction::Save,
            handle: "brainstormer".into(),
            label: None,
            agent: Some(RoleAgentChoice::Agent("Codex".into())),
            model: Some(RoleOptionChoice::Value("gpt-5.4".into())),
            effort: Some(RoleOptionChoice::Value("High".into())),
            access: None,
            context_mode: None,
            system_prompt: None,
            default_ask: None,
            hooks: None,
            summary: "Pin Codex with high effort.".into(),
        };
        let created = apply_role_proposal("brainstormer", None, &create, &agents).unwrap();
        assert_eq!(created.agent.as_deref(), Some("codex-acp"));
        assert_eq!(created.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(created.effort.as_deref(), Some("high"));

        let create_card = save_role_request("brainstormer", None, &created, &agents, &create.summary);
        let create_what = create_card.what.as_deref().unwrap_or_default();
        assert!(create_what.contains("Model: gpt-5.4"), "{create_what}");
        assert!(create_what.contains("Effort: High"), "{create_what}");

        // Updating model & effort shows readable diff lines.
        let update = RoleConfigProposal {
            action: RoleConfigAction::Save,
            handle: "brainstormer".into(),
            label: None,
            agent: None,
            model: Some(RoleOptionChoice::Value("o3".into())),
            effort: Some(RoleOptionChoice::Value("Extra high".into())),
            access: None,
            context_mode: None,
            system_prompt: None,
            default_ask: None,
            hooks: None,
            summary: String::new(),
        };
        let updated = apply_role_proposal("brainstormer", Some(&created), &update, &agents).unwrap();
        assert_eq!(updated.model.as_deref(), Some("o3"));
        assert_eq!(updated.effort.as_deref(), Some("xhigh"));
        let update_card = save_role_request("brainstormer", Some(&created), &updated, &agents, "");
        let update_what = update_card.what.as_deref().unwrap_or_default();
        assert!(update_what.contains("Model: gpt-5.4 \u{2192} o3"), "{update_what}");
        assert!(update_what.contains("Effort: High \u{2192} Extra high"), "{update_what}");

        // Switching provider clears stale model & effort automatically.
        let switch_provider = RoleConfigProposal {
            agent: Some(RoleAgentChoice::Agent("claude-acp".into())),
            model: None,
            effort: None,
            ..update.clone()
        };
        let switched = apply_role_proposal("brainstormer", Some(&updated), &switch_provider, &agents).unwrap();
        assert_eq!(switched.agent.as_deref(), Some("claude-acp"));
        assert_eq!(switched.model, None);
        assert_eq!(switched.effort, None);

        // Provider without effort option rejects effort override.
        let unsupported_effort = RoleConfigProposal {
            agent: None,
            model: None,
            effort: Some(RoleOptionChoice::Value("high".into())),
            ..update.clone()
        };
        assert!(apply_role_proposal("brainstormer", Some(&switched), &unsupported_effort, &agents).is_err());

        // Switching to Auto clears model & effort, and rejects setting either while Auto.
        let to_auto =
            RoleConfigProposal { agent: Some(RoleAgentChoice::Auto), model: None, effort: None, ..update.clone() };
        let auto_spec = apply_role_proposal("brainstormer", Some(&updated), &to_auto, &agents).unwrap();
        assert_eq!(auto_spec.agent, None);
        assert_eq!(auto_spec.model, None);
        assert_eq!(auto_spec.effort, None);

        let model_on_auto = RoleConfigProposal {
            agent: Some(RoleAgentChoice::Auto),
            model: Some(RoleOptionChoice::Value("gpt-5.4".into())),
            effort: None,
            ..update
        };
        assert!(apply_role_proposal("brainstormer", None, &model_on_auto, &agents).is_err());
    }

    #[test]
    fn the_diff_pack_shows_new_files_git_does_not_track_yet() {
        let repo = std::env::temp_dir().join(format!("alton-role-pack-{}", std::process::id()));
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
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn session_roles_binds_lists_replaces_and_unbinds() {
        let home = std::env::temp_dir().join(format!("alton-session-roles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let parent = SessionId("w1".into());
        let first = SessionId("w2".into());
        let second = SessionId("w3".into());
        let reviewer = SessionId("w4".into());

        assert_eq!(role_child(&shared, &parent, "architect").unwrap(), None);
        bind_role_child(&shared, &parent, "reviewer", &reviewer).unwrap();
        bind_role_child(&shared, &parent, "architect", &first).unwrap();
        bind_role_child(&shared, &parent, "architect", &second).unwrap();

        assert_eq!(role_child(&shared, &parent, "architect").unwrap(), Some(second.clone()));
        assert_eq!(
            role_children(&shared, &parent).unwrap(),
            vec![("architect".to_owned(), second.clone()), ("reviewer".to_owned(), reviewer.clone())]
        );
        assert_eq!(unbind_role_child(&shared, &parent, "architect").unwrap(), Some(second));
        assert_eq!(unbind_role_child(&shared, &parent, "architect").unwrap(), None);
        assert_eq!(role_children(&shared, &parent).unwrap(), vec![("reviewer".to_owned(), reviewer)]);

        let _ = std::fs::remove_dir_all(&home);
    }
}
