use nsh_core::{JsonValue, prelude::*};

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "android")]
pub(crate) use android::register;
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
    cfg!(any(target_os = "ios", target_os = "android"))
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

/// The text of the first QR code in a picture's brightness, `width` by `height`, row after row
/// (where the camera's picture does not read codes by itself, as on Android).
#[cfg(any(target_os = "android", test))]
fn code_in(luma: &[u8], width: usize, height: usize) -> Option<String> {
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| luma[y * width + x]);
    image.detect_grids().into_iter().find_map(|grid| grid.decode().ok().map(|(_, text)| text))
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

    /// A pairing code as the host draws it, filmed small, dim and washed out, among the rest of
    /// a frame.
    #[test]
    fn a_frame_gives_the_pairing_link_its_code_holds() {
        let link = "gannet1:01234567";
        let code = qrcodegen::QrCode::encode_text(link, qrcodegen::QrCodeEcc::Low).unwrap();
        let (width, height, scale, left, top) = (640, 480, 6, 200, 120);
        let mut luma = vec![150_u8; width * height];
        for y in 0..code.size() * scale {
            for x in 0..code.size() * scale {
                if code.get_module(x / scale, y / scale) {
                    luma[(top + y as usize) * width + left + x as usize] = 60;
                }
            }
        }
        assert_eq!(code_in(&luma, width, height).as_deref(), Some(link));
        assert_eq!(code_in(&vec![150_u8; width * height], width, height), None);
    }
}
