//! Settings → Devices / Computers: paired phones and computers, pairing code entry,
//! SSH host, and remote unlock password storage.

use icebow_ground::{IN_BROWSER, off_thread};
use icebow_proto::{AgentModelChoice, Call, Device, DeviceId, HostId, THIS_COMPUTER};
use nsh_core::prelude::*;

use super::workspace::Open;
use crate::{
    desk::Desk,
    host::Host,
    i18n::{Tr, l, tr, tr_args, tr_string},
    scanner::scans,
    ui::{
        Devices, Icon, NavFocusable, Paired, SecretDrawerCopy, SegmentedStyle, TextDrawerCopy, Type, glides,
        glyph_tile, group_of, label, listed, note, on_a_computer, pairing, row_button, row_toggle_button,
        secret_edit_drawer, segmented, setting, spaced, text_edit_drawer, tile_row,
    },
    unlock,
};

pub(super) fn computer_state(
    link: &icebow_client::Link,
    elsewhere: bool,
    both: bool,
    transport: Option<icebow_client::Transport>,
    start_failed: bool,
) -> String {
    match (link, elsewhere) {
        (icebow_client::Link::Connected, true) => {
            let mut parts = vec![tr_string("settings.paired.here_now")];
            if let Some(transport) = transport {
                parts.push(transport.label().to_owned());
            }
            if both {
                parts.push(tr_string("settings.paired.sees_this_computer"));
            }
            parts.join(" \u{00b7} ")
        }
        (icebow_client::Link::Connected, false) => tr_string("settings.paired.host_running"),
        (icebow_client::Link::NoHost, false) if !start_failed => tr_string("settings.host_status.starting"),
        (icebow_client::Link::NoHost, false) => tr_string("settings.host_status.not_running"),
        (icebow_client::Link::Connecting | icebow_client::Link::Lost(_), false) => {
            tr_string("settings.host_status.reconnecting")
        }
        (icebow_client::Link::Unpaired, true) => tr_string("sessions.link.not_paired"),
        (_, false) => tr_string("settings.host_status.not_running"),
        (_, true) => tr_string("settings.paired.away"),
    }
}

