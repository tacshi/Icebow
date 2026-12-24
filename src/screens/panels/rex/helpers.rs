//! Small helpers shared across `create`, `split`, and `view` without introducing sibling cycles.

use std::rc::Rc;

use icebow_proto::RexPaneSnapshot;
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{RexPaneRow, RexTarget};
use crate::{
    desk::Desk,
    i18n::{Tr, tr, tr_args},
    keybindings::{NavZone, focus_scope},
    ui::{NavFocusable, STRONG, Size, Type, Variant, button, icon, label, mono},
};

pub(super) fn empty_state_with_action(
    says: impl Into<SharedString>,
    action_title: impl IntoReactive<SharedString> + 'static,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let says: SharedString = says.into();
    let urls: Vec<String> =
        icebow_proto::extract_https_urls(&says).into_iter().filter(|u| crate::ui::is_safe_http_url(u)).collect();
    let on_press = Rc::new(on_press);
    let on_press_nav = Rc::clone(&on_press);

    let url_controls = (!urls.is_empty()).then(|| {
        if urls.len() == 1 {
            let u = urls[0].clone();
            let u_nav = u.clone();
            view()
                .items_center()
                .gap_1p5()
                .child(
                    button(Variant::Primary, Size::Sm, crate::i18n::tr("common.open"))
                        .test_id("rex-pane-error-open-url")
                        .on_press(move || {
                            drop(open_url(u.clone()));
                        })
                        .nav_focus_in_scope(2, 5, true, move || {
                            drop(open_url(u_nav.clone()));
                            true
                        }),
                )
                .into_element()
        } else {
            view()
                .flex_row()
                .flex_wrap()
                .justify_center()
                .gap_1p5()
                .children(urls.into_iter().enumerate().map(|(idx, u)| {
                    let text = SharedString::from(u.clone());
                    button(Variant::Default, Size::Xs, text).test_id(&format!("rex-pane-error-url-{idx}")).on_press(
                        move || {
                            drop(open_url(u.clone()));
                        },
                    )
                }))
                .into_element()
        }
    });

    view()
        .flex_1()
        .py_8()
        .px_6()
        .gap_3()
        .items_center()
        .justify_center()
        .child(
            label(move || says.clone(), Type::Meta).text_center().text_pretty().text_color(crate::ui::paint::MUTED_FG),
        )
        .child(url_controls)
        .child(button(Variant::Default, Size::Sm, action_title).on_press(move || on_press()).nav_focus_in_scope(
            2,
            10,
            true,
            move || {
                on_press_nav();
                true
            },
        ))
        .into_element()
}

pub(super) fn pane_shows_continue_button(
    target: &RexTarget,
    active_pane: Option<&RexPaneRow>,
    snapshot: Option<&RexPaneSnapshot>,
) -> bool {
    if let Some(row) = active_pane {
        return icebow_proto::is_rex_agent_pane(
            row.title.as_deref(),
            Some(row.target.block_label.as_str()),
            row.program_state.as_deref(),
            row.program_kind.as_deref(),
        );
    }
    if let Some(snap) = snapshot {
        let block_label =
            if snap.block_label.is_empty() { target.block_label.as_str() } else { snap.block_label.as_str() };
        return icebow_proto::is_rex_agent_pane(
            snap.title.as_deref(),
            Some(block_label),
            snap.program_state.as_deref(),
            snap.program_kind.as_deref(),
        );
    }
    icebow_proto::is_rex_agent_pane(None, Some(target.block_label.as_str()), None, None)
}

