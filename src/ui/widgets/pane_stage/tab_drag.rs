//! Carrying tabs into panes and panes back into tabs, shared by the Rex window tabs and the
//! built-in Terminal tabs: the drag gesture and right-click menu of a tab, where a pane has to be
//! let go to become a tab, and the mark the tab strip shows for it.

use std::{cell::Cell, rc::Rc};

use nsh_base::{MenuButtonItem, theme};
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr},
    ui::{
        icons::{Icon, icon_of},
        text::{Type, label},
    },
};

use super::DRAG_ACTIVATE_PX;

/// What a tab does while it is dragged. Points are in page coordinates.
pub struct TabDrag {
    pub allowed: Rc<dyn Fn() -> bool>,
    pub start: Rc<dyn Fn(Point<Points>)>,
    pub moved: Rc<dyn Fn(Point<Points>)>,
    pub dropped: Rc<dyn Fn(Point<Points>)>,
    pub cancelled: Rc<dyn Fn()>,
}

/// Keeps a tab's press and its close button apart from dragging the tab.
#[derive(Clone, Default)]
pub struct TabPress {
    dragged: Rc<Cell<bool>>,
    closing: Rc<Cell<bool>>,
}

impl TabPress {
    /// Whether this press only ended a drag, so the tab must not be chosen by it.
    pub fn ended_drag(&self) -> bool {
        self.dragged.replace(false)
    }

    /// Lets the tab's close button be pressed without the tab starting to drag.
    pub fn guard_close(&self, button: nsh_base::ButtonElement) -> nsh_base::ButtonElement {
        let (down, up) = (self.closing.clone(), self.closing.clone());
        button.on_press_down(move || down.set(true)).on_press_up(move || up.set(false))
    }

    fn let_go(&self) {
        // The press that ends the drag is still on its way to the tab.
        let dragged = self.dragged.clone();
        set_timeout(std::time::Duration::ZERO, move || dragged.set(false));
    }
}

/// Wraps a tab so that pulling it away from where it was pressed drags it.
pub fn draggable_tab(press: &TabPress, drag: TabDrag, tab: impl IntoElement) -> View {
    let TabDrag { allowed, start, moved, dropped, cancelled } = drag;
    let closing = press.closing.clone();
    let (granted, released, terminated) = (press.dragged.clone(), press.clone(), press.clone());
    view()
        .flex_shrink_0()
        .claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
            let d = request.event.gesture.delta;
            if !closing.get() && d.x.0.hypot(d.y.0) >= DRAG_ACTIVATE_PX && allowed() {
                request.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |event: &ResponderEvent| {
            granted.set(true);
            start(event.page);
        })
        .on_responder_move(move |event: &ResponderEvent| moved(event.page))
        .on_responder_release(move |event: &ResponderEvent| {
            dropped(event.page);
            released.let_go();
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            cancelled();
            terminated.let_go();
        })
        .child(tab)
}

/// What the right-click menu of a tab offers, the way to move it without dragging included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabAction {
    SplitRight,
    SplitDown,
    Close,
}

impl TabAction {
    const ALL: [Self; 3] = [Self::SplitRight, Self::SplitDown, Self::Close];

    fn key(self) -> &'static str {
        match self {
            Self::SplitRight => "split-right",
            Self::SplitDown => "split-down",
            Self::Close => "close",
        }
    }

    fn name(self) -> SharedString {
        match self {
            Self::SplitRight => tr("app.screens_terminal.move_to_split_right"),
            Self::SplitDown => tr("app.screens_terminal.move_to_split_down"),
            Self::Close => tr("app.screens_terminal.close_tab"),
        }
    }
}

/// The right-click menu of a tab. `movable` says whether there is a shown tab it can be split into.
pub fn tab_menu(
    movable: impl Fn() -> bool + Copy + 'static,
    act: impl Fn(TabAction) + Clone + 'static,
    trigger: View,
) -> impl IntoElement {
    let offered =
        move || TabAction::ALL.into_iter().filter(|a| *a == TabAction::Close || movable()).collect::<Vec<_>>();
    let act_by_key = act.clone();
    nsh_base::context_menu()
        .popup_style(|s| {
            s.p_1()
                .min_w(px(184.0))
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD)
                .shadow_lg()
        })
        .items(move || offered().into_iter().map(|a| MenuButtonItem::new(a.key(), a.name())).collect::<Vec<_>>())
        .on_select(move |key: &SharedString| {
            if let Some(action) = TabAction::ALL.into_iter().find(|a| a.key() == key.as_str()) {
                act_by_key(action);
            }
        })
        .trigger(trigger)
        .child(each(
            offered,
            |a: &TabAction| a.key(),
            move |action: ReadSignal<TabAction>, _| {
                let action = action.get_untracked();
                let act = act.clone();
                nsh_base::menu_item()
                    .on_select(move || act(action))
                    .px_3()
                    .py_1p5()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .hover(|s| s.bg(crate::ui::paint::MUTED))
                    .child(label(move || action.name(), Type::Step))
            },
        ))
}

/// Whether a pane dragged to `(x, y)`, measured from its stage, is over the tab strip: above the
/// stage, within its width, and still in the window.
pub fn over_tab_strip(x: f32, y: f32, stage_width: f32, page: Point<Points>) -> bool {
    is_desktop() && y < 0.0 && page.y.0 >= 0.0 && (0.0..=stage_width).contains(&x)
}

/// The tab a dragged pane is about to become, shown at the end of the strip.
pub fn new_tab_mark(test_id: &'static str) -> View {
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(px(26.0))
        .px_2()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .border_color(crate::ui::paint::RING)
        .bg(|| theme().ring.opacity(0.14))
        .pointer_events(PointerEvents::None)
        .test_id(test_id)
        .child(icon_of(|| Icon::Terminal, 12.0))
        .child(label(Tr("app.sessions_bars.new_tab"), Type::Meta).number_of_lines(1_u32))
}
