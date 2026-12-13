//! The list of sessions beside or under the open one: the group each is listed in (it needs the
//! person, it is pinned, it works, it is done or settled), and the row that shows it, with what can
//! be done to it from there.

use std::rc::Rc;

use alton_proto::{Call, CiState, PrOffer, RexHostDetail, RexHostState, SessionId, SessionState, SessionSummary};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::super::panels::rex;
use crate::{
    desk::{Desk, Listed, begun as session_begun},
    host::Host,
    timeline::{self, brief},
    ui::{
        Act, Corner, Face, INSTANT, Icon, Ink, Origin, RowSwipes, SessionRow, Size, SwipeAct, SwipeTone, Tone, Type,
        Variant, button, corner, fold, group, group_with_action, hint_on, icon, icon_text_button, ink, label, offering,
        panes,
    },
};

const INBOX_PAGE_CAP: usize = 60;

type Holds = fn(Desk, &Listed) -> bool;

fn ended(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Done | SessionState::Stopped)
}

/// Whether a session rests in the list: its turn ended, nothing its agent started runs on, and it
/// offers the person nothing to answer.
fn resting(session: &SessionSummary) -> bool {
    matches!(shown_state(session), SessionState::Done | SessionState::Stopped)
}

#[derive(Clone, PartialEq)]
struct ListedRex {
    host: Host,
    row: rex::RexSessionRow,
    multi_host: bool,
}

impl ListedRex {
    fn key(&self) -> (String, String, String) {
        (self.host.key().to_string(), self.row.host_id.clone(), self.row.session_id.clone())
    }
}

