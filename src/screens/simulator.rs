use std::time::Duration;

use gannet_proto::{SimulatorButton, System};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::terminal::Stands;
use crate::{
    simulator::Simulators,
    ui::{
        BAR, BarButton, Corner, INSTANT, Icon, Ink, LineField, MARGIN, STRONG, Size, Type, Variant, arriving,
        away_glyph, button as text_button, compact, corner, corner_icon_button_of, device_picture, foot_icon_button,
        icon_of, ink, label, room_above, room_below, tool_button,
    },
};

const HEAD: f32 = 34.0;
const STAGE_HEAD: f32 = 48.0;
const STAGE_PAD_X: f32 = 28.0;
const STAGE_PAD_Y: f32 = 20.0;
const DEVICE_RADIUS: f32 = 28.0;
const SHAPE: f32 = 9.0 / 19.5;
const LOWEST: f32 = 240.0;
const TALLEST: f32 = 600.0;
const NARROWEST: f32 = 248.0;
const SHARP: f32 = 2.0;
const MOST_PIXELS: f32 = 1080.0;
const GRIP: f32 = 14.0;
const SCRIM: f32 = 0.85;
const FADE: f32 = 22.0;
const LINGER: Duration = Duration::from_secs(3);
const TAB: f32 = 28.0;

fn kind(system: System) -> &'static str {
    match system {
        System::Ios => "simulator",
        System::Android => "emulator",
    }
}

pub(crate) fn button(simulators: Simulators) -> impl IntoElement {
    let open = move || simulators.is_open();
    when(
        move || simulators.current().is_some(),
        move || {
            tool_button(Icon::Phone, move || name(simulators), open)
                .mr_1()
                .test_id(KEY)
                .on_press(move || simulators.toggle())
        },
    )
}

/// The simulator's tool in the system's bar (tablets), for the computer spoken to.
pub(crate) fn bar_button(simulators: impl Fn() -> Simulators + Copy + 'static) -> BarButton {
    BarButton::new(KEY, Icon::Phone, "iphone", move || name(simulators()), move || simulators().toggle())
        .shown_when(move || simulators().current().is_some())
}

pub(crate) const KEY: &str = "simulator-button";

pub(crate) fn name(simulators: Simulators) -> SharedString {
    match simulators.current() {
        Some(simulator) => format!("{} {}", simulator.name, kind(simulator.system)).into(),
        None => "Simulator".into(),
    }
}

/// Whether the head shows over the picture: it does as the simulator opens, and goes a while after
/// it shows, so it covers nothing for long; the tab beside the simulator brings it back or hides it.
/// On a phone the Line comes and goes with it, and it stays while the Line is `typing`, going a
/// while after the Line is left.
#[derive(Clone, Copy)]
struct Head {
    shown: Signal<bool>,
    round: Signal<u32>,
    typing: Memo<bool>,
}

impl Head {
    fn new(simulators: Simulators, typing: impl Fn() -> bool + 'static) -> Self {
        let head = Self { shown: signal(false), round: signal(0), typing: computed(typing) };
        // Leaving the Line lets the head go a while later.
        effect(move || {
            if !head.typing.get() && untracked(|| head.shown.get()) {
                untracked(|| head.show(true));
            }
        });
        // Only as it opens: filling the window or going back to one keeps it open.
        let open = computed(move || simulators.is_open());
        effect(move || {
            if open.get() {
                untracked(|| head.show(true));
            }
        });
        head
    }

    fn shown(self) -> bool {
        self.shown.get()
    }

    fn show(self, shown: bool) {
        self.shown.set(shown);
        self.round.update(|round| *round += 1);
        let round = self.round.get_untracked();
        if shown {
            spawn(async move {
                timer(LINGER).await;
                if self.round.try_get() == Some(round) && self.typing.try_get() == Some(false) {
                    let _ = self.shown.try_set(false);
                }
            });
        }
    }

    fn toggle(self) {
        self.show(!self.shown.get_untracked());
    }
}

/// The tab beside the simulator, outside its picture, that shows and hides its head.
fn tab(head: Head) -> impl IntoElement {
    let glyph = move || if head.shown() { Icon::ChevronUp } else { Icon::ChevronDown };
    let name = move || -> SharedString { if head.shown() { "Hide the bar" } else { "Show the bar" }.into() };
    corner_icon_button_of(glyph, name).on_press(move || head.toggle()).test_id("simulator-tab")
}

