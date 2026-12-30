//! Settings → Network: reachability (public relays, Tailscale, local network, own relay),
//! incoming and outgoing localhost previews, and outbound proxy (with collapsible custom editor).

mod own_relay;
mod rex;

use std::time::Duration;

use icebow_ground::IN_BROWSER;
use icebow_proto::{
    EmbeddedTailscaleState, EmbeddedTailscaleStatus, HostSettings, ProxyMode, ProxySettings, TailscaleLoginRequest,
    TailscaleStatus,
};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

pub(super) use self::own_relay::own_relay_panel;
#[cfg(test)]
pub(super) use self::own_relay::{normalize_relay_domain, relay_setup_command};
use self::rex::unified_rex_section;
#[cfg(test)]
pub(super) use self::rex::{rex_host_compact_status, rex_peer_suggestions};
use crate::{
    desk::Desk,
    host::Host,
    i18n::{Tr, tr, tr_args_string, tr_string},
    ui::{
        Icon, NavFocusable, RowIconTone, STRONG, SegmentedStyle, Size, StatusPillTone, Type, Variant, Way, button,
        card_status_header, glides, group_footnote, group_of, group_of_with_footnote, hint_on, is_safe_http_url, label,
        note, on_a_computer, row_button, row_copy_button, row_ghost_icon_button, row_icon_button, rule, segmented,
        setting, spaced, toggle, ways,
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
    let way = |key: &str, name: String, about: String, says: String| Way {
        key: key.to_owned().into(),
        glyph: None,
        name: name.into(),
        about: about.into(),
        says: says.into(),
        open: true,
        act: SharedString::default(),
    };
    let own = if owning {
        tr_string("settings.network.reach.own_editing")
    } else {
        tr_string("settings.network.reach.own_about")
    };
    let emb = tailscale.embedded.as_ref();
    let built_in_tag = tr_string("settings.network.ts.built_in_tag");
    let connected_tag = tr_string("common.connected");
    let (ts_about, ts_says) = if let Some(emb) = emb.filter(|e| e.enabled) {
        match emb.state {
            EmbeddedTailscaleState::Running => (
                tr_string("settings.network.reach.ts_embedded_running"),
                format_tailscale_endpoints(&[&built_in_tag, &connected_tag], &emb.ips, emb.dns_name.as_deref()),
            ),
            EmbeddedTailscaleState::NeedsLogin => (
                tr_string("settings.network.reach.ts_embedded_login"),
                tr_string("settings.network.reach.ts_says_login"),
            ),
            EmbeddedTailscaleState::NeedsMachineAuth => (
                tr_string("settings.network.reach.ts_embedded_approval"),
                tr_string("settings.network.reach.ts_says_approval"),
            ),
            EmbeddedTailscaleState::Starting => {
                (tr_string("settings.network.reach.ts_direct"), tr_string("settings.network.reach.ts_says_starting"))
            }
            EmbeddedTailscaleState::Error => {
                (tr_string("settings.network.reach.ts_direct"), tr_string("settings.network.reach.ts_says_error"))
            }
            EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => {
                (tr_string("settings.network.reach.ts_direct"), tr_string("settings.network.reach.ts_says_stopped"))
            }
        }
    } else if tailscale.running {
        (
            tr_string("settings.network.reach.ts_direct"),
            format_tailscale_endpoints(&[&connected_tag], &tailscale.ips, tailscale.dns_name.as_deref()),
        )
    } else if tailscale.installed {
        (tr_string("settings.network.reach.ts_start_below"), tr_string("common.stopped"))
    } else if emb.is_some_and(|e| e.available) {
        (tr_string("settings.network.reach.ts_sign_in_below"), String::new())
    } else {
        (tr_string("settings.network.reach.ts_needs_install"), String::new())
    };
    vec![
        way(
            "public",
            tr_string("settings.network.reach.public"),
            tr_string("settings.network.reach.public_about"),
            String::new(),
        ),
        way("tailscale", tr_string("settings.network.reach.tailscale"), ts_about, ts_says),
        way(
            "off",
            tr_string("settings.network.reach.local_only"),
            tr_string("settings.network.reach.local_only_about"),
            String::new(),
        ),
        way("own", tr_string("settings.network.reach.own"), own, String::new()),
    ]
}

pub(super) fn tailscale_says(chosen: &str, tailscale: &TailscaleStatus) -> Option<String> {
    if chosen == "tailscale" {
        if let Some(emb) = tailscale.embedded.as_ref().filter(|e| e.enabled) {
            return match emb.state {
                EmbeddedTailscaleState::Running => {
                    let at = emb.ips.first().map(String::as_str).unwrap_or("tailnet");
                    let named = emb.dns_name.as_deref().map(|dns| format!(" ({dns})")).unwrap_or_default();
                    let endpoint = format!("{at}{named}");
                    Some(tr_args_string("settings.network.ts.note_embedded_running", &[("endpoint", &endpoint)]))
                }
                EmbeddedTailscaleState::NeedsLogin => Some(tr_string("settings.network.ts.note_embedded_login")),
                EmbeddedTailscaleState::NeedsMachineAuth => {
                    Some(tr_string("settings.network.ts.note_embedded_approval"))
                }
                EmbeddedTailscaleState::Starting => Some(tr_string("settings.network.ts.starting")),
                EmbeddedTailscaleState::Error => {
                    let detail =
                        emb.error.clone().unwrap_or_else(|| tr_string("settings.network.ts.error_could_not_start"));
                    Some(tr_args_string("settings.network.ts.note_embedded_error", &[("detail", &detail)]))
                }
                EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => None,
            };
        }
        if tailscale.running {
            let at = tailscale.ips.first()?;
            let named = tailscale.dns_name.as_deref().map(|dns| format!(" ({dns})")).unwrap_or_default();
            let endpoint = format!("{at}{named}");
            return Some(tr_args_string("settings.network.ts.note_system_running", &[("endpoint", &endpoint)]));
        }
        if tailscale.installed {
            return Some(tr_string("settings.network.ts.note_system_stopped"));
        }
        if tailscale.embedded.as_ref().is_some_and(|e| e.available) {
            return None;
        }
        return Some(tr_string("settings.network.ts.note_not_found"));
    }
    None
}

pub(super) fn embedded_tailscale_status_line(emb: &EmbeddedTailscaleStatus, system_running: bool) -> (bool, String) {
    if !emb.available {
        return (false, tr_string("settings.network.ts.not_included"));
    }
    if !emb.enabled {
        return if system_running {
            (false, tr_string("settings.network.ts.using_system"))
        } else {
            (false, tr_string("settings.network.ts.not_signed_in"))
        };
    }
    match emb.state {
        EmbeddedTailscaleState::Running => {
            let connected = tr_string("common.connected");
            (true, format_tailscale_endpoints(&[&connected], &emb.ips, emb.dns_name.as_deref()))
        }
        EmbeddedTailscaleState::Starting => (false, tr_string("settings.network.ts.starting")),
        EmbeddedTailscaleState::NeedsLogin => {
            if emb.auth_url.is_some() {
                (false, tr_string("settings.network.ts.waiting_browser"))
            } else {
                (false, tr_string("settings.network.ts.preparing_link"))
            }
        }
        EmbeddedTailscaleState::NeedsMachineAuth => (false, tr_string("settings.network.ts.waiting_approval")),
        EmbeddedTailscaleState::Error => {
            (false, emb.error.clone().unwrap_or_else(|| tr_string("settings.network.ts.failed_to_start")))
        }
        EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => {
            (false, tr_string("settings.network.ts.stopped_dot"))
        }
    }
}

pub(super) fn proxy_about(mode: ProxyMode, has_local_host: bool) -> String {
    match mode {
        ProxyMode::System => tr_string("settings.network.proxy.about_system"),
        ProxyMode::None => tr_string("settings.network.proxy.about_none"),
        ProxyMode::Custom if has_local_host => tr_string("settings.network.proxy.about_custom_host"),
        ProxyMode::Custom => tr_string("settings.network.proxy.about_custom_client"),
    }
}

pub(super) fn proxy_status(
    mode: ProxyMode,
    saved: &ProxySettings,
    system_proxy: &icebow_link::SystemProxy,
) -> (bool, String) {
    match mode {
        ProxyMode::System => match system_proxy.primary_display() {
            Some(display) => (true, tr_args_string("settings.network.proxy.using_system", &[("display", &display)])),
            None => (false, tr_string("settings.network.proxy.no_system")),
        },
        ProxyMode::None => (false, String::new()),
        ProxyMode::Custom => {
            if saved.mode == ProxyMode::Custom && !saved.url.trim().is_empty() {
                let redacted = ProxySettings::redact_url(&saved.url);
                let base = tr_args_string("settings.network.proxy.routing_through", &[("url", &redacted)]);
                if saved.no_proxy.trim().is_empty() {
                    (true, base)
                } else {
                    let bypass = saved.no_proxy.trim();
                    (
                        true,
                        tr_args_string(
                            "settings.network.proxy.routing_bypass",
                            &[("base", &base), ("bypass", &bypass)],
                        ),
                    )
                }
            } else {
                (false, tr_string("settings.network.proxy.enter_url"))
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
                PendingTsAction::Connecting => tr_string("settings.network.ts.starting"),
                PendingTsAction::Stopping => tr_string("settings.network.ts.stopping"),
                PendingTsAction::SigningOut => tr_string("settings.network.ts.signing_out"),
            };
            return (false, text);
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
                let primary_label = if sys_on { Tr("settings.network.ts.use_built_in") } else { Tr("common.sign_in") };
                let primary = if sys_on {
                    row_button(primary_label, false)
                        .disabled(is_busy)
                        .accessibility_label(|| Some(tr("settings.network.ts.use_built_in_a11y")))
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
                        .accessibility_label(|| Some(tr("settings.network.ts.sign_in_a11y")))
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
                    || tr("settings.network.ts.advanced_a11y"),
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
                                if show_advanced.get() {
                                    tr("settings.network.ts.hide_options")
                                } else {
                                    tr("settings.network.ts.advanced_options")
                                }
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
                    row_button(Tr("common.cancel"), false)
                        .disabled(is_busy)
                        .accessibility_label(|| Some(tr("settings.network.ts.cancel_sign_in_a11y")))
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
                    let sign_out = row_button(Tr("common.sign_out"), true)
                        .disabled(is_busy)
                        .accessibility_label(|| Some(tr("settings.network.ts.sign_out_a11y")))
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
                            || tr("settings.network.ts.advanced_a11y"),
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
                            btn.child(hint_on(|| tr("settings.network.ts.advanced_options"), Placement::Top))
                                .into_element()
                        } else {
                            btn.into_element()
                        }
                    });
                    let retry = row_button(Tr("common.retry"), false)
                        .disabled(is_busy)
                        .accessibility_label(|| Some(tr("settings.network.ts.retry_a11y")))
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
                let copy_btn = row_copy_button(
                    copied_link,
                    || tr("settings.network.ts.copy_link"),
                    || tr("settings.network.ts.copy_link_a11y"),
                )
                .disabled(is_busy)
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
                let open_btn = button(Variant::Primary, Size::Sm, Tr("settings.network.ts.open_sign_in"))
                    .disabled(is_busy)
                    .accessibility_label(|| Some(tr("settings.network.ts.open_sign_in_a11y")))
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
                let use_sys = row_button(Tr("settings.network.ts.use_system_app"), false)
                    .disabled(is_busy)
                    .accessibility_label(|| Some(tr("settings.network.ts.use_system_app_a11y")))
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
                let sign_out = row_button(Tr("common.sign_out"), true)
                    .disabled(is_busy)
                    .accessibility_label(|| Some(tr("settings.network.ts.sign_out_a11y")))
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
                        .placeholder(Tr(placeholder))
                        .placeholder_color(|| color(theme().muted_foreground))
                        .caret_color(|| color(theme().ring))
                        .auto_capitalize(AutoCapitalize::None)
                        .auto_correct(false)
                        .label(move || tr(field_label))
                        .w_full()
                        .h(px(height))
                        .px_3()
                        .text_size(px(text_px))
                        .rounded(crate::ui::paint::CORNER_MD)
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .bg(|| if crate::ui::grouped() { theme().card } else { theme().background });
                    if secret {
                        field = field.masked(true);
                    }
                    field
                };

            let auth_input = make_input(
                draft_auth_key,
                "settings.network.ts.auth_key_placeholder",
                "settings.network.ts.auth_key_label",
                true,
            );
            let url_input = make_input(
                draft_control_url,
                "settings.network.ts.control_url_placeholder",
                "settings.network.ts.control_url_label",
                false,
            );
            let host_input = make_input(
                draft_hostname,
                "settings.network.ts.hostname_placeholder",
                "settings.network.ts.hostname_label",
                false,
            );

            view().child(rule()).child(
                view()
                    .py_3()
                    .gap_2p5()
                    .child(
                        view()
                            .gap_1()
                            .child(label(Tr("settings.network.ts.auth_key_heading"), Type::Micro).font_weight(STRONG))
                            .child(auth_input),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(
                                label(Tr("settings.network.ts.control_url_heading"), Type::Micro).font_weight(STRONG),
                            )
                            .child(url_input),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(label(Tr("settings.network.ts.hostname_heading"), Type::Micro).font_weight(STRONG))
                            .child(host_input),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                row_button(Tr("common.cancel"), false)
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
                                button(Variant::Primary, Size::Sm, Tr("common.connect"))
                                    .disabled(is_busy)
                                    .accessibility_label(|| Some(tr("settings.network.ts.connect_options_a11y")))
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
                        .then(|| emb.error.unwrap_or_else(|| tr_string("settings.network.ts.failed_to_start")))
                })
            };
            view().pb_2().child(
                label(move || SharedString::from(msg().unwrap_or_default()), Type::Meta)
                    .text_pretty()
                    .text_color(crate::ui::paint::DESTRUCTIVE),
            )
        },
    );

    let ts_pill = move || -> Option<(StatusPillTone, SharedString)> {
        if let Some(action) = pending_action.get() {
            let short = match action {
                PendingTsAction::Connecting => tr("common.connecting"),
                PendingTsAction::Stopping => tr("settings.network.ts.pill_stopping"),
                PendingTsAction::SigningOut => tr("settings.network.ts.signing_out"),
            };
            return Some((StatusPillTone::Muted, short));
        }
        let emb = status();
        if !emb.available {
            return None;
        }
        if !emb.enabled || matches!(emb.state, EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped) {
            return Some((StatusPillTone::Muted, tr("common.off")));
        }
        match emb.state {
            EmbeddedTailscaleState::Running => Some((StatusPillTone::Live, tr("common.connected"))),
            EmbeddedTailscaleState::Starting => Some((StatusPillTone::Muted, tr("common.starting"))),
            EmbeddedTailscaleState::NeedsLogin => Some((StatusPillTone::Muted, tr("common.sign_in"))),
            EmbeddedTailscaleState::NeedsMachineAuth => {
                Some((StatusPillTone::Error, tr("settings.network.ts.needs_approval")))
            }
            EmbeddedTailscaleState::Error => Some((StatusPillTone::Error, tr("common.error"))),
            EmbeddedTailscaleState::Off | EmbeddedTailscaleState::Stopped => {
                Some((StatusPillTone::Muted, tr("common.off")))
            }
        }
    };

    let ts_subtitle = move || -> SharedString {
        let emb = status();
        if emb.available && emb.enabled && emb.state == EmbeddedTailscaleState::Running {
            return SharedString::from(status_pair().1);
        }
        if is_error() {
            return tr(about);
        }
        SharedString::from(status_pair().1)
    };

    let header_row = card_status_header(Tr("settings.network.ts.title"), ts_subtitle, ts_pill, make_header_controls());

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
        Tr("settings.network.reachability"),
        spaced(
            view()
                .gap_2()
                .child(ways(
                    "settings.network.reach.group_a11y",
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
const BUILT_IN_TAILSCALE: &str = "settings.network.ts.about";

fn client_tailscale_group(desk: Desk) -> impl IntoElement {
    let system_running = signal(false);
    if is_desktop() {
        drop(spawn(async move {
            if let Some(st) = icebow_ground::off_thread(|| icebow_link::detect_tailscale(&[])).await {
                system_running.set(st.running);
            }
        }));
    }
    let heading =
        if is_desktop() { Tr("settings.network.computer_tailscale") } else { Tr("settings.network.device_tailscale") };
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
    let has_outgoing = on_a_computer();
    if !has_incoming && !has_outgoing {
        return None;
    }
    let prefs = desk.prefs();
    let incoming = own.map(|own| {
        let allow_tunnels = move || own.settings().is_some_and(|settings| settings.allow_tunnels);
        setting(
            Tr("settings.network.allow_previews.title"),
            Tr("settings.network.allow_previews.about"),
            toggle(Tr("settings.network.allow_previews.title"), allow_tunnels, move |on| {
                own.set("allow_tunnels", if on { "true" } else { "false" })
            }),
            false,
        )
    });
    let outgoing = has_outgoing.then(|| {
        setting(
            Tr("settings.network.preview_remote.title"),
            Tr("settings.network.preview_remote.about"),
            toggle(
                Tr("settings.network.preview_remote.title"),
                move || prefs.preview_tunnels(),
                move |on| prefs.set_preview_tunnels(on),
            ),
            false,
        )
    });
    Some(group_of(
        Tr("settings.network.localhost_previews"),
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
    let modes = vec![
        ("system", None, Tr("settings.network.proxy.mode_system")),
        ("none", None, Tr("settings.network.proxy.mode_none")),
        ("custom", None, Tr("settings.network.proxy.mode_custom")),
    ];
    let style = if compact { SegmentedStyle::Fill } else { SegmentedStyle::Standard };
    let mode_control =
        segmented("settings.network.proxy.a11y", style, modes, move || shown_mode().as_str(), choose_mode);
    if compact {
        let edit_row = when(can_edit, move || {
            view().self_start().child(
                row_ghost_icon_button(
                    || Icon::Edit,
                    RowIconTone::Neutral,
                    || false,
                    || tr("common.edit"),
                    || tr("settings.network.proxy.edit_a11y"),
                )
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
            row_ghost_icon_button(
                || Icon::Edit,
                RowIconTone::Neutral,
                || false,
                || tr("common.edit"),
                || tr("settings.network.proxy.edit_a11y"),
            )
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
            .placeholder(Tr("settings.network.proxy.url_placeholder"))
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .auto_capitalize(AutoCapitalize::None)
            .auto_correct(false)
            .label(Tr("settings.network.proxy.url_label"))
            .w_full()
            .h(px(if crate::ui::fingers() { 40.0 } else { 34.0 }))
            .px_3()
            .text_size(px(if crate::ui::fingers() { 15.0 } else { 13.0 }))
            .rounded(crate::ui::paint::CORNER_MD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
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
            .label(Tr("settings.network.proxy.bypass_label"))
            .w_full()
            .h(px(if crate::ui::fingers() { 40.0 } else { 34.0 }))
            .px_3()
            .text_size(px(if crate::ui::fingers() { 15.0 } else { 13.0 }))
            .rounded(crate::ui::paint::CORNER_MD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(input_bg);

        let error_line = dynamic(move || {
            let err = save_error.get().or_else(|| validation().err());
            err.map(|msg| label(SharedString::from(msg), Type::Micro).text_color(crate::ui::paint::DESTRUCTIVE))
        });

        let socks_note = when(is_socks, || note(Tr("settings.network.proxy.socks_note")));

        let cancel_btn = when(
            move || editing_custom.get(),
            move || {
                row_button(Tr("common.cancel"), false)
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
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(crate::ui::paint::MUTED)
                .child(
                    view()
                        .gap_1()
                        .child(label(Tr("settings.network.proxy.url_label"), Type::Micro).font_weight(STRONG))
                        .child(url_input),
                )
                .child(
                    view()
                        .gap_1()
                        .child(label(Tr("settings.network.proxy.bypass_heading"), Type::Micro).font_weight(STRONG))
                        .child(bypass_input)
                        .child(
                            label(Tr("settings.network.proxy.bypass_note"), Type::Micro)
                                .text_color(crate::ui::paint::MUTED_FG),
                        ),
                )
                .child(socks_note)
                .child(error_line)
                .child(
                    view().flex_row().items_center().justify_end().gap_2().child(cancel_btn).child(
                        button(Variant::Primary, Size::Sm, Tr("common.save"))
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
            ProxyMode::None => return None,
            ProxyMode::System => {
                if live {
                    tr("settings.network.proxy.pill_active")
                } else {
                    tr("settings.network.proxy.pill_direct")
                }
            }
            ProxyMode::Custom => {
                if live {
                    tr("settings.network.proxy.pill_active")
                } else {
                    tr("settings.network.proxy.pill_setup")
                }
            }
        };
        Some((if live { StatusPillTone::Live } else { StatusPillTone::Muted }, label_str))
    };

    let edit_btn = when(can_edit, move || {
        row_ghost_icon_button(
            || Icon::Edit,
            RowIconTone::Neutral,
            || false,
            || tr("common.edit"),
            || tr("settings.network.proxy.edit_a11y"),
        )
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

    let header_row = card_status_header(
        Tr("settings.network.proxy.mode_title"),
        move || SharedString::from(status().1),
        proxy_pill,
        edit_btn,
    );

    let mode_bar = dynamic(move || {
        let modes = vec![
            ("system", None, Tr("settings.network.proxy.mode_system")),
            ("none", None, Tr("settings.network.proxy.mode_none")),
            ("custom", None, Tr("settings.network.proxy.mode_custom")),
        ];
        let style = if crate::ui::compact() { SegmentedStyle::Fill } else { SegmentedStyle::Standard };
        let seg = segmented("settings.network.proxy.a11y", style, modes, move || shown_mode().as_str(), choose_mode);
        view().pb_2().child(seg)
    });

    group_of_with_footnote(
        Tr("settings.network.proxy.title"),
        view().child(header_row).child(mode_bar).child(custom_editor),
        group_footnote(about),
    )
}

/// Whether there is anything to set here: a browser reaches its host by its own ways, which leaves
/// the Rex servers of the host.
pub(super) fn has_any(desk: Desk) -> bool {
    !IN_BROWSER || rex::shown_elsewhere(desk)
}

pub(super) fn network(desk: Desk, own: Option<Host>, _open: super::Open) -> impl IntoElement {
    let owning = signal(false);
    let client_ts = (own.is_none() && !IN_BROWSER).then(|| client_tailscale_group(desk));
    let rex_section = unified_rex_section(desk, own, owning);
    view()
        .child(own.map(|own| reachability_group(own, owning)))
        .child(client_ts)
        .child(rex_section)
        .child(previews_group(desk, own))
        .child((!IN_BROWSER).then(|| proxy_group(desk)))
}
