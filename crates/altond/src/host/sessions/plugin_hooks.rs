//! Session-side Phase 2 plugin hooks and interceptors.
//!
//! Bridges `Sessions` lifecycle moments (`worktree.setup`/`teardown`, `agent.spawn.before`,
//! `session.turn.before`, `permission.classify`, and durable `after` events) into [`PluginManager`].

use std::{path::PathBuf, sync::Arc, time::Duration};

use alton_proto::{PluginProposal, PluginProposalAction, Saying, SessionId, valid_plugin_id};
use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::Sessions;
use crate::{
    agent::{AmbiguousClassifier, ClassifierFuture, GuardianVerdict, PluginClassifier, Start},
    host::{
        plugins::{PluginManager, PluginVerdict, build_plugin_delete_request, build_plugin_save_request},
        shared::{Change, Screen},
    },
};

const DEFAULT_PLUGIN_APPROVAL_WAIT: u64 = 60;
const MAX_PLUGIN_APPROVAL_WAIT: u64 = 600;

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
    pub(super) fn plugin_classifier(&self) -> Option<PluginClassifier> {
        Some(PluginClassifier(Arc::new(SessionPluginClassifier { plugins: self.plugins.clone() })))
    }

    /// Runs `worktree.setup` interceptors for newly created worktrees in `session` and merges any
    /// returned safe environment variables into `start.env`.
    pub(super) async fn plugin_worktree_setup(&self, session: &SessionId, start: &mut Start) -> Result<()> {
        let worktrees = self.store().worktrees_left(session).unwrap_or_default();
        for wt in worktrees {
            let patch = self.plugins.intercept_worktree_setup(session, &wt.origin, &wt.at, &wt.branch).await?;
            for (k, v) in patch.env {
                start.env.insert(k, v);
            }
        }
        Ok(())
    }

    /// Applies `agent.spawn.before` additive env, instruction, and tool-restriction patches.
    pub(super) async fn plugin_before_agent_spawn(&self, session: &SessionId, agent: &str, start: &mut Start) {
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
    }

    /// Applies `session.turn.before` context blocks to `text` (skipping `@role` sidecars and
    /// automatic internal conflict wakes to prevent feedback loops).
    pub(super) async fn plugin_before_turn(&self, session: &SessionId, turn: u64, text: String) -> String {
        let is_sidecar = self.store().summary(session).ok().flatten().is_some_and(|s| s.role.is_some());
        if is_sidecar || self.woken_by_alton(session).unwrap_or(false) {
            return text;
        }
        let folders = self.folders(session).unwrap_or_default();
        self.plugins.prepare_turn_prompt(session, turn, text, &folders).await
    }

    /// Enqueues durable `session.turn.after` (enriched with Git `turns` checkpoints) and
    /// `session.state.changed` events after a turn finishes.
    pub(super) fn plugin_turn_ended(&self, session: &SessionId, turn: u64, finished: bool) {
        let (summary, checkpoints) = {
            let store = self.store();
            (store.summary(session).ok().flatten(), store.turn_checkpoints(session, turn).unwrap_or_default())
        };
        let Some(summary) = summary else { return };
        let origin_plugin = self.plugins.take_session_origin(session);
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
                "files_changed": total_files,
                "checkpoints": checkpoints,
                "origin_plugin": origin_plugin,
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
            }),
        );
    }

    pub(super) fn plugin_rewound(&self, session: &SessionId, to_seq: u64) {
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

    pub(super) fn plugin_forked(&self, parent: &SessionId, child: &SessionId, before: Option<u64>) {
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
        pr: u64,
        failed: &[String],
        url: &str,
        head_sha: &str,
    ) {
        self.plugins.emit_hook(
            "ci.failed",
            Some(session),
            json!({
                "session": session.0,
                "pr": pr,
                "failed_checks": failed,
                "url": url,
                "head_sha": head_sha,
            }),
        );
    }

    /// Starts a new session on behalf of `plugin` (`sessions.create` / declarative schedule),
    /// tagging `origin_plugin` so `plugin` never re-triggers recursively on its own turn.
    pub(in crate::host) fn plugin_wake_create(
        self: &Arc<Self>,
        plugin: &str,
        prompt: &str,
        folders: &[String],
        agent: Option<&str>,
    ) -> Result<SessionId> {
        let said = Saying {
            session: None,
            text: format!("[Plugin `{plugin}`]\n\n{}", prompt.trim()),
            folders: folders.to_vec(),
            agent: agent.map(str::to_owned),
            ..Saying::default()
        };
        let sent = self.send(&said, Screen::Own)?;
        self.plugins.record_session_origin(&sent.session, plugin);
        Ok(sent.session)
    }

    /// Sends a follow-up turn to an existing session on behalf of `plugin` (`sessions.send`),
    /// tagging `origin_plugin` to prevent self-recursive wake loops.
    pub(in crate::host) fn plugin_wake_send(
        self: &Arc<Self>,
        plugin: &str,
        session: &SessionId,
        prompt: &str,
    ) -> Result<SessionId> {
        if self.store().summary(session)?.is_none() {
            bail!("Session `{}` does not exist on this host.", session.0);
        }
        self.plugins.record_session_origin(session, plugin);
        let said = Saying {
            session: Some(session.clone()),
            text: format!("[Plugin `{plugin}`]\n\n{}", prompt.trim()),
            ..Saying::default()
        };
        let sent = self.send(&said, Screen::Own)?;
        Ok(sent.session)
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
            bail!("Invalid plugin id `{plugin_id}`.");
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
}
