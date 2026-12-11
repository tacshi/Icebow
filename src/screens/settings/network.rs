//! Settings → Network: reachability (public relays, Tailscale, local network, own relay),
//! incoming and outgoing localhost previews, and outbound proxy (with collapsible custom editor).

use alton_proto::{HostSettings, ProxyMode, ProxySettings, TailscaleStatus};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    ui::{
        Corner, STRONG, SegmentedStyle, Size, Type, Variant, Way, button, corner, group_of, kept_field, label, note,
        row_button, rule, segmented, setting, setting_with_status, spaced, toggle, ways,
    },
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

pub(super) fn proxy_about(mode: ProxyMode, has_local_host: bool) -> &'static str {
    match mode {
        ProxyMode::System => "Follows your operating system and environment proxy settings.",
        ProxyMode::None => "Connects directly, ignoring system and environment proxy settings.",
        ProxyMode::Custom if has_local_host => "Routes relays, updates, GitHub, and agents through a custom proxy.",
        ProxyMode::Custom => "Routes remote relay connections through a custom proxy.",
    }
}

pub(super) fn proxy_status(
    mode: ProxyMode,
    saved: &ProxySettings,
    system_proxy: &alton_link::SystemProxy,
) -> (bool, String) {
    match mode {
        ProxyMode::System => match system_proxy.primary_display() {
            Some(display) => (true, format!("Using system proxy \u{b7} {display}")),
            None => (false, "System proxy \u{b7} Direct (none configured).".to_owned()),
        },
        ProxyMode::None => (false, "Direct connection \u{b7} System proxy ignored.".to_owned()),
        ProxyMode::Custom => {
            if saved.mode == ProxyMode::Custom && !saved.url.trim().is_empty() {
                let base = format!("Routing through {}", ProxySettings::redact_url(&saved.url));
                if saved.no_proxy.trim().is_empty() {
                    (true, base)
                } else {
                    (true, format!("{base} \u{b7} Bypass: {}", saved.no_proxy.trim()))
                }
            } else {
                (false, "Enter a proxy URL below and save to apply.".to_owned())
            }
        }
    }
}

fn proxy_settings(desk: Desk) -> ProxySettings {
    desk.own().and_then(|own| own.settings()).map(|settings| settings.proxy).unwrap_or_else(|| desk.prefs().proxy())
}

fn save_proxy_settings(desk: Desk, settings: ProxySettings) -> Result<(), String> {
    let clean = settings.normalized()?;
    let changed = desk.prefs().set_proxy(clean.clone());
    if let Some(own) = desk.own()
        && let Ok(encoded) = serde_json::to_string(&clean)
    {
        own.set("proxy", &encoded);
    }
    if changed {
        for host in untracked(|| desk.hosts()) {
            if host.elsewhere() {
                host.reconnect();
            }
        }
    }
    Ok(())
}

fn reachability_group(own: Host) -> impl IntoElement {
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
    group_of(
        "Reachability",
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
    )
}

fn previews_group(desk: Desk, own: Option<Host>) -> Option<impl IntoElement> {
    let has_incoming = own.is_some();
    let has_outgoing = is_desktop();
    if !has_incoming && !has_outgoing {
        return None;
    }
    let prefs = desk.prefs();
    let incoming = own.map(|own| {
        let allow_tunnels = move || own.settings().is_some_and(|settings| settings.allow_tunnels);
        setting(
            "Allow paired computers to preview here",
            "Share local dev servers running here (like localhost:3000) over Alton\u{2019}s encrypted link. Ports 1024+ only.",
            toggle(
                "Allow localhost previews",
                allow_tunnels,
                move |on| own.set("allow_tunnels", if on { "true" } else { "false" }),
            ),
            false,
        )
    });
    let outgoing = has_outgoing.then(|| {
        setting(
            "Preview remote servers locally",
            "Tunnel localhost URLs from paired computers over Alton\u{2019}s link into this browser.",
            toggle(
                "Preview remote servers locally",
                move || prefs.preview_tunnels(),
                move |on| prefs.set_preview_tunnels(on),
            ),
            false,
        )
    });
    Some(group_of(
        "Localhost previews",
        view().child(incoming).child((has_incoming && has_outgoing).then(rule)).child(outgoing),
    ))
}

