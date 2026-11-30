use nsh_core::prelude::*;

pub const INSTANT: f32 = 120.0;
pub const BASE: f32 = 260.0;
pub const ARRIVE: f32 = 520.0;
const WAIT: f32 = 400.0;
const BREATH: f32 = 1100.0;
const FLOW: f32 = 1400.0;
const SINK: f32 = 170.0;
const PANEL_TRAVEL: f32 = 14.0;

const OUT: Easing = Easing::Bezier(0.2, 0.8, 0.2, 1.0);
const IN: Easing = Easing::Bezier(0.4, 0.0, 1.0, 1.0);
const SPRING: Easing = Easing::Bezier(0.3, 1.45, 0.5, 1.0);

pub fn press_scale(icon: bool) -> f32 {
    if reduce_motion() {
        1.0
    } else if icon {
        0.94
    } else {
        0.97
    }
}

pub fn request_arrives() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(ARRIVE).easing(SPRING))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.96, 1.0])
}

pub fn result_arrives() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(ARRIVE).easing(SPRING))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.6, 1.0])
        .values(MotionChannel::TranslateY, [10.0, 0.0])
}

pub fn result_opens() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.985, 1.0])
        .values(MotionChannel::TranslateY, [18.0, 0.0])
}

/// A panel coming from its tool: rising from below, or dropping from above
/// when it `hangs` from the window's bar.
pub fn panel_arrives(hangs: bool) -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.94, 1.0])
        .values(MotionChannel::TranslateY, [tool_side(hangs), 0.0])
}

/// A panel going back the way it came.
pub fn panel_leaves(hangs: bool) -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.94])
        .values(MotionChannel::TranslateY, [0.0, tool_side(hangs)])
}

fn tool_side(hangs: bool) -> f32 {
    if hangs { -PANEL_TRAVEL } else { PANEL_TRAVEL }
}

pub fn along_arrives() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.9, 1.0])
}

pub fn line_arrives() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT)).values(MotionChannel::Opacity, [0.0, 1.0])
}

pub fn wait_shows() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(2.0 * WAIT).easing(OUT)).values(MotionChannel::Opacity, [0.0, 0.0, 1.0])
}

pub fn breathes() -> MotionSpec {
    let timing = KeyframeTiming::new(BREATH).easing(Easing::Bezier(0.37, 0.0, 0.63, 1.0)).infinite();
    MotionSpec::new(timing.direction(PlaybackDirection::Alternate))
        .values(MotionChannel::Opacity, [0.35, 1.0])
        .values(MotionChannel::Scale, [0.7, 1.0])
}

pub fn arrives_below() -> MotionSpec {
    let timing = KeyframeTiming::new(FLOW).easing(Easing::Bezier(0.45, 0.0, 0.55, 1.0)).infinite();
    MotionSpec::new(timing)
        .values(MotionChannel::Opacity, [0.0, 1.0, 1.0, 0.0])
        .values(MotionChannel::TranslateY, [-4.0, -1.0, 1.0, 3.0])
}

pub fn glyph_swaps() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.6, 1.0])
}
