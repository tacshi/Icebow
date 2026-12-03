use nsh_core::{LayoutAnimation, LayoutCurve, LayoutTransition, prelude::*};

pub const INSTANT: f32 = 120.0;
pub const BASE: f32 = 260.0;
pub const ARRIVE: f32 = 520.0;
const WAIT: f32 = 400.0;
const BREATH: f32 = 1100.0;
const TIDE: f32 = 2400.0;
const FLOW: f32 = 1400.0;
pub const SINK: f32 = 170.0;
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

/// What lies behind something over the window, dimming as it comes.
pub fn dims() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT)).values(MotionChannel::Opacity, [0.0, 1.0])
}

pub fn result_opens() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.985, 1.0])
        .values(MotionChannel::TranslateY, [18.0, 0.0])
}

/// A panel coming from the bar, dropping gently into place.
pub fn panel_arrives() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.94, 1.0])
        .values(MotionChannel::TranslateY, [-PANEL_TRAVEL, 0.0])
}

/// A panel going back up to the bar.
pub fn panel_leaves() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.94])
        .values(MotionChannel::TranslateY, [0.0, -PANEL_TRAVEL])
}

/// The Stage docked beside the conversation sliding in by `travel` points from the window's edge.
pub fn stage_slides_in(travel: f32) -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT)).values(MotionChannel::TranslateX, [travel, 0.0])
}

/// The docked Stage sliding `travel` points out past the window's edge.
pub fn stage_slides_out(travel: f32) -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN)).values(MotionChannel::TranslateX, [0.0, travel])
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

fn tide_timing() -> KeyframeTiming {
    KeyframeTiming::new(TIDE).easing(Easing::Bezier(0.42, 0.0, 0.58, 1.0)).infinite()
}

/// The main droplet of Tidal Drop: dwells at rest, counter-shifts as the satellite orbits,
/// and swells softly as they coalesce.
pub fn tide_core() -> MotionSpec {
    MotionSpec::new(tide_timing())
        .values(MotionChannel::TranslateX, [0.0, 0.2, 0.3, -1.0, -1.5, -0.8, 0.4, 0.0, 0.0])
        .values(MotionChannel::TranslateY, [0.0, -0.1, -0.2, 0.7, 1.0, 0.4, -0.2, 0.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 1.03, 0.96, 0.88, 0.86, 0.90, 0.96, 1.08, 1.0])
        .values(MotionChannel::Opacity, [1.0, 1.0, 1.0, 0.95, 0.92, 0.95, 1.0, 1.0, 1.0])
}

/// The companion bead of Tidal Drop: buds out, glides along an elliptical crest, and melts back in.
pub fn tide_satellite() -> MotionSpec {
    MotionSpec::new(tide_timing())
        .values(MotionChannel::TranslateX, [0.0, 0.6, 2.8, 4.2, 3.6, -0.4, -2.7, -0.4, 0.0])
        .values(MotionChannel::TranslateY, [0.0, -0.4, -1.7, -2.8, 1.6, 3.6, 1.6, 0.2, 0.0])
        .values(MotionChannel::Scale, [0.45, 0.60, 0.88, 1.0, 0.96, 0.92, 0.85, 0.55, 0.45])
        .values(MotionChannel::Opacity, [0.0, 0.35, 0.95, 1.0, 0.95, 0.92, 0.90, 0.30, 0.0])
}

/// The surface-tension neck bridging core and satellite as they part and reunite.
pub fn tide_neck() -> MotionSpec {
    MotionSpec::new(tide_timing())
        .values(MotionChannel::TranslateX, [0.0, 0.3, 1.6, 1.6, 0.0, -0.8, -1.2, -0.2, 0.0])
        .values(MotionChannel::TranslateY, [0.0, -0.2, -1.0, -1.0, 0.0, 1.5, 0.8, 0.1, 0.0])
        .values(MotionChannel::Scale, [0.5, 0.7, 1.0, 0.5, 0.4, 0.5, 1.0, 0.5, 0.5])
        .values(MotionChannel::Opacity, [0.0, 0.2, 0.85, 0.0, 0.0, 0.0, 0.85, 0.1, 0.0])
}

/// The soft settle bloom around Tidal Drop when both droplets fuse back together.
pub fn tide_halo() -> MotionSpec {
    MotionSpec::new(tide_timing())
        .values(MotionChannel::Scale, [0.62, 0.64, 0.58, 0.55, 0.55, 0.56, 0.64, 1.0, 0.62])
        .values(MotionChannel::Opacity, [0.14, 0.14, 0.10, 0.08, 0.08, 0.10, 0.14, 0.28, 0.14])
}

/// A breath of light with no change of size: a bar's while how far it has come is not known.
pub fn glows() -> MotionSpec {
    let timing = KeyframeTiming::new(BREATH).easing(Easing::Bezier(0.37, 0.0, 0.63, 1.0)).infinite();
    MotionSpec::new(timing.direction(PlaybackDirection::Alternate)).values(MotionChannel::Opacity, [0.3, 1.0])
}

