//! Glance's frame: the pane, and over it a grid of tiles that it shrinks into as Glance opens and
//! grows back out of as it closes, the nearest tiles rising first. What the tiles are, and which,
//! is the screen's.

use std::{cell::Cell, hash::Hash, rc::Rc};

use nsh_core::{
    element::{IntoChild, watch_measure},
    keymap::When,
    prelude::*,
};

mod doing;
mod sidecar;
mod tile;

pub use sidecar::GlancedSidecar;
pub use tile::{Glanced, glanced};

use crate::{
    keybindings::{NavHandlers, NavPriority, current_keybindings},
    ui::{
        layout::{notice, spans_fold},
        motion::{self, Frame},
        room::{FoldPosture, fold_posture},
    },
};

/// How tall a tile is with text of the usual size, the same for all so that they line up in rows.
const GLANCED: f32 = 212.0;

/// How tall a tile is: as much taller as the text the person reads is larger, so that it holds as
/// much.
fn glanced_tall() -> f32 {
    (GLANCED * font_scale().max(1.0)).ceil()
}

const PAD: f32 = 20.0;
const GAP: f32 = 14.0;
const NARROWEST: f32 = 248.0;

/// Split geometry across the vertical hinge of a [`FoldPosture::Book`] display so no Glance tile
/// straddles `[hinge_left, hinge_right]`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BookSplit {
    half_cols: usize,
    left_width: f32,
    right_width: f32,
    /// Horizontal distance from the trailing edge of the left-half columns to the leading edge of
    /// the right-half columns (the hinge itself plus `PAD` breathing room on each side).
    hinge_gap: f32,
}

impl BookSplit {
    fn template_columns(self) -> String {
        let extra = (self.hinge_gap - GAP).max(0.0);
        let mut tracks = Vec::with_capacity(self.half_cols * 2);
        for col in 0..self.half_cols {
            let w = if col + 1 == self.half_cols { self.left_width + extra } else { self.left_width };
            tracks.push(format!("{w:.1}px"));
        }
        for _ in 0..self.half_cols {
            tracks.push(format!("{:.1}px", self.right_width));
        }
        tracks.join(" ")
    }

    fn extra_trailing_margin(self, place: usize) -> f32 {
        let across = self.half_cols * 2;
        if across > 0 && place % across + 1 == self.half_cols { (self.hinge_gap - GAP).max(0.0) } else { 0.0 }
    }
}

/// How tiles lie in a room so wide: how many to a row, and how wide each is, as the layout's grid
/// of [`COLUMNS`] lays them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Grid {
    across: usize,
    width: f32,
    book: Option<BookSplit>,
}

impl Grid {
    fn of(room: f32) -> Self {
        let room = (room - 2.0 * PAD).max(0.0);
        let across = (((room + GAP) / (NARROWEST + GAP)).floor() as usize).max(1);
        let width = ((room - GAP * (across - 1) as f32) / across as f32).max(0.0);
        Self { across, width, book: None }
    }

    /// Computes tile columns for a container at `pane_left` of `pane_width`, splitting evenly around
    /// a [`FoldPosture::Book`] hinge whenever the hinge crosses the container.
    fn of_in(pane_left: f32, pane_width: f32, posture: FoldPosture) -> Self {
        if let FoldPosture::Book { hinge_left, hinge_right, .. } = posture
            && pane_left < hinge_left
            && pane_left + pane_width > hinge_right
        {
            let left_room = (hinge_left - pane_left - 2.0 * PAD).max(0.0);
            let right_room = (pane_left + pane_width - hinge_right - 2.0 * PAD).max(0.0);
            let min_half = left_room.min(right_room);
            if min_half >= NARROWEST {
                let half_cols = (((min_half + GAP) / (NARROWEST + GAP)).floor() as usize).max(1);
                let left_width = ((left_room - GAP * (half_cols - 1) as f32) / half_cols as f32).max(0.0);
                let right_width = ((right_room - GAP * (half_cols - 1) as f32) / half_cols as f32).max(0.0);
                let hinge_gap = (hinge_right - hinge_left) + 2.0 * PAD;
                return Self {
                    across: half_cols * 2,
                    width: left_width.min(right_width),
                    book: Some(BookSplit { half_cols, left_width, right_width, hinge_gap }),
                };
            }
        }
        Self::of(pane_width)
    }

