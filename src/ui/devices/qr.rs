use nsh_core::prelude::*;
use qrcodegen::{QrCode, QrCodeEcc};

use crate::ui::{
    icons::data_url,
    tokens::{self, Corner},
};

const QUIET: i32 = 4;

fn markup(text: &str) -> Option<String> {
    let code = QrCode::encode_text(text, QrCodeEcc::Low).ok()?;
    let (size, across) = (code.size(), code.size() + 2 * QUIET);
    let mut dark = String::new();
    for y in 0..size {
        let mut x = 0;
        while x < size {
            let from = x;
            while x < size && code.get_module(x, y) {
                x += 1;
            }
            if x > from {
                dark.push_str(&format!("M{} {}h{}v1h-{}z", from + QUIET, y + QUIET, x - from, x - from));
            }
            x += 1;
        }
    }
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {across} {across}" shape-rendering="crispEdges"><rect width="{across}" height="{across}" fill="#fff"/><path d="{dark}" fill="#000"/></svg>"##
    ))
}

pub fn qr_code(text: &str, side: f32, says: impl IntoReactive<SharedString>) -> Option<View> {
    let picture = svg(data_url(&markup(text)?)).size(px(side));
    Some(
        view()
            .size(px(side))
            .flex_shrink_0()
            .rounded(|| tokens::corner(Corner::Small))
            .overflow_hidden()
            .accessible(true)
            .label(says)
            .child(picture),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_code_fits_a_code_and_carries_its_corner_marks() {
        let text = format!("icebow1:{}", "eyJob3N0IjoiNjYwNTFm".repeat(14));
        let drawn = markup(&text).unwrap();
        assert!(drawn.contains(r#"viewBox="0 0 69 69""#), "{}", &drawn[..120]);
        assert!(drawn.contains("M4 4h7v1h-7z") && drawn.contains("M58 4h7v1h-7z"));
        assert!(drawn.contains(r##"<rect width="69" height="69" fill="#fff"/>"##));
    }

    #[test]
    fn what_no_code_holds_is_not_drawn() {
        assert!(markup(&"x".repeat(4000)).is_none());
        assert!(markup("icebow1:e30").is_some());
    }
}
