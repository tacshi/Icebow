use gannet_proto::Key;
use nsh_core::{desktop::WindowMode, element::desktop::current_window, prelude::*};

use crate::{
    host::{Host, device_name, off_thread},
    looking::Looking,
    ui::{
        Icon, Size, Type, Variant, button, filling, icon_button, icon_of, label, note, result_frame, screen_picture,
        secret_field, small_icon_button,
    },
    unlock,
};

/// What the picture of a computer's screen is to the person, said beside its name.
fn says(looking: &Looking) -> SharedString {
    if let Some(why) = looking.refused() {
        return why;
    }
    if looking.size().is_none() {
        "Asking for a picture of its screen\u{2026}".into()
    } else if looking.locked() {
        "It is locked. Type its password, and it unlocks.".into()
    } else if looking.asked() && !looking.whole() {
        "Its system is asking. Tap or type as you would at the computer.".into()
    } else if looking.asked() {
        "Its system is asking, somewhere on its screen. Tap or type as you would at the computer.".into()
    } else {
        "Nothing is asking now. Tap or type as you would at the computer.".into()
    }
}

pub(crate) fn screen(host: Host) -> impl IntoElement {
    when(
        move || host.looking().is_some(),
        move || {
            let looking = move || host.looking().unwrap_or_default();
            let name = move || host.host_name().unwrap_or_else(|| "The computer".into());
            let of = move || SharedString::from(format!("{} \u{00b7} {}", name(), says(&looking())));
            let face = face_id(host);
            let (typing, full) = (signal(false), signal(false));
            let sees = move || looking().refused().is_none();
            let tools = view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(when(
                    move || looking().asked() && sees(),
                    move || {
                        let words =
                            move || SharedString::from(if looking().whole() { "The question" } else { "Whole screen" });
                        button(Variant::Default, Size::Sm, words)
                            .on_press(move || host.see_whole_screen(!looking().whole()))
                    },
                ))
                .child(when(
                    move || !sees(),
                    move || button(Variant::Default, Size::Sm, "Try again").on_press(move || host.look_at_screen()),
                ))
                .child(when(
                    move || face.kept.get() && !looking().locked(),
                    move || button(Variant::Default, Size::Sm, "Forget password").on_press(move || face.forget()),
                ))
                .child(when(
                    move || sees() && !looking().locked(),
                    move || {
                        small_icon_button(Icon::Keyboard, || "Type on it".into())
                            .style_when(
                                move || typing.get(),
                                |s| s.bg(|| nsh_base::theme().muted).text_color(|| nsh_base::theme().foreground),
                            )
                            .on_press(move || typing.update(|typing| *typing = !*typing))
                    },
                ))
                .child(when(sees, move || {
                    small_icon_button(Icon::Expand, || "Full screen".into()).on_press(move || full.set(true))
                }));
            let picture = when(sees, move || {
                screen_picture(
                    move || looking().source(),
                    move |x, y| host.press_screen(x, y),
                    move |text| host.type_on_screen(text),
                    move |key| host.press_key_on_screen(key),
                    move || !full.get() && !looking().locked() && !typing.get(),
                )
            });
            let offer = when(
                move || face.offered.get(),
                move || {
                    let asks = format!(
                        "It unlocked. Keep its password on this {}, to unlock it with Face ID next time?",
                        device_name()
                    );
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(view().flex_1().child(note(asks)))
                        .child(button(Variant::Default, Size::Sm, "Not now").on_press(move || face.decline()))
                        .child(button(Variant::Primary, Size::Sm, "Keep").on_press(move || face.keep()))
                },
            );
            let was_locked = stored(false);
            effect(move || {
                let locked = looking().locked();
                if was_locked.replace(locked) && !locked {
                    face.unlocked();
                }
            });
            let body = view()
                .flex_1()
                .gap_3()
                .px_2p5()
                .py_2()
                .pb_keyboard()
                .child(picture)
                .child(offer)
                .child(when(move || !full.get(), move || typed_in(host, face, looking, typing)))
                .child(when(move || full.get(), move || full_screen(host, face, looking, typing, full)));
            result_frame(Icon::Screen, "Screen", of, move || host.stop_looking(), tools, body)
        },
    )
}

/// What is typed on the computer, under the picture of its screen: its password while it is
/// locked, with Face ID where this device keeps it, else what the person chose to type there.
fn typed_in(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
    typing: Signal<bool>,
) -> impl IntoElement {
    let locked = move || looking().locked();
    let shown = move || looking().refused().is_none() && (locked() || typing.get());
    when(shown, move || {
        let name = move || host.host_name().unwrap_or_else(|| "The computer".into());
        let heading = move || -> SharedString {
            if locked() { format!("{} is locked", name()).into() } else { format!("Type on {}", name()).into() }
        };
        let glyph = icon_of(move || if locked() { Icon::Lock } else { Icon::Keyboard }, 14.0);
        let invites = move || if locked() { "Its password".to_owned() } else { "Type letters to send".to_owned() };
        let acts = move || if locked() { "Unlock" } else { "Type it" };
        let field = secret_field(
            "Type on the computer",
            invites,
            acts,
            locked,
            move |text| {
                let is_locked = untracked(locked);
                face.typed(&text, is_locked);
                if is_locked {
                    host.type_and_return_on_screen(text);
                } else {
                    host.type_on_screen(text);
                }
            },
            Some(move || {
                if !untracked(locked) {
                    host.press_key_on_screen(Key::Return);
                }
            }),
        );
        let controls = view().flex_row().items_center().justify_center().gap_2().w_full().child(field).child(when(
            move || !locked(),
            move || {
                button(Variant::Default, Size::Sm, "Return").on_press(move || host.press_key_on_screen(Key::Return))
            },
        ));
        let face_id = when(
            move || face.kept.get() && locked(),
            move || button(Variant::Default, Size::Sm, "Unlock with Face ID").on_press(move || face.unlock()),
        );
        view()
            .items_center()
            .gap_2()
            .pb_1()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .text_color(|| nsh_base::theme().muted_foreground)
                    .child(glyph)
                    .child(label(heading, Type::Step).number_of_lines(1)),
            )
            .child(controls)
            .child(face_id)
    })
}