    /// Where tile `at` lies among tiles so `tall`, `scrolled` up.
    fn frame(self, at: usize, tall: f32, scrolled: f32) -> Frame {
        let (row, column) = (at / self.across, at % self.across);
        let (x, width) = match self.book {
            Some(book) if column < book.half_cols => (PAD + column as f32 * (book.left_width + GAP), book.left_width),
            Some(book) => {
                let right_col = column - book.half_cols;
                let right_origin =
                    PAD + book.half_cols as f32 * book.left_width + (book.half_cols - 1) as f32 * GAP + book.hinge_gap;
                (right_origin + right_col as f32 * (book.right_width + GAP), book.right_width)
            }
            None => (PAD + column as f32 * (self.width + GAP), self.width),
        };
        let y = PAD + row as f32 * (tall + GAP) - scrolled;
        Frame { x, y, width, height: tall }
    }

    /// How many places apart tiles `at` and `from` are, along rows and down columns.
    fn apart(self, at: usize, from: usize) -> usize {
        let place = |at: usize| (at / self.across, at % self.across);
        let ((row, column), (from_row, from_column)) = (place(at), place(from));
        row.abs_diff(from_row) + column.abs_diff(from_column)
    }

    /// The tile an arrow key takes the focus to from tile `at`, of `count`: along its row, or up
    /// and down its column, staying put at an edge.
    fn moved(self, at: usize, way: Way, count: usize) -> usize {
        let last = count.saturating_sub(1);
        match way {
            Way::Left if !at.is_multiple_of(self.across) => at - 1,
            Way::Right if at % self.across + 1 < self.across && at < last => at + 1,
            Way::Up if at >= self.across => at - self.across,
            Way::Down if at + self.across <= last => at + self.across,
            _ => at,
        }
    }
}

/// The way an arrow key moves the focus among the tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Left,
    Right,
    Up,
    Down,
}

/// What holds the keyboard's focus: a tile, wherever it moves to as others go, or a control within
/// it, whose own keys and ring it has then.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Held {
    tile: ElementRef,
    within: bool,
}

type ReachEntry = (ReadSignal<usize>, ElementRef, Option<Rc<dyn Fn()>>);

/// The tiles the arrow keys move the keyboard's focus among, by their places, and the one that
/// holds it.
#[derive(Clone, Copy)]
struct Reaches {
    all: Stored<Vec<ReachEntry>>,
    held: Signal<Option<Held>>,
}

impl Reaches {
    /// The place of the tile that holds the focus, itself or by a control within it.
    fn held_at(self) -> Option<usize> {
        let held = self.held.get_untracked()?;
        self.all.with(|all| all.iter().find(|(_, reach, _)| *reach == held.tile).map(|(at, _, _)| at.get_untracked()))
    }

    /// Gives the focus to the tile `at` a place.
    fn focus(self, at: usize) -> Option<ElementRef> {
        let reach = self
            .all
            .with(|all| all.iter().find(|(place, _, _)| place.get_untracked() == at).map(|(_, reach, _)| *reach));
        if let Some(tile) = reach {
            self.held.set(Some(Held { tile, within: false }));
            tile.focus();
        }
        reach
    }

    /// Takes the focus `way` from the tile holding it, else to tile `from`, of `count` in `grid`.
    fn step(self, way: Way, grid: Grid, count: usize, from: usize) -> bool {
        if count == 0 {
            return false;
        }
        let to = self.held_at().map_or(from.min(count - 1), |at| grid.moved(at, way, count));
        if let Some(reach) = self.focus(to) {
            reach.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest));
        }
        true
    }

    fn activate(self, count: usize, from: usize) -> bool {
        if count == 0 {
            return false;
        }
        if self.held.get_untracked().is_some_and(|held| held.within) {
            return false;
        }
        let target = self.held_at().unwrap_or(from).min(count - 1);
        let cb = self
            .all
            .with(|all| all.iter().find(|(at, _, _)| at.get_untracked() == target).and_then(|(_, _, cb)| cb.clone()));
        if let Some(cb) = cb {
            cb();
            true
        } else {
            false
        }
    }
}

/// A tile's place in Glance: whether it is the tile of what the pane showed as Glance opened, and
/// how the arrow keys reach it.
#[derive(Clone, Copy)]
pub struct Spot {
    came_from: Memo<bool>,
    reach: ElementRef,
    held: Signal<Option<Held>>,
    all: Stored<Vec<ReachEntry>>,
}

impl Spot {
    pub(super) fn came_from(self) -> bool {
        self.came_from.get()
    }

