//! Plugin `dock` resolution and native launchers for the desktop sidebar footer, collapsed
//! corner footer, and mobile/tablet floating capsules.
//!
//! Anti-clutter contract:
//! - Desktop `side_foot`: up to `MAX_PINNED_DOCK_ITEMS` (3) user-pinned items + one overflow
//!   menu button when additional dock items are enabled.
//! - Collapsed desktop `corner_foot` & Phone/Tablet `capsule`: all enabled dock items collapse
//!   into a single menu button (`press_single` opens directly when only 1 app is installed).

use crate::i18n::{plugin_dock_label, tr, tr_args};
use std::rc::Rc;

use icebow_proto::{
    CanvasScope, HostSettings, MAX_PINNED_DOCK_ITEMS, PluginDockBadge, PluginDockBadgeTone, PluginDockItem,
};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    stage::SurfaceId,
    ui::{BarAction, BarButton, Emblem, Icon, NavFocusable, foot_dock_button, foot_menu_button},
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DockPartition {
    pub pinned: Vec<PluginDockItem>,
    pub overflow: Vec<PluginDockItem>,
}

/// Collects every declared `dock` item from enabled plugins in host settings.
pub(crate) fn enabled_dock_items(settings: &HostSettings) -> Vec<PluginDockItem> {
    settings.plugins.iter().filter(|p| p.enabled).flat_map(|p| p.dock.iter().cloned()).collect()
}

/// Splits enabled plugin dock items into user-pinned items (at most `MAX_PINNED_DOCK_ITEMS` = 3,
/// in `settings.pinned_dock` order) and remaining overflow items.
pub(crate) fn partition_dock(settings: &HostSettings) -> DockPartition {
    let all = enabled_dock_items(settings);
    let mut pinned = Vec::with_capacity(MAX_PINNED_DOCK_ITEMS);
    for key in &settings.pinned_dock {
        if pinned.len() >= MAX_PINNED_DOCK_ITEMS {
            break;
        }
        if let Some(item) = all.iter().find(|it| it.key() == *key)
            && !pinned.iter().any(|existing: &PluginDockItem| existing.key() == item.key())
        {
            pinned.push(item.clone());
        }
    }
    let overflow = all.into_iter().filter(|it| !pinned.iter().any(|p| p.key() == it.key())).collect();
    DockPartition { pinned, overflow }
}

fn tone_priority(tone: PluginDockBadgeTone) -> u8 {
    match tone {
        PluginDockBadgeTone::Danger => 4,
        PluginDockBadgeTone::Attention => 3,
        PluginDockBadgeTone::Live => 2,
        PluginDockBadgeTone::Neutral | PluginDockBadgeTone::Unknown => 1,
    }
}

/// Aggregates badges across multiple dock items for an overflow/capsule menu trigger: sums
/// numeric counts, keeps the highest-severity tone, or shows a dot when any item carries a dot.
pub(crate) fn aggregate_badge(items: &[PluginDockItem]) -> Option<PluginDockBadge> {
    let mut total: u32 = 0;
    let mut any_dot = false;
    let mut top_tone: Option<PluginDockBadgeTone> = None;
    for item in items {
        let Some(badge) = item.badge.as_ref().filter(|b| !b.is_empty()) else {
            continue;
        };
        if let Some(n) = badge.count {
            total = total.saturating_add(n);
        }
        if badge.dot {
            any_dot = true;
        }
        top_tone = match top_tone {
            Some(cur) if tone_priority(cur) >= tone_priority(badge.tone) => Some(cur),
            _ => Some(badge.tone),
        };
    }
    if total == 0 && !any_dot {
        return None;
    }
    Some(PluginDockBadge {
        count: (total > 0).then_some(total),
        dot: total == 0 && any_dot,
        tone: top_tone.unwrap_or_default(),
    })
}

pub(crate) fn dock_button_label(item: &PluginDockItem) -> SharedString {
    let display = plugin_dock_label(&item.plugin, &item.id, &item.label);
    match item.badge.as_ref().and_then(PluginDockBadge::label) {
        Some(text) if !text.is_empty() => format!("{display} ({text})").into(),
        Some(_) => tr_args("app.sessions_dock.name_new_activity", &[("name", &display)]),
        None => display,
    }
}

