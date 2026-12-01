use nsh_core::{JsonValue, prelude::*};

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
pub(crate) use ios::register;

const NAME: &str = "gannet.scanner";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seen {
    Code(String),
    Refused,
    NoCamera,
}

pub(crate) fn scans() -> bool {
    cfg!(target_os = "ios")
}

fn seen(name: &str, data: &JsonValue) -> Option<Seen> {
    match name {
        "code" => data.as_str().map(|code| Seen::Code(code.to_owned())),
        "refused" => Some(Seen::Refused),
        "unavailable" => Some(Seen::NoCamera),
        _ => None,
    }
}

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
        let code = JsonValue::String("gannet1:abc".into());
        assert_eq!(seen("code", &code), Some(Seen::Code("gannet1:abc".into())));
        assert_eq!(seen("refused", &JsonValue::Null), Some(Seen::Refused));
        assert_eq!(seen("unavailable", &JsonValue::Null), Some(Seen::NoCamera));
        assert_eq!(seen("code", &JsonValue::Null), None);
        assert_eq!(seen("focus", &JsonValue::Null), None);
    }
}
