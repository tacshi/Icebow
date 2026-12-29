//! Foldable agent instruction lists: editable habit templates (with restore menu) and
//! read-only workings reference items.

use crate::i18n::{Tr, said, tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use icebow_proto::Instruction;
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use super::{
    choices::PICK_LIST,
    fields::kept_words_with,
    rows::{note, pill, row_button, rule, toggle},
};
use crate::{
    keybindings::{NavZone, current_focus_scope, focus_scope},
    ui::{
        button::{NavFocusable, Size, focus_ring},
        icons::{Icon, icon, icon_of},
        layout::system_menu,
        motion,
        text::{Type, label},
    },
};

/// Scope and word count shown on the compact second line of an instruction row.
fn piece_meta(piece: &Instruction) -> SharedString {
    let words = piece.yours.as_deref().unwrap_or(&piece.icebows).split_whitespace().count();
    let count = if words == 1 {
        tr_string("app.settings_instructions.1_word")
    } else {
        tr_args_string("app.settings_instructions.words_words", &[("words", &words)])
    };
    if piece.goes_to.is_empty() {
        SharedString::from(count)
    } else {
        SharedString::from(format!("{} \u{b7} {count}", said(&piece.goes_to)))
    }
}

/// The pieces of what Icebow tells agents that the person may change, as a compact foldable list:
/// each row toggles with a switch (matching Agents) and unfolds to edit or remove the template.
/// Removed templates can be restored from a menu below the list.
pub fn habits(
    all: impl Fn() -> Vec<Instruction> + Copy + 'static,
    on_keep: impl Fn(&str, String) + Copy + 'static,
    on_switch: impl Fn(&str, bool) + Copy + 'static,
    on_delete: impl Fn(&str) + Copy + 'static,
    on_restore: impl Fn(&str) + Copy + 'static,
) -> View {
    let open: Signal<Option<String>> = signal(None);
    let active = move || all().into_iter().filter(|piece| !piece.deleted).collect::<Vec<_>>();
    let removed = move || all().into_iter().filter(|piece| piece.deleted).collect::<Vec<_>>();
    let row = move |piece: ReadSignal<Instruction>, at: ReadSignal<usize>| {
        view().child(when(move || at.get() > 0, rule)).child(habit(piece, open, on_keep, on_switch, on_delete))
    };
    let empty = when(
        move || active().is_empty(),
        || view().py_3().child(note(tr("app.settings_instructions.all_templates_removed_restore_any_of_the"))),
    );
    let restore = when(
        move || !removed().is_empty(),
        move || {
            view()
                .child(when(move || !active().is_empty(), rule))
                .child(view().py_2p5().flex_row().items_center().child(restore_templates(removed, on_restore)))
        },
    );
    view().child(each(active, |piece: &Instruction| piece.id.clone(), row)).child(empty).child(restore)
}

/// A compact foldable instruction row: chevron, title, status pills, scope/word count, and a
/// switch consistent with Agents. Unfolds to show the editor, reset, and Delete.
fn habit(
    piece: ReadSignal<Instruction>,
    open: Signal<Option<String>>,
    on_keep: impl Fn(&str, String) + Copy + 'static,
    on_switch: impl Fn(&str, bool) + Copy + 'static,
    on_delete: impl Fn(&str) + Copy + 'static,
) -> View {
    let id = stored(piece.with_untracked(|piece| piece.id.clone()));
    let name = said(&piece.with_untracked(|piece| piece.name.clone()));
    let text = move |part: fn(&Instruction) -> String| move || SharedString::from(piece.with(part));
    let off = move || piece.with(|piece| piece.off);
    let opened = computed(move || open.with(|open| open.as_deref() == Some(id.get().as_str())));
    let chevron = move || if opened.get() { Icon::ChevronDown } else { Icon::ChevronRight };
    let spoken = {
        let name = name.clone();
        move || {
            let state = if opened.get() {
                tr("app.settings_instructions.hide_details")
            } else {
                tr("app.settings_instructions.show_details")
            };
            Some(SharedString::from(format!("{name}. {state}")))
        }
    };
    let title = view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap_1p5()
        .child(
            label(name.clone(), Type::Body)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .max_w(relative(1.0))
                .style_when(off, |s| s.text_color(crate::ui::paint::MUTED_FG)),
        )
        .child(when(
            move || !off() && piece.with(|piece| piece.yours.is_some()),
            || pill(Tr("app.settings_instructions.yours"), false),
        ))
        .child(when(
            move || !off() && piece.with(|piece| piece.moved),
            || pill(Tr("app.settings_instructions.updated"), false),
        ));
    let meta =
        label(move || piece.with(piece_meta), Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG);
    let fold = nsh_base::button()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_2p5()
        .py_2p5()
        .pr_2()
        .focus_visible(focus_ring)
        .accessibility_label(spoken)
        .on_press(move || open.update(|open| *open = if opened.get_untracked() { None } else { Some(id.get()) }))
        .nav_focus_in_scope(2, 80, false, move || {
            open.update(|open| *open = if opened.get_untracked() { None } else { Some(id.get()) });
            true
        })
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon_of(chevron, 14.0)))
        .child(view().flex_1().min_w(px(0.0)).gap_0p5().child(title).child(meta));
    let switch = view().flex_shrink_0().pl_2().child(toggle(
        tr_args_string("app.settings_instructions.use_name", &[("name", &name)]),
        move || !off(),
        move |on| {
            if !on && opened.get_untracked() {
                open.set(None);
            }
            on_switch(&id.get(), !on);
        },
    ));
    let head = view()
        .flex_row()
        .items_center()
        .px_2p5()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.45)))
        .child(fold)
        .child(switch);
    let kept = text(|piece| piece.yours.clone().unwrap_or_else(|| piece.icebows.clone()));
    let details = when(
        move || opened.get(),
        move || {
            let moved = when(
                move || !off() && piece.with(|piece| piece.moved),
                move || {
                    let mine = move || piece.with(|piece| piece.yours.clone().unwrap_or_default());
                    view()
                        .gap_1p5()
                        .p_3()
                        .rounded(crate::ui::paint::CORNER_MD)
                        .bg(crate::ui::paint::ATTENTION_WASH)
                        .child(label(
                            Tr("app.settings_instructions.icebows_own_words_for_this_changed_since"),
                            Type::Step,
                        ))
                        .child(
                            label(text(|piece| piece.icebows.clone()), Type::Step)
                                .text_pretty()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(
                            view().flex_row().child(
                                row_button(Tr("app.settings_instructions.keep_mine"), false)
                                    .on_press(move || on_keep(&id.get(), mine()))
                                    .nav_focus_in_scope(2, 120, false, move || {
                                        on_keep(&id.get(), mine());
                                        true
                                    }),
                            ),
                        )
                },
            );
            let icebows = text(|piece| piece.icebows.clone());
            let delete = row_button(Tr("app.settings_instructions.delete"), true)
                .on_press(move || {
                    open.set(None);
                    on_delete(&id.get());
                })
                .nav_focus_in_scope(2, 130, false, move || {
                    open.set(None);
                    on_delete(&id.get());
                    true
                });
            let words = kept_words_with(
                signal(None),
                name.clone(),
                kept,
                icebows,
                tr_string("app.settings_instructions.empty_turns_it_off"),
                move |words| on_keep(&id.get(), words),
                delete,
            );
            view().pl(px(34.0)).pr_2p5().pb_3().pt_0p5().gap_2().child(moved).child(words)
        },
    );
    let at = piece.with_untracked(|piece| format!("instruction-{}", piece.id));
    view()
        .test_id(&at)
        .mx(px(-10.0))
        .rounded(crate::ui::paint::CORNER_MD)
        .overflow_hidden()
        .style_when(move || opened.get(), |s| s.bg(|| theme().muted.opacity(0.35)))
        .child(head)
        .child(details)
}

