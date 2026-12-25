//! Glance: the sessions that need the person or work, as tiles over the pane, each saying what it
//! is doing, what its agent said last and how far along it is, until it finishes. A tile opens its
//! session; Glance pressed again, Escape or Back goes back to what the pane showed, which stays
//! under it as it was. A computer's, while the list of sessions has room beside the pane.

use crate::i18n::{tr, tr_string};
use std::{cell::Cell, collections::HashMap, path::PathBuf};

use icebow_proto::{CiState, SessionId, SessionState, SessionSummary};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::inbox::{acted_on, at_work, face, gone, needs_you};
use crate::{
    desk::{Desk, begun},
    host::Host,
    keybindings::{ActionId, NavZone},
    screens::panels::rex,
    timeline::Glimpse,
    ui::{
        Face, Glanced, Icon, Ink, NavFocusable, Spot, action_tooltip, bindable, glance, glanced, glides, ink,
        sidebar_icon_button,
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Session(PathBuf, SessionId),
    Rex { home: PathBuf, host_id: String, session_id: String },
}

fn rex_needs_you(state: rex::RexRowState) -> bool {
    matches!(state, rex::RexRowState::Blocked | rex::RexRowState::Error)
}

fn rex_at_work(state: rex::RexRowState) -> bool {
    state == rex::RexRowState::Working
}

/// Partition connected Rex sessions across all hosts into `(needs_you, working)` keys.
type RexSessionMap = HashMap<(PathBuf, String, String), rex::RexSessionRow>;

fn active_rex_keys(sessions: &RexSessionMap) -> (Vec<Key>, Vec<Key>) {
    let mut needs = Vec::new();
    let mut working = Vec::new();
    for ((home, host_id, session_id), row) in sessions {
        let state = row.aggregate_state();
        let key = Key::Rex { home: home.clone(), host_id: host_id.clone(), session_id: session_id.clone() };
        if rex_needs_you(state) {
            needs.push(key);
        } else if rex_at_work(state) {
            working.push(key);
        }
    }
    (needs, working)
}

fn rex_counts_from_sessions(sessions: &[rex::RexSessionRow]) -> (usize, usize) {
    let mut working = 0;
    let mut needing = 0;
    for row in sessions {
        let state = row.aggregate_state();
        if rex_needs_you(state) {
            needing += 1;
        } else if rex_at_work(state) {
            working += 1;
        }
    }
    (working, needing)
}

/// Active Rex session counts across all hosts as `(working, needing)` (deduplicated across
/// paired Icebow computers connected to the same Rex server).
/// Falls back to deduplicated `RexHostStatus::blocked_count` when a host has not loaded its Rex list yet.
fn rex_counts(desk: Desk) -> (usize, usize) {
    let (servers, fallback_blocked) = rex::collect_rex_servers_with_fallback(desk);
    let mut working = 0;
    let mut needing = fallback_blocked;
    for (_, group) in servers {
        let non_empty: Vec<rex::RexSessionRow> = group.sessions.into_iter().filter(|s| !s.is_empty()).collect();
        let (w, n) = rex_counts_from_sessions(&non_empty);
        working += w;
        needing += n;
    }
    (working, needing)
}

/// The button after the one that shows or hides the list of sessions.
pub(super) fn button(desk: Desk, on_sidebar: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    let show = computed(move || {
        if desk.has_sessions() {
            return true;
        }
        let (rex_working, rex_needing) = rex_counts(desk);
        rex_working + rex_needing > 0
    });
    when(
        move || show.get(),
        move || {
            let base = move || {
                if desk.glancing() {
                    tr("app.sessions_glance.close_glance")
                } else {
                    tr("app.sessions_glance.glance_at_the_sessions")
                }
            };
            let name = action_tooltip(base, ActionId::NavGlance);
            let toggle_glance = move || desk.set_glancing(!untracked(|| desk.glancing()));
            let trigger = sidebar_icon_button(Icon::Glance, name, on_sidebar);
            bindable(
                ActionId::NavGlance,
                trigger
                    .accessibility_label(move || Some(base()))
                    .style_when(
                        move || desk.glancing(),
                        move |s| {
                            s.bg(move || if on_sidebar() { ink(Ink::SidebarAccent) } else { theme().muted })
                                .text_color(crate::ui::paint::FOREGROUND)
                        },
                    )
                    .on_press(toggle_glance)
                    .nav_focus_scoped(NavZone::Sidebar, 0, 20, true, move || {
                        toggle_glance();
                        true
                    }),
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
    let (rex_working, rex_needing) = rex_counts(desk);
    at_work_line(count(at_work) + rex_working, count(needs_you) + rex_needing).into()
}

fn at_work_line(working: usize, needing: usize) -> String {
    let need = if needing == 1 { "needs" } else { "need" };
    match (working, needing) {
        (0, 0) => tr_string("app.sessions_glance.nothing_at_work"),
        (working, 0) => format!("{working} working"),
        (0, needing) => format!("{needing} {need} you"),
        (working, needing) => format!("{working} working \u{00b7} {needing} {need} you"),
    }
}

/// The pane with Glance over it while it shows.
pub(super) fn over(desk: Desk, rex_open: rex::Open, pane: impl IntoElement) -> View {
    let rex_sessions: Memo<RexSessionMap> = computed(move || {
        if !desk.glancing() {
            return HashMap::new();
        }
        let mut map = HashMap::new();
        for (host, group) in rex::collect_rex_servers(desk) {
            let home = host.place().home().clone();
            for row in group.sessions {
                if row.is_empty() {
                    continue;
                }
                map.insert((home.clone(), row.host_id.clone(), row.session_id.clone()), row);
            }
        }
        map
    });
    let tiles = tiles(desk, rex_sessions);
    let open = move || {
        if let Some((host, target)) = rex_open.picked() {
            return Some(Key::Rex {
                home: host.place().home().clone(),
                host_id: target.host_id,
                session_id: target.session_id,
            });
        }
        let host = desk.current();
        host.open_session().map(|session| Key::Session(host.place().home().clone(), session.id))
    };
    // Whatever opens another session, or none, leaves Glance for it.
    let opened = computed(open);
    effect(move || {
        drop(opened.get());
        untracked(|| desk.set_glancing(false));
    });
    // Refresh connected Rex servers whenever Glance opens so active Rex sessions appear promptly.
    effect(move || {
        if desk.glancing() {
            untracked(|| {
                for host in desk.hosts() {
                    if host.rex_shown() && !host.rex_cache().with_untracked(|r| r.list_loading) {
                        host.rex_refresh_list(None);
                    }
                }
            });
        }
    });
    let none =
        (tr("app.sessions_glance.nothing_at_work"), tr("app.sessions_glance.icebow_and_rex_sessions_that_work_or_nee"));
    glance(
        move || desk.glancing(),
        pane,
        move || tiles.get(),
        open,
        move |key, spot| tile(desk, rex_open, rex_sessions, key, spot),
        none,
    )
}

/// The tiles of Glance while it shows, kept in their places, each one's session followed.
fn tiles(desk: Desk, rex_sessions: Memo<RexSessionMap>) -> Memo<Vec<Key>> {
    let was = Cell::new(false);
    let kept = stored(Vec::new());
    let tiles = computed(move || {
        let on = desk.glancing();
        let opening = on && !was.replace(on);
        if !on {
            return kept.get();
        }
        let listed = desk.sessions();
        let all: Vec<Seen> =
            listed.iter().map(|listed| (Key::Session(listed.key().0, listed.key().1), &listed.session)).collect();
        let (rex_needs, rex_working) = rex_sessions.with(active_rex_keys);
        let now = if opening {
            wanted(&all, &rex_needs, &rex_working)
        } else {
            placed(&kept.get(), &all, &rex_needs, &rex_working)
        };
        kept.replace(now.clone());
        now
    });
    effect(move || {
        if !desk.glancing() {
            return;
        }
        let now = tiles.get();
        untracked(|| {
            for listed in desk.sessions().into_iter().filter(|listed| {
                let (home, id) = listed.key();
                now.contains(&Key::Session(home, id))
            }) {
                listed.host.follow(&listed.session.id);
            }
        });
    });
    tiles
}

/// A session listed, by where it runs and its id.
type Seen<'a> = (Key, &'a SessionSummary);

/// The sessions Glance shows as it opens: those that need the person (Icebow sessions, then
/// blocked/errored Rex sessions), then those at work (newest Icebow sessions first, then working
/// Rex sessions).
fn wanted(all: &[Seen], rex_needs: &[Key], rex_working: &[Key]) -> Vec<Key> {
    let needs = all.iter().filter(|(_, session)| needs_you(session)).map(|(key, _)| key.clone());
    let mut working: Vec<&Seen> = all.iter().filter(|(_, session)| at_work(session)).collect();
    working.sort_by_key(|(_, session)| std::cmp::Reverse(begun(session)));
    needs
        .chain(rex_needs.iter().cloned())
        .chain(working.into_iter().map(|(key, _)| key.clone()))
        .chain(rex_working.iter().cloned())
        .collect()
}

/// The tiles Glance shows after `before`: each keeps its place while its session works or needs
/// the person, those that finished or became idle leave it to the ones after them, and newly
/// active ones come last.
fn placed(before: &[Key], all: &[Seen], rex_needs: &[Key], rex_working: &[Key]) -> Vec<Key> {
    let now = wanted(all, rex_needs, rex_working);
    let kept = before.iter().filter(|key| now.contains(key));
    let new = now.iter().filter(|key| !before.contains(key));
    kept.chain(new).cloned().collect()
}

fn tile(desk: Desk, rex_open: rex::Open, rex_sessions: Memo<RexSessionMap>, key: Key, spot: Spot) -> AnyElement {
    match key {
        Key::Session(home, id) => {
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
        Key::Rex { home, host_id, session_id } => {
            let host = untracked(|| desk.hosts()).into_iter().find(|host| *host.place().home() == home);
            let Some(host) = host else { return view().into_element() };
            let key_tuple = (home, host_id, session_id);
            let lookup_key = key_tuple.clone();
            let row_memo = computed(move || rex_sessions.with(|map| map.get(&lookup_key).cloned()));
            let press_key = key_tuple;
            let seen = move || row_memo.with(|row| rex_glanced(desk, host, row.as_ref()));
            glanced(seen, spot, move || {
                let row = rex_sessions.with_untracked(|map| map.get(&press_key).cloned());
                if let Some(row) = row {
                    rex_open.pick_session(desk, host, &row);
                } else {
                    desk.set_glancing(false);
                }
                host.rex_refresh_list(None);
            })
            .into_element()
        }
    }
}

fn rex_glanced(desk: Desk, host: Host, row: Option<&rex::RexSessionRow>) -> Glanced {
    rex_glanced_from_parts(desk.several(), host.computer_name(), row, |pwd| host.written(pwd))
}

fn rex_glanced_from_parts(
    several_hosts: bool,
    computer_name: SharedString,
    row: Option<&rex::RexSessionRow>,
    format_pwd: impl Fn(&str) -> SharedString,
) -> Glanced {
    let Some(row) = row else {
        return Glanced {
            face: Face {
                state: SessionState::Waiting,
                folders: vec!["Rex".into()],
                id: SharedString::default(),
                worktree_branch: None,
                from: None,
                title: tr("app.sessions_glance.rex_session"),
                computer: computer_name,
                remote: several_hosts,
                agents: Vec::new(),
                when: SharedString::default(),
                settles: false,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
                quiet: false,
                sidecar: None,
            },
            glimpse: Glimpse::default(),
            asks: Some(tr("app.sessions_glance.blocked")),
            pull: Some("Rex".into()),
        };
    };
    let state_kind = row.aggregate_state();
    let primary = row.primary_pane();
    let detail = primary
        .and_then(|p| p.program_detail.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let context_line = primary.and_then(|p| {
        p.pwd.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(&format_pwd).or_else(|| {
            p.title.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| SharedString::from(s.to_owned()))
        })
    });
    let (face_state, doing, asks, pull) = match state_kind {
        rex::RexRowState::Blocked => {
            let (_, _, badge_text) = primary.map_or_else(
                || (Icon::Eye, None, tr_string("app.sessions_glance.blocked")),
                |p| rex::status_badge(&p.program_state, &p.program_kind),
            );
            let ask = detail.unwrap_or_else(|| badge_text.clone());
            (SessionState::Waiting, None, Some(SharedString::from(ask)), Some(SharedString::from(badge_text)))
        }
        rex::RexRowState::Error => {
            let ask = detail.unwrap_or_else(|| tr_string("common.error"));
            (SessionState::Waiting, None, Some(SharedString::from(ask)), Some(tr("common.error")))
        }
        rex::RexRowState::Working => (SessionState::Running, detail.map(SharedString::from), None, None),
        rex::RexRowState::Done | rex::RexRowState::Idle => (SessionState::Done, None, None, None),
    };
    let pane_id = if row.panes.len() > 1 {
        SharedString::from(format!("{} panes", row.panes.len()))
    } else {
        SharedString::default()
    };
    let computer = if several_hosts {
        format!("{} \u{00b7} {}", row.host_display(), computer_name).into()
    } else {
        SharedString::from(row.host_display().to_owned())
    };
    Glanced {
        face: Face {
            state: face_state,
            folders: vec!["Rex".into()],
            id: pane_id,
            worktree_branch: None,
            from: None,
            title: SharedString::from(rex::sidebar_session_title(row)),
            computer,
            remote: several_hosts,
            agents: Vec::new(),
            when: SharedString::default(),
            settles: false,
            recedes: false,
            holds: SharedString::default(),
            muted: false,
            pinned: false,
            beside: false,
            quiet: false,
            sidecar: None,
        },
        glimpse: Glimpse { doing, doing_kind: None, said: context_line, todos: None, steps: 0 },
        asks,
        pull,
    }
}

/// What a session that needs the person asks of them: its request, or what Icebow offers after its
/// push.
fn asks(session: &SessionSummary) -> Option<SharedString> {
    if let Some(request) = &session.request {
        return Some(request.title.clone().into());
    }
    match session.ci.as_ref().map(|ci| ci.state) {
        Some(CiState::Offered) => Some(tr("app.sessions_feed.watch_the_ci_of_this_push")),
        Some(CiState::PrOffered) => Some(tr("app.sessions_feed.open_a_pull_request_for_this_branch")),
        _ => {
            let offers = session.pr_watch.as_ref().is_some_and(|watch| watch.pending_offer.is_some());
            offers.then(|| tr("app.sessions_glance.its_pull_request_needs_you"))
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
    use icebow_proto::{Request, SessionState};

    use super::*;

    fn session(id: &str, state: SessionState, created_ms: u64) -> SessionSummary {
        SessionSummary { state, created_ms, settled: false, ..gone(&SessionId(id.into())) }
    }

    fn seen(all: &[SessionSummary]) -> Vec<Seen<'_>> {
        all.iter().map(|session| (Key::Session(PathBuf::from("home"), session.id.clone()), session)).collect()
    }

    fn ids(all: &[Key]) -> Vec<String> {
        all.iter()
            .map(|key| match key {
                Key::Session(_, id) => id.0.clone(),
                Key::Rex { host_id, session_id, .. } => format!("rex:{host_id}:{session_id}"),
            })
            .collect()
    }

    fn rex_pane(
        host_id: &str,
        session_id: &str,
        block_id: &str,
        state: Option<&str>,
        kind: Option<&str>,
        detail: Option<&str>,
        pwd: Option<&str>,
    ) -> rex::RexPaneRow {
        rex::RexPaneRow {
            target: rex::RexTarget {
                host_id: host_id.into(),
                host_label: host_id.into(),
                session_id: session_id.into(),
                session_label: "Icebow".into(),
                block_id: block_id.into(),
                block_label: "shell".into(),
            },
            title: Some("zsh".into()),
            pwd: pwd.map(ToOwned::to_owned),
            program_state: state.map(ToOwned::to_owned),
            program_kind: kind.map(ToOwned::to_owned),
            program_detail: detail.map(ToOwned::to_owned),
            process: None,
            process_ancestors: Vec::new(),
        }
    }

    fn rex_session(host_id: &str, session_id: &str, label: &str, panes: Vec<rex::RexPaneRow>) -> rex::RexSessionRow {
        rex::RexSessionRow {
            host_id: host_id.into(),
            host_label: host_id.into(),
            host_icon: None,
            session_id: session_id.into(),
            session_label: label.into(),
            panes,
            tabs: Vec::new(),
        }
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
            url: None,
        };
        let asking = SessionSummary { request: Some(request), ..session("w4", SessionState::Waiting, 40) };
        let all = [
            session("w1", SessionState::Running, 10),
            session("w2", SessionState::Done, 20),
            session("w3", SessionState::Running, 30),
            asking,
            SessionSummary { archived: true, ..session("w5", SessionState::Running, 50) },
        ];
        assert_eq!(ids(&wanted(&seen(&all), &[], &[])), ["w4", "w3", "w1"]);
        assert_eq!(asks(&all[3]).as_deref(), Some("Allow npm install?"));
        assert_eq!(asks(&all[0]), None);
    }

    #[test]
    fn active_rex_sessions_order_needs_before_working_keep_place_on_state_change_and_leave_when_idle() {
        let all = [session("w1", SessionState::Running, 10), session("w2", SessionState::Waiting, 20)];
        let rex_blocked =
            Key::Rex { home: PathBuf::from("home"), host_id: "studio".into(), session_id: "s-blk".into() };
        let rex_error = Key::Rex { home: PathBuf::from("home"), host_id: "studio".into(), session_id: "s-err".into() };
        let rex_working =
            Key::Rex { home: PathBuf::from("home"), host_id: "studio".into(), session_id: "s-wrk".into() };
        let opened = wanted(&seen(&all), &[rex_blocked.clone(), rex_error.clone()], std::slice::from_ref(&rex_working));
        assert_eq!(ids(&opened), ["w2", "rex:studio:s-blk", "rex:studio:s-err", "w1", "rex:studio:s-wrk"]);
        // A working Rex session that transitions to blocked keeps its place, and an unblocked one that becomes idle leaves.
        let moved = placed(&opened, &seen(&all), &[rex_error.clone(), rex_working.clone()], &[]);
        assert_eq!(ids(&moved), ["w2", "rex:studio:s-err", "w1", "rex:studio:s-wrk"]);
        // When all Rex sessions become idle/done, they leave Glance cleanly.
        assert_eq!(ids(&placed(&moved, &seen(&all), &[], &[])), ["w2", "w1"]);
    }

    #[test]
    fn rex_session_counts_and_tiles_classify_blocked_error_and_working() {
        let blocked = rex_session(
            "rockymac-rex",
            "s1",
            "Icebow",
            vec![
                rex_pane("rockymac-rex", "s1", "b1", Some("working"), None, None, Some("/Users/rocky/Icebow")),
                rex_pane(
                    "rockymac-rex",
                    "s1",
                    "b2",
                    Some("blocked"),
                    Some("permission"),
                    Some("Allow cargo test?"),
                    Some("/Users/rocky/Icebow"),
                ),
            ],
        );
        let errored = rex_session(
            "rockymac-rex",
            "s2",
            "Build",
            vec![rex_pane("rockymac-rex", "s2", "b3", Some("error"), None, Some("Exit code 1"), Some("/tmp/build"))],
        );
        let working = rex_session(
            "rockymac-rex",
            "s3",
            "Review",
            vec![rex_pane(
                "rockymac-rex",
                "s3",
                "b4",
                Some("working"),
                None,
                Some("Auditing crates"),
                Some("/Users/rocky/Icebow"),
            )],
        );
        let idle = rex_session(
            "rockymac-rex",
            "s4",
            "Shell",
            vec![rex_pane("rockymac-rex", "s4", "b5", Some("idle"), None, None, Some("/Users/rocky"))],
        );
        let done = rex_session(
            "rockymac-rex",
            "s5",
            "Finished",
            vec![rex_pane("rockymac-rex", "s5", "b6", Some("done"), None, None, Some("/Users/rocky"))],
        );

        assert_eq!(rex_counts_from_sessions(&[blocked.clone(), errored.clone(), working.clone(), idle, done]), (1, 2));

        let blocked_tile =
            rex_glanced_from_parts(false, "ROCKYPC".into(), Some(&blocked), |p| SharedString::from(p.to_owned()));
        assert_eq!(blocked_tile.face.state, SessionState::Waiting);
        assert_eq!(blocked_tile.face.title.as_ref(), "Icebow");
        assert_eq!(blocked_tile.face.id.as_ref(), "2 panes");
        assert_eq!(blocked_tile.face.computer.as_ref(), "rockymac-rex");
        assert_eq!(blocked_tile.asks.as_deref(), Some("Allow cargo test?"));
        assert_eq!(blocked_tile.pull.as_deref(), Some("Blocked \u{00b7} Permission"));

        let error_tile =
            rex_glanced_from_parts(true, "ROCKYPC".into(), Some(&errored), |p| SharedString::from(p.to_owned()));
        assert_eq!(error_tile.face.state, SessionState::Waiting);
        assert_eq!(error_tile.face.title.as_ref(), "Build");
        assert_eq!(error_tile.face.id.as_ref(), "");
        assert_eq!(error_tile.face.computer.as_ref(), "rockymac-rex \u{00b7} ROCKYPC");
        assert_eq!(error_tile.asks.as_deref(), Some("Exit code 1"));
        assert_eq!(error_tile.pull.as_deref(), Some("Error"));

        let working_tile =
            rex_glanced_from_parts(false, "ROCKYPC".into(), Some(&working), |p| SharedString::from(p.to_owned()));
        assert_eq!(working_tile.face.state, SessionState::Running);
        assert_eq!(working_tile.face.title.as_ref(), "Review");
        assert_eq!(working_tile.glimpse.doing.as_deref(), Some("Auditing crates"));
        assert_eq!(working_tile.glimpse.said.as_deref(), Some("/Users/rocky/Icebow"));
        assert_eq!(working_tile.asks, None);
        assert_eq!(working_tile.pull, None);
    }

    #[test]
    fn a_tile_keeps_its_place_while_its_session_works_or_needs_the_person_and_goes_as_it_finishes() {
        let before = [
            session("w1", SessionState::Running, 10),
            session("w2", SessionState::Running, 20),
            session("w3", SessionState::Running, 30),
        ];
        let shown = wanted(&seen(&before), &[], &[]);
        assert_eq!(ids(&shown), ["w3", "w2", "w1"]);
        let now = [
            session("w1", SessionState::Waiting, 10),
            session("w2", SessionState::Done, 20),
            session("w3", SessionState::Running, 30),
            session("w4", SessionState::Running, 40),
        ];
        let placed_now = placed(&shown, &seen(&now), &[], &[]);
        assert_eq!(ids(&placed_now), ["w3", "w1", "w4"], "w2 finished and went, w1 waits in its place, w4 came last");
        let then = [
            session("w1", SessionState::Stopped, 10),
            SessionSummary { archived: true, ..session("w3", SessionState::Running, 30) },
            session("w4", SessionState::Running, 40),
        ];
        assert_eq!(ids(&placed(&placed_now, &seen(&then), &[], &[])), ["w4"], "a stopped or archived session goes too");
        let left = [session("w2", SessionState::Running, 20)];
        assert_eq!(ids(&placed(&shown, &seen(&left), &[], &[])), ["w2"], "a session its computer no longer lists goes");
    }

    #[test]
    fn the_bar_counts_what_works_and_what_needs_the_person() {
        assert_eq!(at_work_line(0, 0), "Nothing at work");
        assert_eq!(at_work_line(5, 0), "5 working");
        assert_eq!(at_work_line(0, 1), "1 needs you");
        assert_eq!(at_work_line(5, 1), "5 working \u{00b7} 1 needs you");
        assert_eq!(at_work_line(4, 2), "4 working \u{00b7} 2 need you");
    }
}