fn computers(desk: Desk, open: Open) -> impl IntoElement {
    desk.refresh_computers();
    let seen = move || desk.hosts();
    let row = move |host: ReadSignal<Host>, _| {
        let host = host.get_untracked();
        let name = move || {
            if host.elsewhere() {
                host.host_name().unwrap_or_else(|| "A computer".into())
            } else {
                host.computer_name()
            }
        };
        let can_unlock = host.elsewhere() && unlock::keeps();
        let can_ssh = host.elsewhere() && on_a_computer();
        let can_edit_row = can_unlock || can_ssh;
        let prefs = desk.prefs();
        let ssh_value =
            move || host.host_id().and_then(|id| prefs.ssh_host(&id.0)).map(SharedString::from).unwrap_or_default();
        let unlock_kept = signal(false);
        let unlock_saving = signal(false);
        let editing_row = signal(false);
        if can_unlock {
            let checked = signal(None::<String>);
            effect(move || {
                let Some(computer) = host.host_id().map(|id| id.0) else { return };
                if checked.get_untracked().as_deref() == Some(computer.as_str()) {
                    return;
                }
                checked.set(Some(computer.clone()));
                spawn(async move {
                    if off_thread(move || unlock::kept(&computer)).await == Some(true) {
                        let _ = unlock_kept.try_set(true);
                    }
                });
            });
        }
        let state = move || {
            let _ = desk.devices();
            let both = host.screen().is_some();
            let mut summary =
                computer_state(&host.link(), host.elsewhere(), both, host.transport(), desk.start_failed().is_some());
            if can_unlock && unlock_kept.get() {
                summary.push_str(" \u{00b7} ");
                summary.push_str(unlock::biometry_kind().badge_label().as_str());
            }
            if can_ssh {
                let ssh = ssh_value();
                if !ssh.trim().is_empty() {
                    summary.push_str(" \u{00b7} ssh: ");
                    summary.push_str(ssh.trim());
                }
            }
            SharedString::from(summary)
        };
        let end = if host.elsewhere() {
            let remove_computer = move || {
                let target_name = untracked(name);
                crate::ui::confirm_destructive(
                    tr_args("confirm.remove_computer_title", &[("name", &target_name)]),
                    tr_args("confirm.remove_computer_about", &[("name", &target_name)]),
                    tr("common.remove"),
                    move || desk.forget(&host),
                );
            };
            let remove = row_button(Tr("common.remove"), true)
                .accessibility_label(move || Some(tr_args("app.settings_paired.remove_name", &[("name", &name())])))
                .on_press(remove_computer)
                .nav_focus_in_trap(2, 10, false, move || {
                    remove_computer();
                    true
                });
            if can_edit_row {
                let edit = when(
                    move || host.has_host(),
                    move || {
                        let toggle = move || {
                            glides();
                            let next = !editing_row.get_untracked();
                            editing_row.set(next);
                            if !next {
                                dismiss_keyboard();
                            }
                        };
                        row_toggle_button(
                            move || if editing_row.get() { tr("common.done") } else { tr("common.edit") },
                            move || editing_row.get(),
                        )
                        .accessibility_label(move || {
                            let what = tr(if can_unlock {
                                unlock::biometry_kind().unlock_password_title_key()
                            } else {
                                "app.settings_paired.ssh_host"
                            });
                            let key = if editing_row.get() {
                                "app.settings_paired.done_editing_what_for_name"
                            } else {
                                "app.settings_paired.edit_what_for_name"
                            };
                            Some(tr_args(key, &[("what", &what), ("name", &name())]))
                        })
                        .on_press(toggle)
                        .nav_focus_in_trap(2, 9, false, move || {
                            toggle();
                            true
                        })
                    },
                );
                Some(view().flex_row().items_center().gap_1p5().child(edit).child(remove).into_element())
            } else {
                Some(remove.into_element())
            }
        } else {
            Some(
                when(
                    move || !host.connected() && desk.start_failed().is_some(),
                    move || {
                        row_button(Tr("common.try_again"), false)
                            .accessibility_label(move || {
                                Some(tr_args("app.settings_paired.start_name", &[("name", &name())]))
                            })
                            .on_press(move || desk.start_host())
                            .nav_focus_in_trap(2, 10, false, move || {
                                desk.start_host();
                                true
                            })
                    },
                )
                .into_element(),
            )
        };
        let local_trouble = (!host.elsewhere()).then(|| {
            when(
                move || !host.connected() && desk.start_failed().is_some(),
                move || {
                    view()
                        .pl(px(40.0))
                        .pb_1p5()
                        .child(note(move || SharedString::from(desk.start_failed().unwrap_or_default())))
                },
            )
        });
        let own = desk.own().is_some_and(|own| own == host);
        let id = stored(if own { Some(HostId(THIS_COMPUTER.to_owned())) } else { host.host_id() });
        let unasked = move || match own {
            true => host.settings().is_some_and(|settings| settings.unasked),
            false => desk
                .own()
                .zip(id.get())
                .is_some_and(|(host, id)| host.computers().iter().any(|known| known.id == id && known.unasked)),
        };
        let asks = when(unasked, move || {
            let first = row_button(Tr("settings.paired.ask_me_first"), false)
                .accessibility_label(move || {
                    Some(tr_args("app.settings_paired.ask_me_first_before_asking_name", &[("name", &name())]))
                })
                .on_press(move || {
                    if let Some((host, id)) = desk.own().zip(id.get()) {
                        host.command(Call::Unasked { host: id, unasked: false });
                        host.look_settings();
                    }
                })
                .nav_focus_in_trap(2, 20, false, move || {
                    if let Some((host, id)) = desk.own().zip(id.get()) {
                        host.command(Call::Unasked { host: id, unasked: false });
                        host.look_settings();
                    }
                    true
                });
            let models = move || host.settings().map(|settings| settings.agent_model_choice()).unwrap_or_default();
            let says = note(move || match (own, models()) {
                (true, AgentModelChoice::PersonPicks) => tr("settings.paired.unasked_own_pick"),
                (true, _) => tr("settings.paired.unasked_own"),
                (false, _) => tr("settings.paired.unasked_other"),
            });
            let guardrail = own.then(|| {
                let keep = move |choice: AgentModelChoice| host.set("errand-defaults-only", choice.as_str());
                view().pl(px(40.0)).pb_2().child(model_choice(models, keep))
            });
            view()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .pl(px(40.0))
                        .pb_1p5()
                        .child(says.flex_1().min_w(px(0.0)))
                        .child(first),
                )
                .child(guardrail)
        });
        let ssh_field = can_ssh.then(|| {
            when(
                move || host.has_host(),
                move || {
                    text_edit_drawer(
                        || tr("app.settings_paired.ssh_host"),
                        editing_row,
                        ssh_value,
                        TextDrawerCopy {
                            title: "app.settings_paired.ssh_host",
                            saved_hint: "common.saved",
                            unset_hint: "app.settings_paired.optional",
                            placeholder: "app.settings_paired.mac_studio_or_user_studio_local",
                            clear_label: "common.clear",
                            plain: true,
                        },
                        move |ssh| {
                            if let Some(id) = host.host_id() {
                                prefs.set_ssh_host(&id.0, &ssh);
                            }
                        },
                    )
                },
            )
        });
        let unlock_field = can_unlock.then(|| {
            when(
                move || host.has_host(),
                move || {
                    let on_save = move |password: String| {
                        let Some(computer) = host.host_id().map(|id| id.0) else { return };
                        unlock_saving.set(true);
                        spawn(async move {
                            match off_thread(move || unlock::keep(&computer, &password)).await {
                                Some(Ok(())) => {
                                    let _ = unlock_kept.try_set(true);
                                }
                                Some(Err(why)) => host.say(why),
                                None => {}
                            }
                            let _ = unlock_saving.try_set(false);
                        });
                    };
                    let on_forget = move || {
                        unlock_kept.set(false);
                        if let Some(computer) = host.host_id().map(|id| id.0) {
                            spawn(async move {
                                let _ = off_thread(move || unlock::forget(&computer)).await;
                            });
                        }
                    };
                    let unlock_title = unlock::biometry_kind().unlock_password_title_key();
                    secret_edit_drawer(
                        move || tr(unlock_title),
                        editing_row,
                        move || unlock_kept.get(),
                        move || unlock_saving.get(),
                        SecretDrawerCopy {
                            title: unlock_title,
                            saved_hint: "app.settings_paired.saved_in_keychain",
                            unset_hint: "app.settings_paired.optional",
                            placeholder_unset: "app.settings_paired.enter_computer_password",
                            placeholder_saved: "app.settings_paired.enter_new_computer_password",
                            clear_label: "app.settings_paired.forget",
                            password_autofill: true,
                            trim_input: false,
                        },
                        on_save,
                        on_forget,
                    )
                },
            )
        });
        let team_limits = own.then(|| {
            when(
                move || host.supports_board() && host.settings().is_some(),
                move || {
                    let max_live =
                        move || host.settings().map_or(icebow_proto::DEFAULT_TEAM_MAX_LIVE, |s| s.team_max_live);
                    let max_wakes =
                        move || host.settings().map_or(icebow_proto::DEFAULT_TEAM_MAX_WAKES, |s| s.team_max_wakes);
                    let live_control = segmented(
                        "app.settings_paired.max_live_sessions_per_team",
                        SegmentedStyle::Standard,
                        vec![("4", None, "4"), ("8", None, "8"), ("16", None, "16"), ("32", None, "32")],
                        move || match max_live() {
                            v if v <= 4 => "4",
                            v if v <= 8 => "8",
                            v if v <= 16 => "16",
                            _ => "32",
                        },
                        move |v| host.set("team_max_live", v),
                    );
                    let wakes_control = segmented(
                        "app.settings_paired.automatic_board_wakes_before_pause",
                        SegmentedStyle::Standard,
                        vec![("12", None, "12"), ("24", None, "24"), ("50", None, "50"), ("100", None, "100")],
                        move || match max_wakes() {
                            v if v <= 12 => "12",
                            v if v <= 24 => "24",
                            v if v <= 50 => "50",
                            _ => "100",
                        },
                        move |v| host.set("team_max_wakes", v),
                    );
                    view()
                        .pl(px(40.0))
                        .pb_2()
                        .gap_2()
                        .child(setting(
                            Tr("settings.paired.team_live.title"),
                            Tr("settings.paired.team_live.about"),
                            live_control,
                            crate::ui::compact(),
                        ))
                        .child(setting(
                            Tr("settings.paired.team_wakes.title"),
                            Tr("settings.paired.team_wakes.about"),
                            wakes_control,
                            crate::ui::compact(),
                        ))
                },
            )
        });
        view()
            .child(listed(Icon::Computer, name, state, move || host.connected(), end))
            .child(local_trouble)
            .child(asks)
            .child(team_limits)
            .child(ssh_field)
            .child(unlock_field)
    };
    // A page works with the host it came from alone.
    let add = (!IN_BROWSER).then(|| add_computer(desk, move || open.set(None)));
    view().gap_2().child(view().child(each(seen, |host: &Host| host.place().home().clone(), row))).child(add)
}

