//! The expanded view of one installed plugin.

use std::rc::Rc;

use icebow_proto::{
    Call, CanvasScope, MAX_PINNED_DOCK_ITEMS, PluginAuthSpec, PluginCommandSpec, PluginConfigKind, PluginDockItem,
    PluginNetworkAccess, PluginScheduleSummary, PluginSecretStatus, PluginSourceKind, PluginSyncState, PluginTier,
    PluginToolApproval, PluginToolSummary, Schedule, SyncedPlugin, valid_pinned_spell,
};
use nsh_base::theme;
use nsh_core::prelude::*;
use serde_json::Value;

use crate::screens::settings::{
    CONNECTORS,
    connectors::merged_accounts,
    workspace::{Aim, Open, schedule_line},
};
use crate::{
    desk::Desk,
    i18n::{
        Tr, l, plugin_canvas_slug, plugin_config_description, plugin_config_label, plugin_config_option_about,
        plugin_config_option_name, plugin_dock_label, plugin_secret_description, plugin_secret_label, tr, tr_args,
        tr_args_string, tr_string,
    },
    stage::SurfaceId,
    ui::{
        Icon, Ink, NavFocusable, Pick, PickStyle, RowIconTone, STRONG, Size, Type, Variant, button, ink, label, note,
        pick, plugin_secret_field, plugin_trouble, plugin_trouble_strip, plugin_update_box, quiet_kept_field,
        row_button, row_ghost_icon_button, setting, toggle,
    },
};

use super::agent_model::plugin_agent_model_field;
use super::badges::{ConnectorReadiness, connector_display_label, connector_status};
use super::fleet::{
    ConfigRow, HostPluginEntry, MergedPlugin, config_rows, host_by_home, host_has_error, host_status_text,
    kept_schedules, now_unix_ms, stage_host_for_plugin, synced_pinned_dock, target_host_for_plugin, toggle_pin_key,
    update_host_for_plugin, write_synced_pinned_dock,
};
use super::webhooks::webhooks_section;

pub(super) fn plugin_notices_row(
    show: impl Fn() -> bool + Copy + 'static,
    name: impl Fn() -> String + Copy + 'static,
    checked: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    when(show, move || {
        let a11y = move || tr_args("settings.plugins.notices.toggle_a11y", &[("name", &name())]);
        let control = toggle(a11y, checked, on_toggle);
        setting(Tr("settings.plugins.notices.title"), Tr("settings.plugins.notices.about"), control, false)
    })
}

pub(super) fn remove_plugin_button(
    plugin_id: &str,
    expanded: Signal<Option<String>>,
    on_remove: impl Fn(String) + 'static,
) -> impl IntoElement {
    let pid_remove = stored(plugin_id.to_owned());
    let on_remove = Rc::new(on_remove);
    let confirm_remove = {
        let on_remove = Rc::clone(&on_remove);
        move || {
            let plugin = pid_remove.get();
            let on_remove = Rc::clone(&on_remove);
            crate::ui::confirm_destructive(
                tr_args("confirm.remove_plugin_title", &[("name", &plugin)]),
                tr("confirm.remove_plugin_about"),
                tr("common.remove"),
                move || {
                    let _ = expanded.try_set(None);
                    on_remove(plugin);
                },
            );
        }
    };
    let confirm_remove_nav = confirm_remove.clone();
    let named = SharedString::from(plugin_id.to_owned());
    row_ghost_icon_button(
        || Icon::Trash,
        RowIconTone::Danger,
        || false,
        || tr("common.remove"),
        move || SharedString::from(format!("{}: {named}", tr("common.remove"))),
    )
    .test_id(&format!("settings-plugin-remove-{plugin_id}"))
    .on_press(confirm_remove)
    .nav_focus_in_trap(2, 180, false, move || {
        confirm_remove_nav();
        true
    })
}

