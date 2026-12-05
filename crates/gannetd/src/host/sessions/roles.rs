//! Session-bound `@role` sidecars: invoking, reusing, resetting, packing curated context,
//! injecting inline `@role` outputs into the main session, and serving MCP read tools.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use gannet_proto::{
    AGENT_AUTO, Branching, Event, HandedFile, InvokeRole, Item, Project, ProjectId, RoleAccess, RoleContextMode,
    SessionId, SessionRole, SessionState,
};
use serde_json::{Value, json};

use super::{Sessions, handover};
use crate::{
    attached, files,
    host::shared::{Change, Screen},
    store::Taken,
};

/// Maximum bytes of unified `git diff` packed inline into a role prompt before falling back to
/// changed-file paths (so the reviewer can inspect large diffs directly with read-only tools).
const MAX_INLINE_DIFF_BYTES: usize = 16_384;
/// Maximum characters kept from a single role message when injected inline into Main.
const MAX_ROLE_INJECT_CHARS: usize = 16_000;
/// Mutating Gannet MCP tools always hidden from read-only role sidecars.
pub(super) const READ_ONLY_DISABLED_TOOLS: &[&str] = &[
    "start_session",
    "message_session",
    "run_on_computer",
    "request_github_approval",
    "link_github_item",
    "watch_pull_request",
    "unwatch_pull_request",
];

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
                    (handover::Opening { text, files }, store.conversation(parent).unwrap_or_default())
                };
                handover::told(self.shared.home(), Some(opening), conversation, None)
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
        let (choice, agent_name) = if let Some(explicit) = explicit_agent {
            let choice = self.setup.pin(Some(explicit))?;
            let Some((agent_name, _)) = self.setup.taking_by(&choice) else {
                bail!("The agent requested for `@{handle}` is not available on this computer.");
            };
            (choice, agent_name)
        } else if let Some(preferred) = preferred_agent
            && let Ok(choice) = self.setup.pin(Some(preferred))
            && let Some((agent_name, _)) = self.setup.taking_by(&choice)
        {
            (choice, agent_name)
        } else {
            let Some(auto_id) = self.auto_pick_role_agent(req) else {
                bail!("No installed agent is available for `@{handle}` on this computer.");
            };
            let choice = self.setup.pin(Some(&auto_id))?;
            let Some((agent_name, _)) = self.setup.taking_by(&choice) else {
                bail!("No installed agent is available for `@{handle}` on this computer.");
            };
            (choice, agent_name)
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
                handle: handle.clone(),
                label: spec.label.clone(),
                parent: parent.clone(),
                access: spec.access,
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
            bound::bind(self.shared.home(), &parent, &handle, &child_id)?;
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
        let (turn_of, ask) = self.turn_ask(&child, &asked_for_role, files, of).map_err(fail_back)?;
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
            let used_pct = a.quota.as_ref().and_then(|q| q.binding_window().map(|w| 100 - w.remaining_pct)).unwrap_or(50);
            (signed_out, same_as_main, spent, used_pct)
        });
        candidates.into_iter().next().map(|a| a.id)
    }

    /// The sidecar bound for `(parent, handle)` that can take this ask: one whose session is gone,
    /// or that runs another agent than the role now names, is let go (stopped, archived, unbound)
    /// so a fresh one starts in its place.
    fn bound_role(self: &Arc<Self>, parent: &SessionId, handle: &str, agent: &str) -> Result<Option<SessionId>> {
        let Some(child) = bound::child(self.shared.home(), parent, handle)? else { return Ok(None) };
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
        let prev = bound::unbind(self.shared.home(), parent, &handle)?;
        if let Some(old_child) = prev {
            let _ = self.stop(&old_child);
            let _ = self.archive(&old_child, true);
        }
        Ok(())
    }

    /// Settles every bound `@role` child session of `parent` when `parent` settles.
    pub(super) fn settle_role_children(self: &Arc<Self>, parent: &SessionId) {
        let children = bound::children(self.shared.home(), parent).unwrap_or_default();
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
            let Some(child) = bound::child(self.shared.home(), parent, &handle)? else {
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
        let listed = bound::children(self.shared.home(), parent)?;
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
        let Some(child) = bound::child(self.shared.home(), parent, &handle)? else {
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
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::build_diff_pack;

    #[test]
    fn the_diff_pack_shows_new_files_git_does_not_track_yet() {
        let repo = std::env::temp_dir().join(format!("gannet-role-pack-{}", std::process::id()));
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
}

/// Which sidecar session each `(parent, role)` is bound to, kept in `state.sqlite`'s
/// `session_roles` (declared with the rest of the schema in `store.rs`) over a short-lived
/// connection, as `github_db` keeps its links, so the store's own connection stays its own.
mod bound {
    use std::path::Path;

    use anyhow::{Context, Result};
    use gannet_proto::SessionId;
    use rusqlite::{Connection, OptionalExtension, params};

    fn open(home: &Path) -> Result<Connection> {
        let db = Connection::open(home.join("state.sqlite"))?;
        db.pragma_update(None, "busy_timeout", 5000)?;
        Ok(db)
    }

    fn row(session: &SessionId) -> Result<i64> {
        session.0.strip_prefix('w').and_then(|n| n.parse().ok()).with_context(|| format!("no session {}", session.0))
    }

    fn session(id: i64) -> SessionId {
        SessionId(format!("w{id}"))
    }

    pub(super) fn bind(home: &Path, parent: &SessionId, role: &str, child: &SessionId) -> Result<()> {
        open(home)?.execute(
            "INSERT INTO session_roles (parent_session_id, role, child_session_id) VALUES (?1, ?2, ?3)
             ON CONFLICT (parent_session_id, role) DO UPDATE SET child_session_id = excluded.child_session_id",
            params![row(parent)?, role, row(child)?],
        )?;
        Ok(())
    }

    pub(super) fn child(home: &Path, parent: &SessionId, role: &str) -> Result<Option<SessionId>> {
        let id: Option<i64> = open(home)?
            .query_row(
                "SELECT child_session_id FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![row(parent)?, role],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.map(session))
    }

    pub(super) fn children(home: &Path, parent: &SessionId) -> Result<Vec<(String, SessionId)>> {
        let db = open(home)?;
        let mut bound =
            db.prepare("SELECT role, child_session_id FROM session_roles WHERE parent_session_id = ?1 ORDER BY role")?;
        let rows = bound.query_map([row(parent)?], |r| Ok((r.get::<_, String>(0)?, session(r.get(1)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Lets the sidecar bound for `(parent, role)` go, returning it.
    pub(super) fn unbind(home: &Path, parent: &SessionId, role: &str) -> Result<Option<SessionId>> {
        let was = child(home, parent, role)?;
        if was.is_some() {
            open(home)?.execute(
                "DELETE FROM session_roles WHERE parent_session_id = ?1 AND role = ?2",
                params![row(parent)?, role],
            )?;
        }
        Ok(was)
    }
}