fn add_computer(desk: Desk, then: impl Fn() + Copy + 'static) -> impl IntoElement {
    let own = desk.own().is_some();
    let adding = signal(false);
    let code = signal(String::new());
    dynamic(move || {
        if !adding.get() {
            let add = tile_row(glyph_tile(Icon::Plus), l("settings.paired.add_computer"), None::<View>, view());
            let start = move || {
                desk.clear_pairing_error();
                icebow_link::ask_leave_to_look();
                adding.set(true);
            };
            return view()
                .mx(px(-6.0))
                .child(add.on_press(start).nav_focus_in_trap(2, 30, false, move || {
                    start();
                    true
                }))
                .into_element();
        }
        let add = move |given: &str| {
            desk.add(given, move || {
                code.try_set(String::new());
                adding.try_set(false);
                then();
            });
        };
        let pair = move || {
            let typed = code.get_untracked();
            if !typed.trim().is_empty() && !desk.pairing() {
                add(&typed);
            }
        };
        let given = move |text: &str| {
            if desk.pairing() {
                return true;
            }
            if let Some(pair) = icebow_proto::parse_rex_pair_url(text) {
                let target = desk.own().unwrap_or_else(|| desk.current());
                if target.has_host() {
                    adding.try_set(false);
                    then();
                    desk.request_rex_pair(target, pair);
                    return true;
                }
            }
            let pairs = icebow_link::Given::parse(text).is_ok();
            if pairs {
                add(text);
            }
            pairs
        };
        let failed = when(
            move || desk.pairing_error().is_some(),
            move || {
                label(move || SharedString::from(desk.pairing_error().unwrap_or_default()), Type::Step)
                    .text_center()
                    .text_pretty()
                    .text_color(crate::ui::paint::DESTRUCTIVE)
            },
        );
        let says = move || {
            if own {
                tr("settings.paired.add_help_own")
            } else if scans() {
                let device = crate::i18n::tr_device(crate::host::this_device());
                tr_args("settings.paired.add_help_scan", &[("device", &device)])
            } else {
                tr("settings.paired.add_help_code")
            }
        };
        view()
            .gap_2()
            .max_w(px(360.0))
            .child(note(says))
            .child(pairing(code, move || desk.pairing(), pair, given))
            .child(failed)
            .into_element()
    })
}

