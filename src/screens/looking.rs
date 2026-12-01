use nsh_core::prelude::*;

use crate::{
    host::{Host, device_name, off_thread},
    ui::{Icon, Size, Variant, button, note, result_frame, screen_picture, secret_field},
    unlock,
};

pub(crate) fn screen(host: Host) -> impl IntoElement {
    when(
        move || host.looking().is_some(),
        move || {
            let looking = move || host.looking().unwrap_or_default();
            let name = move || host.host_name().unwrap_or_else(|| "The computer".into());
            let says = move || -> SharedString {
                let looking = looking();
                if let Some(why) = looking.refused() {
                    return why;
                }
                if looking.size().is_none() {
                    "Asking for a picture of its screen\u{2026}".into()
                } else if looking.locked() {
                    "It is locked. Type its password below, and it unlocks.".into()
                } else if looking.asked() && !looking.whole() {
                    "Its system is asking. Tap the button you choose, as you would at the computer.".into()
                } else if looking.asked() {
                    "Its system is asking, somewhere on its screen. Tap as you would at the computer.".into()
                } else {
                    "Nothing is asking now. Tap as you would at the computer.".into()
                }
            };
            let face = face_id(host);
            let tools = view()
                .flex_row()
                .gap_1()
                .child(when(
                    move || looking().asked() && looking().refused().is_none(),
                    move || {
                        let words =
                            move || SharedString::from(if looking().whole() { "The question" } else { "Whole screen" });
                        button(Variant::Default, Size::Sm, words)
                            .on_press(move || host.see_whole_screen(!looking().whole()))
                    },
                ))
                .child(when(
                    move || looking().refused().is_some(),
                    move || button(Variant::Default, Size::Sm, "Try again").on_press(move || host.look_at_screen()),
                ))
                .child(when(
                    move || face.kept.get() && !looking().locked(),
                    move || button(Variant::Default, Size::Sm, "Forget password").on_press(move || face.forget()),
                ));
            let sees = move || looking().refused().is_none();
            let picture =
                when(sees, move || screen_picture(move || looking().source(), move |x, y| host.press_screen(x, y)));
            let typing = when(sees, move || {
                secret_field("Type on the computer", "Its password, then Return", move |text| {
                    face.typed(&text, untracked(looking).locked());
                    host.type_on_screen(text);
                })
            });
            let unlocking = when(
                move || face.kept.get() && looking().locked(),
                move || button(Variant::Primary, Size::Md, "Unlock with Face ID").on_press(move || face.unlock()),
            );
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
                .gap_2()
                .px_2p5()
                .py_2()
                .child(note(says))
                .child(picture)
                .child(offer)
                .child(unlocking)
                .child(typing);
            result_frame(Icon::Screen, "Screen", name, move || host.stop_looking(), tools, body)
        },
    )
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
                        face.host.type_on_screen(password);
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
