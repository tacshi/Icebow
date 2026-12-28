//! The lines beside a conversation: one for each message the person sent, and what each was about
//! as the pointer comes to it.

use std::time::Duration;

use nsh_core::{AccessibilityCurrent, AccessibilityState, keymap::When, prelude::*};

use super::{
    Gist, Mark, Marks,
    stack::{Lines, Stack},
};
use crate::{
    i18n::tr,
    timeline::{HostClock, ago},
    ui::{
        button::focus_ring,
        layout::overlay_presence,
        motion, paint, room,
        text::{STRONG, Type, label},
        tokens,
    },
};

/// How long the pointer rests on a line before its preview shows: on the way to the list of sessions
/// it only passes by.
const REST: Duration = Duration::from_millis(80);
/// How thick a line is: thin enough for many close together to stay quiet.
const THICK: f32 = 1.5;
const PREVIEW: f32 = 270.0;
/// The room a preview is in the middle of, taller than any.
const PREVIEW_ROOM: f32 = 160.0;
const BESIDE: f32 = 8.0;

/// How much of a line shows while it is pressed.
const PRESSED: f32 = 0.6;

/// Whether there is room for lines, and something finer than a finger to press them with.
fn fits() -> bool {
    !room::fingers()
}

/// How many of `count` lines grow in from the edge as they first show, and do not spring out: all but
/// the second message sent, whose line comes with that of the first, `alone` until then.
fn opening(count: usize, alone: bool) -> usize {
    if alone && count == 2 { 1 } else { count }
}

/// Which line to go to from another, up to the last.
type Step = fn(usize, usize) -> usize;

/// The keys that move the keyboard from line `at` to another, up to the `last`.
const KEYS: [(&str, Step); 4] = [
    ("up", |at, _| at.saturating_sub(1)),
    ("down", |at, last| (at + 1).min(last)),
    ("home", |_, _| 0),
    ("end", |_, last| last),
];

impl Marks {
    /// The lines, over the left edge of the pane the conversation is in. The last is alive while the
    /// agent `works`.
    pub fn rail(self, works: impl Fn() -> bool + Copy + 'static) -> AnyElement {
        let count = computed(move || self.all.with(Vec::len));
        let alone = stored(false);
        effect(move || {
            if count.get() == 1 {
                alone.replace(true);
            }
        });
        let many = computed(move || count.get() > 1);
        when(
            move || many.get() && fits(),
            move || self.lines(works, opening(count.get_untracked(), alone.with(|alone| *alone))),
        )
        .into_element()
    }

