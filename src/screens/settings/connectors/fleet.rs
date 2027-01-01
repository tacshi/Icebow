//! Connected accounts and code hosts as one list across every paired computer, and which
//! sign-ins are still on their way to the others.

use std::collections::{BTreeMap, BTreeSet};

use icebow_proto::{ConnectorCredential, ConnectorStatus, ForgeKind, OAuthAppSummary, PluginForgeSummary};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    i18n::{tr_args_string, tr_string},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MergedForge {
    pub(super) kind: ForgeKind,
    pub(super) host: String,
    pub(super) account: String,
    pub(super) configured_on_primary: bool,
    pub(super) syncing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens::settings) struct MergedAccount {
    pub(super) id: String,
    pub(in crate::screens::settings) provider: String,
    pub(in crate::screens::settings) label: String,
    pub(super) scopes: Vec<String>,
    pub(super) scope_warnings: Vec<String>,
    pub(in crate::screens::settings) status: ConnectorStatus,
    pub(super) credential: ConnectorCredential,
    pub(super) secret_version: u64,
    pub(super) expires_at_ms: u64,
    pub(in crate::screens::settings) syncing: bool,
}

#[cfg(test)]
impl MergedAccount {
    pub(in crate::screens::settings) fn stub(
        provider: &str,
        label: &str,
        status: ConnectorStatus,
        syncing: bool,
    ) -> Self {
        Self {
            id: format!("{provider}:{label}"),
            provider: provider.to_owned(),
            label: label.to_owned(),
            scopes: Vec::new(),
            scope_warnings: Vec::new(),
            status,
            credential: ConnectorCredential::OAuth,
            secret_version: 0,
            expires_at_ms: 0,
            syncing,
        }
    }
}

/// Refreshes the GitHub/GitLab CLI sign-in probe for the primary connected host Connectors reads from.
pub(in crate::screens::settings) fn refresh_primary_forge_clis(desk: Desk) {
    if let Some(host) = desk.primary_connected_host() {
        host.refresh_forge_clis();
    }
}

pub(super) fn merged_forges(desk: Desk) -> Vec<MergedForge> {
    let cfg = desk.shared_config();
    let primary_home = desk.primary_host().filter(|h| h.connected()).map(|h| h.place().home().clone());
    let mut map: BTreeMap<String, (ForgeKind, String, u64)> = BTreeMap::new();
    for (host, entry) in &cfg.forges {
        if !entry.deleted {
            map.insert(
                host.clone(),
                (entry.kind, entry.account.clone(), if entry.has_secret { entry.secret_version } else { 0 }),
            );
        }
    }
    let hosts = desk.hosts();
    for h in &hosts {
        if !h.connected() {
            continue;
        }
        let Some(settings) = h.settings() else { continue };
        for f in settings.forge_connections {
            if cfg.forges.get(&f.host).is_some_and(|m| m.deleted) {
                continue;
            }
            let entry = map.entry(f.host).or_insert((f.kind, String::new(), 0));
            if entry.1.is_empty() && !f.account.is_empty() {
                entry.1 = f.account;
            }
            entry.2 = entry.2.max(f.secret_version);
        }
    }
    let mut out = Vec::with_capacity(map.len());
    for (host, (kind, account, target_v)) in map {
        let primary_ready = primary_home.as_ref().is_none_or(|ph| {
            hosts.iter().find(|h| h.place().home() == ph).and_then(|h| h.settings()).is_some_and(|s| {
                s.forge_connections.iter().any(|f| f.host == host && f.configured && f.secret_version >= target_v)
            })
        });
        let syncing = target_v > 0 && !primary_ready;
        out.push(MergedForge { kind, host, account, configured_on_primary: primary_ready, syncing });
    }
    out
}

pub(in crate::screens::settings) fn merged_accounts(desk: Desk) -> Vec<MergedAccount> {
    let cfg = desk.shared_config();
    let primary_home = desk.primary_host().filter(|h| h.connected()).map(|h| h.place().home().clone());
    let mut map: BTreeMap<String, (MergedAccount, u64)> = BTreeMap::new();
    for (id, entry) in &cfg.connectors {
        if !entry.deleted {
            map.insert(
                id.clone(),
                (
                    MergedAccount {
                        id: id.clone(),
                        provider: entry.provider.clone(),
                        label: entry.label.clone(),
                        scopes: entry.scopes.clone(),
                        scope_warnings: Vec::new(),
                        status: entry.status,
                        credential: entry.credential,
                        secret_version: entry.secret_version,
                        expires_at_ms: 0,
                        syncing: false,
                    },
                    entry.secret_version,
                ),
            );
        }
    }
    let hosts = desk.hosts();
    for h in &hosts {
        if !h.connected() {
            continue;
        }
        let Some(settings) = h.settings() else { continue };
        for acc in settings.connectors {
            if cfg.connectors.get(&acc.id).is_some_and(|m| m.deleted) {
                continue;
            }
            let entry = map.entry(acc.id.clone()).or_insert_with(|| {
                (
                    MergedAccount {
                        id: acc.id.clone(),
                        provider: acc.provider.clone(),
                        label: acc.label.clone(),
                        scopes: acc.scopes.clone(),
                        scope_warnings: acc.scope_warnings.clone(),
                        status: acc.status,
                        credential: acc.credential,
                        secret_version: acc.secret_version,
                        expires_at_ms: acc.expires_at_ms,
                        syncing: false,
                    },
                    acc.secret_version,
                )
            });
            if entry.0.scope_warnings.is_empty() && !acc.scope_warnings.is_empty() {
                entry.0.scope_warnings = acc.scope_warnings;
            }
            if acc.secret_version >= entry.1 {
                if entry.0.credential.is_oauth() && acc.credential.is_api_key() {
                    entry.0.credential = acc.credential;
                }
                if acc.status == ConnectorStatus::Connected {
                    entry.0.status = acc.status;
                }
                if !acc.scopes.is_empty() {
                    entry.0.scopes = acc.scopes;
                }
            }
            entry.1 = entry.1.max(acc.secret_version);
            entry.0.secret_version = entry.1;
            entry.0.expires_at_ms = entry.0.expires_at_ms.max(acc.expires_at_ms);
        }
    }
    let mut out = Vec::with_capacity(map.len());
    for (id, (mut acc, target_v)) in map {
        let primary_ready = primary_home.as_ref().is_none_or(|ph| {
            hosts
                .iter()
                .find(|h| h.place().home() == ph)
                .and_then(|h| h.settings())
                .is_some_and(|s| s.connectors.iter().any(|c| c.id == id && c.secret_version >= target_v))
        });
        acc.syncing = target_v > 0 && !primary_ready;
        out.push(acc);
    }
    out
}

