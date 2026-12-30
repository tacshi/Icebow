//! The frame on each display and in each pose of iPhone Duo.

use super::*;

/// An iPhone Duo, whose display changes under the app.
struct Duo {
    app: nsh_testing::Headless,
    window: Size<Points>,
}

/// The displays and poses of iPhone Duo, as the system reports them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Pose {
    OuterPortrait,
    OuterLandscape,
    InnerPortrait,
    InnerLandscape,
    Book,
    TabletopPortrait,
    TabletopLandscape,
}

impl Pose {
    pub(super) fn set(self, env: &mut nsh_engine::Environment) {
        use nsh_core::platform::{ReservedRegion, ReservedRegionKind, ReservedRegions, SizeClass::*};

        let edges = |top: f32, bottom: f32| nsh_core::Edges {
            top: Points(top),
            right: Points(0.0),
            bottom: Points(bottom),
            left: Points(0.0),
        };
        let ((width, height), (across, down), safe_area) = match self {
            Self::OuterPortrait => ((466.0, 678.0), (Compact, Regular), edges(50.0, 21.0)),
            Self::OuterLandscape => ((678.0, 466.0), (Compact, Compact), edges(0.0, 21.0)),
            Self::InnerPortrait | Self::TabletopPortrait => ((669.0, 951.0), (Regular, Regular), edges(24.0, 21.0)),
            Self::InnerLandscape | Self::Book | Self::TabletopLandscape => {
                ((951.0, 669.0), (Regular, Regular), edges(24.0, 21.0))
            }
        };
        let fold = match self {
            Self::Book => Some((465.0, 0.0, 21.0, 669.0)),
            Self::TabletopPortrait => Some((0.0, 465.0, 669.0, 21.0)),
            Self::TabletopLandscape => Some((0.0, 324.0, 951.0, 21.0)),
            _ => None,
        };
        env.window = Size::new(Points(width), Points(height));
        env.horizontal_size_class = Some(across);
        env.vertical_size_class = Some(down);
        env.safe_area = safe_area;
        env.keyboard_height = Points(0.0);
        env.reserved_regions = ReservedRegions::new(fold.map(|(x, y, width, height)| {
            ReservedRegion::new(
                ReservedRegionKind::Division,
                Bounds::new(Point::new(Points(x), Points(y)), Size::new(Points(width), Points(height))),
            )
        }));
    }
}

/// Where a view is in the window.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Placed {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Duo {
    fn start(root: nsh_engine::Root, ready: &str, pose: Pose) -> Result<Self, String> {
        let mut config = nsh_engine::EngineConfig::new(root);
        config.environment.os = nsh_core::platform::Os::Ios;
        config.environment.idiom = nsh_core::platform::Idiom::Phone;
        pose.set(&mut config.environment);
        config.viewport = config.environment.window;
        let window = config.viewport;
        let mut app = nsh_testing::Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for(&format!("id:{ready}"))?;
        Ok(Self { app, window })
    }

    fn pose(&mut self, pose: Pose) -> Result<(), String> {
        let window = &mut self.window;
        self.app.set_environment(&format!("{pose:?}"), |env| {
            pose.set(env);
            *window = env.window;
        })?;
        self.app.set_viewport(self.window)
    }

    fn typing(&mut self, height: f32) -> Result<(), String> {
        self.app.set_environment("the keyboard", |env| env.keyboard_height = Points(height))
    }

    fn at(&self, id: &str) -> Result<Placed, String> {
        let laid = self.app.screen().layout(&format!("id:{id}"))?.ok_or_else(|| format!("no `{id}` on screen"))?.bounds;
        let (left, top) = (laid.origin.x.0, laid.origin.y.0);
        Ok(Placed { left, top, right: left + laid.size.width.0, bottom: top + laid.size.height.0 })
    }

    #[track_caller]
    fn columns(&self, wanted: &[(&str, f32, f32)]) -> Result<(), String> {
        for (id, left, right) in wanted {
            let at = self.at(id)?;
            assert!(
                (at.left - left).abs() < 0.6 && (at.right - right).abs() < 0.6,
                "`{id}` should run from {left} to {right}: {at:?}"
            );
        }
        Ok(())
    }
}

