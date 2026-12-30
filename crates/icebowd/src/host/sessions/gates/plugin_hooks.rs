//! Session-side plugin hooks, interceptors, turn-bound `origin_plugin` propagation, and
//! Creator Mode (`propose_plugin`) confirmation flow.

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Result, bail};
use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentOption, Chosen, CompactMode, CompactionStatus, HandedFile, Item, OptionKind,
    PluginProposal, PluginProposalAction, Saying, SessionId, SessionState, Shell, match_option_choice,
    provider_handles, resolve_provider_handle, valid_plugin_id,
};
use serde_json::{Value, json};

use super::{
    super::{QueueMode, Screen, Sent, Sessions},
    TurnOrigin,
};
use crate::{
    agent::{AmbiguousClassifier, ClassifierFuture, GuardianVerdict, PluginClassifier, Start},
    host::{
        plugins::{
            PluginManager, PluginSessionCreate, PluginSessionSend, PluginSessionSetModel, PluginVerdict,
            build_plugin_delete_request, build_plugin_save_request,
        },
        shared::Change,
    },
};

const DEFAULT_PLUGIN_APPROVAL_WAIT: u64 = 60;
const MAX_PLUGIN_APPROVAL_WAIT: u64 = 600;

fn truncate_reply_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\u{2026}", text[..end].trim_end())
}

struct SessionPluginClassifier {
    plugins: Arc<PluginManager>,
}

impl AmbiguousClassifier for SessionPluginClassifier {
    fn classify<'a>(&'a self, params: &'a Value, allowed_roots: &'a [PathBuf]) -> ClassifierFuture<'a> {
        Box::pin(async move {
            match self.plugins.intercept_permission_classify(params, allowed_roots).await? {
                PluginVerdict::Allow(reason) => Some(GuardianVerdict::Allow(reason)),
                PluginVerdict::Ask => Some(GuardianVerdict::Ask),
                PluginVerdict::Deny(reason) => Some(GuardianVerdict::Deny(reason)),
            }
        })
    }
}

impl Sessions {
    pub(in crate::host::sessions) fn plugin_classifier(&self) -> Option<PluginClassifier> {
        Some(PluginClassifier(Arc::new(SessionPluginClassifier { plugins: self.plugins.clone() })))
    }

    /// Runs `worktree.setup` interceptors for newly created worktrees in `session`, stopping the
    /// session if a strict plugin aborts setup. Returns `false` when aborted so the caller can
    /// clear worktrees.
    pub(in crate::host::sessions) async fn plugin_prepare_worktree(
        &self,
        session: &SessionId,
        start: &mut Start,
    ) -> bool {
        let worktrees = self.store().worktrees_left(session).unwrap_or_default();
        for wt in worktrees {
            match self.plugins.intercept_worktree_setup(session, &wt.origin, &wt.at, &wt.branch).await {
                Ok(patch) => {
                    for (k, v) in patch.env {
                        start.env.insert(k, v);
                    }
                }
                Err(why) => {
                    let _ = self.asking.end(
                        session,
                        SessionState::Stopped,
                        &format!("Could not prepare worktree: {why:#}"),
                    );
                    return false;
                }
            }
        }
        true
    }

    /// Applies `agent.spawn.before` additive `PLUGIN_*` env, instruction, and tool-restriction patches,
    /// and appends the `<plugin_skills>` index for main sessions that have Icebow MCP tools enabled.
    pub(in crate::host::sessions) async fn plugin_before_agent_spawn(
        &self,
        session: &SessionId,
        agent: &str,
        start: &mut Start,
    ) {
        let patch = self.plugins.intercept_agent_spawn(session, agent, &start.folders, start.read_only).await;
        for (k, v) in patch.env {
            start.env.insert(k, v);
        }
        for extra in patch.instructions {
            if !start.told.is_empty() && !start.told.ends_with('\n') {
                start.told.push('\n');
            }
            start.told.push_str("\n\n");
            start.told.push_str(&extra);
        }
        for tool in patch.disabled_tools {
            if !start.disabled_tools.contains(&tool) {
                start.disabled_tools.push(tool);
            }
        }
        let is_sidecar = self.store().summary(session).ok().flatten().is_some_and(|s| s.role.is_some());
        let skill_tool = crate::agent::READ_PLUGIN_SKILL;
        if is_sidecar {
            if !start.disabled_tools.iter().any(|t| t == skill_tool) {
                start.disabled_tools.push(skill_tool.to_owned());
            }
        } else if start.tool.is_some()
            && !start.disabled_tools.iter().any(|t| t == skill_tool)
            && let Some(index) = self.plugins.skill_index_prompt()
        {
            if !start.told.is_empty() && !start.told.ends_with('\n') {
                start.told.push('\n');
            }
            start.told.push_str("\n\n");
            start.told.push_str(&index);
        }
    }

