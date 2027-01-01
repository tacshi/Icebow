use std::{future::Future, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{
    AgentModelChoice, AgentTeamAccess, Cells, Computer, DeviceId, GitAct, HostId, HostSettings, ProjectId, Request,
    SessionId, SessionState, SessionSummary, Shell, StepDetail,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{Awaited, CallerAnswer, Host, Screen, Settings, Setup, devices, sessions::ShownWait, shared::Tallied};

/// What the settings agents changed are kept under, to be undone, and how many changes are.
const SETTINGS_CHANGE: &str = "settings-change:";
const MOST_CHANGES: usize = 50;

impl Host {
    pub(crate) fn take_team_place(&self, session: &SessionId) -> Result<Tallied> {
        self.sessions.take_team_place(session)
    }

    pub(crate) async fn check_team_place(&self, session: &SessionId, place: &Tallied) -> Result<()> {
        self.sessions.check_team_place(session, place).await
    }

    pub(super) fn export_connector_secrets(
        &self,
        forges: &[String],
        oauth_apps: &[String],
        accounts: &[String],
        plugins: &[icebow_proto::PluginSecretRef],
        webhook_inboxes: &[String],
    ) -> icebow_proto::ConnectorSecretBundle {
        icebow_proto::ConnectorSecretBundle {
            forges: self.forges.export_secrets(forges),
            oauth_apps: self.connectors.export_app_secrets(oauth_apps),
            accounts: self.connectors.export_account_secrets(accounts),
            plugins: self.plugins.export_secrets(plugins),
            webhook_inboxes: self.plugins.export_webhook_inboxes(webhook_inboxes),
        }
    }

    pub(super) fn import_connector_secrets(&self, bundle: &icebow_proto::ConnectorSecretBundle) -> Result<bool> {
        let mut imported = false;
        imported |= self.forges.import_secrets(&bundle.forges)?;
        imported |= self.connectors.import_app_secrets(&bundle.oauth_apps)?;
        imported |= self.connectors.import_account_secrets(&bundle.accounts)?;
        imported |= self.plugins.import_secrets(&bundle.plugins)?;
        imported |= self.plugins.import_webhook_inboxes(&bundle.webhook_inboxes)?;
        if imported {
            self.plugins.notify_connector_changed(None);
            self.shared.tell(super::Change::Settings);
        }
        Ok(imported)
    }

    pub(crate) fn asker_team_context(
        &self,
        session: &SessionId,
        target_here: bool,
    ) -> (Option<SessionId>, Option<HostId>, Option<String>) {
        self.sessions.asker_team_context(session, target_here)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn register_team_child(
        &self,
        parent: &SessionId,
        target_host: &HostId,
        child: &SessionId,
        computer: &str,
        title: &str,
        agent_id: &str,
        agent_name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        branch: Option<&str>,
        task: Option<u32>,
    ) {
        self.sessions.register_team_child(
            parent,
            target_host,
            child,
            computer,
            title,
            agent_id,
            agent_name,
            model,
            effort,
            branch,
            task,
        );
    }

    /// The task `id` of the team of `asker`, for a session it is about to start.
    pub(crate) async fn task_to_hand(&self, asker: &SessionId, id: u32) -> Result<icebow_proto::TeamTask> {
        self.sessions.task_to_hand(asker, id).await
    }

    /// Takes `task` for `asker` while it starts a session for it. Gives the task as it is now.
    pub(crate) async fn take_task(
        &self,
        asker: &SessionId,
        task: &icebow_proto::TeamTask,
    ) -> Result<icebow_proto::TeamTask> {
        self.sessions.take_task(asker, task).await
    }

    /// Puts a task that was `taken` back to how it `was`, for no session was started for it.
    pub(crate) async fn give_back_task(
        &self,
        asker: &SessionId,
        was: &icebow_proto::TeamTask,
        taken: &icebow_proto::TeamTask,
    ) {
        self.sessions.give_back_task(asker, was, taken).await;
    }

    /// Follows an errand of `asker`, so that what comes of it reaches each session once.
    pub(crate) fn awaits(&self, asker: &SessionId, to: Option<&SessionId>) -> Arc<Awaited> {
        self.sessions.awaits(asker, to)
    }

    pub(crate) fn active_teams(&self) -> Result<Vec<icebow_proto::TeamSnapshot>> {
        self.sessions.active_teams()
    }

    pub(crate) fn team_snapshot_for(
        &self,
        session: &SessionId,
        since_post: Option<u64>,
    ) -> Result<Option<icebow_proto::TeamSnapshot>> {
        self.sessions.query_team_snapshot(session, since_post)
    }

    pub(crate) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        self.sessions.summary(session)
    }

    pub(crate) fn hops(&self, session: &SessionId) -> Result<u32> {
        self.sessions.hops(session)
    }

    pub(crate) fn attended(&self, session: &SessionId) -> bool {
        self.sessions.attended(session)
    }

    pub(crate) fn was_stopped(&self, session: &SessionId) -> bool {
        self.sessions.was_stopped(session)
    }

    pub(crate) fn step(&self, session: &SessionId, text: &str) {
        self.sessions.step(session, text);
    }

    pub(crate) fn step_detail(&self, session: &SessionId, text: &str, detail: Option<StepDetail>, update: bool) {
        self.sessions.step_detail(session, text, detail, update);
    }

    pub(crate) fn set_job_busy(&self, session: &SessionId, text: Option<String>) {
        self.sessions.set_job_busy(session, text);
    }

    /// Shows that the agent of `session` waits for the command its timeline calls `label`, until
    /// what this returns is dropped.
    pub(crate) fn shows_wait(&self, session: &SessionId, label: &str) -> ShownWait<'_> {
        self.sessions.shows_wait(session, label)
    }

    pub(crate) fn record_spawned(&self, session: &SessionId, item: icebow_proto::Item) {
        self.sessions.record_spawned(session, item);
    }

    /// Keeps `made`, what the change of the settings card `id` changed, for as long as it is among the
    /// last ones.
    pub(crate) fn keep_settings_change(&self, id: &str, made: &str) -> Result<()> {
        Settings::write(&self.shared, |s| {
            s.set(&format!("{SETTINGS_CHANGE}{id}"), made)?;
            let mut kept: Vec<String> = s.under(SETTINGS_CHANGE)?.into_iter().map(|(key, _)| key).collect();
            // Their ids begin with when they were made.
            kept.sort();
            kept.iter().rev().skip(MOST_CHANGES).try_for_each(|old| s.unset(old))
        })
    }

    pub(crate) fn settings_change(&self, id: &str) -> Result<Option<String>> {
        Settings::read(&self.shared, |s| s.get(&format!("{SETTINGS_CHANGE}{id}")))
    }

    pub(crate) fn forget_settings_change(&self, id: &str) -> Result<()> {
        Settings::write(&self.shared, |s| s.unset(&format!("{SETTINGS_CHANGE}{id}")))
    }

    pub(crate) fn record_child(&self, parent: &SessionId, host: &HostId, child: &SessionId) {
        let _ = self.shared.store().add_child(parent, host, child);
    }

    pub(crate) fn track_errand(&self, parent: &SessionId) -> Tallied {
        self.pushes.track_errand(parent)
    }

    pub(crate) fn reject_if_sidecar(&self, session: &SessionId, tool: &str) -> Result<()> {
        if let Some(summary) = self.sessions.summary(session)?
            && let Some(sidecar) = summary.role
        {
            bail!("Sidecar `@{}` cannot call `{tool}`.", sidecar.handle);
        }
        Ok(())
    }

    /// Does something to a session's repository for the person, while no agent works there, and
    /// answers with how its repositories stand then.
    pub(in crate::host) async fn git_act(&self, session: &SessionId, at: u32, act: GitAct) -> Result<Value> {
        self.reject_if_read_only_role(session, "git.act")?;
        let known = self.sessions.summary(session)?.context("That session is no longer on this host.")?;
        self.shared.store().stays_here(session)?;
        if matches!(known.state, SessionState::Running | SessionState::Waiting) {
            bail!("It is still working. Stop it first, or wait for it to finish.")
        }
        if known.archived {
            bail!("This session is archived. Bring it back first.")
        }
        let folder = self.git.folder(session, at)?;
        let _lock = match &act {
            // What is committed already is all these take.
            GitAct::Push | GitAct::OpenPull { .. } => None,
            _ => Some(self.sessions.lock_files(vec![folder.clone()])?),
        };
        let takes_or_brings = matches!(act, GitAct::Discard { .. } | GitAct::Stash | GitAct::Unstash);
        let done = self.git.act(session, &folder, act).await;
        let checkouts = self.git.checkouts(session).await?;
        self.sessions.work_changed(session, at, takes_or_brings && done.is_ok(), &checkouts).await;
        // Whoever asked is told the whole of why.
        let opened = done.map_err(|why| anyhow!("{why:#}"))?;
        if let Some(link) = &opened {
            self.ci.link_pr_for_session(session, link, Some(&folder), None);
        }
        Ok(json!({ "session": session, "checkouts": checkouts, "pull": opened }))
    }

    pub(crate) fn reject_if_read_only_role(&self, session: &SessionId, tool: &str) -> Result<()> {
        self.sessions.reject_if_read_only_role(session, tool)
    }

    pub(crate) fn raise_with_overrides(
        &self,
        session: &SessionId,
        request: Request,
    ) -> Result<oneshot::Receiver<CallerAnswer>> {
        self.sessions.raise_with_overrides(session, request)
    }

    pub(crate) fn agent_model_choice(&self) -> AgentModelChoice {
        self.setup.agent_model_choice()
    }

    pub(crate) fn team_access_map(&self) -> std::collections::HashMap<String, AgentTeamAccess> {
        self.setup.team_access_map()
    }

    pub(crate) async fn team_allowed_agents(&self, session: &SessionId) -> std::collections::HashSet<String> {
        self.sessions.team_allowed_agents_async(session).await
    }

    pub(crate) async fn probe_agents_now(&self, only: Option<&str>) {
        self.setup.probe_agents_now(only).await;
    }

    pub(crate) fn program(&self) -> Option<PathBuf> {
        self.sessions.program()
    }

    /// Gives `what` to the session's agent, so that no other session here uses it until its turn
    /// ends, waiting up to `wait` seconds while another holds it; what the sessions it works for
    /// (`asking`) hold is its own too. Says how it stands, in words for the agent, with this
    /// computer's load now so the agent can judge whether to start heavy work.
    pub(crate) async fn claim(
        &self,
        session: &SessionId,
        what: &str,
        why: &str,
        wait: u64,
        asking: &[SessionId],
    ) -> Result<String> {
        let told = self.claims.claim(session, what, why, wait, asking).await?;
        let setup = Arc::clone(&self.setup);
        let load = tokio::task::spawn_blocking(move || Self::load_now(&setup)).await.ok().flatten();
        Ok(match load {
            Some(load) => format!("{told}\n\n{load}"),
            None => told,
        })
    }

    /// This computer's load now, in words for an agent.
    fn load_now(setup: &Setup) -> Option<String> {
        crate::agent::load_now(&setup.machine(), setup.resources().as_ref())
    }

    /// Asks the person to unlock this computer for the session's agent, waiting up to `wait` seconds
    /// until they have. Says how it stands, in words for the agent.
    pub(crate) async fn need_unlocked(&self, session: &SessionId, why: &str, wait: u64) -> Result<String> {
        self.unlocks.need(session, why, wait).await
    }

    /// Lets go of what the session's agent claimed: `what`, or else all of it.
    pub(crate) fn release_claim(&self, session: &SessionId, what: Option<&str>) -> Result<String> {
        self.claims.release(session, what)
    }

    pub(crate) fn shell_folder(&self, session: Option<&SessionId>, chosen: &[ProjectId]) -> Result<PathBuf> {
        self.sessions.shell_folder(session, chosen)
    }

    pub(crate) fn canvases_for(&self, session: Option<&SessionId>) -> Result<Vec<icebow_proto::Canvas>> {
        self.sessions.canvases_for(session)
    }

    pub(crate) async fn run(&self, session: &SessionId, command: &str, size: Cells, screen: Screen) -> Result<Shell> {
        self.sessions.run(session, command, size, screen).await
    }

    /// Runs one way an agent signs in, in a terminal of its own.
    pub(crate) async fn sign_in(&self, agent: &str, way: &str, size: Cells) -> Result<Shell> {
        self.setup.sign_in(agent, way, size).await
    }

    pub(crate) fn inbox(&self, session: &SessionId) -> Result<PathBuf> {
        self.results.inbox(session)
    }

    pub(crate) fn serves(&self, port: u16) -> bool {
        self.results.serves(port) || self.jobs.serves(port) || self.github.serves(port)
    }

    pub(crate) fn allows_tunnels(&self) -> bool {
        self.setup.allow_tunnels()
    }

    pub(crate) fn active_agent_load(&self) -> std::collections::HashMap<String, usize> {
        self.setup.active_agent_load()
    }

    pub(crate) fn settings(&self) -> HostSettings {
        let mut s = self.setup.settings();
        s.supports_plugins = true;
        s.plugins = self.plugins.list();
        s.built_in_plugins = self.plugins.built_in_catalog();
        s.rex_hosts = self.rex.statuses();
        s.web = self.browsers.door();
        s.schedules = Some(self.schedules.all().unwrap_or_default());
        s
    }

    pub(crate) fn settings_for(&self, screen: Screen) -> HostSettings {
        let mut s = self.settings();
        if screen == Screen::Elsewhere {
            s.proxy.url = icebow_proto::ProxySettings::redact_url(&s.proxy.url);
            s.relays = icebow_proto::ProxySettings::redact_url(&s.relays);
            if let Some(embedded) = s.tailscale.embedded.as_mut()
                && let Some(url) = embedded.control_url.as_mut()
            {
                *url = icebow_proto::ProxySettings::redact_url(url);
            }
        }
        s
    }

    pub(crate) fn relays(&self) -> Option<String> {
        self.setup.relays()
    }

    pub(crate) fn proxy(&self) -> icebow_proto::ProxySettings {
        self.setup.proxy()
    }

    pub(crate) fn relays_changed(&self) -> Arc<tokio::sync::Notify> {
        self.pairing.relays_changed()
    }

    /// Who opens Icebow here in a browser, and where.
    pub(crate) fn browsers(&self) -> &devices::Browsers {
        &self.browsers
    }

    pub(crate) fn linked(&self, linked: icebow_link::Linked) {
        self.pairing.linked(linked);
    }

    pub(crate) fn unlinked(&self) {
        self.pairing.unlinked();
    }

    pub(crate) fn poll_tailscale(&self) {
        self.pairing.poll_tailscale();
    }

    pub(crate) fn tsnet(&self) -> Arc<icebow_link::TsnetSupervisor> {
        self.pairing.tsnet()
    }

    pub(crate) fn sync_tsnet_listener(&self, relays: &icebow_link::Relays) {
        self.pairing.sync_tsnet_listener(relays);
    }

    pub(crate) async fn tailscale_for_switch(&self) -> (Vec<std::net::IpAddr>, Option<String>, Vec<String>) {
        self.pairing.tailscale_for_switch().await
    }

    pub(crate) fn sync_reach_to_peers(&self) {
        self.pairing.sync_reach_to_peers();
    }

    pub(crate) fn whereabouts(&self) -> Option<impl Future<Output = Option<Vec<String>>> + Send + 'static> {
        self.pairing.whereabouts()
    }

    pub(crate) fn watch_reach(&self) -> Option<tokio::sync::watch::Receiver<Vec<String>>> {
        self.pairing.watch_reach()
    }

    pub(crate) fn present(&self, device: &DeviceId, came: bool) {
        self.pairing.present(device, came);
    }

    pub(crate) fn trusts(&self, device: &DeviceId) -> bool {
        self.pairing.trusts(device)
    }

    pub(crate) fn trust_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        self.pairing.trust_device(device, name)
    }

    pub(crate) fn computers(&self) -> Vec<Computer> {
        self.pairing.computers()
    }

    pub(crate) fn unasked(&self, computer: &HostId) -> bool {
        self.pairing.unasked(computer)
    }

    pub(crate) fn set_unasked(&self, computer: &HostId, unasked: bool) -> Result<()> {
        self.pairing.set_unasked(computer, unasked)
    }

    pub(crate) fn moves_unasked(&self, computer: &HostId) -> bool {
        self.pairing.moves_unasked(computer)
    }

    pub(crate) fn set_moves_unasked(&self, computer: &HostId, unasked: bool) -> Result<()> {
        self.pairing.set_moves_unasked(computer, unasked)
    }

    /// The teammate `member` that `lead` may have move, as its team knows it.
    pub(crate) fn teammate_to_move(&self, lead: &SessionId, member: &SessionId) -> Result<icebow_proto::TeamMember> {
        self.sessions.teammate_to_move(lead, member)
    }

    pub(crate) fn running_jobs(&self) -> Vec<icebow_proto::JobSummary> {
        self.jobs.running_summaries()
    }

    pub(crate) fn resources(&self) -> Option<icebow_proto::MachineResources> {
        self.setup.resources()
    }

    pub(crate) fn remember_peer_info(
        &self,
        computer: &HostId,
        system: &str,
        machine: &icebow_proto::MachineInfo,
        last_seen_ms: u64,
    ) {
        self.pairing.remember_peer_info(computer, system, machine, last_seen_ms);
    }

    pub(crate) fn cached_peer_info(&self, computer: &HostId) -> Option<devices::CachedPeerInfo> {
        self.pairing.cached_peer_info(computer)
    }

    /// Current checkout folders of `session` (including any worktree checkouts it works in directly).
    pub(crate) fn session_folders(&self, session: &SessionId) -> Vec<String> {
        self.shared
            .store()
            .folders(session)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    /// Canonical project metadata for each folder of `session`, resolving worktrees to their origin
    /// project when indexed and synthesizing lightweight entries for ad-hoc folders.
    pub(crate) fn session_projects(&self, session: &SessionId) -> Vec<icebow_proto::Project> {
        let store = self.shared.store();
        let Some(summary) = store.summary(session).ok().flatten() else { return Vec::new() };
        let indexed = store.projects().unwrap_or_default();
        summary
            .project_paths
            .into_iter()
            .map(|path| {
                let target = std::path::Path::new(&path);
                if let Some(found) = indexed.iter().find(|p| crate::projects::matches_checkout(p.path.as_ref(), target))
                {
                    return found.clone();
                }
                let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
                let repository = crate::files::is_repository(target);
                icebow_proto::Project {
                    id: icebow_proto::ProjectId(String::new()),
                    name,
                    path,
                    repository,
                    branch: None,
                    github: false,
                    github_repo: None,
                    forge: None,
                    forge_host: None,
                    forge_repo: None,
                    added_ms: 0,
                    logo: None,
                    managed: false,
                }
            })
            .collect()
    }

    /// Resolves a client-supplied [`icebow_proto::PluginActionItem`] pointer into the host-filled
    /// JSON `item` passed to `plugin.action` (or expanded by a declarative action template).
    pub(super) async fn resolve_action_item(&self, item: &icebow_proto::PluginActionItem) -> Result<Value> {
        use icebow_proto::{ForgeKind, GitHubDetail, GitHubKind, MAX_ACTION_TEXT_BYTES, PluginActionItem};
        match item {
            PluginActionItem::Reply { session, turn } => {
                let Some(found) = self.shared.store().reply_for_turn(session, *turn)? else {
                    bail!("That session is no longer on this host.");
                };
                let (found_turn, raw_text) = found.reply.context("That reply is no longer on this host.")?;
                let (text, cut) = super::plugins::cut_utf8_bytes(&raw_text, MAX_ACTION_TEXT_BYTES);
                let mut obj = json!({
                    "session": session.0,
                    "turn": found_turn,
                    "text": text,
                });
                if cut {
                    obj["cut"] = json!(true);
                }
                Ok(obj)
            }
            PluginActionItem::Selection { session, text, path } => {
                if self.shared.store().summary(session)?.is_none() {
                    bail!("That session is no longer on this host.");
                }
                if text.trim().is_empty() {
                    bail!("Selected text cannot be empty.");
                }
                let (kept, cut) = super::plugins::cut_utf8_bytes(text, MAX_ACTION_TEXT_BYTES);
                let mut obj = json!({
                    "session": session.0,
                    "text": kept,
                });
                if let Some(p) = path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    obj["path"] = json!(p);
                }
                if cut {
                    obj["cut"] = json!(true);
                }
                Ok(obj)
            }
            PluginActionItem::File { session, path } => {
                let (display_path, content) = self.results.read_file_for_action(session, path)?;
                let mut obj = json!({
                    "session": session.0,
                    "path": display_path,
                });
                if let Some((text, cut)) = content {
                    obj["text"] = json!(text);
                    if cut {
                        obj["cut"] = json!(true);
                    }
                }
                Ok(obj)
            }
            PluginActionItem::Diff { session, path, turn, all_turns, project } => {
                let (patch, cut) = self.results.diff_for_action(session, path, *turn, *all_turns, *project).await?;
                let mut obj = json!({
                    "session": session.0,
                    "path": path,
                    "patch": patch,
                });
                if cut {
                    obj["cut"] = json!(true);
                }
                Ok(obj)
            }
            PluginActionItem::Pull { project, number } => {
                let GitHubDetail::Pull(detail) = self.github.detail(project, GitHubKind::PullRequest, *number).await?
                else {
                    bail!("That item is not a pull request.");
                };
                let summary = &detail.summary;
                let host = if !summary.forge_host.is_empty() {
                    summary.forge_host.as_str()
                } else {
                    match summary.forge {
                        ForgeKind::GitHub => "github.com",
                        ForgeKind::GitLab => "gitlab.com",
                        ForgeKind::Bitbucket => "bitbucket.org",
                        ForgeKind::Codeberg => "codeberg.org",
                        _ => "",
                    }
                };
                Ok(json!({
                    "forge": summary.forge.as_str(),
                    "host": host,
                    "repo": summary.repo,
                    "number": summary.number,
                    "title": summary.title,
                    "url": summary.url,
                    "head_sha": summary.head_sha,
                }))
            }
        }
    }
}
