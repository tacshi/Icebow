//! The frame of what the foot of a pull request asks before it does something: a heading over what
//! is asked, one button that does it, one that does not, and a key for each.

use std::rc::Rc;

use nsh_core::{keymap::When, prelude::*};

use crate::{
    i18n::tr,
    keybindings::{ActionId, CardHandlers, CardPriority, current_keybindings},
    ui::{NavFocusable, STRONG, Size, Type, Variant, action_button, label, words_rise},
};

/// The keys that answer a panel while it is open.
#[derive(Clone, Copy)]
pub(super) struct PanelKeys(Option<u64>);

impl PanelKeys {
    /// `submit` answers the panel, and `close` puts it away, as Escape does.
    pub(super) fn register(submit: impl Fn() -> bool + Copy + 'static, close: impl Fn() + Copy + 'static) -> Self {
        on_key_with("escape", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| close());
        let handlers = CardHandlers {
            primary: Some(Rc::new(submit)),
            reject: Some(Rc::new(move || {
                close();
                true
            })),
            ..CardHandlers::default()
        };
        Self(current_keybindings().map(|kb| kb.register_card(CardPriority::PlanSurface, handlers)))
    }

    fn answer(self) -> bool {
        self.0.is_some_and(|id| current_keybindings().is_some_and(|kb| kb.is_active_card(id)))
    }
}

pub(super) fn submit_button(
    says: impl IntoReactive<SharedString>,
    keys: PanelKeys,
    ready: impl Fn() -> bool + Copy + 'static,
    submit: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    action_button(Variant::Primary, Size::Sm, says, ActionId::CardPrimary, move || keys.answer())
        .disabled(move || !ready())
        .on_press(move || {
            let _ = submit();
        })
        .nav_focus_ring_in_scope_when(3, 10, true, ready, submit)
}

pub(super) fn cancel_button(keys: PanelKeys, close: impl Fn() + Copy + 'static) -> impl IntoElement {
    action_button(Variant::Default, Size::Sm, tr("common.cancel"), ActionId::CardReject, move || keys.answer())
        .on_press(close)
        .nav_focus_in_scope(3, 40, false, move || {
            close();
            true
        })
}

pub(super) fn panel_block(title: impl IntoReactive<SharedString>, asks: View) -> View {
    let block = view()
        .gap_2p5()
        .test_id("gh-foot-panel")
        .child(label(title, Type::Step).font_weight(STRONG).number_of_lines(1))
        .child(asks);
    if reduce_motion() {
        return block;
    }
    let enters = motion().entering(words_rise());
    block.bind_motion(&enters)
}