pub(super) fn merged_apps(desk: Desk) -> BTreeMap<String, OAuthAppSummary> {
    let cfg = desk.shared_config();
    let mut map: BTreeMap<String, OAuthAppSummary> = BTreeMap::new();
    for (prov, entry) in &cfg.oauth_apps {
        if !entry.deleted {
            map.insert(
                prov.clone(),
                OAuthAppSummary {
                    provider: prov.clone(),
                    client_id: entry.client_id.clone(),
                    has_client_secret: entry.has_secret,
                    authorize_url: entry.authorize_url.clone(),
                    token_url: entry.token_url.clone(),
                    secret_version: entry.secret_version,
                },
            );
        }
    }
    for h in desk.hosts() {
        if !h.connected() {
            continue;
        }
        let Some(settings) = h.settings() else { continue };
        for app in settings.oauth_apps {
            if !cfg.oauth_apps.get(&app.provider).is_some_and(|m| m.deleted) {
                map.entry(app.provider.clone()).or_insert(app);
            }
        }
    }
    map
}

pub(super) fn builtin_ready_providers(desk: Desk) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for h in desk.hosts() {
        if !h.connected() {
            continue;
        }
        if let Some(settings) = h.settings() {
            for p in settings.builtin_oauth_providers {
                out.insert(p);
            }
        }
    }
    out
}

/// Why the browser sign-in `state` came back to a computer and did not finish, if it did.
pub(super) fn failed_sign_in(desk: Desk, state: &str) -> Option<String> {
    desk.hosts()
        .iter()
        .filter(|h| h.connected())
        .find_map(|h| h.settings().and_then(|mut settings| settings.failed_sign_ins.remove(state)))
}

/// Whether Icebow can open a browser sign-in for `provider` right now: either a sign-in app ships
/// with Icebow, or someone already registered one and it synced here.
pub(super) fn provider_ready(desk: Desk, provider: &str) -> bool {
    builtin_ready_providers(desk).contains(provider) || merged_apps(desk).contains_key(provider)
}

/// Plain "waiting for …" text naming the offline computers that still need the latest sign-in.
pub(super) fn waiting_text(desk: Desk) -> String {
    let names = desk.offline_computers();
    match names.as_slice() {
        [] => tr_string("settings.connectors.waiting_other"),
        [one] => tr_args_string("settings.connectors.waiting_for", &[("hosts", one)]),
        many => {
            let list = many.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
            tr_args_string("settings.connectors.waiting_for", &[("hosts", &list)])
        }
    }
}

pub(super) fn github_enabled(desk: Desk) -> bool {
    desk.primary_host()
        .map(|h| h.github_enabled())
        .unwrap_or_else(|| desk.hosts().iter().any(|h| h.connected() && h.github_enabled()))
}

/// Code hosts declared by enabled plugins across connected computers (deduped by host).
pub(super) fn plugin_forges(desk: Desk) -> Vec<PluginForgeSummary> {
    let mut seen: BTreeMap<String, PluginForgeSummary> = BTreeMap::new();
    for h in desk.hosts() {
        if !h.connected() {
            continue;
        }
        let Some(settings) = h.settings() else { continue };
        for plugin in settings.plugins {
            if !plugin.enabled {
                continue;
            }
            for forge in plugin.forges {
                let key = forge.host.trim().to_ascii_lowercase();
                if !key.is_empty() {
                    seen.entry(key).or_insert(forge);
                }
            }
        }
    }
    seen.into_values().collect()
}

/// Returns the enabled plugin forge whose connector provider id matches `provider`, if any.
pub(super) fn plugin_forge_for_provider(desk: Desk, provider: &str) -> Option<PluginForgeSummary> {
    let target = provider.trim().to_ascii_lowercase();
    if target.is_empty() {
        return None;
    }
    plugin_forges(desk).into_iter().find(|f| f.auth_provider.eq_ignore_ascii_case(&target))
}

pub(super) fn set_github_enabled_all(desk: Desk, on: bool) {
    let val = if on { "true" } else { "false" };
    for h in untracked(|| desk.hosts()) {
        if h.connected() {
            h.set("github", val);
        }
    }
}
