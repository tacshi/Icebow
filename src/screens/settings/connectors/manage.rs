//! Dialogs that manage or disconnect an account that is already connected.

use icebow_proto::ForgeKind;
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    ui::{Icon, NavFocusable, Size, Variant, button, dialog_frame, icon_text_button, note, row_button},
};

use super::catalog::{
    api_key_hint, api_key_placeholder, api_key_url, forge_approval_url, forge_for_provider, forge_key_hint,
    forge_key_placeholder, forge_label, plain_scope_summary, provider_display_name,
};
use super::fleet::{merged_accounts, merged_forges, plugin_forge_for_provider, waiting_text};
use super::{ConnectorsState, Modal, forge_who, labeled, needs_sign_in};

/// Sign out of GitHub: one quiet button, then a confirmation that says what else loses access.
pub(super) fn github_sign_out(st: ConnectorsState) -> AnyElement {
    dynamic(move || {
        if !st.is_confirming_disconnect() {
            let ask = move || {
                st.clear_error();
                st.set_confirming_disconnect(true);
            };
            return view()
                .flex_row()
                .child(
                    row_button(Tr("settings.connectors.sign_out_ellipsis"), true)
                        .test_id("connectors-github-sign-out")
                        .on_press(ask)
                        .nav_focus_in_trap(0, 220, false, move || {
                            ask();
                            true
                        }),
                )
                .into_element();
        }
        let back = move || {
            st.set_confirming_disconnect(false);
            st.clear_error();
        };
        let confirm = move || st.sign_out_github();
        view()
            .gap_3()
            .child(note(Tr("settings.connectors.github.sign_out_confirm")))
            .child(st.error_line())
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .child(button(Variant::Default, Size::Sm, Tr("common.cancel")).on_press(back).nav_focus_in_trap(
                        0,
                        220,
                        false,
                        move || {
                            back();
                            true
                        },
                    ))
                    .child(
                        row_button(
                            move || {
                                if st.busy.get() {
                                    tr("settings.network.ts.signing_out")
                                } else {
                                    tr("common.sign_out")
                                }
                            },
                            true,
                        )
                        .test_id("connectors-github-confirm-sign-out")
                        .disabled(move || st.busy.get())
                        .on_press(confirm)
                        .nav_focus_in_trap(0, 230, false, move || {
                            confirm();
                            true
                        }),
                    ),
            )
            .into_element()
    })
    .into_element()
}

/// Inline confirmation step: disconnecting removes the account from every paired computer.
pub(super) fn disconnect_confirm(st: ConnectorsState, on_confirm: impl Fn() + Clone + 'static) -> View {
    let confirm_nav = on_confirm.clone();
    let back = move || {
        st.set_confirming_disconnect(false);
        st.clear_error();
    };
    view().gap_3().child(note(Tr("settings.connectors.disconnect_confirm_note"))).child(st.error_line()).child(
        view()
            .flex_row()
            .justify_end()
            .items_center()
            .gap_2()
            .child(button(Variant::Default, Size::Sm, Tr("common.cancel")).on_press(back).nav_focus_in_trap(
                0,
                180,
                false,
                move || {
                    back();
                    true
                },
            ))
            .child(
                row_button(
                    move || {
                        if st.busy.get() {
                            tr("settings.connectors.disconnecting")
                        } else {
                            tr("settings.connectors.disconnect_everywhere")
                        }
                    },
                    true,
                )
                .test_id("connectors-confirm-disconnect")
                .disabled(move || st.busy.get())
                .on_press(on_confirm)
                .nav_focus_in_trap(0, 190, false, move || {
                    confirm_nav();
                    true
                }),
            ),
    )
}

