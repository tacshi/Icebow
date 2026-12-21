//! Settings → Devices / Computers: paired phones and computers, pairing code entry,
//! SSH host, and remote unlock password storage.

use icebow_proto::{Call, Device, DeviceId, HostId, THIS_COMPUTER};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::workspace::Open;
use crate::{
    desk::Desk,
    host::{Host, off_thread},
    scanner::scans,
    ui::{
        Devices, Icon, NavFocusable, Paired, SecretDrawerCopy, SegmentedStyle, TextDrawerCopy, Type, glides,
        glyph_tile, group_of, label, listed, note, pairing, row_button, row_toggle_button, secret_edit_drawer,
        segmented, setting, spaced, text_edit_drawer, tile_row,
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
            let mut parts = vec!["Here now"];
            if let Some(transport) = transport {
                parts.push(transport.label());
            }
            if both {
                parts.push("sees this computer too");
            }
            parts.join(" \u{00b7} ")
        }
        (icebow_client::Link::Connected, false) => "Icebow\u{2019}s host is running".to_owned(),
        (icebow_client::Link::NoHost, false) if !start_failed => "Starting\u{2026}".to_owned(),
        (icebow_client::Link::NoHost, false) => "Not running".to_owned(),
        (icebow_client::Link::Connecting | icebow_client::Link::Lost(_), false) => "Reconnecting\u{2026}".to_owned(),
        (icebow_client::Link::Unpaired, true) => "Not paired".to_owned(),
        (_, false) => "Not running".to_owned(),
        (_, true) => "Away".to_owned(),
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
        let can_ssh = host.elsewhere() && is_desktop();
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
                summary.push_str(" \u{00b7} Face ID");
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
            let remove = row_button("Remove", true)
                .accessibility_label(move || Some(SharedString::from(format!("Remove {}", name()))))
                .on_press(move || desk.forget(&host))
                .nav_focus_in_trap(2, 10, false, move || {
                    desk.forget(&host);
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
                            move || SharedString::from(if editing_row.get() { "Done" } else { "Edit" }),
                            move || editing_row.get(),
                        )
                        .accessibility_label(move || {
                            let what = if can_unlock { "Face ID unlock password" } else { "SSH host" };
                            Some(SharedString::from(if editing_row.get() {
                                format!("Done editing {what} for {}", name())
                            } else {
                                format!("Edit {what} for {}", name())
                            }))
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
                        row_button("Try again", false)
                            .accessibility_label(move || Some(SharedString::from(format!("Start {}", name()))))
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
            let first = row_button("Ask me first", false)
                .accessibility_label(move || Some(SharedString::from(format!("Ask me first before asking {}", name()))))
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
            let says = note(if own {
                "Agents on this computer start and message sessions here without asking you first."
            } else {
                "Agents on this computer ask it to do work without asking you first."
            });
            let guardrail = own.then(|| {
                let defaults_only = move || host.settings().is_some_and(|s| s.errand_defaults_only);
                let control = segmented(
                    "Agent model choice",
                    SegmentedStyle::Standard,
                    vec![("any", None, "Any enabled"), ("defaults", None, "My defaults only")],
                    move || if defaults_only() { "defaults" } else { "any" },
                    move |mode| host.set("errand-defaults-only", if mode == "defaults" { "true" } else { "false" }),
                );
                view().pl(px(40.0)).pb_2().child(setting(
                    "Agent model choice",
                    "Pause for approval when an agent requests a non-default model or effort.",
                    control,
                    crate::ui::compact(),
                ))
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
                        || SharedString::from("SSH host"),
                        editing_row,
                        ssh_value,
                        TextDrawerCopy {
                            title: "SSH host",
                            saved_hint: "Saved",
                            unset_hint: "Optional",
                            placeholder: "mac-studio or user@studio.local",
                            clear_label: "Clear",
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
                    secret_edit_drawer(
                        || SharedString::from("Face ID unlock password"),
                        editing_row,
                        move || unlock_kept.get(),
                        move || unlock_saving.get(),
                        SecretDrawerCopy {
                            title: "Face ID unlock password",
                            saved_hint: "Saved in Keychain",
                            unset_hint: "Optional",
                            placeholder_unset: "Enter computer password",
                            placeholder_saved: "Enter new computer password",
                            clear_label: "Forget",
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
                    let max_live = move || {
                        host.settings()
                            .map_or(icebow_proto::DEFAULT_TEAM_MAX_LIVE, |s| s.team_max_live)
                    };
                    let max_wakes = move || {
                        host.settings()
                            .map_or(icebow_proto::DEFAULT_TEAM_MAX_WAKES, |s| s.team_max_wakes)
                    };
                    let live_control = segmented(
                        "Max live sessions per team",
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
                        "Automatic board wakes before pause",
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
                            "Team live sessions",
                            "Maximum active sessions a single team can run at once.",
                            live_control,
                            crate::ui::compact(),
                        ))
                        .child(setting(
                            "Team auto-wakes",
                            "Automatic board wakes and turn reports allowed between your inputs.",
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
    let add = add_computer(desk, move || open.set(None));
    view().gap_2().child(view().child(each(seen, |host: &Host| host.place().home().clone(), row))).child(add)
}

fn add_computer(desk: Desk, then: impl Fn() + Copy + 'static) -> impl IntoElement {
    let own = desk.own().is_some();
    let adding = signal(false);
    let code = signal(String::new());
    dynamic(move || {
        if !adding.get() {
            let add = tile_row(glyph_tile(Icon::Plus), "Add a computer\u{2026}", None::<View>, view());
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
                    .text_color(|| theme().destructive)
            },
        );
        let says = SharedString::from(if own {
            "On the other computer, open Icebow\u{2019}s Settings, then Devices, and choose Add a device. Type the \
             code it shows here, or paste its long code if it is on another network. Each computer then sees the \
             other\u{2019}s sessions."
                .to_owned()
        } else if scans() {
            format!(
                "On the computer, open Icebow\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                crate::host::this_device()
            )
        } else {
            "On the computer, open Icebow\u{2019}s Settings, then Devices, and choose Add a device. Type the code it \
             shows, or paste its long code if it is on another network."
                .to_owned()
        });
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
    host.say("Copied. Paste it into Icebow on the other computer. It works once, for five minutes.");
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
            own.command(Call::RemoveDevice { device: DeviceId(device.to_string()) })
        },
        on_name: move |device: &SharedString, name: String| {
            own.command(Call::NameDevice { device: DeviceId(device.to_string()), name })
        },
        on_copy: move |long: &icebow_link::Ticket| copy_long(own, long),
    };
    view()
        .child(group_of("Phones and other devices", spaced(view().mx(px(-6.0)).child(devices.rows()))))
        .child(group_of("Computers", spaced(computers(desk, open))))
}

pub(super) fn paired_elsewhere(desk: Desk, open: Open) -> impl IntoElement {
    view().child(group_of("Paired with this device", spaced(computers(desk, open))))
}