pub(super) fn copy_long(host: Host, long: &icebow_link::Ticket) {
    drop(set_clipboard_text(long.to_text()));
    host.say(tr_string("settings.paired.copied_long_code"));
}

/// Picks which models agents may start sessions with unasked, and says what the one chosen means.
pub(super) fn model_choice(
    chosen: impl Fn() -> AgentModelChoice + Copy + 'static,
    on_choose: impl Fn(AgentModelChoice) + Copy + 'static,
) -> impl IntoElement {
    let named = |choice: AgentModelChoice| {
        Tr(match choice {
            AgentModelChoice::Any => "settings.paired.any_enabled",
            AgentModelChoice::DefaultsOnly => "settings.paired.defaults_only",
            AgentModelChoice::PersonPicks => "settings.paired.let_me_pick",
        })
    };
    let control = segmented(
        "app.settings_paired.agent_model_choice",
        SegmentedStyle::Standard,
        AgentModelChoice::ALL.map(|choice| (choice.as_str(), None, named(choice))).into(),
        move || chosen().as_str(),
        move |value| AgentModelChoice::parse(value).into_iter().for_each(on_choose),
    );
    let about = move || match chosen() {
        AgentModelChoice::Any => tr("settings.paired.model_choice.about_any"),
        AgentModelChoice::DefaultsOnly => tr("settings.paired.model_choice.about_defaults"),
        AgentModelChoice::PersonPicks => tr("settings.paired.model_choice.about_pick"),
    };
    setting(Tr("settings.paired.model_choice.title"), about, control, crate::ui::compact())
}

pub(super) fn paired_here(desk: Desk, own: Host, open: Open) -> impl IntoElement {
    let devices = Devices {
        devices: move || {
            let paired =
                |device: Device| Paired { key: device.id.0.into(), name: device.name.into(), here: device.here };
            desk.devices().into_iter().map(paired).collect::<Vec<_>>()
        },
        code: move || own.invited(),
        on_invite: move || own.command(Call::Invite {}),
        on_remove: move |device: &SharedString| {
            let device_id = device.to_string();
            let device_name =
                desk.devices().into_iter().find(|d| d.id.0 == device_id).map_or_else(|| device_id.clone(), |d| d.name);
            crate::ui::confirm_destructive(
                tr_args("confirm.remove_device_title", &[("name", &device_name)]),
                tr_args("confirm.remove_device_about", &[("name", &device_name)]),
                tr("common.remove"),
                move || own.command(Call::RemoveDevice { device: DeviceId(device_id) }),
            );
        },
        on_name: move |device: &SharedString, name: String| {
            own.command(Call::NameDevice { device: DeviceId(device.to_string()), name })
        },
        on_copy: move |long: &icebow_link::Ticket| copy_long(own, long),
    };
    view()
        .child(group_of(Tr("settings.paired.phones_and_devices"), spaced(view().mx(px(-6.0)).child(devices.rows()))))
        .child(group_of(Tr("settings.nav.computers"), spaced(computers(desk, open))))
}

pub(super) fn paired_elsewhere(desk: Desk, open: Open) -> impl IntoElement {
    view().child(group_of(Tr("settings.paired.paired_with_device"), spaced(computers(desk, open))))
}
