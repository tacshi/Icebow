//! How the frame lies around the fold of a partly folded display: its columns either side of a
//! book's, and its pages above a tabletop's with what stays at the bottom below it.

use super::*;
use crate::ui::room::FoldPosture;

/// How wide the sidebar is beside a pane, but as the left page of a book.
pub(crate) const INBOX: f32 = 320.0;

/// Where the frame's columns lie, side by side within the safe area. Flat, nothing but the
/// sidebar has a width of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Columns {
    /// How wide the sidebar is while it shows.
    pub side: f32,
    /// The fold between the sidebar and the pane.
    pub after_side: f32,
    /// How far into the pane what it holds starts: the pane alone keeps to the right page.
    pub lead: f32,
    /// How wide the pane is, `None` for what the others leave.
    pub pane: Option<f32>,
    /// The fold between the pane and the Stage.
    pub before_stage: f32,
}

impl Columns {
    const FLAT: Self = Self { side: INBOX, after_side: 0.0, lead: 0.0, pane: None, before_stage: 0.0 };

    /// How much of the frame's width comes before what the pane holds, with the sidebar beside it
    /// (`side`) or not.
    pub fn before_pane(self, side: bool) -> f32 {
        if side { self.side + self.after_side + self.lead } else { self.lead }
    }
}

/// The columns in `posture`, with the sidebar (`side`) or the Stage (`stage`) beside the pane.
/// The conversation stays on the right page whether the sidebar shows or not, and gives it to a
/// Stage that opens.
pub(super) fn columns_in(posture: FoldPosture, side: bool, stage: bool) -> Columns {
    let FoldPosture::Book { left_width, .. } = posture else { return Columns::FLAT };
    let hinge = posture.hinge_width();
    match (side, stage) {
        (true, _) => Columns { side: left_width, after_side: hinge, ..Columns::FLAT },
        (false, true) => Columns { side: left_width, pane: Some(left_width), before_stage: hinge, ..Columns::FLAT },
        (false, false) => Columns { side: left_width, lead: left_width + hinge, ..Columns::FLAT },
    }
}

/// How the frame's height is shared around the fold of a tabletop.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) enum Shelf {
    /// No fold crosses it.
    #[default]
    Open,
    /// The pages stand above the fold, and what stays at the bottom lies below it. `under` is how
    /// far the frame reaches below the fold's top, `hinge` of it the fold.
    Deck { under: f32, hinge: f32 },
    /// What stays at the bottom has no room below the fold (the keyboard is there), so it is above
    /// it too, over the pages.
    Above { under: f32 },
}

impl Shelf {
    /// How far above the frame's bottom the pages end, unless one lies across the fold itself.
    pub fn under(self) -> f32 {
        match self {
            Self::Open => 0.0,
            Self::Deck { under, .. } | Self::Above { under } => under,
        }
    }

    /// How far above the frame's bottom what stays there is.
    fn raised(self) -> f32 {
        if let Self::Above { under } = self { under } else { 0.0 }
    }
}

/// How a frame ending at `bottom` in the window lies around the fold of `posture`, where what stays
/// at its bottom needs `foot` of height.
pub(super) fn shelf_in(posture: FoldPosture, bottom: f32, foot: f32) -> Shelf {
    let FoldPosture::Tabletop { hinge_top, hinge_bottom, .. } = posture else { return Shelf::Open };
    let under = bottom - hinge_top;
    if under <= 0.0 {
        Shelf::Open
    } else if bottom - hinge_bottom >= foot {
        Shelf::Deck { under, hinge: posture.hinge_height() }
    } else {
        Shelf::Above { under }
    }
}

/// A page shown over what stays at the bottom, the newest on top.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Page {
    pub view: ElementRef,
    /// It scrolls under what stays at the bottom, which shapes its edge.
    pub scrolls: bool,
    /// It lies across the fold of a tabletop, keeping clear of it itself.
    pub spans: bool,
}

impl Underneath {
    pub(super) fn shelf(self) -> Shelf {
        let covered = match keyboard_height().0 {
            typing if typing > 0.0 => typing,
            _ => safe_area().bottom.0,
        };
        let bottom = window().height.0 - covered - self.accessory.get() - self.status.get();
        shelf_in(room::fold_posture(), bottom, self.room.get().max(room::touch_target()))
    }

