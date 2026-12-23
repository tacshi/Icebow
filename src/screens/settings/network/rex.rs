//! Settings → Network: Rex server management section and status/peer helpers.

use std::rc::Rc;

use icebow_proto::{DEFAULT_REX_PORT, EmbeddedTailscaleState, RexHostState, RexHostStatus, TailscalePeer};
use nsh_base::{MenuButtonItem, PopoverEvent, input, popover, theme};
use nsh_core::prelude::*;

use super::rex_section_visible;
use crate::{
    desk::Desk,
    host::Host,
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    keybindings::{NavZone, focus_scope},
    screens::rex_host_presentation,
    ui::{
        Corner, Icon, Ink, NavFocusable, Pick, RexSettingsTone, STRONG, Size, Type, Variant, animate_popover, button,
        corner, glides, group_footnote, group_of_with_footnote, hint_on, icon, ink, label, pressable,
        rex_settings_header, rex_settings_icon_button, rex_settings_server_row, row_button, rule, rule_inset,
        scope_pick, small_icon_button, system_menu,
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
                0 => tr_string("settings.network.rex.status.sessions_zero"),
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

fn rex_server_menu(
    title: String,
    enabled: bool,
    can_remove: bool,
    cli_command: Option<String>,
    mcp_config: Option<String>,
    on_toggle_enabled: impl Fn(bool) + Copy + 'static,
    on_remove: impl Fn() + Copy + 'static,
) -> AnyElement {
    let menu_a11y = tr_args_string("settings.network.rex.menu.more_a11y", &[("title", &title)]);
    let toggle_key = if enabled { "common.disconnect" } else { "common.connect" };
    if !is_desktop() {
        let cli_for_items = cli_command.clone();
        let cli_for_select = cli_command;
        let mcp_for_items = mcp_config.clone();
        let mcp_for_select = mcp_config;
        let trigger = view()
            .size(px(32.0))
            .items_center()
            .justify_center()
            .rounded(|| corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| if crate::ui::grouped() { theme().card } else { theme().background })
            .text_color(|| theme().muted_foreground)
            .child(icon(Icon::More, 15.0));
        return system_menu(
            move || SharedString::from(menu_a11y.clone()),
            move || {
                let mut items = vec![MenuButtonItem::new("toggle", tr(toggle_key))];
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
                "copy-cli" => {
                    if let Some(cmd) = &cli_for_select {
                        drop(set_clipboard_text(cmd.clone()));
                    }
                }
                "copy-mcp" => {
                    if let Some(cfg) = &mcp_for_select {
                        drop(set_clipboard_text(cfg.clone()));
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
                .rounded(|| corner(Corner::Small))
                .text_color(|| theme().foreground)
                .hover(|s| s.bg(|| theme().muted))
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
                    .rounded(|| corner(Corner::Small))
                    .text_color(|| theme().foreground)
                    .hover(|s| s.bg(|| theme().muted))
                    .test_id("rex-host-copy-cli")
                    .on_press(move || {
                        open.set(false);
                        drop(set_clipboard_text(cmd.clone()));
                    })
                    .nav_focus_in_trap(1, 10, false, move || {
                        open.set(false);
                        drop(set_clipboard_text(cmd_nav.clone()));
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
                    .rounded(|| corner(Corner::Small))
                    .text_color(|| theme().foreground)
                    .hover(|s| s.bg(|| theme().muted))
                    .test_id("rex-host-copy-mcp")
                    .on_press(move || {
                        open.set(false);
                        drop(set_clipboard_text(cfg.clone()));
                    })
                    .nav_focus_in_trap(2, 10, false, move || {
                        open.set(false);
                        drop(set_clipboard_text(cfg_nav.clone()));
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
                    .rounded(|| corner(Corner::Small))
                    .text_color(|| theme().destructive)
                    .hover(|s| s.bg(|| theme().muted))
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
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().popover)
                .text_color(|| theme().popover_foreground)
                .shadow_lg()
                .child(toggle_item)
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

pub(super) fn rex_group(desk: Desk, own: Host) -> impl IntoElement {
    let show_add = signal(false);
    let show_advanced = signal(false);
    let draft_host = signal(String::new());
    let draft_label = signal(String::new());
    let draft_port = signal(String::new());
    let form_error = signal(Option::<String>::None);

    let remote_host = own.elsewhere();
    if remote_host && untracked(|| own.connected() && own.settings().is_none()) {
        own.look_settings();
    }

    let tsnet_running = move || {
        own.settings()
            .and_then(|s| s.tailscale.embedded)
            .is_some_and(|e| e.enabled && e.state == EmbeddedTailscaleState::Running)
    };
    let rex_hosts = move || own.settings().map(|s| s.rex_hosts).unwrap_or_default();

    let reset_form = move || {
        draft_host.set(String::new());
        draft_label.set(String::new());
        draft_port.set(String::new());
        show_advanced.set(false);
        form_error.set(None);
    };

    let submit_add = move || {
        let raw_host = draft_host.get_untracked().trim().to_owned();
        if raw_host.is_empty() {
            form_error.set(Some(tr_string("settings.network.rex.error.enter_host")));
            return;
        }
        if raw_host.chars().any(|c| c.is_whitespace() || c.is_control()) {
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
        form_error.set(None);
        show_add.set(false);
        reset_form();
        own.rex_add_host(label_opt, raw_host, port);
    };

    let header_pill = move || -> Option<(bool, SharedString)> {
        let hosts = rex_hosts();
        if (remote_host && !own.connected()) || hosts.is_empty() {
            return None;
        }
        let connected = hosts.iter().filter(|h| h.enabled && h.state == RexHostState::Connected).count();
        Some((connected > 0, SharedString::from(format!("{connected}/{}", hosts.len()))))
    };

    let header_subtitle = move || -> SharedString {
        let hosts = rex_hosts();
        if remote_host && !own.connected() {
            let computer = own.computer_name();
            return tr_args("settings.network.rex.subtitle.offline", &[("computer", &computer)]);
        }
        let ts_on = tsnet_running();
        let all_need_ts = !hosts.is_empty() && hosts.iter().all(|h| icebow_proto::rex_host_requires_tailscale(&h.host));
        if !ts_on && (hosts.is_empty() || all_need_ts) {
            if remote_host {
                let computer = own.computer_name();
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
        if remote_host {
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
                if untracked(tsnet_running) {
                    own.refresh_rex_tailnet_peers();
                }
            }
        };
        let add_btn = dynamic(move || {
            if show_add.get() {
                row_button(Tr("common.close"), false)
                    .test_id("rex-add-server")
                    .disabled(move || remote_host && !own.connected())
                    .accessibility_label(|| Some(tr("settings.network.rex.close_add_a11y")))
                    .on_press(toggle_add)
                    .nav_focus_in_trap_when(
                        2,
                        51,
                        false,
                        move || !remote_host || own.connected(),
                        move || {
                            toggle_add();
                            true
                        },
                    )
                    .into_element()
            } else {
                let plus = rex_settings_icon_button(|| Icon::Plus, || false, || tr("settings.network.rex.add_server"))
                    .test_id("rex-add-server")
                    .disabled(move || remote_host && !own.connected())
                    .on_press(toggle_add)
                    .nav_focus_in_trap_when(
                        2,
                        51,
                        false,
                        move || !remote_host || own.connected(),
                        move || {
                            toggle_add();
                            true
                        },
                    );
                if is_desktop() {
                    plus.child(hint_on(|| tr("settings.network.rex.add_server"), Placement::Top)).into_element()
                } else {
                    plus.into_element()
                }
            }
        });
        let open_rex_btn = when(
            move || !rex_hosts().is_empty(),
            move || {
                row_button(Tr("common.open"), false)
                    .test_id("rex-settings-open")
                    .disabled(move || remote_host && !own.connected())
                    .accessibility_label(|| Some(tr("settings.network.rex.open_a11y")))
                    .on_press(move || {
                        desk.request_rex(Some(own));
                    })
                    .nav_focus_in_trap_when(
                        2,
                        50,
                        false,
                        move || !remote_host || own.connected(),
                        move || {
                            desk.request_rex(Some(own));
                            true
                        },
                    )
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
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| if crate::ui::grouped() { theme().card } else { theme().background })
            };
            let host_input =
                make_input(draft_host, tr("settings.network.rex.host_placeholder"), "settings.network.rex.host_a11y");
            let err_line = dynamic(move || {
                form_error.get().map(|msg| {
                    label(SharedString::from(msg), Type::Micro).text_pretty().text_color(|| theme().destructive)
                })
            });

            let tailnet_picker = when(tsnet_running, move || {
                let peers_view = dynamic(move || {
                    let emb = own.settings().and_then(|s| s.tailscale.embedded).unwrap_or_default();
                    let peers = own.rex_tailnet_peers();
                    let configured = rex_hosts();
                    let suggestions =
                        rex_peer_suggestions(&peers, &configured, emb.dns_name.as_deref(), emb.hostname.as_deref());
                    let loading = own.rex_peers_loading();
                    if loading && suggestions.is_empty() {
                        return view().child(
                            label(Tr("settings.network.rex.looking_peers"), Type::Micro)
                                .text_color(|| theme().muted_foreground),
                        );
                    }
                    if suggestions.is_empty() {
                        return view().child(
                            label(Tr("settings.network.rex.no_peers"), Type::Micro)
                                .text_color(|| theme().muted_foreground),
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
                        chips =
                            chips.child(
                                pressable()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .h(px(if crate::ui::fingers() { 38.0 } else { 30.0 }))
                                    .px_2p5()
                                    .rounded(|| corner(Corner::Medium))
                                    .border_1()
                                    .border_color(|| theme().border)
                                    .bg(|| theme().background)
                                    .hover(|s| s.bg(|| theme().muted))
                                    .accessibility_label(move || Some(a11y.clone()))
                                    .on_press(move || {
                                        form_error.set(None);
                                        show_add.set(false);
                                        reset_form();
                                        own.rex_add_host(Some(peer_label.clone()), target_host.clone(), None);
                                    })
                                    .nav_focus_in_trap(2, 55, false, move || {
                                        form_error.set(None);
                                        show_add.set(false);
                                        reset_form();
                                        own.rex_add_host(Some(peer_label_nav.clone()), target_host_nav.clone(), None);
                                        true
                                    })
                                    .child(view().size(px(6.0)).rounded_full().bg(move || {
                                        if online { ink(Ink::Live) } else { theme().muted_foreground.opacity(0.45) }
                                    }))
                                    .child(
                                        label(move || chip_text.clone(), Type::Micro)
                                            .font_weight(if online { STRONG } else { FontWeight::NORMAL })
                                            .text_color(move || {
                                                if online { theme().foreground } else { theme().muted_foreground }
                                            }),
                                    ),
                            );
                    }
                    chips
                });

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
                                        if own.rex_peers_loading() {
                                            tr("settings.network.rex.refreshing")
                                        } else {
                                            tr("common.refresh")
                                        }
                                    },
                                    false,
                                )
                                .disabled(move || own.rex_peers_loading())
                                .accessibility_label(|| Some(tr("settings.network.rex.refresh_peers_a11y")))
                                .on_press(move || own.refresh_rex_tailnet_peers())
                                .nav_focus_in_trap_when(
                                    2,
                                    54,
                                    false,
                                    move || !own.rex_peers_loading(),
                                    move || {
                                        own.refresh_rex_tailnet_peers();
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
                .text_color(|| theme().muted_foreground)
                .hover(|s| s.text_color(|| theme().foreground))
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
        rex_hosts()
            .into_iter()
            .map(|h| {
                let (title, _, _) = rex_host_presentation(
                    own,
                    &h.host,
                    &h.label,
                    h.icon.as_deref(),
                    h.discovered_from.as_deref(),
                    h.is_local,
                );
                (h.label.to_ascii_lowercase(), title)
            })
            .collect::<std::collections::HashMap<String, String>>()
    });
    let host_list = when(
        move || !rex_hosts().is_empty(),
        move || {
            each(
                rex_hosts,
                |h: &RexHostStatus| h.id.clone(),
                move |item: ReadSignal<RexHostStatus>, idx: ReadSignal<usize>| {
                    let id = item.with_untracked(|h| h.id.clone());
                    let id_toggle = stored(id.clone());
                    let id_notify = stored(id.clone());
                    let id_remove = stored(id);
                    dynamic(move || {
                        let host_item = item.get();
                        let idx = idx.get();
                        let ts_on = tsnet_running();
                        let enabled = host_item.enabled;
                        let notify_blocked = host_item.notify_blocked;
                        let (tone, status_tag, error_detail) = rex_host_compact_status(&host_item, ts_on);
                        let base_endpoint = if host_item.port == DEFAULT_REX_PORT || host_item.host.contains("://") {
                            host_item.host.clone()
                        } else {
                            format!("{}:{}", host_item.host, host_item.port)
                        };
                        let endpoint = match host_item.discovered_from.as_deref() {
                            Some(parent) => resolved_titles.with(|titles| {
                                let parent_display =
                                    titles.get(&parent.to_ascii_lowercase()).map(String::as_str).unwrap_or(parent);
                                tr_args_string(
                                    "settings.network.rex.endpoint_via",
                                    &[("endpoint", &base_endpoint), ("parent", &parent_display)],
                                )
                            }),
                            None => base_endpoint,
                        };
                        let can_remove = host_item.discovered_from.is_none();
                        let title = rex_host_presentation(
                            own,
                            &host_item.host,
                            &host_item.label,
                            host_item.icon.as_deref(),
                            host_item.discovered_from.as_deref(),
                            host_item.is_local,
                        )
                        .0;
                        let connected_label = (enabled && host_item.state == RexHostState::Connected)
                            .then(|| host_item.client_label.clone().unwrap_or_else(|| "icebow".to_owned()));
                        let cli_command = connected_label.as_ref().map(|label| format!("rex -C {label} actions"));
                        let mcp_config = connected_label.as_deref().map(rex_mcp_config_snippet);
                        let menu = rex_server_menu(
                            title.clone(),
                            enabled,
                            can_remove,
                            cli_command,
                            mcp_config,
                            move |on| id_toggle.with(|id| own.rex_set_enabled(id, on)),
                            move || id_remove.with(|id| own.rex_remove_host(id)),
                        );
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
                            .on_press(move || id_notify.with(|id| own.rex_set_notify_blocked(id, !notify_blocked)))
                            .nav_focus_in_trap(2, 59, false, move || {
                                id_notify.with(|id| own.rex_set_notify_blocked(id, !notify_blocked));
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
                        view().child(divider).child(rex_settings_server_row(
                            Icon::Terminal,
                            title,
                            status_tag,
                            endpoint,
                            tone,
                            error_detail,
                            actions,
                        ))
                    })
                },
            )
        },
    );

    let group_title = move || -> SharedString {
        if remote_host {
            SharedString::from(format!("Rex \u{00b7} {}", own.computer_name()))
        } else {
            SharedString::from("Rex")
        }
    };
    let footnote = when(
        move || rex_hosts().iter().any(|h| h.enabled),
        || group_footnote(Tr("settings.network.rex.alerts_footnote")),
    );
    group_of_with_footnote(group_title, view().child(header_row).child(add_editor).child(host_list), footnote)
}

pub(super) fn mobile_rex_section(desk: Desk) -> impl IntoElement {
    effect(move || {
        for host in desk.hosts() {
            if host.has_host() && host.elsewhere() && host.connected() && untracked(|| host.settings().is_none()) {
                host.look_settings();
            }
        }
    });
    let ts_hosts = move || {
        desk.hosts()
            .into_iter()
            .filter(|host| host.has_host() && rex_section_visible(host.settings().as_ref(), false))
            .collect::<Vec<_>>()
    };
    let shown = signal(untracked(|| desk.current()));
    when(
        move || !ts_hosts().is_empty(),
        move || {
            let effective = move || {
                let hosts = ts_hosts();
                let cur = shown.get();
                if hosts.contains(&cur) { cur } else { hosts.into_iter().next().unwrap_or(cur) }
            };
            let all = move || {
                ts_hosts()
                    .into_iter()
                    .map(|host| Pick { key: host.key(), name: host.computer_name(), about: SharedString::default() })
                    .collect::<Vec<_>>()
            };
            let choose = move |key: &SharedString| {
                if let Some(host) = ts_hosts().into_iter().find(|host| host.key() == *key) {
                    shown.set(host);
                }
            };
            let which = when(
                move || ts_hosts().len() > 1,
                move || {
                    scope_pick("settings.network.rex.computer", Icon::Computer, all, move || effective().key(), choose)
                },
            );
            view().child(which).child(dynamic(move || {
                let host = effective();
                untracked(|| rex_group(desk, host).into_element())
            }))
        },
    )
}