/// A menu for restoring removed template instructions individually or all at once.
fn restore_templates(
    removed: impl Fn() -> Vec<Instruction> + Copy + 'static,
    on_restore: impl Fn(&str) + Copy + 'static,
) -> AnyElement {
    let listed = signal(false);
    let trigger_text = move || {
        let count = removed().len();
        tr_args("app.settings_instructions.restore_removed_count", &[("count", &count)])
    };
    let spoken = trigger_text;
    let trigger = nsh_base::button()
        .h(px(Size::Sm.height()))
        .flex_row()
        .items_center()
        .gap_1p5()
        .pl_2p5()
        .pr_2()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .focus_visible(focus_ring)
        .selected(move || listed.get())
        .style_when(move || listed.get(), |s| s.bg(crate::ui::paint::MUTED))
        .accessibility_label(move || Some(spoken()))
        .child(label(trigger_text, Type::Step).number_of_lines(1))
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronDown, 14.0)));
    if !is_desktop() {
        let items = move || {
            let list = removed();
            let many = list.len() > 1;
            let mut entries: Vec<MenuButtonItem> =
                list.into_iter().map(|piece| MenuButtonItem::new(piece.id, said(&piece.name))).collect();
            if many {
                entries.push(MenuButtonItem::new("*", tr("app.settings_instructions.restore_all")));
            }
            entries
        };
        return system_menu(spoken, items, move |id: &str| on_restore(id), trigger).into_element();
    }
    let list = move || {
        let item_row = move |piece: ReadSignal<Instruction>, _| {
            let id = stored(piece.with_untracked(|p| p.id.clone()));
            let name = move || said(&piece.with(|p| p.name.clone()));
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .focus_visible(focus_ring)
                .accessibility_label(move || {
                    Some(tr_args("app.settings_instructions.restore_name", &[("name", &name())]))
                })
                .on_press(move || {
                    listed.set(false);
                    on_restore(&id.get());
                })
                .nav_focus_in_trap(1, 10, false, move || {
                    listed.set(false);
                    on_restore(&id.get());
                    true
                })
                .child(
                    label(name, Type::Step)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
        };
        let restore_all = when(
            move || removed().len() > 1,
            move || {
                view().child(view().my_1().child(rule())).child(
                    nsh_base::button()
                        .flex_row()
                        .items_center()
                        .px_2p5()
                        .py_1p5()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(crate::ui::paint::MUTED))
                        .focus_visible(focus_ring)
                        .accessibility_label(tr("app.settings_instructions.restore_all"))
                        .on_press(move || {
                            listed.set(false);
                            on_restore("*");
                        })
                        .nav_focus_in_trap(2, 10, false, move || {
                            listed.set(false);
                            on_restore("*");
                            true
                        })
                        .child(
                            label(Tr("app.settings_instructions.restore_all"), Type::Step)
                                .font_weight(FontWeight::MEDIUM),
                        ),
                )
            },
        );
        let choices = view()
            .p_1p5()
            .gap_0p5()
            .child(each(removed, |piece: &Instruction| piece.id.clone(), item_row))
            .child(restore_all);
        view()
            .w(px(room::floating(240.0)))
            .rounded(crate::ui::paint::CORNER_LG)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
            .shadow_lg()
            .overflow_hidden()
            .child(scroll().max_h(px(PICK_LIST)).child(choices))
    };
    let zone = current_focus_scope().map_or(NavZone::Session, |s| s.zone);
    let trigger = trigger.nav_focus_in_scope(2, 90, false, move || {
        listed.update(|open| *open = !*open);
        true
    });
    motion::animate_popover(
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::Start)
            .offset(px(6.0))
            .margin(px(room::MARGIN))
            .trigger(trigger)
            .child(focus_scope(
                zone,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    listed.set(false);
                    true
                })),
                move || dynamic(list),
            )),
        Placement::Bottom,
        Align::Start,
    )
    .into_element()
}

