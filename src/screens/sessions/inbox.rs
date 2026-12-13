//! The list of sessions beside or under the open one: the group each is listed in (it needs the
//! person, it is pinned, it works, it is done or settled), and the row that shows it, with what can
//! be done to it from there.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    hash::Hash,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use alton_proto::{Call, CiState, PrOffer, RexHostDetail, SessionId, SessionState, SessionSummary};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    super::panels::rex,
    chrome::{any_rex_shown, start_new_rex},
};
use crate::{
    desk::{Desk, Listed, begun as session_begun},
    host::Host,
    timeline::{self, brief},
    ui::{
        Act, Corner, Face, INSTANT, Icon, Ink, Origin, RowSwipes, SessionRow, Size, SwipeAct, SwipeTone, Tone, Type,
        Variant, button, corner, fold, fold_with_action, group, hint_on, icon, ink, label, offering, panes,
    },
};

const INBOX_PAGE_CAP: usize = 60;
/// Maximum number of visible sessions proactively synced per host. Kept well below `alton-client`'s
/// `MAX_WATCHED` (96) so explicitly opened sessions, Glance tiles, and Beside sessions never cause
/// watch-eviction thrashing against the inbox set.
const VISIBLE_SYNC_CAP: usize = 48;
/// Maximum number of search matches proactively synced per host after the user pauses typing.
const SEARCH_SYNC_CAP: usize = 16;
const SEARCH_SYNC_DEBOUNCE: Duration = Duration::from_millis(200);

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
}

impl ListedRex {
    fn key(&self) -> (String, String, String) {
        (self.host.key().to_string(), self.row.host_id.clone(), self.row.session_id.clone())
    }
}

#[derive(Clone, PartialEq)]
struct ListedRexServer {
    key: String,
    host: Host,
    group: rex::RexServerGroup,
}

