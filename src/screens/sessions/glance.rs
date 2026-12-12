//! Glance: the sessions that need the person or work, as tiles over the pane, each saying what it
//! is doing, what its agent said last and how far along it is, until it finishes. A tile opens its
//! session; Glance pressed again, Escape or Back goes back to what the pane showed, which stays
//! under it as it was. A computer's, while the list of sessions has room beside the pane.

use std::{cell::Cell, path::PathBuf};

use alton_proto::{CiState, SessionId, SessionSummary};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::inbox::{acted_on, at_work, face, gone, needs_you};
use crate::{
    desk::{Desk, begun},
    keybindings::ActionId,
    ui::{
        Glanced, Icon, Ink, Spot, action_tooltip, bindable, glance, glanced, glides, ink, sidebar_icon_button,
        small_icon_button,
    },
};

type Key = (PathBuf, SessionId);

/// The button after the one that shows or hides the list of sessions.
pub(super) fn button(desk: Desk, on_sidebar: bool) -> impl IntoElement {
    when(
        move || desk.has_sessions(),
        move || {
            let base =
                move || SharedString::from(if desk.glancing() { "Close Glance" } else { "Glance at the sessions" });
            let name = action_tooltip(base, ActionId::NavGlance);
            let trigger = if on_sidebar {
                sidebar_icon_button(Icon::Glance, name)
            } else {
                small_icon_button(Icon::Glance, name)
            };
            bindable(
                ActionId::NavGlance,
                trigger
                    .accessibility_label(move || Some(base()))
                    .style_when(
                        move || desk.glancing(),
                        move |s| {
                            s.bg(move || if on_sidebar { ink(Ink::SidebarAccent) } else { theme().muted })
                                .text_color(|| theme().foreground)
                        },
                    )
                    .on_press(move || desk.set_glancing(!untracked(|| desk.glancing()))),
            )
        },
    )
}

/// Shows or hides the list of sessions: while Glance shows, its tiles glide to their new places.
pub(super) fn toggle_side(desk: Desk) {
    if untracked(|| desk.glancing()) {
        glides();
    }
    desk.set_side(None);
}

/// What the window's bar says while Glance shows: how many sessions work and need the person.
pub(super) fn title(desk: Desk) -> SharedString {
    let all = desk.sessions();
    let count = |holds: fn(&SessionSummary) -> bool| all.iter().filter(|listed| holds(&listed.session)).count();
    at_work_line(count(at_work), count(needs_you)).into()
}

fn at_work_line(working: usize, needing: usize) -> String {
    let need = if needing == 1 { "needs" } else { "need" };
    match (working, needing) {
        (0, 0) => "Nothing at work".to_owned(),
        (working, 0) => format!("{working} working"),
        (0, needing) => format!("{needing} {need} you"),
        (working, needing) => format!("{working} working \u{00b7} {needing} {need} you"),
    }
}

/// The pane with Glance over it while it shows.
pub(super) fn over(desk: Desk, pane: impl IntoElement) -> View {
    let tiles = tiles(desk);
    let open = move || {
        let host = desk.current();
        host.open_session().map(|session| (host.place().home().clone(), session.id))
    };
    // Whatever opens another session, or none, leaves Glance for it.
    let opened = computed(open);
    effect(move || {
        drop(opened.get());
        untracked(|| desk.set_glancing(false));
    });
    let none = ("Nothing at work", "Sessions that work or need you show here as tiles.");
    glance(move || desk.glancing(), pane, move || tiles.get(), open, move |key, spot| tile(desk, key, spot), none)
}

/// The tiles of Glance while it shows, kept in their places, each one's session followed.
fn tiles(desk: Desk) -> Memo<Vec<Key>> {
    let was = Cell::new(false);
    let kept = stored(Vec::new());
    let tiles = computed(move || {
        let on = desk.glancing();
        let opening = on && !was.replace(on);
        if !on {
            return kept.get();
        }
        let listed = desk.sessions();
        let all: Vec<Seen> = listed.iter().map(|listed| (listed.key(), &listed.session)).collect();
        let now = if opening { wanted(&all) } else { placed(&kept.get(), &all) };
        kept.replace(now.clone());
        now
    });
    effect(move || {
        if !desk.glancing() {
            return;
        }
        let now = tiles.get();
        untracked(|| {
            for listed in desk.sessions().into_iter().filter(|listed| now.contains(&listed.key())) {
                listed.host.follow(&listed.session.id);
            }
        });
    });
    tiles
}

/// A session listed, by where it runs and its id.
type Seen<'a> = (Key, &'a SessionSummary);

/// The sessions Glance shows as it opens, in the list's order: those that need the person, then
/// those at work, the newest first.
fn wanted(all: &[Seen]) -> Vec<Key> {
    let needs = all.iter().filter(|(_, session)| needs_you(session));
    let mut working: Vec<&Seen> = all.iter().filter(|(_, session)| at_work(session)).collect();
    working.sort_by_key(|(_, session)| std::cmp::Reverse(begun(session)));
    needs.chain(working).map(|(key, _)| key.clone()).collect()
}

/// The tiles Glance shows after `before`: each keeps its place while its session works or needs
/// the person, those whose session finished or went leave it to the ones after them, and sessions
/// that came to need the person or to work since come last.
fn placed(before: &[Key], all: &[Seen]) -> Vec<Key> {
    let now = wanted(all);
    let kept = before.iter().filter(|key| now.contains(key));
    let new = now.iter().filter(|key| !before.contains(key));
    kept.chain(new).cloned().collect()
}

