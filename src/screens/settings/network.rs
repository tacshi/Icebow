//! Settings → Network: reachability (public relays, Tailscale, local network, own relay),
//! incoming and outgoing localhost previews, and outbound proxy (with collapsible custom editor).

use std::{rc::Rc, time::Duration};

use icebow_proto::{
    DEFAULT_REX_PORT, EmbeddedTailscaleState, EmbeddedTailscaleStatus, HostSettings, ProxyMode, ProxySettings,
    RexHostState, RexHostStatus, TailscaleLoginRequest, TailscalePeer, TailscaleStatus,
};
use nsh_base::{MenuButtonItem, PopoverEvent, input, popover, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{NavZone, focus_scope},
    screens::settings::own_relay::own_relay_panel,
    ui::{
        Corner, Icon, Ink, NavFocusable, Pick, RexSettingsTone, STRONG, SegmentedStyle, Size, StatusPillTone, Type,
        Variant, Way, animate_popover, button, card_status_header, corner, glides, group_footnote, group_of,
        group_of_with_footnote, hint_on, icon, ink, is_safe_http_url, label, note, pressable, rex_settings_header,
        rex_settings_icon_button, rex_settings_server_row, row_button, row_icon_button, rule, rule_inset, scope_pick,
        segmented, setting, small_icon_button, spaced, system_menu, toggle, ways,
    },
};

fn format_tailscale_endpoints(prefix: &[&str], ips: &[String], dns: Option<&str>) -> String {
    let mut parts: Vec<String> = prefix.iter().map(|s| (*s).to_owned()).collect();
    if let Some(ip) = ips.first() {
        parts.push(ip.clone());
    }
    if let Some(dns) = dns {
        parts.push(dns.to_owned());
    }
    parts.join(" \u{00b7} ")
}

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
        if owning { "Its address, as icebow-relay prints it:" } else { "A relay you run yourself, with icebow-relay." };
    let emb = tailscale.embedded.as_ref();
    let (ts_about, ts_says) = if let Some(emb) = emb.filter(|e| e.enabled) {
        match emb.state {
            EmbeddedTailscaleState::Running => (
                "No public relays. Devices on your tailnet reach this computer through Icebow\u{2019}s built-in \
                 Tailscale node without the Tailscale app.",
                format_tailscale_endpoints(&["Built-in", "Connected"], &emb.ips, emb.dns_name.as_deref()),
            ),
            EmbeddedTailscaleState::NeedsLogin => (
                "No public relays. Complete Tailscale sign-in in your browser to connect this computer without the \
                 Tailscale app.",
                "Built-in \u{00b7} Sign in required".to_owned(),
            ),
            EmbeddedTailscaleState::NeedsMachineAuth => (
                "No public relays. Approve this device in your Tailscale admin console to finish connecting.",
                "Built-in \u{00b7} Approval needed".to_owned(),
            ),
            EmbeddedTailscaleState::Starting => (
                "No public relays. Starting Icebow\u{2019}s built-in Tailscale node.",
                "Built-in \u{00b7} Starting\u{2026}".to_owned(),
            ),
            EmbeddedTailscaleState::Error => {
                ("No public relays. Built-in Tailscale ran into an error.", "Built-in \u{00b7} Error".to_owned())
            }
            EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => {
                ("No public relays. Built-in Tailscale is stopped.", "Built-in \u{00b7} Stopped".to_owned())
            }
        }
    } else if tailscale.running {
        (
            "No public relays. Devices on your tailnet reach this computer directly through Tailscale, or on the same \
             network.",
            format_tailscale_endpoints(&["Connected"], &tailscale.ips, tailscale.dns_name.as_deref()),
        )
    } else if tailscale.installed {
        (
            "No public relays. Start Tailscale on this computer, or sign in with built-in Tailscale below.",
            "Stopped".to_owned(),
        )
    } else if emb.is_some_and(|e| e.available) {
        ("No public relays. Sign in with built-in Tailscale below — no separate Tailscale app needed.", String::new())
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
        if let Some(emb) = tailscale.embedded.as_ref().filter(|e| e.enabled) {
            return match emb.state {
                EmbeddedTailscaleState::Running => {
                    let at = emb.ips.first().map(String::as_str).unwrap_or("tailnet");
                    let named = emb.dns_name.as_deref().map(|dns| format!(" ({dns})")).unwrap_or_default();
                    Some(format!(
                        "Built-in Tailscale is active at {at}{named}. Paired devices on your tailnet connect directly \
                         without the Tailscale app."
                    ))
                }
                EmbeddedTailscaleState::NeedsLogin => Some(
                    "Finish signing in to Tailscale in your browser to connect this computer without the Tailscale app."
                        .to_owned(),
                ),
                EmbeddedTailscaleState::NeedsMachineAuth => Some(
                    "Your tailnet requires device approval. Approve this computer in the Tailscale admin console."
                        .to_owned(),
                ),
                EmbeddedTailscaleState::Starting => Some("Starting built-in Tailscale\u{2026}".to_owned()),
                EmbeddedTailscaleState::Error => {
                    let detail = emb.error.as_deref().unwrap_or("Could not start built-in Tailscale.");
                    Some(format!("Built-in Tailscale error: {detail}"))
                }
                EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => None,
            };
        }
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
        if tailscale.embedded.as_ref().is_some_and(|e| e.available) {
            return None;
        }
        return Some(
            "Tailscale was not found on this computer. Install and sign in to Tailscale to reach this computer away \
             from home."
                .to_owned(),
        );
    }
    None
}

