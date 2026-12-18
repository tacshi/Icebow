//! The small labels on plugin rows that say what a plugin adds and what it needs.

use icebow_proto::{BuiltInPlugin, ConnectorStatus, PluginAuthSpec};
use nsh_base::theme;
use nsh_core::{color::rgb, prelude::*};

use crate::{
    desk::Desk,
    screens::settings::connectors::{MergedAccount, merged_accounts},
    ui::{Corner, Ink, Type, corner, ink, label},
};

use super::fleet::{MergedPlugin, format_platforms_label, merged_built_ins};

pub(super) fn built_in_capability_pills(p: &BuiltInPlugin) -> Vec<AnyElement> {
    let mut pills: Vec<AnyElement> = Vec::new();
    for prefix in &p.sources {
        pills.push(capability_badge(format!("@{prefix}:"), Some(0x16A34A)).into_element());
    }
    for cmd in &p.commands {
        pills.push(capability_badge(format!("/{cmd}"), Some(0x3B82F6)).into_element());
    }
    for canvas in &p.canvases {
        pills.push(capability_badge(format!("Stage: {canvas}"), Some(0xD97706)).into_element());
    }
    if !p.tools.is_empty() {
        let unit = if p.tools.len() == 1 { "tool" } else { "tools" };
        pills.push(capability_badge(format!("{} {unit}", p.tools.len()), Some(0x8B5CF6)).into_element());
    }
    if !p.skills.is_empty() {
        let unit = if p.skills.len() == 1 { "skill" } else { "skills" };
        pills.push(capability_badge(format!("{} {unit}", p.skills.len()), Some(0x0D9488)).into_element());
    }
    if !p.schedules.is_empty() {
        let unit = if p.schedules.len() == 1 { "schedule" } else { "schedules" };
        pills.push(capability_badge(format!("{} {unit}", p.schedules.len()), None).into_element());
    }
    for connector in &p.connectors {
        pills.push(connector_badge(connector).into_element());
    }
    if !p.secrets.is_empty() {
        pills.push(capability_badge("Needs a secret".to_owned(), None).into_element());
    }
    if let Some(plat_label) = format_platforms_label(&p.platforms) {
        pills.push(capability_badge(plat_label, None).into_element());
    }
    pills
}

/// Live connection state of a single connector required by a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ConnectorReadiness {
    Connected(String),
    Syncing,
    NeedsReauth,
    NotConnected,
}

pub(super) fn connector_display_label(auth: &PluginAuthSpec) -> &str {
    if auth.label.is_empty() { &auth.provider } else { &auth.label }
}

/// Summarizes whether any synced account satisfies `provider` across paired computers.
pub(super) fn connector_status(provider: &str, accounts: &[MergedAccount]) -> ConnectorReadiness {
    let mut syncing = false;
    let mut needs_reauth = false;
    for acc in accounts {
        if !acc.provider.eq_ignore_ascii_case(provider.trim()) {
            continue;
        }
        if acc.syncing {
            syncing = true;
        } else if matches!(acc.status, ConnectorStatus::NeedsReauth | ConnectorStatus::Error) {
            needs_reauth = true;
        } else {
            return ConnectorReadiness::Connected(acc.label.clone());
        }
    }
    if syncing {
        ConnectorReadiness::Syncing
    } else if needs_reauth {
        ConnectorReadiness::NeedsReauth
    } else {
        ConnectorReadiness::NotConnected
    }
}

/// Names the Settings → Connectors account an uninstalled plugin signs in with.
pub(super) fn connector_badge(label: &str) -> impl IntoElement {
    capability_badge(format!("Uses {label} connector"), None)
}

fn status_pill(text_str: String, bg: fn() -> AdaptiveColor, fg: fn() -> AdaptiveColor) -> View {
    view()
        .px_2()
        .py_0p5()
        .rounded(|| corner(Corner::Small))
        .bg(bg)
        .child(label(SharedString::from(text_str), Type::Micro).font_weight(FontWeight::MEDIUM).text_color(fg))
}

