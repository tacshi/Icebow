#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "macos")]
mod macos;

use crate::prefs::AppIcon;

/// Polar mark geometry in `1024×1024` coordinates (matching `docs/brand/icons.py`).
const CYAN_PATH: &str =
    "M 578.33,356.49 A 338.12,338.12 0 0,1 846.83,735.12 L 711.78,683.76 A 201.16,201.16 0 0,0 369.76,565.06 Z";
const SHADOW_PATH: &str = "M 677.45,257.36 L 712.26,292.17 L 324.56,679.86 L 289.76,645.06 Z";
const BEVEL_PATH: &str = "M 637.45,297.36 L 637.45,316.28 L 430.22,523.52 A 201.16,201.16 0 0,0 369.76,565.06 Z";
const WHITE_PATH: &str =
    "M 175.02,735.12 A 383.06,383.06 0 0,1 637.45,297.36 L 369.76,565.06 A 201.16,201.16 0 0,0 312.22,683.76 Z";

/// Optical tray-glyph geometry with a slightly wider diagonal cut for small-size legibility.
#[cfg(any(windows, test))]
const TRAY_RIGHT_PATH: &str =
    "M 621.24,368.05 A 338.12,338.12 0 0,1 846.83,735.12 L 711.78,683.76 A 201.16,201.16 0 0,0 480.70,508.59 Z";

struct Palette {
    bg0: &'static str,
    bg1: &'static str,
    bg2: &'static str,
    glow: &'static str,
    glow_op: &'static str,
    wl0: &'static str,
    wl1: &'static str,
    wr0: &'static str,
    wr1: &'static str,
    shadow: &'static str,
    shadow_op: &'static str,
    bev0: &'static str,
    bev1: &'static str,
    bev2: &'static str,
}

fn palette(icon: AppIcon) -> Palette {
    match icon {
        AppIcon::Midnight => Palette {
            bg0: "#0E2444",
            bg1: "#081730",
            bg2: "#050E1E",
            glow: "#22579A",
            glow_op: "0.24",
            wl0: "#FFFFFF",
            wl1: "#EEF5FB",
            wr0: "#67DBFF",
            wr1: "#36B8EB",
            shadow: "#10679E",
            shadow_op: "0.34",
            bev0: "#6EE2FF",
            bev1: "#F7C59E",
            bev2: "#BEEBFF",
        },
        AppIcon::Frost => Palette {
            bg0: "#F8FBFF",
            bg1: "#EEF4FA",
            bg2: "#E3ECF6",
            glow: "#B8DCFA",
            glow_op: "0.32",
            wl0: "#122B4F",
            wl1: "#0A1B35",
            wr0: "#3BC3F3",
            wr1: "#1C97D8",
            shadow: "#094270",
            shadow_op: "0.28",
            bev0: "#7CE4FF",
            bev1: "#F6B483",
            bev2: "#6AD3F8",
        },
        AppIcon::Glacier => Palette {
            bg0: "#1876C9",
            bg1: "#0E5296",
            bg2: "#09376B",
            glow: "#64D2FF",
            glow_op: "0.24",
            wl0: "#FFFFFF",
            wl1: "#EDF7FF",
            wr0: "#8CE8FF",
            wr1: "#4CC7F4",
            shadow: "#0B588C",
            shadow_op: "0.32",
            bev0: "#B2F2FF",
            bev1: "#FFD0A8",
            bev2: "#A8ECFF",
        },
        AppIcon::Obsidian => Palette {
            bg0: "#191C24",
            bg1: "#11131A",
            bg2: "#0B0C11",
            glow: "#3C465E",
            glow_op: "0.20",
            wl0: "#FFFFFF",
            wl1: "#E8EDF5",
            wr0: "#9AA8BE",
            wr1: "#738299",
            shadow: "#242B38",
            shadow_op: "0.42",
            bev0: "#D2E2FA",
            bev1: "#F0CBAE",
            bev2: "#BCCCE2",
        },
    }
}

/// Full-bleed Polar icon SVG for Settings swatches.
pub(super) fn swatch_svg(icon: AppIcon) -> String {
    let p = palette(icon);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024"><defs><linearGradient id="bg" x1="0.2" y1="0" x2="0.6" y2="1"><stop offset="0" stop-color="{bg0}"/><stop offset="0.52" stop-color="{bg1}"/><stop offset="1" stop-color="{bg2}"/></linearGradient><radialGradient id="glow" cx="0.5" cy="0.34" r="0.62"><stop offset="0" stop-color="{glow}" stop-opacity="{glow_op}"/><stop offset="1" stop-color="{glow}" stop-opacity="0"/></radialGradient><linearGradient id="wl" x1="0.15" y1="0.1" x2="0.85" y2="0.95"><stop offset="0" stop-color="{wl0}"/><stop offset="1" stop-color="{wl1}"/></linearGradient><linearGradient id="wr" x1="0.25" y1="0.1" x2="0.85" y2="0.95"><stop offset="0" stop-color="{wr0}"/><stop offset="1" stop-color="{wr1}"/></linearGradient><linearGradient id="bv" x1="637.5" y1="297.4" x2="430.2" y2="523.5" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="{bev0}"/><stop offset="0.22" stop-color="{bev0}"/><stop offset="0.58" stop-color="{bev1}"/><stop offset="0.92" stop-color="{bev2}"/><stop offset="1" stop-color="{bev2}"/></linearGradient><clipPath id="cr"><path d="{CYAN_PATH}"/></clipPath></defs><rect width="1024" height="1024" fill="url(#bg)"/><rect width="1024" height="1024" fill="url(#glow)"/><path d="{CYAN_PATH}" fill="url(#wr)"/><path d="{SHADOW_PATH}" fill="{shadow}" opacity="{shadow_op}" clip-path="url(#cr)"/><path d="{BEVEL_PATH}" fill="url(#bv)"/><path d="{WHITE_PATH}" fill="url(#wl)"/></svg>"##,
        bg0 = p.bg0,
        bg1 = p.bg1,
        bg2 = p.bg2,
        glow = p.glow,
        glow_op = p.glow_op,
        wl0 = p.wl0,
        wl1 = p.wl1,
        wr0 = p.wr0,
        wr1 = p.wr1,
        shadow = p.shadow,
        shadow_op = p.shadow_op,
        bev0 = p.bev0,
        bev1 = p.bev1,
        bev2 = p.bev2,
    )
}

