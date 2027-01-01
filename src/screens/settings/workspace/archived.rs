//! The sessions put away, and the way to bring one back or clear them all.

use std::{collections::HashMap, time::Duration};

use icebow_proto::{Call, SessionId};
use nsh_core::prelude::*;

use super::Open;
use crate::{
    desk::{Desk, Listed},
    host::Host,
    i18n::{Tr, tr, tr_args},
    timeline,
    ui::{
        Icon, NavFocusable, RowIconTone, Type, confirm_destructive, glyph_tile, group_of_with_action, label, note,
        row_ghost_icon_button, rule, spaced, tile_row,
    },
};

const CLEAR_ARCHIVED_TIMEOUT: Duration = Duration::from_secs(30);

fn archived_subtitle(listed: &Listed, several: bool) -> SharedString {
    let mut parts = Vec::new();
    if !listed.session.projects.is_empty() {
        parts.push(listed.session.projects.join(", "));
    }
    if let Some(origin) = crate::screens::plugin_origin(listed.host, &listed.session) {
        parts.push(origin.name.to_string());
    }
    if listed.session.is_scheduled() {
        parts.push(crate::i18n::tr_string("app.session_row.scheduled"));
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
    let clearable_count =
        computed(move || sessions.with(|list| list.iter().filter(|listed| listed.host.connected()).count()));
    let kept_notice = signal(None::<u64>);
    effect(move || {
        if empty() {
            kept_notice.set(None);
        }
    });
    let confirm_clear = move || {
        let (count, targets) = untracked(|| {
            let list = sessions.get_untracked();
            let mut by_host: HashMap<SharedString, (Host, Vec<SessionId>)> = HashMap::new();
            let mut order: Vec<SharedString> = Vec::new();
            let mut count = 0usize;
            for listed in list {
                if !listed.host.connected() {
                    continue;
                }
                count += 1;
                let key = listed.host.key();
                if !by_host.contains_key(&key) {
                    order.push(key.clone());
                }
                by_host.entry(key).or_insert_with(|| (listed.host, Vec::new())).1.push(listed.session.id);
            }
            let targets: Vec<(Host, Vec<SessionId>)> =
                order.into_iter().filter_map(|key| by_host.remove(&key)).collect();
            (count, targets)
        });
        if count == 0 || targets.is_empty() {
            return;
        }
        let title = if count == 1 {
            tr("confirm.clear_archived_title_one")
        } else {
            tr_args("confirm.clear_archived_title_many", &[("count", &count)])
        };
        confirm_destructive(title, tr("confirm.clear_archived_about"), tr("common.clear"), move || {
            let _ = kept_notice.try_set(None);
            spawn(async move {
                let mut kept_total = 0u64;
                let mut last_error: Option<String> = None;
                for (host, ids) in targets {
                    match host.asker().answer(Call::ClearArchived { sessions: ids }, CLEAR_ARCHIVED_TIMEOUT).await {
                        Ok(value) => {
                            kept_total += value["kept"].as_u64().unwrap_or(0);
                        }
                        Err(why) => {
                            last_error = Some(why);
                        }
                    }
                }
                if kept_total > 0 {
                    let _ = kept_notice.try_set(Some(kept_total));
                }
                if let Some(why) = last_error {
                    desk.current().say(why);
                }
            });
        });
    };
    let clear_action = when(
        move || clearable_count.get() > 0,
        move || {
            row_ghost_icon_button(
                || Icon::Trash,
                RowIconTone::Danger,
                || false,
                || tr("app.settings_sessions.clear_archived"),
                || tr("app.settings_sessions.clear_archived"),
            )
            .test_id("archived-sessions-clear")
            .on_press(confirm_clear)
            .nav_focus_in_trap(2, 9, false, move || {
                confirm_clear();
                true
            })
        },
    );
    let kept_banner = when(
        move || kept_notice.get().is_some(),
        move || {
            let message = move || match kept_notice.get().unwrap_or(0) {
                1 => tr("app.settings_sessions.clear_archived_kept_one"),
                count => tr_args("app.settings_sessions.clear_archived_kept_many", &[("count", &count)]),
            };
            view().pb_1().child(note(message))
        },
    );
    let row = move |item: ReadSignal<Listed>, index: ReadSignal<usize>| {
        let (host, id) = item.with_untracked(|listed| (listed.host, listed.session.id.clone()));
        let id = stored(id);
        let title = move || item.with(|listed| SharedString::from(listed.session.display_title().to_owned()));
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
        let restore = row_ghost_icon_button(
            || Icon::Rewind,
            RowIconTone::Neutral,
            || false,
            || tr("settings.sessions.bring_back"),
            move || tr_args("app.settings_sessions.bring_back_title", &[("title", &title())]),
        )
        .on_press(move || host.command(Call::Archive { session: id.get(), archived: false }))
        .nav_focus_in_trap(2, 11, false, move || {
            host.command(Call::Archive { session: id.get(), archived: false });
            true
        });
        view()
            .child(when(move || index.get() > 0, rule))
            .child(view().flex_row().items_center().gap_2().py_1().child(open_row).child(restore))
    };
    let content = view()
        .child(kept_banner)
        .child(when(empty, || note(Tr("settings.sessions.archived_empty"))))
        .child(each(sessions, Listed::key, row));
    view().child(group_of_with_action(Tr("settings.sessions.archived_title"), clear_action, spaced(content)))
}
