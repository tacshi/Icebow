//! Whether an agent may consult a provider: the person asked for it, its settings allow it, or the
//! person is asked.

use std::{sync::Arc, time::Duration};

use anyhow::{Result, bail};
use icebow_proto::{
    AgentOffer, AgentTeamAccess, Choice, ChoiceKind, ConsultSidecar, ProviderHandle, Request, RequestDetail, SessionId,
    provider_handles, resolve_provider_handle,
};

use super::super::Sessions;
use crate::{agent::LONGEST_WAIT, host::asking::Reply};

/// Minimum approval window for `Ask`-gated autonomous consults (including `seconds: 0` background
/// consults so the approval card never expires after 1 second).
const CONSULT_APPROVAL_MIN_SECS: u64 = 90;

/// Authorization outcome for a `Call::Consult` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConsultAuth {
    /// Human-initiated (direct `@provider` or mid-sentence `@provider` in the person's turn).
    Human,
    /// Agent-initiated on an `Allowed` provider.
    AgentAllowed,
    /// Agent-initiated on an `Ask` provider and approved by the person.
    AgentApproved,
}

impl Sessions {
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

    pub(in crate::host::sessions) fn clear_user_consult_grants(&self, parent: &SessionId) {
        self.user_consult_grants.lock().unwrap_or_else(|e| e.into_inner()).remove(parent);
    }

    pub(super) fn grant_user_consult(&self, parent: &SessionId, keys: &[&str]) {
        let mut guard = self.user_consult_grants.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(parent.clone()).or_default();
        for key in keys {
            let norm = key.trim().trim_start_matches('@').to_ascii_lowercase();
            if !norm.is_empty() {
                entry.insert(norm);
            }
        }
    }

    fn take_user_consult_grant(&self, parent: &SessionId, keys: &[&str]) -> bool {
        let mut guard = self.user_consult_grants.lock().unwrap_or_else(|e| e.into_inner());
        let Some(set) = guard.get_mut(parent) else { return false };
        let matched = keys.iter().any(|k| {
            let norm = k.trim().trim_start_matches('@').to_ascii_lowercase();
            !norm.is_empty() && set.contains(&norm)
        });
        if matched {
            for k in keys {
                let norm = k.trim().trim_start_matches('@').to_ascii_lowercase();
                set.remove(&norm);
            }
            if set.is_empty() {
                guard.remove(parent);
            }
        }
        matched
    }

    pub(super) fn allowed_consult_alternatives(&self, skip_id: &str) -> String {
        let enabled = self.setup.enabled_agents();
        let pairs = Self::enabled_provider_handles(&enabled);
        let mut allowed = Vec::new();
        let mut asking = Vec::new();
        for (offer, handle) in pairs {
            if offer.id == skip_id
                || offer.signed_in == Some(false)
                || offer.quota.as_ref().is_some_and(icebow_proto::AgentQuota::is_spent)
                || offer.team_access == AgentTeamAccess::ManualOnly
            {
                continue;
            }
            if offer.team_access == AgentTeamAccess::Ask {
                asking.push(format!("@{} ({}, asks first)", handle.handle, offer.name));
            } else {
                allowed.push(format!("@{} ({})", handle.handle, offer.name));
            }
        }
        allowed.extend(asking);
        if allowed.is_empty() {
            "No other allowed provider is enabled on this computer.".to_owned()
        } else {
            format!("Allowed alternatives: {}.", allowed.join(", "))
        }
    }

    /// Resolves `(id, display_name, team_access)` for a provider query when checking autonomous
    /// `consult` access — also checking uninstalled known agents and raw synced IDs so cross-host
    /// consults enforce synced team restrictions even when the provider is only installed on a peer.
    fn resolve_consult_team_access(&self, query: &str, remote: bool) -> Result<(String, String, AgentTeamAccess)> {
        if !remote {
            let (offer, _) = self.resolve_enabled_provider(query)?;
            return Ok((offer.id, offer.name, offer.team_access));
        }
        let settings = self.setup.settings();
        let handles = provider_handles(settings.agents.iter().map(|a| (a.id.as_str(), a.name.as_str())));
        if let Some(matched) = resolve_provider_handle(query, &handles)
            && let Some(offer) = settings.agents.iter().find(|a| a.id == matched.agent_id)
        {
            return Ok((offer.id.clone(), offer.name.clone(), offer.team_access));
        }
        let trimmed = query.trim().trim_start_matches('@');
        let access = self.setup.team_access_of(trimmed);
        Ok((trimmed.to_owned(), trimmed.to_owned(), access))
    }

