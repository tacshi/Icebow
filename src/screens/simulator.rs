use gannet_proto::{SimulatorButton, System};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::terminal::Stands;
use crate::{
    simulator::Simulators,
    ui::{
        BAR, BarButton, Corner, Icon, MARGIN, Size, Type, Variant, arriving, away_glyph, button as text_button,
        compact, corner, device_picture, foot_icon_button, label, panels_hang, room_above, room_below, tool_button,
    },
};

const HEAD: f32 = 34.0;
const SHAPE: f32 = 9.0 / 19.5;
const LOWEST: f32 = 240.0;
const TALLEST: f32 = 600.0;
const NARROWEST: f32 = 248.0;
const SHARP: f32 = 2.0;
const MOST_PIXELS: f32 = 1080.0;
const GRIP: f32 = 14.0;
const SCRIM: f32 = 0.85;
const FADE: f32 = 22.0;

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

const KEY: &str = "simulator-button";

fn name(simulators: Simulators) -> SharedString {
    match simulators.current() {
        Some(simulator) => format!("{} {}", simulator.name, kind(simulator.system)).into(),
        None => "Simulator".into(),
    }
}

fn head(simulators: Simulators) -> impl IntoElement {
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
        .pointer_events(PointerEvents::BoxNone)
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

fn body(simulators: Simulators) -> impl IntoElement {
    let sharpen = move |bounds: &Bounds<Points>| {
        simulators.sharpen((bounds.size.width.0 * SHARP).min(MOST_PIXELS).round() as u32);
    };
    view()
        .flex_1()
        .min_h(px(0.0))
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

fn window_of(simulators: Simulators, terminal: impl Fn() -> Stands + Copy + 'static) -> impl IntoElement {
    let below = room_below();
    let (lift, shown) = arriving(move || simulators.is_open());
    let hangs = panels_hang();
    let filled = move || fills(simulators);
    let shape = move || simulators.size().map_or(SHAPE, |(width, height)| (width / height.max(1.0)) as f32);
    let over = room_above();
    let above = move || if hangs { BAR.max(over()) } else { MARGIN };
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
    // window too. In a narrow window the terminal is opened from the Line the simulator leaves in
    // view, so it comes over it, and the simulator is back once the terminal is put away.
    let hidden = move || !shown() || (terminal() == Stands::Filling && (compact() || !simulators.full()));
    // The grip is at the corner away from where it stands: bottom left when it hangs from the bar.
    let grip = move || {
        let began = signal(0.0_f32);
        let grip = view().absolute().left(px(0.0));
        let grip = if hangs { grip.bottom(px(0.0)) } else { grip.top(px(0.0)) };
        grip.size(px(GRIP))
            .hover(|s| s.bg(|| theme().ring))
            .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
            .keep_touches(true)
            .on_responder_grant(move |_: &ResponderEvent| began.set(untracked(tall)))
            .on_responder_move(move |event: &ResponderEvent| {
                let moved = event.gesture.delta;
                let down = if hangs { moved.y.0 } else { -moved.y.0 };
                let grown = down.max(-moved.x.0 / untracked(shape));
                simulators.size_float(began.get_untracked() + grown);
            })
            .test_id("simulator-resize")
    };
    let top = move || match (filled(), hangs) {
        (true, true) => Length::from(px(over())),
        (true, false) => px(0.0).into(),
        (false, true) => px(over() + MARGIN).into(),
        (false, false) => auto(),
    };
    let bottom = move || match (filled(), hangs) {
        (true, _) => Length::from(px(below())),
        (false, true) => auto(),
        (false, false) => px(below() + MARGIN).into(),
    };
    let window = view()
        .absolute()
        .bg(|| theme().background)
        .border_1()
        .border_color(|| theme().border)
        .overflow_hidden()
        .style_when(hidden, |s| s.hidden())
        .bind_motion(&lift);
    let window = match hangs {
        true => window.origin_top_right().style_when(filled, |s| s.origin_top()),
        false => window.origin_bottom_right().style_when(filled, |s| s.origin_bottom()),
    };
    window
        .left(move || if filled() { Length::from(px(0.0)) } else { auto() })
        .top(top)
        .right(move || px(if filled() { 0.0 } else { right() }))
        .bottom(bottom)
        .w(move || if filled() { auto() } else { Length::from(px(wide())) })
        .h(move || if filled() { auto() } else { Length::from(px(tall())) })
        .style_when(move || !filled(), |s| s.rounded(corner(Corner::Large)).shadow_xl())
        .test_id("simulator")
        .child(view().flex_1().child(body(simulators)).child(head(simulators)))
        .child(when(move || !filled(), grip))
}

pub(crate) fn panel(simulators: Simulators, terminal: impl Fn() -> Stands + Copy + 'static) -> impl IntoElement {
    view().absolute().inset(px(0.0)).pointer_events(PointerEvents::BoxNone).child(window_of(simulators, terminal))
}