pub(super) fn manage_forge_modal(st: ConnectorsState, kind: ForgeKind, host: String) -> AnyElement {
    let title = forge_label(kind);
    let title_for_body = title.clone();
    let entry_now = {
        let host = host.clone();
        move || merged_forges(st.desk).into_iter().find(|f| f.kind == kind && f.host == host)
    };
    let who = {
        let entry_now = entry_now.clone();
        move || SharedString::from(entry_now().map(|f| forge_who(kind, &f.host, &f.account)).unwrap_or_default())
    };
    let host_for_body = host;
    let body = dynamic(move || {
        let host = host_for_body.clone();
        let title = title_for_body.clone();
        let Some(entry) = entry_now() else {
            return view().p_4().child(note(Tr("settings.connectors.removed"))).into_element();
        };
        let needs_key = !entry.syncing && !entry.configured_on_primary;
        let mut col = view().p_4().gap_3();

        if st.is_confirming_disconnect() {
            let host_remove = host.clone();
            return col
                .child(disconnect_confirm(st, move || st.remove_forge(kind, host_remove.clone())))
                .into_element();
        }

        if st.is_replacing_key() {
            let host_update = host.clone();
            let submit = move || st.save_forge(kind, host_update.clone(), false);
            let submit_nav = submit.clone();
            let submit_enter = submit.clone();
            let open_host = host.clone();
            let open = move || {
                if let Some(url) = forge_approval_url(kind, &open_host) {
                    drop(open_url(url));
                }
            };
            let open_nav = open.clone();
            let cancel = move || st.cancel_replacing_key();
            let title_open = title.clone();
            return col
                .child(note(forge_key_hint(kind, &title)))
                .child(
                    view().flex_row().child(
                        icon_text_button(Variant::Default, Size::Sm, Icon::External, move || {
                            tr_args("settings.connectors.open_service", &[("name", &title_open)])
                        })
                        .on_press(open)
                        .nav_focus_in_trap(0, 150, false, move || {
                            open_nav();
                            true
                        }),
                    ),
                )
                .child(st.key_input(
                    forge_key_placeholder(kind),
                    tr("settings.connectors.new_access_token"),
                    submit_enter,
                ))
                .child(st.error_line())
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            button(Variant::Default, Size::Sm, Tr("common.cancel")).on_press(cancel).nav_focus_in_trap(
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
                            button(Variant::Primary, Size::Sm, move || {
                                if st.busy.get() { tr("common.checking") } else { tr("settings.connectors.save_key") }
                            })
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

        if entry.syncing {
            col = col.child(note(tr_args("settings.connectors.syncing_key", &[("waiting", &waiting_text(st.desk))])));
        } else if needs_key {
            col = col.child(note(Tr("settings.connectors.missing_key")));
        }
        let replace = move || {
            st.start_replacing_key();
        };
        let ask = move || {
            st.clear_error();
            st.set_confirming_disconnect(true);
        };
        col.child(st.error_line())
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        row_button(Tr("settings.connectors.disconnect_ellipsis"), true)
                            .on_press(ask)
                            .nav_focus_in_trap(0, 180, false, move || {
                                ask();
                                true
                            }),
                    )
                    .child(
                        button(
                            if needs_key { Variant::Primary } else { Variant::Default },
                            Size::Sm,
                            if needs_key {
                                Tr("settings.connectors.add_key")
                            } else {
                                Tr("settings.connectors.replace_key")
                            },
                        )
                        .on_press(replace)
                        .nav_focus_in_trap(0, 190, false, move || {
                            replace();
                            true
                        }),
                    ),
            )
            .into_element()
    });
    dialog_frame(title, who, move || st.close_modal(), body)
}