fn dock_surface_id(item: &PluginDockItem) -> SurfaceId {
    SurfaceId::canvas_scoped(&CanvasScope::Host, &item.plugin, &item.canvas)
}

fn dock_emblem(host: Host, item: &PluginDockItem) -> Emblem {
    host.with_plugin(&item.plugin, |plugin| Emblem::of_dock(plugin, item))
        .unwrap_or(Emblem::Glyph(Icon::of_plugin(item.icon)))
}

fn bar_actions_for(desk: Desk, host: Host, items: Vec<PluginDockItem>) -> Vec<BarAction> {
    let stage = desk.stage();
    items
        .into_iter()
        .map(|item| {
            let surface = dock_surface_id(&item);
            let checked = stage.has_visible_tab(&surface);
            let name = dock_button_label(&item);
            let key: SharedString = format!("plugin-dock:{}", item.key()).into();
            let glyph = Icon::of_plugin(item.icon);
            let symbol = Icon::dock_symbol(item.icon);
            let logo = dock_emblem(host, &item).logo();
            let plugin = item.plugin;
            let canvas = item.canvas;
            BarAction {
                key,
                icon: glyph,
                symbol,
                logo,
                name,
                checked,
                press: Rc::new(move || desk.open_dock_item(&host, &plugin, &canvas)),
            }
        })
        .collect()
}

/// Desktop `side_foot` dock launcher: up to 3 pinned items followed by one overflow menu button
/// when additional enabled plugin dock items exist.
pub(super) fn side_foot_dock(desk: Desk) -> impl IntoElement {
    let partition = computed(move || desk.current().settings().map(|s| partition_dock(&s)).unwrap_or_default());
    let pinned_items = move || partition.with(|p| p.pinned.clone());
    let has_overflow = move || partition.with(|p| !p.overflow.is_empty());

    let pinned_row = each(
        pinned_items,
        |item: &PluginDockItem| item.key(),
        move |item_sig: ReadSignal<PluginDockItem>, idx: ReadSignal<usize>| {
            let initial = item_sig.get_untracked();
            let key_id = initial.key();
            let emblem = move || item_sig.with(|it| dock_emblem(desk.current(), it));
            let test_key = format!("plugin-dock:{key_id}");
            let open_item = move || {
                let cur = item_sig.get_untracked();
                desk.open_dock_item(&desk.current(), &cur.plugin, &cur.canvas);
            };
            let is_open = move || item_sig.with(|it| desk.stage().has_visible_tab(&dock_surface_id(it)));
            let badge = move || item_sig.with(|it| it.badge.clone());
            let name = move || item_sig.with(dock_button_label);
            let nav_order = 25_u16.saturating_add(idx.get_untracked() as u16);
            foot_dock_button(emblem, name, is_open, badge).test_id(&test_key).on_press(open_item).nav_focus_scoped(
                NavZone::Sidebar,
                30,
                nav_order,
                false,
                move || {
                    open_item();
                    true
                },
            )
        },
    );

    let overflow_btn = when(has_overflow, move || {
        let name = move || {
            partition.with(|p| {
                if p.overflow.len() == 1 {
                    dock_button_label(&p.overflow[0])
                } else {
                    match aggregate_badge(&p.overflow).and_then(|b| b.label()) {
                        Some(text) if !text.is_empty() => {
                            tr_args("app.sessions_dock.plugin_apps_text", &[("text", &text)])
                        }
                        Some(_) => tr("app.sessions_dock.plugin_apps_new_activity"),
                        None => tr("app.sessions_dock.plugin_apps"),
                    }
                }
            })
        };
        let open = move || {
            let stage = desk.stage();
            partition.with(|p| p.overflow.iter().any(|it| stage.has_visible_tab(&dock_surface_id(it))))
        };
        let badge = move || partition.with(|p| aggregate_badge(&p.overflow));
        let actions = move || {
            let host = desk.current();
            let items = partition.with(|p| p.overflow.clone());
            bar_actions_for(desk, host, items)
        };
        foot_menu_button("plugin-dock-overflow", Icon::Plugin, name, open, badge, actions, true)
    });

    view().flex_row().items_center().gap_1().child(pinned_row).child(overflow_btn)
}