pub(super) fn embedded_tailscale_status_line(emb: &EmbeddedTailscaleStatus, system_running: bool) -> (bool, String) {
    if !emb.available {
        return (false, "Built-in Tailscale is not included in this build.".to_owned());
    }
    if !emb.enabled {
        return if system_running {
            (false, "Off \u{00b7} Using system Tailscale app.".to_owned())
        } else {
            (false, "Not signed in \u{00b7} Connect without installing the Tailscale app.".to_owned())
        };
    }
    match emb.state {
        EmbeddedTailscaleState::Running => {
            (true, format_tailscale_endpoints(&["Connected"], &emb.ips, emb.dns_name.as_deref()))
        }
        EmbeddedTailscaleState::Starting => (false, "Starting built-in Tailscale\u{2026}".to_owned()),
        EmbeddedTailscaleState::NeedsLogin => {
            if emb.auth_url.is_some() {
                (false, "Waiting for browser sign-in\u{2026}".to_owned())
            } else {
                (false, "Preparing sign-in link\u{2026}".to_owned())
            }
        }
        EmbeddedTailscaleState::NeedsMachineAuth => (false, "Waiting for tailnet admin approval.".to_owned()),
        EmbeddedTailscaleState::Error => {
            (false, emb.error.clone().unwrap_or_else(|| "Built-in Tailscale failed to start.".to_owned()))
        }
        EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => (false, "Stopped.".to_owned()),
    }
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
    system_proxy: &icebow_link::SystemProxy,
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
    } else if changed {
        desk.client_tsnet_on_proxy_changed();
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingTsAction {
    Connecting,
    Stopping,
    SigningOut,
}

fn embedded_tailscale_panel(
    about: &'static str,
    status: impl Fn() -> EmbeddedTailscaleStatus + Copy + 'static,
    system_running: impl Fn() -> bool + Copy + 'static,
    on_login: impl Fn(TailscaleLoginRequest) -> Result<(), String> + Copy + 'static,
    on_toggle: impl Fn(bool) + Copy + 'static,
    on_logout: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let show_advanced = signal(false);
    let advanced_opened = signal(false);
    let draft_auth_key = signal(String::new());
    let draft_control_url = signal(String::new());
    let draft_hostname = signal(String::new());
    let validation_error = signal(Option::<String>::None);
    let pending_action = signal(Option::<PendingTsAction>::None);
    let copied_link = signal(false);
    let want_auto_open = stored(false);
    let last_opened_url = stored(Option::<String>::None);
    let last_observed_state = stored((false, EmbeddedTailscaleState::Off));

    // Automatically close Advanced when connecting/connected, clear pending busy state on state
    // transitions, and open the browser ONLY in response to an explicit sign-in action.
    effect(move || {
        let emb = status();
        let prev = last_observed_state.with(|p| *p);
        let curr = (emb.enabled, emb.state);
        if curr != prev {
            last_observed_state.replace(curr);
            pending_action.set(None);
        }
        if emb.enabled
            && matches!(
                emb.state,
                EmbeddedTailscaleState::Starting | EmbeddedTailscaleState::NeedsLogin | EmbeddedTailscaleState::Running
            )
            && show_advanced.get_untracked()
        {
            show_advanced.set(false);
            draft_auth_key.set(String::new());
        }
        if emb.enabled
            && emb.state == EmbeddedTailscaleState::NeedsLogin
            && want_auto_open.with(|w| *w)
            && let Some(url) = emb.auth_url
            && is_safe_http_url(&url)
        {
            let should_open = last_opened_url.with(|prev| prev.as_deref() != Some(url.as_str()));
            if should_open {
                last_opened_url.replace(Some(url.clone()));
                want_auto_open.replace(false);
                drop(open_url(url));
            }
        } else if !emb.enabled || emb.state == EmbeddedTailscaleState::Running {
            want_auto_open.replace(false);
        }
    });

    let reset_drafts = move || {
        let emb = untracked(status);
        draft_auth_key.set(String::new());
        draft_control_url.set(emb.control_url.unwrap_or_default());
        draft_hostname.set(emb.hostname.unwrap_or_default());
        validation_error.set(None);
        advanced_opened.set(false);
    };

    let toggle_advanced = move || {
        if show_advanced.get_untracked() {
            show_advanced.set(false);
            reset_drafts();
        } else {
            let emb = untracked(status);
            draft_auth_key.set(String::new());
            draft_control_url.set(emb.control_url.unwrap_or_default());
            draft_hostname.set(emb.hostname.unwrap_or_default());
            validation_error.set(None);
            advanced_opened.set(true);
            show_advanced.set(true);
        }
    };

    let start_login = move || {
        let edited_adv = advanced_opened.get_untracked();
        let auth_key = draft_auth_key.get_untracked();
        let control_url = draft_control_url.get_untracked();
        let hostname = draft_hostname.get_untracked();
        if edited_adv {
            if let Err(err) = icebow_link::validate_tsnet_control_url(&control_url) {
                validation_error.set(Some(format!("{err:#}")));
                return;
            }
            if let Err(err) = icebow_link::validate_tsnet_hostname(&hostname) {
                validation_error.set(Some(format!("{err:#}")));
                return;
            }
        }
        let req = TailscaleLoginRequest {
            auth_key: (!auth_key.trim().is_empty()).then_some(auth_key),
            control_url: edited_adv.then(|| control_url.trim().to_owned()),
            hostname: edited_adv.then(|| hostname.trim().to_owned()),
        };
        validation_error.set(None);
        draft_auth_key.set(String::new());
        show_advanced.set(false);
        advanced_opened.set(false);
        want_auto_open.replace(true);
        pending_action.set(Some(PendingTsAction::Connecting));
        if let Err(err) = on_login(req) {
            pending_action.set(None);
            want_auto_open.replace(false);
            validation_error.set(Some(err));
        }
    };

    let do_toggle = move |on: bool| {
        validation_error.set(None);
        want_auto_open.replace(false);
        pending_action.set(Some(if on { PendingTsAction::Connecting } else { PendingTsAction::Stopping }));
        on_toggle(on);
    };

    let do_logout = move || {
        validation_error.set(None);
        want_auto_open.replace(false);
        reset_drafts();
        show_advanced.set(false);
        pending_action.set(Some(PendingTsAction::SigningOut));
        on_logout();
    };

    let status_pair = move || {
        if let Some(pending) = pending_action.get() {
            let text = match pending {
                PendingTsAction::Connecting => "Starting built-in Tailscale\u{2026}",
                PendingTsAction::Stopping => "Stopping built-in Tailscale\u{2026}",
                PendingTsAction::SigningOut => "Signing out\u{2026}",
            };
            return (false, text.to_owned());
        }
        embedded_tailscale_status_line(&status(), system_running())
    };
    let is_error =
        move || pending_action.get().is_none() && status().enabled && status().state == EmbeddedTailscaleState::Error;
    let is_busy = move || pending_action.get().is_some();

    let make_header_controls = move || {
        dynamic(move || {
            let emb = status();
            if !emb.available {
                return view();
            }
            let sys_on = system_running();
            let row = view().flex_row().items_center().gap_1p5();
            if !emb.enabled || matches!(emb.state, EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped) {
                let primary_label = if sys_on { "Use built-in" } else { "Sign in" };
                let primary = if sys_on {
                    row_button(primary_label, false)
                        .disabled(is_busy)
                        .accessibility_label(|| Some("Use built-in Tailscale".into()))
                        .on_press(start_login)
                        .nav_focus_in_trap_when(
                            2,
                            11,
                            false,
                            move || !is_busy(),
                            move || {
                                start_login();
                                true
                            },
                        )
                } else {
                    button(Variant::Primary, Size::Sm, primary_label)
                        .disabled(is_busy)
                        .accessibility_label(|| Some("Sign in to built-in Tailscale".into()))
                        .on_press(start_login)
                        .nav_focus_in_trap_when(
                            2,
                            11,
                            false,
                            move || !is_busy(),
                            move || {
                                start_login();
                                true
                            },
                        )
                };
                let adv_btn = row_icon_button(
                    || Icon::Sliders,
                    move || show_advanced.get(),
                    || SharedString::from("Advanced built-in Tailscale options"),
                )
                .disabled(is_busy)
                .on_press(move || {
                    glides();
                    toggle_advanced();
                })
                .nav_focus_in_trap_when(
                    2,
                    10,
                    false,
                    move || !is_busy(),
                    move || {
                        glides();
                        toggle_advanced();
                        true
                    },
                );
                let adv = if is_desktop() {
                    adv_btn
                        .child(hint_on(
                            move || {
                                SharedString::from(if show_advanced.get() {
                                    "Hide options"
                                } else {
                                    "Advanced options"
                                })
                            },
                            Placement::Top,
                        ))
                        .into_element()
                } else {
                    adv_btn.into_element()
                };
                return row.child(adv).child(primary);
            }
            match emb.state {
                EmbeddedTailscaleState::Starting | EmbeddedTailscaleState::NeedsLogin => row.child(
                    row_button("Cancel", false)
                        .disabled(is_busy)
                        .accessibility_label(|| Some("Cancel built-in Tailscale sign-in".into()))
                        .on_press(move || do_toggle(false))
                        .nav_focus_in_trap_when(
                            2,
                            10,
                            false,
                            move || !is_busy(),
                            move || {
                                do_toggle(false);
                                true
                            },
                        ),
                ),
                EmbeddedTailscaleState::Running => {
                    let sign_out = row_button("Sign out", true)
                        .disabled(is_busy)
                        .accessibility_label(|| Some("Sign out of built-in Tailscale".into()))
                        .on_press(do_logout)
                        .nav_focus_in_trap_when(
                            2,
                            11,
                            false,
                            move || !is_busy(),
                            move || {
                                do_logout();
                                true
                            },
                        );
                    row.child(sign_out)
                }
                EmbeddedTailscaleState::NeedsMachineAuth | EmbeddedTailscaleState::Error => {
                    let adv = (emb.state == EmbeddedTailscaleState::Error).then(|| {
                        let btn = row_icon_button(
                            || Icon::Sliders,
                            move || show_advanced.get(),
                            || SharedString::from("Advanced built-in Tailscale options"),
                        )
                        .disabled(is_busy)
                        .on_press(move || {
                            glides();
                            toggle_advanced();
                        })
                        .nav_focus_in_trap_when(
                            2,
                            10,
                            false,
                            move || !is_busy(),
                            move || {
                                glides();
                                toggle_advanced();
                                true
                            },
                        );
                        if is_desktop() {
                            btn.child(hint_on(|| SharedString::from("Advanced options"), Placement::Top)).into_element()
                        } else {
                            btn.into_element()
                        }
                    });
                    let retry = row_button("Retry", false)
                        .disabled(is_busy)
                        .accessibility_label(|| Some("Retry built-in Tailscale sign-in".into()))
                        .on_press(start_login)
                        .nav_focus_in_trap_when(
                            2,
                            11,
                            false,
                            move || !is_busy(),
                            move || {
                                start_login();
                                true
                            },
                        );
                    row.child(adv).child(retry)
                }
                EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => row,
            }
        })
    };

    let secondary_actions = dynamic(move || {
        let emb = status();
        if !emb.available || !emb.enabled {
            return None;
        }
        match emb.state {
            EmbeddedTailscaleState::NeedsLogin => {
                let safe_url = emb.auth_url.clone().filter(|u| is_safe_http_url(u))?;
                let open_url_copy = safe_url.clone();
                let open_url_nav = safe_url.clone();
                let copy_url_nav = safe_url.clone();
                let copy_btn = row_button(
                    move || SharedString::from(if copied_link.get() { "Copied" } else { "Copy link" }),
                    false,
                )
                .disabled(is_busy)
                .accessibility_label(|| Some("Copy Tailscale sign-in link".into()))
                .on_press(move || {
                    drop(set_clipboard_text(safe_url.clone()));
                    copied_link.set(true);
                    set_timeout(Duration::from_secs(2), move || copied_link.set(false));
                })
                .nav_focus_in_trap_when(
                    2,
                    11,
                    false,
                    move || !is_busy(),
                    move || {
                        drop(set_clipboard_text(copy_url_nav.clone()));
                        copied_link.set(true);
                        set_timeout(Duration::from_secs(2), move || copied_link.set(false));
                        true
                    },
                );
                let open_btn = button(Variant::Primary, Size::Sm, "Open sign-in")
                    .disabled(is_busy)
                    .accessibility_label(|| Some("Open Tailscale sign-in page".into()))
                    .on_press(move || drop(open_url(open_url_copy.clone())))
                    .nav_focus_in_trap_when(
                        2,
                        12,
                        false,
                        move || !is_busy(),
                        move || {
                            drop(open_url(open_url_nav.clone()));
                            true
                        },
                    );
                Some(view().pb_2().flex_row().flex_wrap().items_center().gap_2().child(copy_btn).child(open_btn))
            }
            EmbeddedTailscaleState::Running if system_running() => {
                let use_sys = row_button("Use system app", false)
                    .disabled(is_busy)
                    .accessibility_label(|| Some("Switch back to system Tailscale app".into()))
                    .on_press(move || do_toggle(false))
                    .nav_focus_in_trap_when(
                        2,
                        10,
                        false,
                        move || !is_busy(),
                        move || {
                            do_toggle(false);
                            true
                        },
                    );
                Some(view().pb_2().flex_row().items_center().child(use_sys))
            }
            EmbeddedTailscaleState::NeedsMachineAuth | EmbeddedTailscaleState::Error => {
                let sign_out = row_button("Sign out", true)
                    .disabled(is_busy)
                    .accessibility_label(|| Some("Sign out of built-in Tailscale".into()))
                    .on_press(do_logout)
                    .nav_focus_in_trap_when(
                        2,
                        12,
                        false,
                        move || !is_busy(),
                        move || {
                            do_logout();
                            true
                        },
                    );
                Some(view().pb_2().flex_row().items_center().child(sign_out))
            }
            _ => None,
        }
    });

    let advanced_editor = when(
        move || show_advanced.get(),
        move || {
            let make_input =
                |val: Signal<String>, placeholder: &'static str, field_label: &'static str, secret: bool| {
                    let height = if crate::ui::fingers() { 44.0 } else { 36.0 };
                    let text_px = if crate::ui::fingers() { 16.0 } else { 14.0 };
                    let mut field = input()
                        .value(move || val.get())
                        .on_change(move |text: &str| {
                            validation_error.set(None);
                            val.set(text.to_owned());
                        })
                        .on_submit(move |_: &str| start_login())
                        .placeholder(placeholder)
                        .placeholder_color(|| color(theme().muted_foreground))
                        .caret_color(|| color(theme().ring))
                        .auto_capitalize(AutoCapitalize::None)
                        .auto_correct(false)
                        .label(field_label)
                        .w_full()
                        .h(px(height))
                        .px_3()
                        .text_size(px(text_px))
                        .rounded(|| corner(Corner::Medium))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| if crate::ui::grouped() { theme().card } else { theme().background });
                    if secret {
                        field = field.masked(true);
                    }
                    field
                };

            let auth_input =
                make_input(draft_auth_key, "tskey-auth-... (optional, for headless sign-in)", "Auth key", true);
            let url_input = make_input(
                draft_control_url,
                "https://headscale.example.com (leave empty for Tailscale)",
                "Control server URL",
                false,
            );
            let host_input = make_input(draft_hostname, "icebow-my-mac (optional)", "Node hostname", false);

            view().child(rule()).child(
                view()
                    .py_3()
                    .gap_2p5()
                    .child(
                        view()
                            .gap_1()
                            .child(label("Auth key (optional)", Type::Micro).font_weight(STRONG))
                            .child(auth_input),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(
                                label("Control server URL (optional, for Headscale)", Type::Micro).font_weight(STRONG),
                            )
                            .child(url_input),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(label("Node hostname (optional)", Type::Micro).font_weight(STRONG))
                            .child(host_input),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                row_button("Cancel", false)
                                    .disabled(is_busy)
                                    .on_press(move || {
                                        show_advanced.set(false);
                                        reset_drafts();
                                    })
                                    .nav_focus_in_trap_when(
                                        2,
                                        20,
                                        false,
                                        move || !is_busy(),
                                        move || {
                                            show_advanced.set(false);
                                            reset_drafts();
                                            true
                                        },
                                    ),
                            )
                            .child(
                                button(Variant::Primary, Size::Sm, "Connect")
                                    .disabled(is_busy)
                                    .accessibility_label(|| Some("Connect built-in Tailscale with options".into()))
                                    .on_press(start_login)
                                    .nav_focus_in_trap_when(
                                        2,
                                        21,
                                        false,
                                        move || !is_busy(),
                                        move || {
                                            start_login();
                                            true
                                        },
                                    ),
                            ),
                    ),
            )
        },
    );

    let err_banner = when(
        move || validation_error.get().is_some() || is_error(),
        move || {
            let msg = move || {
                validation_error.get().or_else(|| {
                    let emb = status();
                    (emb.enabled && emb.state == EmbeddedTailscaleState::Error)
                        .then(|| emb.error.unwrap_or_else(|| "Built-in Tailscale failed to start.".to_owned()))
                })
            };
            view().pb_2().child(
                label(move || SharedString::from(msg().unwrap_or_default()), Type::Meta)
                    .text_pretty()
                    .text_color(|| theme().destructive),
            )
        },
    );

    let ts_pill = move || -> Option<(StatusPillTone, SharedString)> {
        if let Some(action) = pending_action.get() {
            let short = match action {
                PendingTsAction::Connecting => "Connecting\u{2026}",
                PendingTsAction::Stopping => "Stopping\u{2026}",
                PendingTsAction::SigningOut => "Signing out\u{2026}",
            };
            return Some((StatusPillTone::Muted, SharedString::from(short)));
        }
        let emb = status();
        if !emb.available {
            return None;
        }
        if !emb.enabled || matches!(emb.state, EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped) {
            return Some((StatusPillTone::Muted, SharedString::from("Off")));
        }
        match emb.state {
            EmbeddedTailscaleState::Running => Some((StatusPillTone::Live, SharedString::from("Connected"))),
            EmbeddedTailscaleState::Starting => Some((StatusPillTone::Muted, SharedString::from("Starting\u{2026}"))),
            EmbeddedTailscaleState::NeedsLogin => Some((StatusPillTone::Muted, SharedString::from("Sign in"))),
            EmbeddedTailscaleState::NeedsMachineAuth => {
                Some((StatusPillTone::Error, SharedString::from("Needs approval")))
            }
            EmbeddedTailscaleState::Error => Some((StatusPillTone::Error, SharedString::from("Error"))),
            EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => {
                Some((StatusPillTone::Muted, SharedString::from("Off")))
            }
        }
    };

    let ts_subtitle = move || -> SharedString {
        let emb = status();
        if emb.available && emb.enabled && emb.state == EmbeddedTailscaleState::Running {
            return SharedString::from(status_pair().1);
        }
        if is_error() {
            return SharedString::from(about);
        }
        SharedString::from(if !emb.available || !emb.enabled { status_pair().1 } else { status_pair().1 })
    };

    let header_row = card_status_header("Built-in Tailscale", ts_subtitle, ts_pill, make_header_controls());

    view().child(header_row).child(err_banner).child(secondary_actions).child(advanced_editor)
}