fn tile(desk: Desk, (home, id): Key, spot: Spot) -> AnyElement {
    let host = untracked(|| desk.hosts()).into_iter().find(|host| *host.place().home() == home);
    let Some(host) = host else { return view().into_element() };
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let face = face(desk, host, of);
    let seen = move || {
        let session = of();
        Glanced { face: face(), glimpse: host.glimpse(&session), asks: asks(&session), pull: pull(&session) }
    };
    let shown = glanced(seen, spot, move || desk.open_on(&host, &id()));
    acted_on(desk, host, id, shown).into_element()
}

/// What a session that needs the person asks of them: its request, or what Alton offers after its
/// push.
fn asks(session: &SessionSummary) -> Option<SharedString> {
    if let Some(request) = &session.request {
        return Some(request.title.clone().into());
    }
    match session.ci.as_ref().map(|ci| ci.state) {
        Some(CiState::Offered) => Some("Watch the CI of this push?".into()),
        Some(CiState::PrOffered) => Some("Open a pull request for this branch?".into()),
        _ => {
            let offers = session.pr_watch.as_ref().is_some_and(|watch| watch.pending_offer.is_some());
            offers.then(|| "Its pull request needs you".into())
        }
    }
}

/// The pull request a session follows, or the one its push went to.
fn pull(session: &SessionSummary) -> Option<SharedString> {
    let watched = session.pr_watch.as_ref().map(|watch| watch.number);
    let pushed = || session.ci.as_ref().and_then(|ci| ci.pr.as_ref()).map(|pr| pr.number);
    watched.or_else(pushed).map(|number| format!("PR #{number}").into())
}

#[cfg(test)]
mod tests {
    use alton_proto::{Request, SessionState};

    use super::*;

    fn session(id: &str, state: SessionState, created_ms: u64) -> SessionSummary {
        SessionSummary { state, created_ms, settled: false, ..gone(&SessionId(id.into())) }
    }

    fn seen(all: &[SessionSummary]) -> Vec<Seen<'_>> {
        all.iter().map(|session| ((PathBuf::from("home"), session.id.clone()), session)).collect()
    }

    fn ids(all: &[Key]) -> Vec<&str> {
        all.iter().map(|(_, id)| id.0.as_str()).collect()
    }

    #[test]
    fn glance_opens_on_what_needs_the_person_then_what_works_the_newest_first() {
        let request = Request {
            id: "r1".into(),
            title: "Allow npm install?".into(),
            what: None,
            choices: Vec::new(),
            plan: None,
            questions: Vec::new(),
            details: Vec::new(),
            errand: None,
        };
        let asking = SessionSummary { request: Some(request), ..session("w4", SessionState::Waiting, 40) };
        let all = [
            session("w1", SessionState::Running, 10),
            session("w2", SessionState::Done, 20),
            session("w3", SessionState::Running, 30),
            asking,
            SessionSummary { archived: true, ..session("w5", SessionState::Running, 50) },
        ];
        assert_eq!(ids(&wanted(&seen(&all))), ["w4", "w3", "w1"]);
        assert_eq!(asks(&all[3]).as_deref(), Some("Allow npm install?"));
        assert_eq!(asks(&all[0]), None);
    }

    #[test]
    fn a_tile_keeps_its_place_while_its_session_works_or_needs_the_person_and_goes_as_it_finishes() {
        let before = [
            session("w1", SessionState::Running, 10),
            session("w2", SessionState::Running, 20),
            session("w3", SessionState::Running, 30),
        ];
        let shown = wanted(&seen(&before));
        assert_eq!(ids(&shown), ["w3", "w2", "w1"]);
        let now = [
            session("w1", SessionState::Waiting, 10),
            session("w2", SessionState::Done, 20),
            session("w3", SessionState::Running, 30),
            session("w4", SessionState::Running, 40),
        ];
        let placed_now = placed(&shown, &seen(&now));
        assert_eq!(ids(&placed_now), ["w3", "w1", "w4"], "w2 finished and went, w1 waits in its place, w4 came last");
        let then = [
            session("w1", SessionState::Stopped, 10),
            SessionSummary { archived: true, ..session("w3", SessionState::Running, 30) },
            session("w4", SessionState::Running, 40),
        ];
        assert_eq!(ids(&placed(&placed_now, &seen(&then))), ["w4"], "a stopped or archived session goes too");
        let left = [session("w2", SessionState::Running, 20)];
        assert_eq!(ids(&placed(&shown, &seen(&left))), ["w2"], "a session its computer no longer lists goes");
    }

    #[test]
    fn the_bar_counts_what_works_and_what_needs_the_person() {
        assert_eq!(at_work_line(0, 0), "Nothing at work");
        assert_eq!(at_work_line(5, 0), "5 working");
        assert_eq!(at_work_line(0, 1), "1 needs you");
        assert_eq!(at_work_line(5, 1), "5 working \u{00b7} 1 needs you");
        assert_eq!(at_work_line(4, 2), "4 working \u{00b7} 2 need you");
    }

    #[test]
    fn a_tile_names_the_pull_request_its_session_follows() {
        let mut followed = session("w1", SessionState::Running, 10);
        assert_eq!(pull(&followed), None);
        followed.pr_watch = Some(alton_proto::PrWatchState { number: 31, ..Default::default() });
        assert_eq!(pull(&followed).as_deref(), Some("PR #31"));
    }
}