    fn spanned(self) -> bool {
        self.pages.with(|pages| pages.last().is_some_and(|page| page.spans))
    }

    /// How far above the frame's bottom the page on show ends.
    pub(super) fn page_ends(self) -> f32 {
        match self.shelf() {
            Shelf::Deck { .. } if self.spanned() => 0.0,
            shelf => shelf.under(),
        }
    }

    /// How far above the frame's bottom what stays there is held: in the middle of a home page, or
    /// above the fold.
    pub(super) fn held_at(self) -> f32 {
        self.lift.get() + self.shelf().raised()
    }

    /// How high what stays at the bottom is, 0 while it has stepped aside.
    fn height(self) -> f32 {
        if self.aside.get() { 0.0 } else { self.room.get() }
    }
}

/// How the pages above are shelved now.
pub(super) fn shelf() -> impl Fn() -> Shelf + Copy {
    let under = use_context::<Underneath>();
    move || under.map_or(Shelf::Open, Underneath::shelf)
}

/// How high what stays at the bottom is, wherever it lies.
pub(super) fn foot_height() -> impl Fn() -> f32 + Copy {
    let under = use_context::<Underneath>();
    move || under.map_or(0.0, Underneath::height)
}

/// How high the row at the foot of the window is, below the pages of a computer.
pub(super) fn status_height() -> impl Fn() -> f32 + Copy {
    let under = use_context::<Underneath>();
    move || under.map_or(0.0, |under| under.status.get())
}

/// How far into the window what the pane holds starts.
pub(super) fn pane_from() -> impl Fn() -> f32 + Copy {
    let under = use_context::<Underneath>();
    move || under.and_then(|under| under.pane_from.get()).map_or(0.0, |from| from.get())
}

/// How much of the bottom of a page what stays there covers: nothing where the page ends above
/// the fold and that lies below it.
pub(super) fn covered_below() -> impl Fn() -> f32 + Copy {
    let under = use_context::<Underneath>();
    move || {
        under.map_or(0.0, |under| {
            if matches!(under.shelf(), Shelf::Deck { .. }) && !under.spanned() { 0.0 } else { under.height() }
        })
    }
}

/// How much of the bottom of the frame what stays there takes, for what lies over the pages.
pub fn room_below() -> impl Fn() -> f32 + Copy {
    let under = use_context::<Underneath>();
    move || {
        under.map_or(0.0, |under| match under.height() {
            height if height > 0.0 => height + under.shelf().raised(),
            _ => 0.0,
        })
    }
}

/// Shows `page` over what stays at the bottom for as long as the caller is mounted and its pane
/// is the one on show.
pub(super) fn show_page(page: Page) {
    let Some(under) = use_context::<Underneath>() else { return };
    let add = move || {
        let next = under.kept.try_with(|kept| {
            if !kept.contains(&page) {
                kept.push(page);
            }
            kept.clone()
        });
        if let Some(next) = next {
            under.pages.try_set(next);
        }
    };
    let remove = move || {
        let left = under.kept.try_with(|kept| {
            let before = kept.len();
            kept.retain(|one| *one != page);
            (kept.len() != before).then(|| kept.clone())
        });
        if let Some(Some(left)) = left {
            under.pages.try_set(left);
        }
    };
    if let Some(active) = crate::keybindings::PaneActive::current() {
        effect(move || {
            if active.get() {
                add();
            } else {
                remove();
            }
        });
    } else {
        add();
    }
    cleanup(remove);
}

/// The page of the caller lies across the fold of a tabletop, over the frame's whole height, and
/// keeps what it shows above the fold and what is pressed below it. Any other page ends above it.
pub fn spans_fold() {
    show_page(Page { view: element_ref(), scrolls: false, spans: true });
}

