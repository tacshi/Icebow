#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "macos")]
mod macos;

use crate::prefs::AppIcon;

/// The colours of one icon, as `docs/brand/icons.py` has them; each gradient runs top to bottom,
/// the bow's from its inner edge to its outer.
struct Palette {
    sky: [&'static str; 3],
    glow: &'static str,
    bow: [&'static str; 5],
    body: [&'static str; 2],
    eye: &'static str,
    bench: [&'static str; 2],
    lip: &'static str,
}

const SPECTRUM: [&str; 5] = ["#2FB4FF", "#8AF3EC", "#FFF5BC", "#FFB98C", "#FF7FB0"];

fn palette(icon: AppIcon) -> Palette {
    match icon {
        AppIcon::Glacier => Palette {
            sky: ["#3419B6", "#2F45EE", "#2E8CFF"],
            glow: "#5FA8FF",
            bow: SPECTRUM,
            body: ["#FFFFFF", "#A9C8FF"],
            eye: "#2A1878",
            bench: ["#93CDFF", "#5FB2FF"],
            lip: "#F2FBFF",
        },
        AppIcon::Midnight => Palette {
            sky: ["#080D29", "#10235C", "#1B3F80"],
            glow: "#2F74D8",
            bow: SPECTRUM,
            body: ["#FFFFFF", "#A9C8FF"],
            eye: "#14205A",
            bench: ["#5B8FD6", "#4A6DB4"],
            lip: "#BFE2FA",
        },
        AppIcon::Frost => Palette {
            sky: ["#E0E8FF", "#D8E6FF", "#CFE6FF"],
            glow: "#FFFFFF",
            bow: SPECTRUM,
            body: ["#FFFFFF", "#CADEFF"],
            eye: "#283388",
            bench: ["#EAF6FF", "#BFE4FF"],
            lip: "#FFFFFF",
        },
        AppIcon::Obsidian => Palette {
            sky: ["#1A1B21", "#2A2C34", "#3C3F49"],
            glow: "#7C8496",
            bow: ["#5E6675", "#A0A8B6", "#D6DAE2", "#E4E7ED", "#AEB5C2"],
            body: ["#FFFFFF", "#B4BAC7"],
            eye: "#1E2027",
            bench: ["#7D828F", "#666B78"],
            lip: "#E9EBF0",
        },
    }
}

/// The icon as a drawing for Settings swatches: the scene of `docs/brand/icons.py` in its
/// `1024×1024` coordinates, without the glass, which does not show at a swatch's size.
pub(super) fn swatch_svg(icon: AppIcon) -> String {
    let Palette { sky, glow, bow, body, eye, bench, lip } = palette(icon);
    let fall = |id: &str, y1: u32, y2: u32, colours: &[&str]| {
        let last = colours.len().saturating_sub(1).max(1);
        let stops: String = colours
            .iter()
            .enumerate()
            .map(|(i, colour)| format!(r#"<stop offset="{:.2}" stop-color="{colour}"/>"#, i as f32 / last as f32))
            .collect();
        format!(
            r#"<linearGradient id="{id}" gradientUnits="userSpaceOnUse" x1="0" y1="{y1}" x2="0" y2="{y2}">{stops}</linearGradient>"#
        )
    };
    // The bow lies between 0.71 and 1 of its outer radius.
    let bow: String = bow
        .iter()
        .enumerate()
        .map(|(i, colour)| format!(r#"<stop offset="{:.4}" stop-color="{colour}"/>"#, 0.71 + 0.0725 * i as f32))
        .collect();
    let (sky, body, bench) =
        (fall("sky", 0, 1024, &sky), fall("body", 336, 740, &body), fall("bench", 758, 1024, &bench));
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024"><defs>{sky}{body}{bench}<radialGradient id="glow" gradientUnits="userSpaceOnUse" cx="512" cy="620" r="600"><stop offset="0.62" stop-color="{glow}" stop-opacity="0.4"/><stop offset="1" stop-color="{glow}" stop-opacity="0"/></radialGradient><radialGradient id="bow" gradientUnits="userSpaceOnUse" cx="512" cy="620" r="400">{bow}</radialGradient></defs><rect width="1024" height="1024" fill="url(#sky)"/><rect width="1024" height="1024" fill="url(#glow)"/><path d="M112 740V620A400 400 0 0 1 912 620V740Z" fill="url(#bow)"/><path d="M228 740V620A284 284 0 0 1 796 620V740Z" fill="url(#body)"/><ellipse cx="472" cy="554" rx="34" ry="59" fill="{eye}"/><ellipse cx="602" cy="554" rx="34" ry="59" fill="{eye}"/><rect y="724" width="1024" height="300" fill="url(#bench)"/><rect y="724" width="1024" height="34" fill="{lip}"/><ellipse cx="316" cy="746" rx="68" ry="55" fill="#FFFFFF"/><ellipse cx="708" cy="746" rx="68" ry="55" fill="#FFFFFF"/></svg>"##
    )
}

/// The outline of one shape, closed, `y` growing downward.
#[cfg(any(windows, target_os = "macos", test))]
pub(super) type Contour = Vec<(f64, f64)>;

/// The mark in one colour, or two, for the menu bar and the system tray. Eyes are holes: they
/// wind against the body round them.
#[cfg(any(windows, target_os = "macos", test))]
pub(super) struct Glyph {
    /// The icebow, which takes the colour of what the sessions are doing.
    pub(super) bow: Vec<Contour>,
    /// The agent and its bench.
    pub(super) agent: Vec<Contour>,
}

/// The glyph in a square `side` wide.
#[cfg(any(windows, target_os = "macos", test))]
pub(super) fn glyph(side: f64) -> Glyph {
    use std::f64::consts::{PI, TAU};
    const FLOOR: f64 = 16.5;
    const CENTRE: (f64, f64) = (12.0, 14.0);
    // Laid out in a 24×24 square, clockwise as seen.
    let at = |(x, y): (f64, f64)| (x * side / 24.0, y * side / 24.0);
    let arc = |(cx, cy): (f64, f64), (rx, ry): (f64, f64), from: f64, to: f64| {
        (0..=32).map(move |i| {
            let a = from + (to - from) * f64::from(i) / 32.0;
            at((cx + rx * a.cos(), cy + ry * a.sin()))
        })
    };
    let feet = |r: f64| [at((CENTRE.0 + r, FLOOR)), at((CENTRE.0 - r, FLOOR))];

    let mut bow: Contour = arc(CENTRE, (10.5, 10.5), PI, TAU).collect();
    let [outer_right, outer_left] = feet(10.5);
    let [inner_right, inner_left] = feet(8.1);
    bow.extend([outer_right, inner_right]);
    bow.extend(arc(CENTRE, (8.1, 8.1), TAU, PI));
    bow.extend([inner_left, outer_left]);

    let mut body: Contour = arc(CENTRE, (6.5, 6.5), PI, TAU).collect();
    body.extend(feet(6.5));
    let eye = |x: f64| arc((x, 12.25), (1.05, 1.65), TAU, 0.0).collect();
    let mut bench: Contour = arc((21.7, 19.3), (1.3, 1.3), -PI / 2.0, PI / 2.0).collect();
    bench.extend(arc((2.3, 19.3), (1.3, 1.3), PI / 2.0, 1.5 * PI));

    Glyph { bow: vec![bow], agent: vec![body, eye(11.0), eye(14.7), bench] }
}

/// The glyph as a `32×32` drawing, for the tray icon Windows is given as pixels.
#[cfg(any(windows, test))]
pub(super) fn tray_glyph_svg(bow_fill: &str, agent_fill: &str, opacity: f32) -> String {
    let path = |contours: &[Contour]| -> String {
        contours
            .iter()
            .map(|contour| {
                let points: Vec<String> = contour.iter().map(|(x, y)| format!("{x:.2} {y:.2}")).collect();
                format!("M{}Z", points.join("L"))
            })
            .collect()
    };
    let Glyph { bow, agent } = glyph(32.0);
    let (bow, agent) = (path(&bow), path(&agent));
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32"><g opacity="{opacity:.2}"><path d="{bow}" fill="{bow_fill}"/><path d="{agent}" fill="{agent_fill}"/></g></svg>"##
    )
}

pub(super) fn can_change() -> bool {
    #[cfg(target_os = "macos")]
    return true;
    #[cfg(target_os = "ios")]
    return ios::offered();
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    false
}

pub(super) fn show(icon: AppIcon) {
    #[cfg(target_os = "macos")]
    macos::show(icon);
    #[cfg(target_os = "ios")]
    ios::show(icon);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = icon;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_swatch_svg_parses_and_rasterizes() {
        for icon in AppIcon::ALL {
            let markup = swatch_svg(icon);
            nsh_core::svg::drawing(&markup)
                .unwrap_or_else(|err| panic!("swatch SVG for {icon:?} failed to parse: {err}"));
            let raster = nsh_core::svg::rasterize_scaled(markup.as_bytes(), 0.125)
                .unwrap_or_else(|err| panic!("swatch SVG for {icon:?} failed to rasterize: {err}"));
            assert!(raster.width >= 64 && raster.height >= 64);
            assert!(raster.pixels.iter().any(|&b| b > 0));
        }
    }

    #[test]
    fn the_tray_glyph_fits_its_square_and_its_eyes_are_holes() {
        let svg = tray_glyph_svg("#36B8EB", "#FFFFFF", 1.0);
        let raster = nsh_core::svg::rasterize_scaled(svg.as_bytes(), 1.0).expect("valid 32x32 tray glyph");
        assert_eq!((raster.width, raster.height), (32, 32));
        let alpha = |x: usize, y: usize| raster.pixels[(y * 32 + x) * 4 + 3];
        assert!(alpha(16, 20) > 200, "the body is filled");
        assert!(alpha(14, 16) < 60, "an eye is a hole");

        let Glyph { bow, agent } = glyph(18.0);
        for (x, y) in bow.into_iter().chain(agent).flatten() {
            assert!((0.0..=18.0).contains(&x), "x out of 18pt box: {x}");
            assert!((0.0..=18.0).contains(&y), "y out of 18pt box: {y}");
        }
    }
}
