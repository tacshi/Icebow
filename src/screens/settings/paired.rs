//! Settings → Devices / Computers: paired phones and computers, pairing code entry,
//! Tailscale and relay reachability, SSH host, and remote unlock password storage.

use alton_proto::{Call, Device, DeviceId, HostId, HostSettings, THIS_COMPUTER, TailscaleStatus};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{general::proxy_group, workspace::Open};
use crate::{
    desk::Desk,
    host::{Host, off_thread},
    scanner::scans,
    ui::{
        Devices, Icon, MaskedFieldCopy, Paired, SegmentedStyle, Type, Way, glyph_tile, group_of, kept_field, label,
        listed, masked_secret_field, note, pairing, row_button, segmented, setting, spaced, tile_row, ways,
    },
    unlock,
};

fn effective_tailscale(settings: &HostSettings) -> TailscaleStatus {
    if !settings.tailscale.is_empty() {
        return settings.tailscale.clone();
    }
    if !settings.tailnet.is_empty() {
        return TailscaleStatus {
            installed: true,
            running: true,
            ips: settings.tailnet.clone(),
            ..TailscaleStatus::default()
        };
    }
    TailscaleStatus::default()
}

pub(super) fn reach_ways(owning: bool, tailscale: &TailscaleStatus) -> Vec<Way> {
    let way = |key: &str, name: &str, about: &str, says: String| Way {
        key: key.to_owned().into(),
        glyph: None,
        name: name.to_owned().into(),
        about: about.to_owned().into(),
        says: says.into(),
        open: true,
        act: SharedString::default(),
    };
    let own =
        if owning { "Its address, as alton-relay prints it:" } else { "A relay you run yourself, with alton-relay." };
    let (ts_about, ts_says) = if tailscale.running {
        let mut parts = vec!["Connected".to_owned()];
        if let Some(ip) = tailscale.ips.first() {
            parts.push(ip.clone());
        }
        if let Some(dns) = &tailscale.dns_name {
            parts.push(dns.clone());
        }
        (
            "No public relays. Devices on your tailnet reach this computer directly through Tailscale, or on the same \
             network.",
            parts.join(" \u{00b7} "),
        )
    } else if tailscale.installed {
        (
            "No public relays. Start Tailscale on this computer so devices on your tailnet can reach it away from home.",
            "Stopped".to_owned(),
        )
    } else {
        (
            "No public relays. Install and sign in to Tailscale on this computer and your other devices to connect away \
             from home.",
            String::new(),
        )
    };
    vec![
        way(
            "public",
            "Through public relays",
            "Your devices find this computer from any network, and use your local network directly when available. \
             Public relays are run by the makers of iroh and carry only encrypted traffic.",
            String::new(),
        ),
        way("tailscale", "Through Tailscale", ts_about, ts_says),
        way(
            "off",
            "Only on the same network",
            "Nothing leaves your local network. Devices see this computer at home, and not from anywhere else.",
            String::new(),
        ),
        way("own", "Through a relay of your own", own, String::new()),
    ]
}

pub(super) fn tailscale_says(chosen: &str, tailscale: &TailscaleStatus) -> Option<String> {
    if chosen == "tailscale" {
        if tailscale.running {
            let at = tailscale.ips.first()?;
            let named = tailscale.dns_name.as_deref().map(|dns| format!(" ({dns})")).unwrap_or_default();
            return Some(format!(
                "Tailscale is active at {at}{named}. Paired devices on the same tailnet connect directly without a relay."
            ));
        }
        if tailscale.installed {
            return Some(
                "Tailscale is installed on this computer, but stopped. Start Tailscale so devices away from home can \
                 reach it."
                    .to_owned(),
            );
        }
        return Some(
            "Tailscale was not found on this computer. Install and sign in to Tailscale to reach this computer away \
             from home."
                .to_owned(),
        );
    }
    None
}

