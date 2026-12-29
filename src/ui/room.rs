//! How much room there is, and how large things are in it: what the window and the way it is pressed,
//! by finger or pointer, ask of a layout, and where a folding display (iPhone Duo) divides it.

use nsh_core::{
    EdgeInsets,
    platform::{Idiom, Os, ReservedRegionKind, ReservedRegions},
    prelude::*,
};

pub const COLUMN: f32 = 660.0;

/// The width of the window between its safe areas.
pub fn across() -> f32 {
    let edges = safe_area();
    window().width.0 - edges.left.0 - edges.right.0
}

/// Whether the window is as narrow as a phone.
pub fn compact() -> bool {
    across() < 520.0
}

/// Whether what is pressed must be large enough for a finger.
pub fn fingers() -> bool {
    !is_desktop() || compact()
}

/// Minimum window height on touch devices before splitting into side-by-side panes:
/// landscape phones (390–440pt tall) stay single-column even when wide or before horizontal
/// safe areas settle during rotation.
const PANES_MIN_TOUCH_HEIGHT: f32 = 500.0;

/// Whether the sessions and what is open stand side by side.
///
/// On iPhone Duo: the inner display in landscape (951 × 669) has two panes, and so has every
/// [`FoldPosture::Book`], whose halves are the panes. The inner display in portrait (669 × 951)
/// keeps one column, as a sidebar would leave the conversation some 350pt, and so do both
/// orientations of the outer one, too narrow (466 × 678) or too short (678 × 466).
pub fn panes() -> bool {
    matches!(fold_posture(), FoldPosture::Book { .. })
        || across() >= 820.0 && (is_desktop() || idiom() == Idiom::Pad || window().height.0 >= PANES_MIN_TOUCH_HEIGHT)
}

/// Whether the window is as wide as a tablet's or a computer's. An unfolded iPhone Duo is
/// (`Idiom::Phone`, yet regular), and so is a large iPhone on its side: ask [`regular_touch`]
/// where that one is still a phone.
pub fn regular_width() -> bool {
    is_desktop() || idiom() == Idiom::Pad || horizontal_size_class() == SizeClass::Regular
}

/// Whether a touch screen has a tablet's room both ways: a tablet or an unfolded iPhone Duo, and
/// not a phone on its side, which is wide but short.
#[allow(dead_code)] // The screens adopt it as they take up iPhone Duo.
pub fn regular_touch() -> bool {
    !is_desktop() && regular_width() && (idiom() == Idiom::Pad || vertical_size_class() == SizeClass::Regular)
}

/// Below this height a touch screen is short: both displays of iPhone Duo but the inner one in
/// portrait, and any phone on its side.
const SHORT_TOUCH_HEIGHT: f32 = 700.0;

/// Whether a touch screen has less height than a phone held upright usually has.
pub fn short_touch() -> bool {
    !is_desktop() && window().height.0 < SHORT_TOUCH_HEIGHT
}

/// The least width of a book's left half that holds the sessions, and of its right half that
/// holds a conversation.
const BOOK_MIN_LEFT: f32 = 260.0;
const BOOK_MIN_RIGHT: f32 = 320.0;
/// The least height of either half of a tabletop.
const TABLETOP_MIN_HALF: f32 = 200.0;
/// How much of the window a division crosses to count as its fold.
const FOLD_MIN_SPAN: f32 = 0.5;

/// How a display that is partly folded divides the window. Hinges are in the window's points;
/// the halves are what is left of it on either side, within the safe area. Both are always
/// usable: a division that would leave one too small is no posture.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum FoldPosture {
    /// No fold crosses the window.
    #[default]
    Flat,
    /// The fold runs down the window, between two pages.
    Book { hinge_left: f32, hinge_right: f32, left_width: f32, right_width: f32 },
    /// The fold runs across the window: a screen standing over a deck.
    Tabletop { hinge_top: f32, hinge_bottom: f32, top_height: f32, bottom_height: f32 },
}

impl FoldPosture {
    /// How wide the fold of a [`FoldPosture::Book`] is, 0 in any other posture.
    pub fn hinge_width(&self) -> f32 {
        match self {
            Self::Book { hinge_left, hinge_right, .. } => hinge_right - hinge_left,
            _ => 0.0,
        }
    }

