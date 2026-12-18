//! Dialogs that manage or disconnect an account that is already connected.

use icebow_proto::ForgeKind;
use nsh_core::prelude::*;

use crate::ui::{Icon, NavFocusable, Size, Variant, button, dialog_frame, icon_text_button, note, row_button};

use super::catalog::{
    api_key_hint, api_key_placeholder, api_key_url, forge_approval_url, forge_for_provider, forge_key_hint,
    forge_key_placeholder, forge_label, plain_scope_summary, provider_display_name,
};
use super::fleet::{merged_accounts, merged_forges, waiting_text};
use super::{ConnectorsState, Modal, forge_who, labeled, needs_sign_in};

/// Sign out of GitHub: one quiet button, then a confirmation that says what else loses access.
pub(super) fn github_sign_out(st: ConnectorsState) -> AnyElement {
    dynamic(move || {
        if !st.confirming_disconnect.get() {
            let ask = move || {
                st.clear_error();
                st.confirming_disconnect.set(true);
            };
            return view()
                .flex_row()
                .child(
                    row_button("Sign out\u{2026}", true)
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
            st.confirming_disconnect.set(false);
            st.clear_error();
        };
        let confirm = move || st.sign_out_github();
        view()
            .gap_3()
            .child(note(
                "This signs GitHub CLI out on this computer, so Git and other tools here that use it lose access too.",
            ))
            .child(st.error_line())
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .child(button(Variant::Default, Size::Sm, "Cancel").on_press(back).nav_focus_in_trap(
                        0,
                        220,
                        false,
                        move || {
                            back();
                            true
                        },
                    ))
                    .child(
                        row_button(move || if st.busy.get() { "Signing out\u{2026}" } else { "Sign out" }, true)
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
        st.confirming_disconnect.set(false);
        st.clear_error();
    };
    view()
        .gap_3()
        .child(note("This removes the connection from all your paired computers."))
        .child(st.error_line())
        .child(
            view()
                .flex_row()
                .justify_end()
                .items_center()
                .gap_2()
                .child(button(Variant::Default, Size::Sm, "Cancel").on_press(back).nav_focus_in_trap(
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
                        move || if st.busy.get() { "Disconnecting\u{2026}" } else { "Disconnect everywhere" },
                        true,
                    )
                    .test_id("connectors-confirm-disconnect")
                    .disabled(move || st.busy.get())
                    .on_press(move || on_confirm())
                    .nav_focus_in_trap(0, 190, false, move || {
                        confirm_nav();
                        true
                    }),
                ),
        )
}

pub(super) fn manage_forge_modal(st: ConnectorsState, kind: ForgeKind, host: String) -> AnyElement {
    let title = forge_label(kind);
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
        let Some(entry) = entry_now() else {
            return view().p_4().child(note("This connection has been removed.")).into_element();
        };
        let needs_key = !entry.syncing && !entry.configured_on_primary;
        let mut col = view().p_4().gap_3();

        if st.confirming_disconnect.get() {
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
                    let _ = open_url(url);
                }
            };
            let open_nav = open.clone();
            let cancel = move || st.cancel_replacing_key();
            return col
                .child(note(forge_key_hint(kind, title)))
                .child(
                    view().flex_row().child(
                        icon_text_button(Variant::Default, Size::Sm, Icon::External, format!("Open {title}"))
                            .on_press(open)
                            .nav_focus_in_trap(0, 150, false, move || {
                                open_nav();
                                true
                            }),
                    ),
                )
                .child(st.key_input(forge_key_placeholder(kind), "New access token", submit_enter))
                .child(st.error_line())
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(button(Variant::Default, Size::Sm, "Cancel").on_press(cancel).nav_focus_in_trap(
                            0,
                            200,
                            false,
                            move || {
                                cancel();
                                true
                            },
                        ))
                        .child(
                            button(Variant::Primary, Size::Sm, move || {
                                if st.busy.get() { "Checking\u{2026}" } else { "Save key" }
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
            col = col.child(note(format!("{} to sync the key.", waiting_text(st.desk))));
        } else if needs_key {
            col = col.child(note("The key is missing here. Add it again to keep using this connection."));
        }
        let replace = move || {
            st.start_replacing_key();
        };
        let ask = move || {
            st.clear_error();
            st.confirming_disconnect.set(true);
        };
        col.child(st.error_line())
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(row_button("Disconnect\u{2026}", true).on_press(ask).nav_focus_in_trap(
                        0,
                        180,
                        false,
                        move || {
                            ask();
                            true
                        },
                    ))
                    .child(
                        button(
                            if needs_key { Variant::Primary } else { Variant::Default },
                            Size::Sm,
                            if needs_key { "Add key" } else { "Replace key" },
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
        .map(|a| (provider_display_name(&a.provider), SharedString::from(a.label)))
        .unwrap_or_else(|| ("Account".to_owned(), SharedString::default()));
    let id_for_body = id;
    let body = dynamic(move || {
        let id = id_for_body.clone();
        let Some(acc) = merged_accounts(st.desk).into_iter().find(|a| a.id == id) else {
            return view().p_4().child(note("This account has been disconnected.")).into_element();
        };
        let name = provider_display_name(&acc.provider);
        let mut col = view().p_4().gap_3();
        if st.confirming_disconnect.get() {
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
            let mut form = col.child(note(
                api_key_hint(&acc.provider)
                    .map_or_else(|| format!("Create a personal API key in {name}, then paste it here."), str::to_owned),
            ));
            if let Some(url) = key_page {
                let open = move || {
                    let _ = open_url(url.to_owned());
                };
                form = form.child(
                    view().flex_row().child(
                        icon_text_button(Variant::Default, Size::Sm, Icon::External, format!("Open {name}"))
                            .on_press(open)
                            .nav_focus_in_trap(0, 150, false, move || {
                                open();
                                true
                            }),
                    ),
                );
            }
            return form
                .child(st.key_input(api_key_placeholder(&acc.provider), "New API key", submit_enter))
                .child(st.error_line())
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(button(Variant::Default, Size::Sm, "Cancel").on_press(cancel).nav_focus_in_trap(
                            0,
                            200,
                            false,
                            move || {
                                cancel();
                                true
                            },
                        ))
                        .child(
                            button(Variant::Primary, Size::Sm, move || {
                                if st.busy.get() { "Checking\u{2026}" } else { "Save key" }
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
            col = col.child(note(format!("{name} needs you to sign in again.")));
        } else if acc.syncing {
            col = col.child(note(format!("{} to sync the sign-in.", waiting_text(st.desk))));
        }
        if acc.credential.is_api_key() {
            col = col.child(labeled("Access", note("Personal API key")));
        } else {
            let summary = Some(plain_scope_summary(&acc.provider, &acc.scopes)).filter(|s| !s.is_empty());
            let access: Vec<_> = summary.into_iter().chain(acc.scope_warnings.clone()).map(note).collect();
            if !access.is_empty() {
                col = col.child(labeled("Access", view().gap_1().children(access)));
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
            st.confirming_disconnect.set(true);
        };
        let primary_action = if is_key {
            button(if needs_reauth { Variant::Primary } else { Variant::Default }, Size::Sm, "Replace key")
                .on_press(move || st.start_replacing_key())
                .nav_focus_in_trap(0, 190, false, move || {
                    st.start_replacing_key();
                    true
                })
        } else {
            button(if needs_reauth { Variant::Primary } else { Variant::Default }, Size::Sm, "Reconnect\u{2026}")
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
                    .child(row_button("Disconnect\u{2026}", true).on_press(ask).nav_focus_in_trap(
                        0,
                        180,
                        false,
                        move || {
                            ask();
                            true
                        },
                    ))
                    .child(primary_action),
            )
            .into_element()
    });
    dialog_frame(title, who, move || st.close_modal(), body)
}
