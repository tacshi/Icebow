//! Moving the open session to another computer: the chip and the panel that choose where, and what
//! the session says of it as it goes and once it is there.

use icebow_proto::{HostId, MoveStage, SessionMove, SessionSummary};
use nsh_core::prelude::*;

use crate::{
    desk::{
        Desk,
        moving::{comes_along, share_of, what_stops},
    },
    host::Host,
    i18n::{tr, tr_args},
    ui::{
        BarAction, Icon, MoveAgent, MoveChoice, MoveComputer, MovePicker, MoveShown, MoveSwitch, MoveTiming, OnItsWay,
        computer_chip, computer_mark, moved_line, moves_strip, on_its_way_card, stayed_card,
    },
};

/// The move being chosen: none while the panel is closed.
fn chosen(desk: Desk) -> Option<MoveShown> {
    let (host, session) = desk.moving_open()?;
    let moving = desk.moving();
    let look = moving.look();
    let targets = desk.move_targets(host, &session);
    let target = desk.move_target(&targets);
    let refused = look.as_ref().and_then(|look| look.refused.clone()).map(SharedString::from);
    let agent = target.as_ref().and_then(|target| {
        let (key, keeps) = desk.move_agent(target)?;
        let all = target.agents.iter().map(|(id, name)| (id.clone().into(), name.clone())).collect();
        let says = if keeps { "app.moving.keeps_everything_it_knows" } else { "app.moving.starts_from_a_recap" };
        Some(MoveAgent { key: key.into(), all, says: tr(says) })
    });
    let left_out = look.as_ref().and_then(|look| {
        let (first, more) = look.left_out.split_first()?;
        let (name, says) = match more.len() {
            0 => (tr_args("app.moving.bring_name", &[("name", first)]), tr("app.moving.git_leaves_it_out")),
            more => (
                tr_args("app.moving.bring_name_and_count_more", &[("name", first), ("count", &more)]),
                tr("app.moving.git_leaves_them_out"),
            ),
        };
        Some(MoveSwitch { name, says, on: moving.left_out.get() })
    });
    let name = target.as_ref().map(|target| target.name.clone());
    let now = name.as_ref().filter(|_| desk.moves_mid_turn(&session)).map(|name| {
        let now = moving.now.get();
        let says = match now {
            true => tr_args("app.moving.stops_and_picks_up_on_name", &[("name", name)]),
            false => tr("app.moving.finishes_first"),
        };
        MoveTiming { now, says }
    });
    let go = match &name {
        None => tr("app.moving.move"),
        Some(name) if moving.asking() => tr_args("app.moving.asking_name", &[("name", name)]),
        Some(name) if now.as_ref().is_some_and(|timing| !timing.now) => {
            tr_args("app.moving.move_to_name_after_this_turn", &[("name", name)])
        }
        Some(name) => tr_args("app.moving.move_to_name", &[("name", name)]),
    };
    let computers = targets.iter().map(|one| MoveComputer {
        key: one.id.0.clone().into(),
        name: one.name.clone(),
        online: one.online,
        says: one.says.clone(),
        can: one.can,
        chosen: target.as_ref().is_some_and(|target| target.id == one.id),
    });
    Some(MoveShown {
        computers: computers.collect(),
        comes: look.as_ref().map(comes_along),
        can_go: agent.is_some() && look.is_some() && refused.is_none() && !moving.asking(),
        agent,
        left_out,
        stops: look.as_ref().and_then(what_stops),
        now,
        trouble: moving.trouble().or(refused),
        go,
    })
}

fn picker(
    desk: Desk,
) -> MovePicker<
    impl Fn() -> bool + Copy + 'static,
    impl Fn() -> MoveShown + Copy + 'static,
    impl Fn(MoveChoice) + Copy + 'static,
    impl Fn(bool) + Copy + 'static,