    /// The lines, of which the first `at_first` were there before.
    fn lines(self, works: impl Fn() -> bool + Copy + 'static, at_first: usize) -> View {
        let pane = signal(Size::<Points>::default());
        let count = computed(move || self.all.with(Vec::len));
        let stack = computed(move || Stack::of(count.get(), pane.get().height.0));
        let sizes = computed(move || Lines::within((pane.get().width.0 - room::COLUMN) / 2.0));
        let read = computed(move || {
            let read = self.read.get();
            self.all.with(|all| all.iter().position(|mark| Some(mark.place) == read))
        });
        // How far down the stack the pointer is, while it is on it.
        let pointer = signal(None::<f32>);
        // The line the keyboard is on.
        let focus = signal(None::<usize>);
        // The one Tab comes to: the keyboard goes on to the others with the arrow keys.
        let stop = computed(move || focus.get().or(read.get()).unwrap_or_default());
        // How far down the stack the line pointed at is, by the pointer or by the keyboard.
        let aim = computed(move || pointer.get().or_else(|| focus.get().map(|index| stack.get().middle(index))));
        let by_keyboard = computed(move || focus.get().is_some());
        effect(move || {
            if !by_keyboard.get() {
                return;
            }
            for (key, to) in KEYS {
                let options = KeyOptions { when: When::NotEditing, repeat: true, ..KeyOptions::default() };
                on_key_with(key, options, move |_: &str| {
                    let last = count.get_untracked().saturating_sub(1);
                    focus.update(|at| *at = at.map(|at| to(at, last)));
                });
            }
        });
        let shift = signal(0.0_f32);
        effect(move || {
            let to = stack.get().shift(stop.get());
            // Lines never move away from under the pointer.
            if pointer.get().is_none() && shift.get_untracked() != to {
                shift.set(to);
            }
        });
        let row = move |mark: ReadSignal<Mark>, index: ReadSignal<usize>| {
            let place = mark.with_untracked(|mark| mark.place);
            let begins = index.get_untracked();
            let line = motion().entering(if begins < at_first {
                motion::mark_opens(begins, at_first)
            } else {
                motion::mark_sent()
            });
            let here = computed(move || read.get() == Some(index.get()));
            let near = computed(move || aim.get().is_some_and(|y| stack.get().nearest(y) == index.get()));
            let alive = computed(move || works() && index.get() + 1 == count.get());
            let focused = computed(move || focus.get() == Some(index.get()));
            let button = element_ref();
            effect(move || {
                if focused.get() {
                    button.focus();
                }
            });
            // How much of the longest it may be a line shows.
            let share =
                computed(move || sizes.get().long(stack.get(), index.get(), here.get(), aim.get()) / sizes.get().most);
            let was_alive = std::cell::Cell::new(false);
            effect(move || {
                let now = alive.get();
                if was_alive.replace(now) == now {
                    return;
                }
                if now {
                    let _ = line.play(motion::mark_breathes());
                } else {
                    let _ = line.value(MotionChannel::Opacity).timing(
                        1.0,
                        motion::duration_ms(motion::BASE),
                        Easing::EaseOut,
                    );
                }
            });
            let pace = move || motion::duration_ms(if aim.get().is_some() { motion::INSTANT } else { motion::BASE });
            let color = move || {
                if alive.get() {
                    paint::LIVE()
                } else if here.get() || near.get() {
                    paint::FOREGROUND()
                } else {
                    tokens::faint_line()
                }
            };
            // Not `nsh_base::button()`, which does not tell of the keyboard coming to it.
            view()
                .element_ref(&button)
                .h(move || px(stack.get().pitch))
                .justify_center()
                .pl(move || px(sizes.get().edge))
                .opacity(move || stack.get().shows(index.get(), shift.get()))
                .active(|s| s.opacity(PRESSED))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label(move || mark.with(|mark| mark.words.clone()))
                .accessibility_state(move || AccessibilityState {
                    current: here.get().then_some(AccessibilityCurrent::True),
                    ..AccessibilityState::default()
                })
                .focusable(move || stop.get() == index.get())
                .on_focus(move || {
                    // A press may give it the keyboard as well, and is no way there by it.
                    if pointer.get_untracked().is_none() {
                        focus.set(Some(index.get_untracked()));
                    }
                })
                .on_blur(move || {
                    if focused.get_untracked() {
                        focus.set(None);
                    }
                })
                .on_press(move || self.go(place))
                .child(
                    view().origin_left().bind_motion(&line).child(
                        view()
                            .h(px(THICK))
                            .w(move || px(sizes.get().most))
                            .rounded_full()
                            .origin_left()
                            .scale_x(move || share.get())
                            .bg(color)
                            .style_when(move || focused.get(), focus_ring)
                            .transition()
                            .duration(pace)
                            .ease_out(),
                    ),
                )
        };
        let strip = view()
            .w(move || px(sizes.get().strip()))
            .h(move || px(stack.get().tall))
            .overflow_hidden()
            .role(AccessibilityRole::List)
            .label(|| tr("sessions.turn.marks.yours"))
            .test_id("marks")
            .on_wheel(move |wheel: &WheelEvent| self.reading.step(wheel.delta.points(Points(1.0)).y.0))
            .child(
                view()
                    .h(move || px(stack.get().all()))
                    .translate_y(move || px(-shift.get()))
                    .transition_transform()
                    .duration(motion::duration_ms(motion::BASE))
                    .ease_out()
                    .on_mouse_move(move |mouse: &MouseEvent| pointer.set(Some(mouse.position.y.0)))
                    .on_mouse_leave(move |_: &MouseEvent| pointer.set(None))
                    .child(each(move || self.all.get(), |mark: &Mark| mark.place, row)),
            );
        let near = computed(move || aim.get().map(|y| stack.get().nearest(y)));
        let down = move |index: usize| {
            let stack = stack.get();
            (pane.get().height.0 - stack.tall) / 2.0 + stack.middle(index) - shift.get()
        };
        let beside = move || sizes.get().strip() + BESIDE;
        let wide = move || PREVIEW.min(pane.get().width.0 - beside() - room::INSET);
        view()
            .absolute()
            .inset_0()
            .justify_center()
            .items_start()
            .pointer_events(PointerEvents::BoxNone)
            .on_layout(move |bounds: &Bounds<Points>| pane.set(bounds.size))
            .child(strip)
            .child(self.preview(near, move || by_keyboard.get_untracked(), down, beside, wide))
    }