pub(super) fn reach_way_chosen(relays: &str, owning: bool) -> &'static str {
    if owning {
        return "own";
    }
    match relays {
        "public" | "" => "public",
        "tailscale" => "tailscale",
        "off" => "off",
        _ => "own",
    }
}

pub(super) fn rex_section_visible(settings: Option<&HostSettings>, owning: bool) -> bool {
    settings.is_some_and(|s| reach_way_chosen(&s.relays, owning) == "tailscale")
}

fn reachability_group(own: Host, owning: Signal<bool>) -> impl IntoElement {
    let relays = move || own.settings().map(|settings| settings.relays).unwrap_or_default();
    let tailscale = move || own.settings().map(|settings| effective_tailscale(&settings)).unwrap_or_default();
    let chosen = move || SharedString::from(reach_way_chosen(&relays(), owning.get()));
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
            own_relay_panel(kept, move |address| {
                owning.set(false);
                own.set("relays", &address);
            })
        },
    );
    let show_built_in = move || {
        let ts = tailscale();
        ts.embedded.as_ref().is_some_and(|e| chosen() == "tailscale" || e.enabled)
    };
    // Avoid duplicating built-in Tailscale status copy when the dedicated Built-in Tailscale row is already visible.
    let ts_note = move || {
        let ts = tailscale();
        if show_built_in() && ts.embedded.as_ref().is_some_and(|e| e.enabled) {
            return None;
        }
        tailscale_says(chosen().as_str(), &ts)
    };
    let built_in_ts = when(show_built_in, move || {
        view().child(rule()).child(embedded_tailscale_panel(
            "Join your tailnet inside Icebow without installing the Tailscale app or conflicting with other VPNs.",
            move || tailscale().embedded.unwrap_or_default(),
            move || tailscale().running,
            move |req| {
                let encoded = serde_json::to_string(&req).map_err(|e| e.to_string())?;
                own.set("tailscale_login", &encoded);
                Ok(())
            },
            move |on| own.set("tailscale_embedded", if on { "on" } else { "off" }),
            move || own.set("tailscale_logout", ""),
        ))
    });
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
                .child(built_in_ts)
                .child(when(
                    move || ts_note().is_some(),
                    move || note(move || SharedString::from(ts_note().unwrap_or_default())),
                )),
        ),
    )
}