> {
    // It keeps showing what was chosen as it closes.
    let last = stored(MoveShown::default());
    let shown = computed(move || {
        if let Some(shown) = chosen(desk) {
            last.with(|last| *last = shown);
        }
        last.get()
    });
    let open = computed(move || desk.moving_open().is_some());
    MovePicker {
        open: move || open.get(),
        shown: move || shown.get(),
        on_choose: move |choice| {
            let moving = desk.moving();
            match choice {
                MoveChoice::Computer(id) => moving.pick(&HostId(id.to_string())),
                MoveChoice::Agent(agent) => moving.pick_agent(&agent),
                MoveChoice::LeftOut(brings) => moving.left_out.set(brings),
                MoveChoice::Now(now) => moving.now.set(now),
                MoveChoice::Go => desk.begin_move(),
            }
        },
        on_open: move |opens| match untracked(|| desk.current().open_session()) {
            Some(session) if opens => desk.open_move(untracked(|| desk.current()), &session.id),
            _ => desk.close_move(),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chip {
    /// There is one computer, or the session is not open.
    None,
    /// It opens the panel.
    Opens,
    /// It only says where the session is, which cannot move.
    Says,
    Moving,
}

/// The computer the open session is on, beside its folders: it opens the panel that moves it.
pub(super) fn computer(desk: Desk) -> impl IntoElement {
    let open = move || desk.current().open_session();
    let chip = computed(move || match open().filter(|_| desk.several()) {
        None => Chip::None,
        Some(session) if session.moving.as_ref().is_some_and(SessionMove::under_way) => Chip::Moving,
        Some(session) if desk.can_move(desk.current(), &session) => Chip::Opens,
        Some(_) => Chip::Says,
    });
    let name = move || desk.current().computer_name();
    let going = move || {
        let to = open().and_then(|session| session.moving).map(|moved| desk.moved_name(&moved)).unwrap_or_default();
        tr_args("app.moving.moving_to_name", &[("name", &to)])
    };
    dynamic(move || {
        let chip = chip.get();
        untracked(|| match chip {
            Chip::None => view().hidden().into_element(),
            Chip::Opens => {
                let picker = picker(desk);
                let open = picker.open;
                picker.build(computer_chip(name, open))
            }
            Chip::Says => computer_mark(name, false).into_element(),
            Chip::Moving => computer_mark(going, true).into_element(),
        })
    })
}

/// The panel as phones have it, opened from their menus.
pub(super) fn sheet(desk: Desk) -> impl IntoElement {
    picker(desk).build_sheet()
}

/// "Move to…" in the menu a phone has for the open session.
pub(super) fn bar_action(desk: Desk) -> Option<BarAction> {
    let host = desk.current();
    let session = host.open_session().filter(|session| desk.can_move(host, session))?;
    Some(BarAction {
        key: "move-to".into(),
        icon: Icon::MoveTo,
        symbol: "desktopcomputer.and.arrow.down",
        logo: None,
        name: tr("app.moving.move_to_ellipsis"),
        checked: false,
        press: std::rc::Rc::new(move || desk.open_move(host, &session.id)),
    })
}

/// That the open session moves once its turn ends, over the message box.
pub(super) fn waits(desk: Desk) -> impl IntoElement {
    let to = computed(move || {
        let moved = desk.current().open_session()?.moving?;
        (moved.stage == MoveStage::Waits).then(|| desk.moved_name(&moved))
    });
    let act = move |now: bool| {
        let host = untracked(|| desk.current());
        let Some(session) = untracked(|| host.open_session()) else { return };
        match now {
            true => desk.move_now(host, &session.id),
            false => desk.cancel_move(host, &session.id),
        }
    };
    when(
        move || to.get().is_some(),
        move || {
            let says = move || {
                tr_args("app.moving.moves_to_name_when_this_turn_ends", &[("name", &to.get().unwrap_or_default())])
            };
            moves_strip(says, move || act(true), move || act(false))
        },
    )
}

/// Where `session` is going, while what is said to it waits to be there.
pub(super) fn on_its_way_to(desk: Desk, session: &SessionSummary) -> Option<SharedString> {
    session.moving.as_ref().filter(|moved| moved.under_way()).map(|moved| desk.moved_name(moved))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Under {
    Nothing,
    OnItsWay,
    Stayed,
    /// It can go back while the computer it came from is there to take it, and has its copy.
    Came {
        back: bool,
    },
    /// What is here is the copy it left.
    Left,
    /// It came, or for `left` went on elsewhere, which the computer with its team's board has not heard.
    Unheard {
        left: bool,
    },
}

/// What stands under the conversation of a session that moves, did not get there, or just did.
pub(super) fn under(desk: Desk, host: Host, of: impl Fn() -> SessionSummary + Copy + 'static) -> impl IntoElement {
    let moved = move || of().moving;
    let id = move || untracked(of).id;
    let name = move || moved().map(|moved| desk.moved_name(&moved)).unwrap_or_default();
    let under = computed(move || {
        let session = of();
        match session.moving.as_ref() {
            Some(moved) if moved.under_way() => Under::OnItsWay,
            Some(moved) => match moved.stage {
                MoveStage::Stayed => Under::Stayed,
                stage @ (MoveStage::Left | MoveStage::Came) if desk.is_unheard_by_its_team(&session.id) => {
                    Under::Unheard { left: stage == MoveStage::Left }
                }
                MoveStage::Left => Under::Left,
                MoveStage::Came if host.just_came(&session) => {
                    Under::Came { back: desk.can_move_back(&session.id, moved) }
                }
                _ => Under::Nothing,
            },
            None => Under::Nothing,
        }
    });
    dynamic(move || {
        let under = under.get();
        untracked(|| match under {
            Under::Nothing => view().hidden().into_element(),
            Under::OnItsWay => {
                let shown = move || {
                    let Some(moved) = moved() else { return OnItsWay::default() };
                    OnItsWay {
                        from: host.computer_name(),
                        to: desk.moved_name(&moved),
                        says: desk.move_says(&moved),
                        share: share_of(&moved),
                        can_cancel: moved.can_cancel(),
                    }
                };
                on_its_way_card(shown, move || desk.cancel_move(host, &id())).into_element()
            }
            Under::Stayed => {
                let title = move || tr_args("app.moving.it_did_not_move_to_name", &[("name", &name())]);
                let still = move || tr_args("app.moving.still_on_name_as_it_was", &[("name", &host.computer_name())]);
                let why = move || moved().and_then(|moved| moved.why).unwrap_or_default().into();
                let retry = move || desk.retry_move(host, &id());
                stayed_card(title, still, why, retry, move || desk.cancel_move(host, &id())).into_element()
            }
            Under::Came { back } => {
                let says = move || tr_args("app.moving.moved_to_name", &[("name", &host.computer_name())]);
                let keeps = move || match back {
                    true => tr_args("app.moving.name_keeps_its_copy", &[("name", &name())]),
                    false => SharedString::default(),
                };
                moved_line(says, keeps, back.then_some(move || desk.move_back(host, &id()))).into_element()
            }
            Under::Left => {
                let says = move || tr_args("app.moving.goes_on_at_name", &[("name", &name())]);
                moved_line(says, move || tr("app.moving.what_is_here_is_a_copy"), None::<fn()>).into_element()
            }
            Under::Unheard { left } => {
                let says = move || match left {
                    true => tr_args("app.moving.goes_on_at_name", &[("name", &name())]),
                    false => tr_args("app.moving.moved_to_name", &[("name", &host.computer_name())]),
                };
                moved_line(says, move || tr("app.moving.its_board_has_not_heard_yet"), None::<fn()>).into_element()
            }
        })
    })
}

#[cfg(test)]
mod tests;
