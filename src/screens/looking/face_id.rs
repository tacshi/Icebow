//! A computer's password, kept on this device behind Face ID, and what it answers: the computer's
//! lock screen, and a dialog of its system that waits for the password. Where none is kept, or the
//! device cannot keep one, it is typed.

use std::{rc::Rc, time::Duration};

use icebow_ground::off_thread;
use icebow_proto::{Call, Key, PasswordAsk};
use nsh_core::{platform::Lifecycle, prelude::*};

use crate::{
    host::Host,
    i18n::{Tr, tr, tr_args_string, tr_string},
    ui::{Icon, NavFocusable, Size, Variant, button, check_option, icon_text_button, line_arrives, secret_field},
    unlock,
};

/// How wide the field for the password is at least: its words fit in every language.
const WORDS_FIT: f32 = 270.0;
/// How long a computer's lock screen may take to go once it was given the password.
const UNLOCKS_WITHIN: Duration = Duration::from_secs(5);
/// The host waits up to twelve seconds for the computer to take the password.
const ANSWERED_WITHIN: Duration = Duration::from_secs(20);

/// Whether the computer was locked when its screen was opened, which is when a person who keeps its
/// password here means to unlock it. One that locks later may have been locked on purpose, and one
/// that did not take the password takes a press of the button.
#[derive(Default)]
struct FirstSight {
    settled: bool,
}

impl FirstSight {
    /// Takes in what a picture of the screen shows, whether the computer is `locked`, or nothing
    /// before the first one, and whether the password is `at_hand`. Says whether to unlock it now.
    fn take_in(&mut self, locked: Option<bool>, at_hand: bool) -> bool {
        let unlocks = !self.settled && locked == Some(true) && at_hand;
        self.settled = match locked {
            None => false,
            Some(true) => self.settled || at_hand,
            Some(false) => true,
        };
        unlocks
    }
}

#[derive(Clone, Copy)]
pub(in crate::screens) struct FaceId {
    host: Host,
    /// Whether this device keeps the computer's password.
    pub(super) kept: Signal<bool>,
    /// Whether that is known by now. Until it is, no field asks for the password.
    pub(super) looked: Signal<bool>,
    /// Whether to keep a password typed here, once it is found right.
    pub(super) remember: Signal<bool>,
    /// Whether the line to keep the password with is open.
    pub(super) setup: Signal<bool>,
    /// Whether the line to answer a dialog on is open.
    typing: Signal<bool>,
    busy: Signal<bool>,
    sent: Stored<Option<String>>,
}

pub(in crate::screens) fn face_id(host: Host) -> FaceId {
    let face = FaceId {
        host,
        kept: signal(false),
        looked: signal(!unlock::keeps()),
        remember: signal(true),
        setup: signal(false),
        typing: signal(false),
        busy: signal(false),
        sent: stored(None),
    };
    // Each dialog is answered anew, with the password as this device keeps it by then.
    let dialog = computed(move || host.password_ask().map(|ask| ask.window));
    effect(move || {
        dialog.get();
        face.typing.set(false);
        face.look();
    });
    face
}

impl FaceId {
    fn computer(&self) -> Option<String> {
        self.host.host_id().map(|id| id.0)
    }

    /// Looks again whether the password is kept: Settings can keep or forget it too, and iOS drops
    /// it once the faces it knows change.
    fn look(&self) {
        let Some(computer) = untracked(|| self.computer()).filter(|_| unlock::keeps()) else {
            self.looked.set(true);
            return;
        };
        let (kept, looked) = (self.kept, self.looked);
        self.host.spawn_task(async move {
            if let Some(found) = off_thread(move || unlock::kept(&computer)).await {
                let _ = kept.try_set(found);
            }
            let _ = looked.try_set(true);
        });
    }

    /// Whether a password is being typed on this device, so that no key may go to the computer.
    pub(super) fn typing_password(&self) -> bool {
        self.typing.get() || self.setup.get()
    }

    pub(super) fn typed(&self, text: &str, locked: bool) {
        let keeps = unlock::keeps() && !self.kept.get_untracked() && self.remember.get_untracked() && locked;
        self.sent.replace(keeps.then(|| text.to_owned()));
    }

    pub(super) fn unlocked(&self) {
        if let Some(password) = self.sent.replace(None) {
            self.save(password);
        }
    }

