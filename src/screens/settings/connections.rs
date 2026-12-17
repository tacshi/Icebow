//! Settings → Connections: host-owned Code Forge connections (GitLab, Codeberg, Gitea/Forgejo,
//! Bitbucket PATs stored in OS Keychain) and shared Host OAuth 2.0 accounts (Google Calendar,
//! Linear, Slack, etc.) with truthful scope capability warnings.

use std::time::Duration;

use icebow_proto::{
    Call, ConnectionAccountSummary, ConnectionStatus, ForgeConnectionSummary, ForgeKind, OAuthAppSummary,
    StartedConnectionAuth,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::workspace::{Open, per_computer};
use crate::{
    desk::Desk,
    host::{Host, off_thread},
    ui::{
        Corner, Ink, NavFocusable, STRONG, SegmentedStyle, Size, Type, Variant, button, corner, group_of, ink, label,
        mono, note, row_button, rule, segmented, settings_input, spaced,
    },
};

const FORGE_GITLAB: &str = "gitlab";
const FORGE_CODEBERG: &str = "codeberg";
const FORGE_GITEA: &str = "gitea";
const FORGE_BITBUCKET: &str = "bitbucket";

const OAUTH_GOOGLE: &str = "google";
const OAUTH_CUSTOM: &str = "custom";

/// Default host name pre-filled when selecting a forge provider.
pub(super) fn default_host_for_forge(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "github.com",
        ForgeKind::GitLab => "gitlab.com",
        ForgeKind::Codeberg => "codeberg.org",
        ForgeKind::Bitbucket => "bitbucket.org",
        ForgeKind::Gitea | ForgeKind::Unknown => "",
    }
}

pub(super) fn forge_kind_from_tab(tab: &str) -> ForgeKind {
    match tab {
        FORGE_CODEBERG => ForgeKind::Codeberg,
        FORGE_GITEA => ForgeKind::Gitea,
        FORGE_BITBUCKET => ForgeKind::Bitbucket,
        _ => ForgeKind::GitLab,
    }
}

pub(super) fn forge_label(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => "GitHub",
        ForgeKind::GitLab => "GitLab",
        ForgeKind::Codeberg => "Codeberg",
        ForgeKind::Gitea => "Gitea / Forgejo",
        ForgeKind::Bitbucket => "Bitbucket",
        ForgeKind::Unknown => "Forge",
    }
}

pub(super) fn token_placeholder_for_forge(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitLab => "Personal Access Token (glpat-...)",
        ForgeKind::Codeberg | ForgeKind::Gitea => "Personal Access Token",
        ForgeKind::Bitbucket => "Access token or username:app_password",
        ForgeKind::GitHub | ForgeKind::Unknown => "Personal Access Token",
    }
}

pub(super) fn default_scopes_for_provider(provider: &str) -> &'static str {
    if provider.eq_ignore_ascii_case("google") { "https://www.googleapis.com/auth/calendar.readonly" } else { "" }
}

pub(super) fn connection_status_label(status: ConnectionStatus) -> &'static str {
    match status {
        ConnectionStatus::Connected => "Connected",
        ConnectionStatus::Expiring => "Refreshing soon",
        ConnectionStatus::NeedsReauth => "Reconnect needed",
        ConnectionStatus::Error => "Error",
        ConnectionStatus::Unknown => "Unknown",
    }
}

