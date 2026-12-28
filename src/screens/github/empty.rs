//! What the GitHub view shows where a list or a pull request would be, while there is none.

use nsh_core::prelude::*;

use crate::ui::{Icon, Type, icon, label};

/// A word where a list or a pull request would be: on its way, missing, or none.
pub(super) fn quiet(says: impl IntoReactive<SharedString>) -> AnyElement {
    view()
        .flex_1()
        .py_6()
        .px_6()
        .items_center()
        .justify_center()
        .child(label(says, Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG))
        .into_element()
}

/// A pane with nothing in it yet: a large glyph, a title, a line of help, and, when there is
/// something to do about it, a button.
pub(super) fn empty_state(
    glyph: Icon,
    title: impl IntoReactive<SharedString>,
    hint: impl IntoReactive<SharedString>,
    action: Option<AnyElement>,
) -> AnyElement {
    view()
        .flex_1()
        .px_6()
        .py_6()
        .gap_2()
        .items_center()
        .justify_center()
        .child(view().mb_1().text_color(crate::ui::paint::MUTED_FG).child(icon(glyph, 28.0)))
        .child(label(title, Type::Title).text_center().text_pretty())
        .child(
            label(hint, Type::Meta).text_center().text_pretty().max_w(px(320.0)).text_color(crate::ui::paint::MUTED_FG),
        )
        .child(action.map(|action| view().mt_2().child(action)))
        .into_element()
}