    pub(super) fn save(&self, password: String) {
        let Some(computer) = untracked(|| self.computer()) else { return };
        let _ = self.setup.try_set(false);
        let face = *self;
        self.host.spawn_task(async move {
            match off_thread(move || unlock::keep(&computer, &password)).await {
                Some(Ok(())) => {
                    let _ = face.kept.try_set(true);
                }
                Some(Err(why)) => face.host.say(why),
                None => {}
            }
        });
    }

    /// The kept password, once the person shows their face for `reason`. Nothing when they do not,
    /// or when it cannot be read, which is said.
    async fn recalled(self, reason: String) -> Option<String> {
        let computer = untracked(|| self.computer())?;
        match off_thread(move || unlock::recall(&computer, &reason)).await? {
            Ok(Some(password)) => Some(password),
            Ok(None) => {
                self.look();
                None
            }
            Err(why) => {
                self.host.say(why);
                None
            }
        }
    }

    /// Unlocks the computer by itself, if it is found locked when its screen is opened.
    pub(super) fn unlock_at_first_sight(self) {
        let first = stored(FirstSight::default());
        effect(move || {
            let locked = self.host.looking().and_then(|looking| looking.size().map(|_| looking.locked()));
            let at_hand = self.kept.get() && lifecycle() == Lifecycle::Active;
            if first.with(|first| first.take_in(locked, at_hand)) {
                self.unlock();
            }
        });
    }

    /// Whether a password is on its way to the computer.
    pub(super) fn is_busy(&self) -> bool {
        self.busy.get()
    }

    /// Unlocks the computer's screen, seen in the Screen viewer. Until that is unlocked, or did not
    /// take the password, Face ID is not asked for again.
    pub(super) fn unlock(&self) {
        let face = *self;
        let locked = move || untracked(|| face.host.looking().is_some_and(|looking| looking.locked()));
        self.answer(async move {
            let Some(password) = face.recalled(tr_string("app.screens_looking.unlock_your_computer")).await else {
                return;
            };
            if !locked() {
                return;
            }
            let enter = Call::Press { key: Key::Return, modifiers: Default::default() };
            face.host.send_screen_input([Call::Type { text: password }, enter]);
            let sent = web_time::Instant::now();
            while locked() && sent.elapsed() < UNLOCKS_WITHIN {
                timer(Duration::from_millis(200)).await;
            }
        });
    }

    /// How a person answers `ask` from here; `then` runs once the computer took the password.
    pub(in crate::screens) fn answers(&self, ask: &PasswordAsk, then: Rc<dyn Fn()>) -> PasswordAnswer {
        let (face, window) = (*self, ask.window);
        let by_face = {
            let then = then.clone();
            Rc::new(move || {
                let then = then.clone();
                face.answer(async move {
                    let name = untracked(|| face.host.computer_name());
                    let reason = tr_args_string("app.face_id.give_name_its_password", &[("name", &name)]);
                    if let Some(password) = face.recalled(reason).await {
                        face.give(window, password, false, &*then).await;
                    }
                });
            })
        };
        let by_hand = Rc::new(move |password: String| {
            let then = then.clone();
            let keep = unlock::keeps() && face.remember.get_untracked();
            face.answer(async move { face.give(window, password, keep, &*then).await });
        });
        PasswordAnswer {
            kept: self.kept,
            busy: self.busy,
            typing: self.typing,
            remember: unlock::keeps().then_some(self.remember),
            by_face,
            by_hand,
        }
    }

    fn answer(self, answering: impl Future<Output = ()> + 'static) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        self.host.spawn_task(async move {
            answering.await;
            let _ = self.busy.try_set(false);
        });
    }

    async fn give(self, window: u64, password: String, keep: bool, then: &dyn Fn()) {
        let call = Call::GivePassword { window, password: password.clone() };
        match self.host.asker().answer(call, ANSWERED_WITHIN).await {
            Ok(_) => {
                if keep {
                    self.save(password);
                }
                then();
            }
            Err(why) => {
                // The kept password may be an old one, so the next answer is typed.
                if untracked(|| self.host.password_ask()).is_some_and(|ask| ask.window == window) {
                    let _ = self.kept.try_set(false);
                }
                self.host.say(why);
            }
        }
    }
}

