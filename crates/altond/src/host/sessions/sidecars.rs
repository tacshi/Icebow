//! Session-bound `@provider` sidecars: invoking, reusing, resetting, packing curated context,
//! injecting inline `@provider` outputs (or consult hints) into the main session, and serving
//! MCP `consult`, `list_sidecars`, and `read_sidecar` tools.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use alton_proto::{
    AGENT_AUTO, AgentOffer, Branching, ConsultSidecar, Event, HandedFile, Item, OptionKind, Project, ProjectId,
    ProviderHandle, SessionId, SessionSidecar, SessionState, SidecarAccess, SidecarContextMode, match_option_choice,
    provider_handles, resolve_provider_handle,
};
use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{Sessions, recap};
use crate::{
    attached, files,
    host::shared::{Change, Screen, Shared},
    store::Taken,
};

/// Maximum bytes of unified `git diff` packed inline into a sidecar prompt before falling back to
/// changed-file paths (so the sidecar can inspect large diffs directly with read-only tools).
const MAX_INLINE_DIFF_BYTES: usize = 16_384;
/// Maximum characters kept from a single sidecar reply when injected inline into Main or returned
/// by MCP `consult`/`read_sidecar`.
const MAX_SIDECAR_INJECT_CHARS: usize = 16_000;
const MAX_CONSULT_WAIT_SECS: u64 = 600;
const CONSULT_POLL_MS: u64 = 200;

/// Mutating Alton MCP tools always hidden from read-only sidecars.
pub(super) const READ_ONLY_DISABLED_TOOLS: &[&str] = &[
    "start_session",
    "message_session",
    "run_on_computer",
    "remote_job",
    "message_rex",
    "start_rex",
    "request_github_approval",
    "link_github_item",
    "watch_pull_request",
];
/// Alton MCP tools always hidden from every sidecar (including `Workspace` sidecars) so a sidecar
/// cannot recursively consult another sidecar or propose host plugins.
pub(super) const SIDECAR_DISABLED_TOOLS: &[&str] = &["consult", "propose_plugin"];

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let kept: String = text.chars().take(max_chars).collect();
    if kept.len() < text.len() {
        format!("{}\n[\u{2026} truncated; inspect files or use read_sidecar for more]", kept.trim_end())
    } else {
        kept
    }
}

fn has_dirty_repo(folders: &[PathBuf]) -> Option<bool> {
    let mut saw_repo = false;
    for folder in folders {
        if !files::is_repository(folder) {
            continue;
        }
        saw_repo = true;
        if files::git_output(folder, &["status", "--short"]).is_some_and(|s| !s.trim().is_empty()) {
            return Some(true);
        }
    }
    saw_repo.then_some(false)
}