fn head(simulators: Simulators, head: Head) -> impl IntoElement {
    let name =
        move || -> SharedString { simulators.current().map(|simulator| simulator.name).unwrap_or_default().into() };
    let android = move || simulators.current().is_some_and(|simulator| simulator.system == System::Android);
    let tool = |glyph: Icon, name: &'static str| foot_icon_button(glyph, move || name.into());
    let resize = move || {
        dynamic(move || {
            let (glyph, name) =
                if simulators.full() { (Icon::Shrink, "Back to a window") } else { (Icon::Expand, "Fill the window") };
            untracked(|| tool(glyph, name).on_press(move || simulators.toggle_full()))
        })
    };
    let back = move || tool(Icon::Back, "Back").on_press(move || simulators.press(SimulatorButton::Back));
    let tools = view()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(HEAD))
        .pl_3()
        .pr_1p5()
        .pointer_events(PointerEvents::BoxNone)
        .child(label(name, Type::Meta).number_of_lines(1).flex_1().min_w(px(0.0)).pointer_events(PointerEvents::None))
        .child(when(android, back))
        .child(tool(Icon::Home, "Home").on_press(move || simulators.press(SimulatorButton::Home)))
        .child(when(move || !compact(), resize))
        .child(tool(away_glyph(), "Hide the simulator").on_press(move || simulators.close()));
    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .h(px(HEAD + FADE))
        .bg_linear_to_b()
        .gradient_from(|| theme().background.opacity(SCRIM))
        .gradient_via(|| theme().background.opacity(SCRIM * 0.8))
        .gradient_via_position(Percentage(0.55))
        .gradient_to(|| theme().background.opacity(0.0))
        .pointer_events(move || if head.shown() { PointerEvents::BoxNone } else { PointerEvents::None })
        .opacity(move || if head.shown() { 1.0_f32 } else { 0.0 })
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .child(tools)
}

fn says(simulators: Simulators) -> impl IntoElement {
    let refused = move || simulators.refusal().is_some();
    let words = move || -> SharedString {
        if let Some(why) = simulators.refusal() {
            return why;
        }
        let name = simulators.current().map(|simulator| simulator.name).unwrap_or_default();
        format!("Asking for a picture of {name}\u{2026}").into()
    };
    let showing = move || !refused() && !simulators.source().is_empty();
    when(
        move || !showing(),
        move || {
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .gap_2()
                .p_3()
                .bg(|| theme().muted)
                .child(label(words, Type::Meta).text_color(|| theme().muted_foreground))
                .child(when(refused, move || {
                    text_button(Variant::Default, Size::Sm, "Try again").on_press(move || simulators.try_again())
                }))
        },
    )
}

/// The picture's room. Fitted to a narrow window's width, it is as tall as the picture at that
/// width, and what of it the window has no room for is cut off at the bottom.
fn body(simulators: Simulators, fitted_height: impl Fn() -> Option<f32> + Copy + 'static) -> impl IntoElement {
    let sharpen = move |bounds: &Bounds<Points>| {
        simulators.sharpen((bounds.size.width.0 * SHARP).min(MOST_PIXELS).round() as u32);
    };
    view()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || fitted_height().is_some(), |s| s.flex_none())
        .h(move || fitted_height().map_or(auto(), |height| Length::from(px(height))))
        .relative()
        .on_layout(sharpen)
        .child(
            device_picture(move || simulators.source(), move |from, to| simulators.touched(from, to))
                .test_id("simulator-screen"),
        )
        .child(says(simulators))
}

/// Whether the simulator fills the window above the Line: as the person chose, and always in a
/// narrow window, which leaves it no room to stand beside the conversation.
fn fills(simulators: Simulators) -> bool {
    simulators.full() || compact()
}

/// Fits a device of aspect ratio `shape` (width / height) inside a stage of `(room_w, room_h)`
/// with comfortable padding on all sides.
fn fit_device_frame(room_w: f32, room_h: f32, shape: f32) -> (f32, f32) {
    let avail_w = (room_w - 2.0 * STAGE_PAD_X).max(160.0);
    let avail_h = (room_h - 2.0 * STAGE_PAD_Y).max(200.0);
    let shape = shape.clamp(0.25, 2.5);
    let by_height_w = avail_h * shape;
    if by_height_w <= avail_w {
        (by_height_w.round(), avail_h.round())
    } else {
        (avail_w.round(), (avail_w / shape).round())
    }
}