/// What a person can do to give a computer its password.
#[derive(Clone)]
pub(in crate::screens) struct PasswordAnswer {
    kept: Signal<bool>,
    busy: Signal<bool>,
    /// Whether the line to type it on is open.
    typing: Signal<bool>,
    /// Whether to keep a typed password, where the device can.
    remember: Option<Signal<bool>>,
    by_face: Rc<dyn Fn()>,
    by_hand: Rc<dyn Fn(String)>,
}

impl PasswordAnswer {
    /// Whether the password is neither being typed nor on its way, which leaves the person to
    /// choose anything else.
    pub(in crate::screens) fn waits(&self) -> impl Fn() -> bool + Copy + 'static {
        let (typing, busy) = (self.typing, self.busy);
        move || !typing.get() && !busy.get()
    }

    #[cfg(test)]
    pub(in crate::screens) fn for_test(kept: bool, by_face: Rc<dyn Fn()>, by_hand: Rc<dyn Fn(String)>) -> Self {
        Self {
            kept: signal(kept),
            busy: signal(false),
            typing: signal(false),
            remember: Some(signal(true)),
            by_face,
            by_hand,
        }
    }
}

/// The button that gives the password after Face ID, or else opens a line to type it on.
pub(in crate::screens) fn password_answer(answer: PasswordAnswer, size: Size) -> impl IntoElement {
    let PasswordAnswer { kept, busy, typing, remember, by_face, by_hand } = answer;
    let (by_face, by_hand) = (stored(by_face), stored(by_hand));
    let line = move || {
        let field = secret_field(
            "app.screens_looking.computer_password",
            tr_string("app.screens_looking.computer_password"),
            || "app.face_id.give_password",
            || true,
            true,
            None,
            move |password| {
                typing.set(false);
                by_hand.get()(password);
            },
            None::<fn()>,
        );
        let back = move || {
            typing.set(false);
            dismiss_keyboard();
        };
        let remember = remember.map(|remember| {
            check_option(
                tr(unlock::biometry_kind().save_password_key()),
                move || remember.get(),
                move |checked| remember.set(checked),
            )
        });
        let arrives = motion().entering(line_arrives());
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .max_w(relative(1.0))
            .bind_motion(&arrives)
            .test_id("password-line")
            .child(field.min_w(px(WORDS_FIT)))
            .child(
                button(Variant::Ghost, size, Tr("app.face_id.back"))
                    .test_id("password-back")
                    .on_press(back)
                    .nav_focus_in_scope(3, 12, false, move || {
                        back();
                        true
                    }),
            )
            .child(remember)
    };
    let go = move || {
        if kept.get_untracked() {
            by_face.get()();
        } else {
            typing.set(true);
        }
    };
    let press = move || {
        let words = move || {
            if busy.get() {
                tr("app.face_id.checking")
            } else if kept.get() {
                tr(unlock::biometry_kind().use_key())
            } else {
                tr("app.face_id.enter_password")
            }
        };
        icon_text_button(Variant::Primary, size, Icon::Lock, words)
            .test_id("password-answer")
            .disabled(move || busy.get())
            .on_press(go)
            .nav_focus_ring_scoped_when(
                crate::keybindings::NavZone::Session,
                3,
                10,
                true,
                move || !busy.get(),
                move || {
                    go();
                    true
                },
            )
    };
    dynamic(move || if typing.get() { line().into_element() } else { press().into_element() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_found_locked_is_unlocked_once_the_password_is_at_hand() {
        let mut first = FirstSight::default();
        assert!(!first.take_in(None, true), "nothing is seen yet");
        assert!(!first.take_in(Some(true), false), "the password is still looked for");
        assert!(first.take_in(Some(true), true));
        assert!(!first.take_in(Some(true), true), "a password it did not take is not sent again");
        assert!(!first.take_in(Some(false), true));
        assert!(!first.take_in(Some(true), true), "it was locked while it was looked at");
        assert!(!first.take_in(None, true));
        assert!(first.take_in(Some(true), true), "its screen was opened again");
    }

    #[test]
    fn a_computer_found_unlocked_stays_locked_once_it_is_locked() {
        let mut first = FirstSight::default();
        assert!(!first.take_in(Some(false), true));
        assert!(!first.take_in(Some(true), true));
    }
}
