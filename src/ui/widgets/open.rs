use std::rc::Rc;

use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::{
    keybindings::{RemoteNavZone, current_remote_focus_scope, remote_focus_scope},
    ui::{
        button::{RemoteFocusable, Size, focus_ring, system_menu},
        icons::{Icon, icon},
        motion,
        text::{STRONG, Type, label},
        tokens::{self, Corner, Ink},
    },
};

pub type Place = (SharedString, SharedString);

pub fn open_in(
    places: impl Fn() -> Vec<Place> + Copy + 'static,
    chosen: impl Fn() -> Option<SharedString> + Copy + 'static,
    on_open: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    let first = move || {
        let (places, chosen) = (places(), chosen());
        places.iter().find(|(key, _)| Some(key) == chosen.as_ref()).or(places.first()).cloned()
    };
    let listed = signal(false);
    let says = move || first().map(|(_, name)| SharedString::from(format!("Open in {name}"))).unwrap_or_default();
    let part = || {
        nsh_base::button()
            .h_full()
            .flex_row()
            .items_center()
            .justify_center()
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted))
            .focus_visible(focus_ring)
    };
    let parent_zone = current_remote_focus_scope().map_or(RemoteNavZone::Stage, |s| s.zone);
    let main = part()
        .max_w(px(220.0))
        .min_w(px(0.0))
        .gap_1p5()
        .pl_2()
        .pr_2()
        .child(view().flex_shrink_0().child(icon(Icon::External, 13.0)))
        .child(
            label(says, Type::Meta).font_weight(FontWeight::MEDIUM).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)),
        )
        .on_press(move || {
            if let Some((key, _)) = first() {
                on_open(&key);
            }
        })
        .remote_focus_in_scope(0, 600, false, move || {
            if let Some((key, _)) = first() {
                on_open(&key);
            }
            true
        });
    let list = move || {
        let place = move |place: ReadSignal<Place>, idx: ReadSignal<usize>| {
            let (key, name) = place.get_untracked();
            let key_remote = key.clone();
            let row_num = idx.get_untracked().min(u8::MAX as usize) as u8;
            let initial_first = untracked(first).is_some_and(|(first, _)| first == key);
            let is_first = {
                let key = key.clone();
                move || first().is_some_and(|(first, _)| first == key)
            };
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .h(px(tokens::control()))
                .rounded(|| tokens::corner(Corner::Small))
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .on_press(move || {
                    listed.set(false);
                    on_open(&key);
                })
                .remote_focus_scoped(parent_zone, row_num, 0, initial_first || row_num == 0, move || {
                    listed.set(false);
                    on_open(&key_remote);
                    true
                })
                .child(label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
                .child(
                    view()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .text_color(|| tokens::ink(Ink::Live))
                        .style_when(move || !is_first(), |s| s.opacity(0.0))
                        .child(icon(Icon::Check, 16.0)),
                )
        };
        remote_focus_scope(
            parent_zone,
            move || listed.get(),
            true,
            Some(Rc::new(move || {
                listed.set(false);
                true
            })),
            move || {
                view()
                    .w(px(200.0))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(|| tokens::corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .child(
                        label("Open in", Type::Meta)
                            .px_2()
                            .py_1p5()
                            .font_weight(STRONG)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(each(places, |place: &Place| place.0.clone(), place))
            },
        )
    };
    let others = move || {
        let more = part().w(px(26.0)).accessibility_label("Open somewhere else").child(icon(Icon::ChevronDown, 14.0));
        if !is_desktop() {
            let items = move || place_items(&places(), first().map(|(key, _)| key).as_ref());
            let open = move |key: &str| on_open(&SharedString::from(key.to_owned()));
            return system_menu(|| "Open somewhere else".into(), items, open, more).into_element();
        }
        let more = more.remote_focus_in_scope(0, 610, false, move || {
            listed.update(|open| *open = !*open);
            true
        });
        crate::ui::motion::animate_popover(
            popover()
                .open(move || Some(listed.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(open, _) = event {
                        listed.set(*open);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(px(8.0))
                .margin(px(8.0))
                .trigger(more)
                .child(dynamic(list)),
            Placement::Bottom,
            Align::End,
        )
        .into_element()
    };
    let rest = when(
        move || places().len() > 1,
        move || {
            view()
                .flex_row()
                .items_center()
                .h_full()
                .child(view().w(px(1.0)).h(px(12.0)).bg(|| theme().border.opacity(0.6)))
                .child(others())
        },
    );
    let bar_h = if is_desktop() { 26.0 } else { Size::Sm.height() };
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .h(px(bar_h))
        .overflow_hidden()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted.opacity(0.6))
        .text_color(|| theme().foreground)
        .child(main)
        .child(rest)
}

/// The places to open in as the system's menu shows them, the one a press
/// opens in checked.
fn place_items(places: &[Place], first: Option<&SharedString>) -> Vec<MenuButtonItem> {
    let place = |(key, name): &Place| MenuButtonItem::new(key.clone(), name.clone()).checked(Some(key) == first);
    vec![MenuButtonItem::section("Open in", places.iter().map(place)).single_selection(true)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_menu_checks_the_place_a_press_opens_in() {
        let places: Vec<Place> = vec![("safari".into(), "Safari".into()), ("files".into(), "Files".into())];
        let [section] = <[MenuButtonItem; 1]>::try_from(place_items(&places, Some(&"files".into()))).unwrap();
        assert_eq!(section.label, "Open in");
        let checks: Vec<_> = section.items.iter().map(|item| (item.id.to_string(), item.checked)).collect();
        assert_eq!(checks, [("safari".to_owned(), Some(false)), ("files".to_owned(), Some(true))]);
    }
}
