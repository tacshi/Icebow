//! Voice dictation into the Line, backed by Apple's `Speech` + `AVFAudio` frameworks
//! on iOS and macOS (including external BLE TV remote PCM streams on macOS), Android's
//! `SpeechRecognizer` on Android, and X-ASR and SAPI on Windows, for a TV remote's mic button only.

use tokio::sync::mpsc::UnboundedReceiver;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as system;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
use ios as system;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use self::windows as system;

/// Live events emitted while dictation is active.
#[cfg_attr(
    not(any(target_os = "ios", target_os = "android", target_os = "macos", target_os = "windows")),
    allow(dead_code)
)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    Started,
    /// Better speech recognition is on its way, and a lesser one is used until it is here.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Downloading {
        percent: u8,
    },
    Level(f32),
    Partial(String),
    Final(String),
    Stopped,
    Error(String),
}

/// Whether this device supports built-in voice input (iOS, Android, and macOS).
pub(crate) fn available() -> bool {
    (cfg!(target_os = "android") || crate::keybindings::hardware_input_enabled())
        && cfg!(any(target_os = "ios", target_os = "android", target_os = "macos"))
}

/// Whether a remote's mic button can dictate: wherever there is voice input, and on Windows too.
pub(crate) fn available_to_remotes() -> bool {
    available() || (cfg!(target_os = "windows") && crate::keybindings::hardware_input_enabled())
}

/// Starts a new dictation session from the device microphone, returning live transcript events.
pub(crate) fn start() -> Result<UnboundedReceiver<Event>, String> {
    system::start()
}

/// Starts a new dictation session fed by an external mono `f32` PCM stream (e.g. a 16 kHz BLE
/// ATVV TV remote microphone on macOS and Windows).
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(crate) fn start_pcm_stream(
    sample_rate: f64,
    pcm_rx: UnboundedReceiver<Vec<f32>>,
) -> Result<UnboundedReceiver<Event>, String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        system::start_pcm_stream(sample_rate, pcm_rx)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (sample_rate, pcm_rx);
        Err("External PCM voice dictation is only available on macOS and Windows.".to_owned())
    }
}

/// Signals end-of-audio on an active dictation session so a final transcript can finish cleanly.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "ios", target_os = "android", target_os = "windows")),
    allow(dead_code)
)]
pub(crate) fn finish() {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android", target_os = "windows"))]
    system::finish();
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android", target_os = "windows")))]
    stop();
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

#[cfg(not(any(target_os = "ios", target_os = "android", target_os = "macos", target_os = "windows")))]
mod system {
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::Event;

    pub(super) fn start() -> Result<UnboundedReceiver<Event>, String> {
        Err("Voice input is only built into Icebow on macOS, iOS, and Android.".to_owned())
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