/// The picture of the computer's screen filling the window, over everything; on a computer the
/// window takes the whole screen too, and gives it back as it was once this ends, as it does when
/// the window leaves full screen by other means.
fn full_screen(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
    typing: Signal<bool>,
    full: Signal<bool>,
) -> impl IntoElement {
    let window = current_window();
    let was = window.state().map(|state| state.mode);
    let takes_window = is_desktop() && was != Some(WindowMode::FullScreen);
    let back = was.unwrap_or(WindowMode::Normal);
    if takes_window {
        let entered = std::cell::Cell::new(false);
        window.set_mode(WindowMode::FullScreen);
        window.on_mode_change(move |mode, _| {
            if mode == WindowMode::FullScreen {
                entered.set(true);
            } else if entered.get() {
                let _ = full.try_set(false);
            }
        });
    }
    let window = stored(window);
    if takes_window {
        cleanup(move || {
            let _ = window.try_with(|window| {
                if window.state().is_some_and(|state| state.mode == WindowMode::FullScreen) {
                    window.set_mode(back);
                }
            });
        });
    }
    let leave = move || {
        if takes_window {
            window.with(|window| window.set_mode(back));
        }
        full.set(false);
    };
    let picture = screen_picture(
        move || looking().source(),
        move |x, y| host.press_screen(x, y),
        move |text| host.type_on_screen(text),
        move |key| host.press_key_on_screen(key),
        move || !looking().locked() && !typing.get(),
    )
    .bg(|| nsh_base::theme().background.opacity(0.0));
    let under = view()
        .absolute()
        .left_0()
        .right_0()
        .bottom(move || px(24.0 + keyboard_height().0))
        .items_center()
        .px_4()
        .pointer_events(PointerEvents::BoxNone)
        .child(typed_in(host, face, looking, typing));
    let body = view().flex_1().relative().child(picture).child(under);
    let corner = view()
        .flex_row()
        .gap_2()
        .child(when(
            move || !looking().locked(),
            move || {
                icon_button(Icon::Keyboard, "Type on it")
                    .bg(|| nsh_base::theme().card)
                    .shadow_lg()
                    .on_press(move || typing.update(|typing| *typing = !*typing))
            },
        ))
        .child(
            icon_button(Icon::Shrink, "Leave full screen").bg(|| nsh_base::theme().card).shadow_lg().on_press(leave),
        );
    filling("The computer\u{2019}s screen", corner, body, leave)
}

#[derive(Clone, Copy)]
struct FaceId {
    host: Host,
    kept: Signal<bool>,
    sent: Stored<Option<String>>,
    offered: Signal<bool>,
}

fn face_id(host: Host) -> FaceId {
    let keeps = unlock::keeps() && host.computer().is_some();
    let kept = keeps && host.computer().is_some_and(|computer| unlock::kept(&computer));
    FaceId { host, kept: signal(kept), sent: stored(None), offered: signal(false) }
}

impl FaceId {
    fn typed(&self, text: &str, locked: bool) {
        let keeps = unlock::keeps() && !self.kept.get_untracked() && locked;
        self.sent.replace(keeps.then(|| text.to_owned()));
    }

    fn unlocked(&self) {
        if self.sent.with(|sent| sent.is_some()) {
            self.offered.set(true);
        }
    }

    fn decline(&self) {
        self.sent.replace(None);
        self.offered.set(false);
    }

    fn keep(&self) {
        let (Some(computer), Some(password)) = (self.host.computer(), self.sent.replace(None)) else { return };
        self.offered.set(false);
        let face = *self;
        spawn(async move {
            match off_thread(move || unlock::keep(&computer, &password)).await {
                Some(Ok(())) => {
                    let _ = face.kept.try_set(true);
                }
                Some(Err(why)) => face.host.say(why),
                None => {}
            }
        });
    }

    fn unlock(&self) {
        let Some(computer) = self.host.computer() else { return };
        let face = *self;
        spawn(async move {
            match off_thread(move || unlock::recall(&computer, "Unlock your computer")).await {
                Some(Ok(Some(password))) => {
                    if face.host.looking().is_some() {
                        face.host.type_and_return_on_screen(password);
                    }
                }
                Some(Err(why)) => face.host.say(why),
                Some(Ok(None)) | None => {}
            }
        });
    }

    fn forget(&self) {
        if let Some(computer) = self.host.computer() {
            unlock::forget(&computer);
        }
        self.kept.set(false);
    }
}
