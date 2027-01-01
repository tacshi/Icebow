use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, MutexGuard},
};

use anyhow::{Result, bail};
use icebow_proto::{AGENT_AUTO, AgentOption, Cells, OptionKind, Shell, find_provider};

use super::{AGENT, COMMANDS, LOGINS, OFFERS, Probe, Setup};
use crate::{
    agent::{self, Login, TerminalLogin},
    host::shared::{Change, Settings},
    machine::terminals,
    projects,
};

impl Setup {
    pub(in crate::host) fn look_for_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.look(move || host.tell(Change::Settings));
        self.check(false);
        self.probe_agents();
    }

    /// Asks the agents again whether they are signed in, and those that said no what they offer.
    pub(in crate::host) fn check_agents(self: &Arc<Self>) {
        self.signed.notify_waiters();
        self.check(true);
        self.probe_agents();
    }

    /// Forces a fresh option/account/quota refresh for one known agent (e.g. after switching its
    /// install source or custom binary path).
    pub(in crate::host) fn refresh_agent(self: &Arc<Self>, id: &str) {
        self.agents.clear_runtime_state(Some(id));
        if let Some(name) = self.agents.name_of(id) {
            self.probes().remove(&name);
        }
        self.signed.notify_waiters();
        self.check(true);
        if let Some((name, command)) = self.agents.start(id) {
            self.probe(name, command, self.agents.env_of(id));
        }
    }

    /// Gets the release the person chose for Icebow's copy of agent `id` to run, and asks the agent
    /// again what it offers once what its copy runs changed, as the models it offers do with it.
    pub(in crate::host) fn pin_agent(self: &Arc<Self>, id: &str) {
        let (host, told, pinned) = (self.clone(), self.clone(), id.to_owned());
        self.agents.pin(id, move || told.tell(Change::Settings), move || host.refresh_agent(&pinned));
    }

    /// Forces a fresh option/account/quota refresh for all known agents (e.g. after toggling host
    /// install priority).
    pub(in crate::host) fn refresh_all_agents(self: &Arc<Self>) {
        self.agents.clear_runtime_state(None);
        self.probes().clear();
        self.signed.notify_waiters();
        self.check(true);
        let installed: Vec<(String, Vec<String>, BTreeMap<String, String>)> = self
            .agents
            .offers()
            .into_iter()
            .filter(|offer| offer.found)
            .filter_map(|offer| {
                let (name, command) = self.agents.start(&offer.id)?;
                Some((name, command, self.agents.env_of(&offer.id)))
            })
            .collect();
        for (name, command, env) in installed {
            self.probe(name, command, env);
        }
    }

    fn check(self: &Arc<Self>, again: bool) {
        let host = self.clone();
        self.agents.check(again, move || host.tell(Change::Settings));
    }

    /// Resolves a session's agent choice to the known agent whose account it works with: a known
    /// agent id, `auto`, or a profile that starts a known agent just as it is. A profile with its own
    /// environment or command may sign in to another account, so nothing known of the agent's quota
    /// is true of it.
    pub(super) fn known_id(&self, choice: &str) -> Option<String> {
        if self.agents.knows(choice) {
            return Some(choice.to_owned());
        }
        if let Some(profile) = self.profile(choice) {
            let base = profile.base_agent.filter(|base| self.agents.knows(base))?;
            let (_, command) = self.agents.start(&base)?;
            return (profile.env.is_empty() && profile.command == command).then_some(base);
        }
        if choice == AGENT_AUTO {
            let (name, _) = self.taking_by(choice)?;
            return self.agents.offers().into_iter().find(|offer| offer.found && offer.name == name).map(|o| o.id);
        }
        None
    }

    /// Returns the latest cached quota snapshot for `choice`, if known.
    pub(in crate::host) fn cached_agent_quota(&self, choice: &str) -> Option<icebow_proto::AgentQuota> {
        let id = self.known_id(choice)?;
        self.agents.cached_quota(&id)
    }

    /// Checks live quota for `choice` without sending an LLM prompt when supported.
    pub(in crate::host) async fn check_agent_quota(&self, choice: &str) -> Option<agent::QuotaOutcome> {
        let id = self.known_id(choice)?;
        let (outcome, changed) = self.agents.check_quota(&id).await?;
        if changed {
            self.tell(Change::Settings);
        }
        Some(outcome)
    }

    /// Records that the agent behind `choice` just hit a usage limit working with `model`, and
    /// broadcasts updated settings.
    pub(in crate::host) fn mark_agent_spent(&self, choice: &str, model: Option<&str>, until_ms: u64) {
        if let Some(id) = self.known_id(choice)
            && self.agents.mark_spent(&id, model, until_ms)
        {
            self.tell(Change::Settings);
        }
    }

    /// Triggers a debounced quota refresh for the agent behind `choice` (e.g. after a turn ends).
    pub(in crate::host) fn refresh_agent_quota(self: &Arc<Self>, choice: &str) {
        if let Some(id) = self.known_id(choice) {
            let host = self.clone();
            self.agents.refresh_quota(&id, move || host.tell(Change::Settings));
        }
    }

    pub(in crate::host) fn probe_agents(self: &Arc<Self>) {
        let choice = self.choice();
        let taking =
            self.taking_by(&choice).map(|(name, command)| (name, command, self.effective_agent_env_by(&choice)));
        let installed = self.agents.offers().into_iter().filter(|offer| offer.found);
        let others: Vec<_> = installed
            .filter_map(|offer| {
                let (name, command) = self.agents.start(&offer.id)?;
                Some((name, command, self.agents.env_of(&offer.id)))
            })
            .collect();
        let usual = taking.as_ref().map(|(name, _, _)| name.clone());
        for (name, command, env) in taking.into_iter().chain(others) {
            let probe = self.probes().get(&name).cloned();
            let again = match probe {
                None => !self.heard(&name),
                Some(Probe::Failed(_)) => usual.as_ref() == Some(&name) && !self.heard(&name),
                Some(Probe::SignedOut) => true,
                Some(Probe::Asking { .. } | Probe::Heard) => false,
            };
            if again {
                self.probe(name, command, env);
            }
        }
    }

    /// Whether the agent told Icebow before what it offers to choose and how it signs in.
    fn heard(&self, name: &str) -> bool {
        Settings::read(&self.shared, |s| {
            Ok(s.get(&format!("{OFFERS}{name}"))?.is_some() && s.get(&format!("{LOGINS}{name}"))?.is_some())
        })
        .unwrap_or(false)
    }

    /// Probes all enabled installed agents (or the specific agent matching `only`) immediately,
    /// awaiting completion so callers like `list_agents(refresh: true)` see fresh model options.
    pub(in crate::host) async fn probe_agents_now(self: &Arc<Self>, only: Option<&str>) {
        let disabled = self.disabled_agents();
        // Found among all that are enabled, the person's profiles too, as handles are told.
        let wanted = only.map(str::trim).filter(|s| !s.is_empty()).map(|wanted| {
            find_provider(self.enabled_agents(), wanted, |offer| (&offer.id, &offer.name)).map(|offer| offer.id)
        });
        let targets: Vec<(String, Vec<String>, BTreeMap<String, String>)> = self
            .agents
            .offers()
            .into_iter()
            .filter(|offer| {
                offer.found
                    && !disabled.contains(&offer.id)
                    && wanted.as_ref().is_none_or(|id| id.as_ref() == Some(&offer.id))
            })
            .filter_map(|offer| {
                let (name, command) = self.agents.start(&offer.id)?;
                Some((name, command, self.agents.env_of(&offer.id)))
            })
            .collect();
        let mut handles = Vec::with_capacity(targets.len());
        for (name, command, env) in targets {
            handles.push(self.probe_task(name, command, env));
        }
        for handle in handles {
            let _ = handle.await;
        }
    }

    fn probe(self: &Arc<Self>, name: String, command: Vec<String>, env: BTreeMap<String, String>) {
        drop(self.probe_task(name, command, env));
    }

    fn probe_task(
        self: &Arc<Self>,
        name: String,
        command: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> tokio::task::JoinHandle<()> {
        {
            let mut probes = self.probes();
            let signed_out = probes.get(&name).and_then(Probe::signed_in) == Some(false);
            probes.insert(name.clone(), Probe::Asking { signed_out });
        }
        let host = self.clone();
        tokio::spawn(async move {
            let folder = host.shared.home().join("probe");
            let _ = tokio::fs::create_dir_all(&folder).await;
            let said = agent::probe(&command, &folder, &env).await;
            let probe = match said {
                Ok(probed) => {
                    let _ = Settings::write(&host.shared, |s| {
                        s.set(&format!("{LOGINS}{name}"), &serde_json::to_string(&probed.logins).unwrap_or_default())?;
                        if !probed.options.is_empty() {
                            let key = format!("{OFFERS}{name}");
                            let existing: Vec<AgentOption> =
                                s.get(&key)?.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
                            let merged = merge_kept_options(existing, &probed.options);
                            s.set(&key, &serde_json::to_string(&merged).unwrap_or_default())?;
                        }
                        if !probed.commands.is_empty() {
                            s.set(
                                &format!("{COMMANDS}{name}"),
                                &serde_json::to_string(&probed.commands).unwrap_or_default(),
                            )?;
                        }
                        Ok(())
                    });
                    if probed.signed_in { Probe::Heard } else { Probe::SignedOut }
                }
                Err(why) => Probe::Failed(format!("{why:#}")),
            };
            host.probes().insert(name, probe);
            host.tell(Change::Settings);
        })
    }

    /// The ways an agent installed here signs in: those its ACP server offers in a terminal, run as
    /// it runs now, and one through a program of its own.
    pub(super) fn logins(&self, id: &str) -> Vec<Login> {
        let Some((name, server, prefer_global, cli_override)) = self.agents.start_with_cli_pref(id) else {
            return Vec::new();
        };
        let agent_env = self.agents.env_of(id);
        let kept = self.setting(&format!("{LOGINS}{name}"));
        let offered: Vec<TerminalLogin> = kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default();
        let run = |login: TerminalLogin| {
            let mut env = agent_env.clone();
            env.extend(login.env);
            Login { way: login.way, argv: server.iter().cloned().chain(login.args).collect(), env }
        };
        offered
            .into_iter()
            .map(run)
            .chain(agent::own_login(id, &server, prefer_global, cli_override.as_deref()))
            .collect()
    }

    /// Runs one way an agent signs in, in a terminal of its own; once it ends, however it went, the
    /// agent is asked again.
    pub(in crate::host) async fn sign_in(self: &Arc<Self>, id: &str, way: &str, size: Cells) -> Result<Shell> {
        let Some(mut login) = self.logins(id).into_iter().find(|login| login.way.id == way) else {
            bail!("That way to sign in is not offered on this computer.")
        };
        icebow_link::active_subprocess_env().apply_map(&mut login.env);
        let folder = projects::home_dir().unwrap_or_else(|| self.shared.home().to_path_buf());
        let (line, terminals) = (terminals::line_of(&login.argv, &login.env), self.terminals.clone());
        let (shell, ran) = tokio::task::spawn_blocking(move || terminals.run_private(&folder, size, &line)).await??;
        let (host, id) = (Arc::downgrade(self), id.to_owned());
        tokio::spawn(async move {
            let Ok(_) = ran.await else { return };
            let Some(host) = host.upgrade() else { return };
            host.check(true);
            host.signed.notify_waiters();
            if let Some((name, server)) = host.agents.start(&id) {
                host.probe(name, server, host.agents.env_of(&id));
            }
        });
        Ok(shell)
    }

    pub(super) fn probes(&self) -> MutexGuard<'_, HashMap<String, Probe>> {
        self.probes.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(in crate::host) fn install_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let (host, told) = (self.clone(), self.clone());
        let done = move || {
            host.tell(Change::Settings);
            host.probe_agents();
        };
        self.agents.install(id, move || told.tell(Change::Settings), done)
    }

    pub(in crate::host) async fn sign_out_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let name = self.agents.sign_out(id).await?;
        self.probes().insert(name, Probe::SignedOut);
        self.tell(Change::Settings);
        Ok(())
    }

    pub(in crate::host) async fn use_reset_ticket(self: &Arc<Self>, id: &str, ticket_id: Option<&str>) -> Result<()> {
        let _ = self.agents.use_reset_ticket(id, ticket_id).await?;
        self.tell(Change::Settings);
        Ok(())
    }

    pub(in crate::host) async fn uninstall_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let name = self.agents.uninstall(id).await?;
        self.probes().remove(&name);
        if self.choice() == id && self.agents.start(id).is_none() {
            let _ = self.unset_setting(AGENT);
        }
        self.tell(Change::Settings);
        if let Some((name, command)) = self.agents.start(id) {
            self.check(true);
            self.probe(name, command, self.agents.env_of(id));
        }
        Ok(())
    }

    pub(in crate::host) fn update_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.update(move || {
            let done = !host.agents.updating();
            host.tell(Change::Settings);
            if done {
                let host = host.clone();
                tokio::spawn(async move {
                    host.probe_agents_now(None).await;
                });
            }
        });
    }

    pub(in crate::host) fn keep_agents_up_to_date(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        self.agents.keep_up_to_date(move || {
            if let Some(host) = host.upgrade() {
                host.tell(Change::Settings);
            }
        });
    }
}