/// A frame as the sessions have it on a touch screen: pages, the Stage and the Line, each filling
/// what it is given. `SIDE` and `STAGE` are pressed to show or hide those columns.
fn duo_frame<P: IntoElement + 'static>(page: impl Fn() -> P + 'static) -> impl IntoElement {
    let side = signal(true);
    let stage = signal(false);
    let switches = view()
        .absolute()
        .top_0()
        .left_0()
        .flex_row()
        .child(nsh_base::button().test_id("toggle-side").size(px(20.0)).on_press(move || side.update(|on| *on = !*on)))
        .child(
            nsh_base::button().test_id("toggle-stage").size(px(20.0)).on_press(move || stage.update(|on| *on = !*on)),
        );
    let framed = for_form(move || {
        leave_room_underneath();
        let mark = |id: &'static str| view().flex_1().min_h(px(0.0)).test_id(id);
        let line = view().h(px(80.0)).w_full().test_id("line").on_layout(|_: &Bounds<Points>| {});
        let docked = view().test_id("stage").style_with(move |s| {
            let width = match room::fold_posture() {
                room::FoldPosture::Book { right_width, .. } => right_width,
                _ => 460.0,
            };
            s.flex_none().w(px(if stage.get() { width } else { 0.0 }))
        });
        let page = mark("page").child(page());
        if room::panes() {
            let swipes =
                PaneSwipes { stage_open: Some(std::rc::Rc::new(move || stage.get())), ..PaneSwipes::default() };
            frame_with_swipes(
                Top::<View>::System,
                mark("side"),
                page,
                move || side.get(),
                docked,
                || false,
                None::<View>,
                line,
                None::<View>,
                swipes,
            )
        } else {
            frame(
                Top::<View>::System,
                page,
                None::<View>,
                || true,
                None::<View>,
                || false,
                None::<View>,
                line,
                None::<View>,
            )
        }
    });
    view().flex_1().relative().child(framed).child(switches)
}

#[component]
fn DuoFeedBench() -> impl IntoElement {
    duo_frame(|| feed("Conversation", view().h(px(2000.0)).w_full().test_id("feed-content")))
}

#[component]
fn DuoHomeBench() -> impl IntoElement {
    duo_frame(|| {
        home_around_line("What should we work on?", view().h(px(400.0)).w_full().test_id("recent")).test_id("home")
    })
}

#[component]
fn DuoNoticeBench() -> impl IntoElement {
    duo_frame(|| {
        page_notice(
            "The host cannot be reached",
            "It may be asleep.",
            view().h(px(44.0)).w(px(160.0)).test_id("notice-action"),
        )
    })
}

/// The `y` a text ends at.
fn text_bottom(duo: &Duo, text: &str) -> Result<f32, String> {
    let laid = duo.app.screen().layout(&format!("text:{text}"))?.ok_or_else(|| format!("no `{text}`"))?.bounds;
    Ok(laid.origin.y.0 + laid.size.height.0)
}

#[test]
fn shelf_shares_the_height_around_a_fold_across() {
    use crate::ui::layout::hinge::{Shelf, shelf_in};
    use crate::ui::room::FoldPosture;

    let fold = FoldPosture::Tabletop { hinge_top: 465.0, hinge_bottom: 486.0, top_height: 441.0, bottom_height: 444.0 };
    assert_eq!(shelf_in(FoldPosture::Flat, 930.0, 80.0), Shelf::Open);
    assert_eq!(shelf_in(fold, 930.0, 80.0), Shelf::Deck { under: 465.0, hinge: 21.0 });
    assert_eq!(shelf_in(fold, 600.0, 80.0), Shelf::Deck { under: 135.0, hinge: 21.0 }, "still room for the foot");
    assert_eq!(shelf_in(fold, 560.0, 80.0), Shelf::Above { under: 95.0 }, "none beside the keyboard");
    assert_eq!(shelf_in(fold, 520.0, 44.0), Shelf::Above { under: 55.0 }, "nor for a finger");
    assert_eq!(shelf_in(fold, 465.0, 80.0), Shelf::Open, "the keyboard covers the fold");
}