pub(super) fn computer_state(
    link: &alton_client::Link,
    elsewhere: bool,
    both: bool,
    transport: Option<alton_client::Transport>,
    start_failed: bool,
) -> String {
    match (link, elsewhere) {
        (alton_client::Link::Connected, true) => {
            let mut parts = vec!["Here now"];
            if let Some(transport) = transport {
                parts.push(transport.label());
            }
            if both {
                parts.push("sees this computer too");
            }
            parts.join(" \u{00b7} ")
        }
        (alton_client::Link::Connected, false) => "Alton\u{2019}s host is running".to_owned(),
        (alton_client::Link::NoHost, false) if !start_failed => "Starting\u{2026}".to_owned(),
        (alton_client::Link::NoHost, false) => "Not running".to_owned(),
        (alton_client::Link::Connecting | alton_client::Link::Lost(_), false) => "Reconnecting\u{2026}".to_owned(),
        (alton_client::Link::Unpaired, true) => "Not paired".to_owned(),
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
                alton_link::ask_leave_to_look();
                adding.set(true);
            };
            return view().mx(px(-6.0)).child(add.on_press(start)).into_element();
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
            let pairs = alton_link::Given::parse(text).is_ok();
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
            "On the other computer, open Alton\u{2019}s Settings, then Devices, and choose Add a device. Type the \
             code it shows here, or paste its long code if it is on another network. Each computer then sees the \
             other\u{2019}s sessions."
                .to_owned()
        } else if scans() {
            format!(
                "On the computer, open Alton\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                crate::host::this_device()
            )
        } else {
            "On the computer, open Alton\u{2019}s Settings, then Devices, and choose Add a device. Type the code it \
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

pub(super) fn copy_long(host: Host, long: &alton_link::Ticket) {
    drop(set_clipboard_text(long.to_text()));
    host.say("Copied. Paste it into Alton on the other computer. It works once, for five minutes.");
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
        on_copy: move |long: &alton_link::Ticket| copy_long(own, long),
    };
    let relays = move || own.settings().map(|settings| settings.relays).unwrap_or_default();
    let tailscale = move || own.settings().map(|settings| effective_tailscale(&settings)).unwrap_or_default();
    let owning = signal(false);
    let chosen = move || {
        SharedString::from(match relays().as_str() {
            _ if owning.get() => "own",
            "public" | "" => "public",
            "tailscale" => "tailscale",
            "off" => "off",
            _ => "own",
        })
    };
    let choose = move |key: &SharedString| {
        owning.set(key == "own");
        if key != "own" {
            own.set("relays", key);
        }
    };
    let address = when(
        move || chosen() == "own",
        move || {
            let kept = move || {
                SharedString::from(Some(relays()).filter(|relays| relays.starts_with("http")).unwrap_or_default())
            };
            kept_field("Relay address", kept, "https://relay.example.com", true, move |address| {
                owning.set(false);
                own.set("relays", &address);
            })
        },
    );
    let ts_note = move || tailscale_says(chosen().as_str(), &tailscale());
    view()
        .child(group_of("Phones and other devices", spaced(view().mx(px(-6.0)).child(devices.rows()))))
        .child(group_of("Computers", spaced(computers(desk, open))))
        .child(group_of(
            "Away from home",
            spaced(
                view()
                    .gap_2()
                    .child(ways(
                        "How this computer is reached",
                        move || reach_ways(owning.get(), &tailscale()),
                        chosen,
                        choose,
                        |_| {},
                    ))
                    .child(address)
                    .child(when(
                        move || ts_note().is_some(),
                        move || note(move || SharedString::from(ts_note().unwrap_or_default())),
                    )),
            ),
        ))
}

pub(super) fn paired_elsewhere(desk: Desk, open: Open) -> impl IntoElement {
    let mobile_proxy = (!is_desktop()).then(|| proxy_group(desk));
    view().child(group_of("Paired with this device", spaced(computers(desk, open)))).child(mobile_proxy)
}
