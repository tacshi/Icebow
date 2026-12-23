//! Small helpers shared across `create`, `split`, and `view` without introducing sibling cycles.

use std::rc::Rc;

use icebow_proto::RexPaneSnapshot;
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{RexPaneRow, RexTarget};
use crate::ui::{NavFocusable, Size, Type, Variant, button, label};

pub(super) fn empty_state_with_action(
    says: impl Into<SharedString>,
    action_title: impl IntoReactive<SharedString> + 'static,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let says: SharedString = says.into();
    let on_press = Rc::new(on_press);
    let on_press_nav = Rc::clone(&on_press);
    view()
        .flex_1()
        .py_8()
        .px_6()
        .gap_3()
        .items_center()
        .justify_center()
        .child(
            label(move || says.clone(), Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground),
        )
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