/// Parses either a full callback URL (`icebow://oauth/callback?code=...&state=...`) or a raw
/// authorization code pasted by the user into `(code, optional_state)`.
pub(super) fn parse_oauth_callback_input(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((_, query)) = trimmed.split_once('?') {
        let query = query.split('#').next().unwrap_or(query);
        let mut code = None;
        let mut state = None;
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            if let Some((k, v)) = pair.split_once('=') {
                let decoded = percent_decode(v);
                match k {
                    "code" if !decoded.is_empty() => code = Some(decoded),
                    "state" if !decoded.is_empty() => state = Some(decoded),
                    _ => {}
                }
            }
        }
        return code.map(|c| (c, state));
    }
    Some((trimmed.to_owned(), None))
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn status_badge(text: impl IntoReactive<SharedString>, tone_ink: Option<Ink>) -> impl IntoElement {
    view()
        .flex_shrink_0()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(move || match tone_ink {
            Some(Ink::Live) => ink(Ink::LiveWash),
            Some(Ink::Attention) => ink(Ink::AttentionWash),
            _ => theme().muted.into(),
        })
        .child(label(text, Type::Micro).font_weight(STRONG).text_color(move || match tone_ink {
            Some(which) => ink(which),
            None => theme().muted_foreground.into(),
        }))
}

pub(super) fn page(desk: Desk, open: Open) -> impl IntoElement {
    per_computer(desk, open, |host, _| connections_on(host).into_element())
}

fn connections_on(host: Host) -> impl IntoElement {
    view().gap_2().child(forge_connections_section(host)).child(oauth_connections_section(host))
}