#[test]
fn a_book_keeps_every_column_off_its_fold() -> Result<(), String> {
    let mut duo = Duo::start(nsh_engine::Root::of::<DuoFeedBench>(), "line", Pose::InnerLandscape)?;
    duo.columns(&[("side", 0.0, 320.0), ("page", 320.0, 951.0)])?;

    duo.pose(Pose::Book)?;
    duo.columns(&[
        ("side", 0.0, 465.0),
        ("fold-after-side", 465.0, 486.0),
        ("page", 486.0, 951.0),
        ("line", 502.0, 935.0),
    ])?;

    // Without the sidebar the conversation stays where it is, clear of the fold.
    duo.app.press("id:toggle-side")?;
    duo.columns(&[("page", 486.0, 951.0), ("line", 502.0, 935.0)])?;

    // A Stage takes the right page, and the conversation the left one.
    duo.app.press("id:toggle-stage")?;
    duo.columns(&[
        ("page", 0.0, 465.0),
        ("line", 16.0, 449.0),
        ("fold-before-stage", 465.0, 486.0),
        ("stage", 486.0, 951.0),
    ])?;

    // Flat again, the Stage is as wide as it was and the rest is the conversation's.
    duo.pose(Pose::InnerLandscape)?;
    duo.columns(&[("page", 0.0, 491.0), ("stage", 491.0, 951.0)])
}

#[test]
fn a_tabletop_shows_pages_above_its_fold_and_the_line_below() -> Result<(), String> {
    for (pose, top, bottom) in [(Pose::TabletopPortrait, 465.0, 486.0), (Pose::TabletopLandscape, 324.0, 345.0)] {
        let mut duo = Duo::start(nsh_engine::Root::of::<DuoFeedBench>(), "line", pose)?;
        let (page, line) = (duo.at("page")?, duo.at("line")?);
        assert!((page.bottom - top).abs() < 0.6, "{pose:?}: the page ends at the fold: {page:?}");
        assert!(line.top >= bottom, "{pose:?}: the Line is below the fold: {line:?}");
        if pose == Pose::TabletopLandscape {
            assert!((duo.at("side")?.bottom - top).abs() < 0.6, "so does the sidebar");
        }

        // The keyboard fills the lower half: the Line goes above the fold, over the page.
        duo.typing(300.0)?;
        let (page, line) = (duo.at("page")?, duo.at("line")?);
        if pose == Pose::TabletopLandscape {
            assert!(page.bottom <= top + 0.6 && line.bottom <= top + 0.6, "above the fold: {page:?} {line:?}");
        } else {
            assert!(line.top >= bottom && line.bottom <= 951.0 - 300.0, "between the fold and the keys: {line:?}");
        }

        // One that covers the fold leaves nothing to keep clear of.
        duo.typing(500.0)?;
        let line = duo.at("line")?;
        assert!(line.bottom <= duo.window.height.0 - 500.0 + 0.6, "over the keyboard: {line:?}");
    }
    Ok(())
}

