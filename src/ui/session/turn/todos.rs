use std::rc::Rc;

use crate::ui::room;
use icebow_proto::{Todo, TodoState};
use nsh_base::theme;
use nsh_core::{RevealOptions, ScrollAlignment, color::Rgba, element::ImageSrc, prelude::*};

use crate::{
    i18n::{tr, tr_args},
    keybindings::{ActionId, Keybindings, NavHandlers, NavPriority, NavZone, current_keybindings},
    ui::{
        button::{NavFocusable, action_badge, focus_ring},
        icons::{Icon, data_url, icon, icon_of},
        motion,
        status::crisp_ring,
        text::{Type, label},
        tokens::{self, Ink},
    },
};

const MARK: f32 = 16.0;
const ROW: f32 = 19.0;
const MOST: f32 = 280.0;

fn counted(items: &[Todo]) -> (usize, usize) {
    (items.iter().filter(|item| item.state == TodoState::Done).count(), items.len())
}

fn hex(ink: AdaptiveColor) -> String {
    let ink = Rgba::from(color(ink));
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(ink.r), byte(ink.g), byte(ink.b))
}

fn ring(counts: impl Fn() -> (usize, usize) + Copy + 'static) -> impl IntoElement {
    let drawn = move || {
        let (done, all) = counts();
        let around = 2.0 * std::f32::consts::PI * 6.0;
        let filled = if all == 0 { 0.0 } else { around * done as f32 / all as f32 };
        let track = hex(theme().border);
        let ink = hex(tokens::ink(if all > 0 && done == all { Ink::Success } else { Ink::Live }));
        let arc = if filled > 0.0 {
            format!(
                r#"<circle cx="8" cy="8" r="6" fill="none" stroke="{ink}" stroke-width="2.5" stroke-linecap="round" stroke-dasharray="{filled} {around}" transform="rotate(-90 8 8)"/>"#
            )
        } else {
            String::new()
        };
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="none" stroke="{track}" stroke-width="2.5"/>{arc}</svg>"#
        );
        ImageSrc::from(data_url(&svg))
    };
    image(drawn).size(px(MARK)).flex_shrink_0()
}

fn mark(state: TodoState, live: bool) -> AnyElement {
    let slot = view().size(px(MARK)).items_center().justify_center();
    match state {
        TodoState::Done => slot.text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 14.0)).into_element(),
        TodoState::Skipped => slot.text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Minus, 14.0)).into_element(),
        TodoState::Failed => {
            slot.text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 13.0)).into_element()
        }
        TodoState::Going if live => slot.child(crisp_ring(Ink::Live, 12.0)).into_element(),
        TodoState::Going => slot
            .child(view().size(px(9.0)).rounded_full().border_1().border_color(crate::ui::paint::LIVE))
            .into_element(),
        TodoState::Waiting => slot
            .child(
                view().size(px(9.0)).rounded_full().border_1().border_color(|| theme().muted_foreground.opacity(0.6)),
            )
            .into_element(),
    }
}

fn row(item: ReadSignal<(usize, Todo)>, live: bool) -> View {
    let state = move || item.with(|(_, item)| item.state);
    let words = move || item.with(|(_, item)| SharedString::from(item.text.clone()));
    let marked = dynamic(move || {
        let state = state();
        untracked(|| mark(state, live))
    });
    let written =
        label(words, Type::Step).flex_1().min_w(px(0.0)).line_height(px(ROW)).style_with(move |s| match state() {
            TodoState::Done | TodoState::Skipped => s.text_color(crate::ui::paint::MUTED_FG).line_through(),
            TodoState::Going => s.text_color(crate::ui::paint::FOREGROUND).font_weight(FontWeight::MEDIUM),
            TodoState::Waiting | TodoState::Failed => s.text_color(crate::ui::paint::FOREGROUND),
        });
    let row = view()
        .flex_row()
        .items_start()
        .gap_2()
        .child(view().h(px(ROW)).items_center().justify_center().child(marked))
        .child(written);
    if !live || untracked(state) != TodoState::Going {
        return row;
    }
    // The one it is on shows as the list opens, however many come before it: a remote's arrows
    // scroll the conversation. Only a row on screen can be scrolled to, which it is from the next frame.
    let going = element_ref();
    drop(spawn(async move {
        next_frame().await;
        going.reveal(RevealOptions::default().vertical(ScrollAlignment::Center).animated(false));
    }));
    row.element_ref(&going)
}