/// Like [`spans_fold`], active only while `when` holds (for example, while a view renders its own
/// horizontal hinge split, falling back to ending above the fold when a software keyboard removes
/// that split).
pub fn spans_fold_when(active: impl Fn() -> bool + 'static) {
    let Some(under) = use_context::<Underneath>() else { return };
    let page = Page { view: element_ref(), scrolls: false, spans: true };
    let add = move || {
        let next = under.kept.try_with(|kept| {
            if !kept.contains(&page) {
                kept.push(page);
            }
            kept.clone()
        });
        if let Some(next) = next {
            under.pages.try_set(next);
        }
    };
    let remove = move || {
        let left = under.kept.try_with(|kept| {
            let before = kept.len();
            kept.retain(|one| *one != page);
            (kept.len() != before).then(|| kept.clone())
        });
        if let Some(Some(left)) = left {
            under.pages.try_set(left);
        }
    };
    let pane_active = crate::keybindings::PaneActive::current();
    effect(move || {
        if active() && pane_active.is_none_or(|p| p.get()) {
            add();
        } else {
            remove();
        }
    });
    cleanup(remove);
}

/// The Stage is beside the pane while `open` holds, for a frame that gives it the right page of a
/// book. Without this the frame goes by [`PaneSwipes::stage_open`].
pub fn docks_beside(open: impl Fn() -> bool + 'static) {
    if let Some(under) = use_context::<Underneath>() {
        under.beside.set(Some(computed(open)));
    }
}

/// Local two-column Book-pose split `(left_width, hinge_width)` inside a container whose measured
/// origin is `page_x` and width is `container_width`, inside a window of `window_width`.
///
/// Works both when the container fills the window (FullScreen / main frame) and when it sits inside
/// a centered UIKit `PageSheet` that was already presented before the device folded into Book pose
/// (where UIKit does not allow mutating `modalPresentationStyle` in place).
pub fn book_split_in(page_x: f32, container_width: f32, window_width: f32, posture: FoldPosture) -> Option<(f32, f32)> {
    let FoldPosture::Book { hinge_left, hinge_right, .. } = posture else {
        return None;
    };
    let hinge = (hinge_right - hinge_left).max(0.0);
    if container_width <= 0.0 {
        return Some((hinge_left, hinge));
    }
    let centered_x = ((window_width - container_width) * 0.5).max(0.0);
    let origin_x = if container_width < window_width - 1.0 && page_x < 1.0 { centered_x } else { page_x };
    let local_left = hinge_left - origin_x;
    let local_right = hinge_right - origin_x;
    let right_room = container_width - local_right;
    if local_left >= 220.0 && right_room >= 260.0 { Some((local_left, hinge)) } else { None }
}

/// The fold between two columns: empty, and `width` wide.
pub fn fold_gutter(id: &'static str, width: impl Fn() -> f32 + 'static) -> View {
    gutter(id, width)
}

/// The fold between two columns: empty, and `width` wide.
pub(super) fn gutter(id: &'static str, width: impl Fn() -> f32 + 'static) -> View {
    view()
        .test_id(id)
        .flex_shrink_0()
        .style_with(move |s| s.w(px(width())))
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
}

/// Glides `body`'s columns and pages to where a fold coming, going or turning puts them.
pub(super) fn follows_fold(body: ElementRef) {
    let was = std::cell::Cell::new(None);
    effect(move || {
        let now = std::mem::discriminant(&room::fold_posture());
        if was.replace(Some(now)).is_some_and(|was| was != now) {
            untracked(|| motion::sidebar_moves(body));
        }
    });
}

/// Registers the frame's bottom composer container (`lifted`) on `room` and glides it whenever
/// `room.lift` transitions between bottom-anchored and home-centered.
pub(super) fn bind_below(room: Underneath, lifted: ElementRef) {
    room.below.replace(Some(lifted));
    cleanup(move || {
        let _ = room.below.try_with(|cell| {
            if *cell == Some(lifted) {
                *cell = None;
            }
        });
    });
    let was = std::cell::Cell::new(false);
    effect(move || {
        let up = room.lift.get() > 0.0;
        if was.replace(up) != up {
            motion::line_moves(lifted);
        }
    });
}

/// Returns a callback that glides the bottom composer container (`below`: blur, overlays, and
/// foot) in the next layout commit via [`motion::line_moves`].
pub fn line_glider() -> impl Fn() + Copy + 'static {
    let room = use_context::<Underneath>();
    move || {
        if let Some(el) = room.and_then(|room| room.below.try_with(|el| *el).flatten()) {
            motion::line_moves(el);
        }
    }
}