pub(super) fn resolve_context_mode(mode: SidecarContextMode, folders: &[PathBuf]) -> SidecarContextMode {
    match mode {
        SidecarContextMode::Auto => match has_dirty_repo(folders) {
            Some(true) => SidecarContextMode::DiffAndGoal,
            Some(false) => SidecarContextMode::RepoOnly,
            None => SidecarContextMode::RecentSummary,
        },
        explicit => explicit,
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
                block.push_str("\nUnified diff (truncated \u{2014} inspect remaining files directly):\n```diff\n");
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

fn enabled_provider_handles(agents: &[AgentOffer]) -> Vec<(AgentOffer, ProviderHandle)> {
    let enabled: Vec<AgentOffer> = agents.iter().filter(|a| a.found && !a.disabled).cloned().collect();
    let handles = provider_handles(enabled.iter().map(|a| (a.id.as_str(), a.name.as_str())));
    enabled.into_iter().zip(handles).collect()
}

impl Sessions {
    /// Builds the system-prompt appendix and disabled MCP tools for a bound `@provider` sidecar.
    /// No persona prompt is injected — only the access boundary when running read-only.
    pub(super) fn sidecar_system_prompt(&self, sidecar: &SessionSidecar) -> (String, Vec<String>) {
        let mut extra = String::new();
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

    fn resolve_enabled_provider(&self, query: &str) -> Result<(AgentOffer, ProviderHandle)> {
        let enabled = self.setup.enabled_agents();
        let pairs = enabled_provider_handles(&enabled);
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

    fn build_sidecar_context_pack(&self, parent: &SessionId, mode: SidecarContextMode, folders: &[PathBuf]) -> String {
        match resolve_context_mode(mode, folders) {
            SidecarContextMode::Auto => String::new(),
            SidecarContextMode::RepoOnly => {
                if folders.is_empty() {
                    String::new()
                } else {
                    let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
                    format!("Workspace folders:\n{}", listed.join("\n"))
                }
            }
            SidecarContextMode::DiffAndGoal => {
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
                } else if !folders.is_empty() {
                    let listed: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
                    sections.push(format!("Workspace folders:\n{}", listed.join("\n")));
                }
                sections.join("\n\n")
            }
            SidecarContextMode::RecentSummary => {
                let (opening, conversation) = {
                    let store = self.store();
                    let opening = store.opening(parent).map(|(text, files)| recap::Opening { text, files }).ok();
                    let conv = store.conversation(parent).unwrap_or_default();
                    (opening, conv)
                };
                recap::told(self.shared.home(), opening, conversation, None)
                    .map(|before| before.text)
                    .unwrap_or_default()
            }
        }
    }

    /// Invokes a `@provider` sidecar bound to `(parent, agent_id)`, creating a draft parent when
    /// invoked from a blank New Session composer.
    pub(in crate::host) fn consult_sidecar(self: &Arc<Self>, req: &ConsultSidecar, screen: Screen) -> Result<Value> {
        let (offer, handle) = self.resolve_enabled_provider(&req.agent)?;
        let choice = self.setup.pin(Some(&offer.id))?;
        let Some((agent_name, _)) = self.setup.taking_by(&choice) else {
            bail!("Provider `{}` is not available on this computer.", offer.name);
        };

        let files = attached::taken(self.shared.home(), &req.files, screen == Screen::Own)?;
        let user_text = req.text.trim();
        if user_text.is_empty() && files.is_empty() {
            bail!("Say what you want to ask @{}.", handle.handle);
        }
        let prompt = if !user_text.is_empty() {
            user_text.to_owned()
        } else {
            format!("Inspect the attached files for @{}.", handle.handle)
        };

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
            self.reset_sidecar(&parent, &offer.id)?;
        }

        let kept: Vec<HandedFile> =
            files.iter().filter_map(|file| attached::listed_file(self.shared.home(), file)).collect();
        let folders = self.folders(&parent)?;
        let effective_context = resolve_context_mode(req.context_mode, &folders);

        let resolved_model_name = req.model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(|wanted| {
            offer
                .options
                .iter()
                .find(|o| o.kind() == Some(OptionKind::Model))
                .and_then(|opt| match_option_choice(opt, wanted))
                .map(|c| c.name.clone())
                .unwrap_or_else(|| wanted.to_owned())
        });

        let existing = self.bound_sidecar(&parent, &offer.id, &agent_name, req.access)?;
        let (child, of, asked_for_sidecar) = if let Some(child_id) = existing {
            let said = Item::Said { delivery: None, text: prompt.clone(), about: Vec::new(), from: None, files: kept };
            let of = self.again(&child_id, said, 0, None)?;
            let mut full = prompt.clone();
            if effective_context == SidecarContextMode::DiffAndGoal {
                let diff = build_diff_pack(&folders);
                if !diff.is_empty() {
                    full = format!("{full}\n\nUpdated workspace state:\n{diff}");
                }
            }
            (child_id, Some(of), full)
        } else {
            let places = self.store().places(&parent)?;
            let sidecar_meta = SessionSidecar {
                agent_id: offer.id.clone(),
                handle: handle.handle.clone(),
                label: offer.name.clone(),
                parent: parent.clone(),
                access: req.access,
                model: resolved_model_name.clone(),
            };
            let started = self.store().begin_role(
                &prompt,
                "Starting",
                &places,
                Taken { agent: &agent_name, choice: &choice, hops: 0 },
                &sidecar_meta,
            )?;
            let Event::Session { session: child_summary, .. } = &started else { bail!("a new sidecar is a session") };
            let child_id = child_summary.id.clone();
            bind_sidecar_child(&self.shared, &parent, &offer.id, &child_id)?;
            let title = format!("{} (@{})", offer.name, handle.handle);
            let named = self.store().name(&child_id, &title)?;
            self.tell(Change::Shell(named.unwrap_or(started)));

            let card = Item::Role {
                handle: handle.handle.clone(),
                label: offer.name.clone(),
                agent: agent_name.clone(),
                child: child_id.clone(),
                asked: prompt.clone(),
            };
            if let Some((timed, event)) = self.store().append_any(&parent, &card)? {
                self.tell(Change::Item { session: parent.clone(), timed });
                self.tell(Change::Shell(event));
            }

            let context = self.build_sidecar_context_pack(&parent, effective_context, &folders);
            let full =
                if context.is_empty() { prompt.clone() } else { format!("{context}\n\nUser request:\n{prompt}") };
            (child_id, None, full)
        };

        let fail_back = |why: anyhow::Error| -> anyhow::Error {
            let _ = self.asking.end(&child, SessionState::Stopped, &why.to_string());
            why
        };
        self.apply_sidecar_options(&child, &agent_name, req.model.as_deref(), req.effort.as_deref())
            .map_err(fail_back)?;
        if let Some(model_name) = &resolved_model_name {
            self.update_sidecar_model(&child, Some(model_name.clone()));
        }
        let (turn_of, ask) = self.turn_ask(&child, &asked_for_sidecar, files, of, None).map_err(fail_back)?;
        self.hand(&child, turn_of, ask, None).map_err(fail_back)?;

        Ok(json!({
            "sidecar_invoked": {
                "parent": parent.0,
                "child": child.0,
                "agent": offer.id,
                "handle": handle.handle,
                "name": agent_name,
                "model": resolved_model_name,
                "access": req.access.as_str(),
            }
        }))
    }

    /// Invokes a provider sidecar and awaits its turn completion up to `wait_secs` (backing MCP
    /// `consult`), while streaming live updates into Right Stage.
    pub(in crate::host) async fn consult_sidecar_wait(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        screen: Screen,
        wait_secs: u64,
    ) -> Result<Value> {
        let sessions = Arc::clone(self);
        let req_owned = req.clone();
        let mut invoked = tokio::task::spawn_blocking(move || sessions.consult_sidecar(&req_owned, screen)).await??;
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
        invoked["access"] = invoked["sidecar_invoked"]["access"].clone();
        invoked["state"] = json!(format!("{:?}", summary.state).to_lowercase());
        invoked["says"] = json!(summary.says);
        invoked["reply"] = json!(reply);
        Ok(invoked)
    }

    fn update_sidecar_model(&self, child: &SessionId, model: Option<String>) {
        let Ok(Some(mut summary)) = self.store().summary(child) else { return };
        let Some(ref mut meta) = summary.role else { return };
        if meta.model == model {
            return;
        }
        meta.model = model;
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
                self.prefer(child, &opt.id, &choice.value)?;
            }
        }
        Ok(())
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
        let Some(child) = sidecar_child(&self.shared, parent, agent_id)? else { return Ok(None) };
        let fits = self.store().summary(&child)?.is_some_and(|summary| {
            summary.agent == agent_name && summary.role.as_ref().is_none_or(|meta| meta.access == access)
        });
        if fits {
            return Ok(Some(child));
        }
        self.reset_sidecar(parent, agent_id)?;
        Ok(None)
    }

    /// Resolves a sidecar binding key in `session_roles` by agent ID, provider handle, or legacy key.
    fn find_bound_key(&self, parent: &SessionId, query: &str) -> Result<Option<(String, SessionId)>> {
        let trimmed = query.trim().trim_start_matches('@');
        if trimmed.is_empty() {
            return Ok(None);
        }
        if let Ok((offer, _)) = self.resolve_enabled_provider(trimmed)
            && let Some(child) = sidecar_child(&self.shared, parent, &offer.id)?
        {
            return Ok(Some((offer.id, child)));
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(child) = sidecar_child(&self.shared, parent, &lower)? {
            return Ok(Some((lower, child)));
        }
        for (key, child) in sidecar_children(&self.shared, parent)? {
            if key.eq_ignore_ascii_case(trimmed) {
                return Ok(Some((key, child)));
            }
            if let Some(summary) = self.store().summary(&child)? {
                let matches_meta = summary.role.as_ref().is_some_and(|m| {
                    m.handle.eq_ignore_ascii_case(trimmed)
                        || m.agent_id.eq_ignore_ascii_case(trimmed)
                        || m.label.eq_ignore_ascii_case(trimmed)
                });
                if matches_meta || summary.agent.eq_ignore_ascii_case(trimmed) {
                    return Ok(Some((key, child)));
                }
            }
        }
        Ok(None)
    }

    /// Unbinds and archives the active sidecar for `(parent, agent)` so the next invocation starts
    /// with a fresh context.
    pub(in crate::host) fn reset_sidecar(self: &Arc<Self>, parent: &SessionId, agent: &str) -> Result<()> {
        let Some((key, _)) = self.find_bound_key(parent, agent)? else {
            return Ok(());
        };
        if let Some(old_child) = unbind_sidecar_child(&self.shared, parent, &key)? {
            let _ = self.stop(&old_child);
            let _ = self.archive(&old_child, true);
        }
        Ok(())
    }

    /// Settles every bound sidecar child session of `parent` when `parent` settles.
    pub(super) fn settle_sidecar_children(self: &Arc<Self>, parent: &SessionId) {
        let children = sidecar_children(&self.shared, parent).unwrap_or_default();
        for (_, child) in children {
            let _ = self.stop(&child);
            if let Ok(Some(event)) = self.store().settled(&child) {
                self.tell(Change::Shell(event));
            }
            if !self.retire_settled(&child) {
                self.prune_empty_session_dirs(&child);
            }
        }
    }

    /// Resolves mid-sentence `@provider` tokens referenced in a message sent to Main:
    /// - If a bound sidecar already exists for that provider, injects its latest reply (or status).
    /// - If no sidecar exists yet, appends a concise hint naming the provider and `agent_id` so
    ///   Main can call `consult` directly.
    pub(super) fn provider_context_for_main(&self, parent: &SessionId, tokens: &[String]) -> Result<Vec<String>> {
        let mut seen = Vec::new();
        let mut blocks = Vec::new();
        for raw in tokens {
            let trimmed = raw.trim().trim_start_matches('@');
            if trimmed.is_empty() {
                continue;
            }
            let resolved = self.resolve_enabled_provider(trimmed).ok();
            let dedup_key = resolved
                .as_ref()
                .map(|(offer, _)| offer.id.to_ascii_lowercase())
                .unwrap_or_else(|| trimmed.to_ascii_lowercase());
            if seen.contains(&dedup_key) {
                continue;
            }
            seen.push(dedup_key);

            if let Some((_, child)) = self.find_bound_key(parent, trimmed)? {
                let (summary, conversation) = {
                    let store = self.store();
                    let summary = store.summary(&child)?;
                    let conversation = if summary.is_some() { store.conversation(&child)? } else { Vec::new() };
                    (summary, conversation)
                };
                if let Some(summary) = summary {
                    let latest = conversation.iter().rev().find_map(|timed| match &timed.item {
                        Item::Message { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
                        _ => None,
                    });
                    let handle = summary
                        .role
                        .as_ref()
                        .map(|m| m.handle.as_str())
                        .or_else(|| resolved.as_ref().map(|(_, h)| h.handle.as_str()))
                        .unwrap_or(trimmed);
                    let who = if summary.agent.is_empty() {
                        format!("@{handle}")
                    } else {
                        format!("@{handle} ({})", summary.agent)
                    };
                    match latest {
                        Some(answer) => {
                            blocks.push(format!(
                                "Output from right-side sidecar {who} (session {}):\n{}",
                                child.0,
                                truncate_chars(&answer, MAX_SIDECAR_INJECT_CHARS)
                            ));
                        }
                        None => {
                            blocks.push(format!(
                                "Right-side sidecar {who} (session {}) has no finished answer yet (status: {}). Use \
                                 `read_sidecar` to check again.",
                                child.0, summary.says
                            ));
                        }
                    }
                    continue;
                }
            }

            if let Some((offer, handle)) = resolved {
                blocks.push(format!(
                    "[Note: The user mentioned @{} ({}, agent_id: \"{}\"). No sidecar thread exists for it yet \u{2014} \
                     call `consult` with `agent: \"{}\"` if they want you to get input from it.]",
                    handle.handle, offer.name, offer.id, offer.id
                ));
            }
        }
        Ok(blocks)
    }

    /// Lists bound provider sidecars and their current state for `parent` (backing MCP `list_sidecars`).
    pub(in crate::host) fn list_sidecars(&self, parent: &SessionId) -> Result<Value> {
        let listed = sidecar_children(&self.shared, parent)?;
        let mut items = Vec::new();
        for (key, child) in listed {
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
            let handle = summary.role.as_ref().map(|m| m.handle.as_str()).unwrap_or(&key);
            let label = summary.role.as_ref().map(|m| m.label.as_str()).unwrap_or(&summary.agent);
            let access = summary.role.as_ref().map(|m| m.access.as_str()).unwrap_or("read_only");
            let model = summary.role.as_ref().and_then(|m| m.model.as_deref());
            items.push(json!({
                "agent_id": key,
                "handle": handle,
                "label": label,
                "agent": summary.agent,
                "model": model,
                "access": access,
                "child": child.0,
                "state": format!("{:?}", summary.state).to_lowercase(),
                "says": summary.says,
                "updated_ms": summary.updated_ms,
                "preview": latest_preview,
            }));
        }
        Ok(json!({ "sidecars": items }))
    }

    /// Reads the latest answer (and optional conversation tail) from a bound provider sidecar
    /// (backing MCP `read_sidecar`).
    pub(in crate::host) fn read_sidecar(
        &self,
        parent: &SessionId,
        agent: &str,
        include_history: bool,
    ) -> Result<Value> {
        let query = agent.trim().trim_start_matches('@');
        let Some((key, child)) = self.find_bound_key(parent, query)? else {
            return Ok(json!({
                "found": false,
                "agent": query,
                "message": format!("No sidecar for `{query}` has been started in this session yet."),
            }));
        };
        let Some(summary) = self.store().summary(&child)? else {
            return Ok(json!({
                "found": false,
                "agent": query,
                "message": format!("Sidecar session {} is no longer available.", child.0),
            }));
        };
        let conversation = self.store().conversation(&child)?;
        let latest = conversation.iter().rev().find_map(|timed| match &timed.item {
            Item::Message { text, .. } if !text.trim().is_empty() => Some(text.trim().to_owned()),
            _ => None,
        });
        let handle = summary.role.as_ref().map(|m| m.handle.as_str()).unwrap_or(&key);
        let label = summary.role.as_ref().map(|m| m.label.as_str()).unwrap_or(&summary.agent);
        let access = summary.role.as_ref().map(|m| m.access.as_str()).unwrap_or("read_only");
        let model = summary.role.as_ref().and_then(|m| m.model.as_deref());
        let mut result = json!({
            "found": true,
            "agent_id": key,
            "handle": handle,
            "label": label,
            "agent": summary.agent,
            "model": model,
            "access": access,
            "child": child.0,
            "state": format!("{:?}", summary.state).to_lowercase(),
            "says": summary.says,
            "turns": summary.turns,
            "latest": latest.as_deref().map(|t| truncate_chars(t, MAX_SIDECAR_INJECT_CHARS)).unwrap_or_default(),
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
                        entries.push(json!({ "by": "sidecar", "text": truncate_chars(text.trim(), 4_000) }));
                    }
                    _ => {}
                }
            }
            result["history"] = Value::Array(entries);
        }
        Ok(result)
    }
}

