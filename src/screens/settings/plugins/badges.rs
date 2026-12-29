//! The small labels on plugin rows that say what a plugin adds and what it needs.

use icebow_proto::{BuiltInPlugin, ConnectorStatus, PluginAuthSpec};
use nsh_core::{color::rgb, prelude::*};

use crate::{
    desk::Desk,
    i18n::{plugin_canvas_slug, tr_args_string, tr_count, tr_string},
    screens::settings::connectors::{MergedAccount, merged_accounts},
    ui::{Ink, Type, ink, label},
};

use super::fleet::{MergedPlugin, format_platforms_label, merged_built_ins};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BadgeTone {
    Green,
    Blue,
    Amber,
    Purple,
    Teal,
    Red,
}

impl BadgeTone {
    fn fg(self) -> AdaptiveColor {
        match self {
            Self::Green => AdaptiveColor::new(rgb(0x15803D), rgb(0x4ADE80)),
            Self::Blue => AdaptiveColor::new(rgb(0x1D4ED8), rgb(0x60A5FA)),
            Self::Amber => AdaptiveColor::new(rgb(0xB45309), rgb(0xFBBF24)),
            Self::Purple => AdaptiveColor::new(rgb(0x6D28D9), rgb(0xC084FC)),
            Self::Teal => AdaptiveColor::new(rgb(0x0F766E), rgb(0x2DD4BF)),
            Self::Red => AdaptiveColor::new(rgb(0xB91C1C), rgb(0xF87171)),
        }
    }

    fn bg(self) -> AdaptiveColor {
        self.fg().opacity(0.14)
    }
}

pub(super) fn built_in_capability_pills(p: &BuiltInPlugin) -> Vec<AnyElement> {
    built_in_capability_pills_with(p, true, true)
}

