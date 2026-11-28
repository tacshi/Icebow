//! Opening a result somewhere else: in the person's browser, or an editor found on the host
//! (DESIGN.md, "The `ui` layer"). One button for the place chosen last, and beside it a list
//! of the others. Choosing from the list opens there, and is what the button says next time.

use nsh_base::{PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use super::{
    button::{Size, focus_ring},
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

/// Somewhere a result can be opened: what its owner knows it by, and what a person calls it.
pub type Place = (SharedString, SharedString);

/// The control, for the end of a result's bar. `places` are in the host's order; `chosen` is
/// the one a person chose last, if they have; `on_open` is told which to open.
pub fn open_in(
    places: impl Fn() -> Vec<Place> + Copy + 'static,
    chosen: impl Fn() -> Option<SharedString> + Copy + 'static,
    on_open: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    // The place the button opens: the one chosen last, or else the first there is.
    let first = move || {
        let (places, chosen) = (places(), chosen());
        places.iter().find(|(key, _)| Some(key) == chosen.as_ref()).or(places.first()).cloned()
    };
    let listed = signal(false);
    let says = move || first().map(|(_, name)| SharedString::from(format!("Open in {name}"))).unwrap_or_default();
    // One control in two parts, so both are one height: what it opens in, and the others.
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
    let main = part()
        .gap_1p5()
        .pl_2p5()
        .pr_2p5()
        .child(icon(Icon::External, 14.0))
        .child(label(says, Type::Step).number_of_lines(1))
        .on_press(move || {
            if let Some((key, _)) = first() {
                on_open(&key);
            }
        });
    let list = move || {
        let place = move |place: ReadSignal<Place>, _| {
            let (key, name) = place.get_untracked();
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
                .child(label(name, Type::Step).flex_1().number_of_lines(1))
                .child(
                    view()
                        .size(px(16.0))
                        .text_color(|| tokens::ink(Ink::Live))
                        .style_when(move || !is_first(), |s| s.opacity(0.0))
                        .child(icon(Icon::Check, 16.0)),
                )
        };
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
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(|| theme().muted_foreground),
            )
            .child(each(places, |place: &Place| place.0.clone(), place))
    };
    let others = move || {
        let more = part().w(px(26.0)).accessibility_label("Open somewhere else").child(icon(Icon::ChevronDown, 14.0));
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
            .child(dynamic(list))
    };
    // With one place there is nothing else to list, and the control is one part.
    let rest = when(
        move || places().len() > 1,
        move || view().flex_row().h_full().child(view().w(px(1.0)).h_full().bg(|| theme().border)).child(others()),
    );
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .h(px(Size::Sm.height()))
        .overflow_hidden()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_color(|| theme().foreground)
        .child(main)
        .child(rest)
}
