use std::path::PathBuf;

use icebow_proto::SessionId;
use nsh_core::prelude::*;

use super::rex::{self, ActiveRex, RexTarget};
use crate::desk::Desk;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Go {
    Back,
    Forward,
}

#[derive(Debug, Clone)]
enum Opened {
    Start,
    Session(PathBuf, SessionId),
    Rex(PathBuf, RexTarget),
}

/// A Rex pane is the same place by whatever names it and its server go, which can change as it shows.
impl PartialEq for Opened {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Start, Self::Start) => true,
            (Self::Session(home, session), Self::Session(other_home, other_session)) => {
                home == other_home && session == other_session
            }
            (Self::Rex(home, target), Self::Rex(other_home, other_target)) => {
                home == other_home && target.key() == other_target.key()
            }
            _ => false,
        }
    }
}

impl Eq for Opened {}

#[derive(Clone, Copy)]
pub(crate) struct History {
    desk: Desk,
    rex: rex::Open,
    places: Signal<Places<Opened>>,
}

impl History {
    pub(crate) fn start(desk: Desk, rex: rex::Open) -> Self {
        let history = Self { desk, rex, places: signal(Places::new(untracked(|| opened(desk, rex)))) };
        effect(move || {
            let now = opened(desk, rex);
            let mut places = history.places.get_untracked();
            if places.visit(now) {
                history.places.set(places);
            }
        });
        history
    }

    pub(crate) fn can(&self, go: Go) -> bool {
        self.places.with(|places| places.can(go, |opened| shows(self.desk, opened)))
    }

    pub(crate) fn go(&self, go: Go) {
        let desk = self.desk;
        let rex = self.rex;
        let mut places = self.places.get_untracked();
        let Some(opened) = untracked(|| places.step(go, |opened| shows(desk, opened))) else { return };
        self.places.set(places);
        match opened {
            Opened::Session(home, session) => {
                rex.close();
                desk.open(&home, &session);
            }
            Opened::Rex(home, target) => {
                if let Some(host) = desk.hosts().into_iter().find(|h| *h.place().home() == home) {
                    rex.pick(desk, host, target);
                }
            }
            Opened::Start => {
                rex.close();
                desk.current().close_session();
            }
        }
    }
}

fn opened(desk: Desk, rex: rex::Open) -> Opened {
    if let Some(ActiveRex::Pane { host, target }) = rex.active() {
        return Opened::Rex(host.place().home().clone(), target);
    }
    let host = desk.current();
    match host.open_session() {
        Some(session) => Opened::Session(host.place().home().clone(), session.id),
        None => Opened::Start,
    }
}

fn shows(desk: Desk, opened: &Opened) -> bool {
    match opened {
        Opened::Start => true,
        Opened::Session(home, session) => {
            desk.hosts().into_iter().any(|host| host.place().home() == home && host.session(session).is_some())
        }
        Opened::Rex(home, target) => desk.hosts().into_iter().any(|host| {
            host.place().home() == home
                && host.rex_list().with(|list| {
                    list.as_ref()
                        .is_some_and(|l| rex::flatten_panes(l).iter().any(|row| row.target.key() == target.key()))
                })
        }),
    }
}

const KEPT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Places<T> {
    shown: Vec<T>,
    at: usize,
}

impl<T: Clone + PartialEq> Places<T> {
    fn new(now: T) -> Self {
        Self { shown: vec![now], at: 0 }
    }

    fn visit(&mut self, now: T) -> bool {
        if self.shown[self.at] == now {
            return false;
        }
        self.shown.truncate(self.at + 1);
        self.shown.push(now);
        let over = self.shown.len().saturating_sub(KEPT);
        self.shown.drain(..over);
        self.at = self.shown.len() - 1;
        true
    }

    fn can(&self, go: Go, shows: impl Fn(&T) -> bool) -> bool {
        self.nearest(go, shows).is_some()
    }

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
    use super::{Go, KEPT, Opened, Places, RexTarget};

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
        places.visit('a');
        assert_eq!(places.step(Go::Forward, all), Some('b'));
        assert!(!places.can(Go::Forward, all));
    }

    #[test]
    fn a_place_shown_again_at_once_is_one_place() {
        let mut places = Places::new('-');
        assert!(!places.visit('-'));
        assert!(places.visit('a'));
        assert!(!places.visit('a'));
        assert_eq!(places.step(Go::Back, all), Some('-'));
    }

    #[test]
    fn a_rex_pane_is_one_place_by_whatever_name_its_server_goes() {
        let pane = |server: &str, block: &str| {
            let target = RexTarget {
                host_id: "rockymac-rex".into(),
                host_label: server.into(),
                session_id: "session:1".into(),
                session_label: "Local".into(),
                block_id: block.into(),
                block_label: "shell".into(),
            };
            Opened::Rex("pc".into(), target)
        };
        let mut places = Places::new(Opened::Start);
        assert!(places.visit(pane("rockymac-rex", "block:1")));
        assert!(!places.visit(pane("RockyMac", "block:1")));
        assert!(places.visit(pane("RockyMac", "block:2")));
        assert_eq!(places.step(Go::Back, |_| true), Some(pane("RockyMac", "block:1")));
        assert!(!places.visit(pane("RockyMac", "block:1")));
        assert!(places.can(Go::Forward, |_| true), "a name that changed forgets nothing ahead");
        assert_eq!(places.step(Go::Back, |_| true), Some(Opened::Start));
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
