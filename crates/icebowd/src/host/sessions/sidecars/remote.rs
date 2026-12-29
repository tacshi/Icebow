//! Cross-host `@provider` sidecar dispatch, peer proxying, and unified mention/reset handlers.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{
    Call, ConsultSidecar, HostId, Item, MissedMirror, SessionId, SessionState, SidecarContextMode, SidecarMirror,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{
    super::Sessions,
    MAX_SIDECAR_INJECT_CHARS,
    local::{BoundSidecar, MAX_CONSULT_WAIT_SECS, SidecarBinding, repo_branch_base},
    truncate_chars,
};
use crate::{
    files,
    host::shared::{Change, Screen, Settings, Shared},
};

const REMOTE_DISPATCH_TIMEOUT: Duration = Duration::from_secs(30);
const REMOTE_READ_TIMEOUT: Duration = Duration::from_secs(12);
const REMOTE_LIST_TIMEOUT: Duration = Duration::from_secs(5);
const REMOTE_MENTION_TIMEOUT: Duration = Duration::from_millis(1_500);
const REMOTE_MIRROR_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_MIRROR_REPOS: usize = 4;

fn missed_one(name: &str, why: &str) -> MissedMirror {
    MissedMirror { name: name.to_owned(), why: why.to_owned() }
}