fn forge_connections_section(host: Host) -> impl IntoElement {
    let forge_tab = signal(FORGE_GITLAB);
    let host_draft = signal(default_host_for_forge(ForgeKind::GitLab).to_owned());
    let token_draft = signal(String::new());
    let editing_key: Signal<Option<String>> = signal(None);
    let edit_token = signal(String::new());

    let forges = move || host.settings().map(|s| s.forge_connections).unwrap_or_default();
    let has_forges = move || !forges().is_empty();

    let render_forge = move |item: ReadSignal<ForgeConnectionSummary>, _| {
        let initial = item.get_untracked();
        let kind = initial.kind;
        let host_name = initial.host.clone();
        let key_str = format!("{:?}:{}", kind, host_name);

        let key_open = key_str.clone();
        let key_toggle = key_str.clone();
        let key_nav_toggle = key_str.clone();
        let key_editor = key_str.clone();
        let host_save = host_name.clone();
        let host_save_nav = host_name.clone();
        let host_remove = host_name.clone();
        let host_remove_nav = host_name.clone();

        let token_status_text = move || {
            if item.with(|f| f.configured) { SharedString::from("Token saved") } else { SharedString::from("No token") }
        };
        let token_tone = move || if item.with(|f| f.configured) { Some(Ink::Live) } else { None };

        let save_updated_token = move |h: &str| {
            let raw = edit_token.get_untracked().trim().to_owned();
            if raw.is_empty() {
                return;
            }
            edit_token.set(String::new());
            editing_key.set(None);
            host.command(Call::SetForgeConnection { kind, host: h.to_owned(), token: Some(raw) });
            dismiss_keyboard();
        };

        let header = view()
            .py_2p5()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w(px(160.0))
                    .child(status_badge(forge_label(kind), None))
                    .child(mono(host_name.clone(), Type::Step).font_weight(STRONG))
                    .child(dynamic(move || status_badge(token_status_text(), token_tone()).into_element())),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .flex_shrink_0()
                    .child(
                        button(Variant::Soft, Size::Xs, move || {
                            if editing_key.with(|k| k.as_deref() == Some(key_open.as_str())) {
                                SharedString::from("Cancel")
                            } else {
                                SharedString::from("Update token")
                            }
                        })
                        .on_press(move || {
                            if editing_key.with_untracked(|k| k.as_deref() == Some(key_toggle.as_str())) {
                                editing_key.set(None);
                                edit_token.set(String::new());
                            } else {
                                edit_token.set(String::new());
                                editing_key.set(Some(key_toggle.clone()));
                            }
                        })
                        .nav_focus_in_trap(2, 110, false, move || {
                            if editing_key.with_untracked(|k| k.as_deref() == Some(key_nav_toggle.as_str())) {
                                editing_key.set(None);
                                edit_token.set(String::new());
                            } else {
                                edit_token.set(String::new());
                                editing_key.set(Some(key_nav_toggle.clone()));
                            }
                            true
                        }),
                    )
                    .child(
                        row_button("Remove", true)
                            .on_press(move || {
                                host.command(Call::RemoveForgeConnection { kind, host: host_remove.clone() });
                            })
                            .nav_focus_in_trap(2, 115, false, move || {
                                host.command(Call::RemoveForgeConnection { kind, host: host_remove_nav.clone() });
                                true
                            }),
                    ),
            );

        let token_editor = when(
            move || editing_key.with(|k| k.as_deref() == Some(key_editor.as_str())),
            move || {
                let h_save = host_save.clone();
                let h_save_nav = host_save_nav.clone();
                view()
                    .pb_2p5()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        settings_input(token_placeholder_for_forge(kind), "Personal Access Token", true)
                            .value(move || edit_token.get())
                            .on_change(move |v: &str| edit_token.set(v.to_owned())),
                    )
                    .child(
                        button(Variant::Primary, Size::Sm, "Save token")
                            .disabled(move || edit_token.with(|t| t.trim().is_empty()))
                            .on_press(move || save_updated_token(&h_save))
                            .nav_focus_ring_in_trap_when(
                                2,
                                120,
                                false,
                                move || !edit_token.with(|t| t.trim().is_empty()),
                                move || {
                                    save_updated_token(&h_save_nav);
                                    true
                                },
                            ),
                    )
            },
        );

        view().child(header).child(token_editor).child(rule())
    };

    let submit_forge = move || {
        let kind = forge_kind_from_tab(forge_tab.get_untracked());
        let domain = host_draft.get_untracked().trim().to_owned();
        if domain.is_empty() {
            return;
        }
        let raw_tok = token_draft.get_untracked().trim().to_owned();
        let token = (!raw_tok.is_empty()).then_some(raw_tok);
        token_draft.set(String::new());
        host.command(Call::SetForgeConnection { kind, host: domain, token });
        dismiss_keyboard();
    };

    let forge_picker = segmented(
        "Code forge provider",
        SegmentedStyle::Standard,
        vec![
            (FORGE_GITLAB, None, "GitLab"),
            (FORGE_CODEBERG, None, "Codeberg"),
            (FORGE_GITEA, None, "Gitea"),
            (FORGE_BITBUCKET, None, "Bitbucket"),
        ],
        move || forge_tab.get(),
        move |next| {
            forge_tab.set(next);
            host_draft.set(default_host_for_forge(forge_kind_from_tab(next)).to_owned());
        },
    );

    let add_form = spaced(
        view()
            .gap_2p5()
            .test_id("connections-forge-form")
            .child(label("Add or update a code forge", Type::Step).font_weight(STRONG))
            .child(note(
                "Connect GitLab, Codeberg, self-hosted Gitea/Forgejo, or Bitbucket with Personal Access Tokens stored in this computer's OS Keychain. GitHub uses the `gh` CLI.",
            ))
            .child(forge_picker)
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        settings_input("Host (e.g. gitlab.com or git.acme.internal)", "Forge host", false)
                            .test_id("connections-forge-host")
                            .value(move || host_draft.get())
                            .on_change(move |v: &str| host_draft.set(v.to_owned())),
                    )
                    .child(
                        settings_input(
                            move || token_placeholder_for_forge(forge_kind_from_tab(forge_tab.get())).to_owned(),
                            "Personal Access Token",
                            true,
                        )
                        .test_id("connections-forge-token")
                        .value(move || token_draft.get())
                        .on_change(move |v: &str| token_draft.set(v.to_owned())),
                    ),
            )
            .child(
                view().flex_row().items_center().justify_end().child(
                    button(Variant::Primary, Size::Sm, "Save forge connection")
                        .test_id("connections-forge-save")
                        .disabled(move || host_draft.with(|h| h.trim().is_empty()))
                        .on_press(submit_forge)
                        .nav_focus_ring_in_trap_when(
                            2,
                            130,
                            false,
                            move || !host_draft.with(|h| h.trim().is_empty()),
                            move || {
                                submit_forge();
                                true
                            },
                        ),
                ),
            ),
    );

    let list_block = when(has_forges, move || {
        each(forges, |f: &ForgeConnectionSummary| format!("{:?}:{}", f.kind, f.host), render_forge)
    });

    group_of("Code forges", view().child(list_block).child(add_form))
}

