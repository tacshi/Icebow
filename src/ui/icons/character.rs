//! Icebow's character on its own: the agent at its bench, for tiles that stand for Icebow itself.

use super::data_url;

/// The agent and its hands on the bench, in the `1024×1024` coordinates of `docs/brand/icons.py`,
/// cropped to a square round it. The tile it sits on is light in one theme and dark in the other,
/// so an outline keeps the white head apart from it; eyes and hands are a little larger than in the
/// app's icon, to stay legible at a tile's size.
const MARKUP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 904 904"><defs><linearGradient id="ice" gradientUnits="userSpaceOnUse" x1="0" y1="336" x2="0" y2="740"><stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="#A9C8FF"/></linearGradient></defs><g transform="translate(-60 -116)"><path d="M228 740V620A284 284 0 0 1 796 620V740Z" fill="#7FA9F5" stroke="#7FA9F5" stroke-width="36"/><path d="M228 740V620A284 284 0 0 1 796 620V740Z" fill="url(#ice)"/><ellipse cx="472" cy="554" rx="38" ry="64" fill="#2A1878"/><ellipse cx="602" cy="554" rx="38" ry="64" fill="#2A1878"/><rect x="150" y="724" width="724" height="48" rx="24" fill="#6FA6FF"/><ellipse cx="316" cy="750" rx="72" ry="58" fill="#FFFFFF" stroke="#7FA9F5" stroke-width="20"/><ellipse cx="708" cy="750" rx="72" ry="58" fill="#FFFFFF" stroke="#7FA9F5" stroke-width="20"/></g></svg>"##;

pub(super) fn source() -> nsh_core::prelude::SharedString {
    static CACHED: std::sync::OnceLock<nsh_core::prelude::SharedString> = std::sync::OnceLock::new();
    CACHED.get_or_init(|| nsh_core::prelude::SharedString::from(data_url(MARKUP))).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_character_draws_over_a_clear_ground() {
        let drawing = nsh_core::svg::drawing(MARKUP).expect("valid vector drawing");
        assert!(!drawing.ops.is_empty());
        let raster = nsh_core::svg::rasterize_scaled(MARKUP.as_bytes(), 1.0).expect("valid raster");
        assert_eq!((raster.width, raster.height), (904, 904));
        // In the scene's coordinates, as the markup has them.
        let rgba_at = |x: usize, y: usize| -> [u8; 4] {
            let i = ((y - 116) * 904 + x - 60) * 4;
            raster.pixels[i..i + 4].try_into().unwrap()
        };
        assert_eq!(rgba_at(80, 140)[3], 0, "the tile shows round the character");
        for x in [472, 602] {
            assert_eq!(rgba_at(x, 554), [0x2A, 0x18, 0x78, 255], "an eye at {x}");
        }
        for x in [316, 708] {
            assert_eq!(rgba_at(x, 750), [255; 4], "a hand at {x}");
        }
        let outline = rgba_at(512, 326);
        let forehead = rgba_at(512, 360);
        assert!(outline[3] > 200 && outline[0] < 150, "the head is outlined: {outline:?}");
        assert!(forehead[0] > 240, "the head is white: {forehead:?}");
    }
}