/// Collapsed desktop `corner_foot` dock launcher: collapses all enabled plugin dock items into
/// one compact menu button (hidden when none are installed).
pub(super) fn corner_foot_dock(desk: Desk) -> impl IntoElement {
    let all_items = computed(move || desk.current().settings().map(|s| enabled_dock_items(&s)).unwrap_or_default());
    when(
        move || all_items.with(|items| !items.is_empty()),
        move || {
            let name = move || {
                all_items.with(|items| {
                    if items.len() == 1 {
                        dock_button_label(&items[0])
                    } else {
                        match aggregate_badge(items).and_then(|b| b.label()) {
                            Some(text) if !text.is_empty() => {
                                tr_args("app.sessions_dock.plugin_apps_text", &[("text", &text)])
                            }
                            Some(_) => tr("app.sessions_dock.plugin_apps_new_activity"),
                            None => tr("app.sessions_dock.plugin_apps"),
                        }
                    }
                })
            };
            let open = move || {
                let stage = desk.stage();
                all_items.with(|items| items.iter().any(|it| stage.has_visible_tab(&dock_surface_id(it))))
            };
            let badge = move || all_items.with(|items| aggregate_badge(items));
            let actions = move || bar_actions_for(desk, desk.current(), all_items.get());
            foot_menu_button("plugin-dock-corner", Icon::Plugin, name, open, badge, actions, true)
        },
    )
}

/// All enabled plugin dock actions for the current host, used inside overflow menus.
pub(super) fn mobile_dock_actions(desk: Desk) -> Vec<BarAction> {
    let host = desk.current();
    let items = host.settings().map(|s| enabled_dock_items(&s)).unwrap_or_default();
    bar_actions_for(desk, host, items)
}

/// Aggregated badge label across enabled plugin dock items for the current host.
pub(super) fn mobile_dock_badge(desk: Desk) -> Option<SharedString> {
    let items = desk.current().settings().map(|s| enabled_dock_items(&s)).unwrap_or_default();
    aggregate_badge(&items).and_then(|b| b.label()).map(SharedString::from)
}

/// Whether any enabled plugin dock surface is currently open in the Stage.
pub(super) fn mobile_dock_open(desk: Desk) -> bool {
    let stage = desk.stage();
    desk.current()
        .settings()
        .map(|s| enabled_dock_items(&s))
        .unwrap_or_default()
        .iter()
        .any(|it| stage.has_visible_tab(&dock_surface_id(it)))
}

/// Phone & tablet floating capsule / collapsed bar launcher: collapses all enabled plugin dock
/// items into one `BarButton::menu` matching `Bars::computer`.
pub(super) fn mobile_dock_button(desk: Desk) -> BarButton {
    let items_of = move || desk.current().settings().map(|s| enabled_dock_items(&s)).unwrap_or_default();
    let name = move || {
        let items = items_of();
        if items.len() == 1 { dock_button_label(&items[0]) } else { tr("app.sessions_dock.plugin_apps") }
    };
    let actions = move || bar_actions_for(desk, desk.current(), items_of());
    BarButton::menu("plugin-dock", Icon::Plugin, "puzzlepiece.extension", name, actions)
        .press_single()
        .shown_when(move || !items_of().is_empty())
        .open_while(
            move || {
                let stage = desk.stage();
                items_of().iter().any(|it| stage.has_visible_tab(&dock_surface_id(it)))
            },
            "puzzlepiece.extension.fill",
        )
        .badge(move || aggregate_badge(&items_of()).and_then(|b| b.label()).map(SharedString::from))
}

#[cfg(test)]
mod tests {
    use icebow_proto::{PluginIcon, PluginSummary};

    use super::*;

    fn sample_item(plugin: &str, id: &str, label: &str, badge: Option<PluginDockBadge>) -> PluginDockItem {
        PluginDockItem {
            plugin: plugin.into(),
            id: id.into(),
            label: label.into(),
            icon: PluginIcon::Mail,
            canvas: id.into(),
            badge,
        }
    }

