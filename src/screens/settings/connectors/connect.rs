//! Dialogs that connect a new account: the service picker, GitHub, other code hosts, OAuth
//! apps, and custom servers.

use icebow_proto::ForgeKind;
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_or_literal, tr_string},
    screens::settings::workspace::GITHUB_SHOWN,
    ui::{
        Corner, Icon, NavFocusable, Size, Type, Variant, button, check_option, corner, dialog_frame, glyph_tile, icon,
        icon_text_button, label, mono, note, provider_tile, rule, setting, settings_input, toggle,
    },
};

use super::catalog::{
    APP_SERVICES, CODE_SERVICES, GITHUB_CLI_URL, LOCAL_CALLBACK, api_key_hint, api_key_label, api_key_placeholder,
    api_key_url, app_service_subtitle, code_service_name, code_service_subtitle, console_url, default_host_for_forge,
    forge_approval_url, forge_key_hint, forge_key_placeholder, forge_label, forge_oauth, matches_query,
    oauth_supported, permissions_for_provider, provider_display_name,
};
use super::fleet::{
    github_enabled, merged_accounts, plugin_forge_for_provider, plugin_forges, provider_ready, set_github_enabled_all,
};
use super::manage::github_sign_out;
use super::{ConnectorsState, Modal, NavRowSpec, connected_public_forges, labeled, nav_row};

pub(super) fn picker_section(title: impl IntoReactive<SharedString>, rows: View) -> View {
    view().gap_1().child(label(title, Type::Meta).px_1().text_color(|| theme().muted_foreground)).child(rows)
}

pub(super) fn add_modal(st: ConnectorsState) -> AnyElement {
    let search = settings_input(
        Tr("settings.connectors.search_placeholder"),
        tr("settings.connectors.search_placeholder"),
        false,
    )
    .test_id("connectors-search")
    .auto_capitalize(AutoCapitalize::None)
    .auto_correct(false)
    .value(move || st.query().get())
    .on_change(move |v: &str| st.query().set(v.to_owned()));
    let body = view().p_4().gap_4().child(search).child(dynamic(move || picker_list(st)));
    dialog_frame(tr("settings.connectors.add_title"), "", move || st.close_modal(), body)
}