/// Top toolbar shown in fullscreen stage mode: always visible, quiet, never overlapping the device.
fn stage_bar(simulators: Simulators) -> impl IntoElement {
    let name =
        move || -> SharedString { simulators.current().map(|simulator| simulator.name).unwrap_or_default().into() };
    let system_badge = move || -> SharedString {
        match simulators.current().map(|s| s.system) {
            Some(System::Ios) => "iOS".into(),
            Some(System::Android) => "Android".into(),
            None => SharedString::default(),
        }
    };
    let android = move || simulators.current().is_some_and(|simulator| simulator.system == System::Android);
    let tool = |glyph: Icon, label_text: &'static str| foot_icon_button(glyph, move || label_text.into());
    let back = move || tool(Icon::Back, "Back").on_press(move || simulators.press(SimulatorButton::Back));
    let controls = view()
        .flex_row()
        .items_center()
        .gap_1()
        .px_1p5()
        .py_1()
        .rounded_full()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .shadow_sm()
        .child(when(android, back))
        .child(tool(Icon::Home, "Home").on_press(move || simulators.press(SimulatorButton::Home)))
        .child(tool(Icon::Shrink, "Back to a window").on_press(move || simulators.toggle_full()))
        .child(tool(Icon::Close, "Hide the simulator").on_press(move || simulators.close()));
    let title = view()
        .flex_row()
        .items_center()
        .gap_2()
        .min_w(px(0.0))
        .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Phone, 15.0)))
        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0))
        .child(when(
            move || !system_badge().is_empty(),
            move || {
                view()
                    .px_1p5()
                    .py(px(1.0))
                    .rounded_full()
                    .bg(|| theme().card)
                    .border_1()
                    .border_color(|| theme().border)
                    .child(label(system_badge, Type::Micro).text_color(|| theme().muted_foreground))
            },
        ));
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap_3()
        .h(px(STAGE_HEAD))
        .px_4()
        .child(title)
        .child(controls)
}

