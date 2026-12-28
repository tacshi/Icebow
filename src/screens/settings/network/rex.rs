//! Settings → Network: Rex server management section and status/peer helpers.

use std::rc::Rc;

use icebow_proto::{DEFAULT_REX_PORT, EmbeddedTailscaleState, RexHostState, RexHostStatus, TailscalePeer};
use nsh_base::{MenuButtonItem, PopoverEvent, input, popover, theme};
use nsh_core::prelude::*;

use super::{super::workspace::offline_sync_note, rex_section_visible};
use crate::{
    desk::Desk,
    host::{Host, RexServerIdentity},
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    keybindings::{NavZone, focus_scope},
    screens::rex_host_presentation,
    ui::{
        Icon, Ink, NavFocusable, RexSettingsTone, STRONG, Size, Type, Variant, animate_popover, button, glides,
        group_footnote, group_of_with_footnote, hint_on, icon, ink, label, pressable, rex_settings_header,
        rex_settings_icon_button, rex_settings_server_row, row_button, rule, rule_inset, small_icon_button,
        system_menu,
    },
};

pub(in crate::screens::settings) fn rex_host_compact_status(
    rex: &RexHostStatus,
    tsnet_running: bool,
) -> (RexSettingsTone, String, Option<SharedString>) {
    if !rex.enabled {
        return (RexSettingsTone::Paused, tr_string("settings.network.rex.status.paused"), None);
    }
    if !tsnet_running && icebow_proto::rex_host_requires_tailscale(&rex.host) {
        return (RexSettingsTone::Paused, tr_string("settings.network.rex.status.waiting_tailscale"), None);
    }
    match rex.state {
        RexHostState::Connected => {
            let sessions = match rex.session_count {
                0 => tr_string("common.connected"),
                1 => tr_string("settings.network.rex.status.sessions_one"),
                n => tr_args_string("settings.network.rex.status.sessions_many", &[("count", &n)]),
            };
            (RexSettingsTone::Connected, sessions, None)
        }
        RexHostState::Connecting => (RexSettingsTone::Paused, tr_string("common.connecting"), None),
        RexHostState::Error => (
            RexSettingsTone::Error,
            tr_string("common.error"),
            Some(SharedString::from(
                rex.error.clone().unwrap_or_else(|| tr_string("settings.network.rex.status.could_not_connect")),
            )),
        ),
        RexHostState::Disconnected => {
            (RexSettingsTone::Paused, tr_string("settings.network.rex.status.disconnected"), None)
        }
    }
}

pub(in crate::screens::settings) fn rex_peer_suggestions(
    peers: &[TailscalePeer],
    configured: &[RexHostStatus],
    self_dns: Option<&str>,
    self_hostname: Option<&str>,
) -> Vec<TailscalePeer> {
    let self_dns = self_dns.map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase());
    let self_host = self_hostname.map(|s| s.trim().to_ascii_lowercase());
    let mut out: Vec<TailscalePeer> = peers
        .iter()
        .filter(|peer| {
            let dns = peer.dns_name.as_deref().map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase());
            let host = peer.hostname.trim().to_ascii_lowercase();
            if self_dns.as_ref().is_some_and(|sd| dns.as_ref() == Some(sd))
                || self_host.as_ref().is_some_and(|sh| !host.is_empty() && &host == sh)
            {
                return false;
            }
            let already = configured.iter().any(|c| {
                let ch = c.host.trim().trim_end_matches('.').to_ascii_lowercase();
                dns.as_deref() == Some(ch.as_str())
                    || (!host.is_empty() && (ch == host || ch.split('.').next() == Some(host.as_str())))
            });
            !already
        })
        .cloned()
        .collect();
    // Surface Rex-named nodes first, then online peers, then alphabetically.
    out.sort_by(|a, b| {
        let a_rex = a.hostname.to_ascii_lowercase().contains("rex")
            || a.dns_name.as_deref().is_some_and(|d| d.to_ascii_lowercase().contains("rex"));
        let b_rex = b.hostname.to_ascii_lowercase().contains("rex")
            || b.dns_name.as_deref().is_some_and(|d| d.to_ascii_lowercase().contains("rex"));
        b_rex
            .cmp(&a_rex)
            .then_with(|| b.online.cmp(&a.online))
            .then_with(|| a.hostname.to_ascii_lowercase().cmp(&b.hostname.to_ascii_lowercase()))
    });
    out
}

fn rex_mcp_config_snippet(client_label: &str) -> String {
    serde_json::json!({
        "mcpServers": {
            "icebow": {
                "command": "icebowd",
                "args": ["rex", "mcp", "--client", client_label]
            }
        }
    })
    .to_string()
}