pub(super) fn picker_list(st: ConnectorsState) -> AnyElement {
    let desk = st.desk;
    let q = st.query().get();
    let taken = connected_public_forges(st);
    let accounts = merged_accounts(desk);
    let gitlab_cli = st.cli_for(ForgeKind::GitLab, "gitlab.com").is_some_and(|c| c.authenticated);
    let mut col = view().gap_4().test_id("connectors-picker");
    let mut focus = 100u16;

    let mut code = view();
    let mut any_code = false;
    for svc in CODE_SERVICES {
        let name = code_service_name(svc);
        let subtitle = code_service_subtitle(svc);
        if (!svc.self_hosted && taken.contains(&svc.kind))
            || (!matches_query(&q, &name, &subtitle) && !matches_query(&q, svc.name, svc.subtitle))
        {
            continue;
        }
        let sub = if svc.kind == ForgeKind::GitLab && !svc.self_hosted && gitlab_cli {
            tr_string("settings.connectors.gitlab_cli_one_click")
        } else {
            subtitle
        };
        let kind = svc.kind;
        let self_hosted = svc.self_hosted;
        let tid = format!("connectors-connect-{}", svc.slug);
        code = code.child(nav_row(
            NavRowSpec {
                lead: provider_tile(svc.logo),
                title: name.clone().into(),
                subtitle: sub.into(),
                badge: None,
                spoken: tr_args_string("settings.connectors.connect_a11y", &[("name", &name)]),
                test_id: tid,
                focus,
                in_dialog: true,
            },
            move || {
                if kind == ForgeKind::GitHub {
                    st.open_modal(Modal::GitHub);
                } else {
                    st.open_modal(Modal::ConnectForge { kind, self_hosted });
                }
            },
        ));
        focus += 1;
        any_code = true;
    }
    for pf in plugin_forges(desk) {
        if pf.auth_provider.is_empty() {
            continue;
        }
        let subtitle = pf.host.clone();
        if !matches_query(&q, &pf.name, &subtitle) {
            continue;
        }
        let prov = pf.auth_provider.clone();
        let tid = format!("connectors-connect-plugin-{}", pf.id);
        code = code.child(nav_row(
            NavRowSpec {
                lead: glyph_tile(Icon::Code),
                title: pf.name.clone().into(),
                subtitle: subtitle.into(),
                badge: None,
                spoken: tr_args_string("settings.connectors.connect_a11y", &[("name", &pf.name)]),
                test_id: tid,
                focus,
                in_dialog: true,
            },
            move || st.open_modal(Modal::ConnectOAuth { provider: prov.clone() }),
        ));
        focus += 1;
        any_code = true;
    }
    if any_code {
        col = col.child(picker_section(Tr("settings.connectors.section.code_hosts"), code));
    }

    let mut ready_rows = view();
    let mut setup_rows = view();
    let (mut any_ready, mut any_setup) = (false, false);
    for svc in APP_SERVICES {
        let subtitle = app_service_subtitle(svc);
        if !matches_query(&q, svc.name, &subtitle) && !matches_query(&q, svc.name, svc.subtitle) {
            continue;
        }
        let oauth_ready = svc.supports_oauth && provider_ready(desk, svc.id);
        let ready = oauth_ready || svc.api_key_url.is_some();
        let has_account = accounts.iter().any(|a| a.provider == svc.id);
        if !svc.supports_oauth && !ready && !has_account {
            continue;
        }
        let sub = if has_account {
            tr_args_string("settings.connectors.add_another_account", &[("subtitle", &subtitle)])
        } else if !svc.has_plugin {
            tr_args_string("settings.connectors.for_custom_plugins", &[("subtitle", &subtitle)])
        } else {
            subtitle
        };
        let id = svc.id;
        let row = nav_row(
            NavRowSpec {
                lead: provider_tile(svc.logo),
                title: svc.name.into(),
                subtitle: sub.into(),
                badge: None,
                spoken: tr_args_string("settings.connectors.connect_a11y", &[("name", &svc.name)]),
                test_id: format!("connectors-connect-{id}"),
                focus,
                in_dialog: true,
            },
            move || st.open_modal(Modal::ConnectOAuth { provider: id.to_owned() }),
        );
        focus += 1;
        if ready {
            ready_rows = ready_rows.child(row);
            any_ready = true;
        } else {
            setup_rows = setup_rows.child(row);
            any_setup = true;
        }
    }
    if any_ready {
        col = col.child(picker_section(Tr("settings.connectors.section.apps"), ready_rows));
    }
    if any_setup {
        col = col.child(picker_section(Tr("settings.connectors.section.apps_setup"), setup_rows));
    }

    if !any_code && !any_ready && !any_setup {
        col = col.child(note(Tr("settings.connectors.no_matches")).px_1());
    }
    let other = nav_row(
        NavRowSpec {
            lead: glyph_tile(Icon::Globe),
            title: tr("settings.connectors.another_service"),
            subtitle: tr("settings.connectors.another_service_about"),
            badge: None,
            spoken: tr_string("settings.connectors.another_service_a11y"),
            test_id: "connectors-add-custom".to_owned(),
            focus,
            in_dialog: true,
        },
        move || st.open_modal(Modal::Custom),
    );
    col.child(other).into_element()
}