/// Modal confirmation dialog shown whenever a `rex://pair` deep link or QR scan requests adding a
/// Rex server, displaying every address Icebow will connect/SSH to before any connection is made.
pub(in crate::screens) fn rex_pair_confirm_overlay(desk: Desk) -> impl IntoElement {
    dynamic(move || {
        let (target, pair) = desk.pending_rex_pair()?;
        let server_name = pair.name.clone().unwrap_or_else(|| pair.host.clone());
        let primary_addr = match pair.port {
            Some(p) if p != icebow_proto::DEFAULT_REX_PORT && !pair.host.contains("://") => {
                format!("{}:{p}", pair.host)
            }
            _ => pair.host.clone(),
        };
        let mut addresses = vec![primary_addr];
        addresses.extend(pair.endpoints.clone());
        let target_note = target.elsewhere().then(|| {
            let computer = target.computer_name();
            tr_args("settings.network.rex.pair_confirm_on_computer", &[("computer", &computer)])
        });
        let suggested = pair.icon.as_deref().unwrap_or_else(|| {
            icebow_proto::suggest_rex_host_icon(
                &pair.host,
                &server_name,
                icebow_proto::rex_endpoint_is_local(&pair.host),
            )
        });
        let glyph = crate::screens::rex_host_icon(Some(suggested));

        Some(focus_scope(
            NavZone::Sidebar,
            || true,
            true,
            Some(Rc::new(move || {
                desk.dismiss_rex_pair();
                true
            })),
            move || {
                let addr_rows =
                    view().gap_1().p_2p5().rounded(crate::ui::paint::CORNER_MD).bg(crate::ui::paint::MUTED).children(
                        addresses.iter().enumerate().map(|(idx, addr)| {
                            let text = SharedString::from(addr.clone());
                            let tag = if idx == 0 {
                                tr("settings.network.rex.pair_primary_tag")
                            } else {
                                tr("settings.network.rex.pair_fallback_tag")
                            };
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    mono(move || text.clone(), Type::Micro)
                                        .font_weight(FontWeight::MEDIUM)
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate(),
                                )
                                .child(label(move || tag.clone(), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                        }),
                    );

                let card =
                    view()
                        .w_full()
                        .max_w(px(390.0))
                        .p_4()
                        .gap_3()
                        .rounded(crate::ui::paint::CORNER_LG)
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .bg(crate::ui::paint::POPOVER)
                        .text_color(crate::ui::paint::POPOVER_FG)
                        .shadow_lg()
                        .test_id("rex-pair-confirm-dialog")
                        .child(view().flex_row().items_center().gap_2().child(icon(glyph, 18.0)).child(
                            label(Tr("settings.network.rex.pair_confirm_title"), Type::Title).font_weight(STRONG),
                        ))
                        .child(
                            view()
                                .gap_0p5()
                                .child(label(SharedString::from(server_name.clone()), Type::Step).font_weight(STRONG))
                                .child(target_note.clone().map(|note| {
                                    label(move || note.clone(), Type::Micro).text_color(crate::ui::paint::MUTED_FG)
                                })),
                        )
                        .child(addr_rows)
                        .child(
                            label(Tr("settings.network.rex.pair_confirm_warning"), Type::Micro)
                                .text_pretty()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(
                            view()
                                .flex_row()
                                .justify_end()
                                .gap_2()
                                .pt_1()
                                .child(
                                    button(Variant::Default, Size::Sm, Tr("common.cancel"))
                                        .test_id("rex-pair-confirm-cancel")
                                        .on_press(move || desk.dismiss_rex_pair())
                                        .nav_focus_in_trap(1, 10, false, move || {
                                            desk.dismiss_rex_pair();
                                            true
                                        }),
                                )
                                .child(
                                    button(Variant::Primary, Size::Sm, Tr("settings.network.rex.add_server"))
                                        .test_id("rex-pair-confirm-add")
                                        .on_press(move || desk.confirm_rex_pair())
                                        .nav_focus_in_trap(2, 10, true, move || {
                                            desk.confirm_rex_pair();
                                            true
                                        }),
                                ),
                        );

                view()
                    .absolute()
                    .inset(px(0.0))
                    .z_index(25_000)
                    .px_4()
                    .items_center()
                    .justify_center()
                    .bg(|| theme().foreground.opacity(0.32))
                    .child(card)
            },
        ))
    })
}
