use nsh_core::prelude::*;

pub const INSTANT: f32 = 120.0;
pub const BASE: f32 = 260.0;
pub const ARRIVE: f32 = 520.0;
const WAIT: f32 = 400.0;

const OUT: Easing = Easing::Bezier(0.2, 0.8, 0.2, 1.0);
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

pub fn glyph_swaps() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.6, 1.0])
}
