use crate::ui::room;
use icebow_proto::{Todo, TodoState};
use nsh_base::theme;
use nsh_core::{RevealOptions, ScrollAlignment, color::Rgba, element::ImageSrc, prelude::*};

use crate::{
    i18n::{tr, tr_args},
    keybindings::{ActionId, Keybindings, NavZone, current_keybindings},
    ui::{
        button::{NavFocusable, action_badge, focus_ring},
        icons::{Icon, data_url, icon, icon_of},
        motion,
        session::parallel_tree::quiet_panel_card,
        status::crisp_ring,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

const MARK: f32 = 16.0;
const ROW: f32 = 19.0;
const MOST: f32 = 280.0;

fn counted(items: &[Todo]) -> (usize, usize) {
    (items.iter().filter(|item| item.state == TodoState::Done).count(), items.len())
}

fn svg_color(ink: AdaptiveColor) -> (String, f32) {
    let ink = Rgba::from(color(ink));
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    (format!("#{:02x}{:02x}{:02x}", byte(ink.r), byte(ink.g), byte(ink.b)), ink.a.clamp(0.0, 1.0))
}

fn ring(counts: impl Fn() -> (usize, usize) + Copy + 'static) -> impl IntoElement {
    let drawn = move || {
        let (done, all) = counts();
        let r = 6.2_f32;
        let around = 2.0 * std::f32::consts::PI * r;
        let filled = if all == 0 { 0.0 } else { around * done as f32 / all as f32 };
        let (track, track_a) = svg_color(theme().foreground.opacity(0.13));
        let (ink, _) = svg_color(tokens::ink(if all > 0 && done == all { Ink::Success } else { Ink::Live }));
        let arc = if filled > 0.0 {
            format!(
                r#"<circle cx="8" cy="8" r="{r}" fill="none" stroke="{ink}" stroke-width="2" stroke-linecap="round" stroke-dasharray="{filled:.2} {around:.2}" transform="rotate(-90 8 8)"/>"#
            )
        } else {
            String::new()
        };
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="{r}" fill="none" stroke="{track}" stroke-opacity="{track_a:.3}" stroke-width="2"/>{arc}</svg>"#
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
                view().size(px(10.0)).rounded_full().border_1().border_color(|| theme().muted_foreground.opacity(0.55)),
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
            TodoState::Done | TodoState::Skipped => {
                s.text_color(|| theme().muted_foreground.opacity(0.84)).line_through()
            }
            TodoState::Going => s.text_color(crate::ui::paint::FOREGROUND).font_weight(FontWeight::MEDIUM),
            TodoState::Failed => s.text_color(crate::ui::paint::DESTRUCTIVE),
            TodoState::Waiting => s.text_color(crate::ui::paint::FOREGROUND),
        });
    let row = view()
        .flex_row()
        .items_start()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(move || match state() {
            TodoState::Going if live => tokens::ink(Ink::LiveWash).opacity(0.52),
            TodoState::Failed => tokens::ink(Ink::DangerWash).opacity(0.52),
            TodoState::Done | TodoState::Skipped | TodoState::Waiting | TodoState::Going => theme().card.opacity(0.0),
        })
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
    kb.register_action_when(ActionId::SessionTodos, in_reach, move || {
        open.update(|open| *open = !*open);
        true
    });
    // A list closed by mistake opens again, and a card turned down does not come back.
    kb.register_dismissed_first(move || open.get() && in_reach(), move || open.set(false));
    action_badge(ActionId::SessionTodos, false, in_reach).into_element()
}

/// `docked` above the Line, where the to-dos are those of what goes on now.
fn card(
    items: impl Fn() -> Vec<Todo> + Copy + 'static,
    open: Signal<bool>,
    docked: bool,
    badge: Option<AnyElement>,
) -> View {
    let counts = move || counted(&items());
    let has_going = move || items().iter().any(|item| item.state == TodoState::Going);
    // Inline timeline cards belong to finished turns; only the docked bar above the Line is live.
    let is_live = move || docked && has_going();
    let has_failed = move || items().iter().any(|item| item.state == TodoState::Failed);
    let all_done = move || {
        let (done, all) = counts();
        all > 0 && done == all
    };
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
    let tally_pill = view()
        .px_1p5()
        .h(px(19.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(5.5))
        .bg(move || {
            if all_done() {
                tokens::ink(Ink::SuccessWash)
            } else if has_failed() {
                tokens::ink(Ink::DangerWash)
            } else if is_live() {
                tokens::ink(Ink::LiveWash)
            } else {
                theme().muted
            }
        })
        .child(label(tally, Type::Micro).font_weight(STRONG).tabular_nums().number_of_lines(1).text_color(move || {
            if all_done() {
                tokens::ink(Ink::Success)
            } else if has_failed() {
                theme().destructive
            } else if is_live() {
                tokens::ink(Ink::Live)
            } else {
                theme().muted_foreground
            }
        }));
    let head = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .min_h(px(if room::fingers() { room::small() } else { 38.0 }))
        .transition_all()
        .duration(motion::INSTANT)
        .hover(|s| s.bg(|| theme().muted.opacity(0.55)))
        .focus_visible(focus_ring)
        .test_id("todos-toggle")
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
        .child(label(headline, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1).font_weight(STRONG))
        .child(tally_pill)
        .child(badge)
        .child(
            view()
                .size(px(20.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon_of(chevron, 13.0)),
        );
    let progress_strip = when(
        move || open.get(),
        move || {
            let share = move || {
                let (done, all) = counts();
                if all == 0 { 0.0 } else { (done as f32 / all as f32).clamp(0.0, 1.0) }
            };
            view()
                .w_full()
                .h(px(2.0))
                .bg(|| theme().border.opacity(0.65))
                .overflow_hidden()
                .accessibility_elements_hidden(true)
                .child(when(
                    move || share() > 0.0,
                    move || {
                        view()
                            .h_full()
                            .transition_all()
                            .duration(motion::BASE)
                            .ease_out()
                            .style_with(move |s| s.w(relative(share())))
                            .bg(move || if all_done() { tokens::ink(Ink::Success) } else { tokens::ink(Ink::Live) })
                    },
                ))
        },
    );
    let keyed = move || items().into_iter().enumerate().collect::<Vec<_>>();
    let list = when(
        move || open.get(),
        move || {
            let rows =
                each(keyed, |(at, item): &(usize, Todo)| (*at, item.text.clone()), move |item, _| row(item, docked));
            scroll()
                .max_h(px(MOST))
                .label(crate::i18n::Tr("sessions.turn.todos.title"))
                .child(view().p_1p5().gap_0p5().child(rows))
        },
    );
    let inner = if docked {
        view().child(list).child(progress_strip).child(head)
    } else {
        view().child(head).child(progress_strip).child(list)
    };
    quiet_panel_card(is_live, inner).when(docked, |v| v.shadow_md()).when(!docked, |v| v.shadow_sm()).test_id("todos")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docked_todos_expands_upward_above_trigger_while_inline_expands_below() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn TodosBench() -> impl IntoElement {
            let inline_items = || {
                vec![
                    Todo { text: "Finish sidebar polish".into(), state: TodoState::Done },
                    Todo { text: "Review timeline cards".into(), state: TodoState::Waiting },
                ]
            };
            let docked_items = || {
                vec![
                    Todo { text: "Finish quota rings".into(), state: TodoState::Done },
                    Todo { text: "Unify todos card geometry".into(), state: TodoState::Going },
                    Todo { text: "Verify layout checks".into(), state: TodoState::Waiting },
                ]
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .w(px(460.0))
                    .p_3()
                    .gap_4()
                    .child(view().test_id("inline-wrap").child(todos_card(inline_items)))
                    .child(view().test_id("docked-wrap").child(docked_todos(docked_items, || true)))
            })
        }

        let mut config = EngineConfig::new(Root::of::<TodosBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(520.0), Points(620.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        // Docked card surfaces the active Going task while collapsed.
        app.wait_for("text:Unify todos card geometry")?;

        // Expand inline todos card: rows appear BELOW its trigger.
        app.press("label:/To-dos, 1 of 2 done\\. Show/")?;
        app.wait_for("text:Finish sidebar polish")?;
        let inline_head =
            app.screen().layout("label:/To-dos, 1 of 2 done\\. Hide/")?.ok_or("missing inline head")?.bounds;
        let inline_row = app.screen().layout("text:Finish sidebar polish")?.ok_or("missing inline row")?.bounds;
        assert!(
            inline_row.origin.y.0 >= inline_head.origin.y.0 + inline_head.size.height.0 - 0.5,
            "inline todos checklist must expand below header: head={inline_head:?}, row={inline_row:?}"
        );

        // Expand docked todos card: rows appear ABOVE its anchored bottom trigger.
        app.press("label:/To-dos, 1 of 3 done\\. Show/")?;
        app.wait_for("text:Verify layout checks")?;
        let docked_row = app.screen().layout("text:Verify layout checks")?.ok_or("missing docked row")?.bounds;
        let docked_head =
            app.screen().layout("label:/To-dos, 1 of 3 done\\. Hide/")?.ok_or("missing docked head")?.bounds;
        assert!(
            docked_row.origin.y.0 + docked_row.size.height.0 <= docked_head.origin.y.0 + 0.5,
            "docked todos checklist must expand ABOVE its anchored trigger: row={docked_row:?}, head={docked_head:?}"
        );
        Ok(())
    }

    #[test]
    fn finished_timeline_todos_card_does_not_animate_live_going_items() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn SettledGoingBench() -> impl IntoElement {
            let stale_going = || {
                vec![
                    Todo { text: "Completed step".into(), state: TodoState::Done },
                    Todo { text: "Interrupted step".into(), state: TodoState::Going },
                ]
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .w(px(460.0))
                    .p_3()
                    .gap_4()
                    .child(view().test_id("settled-card").child(todos_card(stale_going)))
                    .child(view().test_id("live-card").child(docked_todos(stale_going, || true)))
            })
        }

        let mut config = EngineConfig::new(Root::of::<SettledGoingBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(520.0), Points(480.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;

        // Settled timeline card keeps the static "To-dos" title (not active headline) and mounts
        // no live top-edge sheen, whereas the docked live card mounts the sheen while Going.
        app.wait_for("id:settled-card >> text:To-dos")?;
        app.wait_for("id:live-card >> text:Interrupted step")?;

        assert_eq!(
            app.screen().count("id:settled-card >> id:live-edge-sheen")?,
            0,
            "settled timeline todos card must not mount live sheen"
        );
        assert_eq!(
            app.screen().count("id:live-card >> id:live-edge-sheen")?,
            1,
            "docked live todos card should mount live sheen while Going"
        );
        Ok(())
    }
}
