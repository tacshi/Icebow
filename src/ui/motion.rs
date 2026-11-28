//! Motion tokens (DESIGN.md, "Motion"). Components take their durations, curves and scales from
//! here and nowhere else.

use nsh_core::prelude::*;

/// Hover washes and color changes.
pub const INSTANT: f32 = 120.0;
/// Surfaces and rows entering and leaving.
pub const BASE: f32 = 260.0;
/// A result or a request arriving.
pub const ARRIVE: f32 = 520.0;
/// A wait shorter than this goes unremarked.
const WAIT: f32 = 400.0;

/// `OUT`: most changes.
const OUT: Easing = Easing::Bezier(0.2, 0.8, 0.2, 1.0);
/// `SPRING`: arrivals, which overshoot a little and settle.
const SPRING: Easing = Easing::Bezier(0.3, 1.45, 0.5, 1.0);

/// How far a pressed control shrinks. Nothing shrinks under reduced motion.
pub fn press_scale(icon: bool) -> f32 {
    if reduce_motion() {
        1.0
    } else if icon {
        0.94
    } else {
        0.97
    }
}

/// A request arriving: it grows from 0.96 and fades in.
pub fn request_arrives() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(ARRIVE).easing(SPRING))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.96, 1.0])
}

/// A result arriving: its chip grows from 0.6 and rises 10pt.
pub fn result_arrives() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(ARRIVE).easing(SPRING))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.6, 1.0])
        .values(MotionChannel::TranslateY, [10.0, 0.0])
}

/// A result opening: its frame rises 18pt, grows from 0.985 and fades in.
pub fn result_opens() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.985, 1.0])
        .values(MotionChannel::TranslateY, [18.0, 0.0])
}

/// A line of text arriving: a step, a status sentence.
pub fn line_arrives() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT)).values(MotionChannel::Opacity, [0.0, 1.0])
}

/// A waiting line showing: nothing for the first half, so that a short wait shows none, then
/// it fades in.
pub fn wait_shows() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(2.0 * WAIT).easing(OUT)).values(MotionChannel::Opacity, [0.0, 0.0, 1.0])
}

/// A status glyph swapping: the new one grows in.
pub fn glyph_swaps() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.6, 1.0])
}