    /// Checks whether an autonomous `consult` may proceed immediately (`Ok(true)`), needs
    /// interactive approval (`Ok(false)`), or must be refused (`Err`).
    pub(super) fn check_consult_access(
        &self,
        provider_id: &str,
        provider_name: &str,
        access: AgentTeamAccess,
        approved_by_person: bool,
    ) -> Result<bool> {
        match access {
            AgentTeamAccess::Allowed => Ok(true),
            AgentTeamAccess::ManualOnly => bail!(
                "{provider_name} is set to manual-only and cannot be consulted by agents. {}",
                self.allowed_consult_alternatives(provider_id)
            ),
            AgentTeamAccess::Ask if approved_by_person => Ok(true),
            AgentTeamAccess::Ask => Ok(false),
        }
    }

    /// Enforces per-provider [`AgentTeamAccess`] for autonomous `consult` calls (`agent_peer` or
    /// `req.from_agent`), refusing `ManualOnly` immediately and pausing for the person's approval on
    /// `Ask`. Human `@provider` consults (including mid-sentence `@provider` mentions from the
    /// person's current turn) bypass this gate completely.
    pub(super) async fn ensure_consult_allowed(
        self: &Arc<Self>,
        req: &ConsultSidecar,
        agent_peer: bool,
        target_computer: Option<&str>,
    ) -> Result<ConsultAuth> {
        if !agent_peer && !req.from_agent {
            return Ok(ConsultAuth::Human);
        }
        let (provider_id, provider_name, access) =
            self.resolve_consult_team_access(&req.agent, target_computer.is_some())?;
        if let Some(ref parent) = req.session
            && self.take_user_consult_grant(parent, &[&provider_id, &provider_name, &req.agent])
        {
            return Ok(ConsultAuth::Human);
        }
        let remote_preapproved = req.approved_by_person && req.remote_parent.is_some();
        if self.check_consult_access(&provider_id, &provider_name, access, remote_preapproved)? {
            return Ok(if remote_preapproved { ConsultAuth::AgentApproved } else { ConsultAuth::AgentAllowed });
        }
        let Some(ref parent) = req.session else {
            bail!("{provider_name} asks for your approval in Teams and cannot be consulted unattended.");
        };
        self.approve_agent_consult(parent, &provider_name, target_computer, &req.text, req.wait_seconds).await?;
        Ok(ConsultAuth::AgentApproved)
    }

    async fn approve_agent_consult(
        self: &Arc<Self>,
        parent: &SessionId,
        provider_name: &str,
        target_computer: Option<&str>,
        text: &str,
        wait_seconds: Option<u64>,
    ) -> Result<()> {
        static CONSULT_APPROVALS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let req_id = format!("consult-{}", CONSULT_APPROVALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let title = match target_computer {
            Some(computer) => format!("Consult {provider_name} on {computer}?"),
            None => format!("Consult {provider_name}?"),
        };
        let preview: String = text.trim().chars().take(600).collect();
        let request = Request {
            id: req_id.clone(),
            title,
            what: (!preview.is_empty()).then_some(preview),
            choices: vec![
                Choice { id: "allow".into(), name: "Allow".into(), kind: ChoiceKind::AllowOnce },
                Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
            ],
            plan: None,
            questions: Vec::new(),
            details: vec![RequestDetail {
                label: "Reason".into(),
                text: format!("{provider_name} asks for your approval in Teams"),
            }],
            errand: None,
            url: None,
        };
        let secs = wait_seconds.unwrap_or(0).clamp(CONSULT_APPROVAL_MIN_SECS, LONGEST_WAIT);
        match self.ask_person(parent, request, Duration::from_secs(secs)).await? {
            Reply::Chose(choice) if choice == "allow" => Ok(()),
            Reply::Chose(_) => bail!("The person declined consulting {provider_name}."),
            Reply::Expired => bail!("Approval to consult {provider_name} expired after {secs}s."),
            Reply::Ended => bail!("Approval to consult {provider_name} was cancelled."),
        }
    }
}