fn session_row(session: &SessionId) -> Result<i64> {
    session.0.strip_prefix('w').and_then(|n| n.parse().ok()).with_context(|| format!("no session {}", session.0))
}

fn bind_sidecar_child(shared: &Shared, parent: &SessionId, key: &str, child: &SessionId) -> Result<()> {
    let (p, c) = (session_row(parent)?, session_row(child)?);
    shared.store().write(|tx| {
        tx.execute(
            "INSERT INTO session_roles (parent_session_id, role, child_session_id) VALUES (?1, ?2, ?3)
             ON CONFLICT (parent_session_id, role) DO UPDATE SET child_session_id = excluded.child_session_id",
            params![p, key, c],
        )?;
        Ok(())
    })
}

fn sidecar_child(shared: &Shared, parent: &SessionId, key: &str) -> Result<Option<SessionId>> {
    let p = session_row(parent)?;
    shared.store().read(|db| {
        let id: Option<i64> = db
            .query_row(
                "SELECT child_session_id FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![p, key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.map(|id| SessionId(format!("w{id}"))))
    })
}

fn sidecar_children(shared: &Shared, parent: &SessionId) -> Result<Vec<(String, SessionId)>> {
    let p = session_row(parent)?;
    shared.store().read(|db| {
        let mut bound =
            db.prepare("SELECT role, child_session_id FROM session_roles WHERE parent_session_id = ?1 ORDER BY role")?;
        let rows =
            bound.query_map([p], |r| Ok((r.get::<_, String>(0)?, SessionId(format!("w{}", r.get::<_, i64>(1)?)))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

fn unbind_sidecar_child(shared: &Shared, parent: &SessionId, key: &str) -> Result<Option<SessionId>> {
    let parent_row = session_row(parent)?;
    shared.store().write(|tx| {
        let was: Option<i64> = tx
            .query_row(
                "SELECT child_session_id FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![parent_row, key],
                |r| r.get(0),
            )
            .optional()?;
        if was.is_some() {
            tx.execute(
                "DELETE FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![parent_row, key],
            )?;
        }
        Ok(was.map(|id| SessionId(format!("w{id}"))))
    })
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use alton_proto::{SessionId, SidecarContextMode};

    use super::{
        READ_ONLY_DISABLED_TOOLS, SIDECAR_DISABLED_TOOLS, Shared, bind_sidecar_child, build_diff_pack,
        resolve_context_mode, sidecar_child, sidecar_children, unbind_sidecar_child,
    };

    #[test]
    fn auto_context_mode_picks_diff_when_dirty_repo_when_clean_and_summary_when_no_repo() {
        let base = std::env::temp_dir().join(format!("alton-sidecar-ctx-{}", std::process::id()));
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
    fn the_diff_pack_shows_new_files_git_does_not_track_yet() {
        let repo = std::env::temp_dir().join(format!("alton-sidecar-pack-{}", std::process::id()));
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
        assert!(SIDECAR_DISABLED_TOOLS.contains(&"consult"));
        assert!(READ_ONLY_DISABLED_TOOLS.contains(&"message_rex"));
        assert!(READ_ONLY_DISABLED_TOOLS.contains(&"start_rex"));
        assert!(!READ_ONLY_DISABLED_TOOLS.contains(&"list_rex"));
        assert!(!READ_ONLY_DISABLED_TOOLS.contains(&"read_rex"));
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn session_sidecars_binds_lists_replaces_and_unbinds() {
        let home = std::env::temp_dir().join(format!("alton-session-sidecars-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let parent = SessionId("w1".into());
        let first = SessionId("w2".into());
        let second = SessionId("w3".into());
        let codex = SessionId("w4".into());

        assert_eq!(sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), None);
        bind_sidecar_child(&shared, &parent, "codex-acp", &codex).unwrap();
        bind_sidecar_child(&shared, &parent, "claude-agent-acp", &first).unwrap();
        bind_sidecar_child(&shared, &parent, "claude-agent-acp", &second).unwrap();

        assert_eq!(sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), Some(second.clone()));
        assert_eq!(
            sidecar_children(&shared, &parent).unwrap(),
            vec![("claude-agent-acp".to_owned(), second.clone()), ("codex-acp".to_owned(), codex.clone())]
        );
        assert_eq!(unbind_sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), Some(second));
        assert_eq!(unbind_sidecar_child(&shared, &parent, "claude-agent-acp").unwrap(), None);
        assert_eq!(sidecar_children(&shared, &parent).unwrap(), vec![("codex-acp".to_owned(), codex)]);

        let _ = std::fs::remove_dir_all(&home);
    }
}