/// Merges incoming ACP config options with previously cached options so a degraded cold-start or
/// network/region-blocked payload that omits `Model` does not wipe the host's cached model,
/// effort, or tier-gated mode choices (such as Antigravity's `auto` mode). When `incoming` does
/// include a `Model` option, it replaces the cached list wholesale so model-dependent options stay
/// accurate.
pub(super) fn merge_kept_options(existing: Vec<AgentOption>, incoming: &[AgentOption]) -> Vec<AgentOption> {
    let incoming_has_model = incoming.iter().any(|opt| opt.kind() == Some(OptionKind::Model));
    if incoming_has_model {
        return incoming.to_vec();
    }
    let existing_had_model = existing.iter().any(|opt| opt.kind() == Some(OptionKind::Model));
    let incoming_has_effort = incoming.iter().any(|opt| opt.kind() == Some(OptionKind::Effort));
    let mut merged: Vec<AgentOption> = existing
        .iter()
        .filter(|opt| {
            let keep = opt.kind() == Some(OptionKind::Model)
                || (!incoming_has_effort && opt.kind() == Some(OptionKind::Effort));
            keep && !incoming.iter().any(|next| next.id == opt.id)
        })
        .cloned()
        .collect();
    for next in incoming {
        if existing_had_model
            && let Some(prev) = existing.iter().find(|opt| opt.id == next.id)
            && prev.choices.len() > next.choices.len()
            && next.choices.iter().all(|c| prev.choices.iter().any(|p| p.value == c.value))
        {
            let mut kept = prev.clone();
            if !next.current.is_empty() && kept.choices.iter().any(|c| c.value == next.current) {
                kept.current = next.current.clone();
            }
            merged.push(kept);
        } else {
            merged.push(next.clone());
        }
    }
    merged
}