    /// How high the fold of a [`FoldPosture::Tabletop`] is, 0 in any other posture.
    pub fn hinge_height(&self) -> f32 {
        match self {
            Self::Tabletop { hinge_top, hinge_bottom, .. } => hinge_bottom - hinge_top,
            _ => 0.0,
        }
    }
}

/// The window without its safe area: left, top, right and bottom.
fn safe_bounds(win: Size<Points>, safe: EdgeInsets) -> (f32, f32, f32, f32) {
    (safe.left.0, safe.top.0, win.width.0 - safe.right.0, win.height.0 - safe.bottom.0)
}

/// `bounds` within the window's safe area, `None` where nothing of it is.
fn within(bounds: Bounds<Points>, safe: (f32, f32, f32, f32)) -> Option<(f32, f32, f32, f32)> {
    let (x, y) = (bounds.origin.x.0, bounds.origin.y.0);
    let left = x.max(safe.0);
    let top = y.max(safe.1);
    let right = (x + bounds.size.width.0).min(safe.2);
    let bottom = (y + bounds.size.height.0).min(safe.3);
    (left <= right && top <= bottom).then_some((left, top, right, bottom))
}

/// The posture `regions` put a window of `win` in: that of the first division which crosses it
/// and leaves two usable halves.
pub fn fold_posture_in(win: Size<Points>, safe: EdgeInsets, regions: ReservedRegions) -> FoldPosture {
    let room = safe_bounds(win, safe);
    let (across, down) = (room.2 - room.0, room.3 - room.1);
    regions
        .iter()
        .filter(|region| region.kind == ReservedRegionKind::Division)
        .find_map(|region| {
            let (left, top, right, bottom) = within(region.bounds, room)?;
            let (width, height) = (right - left, bottom - top);
            if height > width && height >= down * FOLD_MIN_SPAN {
                let (left_width, right_width) = (left - room.0, room.2 - right);
                (left_width >= BOOK_MIN_LEFT && right_width >= BOOK_MIN_RIGHT).then_some(FoldPosture::Book {
                    hinge_left: left,
                    hinge_right: right,
                    left_width,
                    right_width,
                })
            } else if width > height && width >= across * FOLD_MIN_SPAN {
                let (top_height, bottom_height) = (top - room.1, room.3 - bottom);
                (top_height.min(bottom_height) >= TABLETOP_MIN_HALF).then_some(FoldPosture::Tabletop {
                    hinge_top: top,
                    hinge_bottom: bottom,
                    top_height,
                    bottom_height,
                })
            } else {
                None
            }
        })
        .unwrap_or_default()
}

/// How the display is folded now. Always [`FoldPosture::Flat`] on a computer.
pub fn fold_posture() -> FoldPosture {
    if is_desktop() { FoldPosture::Flat } else { fold_posture_in(window(), safe_area(), reserved_regions()) }
}

/// How far from an edge something may cover the window and still be what the edge keeps clear of.
const OCCLUSION_REACH: f32 = 120.0;

/// How much further than `safe` what floats at the window's edges keeps from them, to be clear of
/// what covers it there (a camera under the display). Each moves the edge that clears it soonest,
/// the top one where two would.
pub fn occlusion_insets_in(win: Size<Points>, safe: EdgeInsets, regions: ReservedRegions) -> EdgeInsets {
    let room = safe_bounds(win, safe);
    let mut clear = EdgeInsets { top: px(0.0), right: px(0.0), bottom: px(0.0), left: px(0.0) };
    for region in regions.iter().filter(|region| region.kind == ReservedRegionKind::Occlusion) {
        let Some((left, top, right, bottom)) = within(region.bounds, room) else { continue };
        if left == right || top == bottom {
            continue;
        }
        let edges = [
            (&mut clear.top, bottom - room.1),
            (&mut clear.right, room.2 - left),
            (&mut clear.left, right - room.0),
            (&mut clear.bottom, room.3 - top),
        ];
        let soonest = edges.into_iter().min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((edge, reach)) = soonest.filter(|(_, reach)| *reach <= OCCLUSION_REACH) {
            *edge = px(edge.0.max(reach));
        }
    }
    clear
}

