//! Phone-only voice dictation into the Line, backed by Apple's `Speech` + `AVFAudio` frameworks
//! on iOS, Android's `SpeechRecognizer` on Android, and disabled on desktop platforms.

use tokio::sync::mpsc::UnboundedReceiver;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as system;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
use ios as system;

/// Live events emitted while dictation is active.
#[cfg_attr(not(any(target_os = "ios", target_os = "android")), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    Started,
    Level(f32),
    Partial(String),
    Final(String),
    Stopped,
    Error(String),
}

/// Whether this device supports built-in voice input (iOS and Android phones/tablets).
pub(crate) fn available() -> bool {
    cfg!(any(target_os = "ios", target_os = "android"))
}

/// Starts a new dictation session, returning a receiver of live transcript events.
pub(crate) fn start() -> Result<UnboundedReceiver<Event>, String> {
    system::start()
}

/// Stops any active dictation session and releases the microphone.
pub(crate) fn stop() {
    system::stop();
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

#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod system {
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::Event;

    pub(super) fn start() -> Result<UnboundedReceiver<Event>, String> {
        Err("Voice input is only built into Gannet on iOS and Android.".to_owned())
    }

    pub(super) fn stop() {}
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