    pub(super) fn is_focused(self) -> bool {
        self.held.get() == Some(Held { tile: self.reach, within: false })
    }

    pub(super) fn reach(self) -> ElementRef {
        self.reach
    }

    pub(super) fn register_activate(self, on_activate: Rc<dyn Fn()>) {
        self.all.with(|all| {
            if let Some((_, _, slot)) = all.iter_mut().find(|(_, one, _)| *one == self.reach) {
                *slot = Some(on_activate);
            }
        });
    }

    pub(super) fn took_focus(self) {
        self.take(false);
    }

    pub(super) fn lost_focus(self) {
        self.lose(false);
    }

    /// A control within the tile took the focus: the arrow keys go on from the tile.
    pub(super) fn took_focus_within(self) {
        self.take(true);
    }

    pub(super) fn lost_focus_within(self) {
        self.lose(true);
    }

    fn take(self, within: bool) {
        self.held.set(Some(Held { tile: self.reach, within }));
    }

    fn lose(self, within: bool) {
        if self.held.get_untracked() == Some(Held { tile: self.reach, within }) {
            self.held.set(None);
        }
    }
}

/// Whether `event` presses the tile, or the control within one, that has the focus.
fn pressed_by(event: &KeyEvent) -> bool {
    let held = event.modifiers.ctrl || event.modifiers.alt || event.modifiers.cmd;
    !event.repeat && !event.is_composing && !held && matches!(event.key.as_str(), "Enter" | " " | "Space")
}

/// The columns of the tiles' grid: as many as fit at least [`NARROWEST`] wide, sharing the room
/// left. Laid out with the pane, they move with it in the same step when the list of sessions comes
/// or goes, so its glide carries them.
const COLUMNS: &str = "repeat(auto-fill, minmax(248px, 1fr))";

/// Whether a tile at `frame` shows whole in a pane `tall`.
fn in_sight(frame: Frame, tall: f32) -> bool {
    frame.y >= 0.0 && frame.y + frame.height <= tall
}