/// How much further than the safe area what floats at the window's edges keeps from them now.
pub fn occlusion_insets() -> EdgeInsets {
    occlusion_insets_in(window(), safe_area(), reserved_regions())
}

/// How much of its row a one-pane window's top bar has room for beside the window's own buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BarRoom {
    /// Back, New session, what needs you and Settings.
    Least,
    /// Search as well.
    Some,
    /// Every button.
    All,
}

/// Only a computer's window shares its bar with buttons of the system, so elsewhere all fits.
pub fn bar_room() -> BarRoom {
    if !is_desktop() { BarRoom::All } else { bar_room_in(across()) }
}

fn bar_room_in(across: f32) -> BarRoom {
    match across {
        wide if wide >= 640.0 => BarRoom::All,
        some if some >= 500.0 => BarRoom::Some,
        _ => BarRoom::Least,
    }
}

/// Whether the app is a program on a desktop computer, whose folders and other programs it can open.
pub fn on_a_computer() -> bool {
    is_desktop() && !icebow_ground::IN_BROWSER
}

pub const WIDE_STAGE_BREAKPOINT: f32 = 1180.0;

pub fn wide_stage() -> bool {
    across() >= WIDE_STAGE_BREAKPOINT
}

pub fn touch_target() -> f32 {
    if os() == Os::Android { 48.0 } else { 44.0 }
}

pub fn control() -> f32 {
    if !is_desktop() {
        return touch_target();
    }
    if fingers() { 40.0 } else { 34.0 }
}

pub fn small() -> f32 {
    if !is_desktop() {
        return touch_target();
    }
    if fingers() { 34.0 } else { 28.0 }
}

/// Visual height of sidebar section headers (`group`, `server_group`) and their inline trailing
/// icon buttons so headers with or without actions share identical vertical rhythm.
pub fn section_header_height() -> f32 {
    if fingers() { 26.0 } else { 24.0 }
}

pub fn prose() -> f32 {
    if fingers() { 16.0 } else { 15.0 }
}

pub fn prose_line() -> f32 {
    (prose() * 1.53).round()
}

pub const MARGIN: f32 = 8.0;

/// The `flex_shrink` of what gives way before the text beside it, such as a path after a file's
/// name. A row takes what it is short of from each part by its shrink times its own width, so at a
/// ratio of 2 a long path still costs a three-letter name a letter; at this one the name stays
/// whole until the path is gone.
pub const GIVES_WAY: f32 = 1000.0;

/// How far what is in a page or a dialog keeps from its edges.
pub const INSET: f32 = 16.0;

/// How wide what floats over the window is, of the `width` it asks for: within its margins, and
/// within one page of a book.
pub fn floating(width: f32) -> f32 {
    let room = match fold_posture() {
        FoldPosture::Book { left_width, right_width, .. } => left_width.min(right_width),
        _ => across(),
    };
    width.min(room - 2.0 * MARGIN)
}

#[cfg(test)]
mod tests {
    use nsh_core::platform::ReservedRegion;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    const NONE: EdgeInsets =
        EdgeInsets { top: Points(0.0), right: Points(0.0), bottom: Points(0.0), left: Points(0.0) };

    fn size(width: f32, height: f32) -> Size<Points> {
        Size::new(Points(width), Points(height))
    }

    fn region(kind: ReservedRegionKind, x: f32, y: f32, width: f32, height: f32) -> ReservedRegions {
        ReservedRegions::new([ReservedRegion::new(
            kind,
            Bounds::new(Point::new(Points(x), Points(y)), size(width, height)),
        )])
    }

    fn division(x: f32, y: f32, width: f32, height: f32) -> ReservedRegions {
        region(ReservedRegionKind::Division, x, y, width, height)
    }

    fn occlusion(x: f32, y: f32, width: f32, height: f32) -> ReservedRegions {
        region(ReservedRegionKind::Occlusion, x, y, width, height)
    }

    fn insets(top: f32, right: f32, bottom: f32, left: f32) -> EdgeInsets {
        EdgeInsets { top: Points(top), right: Points(right), bottom: Points(bottom), left: Points(left) }
    }