pub(super) fn inbox(desk: Desk, rex_open: rex::Open) -> (impl IntoElement, impl IntoElement) {
    let open_row: Signal<Option<String>> = signal(None);
    let all_sessions = computed(move || {
        desk.sessions().into_iter().filter(|listed| listed.session.role.is_none()).collect::<Vec<_>>()
    });
    let all_rex = computed(move || {
        let mut out = Vec::new();
        let hosts = desk.hosts();
        let multi_alton = hosts.len() > 1;
        for host in hosts {
            let Some(list) = host.rex_cache().with(|r| r.list.clone()) else { continue };
            let multi_host = multi_alton || list.hosts.len() > 1;
            for row in rex::group_sessions(&list) {
                out.push(ListedRex { host, row, multi_host });
            }
        }
        out
    });
    let blocked_rex = computed(move || {
        all_rex.with(|all| all.iter().filter(|item| item.row.is_blocked()).cloned().collect::<Vec<_>>())
    });
    let working_rex = computed(move || {
        all_rex.with(|all| {
            all.iter()
                .filter(|item| !item.row.is_blocked() && item.row.aggregate_state() == rex::RexRowState::Working)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let other_rex = computed(move || {
        all_rex.with(|all| {
            all.iter()
                .filter(|item| !item.row.is_blocked() && item.row.aggregate_state() != rex::RexRowState::Working)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let ready_rex = computed(move || -> Vec<(String, Host, RexHostDetail)> {
        let mut out = Vec::new();
        for host in desk.hosts() {
            let Some(list) = host.rex_cache().with(|r| r.list.clone()) else { continue };
            for detail in rex::idle_hosts(&list) {
                let key = format!("{}:{}", host.key(), detail.id);
                out.push((key, host, detail));
            }
        }
        out
    });
    let offline_rex = computed(move || -> Vec<(String, RexHostDetail)> {
        let mut out = Vec::new();
        for host in desk.hosts() {
            let Some(list) = host.rex_cache().with(|r| r.list.clone()) else { continue };
            for detail in rex::offline_hosts(&list) {
                let key = format!("{}:{}", host.key(), detail.id);
                out.push((key, detail));
            }
        }
        out
    });
    let rex_row = move |item: ReadSignal<ListedRex>, _: ReadSignal<usize>| {
        dynamic(move || {
            let known = item.get();
            untracked(|| {
                rex::sidebar_session_row(desk, known.host, rex_open, known.row, known.multi_host).into_element()
            })
        })
    };
    let held = move |holds: Holds| {
        move || all_sessions.with(|all| all.iter().filter(|listed| holds(desk, listed)).cloned().collect::<Vec<_>>())
    };
    let rows = move |holds: Holds| each(held(holds), Listed::key, listed_row(desk, open_row, rex_open));
    let begun = move |holds: Holds| {
        move || {
            let mut all = held(holds)();
            all.sort_by_key(|listed| std::cmp::Reverse(session_begun(&listed.session)));
            all
        }
    };
    let count = move |holds: Holds| move || held(holds)().len();
    let needs: Holds = |_, listed| needs_you(&listed.session);
    let pinned: Holds = |_, listed| in_pinned(&listed.session);
    let working: Holds = |_, listed| in_working(&listed.session);
    let done: Holds = |_, listed| in_done(&listed.session);
    let settled: Holds = |_, listed| in_settled(&listed.session);
    let blocked_rex_count = move || blocked_rex.with(Vec::len);
    let working_rex_count = move || working_rex.with(Vec::len);
    let other_rex_count = move || other_rex.with(Vec::len);
    let ready_rex_count = move || ready_rex.with(Vec::len);
    let settled_shown: Holds = |desk, listed| {
        let open = desk.settled_open().get() || listed.host.is_open(&listed.session.id);
        in_settled(&listed.session) && open
    };
    let show_all_done = signal(false);
    let show_all_settled = signal(false);
    let capped_rows = move |holds: Holds, show_all: Signal<bool>| {
        let items = move || {
            let all = held(holds)();
            if show_all.get() || all.len() <= INBOX_PAGE_CAP {
                all
            } else {
                all.into_iter().take(INBOX_PAGE_CAP).collect()
            }
        };
        let more = move || {
            let total = count(holds)();
            (!show_all.get() && total > INBOX_PAGE_CAP).then(|| total - INBOX_PAGE_CAP)
        };
        view().child(each(items, Listed::key, listed_row(desk, open_row, rex_open))).child(when(
            move || more().is_some(),
            move || {
                view().pt_1().items_center().child(
                    button(Variant::Default, Size::Sm, move || {
                        SharedString::from(format!("Show {} more", more().unwrap_or(0)))
                    })
                    .on_press(move || show_all.set(true)),
                )
            },
        ))
    };
    let start_new_rex = move || {
        let target_host = untracked(|| {
            desk.hosts()
                .into_iter()
                .find(|h| {
                    h.rex_cache().with_untracked(|r| {
                        r.list.as_ref().is_some_and(|l| l.hosts.iter().any(|rh| rh.state == RexHostState::Connected))
                    })
                })
                .or_else(|| desk.hosts().into_iter().find(|h| h.rex_shown()))
                .unwrap_or_else(|| desk.current())
        });
        rex_open.start_creating(desk, target_host);
    };
    let new_rex_btn = move || {
        let creating = move || rex_open.is_creating();
        let wash = || if is_desktop() && panes() { ink(Ink::SidebarAccent) } else { theme().muted };
        nsh_base::button()
            .size(px(22.0))
            .items_center()
            .justify_center()
            .rounded(|| corner(Corner::Small))
            .text_color(move || if creating() { theme().foreground } else { theme().muted_foreground })
            .transition_all()
            .duration(INSTANT)
            .ease_out()
            .hover(move |s| s.bg(wash).text_color(|| theme().foreground))
            .style_when(creating, move |s| s.bg(wash))
            .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
            .test_id("new-rex-pane")
            .accessibility_label(|| Some("New Rex session".into()))
            .on_press(start_new_rex)
            .child(hint_on(|| SharedString::from("New Rex session"), Placement::Bottom))
            .child(icon(Icon::Plus, 13.0))
    };
    let on_alton = move || rex_open.tab() == rex::SidebarTab::Alton;
    let on_rex = move || rex_open.tab() == rex::SidebarTab::Rex;
    let alton_groups = view()
        .gap_3()
        .child(when(
            move || count(needs)() > 0,
            move || group("Needs you", Tone::Attention, count(needs), None, rows(needs)),
        ))
        .child(when(
            move || count(pinned)() > 0,
            move || group("Pinned", Tone::Neutral, count(pinned), None, rows(pinned)),
        ))
        .child(when(
            move || count(working)() > 0,
            move || {
                group(
                    "Working",
                    Tone::Live,
                    count(working),
                    None,
                    each(begun(working), Listed::key, listed_row(desk, open_row, rex_open)),
                )
            },
        ))
        .child(when(
            move || count(done)() > 0,
            move || group("Done", Tone::Neutral, count(done), None, capped_rows(done, show_all_done)),
        ))
        .child(when(
            move || all_sessions.with(Vec::is_empty),
            move || label("No sessions yet", Type::Meta).px_3p5().py_2().text_color(|| theme().muted_foreground),
        ));
    let show_rex_other_group =
        move || !other_rex.with(Vec::is_empty) || (blocked_rex.with(Vec::is_empty) && working_rex.with(Vec::is_empty));
    let rex_groups = view()
        .gap_3()
        .child(when(
            move || blocked_rex_count() > 0,
            move || {
                group(
                    "Needs you",
                    Tone::Attention,
                    blocked_rex_count,
                    None,
                    each(move || blocked_rex.get(), ListedRex::key, rex_row),
                )
            },
        ))
        .child(when(
            move || working_rex_count() > 0,
            move || {
                group(
                    "Working",
                    Tone::Live,
                    working_rex_count,
                    None,
                    each(move || working_rex.get(), ListedRex::key, rex_row),
                )
            },
        ))
        .child(when(show_rex_other_group, move || {
            let quiet_empty = when(
                move || {
                    other_rex.with(Vec::is_empty) && ready_rex.with(Vec::is_empty) && offline_rex.with(Vec::is_empty)
                },
                move || label("No open sessions", Type::Meta).px_3p5().py_1().text_color(|| theme().muted_foreground),
            );
            let content = view().child(each(move || other_rex.get(), ListedRex::key, rex_row)).child(quiet_empty);
            let heading = move || {
                if blocked_rex.with(Vec::is_empty) && working_rex.with(Vec::is_empty) {
                    SharedString::from("Sessions")
                } else {
                    SharedString::from("Idle")
                }
            };
            group_with_action(heading, Tone::Neutral, other_rex_count, new_rex_btn(), None, content)
        }))
        .child(when(
            move || !show_rex_other_group(),
            move || {
                view().px_1().child(
                    icon_text_button(Variant::Ghost, Size::Sm, Icon::Plus, "New Rex session")
                        .w_full()
                        .justify_start()
                        .test_id("new-rex-pane")
                        .on_press(start_new_rex),
                )
            },
        ))
        .child(when(
            move || !ready_rex.with(Vec::is_empty),
            move || {
                let ready_list = each(
                    move || ready_rex.get(),
                    |(k, _, _)| k.clone(),
                    move |entry, _| {
                        dynamic(move || {
                            let (host, detail) = entry.with(|(_, host, detail)| (*host, detail.clone()));
                            untracked(|| rex::ready_host_row(desk, host, rex_open, detail).into_element())
                        })
                    },
                );
                group("Servers", Tone::Neutral, ready_rex_count, None, ready_list)
            },
        ))
        .child(when(
            move || !offline_rex.with(Vec::is_empty),
            move || {
                let offline_list = each(
                    move || offline_rex.get(),
                    |(k, _)| k.clone(),
                    move |entry, _| {
                        dynamic(move || {
                            let detail = entry.with(|(_, detail)| detail.clone());
                            untracked(|| rex::offline_host_row(desk, detail).into_element())
                        })
                    },
                );
                view().pt_1().px_1().gap_1().child(offline_list)
            },
        ));
    let groups = view()
        .child(view().style_when(move || !on_alton(), |s| s.hidden()).child(alton_groups))
        .child(view().style_when(move || !on_rex(), |s| s.hidden()).child(rex_groups));
    let folds = view().gap_3().child(when(
        move || on_alton() && count(settled)() > 0,
        move || {
            let open = move || desk.settled_open().get();
            fold(
                "Settled",
                count(settled),
                open,
                move || desk.settled_open().update(|open| *open = !*open),
                capped_rows(settled_shown, show_all_settled),
            )
        },
    ));
    let found = computed(move || desk.found());
    let found_rex = computed(move || {
        let query = desk.searching()?;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(all_rex.with(|all| {
            all.iter().filter(|item| rex::matches_session_query(&item.row, trimmed)).cloned().collect::<Vec<_>>()
        }))
    });
    let looking = move || found.with(Option::is_some);
    let matches = move || {
        found.with(|found| found.as_ref().map_or(0, Vec::len))
            + found_rex.with(|found| found.as_ref().map_or(0, Vec::len))
    };
    let results = move || {
        let session_rows =
            each(move || found.get().unwrap_or_default(), Listed::key, listed_row(desk, open_row, rex_open));
        let rex_rows = each(move || found_rex.get().unwrap_or_default(), ListedRex::key, rex_row);
        let content = view().child(session_rows).child(rex_rows);
        group("Found", Tone::Neutral, matches, Some("No session matches"), content)
    };
    let groups =
        view().child(view().gap_3().style_when(looking, |s| s.hidden()).child(groups)).child(when(looking, results));
    let folds = view().style_when(looking, |s| s.hidden()).child(folds);
    (groups, folds)
}

/// Whether a session is listed under Needs you.
pub(super) fn needs_you(session: &SessionSummary) -> bool {
    shown_state(session) == SessionState::Waiting
}

/// Whether a session is active above the Settled fold (Needs you, Pinned, Working, or Done).
pub(super) fn is_active_alton(session: &SessionSummary) -> bool {
    needs_you(session) || in_pinned(session) || in_working(session) || in_done(session)
}

/// Whether a session is working (used by Glance and the inbox).
pub(super) fn at_work(session: &SessionSummary) -> bool {
    shown_state(session) == SessionState::Running && !session.archived
}

/// Whether a session is listed under Pinned (above Working; Needs you still promotes it).
fn in_pinned(session: &SessionSummary) -> bool {
    session.pinned && !session.archived && !needs_you(session)
}

/// Whether a session is listed under Working in the inbox.
fn in_working(session: &SessionSummary) -> bool {
    at_work(session) && !session.pinned
}

/// Whether a session is listed under Done in the inbox.
fn in_done(session: &SessionSummary) -> bool {
    resting(session) && !session.settled && !session.archived && !session.pinned
}

/// Whether a session is listed under Settled in the inbox.
fn in_settled(session: &SessionSummary) -> bool {
    resting(session) && session.settled && !session.archived && !session.pinned
}

fn listed(
    desk: Desk,
    host: Host,
    id: SessionId,
    open_row: Signal<Option<String>>,
    rex_open: rex::Open,
) -> impl IntoElement {
    let key = untracked(|| row_key(host, &id));
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    // A press outside the Line puts a touch screen's keyboard away, this one too.
    let open = move || {
        if !is_desktop() {
            dismiss_keyboard();
        }
        rex_open.set_tab(rex::SidebarTab::Alton);
        desk.open_on(&host, &id());
    };
    let swipes = RowSwipes {
        open_row,
        leading: Rc::new(move || {
            let session = of();
            if session.archived {
                Some(SwipeAct {
                    key: RESTORE,
                    label: "Bring back",
                    glyph: Icon::Rewind,
                    tone: SwipeTone::Success,
                    on_press: Rc::new(move || host.command(Call::Archive { session: id(), archived: false })),
                })
            } else if ended(&session) && !session.settled {
                Some(SwipeAct {
                    key: SETTLE,
                    label: "Settle",
                    glyph: Icon::Settle,
                    tone: SwipeTone::Success,
                    on_press: Rc::new(move || host.command(Call::Settle { session: id() })),
                })
            } else {
                None
            }
        }),
        trailing: Rc::new(move || {
            let session = of();
            if session.archived {
                return Vec::new();
            }
            let muted = desk.is_muted(&host, &session.id);
            let can_beside = crate::ui::panes()
                && !(desk.current() == host && host.is_open(&session.id))
                && !desk.stage().is_beside(&host, &session.id);
            let mut items = Vec::new();
            if can_beside {
                items.push(SwipeAct {
                    key: BESIDE,
                    label: "Beside",
                    glyph: Icon::SideBySide,
                    tone: SwipeTone::Neutral,
                    on_press: Rc::new(move || desk.stage().open_beside(untracked(|| desk.current()), &host, &id())),
                });
            }
            items.push(SwipeAct {
                key: if muted { UNMUTE } else { MUTE },
                label: if muted { "Unmute" } else { "Mute" },
                glyph: Icon::BellOff,
                tone: SwipeTone::Attention,
                on_press: Rc::new(move || desk.toggle_mute(&host, &id())),
            });
            if ended(&session) {
                items.push(SwipeAct {
                    key: ARCHIVE,
                    label: "Archive",
                    glyph: Icon::Archive,
                    tone: SwipeTone::Danger,
                    on_press: Rc::new(move || host.command(Call::Archive { session: id(), archived: true })),
                });
            }
            items
        }),
    };
    let row = SessionRow(face(desk, host, of)).listed_with_swipes(
        &key,
        move || host.is_open(&id()),
        open,
        move || host.command(Call::Settle { session: id() }),
        Some(swipes),
    );
    acted_on(desk, host, id, row)
}

/// A session's row or tile, `shown`, with what can be done to the session from its menu.
pub(super) fn acted_on(
    desk: Desk,
    host: Host,
    id: impl Fn() -> SessionId + Copy + 'static,
    shown: impl IntoElement + 'static,
) -> impl IntoElement {
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let act = move |key: &'static str| {
        let session = id();
        match key {
            BESIDE => desk.stage().open_beside(untracked(|| desk.current()), &host, &session),
            PIN => host.command(Call::Pin { session, pinned: true }),
            UNPIN => host.command(Call::Pin { session, pinned: false }),
            SETTLE => host.command(Call::Settle { session }),
            ARCHIVE => host.command(Call::Archive { session, archived: true }),
            RESTORE => host.command(Call::Archive { session, archived: false }),
            MUTE | UNMUTE => desk.toggle_mute(&host, &session),
            _ => {}
        }
    };
    offering(
        shown,
        move || {
            let session = of();
            let muted = desk.is_muted(&host, &session.id);
            let can_beside = crate::ui::panes()
                && !(desk.current() == host && host.is_open(&session.id))
                && !desk.stage().is_beside(&host, &session.id);
            acts(&session, muted, can_beside)
        },
        act,
    )
}

/// What UI tests and assistive tools know a session's row by: `session-w4`, and one on another
/// computer `session-w4-on-the-studio-pc`, as words name sessions (`w4 on The studio PC`).
fn row_key(host: Host, id: &SessionId) -> String {
    if !host.elsewhere() {
        return format!("session-{}", id.0);
    }
    let computer = host.computer_name().to_lowercase();
    let words: Vec<&str> = computer.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    format!("session-{}-on-{}", id.0, words.join("-"))
}

const BESIDE: &str = "beside";
const PIN: &str = "pin";
const UNPIN: &str = "unpin";
const SETTLE: &str = "settle";
const ARCHIVE: &str = "archive";
const RESTORE: &str = "restore";
const MUTE: &str = "mute";
const UNMUTE: &str = "unmute";

fn acts(session: &SessionSummary, muted: bool, can_beside: bool) -> Vec<Act> {
    let act = |key, name, symbol| Act { key, name, symbol };
    let archive = act(ARCHIVE, "Archive", "archivebox");
    let mut items = Vec::new();
    if can_beside && !session.archived {
        items.push(act(BESIDE, "Open beside", "rectangle.split.2x1"));
    }
    if !session.archived && session.role.is_none() {
        items.push(if session.pinned { act(UNPIN, "Unpin", "pin.slash") } else { act(PIN, "Pin", "pin") });
    }
    match (session.archived, ended(session), session.settled) {
        (true, ..) => items.push(act(RESTORE, "Bring back", "arrow.uturn.backward")),
        (false, true, false) => items.extend([act(SETTLE, "Settle", "checkmark.circle"), archive]),
        (false, true, true) => items.push(archive),
        (false, false, _) => {}
    }
    if !session.archived {
        items.push(if muted { act(UNMUTE, "Unmute", "bell") } else { act(MUTE, "Mute", "bell.slash") });
    }
    items
}

fn listed_row(
    desk: Desk,
    open_row: Signal<Option<String>>,
    rex_open: rex::Open,
) -> impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy {
    move |row, _| {
        row.with_untracked(|known| {
            listed(desk, known.host, known.session.id.clone(), open_row, rex_open).into_element()
        })
    }
}

fn session_agents(session: &SessionSummary) -> Vec<SharedString> {
    if !session.agents.is_empty() {
        return session.agents.iter().cloned().map(SharedString::from).collect();
    }
    if session.agent.is_empty() { Vec::new() } else { vec![SharedString::from(session.agent.clone())] }
}

fn session_origin(asker: &alton_proto::Asker, host_name: &str) -> Origin {
    let id = SharedString::from(asker.session.0.clone());
    let on = asker.on.trim();
    let spoken = if on.is_empty() || on.eq_ignore_ascii_case(host_name.trim()) {
        format!("from {}", asker.session.0)
    } else {
        format!("from {} on {on}", asker.session.0)
    };
    Origin { id, spoken: spoken.into() }
}

pub(super) fn face(
    desk: Desk,
    host: Host,
    of: impl Fn() -> SessionSummary + Copy + 'static,
) -> impl Fn() -> Face + Copy {
    move || {
        let session = of();
        let muted = desk.is_muted(&host, &session.id);
        let computer = host.computer_name();
        let from = session.from.as_ref().map(|asker| session_origin(asker, &computer));
        Face {
            state: shown_state(&session),
            folders: session.projects.iter().cloned().map(SharedString::from).collect(),
            id: session.id.0.clone().into(),
            worktree_branch: session.worktree_branch.clone().filter(|b| !b.is_empty()).map(SharedString::from),
            from,
            title: session.title.clone().into(),
            computer,
            agents: session_agents(&session),
            when: when_line(&session, host.now_ms()),
            settles: acts(&session, muted, false).iter().any(|act| act.key == SETTLE),
            recedes: !session.pinned && resting(&session) && (session.settled || session.archived),
            holds: session.claims.iter().map(|claim| claim.what.as_str()).collect::<Vec<_>>().join(", ").into(),
            muted,
            pinned: session.pinned,
            beside: desk.stage().is_beside(&host, &session.id),
        }
    }
}

/// What a row says of a session's time: how long its turn has run, that it needs the person, or
/// how long ago it finished.
pub(super) fn when_line(session: &SessionSummary, now_ms: f64) -> SharedString {
    match shown_state(session) {
        SessionState::Waiting => "Needs you".into(),
        SessionState::Running if ended(session) => "In the background".into(),
        SessionState::Running if session.since_ms == 0 => SharedString::default(),
        SessionState::Running => brief(now_ms, session.since_ms).into(),
        SessionState::Stopped if session.paused.is_some() => {
            format!("Waits for {}", session.paused.as_ref().map_or("", |paused| paused.name.as_str())).into()
        }
        SessionState::Done | SessionState::Stopped => brief(now_ms, session.updated_ms).into(),
    }
}

/// How the list shows a session: one whose turn ended and that offers the person something to say
/// yes or no to waits for them, as one that asks does, until they settle or archive it; one whose
/// agent left something running in the background still works.
pub(super) fn shown_state(session: &SessionSummary) -> SessionState {
    let put_away = session.settled || session.archived;
    match session.state {
        SessionState::Done | SessionState::Stopped if offers(session) && !put_away => SessionState::Waiting,
        SessionState::Done | SessionState::Stopped if timeline::in_background(session) > 0 => SessionState::Running,
        state => state,
    }
}

/// Whether a session offers what waits on the person's yes or no: to watch the CI of its push, to
/// open a pull request for its branch, or what the watch on its pull request found, such as checks
/// to fix or a merge to confirm.
fn offers(session: &SessionSummary) -> bool {
    let pushed = session.ci.as_ref().is_some_and(|ci| matches!(ci.state, CiState::Offered | CiState::PrOffered));
    let watched = session.pr_watch.as_ref().and_then(|watch| watch.pending_offer.as_ref());
    pushed || watched.is_some_and(|offer| !matches!(offer, PrOffer::Unknown))
}

/// What stands for a session its computer no longer lists, while its row or its open view goes:
/// stopped and settled, with nothing in it.
pub(super) fn gone(id: &SessionId) -> SessionSummary {
    SessionSummary {
        pinned: false,
        context_usage: None,
        id: id.clone(),
        title: String::new(),
        asked: None,
        projects: Vec::new(),
        state: SessionState::Stopped,
        says: String::new(),
        updated_ms: 0,
        settled: true,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 0,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_how_long_a_turn_has_run_and_how_long_ago_it_ended() {
        let now = 1_000_000_000.0;
        let since = |minutes: f64| (now - minutes * 60_000.0) as u64;
        let of = |state, since_ms, updated_ms| SessionSummary {
            state,
            since_ms,
            updated_ms,
            ..gone(&SessionId("w1".into()))
        };
        assert_eq!(when_line(&of(SessionState::Running, since(0.5), 0), now), "now");
        assert_eq!(when_line(&of(SessionState::Running, since(12.0), 0), now), "12m");
        assert_eq!(when_line(&of(SessionState::Running, since(95.0), 0), now), "1h");
        assert_eq!(when_line(&of(SessionState::Running, 0, 0), now), "");
        assert_eq!(when_line(&of(SessionState::Waiting, since(5.0), 0), now), "Needs you");
        assert_eq!(when_line(&of(SessionState::Done, 0, since(3.0 * 24.0 * 60.0)), now), "3d");
        let task = alton_proto::Task {
            id: "t1".into(),
            name: "dev server".into(),
            kind: String::new(),
            state: alton_proto::TaskState::Running,
            says: String::new(),
            since_ms: 0,
            ended_ms: 0,
            can_stop: true,
        };
        let serving = SessionSummary { tasks: vec![task], ..of(SessionState::Done, 0, since(3.0)) };
        assert_eq!(when_line(&serving, now), "In the background");
    }

    #[test]
    fn a_session_that_offers_what_follows_its_push_needs_you_until_it_is_put_away() {
        let pushed = |state| alton_proto::Ci {
            state,
            branch: "main".into(),
            commit: "abc1234".into(),
            failed: Vec::new(),
            url: String::new(),
            since_ms: 0,
            pr: None,
        };
        let watched = |offer| alton_proto::PrWatchState { number: 7, pending_offer: Some(offer), ..Default::default() };
        let ended = SessionSummary { state: SessionState::Done, settled: false, ..gone(&SessionId("w1".into())) };
        let merge = PrOffer::ReadyToMerge { pr: 7, head_sha: "abc1234".into() };
        let offering = [
            SessionSummary { ci: Some(pushed(CiState::Offered)), ..ended.clone() },
            SessionSummary { ci: Some(pushed(CiState::PrOffered)), ..ended.clone() },
            SessionSummary { pr_watch: Some(watched(merge)), ..ended.clone() },
        ];
        for session in &offering {
            assert_eq!(shown_state(session), SessionState::Waiting, "{:?} waits on the person", session.ci);
            assert_eq!(when_line(session, 0.0), "Needs you");
            assert!(!resting(session), "it is not listed under Done");
        }
        let resting_still = [
            SessionSummary { ci: Some(pushed(CiState::Passed)), ..ended.clone() },
            SessionSummary { pr_watch: Some(watched(PrOffer::Unknown)), ..ended.clone() },
            SessionSummary { settled: true, ..offering[0].clone() },
            SessionSummary { archived: true, ..offering[2].clone() },
        ];
        for session in &resting_still {
            assert_eq!(shown_state(session), SessionState::Done, "settled: {}", session.settled);
        }
        let running = SessionSummary { state: SessionState::Running, ..offering[2].clone() };
        assert_eq!(shown_state(&running), SessionState::Running, "while a turn runs, it works");
    }

    #[test]
    fn a_session_whose_agent_cannot_work_says_it_waits_for_it() {
        let paused =
            alton_proto::Paused { agent: "claude-agent-acp".into(), name: "Claude Code".into(), ..Default::default() };
        let waits = SessionSummary { paused: Some(paused), ..gone(&SessionId("w1".into())) };
        assert_eq!(when_line(&waits, 0.0), "Waits for Claude Code");
    }

    #[test]
    fn a_clock_that_runs_behind_the_hosts_still_says_now() {
        assert_eq!(brief(1_000.0, 90_000), "now");
    }

    #[test]
    fn non_archived_sessions_offer_pin_and_mute_actions() {
        let done = SessionSummary { state: SessionState::Done, settled: false, ..gone(&SessionId("w1".into())) };
        let keys =
            |muted, can_beside| acts(&done, muted, can_beside).into_iter().map(|act| act.key).collect::<Vec<_>>();
        assert_eq!(keys(false, false), vec![PIN, SETTLE, ARCHIVE, MUTE]);
        assert_eq!(keys(true, false), vec![PIN, SETTLE, ARCHIVE, UNMUTE]);
        assert_eq!(keys(false, true), vec![BESIDE, PIN, SETTLE, ARCHIVE, MUTE]);
        let pinned = SessionSummary { pinned: true, ..done.clone() };
        assert_eq!(
            acts(&pinned, false, false).into_iter().map(|act| act.key).collect::<Vec<_>>(),
            vec![UNPIN, SETTLE, ARCHIVE, MUTE]
        );
        let sidecar = SessionSummary {
            role: Some(alton_proto::SessionSidecar {
                agent_id: "codex-acp".into(),
                handle: "codex".into(),
                label: "Codex".into(),
                parent: SessionId("w0".into()),
                access: alton_proto::SidecarAccess::ReadOnly,
                model: None,
            }),
            ..done.clone()
        };
        assert!(!acts(&sidecar, false, false).iter().any(|act| act.key == PIN), "a sidecar cannot be pinned");
        let archived = SessionSummary { archived: true, ..done };
        let archived_keys: Vec<_> = acts(&archived, false, true).into_iter().map(|act| act.key).collect();
        assert_eq!(archived_keys, vec![RESTORE]);
    }

    #[test]
    fn pinned_sessions_stay_in_pinned_unless_waiting_or_archived() {
        let base = |state, settled, pinned| SessionSummary { state, settled, pinned, ..gone(&SessionId("w1".into())) };
        let pinned_running = base(SessionState::Running, false, true);
        assert!(in_pinned(&pinned_running));
        assert!(!in_working(&pinned_running));
        assert!(at_work(&pinned_running), "Glance still sees pinned running sessions as working");

        let pinned_done = base(SessionState::Done, false, true);
        assert!(in_pinned(&pinned_done));
        assert!(!in_done(&pinned_done));

        let pinned_settled = base(SessionState::Done, true, true);
        assert!(in_pinned(&pinned_settled));
        assert!(!in_settled(&pinned_settled));

        let pinned_waiting = base(SessionState::Waiting, false, true);
        assert!(needs_you(&pinned_waiting), "a waiting pinned session promotes to Needs you");
        assert!(!in_pinned(&pinned_waiting));

        let archived_pinned = SessionSummary { archived: true, ..pinned_done };
        assert!(!in_pinned(&archived_pinned));
    }
}