pub(super) fn proxy_group(desk: Desk) -> impl IntoElement {
    let initial = proxy_settings(desk);
    let editing_custom = signal(initial.mode == ProxyMode::Custom && initial.url.trim().is_empty());
    let draft_url = signal(initial.url.clone());
    let draft_no_proxy = signal(initial.no_proxy.clone());
    let save_error = signal(Option::<String>::None);
    let system_proxy = signal(alton_link::detect_system_proxy());

    let last_saved = stored(initial);
    effect(move || {
        let current = proxy_settings(desk);
        untracked(|| {
            if last_saved.with(|prev| *prev != current) {
                if !editing_custom.get_untracked() || current.mode == ProxyMode::Custom {
                    draft_url.set(current.url.clone());
                    draft_no_proxy.set(current.no_proxy.clone());
                }
                if current.mode == ProxyMode::Custom && !current.url.trim().is_empty() {
                    editing_custom.set(false);
                }
                last_saved.replace(current);
            }
        });
    });

    let shown_mode = move || {
        if editing_custom.get() { ProxyMode::Custom } else { proxy_settings(desk).mode }
    };

    let open_editor = move || {
        let current = proxy_settings(desk);
        draft_url.set(current.url);
        draft_no_proxy.set(current.no_proxy);
        save_error.set(None);
        editing_custom.set(true);
    };

    let choose_mode = move |key: &'static str| {
        save_error.set(None);
        let Some(mode) = ProxyMode::parse(key) else { return };
        let current = proxy_settings(desk);
        match mode {
            ProxyMode::System | ProxyMode::None => {
                editing_custom.set(false);
                if mode == ProxyMode::System {
                    alton_link::invalidate_system_proxy_cache();
                    system_proxy.set(alton_link::detect_system_proxy());
                }
                let next = ProxySettings { mode, ..current };
                if let Err(err) = save_proxy_settings(desk, next) {
                    save_error.set(Some(err));
                }
            }
            ProxyMode::Custom => {
                if !current.url.trim().is_empty() {
                    editing_custom.set(false);
                    draft_url.set(current.url.clone());
                    draft_no_proxy.set(current.no_proxy.clone());
                    let next = ProxySettings { mode: ProxyMode::Custom, ..current };
                    if let Err(err) = save_proxy_settings(desk, next) {
                        save_error.set(Some(err));
                    }
                } else {
                    editing_custom.set(true);
                }
            }
        }
    };

    let save_custom = move || {
        let next = ProxySettings {
            mode: ProxyMode::Custom,
            url: draft_url.get_untracked(),
            no_proxy: draft_no_proxy.get_untracked(),
        };
        match save_proxy_settings(desk, next) {
            Ok(()) => {
                save_error.set(None);
                editing_custom.set(false);
            }
            Err(err) => save_error.set(Some(err)),
        }
    };

    let modes = vec![("system", None, "System"), ("none", None, "No proxy"), ("custom", None, "Custom")];
    let mode_control = segmented("Proxy", SegmentedStyle::Standard, modes, move || shown_mode().as_str(), choose_mode);
    let edit_btn = when(
        move || {
            let current = proxy_settings(desk);
            shown_mode() == ProxyMode::Custom && !editing_custom.get() && !current.url.trim().is_empty()
        },
        move || {
            row_button("Edit", false).accessibility_label(|| Some("Edit proxy settings".into())).on_press(open_editor)
        },
    );
    let controls = view().flex_row().flex_wrap().items_center().gap_2().child(mode_control).child(edit_btn);

    let about = move || SharedString::from(proxy_about(shown_mode(), desk.own().is_some()));
    let status = move || proxy_status(shown_mode(), &proxy_settings(desk), &system_proxy.get());

    let show_editor = move || {
        editing_custom.get() || (shown_mode() == ProxyMode::Custom && proxy_settings(desk).url.trim().is_empty())
    };

    let custom_editor = when(show_editor, move || {
        let validation = move || {
            let raw = draft_url.get();
            if raw.trim().is_empty() { Ok(None) } else { ProxySettings::validate_url(&raw).map(Some) }
        };
        let can_save = move || {
            let Ok(Some(valid_url)) = validation() else { return false };
            let current = proxy_settings(desk);
            let next_no_proxy = ProxySettings::normalize_no_proxy(&draft_no_proxy.get());
            current.mode != ProxyMode::Custom || current.url != valid_url || current.no_proxy != next_no_proxy
        };
        let is_socks = move || validation().ok().flatten().is_some_and(|url| ProxySettings::is_socks_url(&url));
        let input_bg = || if crate::ui::grouped() { theme().card } else { theme().background };
        let url_input = input()
            .value(move || draft_url.get())
            .on_change(move |text: &str| {
                save_error.set(None);
                draft_url.set(text.to_owned());
            })
            .on_submit(move |_: &str| {
                if can_save() {
                    save_custom();
                }
            })
            .placeholder("http://127.0.0.1:7890 or socks5://127.0.0.1:1080")
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .auto_capitalize(AutoCapitalize::None)
            .auto_correct(false)
            .label("Proxy URL")
            .w_full()
            .h(px(34.0))
            .px_3()
            .text_size(px(13.0))
            .rounded(|| corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border)
            .bg(input_bg);

        let bypass_input = input()
            .value(move || draft_no_proxy.get())
            .on_change(move |text: &str| {
                save_error.set(None);
                draft_no_proxy.set(text.to_owned());
            })
            .on_submit(move |_: &str| {
                if can_save() {
                    save_custom();
                }
            })
            .placeholder("localhost, 127.0.0.1, .local")
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .auto_capitalize(AutoCapitalize::None)
            .auto_correct(false)
            .label("Bypass proxy for")
            .w_full()
            .h(px(34.0))
            .px_3()
            .text_size(px(13.0))
            .rounded(|| corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border)
            .bg(input_bg);

        let error_line = dynamic(move || {
            let err = save_error.get().or_else(|| validation().err());
            err.map(|msg| label(SharedString::from(msg), Type::Micro).text_color(|| theme().destructive))
        });

        let socks_note = when(is_socks, || {
            note(
                "SOCKS proxies apply to HTTP requests, downloads, GitHub, and agents. Relays require an http:// or https:// proxy.",
            )
        });

        let cancel_btn = when(
            move || editing_custom.get(),
            move || {
                row_button("Cancel", false).on_press(move || {
                    let current = proxy_settings(desk);
                    draft_url.set(current.url);
                    draft_no_proxy.set(current.no_proxy);
                    save_error.set(None);
                    editing_custom.set(false);
                })
            },
        );

        view()
            .child(rule())
            .child(
                view()
                    .py_3()
                    .gap_2p5()
                    .child(
                        view()
                            .gap_1()
                            .child(label("Proxy URL", Type::Micro).font_weight(STRONG))
                            .child(url_input),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(label("Bypass proxy for (optional)", Type::Micro).font_weight(STRONG))
                            .child(bypass_input)
                            .child(
                                label(
                                    "Comma-separated hosts, domains, or CIDRs that connect directly. Loopback addresses are always bypassed.",
                                    Type::Micro,
                                )
                                .text_color(|| theme().muted_foreground),
                            ),
                    )
                    .child(socks_note)
                    .child(error_line)
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(cancel_btn)
                            .child(
                                button(Variant::Primary, Size::Sm, "Save")
                                    .disabled(move || !can_save())
                                    .on_press(save_custom),
                            ),
                    ),
            )
    });

    group_of(
        "Outbound proxy",
        view()
            .child(setting_with_status(
                "Proxy mode",
                about,
                move || status().0,
                move || SharedString::from(status().1),
                controls,
                crate::ui::compact(),
            ))
            .child(custom_editor),
    )
}

pub(super) fn network(desk: Desk, own: Option<Host>) -> impl IntoElement {
    view().child(own.map(reachability_group)).child(previews_group(desk, own)).child(proxy_group(desk))
}