    fn sample_plugin(id: &str, enabled: bool, dock: Vec<PluginDockItem>) -> PluginSummary {
        PluginSummary {
            id: id.into(),
            name: id.into(),
            version: "0.1.0".into(),
            description: String::new(),
            icon: Default::default(),
            tier: icebow_proto::PluginTier::Declarative,
            built_in: false,
            source: Default::default(),
            installed_hash: String::new(),
            update: None,
            enabled,
            notices_enabled: true,
            running: false,
            sandboxed: false,
            network: None,
            reads_user_files: false,
            records: false,
            waits_for_node: false,
            single_host: false,
            inject: Vec::new(),
            tools: Vec::new(),
            tool_policies: Vec::new(),
            canvases: Vec::new(),
            hooks: Vec::new(),
            interceptors: Vec::new(),
            commands: Vec::new(),
            actions: Vec::new(),
            skills: Vec::new(),
            sources: Vec::new(),
            config_schema: Vec::new(),
            config_values: Default::default(),
            secrets: Vec::new(),
            schedules: Vec::new(),
            webhooks: Vec::new(),
            webhook_status: None,
            webhook_inbox_version: 0,
            openers: Vec::new(),
            dock,
            auth: Vec::new(),
            forges: Vec::new(),
            providers: Vec::new(),
            recognizers: Vec::new(),
            trouble: String::new(),
            platforms: Vec::new(),
            local_enabled_override: None,
            scorecard: Default::default(),
        }
    }

    #[test]
    fn partition_dock_honors_pin_order_cap_of_three_and_ignores_disabled_or_stale_keys() {
        let settings = HostSettings {
            plugins: vec![
                sample_plugin(
                    "google",
                    true,
                    vec![sample_item("google", "mail", "Gmail", None), sample_item("google", "cal", "Calendar", None)],
                ),
                sample_plugin("linear", true, vec![sample_item("linear", "board", "Linear", None)]),
                sample_plugin("slack", true, vec![sample_item("slack", "chat", "Slack", None)]),
                sample_plugin("muted", false, vec![sample_item("muted", "inbox", "Muted", None)]),
            ],
            pinned_dock: vec![
                "stale:gone".into(),
                "slack:chat".into(),
                "muted:inbox".into(),
                "google:cal".into(),
                "linear:board".into(),
                "google:mail".into(), // exceeds MAX_PINNED_DOCK_ITEMS (3)
            ],
            ..Default::default()
        };

        let part = partition_dock(&settings);
        let pinned_keys: Vec<String> = part.pinned.iter().map(PluginDockItem::key).collect();
        let overflow_keys: Vec<String> = part.overflow.iter().map(PluginDockItem::key).collect();
        assert_eq!(pinned_keys, vec!["slack:chat", "google:cal", "linear:board"]);
        assert_eq!(overflow_keys, vec!["google:mail"]);
    }

    #[test]
    fn aggregate_badge_sums_counts_picks_highest_tone_and_falls_back_to_dot() {
        let items = vec![
            sample_item(
                "google",
                "mail",
                "Gmail",
                Some(PluginDockBadge { count: Some(3), dot: false, tone: PluginDockBadgeTone::Neutral }),
            ),
            sample_item(
                "linear",
                "board",
                "Linear",
                Some(PluginDockBadge { count: Some(2), dot: true, tone: PluginDockBadgeTone::Attention }),
            ),
        ];
        let agg = aggregate_badge(&items).unwrap();
        assert_eq!(agg.count, Some(5));
        assert!(!agg.dot);
        assert_eq!(agg.tone, PluginDockBadgeTone::Attention);
        assert_eq!(agg.label().as_deref(), Some("5"));

        let dot_only = vec![sample_item(
            "slack",
            "chat",
            "Slack",
            Some(PluginDockBadge { count: None, dot: true, tone: PluginDockBadgeTone::Live }),
        )];
        let agg_dot = aggregate_badge(&dot_only).unwrap();
        assert_eq!(agg_dot.count, None);
        assert!(agg_dot.dot);
        assert_eq!(agg_dot.tone, PluginDockBadgeTone::Live);
        assert_eq!(agg_dot.label().as_deref(), Some(""));
    }
}
