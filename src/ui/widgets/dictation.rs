//! Dictation held on a remote's mic button: heard by the remote's own microphone where it has one,
//! else by this device's. And how what is said goes into a draft.

use std::rc::Rc;

use nsh_core::prelude::*;

use crate::{keybindings::Keybindings, voice};

/// Takes what has been heard so far in one hold, each time it grows.
pub(crate) type Heard = Box<dyn Fn(&str)>;

/// A mic button's press or release; `false` leaves it to whoever is next.
pub(crate) type MicEdge = Rc<dyn Fn() -> bool>;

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
    let holding = signal(false);
    let holds = stored(0_u64);
    // Whether the last press was taken here, so that its release is too.
    let taken = stored(false);
    let drive = move |mut events: voice::Dictation, hold: u64, heard: Heard| {
        spawn(async move {
            while let Some(event) = events.recv().await {
                if holds.with(|latest| *latest != hold) {
                    break;
                }
                match event {
                    voice::Event::Partial(spoken) | voice::Event::Final(spoken) => {
                        if !spoken.trim().is_empty() {
                            heard(spoken.trim());
                        }
                    }
                    voice::Event::Stopped | voice::Event::Error(_) => break,
                    voice::Event::Started | voice::Event::Downloading { .. } | voice::Event::Level(_) => {}
                }
            }
        });
    };
    let press: MicEdge = Rc::new(move || {
        let Some(heard) = into() else {
            return false;
        };
        taken.replace(true);
        if !voice::available_to_remotes() || holding.get_untracked() {
            return true;
        }
        holding.set(true);
        let hold = holds.with(|latest| {
            *latest = latest.wrapping_add(1);
            *latest
        });
        // The remote's microphone, where it has one and dictation can take it.
        let remote = kb.start_external_mic_pcm().and_then(|(sound, _)| {
            let events = voice::start_pcm_stream(16_000.0, sound).ok();
            if events.is_none() {
                kb.stop_external_mic_pcm();
            }
            events
        });
        match remote.or_else(|| voice::start().ok()) {
            Some(events) => drive(events, hold, heard),
            None => holding.set(false),
        }
        true
    });
    let release: MicEdge = Rc::new(move || {
        if !taken.replace(false) {
            return false;
        }
        if holding.get_untracked() {
            holding.set(false);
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