pub(super) fn capability_badge(text_str: String, hex: Option<u32>) -> View {
    let shared = SharedString::from(text_str);
    let base = view().px_2().py_0p5().rounded(|| corner(Corner::Small));
    match hex {
        Some(c) => base
            .bg(move || rgb(c).opacity(0.13))
            .child(label(shared, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(move || rgb(c))),
        None => base
            .bg(|| theme().muted)
            .child(label(shared, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(|| theme().muted_foreground)),
    }
}

/// The labels on an installed plugin's row: where it runs, what it adds, and what it needs.
pub(super) fn installed_badges(desk: Desk, item: ReadSignal<MergedPlugin>) -> impl IntoElement {
    let built_ins = move || merged_built_ins(desk);
    dynamic(move || {
        let m = item.get();
        let p = &m.canonical;
        let mut pills: Vec<AnyElement> = Vec::new();
        if let Some(ref host_name) = m.local_only_host {
            pills.push(capability_badge(format!("Only on {host_name}"), None).into_element());
        } else if !m.divergence_note.is_empty() {
            let tint = if m.any_error {
                Some(0xDC2626)
            } else if m.any_installing || m.any_secret_syncing {
                Some(0xD97706)
            } else {
                None
            };
            pills.push(capability_badge(m.divergence_note.clone(), tint).into_element());
        }
        if let Some(plat_label) = format_platforms_label(&m.platforms) {
            pills.push(capability_badge(plat_label, None).into_element());
        }
        if p.enabled && m.any_installed {
            for src in &p.sources {
                pills.push(capability_badge(format!("@{}:", src.prefix), Some(0x16A34A)).into_element());
            }
            for cmd in &p.commands {
                pills.push(capability_badge(format!("/{}", cmd.name), Some(0x3B82F6)).into_element());
            }
            for canvas in &p.canvases {
                pills.push(capability_badge(format!("Stage: {canvas}"), Some(0xD97706)).into_element());
            }
            if !p.tools.is_empty() {
                let unit = if p.tools.len() == 1 { "tool" } else { "tools" };
                pills.push(capability_badge(format!("{} {unit}", p.tools.len()), Some(0x8B5CF6)).into_element());
            }
            if !p.skills.is_empty() {
                let unit = if p.skills.len() == 1 { "skill" } else { "skills" };
                pills.push(capability_badge(format!("{} {unit}", p.skills.len()), Some(0x0D9488)).into_element());
            }
            if !p.schedules.is_empty() {
                let unit = if p.schedules.len() == 1 { "schedule" } else { "schedules" };
                pills.push(capability_badge(format!("{} {unit}", p.schedules.len()), None).into_element());
            }
        } else if let Some(catalog_entry) = built_ins().into_iter().find(|b| b.id == p.id) {
            pills.extend(built_in_capability_pills(&catalog_entry));
            if !p.secrets.is_empty() {
                pills.pop();
            }
        }
        if p.enabled && m.any_installed && !p.auth.is_empty() {
            let accounts = merged_accounts(desk);
            for auth in &p.auth {
                let name = connector_display_label(auth);
                let pill = match connector_status(&auth.provider, &accounts) {
                    ConnectorReadiness::Connected(_) => {
                        status_pill(format!("{name} connected"), || ink(Ink::LiveWash), || ink(Ink::Live))
                    }
                    ConnectorReadiness::Syncing => {
                        status_pill(format!("{name} syncing"), || ink(Ink::AttentionWash), || ink(Ink::AttentionText))
                    }
                    ConnectorReadiness::NeedsReauth => {
                        status_pill(format!("Reconnect {name}"), || ink(Ink::AttentionWash), || ink(Ink::AttentionText))
                    }
                    ConnectorReadiness::NotConnected => {
                        status_pill(format!("Needs {name}"), || ink(Ink::AttentionWash), || ink(Ink::AttentionText))
                    }
                };
                pills.push(pill.into_element());
            }
        }
        if !p.secrets.is_empty() {
            let all_set = p.secrets.iter().all(|s| s.configured);
            let text = if all_set { "Secret set".to_owned() } else { "Needs a secret".to_owned() };
            pills.push(capability_badge(text, None).into_element());
        }
        let any_update =
            m.hosts.iter().find_map(|h| h.summary.as_ref().and_then(|s| s.update.as_ref())).or(p.update.as_ref());
        if let Some(upd) = any_update {
            let text = if upd.modified_locally {
                format!("Bundled v{} available", upd.available_version)
            } else {
                format!("Update v{}", upd.available_version)
            };
            pills.push(capability_badge(text, None).into_element());
        }
        if pills.is_empty() {
            return view().into_element();
        }
        view().flex_row().flex_wrap().gap_1p5().pt_1().children(pills).into_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connector_status_picks_best_matching_account() {
        assert_eq!(connector_status("linear", &[]), ConnectorReadiness::NotConnected);

        let reauth = MergedAccount::stub("linear", "old@acme.com", ConnectorStatus::NeedsReauth, false);
        assert_eq!(connector_status("Linear", std::slice::from_ref(&reauth)), ConnectorReadiness::NeedsReauth);

        let syncing = MergedAccount::stub("linear", "sync@acme.com", ConnectorStatus::Connected, true);
        assert_eq!(connector_status("linear", &[reauth.clone(), syncing.clone()]), ConnectorReadiness::Syncing);

        let live = MergedAccount::stub("linear", "me@acme.com", ConnectorStatus::Connected, false);
        assert_eq!(
            connector_status("linear", &[reauth, syncing, live]),
            ConnectorReadiness::Connected("me@acme.com".to_owned())
        );

        let other = MergedAccount::stub("google", "me@gmail.com", ConnectorStatus::Connected, false);
        assert_eq!(connector_status("linear", &[other]), ConnectorReadiness::NotConnected);
    }
}