fn built_in_capability_pills_with(
    p: &BuiltInPlugin,
    include_secrets: bool,
    include_platforms: bool,
) -> Vec<AnyElement> {
    let mut pills: Vec<AnyElement> = Vec::new();
    for prefix in &p.sources {
        pills.push(capability_badge(format!("@{prefix}:"), Some(BadgeTone::Green)).into_element());
    }
    for cmd in &p.commands {
        pills.push(capability_badge(format!("/{cmd}"), Some(BadgeTone::Blue)).into_element());
    }
    for canvas in &p.canvases {
        let slug = plugin_canvas_slug(&p.id, canvas);
        pills.push(
            capability_badge(
                tr_args_string("settings.plugins.badge.stage", &[("name", &slug)]),
                Some(BadgeTone::Amber),
            )
            .into_element(),
        );
    }
    if !p.tools.is_empty() {
        let text = tr_count("settings.plugins.badge.tool_one", "settings.plugins.badge.tool_many", p.tools.len());
        pills.push(capability_badge(text.to_string(), Some(BadgeTone::Purple)).into_element());
    }
    if !p.skills.is_empty() {
        let text = tr_count("settings.plugins.badge.skill_one", "settings.plugins.badge.skill_many", p.skills.len());
        pills.push(capability_badge(text.to_string(), Some(BadgeTone::Teal)).into_element());
    }
    if !p.schedules.is_empty() {
        let text =
            tr_count("settings.plugins.badge.schedule_one", "settings.plugins.badge.schedule_many", p.schedules.len());
        pills.push(capability_badge(text.to_string(), None).into_element());
    }
    for connector in &p.connectors {
        pills.push(connector_badge(connector).into_element());
    }
    if include_secrets && !p.secrets.is_empty() {
        pills.push(capability_badge(tr_string("settings.plugins.badge.needs_secret"), None).into_element());
    }
    if include_platforms && let Some(plat_label) = format_platforms_label(&p.platforms) {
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
        } else if acc.status == ConnectorStatus::Connected {
            return ConnectorReadiness::Connected(acc.label.clone());
        } else {
            needs_reauth = true;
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
    capability_badge(tr_args_string("settings.plugins.badge.uses_connector", &[("name", &label)]), None)
}

fn status_pill(text_str: String, bg: fn() -> AdaptiveColor, fg: fn() -> AdaptiveColor) -> View {
    view()
        .max_w(relative(1.0))
        .px_2()
        .py_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(bg)
        .child(label(SharedString::from(text_str), Type::Micro).font_weight(FontWeight::MEDIUM).text_color(fg))
}

pub(super) fn capability_badge(text_str: String, tone: Option<BadgeTone>) -> View {
    let shared = SharedString::from(text_str);
    // Names of connectors and computers can be longer than a phone's row: the badge wraps within it.
    let base = view().max_w(relative(1.0)).px_2().py_0p5().rounded(crate::ui::paint::CORNER_SM);
    match tone {
        Some(t) => base
            .bg(move || t.bg())
            .child(label(shared, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(move || t.fg())),
        None => base
            .bg(crate::ui::paint::MUTED)
            .child(label(shared, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(crate::ui::paint::MUTED_FG)),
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
            pills.push(
                capability_badge(tr_args_string("settings.agents.merged.only_on", &[("host", host_name)]), None)
                    .into_element(),
            );
        } else if !m.divergence_note.is_empty() {
            let tint = if m.any_error {
                Some(BadgeTone::Red)
            } else if m.any_installing || m.any_secret_syncing {
                Some(BadgeTone::Amber)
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
                pills.push(capability_badge(format!("@{}:", src.prefix), Some(BadgeTone::Green)).into_element());
            }
            for cmd in &p.commands {
                pills.push(capability_badge(format!("/{}", cmd.name), Some(BadgeTone::Blue)).into_element());
            }
            for canvas in &p.canvases {
                let slug = plugin_canvas_slug(&p.id, canvas);
                pills.push(
                    capability_badge(
                        tr_args_string("settings.plugins.badge.stage", &[("name", &slug)]),
                        Some(BadgeTone::Amber),
                    )
                    .into_element(),
                );
            }
            if !p.tools.is_empty() {
                let text =
                    tr_count("settings.plugins.badge.tool_one", "settings.plugins.badge.tool_many", p.tools.len());
                pills.push(capability_badge(text.to_string(), Some(BadgeTone::Purple)).into_element());
            }
            if !p.skills.is_empty() {
                let text =
                    tr_count("settings.plugins.badge.skill_one", "settings.plugins.badge.skill_many", p.skills.len());
                pills.push(capability_badge(text.to_string(), Some(BadgeTone::Teal)).into_element());
            }
            if !p.schedules.is_empty() {
                let text = tr_count(
                    "settings.plugins.badge.schedule_one",
                    "settings.plugins.badge.schedule_many",
                    p.schedules.len(),
                );
                pills.push(capability_badge(text.to_string(), None).into_element());
            }
        } else if let Some(catalog_entry) = built_ins().into_iter().find(|b| p.is_built_in() && b.id == p.id) {
            pills.extend(built_in_capability_pills_with(&catalog_entry, p.secrets.is_empty(), m.platforms.is_empty()));
        }
        if p.enabled && m.any_installed && !p.auth.is_empty() {
            let accounts = merged_accounts(desk);
            for auth in &p.auth {
                let name = connector_display_label(auth);
                let pill = match connector_status(&auth.provider, &accounts) {
                    ConnectorReadiness::Connected(_) => status_pill(
                        tr_args_string("settings.plugins.badge.connected", &[("name", &name)]),
                        || ink(Ink::LiveWash),
                        || ink(Ink::Live),
                    ),
                    ConnectorReadiness::Syncing => status_pill(
                        tr_args_string("settings.plugins.badge.syncing", &[("name", &name)]),
                        || ink(Ink::AttentionWash),
                        || ink(Ink::AttentionText),
                    ),
                    ConnectorReadiness::NeedsReauth => status_pill(
                        tr_args_string("settings.plugins.reconnect_name", &[("name", &name)]),
                        || ink(Ink::AttentionWash),
                        || ink(Ink::AttentionText),
                    ),
                    ConnectorReadiness::NotConnected => status_pill(
                        tr_args_string("settings.plugins.badge.needs", &[("name", &name)]),
                        || ink(Ink::AttentionWash),
                        || ink(Ink::AttentionText),
                    ),
                };
                pills.push(pill.into_element());
            }
        }
        if !p.secrets.is_empty() {
            let all_set = p.secrets.iter().all(|s| s.configured);
            let text = if all_set {
                tr_string("settings.plugins.badge.secret_set")
            } else {
                tr_string("settings.plugins.badge.needs_secret")
            };
            pills.push(capability_badge(text, None).into_element());
        }
        let any_update =
            m.hosts.iter().find_map(|h| h.summary.as_ref().and_then(|s| s.update.as_ref())).or(p.update.as_ref());
        if let Some(upd) = any_update {
            let text = if upd.modified_locally {
                tr_args_string("settings.plugins.badge.bundled_available", &[("version", &upd.available_version)])
            } else {
                tr_args_string("settings.plugins.badge.update_version", &[("version", &upd.available_version)])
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

        let unknown = MergedAccount::stub("linear", "mystery@acme.com", ConnectorStatus::Unknown, false);
        assert_eq!(connector_status("linear", &[unknown]), ConnectorReadiness::NeedsReauth);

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
