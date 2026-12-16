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
        Devices, Icon, MaskedFieldCopy, NavFocusable, Paired, SegmentedStyle, Type, glyph_tile, group_of, kept_field,
        label, listed, masked_secret_field, note, pairing, row_button, segmented, setting, spaced, tile_row,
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
        let state = move || {
            let _ = desk.devices();
            let both = host.screen().is_some();
            SharedString::from(computer_state(
                &host.link(),
                host.elsewhere(),
                both,
                host.transport(),
                desk.start_failed().is_some(),
            ))
        };
        let end = if host.elsewhere() {
            Some(
                row_button("Remove", true)
                    .accessibility_label(move || Some(SharedString::from(format!("Remove {}", name()))))
                    .on_press(move || desk.forget(&host))
                    .nav_focus_in_trap(2, 10, false, move || {
                        desk.forget(&host);
                        true
                    })
                    .into_element(),
            )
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
        let ssh_field = (host.elsewhere() && is_desktop()).then(|| {
            let prefs = desk.prefs();
            when(
                move || host.has_host(),
                move || {
                    let value = move || {
                        host.host_id().and_then(|id| prefs.ssh_host(&id.0)).map(SharedString::from).unwrap_or_default()
                    };
                    let field = kept_field("SSH host", value, "mac-studio or user@studio.local", true, move |ssh| {
                        if let Some(id) = host.host_id() {
                            prefs.set_ssh_host(&id.0, &ssh);
                        }
                    });
                    view().pl(px(40.0)).pb_2().child(field)
                },
            )
        });
        let unlock_field = (host.elsewhere() && unlock::keeps()).then(|| {
            when(
                move || host.has_host(),
                move || {
                    let kept = signal(false);
                    let saving = signal(false);
                    if let Some(computer) = host.host_id().map(|id| id.0) {
                        spawn(async move {
                            if off_thread(move || unlock::kept(&computer)).await == Some(true) {
                                let _ = kept.try_set(true);
                            }
                        });
                    }
                    let on_save = move |password: String| {
                        let Some(computer) = host.host_id().map(|id| id.0) else { return };
                        saving.set(true);
                        spawn(async move {
                            match off_thread(move || unlock::keep(&computer, &password)).await {
                                Some(Ok(())) => {
                                    let _ = kept.try_set(true);
                                }
                                Some(Err(why)) => host.say(why),
                                None => {}
                            }
                            let _ = saving.try_set(false);
                        });
                    };
                    let on_forget = move || {
                        kept.set(false);
                        if let Some(computer) = host.host_id().map(|id| id.0) {
                            spawn(async move {
                                let _ = off_thread(move || unlock::forget(&computer)).await;
                            });
                        }
                    };
                    view().pl(px(40.0)).pb_2().child(masked_secret_field(
                        || SharedString::from("Face ID unlock password"),
                        move || kept.get(),
                        move || saving.get(),
                        MaskedFieldCopy {
                            saved_note: "Password saved for Face ID unlock.",
                            show_dot: false,
                            change_label: "Change",
                            clear_label: "Forget",
                            placeholder: "Computer password for Face ID unlock",
                            password_autofill: true,
                            trim_input: false,
                        },
                        on_save,
                        on_forget,
                    ))
                },
            )
        });
        view()
            .child(listed(Icon::Computer, name, state, move || host.connected(), end))
            .child(local_trouble)
            .child(asks)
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
