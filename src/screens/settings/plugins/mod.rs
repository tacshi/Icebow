//! Settings → Plugins: unified, synced plugin catalog across paired computers, with per-computer
//! runtime health, Stage shortcuts, config fields, and Keychain-backed secrets relayed in memory
//! over encrypted `icebow/2`.

use icebow_proto::{BuiltInPlugin, Call, CanvasScope, PluginSummary, PluginSyncState, PluginTier};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    CONNECTORS,
    connectors::merged_accounts,
    workspace::{Aim, Open, offline_sync_note},
};
use crate::{
    desk::Desk,
    i18n::{Tr, plugin_description, plugin_name, tr, tr_args, tr_string},
    stage::SurfaceId,
    ui::{
        Emblem, Ink, NavFocusable, STRONG, Size, Type, Variant, button, emblem_of, group_of, ink, label, note,
        off_card, pressable, rule, spaced, toggle,
    },
};

mod add;
mod agent_model;
mod badges;
mod details;
mod fleet;
mod webhooks;

use add::{creator_card, install_section};
use badges::{
    ConnectorReadiness, built_in_capability_pills, connector_display_label, connector_status, installed_badges,
};
use details::plugin_details;
use fleet::{
    MergedPlugin, connected_plugin_hosts, hosts_where, merged_built_ins, merged_plugins, stage_host_for_plugin,
    target_host_for_plugin,
};

const DOT: f32 = 7.0;
const EMBLEM: f32 = 18.0;
const LEAD_GAP: f32 = 8.0;

/// Where an installed plugin's words start: past its dot and its emblem. Its name does, and so does
/// all that is under the name.
const WORDS_INSET: f32 = DOT + LEAD_GAP + EMBLEM + LEAD_GAP;

pub(super) fn page(desk: Desk, open: Open, aim: Signal<Option<Aim>>) -> impl IntoElement {
    desk.look_all_settings();
    let any_supported = move || {
        desk.hosts().iter().any(|h| h.connected() && h.settings().is_some_and(|s| s.supports_plugins))
            || desk.shared_config().plugins.values().any(|p| !p.deleted)
    };
    let status_note = move || {
        let hosts = desk.hosts();
        let any_loaded = hosts.iter().any(|h| h.connected() && h.settings().is_some());
        if any_loaded { tr("settings.plugins.too_old") } else { tr("settings.plugins.asking") }
    };
    view()
        .child(offline_sync_note(desk))
        .child(when(move || !any_supported(), move || off_card(note(status_note))))
        .child(when(any_supported, move || plugins_body(desk, open, aim)))
}