/// Square `32×32` Polar tray glyph SVG for rasterized tray icons (Windows).
#[cfg(any(windows, test))]
pub(super) fn tray_glyph_svg(left_fill: &str, right_fill: &str, opacity: f32) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="134 140 756 756"><g opacity="{opacity:.2}"><path d="{WHITE_PATH}" fill="{left_fill}"/><path d="{TRAY_RIGHT_PATH}" fill="{right_fill}"/></g></svg>"##
    )
}

/// Sampled wing contour in `18×18pt` menu bar coordinates.
#[cfg(any(target_os = "macos", test))]
pub(super) type WingContour = Vec<(f64, f64)>;

/// Sampled left and right Polar wing contours scaled to an `18×18pt` top-left-origin menu bar box.
#[cfg(any(target_os = "macos", test))]
pub(super) fn macos_tray_wings() -> (WingContour, WingContour) {
    // Map [175..847] x [288..735] cleanly into 18x18pt with ~1pt horizontal margin.
    const SCALE: f64 = 16.0 / 672.0;
    const OX: f64 = 1.0 - 175.02 * SCALE;
    const OY: f64 = 9.0 - 511.5 * SCALE;
    let map = |x: f64, y: f64| (OX + x * SCALE, OY + y * SCALE);

    let arc = |cx: f64, cy: f64, r: f64, a0: f64, a1: f64, steps: usize, out: &mut Vec<(f64, f64)>| {
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let a = a0 + (a1 - a0) * t;
            out.push(map(cx + r * a.cos(), cy + r * a.sin()));
        }
    };

    // Left wing: outer arc (552.66, 670.92, r=383.06) from OUT_L to TOP_TIP, then tangent to T,
    // then inner arc (512.0, 707.30, r=201.16) from T to IN_L.
    let mut left = Vec::with_capacity(52);
    let a_l0 = (735.12_f64 - 670.92).atan2(175.02 - 552.66);
    let a_l1 = (297.36_f64 - 670.92).atan2(637.45 - 552.66) + std::f64::consts::TAU;
    arc(552.66, 670.92, 383.06, a_l0, a_l1, 28, &mut left);

    let a_in_t = (565.06_f64 - 707.30).atan2(369.76 - 512.0);
    let a_in_l = (683.76_f64 - 707.30).atan2(312.22 - 512.0);
    arc(512.0, 707.30, 201.16, a_in_t, a_in_l, 16, &mut left);

    // Right wing (with crisp ~0.9pt optical gap): outer arc (512.0, 688.04, r=338.12) from
    // gap-top to OUT_R, then line to IN_R, then inner arc back to gap-inner.
    let mut right = Vec::with_capacity(48);
    let a_r0 = (368.05_f64 - 688.04).atan2(621.24 - 512.0);
    let a_r1 = (735.12_f64 - 688.04).atan2(846.83 - 512.0);
    arc(512.0, 688.04, 338.12, a_r0, a_r1, 24, &mut right);

    let a_in_r = (683.76_f64 - 707.30).atan2(711.78 - 512.0);
    let a_in_g = (508.59_f64 - 707.30).atan2(480.70 - 512.0);
    arc(512.0, 707.30, 201.16, a_in_r, a_in_g, 18, &mut right);

    (left, right)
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
    fn every_polar_swatch_svg_parses_and_rasterizes() {
        for icon in AppIcon::ALL {
            let markup = swatch_svg(icon);
            nsh_core::svg::drawing(&markup)
                .unwrap_or_else(|err| panic!("swatch SVG for {:?} failed to parse: {err}", icon));
            let raster = nsh_core::svg::rasterize_scaled(markup.as_bytes(), 0.125)
                .unwrap_or_else(|err| panic!("swatch SVG for {:?} failed to rasterize: {err}", icon));
            assert!(raster.width >= 64 && raster.height >= 64);
            assert!(raster.pixels.iter().any(|&b| b > 0));
        }
    }

    #[test]
    fn tray_glyph_svg_and_macos_wings_are_valid_and_bounded() {
        let svg = tray_glyph_svg("#FFFFFF", "#36B8EB", 1.0);
        let raster = nsh_core::svg::rasterize_scaled(svg.as_bytes(), 1.0).expect("valid 32x32 tray glyph");
        assert_eq!((raster.width, raster.height), (32, 32));
        assert!(raster.pixels.as_chunks::<4>().0.iter().any(|px| px[3] > 200));

        let (left, right) = macos_tray_wings();
        assert!(left.len() >= 20 && right.len() >= 20);
        for (x, y) in left.into_iter().chain(right) {
            assert!((0.0..=18.0).contains(&x), "x out of 18pt box: {x}");
            assert!((0.0..=18.0).contains(&y), "y out of 18pt box: {y}");
        }
    }
}
