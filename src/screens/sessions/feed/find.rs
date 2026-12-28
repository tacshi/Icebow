//! The field that finds words in the conversation shown, over its top corner.

use nsh_core::{keymap::When, prelude::*};

use crate::{
    i18n::{l, tr, tr_args},
    keybindings::NavZone,
    ui::{Finding, Icon, NavFocusable, Type, find_field, label, small_icon_button},
};

/// The field, holding what is `typed`. Return goes to the message before, and back up to the latest
/// from the first. It takes the keyboard again whenever `asked` changes.
pub(super) fn bar(
    finding: Finding,
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + Copy + 'static,
    on_end: impl Fn() + Copy + 'static,
    asked: impl Fn() -> u64 + 'static,
) -> impl IntoElement {
    let field = element_ref();
    effect(move || {
        asked();
        field.focus();
    });
    on_key_with("escape", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| on_end());
    let counted = move || match finding.at() {
        _ if typed().trim().is_empty() => SharedString::default(),
        (_, 0) => tr("app.find.none"),
        (at, all) => tr_args("app.find.at_of_all", &[("at", &at), ("all", &all)]),
    };
    let none = move || finding.at().1 == 0;
    let step = move |later: bool, glyph: Icon, name: &'static str| {
        small_icon_button(glyph, l(name)).disabled(none).on_press(move || finding.step(later)).nav_focus_scoped_when(
            NavZone::Session,
            1,
            10 + u16::from(later),
            false,
            move || !none(),
            move || {
                finding.step(later);
                true
            },
        )
    };
    let count = label(counted, Type::Meta).text_color(crate::ui::paint::MUTED_FG).flex_shrink_0();
    let along = view()
        .flex_row()
        .items_center()
        .child(count)
        .child(step(false, Icon::ChevronUp, "app.find.earlier"))
        .child(step(true, Icon::ChevronDown, "app.find.later"));
    let found =
        find_field(field, l("app.find.in_conversation"), typed, on_type, move || finding.step(false), along, on_end);
    view()
        .absolute()
        .top(px(8.0))
        .right(px(12.0))
        .left(px(12.0))
        .items_end()
        .pointer_events(PointerEvents::BoxNone)
        .child(view().w_full().max_w(px(380.0)).shadow_lg().rounded(crate::ui::paint::CORNER_MD).child(found))
        .test_id("find-in-conversation")
}