fn plugins_body(desk: Desk, open: Open, aim: Signal<Option<Aim>>) -> impl IntoElement {
    let plugins = move || merged_plugins(desk);
    let built_ins = move || merged_built_ins(desk);
    let expanded: Signal<Option<String>> = signal(None);
    // Expand the targeted plugin whenever `aim` asks for one.
    effect(move || {
        let target = aim.get();
        if let Some(Aim::Plugin(id)) = target {
            untracked(|| {
                aim.set(None);
                expanded.set(plugins().into_iter().find(|plugin| plugin.id == id).map(|plugin| plugin.key));
            });
        }
    });
    let installing: Signal<Option<String>> = signal(None);
    let checking_updates = signal(false);
    let check_updates_seq = stored(0_u64);
    let previewing_update: Signal<Option<String>> = signal(None);
    let applying_update: Signal<Option<String>> = signal(None);

    effect(move || {
        let installed = plugins();
        let failed = desk.trouble().is_some();
        if let Some(pending) = installing.get_untracked()
            && (failed || installed.iter().any(|p| p.id == pending))
        {
            installing.set(None);
        }
        if checking_updates.get_untracked() {
            checking_updates.set(false);
        }
        if let Some(pid) = applying_update.get_untracked()
            && (failed || installed.iter().find(|p| p.id == pid).is_some_and(|p| p.canonical.update.is_none()))
        {
            applying_update.set(None);
        }
    });

    effect(move || {
        let preview_pid = desk.hosts().into_iter().find_map(|h| h.plugin_update_preview().map(|p| p.plugin));
        let failed = desk.trouble().is_some();
        if let Some(pid) = previewing_update.get_untracked()
            && (failed || preview_pid.as_deref() == Some(pid.as_str()))
        {
            previewing_update.set(None);
        }
    });

    let creator_card = creator_card(desk, open);
    let install_section = install_section(desk);

    // Installed plugins list with capability pills and Stage quick-open
    let render_plugin = move |item: ReadSignal<MergedPlugin>, _| {
        let (id, row_key) = item.with_untracked(|m| (m.id.clone(), m.key.clone()));
        let id_stored = stored(id.clone());
        let key_stored = stored(row_key);
        let is_open = move || expanded.with(|cur| cur.as_deref() == Some(key_stored.get().as_str()));
        let toggle_open = move || {
            let rk = key_stored.get();
            expanded.update(|cur| {
                if cur.as_deref() == Some(rk.as_str()) {
                    *cur = None;
                } else {
                    *cur = Some(rk);
                }
            });
        };

        let title = move || {
            item.with(|m| {
                let name = plugin_name(&m.id, &m.canonical.name);
                if m.canonical.version.is_empty() {
                    name
                } else {
                    SharedString::from(format!("{name} \u{00b7} v{}", m.canonical.version))
                }
            })
        };
        let summary = move || {
            item.with(|m| {
                let p = &m.canonical;
                let tier = match p.tier {
                    PluginTier::Declarative => tr_string("settings.plugins.tier.declarative"),
                    PluginTier::Subprocess => tr_string("settings.plugins.tier.subprocess"),
                    PluginTier::Mcp => tr_string("settings.plugins.tier.mcp"),
                    PluginTier::Unknown => tr_string("settings.plugins.tier.unknown"),
                };
                let origin = if p.is_built_in() {
                    format!("{} \u{00b7} ", tr_string("settings.network.ts.built_in_tag"))
                } else {
                    String::new()
                };
                let state = if !m.any_installed && m.any_installing {
                    tr_string("settings.agents.installing")
                } else if !p.enabled {
                    return SharedString::from(format!("{origin}{tier}"));
                } else if m.any_error && m.hosts.len() <= 1 {
                    if p.scorecard.breaker_open {
                        tr_string("settings.plugins.state.stopped_errors")
                    } else {
                        tr_string("common.error")
                    }
                } else if p.running {
                    tr_string("common.running")
                } else {
                    return SharedString::from(format!("{origin}{tier}"));
                };
                SharedString::from(format!("{origin}{tier} \u{00b7} {state}"))
            })
        };

        let dot_color = move || {
            item.with(|m| {
                if m.any_error {
                    theme().destructive
                } else if !m.any_installed || m.any_installing || m.any_secret_syncing {
                    ink(Ink::Attention)
                } else if !m.fleet_enabled {
                    theme().muted_foreground.opacity(0.45)
                } else {
                    ink(Ink::Live)
                }
            })
        };

        let badges = installed_badges(desk, item);

        let row_desc = move || item.with(|m| plugin_description(&m.id, &m.canonical.description));
        let has_row_desc = move || item.with(|m| !m.canonical.description.is_empty());
        let narrow = crate::ui::compact();

        let header_left = pressable()
            .flex_1()
            .min_w_0()
            .flex_row()
            .items_start()
            .gap(px(LEAD_GAP))
            .py_2p5()
            .test_id(&format!("settings-plugin-{id}"))
            .on_press(toggle_open)
            .nav_focus_in_trap(2, 120, false, move || {
                toggle_open();
                true
            })
            .child(
                view()
                    .w(px(DOT))
                    .h(px(EMBLEM))
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(view().size(px(DOT)).rounded_full().bg(dot_color)),
            )
            .child(emblem_of(move || item.with(|m| Emblem::of_plugin(&m.canonical)), EMBLEM))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_row()
                    .flex_wrap()
                    .items_baseline()
                    .gap_1p5()
                    .child(label(title, Type::Step).font_weight(STRONG).flex_shrink(1.0).min_w(px(0.0)))
                    .child(
                        label(summary, Type::Micro)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::MUTED_FG),
                    ),
            );

        let pid_stage = stored(id.clone());
        let open_primary_stage = move |p_id: &str| {
            let m = item.get_untracked();
            if let Some(slug) = m.canonical.canvases.first().cloned()
                && let Some(host) = stage_host_for_plugin(desk, &m)
            {
                desk.show(&host);
                open.set(None);
                desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, p_id, &slug));
            }
        };
        let make_quick_stage = move || {
            when(
                move || item.with(|m| m.any_installed && m.canonical.enabled && !m.canonical.canvases.is_empty()),
                move || {
                    let p_id = pid_stage.get();
                    let p_id_nav = p_id.clone();
                    button(Variant::Soft, Size::Xs, Tr("settings.plugins.open_stage"))
                        .on_press(move || open_primary_stage(&p_id))
                        .nav_focus_in_trap(2, 130, false, move || {
                            open_primary_stage(&p_id_nav);
                            true
                        })
                },
            )
        };

        let missing_connector = move || {
            item.with(|m| {
                if !m.any_installed || !m.canonical.enabled || m.canonical.auth.is_empty() {
                    return None;
                }
                let accounts = merged_accounts(desk);
                m.canonical.auth.iter().find_map(|auth| {
                    let status = connector_status(&auth.provider, &accounts);
                    match status {
                        ConnectorReadiness::NotConnected | ConnectorReadiness::NeedsReauth => {
                            let label_name = connector_display_label(auth);
                            let caption = if matches!(status, ConnectorReadiness::NeedsReauth) {
                                tr_args("settings.plugins.reconnect_name", &[("name", &label_name)])
                            } else {
                                tr_args("settings.plugins.connect_name", &[("name", &label_name)])
                            };
                            Some((m.id.clone(), auth.provider.clone(), caption))
                        }
                        ConnectorReadiness::Connected(_) | ConnectorReadiness::Syncing => None,
                    }
                })
            })
        };
        let make_connect_action = move || {
            when(
                move || missing_connector().is_some(),
                move || {
                    dynamic(move || {
                        let Some((pid, provider, caption)) = missing_connector() else {
                            return view().into_element();
                        };
                        let tid = format!("settings-plugin-connect-{pid}-{provider}");
                        let prov_nav = provider.clone();
                        button(Variant::Soft, Size::Xs, caption)
                            .test_id(&tid)
                            .on_press(move || {
                                aim.set(Some(Aim::Connector(provider.clone())));
                                open.set(Some(CONNECTORS));
                            })
                            .nav_focus_in_trap(2, 128, false, move || {
                                aim.set(Some(Aim::Connector(prov_nav.clone())));
                                open.set(Some(CONNECTORS));
                                true
                            })
                            .into_element()
                    })
                },
            )
        };

        let pid_toggle = stored(id.clone());
        let enabled_switch = when(
            move || item.with(|m| m.any_installed),
            move || {
                toggle(
                    move || tr_args("settings.plugins.enable_a11y", &[("name", &pid_toggle.get())]),
                    move || item.with(|m| m.fleet_enabled),
                    move |on| {
                        let m = item.get_untracked();
                        if let Some(host) = target_host_for_plugin(desk, &m) {
                            host.command(Call::SetPluginEnabled {
                                plugin: pid_toggle.get(),
                                enabled: on,
                                local_only: false,
                            });
                        }
                    },
                )
            },
        );

        let header = view().flex_row().items_center().justify_between().gap_2p5().child(header_left).child(
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child((!narrow).then(make_connect_action))
                .child((!narrow).then(make_quick_stage))
                .child(
                    pressable().flex_shrink_0().px_1p5().py_1().on_press(toggle_open).child(
                        label(
                            move || if is_open() { tr("common.hide") } else { tr("settings.plugins.details") },
                            Type::Meta,
                        )
                        .number_of_lines(1)
                        .text_color(crate::ui::paint::MUTED_FG),
                    ),
                )
                .child(enabled_switch),
        );

        let row_body = view().pb_2p5().gap_1().child(when(has_row_desc, move || note(row_desc))).child(badges).child(
            narrow.then(move || {
                when(
                    move || {
                        missing_connector().is_some()
                            || item.with(|m| m.any_installed && m.canonical.enabled && !m.canonical.canvases.is_empty())
                    },
                    move || {
                        view()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .pt_1()
                            .child(make_connect_action())
                            .child(make_quick_stage())
                    },
                )
            }),
        );

        let trouble = move || {
            item.with(|m| {
                if !m.canonical.trouble.is_empty() && m.hosts.len() <= 1 {
                    SharedString::from(m.canonical.trouble.clone())
                } else if m.hosts.len() <= 1
                    && let Some(first) = m.hosts.first()
                    && let Some(ref st) = first.sync_state
                {
                    match st {
                        PluginSyncState::HashMismatch => tr("settings.plugins.sync.hash_mismatch"),
                        PluginSyncState::Unsupported => tr("settings.plugins.sync.requires_newer"),
                        PluginSyncState::Failed { message } if !message.is_empty() => {
                            SharedString::from(message.clone())
                        }
                        _ => SharedString::default(),
                    }
                } else {
                    SharedString::default()
                }
            })
        };
        let has_trouble = move || !trouble().is_empty();
        let trouble_banner = when(has_trouble, move || {
            view().pb_2().child(label(trouble, Type::Micro).text_color(crate::ui::paint::DESTRUCTIVE))
        });

        let host_banner = move |key: &'static str, tone: fn() -> AdaptiveColor, holds: fn(&PluginSummary) -> bool| {
            let hosts = move || item.with(|plugin| hosts_where(&plugin.hosts, holds));
            when(
                move || !hosts().is_empty(),
                move || {
                    view().pb_2().child(
                        label(move || tr_args(key, &[("hosts", &hosts())]), Type::Micro).text_pretty().text_color(tone),
                    )
                },
            )
        };
        let node_banner =
            host_banner("settings.plugins.waits_for_node", || theme().muted_foreground, |plugin| plugin.waits_for_node);
        let reads_banner =
            host_banner("settings.plugins.reads_files", || ink(Ink::AttentionText), |plugin| plugin.reads_user_files);
        let records_banner =
            host_banner("settings.plugins.records", || ink(Ink::AttentionText), |plugin| plugin.records);

        let id_for_rule = stored(id.clone());
        let details = when(is_open, move || {
            plugin_details(desk, open, aim, item, id_stored.get(), expanded, previewing_update, applying_update)
        });
        let is_last_plugin = move || plugins().last().is_some_and(|p| p.id == id_for_rule.get());

        view()
            .child(header)
            .child(
                view()
                    .pl(px(WORDS_INSET))
                    .child(row_body)
                    .child(trouble_banner)
                    .child(node_banner)
                    .child(reads_banner)
                    .child(records_banner)
                    .child(details),
            )
            .child(when(move || !is_last_plugin(), rule))
    };

    // 5. Optional and removed built-in plugins available to install in one tap
    let available_built_ins = move || {
        let installed = plugins();
        built_ins().into_iter().filter(|b| !installed.iter().any(|p| p.id == b.id)).collect::<Vec<_>>()
    };

    let render_built_in = move |item: ReadSignal<BuiltInPlugin>, _| {
        let id = item.with_untracked(|p| p.id.clone());
        let id_stored = stored(id.clone());
        let title = move || {
            item.with(|p| {
                let name = plugin_name(&p.id, &p.name);
                SharedString::from(format!("{name} \u{00b7} v{}", p.version))
            })
        };
        let tier_label = move || {
            item.with(|p| match p.tier {
                PluginTier::Declarative => tr("settings.plugins.tier.declarative"),
                PluginTier::Subprocess => tr("settings.plugins.tier.subprocess"),
                PluginTier::Mcp => tr("settings.plugins.tier.mcp"),
                PluginTier::Unknown => tr("settings.plugins.tier.unknown"),
            })
        };
        let desc = move || item.with(|p| plugin_description(&p.id, &p.description));
        let has_desc = move || item.with(|p| !p.description.is_empty());
        let is_installing = move || installing.with(|cur| cur.as_deref() == Some(id_stored.get().as_str()));

        let badges = dynamic(move || {
            let pills = built_in_capability_pills(&item.get());
            if pills.is_empty() {
                return view().into_element();
            }
            view().flex_row().flex_wrap().gap_1p5().pt_1().children(pills).into_element()
        });

        let install_test_id = format!("settings-builtin-plugin-install-{id}");
        let caption = move || {
            if is_installing() { tr("settings.agents.installing") } else { tr("common.install") }
        };
        let do_install = move || {
            let pid = id_stored.get();
            let Some(host) = untracked(|| desk.primary_connected_host()) else { return };
            if host.ask(Call::InstallBuiltInPlugin { plugin: pid.clone() }) {
                installing.set(Some(pid));
            } else {
                host.say(tr_string("common.host_did_not_hear"));
            }
        };
        let action = button(Variant::Soft, Size::Xs, caption)
            .test_id(&install_test_id)
            .disabled(is_installing)
            .on_press(do_install)
            .nav_focus_in_trap_when(
                2,
                190,
                false,
                move || !is_installing(),
                move || {
                    do_install();
                    true
                },
            );

        let row = view()
            .flex_row()
            .items_start()
            .justify_between()
            .gap_3()
            .py_2p5()
            .test_id(&format!("settings-builtin-plugin-{id}"))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_row()
                    .items_start()
                    .gap(px(LEAD_GAP))
                    .child(emblem_of(move || item.with(Emblem::of_built_in), EMBLEM))
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_baseline()
                                    .gap_2()
                                    .child(label(title, Type::Step).font_weight(STRONG).flex_shrink(1.0).min_w(px(0.0)))
                                    .child(
                                        label(tier_label, Type::Micro)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .text_color(crate::ui::paint::MUTED_FG),
                                    ),
                            )
                            .child(when(has_desc, move || note(desc)))
                            .child(badges),
                    ),
            )
            .child(view().flex_shrink_0().pt_0p5().child(action));

        let last = move || available_built_ins().last().is_some_and(|p| p.id == id_stored.get());
        view().child(row).child(when(move || !last(), rule))
    };

    let built_in_section = when(
        move || !available_built_ins().is_empty(),
        move || {
            group_of(
                crate::i18n::Tr("settings.plugins.available"),
                spaced(view().child(each(available_built_ins, |p: &BuiltInPlugin| p.id.clone(), render_built_in))),
            )
        },
    );

    let check_updates_bar = when(
        move || !plugins().is_empty(),
        move || {
            let caption = move || {
                if checking_updates.get() {
                    crate::i18n::tr("common.checking")
                } else {
                    crate::i18n::tr("settings.plugins.check_updates")
                }
            };
            let check_updates = move || {
                let hosts = untracked(|| connected_plugin_hosts(desk));
                if hosts.is_empty() {
                    return;
                }
                let mut sent = false;
                for h in hosts {
                    sent |= h.ask(Call::CheckPluginUpdates { plugin: None });
                }
                if sent {
                    let seq = check_updates_seq.with(|n| {
                        *n = n.wrapping_add(1);
                        *n
                    });
                    checking_updates.set(true);
                    drop(spawn(async move {
                        timer(std::time::Duration::from_secs(4)).await;
                        if check_updates_seq.try_with(|cur| *cur == seq).unwrap_or(false) {
                            let _ = checking_updates.try_set(false);
                        }
                    }));
                }
            };
            view().child(rule()).child(
                view().flex_row().items_center().justify_end().pt_2().child(
                    button(Variant::Soft, Size::Xs, caption)
                        .test_id("plugins-check-updates")
                        .disabled(move || checking_updates.get())
                        .on_press(check_updates)
                        .nav_focus_in_trap_when(
                            2,
                            185,
                            false,
                            move || !checking_updates.get(),
                            move || {
                                check_updates();
                                true
                            },
                        ),
                ),
            )
        },
    );

    view()
        .child(creator_card)
        .child(install_section)
        .child(group_of(
            crate::i18n::Tr("settings.plugins.installed"),
            spaced(
                view()
                    .child(when(move || plugins().is_empty(), move || note(crate::i18n::Tr("settings.plugins.empty"))))
                    .child(each(plugins, |p: &MergedPlugin| p.key.clone(), render_plugin))
                    .child(check_updates_bar),
            ),
        ))
        .child(built_in_section)
}