#[test]
fn a_home_page_puts_its_title_above_a_fold_and_the_line_below() -> Result<(), String> {
    let mut duo = Duo::start(nsh_engine::Root::of::<DuoHomeBench>(), "line", Pose::TabletopLandscape)?;
    let title = text_bottom(&duo, "What should we work on?")?;
    let line = duo.at("line")?;
    assert!(title <= 324.0, "the title is above the fold: {title}");
    assert!(line.top >= 345.0 && line.top <= 345.0 + 24.0, "the Line is right below the fold: {line:?}");
    assert!(line.bottom <= 669.0 - 21.0, "and on screen: {line:?}");
    assert!(duo.at("recent")?.top >= line.bottom, "what is under it stays under it");

    // The Line follows as the display opens and closes.
    duo.pose(Pose::InnerLandscape)?;
    let (line, recent) = (duo.at("line")?, duo.at("recent")?);
    assert!(recent.top >= line.bottom - 0.6, "flat: {line:?} {recent:?}");
    duo.pose(Pose::TabletopLandscape)?;
    assert!(duo.at("line")?.top >= 345.0);
    Ok(())
}

#[test]
fn a_page_notice_says_above_a_fold_and_acts_below() -> Result<(), String> {
    let mut duo = Duo::start(nsh_engine::Root::of::<DuoNoticeBench>(), "line", Pose::TabletopPortrait)?;
    let words = text_bottom(&duo, "It may be asleep.")?;
    let action = duo.at("notice-action")?;
    assert!(words <= 465.0, "the words are above the fold: {words}");
    assert!(action.top >= 486.0, "the action is below it: {action:?}");
    assert!(action.bottom <= duo.at("line")?.top, "and clear of the Line: {action:?}");

    duo.pose(Pose::InnerPortrait)?;
    let words = text_bottom(&duo, "It may be asleep.")?;
    let action = duo.at("notice-action")?;
    assert!(action.top - words < 40.0, "flat, they are together: {words} {action:?}");
    Ok(())
}

#[test]
fn folding_and_unfolding_keeps_the_frame_whole() -> Result<(), String> {
    let mut duo = Duo::start(nsh_engine::Root::of::<DuoFeedBench>(), "line", Pose::OuterPortrait)?;
    for pose in [
        Pose::InnerLandscape,
        Pose::Book,
        Pose::OuterPortrait,
        Pose::OuterLandscape,
        Pose::InnerPortrait,
        Pose::TabletopPortrait,
        Pose::InnerPortrait,
        Pose::TabletopLandscape,
        Pose::OuterPortrait,
    ] {
        duo.pose(pose)?;
        let window = duo.window;
        let (page, line) = (duo.at("page")?, duo.at("line")?);
        for (what, at) in [("page", page), ("line", line)] {
            assert!(
                at.left >= -0.1
                    && at.top >= -0.1
                    && at.right <= window.width.0 + 0.1
                    && at.bottom <= window.height.0 + 0.1
                    && at.right - at.left >= 300.0,
                "{pose:?}: the {what} is within the window: {at:?}"
            );
        }
        assert_eq!(duo.app.screen().count("id:line")?, 1, "{pose:?}");
        match duo.at("side") {
            Ok(side) => assert!(side.right <= page.left + 0.1, "{pose:?}: {side:?} {page:?}"),
            Err(_) => assert!(matches!(
                pose,
                Pose::OuterPortrait | Pose::OuterLandscape | Pose::InnerPortrait | Pose::TabletopPortrait
            )),
        }
    }
    Ok(())
}

#[test]
fn a_new_form_starts_with_the_room_the_last_one_kept_below() -> Result<(), String> {
    use std::sync::Mutex;

    static SEEN: Mutex<Vec<f32>> = Mutex::new(Vec::new());
    SEEN.lock().unwrap().clear();

    #[component]
    fn RoomBench() -> impl IntoElement {
        duo_frame(|| {
            let below = room_below();
            SEEN.lock().unwrap().push(untracked(below));
            label(move || format!("room:{:.0}", below()), Type::Body)
        })
    }

    let mut duo = Duo::start(nsh_engine::Root::of::<RoomBench>(), "line", Pose::OuterPortrait)?;
    duo.app.wait_for("text:room:90")?;
    duo.pose(Pose::InnerLandscape)?;
    duo.app.wait_for("text:room:104")?;
    assert_eq!(*SEEN.lock().unwrap(), [0.0, 90.0], "it never falls back to nothing");
    Ok(())
}