    /// Whether the latest turn in `session` was an internal PR Watch auto-wake.
    pub(in crate::host::sessions) fn woken_by_icebow(&self, session: &SessionId) -> Result<bool> {
        let store = self.store();
        let conversation = store.conversation(session)?;
        let latest = conversation
            .iter()
            .rev()
            .find_map(|timed| match &timed.item {
                icebow_proto::Item::Said { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .map(str::to_owned);
        let text = match latest {
            Some(text) => text,
            None => store.opening(session).map(|(text, _)| text).unwrap_or_default(),
        };
        Ok(text.starts_with(crate::host::git::ci_watch::PR_WATCH_PROMPT_PREFIX))
    }

    /// Applies `/spell`, `@prefix:id`, and `session.turn.before` context blocks to `text` under a
    /// bounded deadline (skipping `@provider` sidecars and internal PR Watch wakes).
    pub(in crate::host::sessions) async fn plugin_before_turn(
        &self,
        session: &SessionId,
        turn: u64,
        text: String,
        origin_plugin: Option<&str>,
        origin_meta: Option<&Value>,
    ) -> String {
        self.plugins.set_session_turn_origin(session, Some(turn), origin_plugin, origin_meta);
        let is_sidecar = self.store().summary(session).ok().flatten().is_some_and(|s| s.role.is_some());
        if is_sidecar || self.woken_by_icebow(session).unwrap_or(false) {
            return text;
        }
        let folders = self.folders(session).unwrap_or_default();
        self.plugins.prepare_turn_prompt(session, turn, text, &folders, origin_plugin).await
    }

    /// Runs `session.compact.before` interceptors under a bounded deadline (skipping `@provider`
    /// sidecars), allowing plugins to checkpoint state or append must-preserve instructions before
    /// compaction starts.
    pub(in crate::host::sessions) async fn plugin_before_compact(
        &self,
        session: &SessionId,
        mode: CompactMode,
        instructions: Option<String>,
    ) -> Option<String> {
        let summary = self.store().summary(session).ok().flatten();
        if summary.as_ref().is_some_and(|s| s.role.is_some()) {
            return instructions;
        }
        let usage = summary.and_then(|s| s.context_usage);
        let used_tokens = usage.as_ref().map(|u| u.used);
        let context_window = usage.as_ref().map(|u| u.size).filter(|s| *s > 0);
        let folders = self.folders(session).unwrap_or_default();
        let patch = self
            .plugins
            .intercept_compact_before(session, mode, instructions.as_deref(), used_tokens, context_window, &folders)
            .await;
        patch.apply_to_instructions(instructions)
    }

    fn session_projects_json(&self, session: &SessionId) -> Vec<Value> {
        self.store()
            .session_projects_meta(session)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| serde_json::to_value(p).ok())
            .collect()
    }

    /// Emits a durable `session.compacted` outbox event when a compaction finishes or fails.
    pub(in crate::host::sessions) fn plugin_compacted(&self, session: &SessionId, item: &Item) {
        let Item::Compacted { id, status, trigger, before_tokens, after_tokens, summary, error } = item else {
            return;
        };
        if !matches!(status, CompactionStatus::Completed | CompactionStatus::Failed) {
            return;
        }
        let folders_str: Vec<String> =
            self.folders(session).unwrap_or_default().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let projects = self.session_projects_json(session);
        self.plugins.emit_hook(
            "session.compacted",
            Some(session),
            json!({
                "session": session.0,
                "compaction_id": id,
                "status": status,
                "trigger": trigger,
                "before_tokens": before_tokens,
                "after_tokens": after_tokens,
                "summary": summary,
                "error": error,
                "folders": folders_str,
                "projects": projects,
            }),
        );
    }

    pub(in crate::host::sessions) fn plugin_dev_server_started(
        &self,
        session: &SessionId,
        shell: &Shell,
        display_name: &str,
        port: Option<u16>,
        url: Option<&str>,
        status: &str,
    ) {
        if shell.ended.is_some() {
            return;
        }
        self.plugins.emit_hook(
            "dev_server.started",
            Some(session),
            json!({
                "session": session.0,
                "terminal_id": shell.id.0,
                "name": display_name,
                "folder": shell.folder,
                "port": port,
                "url": url,
                "status": status,
            }),
        );
    }

    pub(in crate::host::sessions) fn plugin_dev_server_stopped(&self, session: &SessionId, items: &[Value]) {
        if !items.is_empty() {
            self.plugins.emit_hook(
                "dev_server.stopped",
                Some(session),
                json!({ "session": session.0, "stopped": items }),
            );
        }
    }

    pub(in crate::host::sessions) fn plugin_file_handed(
        &self,
        session: &SessionId,
        files: Vec<HandedFile>,
        origin_plugin: Option<&str>,
        origin_meta: Option<&Value>,
    ) {
        self.plugins.emit_hook(
            "file.handed",
            Some(session),
            json!({
                "session": session.0,
                "files": files,
                "origin_plugin": origin_plugin,
                "origin_meta": origin_meta,
            }),
        );
    }

    /// Enqueues durable `session.turn.after` (enriched with Git `turns` checkpoints) and
    /// `session.state.changed` events after a turn finishes, bound to this turn's `origin_plugin`
    /// and per-turn `origin_meta`.
    pub(in crate::host::sessions) fn plugin_turn_ended(
        &self,
        session: &SessionId,
        turn: u64,
        finished: bool,
        origin_plugin: Option<&str>,
        origin_meta: Option<&Value>,
    ) {
        let (summary, checkpoints, checks, projects, reply) = {
            let store = self.store();
            let reply = store
                .conversation(session)
                .ok()
                .and_then(|items| {
                    items
                        .iter()
                        .rev()
                        .find_map(|timed| match &timed.item {
                            Item::Message { text, turn: t } if *t == turn => Some(text.as_str()),
                            _ => None,
                        })
                        .map(|text| truncate_reply_bytes(text, 32 * 1024))
                })
                .unwrap_or_default();
            (
                store.summary(session).ok().flatten(),
                store.turn_checkpoints(session, turn).unwrap_or_default(),
                store.turn_checks(session, turn).unwrap_or_default(),
                store
                    .session_projects_meta(session)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|p| serde_json::to_value(p).ok())
                    .collect::<Vec<_>>(),
                reply,
            )
        };
        let Some(summary) = summary else { return };
        let folders_str: Vec<String> =
            self.folders(session).unwrap_or_default().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let total_files: u32 = checkpoints.iter().map(|c| c.files).sum();
        self.plugins.emit_hook(
            "session.turn.after",
            Some(session),
            json!({
                "session": session.0,
                "turn": turn,
                "finished": finished,
                "state": summary.state,
                "agent": summary.agent,
                "says": summary.says,
                "reply": reply,
                "files_changed": total_files,
                "checkpoints": checkpoints,
                "checks": checks,
                "folders": folders_str,
                "projects": projects,
                "origin_plugin": origin_plugin,
                "origin_meta": origin_meta,
            }),
        );
        self.plugins.emit_hook(
            "session.state.changed",
            Some(session),
            json!({
                "session": session.0,
                "state": summary.state,
                "turn": turn,
                "origin_plugin": origin_plugin,
                "origin_meta": origin_meta,
            }),
        );
    }

    pub(in crate::host::sessions) fn plugin_rewound(&self, session: &SessionId, to_seq: u64) {
        let remaining_turns = self.store().summary(session).ok().flatten().map(|s| s.turns).unwrap_or(0);
        self.plugins.emit_hook(
            "session.rewound",
            Some(session),
            json!({
                "session": session.0,
                "to_seq": to_seq,
                "remaining_turns": remaining_turns,
            }),
        );
    }

    pub(in crate::host::sessions) fn plugin_forked(&self, parent: &SessionId, child: &SessionId, before: Option<u64>) {
        self.plugins.emit_hook(
            "session.forked",
            Some(parent),
            json!({
                "parent": parent.0,
                "child": child.0,
                "before": before,
            }),
        );
    }

    pub(in crate::host) fn plugin_ci_failed(
        &self,
        session: &SessionId,
        pr: Option<u64>,
        failed: &[String],
        url: &str,
        head_sha: &str,
    ) {
        let folders_str: Vec<String> =
            self.folders(session).unwrap_or_default().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let projects = self.session_projects_json(session);
        self.plugins.emit_hook(
            "ci.failed",
            Some(session),
            json!({
                "session": session.0,
                "pr": pr,
                "failed_checks": failed,
                "url": url,
                "head_sha": head_sha,
                "folders": folders_str,
                "projects": projects,
            }),
        );
    }

    pub(in crate::host) fn plugin_ci_passed(&self, session: &SessionId, pr: Option<u64>, branch: &str, head_sha: &str) {
        let folders_str: Vec<String> =
            self.folders(session).unwrap_or_default().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let projects = self.session_projects_json(session);
        self.plugins.emit_hook(
            "ci.passed",
            Some(session),
            json!({
                "session": session.0,
                "pr": pr,
                "branch": branch,
                "head_sha": head_sha,
                "folders": folders_str,
                "projects": projects,
            }),
        );
    }

    pub(in crate::host) fn plugin_pr_merged(&self, session: &SessionId, pr: u64, head_sha: &str) {
        let folders_str: Vec<String> =
            self.folders(session).unwrap_or_default().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let projects = self.session_projects_json(session);
        self.plugins.emit_hook(
            "pr.merged",
            Some(session),
            json!({
                "session": session.0,
                "pr": pr,
                "head_sha": head_sha,
                "folders": folders_str,
                "projects": projects,
            }),
        );
    }

    pub(in crate::host) fn plugin_pr_closed(&self, session: &SessionId, pr: u64) {
        let folders_str: Vec<String> =
            self.folders(session).unwrap_or_default().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let projects = self.session_projects_json(session);
        self.plugins.emit_hook(
            "pr.closed",
            Some(session),
            json!({
                "session": session.0,
                "pr": pr,
                "folders": folders_str,
                "projects": projects,
            }),
        );
    }

    /// Lists enabled host agents along with their short handles and model/effort options for
    /// plugins with `sessions.read` capability (`agents.list`).
    pub(in crate::host) fn plugin_agents_list(&self) -> Value {
        let enabled = self.setup.enabled_agents();
        let handles = provider_handles(enabled.iter().map(|a| (a.id.as_str(), a.name.as_str())));
        let default_agent = self.setup.pin(None).unwrap_or_default();
        let agents: Vec<Value> = enabled
            .iter()
            .map(|offer| {
                let matched = handles.iter().find(|h| h.agent_id == offer.id);
                let handle = matched.map(|h| h.handle.as_str()).unwrap_or_default();
                let aliases: &[String] = matched.map(|h| h.aliases.as_slice()).unwrap_or(&[]);
                let choices_of = |kind: OptionKind| -> Vec<Value> {
                    offer
                        .options
                        .iter()
                        .find(|o| o.kind() == Some(kind))
                        .map(|opt| {
                            opt.choices
                                .iter()
                                .map(|c| json!({ "value": c.value, "name": opt.choice_display_name(c) }))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                json!({
                    "id": offer.id,
                    "name": offer.name,
                    "handle": handle,
                    "aliases": aliases,
                    "default_model": OptionKind::Model.chosen_name(&offer.options),
                    "models": choices_of(OptionKind::Model),
                    "efforts": choices_of(OptionKind::Effort),
                })
            })
            .collect();
        json!({ "default_agent": default_agent, "agents": agents })
    }

    fn resolve_plugin_agent(&self, raw: &str) -> Result<String> {
        let enabled = self.setup.enabled_agents();
        let handles = provider_handles(enabled.iter().map(|a| (a.id.as_str(), a.name.as_str())));
        if let Some(matched) = resolve_provider_handle(raw, &handles) {
            return self.setup.pin(Some(&matched.agent_id));
        }
        self.setup.pin(Some(raw))
    }

    /// Sends what `plugin` says, with the plugin and what it notes of the turn as its origin.
    pub(in crate::host) fn send_from_plugin(
        self: &Arc<Self>,
        said: &Saying,
        plugin: &str,
        origin_meta: Option<Value>,
    ) -> Result<Sent> {
        let origin = TurnOrigin::Plugin { plugin: plugin.to_owned(), meta: origin_meta };
        self.send_inner(said, Screen::Own, QueueMode::Live, origin)
    }

    /// Starts a new session on behalf of `plugin` (`sessions.create` / declarative schedule),
    /// attaching `origin_plugin` and optional per-turn `origin_meta` directly to the queued `Ask::Turn`.
    pub(in crate::host) fn plugin_wake_create(
        self: &Arc<Self>,
        plugin: &str,
        req: &PluginSessionCreate<'_>,
    ) -> Result<SessionId> {
        let mut validated_folders = Vec::with_capacity(req.folders.len());
        if !req.folders.is_empty() {
            let registered: Vec<PathBuf> = self
                .store()
                .projects()?
                .into_iter()
                .map(|proj| {
                    let p = PathBuf::from(&proj.path);
                    std::fs::canonicalize(&p).unwrap_or(p)
                })
                .collect();
            for raw in req.folders {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let candidate = std::fs::canonicalize(trimmed).unwrap_or_else(|_| PathBuf::from(trimmed));
                if !registered.iter().any(|reg| reg == &candidate) {
                    bail!(
                        "Plugin `{plugin}` cannot start a session in unregistered host folder `{trimmed}`; add the project in Icebow first."
                    );
                }
                validated_folders.push(trimmed.to_owned());
            }
        }

        let asked_agent = req.agent.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(AGENT_AUTO));
        let mut asked_model = req.model.map(str::trim).filter(|s| !s.is_empty());
        let mut asked_effort = req.effort.map(str::trim).filter(|s| !s.is_empty());
        let mut notes: Vec<String> = Vec::new();

        let mut effective_agent = match asked_agent {
            Some(raw) => match self.resolve_plugin_agent(raw) {
                Ok(pinned) => Some(pinned),
                Err(why) if req.strict_model => return Err(why),
                Err(_) => {
                    notes.push(format!(
                        "Configured agent `{raw}` is not available on this computer; using host default."
                    ));
                    asked_model = None;
                    asked_effort = None;
                    None
                }
            },
            None => None,
        };

        let mut chosen = Vec::new();
        if asked_model.is_some() || asked_effort.is_some() {
            let target_choice = match &effective_agent {
                Some(id) => Some(id.clone()),
                None => match self.setup.route_session(None) {
                    Ok((routed, _)) => {
                        if routed != AGENT_CUSTOM && routed != AGENT_AUTO {
                            effective_agent = Some(routed.clone());
                        }
                        Some(routed)
                    }
                    Err(why) if req.strict_model => return Err(why),
                    Err(_) => None,
                },
            };
            if let Some(choice) = target_choice
                && let Some((agent_name, _)) = self.setup.taking_by(&choice)
            {
                let options = self.setup.options_of(&agent_name);
                let (resolved, opt_notes) =
                    resolve_plugin_option_choices(&options, &agent_name, asked_model, asked_effort, req.strict_model)?;
                chosen = resolved;
                notes.extend(opt_notes);
            } else if req.strict_model {
                bail!("No agent is available on this computer to apply the requested model or effort.");
            }
        }

        let said = Saying {
            session: None,
            text: format!("[Plugin `{plugin}`]\n\n{}", req.prompt.trim()),
            folders: validated_folders,
            agent: effective_agent,
            chosen,
            ..Saying::default()
        };
        let sent = self.send_from_plugin(&said, plugin, req.origin_meta.cloned())?;
        for note in &notes {
            self.moment(&sent.session, note);
        }
        Ok(sent.session)
    }

    /// Sends a follow-up turn to an existing session on behalf of `plugin` (`sessions.send`),
    /// attaching `origin_plugin` and optional per-turn `origin_meta` to the turn (or its persisted
    /// `held` entry if the session is busy).
    pub(in crate::host) fn plugin_wake_send(
        self: &Arc<Self>,
        plugin: &str,
        session: &SessionId,
        req: &PluginSessionSend<'_>,
    ) -> Result<SessionId> {
        if self.store().summary(session)?.is_none() {
            bail!("Session `{}` does not exist on this host.", session.0);
        }
        let asked_model = req.model.map(str::trim).filter(|s| !s.is_empty());
        let asked_effort = req.effort.map(str::trim).filter(|s| !s.is_empty());
        let mut chosen = Vec::new();
        let mut notes = Vec::new();
        if asked_model.is_some() || asked_effort.is_some() {
            let Some((agent_name, _)) = self.setup.taking_for(session) else {
                if req.strict_model {
                    bail!("Could not determine the agent for session `{}`.", session.0);
                }
                let said = Saying {
                    session: Some(session.clone()),
                    text: format!("[Plugin `{plugin}`]\n\n{}", req.prompt.trim()),
                    ..Saying::default()
                };
                return self.send_from_plugin(&said, plugin, req.origin_meta.cloned()).map(|sent| sent.session);
            };
            let options = self.setup.options_of(&agent_name);
            let (resolved, opt_notes) =
                resolve_plugin_option_choices(&options, &agent_name, asked_model, asked_effort, req.strict_model)?;
            chosen = resolved;
            notes = opt_notes;
        }
        let said = Saying {
            session: Some(session.clone()),
            text: format!("[Plugin `{plugin}`]\n\n{}", req.prompt.trim()),
            chosen,
            ..Saying::default()
        };
        let sent = self.send_from_plugin(&said, plugin, req.origin_meta.cloned())?;
        for note in &notes {
            self.moment(&sent.session, note);
        }
        Ok(sent.session)
    }

    /// Updates model/effort preferences on an existing session without queuing a turn
    /// (`sessions.set_model`).
    pub(in crate::host) fn plugin_set_model(
        &self,
        _plugin: &str,
        session: &SessionId,
        req: &PluginSessionSetModel<'_>,
    ) -> Result<Value> {
        if self.store().summary(session)?.is_none() {
            bail!("Session `{}` does not exist on this host.", session.0);
        }
        let Some((agent_name, _)) = self.setup.taking_for(session) else {
            bail!("Could not determine the agent for session `{}`.", session.0);
        };
        let options = self.setup.options_of(&agent_name);
        if req.reset {
            for kind in [OptionKind::Model, OptionKind::Effort] {
                if let Some(opt) = options.iter().find(|o| o.kind() == Some(kind)) {
                    self.prefer(session, &opt.id, "")?;
                }
            }
            return Ok(json!({
                "session": session.0,
                "agent": agent_name,
                "reset": true,
                "model": "",
                "effort": "",
            }));
        }
        let (chosen, _) = resolve_plugin_option_choices(&options, &agent_name, req.model, req.effort, true)?;
        for item in &chosen {
            self.prefer(session, &item.id, &item.value)?;
        }
        let display_for = |kind: OptionKind| -> String {
            options
                .iter()
                .find(|o| o.kind() == Some(kind))
                .and_then(|opt| {
                    let item = chosen.iter().find(|c| c.id == opt.id)?;
                    opt.choices
                        .iter()
                        .find(|c| c.value == item.value)
                        .map(|c| opt.choice_display_name(c).to_owned())
                        .or_else(|| Some(item.value.clone()))
                })
                .unwrap_or_default()
        };
        Ok(json!({
            "session": session.0,
            "agent": agent_name,
            "reset": false,
            "model": display_for(OptionKind::Model),
            "effort": display_for(OptionKind::Effort),
        }))
    }

    /// Validates, stages, and requests one-tap user confirmation to install, update, or remove a
    /// host plugin (backing the `propose_plugin` MCP Creator Mode tool).
    pub(in crate::host) async fn propose_plugin(
        self: &Arc<Self>,
        session: &SessionId,
        proposal: PluginProposal,
        wait: u64,
    ) -> Result<String> {
        if self.store().summary(session)?.is_some_and(|s| s.role.is_some()) {
            bail!("Role sidecar sessions cannot propose plugins.");
        }
        let plugin_id = proposal.id.trim().to_ascii_lowercase();
        if !valid_plugin_id(&plugin_id) {
            bail!(
                "Invalid plugin id `{plugin_id}`: use 1-40 lowercase letters, digits, `-` or `_`, starting with a \
                 letter, with no `__` and no `_` at the end, and not a name Icebow keeps for itself."
            );
        }
        let existing = self.plugins.summary_of(&plugin_id);
        let folders = self.folders(session).unwrap_or_default();

        let (request, staged_opt) = match proposal.action {
            PluginProposalAction::Delete => {
                let Some(cur) = &existing else {
                    return Ok(format!("Plugin `{plugin_id}` is not installed. Nothing to remove."));
                };
                (build_plugin_delete_request(cur, &proposal.summary), None)
            }
            PluginProposalAction::Save => {
                let mut normalized = proposal.clone();
                normalized.id = plugin_id.clone();
                let staged = self.plugins.stage_proposal(&normalized, &folders)?;
                let req = build_plugin_save_request(&staged, existing.as_ref(), &proposal.summary);
                (req, Some(staged))
            }
            PluginProposalAction::Unknown => {
                bail!("Unsupported plugin proposal action.");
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
        let secs = if wait == 0 { DEFAULT_PLUGIN_APPROVAL_WAIT } else { wait.min(MAX_PLUGIN_APPROVAL_WAIT) };
        let choice = match tokio::time::timeout(Duration::from_secs(secs), &mut answered).await {
            Ok(Ok(choice)) => choice,
            Ok(Err(_)) => return Ok("The plugin proposal request was cancelled. Nothing was changed.".to_owned()),
            Err(_) => {
                if self.expire_approval(session, &request_id)? {
                    return Ok(format!("Approval expired after {secs}s. Plugin `{plugin_id}` was not changed."));
                }
                match answered.try_recv() {
                    Ok(choice) => choice,
                    Err(_) => return Ok("The plugin proposal request was no longer pending.".to_owned()),
                }
            }
        };
        if choice != "allow" {
            return Ok(format!("Declined by the person. Plugin `{plugin_id}` was not changed."));
        }
        match staged_opt {
            Some(staged) => {
                let verb = if existing.is_some() { "Updated" } else { "Installed" };
                let installed = self.plugins.apply_staged_proposal(staged).await?;
                self.shared.tell(Change::Settings);
                Ok(format!("{verb} plugin `{}` ({}) v{}.", installed.id, installed.name, installed.version))
            }
            None => {
                let _ = self.plugins.remove(&plugin_id).await?;
                self.shared.tell(Change::Settings);
                Ok(format!("Removed plugin `{plugin_id}`."))
            }
        }
    }

    /// Raises a native human approval card on `session` (used by host-enforced `approval: "always"`
    /// plugin tools and by the `sessions.request_approval` plugin RPC) and returns `true` only if
    /// the person explicitly approves before `wait_secs` expires.
    pub(in crate::host) async fn request_plugin_approval(
        self: &Arc<Self>,
        prompt: crate::host::plugins::PluginApprovalPrompt,
    ) -> Result<bool> {
        static APPROVAL_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let req_id = format!("plugin-approval-{}", APPROVAL_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let request = icebow_proto::Request {
            id: req_id.clone(),
            title: prompt.title,
            what: (!prompt.summary.is_empty()).then_some(prompt.summary),
            choices: vec![
                icebow_proto::Choice {
                    id: "allow".to_owned(),
                    name: prompt.confirm_label,
                    kind: icebow_proto::ChoiceKind::AllowOnce,
                },
                icebow_proto::Choice {
                    id: "decline".to_owned(),
                    name: prompt.cancel_label,
                    kind: icebow_proto::ChoiceKind::RejectOnce,
                },
            ],
            plan: None,
            questions: Vec::new(),
            details: prompt.details,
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
        let sessions_ref = self.clone();
        let session_ref = prompt.session.clone();
        let req_for_drop = req_id.clone();
        let _pending = OnDrop(Some(move || {
            let _ = sessions_ref.expire_approval(&session_ref, &req_for_drop);
        }));

        let mut answered = self.raise(&prompt.session, request)?;
        let secs = if prompt.wait_secs == 0 { 120 } else { prompt.wait_secs.min(300) };
        let choice = match tokio::time::timeout(Duration::from_secs(secs), &mut answered).await {
            Ok(Ok(choice)) => choice,
            Ok(Err(_)) => return Ok(false),
            Err(_) => {
                if self.expire_approval(&prompt.session, &req_id)? {
                    return Ok(false);
                }
                match answered.try_recv() {
                    Ok(choice) => choice,
                    Err(_) => return Ok(false),
                }
            }
        };
        Ok(choice == "allow")
    }
}

fn resolve_plugin_option_choices(
    options: &[AgentOption],
    agent_name: &str,
    model: Option<&str>,
    effort: Option<&str>,
    strict: bool,
) -> Result<(Vec<Chosen>, Vec<String>)> {
    let mut chosen = Vec::new();
    let mut notes = Vec::new();
    for (kind, wanted, label) in [(OptionKind::Model, model, "model"), (OptionKind::Effort, effort, "effort")] {
        let Some(raw) = wanted.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let opt = options.iter().find(|o| o.kind() == Some(kind));
        if let Some(opt) = opt
            && let Some(choice) = match_option_choice(opt, raw)
        {
            chosen.retain(|existing: &Chosen| existing.id != opt.id);
            chosen.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
        } else if strict {
            if let Some(opt) = opt
                && !opt.choices.is_empty()
            {
                let avail: Vec<&str> = opt.choices.iter().map(|c| opt.choice_display_name(c)).collect();
                bail!("Unknown {label} `{raw}` for {agent_name}. Available: {}.", avail.join(", "));
            }
            bail!("{agent_name} does not advertise a {label} option on this computer.");
        } else {
            notes.push(format!(
                "Configured {label} `{raw}` is not offered by {agent_name} on this computer; using its default."
            ));
        }
    }
    Ok((chosen, notes))
}

#[cfg(test)]
mod tests {
    use icebow_proto::OptionChoice;

    use super::*;

    fn sample_options() -> Vec<AgentOption> {
        vec![
            AgentOption {
                id: "model".into(),
                name: "Model".into(),
                about: String::new(),
                category: "model".into(),
                current: "sonnet".into(),
                chosen: String::new(),
                choices: vec![
                    OptionChoice { value: "claude-sonnet-4-6".into(), name: "Sonnet".into(), about: String::new() },
                    OptionChoice { value: "claude-opus-4-6".into(), name: "Opus".into(), about: String::new() },
                ],
            },
            AgentOption {
                id: "effort".into(),
                name: "Effort".into(),
                about: String::new(),
                category: "thought_level".into(),
                current: "medium".into(),
                chosen: String::new(),
                choices: vec![
                    OptionChoice { value: "low".into(), name: "Low".into(), about: String::new() },
                    OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
                ],
            },
        ]
    }

    #[test]
    fn resolve_plugin_option_choices_matches_values_and_names_and_handles_fallback_vs_strict() {
        let opts = sample_options();
        let (chosen, notes) =
            resolve_plugin_option_choices(&opts, "Claude Code", Some("Sonnet"), Some("high"), true).unwrap();
        assert!(notes.is_empty());
        assert_eq!(
            chosen,
            vec![
                Chosen { id: "model".into(), value: "claude-sonnet-4-6".into() },
                Chosen { id: "effort".into(), value: "high".into() },
            ]
        );

        let err = resolve_plugin_option_choices(&opts, "Claude Code", Some("nonexistent"), None, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Unknown model `nonexistent` for Claude Code"), "{err}");
        assert!(err.contains("Sonnet") && err.contains("Opus"), "{err}");

        let (fallback_chosen, fallback_notes) =
            resolve_plugin_option_choices(&opts, "Claude Code", Some("nonexistent"), Some("high"), false).unwrap();
        assert_eq!(fallback_chosen, vec![Chosen { id: "effort".into(), value: "high".into() }]);
        assert_eq!(fallback_notes.len(), 1);
        assert!(fallback_notes[0].contains("nonexistent"), "{}", fallback_notes[0]);
    }
}