#[allow(clippy::too_many_arguments)]
fn rex_server_menu(
    title: String,
    enabled: bool,
    can_remove: bool,
    cli_command: Option<String>,
    mcp_config: Option<String>,
    on_toggle_enabled: impl Fn(bool) + Copy + 'static,
    on_edit: Option<Rc<dyn Fn()>>,
    on_copied: impl Fn(&'static str) + Copy + 'static,
    on_remove: impl Fn() + Copy + 'static,
) -> AnyElement {
    let menu_a11y = tr_args_string("settings.network.rex.menu.more_a11y", &[("title", &title)]);
    let toggle_key = if enabled { "common.disconnect" } else { "common.connect" };
    if !is_desktop() {
        let cli_for_items = cli_command.clone();
        let cli_for_select = cli_command;
        let mcp_for_items = mcp_config.clone();
        let mcp_for_select = mcp_config;
        let has_edit = on_edit.is_some();
        let trigger = view()
            .size(px(32.0))
            .items_center()
            .justify_center()
            .rounded(crate::ui::paint::CORNER_MD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(|| if crate::ui::grouped() { theme().card } else { theme().background })
            .text_color(crate::ui::paint::MUTED_FG)
            .child(icon(Icon::More, 15.0));
        return system_menu(
            move || SharedString::from(menu_a11y.clone()),
            move || {
                let mut items = vec![MenuButtonItem::new("toggle", tr(toggle_key))];
                if has_edit {
                    items.push(MenuButtonItem::new("edit", tr("settings.network.rex.menu.edit_server")));
                }
                if cli_for_items.is_some() {
                    items.push(MenuButtonItem::new("copy-cli", tr("settings.network.rex.menu.copy_cli")));
                }
                if mcp_for_items.is_some() {
                    items.push(MenuButtonItem::new("copy-mcp", tr("settings.network.rex.menu.copy_mcp")));
                }
                if can_remove {
                    items.push(
                        MenuButtonItem::new("remove", tr("settings.network.rex.menu.remove_server")).destructive(true),
                    );
                }
                items
            },
            move |picked| match picked {
                "toggle" => on_toggle_enabled(!enabled),
                "edit" => {
                    if let Some(ref edit) = on_edit {
                        edit();
                    }
                }
                "copy-cli" => {
                    if let Some(cmd) = &cli_for_select {
                        drop(set_clipboard_text(cmd.clone()));
                        on_copied("settings.network.rex.copied_cli");
                    }
                }
                "copy-mcp" => {
                    if let Some(cfg) = &mcp_for_select {
                        drop(set_clipboard_text(cfg.clone()));
                        on_copied("settings.network.rex.copied_mcp");
                    }
                }
                "remove" => on_remove(),
                _ => {}
            },
            trigger,
        )
        .into_element();
    }

    let open = signal(false);
    let menu_a11y = stored(SharedString::from(menu_a11y));
    let trigger = small_icon_button(Icon::More, move || menu_a11y.get())
        .test_id("rex-host-menu")
        .selected(move || open.get())
        .nav_focus_in_trap(2, 60, false, move || {
            open.update(|o| *o = !*o);
            true
        });

    let menu_body = focus_scope(
        NavZone::Session,
        move || open.get(),
        true,
        Some(Rc::new(move || {
            open.set(false);
            true
        })),
        move || {
            let toggle_item = pressable()
                .w_full()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .text_color(crate::ui::paint::FOREGROUND)
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .test_id("rex-host-toggle")
                .on_press(move || {
                    open.set(false);
                    on_toggle_enabled(!enabled);
                })
                .nav_focus_in_trap(0, 10, true, move || {
                    open.set(false);
                    on_toggle_enabled(!enabled);
                    true
                })
                .child(icon(Icon::Plug, 14.0))
                .child(label(Tr(toggle_key), Type::Step));

            let edit_item = on_edit.as_ref().map(|cb| {
                let cb_click = Rc::clone(cb);
                let cb_nav = Rc::clone(cb);
                pressable()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::FOREGROUND)
                    .hover(|s| s.bg(crate::ui::paint::MUTED))
                    .test_id("rex-host-edit")
                    .on_press(move || {
                        open.set(false);
                        cb_click();
                    })
                    .nav_focus_in_trap(1, 5, false, move || {
                        open.set(false);
                        cb_nav();
                        true
                    })
                    .child(icon(Icon::Edit, 14.0))
                    .child(label(Tr("settings.network.rex.menu.edit_server"), Type::Step))
            });

            let copy_cli_item = cli_command.as_ref().map(|cmd| {
                let cmd = cmd.clone();
                let cmd_nav = cmd.clone();
                pressable()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::FOREGROUND)
                    .hover(|s| s.bg(crate::ui::paint::MUTED))
                    .test_id("rex-host-copy-cli")
                    .on_press(move || {
                        open.set(false);
                        drop(set_clipboard_text(cmd.clone()));
                        on_copied("settings.network.rex.copied_cli");
                    })
                    .nav_focus_in_trap(1, 10, false, move || {
                        open.set(false);
                        drop(set_clipboard_text(cmd_nav.clone()));
                        on_copied("settings.network.rex.copied_cli");
                        true
                    })
                    .child(icon(Icon::Copy, 14.0))
                    .child(label(Tr("settings.network.rex.menu.copy_cli"), Type::Step))
            });

            let copy_mcp_item = mcp_config.as_ref().map(|cfg| {
                let cfg = cfg.clone();
                let cfg_nav = cfg.clone();
                pressable()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::FOREGROUND)
                    .hover(|s| s.bg(crate::ui::paint::MUTED))
                    .test_id("rex-host-copy-mcp")
                    .on_press(move || {
                        open.set(false);
                        drop(set_clipboard_text(cfg.clone()));
                        on_copied("settings.network.rex.copied_mcp");
                    })
                    .nav_focus_in_trap(2, 10, false, move || {
                        open.set(false);
                        drop(set_clipboard_text(cfg_nav.clone()));
                        on_copied("settings.network.rex.copied_mcp");
                        true
                    })
                    .child(icon(Icon::Copy, 14.0))
                    .child(label(Tr("settings.network.rex.menu.copy_mcp"), Type::Step))
            });

            let remove_section = can_remove.then(|| {
                let remove_item = pressable()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2p5()
                    .py_1p5()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::DESTRUCTIVE)
                    .hover(|s| s.bg(crate::ui::paint::MUTED))
                    .test_id("rex-host-remove")
                    .on_press(move || {
                        open.set(false);
                        on_remove();
                    })
                    .nav_focus_in_trap(3, 10, false, move || {
                        open.set(false);
                        on_remove();
                        true
                    })
                    .child(icon(Icon::Close, 14.0))
                    .child(label(Tr("settings.network.rex.menu.remove_server"), Type::Step).font_weight(STRONG));
                view().child(view().my_0p5().child(rule())).child(remove_item)
            });

            view()
                .w(px(210.0))
                .p_1()
                .gap_0p5()
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::POPOVER)
                .text_color(crate::ui::paint::POPOVER_FG)
                .shadow_lg()
                .child(toggle_item)
                .child(edit_item)
                .child(copy_cli_item)
                .child(copy_mcp_item)
                .child(remove_section)
        },
    );

    animate_popover(
        popover()
            .open(move || Some(open.get()))
            .on_open_change(move |ev: &PopoverEvent| {
                if let PopoverEvent::OpenChange(next, _) = ev {
                    open.set(*next);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(px(6.0))
            .trigger(trigger)
            .child(menu_body),
        Placement::Bottom,
        Align::End,
    )
    .into_element()
}

fn parse_fallback_endpoints_input(raw: &str) -> Vec<String> {
    raw.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .map(ToOwned::to_owned)
        .collect()
}

fn rex_icon_picker_row(
    selected_icon: impl Fn() -> String + Copy + 'static,
    on_pick: impl Fn(&'static str) + Copy + 'static,
) -> View {
    const CHOICES: &[(&str, &str, Icon)] = &[
        ("globe", "Globe", Icon::Globe),
        ("server.rack", "Server", Icon::Server),
        ("cloud", "Cloud", Icon::Cloud),
        ("macbook", "MacBook", Icon::Laptop),
        ("macmini", "Mac mini", Icon::MacMini),
        ("macstudio", "Mac Studio", Icon::MacStudio),
        ("desktopcomputer", "Desktop", Icon::Computer),
    ];
    view().flex_row().flex_wrap().items_center().gap_1p5().children(CHOICES.iter().map(|&(key, caption, glyph)| {
        let active = move || {
            let cur = selected_icon();
            cur.eq_ignore_ascii_case(key) || crate::screens::rex_host_icon(Some(&cur)) == glyph
        };
        pressable()
            .flex_row()
            .items_center()
            .gap_1p5()
            .h(px(if crate::ui::fingers() { 36.0 } else { 28.0 }))
            .px_2p5()
            .rounded(crate::ui::paint::CORNER_MD)
            .border_1()
            .border_color(move || if active() { theme().ring } else { theme().border })
            .bg(move || if active() { theme().muted } else { theme().background })
            .text_color(move || if active() { theme().foreground } else { theme().muted_foreground })
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .test_id(&format!("rex-icon-choice-{key}"))
            .accessibility_label(move || Some(SharedString::from(format!("Host icon: {caption}"))))
            .on_press(move || on_pick(key))
            .child(icon(glyph, 13.0))
            .child(label(caption, Type::Micro).font_weight(FontWeight::MEDIUM))
    }))
}

#[derive(Clone, PartialEq, Eq)]
struct MergedRexTarget {
    host: Host,
    status: RexHostStatus,
    tsnet_running: bool,
    magic_dns_suffix: Option<String>,
    host_idx: usize,
    status_idx: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct MergedRexServer {
    key: String,
    primary: MergedRexTarget,
    targets: Vec<MergedRexTarget>,
}

fn host_tsnet_running(host: Host) -> bool {
    host.settings()
        .and_then(|s| s.tailscale.embedded)
        .is_some_and(|e| e.enabled && e.state == EmbeddedTailscaleState::Running)
}

fn status_sync_keys(status: &RexHostStatus, suffix: Option<&str>) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(k) = icebow_proto::canonical_rex_sync_key(&status.host, status.port, suffix) {
        keys.push(k);
    }
    for ep in &status.endpoints {
        if let Some(k) = icebow_proto::canonical_rex_sync_key(ep, status.port, suffix)
            && !keys.iter().any(|existing| existing == &k)
        {
            keys.push(k);
        }
    }
    keys
}

fn same_merged_target(a: &MergedRexTarget, b: &MergedRexTarget) -> bool {
    let id_a = RexServerIdentity::from_status(&a.status, a.magic_dns_suffix.clone());
    let id_b = RexServerIdentity::from_status(&b.status, b.magic_dns_suffix.clone());
    if id_a.same_server(&id_b) {
        return true;
    }
    let keys_a = status_sync_keys(&a.status, a.magic_dns_suffix.as_deref());
    let keys_b = status_sync_keys(&b.status, b.magic_dns_suffix.as_deref());
    keys_a.iter().any(|ka| keys_b.iter().any(|kb| ka == kb))
}

fn target_display_priority(t: &MergedRexTarget) -> (u8, bool, bool, bool, usize, usize) {
    let connected_host = t.host.connected();
    let needs_ts = icebow_proto::rex_host_requires_tailscale(&t.status.host);
    let state_rank = if !connected_host {
        4
    } else if !t.status.enabled {
        3
    } else if needs_ts && !t.tsnet_running {
        2
    } else {
        match t.status.state {
            RexHostState::Connected => 0,
            RexHostState::Connecting => 1,
            RexHostState::Error | RexHostState::Disconnected => 2,
        }
    };
    (
        state_rank,
        t.host.elsewhere(),
        t.status.discovered_from.is_some(),
        !icebow_proto::rex_endpoint_is_local(&t.status.host),
        t.host_idx,
        t.status_idx,
    )
}

fn merge_rex_servers(desk: Desk, hosts: &[Host]) -> Vec<MergedRexServer> {
    let mut all: Vec<MergedRexTarget> = Vec::new();
    for (host_idx, &host) in hosts.iter().enumerate() {
        if !host.has_host() {
            continue;
        }
        let tsnet_running = host_tsnet_running(host);
        let magic_dns_suffix = host.rex_magic_dns_suffix();
        for (status_idx, status) in desk.effective_rex_statuses(host).into_iter().enumerate() {
            all.push(MergedRexTarget {
                host,
                status,
                tsnet_running,
                magic_dns_suffix: magic_dns_suffix.clone(),
                host_idx,
                status_idx,
            });
        }
    }

    let mut groups: Vec<Vec<MergedRexTarget>> = Vec::new();
    for target in all {
        if let Some(group) = groups.iter_mut().find(|g| g.iter().any(|existing| same_merged_target(existing, &target)))
        {
            group.push(target);
        } else {
            groups.push(vec![target]);
        }
    }

    let mut out: Vec<MergedRexServer> = groups
        .into_iter()
        .map(|mut targets| {
            targets.sort_by_key(target_display_priority);
            let primary = targets[0].clone();
            let key = targets
                .iter()
                .find_map(|t| status_sync_keys(&t.status, t.magic_dns_suffix.as_deref()).into_iter().next())
                .or_else(|| {
                    targets.iter().find_map(|t| t.status.server_host_id.clone().filter(|s| !s.trim().is_empty()))
                })
                .unwrap_or_else(|| format!("{}::{}", primary.host.key(), primary.status.id));
            MergedRexServer { key, primary, targets }
        })
        .collect();
    out.sort_by_key(|m| {
        let all_discovered = m.targets.iter().all(|t| t.status.discovered_from.is_some());
        (all_discovered, m.primary.host_idx, m.primary.status_idx)
    });
    out
}

/// Whether a host this device reaches has Rex servers to set up.
pub(super) fn shown_elsewhere(desk: Desk) -> bool {
    desk.hosts().into_iter().any(|host| host.has_host() && rex_section_visible(host.settings().as_ref(), false))
}

pub(super) fn unified_rex_section(desk: Desk, own: Option<Host>, owning: Signal<bool>) -> impl IntoElement {
    effect(move || {
        for host in desk.hosts() {
            if host.has_host() && host.elsewhere() && host.connected() && untracked(|| host.settings().is_none()) {
                host.look_settings();
            }
        }
    });

    let visible = move || match own {
        Some(local) => rex_section_visible(local.settings().as_ref(), owning.get()) || desk.any_rex_shown(),
        None => shown_elsewhere(desk),
    };

    when(visible, move || unified_rex_group(desk, own))
}

fn unified_rex_group(desk: Desk, own: Option<Host>) -> impl IntoElement {
    let show_add = signal(false);
    let show_advanced = signal(false);
    let show_qr_scanner = signal(false);
    let draft_host = signal(String::new());
    let draft_label = signal(String::new());
    let draft_port = signal(String::new());
    let draft_fallbacks = signal(String::new());
    let draft_icon = signal(Option::<String>::None);
    let form_error = signal(Option::<String>::None);

    let editing_row_key = signal(Option::<String>::None);
    let edit_label = signal(String::new());
    let edit_icon = signal(String::new());
    let edit_endpoints = signal(String::new());
    let edit_error = signal(Option::<String>::None);

    let action_host = move || -> Option<Host> {
        let hosts = desk.hosts();
        own.filter(|h| h.connected() && host_tsnet_running(*h))
            .or_else(|| own.filter(|h| h.connected()))
            .or_else(|| hosts.iter().copied().find(|h| h.has_host() && h.connected() && host_tsnet_running(*h)))
            .or_else(|| hosts.iter().copied().find(|h| h.has_host() && h.connected()))
            .or(own)
            .or_else(|| hosts.into_iter().find(|h| h.has_host()))
    };
    let any_connected_host = move || desk.hosts().into_iter().any(|h| h.has_host() && h.connected());
    let tsnet_running = move || desk.hosts().into_iter().any(|h| h.has_host() && host_tsnet_running(h));
    let merged_rows = computed(move || merge_rex_servers(desk, &desk.hosts()));
    let merged_statuses =
        move || merged_rows.with(|rows| rows.iter().map(|m| m.primary.status.clone()).collect::<Vec<_>>());

    let reset_form = move || {
        draft_host.set(String::new());
        draft_label.set(String::new());
        draft_port.set(String::new());
        draft_fallbacks.set(String::new());
        draft_icon.set(None);
        show_advanced.set(false);
        show_qr_scanner.set(false);
        form_error.set(None);
    };

    let apply_pair_url = move |raw: &str| -> bool {
        let Some(pair) = icebow_proto::parse_rex_pair_url(raw) else {
            return false;
        };
        draft_host.set(pair.host);
        if let Some(name) = pair.name {
            draft_label.set(name);
        }
        if let Some(port) = pair.port {
            draft_port.set(port.to_string());
        }
        if !pair.endpoints.is_empty() {
            draft_fallbacks.set(pair.endpoints.join(", "));
        }
        draft_icon.set(pair.icon);
        show_advanced.set(true);
        show_qr_scanner.set(false);
        form_error.set(None);
        true
    };

    let submit_add = move || {
        let raw_host_in = draft_host.get_untracked().trim().to_owned();
        if raw_host_in.is_empty() {
            form_error.set(Some(tr_string("settings.network.rex.error.enter_host")));
            return;
        }
        if apply_pair_url(&raw_host_in) {
            return;
        }
        if raw_host_in.chars().any(|c| c.is_whitespace() || c.is_control()) {
            form_error.set(Some(tr_string("settings.network.rex.error.host_spaces")));
            return;
        }
        let raw_port = draft_port.get_untracked();
        let port = if raw_port.trim().is_empty() {
            None
        } else {
            match raw_port.trim().parse::<u16>() {
                Ok(p) if p > 0 => Some(p),
                _ => {
                    form_error.set(Some(tr_string("settings.network.rex.error.invalid_port")));
                    return;
                }
            }
        };
        let label_val = draft_label.get_untracked();
        let label_opt = (!label_val.trim().is_empty()).then(|| label_val.trim().to_owned());
        let fallbacks = parse_fallback_endpoints_input(&draft_fallbacks.get_untracked());
        let icon_opt = draft_icon.get_untracked();
        form_error.set(None);
        show_add.set(false);
        reset_form();
        if let Some(target) = untracked(action_host) {
            target.rex_add_host_full(label_opt, raw_host_in, port, fallbacks, icon_opt);
        }
    };

    let header_pill = move || -> Option<(bool, SharedString)> {
        if !any_connected_host() {
            return None;
        }
        merged_rows.with(|rows| {
            if rows.is_empty() {
                return None;
            }
            let connected = rows
                .iter()
                .filter(|m| {
                    m.primary.host.connected()
                        && m.primary.status.enabled
                        && m.primary.status.state == RexHostState::Connected
                })
                .count();
            Some((connected > 0, SharedString::from(format!("{connected}/{}", rows.len()))))
        })
    };

    let header_subtitle = move || -> SharedString {
        let hosts = merged_statuses();
        let connected = any_connected_host();
        if !connected {
            if let Some(target) = action_host() {
                let computer = target.computer_name();
                return tr_args("settings.network.rex.subtitle.offline", &[("computer", &computer)]);
            }
            return tr("settings.network.rex.subtitle.none");
        }
        let ts_on = tsnet_running();
        let all_need_ts = !hosts.is_empty() && hosts.iter().all(|h| icebow_proto::rex_host_requires_tailscale(&h.host));
        let remote_only = own.is_none();
        if !ts_on && (hosts.is_empty() || all_need_ts) {
            if remote_only && let Some(target) = action_host() {
                let computer = target.computer_name();
                return if hosts.is_empty() {
                    tr_args("settings.network.rex.subtitle.remote_enable_ts", &[("computer", &computer)])
                } else {
                    tr_args("settings.network.rex.subtitle.remote_waiting_ts", &[("computer", &computer)])
                };
            }
            return if hosts.is_empty() {
                tr("settings.network.rex.subtitle.sign_in_ts")
            } else {
                tr("settings.network.rex.subtitle.waiting_ts")
            };
        }
        if hosts.is_empty() {
            return tr("settings.network.rex.subtitle.none");
        }
        if remote_only {
            tr("settings.network.rex.subtitle.remote_connected")
        } else {
            tr("settings.network.rex.subtitle.connected")
        }
    };

    let header_row = {
        let toggle_add = move || {
            glides();
            if show_add.get_untracked() {
                show_add.set(false);
                reset_form();
            } else {
                form_error.set(None);
                show_add.set(true);
                if untracked(tsnet_running)
                    && let Some(target) = untracked(action_host)
                {
                    target.refresh_rex_tailnet_peers();
                }
            }
        };
        let add_btn = dynamic(move || {
            if show_add.get() {
                row_button(Tr("common.close"), false)
                    .test_id("rex-add-server")
                    .disabled(move || !any_connected_host())
                    .accessibility_label(|| Some(tr("settings.network.rex.close_add_a11y")))
                    .on_press(toggle_add)
                    .nav_focus_in_trap_when(2, 51, false, any_connected_host, move || {
                        toggle_add();
                        true
                    })
                    .into_element()
            } else {
                let plus = rex_settings_icon_button(|| Icon::Plus, || false, || tr("settings.network.rex.add_server"))
                    .test_id("rex-add-server")
                    .disabled(move || !any_connected_host())
                    .on_press(toggle_add)
                    .nav_focus_in_trap_when(2, 51, false, any_connected_host, move || {
                        toggle_add();
                        true
                    });
                if is_desktop() {
                    plus.child(hint_on(|| tr("settings.network.rex.add_server"), Placement::Top)).into_element()
                } else {
                    plus.into_element()
                }
            }
        });
        let open_rex_btn = when(
            move || !merged_rows.with(Vec::is_empty),
            move || {
                row_button(Tr("common.open"), false)
                    .test_id("rex-settings-open")
                    .disabled(move || !any_connected_host())
                    .accessibility_label(|| Some(tr("settings.network.rex.open_a11y")))
                    .on_press(move || {
                        let preferred = merged_rows.with_untracked(|rows| {
                            rows.iter().find(|m| m.primary.host.connected()).map(|m| m.primary.host)
                        });
                        desk.request_rex(preferred.or_else(|| untracked(action_host)));
                    })
                    .nav_focus_in_trap_when(2, 50, false, any_connected_host, move || {
                        let preferred = merged_rows.with_untracked(|rows| {
                            rows.iter().find(|m| m.primary.host.connected()).map(|m| m.primary.host)
                        });
                        desk.request_rex(preferred.or_else(|| untracked(action_host)));
                        true
                    })
            },
        );
        let controls = view().flex_row().items_center().gap_1p5().child(open_rex_btn).child(add_btn);
        rex_settings_header(Tr("settings.network.rex.servers_title"), header_subtitle, header_pill, controls)
    };

    let add_editor = when(
        move || show_add.get(),
        move || {
            let make_input = move |val: Signal<String>, placeholder: SharedString, field_label: &'static str| {
                let height = if crate::ui::fingers() { crate::ui::touch_target() } else { 36.0 };
                let text_px = if crate::ui::fingers() { 16.0 } else { 14.0 };
                input()
                    .value(move || val.get())
                    .on_change(move |text: &str| {
                        form_error.set(None);
                        val.set(text.to_owned());
                    })
                    .on_submit(move |_: &str| submit_add())
                    .placeholder(placeholder.to_string())
                    .placeholder_color(|| color(theme().muted_foreground))
                    .caret_color(|| color(theme().ring))
                    .auto_capitalize(AutoCapitalize::None)
                    .auto_correct(false)
                    .label(move || tr(field_label))
                    .w_full()
                    .h(px(height))
                    .px_3()
                    .text_size(px(text_px))
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(|| if crate::ui::grouped() { theme().card } else { theme().background })
            };
            let host_input = {
                let height = if crate::ui::fingers() { crate::ui::touch_target() } else { 36.0 };
                let text_px = if crate::ui::fingers() { 16.0 } else { 14.0 };
                input()
                    .value(move || draft_host.get())
                    .on_change(move |text: &str| {
                        form_error.set(None);
                        if !apply_pair_url(text) {
                            draft_host.set(text.to_owned());
                        }
                    })
                    .on_submit(move |_: &str| submit_add())
                    .placeholder(tr("settings.network.rex.host_placeholder").to_string())
                    .placeholder_color(|| color(theme().muted_foreground))
                    .caret_color(|| color(theme().ring))
                    .auto_capitalize(AutoCapitalize::None)
                    .auto_correct(false)
                    .label(move || tr("settings.network.rex.host_a11y"))
                    .w_full()
                    .h(px(height))
                    .px_3()
                    .text_size(px(text_px))
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(|| if crate::ui::grouped() { theme().card } else { theme().background })
            };
            let qr_scan_section = crate::scanner::scans().then(|| {
                let toggle_qr = row_button(
                    move || {
                        if show_qr_scanner.get() {
                            tr("settings.network.rex.hide_qr")
                        } else {
                            tr("settings.network.rex.scan_qr")
                        }
                    },
                    false,
                )
                .test_id("rex-scan-qr-toggle")
                .on_press(move || show_qr_scanner.update(|v| *v = !*v));
                let scanner_box = when(
                    move || show_qr_scanner.get(),
                    move || {
                        view()
                            .w_full()
                            .h(px(220.0))
                            .rounded(crate::ui::paint::CORNER_MD)
                            .overflow_hidden()
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .child(crate::scanner::scanner(move |seen| match seen {
                                crate::scanner::Seen::Code(text) => {
                                    if !apply_pair_url(&text) {
                                        form_error.set(Some(tr_string("settings.network.rex.error.invalid_qr")));
                                    }
                                }
                                crate::scanner::Seen::Refused => {
                                    show_qr_scanner.set(false);
                                    form_error.set(Some(tr_string("settings.network.rex.error.camera_denied")));
                                }
                                crate::scanner::Seen::NoCamera => {
                                    show_qr_scanner.set(false);
                                    form_error.set(Some(tr_string("settings.network.rex.error.no_camera")));
                                }
                            }))
                    },
                );
                view().gap_2().child(view().flex_row().justify_start().child(toggle_qr)).child(scanner_box)
            });
            let err_line = dynamic(move || {
                form_error.get().map(|msg| {
                    label(SharedString::from(msg), Type::Micro).text_pretty().text_color(crate::ui::paint::DESTRUCTIVE)
                })
            });

            let tailnet_picker = when(tsnet_running, move || {
                let peers_view = dynamic(move || {
                    let Some(peer_host) = action_host() else {
                        return view();
                    };
                    let emb = peer_host.settings().and_then(|s| s.tailscale.embedded).unwrap_or_default();
                    let peers = peer_host.rex_tailnet_peers();
                    let configured = merged_statuses();
                    let suggestions =
                        rex_peer_suggestions(&peers, &configured, emb.dns_name.as_deref(), emb.hostname.as_deref());
                    let loading = peer_host.rex_peers_loading();
                    if loading && suggestions.is_empty() {
                        return view().child(
                            label(Tr("settings.network.rex.looking_peers"), Type::Micro)
                                .text_color(crate::ui::paint::MUTED_FG),
                        );
                    }
                    if suggestions.is_empty() {
                        return view().child(
                            label(Tr("settings.network.rex.no_peers"), Type::Micro)
                                .text_color(crate::ui::paint::MUTED_FG),
                        );
                    }
                    let mut chips = view().flex_row().flex_wrap().items_center().gap_1p5();
                    for peer in suggestions.into_iter().take(12) {
                        let target_host =
                            peer.dns_name.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| peer.hostname.clone());
                        let peer_label = peer.hostname.clone();
                        let online = peer.online;
                        let chip_text = if online {
                            SharedString::from(peer.hostname.clone())
                        } else {
                            tr_args("settings.network.rex.peer_offline", &[("name", &peer.hostname)])
                        };
                        let a11y = tr_args("settings.network.rex.connect_peer_a11y", &[("name", &peer_label)]);
                        let peer_label_nav = peer_label.clone();
                        let target_host_nav = target_host.clone();
                        chips = chips.child(
                            pressable()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .h(px(if crate::ui::fingers() { 38.0 } else { 30.0 }))
                                .px_2p5()
                                .rounded(crate::ui::paint::CORNER_MD)
                                .border_1()
                                .border_color(crate::ui::paint::BORDER)
                                .bg(crate::ui::paint::BACKGROUND)
                                .hover(|s| s.bg(crate::ui::paint::MUTED))
                                .accessibility_label(move || Some(a11y.clone()))
                                .on_press(move || {
                                    form_error.set(None);
                                    show_add.set(false);
                                    reset_form();
                                    peer_host.rex_add_host(Some(peer_label.clone()), target_host.clone(), None);
                                })
                                .nav_focus_in_trap(2, 55, false, move || {
                                    form_error.set(None);
                                    show_add.set(false);
                                    reset_form();
                                    peer_host.rex_add_host(Some(peer_label_nav.clone()), target_host_nav.clone(), None);
                                    true
                                })
                                .child(view().size(px(6.0)).rounded_full().bg(move || {
                                    if online { ink(Ink::Live) } else { theme().muted_foreground.opacity(0.45) }
                                }))
                                .child(
                                    label(move || chip_text.clone(), Type::Micro)
                                        .font_weight(if online { STRONG } else { FontWeight::NORMAL })
                                        .text_color(
                                            move || {
                                                if online { theme().foreground } else { theme().muted_foreground }
                                            },
                                        ),
                                ),
                        );
                    }
                    chips
                });

                let peers_loading = move || action_host().is_some_and(|h| h.rex_peers_loading());
                view()
                    .gap_1p5()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(label(Tr("settings.network.rex.on_tailnet"), Type::Micro).font_weight(STRONG))
                            .child(
                                row_button(
                                    move || {
                                        if peers_loading() {
                                            tr("settings.network.rex.refreshing")
                                        } else {
                                            tr("common.refresh")
                                        }
                                    },
                                    false,
                                )
                                .disabled(peers_loading)
                                .accessibility_label(|| Some(tr("settings.network.rex.refresh_peers_a11y")))
                                .on_press(move || {
                                    if let Some(target) = untracked(action_host) {
                                        target.refresh_rex_tailnet_peers();
                                    }
                                })
                                .nav_focus_in_trap_when(
                                    2,
                                    54,
                                    false,
                                    move || !peers_loading(),
                                    move || {
                                        if let Some(target) = untracked(action_host) {
                                            target.refresh_rex_tailnet_peers();
                                        }
                                        true
                                    },
                                ),
                            ),
                    )
                    .child(peers_view)
            });

            let connect_btn = button(Variant::Primary, Size::Sm, Tr("common.connect"))
                .test_id("rex-connect-submit")
                .accessibility_label(|| Some(tr("settings.network.rex.connect_a11y")))
                .on_press(submit_add)
                .nav_focus_in_trap(2, 56, false, move || {
                    submit_add();
                    true
                });

            let host_row = if crate::ui::compact() {
                view().gap_2().child(host_input).child(view().flex_row().justify_end().child(connect_btn))
            } else {
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(view().flex_1().min_w(px(0.0)).child(host_input))
                    .child(connect_btn)
            };

            let advanced_toggle = pressable()
                .flex_row()
                .items_center()
                .gap_1()
                .py_1()
                .text_color(crate::ui::paint::MUTED_FG)
                .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
                .test_id("rex-advanced-toggle")
                .accessibility_label(|| Some(tr("settings.network.rex.advanced_a11y")))
                .on_press(move || show_advanced.set(!show_advanced.get_untracked()))
                .nav_focus_in_trap(2, 57, false, move || {
                    show_advanced.set(!show_advanced.get_untracked());
                    true
                })
                .child(dynamic(move || {
                    icon(if show_advanced.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0)
                }))
                .child(label(Tr("settings.network.rex.name_and_port"), Type::Micro).font_weight(FontWeight::MEDIUM));

            let advanced_fields = when(
                move || show_advanced.get(),
                move || {
                    let label_input = make_input(
                        draft_label,
                        tr("settings.network.rex.name_placeholder"),
                        "settings.network.rex.name_a11y",
                    );
                    let port_input = make_input(
                        draft_port,
                        SharedString::from(DEFAULT_REX_PORT.to_string()),
                        "settings.network.rex.port_a11y",
                    );
                    let fallbacks_input = make_input(
                        draft_fallbacks,
                        SharedString::from("ssh://user@fallback-ip, ssh://user@backup-host"),
                        "settings.network.rex.host_a11y",
                    );
                    let effective_draft_icon = move || {
                        draft_icon.get().unwrap_or_else(|| {
                            let h = draft_host.get();
                            let l = draft_label.get();
                            icebow_proto::suggest_rex_host_icon(&h, &l, icebow_proto::rex_endpoint_is_local(&h))
                                .to_owned()
                        })
                    };
                    view()
                        .gap_2()
                        .pt_1()
                        .child(
                            view()
                                .gap_1()
                                .child(label(Tr("common.name"), Type::Micro).font_weight(STRONG))
                                .child(label_input),
                        )
                        .child(
                            view()
                                .gap_1()
                                .child(label(Tr("settings.network.rex.icon"), Type::Micro).font_weight(STRONG))
                                .child(rex_icon_picker_row(effective_draft_icon, move |picked| {
                                    draft_icon.set(Some(picked.to_owned()));
                                })),
                        )
                        .child(
                            view()
                                .gap_1()
                                .child(
                                    label(Tr("settings.network.rex.fallback_addresses"), Type::Micro)
                                        .font_weight(STRONG),
                                )
                                .child(fallbacks_input),
                        )
                        .child(
                            view()
                                .gap_1()
                                .child(label(Tr("settings.network.rex.port"), Type::Micro).font_weight(STRONG))
                                .child(port_input),
                        )
                },
            );

            view().child(rule()).child(
                view()
                    .py_3()
                    .gap_2p5()
                    .child(tailnet_picker)
                    .child(qr_scan_section)
                    .child(
                        view()
                            .gap_1()
                            .child(
                                label(Tr("settings.network.rex.enter_host_heading"), Type::Micro).font_weight(STRONG),
                            )
                            .child(host_row),
                    )
                    .child(advanced_toggle)
                    .child(advanced_fields)
                    .child(err_line),
            )
        },
    );

    let resolved_titles = computed(move || {
        merged_rows.with(|rows| {
            rows.iter()
                .map(|m| {
                    let h = &m.primary.status;
                    let (title, _, _) = rex_host_presentation(
                        desk,
                        m.primary.host,
                        &h.host,
                        &h.label,
                        h.icon.as_deref(),
                        h.discovered_from.as_deref(),
                        h.is_local,
                    );
                    (h.label.to_ascii_lowercase(), title)
                })
                .collect::<std::collections::HashMap<String, String>>()
        })
    });
    let host_list = when(
        move || !merged_rows.with(Vec::is_empty),
        move || {
            each(
                move || merged_rows.get(),
                |m: &MergedRexServer| m.key.clone(),
                move |item: ReadSignal<MergedRexServer>, idx: ReadSignal<usize>| {
                    dynamic(move || {
                        let merged = item.get();
                        let idx = idx.get();
                        let primary_host = merged.primary.host;
                        let host_item = &merged.primary.status;
                        let ts_on = merged.primary.tsnet_running;
                        let enabled = host_item.enabled;
                        let notify_blocked = host_item.notify_blocked;
                        let (tone, status_tag, error_detail) = rex_host_compact_status(host_item, ts_on);
                        let base_endpoint = if host_item.port == DEFAULT_REX_PORT || host_item.host.contains("://") {
                            host_item.host.clone()
                        } else {
                            format!("{}:{}", host_item.host, host_item.port)
                        };
                        let with_fallbacks = if host_item.endpoints.is_empty() {
                            base_endpoint.clone()
                        } else {
                            let count = host_item.endpoints.len();
                            tr_args_string(
                                "settings.network.rex.endpoint_fallbacks",
                                &[("endpoint", &base_endpoint), ("count", &count)],
                            )
                        };
                        let local_only_remote = primary_host.elsewhere()
                            && icebow_proto::rex_endpoint_is_local(&host_item.host)
                            && host_item.endpoints.iter().all(|ep| icebow_proto::rex_endpoint_is_local(ep));
                        let endpoint = match host_item.discovered_from.as_deref() {
                            Some(parent) => resolved_titles.with(|titles| {
                                let parent_display =
                                    titles.get(&parent.to_ascii_lowercase()).map(String::as_str).unwrap_or(parent);
                                tr_args_string(
                                    "settings.network.rex.endpoint_via",
                                    &[("endpoint", &base_endpoint), ("parent", &parent_display)],
                                )
                            }),
                            None if local_only_remote => {
                                let parent_display = primary_host.computer_name();
                                tr_args_string(
                                    "settings.network.rex.endpoint_via",
                                    &[("endpoint", &base_endpoint), ("parent", &parent_display)],
                                )
                            }
                            None => with_fallbacks,
                        };
                        let edit_source = merged
                            .targets
                            .iter()
                            .filter(|t| t.status.discovered_from.is_none())
                            .min_by_key(|t| (!t.host.connected(), t.host.elsewhere()));
                        let can_edit = edit_source.is_some();
                        let can_remove = can_edit;
                        let (title, effective_icon, is_local) = rex_host_presentation(
                            desk,
                            primary_host,
                            &host_item.host,
                            &host_item.label,
                            host_item.icon.as_deref(),
                            host_item.discovered_from.as_deref(),
                            host_item.is_local,
                        );
                        let effective_icon = effective_icon.or_else(|| {
                            Some(icebow_proto::suggest_rex_host_icon(&host_item.host, &title, is_local).to_owned())
                        });
                        let row_glyph = crate::screens::rex_host_icon(effective_icon.as_deref());
                        let connected_label = (enabled && host_item.state == RexHostState::Connected)
                            .then(|| host_item.client_label.clone().unwrap_or_else(|| "icebow".to_owned()));
                        let cli_command = connected_label.as_ref().map(|label| format!("rex -C {label} actions"));
                        let mcp_config = connected_label.as_deref().map(rex_mcp_config_snippet);
                        let row_key = merged.key.clone();
                        let edit_trigger: Option<Rc<dyn Fn()>> = edit_source.map(|src| {
                            let row_key_edit = row_key.clone();
                            let cur_label = src.status.label.clone();
                            let cur_icon = effective_icon.clone().unwrap_or_else(|| {
                                icebow_proto::suggest_rex_host_icon(
                                    &src.status.host,
                                    &src.status.label,
                                    src.status.is_local,
                                )
                                .to_owned()
                            });
                            let src_base = if src.status.port == DEFAULT_REX_PORT || src.status.host.contains("://") {
                                src.status.host.clone()
                            } else {
                                format!("{}:{}", src.status.host, src.status.port)
                            };
                            let mut all_eps = vec![src_base];
                            all_eps.extend(src.status.endpoints.clone());
                            let cur_eps = all_eps.join(", ");
                            Rc::new(move || {
                                edit_label.set(cur_label.clone());
                                edit_icon.set(cur_icon.clone());
                                edit_endpoints.set(cur_eps.clone());
                                edit_error.set(None);
                                editing_row_key.set(Some(row_key_edit.clone()));
                            }) as Rc<dyn Fn()>
                        });
                        let toggle_enabled = move |on: bool| {
                            item.with_untracked(|m| {
                                let mut sent = false;
                                for t in &m.targets {
                                    if t.host.connected() {
                                        t.host.rex_set_enabled(&t.status.id, on);
                                        sent = true;
                                    }
                                }
                                if !sent {
                                    m.primary.host.rex_set_enabled(&m.primary.status.id, on);
                                }
                            });
                        };
                        let remove_server = move || {
                            item.with_untracked(|m| {
                                let configured: Vec<(Host, String)> = m
                                    .targets
                                    .iter()
                                    .filter(|t| t.status.discovered_from.is_none())
                                    .map(|t| (t.host, t.status.id.clone()))
                                    .collect();
                                let mut sent = false;
                                for (host, id) in &configured {
                                    if host.connected() {
                                        host.rex_remove_host(id);
                                        sent = true;
                                    }
                                }
                                if !sent && let Some((host, id)) = configured.first() {
                                    host.rex_remove_host(id);
                                }
                            });
                        };
                        let menu = rex_server_menu(
                            title.clone(),
                            enabled,
                            can_remove,
                            cli_command,
                            mcp_config,
                            toggle_enabled,
                            edit_trigger,
                            move |key| item.with_untracked(|m| m.primary.host.say(tr(key))),
                            remove_server,
                        );
                        let toggle_notify = move || {
                            item.with_untracked(|m| {
                                let next = !m.primary.status.notify_blocked;
                                let mut sent = false;
                                for t in &m.targets {
                                    if t.host.connected() {
                                        t.host.rex_set_notify_blocked(&t.status.id, next);
                                        sent = true;
                                    }
                                }
                                if !sent {
                                    m.primary.host.rex_set_notify_blocked(&m.primary.status.id, next);
                                }
                            });
                        };
                        let bell = enabled.then(|| {
                            let bell_spoken = if notify_blocked {
                                tr_args("settings.network.rex.alerts_on_a11y", &[("title", &title)])
                            } else {
                                tr_args("settings.network.rex.alerts_off_a11y", &[("title", &title)])
                            };
                            let bell_test_id = format!("rex-alerts-{}", host_item.id);
                            let btn = rex_settings_icon_button(
                                move || if notify_blocked { Icon::Bell } else { Icon::BellOff },
                                move || notify_blocked,
                                move || bell_spoken.clone(),
                            )
                            .test_id(&bell_test_id)
                            .on_press(toggle_notify)
                            .nav_focus_in_trap(2, 59, false, move || {
                                toggle_notify();
                                true
                            });
                            if is_desktop() {
                                let tip = if notify_blocked {
                                    tr("settings.network.rex.alerts_on")
                                } else {
                                    tr("settings.network.rex.alerts_muted")
                                };
                                btn.child(hint_on(move || tip.clone(), Placement::Top)).into_element()
                            } else {
                                btn.into_element()
                            }
                        });
                        let actions = view().flex_row().items_center().gap_1p5().child(bell).child(menu);
                        let divider = if idx == 0 { rule() } else { rule_inset() };
                        let row_key_match = row_key;
                        let inline_editor =
                            when(move || editing_row_key.with(|cur| cur.as_deref() == Some(row_key_match.as_str())), {
                                move || {
                                    let h = if crate::ui::fingers() { crate::ui::touch_target() } else { 34.0 };
                                    let edit_field = move |val: Signal<String>, placeholder: &'static str| {
                                        input()
                                            .value(move || val.get())
                                            .on_change(move |t: &str| {
                                                edit_error.set(None);
                                                val.set(t.to_owned());
                                            })
                                            .placeholder(placeholder)
                                            .placeholder_color(|| color(theme().muted_foreground))
                                            .caret_color(|| color(theme().ring))
                                            .auto_capitalize(AutoCapitalize::None)
                                            .auto_correct(false)
                                            .w_full()
                                            .h(px(h))
                                            .px_2p5()
                                            .text_size(px(13.0))
                                            .rounded(crate::ui::paint::CORNER_MD)
                                            .border_1()
                                            .border_color(crate::ui::paint::BORDER)
                                            .bg(crate::ui::paint::BACKGROUND)
                                    };
                                    view()
                                        .mb_2()
                                        .p_2p5()
                                        .gap_2()
                                        .rounded(crate::ui::paint::CORNER_MD)
                                        .border_1()
                                        .border_color(crate::ui::paint::BORDER)
                                        .bg(|| theme().muted.opacity(0.45))
                                        .child(
                                            view()
                                                .gap_1()
                                                .child(label(Tr("common.name"), Type::Micro).font_weight(STRONG))
                                                .child(edit_field(edit_label, "Server name")),
                                        )
                                        .child(
                                            view()
                                                .gap_1()
                                                .child(
                                                    label(Tr("settings.network.rex.icon"), Type::Micro)
                                                        .font_weight(STRONG),
                                                )
                                                .child(rex_icon_picker_row(
                                                    move || edit_icon.get(),
                                                    move |picked| edit_icon.set(picked.to_owned()),
                                                )),
                                        )
                                        .child(
                                            view()
                                                .gap_1()
                                                .child(
                                                    label(Tr("settings.network.rex.edit_addresses"), Type::Micro)
                                                        .font_weight(STRONG),
                                                )
                                                .child(edit_field(edit_endpoints, "ssh://primary, ssh://fallback")),
                                        )
                                        .child(dynamic(move || {
                                            edit_error.get().map(|err| {
                                                label(SharedString::from(err), Type::Micro)
                                                    .text_pretty()
                                                    .text_color(crate::ui::paint::DESTRUCTIVE)
                                            })
                                        }))
                                        .child(
                                            view()
                                                .flex_row()
                                                .justify_end()
                                                .gap_2()
                                                .child(
                                                    button(Variant::Default, Size::Xs, Tr("common.cancel"))
                                                        .on_press(move || editing_row_key.set(None)),
                                                )
                                                .child(
                                                    button(Variant::Primary, Size::Xs, Tr("common.save"))
                                                        .test_id("rex-host-edit-save")
                                                        .on_press(move || {
                                                            let eps = parse_fallback_endpoints_input(
                                                                &edit_endpoints.get_untracked(),
                                                            );
                                                            if eps.is_empty() {
                                                                edit_error.set(Some(tr_string(
                                                                    "settings.network.rex.error.enter_host",
                                                                )));
                                                                return;
                                                            }
                                                            let lbl = edit_label.get_untracked();
                                                            let ic = edit_icon.get_untracked();
                                                            item.with_untracked(|m| {
                                                                let target = m
                                                                    .targets
                                                                    .iter()
                                                                    .filter(|t| t.status.discovered_from.is_none())
                                                                    .min_by_key(|t| {
                                                                        (!t.host.connected(), t.host.elsewhere())
                                                                    });
                                                                if let Some(t) = target {
                                                                    t.host.rex_update_host(
                                                                        &t.status.id,
                                                                        (!lbl.trim().is_empty()).then_some(lbl),
                                                                        (!ic.trim().is_empty()).then_some(ic),
                                                                        Some(eps),
                                                                    );
                                                                }
                                                            });
                                                            editing_row_key.set(None);
                                                        }),
                                                ),
                                        )
                                }
                            });
                        view()
                            .child(divider)
                            .child(rex_settings_server_row(
                                row_glyph,
                                title,
                                status_tag,
                                endpoint,
                                tone,
                                error_detail,
                                actions,
                            ))
                            .child(inline_editor)
                    })
                },
            )
        },
    );

    let footnote = view()
        .gap_1()
        .child(when(
            move || merged_rows.with(|rows| rows.iter().any(|m| m.primary.status.enabled)),
            || group_footnote(Tr("settings.network.rex.alerts_footnote")),
        ))
        .child(view().px_1().child(offline_sync_note(desk)));
    group_of_with_footnote(
        || SharedString::from("Rex"),
        view().child(header_row).child(add_editor).child(host_list),
        footnote,
    )
}
