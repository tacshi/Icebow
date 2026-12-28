//! Scroll views of the Right Stage that a TV remote's Up and Down move.

use std::{cell::Cell, rc::Rc};

use nsh_core::prelude::*;

/// Where a scroll view is, as far as it has told: it says nothing until it first moves.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Place {
    at: f32,
    end: Option<f32>,
}

impl Place {
    /// Steps by `delta`, and says the offset to ask for. That may lie past the end last heard of,
    /// as the content may have grown since: the scroll view keeps to its own end.
    fn step(&mut self, delta: f32) -> f32 {
        let to = (self.at + delta).max(0.0);
        self.at = self.end.map_or(to, |end| to.min(end));
        to
    }

    fn moved(&mut self, at: f32, end: f32) {
        let end = end.max(0.0);
        *self = Self { at: at.clamp(0.0, end), end: Some(end) };
    }
}

/// A scroll view filling a Stage surface, moved by a remote for as long as it is mounted.
pub fn stage_scroll() -> Scroll {
    stage_scroll_when(crate::keybindings::PaneActive::current())
}

/// Like [`stage_scroll`], moved only while `shown` holds, as for tabs that stay mounted.
pub fn stage_scroll_when(shown: Option<Memo<bool>>) -> Scroll {
    let page = element_ref();
    let place = Rc::new(Cell::new(Place::default()));
    if let Some(kb) = crate::keybindings::current_keybindings() {
        let place = Rc::clone(&place);
        kb.set_stage_scroll_when(shown, move |delta: f32| {
            let mut now = place.get();
            let to = now.step(delta);
            place.set(now);
            page.scroll_to_offset(Points(to), false);
        });
    }
    scroll().flex_1().min_h(px(0.0)).element_ref(&page).on_scroll(move |moved: &ScrollEvent| {
        let mut now = place.get();
        now.moved(moved.offset.y.0, moved.content_size.height.0 - moved.size.height.0);
        place.set(now);
    })
}

#[cfg(test)]
mod tests {
    use super::Place;

    #[test]
    fn steps_before_the_first_scroll_is_heard_of_and_past_an_end_that_has_moved() {
        let mut place = Place::default();
        assert_eq!(place.step(240.0), 240.0, "nothing is known of the end yet");
        place.moved(240.0, 300.0);
        assert_eq!(place.step(240.0), 480.0, "the content may have grown");
        assert_eq!(place.step(-240.0), 60.0, "Up answers at once from the end");
        assert_eq!(place.step(-240.0), 0.0);
    }
}