/// The pieces of what Icebow tells agents that say how Icebow works, in Icebow's words, folded
/// until opened.
pub fn workings(all: impl Fn() -> Vec<Instruction> + Copy + 'static) -> View {
    let open: Signal<Option<String>> = signal(None);
    let row = move |piece: ReadSignal<Instruction>, at: ReadSignal<usize>| {
        let id = stored(piece.with_untracked(|piece| piece.id.clone()));
        let name = said(&piece.with_untracked(|piece| piece.name.clone()));
        let opened = computed(move || open.with(|open| open.as_deref() == Some(id.get().as_str())));
        let chevron = move || if opened.get() { Icon::ChevronDown } else { Icon::ChevronRight };
        let spoken = {
            let name = name.clone();
            move || {
                let state = if opened.get() {
                    tr("app.settings_instructions.hide_details")
                } else {
                    tr("app.settings_instructions.show_details")
                };
                Some(SharedString::from(format!("{name}. {state}")))
            }
        };
        let meta =
            label(move || piece.with(piece_meta), Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG);
        let fold = nsh_base::button()
            .w_full()
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .py_2p5()
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.45)))
            .focus_visible(focus_ring)
            .accessibility_label(spoken)
            .on_press(move || open.update(|open| *open = if opened.get_untracked() { None } else { Some(id.get()) }))
            .nav_focus_in_scope(2, 80, false, move || {
                open.update(|open| *open = if opened.get_untracked() { None } else { Some(id.get()) });
                true
            })
            .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon_of(chevron, 14.0)))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(label(name, Type::Body).font_weight(FontWeight::MEDIUM).number_of_lines(1))
                    .child(meta),
            );
        let words = when(
            move || opened.get(),
            move || {
                view().pl(px(34.0)).pr_2p5().pb_3().pt_0p5().child(
                    label(move || SharedString::from(piece.with(|piece| piece.icebows.clone())), Type::Step)
                        .text_pretty()
                        .text_color(crate::ui::paint::MUTED_FG),
                )
            },
        );
        let at_id = piece.with_untracked(|piece| format!("instruction-{}", piece.id));
        let item = view()
            .test_id(&at_id)
            .mx(px(-10.0))
            .rounded(crate::ui::paint::CORNER_MD)
            .overflow_hidden()
            .style_when(move || opened.get(), |s| s.bg(|| theme().muted.opacity(0.35)))
            .child(fold)
            .child(words);
        view().child(when(move || at.get() > 0, rule)).child(item)
    };
    view().child(each(all, |piece: &Instruction| piece.id.clone(), row))
}