/// The pane, and Glance over it while `on` holds: `tiles` in their places, each drawn by `tile` at
/// its spot, or `none` said when there are none; the arrow keys move among them. `open` is the
/// tile of what the pane shows: it shrinks into that tile as Glance opens, and grows back out of
/// the tile of what it shows as Glance closes.
pub fn glance<K, E>(
    on: impl Fn() -> bool + 'static,
    pane: impl IntoElement,
    tiles: impl Fn() -> Vec<K> + Copy + 'static,
    open: impl Fn() -> Option<K> + Copy + 'static,
    tile: impl Fn(K, Spot) -> E + Copy + 'static,
    none: (SharedString, SharedString),
) -> View
where
    K: Clone + PartialEq + Eq + Hash + 'static,
    E: IntoElement,
{
    let up = computed(on);
    let room = signal((0.0_f32, 0.0_f32));
    let pane_x = signal(0.0_f32);
    let container_ref = element_ref();
    watch_measure(
        move || container_ref.node(),
        move |m: &Measurement, _root: Size<Points>| {
            let x = m.page.x.0;
            if (pane_x.get_untracked() - x).abs() > 0.5 {
                pane_x.set(x);
            }
        },
    );
    let current_grid = move || Grid::of_in(pane_x.get(), room.get().0, fold_posture());
    let (zoom, sinking) = (motion(), motion());
    let (shown, under, scrolled) = (signal(false), signal(false), signal(0.0_f32));
    let came_from = signal(None::<K>);
    // The tiles Glance opened on: one that comes after rises at once.
    let opened_on = stored(Vec::new());
    let reaches = Reaches { all: stored(Vec::new()), held: signal(None) };
    let pane_frame = move || {
        let (width, height) = room.get_untracked();
        Frame { x: 0.0, y: 0.0, width, height }
    };
    let arrive = move || {
        let all = tiles();
        let from = open().filter(|key| all.contains(key));
        let at = from.as_ref().and_then(|key| all.iter().position(|one| one == key));
        zoom.reset();
        sinking.reset();
        scrolled.set(0.0);
        opened_on.replace(all.clone());
        came_from.set(from);
        reaches.held.set(None);
        shown.set(true);
        // Only a tile on screen takes the focus, which it is from the next frame.
        drop(spawn(async move {
            next_frame().await;
            if up.get_untracked() && reaches.held.get_untracked().is_none() {
                reaches.focus(at.unwrap_or(0));
            }
        }));
        if reduce_motion() {
            under.set(true);
            return;
        }
        let landing = at.map(|at| untracked(current_grid).frame(at, untracked(glanced_tall), 0.0));
        let went = match landing.filter(|frame| in_sight(*frame, pane_frame().height)) {
            Some(frame) => zoom.play(motion::shrinks_into(motion::onto(pane_frame(), frame))),
            None => zoom.play(motion::sinks_away()),
        };
        drop(spawn(async move {
            if went.await && up.get_untracked() {
                under.set(true);
            }
        }));
    };
    let leave = move || {
        if reduce_motion() {
            zoom.reset();
            sinking.reset();
            under.set(false);
            shown.set(false);
            came_from.set(None);
            return;
        }
        let all = tiles();
        let at = open().and_then(|key| all.iter().position(|one| *one == key));
        let grid = untracked(current_grid);
        let leaving = at.map(|at| grid.frame(at, untracked(glanced_tall), scrolled.get_untracked()));
        let spec = match leaving.filter(|frame| in_sight(*frame, pane_frame().height)) {
            Some(frame) => motion::grows_from(motion::onto(pane_frame(), frame)),
            None => motion::comes_up(),
        };
        zoom.reset();
        if !reduce_motion() {
            for (channel, start) in spec.start_values() {
                zoom.value(channel).set(start);
            }
        }
        under.set(false);
        let _ = zoom.play(spec);
        let gone = sinking.play(motion::tiles_sink());
        drop(spawn(async move {
            if gone.await && !up.get_untracked() {
                shown.set(false);
                came_from.set(None);
            }
        }));
    };
    let was = Cell::new(false);
    effect(move || {
        let coming = up.get();
        if was.replace(coming) != coming {
            untracked(|| if coming { arrive() } else { leave() });
        }
    });
    let pane = view()
        .flex_1()
        .min_h(px(0.0))
        .bind_motion(&zoom)
        .accessibility_elements_hidden(move || up.get())
        .style_when(move || up.get(), |s| s.pointer_events(PointerEvents::None))
        .style_when(move || under.get(), |s| s.invisible())
        .on_layout(move |laid: &Bounds<Points>| room.set((laid.size.width.0, laid.size.height.0)))
        .child(pane);
    let row = move |key: ReadSignal<K>, place: ReadSignal<usize>| {
        let (key, at) = (key.get_untracked(), place.get_untracked());
        let grid = untracked(current_grid);
        let from = came_from.with_untracked(|from| from.clone());
        let hero = from.as_ref().and_then(|from| tiles().iter().position(|one| one == from));
        let rises = match hero {
            _ if !opened_on.with(|all| all.contains(&key)) => motion::tile_rises(0),
            Some(hero) if hero == at => motion::tile_lands(),
            Some(hero) => motion::tile_rises(grid.apart(at, hero)),
            None => motion::tile_rises(grid.apart(at, 0)),
        };
        let rises = motion().entering(rises);
        let mine = key.clone();
        let marked = computed(move || came_from.with(|from| from.as_ref() == Some(&mine)));
        let reach = element_ref();
        reaches.all.with(|all| all.push((place, reach, None)));
        cleanup(move || {
            let _ = reaches.all.try_with(|all| all.retain(|(_, one, _)| *one != reach));
        });
        let spot = Spot { came_from: marked, reach, held: reaches.held, all: reaches.all };
        view()
            .h(move || px(glanced_tall()))
            .style_with(move |s| {
                let extra = current_grid().book.map_or(0.0, |book| book.extra_trailing_margin(place.get()));
                s.mr(px(extra))
            })
            .bind_motion(&rises)
            .child(tile(key, spot))
    };
    let step_glance = move |way: Way| {
        let all = tiles();
        let from =
            came_from.with_untracked(|from| from.as_ref().and_then(|from| all.iter().position(|one| one == from)));
        reaches.step(way, untracked(current_grid), all.len(), from.unwrap_or(0))
    };
    let activate_glance = move || {
        let all = tiles();
        let from =
            came_from.with_untracked(|from| from.as_ref().and_then(|from| all.iter().position(|one| one == from)));
        reaches.activate(all.len(), from.unwrap_or(0))
    };
    if let Some(kb) = current_keybindings() {
        kb.nav().register_nav(
            NavPriority::Pane,
            move || up.get(),
            NavHandlers {
                up: Some(Rc::new(move || step_glance(Way::Up))),
                down: Some(Rc::new(move || step_glance(Way::Down))),
                left: Some(Rc::new(move || step_glance(Way::Left))),
                right: Some(Rc::new(move || step_glance(Way::Right))),
                ok: Some(Rc::new(activate_glance)),
                ..NavHandlers::default()
            },
        );
    }
    let layer = move || {
        spans_fold();
        let keys = KeyOptions { when: When::NotEditing, ..KeyOptions::default() };
        for (key, way) in [("left", Way::Left), ("right", Way::Right), ("up", Way::Up), ("down", Way::Down)] {
            on_key_with(key, keys, move |_| {
                let _ = step_glance(way);
            });
        }
        let laid = element_ref();
        // As tiles go, the ones after them glide into their places.
        let had = stored(Vec::new());
        effect(move || {
            let now = tiles();
            if had.replace(now.clone()).iter().any(|key| !now.contains(key)) {
                motion::tiles_close_up(laid);
            }
        });
        let rows = each(tiles, |key: &K| key.clone(), row);
        let grid_columns = move || match current_grid().book {
            Some(book) => SharedString::from(book.template_columns()),
            None => SharedString::from(COLUMNS),
        };
        let grid =
            view().grid().grid_template_columns(grid_columns).p(px(PAD)).gap(px(GAP)).element_ref(&laid).child(rows);
        let scroll =
            scroll().flex_1().on_scroll(move |scroll: &ScrollEvent| scrolled.set(scroll.offset.y.0)).child(grid);
        let (title, words) = none.clone();
        let empty = when(move || tiles().is_empty(), move || notice(title.clone(), words.clone(), None::<View>));
        view().absolute().inset_0().bind_motion(&sinking).test_id("glance").child(scroll).child(empty)
    };
    view()
        .element_ref(&container_ref)
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .child(pane)
        .child(when(move || shown.get(), layer))
}

