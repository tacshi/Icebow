//! Settings → Network: reachability (public relays, Tailscale, local network, own relay),
//! incoming and outgoing localhost previews, and outbound proxy (with collapsible custom editor).

mod rex;

use std::time::Duration;

use icebow_proto::{
    EmbeddedTailscaleState, EmbeddedTailscaleStatus, HostSettings, ProxyMode, ProxySettings, TailscaleLoginRequest,
    TailscaleStatus,
};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use self::rex::{mobile_rex_section, rex_group};
#[cfg(test)]
pub(super) use self::rex::{rex_host_compact_status, rex_peer_suggestions};
use crate::{
    desk::Desk,
    host::Host,
    screens::settings::own_relay::own_relay_panel,
    ui::{
        Corner, Icon, NavFocusable, STRONG, SegmentedStyle, Size, StatusPillTone, Type, Variant, Way, button,
        card_status_header, corner, glides, group_footnote, group_of, group_of_with_footnote, hint_on,
        is_safe_http_url, label, note, row_button, row_icon_button, rule, segmented, setting, spaced, toggle, ways,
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
                "No public relays. Devices on your tailnet connect directly, without the Tailscale app.",
                format_tailscale_endpoints(&["Built-in", "Connected"], &emb.ips, emb.dns_name.as_deref()),
            ),
            EmbeddedTailscaleState::NeedsLogin => (
                "No public relays. Finish signing in to Tailscale in your browser.",
                "Built-in \u{00b7} Sign in required".to_owned(),
            ),
            EmbeddedTailscaleState::NeedsMachineAuth => (
                "No public relays. Approve this computer in the Tailscale admin console.",
                "Built-in \u{00b7} Approval needed".to_owned(),
            ),
            EmbeddedTailscaleState::Starting => (
                "No public relays. Devices on your tailnet connect directly.",
                "Built-in \u{00b7} Starting\u{2026}".to_owned(),
            ),
            EmbeddedTailscaleState::Error => {
                ("No public relays. Devices on your tailnet connect directly.", "Built-in \u{00b7} Error".to_owned())
            }
            EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => {
                ("No public relays. Devices on your tailnet connect directly.", "Built-in \u{00b7} Stopped".to_owned())
            }
        }
    } else if tailscale.running {
        (
            "No public relays. Devices on your tailnet connect directly.",
            format_tailscale_endpoints(&["Connected"], &tailscale.ips, tailscale.dns_name.as_deref()),
        )
    } else if tailscale.installed {
        ("No public relays. Start Tailscale, or sign in below.", "Stopped".to_owned())
    } else if emb.is_some_and(|e| e.available) {
        ("No public relays. Sign in to Tailscale below.", String::new())
    } else {
        ("No public relays. Needs Tailscale on this computer and your other devices.", String::new())
    };
    vec![
        way(
            "public",
            "Through public relays",
            "Works from any network, and connects directly when it can. Relays, run by the makers of iroh, carry only \
             encrypted traffic.",
            String::new(),
        ),
        way("tailscale", "Through Tailscale", ts_about, ts_says),
        way("off", "Only on the same network", "Devices can\u{2019}t connect away from this network.", String::new()),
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
            None => (false, "No system proxy is set.".to_owned()),
        },
        ProxyMode::None => (false, "Direct connection.".to_owned()),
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
    let pending_seq = stored(0_u64);
    let copied_link = signal(false);
    let want_auto_open = stored(false);
    let last_opened_url = stored(Option::<String>::None);
    let last_observed_state = stored((false, EmbeddedTailscaleState::Off, Option::<String>::None));

    let arm_pending = move |action: PendingTsAction| {
        let seq = pending_seq.with(|n| {
            *n = n.wrapping_add(1);
            *n
        });
        pending_action.set(Some(action));
        drop(spawn(async move {
            timer(Duration::from_secs(12)).await;
            if pending_seq.try_with(|cur| *cur == seq).unwrap_or(false) {
                let _ = pending_action.try_set(None);
            }
        }));
    };

    // Automatically close Advanced when connecting/connected, clear pending busy state on state
    // transitions, and open the browser ONLY in response to an explicit sign-in action.
    effect(move || {
        let emb = status();
        let prev = last_observed_state.with(|p| p.clone());
        let curr = (emb.enabled, emb.state, emb.error.clone());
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
        arm_pending(PendingTsAction::Connecting);
        if let Err(err) = on_login(req) {
            pending_action.set(None);
            want_auto_open.replace(false);
            validation_error.set(Some(err));
        }
    };

    let do_toggle = move |on: bool| {
        validation_error.set(None);
        want_auto_open.replace(false);
        arm_pending(if on { PendingTsAction::Connecting } else { PendingTsAction::Stopping });
        on_toggle(on);
    };

    let do_logout = move || {
        validation_error.set(None);
        want_auto_open.replace(false);
        reset_drafts();
        show_advanced.set(false);
        arm_pending(PendingTsAction::SigningOut);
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
                    let height = if crate::ui::fingers() { crate::ui::touch_target() } else { 36.0 };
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
        SharedString::from(status_pair().1)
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
    settings.is_some_and(|s| {
        !owning
            && (reach_way_chosen(&s.relays, owning) == "tailscale"
                || !s.rex_hosts.is_empty()
                || s.tailscale.embedded.as_ref().is_some_and(|e| e.enabled))
    })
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
            BUILT_IN_TAILSCALE,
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

/// What signing in to Tailscale inside Icebow spares the person.
const BUILT_IN_TAILSCALE: &str = "Works without the Tailscale app and alongside other VPNs.";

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
    group_of(
        heading,
        embedded_tailscale_panel(
            BUILT_IN_TAILSCALE,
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
            "Dev servers running here, like localhost:3000. Ports 1024 and up.",
            toggle("Allow localhost previews", allow_tunnels, move |on| {
                own.set("allow_tunnels", if on { "true" } else { "false" })
            }),
            false,
        )
    });
    let outgoing = has_outgoing.then(|| {
        setting(
            "Preview remote servers locally",
            "Opens their localhost links in this computer\u{2019}s browser.",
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
