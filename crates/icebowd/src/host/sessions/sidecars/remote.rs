//! Cross-host `@provider` sidecar dispatch, peer proxying, and unified mention/reset handlers.

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{Call, ConsultSidecar, HostId, Item, SessionId, SidecarAccess, SidecarContextMode};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{
    super::Sessions,
    local::{BoundSidecar, MAX_CONSULT_WAIT_SECS, MAX_SIDECAR_INJECT_CHARS, SidecarBinding, truncate_chars},
};
use crate::host::shared::{Change, Screen, Settings, Shared};

const REMOTE_DISPATCH_TIMEOUT: Duration = Duration::from_secs(30);
const REMOTE_READ_TIMEOUT: Duration = Duration::from_secs(12);
const REMOTE_LIST_TIMEOUT: Duration = Duration::from_secs(5);
const REMOTE_MENTION_TIMEOUT: Duration = Duration::from_millis(1_500);

impl Sessions {
    fn resolve_paired_peer(home: &Path, query: &str) -> Option<(HostId, String)> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        for folder in icebow_link::others(home) {
            if !icebow_link::paired(&folder) {
                continue;
            }
            let Some(host_id) = icebow_link::host_of(&folder) else { continue };
            let name = icebow_link::host_name(&folder).unwrap_or_else(|| "Another computer".to_owned());
            if host_id.0 == trimmed || name.eq_ignore_ascii_case(trimmed) {
                return Some((host_id, name));
            }
        }
        None
    }

    fn peer_display_name(home: &Path, host_id: &HostId) -> String {
        let folder = icebow_link::other(home, host_id);
        icebow_link::host_name(&folder).unwrap_or_else(|| "Another computer".to_owned())
    }

    fn split_mentioned_provider(raw: &str) -> (&str, Option<HostId>) {
        let trimmed = raw.trim().trim_start_matches('@');
        if let Some((agent, host)) = trimmed.split_once('@') {
            let agent = agent.trim();
            let host = host.trim();
            if !agent.is_empty() && !host.is_empty() {
                return (agent, Some(HostId(host.to_owned())));
            }
        }
        (trimmed, None)
    }

    fn remote_role_matches(key: &str, query: &str) -> bool {
        let q = query.trim().trim_start_matches('@').to_ascii_lowercase();
        if q.is_empty() {
            return false;
        }
        let k = key.to_ascii_lowercase();
        k == q
            || k.strip_suffix("-acp").is_some_and(|stem| stem == q)
            || k.starts_with(&format!("{q}-"))
            || q.starts_with(&format!("{k}-"))
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_remote_sidecar_child(
        shared: &Shared,
        parent: &SessionId,
        key: &str,
        remote_host: &HostId,
        remote_child: &SessionId,
        remote_computer: &str,
        context_mode: SidecarContextMode,
        parent_seen_seq: u64,
        last_diff_hash: &str,
    ) -> Result<()> {
        let seen = i64::try_from(parent_seen_seq).unwrap_or(i64::MAX);
        shared.store().write(|tx| {
            let p = crate::store::row_in(tx, parent)?;
            tx.execute(
                "INSERT INTO session_roles (
                     parent_session_id, role, child_session_id, parent_seen_seq, context_mode,
                     last_diff_hash, remote_host, remote_child_id, remote_computer
                 )
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (parent_session_id, role) DO UPDATE SET
                     child_session_id = 0,
                     parent_seen_seq = excluded.parent_seen_seq,
                     context_mode = excluded.context_mode,
                     last_diff_hash = excluded.last_diff_hash,
                     remote_host = excluded.remote_host,
                     remote_child_id = excluded.remote_child_id,
                     remote_computer = excluded.remote_computer",
                params![
                    p,
                    key,
                    seen,
                    context_mode.as_str(),
                    last_diff_hash,
                    remote_host.0,
                    remote_child.0,
                    remote_computer
                ],
            )?;
            Ok(())
        })
    }

    fn remote_sidecar_binding_by_child(
        shared: &Shared,
        parent: &SessionId,
        remote_child: &SessionId,
    ) -> Result<Option<SidecarBinding>> {
        shared.store().read(|db| {
            let Some(p) = crate::store::lookup_row(db, parent)? else { return Ok(None) };
            db.query_row(
                "SELECT r.role, r.parent_seen_seq, r.context_mode, r.last_diff_hash
                 FROM session_roles r
                 WHERE r.parent_session_id = ?1 AND r.remote_child_id = ?2 AND r.remote_host != ''
                 LIMIT 1",
                params![p, remote_child.0],
                |r| {
                    let role: String = r.get(0)?;
                    let seen: i64 = r.get(1)?;
                    let mode_str: String = r.get(2)?;
                    let hash: String = r.get(3)?;
                    Ok(SidecarBinding {
                        parent: parent.clone(),
                        role,
                        child: remote_child.clone(),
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

    /// Finds a bound sidecar (local or remote) for `(parent, query)`.
    fn find_any_bound(&self, parent: &SessionId, query: &str) -> Result<Option<BoundSidecar>> {
        let trimmed = query.trim().trim_start_matches('@');
        if trimmed.is_empty() {
            return Ok(None);
        }
        let all = Self::all_bound_sidecars(&self.shared, parent)?;
        if let Ok((offer, _)) = self.resolve_enabled_provider(trimmed)
            && let Some(found) = all.iter().find(|b| match b {
                BoundSidecar::Local { key, .. } | BoundSidecar::Remote { key, .. } => key == &offer.id,
            })
        {
            return Ok(Some(found.clone()));
        }
        for bound in &all {
            match bound {
                BoundSidecar::Local { key, child } => {
                    if key.eq_ignore_ascii_case(trimmed) {
                        return Ok(Some(bound.clone()));
                    }
                    if let Some(summary) = self.store().summary(child)? {
                        let matches_meta = summary.role.as_ref().is_some_and(|m| {
                            m.handle.eq_ignore_ascii_case(trimmed)
                                || m.agent_id.eq_ignore_ascii_case(trimmed)
                                || m.label.eq_ignore_ascii_case(trimmed)
                        });
                        if matches_meta || summary.agent.eq_ignore_ascii_case(trimmed) {
                            return Ok(Some(bound.clone()));
                        }
                    }
                }
                BoundSidecar::Remote { key, .. } => {
                    if Self::remote_role_matches(key, trimmed) {
                        return Ok(Some(bound.clone()));
                    }
                }
            }
        }
        Ok(None)
    }

    fn resolve_target_peer(&self, req: &ConsultSidecar) -> Result<Option<(HostId, String)>> {
        if req.remote_parent.is_some() {
            return Ok(None);
        }
        let home = self.shared.home();
        let own_host = icebow_link::own_host(home);
        if let Some(target) = req.target_host.as_ref().filter(|id| !id.0.trim().is_empty()) {
            let own_name = Settings::host_name(&self.shared);
            if own_host.as_ref() == Some(target)
                || target.0.eq_ignore_ascii_case(icebow_proto::THIS_COMPUTER)
                || own_name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&target.0))
            {
                return Ok(None);
            }
            if let Some(resolved) = Self::resolve_paired_peer(home, &target.0) {
                return Ok(Some(resolved));
            }
            bail!("Paired computer `{}` was not found on this host.", target.0);
        }
        // If the provider is not installed locally but an open parent already has a remote sidecar
        // binding for it, route follow-up consults to that bound peer automatically.
        if let Some(parent) = req.session.as_ref()
            && self.resolve_enabled_provider(&req.agent).is_err()
            && let Some(BoundSidecar::Remote { host, computer, .. }) = self.find_any_bound(parent, &req.agent)?
        {
            let name = if computer.is_empty() { Self::peer_display_name(home, &host) } else { computer };
            return Ok(Some((host, name)));
        }
        Ok(None)
    }

    fn canonical_repo_key_from_remote(remote: &icebow_proto::ForgeRemote) -> Option<String> {
        let lowered = remote.repo.trim().trim_matches('/').to_ascii_lowercase();
        let repo = lowered.strip_suffix(".git").unwrap_or(&lowered).trim_end_matches('/');
        if repo.is_empty() {
            return None;
        }
        let raw_host = remote.host.trim();
        let host = if !raw_host.is_empty() {
            raw_host.to_ascii_lowercase()
        } else {
            match remote.kind {
                icebow_proto::ForgeKind::GitHub => "github.com".to_owned(),
                icebow_proto::ForgeKind::GitLab => "gitlab.com".to_owned(),
                icebow_proto::ForgeKind::Bitbucket => "bitbucket.org".to_owned(),
                icebow_proto::ForgeKind::Codeberg => "codeberg.org".to_owned(),
                icebow_proto::ForgeKind::Gitea | icebow_proto::ForgeKind::Unknown => return None,
            }
        };
        Some(format!("{host}/{repo}"))
    }

    fn canonical_session_repos(&self, parent: &SessionId) -> Vec<String> {
        let (project_paths, places, projects) = {
            let store = self.store();
            let project_paths = store.summary(parent).ok().flatten().map(|s| s.project_paths).unwrap_or_default();
            let places = store.places(parent).unwrap_or_default();
            let projects = store.projects().unwrap_or_default();
            (project_paths, places, projects)
        };
        let mut candidate_paths: Vec<String> = project_paths;
        for place in places {
            let p = place.path.to_string_lossy().into_owned();
            if !candidate_paths.contains(&p) {
                candidate_paths.push(p);
            }
        }
        let mut keys = Vec::new();
        for path in candidate_paths {
            let from_project = projects.iter().find(|p| p.path == path).and_then(|p| p.canonical_repo_key());
            let key = from_project.or_else(|| {
                self.forge.detect_remote(Path::new(&path)).and_then(|r| Self::canonical_repo_key_from_remote(&r))
            });
            if let Some(key) = key
                && !keys.contains(&key)
            {
                keys.push(key);
            }
        }
        keys
    }

    /// Resolves mid-sentence `@provider` tokens referenced in a message sent to Main:
    /// - If a bound sidecar (local or remote) exists, injects its latest reply (or status).
    /// - Otherwise appends a concise hint so Main can call `consult` directly (including `computer`
    ///   when the mentioned provider lives on another paired host).
    pub(in crate::host::sessions) fn provider_context_for_main(
        &self,
        parent: &SessionId,
        tokens: &[String],
    ) -> Result<Vec<String>> {
        let home = self.shared.home();
        let own_host = icebow_link::own_host(home);
        let own_name = Settings::host_name(&self.shared);
        let mut seen = Vec::new();
        let mut blocks = Vec::new();
        for raw in tokens {
            let (trimmed, remote_hint_host) = Self::split_mentioned_provider(raw);
            if trimmed.is_empty() {
                continue;
            }
            let hint_is_local = remote_hint_host.as_ref().is_some_and(|h| {
                own_host.as_ref() == Some(h)
                    || h.0.eq_ignore_ascii_case(icebow_proto::THIS_COMPUTER)
                    || own_name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&h.0))
            });
            let effective_remote_hint = if hint_is_local { None } else { remote_hint_host };
            let paired_hint = effective_remote_hint.as_ref().and_then(|h| Self::resolve_paired_peer(home, &h.0));
            let resolved =
                effective_remote_hint.is_none().then(|| self.resolve_enabled_provider(trimmed).ok()).flatten();
            let dedup_key = match (&resolved, &effective_remote_hint) {
                (Some((offer, _)), _) => offer.id.to_ascii_lowercase(),
                (None, Some(host_id)) => {
                    let norm_host = paired_hint.as_ref().map_or(host_id.0.as_str(), |(id, _)| id.0.as_str());
                    format!("{}@{}", trimmed.to_ascii_lowercase(), norm_host)
                }
                (None, None) => trimmed.to_ascii_lowercase(),
            };
            if seen.contains(&dedup_key) {
                continue;
            }
            seen.push(dedup_key);

            if let Some(bound) = self.find_any_bound(parent, trimmed)? {
                let host_matches = match (&bound, &effective_remote_hint, hint_is_local) {
                    (BoundSidecar::Local { .. }, None, _) => true,
                    (BoundSidecar::Local { .. }, Some(_), _) => false,
                    (BoundSidecar::Remote { .. }, None, true) => false,
                    (BoundSidecar::Remote { .. }, None, false) => true,
                    (BoundSidecar::Remote { host, computer, .. }, Some(hint), _) => {
                        host == hint
                            || (!computer.is_empty() && computer.eq_ignore_ascii_case(&hint.0))
                            || paired_hint.as_ref().is_some_and(|(id, _)| id == host)
                    }
                };
                if host_matches {
                    match bound {
                        BoundSidecar::Local { child, .. } => {
                            let (summary, conversation) = {
                                let store = self.store();
                                let summary = store.summary(&child)?;
                                let conversation =
                                    if summary.is_some() { store.conversation(&child)? } else { Vec::new() };
                                (summary, conversation)
                            };
                            if let Some(summary) = summary {
                                let latest = conversation.iter().rev().find_map(|timed| match &timed.item {
                                    Item::Message { text, .. } if !text.trim().is_empty() => {
                                        Some(text.trim().to_owned())
                                    }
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
                        BoundSidecar::Remote { key, host, computer, child, .. } => {
                            blocks.push(self.remote_sidecar_mention_block(parent, &key, &host, &computer, &child));
                            continue;
                        }
                    }
                }
            }

            if let Some((offer, handle)) = resolved {
                blocks.push(format!(
                    "[Note: The user mentioned @{} ({}, agent_id: \"{}\"). No sidecar thread exists for it yet \u{2014} \
                     call `consult` with `agent: \"{}\"` if they want you to get input from it.]",
                    handle.handle, offer.name, offer.id, offer.id
                ));
            } else if let Some(host_id) = effective_remote_hint {
                let computer =
                    paired_hint.map(|(_, name)| name).unwrap_or_else(|| Self::peer_display_name(home, &host_id));
                blocks.push(format!(
                    "[Note: The user mentioned @{trimmed} on {computer} (agent_id: \"{trimmed}\", computer: \"{computer}\"). \
                     No sidecar thread exists for it yet \u{2014} call `consult` with `agent: \"{trimmed}\"` and \
                     `computer: \"{computer}\"` if they want you to get input from it.]"
                ));
            }
        }
        Ok(blocks)
    }

    /// Synchronously fetches the latest answer for a remote sidecar mentioned mid-sentence in Main.
    fn remote_sidecar_mention_block(
        &self,
        parent: &SessionId,
        key: &str,
        host: &HostId,
        computer: &str,
        child: &SessionId,
    ) -> String {
        let home = self.shared.home();
        let computer_label =
            if computer.is_empty() { Self::peer_display_name(home, host) } else { computer.to_owned() };
        if !icebow_link::paired(&icebow_link::other(home, host)) {
            return format!(
                "[Note: The user mentioned @{key} (sidecar session {} on {computer_label}), which is not paired \
                 with this host right now. Use `read_sidecar` with `agent: \"{key}\"` when {computer_label} is online.]",
                child.0
            );
        }
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        let there = icebow_client::Host::Linked { home: icebow_link::other(home, host), code: None, name: own_name };
        let call = Call::ReadSidecar {
            session: parent.clone(),
            agent: key.to_owned(),
            include_history: false,
            child: Some(child.clone()),
        };
        match icebow_client::ask_timeout(&there, call, REMOTE_MENTION_TIMEOUT)
            .map_err(|why| anyhow!(why))
            .ok()
            .filter(|v| v["found"].as_bool() == Some(true))
        {
            Some(val) => {
                let handle = val["handle"].as_str().unwrap_or(key);
                let agent_name = val["agent"].as_str().unwrap_or("");
                let who = if agent_name.is_empty() {
                    format!("@{handle} on {computer_label}")
                } else {
                    format!("@{handle} ({agent_name} on {computer_label})")
                };
                let latest = val["latest"].as_str().map(str::trim).unwrap_or("");
                if !latest.is_empty() {
                    format!("Output from right-side sidecar {who} (session {}):\n{latest}", child.0)
                } else {
                    let says = val["says"].as_str().unwrap_or("working");
                    format!(
                        "Right-side sidecar {who} (session {}) has no finished answer yet (status: {says}). Use \
                         `read_sidecar` to check again.",
                        child.0
                    )
                }
            }
            None => format!(
                "[Note: The user mentioned @{key} (sidecar session {} on {computer_label}), which could not be \
                 reached right now. Use `read_sidecar` with `agent: \"{key}\"` when {computer_label} is online.]",
                child.0
            ),
        }
    }

    /// Unbinds and archives the active sidecar (local or remote) for `(parent, agent)` so the next
    /// invocation starts with a fresh context.
    pub(in crate::host) fn reset_sidecar(self: &Arc<Self>, parent: &SessionId, agent: &str) -> Result<()> {
        let Some(bound) = self.find_any_bound(parent, agent)? else {
            return Ok(());
        };
        let key = match &bound {
            BoundSidecar::Local { key, .. } | BoundSidecar::Remote { key, .. } => key.clone(),
        };
        self.reset_sidecar_by_key(parent, &key)
    }

    /// Unified async entrypoint for `Call::Consult` supporting local sidecars, wait mode, and
    /// cross-host peer sidecars.
    pub(in crate::host) async fn consult_sidecar_async(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        screen: Screen,
    ) -> Result<Value> {
        if let Some((peer_id, peer_computer)) = self.resolve_target_peer(req)? {
            return self.consult_remote_sidecar(req, &peer_id, &peer_computer, screen).await;
        }
        if let Some(wait_secs) = req.wait_seconds {
            self.consult_sidecar_wait(req, screen, wait_secs).await
        } else {
            let sessions_bg = Arc::clone(self);
            let req_owned = req.clone();
            tokio::task::spawn_blocking(move || sessions_bg.consult_sidecar(&req_owned, screen)).await?
        }
    }

    async fn consult_remote_sidecar(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        peer_id: &HostId,
        peer_computer: &str,
        _screen: Screen,
    ) -> Result<Value> {
        let user_text = req.text.trim();
        let handle_hint = req.agent.trim().trim_start_matches('@');
        if !req.files.is_empty() || !req.host_files.is_empty() {
            bail!(
                "Attachments cannot be sent to a sidecar on {peer_computer} yet. Remove the attachments to consult \
                 @{handle_hint} remotely, or start a new session on {peer_computer}."
            );
        }
        if user_text.is_empty() {
            bail!("Say what you want to ask @{handle_hint}.");
        }
        let prompt = user_text.to_owned();

        let (parent, mut existing_remote, mut initial_context, mut sync_plan, remote_repos) = {
            let sessions_bg = Arc::clone(self);
            let req_owned = req.clone();
            let prompt_clone = prompt.clone();
            let peer_id_clone = peer_id.clone();
            tokio::task::spawn_blocking(move || -> Result<_> {
                let parent = match &req_owned.session {
                    Some(parent) => {
                        let Some(summary) = sessions_bg.store().summary(parent)? else {
                            bail!("That session is no longer on this host.");
                        };
                        if summary.role.is_some() {
                            bail!("Sidecar sessions cannot consult another sidecar.");
                        }
                        parent.clone()
                    }
                    None => {
                        let mut projects = req_owned.projects.clone();
                        for folder in &req_owned.folders {
                            projects.push(sessions_bg.project_at(folder)?);
                        }
                        let (main_choice, _) = sessions_bg.setup.route_session(req_owned.main_agent.as_deref())?;
                        let main_choice =
                            if main_choice.is_empty() { icebow_proto::AGENT_AUTO.to_owned() } else { main_choice };
                        sessions_bg.begin_draft_parent(
                            &prompt_clone,
                            &projects,
                            &main_choice,
                            req_owned.branching.clone(),
                        )?
                    }
                };

                if req_owned.reset {
                    let _ = sessions_bg.reset_sidecar(&parent, &req_owned.agent);
                }

                let existing = sessions_bg.find_any_bound(&parent, &req_owned.agent)?.and_then(|bound| match bound {
                    BoundSidecar::Remote {
                        key, host, child, parent_seen_seq, context_mode, last_diff_hash, ..
                    } if host == peer_id_clone => Some(SidecarBinding {
                        parent: parent.clone(),
                        role: key,
                        child,
                        parent_seen_seq,
                        context_mode,
                        last_diff_hash,
                    }),
                    _ => None,
                });

                let folders = sessions_bg.folders(&parent)?;
                let remote_repos = sessions_bg.canonical_session_repos(&parent);

                if let Some(binding) = existing {
                    let sync =
                        sessions_bg.prepare_followup_for_binding(&binding, None, Some(req_owned.context_mode))?;
                    Ok((parent, Some(binding.child), None, sync, remote_repos))
                } else {
                    let pack = sessions_bg.build_sidecar_context_pack(&parent, req_owned.context_mode, &folders);
                    Ok((parent, None, Some(pack), None, remote_repos))
                }
            })
            .await??
        };

        let home = self.shared.home().to_path_buf();
        let own_host = icebow_link::own_host(&home);
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());

        let remote_context = if let Some(ref sync) = sync_plan {
            (!sync.addon.is_empty()).then(|| sync.addon.clone())
        } else {
            initial_context.as_ref().and_then(|(ctx, _, _)| (!ctx.is_empty()).then(|| ctx.clone()))
        };

        let forwarded = ConsultSidecar {
            session: None,
            agent: req.agent.clone(),
            model: req.model.clone(),
            effort: req.effort.clone(),
            access: SidecarAccess::ReadOnly,
            context_mode: req.context_mode,
            text: prompt.clone(),
            files: Vec::new(),
            host_files: Vec::new(),
            reset: false,
            wait_seconds: req.wait_seconds,
            projects: Vec::new(),
            folders: Vec::new(),
            branching: None,
            main_agent: None,
            target_host: None,
            remote_parent: Some(parent.clone()),
            remote_parent_host: own_host,
            remote_parent_computer: Some(own_name.clone()),
            remote_child: existing_remote.clone(),
            remote_context,
            remote_repos,
        };

        let timeout = req.wait_seconds.map_or(REMOTE_DISPATCH_TIMEOUT, |wait| {
            Duration::from_secs(wait.clamp(1, MAX_CONSULT_WAIT_SECS).saturating_add(30))
        });
        let mut invoked =
            crate::vouch::ask_timeout(&home, peer_id, own_name.clone(), Call::Consult(forwarded.clone()), timeout)
                .await
                .with_context(|| {
                    format!("Could not reach {peer_computer} to consult @{}.", req.agent.trim().trim_start_matches('@'))
                })?;

        if invoked["stale_remote_child"].as_bool() == Some(true) {
            let sessions_bg = Arc::clone(self);
            let parent_clone = parent.clone();
            let mode = req.context_mode;
            let fresh_pack = tokio::task::spawn_blocking(move || -> Result<_> {
                let folders = sessions_bg.folders(&parent_clone)?;
                Ok(sessions_bg.build_sidecar_context_pack(&parent_clone, mode, &folders))
            })
            .await??;
            let retry_context = (!fresh_pack.0.is_empty()).then(|| fresh_pack.0.clone());
            let retry_call = ConsultSidecar { remote_child: None, remote_context: retry_context, ..forwarded };
            invoked = crate::vouch::ask_timeout(&home, peer_id, own_name, Call::Consult(retry_call), timeout)
                .await
                .with_context(|| {
                    format!(
                        "Could not reach {peer_computer} to start a fresh @{} sidecar.",
                        req.agent.trim().trim_start_matches('@')
                    )
                })?;
            existing_remote = None;
            sync_plan = None;
            initial_context = Some(fresh_pack);
        }

        let child_id = invoked["sidecar_invoked"]["child"]
            .as_str()
            .map(|s| SessionId(s.to_owned()))
            .context("Remote host did not return a sidecar session id.")?;
        let agent_id = invoked["sidecar_invoked"]["agent"].as_str().unwrap_or(req.agent.as_str()).to_owned();
        let handle = invoked["sidecar_invoked"]["handle"]
            .as_str()
            .unwrap_or_else(|| req.agent.trim().trim_start_matches('@'))
            .to_owned();
        let label = invoked["sidecar_invoked"]["name"].as_str().unwrap_or(&agent_id).to_owned();

        let is_new_thread = existing_remote.as_ref() != Some(&child_id);
        self.retire_replaced_binding(&parent, &agent_id, None, Some((peer_id, &child_id)));
        if !is_new_thread && let Some(ref sync) = sync_plan {
            Self::update_sidecar_sync(
                &self.shared,
                &parent,
                &agent_id,
                sync.next_seen_seq,
                sync.next_context_mode,
                sync.next_diff_hash.as_deref(),
            )?;
        } else {
            let (seen_seq, diff_hash) = if let Some(ref sync) = sync_plan {
                (sync.next_seen_seq, sync.next_diff_hash.clone().unwrap_or_default())
            } else if let Some((_, seq, hash)) = initial_context {
                (seq, hash)
            } else {
                (0, String::new())
            };
            Self::bind_remote_sidecar_child(
                &self.shared,
                &parent,
                &agent_id,
                peer_id,
                &child_id,
                peer_computer,
                sync_plan.as_ref().and_then(|s| s.next_context_mode).unwrap_or(req.context_mode),
                seen_seq,
                &diff_hash,
            )?;
        }
        let _ = self.store().add_child(&parent, peer_id, &child_id);

        if is_new_thread {
            let card = Item::Role {
                handle: handle.clone(),
                label: label.clone(),
                agent: label.clone(),
                child: child_id.clone(),
                asked: prompt,
                host: Some(peer_id.clone()),
                computer: Some(peer_computer.to_owned()),
            };
            if let Some((timed, event)) = self.store().append_any(&parent, &card)? {
                self.tell(Change::Item { session: parent.clone(), timed });
                self.tell(Change::Shell(event));
            }
        }

        if let Some(obj) = invoked.get_mut("sidecar_invoked").and_then(Value::as_object_mut) {
            obj.insert("parent".to_owned(), json!(parent.0));
            obj.insert("host".to_owned(), json!(peer_id.0));
            obj.insert("computer".to_owned(), json!(peer_computer));
        }
        invoked["host"] = json!(peer_id.0);
        invoked["computer"] = json!(peer_computer);
        Ok(invoked)
    }

    pub(in crate::host) async fn list_sidecars_async(self: &Arc<Self>, parent: &SessionId) -> Result<Value> {
        let bound = Self::all_bound_sidecars(&self.shared, parent)?;
        let home = self.shared.home().to_path_buf();
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        let mut items = Vec::new();

        for entry in bound {
            match entry {
                BoundSidecar::Local { key, child } => {
                    if let Some(item) = self.local_sidecar_list_item(&key, &child)? {
                        items.push(item);
                    }
                }
                BoundSidecar::Remote { key, host, computer, child, .. } => {
                    let computer_label =
                        if computer.is_empty() { Self::peer_display_name(&home, &host) } else { computer };
                    let fetched = crate::vouch::ask_timeout(
                        &home,
                        &host,
                        own_name.clone(),
                        Call::ReadSidecar {
                            session: parent.clone(),
                            agent: key.clone(),
                            include_history: false,
                            child: Some(child.clone()),
                        },
                        REMOTE_LIST_TIMEOUT,
                    )
                    .await;
                    match fetched {
                        Ok(val) if val["found"].as_bool() == Some(true) => {
                            items.push(json!({
                                "agent_id": key,
                                "handle": val["handle"].as_str().unwrap_or(&key),
                                "label": val["label"].as_str().unwrap_or(&key),
                                "agent": val["agent"].as_str().unwrap_or(&key),
                                "model": val["model"],
                                "effort": val["effort"],
                                "access": val["access"].as_str().unwrap_or("read_only"),
                                "child": child.0,
                                "host": host.0,
                                "computer": computer_label,
                                "state": val["state"].as_str().unwrap_or("done"),
                                "says": val["says"].as_str().unwrap_or(""),
                                "preview": truncate_chars(val["latest"].as_str().unwrap_or(""), 240),
                            }));
                        }
                        _ => {
                            items.push(json!({
                                "agent_id": key,
                                "handle": key,
                                "label": key,
                                "access": "read_only",
                                "child": child.0,
                                "host": host.0,
                                "computer": computer_label,
                                "state": "offline",
                                "says": format!("Could not reach {computer_label}"),
                                "preview": "",
                            }));
                        }
                    }
                }
            }
        }
        Ok(json!({ "sidecars": items }))
    }

    pub(in crate::host) async fn read_sidecar_async(
        self: &Arc<Self>,
        parent: &SessionId,
        agent: &str,
        include_history: bool,
        direct_child: Option<&SessionId>,
    ) -> Result<Value> {
        if let Some(child) = direct_child {
            return self.read_local_sidecar_child(agent, child, include_history);
        }
        let query = agent.trim().trim_start_matches('@');
        let Some(bound) = self.find_any_bound(parent, query)? else {
            return Ok(json!({
                "found": false,
                "agent": query,
                "message": format!("No sidecar for `{query}` has been started in this session yet."),
            }));
        };
        match bound {
            BoundSidecar::Local { key, child } => self.read_local_sidecar_child(&key, &child, include_history),
            BoundSidecar::Remote { key, host, computer, child, .. } => {
                let home = self.shared.home().to_path_buf();
                let computer_label = if computer.is_empty() { Self::peer_display_name(&home, &host) } else { computer };
                let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
                let mut val = crate::vouch::ask_timeout(
                    &home,
                    &host,
                    own_name,
                    Call::ReadSidecar { session: parent.clone(), agent: key, include_history, child: Some(child) },
                    REMOTE_READ_TIMEOUT,
                )
                .await
                .with_context(|| format!("Could not reach {computer_label} to read @{query}."))?;
                val["host"] = json!(host.0);
                val["computer"] = json!(computer_label);
                Ok(val)
            }
        }
    }

    pub(in crate::host) async fn read_main_async(
        self: &Arc<Self>,
        child_or_parent: &SessionId,
        include_history: bool,
        direct: bool,
        from_child: Option<&SessionId>,
        from_handle: Option<&str>,
    ) -> Result<Value> {
        if direct {
            let binding = from_child
                .and_then(|child| Self::remote_sidecar_binding_by_child(&self.shared, child_or_parent, child).ok())
                .flatten();
            return self.read_main_direct(child_or_parent, from_handle, binding.as_ref(), include_history);
        }
        let remote_parent = self.store().summary(child_or_parent)?.and_then(|s| {
            let role = s.role?;
            let host = role.parent_host?;
            Some((host, role.parent, role.handle))
        });
        if let Some((parent_host, parent_id, handle)) = remote_parent {
            let home = self.shared.home().to_path_buf();
            if icebow_link::own_host(&home).as_ref() != Some(&parent_host) {
                let computer = Self::peer_display_name(&home, &parent_host);
                let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
                return crate::vouch::ask_timeout(
                    &home,
                    &parent_host,
                    own_name,
                    Call::ReadMain {
                        session: parent_id,
                        include_history,
                        direct: true,
                        from_child: Some(child_or_parent.clone()),
                        from_handle: Some(handle),
                    },
                    REMOTE_READ_TIMEOUT,
                )
                .await
                .with_context(|| format!("Could not reach {computer} to read the main session."));
            }
        }
        self.read_main(child_or_parent, include_history)
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{ForgeKind, Project, SidecarContextMode};

    use super::*;
    use crate::{host::shared::Shared, store::Taken};

    #[test]
    fn split_mentioned_provider_and_canonical_repo_key_handle_local_and_remote_forms() {
        assert_eq!(Sessions::split_mentioned_provider("codex-acp"), ("codex-acp", None));
        assert_eq!(
            Sessions::split_mentioned_provider("@claude-agent-acp@peer-host-1"),
            ("claude-agent-acp", Some(HostId("peer-host-1".into())))
        );

        let gh = Project {
            id: icebow_proto::ProjectId("p1".into()),
            name: "Icebow".into(),
            path: "/code/Icebow".into(),
            repository: true,
            branch: None,
            github: true,
            github_repo: Some("Ada/Icebow.git".into()),
            forge: Some(ForgeKind::GitHub),
            forge_host: None,
            forge_repo: None,
            added_ms: 0,
            logo: None,
        };
        assert_eq!(gh.canonical_repo_key().as_deref(), Some("github.com/ada/icebow"));

        let gl = Project {
            forge: Some(ForgeKind::GitLab),
            forge_host: Some("gitlab.com".into()),
            forge_repo: Some("Org/App".into()),
            github: false,
            github_repo: None,
            ..gh
        };
        assert_eq!(gl.canonical_repo_key().as_deref(), Some("gitlab.com/org/app"));
    }

    #[test]
    fn remote_sidecar_binding_round_trips_without_polluting_local_children() {
        let home = std::env::temp_dir().join(format!("icebow-remote-sidecar-bind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();

        let parent = {
            let mut store = shared.store();
            let ev = store
                .start("Main session", "Ready", &[], Taken { agent: "Antigravity", choice: "agy", hops: 0 }, None)
                .unwrap();
            let icebow_proto::Event::Session { session, .. } = ev else { panic!("expected session") };
            session.id
        };

        let peer = HostId("b".repeat(64));
        let remote_child = SessionId("w-remote1".into());
        Sessions::bind_remote_sidecar_child(
            &shared,
            &parent,
            "claude-agent-acp",
            &peer,
            &remote_child,
            "ROCKYPC",
            SidecarContextMode::DiffAndGoal,
            7,
            "hash123",
        )
        .unwrap();

        let all = Sessions::all_bound_sidecars(&shared, &parent).unwrap();
        assert_eq!(
            all,
            vec![BoundSidecar::Remote {
                key: "claude-agent-acp".into(),
                host: peer.clone(),
                computer: "ROCKYPC".into(),
                child: remote_child.clone(),
                parent_seen_seq: 7,
                context_mode: SidecarContextMode::DiffAndGoal,
                last_diff_hash: "hash123".into(),
            }]
        );
        assert!(Sessions::remote_role_matches("claude-agent-acp", "claude"));
        assert!(Sessions::remote_role_matches("claude-agent-acp", "claude-agent-acp"));

        let by_child = Sessions::remote_sidecar_binding_by_child(&shared, &parent, &remote_child)
            .unwrap()
            .expect("lookup remote binding by remote_child");
        assert_eq!(by_child.role, "claude-agent-acp");
        assert_eq!(by_child.parent_seen_seq, 7);

        let removed = Sessions::unbind_bound_sidecar(&shared, &parent, "claude-agent-acp").unwrap();
        assert!(matches!(removed, Some(BoundSidecar::Remote { child, .. }) if child == remote_child));
        assert!(Sessions::all_bound_sidecars(&shared, &parent).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn retire_replaced_binding_archives_displaced_local_child_and_direct_read_main_advances_watermark() {
        let home = std::env::temp_dir().join(format!("icebow-remote-sidecar-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let host = crate::host::Host::open(
            &home,
            Duration::ZERO,
            None,
            vec![],
            vec![],
            None,
            Arc::new(crate::host::Terminals::default()),
        )
        .unwrap();
        let sessions = &host.sessions;

        let make = |title: &str| {
            let ev = sessions
                .store()
                .start(title, "Ready", &[], Taken { agent: "Claude Code", choice: "claude-agent-acp", hops: 0 }, None)
                .unwrap();
            let icebow_proto::Event::Session { session, .. } = ev else { panic!("expected session") };
            session.id
        };
        let parent = make("Main");
        let local_child = make("Local Claude");
        sessions.store().append_any(&parent, &Item::Message { text: "Latest reply".into(), turn: 1 }).unwrap();

        // Bind local child, then replace with a remote child on a peer.
        Sessions::bind_sidecar_child(
            &sessions.shared,
            &parent,
            "claude-agent-acp",
            &local_child,
            SidecarContextMode::Auto,
            0,
            "",
        )
        .unwrap();
        let peer = HostId("c".repeat(64));
        let remote_child = SessionId("w-peer1".into());
        sessions.retire_replaced_binding(&parent, "claude-agent-acp", None, Some((&peer, &remote_child)));
        Sessions::bind_remote_sidecar_child(
            &sessions.shared,
            &parent,
            "claude-agent-acp",
            &peer,
            &remote_child,
            "ROCKYPC",
            SidecarContextMode::DiffAndGoal,
            0,
            "",
        )
        .unwrap();

        let local_summary = sessions.store().summary(&local_child).unwrap().expect("local child summary");
        assert!(local_summary.archived, "displaced local sidecar must be archived when replaced by remote binding");

        // The user sent one of the remote sidecar's replies back to Main (quoted by `@handle`).
        let quoted = Item::Said {
            delivery: None,
            text: "Thoughts?".into(),
            about: vec![icebow_proto::Quote::sidecar("claude", "Use a mutex")],
            from: None,
            files: Vec::new(),
        };
        sessions.store().append_any(&parent, &quoted).unwrap();

        // Direct read_main from that remote child advances parent_seen_seq on the remote binding
        // and recognizes the sidecar's own quoted reply by its handle.
        let main_val =
            sessions.read_main_async(&parent, true, true, Some(&remote_child), Some("claude")).await.unwrap();
        assert_eq!(main_val["found"], true);
        let history = main_val["history"].to_string();
        assert!(history.contains("[Quoted your earlier reply]"), "{history}");
        let latest_seq = main_val["latest_seq"].as_u64().unwrap();
        assert!(latest_seq > 0);
        let updated = Sessions::remote_sidecar_binding_by_child(&sessions.shared, &parent, &remote_child)
            .unwrap()
            .expect("updated remote binding");
        assert_eq!(updated.parent_seen_seq, latest_seq);

        drop(host);
        let _ = std::fs::remove_dir_all(&home);
    }
}