/// The expanded part of an installed plugin's row: where it runs, its update, Stage and dock
/// shortcuts, settings, secrets, and the reload, share, and remove actions.
#[allow(clippy::too_many_arguments)]
pub(super) fn plugin_details(
    desk: Desk,
    open: Open,
    aim: Signal<Option<Aim>>,
    item: ReadSignal<MergedPlugin>,
    pid: String,
    expanded: Signal<Option<String>>,
    previewing_update: Signal<Option<String>>,
    applying_update: Signal<Option<String>>,
) -> impl IntoElement {
    let trouble = plugin_trouble_strip(move || {
        item.with(|m| {
            let runs = m.any_installed && m.canonical.tier != PluginTier::Declarative;
            plugin_trouble(runs && m.canonical.enabled, &m.canonical.scorecard)
        })
    });

    let notices_row = {
        let pid_notices = stored(pid.clone());
        plugin_notices_row(
            move || item.with(|m| m.any_installed && m.canonical.inject.iter().any(|cap| cap == "notices")),
            move || item.with(|m| m.canonical.name.clone()),
            move || item.with(|m| m.canonical.notices_enabled),
            move |on| {
                let m = item.get_untracked();
                if let Some(host) = target_host_for_plugin(desk, &m) {
                    host.command(Call::SetPluginNotices { plugin: pid_notices.get(), enabled: on });
                }
            },
        )
    };

    let computers_section = {
        let pid_hosts = stored(pid.clone());
        let show_hosts = move || item.with(|m| m.synced && m.hosts.len() > 1);
        when(show_hosts, move || {
            let host_entries = move || item.with(|m| m.hosts.clone());
            let one_host = move |entry: ReadSignal<HostPluginEntry>, _| {
                let home = entry.with_untracked(|e| e.home.clone());
                let home_stored = stored(home);
                let host_name = move || entry.with(|e| SharedString::from(e.name.clone()));
                let status_line = move || {
                    let plats = item.with(|m| m.platforms.clone());
                    entry.with(|e| SharedString::from(host_status_text(e, &plats)))
                };
                let entry_dot = move || {
                    entry.with(|e| {
                        if !e.connected
                            || matches!(
                                e.sync_state,
                                Some(PluginSyncState::UnsupportedPlatform | PluginSyncState::IdConflict)
                            )
                        {
                            theme().muted_foreground.opacity(0.45)
                        } else if host_has_error(e) {
                            theme().destructive
                        } else if matches!(
                            e.sync_state,
                            Some(
                                PluginSyncState::Installing
                                    | PluginSyncState::WaitingForSource
                                    | PluginSyncState::Unknown
                            )
                        ) || e.summary.is_none()
                            || e.missing_secret
                        {
                            ink(Ink::Attention)
                        } else if e.summary.as_ref().is_some_and(|s| s.enabled) {
                            ink(Ink::Live)
                        } else {
                            theme().muted_foreground.opacity(0.45)
                        }
                    })
                };
                let can_stage = move || {
                    entry.with(|e| {
                        e.connected && e.summary.as_ref().is_some_and(|s| s.enabled && !s.canvases.is_empty())
                    })
                };
                let can_reload = move || entry.with(|e| e.connected && e.summary.is_some());
                let host_trouble = move || {
                    entry.with(|e| {
                        e.summary
                            .as_ref()
                            .filter(|s| !s.trouble.is_empty())
                            .map(|s| SharedString::from(s.trouble.clone()))
                            .unwrap_or_default()
                    })
                };
                let has_host_trouble = move || !host_trouble().is_empty();
                view()
                    .gap_1()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .flex_1()
                                    .child(view().size(px(6.0)).rounded_full().bg(entry_dot).flex_shrink_0())
                                    .child(
                                        label(host_name, Type::Meta)
                                            .font_weight(STRONG)
                                            .number_of_lines(1)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0)),
                                    )
                                    .child(
                                        label(status_line, Type::Micro)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .text_color(crate::ui::paint::MUTED_FG),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .flex_shrink_0()
                                    .child(when(can_stage, move || {
                                        button(Variant::Soft, Size::Xs, Tr("settings.plugins.open_stage")).on_press(
                                            move || {
                                                let h_path = home_stored.get();
                                                let slug = entry.with_untracked(|e| {
                                                    e.summary.as_ref().and_then(|s| s.canvases.first().cloned())
                                                });
                                                if let Some(slug) = slug
                                                    && let Some(host) = host_by_home(desk, &h_path)
                                                {
                                                    desk.show(&host);
                                                    open.set(None);
                                                    desk.stage().open(SurfaceId::canvas_scoped(
                                                        &CanvasScope::Host,
                                                        &pid_hosts.get(),
                                                        &slug,
                                                    ));
                                                }
                                            },
                                        )
                                    }))
                                    .child(when(can_reload, move || {
                                        button(Variant::Default, Size::Xs, Tr("settings.plugins.reload")).on_press(
                                            move || {
                                                let h_path = home_stored.get();
                                                if let Some(host) = host_by_home(desk, &h_path) {
                                                    host.command(Call::ReloadPlugin { plugin: pid_hosts.get() });
                                                }
                                            },
                                        )
                                    }))
                                    .child(when(can_reload, move || {
                                        let host_label = entry.with_untracked(|e| e.name.clone());
                                        toggle(
                                            move || {
                                                tr_args(
                                                    "settings.plugins.enable_on_a11y",
                                                    &[("name", &pid_hosts.get()), ("host", &host_label)],
                                                )
                                            },
                                            move || entry.with(|e| e.summary.as_ref().is_some_and(|s| s.enabled)),
                                            move |on| {
                                                let h_path = home_stored.get();
                                                if let Some(host) = host_by_home(desk, &h_path) {
                                                    host.command(Call::SetPluginEnabled {
                                                        plugin: pid_hosts.get(),
                                                        enabled: on,
                                                        local_only: true,
                                                    });
                                                }
                                            },
                                        )
                                    })),
                            ),
                    )
                    .child(when(has_host_trouble, move || {
                        view()
                            .pl(px(14.0))
                            .child(label(host_trouble, Type::Micro).text_color(crate::ui::paint::DESTRUCTIVE))
                    }))
            };
            view()
                .gap_1p5()
                .p_2p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(|| theme().muted.opacity(0.35))
                .child(
                    label(Tr("settings.agents.computers"), Type::Micro)
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(each(host_entries, |e: &HostPluginEntry| e.home.to_string_lossy().into_owned(), one_host))
        })
    };

    let schedule_owner_row = {
        let pid_sched = stored(pid.clone());
        let show_owner = move || {
            item.with(|m| {
                m.synced
                    && m.hosts.len() > 1
                    && m.canonical.runs_on_one_host()
                    && m.hosts.iter().any(|h| !h.host_id.is_empty())
            })
        };
        when(show_owner, move || {
            let choices = move || {
                item.with(|m| {
                    let mut opts: Vec<Pick> = Vec::new();
                    if !m.canonical.single_host && m.canonical.webhooks.is_empty() {
                        opts.push(Pick {
                            key: SharedString::default(),
                            name: tr("settings.plugins.schedule.every_computer"),
                            about: SharedString::default(),
                        });
                    }
                    for h in &m.hosts {
                        if h.host_id.is_empty() {
                            continue;
                        }
                        opts.push(Pick {
                            key: SharedString::from(h.host_id.clone()),
                            name: SharedString::from(h.name.clone()),
                            about: SharedString::default(),
                        });
                    }
                    opts
                })
            };
            let selected = move || {
                item.with(|m| {
                    let id = m.schedule_host.clone().unwrap_or_default();
                    if id.is_empty() || m.hosts.iter().any(|h| h.host_id == id) {
                        SharedString::from(id)
                    } else {
                        SharedString::default()
                    }
                })
            };
            let owner_warning = move || {
                item.with(|m| {
                    let owner_id = m.schedule_host.as_deref().unwrap_or_default();
                    if owner_id.is_empty() {
                        return SharedString::default();
                    }
                    let Some(owner) = m.hosts.iter().find(|h| h.host_id == owner_id) else {
                        return tr("settings.plugins.schedule.warn_unpaired");
                    };
                    if matches!(owner.sync_state, Some(PluginSyncState::UnsupportedPlatform)) {
                        tr_args("settings.plugins.schedule.warn_unsupported", &[("host", &owner.name)])
                    } else if owner.summary.as_ref().is_some_and(|s| s.local_enabled_override == Some(false)) {
                        tr_args("settings.plugins.schedule.warn_disabled", &[("host", &owner.name)])
                    } else {
                        SharedString::default()
                    }
                })
            };
            let has_owner_warning = move || !owner_warning().is_empty();
            view()
                .gap_1()
                .child(setting(
                    Tr("settings.plugins.schedule.run_on"),
                    Tr("settings.plugins.schedule.run_on_about"),
                    pick(
                        PickStyle::Standard,
                        l("settings.plugins.schedule.run_on"),
                        choices,
                        selected,
                        || false,
                        move |chosen: &SharedString| {
                            let m = item.get_untracked();
                            if let Some(host) = target_host_for_plugin(desk, &m) {
                                host.command(Call::SetPluginScheduleHost {
                                    plugin: pid_sched.get(),
                                    host_id: chosen.to_string(),
                                });
                            }
                        },
                    ),
                    false,
                ))
                .child(when(has_owner_warning, move || {
                    label(owner_warning, Type::Micro).text_color(crate::ui::paint::ATTENTION_TEXT)
                }))
        })
    };

    let schedules_row = {
        let schedules = move || item.with(|m| m.canonical.schedules.clone());
        when(
            move || !schedules().is_empty(),
            move || {
                let one_sched = move |sched: ReadSignal<PluginScheduleSummary>, _| {
                    let line = move || {
                        sched.with(|s| {
                            let status = if s.last_status.is_empty() {
                                tr_string("settings.plugins.schedule.scheduled")
                            } else {
                                s.last_status.clone()
                            };
                            tr_args(
                                "settings.plugins.schedule.summary",
                                &[("id", &s.id), ("cadence", &s.cadence), ("status", &status)],
                            )
                        })
                    };
                    label(line, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG)
                };
                view().gap_1().child(each(schedules, |s: &PluginScheduleSummary| s.id.clone(), one_sched))
            },
        )
    };

    let kept_schedules_section = {
        let kept = computed(move || item.with(|m| kept_schedules(desk, m)));
        when(
            move || kept.with(|all| !all.is_empty()),
            move || {
                let line = move |one: ReadSignal<Schedule>, _| {
                    label(move || SharedString::from(one.with(schedule_line)), Type::Micro)
                        .text_pretty()
                        .text_color(crate::ui::paint::MUTED_FG)
                };
                view()
                    .gap_1()
                    .child(
                        label(Tr("settings.schedules.title"), Type::Meta)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(each(move || kept.get(), |one: &Schedule| one.id.clone(), line))
            },
        )
    };

    let canvases_row = {
        let pid_canvas = stored(pid.clone());
        let canvases = move || item.with(|m| m.any_installed && m.canonical.canvases.len() > 1);
        when(canvases, move || {
            let list = move || item.with(|m| m.canonical.canvases.clone());
            let one_canvas = move |cid: ReadSignal<String>, _| {
                let slug = cid.get_untracked();
                let p_id = pid_canvas.get();
                let (slug_nav, p_id_nav) = (slug.clone(), p_id.clone());
                let (slug_caption, p_id_caption) = (slug.clone(), p_id.clone());
                button(Variant::Soft, Size::Xs, move || {
                    let canvas_label = plugin_canvas_slug(&p_id_caption, &slug_caption);
                    tr_args("settings.plugins.open_stage_named", &[("name", &canvas_label)])
                })
                .on_press(move || {
                    let m = item.get_untracked();
                    if let Some(host) = stage_host_for_plugin(desk, &m) {
                        desk.show(&host);
                        open.set(None);
                        desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id, &slug));
                    }
                })
                .nav_focus_in_trap(2, 140, false, move || {
                    let m = item.get_untracked();
                    if let Some(host) = stage_host_for_plugin(desk, &m) {
                        desk.show(&host);
                        open.set(None);
                        desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id_nav, &slug_nav));
                    }
                    true
                })
            };
            view().flex_row().flex_wrap().items_center().gap_2().child(each(list, |c: &String| c.clone(), one_canvas))
        })
    };

    let dock_row = {
        let dock_items = move || item.with(|m| m.canonical.dock.clone());
        when(
            move || !dock_items().is_empty(),
            move || {
                let one_dock = move |d_item: ReadSignal<PluginDockItem>, _| {
                    let dock_key = d_item.with_untracked(PluginDockItem::key);
                    let (dock_plugin, dock_id, dock_label) =
                        d_item.with_untracked(|it| (it.plugin.clone(), it.id.clone(), it.label.clone()));
                    let key_a = dock_key.clone();
                    let key_b = dock_key.clone();
                    let key_c = dock_key.clone();
                    let key_d = dock_key.clone();
                    let is_pinned = move || synced_pinned_dock(desk).iter().any(|existing| existing == &key_a);
                    let at_limit = move || {
                        let cur = synced_pinned_dock(desk);
                        cur.len() >= MAX_PINNED_DOCK_ITEMS && !cur.iter().any(|existing| existing == &key_b)
                    };
                    let toggle_pin = move |key: &str| {
                        let cur = untracked(|| synced_pinned_dock(desk));
                        if let Some(next) = toggle_pin_key(&cur, key) {
                            write_synced_pinned_dock(desk, &next);
                        }
                    };
                    let caption = move || {
                        let display = plugin_dock_label(&dock_plugin, &dock_id, &dock_label);
                        if is_pinned() {
                            tr_args("settings.plugins.dock.pinned", &[("label", &display)])
                        } else {
                            tr_args("settings.plugins.dock.pin", &[("label", &display)])
                        }
                    };
                    button(Variant::Soft, Size::Xs, caption)
                        .disabled(at_limit)
                        .on_press(move || toggle_pin(&key_c))
                        .nav_focus_in_trap(2, 145, false, move || {
                            toggle_pin(&key_d);
                            true
                        })
                };
                view().flex_row().flex_wrap().items_center().gap_2().child(each(
                    dock_items,
                    PluginDockItem::key,
                    one_dock,
                ))
            },
        )
    };

    let spells_row = {
        let spell_items = move || {
            item.with(|m| {
                m.canonical
                    .commands
                    .iter()
                    .filter(|cmd| valid_pinned_spell(&cmd.name))
                    .cloned()
                    .collect::<Vec<PluginCommandSpec>>()
            })
        };
        when(
            move || !spell_items().is_empty(),
            move || {
                let one_spell = move |cmd: ReadSignal<PluginCommandSpec>, _| {
                    let name = cmd.with_untracked(|c| c.name.clone());
                    let name_a = name.clone();
                    let name_b = name.clone();
                    let name_c = name.clone();
                    let name_d = name.clone();
                    let name_caption = name.clone();
                    let is_pinned = move || desk.is_spell_pinned(&name_a);
                    let at_limit = move || desk.pinned_spell_at_limit(&name_b);
                    let caption = move || {
                        if is_pinned() {
                            tr_args("settings.plugins.spells.pinned", &[("name", &name_caption)])
                        } else {
                            tr_args("settings.plugins.spells.pin", &[("name", &name_caption)])
                        }
                    };
                    button(Variant::Soft, Size::Xs, caption)
                        .test_id(&format!("settings-plugin-pin-spell-{name}"))
                        .disabled(at_limit)
                        .on_press(move || {
                            desk.toggle_pinned_spell(&name_c);
                        })
                        .nav_focus_in_trap(2, 146, false, move || {
                            desk.toggle_pinned_spell(&name_d);
                            true
                        })
                };
                view().flex_row().flex_wrap().items_center().gap_2().child(each(
                    spell_items,
                    |cmd: &PluginCommandSpec| cmd.name.clone(),
                    one_spell,
                ))
            },
        )
    };

    let config_fields = {
        let pid_cfg = stored(pid.clone());
        let rows = move || item.with(config_rows);
        when(
            move || !rows().is_empty(),
            move || {
                let one_field = move |row: ReadSignal<ConfigRow>, _| {
                    let key = row.with_untracked(|r| r.field.key.clone());
                    let kind = row.with_untracked(|r| r.field.kind);
                    let p_id = stored(pid_cfg.get());
                    let key_stored = stored(key.clone());
                    let row_label = move |r: &ConfigRow| {
                        let name = plugin_config_label(&p_id.get(), &r.field.key, &r.field.label);
                        match &r.computer {
                            Some(computer) => SharedString::from(format!("{name} \u{00b7} {computer}")),
                            None => name,
                        }
                    };
                    let lbl_reactive = move || row.with(row_label);
                    let about_reactive = move || {
                        let pid = p_id.get();
                        row.with(|r| plugin_config_description(&pid, &r.field.key, &r.field.description))
                    };
                    let lbl_initial = row.with_untracked(row_label);
                    let cur_val = move || row.with(|r| r.value.clone());
                    let send_cfg = move |value: Value| {
                        let host = match row.with_untracked(|r| r.home.clone()) {
                            Some(home) => host_by_home(desk, &home),
                            None => target_host_for_plugin(desk, &item.get_untracked()),
                        };
                        if let Some(host) = host {
                            host.command(Call::SetPluginConfig { plugin: p_id.get(), key: key_stored.get(), value });
                        }
                    };
                    if kind == PluginConfigKind::AgentModel {
                        let per_computer_home = row.with_untracked(|r| r.home.clone());
                        return plugin_agent_model_field(
                            desk,
                            item,
                            per_computer_home,
                            lbl_reactive,
                            about_reactive,
                            cur_val,
                            send_cfg,
                        );
                    }
                    let control: AnyElement = match kind {
                        PluginConfigKind::Boolean => toggle(
                            lbl_reactive,
                            move || cur_val().as_bool().unwrap_or(false),
                            move |on| send_cfg(Value::Bool(on)),
                        )
                        .into_element(),
                        PluginConfigKind::Select => {
                            let choices = move || {
                                let pid = p_id.get();
                                row.with(|r| {
                                    let f = &r.field;
                                    f.options
                                        .iter()
                                        .map(|o| Pick {
                                            key: o.value.clone().into(),
                                            name: plugin_config_option_name(&pid, &f.key, &o.value, &o.name),
                                            about: plugin_config_option_about(&pid, &f.key, &o.value, &o.about),
                                        })
                                        .collect::<Vec<_>>()
                                })
                            };
                            pick(
                                PickStyle::Standard,
                                lbl_reactive,
                                choices,
                                move || SharedString::from(cur_val().as_str().unwrap_or_default().to_owned()),
                                || false,
                                move |chosen: &SharedString| send_cfg(Value::String(chosen.to_string())),
                            )
                            .into_element()
                        }
                        PluginConfigKind::String => quiet_kept_field(
                            lbl_initial,
                            move || SharedString::from(cur_val().as_str().unwrap_or_default().to_owned()),
                            "",
                            false,
                            move |val| send_cfg(Value::String(val)),
                        )
                        .into_element(),
                        PluginConfigKind::AgentModel => unreachable!(),
                        PluginConfigKind::Unknown => note(Tr("settings.plugins.requires_newer_app")).into_element(),
                    };
                    let stack_field = matches!(kind, PluginConfigKind::String);
                    setting(lbl_reactive, about_reactive, control, stack_field).into_element()
                };
                view().gap_2p5().child(each(rows, ConfigRow::key, one_field))
            },
        )
    };

    let tool_permissions = {
        let pid_tools = stored(pid.clone());
        let toggleable_tools = move || {
            item.with(|m| {
                m.canonical
                    .tool_policies
                    .iter()
                    .filter(|t| {
                        t.approval != PluginToolApproval::Always
                            && (!t.read_only || !t.manifest_auto_allow || !t.auto_allow)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
        };
        when(
            move || !toggleable_tools().is_empty(),
            move || {
                let one_tool = move |tool: ReadSignal<PluginToolSummary>, _| {
                    let tool_name = tool.with_untracked(|t| t.name.clone());
                    let display = humanize_tool_name(&tool_name);
                    let p_id = stored(pid_tools.get());
                    let tool_key = stored(tool_name.clone());
                    let display_stored = stored(display);
                    let title_reactive = move || SharedString::from(display_stored.get());
                    let desc_reactive = move || tool.with(|t| SharedString::from(t.description.clone()));
                    let a11y_reactive =
                        move || tr_args("settings.plugins.tools.toggle_a11y", &[("tool", &display_stored.get())]);
                    let control = toggle(
                        a11y_reactive,
                        move || tool.with(|t| t.auto_allow),
                        move |on| {
                            let m = item.get_untracked();
                            if let Some(host) = target_host_for_plugin(desk, &m) {
                                host.command(Call::SetPluginToolAutoAllow {
                                    plugin: p_id.get(),
                                    tool: tool_key.get(),
                                    auto_allow: on,
                                });
                            }
                        },
                    );
                    setting(title_reactive, desc_reactive, control, false)
                };
                view()
                    .gap_2()
                    .child(
                        view()
                            .gap_0p5()
                            .child(label(Tr("settings.plugins.tools.title"), Type::Meta).font_weight(STRONG))
                            .child(note(Tr("settings.plugins.tools.about"))),
                    )
                    .child(each(toggleable_tools, |t: &PluginToolSummary| t.name.clone(), one_tool))
            },
        )
    };

    let connectors_row = {
        let auths = move || item.with(|m| m.canonical.auth.clone());
        when(
            move || !auths().is_empty(),
            move || {
                let one_auth = move |auth: ReadSignal<PluginAuthSpec>, _| {
                    let (provider, title) =
                        auth.with_untracked(|a| (a.provider.clone(), connector_display_label(a).to_owned()));
                    let prov_status = stored(provider.clone());
                    let prov_btn = stored(provider.clone());
                    let status_text = move || {
                        let accounts = merged_accounts(desk);
                        match connector_status(&prov_status.get(), &accounts) {
                            ConnectorReadiness::Connected(who) if !who.is_empty() => {
                                tr_args("settings.plugins.connector.connected_as", &[("who", &who)])
                            }
                            ConnectorReadiness::Connected(_) => tr("common.connected"),
                            ConnectorReadiness::Syncing => tr("settings.plugins.connector.syncing"),
                            ConnectorReadiness::NeedsReauth => tr("settings.plugins.connector.needs_reconnect"),
                            ConnectorReadiness::NotConnected => tr("settings.plugins.connector.not_connected"),
                        }
                    };
                    let btn_label = move || {
                        let accounts = merged_accounts(desk);
                        match connector_status(&prov_btn.get(), &accounts) {
                            ConnectorReadiness::Connected(_) | ConnectorReadiness::Syncing => tr("common.manage"),
                            ConnectorReadiness::NeedsReauth => tr("common.reconnect"),
                            ConnectorReadiness::NotConnected => tr("common.connect"),
                        }
                    };
                    let prov_press = provider.clone();
                    let go = move || {
                        let p = prov_press.clone();
                        let accounts = untracked(|| merged_accounts(desk));
                        if matches!(
                            connector_status(&p, &accounts),
                            ConnectorReadiness::NotConnected | ConnectorReadiness::NeedsReauth
                        ) {
                            aim.set(Some(Aim::Connector(p)));
                        }
                        open.set(Some(CONNECTORS));
                    };
                    let go_nav = go.clone();
                    let action = button(Variant::Soft, Size::Xs, btn_label)
                        .test_id(&format!("settings-plugin-auth-{provider}"))
                        .on_press(go)
                        .nav_focus_in_trap(2, 148, false, move || {
                            go_nav();
                            true
                        });
                    setting(
                        move || tr_args("settings.plugins.connector.row_title", &[("name", &title)]),
                        status_text,
                        action,
                        false,
                    )
                };
                view().gap_2().child(each(auths, |a: &PluginAuthSpec| a.id.clone(), one_auth))
            },
        )
    };

    let secret_fields = {
        let pid_sec = stored(pid.clone());
        let secrets = move || item.with(|m| m.canonical.secrets.clone());
        when(
            move || !secrets().is_empty(),
            move || {
                let one_sec = move |sec: ReadSignal<PluginSecretStatus>, _| {
                    let key = sec.with_untracked(|s| s.key.clone());
                    let p_id = stored(pid_sec.get());
                    let lbl_reactive = move || p_id.with(|id| sec.with(|s| plugin_secret_label(id, &s.key, &s.label)));
                    let desc_reactive =
                        move || p_id.with(|id| sec.with(|s| plugin_secret_description(id, &s.key, &s.description)));
                    let has_sec_desc = move || sec.with(|s| !s.description.is_empty());
                    let key_stored = stored(key);
                    let control = dynamic(move || {
                        let m = item.get();
                        let editable_host = desk.own().filter(|h| {
                            h.connected()
                                && (m.synced || m.local_only_home.as_deref() == Some(h.place().home().as_path()))
                                && h.settings().is_some_and(|s| s.plugins.iter().any(|p| p.id == m.id))
                        });
                        if let Some(own_host) = editable_host {
                            plugin_secret_field(
                                lbl_reactive,
                                move || sec.with(|s| s.configured),
                                move |secret_val| {
                                    own_host.command(Call::SetPluginSecret {
                                        plugin: p_id.get(),
                                        key: key_stored.get(),
                                        value: Some(secret_val),
                                    });
                                },
                                move || {
                                    own_host.command(Call::SetPluginSecret {
                                        plugin: p_id.get(),
                                        key: key_stored.get(),
                                        value: None,
                                    });
                                },
                            )
                            .into_element()
                        } else {
                            let status = move || {
                                let set = sec.with(|s| s.configured);
                                if let Some(ref where_at) = m.local_only_host {
                                    if set {
                                        tr_args("settings.plugins.secret.set_on", &[("host", where_at)])
                                    } else {
                                        tr_args("settings.plugins.secret.set_on_screen", &[("host", where_at)])
                                    }
                                } else if set {
                                    tr("settings.plugins.secret.set_remote")
                                } else {
                                    tr("settings.plugins.secret.unset_remote")
                                }
                            };
                            label(status, Type::Micro).text_color(crate::ui::paint::MUTED_FG).into_element()
                        }
                    });
                    view()
                        .gap_1()
                        .child(label(lbl_reactive, Type::Meta).font_weight(STRONG))
                        .child(when(has_sec_desc, move || note(desc_reactive)))
                        .child(control)
                };
                view().gap_2p5().child(each(secrets, |s: &PluginSecretStatus| s.key.clone(), one_sec))
            },
        )
    };

    let pid_update = stored(pid.clone());
    let source_line = move || {
        item.with(|m| {
            let p = &m.canonical;
            match p.source.kind {
                PluginSourceKind::BuiltIn => tr("settings.plugins.source.built_in"),
                PluginSourceKind::LocalDir if !p.source.location.is_empty() => {
                    let fallback = tr_string("settings.workspace.this_computer");
                    let where_at = m.local_only_host.as_deref().unwrap_or(&fallback);
                    tr_args(
                        "settings.plugins.source.local_dir_path",
                        &[("host", &where_at), ("path", &p.source.location)],
                    )
                }
                PluginSourceKind::LocalDir => tr("settings.plugins.source.local_dir"),
                PluginSourceKind::GitHub if !p.source.location.is_empty() => {
                    tr_args("settings.plugins.source.github_path", &[("path", &p.source.location)])
                }
                PluginSourceKind::GitHub => tr("settings.plugins.source.github"),
                PluginSourceKind::RemoteUrl if !p.source.location.is_empty() => {
                    tr_args("settings.plugins.source.url_path", &[("path", &p.source.location)])
                }
                PluginSourceKind::RemoteUrl => tr("settings.plugins.source.remote_url"),
                PluginSourceKind::Mcp => tr("settings.plugins.source.mcp"),
                PluginSourceKind::Custom | PluginSourceKind::Unknown => {
                    match m.local_only_host.as_ref().filter(|_| !m.synced) {
                        Some(where_at) => tr_args("settings.plugins.source.custom_only_on", &[("host", where_at)]),
                        None => tr("settings.plugins.source.custom"),
                    }
                }
            }
        })
    };

    let update_panel = dynamic(move || {
        let m = item.get();
        let Some(upd_host) = update_host_for_plugin(desk, &m) else {
            return view().into_element();
        };
        let p = m
            .hosts
            .iter()
            .find(|h| h.home == *upd_host.place().home())
            .and_then(|h| h.summary.as_ref())
            .unwrap_or(&m.canonical);
        let preview = upd_host.plugin_update_preview().filter(|pr| pr.plugin == p.id);
        let Some(upd) = p.update.clone() else {
            return view().into_element();
        };
        let pid_for_preview = pid_update.get();
        let pid_for_apply = pid_update.get();
        let is_previewing = move || previewing_update.with(|cur| cur.as_deref() == Some(pid_update.get().as_str()));
        let is_applying = move || applying_update.with(|cur| cur.as_deref() == Some(pid_update.get().as_str()));

        let heading = if upd.modified_locally {
            tr_args("settings.plugins.update.modified_heading", &[("version", &upd.available_version)])
        } else {
            tr_args(
                "settings.plugins.update.available_heading",
                &[("current", &p.version), ("next", &upd.available_version)],
            )
        };

        let mut box_el = plugin_update_box(&format!("settings-plugin-update-{}", p.id))
            .child(label(heading, Type::Meta).font_weight(STRONG));

        if !upd.notes.is_empty() {
            box_el = box_el.child(note(upd.notes.clone()));
        }

        if let Some(prev) = preview {
            let count = prev.files.len();
            let files_line = if count == 1 {
                tr_args("settings.plugins.update.staged_one", &[("version", &prev.next_version)])
            } else {
                tr_args("settings.plugins.update.staged_many", &[("version", &prev.next_version), ("count", &count)])
            };
            box_el = box_el.child(label(files_line, Type::Micro).text_color(crate::ui::paint::MUTED_FG));
            if prev.warnings.is_empty() {
                box_el = box_el.child(
                    label(Tr("settings.plugins.update.no_new_permissions"), Type::Micro)
                        .text_color(crate::ui::paint::MUTED_FG),
                );
            } else {
                for w in prev.warnings {
                    box_el = box_el.child(
                        label(tr_args("settings.plugins.update.permission_notice", &[("warning", &w)]), Type::Micro)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::FOREGROUND),
                    );
                }
            }
            let next_ver = prev.next_version.clone();
            let expected_hash = prev.staged_hash.clone();
            let apply_caption = move || {
                if is_applying() {
                    tr("settings.plugins.update.updating")
                } else {
                    tr_args("settings.plugins.update.update_to", &[("version", &next_ver)])
                }
            };
            let pid_for_apply_nav = pid_for_apply.clone();
            let expected_hash_nav = expected_hash.clone();
            box_el = box_el.child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        button(Variant::Primary, Size::Xs, apply_caption)
                            .test_id(&format!("settings-plugin-apply-update-{}", p.id))
                            .disabled(is_applying)
                            .on_press(move || {
                                applying_update.set(Some(pid_for_apply.clone()));
                                upd_host.clear_plugin_update_preview();
                                upd_host.command(Call::ApplyPluginUpdate {
                                    plugin: pid_for_apply.clone(),
                                    expected_hash: expected_hash.clone(),
                                });
                            })
                            .nav_focus_ring_in_trap_when(
                                2,
                                150,
                                false,
                                move || !is_applying(),
                                move || {
                                    applying_update.set(Some(pid_for_apply_nav.clone()));
                                    upd_host.clear_plugin_update_preview();
                                    upd_host.command(Call::ApplyPluginUpdate {
                                        plugin: pid_for_apply_nav.clone(),
                                        expected_hash: expected_hash_nav.clone(),
                                    });
                                    true
                                },
                            ),
                    )
                    .child(
                        button(Variant::Default, Size::Xs, Tr("common.cancel"))
                            .on_press(move || upd_host.clear_plugin_update_preview())
                            .nav_focus_in_trap(2, 155, false, move || {
                                upd_host.clear_plugin_update_preview();
                                true
                            }),
                    ),
            );
        } else if upd.can_apply {
            let review_caption = move || {
                if is_previewing() {
                    tr("settings.plugins.update.preparing_review")
                } else if upd.modified_locally {
                    tr("settings.plugins.update.review_reset")
                } else {
                    tr("settings.plugins.update.review")
                }
            };
            let pid_for_preview_nav = pid_for_preview.clone();
            box_el = box_el.child(
                view().flex_row().items_center().gap_2().child(
                    button(Variant::Primary, Size::Xs, review_caption)
                        .test_id(&format!("settings-plugin-review-update-{}", p.id))
                        .disabled(is_previewing)
                        .on_press(move || {
                            previewing_update.set(Some(pid_for_preview.clone()));
                            upd_host.command(Call::PreviewPluginUpdate { plugin: pid_for_preview.clone() });
                        })
                        .nav_focus_ring_in_trap_when(
                            2,
                            150,
                            false,
                            move || !is_previewing(),
                            move || {
                                previewing_update.set(Some(pid_for_preview_nav.clone()));
                                upd_host.command(Call::PreviewPluginUpdate { plugin: pid_for_preview_nav.clone() });
                                true
                            },
                        ),
                ),
            );
        } else if !upd.url.is_empty() {
            box_el =
                box_el.child(note(tr_args_string("settings.plugins.update.download_manual", &[("url", &upd.url)])));
        }

        box_el.into_element()
    });

    let pid_reload = stored(pid.clone());
    let reload_all = move || {
        let m = item.get_untracked();
        let pid_now = pid_reload.get();
        for entry in &m.hosts {
            if entry.connected
                && entry.summary.is_some()
                && let Some(host) = host_by_home(desk, &entry.home)
            {
                host.command(Call::ReloadPlugin { plugin: pid_now.clone() });
            }
        }
    };
    let pid_share = stored(pid.clone());
    let can_share = move || {
        item.with(|m| {
            !m.synced
                && m.canonical.source.kind == PluginSourceKind::LocalDir
                && desk
                    .own()
                    .filter(|h| h.connected())
                    .is_some_and(|h| m.local_only_home.as_deref() == Some(h.place().home().as_path()))
        })
    };
    let actions = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .pt_1()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(when(
                    move || item.with(|m| m.any_installed),
                    move || {
                        row_ghost_icon_button(
                            || Icon::Refresh,
                            RowIconTone::Neutral,
                            || false,
                            || tr("settings.plugins.reload_plugin"),
                            || tr("settings.plugins.reload_plugin"),
                        )
                        .on_press(reload_all)
                        .nav_focus_in_trap(2, 175, false, move || {
                            reload_all();
                            true
                        })
                    },
                ))
                .child(when(can_share, move || {
                    view()
                        .gap_0p5()
                        .child(row_button(Tr("settings.plugins.share_computers"), false).on_press(move || {
                            if let Some(own_host) = untracked(|| desk.own().filter(|h| h.connected())) {
                                own_host.command(Call::SharePlugin { plugin: pid_share.get() });
                            }
                        }))
                        .child(note(Tr("settings.plugins.share_note")))
                })),
        )
        .child(remove_plugin_button(&pid, expanded, move |plugin| {
            let Some(m) = untracked(|| item.try_get()) else {
                return;
            };
            if let Some(host) = target_host_for_plugin(desk, &m)
                && m.any_installed
            {
                host.command(Call::RemovePlugin { plugin });
            } else if m.synced {
                desk.update_shared_config(|cfg| {
                    let prev = cfg.plugins.get(&plugin).map_or(0, |p| p.updated_ms.max(p.purged_ms));
                    let ts = now_unix_ms().max(prev.saturating_add(1));
                    cfg.plugins.insert(
                        plugin.clone(),
                        SyncedPlugin { updated_ms: ts, purged_ms: ts, deleted: true, ..SyncedPlugin::default() },
                    );
                });
            }
        }));

    let network_info = move || {
        item.with(|m| m.canonical.network.as_ref().and_then(|access| format_network_access(&m.canonical.id, access)))
    };
    let network_line = when(
        move || network_info().is_some(),
        move || {
            let text = move || network_info().map(|(t, _)| t).unwrap_or_default();
            let color = move || {
                if network_info().is_some_and(|(_, warn)| warn) {
                    ink(Ink::AttentionText)
                } else {
                    theme().muted_foreground
                }
            };
            label(text, Type::Micro).text_pretty().text_color(color)
        },
    );
    let webhooks_row = webhooks_section(desk, item, pid.clone());

    view()
        .gap_3()
        .pt_1()
        .pb_3()
        .child(label(source_line, Type::Micro).text_color(crate::ui::paint::MUTED_FG))
        .child(network_line)
        .child(computers_section)
        .child(update_panel)
        .child(trouble)
        .child(notices_row)
        .child(schedules_row)
        .child(kept_schedules_section)
        .child(schedule_owner_row)
        .child(webhooks_row)
        .child(canvases_row)
        .child(dock_row)
        .child(spells_row)
        .child(config_fields)
        .child(tool_permissions)
        .child(connectors_row)
        .child(secret_fields)
        .child(actions)
}