pub(super) fn inbox(desk: Desk, rex_open: rex::Open) -> (impl IntoElement, impl IntoElement) {
    let open_row: Signal<Option<String>> = signal(None);
    let all_sessions = computed(move || {
        desk.sessions().into_iter().filter(|listed| listed.session.role.is_none()).collect::<Vec<_>>()
    });
    let all_rex = computed(move || {
        let mut out = Vec::new();
        for host in desk.hosts() {
            let Some(list) = host.rex_cache().with(|r| r.list.clone()) else { continue };
            for row in rex::group_sessions(&list) {
                out.push(ListedRex { host, row });
            }
        }
        out
    });
    let needs_rex = computed(move || {
        all_rex.with(|all| {
            all.iter()
                .filter(|item| rex_open.effective_session_state(item.host, &item.row).is_attention())
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let working_rex = computed(move || {
        all_rex.with(|all| {
            all.iter()
                .filter(|item| rex_open.effective_session_state(item.host, &item.row) == rex::RexRowState::Working)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let done_rex = computed(move || {
        all_rex.with(|all| {
            all.iter()
                .filter(|item| rex_open.effective_session_state(item.host, &item.row) == rex::RexRowState::Done)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let idle_rex = computed(move || {
        all_rex.with(|all| {
            all.iter()
                .filter(|item| rex_open.effective_session_state(item.host, &item.row) == rex::RexRowState::Idle)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let rex_servers = computed(move || -> Vec<ListedRexServer> {
        let mut out = Vec::new();
        for host in desk.hosts() {
            let Some(list) = host.rex_cache().with(|r| r.list.clone()) else { continue };
            for server in rex::group_servers(&list) {
                let key = format!("{}:{}", host.key(), server.detail.id);
                out.push(ListedRexServer { key, host, group: server });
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
    let rex_row = move |show_server: bool| {
        move |item: ReadSignal<ListedRex>, _: ReadSignal<usize>| {
            dynamic(move || {
                let known = item.get();
                untracked(|| {
                    rex::sidebar_session_row(desk, known.host, rex_open, known.row, show_server).into_element()
                })
            })
        }
    };
    let held = move |holds: Holds| {
        move || all_sessions.with(|all| all.iter().filter(|listed| holds(desk, listed)).cloned().collect::<Vec<_>>())
    };
    let rows = move |holds: Holds| each(held(holds), Listed::key, listed_row(desk, open_row));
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
    let needs_rex_count = move || needs_rex.with(Vec::len);
    let working_rex_count = move || working_rex.with(Vec::len);
    let done_rex_count = move || done_rex.with(Vec::len);
    let idle_rex_count = move || idle_rex.with(Vec::len);
    let needs_total = move || count(needs)() + needs_rex_count();
    let working_total = move || count(working)() + working_rex_count();
    let done_total = move || count(done)() + done_rex_count();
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
        view().child(each(items, Listed::key, listed_row(desk, open_row))).child(when(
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
            .on_press(move || start_new_rex(desk, rex_open))
            .child(hint_on(|| SharedString::from("New Rex session"), Placement::Bottom))
            .child(icon(Icon::Plus, 13.0))
    };
    let rex_section = when(
        move || any_rex_shown(desk),
        move || {
            let idle_open = move || rex_open.idle_open();
            let rex_body = when(idle_open, move || {
                let server_sections = each(
                    move || rex_servers.get(),
                    |entry| entry.key.clone(),
                    move |entry, _| {
                        let server_idle = computed(move || {
                            entry.with(|srv| {
                                srv.group
                                    .sessions
                                    .iter()
                                    .filter(|row| {
                                        rex_open.effective_session_state(srv.host, row) == rex::RexRowState::Idle
                                    })
                                    .cloned()
                                    .map(|row| ListedRex { host: srv.host, row })
                                    .collect::<Vec<_>>()
                            })
                        });
                        let header = dynamic(move || {
                            let (host, detail, blocked_count) =
                                entry.with(|srv| (srv.host, srv.group.detail.clone(), srv.group.blocked_count));
                            let visible_sessions = server_idle.with(Vec::len);
                            untracked(|| {
                                rex::server_section_header(
                                    desk,
                                    host,
                                    rex_open,
                                    detail,
                                    visible_sessions,
                                    blocked_count,
                                )
                            })
                        });
                        view().gap_0p5().child(header).child(each(
                            move || server_idle.get(),
                            ListedRex::key,
                            rex_row(false),
                        ))
                    },
                );
                let offline_list = when(
                    move || !offline_rex.with(Vec::is_empty),
                    move || {
                        let divider = when(
                            move || !rex_servers.with(Vec::is_empty),
                            move || view().h(px(1.0)).mx_2p5().mb_1().bg(|| theme().border.opacity(0.7)),
                        );
                        let items = each(
                            move || offline_rex.get(),
                            |(k, _)| k.clone(),
                            move |entry, _| {
                                dynamic(move || {
                                    let detail = entry.with(|(_, detail)| detail.clone());
                                    untracked(|| rex::offline_host_row(desk, detail).into_element())
                                })
                            },
                        );
                        view().gap_0p5().child(divider).child(items)
                    },
                );
                let quiet_empty = when(
                    move || rex_servers.with(Vec::is_empty) && offline_rex.with(Vec::is_empty),
                    move || {
                        label("No Rex servers connected", Type::Meta)
                            .px_3p5()
                            .py_1()
                            .text_color(|| theme().muted_foreground)
                    },
                );
                view().gap_2().child(server_sections).child(offline_list).child(quiet_empty)
            });
            fold_with_action("Rex", idle_rex_count, idle_open, move || rex_open.toggle_idle(), new_rex_btn(), rex_body)
        },
    );
    let groups = view()
        .gap_3()
        .child(when(
            move || needs_total() > 0,
            move || {
                let body =
                    view().child(rows(needs)).child(each(move || needs_rex.get(), ListedRex::key, rex_row(true)));
                group("Needs you", Tone::Attention, needs_total, None, body)
            },
        ))
        .child(when(
            move || count(pinned)() > 0,
            move || group("Pinned", Tone::Neutral, count(pinned), None, rows(pinned)),
        ))
        .child(when(
            move || working_total() > 0,
            move || {
                let body = view().child(each(begun(working), Listed::key, listed_row(desk, open_row))).child(each(
                    move || working_rex.get(),
                    ListedRex::key,
                    rex_row(true),
                ));
                group("Working", Tone::Live, working_total, None, body)
            },
        ))
        .child(when(
            move || done_total() > 0,
            move || {
                let body = view().child(capped_rows(done, show_all_done)).child(each(
                    move || done_rex.get(),
                    ListedRex::key,
                    rex_row(true),
                ));
                group("Done", Tone::Neutral, done_total, None, body)
            },
        ))
        .child(rex_section)
        .child(when(
            move || all_sessions.with(Vec::is_empty) && !any_rex_shown(desk),
            move || label("No sessions yet", Type::Meta).px_3p5().py_2().text_color(|| theme().muted_foreground),
        ));
    let folds = view().gap_3().child(when(
        move || count(settled)() > 0,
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
        let session_rows = each(move || found.get().unwrap_or_default(), Listed::key, listed_row(desk, open_row));
        let rex_rows = each(move || found_rex.get().unwrap_or_default(), ListedRex::key, rex_row(true));
        let content = view().child(session_rows).child(rex_rows);
        group("Found", Tone::Neutral, matches, Some("No session matches"), content)
    };
    let groups =
        view().child(view().gap_3().style_when(looking, |s| s.hidden()).child(groups)).child(when(looking, results));
    let folds = view().style_when(looking, |s| s.hidden()).child(folds);

    // Proactively sync visible sessions across all hosts so opening any listed session renders its
    // full latest timeline immediately instead of flashing an empty response while loading.
    let debounced_found: Signal<Option<Vec<(PathBuf, SessionId)>>> = signal(None);
    let search_sync_gen = Rc::new(Cell::new(0u64));
    effect(move || {
        let next = found.with(|list| list.as_ref().map(|items| items.iter().map(Listed::key).collect::<Vec<_>>()));
        let epoch = search_sync_gen.get().wrapping_add(1);
        search_sync_gen.set(epoch);
        match next {
            None => debounced_found.set(None),
            Some(keys) => {
                let gen_ref = Rc::clone(&search_sync_gen);
                drop(spawn(async move {
                    timer(SEARCH_SYNC_DEBOUNCE).await;
                    if gen_ref.get() == epoch {
                        let _ = debounced_found.try_set(Some(keys));
                    }
                }));
            }
        }
    });
    let sync_targets = computed(move || {
        let all = desk.sessions();
        let mut open_ids: Vec<(PathBuf, SessionId)> = Vec::new();
        let current = desk.current();
        if let Some(open) = current.open_session() {
            open_ids.push((current.place().home().clone(), open.id));
        }
        if let Some((beside_host, beside_id)) = desk.stage().beside() {
            open_ids.push((beside_host.place().home().clone(), beside_id));
        }
        let settled_visible = desk.settled_open().get() && !looking();
        let found_keys = debounced_found.get();
        let pairs: Vec<(PathBuf, &SessionSummary)> =
            all.iter().map(|listed| (listed.host.place().home().clone(), &listed.session)).collect();
        visible_sessions_to_sync(
            &pairs,
            &open_ids,
            settled_visible,
            show_all_done.get(),
            show_all_settled.get(),
            found_keys.as_deref(),
            VISIBLE_SYNC_CAP,
        )
    });
    effect(move || {
        let targets = sync_targets.get();
        untracked(|| {
            let hosts = desk.hosts();
            for (home, id) in targets {
                if let Some(host) = hosts.iter().find(|h| *h.place().home() == home) {
                    host.follow(&id);
                }
            }
        });
    });

    (groups, folds)
}

/// Selects the ordered list of `(host, session_id)` pairs that should be proactively watched so
/// every visible session in the sidebar is already synced before the user opens it.
///
/// Priority per host (up to `per_host_cap` per host):
/// 1. Currently open and Beside sessions, plus their non-archived sidecars
/// 2. Needs you
/// 3. Working (newest begun first, matching the UI)
/// 4. Pinned
/// 5. Search results (when searching, up to `SEARCH_SYNC_CAP` per host)
/// 6. Visible Done sessions
/// 7. Visible Settled sessions (only when the Settled fold is expanded and not searching)
fn visible_sessions_to_sync<K: Clone + Eq + Hash>(
    sessions: &[(K, &SessionSummary)],
    open_ids: &[(K, SessionId)],
    settled_visible: bool,
    show_all_done: bool,
    show_all_settled: bool,
    found: Option<&[(K, SessionId)]>,
    per_host_cap: usize,
) -> Vec<(K, SessionId)> {
    let mut out: Vec<(K, SessionId)> = Vec::new();
    let mut seen: HashSet<(K, SessionId)> = HashSet::new();
    let mut per_host: HashMap<K, usize> = HashMap::new();
    let mut push = |host: &K, id: &SessionId| -> bool {
        let count = per_host.entry(host.clone()).or_insert(0);
        if *count >= per_host_cap {
            return false;
        }
        let key = (host.clone(), id.clone());
        if seen.insert(key.clone()) {
            *count += 1;
            out.push(key);
            true
        } else {
            false
        }
    };

    // 1. Open and Beside sessions + their non-archived sidecars.
    for (host, id) in open_ids {
        push(host, id);
    }
    for (host, session) in sessions {
        if !session.archived
            && let Some(role) = &session.role
            && open_ids.iter().any(|(open_host, open_id)| open_host == host && *open_id == role.parent)
        {
            push(host, &session.id);
        }
    }

    // 2. Needs you.
    for (host, session) in sessions {
        if session.role.is_none() && needs_you(session) {
            push(host, &session.id);
        }
    }

    // 3. Working (newest begun first).
    let mut working: Vec<&(K, &SessionSummary)> =
        sessions.iter().filter(|(_, session)| session.role.is_none() && in_working(session)).collect();
    working.sort_by_key(|(_, session)| std::cmp::Reverse(session_begun(session)));
    for (host, session) in working {
        push(host, &session.id);
    }

    // 4. Pinned.
    for (host, session) in sessions {
        if session.role.is_none() && in_pinned(session) {
            push(host, &session.id);
        }
    }

    // 5. Search results (when searching), capped per host.
    if let Some(matches) = found {
        let mut search_per_host: HashMap<K, usize> = HashMap::new();
        for (host, id) in matches {
            let used = search_per_host.entry(host.clone()).or_insert(0);
            if *used >= SEARCH_SYNC_CAP {
                continue;
            }
            if push(host, id) {
                *used += 1;
            }
        }
    }

    // 6. Visible Done sessions.
    let done_limit = if show_all_done { usize::MAX } else { INBOX_PAGE_CAP };
    for (host, session) in sessions.iter().filter(|(_, s)| s.role.is_none() && in_done(s)).take(done_limit) {
        push(host, &session.id);
    }

    // 7. Visible Settled sessions (only when expanded and not searching).
    if settled_visible && found.is_none() {
        let settled_limit = if show_all_settled { usize::MAX } else { INBOX_PAGE_CAP };
        for (host, session) in sessions.iter().filter(|(_, s)| s.role.is_none() && in_settled(s)).take(settled_limit) {
            push(host, &session.id);
        }
    }

    out
}

/// Whether a session is listed under Needs you.
pub(super) fn needs_you(session: &SessionSummary) -> bool {
    shown_state(session) == SessionState::Waiting
}

/// Whether a session is active above the Settled fold (Needs you, Pinned, Working, or Done).
#[cfg(test)]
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

fn listed(desk: Desk, host: Host, id: SessionId, open_row: Signal<Option<String>>) -> impl IntoElement {
    let key = untracked(|| row_key(host, &id));
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    // A press outside the Line puts a touch screen's keyboard away, this one too.
    let open = move || {
        if !is_desktop() {
            dismiss_keyboard();
        }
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
) -> impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy {
    move |row, _| {
        row.with_untracked(|known| listed(desk, known.host, known.session.id.clone(), open_row).into_element())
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

    #[test]
    fn visible_sessions_to_sync_skips_collapsed_settled_prioritizes_active_and_caps_per_host() {
        let mk = |id: &str, state: SessionState, settled: bool, pinned: bool, created_ms: u64| SessionSummary {
            state,
            settled,
            pinned,
            created_ms,
            ..gone(&SessionId(id.into()))
        };
        let waiting = mk("w-wait", SessionState::Waiting, false, false, 10);
        let work_old = mk("w-work-old", SessionState::Running, false, false, 20);
        let work_new = mk("w-work-new", SessionState::Running, false, false, 50);
        let pinned = mk("w-pin", SessionState::Done, false, true, 15);
        let done_mac = mk("w-done-mac", SessionState::Done, false, false, 30);
        let done_pc = mk("w199", SessionState::Done, false, false, 40);
        let settled_pc = mk("w-settled", SessionState::Done, true, false, 5);
        let sidecar = SessionSummary {
            role: Some(alton_proto::SessionSidecar {
                agent_id: "codex-acp".into(),
                handle: "codex".into(),
                label: "Codex".into(),
                parent: SessionId("w-work-new".into()),
                access: alton_proto::SidecarAccess::ReadOnly,
                model: None,
            }),
            ..mk("w-sidecar", SessionState::Done, false, false, 51)
        };
        let sessions = vec![
            ("mac", &done_mac),
            ("pc", &settled_pc),
            ("pc", &done_pc),
            ("mac", &work_old),
            ("mac", &pinned),
            ("mac", &waiting),
            ("mac", &work_new),
            ("mac", &sidecar),
        ];
        let open = vec![("mac", SessionId("w-work-new".into()))];

        // Settled collapsed: synced in strict priority order, settled skipped, remote pc done included.
        let collapsed = visible_sessions_to_sync(&sessions, &open, false, false, false, None, 48);
        let ids: Vec<(&str, &str)> = collapsed.iter().map(|(h, id)| (*h, id.0.as_str())).collect();
        assert_eq!(
            ids,
            vec![
                ("mac", "w-work-new"),
                ("mac", "w-sidecar"),
                ("mac", "w-wait"),
                ("mac", "w-work-old"),
                ("mac", "w-pin"),
                ("mac", "w-done-mac"),
                ("pc", "w199"),
            ]
        );

        // Settled expanded: settled session is now included.
        let expanded = visible_sessions_to_sync(&sessions, &open, true, false, false, None, 48);
        assert!(expanded.iter().any(|(h, id)| *h == "pc" && id.0 == "w-settled"));

        // Search results take priority over Done even when Done is crowded and Settled is collapsed.
        let found = vec![("pc", SessionId("w-settled".into()))];
        let searched = visible_sessions_to_sync(&sessions, &open, false, false, false, Some(&found), 2);
        let pc_ids: Vec<&str> = searched.iter().filter(|(h, _)| *h == "pc").map(|(_, id)| id.0.as_str()).collect();
        assert_eq!(pc_ids, vec!["w-settled", "w199"]);
        let mac_count = searched.iter().filter(|(h, _)| *h == "mac").count();
        assert_eq!(mac_count, 2, "per-host cap must bound each host independently");
    }
}