pub(super) fn github_modal(st: ConnectorsState) -> AnyElement {
    let body = dynamic(move || {
        let cli = st.cli_for(ForgeKind::GitHub, "github.com");
        let installed = cli.as_ref().is_some_and(|c| c.installed);
        let col = view().p_4().gap_3();

        // While a sign-in waits, its code stays up until GitHub CLI says it went through.
        let signed_in = cli.as_ref().is_some_and(|c| c.authenticated);
        if signed_in || (st.gh_code().is_none() && st.github_cli().is_some()) {
            let shown_row = setting(
                GITHUB_SHOWN,
                "",
                toggle(GITHUB_SHOWN, move || github_enabled(st.desk), move |on| set_github_enabled_all(st.desk, on)),
                false,
            );
            return view()
                .px_4()
                .py_1()
                .child(shown_row)
                .child(rule())
                .child(view().py_3().child(github_sign_out(st)))
                .into_element();
        }

        if let Some((code, url)) = st.gh_code() {
            let url_nav = url.clone();
            let cancel = move || st.clear_gh_code();
            return col
                .child(note(Tr("settings.connectors.github.enter_code")))
                .child(copy_box(st, code, Type::Head, 140))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_color(|| theme().muted_foreground)
                        .child(icon(Icon::Refresh, 12.0))
                        .child(label(Tr("settings.connectors.github.waiting"), Type::Micro)),
                )
                .child(st.error_line())
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .items_center()
                        .gap_2()
                        .child(
                            button(Variant::Default, Size::Md, Tr("common.cancel")).on_press(cancel).nav_focus_in_trap(
                                0,
                                200,
                                false,
                                move || {
                                    cancel();
                                    true
                                },
                            ),
                        )
                        .child(
                            icon_text_button(
                                Variant::Primary,
                                Size::Md,
                                Icon::External,
                                Tr("settings.connectors.github.open_again"),
                            )
                            .on_press(move || {
                                drop(open_url(url.clone()));
                            })
                            .nav_focus_in_trap(0, 210, false, move || {
                                drop(open_url(url_nav.clone()));
                                true
                            }),
                        ),
                )
                .into_element();
        }

        if installed {
            let start = move || st.start_github_login();
            return col
                .child(note(Tr("settings.connectors.github.sign_in_about")))
                .child(st.error_line())
                .child(
                    view().flex_row().justify_end().child(
                        button(Variant::Primary, Size::Md, move || {
                            if st.gh_busy.get() {
                                tr("common.starting")
                            } else {
                                tr("settings.connectors.github.sign_in")
                            }
                        })
                        .test_id("connectors-github-sign-in")
                        .disabled(move || st.gh_busy.get())
                        .on_press(start)
                        .nav_focus_in_trap(0, 210, false, move || {
                            start();
                            true
                        }),
                    ),
                )
                .into_element();
        }

        let get_cli = || {
            drop(open_url(GITHUB_CLI_URL.to_owned()));
        };
        col.child(note(Tr("settings.connectors.github.cli_needed")))
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .child(
                        icon_text_button(
                            Variant::Default,
                            Size::Md,
                            Icon::External,
                            Tr("settings.connectors.github.get_cli"),
                        )
                        .on_press(get_cli)
                        .nav_focus_in_trap(0, 200, false, move || {
                            get_cli();
                            true
                        }),
                    )
                    .child(
                        icon_text_button(Variant::Primary, Size::Md, Icon::Refresh, Tr("settings.agents.check_again"))
                            .on_press(move || st.probe_clis_now())
                            .nav_focus_in_trap(0, 210, false, move || {
                                st.probe_clis_now();
                                true
                            }),
                    ),
            )
            .into_element()
    });
    let account = move || {
        st.github_cli()
            .filter(|c| !c.account.is_empty())
            .map(|c| SharedString::from(format!("@{}", c.account)))
            .unwrap_or_default()
    };
    dialog_frame("GitHub", account, move || st.close_modal(), body)
}

