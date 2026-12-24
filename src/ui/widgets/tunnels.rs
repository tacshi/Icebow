//! Compact sidebar card showing active cross-computer localhost tunnels, matching `quota_strip`'s
//! card geometry so it sits harmoniously above it in the desktop sidebar footer.

use crate::i18n::{Tr, tr, tr_args};
use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    keybindings::NavZone,
    ui::{
        button::{NavFocusable, focus_ring, hint_on},
        icons::{Icon, icon},
        motion,
        status::broadcast_arcs,
        text::{STRONG, Type, label, mono},
        tokens::{self, Ink},
    },
};

/// One active tunnel row rendered inside [`tunnels_card`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelRow {
    pub key: SharedString,
    pub local: u16,
    pub remote: u16,
    pub host: SharedString,
    pub service: Option<SharedString>,
}

impl TunnelRow {
    /// Local port label shown inside the leading pill, e.g. `:8765`.
    pub fn port_label(&self) -> SharedString {
        SharedString::from(format!(":{}", self.local))
    }

    /// Destination subtitle beside the port pill:
    /// - Named dev server on matching port: `web · ROCKYPC`
    /// - Named dev server on remapped port: `web · ROCKYPC:5173`
    /// - Plain tunnel on matching port: `→ ROCKYPC`
    /// - Plain tunnel on remapped port: `→ ROCKYPC:5173`
    pub fn target_label(&self) -> SharedString {
        let remapped = self.local != self.remote;
        match (&self.service, remapped) {
            (Some(name), false) if !name.is_empty() => SharedString::from(format!("{name} \u{b7} {}", self.host)),
            (Some(name), true) if !name.is_empty() => {
                SharedString::from(format!("{name} \u{b7} {}:{}", self.host, self.remote))
            }
            (_, false) => SharedString::from(format!("\u{2192} {}", self.host)),
            (_, true) => SharedString::from(format!("\u{2192} {}:{}", self.host, self.remote)),
        }
    }

    /// Spoken label for the primary open-in-browser row action.
    pub fn open_spoken(&self) -> SharedString {
        match &self.service {
            Some(name) if !name.is_empty() => tr_args(
                "app.widgets_tunnels.open_name_on_host_at_localhost_port_port",
                &[("name", &name), ("host", &self.host), ("port", &self.local)],
            ),
            _ => tr_args(
                "app.widgets_tunnels.open_tunnel_to_host_at_localhost_port_po",
                &[("host", &self.host), ("port", &self.local)],
            ),
        }
    }

    /// Spoken label for the trailing stop-tunnel button.
    pub fn stop_spoken(&self) -> SharedString {
        tr_args("app.widgets_tunnels.stop_tunnel_on_port_port_to_host", &[("port", &self.local), ("host", &self.host)])
    }
}