pub fn arrives_below() -> MotionSpec {
    let timing = KeyframeTiming::new(FLOW).easing(Easing::Bezier(0.45, 0.0, 0.55, 1.0)).infinite();
    MotionSpec::new(timing)
        .values(MotionChannel::Opacity, [0.0, 1.0, 1.0, 0.0])
        .values(MotionChannel::TranslateY, [-4.0, -1.0, 1.0, 3.0])
}

/// Where a view lies, in points from the top left of what holds it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// How a view is moved and scaled to lie over another: its middle on the other's, scaled by
/// their widths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Onto {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
}

/// What lays a view filling `from` over `to`, as the open session goes into its tile of Glance.
pub fn onto(from: Frame, to: Frame) -> Onto {
    let middle = |frame: Frame| (frame.x + frame.width / 2.0, frame.y + frame.height / 2.0);
    let ((from_x, from_y), (to_x, to_y)) = (middle(from), middle(to));
    let scale = if from.width > 0.0 { to.width / from.width } else { 1.0 };
    Onto { x: to_x - from_x, y: to_y - from_y, scale }
}

const DIVE: f32 = 300.0;
const WAVE: f32 = 30.0;
const WAVE_FROM: f32 = 60.0;
const WAVE_ENDS: usize = 8;
const ASIDE: f32 = 16.0;

/// The open session shrinking into its tile as Glance opens, gone as it lands.
pub fn shrinks_into(to: Onto) -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::TranslateX, [0.0, to.x])
        .values(MotionChannel::TranslateY, [0.0, to.y])
        .values(MotionChannel::Scale, [1.0, to.scale])
        .values(MotionChannel::Opacity, [1.0, 1.0, 0.0])
}

/// A session growing out of its tile to fill the pane as Glance closes on it.
pub fn grows_from(from: Onto) -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(DIVE).easing(OUT))
        .values(MotionChannel::TranslateX, [from.x, 0.0])
        .values(MotionChannel::TranslateY, [from.y, 0.0])
        .values(MotionChannel::Scale, [from.scale, 1.0])
        .values(MotionChannel::Opacity, [0.0, 1.0, 1.0])
}

/// The pane going under Glance with no tile to go into.
pub fn sinks_away() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.98])
}

/// The pane coming back from under Glance with no tile to grow from.
pub fn comes_up() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.98, 1.0])
}

/// A tile of Glance rising as it opens, `after` places from where the wave starts: the nearest
/// first, the far ones together.
pub fn tile_rises(after: usize) -> MotionSpec {
    let delay = WAVE_FROM + WAVE * after.min(WAVE_ENDS) as f32;
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT).delay(delay))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::Scale, [0.94, 1.0])
        .values(MotionChannel::TranslateY, [8.0, 0.0])
}

/// The tile the open session shrinks into, showing as it lands there.
pub fn tile_lands() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(INSTANT).easing(OUT).delay(BASE * 0.6))
        .values(MotionChannel::Opacity, [0.0, 1.0])
}

/// Glance's tiles going as it closes.
pub fn tiles_sink() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::Scale, [1.0, 0.97])
}

/// New words taking the place of others: fading in, rising a few points.
pub fn words_rise() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [4.0, 0.0])
}

const GLIDE: LayoutTransition = LayoutTransition::new(LayoutCurve::EaseInEaseOut, BASE);

/// The frames the next change of layout moves glide there, easing in and out: for a change the
/// person made, like the list of sessions coming or going.
pub fn glides() {
    if !reduce_motion() {
        animate_layout(LayoutAnimation { update: Some(GLIDE), ..LayoutAnimation::default() });
    }
}

/// The tiles of Glance that stay gliding into the places of those that go in the next change of
/// layout, while what else it changes in the window changes at once.
pub fn tiles_close_up(tiles: ElementRef) {
    if !reduce_motion() {
        tiles.animate_layout(GLIDE);
    }
}

/// The Line gliding in the next change of layout, between the bottom of the pane and the middle
/// of a home page, while what else that change moves moves at once.
pub fn line_moves(line: ElementRef) {
    if !reduce_motion() {
        line.animate_layout(GLIDE);
    }
}

/// The Line stepping down out of the way while Glance shows.
pub fn line_steps_aside() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(SINK).easing(IN))
        .values(MotionChannel::Opacity, [1.0, 0.0])
        .values(MotionChannel::TranslateY, [0.0, ASIDE])
}

/// The Line coming back up as Glance closes.
pub fn line_comes_back() -> MotionSpec {
    MotionSpec::new(KeyframeTiming::new(BASE).easing(OUT))
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [ASIDE, 0.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_filling_the_pane_lies_over_a_tile_moved_middle_to_middle_and_scaled_by_their_widths() {
        let pane = Frame { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        let tile = Frame { x: 500.0, y: 40.0, width: 200.0, height: 180.0 };
        assert_eq!(onto(pane, tile), Onto { x: 200.0, y: -170.0, scale: 0.25 });
        assert_eq!(onto(pane, pane), Onto { x: 0.0, y: 0.0, scale: 1.0 });
        assert_eq!(onto(Frame { width: 0.0, ..pane }, tile).scale, 1.0, "nothing laid out yet is not scaled");
    }
}