pub(super) fn manage_oauth_modal(st: ConnectorsState, id: String) -> AnyElement {
    let acc_now = untracked(|| merged_accounts(st.desk)).into_iter().find(|a| a.id == id);
    let (title, who) = acc_now
        .map(|a| {
            let display = untracked(|| plugin_forge_for_provider(st.desk, &a.provider))
                .map(|f| f.name)
                .unwrap_or_else(|| provider_display_name(&a.provider));
            (display, SharedString::from(a.label))
        })
        .unwrap_or_else(|| (tr_string("settings.agents.account.title"), SharedString::default()));
    let id_for_body = id;
    let body = dynamic(move || {
        let id = id_for_body.clone();
        let Some(acc) = merged_accounts(st.desk).into_iter().find(|a| a.id == id) else {
            return view().p_4().child(note(Tr("settings.connectors.account_disconnected"))).into_element();
        };
        let name = plugin_forge_for_provider(st.desk, &acc.provider)
            .map(|f| f.name)
            .unwrap_or_else(|| provider_display_name(&acc.provider));
        let mut col = view().p_4().gap_3();
        if st.is_confirming_disconnect() {
            let id_remove = acc.id.clone();
            return col.child(disconnect_confirm(st, move || st.remove_account(id_remove.clone()))).into_element();
        }
        if acc.credential.is_api_key() && st.is_replacing_key() {
            let prov_update = acc.provider.clone();
            let submit = move || st.save_connector_key(prov_update.clone(), false);
            let submit_nav = submit.clone();
            let submit_enter = submit.clone();
            let key_page = api_key_url(&acc.provider);
            let cancel = move || st.cancel_replacing_key();
            let name_open = name.clone();
            let mut form = col
                .child(note(api_key_hint(&acc.provider).unwrap_or_else(|| {
                    tr_args_string("settings.connectors.api_key_hint_replace", &[("name", &name)])
                })));
            if let Some(url) = key_page {
                let open = move || {
                    drop(open_url(url.to_owned()));
                };
                form = form.child(
                    view().flex_row().child(
                        icon_text_button(Variant::Default, Size::Sm, Icon::External, move || {
                            tr_args("settings.connectors.open_service", &[("name", &name_open)])
                        })
                        .on_press(open)
                        .nav_focus_in_trap(0, 150, false, move || {
                            open();
                            true
                        }),
                    ),
                );
            }
            return form
                .child(st.key_input(
                    api_key_placeholder(&acc.provider),
                    tr("settings.connectors.new_api_key"),
                    submit_enter,
                ))
                .child(st.error_line())
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            button(Variant::Default, Size::Sm, Tr("common.cancel")).on_press(cancel).nav_focus_in_trap(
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
                            button(Variant::Primary, Size::Sm, move || {
                                if st.busy.get() { tr("common.checking") } else { tr("settings.connectors.save_key") }
                            })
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

        let needs_reauth = needs_sign_in(&acc);
        if needs_reauth {
            col = col.child(note(tr_args("settings.connectors.needs_reauth", &[("name", &name)])));
        } else if acc.syncing {
            col =
                col.child(note(tr_args("settings.connectors.syncing_sign_in", &[("waiting", &waiting_text(st.desk))])));
        }
        if acc.credential.is_api_key() {
            col = col.child(labeled(
                Tr("settings.connectors.access_label"),
                note(Tr("settings.connectors.key_label.default")),
            ));
        } else {
            let summary = Some(plain_scope_summary(&acc.provider, &acc.scopes)).filter(|s| !s.is_empty());
            let access: Vec<_> = summary.into_iter().chain(acc.scope_warnings.clone()).map(note).collect();
            if !access.is_empty() {
                col = col.child(labeled(Tr("settings.connectors.access_label"), view().gap_1().children(access)));
            }
        }

        let is_key = acc.credential.is_api_key();
        let reconnect_to = match forge_for_provider(&acc.provider) {
            Some(kind) => Modal::ConnectForge { kind, self_hosted: false },
            None => Modal::ConnectOAuth { provider: acc.provider.clone() },
        };
        let reconnect_nav = reconnect_to.clone();
        let ask = move || {
            st.clear_error();
            st.set_confirming_disconnect(true);
        };
        let primary_action = if is_key {
            button(
                if needs_reauth { Variant::Primary } else { Variant::Default },
                Size::Sm,
                Tr("settings.connectors.replace_key"),
            )
            .on_press(move || st.start_replacing_key())
            .nav_focus_in_trap(0, 190, false, move || {
                st.start_replacing_key();
                true
            })
        } else {
            button(
                if needs_reauth { Variant::Primary } else { Variant::Default },
                Size::Sm,
                Tr("settings.connectors.reconnect_ellipsis"),
            )
            .on_press(move || st.open_modal(reconnect_to.clone()))
            .nav_focus_in_trap(0, 190, false, move || {
                st.open_modal(reconnect_nav.clone());
                true
            })
        };
        col.child(st.error_line())
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        row_button(Tr("settings.connectors.disconnect_ellipsis"), true)
                            .on_press(ask)
                            .nav_focus_in_trap(0, 180, false, move || {
                                ask();
                                true
                            }),
                    )
                    .child(primary_action),
            )
            .into_element()
    });
    dialog_frame(title, who, move || st.close_modal(), body)
}