fn client_tailscale_group(desk: Desk) -> impl IntoElement {
    let system_running = signal(false);
    if is_desktop() {
        drop(spawn(async move {
            if let Some(st) = crate::host::off_thread(|| icebow_link::detect_tailscale(&[])).await {
                system_running.set(st.running);
            }
        }));
    }
    let heading = if is_desktop() { "This computer\u{2019}s Tailscale" } else { "This device\u{2019}s Tailscale" };
    let about = if is_desktop() {
        "Connect this computer to your tailnet without installing the Tailscale app."
    } else {
        "Connect this device to your tailnet inside Icebow without installing the Tailscale app or conflicting with other VPNs."
    };
    group_of(
        heading,
        embedded_tailscale_panel(
            about,
            move || desk.client_tsnet_status(),
            move || system_running.get(),
            move |req| desk.client_tsnet_login(req),
            move |on| desk.client_tsnet_set_enabled(on),
            move || desk.client_tsnet_logout(),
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
            "Share local dev servers running here (like localhost:3000) over Icebow\u{2019}s encrypted link. Ports 1024+ only.",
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
            "Tunnel localhost URLs from paired computers over Icebow\u{2019}s link into this browser.",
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

#[cfg(test)]
pub(super) fn proxy_mode_controls(
    compact: bool,
    shown_mode: impl Fn() -> ProxyMode + Copy + 'static,
    can_edit: impl Fn() -> bool + Copy + 'static,
    choose_mode: impl Fn(&'static str) + Copy + 'static,
    open_editor: impl Fn() + Copy + 'static,
) -> View {
    let modes = vec![("system", None, "System"), ("none", None, "No proxy"), ("custom", None, "Custom")];
    let style = if compact { SegmentedStyle::Fill } else { SegmentedStyle::Standard };
    let mode_control = segmented("Proxy", style, modes, move || shown_mode().as_str(), choose_mode);
    if compact {
        let edit_row = when(can_edit, move || {
            view().self_start().child(
                row_button("Edit", false)
                    .accessibility_label(|| Some("Edit proxy settings".into()))
                    .on_press(open_editor)
                    .nav_focus_in_trap(2, 35, false, move || {
                        open_editor();
                        true
                    }),
            )
        });
        view().w_full().gap_2().child(mode_control).child(edit_row)
    } else {
        let edit_btn = when(can_edit, move || {
            row_button("Edit", false)
                .accessibility_label(|| Some("Edit proxy settings".into()))
                .on_press(open_editor)
                .nav_focus_in_trap(2, 35, false, move || {
                    open_editor();
                    true
                })
        });
        view().flex_row().items_center().gap_2().child(mode_control).child(edit_btn)
    }
}

pub(super) fn proxy_group(desk: Desk) -> impl IntoElement {
    let initial = proxy_settings(desk);
    let editing_custom = signal(initial.mode == ProxyMode::Custom && initial.url.trim().is_empty());
    let draft_url = signal(initial.url.clone());
    let draft_no_proxy = signal(initial.no_proxy.clone());
    let save_error = signal(Option::<String>::None);
    let system_proxy = signal(icebow_link::detect_system_proxy());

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
                    icebow_link::invalidate_system_proxy_cache();
                    system_proxy.set(icebow_link::detect_system_proxy());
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

    let can_edit = move || {
        let current = proxy_settings(desk);
        shown_mode() == ProxyMode::Custom && !editing_custom.get() && !current.url.trim().is_empty()
    };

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
            .h(px(if crate::ui::fingers() { 40.0 } else { 34.0 }))
            .px_3()
            .text_size(px(if crate::ui::fingers() { 15.0 } else { 13.0 }))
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
            .h(px(if crate::ui::fingers() { 40.0 } else { 34.0 }))
            .px_3()
            .text_size(px(if crate::ui::fingers() { 15.0 } else { 13.0 }))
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
                row_button("Cancel", false)
                    .on_press(move || {
                        glides();
                        let current = proxy_settings(desk);
                        draft_url.set(current.url);
                        draft_no_proxy.set(current.no_proxy);
                        save_error.set(None);
                        editing_custom.set(false);
                    })
                    .nav_focus_in_trap(2, 40, false, move || {
                        glides();
                        let current = proxy_settings(desk);
                        draft_url.set(current.url);
                        draft_no_proxy.set(current.no_proxy);
                        save_error.set(None);
                        editing_custom.set(false);
                        true
                    })
            },
        );

        view().pb_2().child(
            view()
                .p_2p5()
                .gap_2p5()
                .rounded(|| corner(Corner::Medium))
                .bg(|| theme().muted)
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
                                .on_press(save_custom)
                                .nav_focus_in_trap_when(2, 41, false, can_save, move || {
                                    save_custom();
                                    true
                                }),
                        ),
                ),
        )
    });

    let proxy_pill = move || -> Option<(StatusPillTone, SharedString)> {
        let (live, _) = status();
        let label_str = match shown_mode() {
            ProxyMode::None => "Off",
            ProxyMode::System => {
                if live {
                    "Active"
                } else {
                    "Direct"
                }
            }
            ProxyMode::Custom => {
                if live {
                    "Active"
                } else {
                    "Set up"
                }
            }
        };
        Some((if live { StatusPillTone::Live } else { StatusPillTone::Muted }, SharedString::from(label_str)))
    };

    let edit_btn = when(can_edit, move || {
        row_button("Edit", false)
            .accessibility_label(|| Some("Edit proxy settings".into()))
            .on_press(move || {
                glides();
                open_editor();
            })
            .nav_focus_in_trap(2, 35, false, move || {
                glides();
                open_editor();
                true
            })
    });

    let header_row = card_status_header("Proxy mode", move || SharedString::from(status().1), proxy_pill, edit_btn);

    let mode_bar = dynamic(move || {
        let modes = vec![("system", None, "System"), ("none", None, "No proxy"), ("custom", None, "Custom")];
        let style = if crate::ui::compact() { SegmentedStyle::Fill } else { SegmentedStyle::Standard };
        let seg = segmented("Proxy", style, modes, move || shown_mode().as_str(), choose_mode);
        view().pb_2().child(seg)
    });

    group_of_with_footnote(
        "Outbound proxy",
        view().child(header_row).child(mode_bar).child(custom_editor),
        group_footnote(about),
    )
}

