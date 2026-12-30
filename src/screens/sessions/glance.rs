//! Glance: the sessions that need the person or work, as tiles over the pane, each saying what it
//! is doing, what its agent said last and how far along it is, until it finishes. The agents beside
//! a session show on its tile, which stays while any of them works. A tile opens its session, and an
//! agent on it opens in the Stage beside that; Glance pressed again, Escape or Back goes back to what
//! the pane showed, which stays under it as it was. Available on computers and tablets whenever split
//! panes are shown (`panes()`).

use crate::i18n::{said, tr, tr_string};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::PathBuf,
};

#[cfg(test)]
use icebow_proto::SessionSidecar;
use icebow_proto::{CiState, Request, SessionId, SessionState, SessionSummary};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::inbox::{acted_on, at_work, face, gone, needs_you, shown_state, when_line};
use crate::{
    desk::{
        BoundSidecar, Desk, begun,
        order::{SessionKey, SidecarActivity, resting},
    },
    host::Host,
    keybindings::{ActionId, NavZone},
    screens::panels::rex,
    timeline::Glimpse,
    ui::{
        BarButton, Face, Glanced, GlancedSidecar, Icon, Ink, LineField, NavFocusable, Spot, action_tooltip, bindable,
        glance, glanced, glides, ink, sidebar_icon_button,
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

fn available(desk: Desk) -> bool {
    if desk.has_sessions() {
        return true;
    }
    let (rex_working, rex_needing) = rex_counts(desk);
    rex_working + rex_needing > 0
}

fn toggle_label(desk: Desk) -> SharedString {
    if desk.glancing() {
        tr("app.sessions_glance.close_glance")
    } else {
        tr("app.sessions_glance.glance_at_the_sessions")
    }
}

/// The button after the one that shows or hides the list of sessions on desktop.
pub(super) fn button(desk: Desk, on_sidebar: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    let show = computed(move || available(desk) || desk.glancing());
    when(
        move || show.get(),
        move || {
            let base = move || toggle_label(desk);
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

/// The Glance toggle in a tablet's system pane bar (SF Symbol `square.grid.2x2`, filling to
/// `square.grid.2x2.fill` while Glance is open).
pub(super) fn bar_button(desk: Desk) -> BarButton {
    BarButton::new(
        "toggle-glance",
        Icon::Glance,
        "square.grid.2x2",
        move || toggle_label(desk),
        move || {
            desk.set_glancing(!untracked(|| desk.glancing()));
        },
    )
    .shown_when(move || available(desk) || desk.glancing())
    .open_while(move || desk.glancing(), "square.grid.2x2.fill")
}

/// Shows or hides the list of sessions: while Glance shows, its tiles glide to their new places.
pub(super) fn toggle_side(desk: Desk) {
    if untracked(|| desk.glancing()) {
        glides();
    }
    desk.set_side(None);
}

/// What the window's bar says while Glance shows: how many sessions work and need the person, as
/// many as have tiles.
pub(super) fn title(desk: Desk) -> SharedString {
    let (working, needing) = with_seen(desk, |all| {
        let count = |stands: SessionState| all.iter().filter(|seen| seen.stands() == Some(stands)).count();
        (count(SessionState::Running), count(SessionState::Waiting))
    });
    let (rex_working, rex_needing) = rex_counts(desk);
    at_work_line(working + rex_working, needing + rex_needing).into()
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
pub(super) fn over(desk: Desk, field: LineField, rex_open: rex::Open, pane: impl IntoElement) -> View {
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
    // On desktop, the tiles take the keyboard from the Line, which has it back as Glance closes,
    // unless Glance closed for the terminal, whose shell has it then, or for a list that opened over
    // the Line.
    // On touch devices, leave the software keyboard dismissed when Glance closes.
    let stage = desk.stage();
    let lent = Cell::new(None::<u64>);
    effect(move || {
        if desk.glancing() {
            let lends = is_desktop() && untracked(|| field.is_focused());
            lent.set(lends.then(|| untracked(|| stage.focus_tick())));
        } else if let Some(tick) = lent.take() {
            drop(spawn(async move {
                next_frame().await;
                let listed = untracked(|| desk.keybindings().nav().has_active_trap_scope());
                if !listed && !untracked(|| desk.glancing() || stage.has_shown_terminal_since(tick)) {
                    field.focus();
                }
            }));
        }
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
        let (rex_needs, rex_working) = rex_sessions.with(active_rex_keys);
        let now = with_seen(desk, |all| {
            if opening {
                wanted(all, &rex_needs, &rex_working)
            } else {
                placed(&kept.get(), all, &rex_needs, &rex_working)
            }
        });
        kept.replace(now.clone());
        now
    });
    follow(desk, tiles);
    tiles
}

/// Follows the work of the sessions with `tiles`, and of the agents beside them that show there.
fn follow(desk: Desk, tiles: Memo<Vec<Key>>) {
    let shown = computed(move || {
        if !desk.glancing() {
            return Vec::new();
        }
        let hosts = desk.hosts();
        let mut shown: Vec<SessionKey> = Vec::new();
        for key in tiles.get() {
            let Key::Session(home, id) = key else { continue };
            if let Some(host) = hosts.iter().find(|host| *host.place().home() == home) {
                let beside = beside(desk, *host, &id);
                shown.extend(beside.iter().map(|one| (one.host.place().home().clone(), one.session.id.clone())));
            }
            shown.push((home, id));
        }
        shown
    });
    let followed = stored(Vec::new());
    effect(move || {
        let now = shown.get();
        let before = followed.replace(now.clone());
        untracked(|| {
            let hosts = desk.hosts();
            for (home, id) in now.iter().filter(|key| !before.contains(key)) {
                if let Some(host) = hosts.iter().find(|host| host.place().home() == home) {
                    host.follow(id);
                }
            }
        });
    });
}

/// A session Glance has a tile for while it works or needs the person, with the agents beside it
/// that do.
struct Seen<'a> {
    key: Key,
    session: &'a SessionSummary,
    beside: SidecarActivity,
}

impl Seen<'_> {
    /// Whether it needs the person or works, by itself or by an agent beside it.
    fn stands(&self) -> Option<SessionState> {
        let beside = |has: bool| has && !self.session.archived;
        if needs_you(self.session) || beside(self.beside.has_waiting()) {
            Some(SessionState::Waiting)
        } else if at_work(self.session) || beside(self.beside.has_working()) {
            Some(SessionState::Running)
        } else {
            None
        }
    }

    /// When its latest work began, that of the agents beside it too, as the list orders it.
    fn begun(&self) -> u64 {
        begun(self.session).max(self.beside.working_begun)
    }
}

/// Runs `with` on the sessions listed on every computer, as Glance sees them.
fn with_seen<R>(desk: Desk, with: impl FnOnce(&[Seen]) -> R) -> R {
    let hosts = desk.hosts();
    desk.with_sidecar_activity(|sidecars| {
        crate::host::with_all_sessions_structural(&hosts, |slices| {
            let slice_hosts: Vec<Host> = slices.iter().map(|(h, _)| *h).collect();
            let index = crate::desk::order::HostIndex::new(&slice_hosts);
            let total_hint: usize = slices.iter().map(|(_, s)| s.len()).sum();
            let mut ordered: Vec<(usize, &SessionSummary)> = Vec::with_capacity(total_hint);
            for (host_idx, (_, sessions)) in slices.iter().enumerate() {
                for session in *sessions {
                    ordered.push((host_idx, session));
                }
            }
            ordered.sort_by_key(|(_, s)| std::cmp::Reverse(s.updated_ms));
            let there: HashSet<(usize, &str)> = ordered
                .iter()
                .filter(|(_, session)| session.role.is_none() && !session.archived)
                .map(|&(host_idx, session)| (host_idx, session.id.0.as_str()))
                .collect();
            let indexed_sidecars: HashMap<(usize, &str), &SidecarActivity> = if sidecars.is_empty() {
                HashMap::new()
            } else {
                sidecars
                    .iter()
                    .filter_map(|((home, id), act)| {
                        index.index_of_home(home).map(|host_idx| ((host_idx, id.0.as_str()), act))
                    })
                    .collect()
            };
            let list: Vec<Seen<'_>> = ordered
                .into_iter()
                .filter(|&(host_idx, session)| {
                    let on_another = session
                        .role
                        .as_ref()
                        .and_then(|role| {
                            let parent_host = index.resolve_sidecar_host(host_idx, role)?;
                            Some((parent_host, role.parent.0.as_str()))
                        })
                        .is_some_and(|parent| there.contains(&parent));
                    !on_another
                })
                .map(|(host_idx, session)| {
                    let beside =
                        indexed_sidecars.get(&(host_idx, session.id.0.as_str())).copied().cloned().unwrap_or_default();
                    Seen { key: Key::Session(index.home_buf(host_idx), session.id.clone()), session, beside }
                })
                .collect();
            with(&list)
        })
    })
}

/// `all` sessions as Glance sees them: an agent beside another one listed is part of that one, and
/// stands for itself only when its session is not there to show it.
#[cfg(test)]
fn seen<'a>(
    all: &[(SessionKey, &'a SessionSummary)],
    beside: &HashMap<SessionKey, SidecarActivity>,
    parent: impl Fn(&SessionKey, &SessionSidecar) -> Option<SessionKey>,
) -> Vec<Seen<'a>> {
    let there: HashSet<&SessionKey> =
        all.iter().filter(|(_, session)| session.role.is_none() && !session.archived).map(|(key, _)| key).collect();
    let on_another = |key: &SessionKey, session: &SessionSummary| {
        session.role.as_ref().and_then(|role| parent(key, role)).is_some_and(|parent| there.contains(&parent))
    };
    all.iter()
        .filter(|(key, session)| !on_another(key, session))
        .map(|(key, session)| Seen {
            key: Key::Session(key.0.clone(), key.1.clone()),
            session,
            beside: beside.get(key).cloned().unwrap_or_default(),
        })
        .collect()
}

/// The agents beside a session that its tile shows: those that need the person, then those at
/// work, the newest first, then those whose reply is unread.
fn beside(desk: Desk, host: Host, id: &SessionId) -> Vec<BoundSidecar> {
    let unread = |one: &BoundSidecar| desk.is_sidecar_unread(&one.host, &one.session.id);
    let mut all = desk.sidecars_for(host, id);
    all.retain(|one| pressing(&one.session, unread(one)).is_some());
    all.sort_by_key(|one| pressing(&one.session, unread(one)));
    all
}

/// Where an agent beside a session comes among the others on its tile, the least first, or `None`
/// when it has nothing to say there.
fn pressing(session: &SessionSummary, unread: bool) -> Option<(u8, std::cmp::Reverse<u64>)> {
    // The same agent is asked again and again, so its latest turn counts, not when it was first asked.
    let turn = std::cmp::Reverse(session.since_ms.max(session.created_ms));
    if needs_you(session) {
        Some((0, turn))
    } else if at_work(session) {
        Some((1, turn))
    } else {
        unread.then_some((2, std::cmp::Reverse(session.updated_ms)))
    }
}

/// The sessions Glance shows as it opens: those that need the person (Icebow sessions, then
/// blocked/errored Rex sessions), then those at work (newest Icebow sessions first, then working
/// Rex sessions).
fn wanted(all: &[Seen], rex_needs: &[Key], rex_working: &[Key]) -> Vec<Key> {
    let standing = |stands: SessionState| all.iter().filter(move |seen| seen.stands() == Some(stands));
    let needs = standing(SessionState::Waiting).map(|seen| seen.key.clone());
    let mut working: Vec<&Seen> = standing(SessionState::Running).collect();
    working.sort_by_key(|seen| std::cmp::Reverse(seen.begun()));
    needs
        .chain(rex_needs.iter().cloned())
        .chain(working.into_iter().map(|seen| seen.key.clone()))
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
                let beside = beside(desk, host, &session.id);
                Glanced {
                    face: tile_face(face(), &session, &beside),
                    own: shown_state(&session),
                    glimpse: host.glimpse(&session),
                    asks: asks(&session),
                    pull: pull(&session),
                    sidecars: beside.iter().map(glanced_sidecar).collect(),
                }
            };
            let open_beside = move |key: &SharedString| {
                let pressed = untracked(|| beside(desk, host, &id())).into_iter().find(|one| sidecar_key(one) == *key);
                batch(|| {
                    match pressed {
                        Some(one) => desk.open_sidecar(&one.host, &one.session.id),
                        None => desk.open_on(&host, &id()),
                    }
                    // Its session may be what the pane already shows, which opens nothing.
                    desk.set_glancing(false);
                });
            };
            let shown = glanced(seen, spot, move || desk.open_on(&host, &id()), open_beside);
            acted_on(desk, rex_open, host, id, shown).into_element()
        }
        Key::Rex { home, host_id, session_id } => {
            let host = untracked(|| desk.hosts()).into_iter().find(|host| *host.place().home() == home);
            let Some(host) = host else { return view().into_element() };
            let key_tuple = (home, host_id, session_id);
            let lookup_key = key_tuple.clone();
            let row_memo = computed(move || rex_sessions.with(|map| map.get(&lookup_key).cloned()));
            let press_key = key_tuple;
            let seen = move || row_memo.with(|row| rex_glanced(desk, host, row.as_ref()));
            let on_press = move || {
                let row = rex_sessions.with_untracked(|map| map.get(&press_key).cloned());
                if let Some(row) = row {
                    rex_open.pick_session(desk, host, &row);
                } else {
                    desk.set_glancing(false);
                }
                host.rex_refresh_list(None);
            };
            glanced(seen, spot, on_press, |_| {}).into_element()
        }
    }
}

/// What tells an agent beside a session from the others on its tile, whichever computers they run on.
fn sidecar_key(one: &BoundSidecar) -> SharedString {
    format!("{}\t{}", one.host.place().home().display(), one.session.id.0).into()
}

fn glanced_sidecar(one: &BoundSidecar) -> GlancedSidecar {
    let agent = if one.session.agent.is_empty() { &one.sidecar.label } else { &one.session.agent };
    GlancedSidecar {
        key: sidecar_key(one),
        handle: one.sidecar.handle.clone().into(),
        agent: agent.clone().into(),
        state: shown_state(&one.session),
        glimpse: one.host.glimpse(&one.session),
        asks: asks(&one.session),
    }
}

/// The face of a session's row as its tile wears it: the agents beside it have boxes there, so it
/// has no mark for them, and says how long the only one at work has been rather than its name.
fn tile_face(face: Face, session: &SessionSummary, beside: &[BoundSidecar]) -> Face {
    let mut at_it = beside.iter().filter(|one| !resting(&one.session));
    let when = match (at_it.next(), at_it.next()) {
        (Some(only), None) if resting(session) && at_work(&only.session) => {
            when_line(&only.session, only.host.now_ms())
        }
        _ => face.when,
    };
    Face { when, sidecar: None, ..face }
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
        return Glanced::alone(
            Face {
                state: SessionState::Waiting,
                folders: vec!["Rex".into()],
                id: SharedString::default(),
                worktree_branch: None,
                from: None,
                plugin: None,
                scheduled: false,
                title: tr("app.sessions_glance.rex_session"),
                computer: computer_name,
                moves_to: None,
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
            Glimpse::default(),
            Some(tr("app.sessions_glance.blocked")),
            Some("Rex".into()),
        );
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
    Glanced::alone(
        Face {
            state: face_state,
            folders: vec!["Rex".into()],
            id: pane_id,
            worktree_branch: None,
            from: None,
            plugin: None,
            scheduled: false,
            title: SharedString::from(rex::sidebar_session_title(row)),
            computer: SharedString::from(row.host_display().to_owned()),
            moves_to: None,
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
        Glimpse { doing, doing_kind: None, said: context_line, todos: None, steps: 0 },
        asks,
        pull,
    )
}

/// What a session that needs the person asks of them: its request, or what Icebow offers after its
/// push.
fn asks(session: &SessionSummary) -> Option<SharedString> {
    if let Some(request) = &session.request {
        return asked(request);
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

/// What a request asks, in a line: its title, or, when that says only that the agent asks, what it
/// is for or the first of its questions.
fn asked(request: &Request) -> Option<SharedString> {
    if request.plan.is_none() && request.is_titled_in_general() {
        let questions = request.questions.iter().map(|question| question.text.as_str());
        let mut lines = request.what.as_deref().into_iter().chain(questions).flat_map(str::lines).map(str::trim);
        if let Some(line) = lines.find(|line| !line.is_empty()) {
            return Some(line.to_owned().into());
        }
    }
    Some(request.title.trim()).filter(|title| !title.is_empty()).map(said)
}

/// The pull request a session follows, or the one its push went to.
fn pull(session: &SessionSummary) -> Option<SharedString> {
    let watched = session.pr_watch.as_ref().map(|watch| watch.number);
    let pushed = || session.ci.as_ref().and_then(|ci| ci.pr.as_ref()).map(|pr| pr.number);
    watched.or_else(pushed).map(|number| format!("PR #{number}").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::order::collect_sidecar_activity;

    fn session(id: &str, state: SessionState, created_ms: u64) -> SessionSummary {
        SessionSummary { state, created_ms, settled: false, ..gone(&SessionId(id.into())) }
    }

    fn key(id: &str) -> SessionKey {
        (PathBuf::from("home"), SessionId(id.into()))
    }

    /// `all`, listed on one computer, as Glance sees them.
    fn seen(all: &[SessionSummary]) -> Vec<Seen<'_>> {
        let parent = |key: &SessionKey, role: &SessionSidecar| Some((key.0.clone(), role.parent.clone()));
        let all: Vec<(SessionKey, &SessionSummary)> = all.iter().map(|one| (key(&one.id.0), one)).collect();
        super::seen(&all, &collect_sidecar_activity(&all, parent), parent)
    }

    fn beside(parent: &str, session: SessionSummary) -> SessionSummary {
        let role = SessionSidecar {
            agent_id: "codex-acp".into(),
            handle: "codex".into(),
            label: "Codex".into(),
            parent: SessionId(parent.into()),
            parent_host: None,
            access: icebow_proto::SidecarAccess::ReadOnly,
            model: None,
            effort: None,
        };
        SessionSummary { role: Some(role), ..session }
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
        let unsaid = |what: &str, plan: Option<&str>| {
            let request = all[3].request.clone().expect("the session that asks has a request");
            let title = "It asks to be allowed this.".into();
            asked(&Request { title, what: Some(what.into()), plan: plan.map(Into::into), ..request })
        };
        let told = unsaid("\nnpm install\nnpm test", None);
        assert_eq!(told.as_deref(), Some("npm install"), "what it is for, when its title does not say");
        let plan = unsaid("Plan", Some("# Plan"));
        assert_eq!(plan.as_deref(), Some("It asks to be allowed this."), "a plan's name is no question");
        let question = |text: &str| icebow_proto::Question { text: text.into(), ..Default::default() };
        let form = |title: &str, questions: Vec<icebow_proto::Question>| {
            let request = all[3].request.clone().expect("the session that asks has a request");
            asked(&Request { title: title.into(), questions, ..request })
        };
        let two = vec![question("Which database?"), question("Which ports?")];
        assert_eq!(form("It asks you 2 things.", two).as_deref(), Some("Which database?"), "its first question");
        assert_eq!(form("", Vec::new()), None, "with nothing said, the tile says that it waits");
    }

    #[test]
    fn a_session_whose_agent_beside_it_works_has_the_tile_and_the_agent_none() {
        let all = [
            session("w1", SessionState::Done, 10),
            beside("w1", session("w1-side", SessionState::Running, 40)),
            session("w2", SessionState::Running, 30),
            session("w3", SessionState::Running, 20),
            beside("w3", session("w3-side", SessionState::Waiting, 25)),
            session("w4", SessionState::Done, 50),
            beside("w4", session("w4-side", SessionState::Done, 60)),
        ];
        let seen = seen(&all);
        assert_eq!(ids(&wanted(&seen, &[], &[])), ["w3", "w1", "w2"], "asked first, then by the newest work");
        let standing = |stands| seen.iter().filter(|seen| seen.stands() == Some(stands)).count();
        assert_eq!((standing(SessionState::Running), standing(SessionState::Waiting)), (2, 1), "as the bar counts");
    }

    #[test]
    fn an_agent_beside_a_session_that_is_not_there_to_show_it_keeps_a_tile_of_its_own() {
        let lost = [beside("w1", session("w1-side", SessionState::Running, 10))];
        assert_eq!(ids(&wanted(&seen(&lost), &[], &[])), ["w1-side"]);
        let archived = [
            SessionSummary { archived: true, ..session("w1", SessionState::Done, 5) },
            beside("w1", session("w1-side", SessionState::Running, 10)),
        ];
        assert_eq!(ids(&wanted(&seen(&archived), &[], &[])), ["w1-side"]);
    }

    #[test]
    fn a_tile_stays_in_its_place_as_the_work_passes_between_a_session_and_the_agent_beside_it() {
        let own = |own, side| {
            [
                session("w1", own, 10),
                beside("w1", session("w1-side", side, 40)),
                session("w2", SessionState::Running, 30),
            ]
        };
        let first = own(SessionState::Running, SessionState::Done);
        let shown = wanted(&seen(&first), &[], &[]);
        assert_eq!(ids(&shown), ["w2", "w1"]);
        let then = own(SessionState::Done, SessionState::Running);
        assert_eq!(ids(&placed(&shown, &seen(&then), &[], &[])), ["w2", "w1"]);
        let done = own(SessionState::Done, SessionState::Done);
        assert_eq!(ids(&placed(&shown, &seen(&done), &[], &[])), ["w2"], "it goes once both have finished");
    }

    #[test]
    fn the_agent_that_needs_the_person_comes_first_then_the_newest_at_work_then_an_unread_reply() {
        let rank = |state, created_ms, unread| pressing(&session("w1", state, created_ms), unread);
        let asks = rank(SessionState::Waiting, 1, false);
        let (newer, older) = (rank(SessionState::Running, 9, false), rank(SessionState::Running, 5, false));
        let replied = rank(SessionState::Done, 20, true);
        assert!(asks < newer && newer < older && older < replied);
        assert_eq!(rank(SessionState::Done, 20, false), None, "a reply read has nothing more to say");
        let again = |state, turn| SessionSummary { since_ms: turn, updated_ms: turn, ..session("w1", state, 1) };
        let asked_again = pressing(&again(SessionState::Running, 30), false);
        assert!(asked_again < newer, "one asked again counts from its latest turn");
        let (late, early) = (again(SessionState::Done, 50), again(SessionState::Done, 40));
        assert!(pressing(&late, true) < pressing(&early, true), "the latest reply first");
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
        assert_eq!(error_tile.face.computer.as_ref(), "rockymac-rex");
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

    #[test]
    fn wide_desktop_glance_caps_at_four_per_row_with_larger_tiles() -> Result<(), String> {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use icebow_client::{Link, Update};
        use nsh_core::{
            geometry::{Points, Size},
            platform::{Idiom, Os},
        };
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn WideGlanceHarness() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                static RUNS: AtomicUsize = AtomicUsize::new(0);
                let run = RUNS.fetch_add(1, Ordering::Relaxed);
                let root = std::env::temp_dir().join(format!("icebow-wide-glance-{}-{run}", std::process::id()));
                let _ = std::fs::remove_dir_all(&root);
                let _ = std::fs::create_dir_all(&root);
                let desk = Desk::test_with_homes(std::slice::from_ref(&root));
                let host = untracked(|| desk.hosts())[0];
                host.hear_for_test(Update::Host("RockyMac".into()));
                host.hear_for_test(Update::Link(Link::Connected));
                let titles = ["Glance One", "Glance Two", "Glance Three", "Glance Four", "Glance Five"];
                let list: Vec<SessionSummary> = titles
                    .iter()
                    .enumerate()
                    .map(|(i, title)| SessionSummary {
                        title: (*title).into(),
                        state: SessionState::Running,
                        projects: vec!["Icebow".into()],
                        created_ms: (i as u64 + 1) * 1000,
                        since_ms: (i as u64 + 1) * 1000,
                        settled: false,
                        ..gone(&SessionId(format!("w-g{i}")))
                    })
                    .collect();
                host.hear_for_test(Update::Sessions(list));
                cleanup(move || {
                    host.end();
                    let _ = std::fs::remove_dir_all(&root);
                });
                view().flex_1().child(super::super::sessions(desk))
            })
        }

        let mut cfg = EngineConfig::new(Root::of::<WideGlanceHarness>());
        cfg.viewport = Size::new(Points(1920.0), Points(1040.0));
        cfg.environment.os = Os::MacOs;
        cfg.environment.idiom = Idiom::Desktop;
        cfg.environment.reduce_motion = true;
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("label:Overview of the sessions")?;
        app.press("label:Overview of the sessions")?;
        app.wait_for("id:glance >> text:/^Glance Five$/")?;
        app.settle();

        // Newest first: Five, Four, Three, Two on row 1; One on row 2.
        let tile_y = |screen: &nsh_testing::Screen, title: &str| -> Result<(f32, f32), String> {
            let b = screen
                .layout(&format!("id:glance >> text:/^{title}$/"))?
                .ok_or_else(|| format!("missing tile {title}"))?
                .bounds;
            Ok((b.origin.y.0, b.origin.x.0))
        };
        let (y5, _) = tile_y(app.screen(), "Glance Five")?;
        let (y4, _) = tile_y(app.screen(), "Glance Four")?;
        let (y3, _) = tile_y(app.screen(), "Glance Three")?;
        let (y2, _) = tile_y(app.screen(), "Glance Two")?;
        let (y1, _) = tile_y(app.screen(), "Glance One")?;
        assert!((y5 - y4).abs() < 1.0 && (y5 - y3).abs() < 1.0 && (y5 - y2).abs() < 1.0, "4 tiles share row 1");
        assert!(y1 > y5 + 200.0, "5th tile wraps to row 2 (got y1={y1}, y5={y5})");

        // Hiding the sidebar leaves 1920pt width, yet Glance still caps strictly at 4 columns.
        app.press("id:toggle-sessions")?;
        app.settle();
        let (y5_full, x5_full) = tile_y(app.screen(), "Glance Five")?;
        let (y2_full, _) = tile_y(app.screen(), "Glance Two")?;
        let (y1_full, _) = tile_y(app.screen(), "Glance One")?;
        assert!((y5_full - y2_full).abs() < 1.0, "4 tiles still share row 1 when sidebar hides");
        assert!(y1_full > y5_full + 200.0, "5th tile stays on row 2 even at 1920pt full width");
        assert!(
            x5_full > 100.0,
            "centered max-width grid offsets first column horizontally on wide monitors (x={x5_full})"
        );
        Ok(())
    }

    #[test]
    fn ipad_glance_supports_split_panes_and_auto_parks_sidebar_when_narrow() -> Result<(), String> {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use icebow_client::{Link, Update};
        use nsh_core::{
            geometry::{Points, Size},
            platform::{Idiom, Os},
        };
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn IpadGlanceHarness() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                static RUNS: AtomicUsize = AtomicUsize::new(0);
                let run = RUNS.fetch_add(1, Ordering::Relaxed);
                let root = std::env::temp_dir().join(format!("icebow-ipad-glance-{}-{run}", std::process::id()));
                let _ = std::fs::remove_dir_all(&root);
                let _ = std::fs::create_dir_all(&root);
                let desk = Desk::test_with_homes(std::slice::from_ref(&root));
                let host = untracked(|| desk.hosts())[0];
                host.hear_for_test(Update::Host("RockyMac".into()));
                host.hear_for_test(Update::Link(Link::Connected));
                let titles = ["Pad One", "Pad Two", "Pad Three"];
                let list: Vec<SessionSummary> = titles
                    .iter()
                    .enumerate()
                    .map(|(i, title)| SessionSummary {
                        title: (*title).into(),
                        state: SessionState::Running,
                        projects: vec!["Icebow".into()],
                        created_ms: (i as u64 + 1) * 1000,
                        since_ms: (i as u64 + 1) * 1000,
                        settled: false,
                        ..gone(&SessionId(format!("w-p{i}")))
                    })
                    .collect();
                host.hear_for_test(Update::Sessions(list));
                let status =
                    move || SharedString::from(format!("PAD_STATE:side={},glancing={}", desk.side(), desk.glancing()));
                cleanup(move || {
                    host.end();
                    let _ = std::fs::remove_dir_all(&root);
                });
                view().flex_1().child(super::super::sessions(desk)).child(
                    view()
                        .absolute()
                        .top_0()
                        .left_0()
                        .pointer_events(PointerEvents::None)
                        .child(text(status).test_id("pad-state")),
                )
            })
        }

        let tile_y = |screen: &nsh_testing::Screen, title: &str| -> Result<f32, String> {
            Ok(screen
                .layout(&format!("id:glance >> text:/^{title}$/"))?
                .ok_or_else(|| format!("missing iPad tile {title}"))?
                .bounds
                .origin
                .y
                .0)
        };

        // 1. iPad 11" Landscape (1194x834): sidebar stays open beside 2 Glance columns, then expands
        //    to 3 columns when the sidebar is hidden; right-edge Stage swipe strip hides while glancing.
        let mut land = EngineConfig::new(Root::of::<IpadGlanceHarness>());
        land.viewport = Size::new(Points(1194.0), Points(834.0));
        land.environment.os = Os::Ios;
        land.environment.idiom = Idiom::Pad;
        land.environment.reduce_motion = true;
        let mut app = Headless::start(land).map_err(|e| e.to_string())?;
        app.wait_for("id:toggle-glance")?;
        let side_btn = app.screen().layout("id:toggle-sessions")?.ok_or("missing toggle-sessions")?.bounds;
        let glance_btn = app.screen().layout("id:toggle-glance")?.ok_or("missing toggle-glance")?.bounds;
        let term_btn = app.screen().layout("id:terminal-button")?.ok_or("missing terminal-button")?.bounds;
        assert!(
            (side_btn.origin.y.0 - glance_btn.origin.y.0).abs() < 1.0,
            "Glance shares the header row with the sidebar toggle: side={side_btn:?} glance={glance_btn:?}"
        );
        assert!(
            side_btn.origin.x.0 < glance_btn.origin.x.0
                && glance_btn.origin.x.0 - (side_btn.origin.x.0 + side_btn.size.width.0) < 12.0,
            "Glance sits immediately beside the sidebar toggle: side={side_btn:?} glance={glance_btn:?}"
        );
        assert!(
            glance_btn.origin.x.0 + glance_btn.size.width.0 < term_btn.origin.x.0,
            "Glance sits on the leading side, left of trailing tools: glance={glance_btn:?} terminal={term_btn:?}"
        );
        assert!(app.screen().layout("id:stage-edge")?.is_some(), "Stage swipe edge exists before Glance opens");
        app.press("id:toggle-glance")?;
        app.wait_for("id:glance >> text:/^Pad Three$/")?;
        app.wait_for("text:PAD_STATE:side=true,glancing=true")?;
        app.settle();
        assert!(
            app.screen().layout("id:stage-edge")?.is_none(),
            "right-edge Stage swipe must stay disabled while Glance is open"
        );
        let y3 = tile_y(app.screen(), "Pad Three")?;
        let y2 = tile_y(app.screen(), "Pad Two")?;
        let y1 = tile_y(app.screen(), "Pad One")?;
        assert!((y3 - y2).abs() < 1.0, "2 tiles share row 1 beside sidebar on iPad 11 landscape");
        assert!(y1 > y3 + 200.0, "3rd tile wraps to row 2 beside sidebar on iPad 11 landscape");

        // Hide sidebar -> expands smoothly to all 3 tiles on row 1.
        app.press("id:toggle-sessions")?;
        app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
        app.settle();
        let y3_full = tile_y(app.screen(), "Pad Three")?;
        let y1_full = tile_y(app.screen(), "Pad One")?;
        assert!((y3_full - y1_full).abs() < 1.0, "all 3 tiles share row 1 once sidebar hides on iPad 11 landscape");

        // Tapping a tile closes Glance and restores the Stage edge swipe strip.
        app.press("id:glance >> text:/^Pad Two$/")?;
        app.wait_for("text:PAD_STATE:side=false,glancing=false")?;
        app.settle();
        assert!(app.screen().layout("id:stage-edge")?.is_some(), "Stage swipe edge returns after Glance closes");

        // Hardware keyboard on iPad: ⇧⌘\ opens Glance, and Return activates immediately without arrows.
        app.press_key("mod+shift+\\")?;
        app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
        app.settle();
        app.press_key("enter")?;
        app.wait_for("text:PAD_STATE:side=false,glancing=false")?;

        // 2. iPad 11" Portrait (834x1194): < 1016pt, so opening Glance auto-parks the sidebar instead
        //    of showing a 1-column tile list beside the session list; closing restores the sidebar, and
        //    tapping the sidebar toggle closes Glance as the sidebar comes back.
        let mut port = EngineConfig::new(Root::of::<IpadGlanceHarness>());
        port.viewport = Size::new(Points(834.0), Points(1194.0));
        port.environment.os = Os::Ios;
        port.environment.idiom = Idiom::Pad;
        port.environment.reduce_motion = true;
        let mut app = Headless::start(port).map_err(|e| e.to_string())?;
        app.wait_for("text:PAD_STATE:side=true,glancing=false")?;
        app.wait_for("id:toggle-glance")?;
        app.press("id:toggle-glance")?;
        app.wait_for("id:glance >> text:/^Pad Three$/")?;
        app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
        app.settle();
        let py3 = tile_y(app.screen(), "Pad Three")?;
        let py2 = tile_y(app.screen(), "Pad Two")?;
        let py1 = tile_y(app.screen(), "Pad One")?;
        assert!((py3 - py2).abs() < 1.0, "auto-parking sidebar gives 2 columns on iPad 11 portrait");
        assert!(py1 > py3 + 200.0, "3rd tile wraps to row 2 on iPad 11 portrait");

        // Closing Glance restores the auto-parked sidebar.
        app.press("id:toggle-glance")?;
        app.wait_for("text:PAD_STATE:side=true,glancing=false")?;

        // Re-opening Glance auto-parks again, and explicitly opening the sidebar closes Glance.
        app.press("id:toggle-glance")?;
        app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
        app.press("id:toggle-sessions")?;
        app.wait_for("text:PAD_STATE:side=true,glancing=false")?;

        // 3. iPad 11" Portrait with motion ON: opening Glance while the sidebar auto-parks must fade
        //    via `sinks_away` (zero off-center translation on the pane) instead of aiming at the
        //    pre-park 514pt 1-column frame.
        let mut motion_port = EngineConfig::new(Root::of::<IpadGlanceHarness>());
        motion_port.viewport = Size::new(Points(834.0), Points(1194.0));
        motion_port.environment.os = Os::Ios;
        motion_port.environment.idiom = Idiom::Pad;
        motion_port.environment.reduce_motion = false;
        let mut app = Headless::start(motion_port).map_err(|e| e.to_string())?;
        let animator = std::sync::Arc::new(std::sync::Mutex::new(nsh_core::animation::Animator::default()));
        let anim_obs = animator.clone();
        let bound_ids = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::<u32>::new()));
        let bound_obs = bound_ids.clone();
        let epoch = std::time::Instant::now();
        app.observe(move |_, batch| {
            let mut anim = anim_obs.lock().unwrap();
            let mut bound = bound_obs.lock().unwrap();
            for item in &batch.items {
                if let nsh_core::MountItem::AnimationBindings { id, bindings } = item {
                    if bindings.is_empty() {
                        bound.remove(id);
                    } else {
                        bound.insert(*id);
                    }
                }
                anim.apply(item);
            }
            anim.tick(epoch.elapsed().as_secs_f64());
        });
        let settled = |id: u32| -> Option<nsh_core::animation::AnimValues> {
            let mut copy = animator.lock().unwrap().clone();
            let now = epoch.elapsed().as_secs_f64();
            copy.tick(now);
            copy.tick(now + 2.0);
            let mut found = None;
            copy.write(|view| (view == id).then_some(view), |_, values, _| found = Some(values));
            found
        };
        app.wait_for("id:inbox >> text:/^Pad Three$/")?;
        app.press("id:inbox >> text:/^Pad Three$/")?;
        app.wait_for("id:feed")?;
        app.settle();
        let feed_id = app.screen().id("id:feed")?;
        let pane_id = {
            let nodes = app.screen().layout_nodes();
            let bound = bound_ids.lock().unwrap();
            let parent = |id: u32| nodes.iter().find(|n| n.id == id).map(|n| n.parent);
            std::iter::successors(Some(feed_id), |&id| parent(id).filter(|&up| up != nsh_core::ROOT_ID))
                .find(|id| bound.contains(id))
                .ok_or("the pane is bound to Glance's motion")?
        };
        app.press("id:toggle-glance")?;
        app.wait_for("id:glance >> text:/^Pad Three$/")?;
        app.wait_for("text:PAD_STATE:side=false,glancing=true")?;
        app.settle();
        let sunk = settled(pane_id).ok_or("pane motion values on open")?;
        assert_eq!(sunk.opacity, Some(0.0), "pane fades out via sinks_away");
        assert_eq!(sunk.transform[0], Some(0.0), "no off-center translateX while sidebar auto-parks");
        assert_eq!(sunk.transform[1], Some(0.0), "no off-center translateY while sidebar auto-parks");
        app.press("id:toggle-glance")?;
        app.wait_for("text:PAD_STATE:side=true,glancing=false")?;
        app.settle();
        let back = settled(pane_id).ok_or("pane motion values on close")?;
        assert_eq!(back.opacity, Some(1.0), "pane opacity returns to 1");
        assert_eq!(back.transform[0], Some(0.0), "pane translateX stays at 0");
        assert_eq!(back.transform[1], Some(0.0), "pane translateY stays at 0");
        assert_eq!(back.transform[5], Some(1.0), "pane scaleX returns to 1");
        assert_eq!(back.transform[6], Some(1.0), "pane scaleY returns to 1");
        Ok(())
    }
}