/// Selectable text with a Copy button: a one-time code or an address to paste elsewhere.
pub(super) fn copy_box(st: ConnectorsState, text: String, size: Type, focus: u16) -> View {
    let text_nav = text.clone();
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(|| corner(Corner::Medium))
        .bg(|| theme().muted)
        .child(mono(text.clone(), size).flex_1().min_w(px(0.0)))
        .child(
            icon_text_button(Variant::Default, Size::Xs, Icon::Copy, move || {
                if st.copied_cmd() { tr("common.copied") } else { tr("common.copy") }
            })
            .on_press(move || {
                drop(set_clipboard_text(text.clone()));
                st.mark_cmd_copied();
            })
            .nav_focus_in_trap(0, focus, false, move || {
                drop(set_clipboard_text(text_nav.clone()));
                st.mark_cmd_copied();
                true
            }),
        )
}

pub(super) fn connect_forge_modal(st: ConnectorsState, kind: ForgeKind, self_hosted: bool) -> AnyElement {
    let name = forge_label(kind);
    let title = if self_hosted {
        tr_args("settings.connectors.connect_server_title", &[("name", &name)])
    } else {
        tr_args("settings.connectors.connect_title", &[("name", &name)])
    };
    let browser = if self_hosted {
        None
    } else {
        forge_oauth(kind).filter(|(provider, _)| untracked(|| provider_ready(st.desk, provider)))
    };
    let body = view().p_4().gap_4();
    let body = match browser {
        Some((provider, scopes)) => {
            let submit = move || {
                st.start_oauth(provider.to_owned(), scopes.iter().map(|s| (*s).to_owned()).collect(), false);
            };
            body.child(note(move || tr_args("settings.connectors.browser_sign_in_note", &[("name", &name)])))
                .child(st.error_line())
                .child(
                    view().flex_row().justify_end().child(
                        button(Variant::Primary, Size::Md, move || {
                            if st.busy.get() {
                                tr("settings.connectors.opening")
                            } else {
                                tr("settings.connectors.continue_browser")
                            }
                        })
                        .test_id("connectors-forge-continue")
                        .disabled(move || st.busy.get())
                        .on_press(submit)
                        .nav_focus_in_trap(0, 210, false, move || {
                            submit();
                            true
                        }),
                    ),
                )
        }
        None => body.child(forge_setup_fields(st, kind, self_hosted)),
    };
    dialog_frame(title, "", move || st.close_modal(), body)
}

