//! The sessions put away, and the way to bring one back.

use icebow_proto::Call;
use nsh_core::prelude::*;

use super::Open;
use crate::{
    desk::{Desk, Listed},
    i18n::{Tr, tr_args},
    timeline,
    ui::{Icon, NavFocusable, Type, glyph_tile, group_of, label, note, row_button, rule, spaced, tile_row},
};

fn archived_subtitle(listed: &Listed, several: bool) -> SharedString {
    let mut parts = Vec::new();
    if !listed.session.projects.is_empty() {
        parts.push(listed.session.projects.join(", "));
    }
    parts.push(listed.session.id.0.clone());
    if several {
        let computer = listed.host.computer_name();
        if !computer.is_empty() {
            parts.push(computer.to_string());
        }
    }
    if listed.session.updated_ms > 0 {
        let ago = timeline::brief(listed.host.now_ms(), listed.session.updated_ms);
        if !ago.is_empty() {
            parts.push(ago);
        }
    }
    parts.join(" \u{00b7} ").into()
}

pub(in crate::screens::settings) fn archived(desk: Desk, open: Open) -> impl IntoElement {
    let sessions =
        computed(move || desk.sessions().into_iter().filter(|listed| listed.session.archived).collect::<Vec<_>>());
    let empty = move || sessions.with(Vec::is_empty);
    let row = move |item: ReadSignal<Listed>, index: ReadSignal<usize>| {
        let (host, id) = item.with_untracked(|listed| (listed.host, listed.session.id.clone()));
        let id = stored(id);
        let title = move || {
            item.with(|listed| {
                if listed.session.title.is_empty() {
                    SharedString::from(listed.session.id.0.clone())
                } else {
                    SharedString::from(listed.session.title.clone())
                }
            })
        };
        let subtitle = move || item.with(|listed| archived_subtitle(listed, desk.several()));
        let under = label(subtitle, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG);
        let open_row = tile_row(glyph_tile(Icon::Archive), title, under, view())
            .accessibility_label(move || Some(tr_args("app.settings_sessions.open_title", &[("title", &title())])))
            .on_press(move || {
                open.set(None);
                desk.open_on(&host, &id.get());
            })
            .nav_focus_in_trap(2, 10, false, move || {
                open.set(None);
                desk.open_on(&host, &id.get());
                true
            });
        let restore = row_button(Tr("settings.sessions.bring_back"), false)
            .accessibility_label(move || {
                Some(tr_args("app.settings_sessions.bring_back_title", &[("title", &title())]))
            })
            .on_press(move || host.command(Call::Archive { session: id.get(), archived: false }))
            .nav_focus_in_trap(2, 11, false, move || {
                host.command(Call::Archive { session: id.get(), archived: false });
                true
            });
        view()
            .child(when(move || index.get() > 0, rule))
            .child(view().flex_row().items_center().gap_2().py_1().child(open_row).child(restore))
    };
    let content = view().child(when(empty, || note(Tr("settings.sessions.archived_empty")))).child(each(
        sessions,
        Listed::key,
        row,
    ));
    view().child(group_of(Tr("settings.sessions.archived_title"), spaced(content)))
}