fn oauth_connections_section(host: Host) -> impl IntoElement {
    let provider_tab = signal(OAUTH_GOOGLE);
    let custom_provider = signal(String::new());
    let client_id_draft = signal(String::new());
    let client_secret_draft = signal(String::new());
    let authorize_url_draft = signal(String::new());
    let token_url_draft = signal(String::new());
    let show_app_form = signal(false);

    let pending_auth: Signal<Option<StartedConnectionAuth>> = signal(None);
    let auth_error: Signal<Option<String>> = signal(None);
    let auth_busy = signal(false);
    let callback_input = signal(String::new());
    let callback_label = signal(String::new());

    let accounts = move || host.settings().map(|s| s.connections).unwrap_or_default();
    let apps = move || host.settings().map(|s| s.oauth_apps).unwrap_or_default();

    // A sign-in the browser finishes by itself shows as an account added, or given other tokens.
    let accounts_of = move |provider: &str| -> Vec<(String, ConnectionStatus, u64)> {
        let of_provider = accounts().into_iter().filter(|a| a.provider == provider);
        of_provider.map(|a| (a.id, a.status, a.expires_at_ms)).collect()
    };
    let accounts_before = signal(Vec::new());
    effect(move || {
        let waiting = pending_auth.with(|p| p.as_ref().filter(|s| s.loopback).map(|s| s.provider.clone()));
        let Some(provider) = waiting else { return };
        let before = accounts_before.get_untracked();
        if accounts_of(&provider).iter().any(|now| now.1 == ConnectionStatus::Connected && !before.contains(now)) {
            pending_auth.set(None);
        }
    });

    let render_account = move |acc: ReadSignal<ConnectionAccountSummary>, _| {
        let id = acc.with_untracked(|a| a.id.clone());
        let id_nav = id.clone();
        let label_text = move || acc.with(|a| SharedString::from(a.label.clone()));
        let provider_text = move || acc.with(|a| SharedString::from(a.provider.clone()));
        let status_text = move || acc.with(|a| SharedString::from(connection_status_label(a.status)));
        let status_tone = move || {
            acc.with(|a| match a.status {
                ConnectionStatus::Connected => Some(Ink::Live),
                ConnectionStatus::Expiring | ConnectionStatus::NeedsReauth | ConnectionStatus::Error => {
                    Some(Ink::Attention)
                }
                ConnectionStatus::Unknown => None,
            })
        };
        let scopes_line = move || {
            acc.with(|a| {
                if a.scopes.is_empty() {
                    SharedString::from("Default scopes")
                } else {
                    SharedString::from(format!("Scopes: {}", a.scopes.join(", ")))
                }
            })
        };
        let warnings = move || acc.with(|a| a.scope_warnings.clone());

        view()
            .py_2p5()
            .gap_1p5()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w(px(160.0))
                            .child(status_badge(provider_text, None))
                            .child(label(label_text, Type::Step).font_weight(STRONG))
                            .child(dynamic(move || status_badge(status_text(), status_tone()).into_element())),
                    )
                    .child(
                        row_button("Disconnect", true)
                            .on_press(move || host.command(Call::RemoveConnection { id: id.clone() }))
                            .nav_focus_in_trap(2, 150, false, move || {
                                host.command(Call::RemoveConnection { id: id_nav.clone() });
                                true
                            }),
                    ),
            )
            .child(label(scopes_line, Type::Micro).text_color(|| theme().muted_foreground))
            .child(when(
                move || !warnings().is_empty(),
                move || {
                    view().gap_0p5().child(each(
                        warnings,
                        |w: &String| w.clone(),
                        |w: ReadSignal<String>, _| {
                            label(move || SharedString::from(format!("\u{26a0} {}", w.get())), Type::Micro)
                                .text_color(|| ink(Ink::Attention))
                        },
                    ))
                },
            ))
            .child(rule())
    };

    let render_app = move |app: ReadSignal<OAuthAppSummary>, _| {
        let provider = app.with_untracked(|a| a.provider.clone());
        let scopes_draft = signal(default_scopes_for_provider(&provider).to_owned());
        let prov_sign_in = provider.clone();
        let prov_sign_in_nav = provider.clone();
        let prov_remove = provider.clone();
        let prov_remove_nav = provider.clone();

        let start_sign_in = move |prov: &str| {
            if auth_busy.get_untracked() {
                return;
            }
            let scopes: Vec<String> = scopes_draft
                .get_untracked()
                .split(|c: char| c.is_whitespace() || c == ',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            let mobile_callback = !is_desktop() || host.elsewhere();
            let asker = host.asker();
            let call = Call::StartConnectionAuth { provider: prov.to_owned(), scopes, mobile_callback };
            auth_busy.set(true);
            auth_error.set(None);
            pending_auth.set(None);
            accounts_before.set(untracked(|| accounts_of(prov)));
            callback_input.set(String::new());
            spawn(async move {
                let outcome = off_thread(move || {
                    let raw = asker.ask(call, Duration::from_secs(20))?;
                    let auth_val = raw.get("auth").cloned().unwrap_or(raw);
                    serde_json::from_value::<StartedConnectionAuth>(auth_val)
                        .map_err(|why| format!("Unexpected OAuth response: {why}"))
                })
                .await;
                auth_busy.set(false);
                match outcome {
                    Some(Ok(started)) => {
                        let url = started.authorize_url.clone();
                        pending_auth.set(Some(started));
                        let _ = open_url(url);
                    }
                    Some(Err(why)) => auth_error.set(Some(why)),
                    None => auth_error.set(Some("Could not start OAuth sign-in.".to_owned())),
                }
            });
        };

        let client_line = move || {
            app.with(|a| {
                let sec = if a.has_client_secret { " \u{00b7} client secret saved" } else { "" };
                SharedString::from(format!("Client ID: {}{sec}", a.client_id))
            })
        };

        view()
            .py_2p5()
            .gap_2()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(160.0))
                            .gap_0p5()
                            .child(label(provider.clone(), Type::Step).font_weight(STRONG))
                            .child(label(client_line, Type::Micro).text_color(|| theme().muted_foreground)),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .flex_shrink_0()
                            .child(
                                button(Variant::Primary, Size::Xs, move || {
                                    if auth_busy.get() {
                                        SharedString::from("Opening\u{2026}")
                                    } else {
                                        SharedString::from("Sign in")
                                    }
                                })
                                .disabled(move || auth_busy.get())
                                .on_press(move || start_sign_in(&prov_sign_in))
                                .nav_focus_ring_in_trap_when(
                                    2,
                                    160,
                                    false,
                                    move || !auth_busy.get(),
                                    move || {
                                        start_sign_in(&prov_sign_in_nav);
                                        true
                                    },
                                ),
                            )
                            .child((!host.elsewhere()).then(move || {
                                row_button("Remove", true)
                                    .on_press(move || {
                                        host.command(Call::ConfigureOAuthApp {
                                            provider: prov_remove.clone(),
                                            client_id: String::new(),
                                            client_secret: None,
                                            authorize_url: None,
                                            token_url: None,
                                        });
                                    })
                                    .nav_focus_in_trap(2, 165, false, move || {
                                        host.command(Call::ConfigureOAuthApp {
                                            provider: prov_remove_nav.clone(),
                                            client_id: String::new(),
                                            client_secret: None,
                                            authorize_url: None,
                                            token_url: None,
                                        });
                                        true
                                    })
                            })),
                    ),
            )
            .child(
                settings_input("OAuth scopes (space- or comma-separated)", "OAuth scopes", false)
                    .value(move || scopes_draft.get())
                    .on_change(move |v: &str| scopes_draft.set(v.to_owned())),
            )
            .child(rule())
    };

    let finish_pending = move || {
        let Some(started) = pending_auth.get_untracked() else {
            return;
        };
        let Some((code, parsed_state)) = parse_oauth_callback_input(&callback_input.get_untracked()) else {
            auth_error.set(Some("Paste the callback URL or authorization code first.".to_owned()));
            return;
        };
        let state = parsed_state.unwrap_or(started.state);
        let label_opt = {
            let trimmed = callback_label.get_untracked().trim().to_owned();
            (!trimmed.is_empty()).then_some(trimmed)
        };
        auth_error.set(None);
        pending_auth.set(None);
        callback_input.set(String::new());
        callback_label.set(String::new());
        host.command(Call::FinishConnectionAuth { state, code, label: label_opt });
        dismiss_keyboard();
    };

    let pending_banner = when(
        move || pending_auth.with(Option::is_some),
        move || {
            let status_note = move || {
                pending_auth.with(|p| match p {
                    Some(s) if s.loopback => SharedString::from(format!(
                        "Browser opened for `{}`. Complete sign-in there and this computer will connect automatically.",
                        s.provider
                    )),
                    Some(s) => SharedString::from(format!(
                        "Browser opened for `{}`. Paste the redirected callback URL (`{}`) or code below to finish on the host.",
                        s.provider, s.redirect_uri
                    )),
                    None => SharedString::default(),
                })
            };
            let is_remote_cb = move || pending_auth.with(|p| p.as_ref().is_some_and(|s| !s.loopback));
            let scope_warns =
                move || pending_auth.with(|p| p.as_ref().map(|s| s.scope_warnings.clone()).unwrap_or_default());
            spaced(
                view()
                    .p_3()
                    .gap_2()
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().muted.opacity(0.35))
                    .child(label(status_note, Type::Step))
                    .child(when(
                        move || !scope_warns().is_empty(),
                        move || {
                            view().gap_0p5().child(each(
                                scope_warns,
                                |w: &String| w.clone(),
                                |w: ReadSignal<String>, _| {
                                    label(move || SharedString::from(format!("\u{26a0} {}", w.get())), Type::Micro)
                                        .text_color(|| ink(Ink::Attention))
                                },
                            ))
                        },
                    ))
                    .child(when(is_remote_cb, move || {
                        view()
                            .gap_2()
                            .child(
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        settings_input("Callback URL or authorization code", "OAuth code", false)
                                            .value(move || callback_input.get())
                                            .on_change(move |v: &str| callback_input.set(v.to_owned())),
                                    )
                                    .child(
                                        settings_input(
                                            "Account label (optional, e.g. work@acme.com)",
                                            "Account label",
                                            false,
                                        )
                                        .value(move || callback_label.get())
                                        .on_change(move |v: &str| callback_label.set(v.to_owned())),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        button(Variant::Primary, Size::Sm, "Complete sign-in")
                                            .disabled(move || callback_input.with(|c| c.trim().is_empty()))
                                            .on_press(finish_pending)
                                            .nav_focus_ring_in_trap_when(
                                                2,
                                                170,
                                                false,
                                                move || !callback_input.with(|c| c.trim().is_empty()),
                                                move || {
                                                    finish_pending();
                                                    true
                                                },
                                            ),
                                    )
                                    .child(row_button("Cancel", false).on_press(move || pending_auth.set(None))),
                            )
                    }))
                    .child(when(
                        move || !is_remote_cb(),
                        move || {
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(button(Variant::Soft, Size::Xs, "Re-open sign-in URL").on_press(move || {
                                    if let Some(s) = pending_auth.get_untracked() {
                                        let _ = open_url(s.authorize_url);
                                    }
                                }))
                                .child(row_button("Dismiss", false).on_press(move || pending_auth.set(None)))
                        },
                    )),
            )
        },
    );

    let err_banner = when(
        move || auth_error.with(Option::is_some),
        move || {
            spaced(
                label(move || SharedString::from(auth_error.get().unwrap_or_default()), Type::Micro)
                    .text_color(|| theme().destructive),
            )
        },
    );

    let submit_oauth_app = move || {
        let provider = if provider_tab.get_untracked() == OAUTH_GOOGLE {
            OAUTH_GOOGLE.to_owned()
        } else {
            custom_provider.get_untracked().trim().to_ascii_lowercase()
        };
        let cid = client_id_draft.get_untracked().trim().to_owned();
        if provider.is_empty() || cid.is_empty() {
            return;
        }
        let secret = {
            let s = client_secret_draft.get_untracked().trim().to_owned();
            (!s.is_empty()).then_some(s)
        };
        let auth_url = {
            let u = authorize_url_draft.get_untracked().trim().to_owned();
            (!u.is_empty()).then_some(u)
        };
        let tok_url = {
            let u = token_url_draft.get_untracked().trim().to_owned();
            (!u.is_empty()).then_some(u)
        };
        client_id_draft.set(String::new());
        client_secret_draft.set(String::new());
        authorize_url_draft.set(String::new());
        token_url_draft.set(String::new());
        show_app_form.set(false);
        host.command(Call::ConfigureOAuthApp {
            provider,
            client_id: cid,
            client_secret: secret,
            authorize_url: auth_url,
            token_url: tok_url,
        });
        dismiss_keyboard();
    };

    let configure_app_block = dynamic(move || {
        if host.elsewhere() {
            return spaced(note("Configure OAuth client IDs and secrets directly on this computer.")).into_element();
        }
        let is_custom = move || provider_tab.get() == OAUTH_CUSTOM;
        let can_save = move || {
            let has_cid = !client_id_draft.with(|c| c.trim().is_empty());
            if is_custom() {
                has_cid
                    && !custom_provider.with(|p| p.trim().is_empty())
                    && !authorize_url_draft.with(|u| u.trim().is_empty())
                    && !token_url_draft.with(|u| u.trim().is_empty())
            } else {
                has_cid
            }
        };
        spaced(
            view()
                .gap_2p5()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            view()
                                .flex_1()
                                .gap_0p5()
                                .child(label("OAuth client credentials (BYO)", Type::Step).font_weight(STRONG))
                                .child(note(
                                    "Add your own Google or custom OAuth 2.0 client ID so plugins can request short-lived tokens while refresh tokens stay in OS Keychain.",
                                )),
                        )
                        .child(
                            button(
                                Variant::Soft,
                                Size::Xs,
                                move || if show_app_form.get() { SharedString::from("Hide") } else { SharedString::from("Add OAuth app") },
                            )
                            .test_id("connections-oauth-toggle")
                            .on_press(move || show_app_form.set(!show_app_form.get_untracked()))
                            .nav_focus_in_trap(2, 175, false, move || {
                                show_app_form.set(!show_app_form.get_untracked());
                                true
                            }),
                        ),
                )
                .child(when(
                    move || show_app_form.get(),
                    move || {
                        view()
                            .gap_2()
                            .pt_1()
                            .test_id("connections-oauth-form")
                            .child(segmented(
                                "OAuth provider preset",
                                SegmentedStyle::Standard,
                                vec![(OAUTH_GOOGLE, None, "Google"), (OAUTH_CUSTOM, None, "Custom OAuth 2.0")],
                                move || provider_tab.get(),
                                move |next| provider_tab.set(next),
                            ))
                            .child(when(is_custom, move || {
                                settings_input("Provider slug (e.g. linear, slack, notion)", "Provider slug", false)
                                    .value(move || custom_provider.get())
                                    .on_change(move |v: &str| custom_provider.set(v.to_owned()))
                            }))
                            .child(
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        settings_input("OAuth Client ID", "Client ID", false)
                                            .test_id("connections-oauth-client-id")
                                            .value(move || client_id_draft.get())
                                            .on_change(move |v: &str| client_id_draft.set(v.to_owned())),
                                    )
                                    .child(
                                        settings_input("Client Secret (optional for PKCE)", "Client Secret", true)
                                            .value(move || client_secret_draft.get())
                                            .on_change(move |v: &str| client_secret_draft.set(v.to_owned())),
                                    ),
                            )
                            .child(when(is_custom, move || {
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        settings_input("Authorize URL (https://...)", "Authorize URL", false)
                                            .value(move || authorize_url_draft.get())
                                            .on_change(move |v: &str| authorize_url_draft.set(v.to_owned())),
                                    )
                                    .child(
                                        settings_input("Token URL (https://...)", "Token URL", false)
                                            .value(move || token_url_draft.get())
                                            .on_change(move |v: &str| token_url_draft.set(v.to_owned())),
                                    )
                            }))
                            .child(
                                view().flex_row().items_center().justify_end().child(
                                    button(Variant::Primary, Size::Sm, "Save OAuth app")
                                        .test_id("connections-oauth-save")
                                        .disabled(move || !can_save())
                                        .on_press(submit_oauth_app)
                                        .nav_focus_ring_in_trap_when(2, 180, false, can_save, move || {
                                            submit_oauth_app();
                                            true
                                        }),
                                ),
                            )
                    },
                )),
        )
        .into_element()
    });

    let accounts_block = when(
        move || !accounts().is_empty(),
        move || each(accounts, |a: &ConnectionAccountSummary| a.id.clone(), render_account),
    );
    let apps_block =
        when(move || !apps().is_empty(), move || each(apps, |a: &OAuthAppSummary| a.provider.clone(), render_app));

    group_of(
        "OAuth connections",
        view()
            .child(accounts_block)
            .child(pending_banner)
            .child(err_banner)
            .child(apps_block)
            .child(configure_app_block),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_defaults_and_labels_cover_all_supported_forges() {
        assert_eq!(default_host_for_forge(ForgeKind::GitLab), "gitlab.com");
        assert_eq!(default_host_for_forge(ForgeKind::Codeberg), "codeberg.org");
        assert_eq!(default_host_for_forge(ForgeKind::Bitbucket), "bitbucket.org");
        assert_eq!(default_host_for_forge(ForgeKind::Gitea), "");
        assert_eq!(forge_label(ForgeKind::Gitea), "Gitea / Forgejo");
        assert!(token_placeholder_for_forge(ForgeKind::Bitbucket).contains("username:app_password"));
    }

    #[test]
    fn parse_oauth_callback_input_handles_mobile_scheme_urls_and_raw_codes() {
        assert_eq!(parse_oauth_callback_input("   "), None);
        assert_eq!(parse_oauth_callback_input("abc123"), Some(("abc123".into(), None)));
        assert_eq!(
            parse_oauth_callback_input("icebow://oauth/callback?state=st_42&code=4%2F0AQlEd8"),
            Some(("4/0AQlEd8".into(), Some("st_42".into())))
        );
        assert_eq!(
            parse_oauth_callback_input("http://127.0.0.1:51234/oauth/callback?code=xyz&state=s1#frag"),
            Some(("xyz".into(), Some("s1".into())))
        );
        assert_eq!(parse_oauth_callback_input("icebow://oauth/callback?error=access_denied"), None);
    }

    #[test]
    fn default_oauth_scopes_start_with_readonly_calendar_for_google() {
        assert_eq!(default_scopes_for_provider("google"), "https://www.googleapis.com/auth/calendar.readonly");
        assert_eq!(default_scopes_for_provider("linear"), "");
    }
}