/// Key-based setup for code hosts without browser sign-in (self-hosted servers, or public hosts
/// before Icebow has a sign-in app for them).
pub(super) fn forge_setup_fields(st: ConnectorsState, kind: ForgeKind, self_hosted: bool) -> View {
    let name = forge_label(kind);
    let default_host = default_host_for_forge(kind);
    let cli_section = dynamic(move || {
        if kind != ForgeKind::GitLab || self_hosted {
            return view().into_element();
        }
        let Some(cli) = st.cli_for(ForgeKind::GitLab, "gitlab.com").filter(|c| c.authenticated) else {
            return view().into_element();
        };
        let label_text = if cli.account.is_empty() {
            tr("settings.connectors.use_gitlab_cli")
        } else {
            tr_args("settings.connectors.continue_as", &[("account", &cli.account)])
        };
        view()
            .mb_3()
            .gap_3()
            .child(note(Tr("settings.connectors.gitlab_cli_ready")))
            .child(
                view().flex_row().child(
                    button(Variant::Primary, Size::Md, label_text)
                        .disabled(move || st.busy.get())
                        .on_press(move || st.import_cli(ForgeKind::GitLab, "gitlab.com".to_owned()))
                        .nav_focus_in_trap(0, 100, false, move || {
                            st.import_cli(ForgeKind::GitLab, "gitlab.com".to_owned());
                            true
                        }),
                ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(rule().flex_1())
                    .child(
                        label(Tr("settings.connectors.or_paste_key"), Type::Micro)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(rule().flex_1()),
            )
            .into_element()
    });

    let host_field = when(
        move || self_hosted,
        move || {
            view()
                .mb_3()
                .gap_1()
                .child(label(Tr("settings.connectors.server_address"), Type::Micro).font_weight(FontWeight::MEDIUM))
                .child(
                    settings_input("git.company.com", tr("settings.connectors.server_address"), false)
                        .test_id("connectors-forge-host")
                        .auto_capitalize(AutoCapitalize::None)
                        .auto_correct(false)
                        .value(move || st.host_draft().get())
                        .on_change(move |v: &str| st.host_draft().set(v.to_owned())),
                )
        },
    );

    let how = forge_key_hint(kind, &name);

    let open = move || {
        let current_host = if self_hosted { st.host_draft().get_untracked() } else { default_host.to_owned() };
        if let Some(url) = forge_approval_url(kind, &current_host) {
            drop(open_url(url));
        } else {
            st.fail(&tr_string("settings.connectors.error.enter_server_open"));
        }
    };
    let name_open = name.clone();
    let open_btn = icon_text_button(Variant::Default, Size::Sm, Icon::External, move || {
        tr_args("settings.connectors.open_service", &[("name", &name_open)])
    })
    .on_press(open)
    .nav_focus_in_trap(0, 120, false, move || {
        open();
        true
    });

    let submit = move || {
        let target_host = if self_hosted { st.host_draft().get_untracked() } else { default_host.to_owned() };
        st.save_forge(kind, target_host, true);
    };
    let key_placeholder = forge_key_placeholder(kind);

    let has_cli_primary = move || {
        kind == ForgeKind::GitLab
            && !self_hosted
            && st.cli_for(ForgeKind::GitLab, "gitlab.com").is_some_and(|c| c.authenticated)
            && st.key_draft_is_empty()
    };
    let actions = view().flex_row().justify_end().items_center().child(dynamic(move || {
        let variant = if has_cli_primary() { Variant::Default } else { Variant::Primary };
        button(variant, Size::Md, move || if st.busy.get() { tr("common.checking") } else { tr("common.connect") })
            .test_id("connectors-forge-submit")
            .disabled(move || st.busy.get())
            .on_press(submit)
            .nav_focus_in_trap(0, 210, false, move || {
                submit();
                true
            })
    }));

    // The first two can be empty, so they bring their own space instead of sharing the gap.
    let fields = view()
        .gap_3()
        .child(note(how))
        .child(view().flex_row().child(open_btn))
        .child(
            view()
                .gap_1()
                .child(
                    label(move || tr_args("settings.connectors.access_token_from", &[("name", &name)]), Type::Micro)
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(
                    st.key_input(key_placeholder, tr("settings.connectors.access_token"), submit)
                        .test_id("connectors-forge-key"),
                ),
        )
        .child(st.error_line())
        .child(actions);
    view().child(cli_section).child(host_field).child(fields)
}

/// Client ID / secret fields plus the callback address, for registering your own sign-in app.
pub(super) fn own_app_fields(st: ConnectorsState) -> View {
    view()
        .gap_3()
        .child(
            view()
                .gap_1()
                .child(
                    label(Tr("settings.connectors.own_app.callback_heading"), Type::Micro)
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(copy_box(st, LOCAL_CALLBACK.to_owned(), Type::Step, 160))
                .child(note(Tr("settings.connectors.own_app.callback_note"))),
        )
        .child(labeled(
            Tr("settings.connectors.own_app.client_id"),
            settings_input(
                Tr("settings.connectors.own_app.client_id_placeholder"),
                tr("settings.connectors.own_app.client_id"),
                false,
            )
            .test_id("connectors-oauth-client-id")
            .auto_capitalize(AutoCapitalize::None)
            .auto_correct(false)
            .value(move || st.app_id_draft().get())
            .on_change(move |v: &str| st.app_id_draft().set(v.to_owned())),
        ))
        .child(labeled(
            Tr("settings.connectors.own_app.client_secret"),
            settings_input(
                Tr("settings.connectors.own_app.client_secret_placeholder"),
                tr("settings.connectors.own_app.client_secret"),
                true,
            )
            .test_id("connectors-oauth-client-secret")
            .value(move || st.app_secret_draft().get())
            .on_change(move |v: &str| st.app_secret_draft().set(v.to_owned())),
        ))
}

pub(super) fn connect_oauth_modal(st: ConnectorsState, provider: String) -> AnyElement {
    let plugin_forge = untracked(|| plugin_forge_for_provider(st.desk, &provider));
    let name = plugin_forge.as_ref().map(|f| f.name.clone()).unwrap_or_else(|| provider_display_name(&provider));
    let title = tr_args("settings.connectors.connect_title", &[("name", &name)]);
    let can_oauth = oauth_supported(&provider);
    let ready = can_oauth && untracked(|| provider_ready(st.desk, &provider));
    let console = console_url(&provider);
    let key_page = api_key_url(&provider);
    let allow_api_key = key_page.is_some() || plugin_forge.is_some();
    let prov_for_body = provider.clone();
    let forge_for_body = plugin_forge;
    let body = dynamic(move || {
        let prov = prov_for_body.clone();
        let name = forge_for_body.as_ref().map(|f| f.name.clone()).unwrap_or_else(|| provider_display_name(&prov));
        if allow_api_key && (st.using_api_key() || !can_oauth) {
            let prov_submit = prov.clone();
            let submit = move || st.save_connector_key(prov_submit.clone(), true);
            let submit_nav = submit.clone();
            let submit_enter = submit.clone();
            let switch_label = if ready {
                Tr("settings.connectors.switch_browser")
            } else {
                Tr("settings.connectors.switch_sign_in_app")
            };
            let field_label = if forge_for_body.is_some() {
                tr_args_string("settings.connectors.access_token_from", &[("name", &name)])
            } else {
                api_key_label(&prov)
            };
            let field_placeholder = if forge_for_body.is_some() {
                tr_string("settings.connectors.key_placeholder.access_token")
            } else {
                api_key_placeholder(&prov)
            };
            let mut col =
                view().p_4().gap_4().child(note(api_key_hint(&prov).unwrap_or_else(|| {
                    tr_args_string("settings.connectors.api_key_hint_default", &[("name", &name)])
                })));
            if let Some(key_url) = key_page {
                let open = move || {
                    drop(open_url(key_url.to_owned()));
                };
                let name_open = name.clone();
                col = col.child(
                    view().flex_row().child(
                        icon_text_button(Variant::Default, Size::Sm, Icon::External, move || {
                            tr_args("settings.connectors.open_service", &[("name", &name_open)])
                        })
                        .on_press(open)
                        .nav_focus_in_trap(0, 110, false, move || {
                            open();
                            true
                        }),
                    ),
                );
            }
            col = col.child(labeled(
                SharedString::from(field_label.clone()),
                st.key_input(field_placeholder, SharedString::from(field_label), submit_enter)
                    .test_id("connectors-oauth-key"),
            ));
            if can_oauth && (ready || console.is_some()) {
                col = col.child(
                    view().flex_row().child(
                        icon_text_button(Variant::Ghost, Size::Xs, Icon::ChevronRight, switch_label)
                            .test_id("connectors-oauth-use-app")
                            .on_press(move || st.set_use_api_key(false))
                            .nav_focus_in_trap(0, 150, false, move || {
                                st.set_use_api_key(false);
                                true
                            }),
                    ),
                );
            }
            return col
                .child(st.error_line())
                .child(
                    view().flex_row().justify_end().items_center().child(
                        button(Variant::Primary, Size::Md, move || {
                            if st.busy.get() { tr("common.checking") } else { tr("common.connect") }
                        })
                        .test_id("connectors-oauth-key-submit")
                        .disabled(move || st.busy.get())
                        .on_press(submit)
                        .nav_focus_in_trap(0, 210, false, move || {
                            submit_nav();
                            true
                        }),
                    ),
                )
                .into_element();
        }
        let perms = permissions_for_provider(&prov);
        let show_fields = !ready || st.show_custom_app_fields().get();
        let mut col = view().p_4().gap_4();

        if !ready {
            let open = move || {
                if let Some(url) = console {
                    drop(open_url(url.to_owned()));
                }
            };
            let name_note = name.clone();
            let name_dev = name.clone();
            let mut setup = view()
                .gap_2()
                .child(note(move || tr_args("settings.connectors.own_app.setup_note", &[("name", &name_note)])));
            if console.is_some() {
                setup = setup.child(
                    view().flex_row().child(
                        icon_text_button(Variant::Default, Size::Sm, Icon::External, move || {
                            tr_args("settings.connectors.own_app.open_dev_site", &[("name", &name_dev)])
                        })
                        .on_press(open)
                        .nav_focus_in_trap(0, 110, false, move || {
                            open();
                            true
                        }),
                    ),
                );
            }
            col = col.child(setup);
        }

        if !perms.is_empty() {
            let mut list = view()
                .gap_1p5()
                .child(label(Tr("settings.connectors.what_access"), Type::Micro).font_weight(FontWeight::MEDIUM));
            for opt in perms {
                let scope_str = opt.scope;
                let checked = move || st.has_scope(scope_str);
                let on_change = move |on: bool| st.set_scope(scope_str, on);
                list = list.child(check_option(tr_or_literal(opt.label), checked, on_change));
            }
            col = col.child(list);
        } else if ready {
            let name_note = name.clone();
            col = col.child(note(move || tr_args("settings.connectors.browser_sign_in_note", &[("name", &name_note)])));
        }

        if ready {
            let toggle_text = if show_fields {
                Tr("settings.connectors.own_app.use_builtin")
            } else {
                Tr("settings.connectors.own_app.use_mine")
            };
            let chevron = if show_fields { Icon::ChevronDown } else { Icon::ChevronRight };
            col = col.child(
                view().flex_row().child(
                    icon_text_button(Variant::Ghost, Size::Xs, chevron, toggle_text)
                        .on_press(move || st.toggle_custom_app_fields())
                        .nav_focus_in_trap(0, 150, false, move || {
                            st.toggle_custom_app_fields();
                            true
                        }),
                ),
            );
        }
        if show_fields {
            col = col.child(own_app_fields(st));
        }
        if allow_api_key {
            col = col.child(
                view().flex_row().child(
                    icon_text_button(
                        Variant::Ghost,
                        Size::Xs,
                        Icon::ChevronRight,
                        Tr("settings.connectors.switch_api_key"),
                    )
                    .test_id("connectors-oauth-use-key")
                    .on_press(move || st.set_use_api_key(true))
                    .nav_focus_in_trap(0, 155, false, move || {
                        st.set_use_api_key(true);
                        true
                    }),
                ),
            );
        }
        col = col.child(st.error_line());

        let prov_submit = prov.clone();
        let submit = move || {
            let scopes: Vec<String> = st.selected_scopes();
            let save_app = !ready || st.show_custom_app_fields().get_untracked();
            st.start_oauth(prov_submit.clone(), scopes, save_app);
        };
        let submit_nav = submit.clone();
        let actions = view().flex_row().justify_end().items_center().child(
            button(Variant::Primary, Size::Md, move || {
                if st.busy.get() {
                    tr("settings.connectors.opening")
                } else {
                    tr("settings.connectors.continue_browser")
                }
            })
            .test_id("connectors-oauth-continue")
            .disabled(move || st.busy.get())
            .on_press(submit)
            .nav_focus_in_trap(0, 210, false, move || {
                submit_nav();
                true
            }),
        );
        col.child(actions).into_element()
    });
    dialog_frame(title, "", move || st.close_modal(), body)
}

pub(super) fn custom_modal(st: ConnectorsState) -> AnyElement {
    let body = dynamic(move || {
        let show_more = st.showing_advanced_urls();
        let chevron = if show_more { Icon::ChevronDown } else { Icon::ChevronRight };
        let submit = move || {
            let raw_name = st.custom_name_draft().get_untracked().trim().to_ascii_lowercase();
            let id: String = raw_name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
                .collect::<String>()
                .trim_matches('-')
                .to_owned();
            if id.is_empty() {
                st.fail(&tr_string("settings.connectors.error.enter_name"));
                return;
            }
            if st.auth_url_draft().get_untracked().trim().is_empty()
                || st.token_url_draft().get_untracked().trim().is_empty()
            {
                st.reveal_advanced_urls();
                st.fail(&tr_string("settings.connectors.error.fill_urls"));
                return;
            }
            st.start_oauth(id, Vec::new(), true);
        };

        let mut col = view()
            .p_4()
            .gap_3()
            .child(note(Tr("settings.connectors.custom.about")))
            .child(labeled(
                Tr("common.name"),
                settings_input(Tr("settings.connectors.custom.name_placeholder"), tr("common.name"), false)
                    .value(move || st.custom_name_draft().get())
                    .on_change(move |v: &str| st.custom_name_draft().set(v.to_owned())),
            ))
            .child(labeled(
                Tr("settings.connectors.custom.service_address"),
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        settings_input("sso.company.com", tr("settings.connectors.custom.service_address"), false)
                            .auto_capitalize(AutoCapitalize::None)
                            .auto_correct(false)
                            .value(move || st.issuer_draft().get())
                            .on_change(move |v: &str| st.issuer_draft().set(v.to_owned())),
                    )
                    .child(
                        button(Variant::Default, Size::Md, move || {
                            if st.discover_busy.get() {
                                tr("settings.connectors.custom.looking")
                            } else {
                                tr("settings.connectors.custom.find_details")
                            }
                        })
                        .disabled(move || st.discover_busy.get())
                        .on_press(move || st.discover_custom_oauth())
                        .nav_focus_in_trap(0, 130, false, move || {
                            st.discover_custom_oauth();
                            true
                        }),
                    ),
            ))
            .child(own_app_fields(st))
            .child(
                view().flex_row().child(
                    icon_text_button(Variant::Ghost, Size::Xs, chevron, Tr("settings.connectors.custom.more_options"))
                        .on_press(move || st.toggle_advanced_urls())
                        .nav_focus_in_trap(0, 170, false, move || {
                            st.toggle_advanced_urls();
                            true
                        }),
                ),
            );
        if show_more {
            col = col
                .child(labeled(
                    Tr("settings.connectors.custom.auth_url"),
                    settings_input("https://\u{2026}/authorize", tr("settings.connectors.custom.auth_url"), false)
                        .auto_capitalize(AutoCapitalize::None)
                        .auto_correct(false)
                        .value(move || st.auth_url_draft().get())
                        .on_change(move |v: &str| st.auth_url_draft().set(v.to_owned())),
                ))
                .child(labeled(
                    Tr("settings.connectors.custom.token_url"),
                    settings_input("https://\u{2026}/token", tr("settings.connectors.custom.token_url"), false)
                        .auto_capitalize(AutoCapitalize::None)
                        .auto_correct(false)
                        .value(move || st.token_url_draft().get())
                        .on_change(move |v: &str| st.token_url_draft().set(v.to_owned())),
                ));
        }
        col.child(st.error_line())
            .child(
                view().flex_row().justify_end().items_center().child(
                    button(Variant::Primary, Size::Md, move || {
                        if st.busy.get() {
                            tr("settings.connectors.opening")
                        } else {
                            tr("settings.connectors.custom.save_continue")
                        }
                    })
                    .disabled(move || st.busy.get())
                    .on_press(submit)
                    .nav_focus_in_trap(0, 210, false, move || {
                        submit();
                        true
                    }),
                ),
            )
            .into_element()
    });
    dialog_frame(tr("settings.connectors.custom.title"), "", move || st.close_modal(), body)
}