fn format_network_access(plugin_id: &str, access: &PluginNetworkAccess) -> Option<(SharedString, bool)> {
    match access {
        PluginNetworkAccess::None => Some((tr("settings.plugins.network.none"), false)),
        PluginNetworkAccess::Any => Some((tr("settings.plugins.network.any"), true)),
        PluginNetworkAccess::Servers { servers, config_servers } => {
            let mut entries: Vec<String> = servers.clone();
            for cs in config_servers {
                let lbl = plugin_config_label(plugin_id, &cs.key, &cs.label);
                let formatted = if cs.server.is_empty() {
                    tr_args_string("settings.plugins.network.config_unset", &[("label", &lbl)])
                } else {
                    tr_args_string("settings.plugins.network.config_set", &[("server", &cs.server), ("label", &lbl)])
                };
                entries.push(formatted);
            }
            if entries.is_empty() {
                return Some((tr("settings.plugins.network.none"), false));
            }
            let joined = entries.join(", ");
            Some((tr_args("settings.plugins.network.servers", &[("servers", &joined)]), false))
        }
        PluginNetworkAccess::Unknown => None,
    }
}

fn humanize_tool_name(name: &str) -> String {
    let words: Vec<&str> = name.split(['_', '-']).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return name.to_owned();
    }
    let joined = words.join(" ");
    let mut chars = joined.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => joined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_plugin_button_reads_id_before_collapsing_details_owner() -> Result<(), String> {
        use std::sync::{Arc, Mutex};

        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        static REMOVED: Mutex<Option<Arc<Mutex<Vec<String>>>>> = Mutex::new(None);
        let removed_log = Arc::new(Mutex::new(Vec::<String>::new()));
        *REMOVED.lock().unwrap() = Some(removed_log.clone());

        #[component]
        fn RemovePluginBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let expanded: Signal<Option<String>> = signal(Some("ops-pulse".to_owned()));
                let is_open = move || expanded.with(|cur| cur.as_deref() == Some("ops-pulse"));
                let log = REMOVED.lock().unwrap().clone().unwrap();
                let details = when(is_open, move || {
                    let log = log.clone();
                    remove_plugin_button("ops-pulse", expanded, move |pid| {
                        log.lock().unwrap().push(pid);
                    })
                });
                view()
                    .child(details)
                    .child(label(move || if expanded.get().is_none() { "collapsed" } else { "open" }, Type::Meta))
            })
        }

        let config = EngineConfig::new(Root::of::<RemovePluginBench>());
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:settings-plugin-remove-ops-pulse")?;
        // Default cancel leaves the plugin intact.
        app.press("id:settings-plugin-remove-ops-pulse")?;
        assert!(removed_log.lock().unwrap().is_empty(), "Cancel must not remove plugin");
        app.on_dialog(|_| nsh_testing::DialogAnswer::Press(tr_string("common.remove")));
        app.press("id:settings-plugin-remove-ops-pulse")?;
        app.wait_for("text:/^collapsed$/")?;

        let calls = removed_log.lock().unwrap().clone();
        assert_eq!(calls, vec!["ops-pulse".to_owned()], "Remove must fire RemovePlugin before owner disposal");
        Ok(())
    }

    #[test]
    fn plugin_notices_switch_renders_and_toggles_only_when_declared() -> Result<(), String> {
        use std::sync::{Arc, Mutex};

        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        static TOGGLED: Mutex<Option<Arc<Mutex<Vec<bool>>>>> = Mutex::new(None);
        let log = Arc::new(Mutex::new(Vec::<bool>::new()));
        *TOGGLED.lock().unwrap() = Some(log.clone());

        #[component]
        fn NoticesSwitchBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let enabled = signal(true);
                let has_cap = signal(true);
                let log = stored(TOGGLED.lock().unwrap().clone().unwrap());
                let undeclare =
                    crate::ui::pressable().test_id("undeclare").size(px(10.0)).on_press(move || has_cap.set(false));
                view().child(undeclare).child(plugin_notices_row(
                    move || has_cap.get(),
                    || "Linear".to_owned(),
                    move || enabled.get(),
                    move |on| {
                        enabled.set(on);
                        log.with(|l| l.lock().unwrap().push(on));
                    },
                ))
            })
        }

        let config = EngineConfig::new(Root::of::<NoticesSwitchBench>());
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        let label = tr_args_string("settings.plugins.notices.toggle_a11y", &[("name", &"Linear")]);
        app.wait_for(&format!("label:{label}"))?;
        app.press(&format!("label:{label}"))?;
        assert_eq!(*log.lock().unwrap(), vec![false]);
        app.press(&format!("label:{label}"))?;
        assert_eq!(*log.lock().unwrap(), vec![false, true]);
        app.press("id:undeclare")?;
        app.wait_for_gone(&format!("label:{label}"), std::time::Duration::from_secs(5))?;
        Ok(())
    }

    #[test]
    fn format_network_access_covers_blocked_any_named_config_and_unknown() {
        use icebow_proto::PluginConfigServer;

        let (none_text, none_warn) = format_network_access("demo", &PluginNetworkAccess::None).unwrap();
        assert!(!none_warn);
        assert!(none_text.contains("No network access"), "{none_text}");

        let (any_text, any_warn) = format_network_access("preview-tunnel", &PluginNetworkAccess::Any).unwrap();
        assert!(any_warn);
        assert!(any_text.contains("any server"), "{any_text}");

        let (srv_text, srv_warn) = format_network_access(
            "atlassian",
            &PluginNetworkAccess::Servers {
                servers: vec!["api.atlassian.com".into()],
                config_servers: vec![
                    PluginConfigServer {
                        key: "site_url".into(),
                        label: "Site URL".into(),
                        server: "acme.atlassian.net".into(),
                    },
                    PluginConfigServer { key: "extra".into(), label: "Extra".into(), server: String::new() },
                ],
            },
        )
        .unwrap();
        assert!(!srv_warn);
        assert!(srv_text.contains("api.atlassian.com"), "{srv_text}");
        assert!(srv_text.contains("acme.atlassian.net"), "{srv_text}");
        assert!(srv_text.contains("not set"), "{srv_text}");

        assert!(format_network_access("future", &PluginNetworkAccess::Unknown).is_none());
    }
}