#[test]
fn filling_keeps_its_corner_off_a_camera_and_its_deck_below_a_fold() -> Result<(), String> {
    use nsh_core::platform::{ReservedRegion, ReservedRegionKind, ReservedRegions};

    #[component]
    fn FillingDeckBench() -> impl IntoElement {
        filling_with_deck(
            "The computer\u{2019}s screen",
            view().w(px(88.0)).h(px(44.0)),
            view().flex_1().test_id("filling-body"),
            view().flex_1().test_id("filling-controls"),
            || {},
        )
    }

    let mut duo = Duo::start(nsh_engine::Root::of::<FillingDeckBench>(), "filling-body", Pose::InnerLandscape)?;
    let camera = Bounds::new(Point::new(Points(880.0), Points(30.0)), Size::new(Points(40.0), Points(40.0)));
    duo.app.set_environment("a camera in the corner", |env| {
        env.reserved_regions = ReservedRegions::new([ReservedRegion::new(ReservedRegionKind::Occlusion, camera)]);
    })?;
    let corner = duo.at("filling-corner")?;
    assert!(corner.top >= 70.0 || corner.right <= 880.0, "the corner is clear of the camera: {corner:?}");
    assert!(corner.right <= 951.0 && corner.right - corner.left >= 88.0, "and on screen: {corner:?}");

    duo.pose(Pose::TabletopLandscape)?;
    let (body, controls) = (duo.at("filling-body")?, duo.at("filling-controls")?);
    assert!((body.bottom - 324.0).abs() < 0.6, "the picture ends at the fold: {body:?}");
    assert!((controls.top - 345.0).abs() < 0.6 && controls.bottom <= 648.1, "the deck is below it: {controls:?}");
    Ok(())
}

#[test]
fn a_picture_rests_on_one_side_of_a_fold() {
    let safe = nsh_core::EdgeInsets { top: Points(24.0), right: Points(0.0), bottom: Points(21.0), left: Points(0.0) };
    let book = room::FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 465.0, right_width: 465.0 };
    let (size, insets) = mobile_stage((951.0, 669.0), safe, book);
    assert_eq!((size, insets.left.0), ((465.0, 564.0), 486.0));
    let tabletop =
        room::FoldPosture::Tabletop { hinge_top: 465.0, hinge_bottom: 486.0, top_height: 441.0, bottom_height: 444.0 };
    let (size, insets) = mobile_stage((669.0, 951.0), safe, tabletop);
    assert_eq!((size, insets.top.0, insets.bottom.0), ((669.0, 381.0), 84.0, 486.0));
}

#[test]
fn a_bar_leaves_its_title_room_on_the_outer_display() {
    // Back, and three buttons at its end.
    assert_eq!(pages::bar_title_max_width(466.0, 0, 3), 192.0);
    assert_eq!(pages::bar_title_max_width(678.0, 0, 3), 404.0);
    // Half of the inner one, as a book's page.
    assert_eq!(pages::bar_title_max_width(465.0, 0, 3), 191.0);
    // Outer cover display with an 84pt vertical status bar (`across = 382pt`):
    // inside `frame` (`px_safe_area`), `measured` is already 382pt and must not subtract 84pt again;
    // inside a full-screen modal (`measured = 466pt`), it still clamps to 382pt.
    assert_eq!(pages::bar_width_for_budget(382.0, false, 382.0), 382.0);
    assert_eq!(pages::bar_width_for_budget(466.0, false, 382.0), 382.0);
    assert_eq!(pages::bar_width_for_budget(340.0, false, 382.0), 340.0);
    assert_eq!(pages::bar_width_for_budget(465.0, true, 951.0), 465.0);
    assert_eq!(pages::bar_width_for_budget(0.0, false, 382.0), 382.0);
}