    /// What the message whose line is `near`est to what points at them was about, moving along with it.
    /// It shows `at_once` for the keyboard, which does not pass by as a pointer does.
    fn preview(
        self,
        near: Memo<Option<usize>>,
        at_once: impl Fn() -> bool + 'static,
        down: impl Fn(usize) -> f32 + Copy + 'static,
        beside: impl Fn() -> f32 + Copy + 'static,
        wide: impl Fn() -> f32 + Copy + 'static,
    ) -> AnyElement {
        let up = signal(false);
        // The last one near stays in it as it goes.
        let picked = signal(0_usize);
        effect(move || {
            let Some(index) = near.get() else {
                up.set(false);
                return;
            };
            picked.set(index);
            if at_once() {
                up.set(true);
            } else if !up.get_untracked() {
                drop(set_timeout(REST, move || {
                    if untracked(|| near.try_get()).flatten().is_some() {
                        up.set(true);
                    }
                }));
            }
        });
        let clock = HostClock::provided();
        let (card, _, shown) = overlay_presence(move || up.get(), motion::mark_peeks, motion::mark_hides);
        when(shown, move || {
            let gist = computed(move || self.gist(picked.get()).unwrap_or_default());
            let when_and_how_long = move || {
                let Gist { at, work, .. } = gist.get();
                let sent = (at > 0).then(|| SharedString::from(ago(clock.now_ms(), at)));
                SharedString::from(sent.into_iter().chain(work).collect::<Vec<_>>().join(" \u{b7} "))
            };
            let reply = move || gist.with(|gist| gist.reply.clone());
            view()
                .absolute()
                .top_0()
                .left(move || px(beside()))
                .w(move || px(wide()))
                .h(px(PREVIEW_ROOM))
                .justify_center()
                .pointer_events(PointerEvents::None)
                .accessibility_elements_hidden(true)
                .translate_y(move || px(down(picked.get()) - PREVIEW_ROOM / 2.0))
                .transition_transform()
                .duration(motion::duration_ms(motion::INSTANT))
                .ease_out()
                .child(
                    view()
                        .bind_motion(&card)
                        .origin_left()
                        .gap_0p5()
                        .px_3()
                        .py_2p5()
                        .rounded(paint::CORNER_MD)
                        .border_1()
                        .border_color(paint::BORDER)
                        .bg(paint::POPOVER)
                        .shadow_lg()
                        .test_id("mark-preview")
                        .child(
                            label(move || gist.with(|gist| gist.words.clone()), Type::Step)
                                .font_weight(STRONG)
                                .text_color(paint::POPOVER_FG)
                                .number_of_lines(2),
                        )
                        .child(when(
                            move || reply().is_some(),
                            move || {
                                label(move || reply().unwrap_or_default(), Type::Meta)
                                    .text_color(paint::MUTED_FG)
                                    .number_of_lines(2)
                            },
                        ))
                        .child(
                            label(when_and_how_long, Type::Micro)
                                .pt_1()
                                .text_color(paint::MUTED_FG)
                                .tabular_nums()
                                .number_of_lines(1),
                        ),
                )
        })
        .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::opening;

    #[test]
    fn the_second_message_sent_springs_out_beside_the_first() {
        assert_eq!(opening(2, true), 1);
        assert_eq!(opening(2, false), 2, "both were there as the conversation opened");
        assert_eq!(opening(9, true), 9, "its earlier messages came in late");
    }
}
