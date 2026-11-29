//! Where this device has been: what was open, one after another, as a browser keeps the pages it
//! showed. The bar goes back and forward through it. It is kept from what the desk shows, so
//! whatever opens or closes a session is kept without saying so.

use std::path::PathBuf;

use nsh_core::prelude::*;
use tern_proto::SessionId;

use crate::desk::Desk;

/// Which way to go through what was open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Go {
    Back,
    Forward,
}

/// What was open: a session, by its host's folder and its id, or none.
type Opened = Option<(PathBuf, SessionId)>;

/// What was open on a desk. `Copy`: made once, by the screen that shows the desk.
#[derive(Clone, Copy)]
pub(crate) struct History {
    desk: Desk,
    places: Signal<Places<Opened>>,
}

impl History {
    /// Keeps what is open on `desk` from now on, however it comes to be: a row pressed, a session
    /// just started, a notification, the plus, or the system's own way back on a phone.
    pub(crate) fn start(desk: Desk) -> Self {
        let history = Self { desk, places: signal(Places::new(untracked(|| opened(desk)))) };
        effect(move || {
            let mut places = history.places.get_untracked();
            places.visit(opened(desk));
            history.places.set(places);
        });
        history
    }

    /// Whether there is something that was open before this, or after it, to go to.
    pub(crate) fn can(&self, go: Go) -> bool {
        self.places.with(|places| places.can(go, |opened| shows(self.desk, opened)))
    }

    /// Goes back or forward: what was open before this, or after it, is open again, passing over
    /// a session that is no longer there. Where none was open, the open session is closed.
    pub(crate) fn go(&self, go: Go) {
        let desk = self.desk;
        let mut places = self.places.get_untracked();
        let Some(opened) = untracked(|| places.step(go, |opened| shows(desk, opened))) else { return };
        // Kept first: once it is open, what is open is where the history is already.
        self.places.set(places);
        match opened {
            Some((home, session)) => desk.open(&home, &session),
            None => desk.current().close_session(),
        }
    }
}

/// What is open on `desk` now: the session the Line continues, or none.
fn opened(desk: Desk) -> Opened {
    let host = desk.current();
    host.open_session().map(|session| (host.place().home().clone(), session.id))
}

/// Whether what was open can be opened again: none can, and a session can while its host is
/// seen and still has it.
fn shows(desk: Desk, opened: &Opened) -> bool {
    let Some((home, session)) = opened else { return true };
    desk.hosts().into_iter().any(|host| host.place().home() == home && host.session(session).is_some())
}

/// How many places are kept: the oldest goes when one more comes.
const KEPT: usize = 100;

/// The places that were shown, and which is shown now.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Places<T> {
    /// Each place that was shown, the oldest first, and none twice in a row.
    shown: Vec<T>,
    /// The one shown now.
    at: usize,
}

impl<T: Clone + PartialEq> Places<T> {
    /// Places that begin with what is shown now.
    fn new(now: T) -> Self {
        Self { shown: vec![now], at: 0 }
    }

    /// Notes that `now` is shown. A place gone to by going back or forward is where the history
    /// is already. Any other comes after the one shown before it, and what was ahead of that is
    /// forgotten, as a browser forgets the pages ahead of one a link is followed from.
    fn visit(&mut self, now: T) {
        if self.shown[self.at] == now {
            return;
        }
        self.shown.truncate(self.at + 1);
        self.shown.push(now);
        let over = self.shown.len().saturating_sub(KEPT);
        self.shown.drain(..over);
        self.at = self.shown.len() - 1;
    }

    /// Whether there is a place to go `go` that `shows` says can still be shown.
    fn can(&self, go: Go, shows: impl Fn(&T) -> bool) -> bool {
        self.nearest(go, shows).is_some()
    }

    /// Goes to the nearest place `go` that `shows` says can still be shown, passing over those
    /// that cannot, and says which it is.
    fn step(&mut self, go: Go, shows: impl Fn(&T) -> bool) -> Option<T> {
        self.at = self.nearest(go, shows)?;
        Some(self.shown[self.at].clone())
    }

    fn nearest(&self, go: Go, shows: impl Fn(&T) -> bool) -> Option<usize> {
        let shows = |at: &usize| shows(&self.shown[*at]);
        match go {
            Go::Back => (0..self.at).rev().find(shows),
            Go::Forward => (self.at + 1..self.shown.len()).find(shows),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Go, KEPT, Places};

    fn all(_: &char) -> bool {
        true
    }

    #[test]
    fn what_is_shown_goes_back_and_forward_as_a_browsers_pages_do() {
        let mut places = Places::new('-');
        assert!(!places.can(Go::Back, all) && !places.can(Go::Forward, all));
        places.visit('a');
        places.visit('b');
        assert_eq!(places.step(Go::Back, all), Some('a'));
        assert_eq!(places.step(Go::Back, all), Some('-'));
        assert_eq!(places.step(Go::Back, all), None);
        assert_eq!(places.step(Go::Forward, all), Some('a'));
        // What it went to is shown: that is no new place.
        places.visit('a');
        assert_eq!(places.step(Go::Forward, all), Some('b'));
        assert!(!places.can(Go::Forward, all));
    }

    #[test]
    fn a_place_shown_again_at_once_is_one_place() {
        let mut places = Places::new('-');
        places.visit('a');
        places.visit('a');
        assert_eq!(places.step(Go::Back, all), Some('-'));
    }

    #[test]
    fn somewhere_new_after_going_back_forgets_what_was_ahead() {
        let mut places = Places::new('-');
        places.visit('a');
        places.visit('b');
        places.step(Go::Back, all);
        places.visit('c');
        assert!(!places.can(Go::Forward, all));
        assert_eq!(places.step(Go::Back, all), Some('a'));
    }

    #[test]
    fn a_place_that_cannot_be_shown_any_more_is_passed_over() {
        let mut places = Places::new('-');
        places.visit('a');
        places.visit('x');
        places.visit('b');
        let shows = |place: &char| *place != 'x';
        assert_eq!(places.step(Go::Back, shows), Some('a'));
        assert_eq!(places.step(Go::Forward, shows), Some('b'));
        // With nothing there but what cannot be shown, there is nowhere to go.
        let only = |place: &char| *place == 'b';
        assert!(!places.can(Go::Back, only));
    }

    #[test]
    fn only_the_latest_places_are_kept() {
        let mut places = Places::new(0);
        for place in 1..=KEPT + 10 {
            places.visit(place);
        }
        let mut back = 0;
        while places.step(Go::Back, |_| true).is_some() {
            back += 1;
        }
        assert_eq!(back, KEPT - 1);
    }
}