/// The to-dos as a turn left them, among what it did.
pub fn todos_card(items: impl Fn() -> Vec<Todo> + Copy + 'static) -> View {
    card(items, signal(false), false, None)
}

/// The to-dos of the open session, above the Line. A remote's button opens and closes them, and Back
/// closes them, while `in_reach`.
pub fn docked_todos(
    items: impl Fn() -> Vec<Todo> + Copy + 'static,
    in_reach: impl Fn() -> bool + Copy + 'static,
) -> View {
    let open = signal(false);
    let badge = current_keybindings().map(|kb| answer_remote(kb, open, in_reach));
    card(items, open, true, badge)
}

/// Lets a remote open and close the to-dos, and gives the badge that names its button while it does.
fn answer_remote(kb: Keybindings, open: Signal<bool>, in_reach: impl Fn() -> bool + Copy + 'static) -> AnyElement {
    let in_reach = move || kb.on_open_session() && in_reach();
    let toggles = move || in_reach() && !kb.kept_by_card(ActionId::SessionTodos);
    kb.register_action_when(ActionId::SessionTodos, toggles, move || {
        open.update(|open| *open = !*open);
        true
    });
    // Ahead of a card that Back would turn down: a list closed by mistake opens again, an answer doesn't.
    kb.nav().register_nav(
        NavPriority::Surface,
        move || open.get() && in_reach(),
        NavHandlers {
            back: Some(Rc::new(move || {
                open.set(false);
                true
            })),
            ..NavHandlers::default()
        },
    );
    action_badge(ActionId::SessionTodos, false, toggles).into_element()
}

/// `docked` above the Line, where the to-dos are those of what goes on now.
fn card(
    items: impl Fn() -> Vec<Todo> + Copy + 'static,
    open: Signal<bool>,
    docked: bool,
    badge: Option<AnyElement>,
) -> View {
    let counts = move || counted(&items());
    let going = move || items().into_iter().find(|item| item.state == TodoState::Going).map(|item| item.text);
    let headline = move || {
        let now = (docked && !open.get()).then(going).flatten();
        now.map(SharedString::from).unwrap_or_else(|| tr("sessions.turn.todos.title"))
    };
    let tally = move || {
        let (done, all) = counts();
        tr_args("sessions.turn.todos.tally", &[("done", &done), ("all", &all)])
    };
    let chevron = move || match (docked, open.get()) {
        (_, true) => Icon::ChevronDown,
        (true, false) => Icon::ChevronUp,
        (false, false) => Icon::ChevronRight,
    };
    let head = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .min_h(px(if room::fingers() { room::small() } else { 36.0 }))
        .transition_all()
        .duration(motion::INSTANT)
        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            let (done, all) = counts();
            let key = if open.get() { "sessions.turn.todos.hide_a11y" } else { "sessions.turn.todos.show_a11y" };
            Some(tr_args(key, &[("done", &done), ("all", &all)]))
        })
        .on_press(move || open.update(|open| *open = !*open))
        .nav_focus_scoped(NavZone::Session, if docked { 1 } else { 10 }, 50, false, move || {
            open.update(|open| *open = !*open);
            true
        })
        .child(ring(counts))
        .child(label(headline, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1).font_weight(FontWeight::MEDIUM))
        .child(label(tally, Type::Meta).tabular_nums().text_color(crate::ui::paint::MUTED_FG))
        .child(badge)
        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(chevron, 14.0)));
    let keyed = move || items().into_iter().enumerate().collect::<Vec<_>>();
    let list = when(
        move || open.get(),
        move || {
            let rows =
                each(keyed, |(at, item): &(usize, Todo)| (*at, item.text.clone()), move |item, _| row(item, docked));
            scroll()
                .max_h(px(MOST))
                .label(crate::i18n::Tr("sessions.turn.todos.title"))
                .child(view().px_3().py_2().gap_2().child(rows))
        },
    );
    view()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .overflow_hidden()
        .test_id("todos")
        .child(head)
        .child(list)
}