/// What stays at the bottom over the pane (the Line), stepping down out of the way while Glance
/// or Rex shows, where it is hidden from layout and hit-testing, and coming back as it closes.
pub fn steps_aside<M>(on: impl Fn() -> bool + 'static, line: impl IntoChild<M>) -> View {
    let up = computed(on);
    let slide = motion();
    let initial_aside = untracked(|| up.get());
    let shown = signal(!initial_aside);
    let was = Cell::new(initial_aside);
    let foot_aside = crate::ui::layout::foot_aside_signal();
    if let Some(sig) = foot_aside
        && sig.get_untracked() != initial_aside
    {
        let _ = sig.try_set(initial_aside);
    }
    effect(move || {
        let aside = up.get();
        if let Some(sig) = foot_aside
            && sig.get_untracked() != aside
        {
            let _ = sig.try_set(aside);
        }
        if was.replace(aside) != aside {
            if aside {
                if reduce_motion() {
                    shown.set(false);
                } else {
                    let left = untracked(|| slide.play(motion::line_steps_aside()));
                    drop(spawn(async move {
                        if left.await && up.get_untracked() {
                            let _ = shown.try_set(false);
                        }
                    }));
                }
            } else {
                shown.set(true);
                if reduce_motion() {
                    slide.value(MotionChannel::Opacity).set(1.0);
                    slide.value(MotionChannel::TranslateY).set(0.0);
                } else {
                    let _ = untracked(|| slide.play(motion::line_comes_back()));
                }
            }
        }
    });
    if let Some(sig) = foot_aside {
        cleanup(move || {
            let _ = sig.try_set(false);
        });
    }
    view()
        .pointer_events(PointerEvents::BoxNone)
        .bind_motion(&slide)
        .accessibility_elements_hidden(move || up.get())
        .style_when(move || up.get(), |s| s.pointer_events(PointerEvents::None))
        .style_when(move || !shown.get(), |s| s.hidden())
        .child(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_fill_rows_as_many_as_fit_at_least_their_narrowest() {
        assert_eq!(Grid::of(860.0), Grid { across: 3, width: 264.0, book: None });
        assert_eq!(Grid::of(560.0), Grid { across: 2, width: 253.0, book: None });
        assert_eq!(Grid::of(300.0).across, 1, "a narrow pane still has one to a row");
        assert_eq!(Grid::of(2400.0).across, 9);
        assert_eq!(Grid::of(0.0), Grid { across: 1, width: 0.0, book: None });
        assert!(COLUMNS.contains(&format!("minmax({NARROWEST}px, 1fr)")), "the grid lays them as this reckons");
    }

    #[test]
    fn a_tile_lies_in_its_row_and_column_and_moves_up_as_they_scroll() {
        let grid = Grid::of(860.0);
        assert_eq!(grid.frame(0, GLANCED, 0.0), Frame { x: PAD, y: PAD, width: 264.0, height: GLANCED });
        let fifth = grid.frame(4, GLANCED, 0.0);
        assert_eq!((fifth.x, fifth.y), (PAD + 264.0 + GAP, PAD + GLANCED + GAP));
        assert_eq!(grid.frame(4, GLANCED, 100.0).y, fifth.y - 100.0);
        assert!(in_sight(grid.frame(4, GLANCED, 0.0), 2.0 * (GLANCED + GAP) + PAD));
        assert!(!in_sight(grid.frame(4, GLANCED, 0.0), GLANCED + PAD), "below the pane's foot");
        assert!(!in_sight(grid.frame(0, GLANCED, 30.0), 900.0), "scrolled above its top");
    }

    #[test]
    fn an_arrow_key_moves_along_a_row_or_up_and_down_a_column_and_stays_put_at_an_edge() {
        let grid = Grid { across: 3, width: 200.0, book: None };
        assert_eq!(grid.moved(4, Way::Left, 7), 3);
        assert_eq!(grid.moved(3, Way::Left, 7), 3, "the start of a row");
        assert_eq!(grid.moved(4, Way::Right, 7), 5);
        assert_eq!(grid.moved(5, Way::Right, 7), 5, "the end of a row");
        assert_eq!(grid.moved(6, Way::Right, 7), 6, "the last tile");
        assert_eq!(grid.moved(4, Way::Up, 7), 1);
        assert_eq!(grid.moved(1, Way::Up, 7), 1, "the top row");
        assert_eq!(grid.moved(2, Way::Down, 7), 5);
        assert_eq!(grid.moved(5, Way::Down, 7), 5, "nothing under it");
        assert_eq!(grid.moved(3, Way::Down, 7), 6);
    }

    #[test]
    fn tiles_are_as_far_apart_as_their_rows_and_columns() {
        let grid = Grid { across: 3, width: 200.0, book: None };
        assert_eq!(grid.apart(2, 2), 0);
        assert_eq!(grid.apart(1, 2), 1);
        assert_eq!(grid.apart(5, 2), 1, "the one under it");
        assert_eq!(grid.apart(3, 2), 3, "the start of the next row");
    }

    #[test]
    fn book_pose_grid_keeps_every_tile_clear_of_the_vertical_hinge() {
        // iPhone Duo 951×669 Book (hinge 465..486): flat would place 3 cols straddling the crease;
        // Book splits into 1 column per half (2 total) with zero tiles overlapping [465, 486].
        let duo_book =
            FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 465.0, right_width: 465.0 };
        let grid = Grid::of_in(0.0, 951.0, duo_book);
        assert_eq!(grid.across, 2);
        let book = grid.book.expect("Book split active on full-width Glance");
        assert_eq!(book.half_cols, 1);
        for at in 0..6 {
            let f = grid.frame(at, GLANCED, 0.0);
            let overlaps = f.x < 486.0 && f.x + f.width > 465.0;
            assert!(!overlaps, "tile {at} must not cross hinge [465, 486]: {f:?}");
        }
        assert_eq!(grid.moved(0, Way::Right, 6), 1);
        assert_eq!(grid.moved(1, Way::Left, 6), 0);
        assert_eq!(grid.moved(0, Way::Down, 6), 2);
        assert_eq!(grid.moved(1, Way::Down, 6), 3);

        // Wider Book (1200pt, hinge 590..610): 2 columns per half (4 total), zero tiles crossing [590, 610].
        let wide_book =
            FoldPosture::Book { hinge_left: 590.0, hinge_right: 610.0, left_width: 590.0, right_width: 590.0 };
        let wide = Grid::of_in(0.0, 1200.0, wide_book);
        assert_eq!(wide.across, 4);
        assert_eq!(wide.book.unwrap().half_cols, 2);
        for at in 0..8 {
            let f = wide.frame(at, GLANCED, 0.0);
            let overlaps = f.x < 610.0 && f.x + f.width > 590.0;
            assert!(!overlaps, "wide Book tile {at} must not cross hinge [590, 610]: {f:?}");
        }
    }
}