#[test]
fn book_split_aligns_both_full_screen_and_centered_sheets_to_the_crease() {
    let book = room::FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 465.0, right_width: 465.0 };
    // Full-screen Book container (`951pt`, `page_x = 0`): seam matches window `left_width`.
    assert_eq!(book_split_in(0.0, 951.0, 951.0, book), Some((465.0, 21.0)));
    // Already-open centered PageSheet (`712pt` inside `951pt`, modal-local `page_x = 0` or window
    // `page_x = 119.5`): seam aligns to `465 - 119.5 = 345.5pt` so it still hits the crease.
    assert_eq!(book_split_in(0.0, 712.0, 951.0, book), Some((345.5, 21.0)));
    assert_eq!(book_split_in(119.5, 712.0, 951.0, book), Some((345.5, 21.0)));
    // Too narrow to fit two columns around the crease -> None (fall back to default width).
    assert_eq!(book_split_in(0.0, 400.0, 951.0, book), None);
    // Flat posture never reports a Book split.
    assert_eq!(book_split_in(0.0, 951.0, 951.0, room::FoldPosture::Flat), None);
}

#[test]
fn a_sheet_opens_whole_on_a_short_screen() {
    use nsh_core::SheetDetent;

    let rests = [SheetDetent::Medium, SheetDetent::Large];
    assert_eq!(sheets::rests_on(true, &rests), [SheetDetent::Large]);
    assert_eq!(sheets::rests_on(false, &rests), rests);
    assert_eq!(sheets::rests_on(true, &[]), [], "the system's own height");
}

#[test]
fn a_toast_keeps_to_one_page_of_a_book_and_over_the_line() -> Result<(), String> {
    #[component]
    fn CoverBench() -> impl IntoElement {
        leave_room_underneath();
        let foot = view().h(px(80.0)).w_full().test_id("line");
        frame(
            Top::<View>::System,
            view().flex_1(),
            view().flex_1(),
            || false,
            None::<View>,
            || false,
            None::<View>,
            foot,
            toast_over(|| Some("Could not reach the computer".into())),
        )
    }

    let mut duo = Duo::start(nsh_engine::Root::of::<CoverBench>(), "line", Pose::Book)?;
    let toast = "role:status";
    let placed = |duo: &Duo| -> Result<(f32, f32), String> {
        let laid = duo.app.screen().layout(toast)?.ok_or("no toast")?.bounds;
        Ok((laid.origin.x.0, laid.origin.y.0 + laid.size.height.0))
    };
    let (left, bottom) = placed(&duo)?;
    assert!(left >= 486.0, "on the right page: {left}");
    assert!(bottom <= duo.at("line")?.top, "over the Line: {bottom}");

    duo.pose(Pose::OuterPortrait)?;
    let (_, bottom) = placed(&duo)?;
    assert!(bottom <= duo.at("line")?.top, "on the outer display too: {bottom}");
    Ok(())
}

#[test]
fn an_unfolded_phone_may_hide_its_quota_strip_and_is_still_a_phone() -> Result<(), String> {
    #[component]
    fn DeviceBench() -> impl IntoElement {
        label(
            || format!("hides:{} is:{}", crate::prefs::quota_strip_hideable(), crate::host::this_device()),
            Type::Body,
        )
        .test_id("device")
    }

    let mut duo = Duo::start(nsh_engine::Root::of::<DeviceBench>(), "device", Pose::OuterPortrait)?;
    for (pose, hides) in [
        (Pose::OuterPortrait, false),
        (Pose::OuterLandscape, false),
        (Pose::InnerPortrait, true),
        (Pose::InnerLandscape, true),
        (Pose::Book, true),
    ] {
        duo.pose(pose)?;
        duo.app.wait_for(&format!("text:hides:{hides} is:phone"))?;
    }
    Ok(())
}