/// Renders the sidebar `Tunnels` card when at least one tunnel is active.
///
/// Motion inventory:
/// - Card arrival: `motion::result_arrives()` (fades/glides in; instant under reduced motion).
/// - Live status: `broadcast_arcs(Ink::Success, 14.0)` (static graduated arcs under reduced motion).
/// - Row open / stop / stop-all controls: `motion::INSTANT` hover/active transitions with press scale.
pub fn tunnels_card(
    rows: impl Fn() -> Vec<TunnelRow> + Copy + 'static,
    on_open: impl Fn(&TunnelRow) + 'static,
    on_stop: impl Fn(&TunnelRow) + 'static,
    on_stop_all: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let on_open = Rc::new(on_open);
    let on_stop = Rc::new(on_stop);
    when(
        move || !rows().is_empty(),
        move || {
            let arrives = motion().entering(motion::result_arrives());
            let scale = motion::press_scale(false);
            let count = move || SharedString::from(rows().len().to_string());
            let stop_all = when(
                move || rows().len() > 1,
                move || {
                    nsh_base::button()
                        .h(px(20.0))
                        .px_1p5()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .text_color(crate::ui::paint::MUTED_FG)
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(|| tokens::ink(Ink::DangerWash)).text_color(crate::ui::paint::DESTRUCTIVE))
                        .active(move |s| {
                            s.bg(|| tokens::ink(Ink::DangerWash)).text_color(crate::ui::paint::DESTRUCTIVE).scale(scale)
                        })
                        .focus_visible(focus_ring)
                        .accessibility_label(tr("app.widgets_tunnels.stop_all_active_tunnels"))
                        .on_press(on_stop_all)
                        .nav_focus_scoped(NavZone::Sidebar, 5, 10, false, move || {
                            on_stop_all();
                            true
                        })
                        .test_id("stop-all-tunnels")
                        .child(label(Tr("app.widgets_tunnels.stop_all"), Type::Micro).font_weight(FontWeight::MEDIUM))
                },
            );

            let header = view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .border_b(px(1.0))
                .border_color(crate::ui::paint::BORDER)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .child(broadcast_arcs(Ink::Success, 14.0))
                        .child(
                            label(Tr("app.widgets_tunnels.tunnels"), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .child(label(count, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG)),
                )
                .child(stop_all);

            let on_open = on_open.clone();
            let on_stop = on_stop.clone();
            let list = each(
                rows,
                |row: &TunnelRow| row.key.clone(),
                move |entry, _| {
                    let on_open = on_open.clone();
                    let on_stop = on_stop.clone();
                    let port = move || entry.with(TunnelRow::port_label);
                    let target = move || entry.with(TunnelRow::target_label);
                    let has_service = move || entry.with(|r| r.service.as_deref().is_some_and(|s| !s.is_empty()));
                    let open_spoken = move || Some(entry.with(TunnelRow::open_spoken));
                    let stop_spoken = move || Some(entry.with(TunnelRow::stop_spoken));

                    let port_badge = view()
                        .px_1p5()
                        .py_0p5()
                        .flex_shrink_0()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .bg(crate::ui::paint::MUTED)
                        .child(
                            mono(port, Type::Micro)
                                .tabular_nums()
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::FOREGROUND),
                        );

                    let on_open_nav = on_open.clone();
                    let on_stop_nav = on_stop.clone();
                    let open_row = nsh_base::button()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(30.0))
                        .px_1p5()
                        .py_1()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
                        .active(move |s| s.bg(crate::ui::paint::MUTED).scale(scale))
                        .focus_visible(focus_ring)
                        .accessibility_label(open_spoken)
                        .on_press(move || entry.with_untracked(|row| on_open(row)))
                        .nav_focus_scoped(NavZone::Sidebar, 6, 10, false, move || {
                            entry.with_untracked(|row| on_open_nav(row));
                            true
                        })
                        .child(port_badge)
                        .child(label(target, Type::Meta).flex_1().min_w(px(0.0)).number_of_lines(1).style_with(
                            move |s| {
                                if has_service() {
                                    s.text_color(crate::ui::paint::FOREGROUND)
                                } else {
                                    s.text_color(crate::ui::paint::MUTED_FG)
                                }
                            },
                        ))
                        .child(
                            view()
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG)
                                .child(icon(Icon::External, 12.0)),
                        );

                    let stop_btn = nsh_base::button()
                        .size(px(24.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .text_color(crate::ui::paint::MUTED_FG)
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(|| tokens::ink(Ink::DangerWash)).text_color(crate::ui::paint::DESTRUCTIVE))
                        .active(move |s| {
                            s.bg(|| tokens::ink(Ink::DangerWash)).text_color(crate::ui::paint::DESTRUCTIVE).scale(scale)
                        })
                        .focus_visible(focus_ring)
                        .accessibility_label(stop_spoken)
                        .on_press(move || entry.with_untracked(|row| on_stop(row)))
                        .nav_focus_scoped(NavZone::Sidebar, 6, 20, false, move || {
                            entry.with_untracked(|row| on_stop_nav(row));
                            true
                        })
                        .child(hint_on(tr("app.widgets_tunnels.stop_tunnel"), Placement::Top))
                        .child(icon(Icon::Close, 12.0));

                    view().flex_row().items_center().gap_1().child(open_row).child(stop_btn)
                },
            );

            view()
                .bind_motion(&arrives)
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD)
                .overflow_hidden()
                .test_id("active-tunnels")
                .child(header)
                .child(view().p_1().gap_0p5().child(list))
        },
    )
}