fn window_of(
    simulators: Simulators,
    terminal: impl Fn() -> Stands + Copy + 'static,
    room: Signal<nsh_core::Size<Points>>,
    field: LineField,
) -> impl IntoElement {
    let below = room_below();
    let (lift, shown) = arriving(move || simulators.is_open());
    let filled = move || fills(simulators);
    // Fullscreen on wide screens (desktop / iPad): takes over the whole viewport with a calm
    // studio stage backdrop, always-visible toolbar, and framed device presentation.
    let stage_full = move || simulators.full() && !compact();
    // A narrow window gives the simulator its whole width, and a phone all of its height too
    // while the head is hidden: the Line comes back with the head, and the picture is cut off
    // above it.
    let fitted = compact;
    let phone_fill = move || compact() && !is_desktop();
    let shown_head = Head::new(simulators, move || phone_fill() && field.is_focused());
    let covers = move || stage_full() || (phone_fill() && !shown_head.shown());
    // The Line covered while it has the keyboard lets it go, and has it back as it shows again.
    let covering = computed(move || covers() && simulators.is_open());
    effect(move || {
        let covering = covering.get();
        untracked(|| field.covered(covering));
    });
    let shape = move || simulators.size().map_or(SHAPE, |(width, height)| (width / height.max(1.0)) as f32);
    let over = room_above();
    let above = move || BAR.max(over());
    let tallest = move || window().height.0 - above() - below() - 2.0 * MARGIN;
    let tall = move || {
        let first = (window().height.0 * 0.55).clamp(LOWEST, TALLEST);
        simulators.float_height().unwrap_or(first).clamp(LOWEST, tallest().max(LOWEST))
    };
    let wide = move || (tall() * shape()).max(NARROWEST);
    let right = move || {
        let alone = 2.0 * MARGIN;
        match terminal() {
            Stands::Floating(width) if 2.0 * alone + width + MARGIN + wide() <= window().width.0 => {
                alone + width + MARGIN
            }
            _ => alone,
        }
    };
    // A terminal filling the window covers the simulator, but for one the person had fill a wide
    // window too. In a narrow window the terminal comes over it, and the simulator is back once
    // the terminal is put away.
    let hidden = move || !shown() || (terminal() == Stands::Filling && (compact() || !simulators.full()));
    // The grip is at the bottom-left corner, away from the bar it hangs from.
    let grip = move || {
        let began = signal(0.0_f32);
        view()
            .absolute()
            .left(px(0.0))
            .bottom(px(0.0))
            .size(px(GRIP))
            .hover(|s| s.bg(|| theme().ring))
            .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
            .keep_touches(true)
            .on_responder_grant(move |_: &ResponderEvent| began.set(untracked(tall)))
            .on_responder_move(move |event: &ResponderEvent| {
                let moved = event.gesture.delta;
                let grown = moved.y.0.max(-moved.x.0 / untracked(shape));
                simulators.size_float(began.get_untracked() + grown);
            })
            .test_id("simulator-resize")
    };
    let top_at = move || {
        if stage_full() {
            0.0
        } else if filled() {
            over()
        } else {
            over() + MARGIN
        }
    };
    let top = move || Length::from(px(top_at()));
    let bottom_at = move || if covers() { 0.0 } else { below() };
    let bottom = move || {
        if fitted() || !filled() { auto() } else { Length::from(px(bottom_at())) }
    };
    let picture_height = move || room.with(|room| room.width.0) / shape();
    let fitted_height = move || fitted().then(picture_height);
    let height = move || {
        if fitted() {
            let room = room.with(|room| room.height.0) - top_at() - bottom_at();
            Length::from(px(picture_height().min(room.max(0.0))))
        } else if filled() {
            auto()
        } else {
            px(tall()).into()
        }
    };
    // The tab stands under the floating simulator, or in its bottom corner on phones; not needed
    // in fullscreen stage mode where the top bar is always visible.
    let tab = when(
        move || !stage_full(),
        move || {
            view()
                .absolute()
                .right(px(MARGIN))
                .bottom(move || {
                    if filled() {
                        let inset = if covers() { safe_area().bottom.0 } else { 0.0 };
                        px(MARGIN + inset)
                    } else {
                        px(-TAB)
                    }
                })
                .child(tab(shown_head))
        },
    );
    let stage_room = signal(nsh_core::Size::<Points>::default());
    let stage_frame = move || {
        let size = stage_room.get();
        fit_device_frame(size.width.0, size.height.0, shape())
    };
    let content = dynamic(move || {
        if stage_full() {
            let device = view()
                .w(move || px(stage_frame().0))
                .h(move || px(stage_frame().1))
                .rounded(px(DEVICE_RADIUS))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_2xl()
                .overflow_hidden()
                .child(body(simulators, || None));
            let stage = view()
                .flex_1()
                .min_h(px(0.0))
                .items_center()
                .justify_center()
                .on_layout(move |bounds: &Bounds<Points>| {
                    if stage_room.get_untracked() != bounds.size {
                        stage_room.set(bounds.size);
                    }
                })
                .child(device);
            return view()
                .flex_1()
                .min_h(px(0.0))
                .bg(|| ink(Ink::Stage))
                .overflow_hidden()
                .child(stage_bar(simulators))
                .child(stage)
                .into_element();
        }
        view()
            .flex_1()
            .min_h(px(0.0))
            .bg(|| theme().background)
            .border_1()
            .border_color(|| theme().border)
            .overflow_hidden()
            .style_when(move || !filled(), |s| s.rounded(corner(Corner::Large)).shadow_xl())
            .child(body(simulators, fitted_height))
            .child(head(simulators, shown_head))
            .into_element()
    });
    view()
        .absolute()
        .style_when(hidden, |s| s.hidden())
        .bind_motion(&lift)
        .origin_top_right()
        .style_when(filled, |s| s.origin_top())
        .left(move || if filled() { Length::from(px(0.0)) } else { auto() })
        .top(top)
        .right(move || px(if filled() { 0.0 } else { right() }))
        .bottom(bottom)
        .w(move || if filled() { auto() } else { Length::from(px(wide())) })
        .h(height)
        .test_id("simulator")
        .child(content)
        .child(when(move || !filled(), grip))
        .child(tab)
}

pub(crate) fn panel(
    simulators: Simulators,
    terminal: impl Fn() -> Stands + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let room = signal(nsh_core::Size::<Points>::default());
    view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size))
        .child(window_of(simulators, terminal, room, field))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_device_frame_preserves_aspect_ratio_inside_stage() {
        let (w, h) = fit_device_frame(1194.0, 780.0, 9.0 / 19.5);
        assert_eq!(h, 740.0);
        assert_eq!(w, (740.0_f32 * (9.0 / 19.5)).round());

        let (w2, h2) = fit_device_frame(400.0, 900.0, 1.0);
        assert_eq!(w2, 344.0);
        assert_eq!(h2, 344.0);
    }
}
