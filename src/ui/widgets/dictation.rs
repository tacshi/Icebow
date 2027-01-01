//! Dictation held on a remote's mic button: heard by the remote's own microphone where it has one,
//! else by this device's. How what is said goes into a draft, and what is asked when the recognizer the
//! person chose fails.

use std::rc::Rc;

use nsh_core::prelude::*;

use crate::{
    i18n::{tr, tr_args},
    keybindings::Keybindings,
    voice,
};

/// Takes what has been heard so far in one hold, each time it grows.
pub(crate) type Heard = Box<dyn Fn(&str)>;

/// A mic button's press or release; `false` leaves it to whoever is next.
pub(crate) type MicEdge = Rc<dyn Fn() -> bool>;

/// How dictations are made out in one place: by the recognizer the person chose, unless that failed
/// and they want this device's own for the next one.
#[derive(Clone, Copy)]
pub(crate) struct Dictating {
    own_next: Stored<bool>,
    own_now: Stored<bool>,
    owner: Owner,
}

impl Dictating {
    pub(crate) fn new() -> Self {
        Self { own_next: stored(false), own_now: stored(false), owner: Owner::current() }
    }

    pub(crate) fn start(self, source: voice::Source) -> voice::Dictation {
        let next = self.own_next.try_with(|v| std::mem::replace(v, false)).unwrap_or(false);
        let _ = self.own_now.try_with(|v| *v = next);
        self.start_over(source)
    }

    /// Starts the last one over from another `source`, made out by the same.
    pub(crate) fn start_over(self, source: voice::Source) -> voice::Dictation {
        if self.own_now.try_with(|own| *own).unwrap_or(false) { voice::start_own(source) } else { voice::start(source) }
    }

    /// Says why the chosen recognizer, called `by`, failed. Once the person wants this device's own in
    /// its place, the next dictation is made out by that, and `then` is called.
    pub(crate) fn offer_own(self, by: &str, why: String, then: impl FnOnce() + 'static) {
        let title = tr_args("app.dictation.failed_title", &[("name", &by)]);
        self.owner.run(|| {
            drop(spawn(async move {
                let answer = nsh_base::alert_dialog()
                    .title(title)
                    .description(why)
                    .cancel("cancel", tr("common.cancel"))
                    .action("own", tr("app.dictation.use_own"))
                    .show()
                    .await;
                if answer.is_ok_and(|answer| answer.action.as_deref() == Some("own"))
                    && self.own_next.try_with(|v| *v = true).is_some()
                {
                    then();
                }
            }));
        });
    }
}

/// Combines existing draft text `prefix` with the live dictated transcript `spoken`.
pub(crate) fn merge_dictation(prefix: &str, spoken: &str) -> String {
    let spoken = spoken.trim();
    if spoken.is_empty() {
        return prefix.to_owned();
    }
    if prefix.trim().is_empty() {
        return spoken.to_owned();
    }
    if prefix.ends_with(char::is_whitespace) { format!("{prefix}{spoken}") } else { format!("{prefix} {spoken}") }
}

/// The press and release of a held mic, and whether it is listening. `into` is asked at each press
/// where the words are to go, and `None` leaves the mic alone. The microphone is let go of when the
/// caller's view goes.
pub(crate) fn held_mic(
    kb: Keybindings,
    into: impl Fn() -> Option<Heard> + 'static,
) -> (MicEdge, MicEdge, ReadSignal<bool>) {
    let owner = Owner::current();
    let holding = signal(false);
    let holds = stored(0_u64);
    // Whether the last press was taken here, so that its release is too.
    let taken = stored(false);
    let dictating = Dictating::new();
    let drive = move |mut events: voice::Dictation, hold: u64, heard: Heard| {
        owner.run(|| {
            drop(spawn(async move {
                while let Some(event) = events.recv().await {
                    if holds.try_with(|latest| *latest != hold).unwrap_or(true) {
                        break;
                    }
                    match event {
                        voice::Event::Partial(spoken) | voice::Event::Final(spoken) => {
                            if !spoken.trim().is_empty() {
                                heard(spoken.trim());
                            }
                        }
                        voice::Event::ChosenFailed { by, why } => {
                            dictating.offer_own(&by, why, || {});
                            break;
                        }
                        voice::Event::Error(why) => {
                            drop(
                                nsh_base::alert_dialog().title(why.words()).cancel("close", tr("common.close")).show(),
                            );
                            break;
                        }
                        voice::Event::Stopped => break,
                        voice::Event::Started | voice::Event::Downloading { .. } | voice::Event::Level(_) => {}
                    }
                }
                if holds.try_with(|latest| *latest == hold).unwrap_or(false) {
                    // It may have ended by itself, with the remote still listening; reset `holding`
                    // so subsequent push-to-talk presses are never permanently blocked.
                    let _ = holding.try_set(false);
                    kb.stop_external_mic_pcm();
                }
            }));
        });
    };
    let press: MicEdge = Rc::new(move || {
        let Some(heard) = into() else {
            return false;
        };
        if taken.try_with(|v| *v = true).is_none() {
            return false;
        }
        if !voice::available() || untracked(|| holding.try_get()).unwrap_or(true) {
            return true;
        }
        if !holding.try_set(true) {
            return false;
        }
        let Some(hold) = holds.try_with(|latest| {
            *latest = latest.wrapping_add(1);
            *latest
        }) else {
            let _ = holding.try_set(false);
            return false;
        };
        let source =
            kb.start_external_mic_pcm().map_or(voice::Source::Microphone, |(sound, _)| voice::Source::Remote(sound));
        drive(dictating.start(source), hold, heard);
        true
    });
    let release: MicEdge = Rc::new(move || {
        if !taken.try_with(|v| std::mem::replace(v, false)).unwrap_or(false) {
            return false;
        }
        if untracked(|| holding.try_get()).unwrap_or(false) {
            let _ = holding.try_set(false);
            kb.stop_external_mic_pcm();
            voice::finish();
        }
        true
    });
    cleanup(move || {
        if untracked(|| holding.try_get()).unwrap_or(false) {
            let _ = holding.try_set(false);
            kb.stop_external_mic_pcm();
            voice::stop();
        }
    });
    (press, release, holding.read_only())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_dictation_preserves_existing_draft_spacing() {
        assert_eq!(merge_dictation("", "fix the build"), "fix the build");
        assert_eq!(merge_dictation("   ", "fix the build"), "fix the build");
        assert_eq!(merge_dictation("check tests", "and clippy"), "check tests and clippy");
        assert_eq!(merge_dictation("check tests ", "and clippy"), "check tests and clippy");
        assert_eq!(merge_dictation("line one\n", "line two"), "line one\nline two");
        assert_eq!(merge_dictation("existing", "   "), "existing");
    }
}
