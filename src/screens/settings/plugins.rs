//! Settings → Plugins: manage installed host plugins, inspect health scorecards, edit
//! schema-driven config fields, and store write-only OS Keychain secrets.

use alton_proto::{
    Call, CanvasScope, PluginConfigField, PluginConfigKind, PluginScheduleSummary, PluginSecretStatus, PluginSummary,
    PluginTier,
};
use nsh_base::theme;
use nsh_core::{file_dialog::OpenDialog, prelude::*};
use serde_json::Value;

use super::Open;
use crate::{
    desk::Desk,
    stage::SurfaceId,
    ui::{
        Pick, STRONG, Size, Type, Variant, button, danger_row_button, group_of, kept_field, label, note, pick,
        plugin_install_bar, plugin_scorecard_strip, plugin_secret_field, pressable, row_button, rule, setting, spaced,
        toggle,
    },
};

pub(super) fn page(desk: Desk, open: Open) -> impl IntoElement {
    let host = move || desk.current();
    let plugins = move || host().settings().map(|s| s.plugins).unwrap_or_default();
    let expanded: Signal<Option<String>> = signal(None);
    let install_path = signal(String::new());

    let intro = "Plugins run on your host computer inside capability-gated sandboxes and project native cards, \
                 /spells, @prefix: context chips, and offline Stage Canvases across your devices.";

    let render_plugin = move |plugin: ReadSignal<PluginSummary>, _| {
        let id = plugin.with_untracked(|p| p.id.clone());
        let id_stored = stored(id.clone());
        let is_open = move || expanded.with(|cur| cur.as_deref() == Some(id_stored.get().as_str()));
        let toggle_open = move || {
            let pid = id_stored.get();
            expanded.update(|cur| {
                if cur.as_deref() == Some(pid.as_str()) {
                    *cur = None;
                } else {
                    *cur = Some(pid);
                }
            });
        };

        let title = move || plugin.with(|p| SharedString::from(format!("{} \u{00b7} v{}", p.name, p.version)));
        let summary = move || {
            plugin.with(|p| {
                let tier = match p.tier {
                    PluginTier::Declarative => "Declarative",
                    PluginTier::Subprocess if p.sandboxed => "Subprocess (sandboxed)",
                    PluginTier::Subprocess => "Subprocess",
                    PluginTier::Mcp if p.sandboxed => "MCP Bridge (sandboxed)",
                    PluginTier::Mcp => "MCP Bridge",
                };
                let state = if !p.enabled {
                    "Disabled"
                } else if p.scorecard.breaker_open {
                    "Circuit breaker open"
                } else if p.running {
                    "Running"
                } else {
                    "Enabled"
                };
                SharedString::from(format!("{tier} \u{00b7} {state}"))
            })
        };

        let header_left = pressable()
            .flex_1()
            .min_w_0()
            .py_2()
            .gap_0p5()
            .test_id(&format!("settings-plugin-{id}"))
            .on_press(toggle_open)
            .child(label(title, Type::Step).font_weight(STRONG))
            .child(label(summary, Type::Micro).text_color(|| theme().muted_foreground));

        let pid_toggle = stored(id.clone());
        let enabled_switch = toggle(
            format!("Enable {id}"),
            move || plugin.with(|p| p.enabled),
            move |on| {
                host().command(Call::SetPluginEnabled { plugin: pid_toggle.get(), enabled: on });
            },
        );

        let header = view().flex_row().items_center().justify_between().gap_3().child(header_left).child(
            view()
                .flex_row()
                .items_center()
                .gap_2p5()
                .child(
                    pressable().px_1p5().py_1().on_press(toggle_open).child(
                        label(move || if is_open() { "Hide" } else { "Details" }, Type::Meta)
                            .text_color(|| theme().muted_foreground),
                    ),
                )
                .child(enabled_switch),
        );

        let details = when(is_open, move || {
            let pid = id_stored.get();
            let desc = move || plugin.with(|p| SharedString::from(p.description.clone()));
            let has_desc = move || plugin.with(|p| !p.description.is_empty());
            let trouble = move || plugin.with(|p| SharedString::from(p.trouble.clone()));
            let has_trouble = move || plugin.with(|p| !p.trouble.is_empty());

            let scorecard = when(
                move || plugin.with(|p| p.tier != PluginTier::Declarative),
                move || {
                    plugin_scorecard_strip(
                        move || plugin.with(|p| p.sandboxed),
                        move || plugin.with(|p| p.scorecard.clone()),
                    )
                },
            );

            let schedules_row = {
                let schedules = move || plugin.with(|p| p.schedules.clone());
                when(
                    move || !schedules().is_empty(),
                    move || {
                        let one_sched = move |sched: ReadSignal<PluginScheduleSummary>, _| {
                            let line = move || {
                                sched.with(|s| {
                                    let status = if s.last_status.is_empty() { "scheduled" } else { &s.last_status };
                                    SharedString::from(format!(
                                        "Schedule `{}` \u{00b7} {} \u{00b7} {status}",
                                        s.id, s.cadence
                                    ))
                                })
                            };
                            label(line, Type::Micro).tabular_nums().text_color(|| theme().muted_foreground)
                        };
                        view().gap_1().child(each(schedules, |s: &PluginScheduleSummary| s.id.clone(), one_sched))
                    },
                )
            };

            let canvases_row = {
                let pid_canvas = stored(pid.clone());
                let canvases = move || plugin.with(|p| p.canvases.clone());
                when(
                    move || !canvases().is_empty(),
                    move || {
                        let one_canvas = move |cid: ReadSignal<String>, _| {
                            let slug = cid.get_untracked();
                            let p_id = pid_canvas.get();
                            let caption = format!("Open Stage: {slug}");
                            button(Variant::Default, Size::Sm, caption).on_press(move || {
                                open.set(None);
                                desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id, &slug));
                            })
                        };
                        view().flex_row().flex_wrap().items_center().gap_2().child(each(
                            canvases,
                            |c: &String| c.clone(),
                            one_canvas,
                        ))
                    },
                )
            };

            let config_fields = {
                let pid_cfg = stored(pid.clone());
                let schema = move || plugin.with(|p| p.config_schema.clone());
                when(
                    move || !schema().is_empty(),
                    move || {
                        let one_field = move |field: ReadSignal<PluginConfigField>, _| {
                            let key = field.with_untracked(|f| f.key.clone());
                            let lbl = field.with_untracked(|f| f.label.clone());
                            let about = field.with_untracked(|f| f.description.clone());
                            let kind = field.with_untracked(|f| f.kind);
                            let p_id = stored(pid_cfg.get());
                            let key_stored = stored(key.clone());
                            let cur_val = move || {
                                let k = key_stored.get();
                                plugin.with(|p| p.config_values.get(&k).cloned().unwrap_or(Value::Null))
                            };
                            let control: AnyElement = match kind {
                                PluginConfigKind::Boolean => {
                                    let lbl_toggle = lbl.clone();
                                    toggle(
                                        lbl_toggle,
                                        move || cur_val().as_bool().unwrap_or(false),
                                        move |on| {
                                            host().command(Call::SetPluginConfig {
                                                plugin: p_id.get(),
                                                key: key_stored.get(),
                                                value: Value::Bool(on),
                                            });
                                        },
                                    )
                                    .into_element()
                                }
                                PluginConfigKind::Select => {
                                    let choices = move || {
                                        field.with(|f| {
                                            f.options
                                                .iter()
                                                .map(|o| Pick {
                                                    key: o.value.clone().into(),
                                                    name: o.name.clone().into(),
                                                    about: o.about.clone().into(),
                                                })
                                                .collect::<Vec<_>>()
                                        })
                                    };
                                    let lbl_pick = stored(SharedString::from(lbl.clone()));
                                    pick(
                                        move || lbl_pick.get(),
                                        choices,
                                        move || SharedString::from(cur_val().as_str().unwrap_or_default().to_owned()),
                                        move |chosen: &SharedString| {
                                            host().command(Call::SetPluginConfig {
                                                plugin: p_id.get(),
                                                key: key_stored.get(),
                                                value: Value::String(chosen.to_string()),
                                            });
                                        },
                                    )
                                    .into_element()
                                }
                                PluginConfigKind::String => {
                                    let lbl_str = lbl.clone();
                                    kept_field(
                                        lbl_str,
                                        move || SharedString::from(cur_val().as_str().unwrap_or_default().to_owned()),
                                        "",
                                        false,
                                        move |val| {
                                            host().command(Call::SetPluginConfig {
                                                plugin: p_id.get(),
                                                key: key_stored.get(),
                                                value: Value::String(val),
                                            });
                                        },
                                    )
                                    .into_element()
                                }
                            };
                            setting(lbl, about, control)
                        };
                        view().gap_2p5().child(each(schema, |f: &PluginConfigField| f.key.clone(), one_field))
                    },
                )
            };

            let secret_fields = {
                let pid_sec = stored(pid.clone());
                let secrets = move || plugin.with(|p| p.secrets.clone());
                when(
                    move || !secrets().is_empty(),
                    move || {
                        let one_sec = move |sec: ReadSignal<PluginSecretStatus>, _| {
                            let key = sec.with_untracked(|s| s.key.clone());
                            let lbl = sec.with_untracked(|s| s.label.clone());
                            let desc = sec.with_untracked(|s| s.description.clone());
                            let p_id = stored(pid_sec.get());
                            let key_stored = stored(key);
                            let field = plugin_secret_field(
                                SharedString::from(lbl.clone()),
                                move || sec.with(|s| s.configured),
                                move |secret_val| {
                                    host().command(Call::SetPluginSecret {
                                        plugin: p_id.get(),
                                        key: key_stored.get(),
                                        value: Some(secret_val),
                                    });
                                },
                                move || {
                                    host().command(Call::SetPluginSecret {
                                        plugin: p_id.get(),
                                        key: key_stored.get(),
                                        value: None,
                                    });
                                },
                            );
                            let has_sec_desc = !desc.is_empty();
                            let sec_desc = SharedString::from(desc);
                            view()
                                .gap_1()
                                .child(label(SharedString::from(lbl), Type::Meta).font_weight(STRONG))
                                .child(when(move || has_sec_desc, move || note(sec_desc.clone())))
                                .child(field)
                        };
                        view().gap_2p5().child(each(secrets, |s: &PluginSecretStatus| s.key.clone(), one_sec))
                    },
                )
            };

            let pid_reload = stored(pid.clone());
            let pid_remove = stored(pid);
            let actions = view()
                .flex_row()
                .items_center()
                .justify_between()
                .pt_1()
                .child(
                    row_button("Reload plugin")
                        .on_press(move || host().command(Call::ReloadPlugin { plugin: pid_reload.get() })),
                )
                .child(when(
                    move || !host().elsewhere(),
                    move || {
                        danger_row_button("Remove").on_press(move || {
                            expanded.set(None);
                            host().command(Call::RemovePlugin { plugin: pid_remove.get() });
                        })
                    },
                ));

            view()
                .gap_3()
                .pt_1()
                .pb_3()
                .child(when(has_desc, move || note(desc)))
                .child(scorecard)
                .child(schedules_row)
                .child(when(has_trouble, move || label(trouble, Type::Micro).text_color(|| theme().destructive)))
                .child(canvases_row)
                .child(config_fields)
                .child(secret_fields)
                .child(actions)
        });

        view().child(header).child(details).child(rule())
    };

    let install_section = when(
        move || !host().elsewhere(),
        move || {
            let submit = move || {
                let raw = install_path.get_untracked().trim().to_owned();
                if raw.is_empty() {
                    return;
                }
                install_path.set(String::new());
                host().command(Call::AddPlugin { path: raw });
            };
            let browse: Option<Box<dyn Fn()>> = is_desktop().then(|| {
                Box::new(move || {
                    spawn(async move {
                        let dialog = OpenDialog::folders().title("Select plugin folder").button_label("Select");
                        if let Ok(Some(mut folders)) = pick_paths(dialog).await
                            && let Some(chosen) = folders.pop()
                        {
                            install_path.set(chosen.to_string_lossy().into_owned());
                        }
                    });
                }) as Box<dyn Fn()>
            });
            group_of("Install plugin folder", spaced(plugin_install_bar(install_path, submit, browse)))
        },
    );

    view()
        .child(view().mb_6().child(note(intro)))
        .child(group_of(
            "Installed plugins",
            spaced(
                view()
                    .child(when(move || plugins().is_empty(), || note("No plugins installed on this host yet.")))
                    .child(each(plugins, |p: &PluginSummary| p.id.clone(), render_plugin)),
            ),
        ))
        .child(install_section)
}
