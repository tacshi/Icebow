use nsh_base::{input, theme};
use nsh_core::{AutoFill, ObjectPosition, element::ImageSrc, prelude::*};

use crate::ui::{
    button::{Size as Sized, Variant, button},
    tokens::{self, Corner},
};

pub fn screen_picture(
    sources: impl Fn() -> (SharedString, SharedString) + Copy + 'static,
    size: impl Fn() -> Option<(f64, f64)> + Copy + 'static,
    on_press: impl Fn(f64, f64) + Copy + 'static,
) -> View {
    let room = signal(Size::<Points>::default());
    let pressed = move |press: &PressEvent| {
        let Some((width, height)) = size() else { return };
        let natural = Size::new(Points(width as f32), Points(height as f32));
        let shown = ResizeMode::Contain.fit(natural, room.get_untracked(), ObjectPosition::CENTER);
        if shown.size.width.0 <= 0.0 || shown.size.height.0 <= 0.0 {
            return;
        }
        let x = f64::from((press.position.x.0 - shown.origin.x.0) / shown.size.width.0);
        let y = f64::from((press.position.y.0 - shown.origin.y.0) / shown.size.height.0);
        on_press(x, y);
    };
    let picture = when(
        move || !sources().0.is_empty(),
        move || {
            let before = move || {
                let (now, before) = sources();
                ImageSrc::from(if before.is_empty() { now } else { before })
            };
            image(move || ImageSrc::from(sources().0))
                .placeholder(before)
                .object_fit(ResizeMode::Contain)
                .w_full()
                .h_full()
        },
    );
    view()
        .flex_1()
        .min_h(px(0.0))
        .bg(|| theme().muted)
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label("The computer\u{2019}s screen")
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size))
        .on_press(pressed)
        .child(picture)
}

pub fn secret_field(
    name: &'static str,
    invites: impl IntoReactive<String>,
    on_send: impl Fn(String) + Copy + 'static,
) -> View {
    let typed = signal(String::new());
    let send = move || {
        let text = typed.get_untracked();
        if !text.is_empty() {
            on_send(text);
            typed.set(String::new());
        }
    };
    let field = input()
        .value(move || typed.get())
        .on_change(move |text: &str| typed.set(text.to_owned()))
        .on_submit(move |_: &str| send())
        .masked(true)
        .auto_fill(AutoFill::Password)
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name)
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .px_3()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card);
    let sending =
        button(Variant::Primary, Sized::Md, "Send").disabled(move || typed.with(String::is_empty)).on_press(send);
    view().flex_row().items_center().gap_2().child(field).child(sending)
}