/// Merges config options reported by a live session into the host's cached option catalog without
/// letting one session's active override (such as switching that session to `auto` or `plan` mode,
/// or running a different model with a different set of effort levels) overwrite the agent's
/// fresh-session `current` defaults or its default model's effort choices.
pub(super) fn merge_live_options(existing: Vec<AgentOption>, incoming: &[AgentOption]) -> Vec<AgentOption> {
    let mut merged = merge_kept_options(existing.clone(), incoming);
    let existing_model = existing
        .iter()
        .find(|opt| opt.kind() == Some(OptionKind::Model))
        .map(|opt| opt.current.as_str())
        .filter(|s| !s.is_empty());
    let incoming_model = incoming
        .iter()
        .find(|opt| opt.kind() == Some(OptionKind::Model))
        .map(|opt| opt.current.as_str())
        .filter(|s| !s.is_empty());
    let merged_has_existing_model = existing_model.is_some_and(|model| {
        merged
            .iter()
            .find(|opt| opt.kind() == Some(OptionKind::Model))
            .is_some_and(|opt| opt.choices.iter().any(|c| c.value == model))
    });
    let different_model = existing_model.is_some()
        && incoming_model.is_some()
        && existing_model != incoming_model
        && merged_has_existing_model;

    if different_model {
        // Effort levels belong to the model; when a live session is running a different model
        // than the host's default, keep the saved effort options unchanged so neither narrower
        // nor wider models overwrite the default model's choices.
        merged.retain(|opt| opt.kind() != Some(OptionKind::Effort));
        for prev in existing.iter().filter(|opt| opt.kind() == Some(OptionKind::Effort)) {
            merged.push(prev.clone());
        }
    }

    for option in &mut merged {
        if let Some(prev) = existing.iter().find(|opt| opt.id == option.id)
            && !prev.current.is_empty()
            && option.choices.iter().any(|choice| choice.value == prev.current)
        {
            option.current = prev.current.clone();
        }
    }
    merged
}