impl Sessions {
    /// `context` with what the sidecar has no current copy of said first.
    fn context_with_missed(missed: &[MissedMirror], context: Option<String>) -> Option<String> {
        let parts: Vec<String> = missed.iter().map(files::bundle::told_missed).chain(context).collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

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
                     last_diff_hash, remote_host, remote_child_id, remote_computer, report_turn
                 )
                 VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7, ?8, 0)
                 ON CONFLICT (parent_session_id, role) DO UPDATE SET
                     child_session_id = 0,
                     parent_seen_seq = excluded.parent_seen_seq,
                     context_mode = excluded.context_mode,
                     last_diff_hash = excluded.last_diff_hash,
                     remote_host = excluded.remote_host,
                     remote_child_id = excluded.remote_child_id,
                     remote_computer = excluded.remote_computer,
                     report_turn = 0",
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
                icebow_proto::ForgeKind::Gitea | icebow_proto::ForgeKind::Plugin | icebow_proto::ForgeKind::Unknown => {
                    return None;
                }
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
        from_person: bool,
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
                if from_person {
                    self.grant_user_consult(parent, &[&offer.id, &offer.name, &handle.handle]);
                }
                blocks.push(format!(
                    "[Note: The user mentioned @{} ({}, agent_id: \"{}\"). No sidecar thread exists for it yet \u{2014} \
                     call `consult` with `agent: \"{}\"` if they want you to get input from it.]",
                    handle.handle, offer.name, offer.id, offer.id
                ));
            } else if let Some(host_id) = effective_remote_hint {
                if from_person {
                    self.grant_user_consult(parent, &[trimmed]);
                }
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
    /// cross-host peer sidecars. Clears the parent session's synced composer draft on successful
    /// human composer consults (`!agent_peer && req.wait_seconds.is_none()`).
    pub(in crate::host) async fn consult_sidecar_async(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        screen: Screen,
        agent_peer: bool,
    ) -> Result<Value> {
        let started = tokio::time::Instant::now();
        let target_peer = self.resolve_target_peer(req)?;
        let auth = self.ensure_consult_allowed(req, agent_peer, target_peer.as_ref().map(|(_, c)| c.as_str())).await?;
        let mut effective = req.clone();
        effective.from_agent = !matches!(auth, super::local::ConsultAuth::Human);
        effective.approved_by_person =
            req.approved_by_person || matches!(auth, super::local::ConsultAuth::AgentApproved);
        if matches!(auth, super::local::ConsultAuth::AgentApproved)
            && let Some(wait_secs) = effective.wait_seconds
        {
            effective.wait_seconds = Some(wait_secs.saturating_sub(started.elapsed().as_secs()));
        }
        let value = if let Some((peer_id, peer_computer)) = target_peer {
            self.consult_remote_sidecar(&effective, &peer_id, &peer_computer, screen).await?
        } else if let Some(wait_secs) = effective.wait_seconds {
            self.consult_sidecar_wait(&effective, screen, wait_secs).await?
        } else {
            let sessions_bg = Arc::clone(self);
            let req_owned = effective.clone();
            tokio::task::spawn_blocking(move || sessions_bg.consult_sidecar(&req_owned, screen)).await??
        };
        if !agent_peer
            && req.wait_seconds.is_none()
            && let Some(ref parent) = req.session
        {
            let _ = self.clear_draft(parent);
        }
        Ok(value)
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

        let (parent, mut existing_remote, mut initial_context, mut sync_plan, remote_repos, folders) = {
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
                        sessions_bg.prepare_followup_for_binding(&binding, None, Some(req_owned.context_mode), true)?;
                    Ok((parent, Some(binding.child), None, sync, remote_repos, folders))
                } else {
                    let pack = sessions_bg.build_sidecar_context_pack(&parent, req_owned.context_mode, &folders, true);
                    Ok((parent, None, Some(pack), None, remote_repos, folders))
                }
            })
            .await??
        };

        let home = self.shared.home().to_path_buf();
        let own_host = icebow_link::own_host(&home);
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());

        let diff_unchanged =
            existing_remote.is_some() && sync_plan.as_ref().is_some_and(|s| s.next_diff_hash.is_none());
        let (remote_mirrors, missed) = self
            .prepare_remote_mirrors(&parent, &folders, peer_id, &own_name, existing_remote.as_ref(), diff_unchanged)
            .await;

        let remote_context = if let Some(ref sync) = sync_plan {
            (!sync.addon.is_empty()).then(|| sync.addon.clone())
        } else {
            initial_context.as_ref().and_then(|(ctx, _, _)| (!ctx.is_empty()).then(|| ctx.clone()))
        };
        let remote_context = Self::context_with_missed(&missed, remote_context);

        let forwarded = ConsultSidecar {
            session: None,
            agent: req.agent.clone(),
            model: req.model.clone(),
            effort: req.effort.clone(),
            access: req.access,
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
            remote_mirrors,
            remote_missed: missed,
            from_agent: req.from_agent,
            approved_by_person: req.approved_by_person,
            report: false,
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
            let (fresh_pack, fresh_folders) = tokio::task::spawn_blocking(move || -> Result<_> {
                let folders = sessions_bg.folders(&parent_clone)?;
                let pack = sessions_bg.build_sidecar_context_pack(&parent_clone, mode, &folders, true);
                Ok((pack, folders))
            })
            .await??;
            let (fresh_mirrors, missed) =
                self.prepare_remote_mirrors(&parent, &fresh_folders, peer_id, &own_name, None, false).await;
            let retry_context =
                Self::context_with_missed(&missed, (!fresh_pack.0.is_empty()).then(|| fresh_pack.0.clone()));
            let retry_call = ConsultSidecar {
                remote_child: None,
                remote_context: retry_context,
                remote_mirrors: fresh_mirrors,
                remote_missed: missed,
                ..forwarded
            };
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

        let state_str = invoked["state"].as_str().unwrap_or("");
        let recovering = invoked["recovering"].as_bool().unwrap_or(false);
        let report_turn =
            invoked["sidecar_invoked"]["turn"].as_u64().or_else(|| invoked["turns"].as_u64()).unwrap_or(1);
        let stale_done = state_str == "done" && invoked["turns"].as_u64().is_some_and(|t| t < report_turn);
        let still_pending = matches!(state_str, "running" | "waiting")
            || (state_str == "stopped" && recovering)
            || stale_done
            || state_str.is_empty();
        if req.report && still_pending {
            let wait_state = if state_str == "waiting" { SessionState::Waiting } else { SessionState::Running };
            self.arm_remote_sidecar_return(super::returns::RemoteReturnWatch {
                parent,
                role: agent_id,
                handle: handle.clone(),
                peer_id: peer_id.clone(),
                peer_computer: peer_computer.to_owned(),
                child: child_id,
                report_turn,
            });
            invoked["auto_return"] = json!(true);
            invoked["note"] = json!(Self::auto_return_note(&handle, wait_state));
        } else {
            self.cancel_remote_sidecar_watch(&parent, &agent_id);
            let _ = Self::set_sidecar_report_turn(&self.shared, &parent, &agent_id, 0);
        }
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
            BoundSidecar::Local { key, child } => {
                let val = self.read_local_sidecar_child(&key, &child, include_history)?;
                if val["found"].as_bool() == Some(true)
                    && val["state"].as_str() == Some("done")
                    && let Some(turns) = val["turns"].as_u64()
                {
                    self.disarm_sidecar_return_if_read(parent, &key, Some(&child), turns);
                }
                Ok(val)
            }
            BoundSidecar::Remote { key, host, computer, child, .. } => {
                let home = self.shared.home().to_path_buf();
                let computer_label = if computer.is_empty() { Self::peer_display_name(&home, &host) } else { computer };
                let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
                let mut val = crate::vouch::ask_timeout(
                    &home,
                    &host,
                    own_name,
                    Call::ReadSidecar {
                        session: parent.clone(),
                        agent: key.clone(),
                        include_history,
                        child: Some(child),
                    },
                    REMOTE_READ_TIMEOUT,
                )
                .await
                .with_context(|| format!("Could not reach {computer_label} to read @{query}."))?;
                if val["found"].as_bool() == Some(true)
                    && val["state"].as_str() == Some("done")
                    && let Some(turns) = val["turns"].as_u64()
                {
                    self.disarm_sidecar_return_if_read(parent, &key, None, turns);
                }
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

    fn remote_parent_of(&self, child: &SessionId) -> Result<Option<(HostId, SessionId)>> {
        let home = self.shared.home();
        let own_host = icebow_link::own_host(home);
        let found = self.store().summary(child)?.and_then(|s| {
            let role = s.role?;
            let host = role.parent_host?;
            (own_host.as_ref() != Some(&host)).then_some((host, role.parent))
        });
        Ok(found)
    }

    /// Unified handler for `Call::ReadMainDiff` (both local sidecars and cross-host proxying).
    pub(in crate::host) async fn read_main_diff_async(
        self: &Arc<Self>,
        child_or_parent: &SessionId,
        file: Option<String>,
        project: Option<u32>,
        turn: Option<u64>,
        direct: bool,
    ) -> Result<Value> {
        if direct {
            return self.read_main_diff_direct(child_or_parent, file, project, turn).await;
        }
        if let Some((parent_host, parent_id)) = self.remote_parent_of(child_or_parent)? {
            let home = self.shared.home().to_path_buf();
            let computer = Self::peer_display_name(&home, &parent_host);
            let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
            let primary = crate::vouch::ask_timeout(
                &home,
                &parent_host,
                own_name.clone(),
                Call::ReadMainDiff { session: parent_id.clone(), file: file.clone(), project, turn, direct: true },
                REMOTE_READ_TIMEOUT,
            )
            .await;
            return match primary {
                Ok(val) => Ok(val),
                Err(_) => {
                    // Backward-compatible fallback for older parent daemons without `sessions.readMainDiff`.
                    let mut fallback = crate::vouch::ask_timeout(
                        &home,
                        &parent_host,
                        own_name,
                        Call::Patch { session: parent_id, turn, all_turns: turn.is_none(), project, file },
                        REMOTE_READ_TIMEOUT,
                    )
                    .await
                    .with_context(|| format!("Could not reach {computer} to read the main session diff."))?;
                    fallback["found"] = json!(true);
                    Ok(fallback)
                }
            };
        }
        let Some(parent) = self.resolve_local_sidecar_parent(child_or_parent)? else {
            return Ok(json!({
                "found": false,
                "message": "This session is not a sidecar bound to a main session.",
            }));
        };
        self.read_main_diff_direct(&parent, file, project, turn).await
    }

    /// Unified handler for `Call::ReadMainFile` (both local sidecars and cross-host proxying).
    pub(in crate::host) async fn read_main_file_async(
        self: &Arc<Self>,
        child_or_parent: &SessionId,
        path: String,
        start_line: Option<u32>,
        end_line: Option<u32>,
        direct: bool,
    ) -> Result<Value> {
        if direct {
            return self.read_main_file_direct(child_or_parent, &path, start_line, end_line);
        }
        if let Some((parent_host, parent_id)) = self.remote_parent_of(child_or_parent)? {
            let home = self.shared.home().to_path_buf();
            let computer = Self::peer_display_name(&home, &parent_host);
            let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
            let primary = crate::vouch::ask_timeout(
                &home,
                &parent_host,
                own_name.clone(),
                Call::ReadMainFile {
                    session: parent_id.clone(),
                    path: path.clone(),
                    start_line,
                    end_line,
                    direct: true,
                },
                REMOTE_READ_TIMEOUT,
            )
            .await;
            return match primary {
                Ok(val) => Ok(val),
                Err(_) => {
                    // Backward-compatible fallback for older parent daemons without `sessions.readMainFile`.
                    let mut fallback = crate::vouch::ask_timeout(
                        &home,
                        &parent_host,
                        own_name,
                        Call::ReadFile { session: parent_id, path },
                        REMOTE_READ_TIMEOUT,
                    )
                    .await
                    .with_context(|| format!("Could not reach {computer} to read a file from the main session."))?;
                    fallback["found"] = json!(true);
                    Ok(fallback)
                }
            };
        }
        let Some(parent) = self.resolve_local_sidecar_parent(child_or_parent)? else {
            return Ok(json!({
                "found": false,
                "message": "This session is not a sidecar bound to a main session.",
            }));
        };
        self.read_main_file_direct(&parent, &path, start_line, end_line)
    }

    /// Unified handler for `Call::BrowseMainFiles` (both local sidecars and cross-host proxying).
    pub(in crate::host) async fn browse_main_files_async(
        self: &Arc<Self>,
        child_or_parent: &SessionId,
        path: Option<String>,
        query: Option<String>,
        direct: bool,
    ) -> Result<Value> {
        if direct {
            return self.browse_main_files_direct(child_or_parent, path, query).await;
        }
        if let Some((parent_host, parent_id)) = self.remote_parent_of(child_or_parent)? {
            let home = self.shared.home().to_path_buf();
            let computer = Self::peer_display_name(&home, &parent_host);
            let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
            let primary = crate::vouch::ask_timeout(
                &home,
                &parent_host,
                own_name.clone(),
                Call::BrowseMainFiles {
                    session: parent_id.clone(),
                    path: path.clone(),
                    query: query.clone(),
                    direct: true,
                },
                REMOTE_READ_TIMEOUT,
            )
            .await;
            return match primary {
                Ok(val) => Ok(val),
                Err(_) => {
                    // Backward-compatible fallback for older parent daemons.
                    let call = if let Some(q) = query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                        Call::Find { session: Some(parent_id), projects: Vec::new(), query: q.to_owned() }
                    } else {
                        Call::BrowseFiles {
                            path: None,
                            session: Some(parent_id),
                            show_hidden: false,
                            sort: icebow_proto::BrowseSort::Name,
                        }
                    };
                    let mut fallback =
                        crate::vouch::ask_timeout(&home, &parent_host, own_name, call, REMOTE_READ_TIMEOUT)
                            .await
                            .with_context(|| {
                                format!("Could not reach {computer} to browse the main session's files.")
                            })?;
                    fallback["found"] = json!(true);
                    Ok(fallback)
                }
            };
        }
        let Some(parent) = self.resolve_local_sidecar_parent(child_or_parent)? else {
            return Ok(json!({
                "found": false,
                "message": "This session is not a sidecar bound to a main session.",
            }));
        };
        self.browse_main_files_direct(&parent, path, query).await
    }

    /// Answers `Call::SidecarMirrorBase` on the remote peer: reports matching local repositories,
    /// any existing mirror worktree HEAD for `child`, and known commit SHAs (`have`) so the parent
    /// host can produce tiny incremental git bundles.
    pub(in crate::host) fn sidecar_mirror_base(
        &self,
        _parent: &SessionId,
        child: Option<&SessionId>,
        repos: &[String],
        names: &[String],
    ) -> Result<Value> {
        let projects = self.store().projects().unwrap_or_default();
        let existing_mirrors = child.map(|id| self.sidecar_mirrors(id)).unwrap_or_default();

        let mut results = Vec::new();
        for (idx, repo_key) in repos.iter().enumerate() {
            let mut have: Vec<String> = Vec::new();
            let mut mirror_head: Option<String> = None;

            let existing = names.get(idx).and_then(|name| existing_mirrors.iter().find(|m| &m.name == name));
            if let Some(mirror) = existing {
                let tips = files::bundle::collect_repo_have_tips(&mirror.path);
                mirror_head = tips.first().cloned();
                for sha in tips {
                    if !have.contains(&sha) {
                        have.push(sha);
                    }
                }
            }

            let local_repo = (!repo_key.trim().is_empty())
                .then(|| {
                    projects
                        .iter()
                        .find(|p| p.canonical_repo_key().as_deref().is_some_and(|k| k.eq_ignore_ascii_case(repo_key)))
                        .map(|p| PathBuf::from(&p.path))
                })
                .flatten();
            let has_local = local_repo.as_deref().is_some_and(files::is_repository);
            if let Some(ref local) = local_repo
                && files::is_repository(local)
            {
                for sha in files::bundle::collect_repo_have_tips(local) {
                    if !have.contains(&sha) {
                        have.push(sha);
                    }
                }
            }

            results.push(json!({
                "repo_key": repo_key,
                "has_local": has_local,
                "mirror_head": mirror_head,
                "have": have,
            }));
        }
        Ok(json!({ "repos": results }))
    }

    /// Probes the peer for known commit SHAs, packs minimal incremental git bundles + uncommitted
    /// patches for the parent session's git folders, and uploads them to the peer. Never fails a
    /// `@provider` consult — any error or unsupported older peer gracefully falls back to Layer 1+2.
    /// Also returns a line for each repository the sidecar has no current copy of, to be told it.
    async fn prepare_remote_mirrors(
        self: &Arc<Self>,
        parent: &SessionId,
        folders: &[PathBuf],
        peer_id: &HostId,
        own_name: &str,
        existing_child: Option<&SessionId>,
        diff_unchanged: bool,
    ) -> (Vec<SidecarMirror>, Vec<MissedMirror>) {
        let projects = self.store().projects().unwrap_or_default();
        let mut repo_targets: Vec<(PathBuf, String, String)> = Vec::new();
        for folder in folders {
            if !files::is_repository(folder) {
                continue;
            }
            let path_str = folder.to_string_lossy();
            let repo_key = projects
                .iter()
                .find(|p| p.path == path_str.as_ref())
                .and_then(|p| p.canonical_repo_key())
                .or_else(|| self.forge.detect_remote(folder).and_then(|r| Self::canonical_repo_key_from_remote(&r)))
                .unwrap_or_default();
            let name =
                folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".to_owned());
            repo_targets.push((folder.clone(), repo_key, name));
            if repo_targets.len() >= MAX_MIRROR_REPOS {
                break;
            }
        }
        if repo_targets.is_empty() {
            return (Vec::new(), Vec::new());
        }

        let home = self.shared.home().to_path_buf();
        let repo_keys: Vec<String> = repo_targets.iter().map(|(_, k, _)| k.clone()).collect();
        // Named before any repository is skipped below, so a repository keeps its name whichever
        // of the others are sent with it.
        let folder_names: Vec<String> = repo_targets.iter().map(|(_, _, n)| n.clone()).collect();
        let names = files::bundle::distinct_mirror_names(&folder_names);
        for (target, name) in repo_targets.iter_mut().zip(&names) {
            target.2.clone_from(name);
        }
        let probe = crate::vouch::ask_timeout(
            &home,
            peer_id,
            own_name.to_owned(),
            Call::SidecarMirrorBase { parent: parent.clone(), child: existing_child.cloned(), repos: repo_keys, names },
            REMOTE_MIRROR_PROBE_TIMEOUT,
        )
        .await;
        let Ok(probe_val) = probe else {
            // Peer may be an older Icebow version without mirror support; gracefully degrade.
            let asked = if existing_child.is_some() { repo_targets.as_slice() } else { &[] };
            let unsaid = "this computer did not say which copies it has";
            return (Vec::new(), asked.iter().map(|(_, _, name)| missed_one(name, unsaid)).collect());
        };
        let peer_infos = probe_val["repos"].as_array().cloned().unwrap_or_default();

        let peer_door = icebow_client::Host::Linked {
            home: icebow_link::other(&home, peer_id),
            code: None,
            name: own_name.to_owned(),
        };
        let stage_root = files::bundle::allocate_mirror_stage(&home, &parent.0);

        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            let mut missed = Vec::new();
            for (idx, (folder, repo_key, name)) in repo_targets.into_iter().enumerate() {
                let peer_info = peer_infos.get(idx);
                let mirror_head = peer_info.and_then(|v| v["mirror_head"].as_str()).map(str::to_owned);
                let have: Vec<String> = peer_info
                    .and_then(|v| v["have"].as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default();

                let current_head = match files::git_output(&folder, &["rev-parse", "--verify", "HEAD"]) {
                    Some(h) => h,
                    None => {
                        missed.push(missed_one(&name, "it has no commit yet"));
                        continue;
                    }
                };
                // Skip uploading when the follow-up turn's diff & HEAD are already synced in the mirror.
                if diff_unchanged && mirror_head.as_deref() == Some(current_head.as_str()) {
                    continue;
                }

                let stage = stage_root.join(format!("r{idx}"));
                let packed = match files::bundle::pack_incremental(
                    &folder,
                    &stage,
                    &have,
                    files::bundle::MAX_MIRROR_BUNDLE_BYTES,
                ) {
                    Ok(p) if !p.skipped_too_large => p,
                    Ok(_) => {
                        let _ = std::fs::remove_dir_all(&stage);
                        missed.push(missed_one(&name, "it is too large to copy"));
                        continue;
                    }
                    Err(why) => {
                        crate::host_log!("sidecar mirror pack skipped for {}: {why:#}", folder.display());
                        let _ = std::fs::remove_dir_all(&stage);
                        missed.push(missed_one(&name, "it could not be packed"));
                        continue;
                    }
                };

                let mut to_upload: Vec<PathBuf> = Vec::new();
                let has_bundle = if let Some(ref b) = packed.bundle {
                    to_upload.push(b.clone());
                    true
                } else {
                    false
                };
                let has_patch = if let Some(ref p) = packed.patch {
                    to_upload.push(p.clone());
                    true
                } else {
                    false
                };

                let uploaded = if to_upload.is_empty() {
                    Ok(Vec::new())
                } else {
                    icebow_client::attach_ids(&peer_door, &to_upload).map_err(anyhow::Error::msg)
                };
                let _ = std::fs::remove_dir_all(&stage);
                let uploaded = match uploaded {
                    Ok(u) => u,
                    Err(why) => {
                        crate::host_log!("sidecar mirror upload failed for {}: {why:#}", folder.display());
                        missed.push(missed_one(&name, "it could not be sent"));
                        continue;
                    }
                };

                let mut cursor = 0usize;
                let (bundle_id, bundle_name) = if has_bundle {
                    let pair = uploaded.get(cursor).cloned();
                    cursor += 1;
                    match pair {
                        Some((id, fname)) => (Some(id), Some(fname)),
                        None => {
                            missed.push(missed_one(&name, "it could not be sent"));
                            continue;
                        }
                    }
                } else {
                    (None, None)
                };
                let (patch_id, patch_name) = if has_patch {
                    match uploaded.get(cursor).cloned() {
                        Some((id, fname)) => (Some(id), Some(fname)),
                        None => {
                            missed.push(missed_one(&name, "it could not be sent"));
                            continue;
                        }
                    }
                } else {
                    (None, None)
                };

                let base = repo_branch_base(&folder);
                out.push(SidecarMirror {
                    repo_key,
                    name,
                    head: packed.head,
                    base,
                    bundle_id,
                    bundle_name,
                    patch_id,
                    patch_name,
                });
            }
            let _ = std::fs::remove_dir_all(&stage_root);
            (out, missed)
        })
        .await
        .unwrap_or_default()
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
            managed: false,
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

    #[tokio::test]
    async fn parent_workspace_tools_read_live_diff_file_and_browse_safely() {
        let root = std::env::temp_dir().join(format!("icebow-sidecar-ws-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        let repo = root.join("repo");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();

        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("src/main.rs"), "fn line1() {}\nfn line2() {}\nfn line3() {}\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "initial"]);

        // Create feature branch with committed edit + untracked file.
        git(&["checkout", "-q", "-b", "w-feat"]);
        std::fs::write(
            repo.join("src/main.rs"),
            "fn line1() {}\nfn line2_updated() {}\nfn line3() {}\nfn line4() {}\n",
        )
        .unwrap();
        git(&["add", "src/main.rs"]);
        git(&["commit", "-q", "-m", "update line2"]);
        std::fs::write(repo.join("src/new_mod.rs"), "pub fn brand_new() {}\n").unwrap();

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

        let project_id = sessions.project_at(&repo.to_string_lossy()).unwrap();
        let project = sessions.store().projects().unwrap().into_iter().find(|p| p.id == project_id).unwrap();
        let ev = sessions
            .store()
            .start("Main work", "Ready", &[project], Taken { agent: "Antigravity", choice: "agy", hops: 0 }, None)
            .unwrap();
        let icebow_proto::Event::Session { session, .. } = ev else { panic!("expected session") };
        let parent = session.id;

        // 1. read_main_diff returns branch commit + untracked file even when tracked tree is clean.
        let diff_all = sessions.read_main_diff_async(&parent, None, None, None, true).await.unwrap();
        assert_eq!(diff_all["found"], true);
        let folder0 = &diff_all["folders"][0];
        assert_eq!(folder0["branch"], "w-feat");
        assert!(folder0["commits"].as_array().unwrap().iter().any(|c| c.as_str().unwrap().contains("update line2")));
        assert!(folder0["diff"].as_str().unwrap().contains("line2_updated"));
        assert!(folder0["diff"].as_str().unwrap().contains("brand_new"));

        // 2. read_main_diff for a single untracked file returns its contents.
        let diff_one =
            sessions.read_main_diff_async(&parent, Some("src/new_mod.rs".into()), None, None, true).await.unwrap();
        assert!(diff_one["folders"][0]["diff"].as_str().unwrap().contains("pub fn brand_new()"));

        // 3. read_main_file with line range slices cleanly.
        let file_slice =
            sessions.read_main_file_async(&parent, "src/main.rs".into(), Some(2), Some(3), true).await.unwrap();
        assert_eq!(file_slice["found"], true);
        assert_eq!(file_slice["content"], "2: fn line2_updated() {}\n3: fn line3() {}");

        // 4. browse_main_files lists directories, supports query search, and rejects path traversal.
        let browsed = sessions.browse_main_files_async(&parent, Some("src".into()), None, true).await.unwrap();
        assert_eq!(browsed["found"], true);
        let entry_names: Vec<&str> =
            browsed["entries"].as_array().unwrap().iter().filter_map(|e| e["name"].as_str()).collect();
        assert!(entry_names.contains(&"main.rs") && entry_names.contains(&"new_mod.rs"), "{entry_names:?}");

        let searched = sessions.browse_main_files_async(&parent, None, Some("new_mod".into()), true).await.unwrap();
        assert_eq!(searched["found"], true);
        assert!(searched["matches"].to_string().contains("new_mod.rs"), "{searched}");

        let escaped = sessions.browse_main_files_async(&parent, Some("..".into()), None, true).await;
        assert!(escaped.is_err(), "browse_main_files must reject parent directory traversal");

        // 5. sidecar_mirror_base reports local repo tips when canonical key matches.
        let base_probe = sessions.sidecar_mirror_base(&parent, None, &["".into()], &["repo".into()]).unwrap();
        assert_eq!(base_probe["repos"].as_array().unwrap().len(), 1);

        drop(host);
        let _ = std::fs::remove_dir_all(&root);
    }
}