pub(super) fn rex_host_compact_status(
    rex: &RexHostStatus,
    tsnet_running: bool,
) -> (RexSettingsTone, String, Option<SharedString>) {
    if !rex.enabled {
        return (RexSettingsTone::Paused, "Paused".to_owned(), None);
    }
    if !tsnet_running && icebow_proto::rex_host_requires_tailscale(&rex.host) {
        return (RexSettingsTone::Paused, "Waiting for Tailscale".to_owned(), None);
    }
    match rex.state {
        RexHostState::Connected => {
            let sessions = match rex.session_count {
                0 => "0 sessions".to_owned(),
                1 => "1 session".to_owned(),
                n => format!("{n} sessions"),
            };
            (RexSettingsTone::Connected, sessions, None)
        }
        RexHostState::Connecting => (RexSettingsTone::Paused, "Connecting\u{2026}".to_owned(), None),
        RexHostState::Error => (
            RexSettingsTone::Error,
            "Error".to_owned(),
            Some(SharedString::from(rex.error.clone().unwrap_or_else(|| "Could not connect to Rex.".to_owned()))),
        ),
        RexHostState::Disconnected => (RexSettingsTone::Paused, "Disconnected".to_owned(), None),
    }
}

pub(super) fn rex_peer_suggestions(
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

pub(super) fn rex_mcp_config_snippet(client_label: &str) -> String {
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
    let menu_a11y = format!("More actions for Rex server {title}");
    let toggle_caption = if enabled { "Disconnect" } else { "Connect" };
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
                let mut items = vec![MenuButtonItem::new("toggle", toggle_caption)];
                if cli_for_items.is_some() {
                    items.push(MenuButtonItem::new("copy-cli", "Copy agent CLI command"));
                }
                if mcp_for_items.is_some() {
                    items.push(MenuButtonItem::new("copy-mcp", "Copy MCP server config"));
                }
                if can_remove {
                    items.push(MenuButtonItem::new("remove", "Remove server").destructive(true));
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
                .child(label(toggle_caption, Type::Step));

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
                    .child(label("Copy agent CLI command", Type::Step))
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
                    .child(label("Copy MCP server config", Type::Step))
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
                    .child(label("Remove server", Type::Step).font_weight(STRONG));
                view().child(view().my_0p5().child(rule())).child(remove_item)
            });

            view()
                .w(px(210.0))
                .p_1()
                .gap_0p5()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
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

fn rex_group(desk: Desk, own: Host) -> impl IntoElement {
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
            form_error.set(Some(
                "Enter a Rex Tailscale hostname (e.g. rex.your-tailnet.ts.net) or endpoint (e.g. ssh://user@host)."
                    .to_owned(),
            ));
            return;
        }
        if raw_host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            form_error.set(Some("Rex hostname must not contain spaces or control characters.".to_owned()));
            return;
        }
        let raw_port = draft_port.get_untracked();
        let port = if raw_port.trim().is_empty() {
            None
        } else {
            match raw_port.trim().parse::<u16>() {
                Ok(p) if p > 0 => Some(p),
                _ => {
                    form_error.set(Some("Port must be a number between 1 and 65535 (default 443).".to_owned()));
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
            return SharedString::from(format!("{computer} is offline \u{00b7} Reconnect to manage Rex servers."));
        }
        let ts_on = tsnet_running();
        let all_need_ts = !hosts.is_empty() && hosts.iter().all(|h| icebow_proto::rex_host_requires_tailscale(&h.host));
        if !ts_on && (hosts.is_empty() || all_need_ts) {
            if remote_host {
                let computer = own.computer_name();
                return SharedString::from(if hosts.is_empty() {
                    format!("Enable built-in Tailscale on {computer} or add an ssh:// Rex server.")
                } else {
                    format!("Waiting for built-in Tailscale on {computer}.")
                });
            }
            return SharedString::from(if hosts.is_empty() {
                "Sign in to built-in Tailscale above or add an ssh:// Rex server."
            } else {
                "Waiting for built-in Tailscale."
            });
        }
        if hosts.is_empty() {
            return SharedString::from("No Rex servers added yet.");
        }
        SharedString::from(if remote_host {
            "Two-way messaging through this computer\u{2019}s built-in Tailscale."
        } else {
            "Two-way messaging over built-in Tailscale."
        })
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
                row_button("Close", false)
                    .test_id("rex-add-server")
                    .disabled(move || remote_host && !own.connected())
                    .accessibility_label(|| Some("Close add Rex server form".into()))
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
                let plus = rex_settings_icon_button(|| Icon::Plus, || false, || SharedString::from("Add a Rex server"))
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
                    plus.child(hint_on(|| SharedString::from("Add a Rex server"), Placement::Top)).into_element()
                } else {
                    plus.into_element()
                }
            }
        });
        let open_rex_btn = when(
            move || !rex_hosts().is_empty(),
            move || {
                row_button("Open", false)
                    .test_id("rex-settings-open")
                    .disabled(move || remote_host && !own.connected())
                    .accessibility_label(|| Some("Open Rex pane inspector".into()))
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
        rex_settings_header("Rex servers", header_subtitle, header_pill, controls)
    };

    let add_editor = when(
        move || show_add.get(),
        move || {
            let make_input = move |val: Signal<String>, placeholder: String, field_label: &'static str| {
                let height = if crate::ui::fingers() { 44.0 } else { 36.0 };
                let text_px = if crate::ui::fingers() { 16.0 } else { 14.0 };
                input()
                    .value(move || val.get())
                    .on_change(move |text: &str| {
                        form_error.set(None);
                        val.set(text.to_owned());
                    })
                    .on_submit(move |_: &str| submit_add())
                    .placeholder(placeholder)
                    .placeholder_color(|| color(theme().muted_foreground))
                    .caret_color(|| color(theme().ring))
                    .auto_capitalize(AutoCapitalize::None)
                    .auto_correct(false)
                    .label(field_label)
                    .w_full()
                    .h(px(height))
                    .px_3()
                    .text_size(px(text_px))
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| if crate::ui::grouped() { theme().card } else { theme().background })
            };
            let host_input = make_input(
                draft_host,
                "rex.your-tailnet.ts.net or ssh://user@host".to_owned(),
                "Rex hostname or endpoint",
            );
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
                            label("Looking for devices on your tailnet\u{2026}", Type::Micro)
                                .text_color(|| theme().muted_foreground),
                        );
                    }
                    if suggestions.is_empty() {
                        return view().child(
                            label("No other tailnet devices found yet. Enter a hostname below.", Type::Micro)
                                .text_color(|| theme().muted_foreground),
                        );
                    }
                    let mut chips = view().flex_row().flex_wrap().items_center().gap_1p5();
                    for peer in suggestions.into_iter().take(12) {
                        let target_host =
                            peer.dns_name.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| peer.hostname.clone());
                        let peer_label = peer.hostname.clone();
                        let online = peer.online;
                        let chip_text = SharedString::from(if online {
                            peer.hostname.clone()
                        } else {
                            format!("{} (offline)", peer.hostname)
                        });
                        let a11y = format!("Connect Rex server {peer_label}");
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
                                    .accessibility_label(move || Some(a11y.clone().into()))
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
                            .child(label("On your tailnet (tap to connect)", Type::Micro).font_weight(STRONG))
                            .child(
                                row_button(
                                    move || {
                                        SharedString::from(if own.rex_peers_loading() {
                                            "Refreshing\u{2026}"
                                        } else {
                                            "Refresh"
                                        })
                                    },
                                    false,
                                )
                                .disabled(move || own.rex_peers_loading())
                                .accessibility_label(|| Some("Refresh Tailscale peers".into()))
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

            let connect_btn = button(Variant::Primary, Size::Sm, "Connect")
                .test_id("rex-connect-submit")
                .accessibility_label(|| Some("Add and connect Rex server".into()))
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
                .accessibility_label(|| Some("Toggle optional label and port fields".into()))
                .on_press(move || show_advanced.set(!show_advanced.get_untracked()))
                .nav_focus_in_trap(2, 57, false, move || {
                    show_advanced.set(!show_advanced.get_untracked());
                    true
                })
                .child(dynamic(move || {
                    icon(if show_advanced.get() { Icon::ChevronDown } else { Icon::ChevronRight }, 13.0)
                }))
                .child(label("Custom label & port (default 443)", Type::Micro).font_weight(FontWeight::MEDIUM));

            let advanced_fields = when(
                move || show_advanced.get(),
                move || {
                    let label_input = make_input(
                        draft_label,
                        "Display label (optional, e.g. Linux Box)".to_owned(),
                        "Rex display label",
                    );
                    let port_input = make_input(draft_port, format!("{DEFAULT_REX_PORT} (default)"), "Rex HTTPS port");
                    view()
                        .gap_2()
                        .pt_1()
                        .child(
                            view()
                                .gap_1()
                                .child(label("Label (optional)", Type::Micro).font_weight(STRONG))
                                .child(label_input),
                        )
                        .child(
                            view()
                                .gap_1()
                                .child(label("Port (optional)", Type::Micro).font_weight(STRONG))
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
                            .child(label("Or enter hostname or ssh:// endpoint", Type::Micro).font_weight(STRONG))
                            .child(host_row),
                    )
                    .child(advanced_toggle)
                    .child(advanced_fields)
                    .child(err_line),
            )
        },
    );

    let host_list = dynamic(move || {
        let hosts = rex_hosts();
        if hosts.is_empty() {
            return view();
        }
        let ts_on = tsnet_running();
        let mut col = view();
        let resolved_titles: std::collections::HashMap<String, String> = hosts
            .iter()
            .map(|h| {
                let (title, _, _) = crate::screens::panels::rex::rex_host_presentation(
                    own,
                    &h.host,
                    &h.label,
                    h.icon.as_deref(),
                    h.discovered_from.as_deref(),
                    h.is_local,
                );
                (h.label.to_ascii_lowercase(), title)
            })
            .collect();
        for (idx, host_item) in hosts.into_iter().enumerate() {
            let id_toggle = stored(host_item.id.clone());
            let id_notify = stored(host_item.id.clone());
            let id_remove = stored(host_item.id.clone());
            let enabled = host_item.enabled;
            let notify_blocked = host_item.notify_blocked;
            let (tone, status_tag, error_detail) = rex_host_compact_status(&host_item, ts_on);
            let base_endpoint = if host_item.port == DEFAULT_REX_PORT || host_item.host.contains("://") {
                host_item.host.clone()
            } else {
                format!("{}:{}", host_item.host, host_item.port)
            };
            let endpoint = match host_item.discovered_from.as_deref() {
                Some(parent) => {
                    let parent_display =
                        resolved_titles.get(&parent.to_ascii_lowercase()).map(String::as_str).unwrap_or(parent);
                    format!("{base_endpoint} \u{00b7} via {parent_display}")
                }
                None => base_endpoint,
            };
            let can_remove = host_item.discovered_from.is_none();
            let title = crate::screens::panels::rex::rex_host_presentation(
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
                let bell_spoken = SharedString::from(if notify_blocked {
                    format!("Phone alerts on for {title}")
                } else {
                    format!("Phone alerts off for {title}")
                });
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
                    let tip = SharedString::from(if notify_blocked { "Phone alerts on" } else { "Phone alerts muted" });
                    btn.child(hint_on(move || tip.clone(), Placement::Top)).into_element()
                } else {
                    btn.into_element()
                }
            });
            let actions = view().flex_row().items_center().gap_1p5().child(bell).child(menu);
            let divider = if idx == 0 { rule() } else { rule_inset() };
            col = col.child(divider).child(rex_settings_server_row(
                Icon::Terminal,
                title,
                status_tag,
                endpoint,
                tone,
                error_detail,
                actions,
            ));
        }
        col
    });

    let group_title = move || -> SharedString {
        if remote_host {
            SharedString::from(format!("Rex \u{00b7} {}", own.computer_name()))
        } else {
            SharedString::from("Rex")
        }
    };
    let footnote = when(
        move || rex_hosts().iter().any(|h| h.enabled),
        || {
            group_footnote(
                "Tap the bell on a connected server to notify your phone when a Rex pane needs approval, finishes, or \
                 errors.",
            )
        },
    );
    group_of_with_footnote(group_title, view().child(header_row).child(add_editor).child(host_list), footnote)
}

fn mobile_rex_section(desk: Desk) -> impl IntoElement {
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
                move || scope_pick("Computer", Icon::Computer, all, move || effective().key(), choose),
            );
            view().child(which).child(dynamic(move || {
                let host = effective();
                untracked(|| rex_group(desk, host).into_element())
            }))
        },
    )
}

pub(super) fn network(desk: Desk, own: Option<Host>, _open: super::Open) -> impl IntoElement {
    let owning = signal(false);
    let client_ts = own.is_none().then(|| client_tailscale_group(desk));
    let rex_section = match own {
        Some(own) => {
            when(move || rex_section_visible(own.settings().as_ref(), owning.get()), move || rex_group(desk, own))
                .into_element()
        }
        None => mobile_rex_section(desk).into_element(),
    };
    view()
        .child(own.map(|own| reachability_group(own, owning)))
        .child(client_ts)
        .child(rex_section)
        .child(previews_group(desk, own))
        .child(proxy_group(desk))
}
