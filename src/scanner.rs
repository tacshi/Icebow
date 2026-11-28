//! A phone's camera, looking for the pairing code a host shows. The picture and the reading
//! are the system's own; here is the view an app puts on a screen and what it hears from it.

use nsh_core::{JsonValue, prelude::*};

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
pub(crate) use ios::register;

/// The scanner's name among the app's native views.
const NAME: &str = "mayfly.scanner";

/// What a scanner tells the screen it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seen {
    /// It read a code: the text the code holds. The same code comes many times a second for
    /// as long as it stays in view.
    Code(String),
    /// The person has not let Mayfly use the camera.
    Refused,
    /// There is no camera to look through.
    NoCamera,
}

/// Whether this build has a scanner for its system.
pub(crate) fn scans() -> bool {
    cfg!(target_os = "ios")
}

/// What one of the view's events says.
fn seen(name: &str, data: &JsonValue) -> Option<Seen> {
    match name {
        "code" => data.as_str().map(|code| Seen::Code(code.to_owned())),
        "refused" => Some(Seen::Refused),
        "unavailable" => Some(Seen::NoCamera),
        _ => None,
    }
}

/// The camera's picture, filling the room it is given. It looks for as long as it is on a
/// screen, asks the person the first time whether it may, and tells `on_seen` what it reads or
/// why it shows nothing.
pub(crate) fn scanner(on_seen: impl Fn(Seen) + 'static) -> NativeView {
    native(NAME).on_native_event(move |event: &NativeEvent| {
        if let Some(seen) = seen(&event.name, &event.data) {
            on_seen(seen);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_says_what_it_read_or_why_it_shows_nothing() {
        let code = JsonValue::String("mayfly1:abc".into());
        assert_eq!(seen("code", &code), Some(Seen::Code("mayfly1:abc".into())));
        assert_eq!(seen("refused", &JsonValue::Null), Some(Seen::Refused));
        assert_eq!(seen("unavailable", &JsonValue::Null), Some(Seen::NoCamera));
        // A code with no text, and an event from a later build, say nothing.
        assert_eq!(seen("code", &JsonValue::Null), None);
        assert_eq!(seen("focus", &JsonValue::Null), None);
    }
}
