//! The lines beside a conversation: one for each message the person sent, and what each was about
//! as the pointer comes to it.

use std::time::Duration;

use nsh_core::prelude::*;

use super::{
    Gist, Mark, Marks,
    stack::{Lines, Stack},
};
use crate::{
    i18n::tr,
    timeline::{HostClock, ago},
    ui::{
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

/// Whether there is room for lines and something to point at them with.
fn fits() -> bool {
    !room::compact() && (is_desktop() || room::panes())
}

impl Marks {
    /// The lines, over the left edge of the pane the conversation is in. The last is alive while the
    /// agent `works`.
    pub fn rail(self, works: impl Fn() -> bool + Copy + 'static) -> AnyElement {
        let many = computed(move || self.all.with(|all| all.len() > 1));
        when(move || many.get() && fits(), move || self.lines(works)).into_element()
    }

    fn lines(self, works: impl Fn() -> bool + Copy + 'static) -> View {
        let pane = signal((0.0_f32, 0.0_f32));
        let count = computed(move || self.all.with(Vec::len));
        let stack = computed(move || Stack::of(count.get(), pane.get().1));
        let lines = computed(move || Lines::within((pane.get().0 - room::COLUMN) / 2.0));
        let read = computed(move || {
            let read = self.read.get();
            self.all.with(|all| all.iter().position(|mark| Some(mark.place) == read))
        });
        // How far down the stack the pointer is, while it is on it.
        let pointer = signal(None::<f32>);
        let shift = signal(0.0_f32);
        effect(move || {
            let to = stack.get().shift(read.get().unwrap_or_default());
            // Lines never move away from under the pointer.
            if pointer.get().is_none() && shift.get_untracked() != to {
                shift.set(to);
            }
        });
        let at_first = untracked(|| count.get());
        let row = move |mark: ReadSignal<Mark>, index: ReadSignal<usize>| {
            let place = mark.with_untracked(|mark| mark.place);
            let begins = index.get_untracked();
            let line = motion().entering(if begins < at_first {
                motion::mark_opens(begins, at_first)
            } else {
                motion::mark_sent()
            });
            let here = computed(move || read.get() == Some(index.get()));
            let near = computed(move || pointer.get().is_some_and(|y| stack.get().nearest(y) == index.get()));
            let alive = computed(move || works() && index.get() + 1 == count.get());
            let long = computed(move || {
                lines.get().long(stack.get(), index.get(), here.get(), pointer.get()) / lines.get().most
            });
            let was_alive = std::cell::Cell::new(false);
            effect(move || {
                let now = alive.get();
                if was_alive.replace(now) == now {
                    return;
                }
                if now {
                    let _ = line.play(motion::mark_breathes());
                } else {
                    let _ = line.value(MotionChannel::Opacity).timing(1.0, motion::BASE, Easing::EaseOut);
                }
            });
            let pace =
                move || motion::duration_ms(if pointer.get().is_some() { motion::INSTANT } else { motion::BASE });
            let color = move || {
                if alive.get() {
                    paint::LIVE()
                } else if here.get() || near.get() {
                    paint::FOREGROUND()
                } else {
                    tokens::faint_line()
                }
            };
            view()
                .h(move || px(stack.get().pitch))
                .justify_center()
                .pl(move || px(lines.get().edge))
                .opacity(move || stack.get().shows(index.get(), shift.get()))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label(move || mark.with(|mark| mark.words.clone()))
                .focusable(false)
                .on_press(move || self.go(place))
                .child(
                    view().origin_left().bind_motion(&line).child(
                        view()
                            .h(px(THICK))
                            .w(move || px(lines.get().most))
                            .rounded_full()
                            .origin_left()
                            .scale_x(move || long.get())
                            .bg(color)
                            .transition()
                            .duration(pace)
                            .ease_out(),
                    ),
                )
        };
        let strip = view()
            .w(move || px(lines.get().strip()))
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
        let near = computed(move || pointer.get().map(|y| stack.get().nearest(y)));
        let down = move |index: usize| {
            let stack = stack.get();
            (pane.get().1 - stack.tall) / 2.0 + stack.middle(index) - shift.get()
        };
        let beside = move || lines.get().strip() + BESIDE;
        let wide = move || PREVIEW.min(pane.get().0 - beside() - room::INSET);
        view()
            .absolute()
            .inset_0()
            .justify_center()
            .items_start()
            .pointer_events(PointerEvents::BoxNone)
            .on_layout(move |bounds: &Bounds<Points>| pane.set((bounds.size.width.0, bounds.size.height.0)))
            .child(strip)
            .child(self.preview(near, down, beside, wide))
    }

    /// What the message whose line is `near` the pointer was about, moving along with it.
    fn preview(
        self,
        near: Memo<Option<usize>>,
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
            if !up.get_untracked() {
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