    #[test]
    fn a_fold_down_the_window_makes_a_book_of_it() {
        let win = size(951.0, 669.0);
        let fold = division(465.0, 0.0, 21.0, 669.0);
        let book = fold_posture_in(win, NONE, fold);
        assert_eq!(
            book,
            FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 465.0, right_width: 465.0 }
        );
        assert_eq!((book.hinge_width(), book.hinge_height()), (21.0, 0.0));

        // The hinge stays in the window's points, the pages are what is inside the safe area.
        assert_eq!(
            fold_posture_in(win, insets(24.0, 30.0, 21.0, 10.0), fold),
            FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 455.0, right_width: 435.0 }
        );
    }

    #[test]
    fn a_fold_across_the_window_makes_a_tabletop_of_it() {
        let portrait = fold_posture_in(size(669.0, 951.0), NONE, division(0.0, 465.0, 669.0, 21.0));
        assert_eq!(
            portrait,
            FoldPosture::Tabletop { hinge_top: 465.0, hinge_bottom: 486.0, top_height: 465.0, bottom_height: 465.0 }
        );
        assert_eq!((portrait.hinge_width(), portrait.hinge_height()), (0.0, 21.0));

        assert_eq!(
            fold_posture_in(size(951.0, 669.0), insets(24.0, 0.0, 21.0, 0.0), division(0.0, 324.0, 951.0, 21.0)),
            FoldPosture::Tabletop { hinge_top: 324.0, hinge_bottom: 345.0, top_height: 300.0, bottom_height: 303.0 }
        );
    }

    #[test]
    fn what_leaves_no_two_usable_halves_is_no_posture() {
        let win = size(951.0, 669.0);
        let flat = |regions| assert_eq!(fold_posture_in(win, NONE, regions), FoldPosture::Flat);
        flat(ReservedRegions::NONE);
        flat(division(0.0, 0.0, 0.0, 0.0));
        flat(division(0.0, 0.0, 21.0, 669.0));
        flat(division(930.0, 0.0, 21.0, 669.0));
        flat(division(0.0, 100.0, 951.0, 21.0));
        flat(division(465.0, 0.0, 21.0, 120.0));
        flat(division(300.0, 324.0, 100.0, 21.0));
        flat(division(1200.0, 0.0, 21.0, 669.0));
        flat(occlusion(465.0, 0.0, 21.0, 669.0));
        // Neither display of the phone when closed has halves worth the name.
        assert_eq!(fold_posture_in(size(466.0, 678.0), NONE, division(222.0, 0.0, 21.0, 678.0)), FoldPosture::Flat);
        // A stray sliver before the fold does not hide it.
        let both = ReservedRegions::new([
            ReservedRegion::new(
                ReservedRegionKind::Division,
                Bounds::new(Point::new(Points(0.0), Points(0.0)), size(4.0, 669.0)),
            ),
            ReservedRegion::new(
                ReservedRegionKind::Division,
                Bounds::new(Point::new(Points(465.0), Points(0.0)), size(21.0, 669.0)),
            ),
        ]);
        assert!(matches!(fold_posture_in(win, NONE, both), FoldPosture::Book { .. }));
    }

    #[test]
    fn a_covered_corner_moves_the_edge_that_clears_it_soonest() {
        let win = size(951.0, 669.0);
        assert_eq!(occlusion_insets_in(win, NONE, ReservedRegions::NONE), NONE);
        // A camera in the top right corner, wider than it is far down, and the other way around.
        assert_eq!(occlusion_insets_in(win, NONE, occlusion(890.0, 12.0, 40.0, 36.0)), insets(48.0, 0.0, 0.0, 0.0));
        assert_eq!(occlusion_insets_in(win, NONE, occlusion(915.0, 40.0, 30.0, 50.0)), insets(0.0, 36.0, 0.0, 0.0));
        // Only what reaches beyond the safe area counts.
        let safe = insets(24.0, 0.0, 21.0, 0.0);
        assert_eq!(occlusion_insets_in(win, safe, occlusion(890.0, 12.0, 40.0, 36.0)), insets(24.0, 0.0, 0.0, 0.0));
        assert_eq!(occlusion_insets_in(win, safe, occlusion(890.0, 4.0, 40.0, 16.0)), NONE);
        // In the middle, and a fold, it moves no edge.
        assert_eq!(occlusion_insets_in(win, NONE, occlusion(460.0, 320.0, 30.0, 30.0)), NONE);
        assert_eq!(occlusion_insets_in(win, NONE, division(0.0, 0.0, 951.0, 21.0)), NONE);
    }

    #[component]
    fn RoomBench() -> impl IntoElement {
        text(|| {
            format!(
                "panes:{} compact:{} regular:{} tablet:{} short:{} fingers:{} wide:{} bar:{:?} floats:{:.0}",
                panes(),
                compact(),
                regular_width(),
                regular_touch(),
                short_touch(),
                fingers(),
                wide_stage(),
                bar_room(),
                floating(520.0),
            )
        })
    }

    #[test]
    fn each_display_and_pose_of_iphone_duo_has_its_room() -> Result<(), String> {
        use SizeClass::{Compact, Regular};

        let mut config = EngineConfig::new(Root::of::<RoomBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        let flat = ReservedRegions::NONE;
        let (upright, side) = ((669.0, 951.0), (951.0, 669.0));
        let inner = (Regular, Regular);
        for (pose, (width, height), (across, down), regions, says) in [
            (
                "outer portrait",
                (466.0, 678.0),
                (Compact, Regular),
                flat,
                "panes:false compact:true regular:false tablet:false short:true fingers:true wide:false bar:All floats:450",
            ),
            (
                "outer landscape",
                (678.0, 466.0),
                (Compact, Compact),
                flat,
                "panes:false compact:false regular:false tablet:false short:true fingers:true wide:false bar:All floats:520",
            ),
            (
                "inner portrait",
                upright,
                inner,
                flat,
                "panes:false compact:false regular:true tablet:true short:false fingers:true wide:false bar:All floats:520",
            ),
            (
                "inner landscape",
                side,
                inner,
                flat,
                "panes:true compact:false regular:true tablet:true short:true fingers:true wide:false bar:All floats:520",
            ),
            (
                "book",
                side,
                inner,
                division(465.0, 0.0, 21.0, 669.0),
                "panes:true compact:false regular:true tablet:true short:true fingers:true wide:false bar:All floats:449",
            ),
            (
                "tabletop portrait",
                upright,
                inner,
                division(0.0, 465.0, 669.0, 21.0),
                "panes:false compact:false regular:true tablet:true short:false fingers:true wide:false bar:All floats:520",
            ),
            (
                "tabletop landscape",
                side,
                inner,
                division(0.0, 324.0, 951.0, 21.0),
                "panes:true compact:false regular:true tablet:true short:true fingers:true wide:false bar:All floats:520",
            ),
            // Not a Duo: a large iPhone on its side is regular across, and still a phone.
            (
                "large iPhone on its side",
                (956.0, 440.0),
                (Regular, Compact),
                flat,
                "panes:false compact:false regular:true tablet:false short:true fingers:true wide:false bar:All floats:520",
            ),
        ] {
            app.set_environment(pose, |env| {
                env.window = size(width, height);
                env.horizontal_size_class = Some(across);
                env.vertical_size_class = Some(down);
                env.reserved_regions = regions;
            })?;
            app.wait_for(&format!("text:{says}")).map_err(|why| format!("{pose}: {why}"))?;
        }
        Ok(())
    }

    #[test]
    fn two_halves_too_narrow_for_two_columns_flat_are_panes_in_a_book() -> Result<(), String> {
        let mut config = EngineConfig::new(Root::of::<RoomBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = size(700.0, 800.0);
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("text:/^panes:false/")?;
        app.set_environment("fold into a book", |env| env.reserved_regions = division(340.0, 0.0, 20.0, 800.0))?;
        app.wait_for("text:/^panes:true/")?;

        // A computer has no posture, whatever it reports.
        app.set_environment("as a computer", |env| {
            env.os = Os::MacOs;
            env.idiom = Idiom::Desktop;
        })?;
        app.wait_for("text:/^panes:false/")?;
        Ok(())
    }
}
