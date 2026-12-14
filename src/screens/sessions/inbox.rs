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

use alton_proto::{Call, SessionId, SessionState, SessionSummary};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    super::panels::rex,
    chrome::any_rex_shown,
    goals::{
        self, GoalBucket, ListedGoal, collect_inbox_goals, goal_inbox_status, matches_goal_query, session_state_meta,
    },
};
use crate::{
    desk::{Desk, Listed, begun as session_begun},
    host::Host,
    keybindings::{ActionId, Keybindings, NavHandlers, NavMode, NavPriority, NavZone},
    timeline::brief,
    ui::{
        Act, Corner, Face, GoalInboxItem, GoalMark, GoalNestedSessionItem, Icon, Ink, NestedSessionRow, Origin,
        RowSwipes, STRONG, SessionFold, SessionFoldTone, SessionRow, Size, SwipeAct, SwipeTone, Tone, Type, Variant,
        button, corner, fold, goal_inbox_row, goal_nested_session_row, goal_nested_tree, group, icon, ink, label, mono,
        nested_tree, offering,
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

type SessionKey = (PathBuf, SessionId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum InboxBucket {
    NeedsYou,
    Pinned,
    Working,
    Done,
    Settled,
}

fn own_bucket(session: &SessionSummary) -> Option<InboxBucket> {
    if session.archived || session.role.is_some() {
        return None;
    }
    if needs_you(session) {
        Some(InboxBucket::NeedsYou)
    } else if in_pinned(session) {
        Some(InboxBucket::Pinned)
    } else if in_working(session) {
        Some(InboxBucket::Working)
    } else if in_done(session) {
        Some(InboxBucket::Done)
    } else if in_settled(session) {
        Some(InboxBucket::Settled)
    } else {
        None
    }
}

fn child_urgency_rank(session: &SessionSummary) -> u8 {
    match shown_state(session) {
        SessionState::Waiting => 0,
        SessionState::Running => 1,
        SessionState::Done | SessionState::Stopped if !session.settled => 2,
        SessionState::Done | SessionState::Stopped => 3,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ThreadSpec<K> {
    root: K,
    bucket: InboxBucket,
    /// `(child_key, via_parent_id_when_flattened_from_depth_ge_2)`
    children: Vec<(K, Option<String>)>,
}

/// Groups flat inbox sessions into 1-level collapsible parent-child threads based on
/// `SessionSummary.from`.
///
/// - Each visible child attaches to its highest visible root ancestor (flattening chains of depth
///   >= 2 to one visual level while preserving `via_parent` for grandchildren).
/// - Cycles are broken deterministically so no session is ever dropped.
/// - Threads promote to the highest-priority bucket among parent and descendants
///   (`NeedsYou > Pinned > Working > Done > Settled`).
/// - Children with archived or offline parents remain top-level roots.
fn group_session_threads<K, F>(items: &[(K, &SessionSummary)], resolve_parent: F) -> Vec<ThreadSpec<K>>
where
    K: Clone + Eq + Hash,
    F: Fn(&K, &alton_proto::Asker) -> Option<K>,
{
    let visible: Vec<(K, &SessionSummary, InboxBucket)> = items
        .iter()
        .filter_map(|(key, session)| own_bucket(session).map(|bucket| (key.clone(), *session, bucket)))
        .collect();

    let mut index_by_key: HashMap<K, usize> = HashMap::with_capacity(visible.len());
    for (idx, (key, _, _)) in visible.iter().enumerate() {
        index_by_key.entry(key.clone()).or_insert(idx);
    }

    let imm_parent: Vec<Option<usize>> = visible
        .iter()
        .enumerate()
        .map(|(idx, (key, session, _))| {
            let asker = session.from.as_ref()?;
            let parent_key = resolve_parent(key, asker)?;
            let parent_idx = *index_by_key.get(&parent_key)?;
            (parent_idx != idx).then_some(parent_idx)
        })
        .collect();

    let mut root_of: Vec<Option<usize>> = vec![None; visible.len()];
    for i in 0..visible.len() {
        if imm_parent[i].is_none() {
            continue;
        }
        let mut cur = i;
        let mut seen = HashSet::from([i]);
        while let Some(p) = imm_parent[cur] {
            if !seen.insert(p) {
                cur = *seen.iter().min().unwrap_or(&i);
                break;
            }
            cur = p;
        }
        if cur != i {
            root_of[i] = Some(cur);
        }
    }

    let mut children_by_root: HashMap<usize, Vec<(usize, Option<String>)>> = HashMap::new();
    for (i, root_idx) in root_of.iter().enumerate() {
        if let Some(root_idx) = root_idx {
            let via = imm_parent[i].filter(|&p| p != *root_idx).map(|p| visible[p].1.id.0.clone());
            children_by_root.entry(*root_idx).or_default().push((i, via));
        }
    }

    let mut out = Vec::new();
    for (i, (key, _, own)) in visible.iter().enumerate() {
        if root_of[i].is_some() {
            continue;
        }
        let mut kids = children_by_root.remove(&i).unwrap_or_default();
        kids.sort_by_key(|(child_idx, _)| child_urgency_rank(visible[*child_idx].1));
        let mut bucket = *own;
        for (child_idx, _) in &kids {
            bucket = bucket.min(visible[*child_idx].2);
        }
        let children = kids.into_iter().map(|(child_idx, via)| (visible[child_idx].0.clone(), via)).collect();
        out.push(ThreadSpec { root: key.clone(), bucket, children });
    }
    out
}

#[derive(Clone, PartialEq)]
struct NestedChild {
    listed: Listed,
    via_parent: Option<SharedString>,
}

#[derive(Clone, PartialEq)]
struct SessionThread {
    root: Listed,
    bucket: InboxBucket,
    children: Vec<NestedChild>,
}

impl SessionThread {
    fn key(&self) -> SessionKey {
        self.root.key()
    }

    fn fold_tone(&self) -> SessionFoldTone {
        if self.children.iter().any(|c| needs_you(&c.listed.session)) {
            SessionFoldTone::Attention
        } else if self.children.iter().any(|c| at_work(&c.listed.session)) {
            SessionFoldTone::Live
        } else {
            SessionFoldTone::Neutral
        }
    }

    fn promoted_summary(&self) -> Option<(SharedString, SessionFoldTone)> {
        if !resting(&self.root.session) {
            return None;
        }
        let waiting = self.children.iter().filter(|c| needs_you(&c.listed.session)).count();
        if waiting > 0 {
            return Some((SharedString::from(format!("{waiting} waiting")), SessionFoldTone::Attention));
        }
        let working = self.children.iter().filter(|c| at_work(&c.listed.session)).count();
        if working > 0 {
            return Some((SharedString::from(format!("{working} working")), SessionFoldTone::Live));
        }
        None
    }

    fn has_active_or_unsettled_child(&self) -> bool {
        self.children.iter().any(|c| !in_settled(&c.listed.session))
    }

    fn default_expanded(&self, desk: Desk) -> bool {
        self.children.iter().any(|c| {
            needs_you(&c.listed.session)
                || at_work(&c.listed.session)
                || desk.is_open(&c.listed.host, &c.listed.session.id)
                || desk.stage().is_beside(&c.listed.host, &c.listed.session.id)
        })
    }

    fn contains_open(&self, desk: Desk) -> bool {
        desk.is_open(&self.root.host, &self.root.session.id)
            || self.children.iter().any(|c| desk.is_open(&c.listed.host, &c.listed.session.id))
    }

    fn begun(&self) -> u64 {
        let mut best = if at_work(&self.root.session) { session_begun(&self.root.session) } else { 0 };
        for c in &self.children {
            if at_work(&c.listed.session) {
                best = best.max(session_begun(&c.listed.session));
            }
        }
        if best == 0 { session_begun(&self.root.session) } else { best }
    }
}

fn is_thread_expanded(desk: Desk, thread: &SessionThread, fold_overrides: Signal<HashMap<SessionKey, bool>>) -> bool {
    if thread.children.is_empty() {
        return false;
    }
    let key = thread.key();
    fold_overrides.with(|map| map.get(&key).copied()).unwrap_or_else(|| thread.default_expanded(desk))
}

fn resolve_asker_parent(child_key: &SessionKey, asker: &alton_proto::Asker, hosts: &[Host]) -> Option<SessionKey> {
    let on = asker.on.trim();
    if on.is_empty() {
        return Some((child_key.0.clone(), asker.session.clone()));
    }
    let host = hosts.iter().find(|host| host.answers_to(on))?;
    Some((host.place().home().clone(), asker.session.clone()))
}

fn ended(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Done | SessionState::Stopped) && !session.retrying()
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

#[derive(Clone, PartialEq, Eq, Hash)]
enum NavKey {
    NewSession,
    NewInRepo,
    Session(PathBuf, SessionId),
    Goal(PathBuf, i64),
    Rex(String, String, String),
}

#[derive(Clone, Copy)]
struct RemoteSidebarNav {
    kb: Keybindings,
    cursor: Signal<Option<NavKey>>,
    refs: Stored<HashMap<NavKey, ElementRef>>,
}

impl RemoteSidebarNav {
    fn new(kb: Keybindings) -> Self {
        Self { kb, cursor: signal(None), refs: stored(HashMap::new()) }
    }

    fn in_sidebar_zone(self) -> bool {
        self.kb.nav().mode() == NavMode::Navigate && self.kb.nav().zone() == NavZone::Sidebar
    }

    fn active(self) -> bool {
        self.in_sidebar_zone() && !self.kb.nav().has_focused_item()
    }

    fn is_focused(self, key: &NavKey) -> bool {
        self.active() && self.cursor.with(|cur| cur.as_ref() == Some(key))
    }

    fn wrap(self, key: NavKey, content: impl IntoElement) -> AnyElement {
        let row_ref = element_ref();
        let stored_key = stored(key.clone());
        self.refs.with(|map| {
            map.insert(key.clone(), row_ref);
        });
        cleanup(move || {
            let _ = self.refs.try_with(|map| {
                if map.get(&key) == Some(&row_ref) {
                    map.remove(&key);
                }
            });
        });
        let focused = move || self.is_focused(&stored_key.get());
        view()
            .element_ref(&row_ref)
            .rounded(|| corner(Corner::Medium))
            .style_when(focused, |s| s.bg(|| ink(Ink::Selection)).border_1().border_color(|| ink(Ink::Live)))
            .child(content)
            .into_element()
    }

    fn reveal(self, key: &NavKey) {
        let target = self.refs.with(|map| map.get(key).copied());
        if let Some(row_ref) = target {
            row_ref.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(false));
        }
    }

    fn focus(self, key: Option<NavKey>) {
        self.cursor.set(key.clone());
        if let Some(k) = key {
            self.reveal(&k);
        }
    }

    fn cursor_index(self, items: &[NavKey]) -> Option<usize> {
        self.cursor.with_untracked(|cur| cur.as_ref().and_then(|k| items.iter().position(|x| x == k)))
    }

    fn step(self, items: &[NavKey], delta: isize) -> bool {
        if items.is_empty() {
            return false;
        }
        let cur_idx = self.cursor_index(items);
        let next_idx = match cur_idx {
            Some(idx) => (idx as isize + delta).rem_euclid(items.len() as isize) as usize,
            None if delta >= 0 => 0,
            None => items.len() - 1,
        };
        let target = items[next_idx].clone();
        self.focus(Some(target));
        true
    }

    fn current_or_first(self, items: &[NavKey]) -> Option<NavKey> {
        self.cursor.get_untracked().or_else(|| items.first().cloned())
    }
}

pub(super) fn inbox(desk: Desk, rex_open: rex::Open, goals_open: goals::Open) -> (impl IntoElement, impl IntoElement) {
    build_inbox(desk, rex_open, goals_open, None)
}

pub(super) fn desktop_inbox(
    desk: Desk,
    rex_open: rex::Open,
    goals_open: goals::Open,
    on_open_repos: impl Fn() + 'static,
) -> (impl IntoElement, impl IntoElement) {
    build_inbox(desk, rex_open, goals_open, Some(Rc::new(on_open_repos)))
}

fn build_inbox(
    desk: Desk,
    rex_open: rex::Open,
    goals_open: goals::Open,
    on_open_repos: Option<Rc<dyn Fn()>>,
) -> (impl IntoElement, impl IntoElement) {
    let kb = desk.keybindings();
    let nav = RemoteSidebarNav::new(kb);
    let open_row: Signal<Option<String>> = signal(None);
    let fold_overrides: Signal<HashMap<SessionKey, bool>> = signal(HashMap::new());
    let expanded_goals: Signal<HashSet<(PathBuf, i64)>> = signal(HashSet::new());
    let goals_snapshot = computed(move || collect_inbox_goals(desk));
    let all_sessions = computed(move || {
        goals_snapshot.with(|(_, claimed)| {
            desk.sessions()
                .into_iter()
                .filter(|listed| listed.session.role.is_none() && !claimed.contains(&listed.key()))
                .collect::<Vec<_>>()
        })
    });
    let all_threads = computed(move || {
        let sessions = all_sessions.get();
        let hosts = desk.hosts();
        let pairs: Vec<(SessionKey, &SessionSummary)> =
            sessions.iter().map(|listed| (listed.key(), &listed.session)).collect();
        let specs = group_session_threads(&pairs, |child_key, asker| resolve_asker_parent(child_key, asker, &hosts));
        let mut by_key: HashMap<SessionKey, Listed> = HashMap::with_capacity(sessions.len());
        for listed in sessions {
            by_key.entry(listed.key()).or_insert(listed);
        }
        specs
            .into_iter()
            .filter_map(|spec| {
                let root = by_key.get(&spec.root)?.clone();
                let children = spec
                    .children
                    .into_iter()
                    .filter_map(|(child_key, via)| {
                        let listed = by_key.get(&child_key)?.clone();
                        Some(NestedChild { listed, via_parent: via.map(SharedString::from) })
                    })
                    .collect();
                Some(SessionThread { root, bucket: spec.bucket, children })
            })
            .collect::<Vec<_>>()
    });
    let goals_in = move |bucket: GoalBucket| {
        computed(move || {
            goals_snapshot.with(|(all, _)| all.iter().filter(|g| g.bucket == bucket).cloned().collect::<Vec<_>>())
        })
    };
    let needs_goals = goals_in(GoalBucket::NeedsYou);
    let working_goals = goals_in(GoalBucket::Working);
    let done_goals = goals_in(GoalBucket::Done);
    let idle_goals = goals_in(GoalBucket::Idle);
    let settled_goals = goals_in(GoalBucket::Settled);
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
    let rex_row = move |item: ReadSignal<ListedRex>, _: ReadSignal<usize>| {
        dynamic(move || {
            let known = item.get();
            let (h, rid, sid) = known.key();
            untracked(|| {
                let row = rex::sidebar_session_row(desk, known.host, rex_open, known.row);
                nav.wrap(NavKey::Rex(h, rid, sid), row)
            })
        })
    };
    let goal_row = move |item: ReadSignal<ListedGoal>, _: ReadSignal<usize>| {
        dynamic(move || {
            let known = item.get();
            untracked(|| listed_goal_tree(desk, rex_open, goals_open, expanded_goals, nav, known))
        })
    };
    let threads_in = move |bucket: InboxBucket| {
        move || all_threads.with(|all| all.iter().filter(|t| t.bucket == bucket).cloned().collect::<Vec<_>>())
    };
    let thread_rows = move |bucket: InboxBucket, in_pinned: bool| {
        each(
            threads_in(bucket),
            SessionThread::key,
            threaded_row(desk, rex_open, goals_open, open_row, fold_overrides, in_pinned, nav),
        )
    };
    let working_threads = move || {
        let mut all = threads_in(InboxBucket::Working)();
        all.sort_by_key(|thread| std::cmp::Reverse(thread.begun()));
        all
    };
    let bucket_count =
        move |bucket: InboxBucket| move || all_threads.with(|all| all.iter().filter(|t| t.bucket == bucket).count());
    let needs_rex_count = move || needs_rex.with(Vec::len);
    let working_rex_count = move || working_rex.with(Vec::len);
    let done_rex_count = move || done_rex.with(Vec::len);
    let idle_rex_count = move || idle_rex.with(Vec::len);
    let needs_goals_count = move || needs_goals.with(Vec::len);
    let working_goals_count = move || working_goals.with(Vec::len);
    let done_goals_count = move || done_goals.with(Vec::len);
    let idle_goals_count = move || idle_goals.with(Vec::len);
    let settled_goals_count = move || settled_goals.with(Vec::len);
    let needs_total = move || bucket_count(InboxBucket::NeedsYou)() + needs_goals_count() + needs_rex_count();
    let working_total = move || bucket_count(InboxBucket::Working)() + working_goals_count() + working_rex_count();
    let done_total = move || bucket_count(InboxBucket::Done)() + done_goals_count() + done_rex_count();
    let idle_total = move || idle_goals_count() + idle_rex_count();
    let settled_total = move || bucket_count(InboxBucket::Settled)() + settled_goals_count();
    let settled_shown = move || {
        let open = desk.settled_open().get();
        all_threads.with(|all| {
            all.iter()
                .filter(|t| t.bucket == InboxBucket::Settled && (open || t.contains_open(desk)))
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let settled_goals_shown = computed(move || {
        let open = desk.settled_open().get();
        settled_goals.with(|all| {
            all.iter().filter(|g| open || goals_open.is_detail(&g.host.key(), g.goal.id)).cloned().collect::<Vec<_>>()
        })
    });
    let show_all_done = signal(false);
    let show_all_settled = signal(false);
    let capped_thread_rows = move |source: Rc<dyn Fn() -> Vec<SessionThread>>, show_all: Signal<bool>| {
        let source_items = Rc::clone(&source);
        let items = move || {
            let all = source_items();
            if show_all.get() || all.len() <= INBOX_PAGE_CAP {
                all
            } else {
                all.into_iter().take(INBOX_PAGE_CAP).collect()
            }
        };
        let source_more = Rc::clone(&source);
        let more: Rc<dyn Fn() -> Option<usize>> = Rc::new(move || {
            let total = source_more().len();
            (!show_all.get() && total > INBOX_PAGE_CAP).then(|| total - INBOX_PAGE_CAP)
        });
        let more_cond = Rc::clone(&more);
        let more_label = Rc::clone(&more);
        view()
            .child(each(
                items,
                SessionThread::key,
                threaded_row(desk, rex_open, goals_open, open_row, fold_overrides, false, nav),
            ))
            .child(when(
                move || more_cond().is_some(),
                move || {
                    let more_label = Rc::clone(&more_label);
                    view().pt_1().items_center().child(
                        button(Variant::Default, Size::Sm, move || {
                            SharedString::from(format!("Show {} more", more_label().unwrap_or(0)))
                        })
                        .on_press(move || show_all.set(true)),
                    )
                },
            ))
    };
    let open_repos_for_row = on_open_repos.clone();
    let remote_new_row =
        when(
            move || nav.in_sidebar_zone() && desk.current().has_host(),
            move || {
                let new_row =
                    nsh_base::button()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2p5()
                        .py_2()
                        .rounded(|| corner(Corner::Medium))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .test_id("remote-nav-new-session")
                        .on_press(move || {
                            kb.dispatch_action(ActionId::SessionNew);
                            kb.nav().set_mode(NavMode::Session);
                        })
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(view().text_color(|| ink(Ink::Live)).child(icon(Icon::Compose, 14.0)))
                                .child(label("New session", Type::Step).font_weight(STRONG)),
                        )
                        .child(view().px_1p5().py_0p5().rounded_full().bg(|| theme().muted).child(
                            mono("OK", Type::Micro).font_weight(STRONG).text_color(|| theme().muted_foreground),
                        ));
                let open_repos_btn = open_repos_for_row.clone();
                let repo_row =
                    nsh_base::button()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2p5()
                        .py_2()
                        .rounded(|| corner(Corner::Medium))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .test_id("remote-nav-new-repo")
                        .on_press(move || {
                            if let Some(cb) = open_repos_btn.as_ref() {
                                cb();
                            }
                        })
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Folder, 14.0)))
                                .child(label("New in repo\u{2026}", Type::Step).font_weight(STRONG)),
                        )
                        .child(view().px_1p5().py_0p5().rounded_full().bg(|| theme().muted).child(
                            mono("OK", Type::Micro).font_weight(STRONG).text_color(|| theme().muted_foreground),
                        ));
                view()
                    .gap_1p5()
                    .child(nav.wrap(NavKey::NewSession, new_row))
                    .child(nav.wrap(NavKey::NewInRepo, repo_row))
            },
        );
    let groups = view()
        .gap_3()
        .child(remote_new_row)
        .child(when(
            move || needs_total() > 0,
            move || {
                let body = view()
                    .child(thread_rows(InboxBucket::NeedsYou, false))
                    .child(each(move || needs_goals.get(), ListedGoal::key, goal_row))
                    .child(each(move || needs_rex.get(), ListedRex::key, rex_row));
                group("Needs you", Tone::Attention, needs_total, None, body)
            },
        ))
        .child(when(
            move || bucket_count(InboxBucket::Pinned)() > 0,
            move || {
                group(
                    "Pinned",
                    Tone::Neutral,
                    bucket_count(InboxBucket::Pinned),
                    None,
                    thread_rows(InboxBucket::Pinned, true),
                )
            },
        ))
        .child(when(
            move || working_total() > 0,
            move || {
                let body = view()
                    .child(each(
                        working_threads,
                        SessionThread::key,
                        threaded_row(desk, rex_open, goals_open, open_row, fold_overrides, false, nav),
                    ))
                    .child(each(move || working_goals.get(), ListedGoal::key, goal_row))
                    .child(each(move || working_rex.get(), ListedRex::key, rex_row));
                group("Working", Tone::Live, working_total, None, body)
            },
        ))
        .child(when(
            move || done_total() > 0,
            move || {
                let done_source: Rc<dyn Fn() -> Vec<SessionThread>> = Rc::new(threads_in(InboxBucket::Done));
                let body = view()
                    .child(capped_thread_rows(done_source, show_all_done))
                    .child(each(move || done_goals.get(), ListedGoal::key, goal_row))
                    .child(each(move || done_rex.get(), ListedRex::key, rex_row));
                group("Done", Tone::Neutral, done_total, None, body)
            },
        ))
        .child(when(
            move || {
                all_sessions.with(Vec::is_empty) && goals_snapshot.with(|(g, _)| g.is_empty()) && !any_rex_shown(desk)
            },
            move || label("No sessions yet", Type::Meta).px_3p5().py_2().text_color(|| theme().muted_foreground),
        ));
    let folds = view()
        .gap_3()
        .child(when(
            move || idle_total() > 0,
            move || {
                let body = view().child(each(move || idle_goals.get(), ListedGoal::key, goal_row)).child(each(
                    move || idle_rex.get(),
                    ListedRex::key,
                    rex_row,
                ));
                group("Idle", Tone::Neutral, idle_total, None, body)
            },
        ))
        .child(when(
            move || settled_total() > 0,
            move || {
                let open = move || desk.settled_open().get();
                let settled_source: Rc<dyn Fn() -> Vec<SessionThread>> = Rc::new(settled_shown);
                let body = view()
                    .child(each(move || settled_goals_shown.get(), ListedGoal::key, goal_row))
                    .child(capped_thread_rows(settled_source, show_all_settled));
                fold("Settled", settled_total, open, move || desk.settled_open().update(|open| *open = !*open), body)
            },
        ));
    let found = computed(move || desk.found());
    let found_goals = computed(move || {
        let query = desk.searching()?;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(
            goals_snapshot
                .with(|(all, _)| all.iter().filter(|g| matches_goal_query(g, trimmed)).cloned().collect::<Vec<_>>()),
        )
    });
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
            + found_goals.with(|found| found.as_ref().map_or(0, Vec::len))
            + found_rex.with(|found| found.as_ref().map_or(0, Vec::len))
    };
    let results = move || {
        let session_rows = each(
            move || found.get().unwrap_or_default(),
            Listed::key,
            listed_row(desk, rex_open, goals_open, open_row, false, nav),
        );
        let goal_rows = each(move || found_goals.get().unwrap_or_default(), ListedGoal::key, goal_row);
        let rex_rows = each(move || found_rex.get().unwrap_or_default(), ListedRex::key, rex_row);
        let content = view().child(goal_rows).child(session_rows).child(rex_rows);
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

    if is_desktop()
        && let Some(open_repos) = on_open_repos
    {
        let nav_items = computed(move || {
            let mut out: Vec<NavKey> = Vec::new();
            if desk.current().has_host() {
                out.push(NavKey::NewSession);
                out.push(NavKey::NewInRepo);
            }
            let push_goals = |list: Vec<ListedGoal>, dst: &mut Vec<NavKey>| {
                let expanded = expanded_goals.get();
                for item in list {
                    let (home, gid) = item.key();
                    dst.push(NavKey::Goal(home.clone(), gid));
                    if expanded.contains(&(home.clone(), gid)) {
                        for member in item.members {
                            dst.push(NavKey::Session(home.clone(), member.session.id));
                        }
                    }
                }
            };
            if looking() {
                push_goals(found_goals.get().unwrap_or_default(), &mut out);
                for item in found.get().unwrap_or_default() {
                    let (home, id) = item.key();
                    out.push(NavKey::Session(home, id));
                }
                for item in found_rex.get().unwrap_or_default() {
                    let (h, rid, sid) = item.key();
                    out.push(NavKey::Rex(h, rid, sid));
                }
                return out;
            }
            let push_threads = |list: Vec<SessionThread>, dst: &mut Vec<NavKey>| {
                for thread in list {
                    let (home, id) = thread.key();
                    dst.push(NavKey::Session(home, id));
                    if is_thread_expanded(desk, &thread, fold_overrides) {
                        for child in thread.children {
                            let (chome, cid) = child.listed.key();
                            dst.push(NavKey::Session(chome, cid));
                        }
                    }
                }
            };
            let push_rex = |list: Vec<ListedRex>, dst: &mut Vec<NavKey>| {
                for item in list {
                    let (h, rid, sid) = item.key();
                    dst.push(NavKey::Rex(h, rid, sid));
                }
            };
            push_threads(threads_in(InboxBucket::NeedsYou)(), &mut out);
            push_goals(needs_goals.get(), &mut out);
            push_rex(needs_rex.get(), &mut out);
            push_threads(threads_in(InboxBucket::Pinned)(), &mut out);
            push_threads(working_threads(), &mut out);
            push_goals(working_goals.get(), &mut out);
            push_rex(working_rex.get(), &mut out);
            let done_items = threads_in(InboxBucket::Done)();
            let done_cap = if show_all_done.get() { done_items.len() } else { INBOX_PAGE_CAP };
            push_threads(done_items.into_iter().take(done_cap).collect(), &mut out);
            push_goals(done_goals.get(), &mut out);
            push_rex(done_rex.get(), &mut out);
            push_goals(idle_goals.get(), &mut out);
            push_rex(idle_rex.get(), &mut out);
            if desk.settled_open().get() {
                push_goals(settled_goals_shown.get(), &mut out);
                let settled_items = settled_shown();
                let settled_cap = if show_all_settled.get() { settled_items.len() } else { INBOX_PAGE_CAP };
                push_threads(settled_items.into_iter().take(settled_cap).collect(), &mut out);
            }
            out
        });

        let was_nav = Cell::new(false);
        effect(move || {
            let active = nav.active();
            if active && !was_nav.replace(true) {
                untracked(|| {
                    let items = nav_items.get_untracked();
                    let current = if let Some((host, target)) = rex_open.picked() {
                        Some(NavKey::Rex(host.key().to_string(), target.host_id, target.session_id))
                    } else {
                        let host = desk.current();
                        host.open_session().map(|s| NavKey::Session(host.place().home().clone(), s.id))
                    };
                    let initial = current.filter(|k| items.contains(k)).or_else(|| items.first().cloned());
                    nav.focus(initial);
                });
            } else if !active {
                was_nav.set(false);
            }
        });

        kb.nav().set_sidebar_list_enter_handler(move |at_bottom| {
            let items = nav_items.get_untracked();
            let target = if at_bottom { items.last().cloned() } else { items.first().cloned() };
            nav.focus(target);
        });

        let step_nav = move |delta: isize| -> bool {
            let items = nav_items.get_untracked();
            if items.is_empty() {
                return kb.nav().focus_sidebar_chrome(delta > 0);
            }
            let cur_idx = nav.cursor_index(&items);
            if delta < 0 && cur_idx.is_none_or(|i| i == 0) && kb.nav().focus_sidebar_chrome(false) {
                return true;
            }
            if delta > 0 && cur_idx.is_some_and(|i| i + 1 >= items.len()) && kb.nav().focus_sidebar_chrome(true) {
                return true;
            }
            nav.step(&items, delta)
        };

        let open_repos_for_ok = Rc::clone(&open_repos);
        let activate_nav = move || -> bool {
            let items = nav_items.get_untracked();
            let Some(target) = nav.current_or_first(&items) else { return false };
            match target {
                NavKey::NewSession => {
                    kb.nav().set_mode(NavMode::Session);
                    kb.dispatch_action(ActionId::SessionNew)
                }
                NavKey::NewInRepo => {
                    open_repos_for_ok();
                    true
                }
                NavKey::Session(home, id) => {
                    if let Some(host) = untracked(|| desk.hosts()).into_iter().find(|h| *h.place().home() == home) {
                        goals_open.close();
                        rex_open.close();
                        desk.open_on(&host, &id);
                        kb.nav().set_mode(NavMode::Session);
                        true
                    } else {
                        false
                    }
                }
                NavKey::Goal(home, goal_id) => {
                    let found_goal = goals_snapshot
                        .with_untracked(|(all, _)| all.iter().find(|g| g.key() == (home.clone(), goal_id)).cloned());
                    if let Some(listed) = found_goal {
                        open_goal_row(desk, rex_open, goals_open, &listed);
                        kb.nav().set_mode(NavMode::Session);
                        true
                    } else {
                        false
                    }
                }
                NavKey::Rex(host_key, rex_host_id, rex_session_id) => {
                    let found_item = all_rex
                        .get_untracked()
                        .into_iter()
                        .find(|item| item.key() == (host_key.clone(), rex_host_id.clone(), rex_session_id.clone()));
                    if let Some(item) = found_item {
                        goals_open.close();
                        rex_open.pick_session(desk, item.host, &item.row);
                        kb.nav().set_mode(NavMode::Session);
                        true
                    } else {
                        false
                    }
                }
            }
        };

        let open_repos_for_hold = Rc::clone(&open_repos);
        let hold_ok_nav = move || -> bool {
            let items = nav_items.get_untracked();
            let Some(target) = nav.current_or_first(&items) else { return false };
            match target {
                NavKey::NewSession | NavKey::NewInRepo => {
                    open_repos_for_hold();
                    true
                }
                NavKey::Session(home, id) => {
                    let Some(host) = untracked(|| desk.hosts()).into_iter().find(|h| *h.place().home() == home) else {
                        return false;
                    };
                    let Some(session) = untracked(|| host.session(&id)) else {
                        return false;
                    };
                    if ended(&session) && !session.settled && !session.archived {
                        host.command(Call::Settle { session: id });
                    } else if !session.archived {
                        host.command(Call::Pin { session: id, pinned: !session.pinned });
                    }
                    true
                }
                NavKey::Goal(home, goal_id) => {
                    expanded_goals.update(|set| {
                        let key = (home, goal_id);
                        if !set.remove(&key) {
                            set.insert(key);
                        }
                    });
                    true
                }
                NavKey::Rex(..) => false,
            }
        };

        let open_repos_for_right = Rc::clone(&open_repos);
        kb.nav().register_nav(
            NavPriority::Surface,
            move || {
                kb.nav().mode() == NavMode::Navigate
                    && kb.nav().zone() == NavZone::Sidebar
                    && !kb.nav().has_focused_item()
                    && !desk.glancing()
            },
            NavHandlers {
                up: Some(Rc::new(move || step_nav(-1))),
                down: Some(Rc::new(move || step_nav(1))),
                left: Some(Rc::new(move || {
                    if looking() {
                        return false;
                    }
                    let items = nav_items.get_untracked();
                    let Some(NavKey::Session(home, id)) = nav.current_or_first(&items) else {
                        return false;
                    };
                    let key = (home, id);
                    let threads = all_threads.get_untracked();
                    if let Some(thread) = threads.iter().find(|t| t.key() == key) {
                        if !thread.children.is_empty() && is_thread_expanded(desk, thread, fold_overrides) {
                            fold_overrides.update(|m| {
                                m.insert(key, false);
                            });
                            return true;
                        }
                    } else if let Some(parent) =
                        threads.iter().find(|t| t.children.iter().any(|c| c.listed.key() == key))
                    {
                        let (phome, pid) = parent.key();
                        nav.focus(Some(NavKey::Session(phome, pid)));
                        return true;
                    }
                    false
                })),
                right: Some(Rc::new(move || {
                    let items = nav_items.get_untracked();
                    let current = nav.current_or_first(&items);
                    if current == Some(NavKey::NewInRepo) {
                        open_repos_for_right();
                    } else if !looking()
                        && let Some(NavKey::Session(home, id)) = current
                        && let key = (home, id)
                        && let Some(thread) = all_threads.get_untracked().into_iter().find(|t| t.key() == key)
                        && !thread.children.is_empty()
                        && !is_thread_expanded(desk, &thread, fold_overrides)
                    {
                        fold_overrides.update(|m| {
                            m.insert(key, true);
                        });
                    } else if !kb.nav().step_zone(1) {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                })),
                ok: Some(Rc::new(activate_nav)),
                hold_ok: Some(Rc::new(hold_ok_nav)),
                back: Some(Rc::new(move || {
                    kb.nav().set_mode(NavMode::Session);
                    true
                })),
                mic_press: Some(Rc::new(move || {
                    kb.nav().set_mode(NavMode::Session);
                    let _ = kb.dispatch_action(ActionId::SessionNew);
                    false
                })),
                ..NavHandlers::default()
            },
        );
    }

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

fn is_row_selected(desk: Desk, rex_open: rex::Open, goals_open: goals::Open, host: Host, id: &SessionId) -> bool {
    !rex_open.is_active() && !goals_open.is_active() && desk.is_open(&host, id)
}

fn open_goal_row(desk: Desk, rex_open: rex::Open, goals_open: goals::Open, listed: &ListedGoal) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    if !listed.goal.completed
        && let Some(lead) =
            listed.goal.coordinator.as_ref().filter(|sid| listed.members.iter().any(|m| &m.session.id == *sid))
    {
        batch(|| {
            goals_open.close();
            rex_open.close();
            desk.open_on(&listed.host, lead);
        });
        return;
    }
    goals_open.open_goal(desk, rex_open, listed.host.key(), listed.goal.id);
}

const GOAL_DETAILS: &str = "goal-details";
const GOAL_LEAD: &str = "goal-lead";
const GOAL_COMPLETE: &str = "goal-complete";
const GOAL_REOPEN: &str = "goal-reopen";

fn listed_goal_tree(
    desk: Desk,
    rex_open: rex::Open,
    goals_open: goals::Open,
    expanded_goals: Signal<HashSet<(PathBuf, i64)>>,
    nav: RemoteSidebarNav,
    listed: ListedGoal,
) -> AnyElement {
    let host = listed.host;
    let host_key = host.key();
    let goal_key = listed.key();
    let goal_id = listed.goal.id;
    let project_id = stored(listed.project_id.clone());
    let completed = listed.goal.completed;
    let lead_id =
        stored(listed.goal.coordinator.clone().filter(|sid| listed.members.iter().any(|m| &m.session.id == sid)));
    let member_ids: Vec<SessionId> = listed.members.iter().map(|m| m.session.id.clone()).collect();
    let member_ids_for_sel = stored(member_ids);
    let row_key_str = listed.row_key();
    let (status, tone) = goal_inbox_status(&listed);
    let recedes = matches!(listed.bucket, GoalBucket::Idle | GoalBucket::Settled);
    let member_count = listed.members.len();

    let key_for_exp = stored(goal_key.clone());
    let is_expanded = move || member_count > 0 && expanded_goals.with(|set| set.contains(&key_for_exp.get()));
    let key_for_toggle = stored(goal_key.clone());
    let toggle_expand = move || {
        let key = key_for_toggle.get();
        expanded_goals.update(|set| {
            if !set.remove(&key) {
                set.insert(key);
            }
        });
    };

    let host_key_for_sel = stored(host_key.clone());
    let is_selected = move || {
        if goals_open.is_detail(&host_key_for_sel.get(), goal_id) {
            return true;
        }
        if is_expanded() || goals_open.is_active() || rex_open.is_active() {
            return false;
        }
        member_ids_for_sel.get().iter().any(|sid| desk.is_open(&host, sid))
    };

    let listed_for_open = stored(listed.clone());
    let on_press = move || {
        open_goal_row(desk, rex_open, goals_open, &listed_for_open.get());
    };

    let row = goal_inbox_row(
        GoalInboxItem {
            key: row_key_str,
            project: listed.project_display.clone(),
            title: SharedString::from(listed.goal.title.clone()),
            status,
            tone,
            member_count,
            recedes,
            completed,
        },
        is_selected,
        is_expanded,
        on_press,
        toggle_expand,
    );

    let host_key_for_act = stored(host_key);
    let row_with_menu = offering(
        row,
        move || {
            let mut items = vec![Act { key: GOAL_DETAILS, name: "Open goal details", symbol: "scope" }];
            if lead_id.get().is_some() {
                items.push(Act { key: GOAL_LEAD, name: "Open lead session", symbol: "bubble.left.and.bubble.right" });
            }
            if completed {
                items.push(Act { key: GOAL_REOPEN, name: "Reopen goal", symbol: "arrow.clockwise" });
            } else {
                items.push(Act { key: GOAL_COMPLETE, name: "Complete goal", symbol: "checkmark.circle" });
            }
            items
        },
        move |act| match act {
            GOAL_DETAILS => goals_open.open_goal(desk, rex_open, host_key_for_act.get(), goal_id),
            GOAL_LEAD => {
                if let Some(sid) = lead_id.get() {
                    batch(|| {
                        goals_open.close();
                        rex_open.close();
                        desk.open_on(&host, &sid);
                    });
                }
            }
            GOAL_COMPLETE => {
                goals_open.request_complete(host.key(), project_id.get(), goal_id);
            }
            GOAL_REOPEN => {
                host.command(Call::EditGoal {
                    project: project_id.get(),
                    id: goal_id,
                    edit: alton_proto::GoalEdit::Completed(false),
                });
            }
            _ => {}
        },
    );

    let parent = nav.wrap(NavKey::Goal(goal_key.0.clone(), goal_id), row_with_menu);

    let members = stored(listed.members);
    let home = stored(goal_key.0);
    let children = when(is_expanded, move || {
        let mut rows = view().gap_0p5();
        for member in members.get() {
            let sid = member.session.id.clone();
            let sid_stored = stored(sid.clone());
            let sid_fn = move || sid_stored.get();
            let (state_label, state_tone) = session_state_meta(&member.session);
            let child_key = untracked(|| row_key(host, &sid));
            let title = SharedString::from(if member.session.title.is_empty() {
                sid.0.clone()
            } else {
                member.session.title.clone()
            });
            let child_btn = goal_nested_session_row(
                GoalNestedSessionItem {
                    key: SharedString::from(child_key),
                    session_id: SharedString::from(sid.0.clone()),
                    title,
                    coordinator: member.coordinator,
                    state_label,
                    tone: state_tone,
                },
                move || is_row_selected(desk, rex_open, goals_open, host, &sid_fn()),
                move || {
                    if !is_desktop() {
                        dismiss_keyboard();
                    }
                    batch(|| {
                        goals_open.close();
                        rex_open.close();
                        desk.open_on(&host, &sid_fn());
                    });
                },
            );
            let child_acted = acted_on(desk, host, sid_fn, child_btn);
            rows = rows.child(nav.wrap(NavKey::Session(home.get(), sid), child_acted));
        }
        goal_nested_tree(rows)
    });

    view().child(parent).child(children).into_element()
}

fn listed(
    desk: Desk,
    rex_open: rex::Open,
    goals_open: goals::Open,
    host: Host,
    id: SessionId,
    open_row: Signal<Option<String>>,
    in_pinned: bool,
) -> impl IntoElement {
    listed_with_fold(desk, rex_open, goals_open, host, id, open_row, in_pinned, None, Rc::new(|| false))
}

#[allow(clippy::too_many_arguments)]
fn listed_with_fold(
    desk: Desk,
    rex_open: rex::Open,
    goals_open: goals::Open,
    host: Host,
    id: SessionId,
    open_row: Signal<Option<String>>,
    in_pinned: bool,
    fold: Option<SessionFold>,
    keep_prominent: Rc<dyn Fn() -> bool>,
) -> impl IntoElement {
    let key = untracked(|| row_key(host, &id));
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let keep_prominent = stored(keep_prominent);
    // A press outside the Line puts a touch screen's keyboard away, this one too.
    let open = move || {
        if !is_desktop() {
            dismiss_keyboard();
        }
        batch(|| {
            goals_open.close();
            rex_open.close();
            desk.open_on(&host, &id());
        });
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
            let can_beside =
                crate::ui::panes() && !desk.is_open(&host, &session.id) && !desk.stage().is_beside(&host, &session.id);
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
    let row = SessionRow(move || {
        let mut f = face(desk, host, of)();
        if keep_prominent.with(|k| k()) {
            f.recedes = false;
        }
        f
    })
    .listed_with_swipes_and_fold(
        &key,
        move || is_row_selected(desk, rex_open, goals_open, host, &id()),
        open,
        move || host.command(Call::Settle { session: id() }),
        Some(swipes),
        in_pinned,
        fold,
    );
    acted_on(desk, host, id, row)
}

fn nested_child_row(
    desk: Desk,
    rex_open: rex::Open,
    goals_open: goals::Open,
    host: Host,
    id: SessionId,
    via_parent: Option<SharedString>,
) -> impl IntoElement {
    let key = untracked(|| row_key(host, &id));
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let open = move || {
        if !is_desktop() {
            dismiss_keyboard();
        }
        batch(|| {
            goals_open.close();
            rex_open.close();
            desk.open_on(&host, &id());
        });
    };
    let row = NestedSessionRow(face(desk, host, of)).listed(
        &key,
        via_parent,
        move || is_row_selected(desk, rex_open, goals_open, host, &id()),
        open,
    );
    acted_on(desk, host, id, row)
}

fn threaded_row(
    desk: Desk,
    rex_open: rex::Open,
    goals_open: goals::Open,
    open_row: Signal<Option<String>>,
    fold_overrides: Signal<HashMap<SessionKey, bool>>,
    in_pinned: bool,
    nav: RemoteSidebarNav,
) -> impl Fn(ReadSignal<SessionThread>, ReadSignal<usize>) -> AnyElement + Copy {
    move |thread_sig, _| {
        let (home, id, host) = thread_sig.with_untracked(|t| {
            let (home, id) = t.key();
            (home, id, t.root.host)
        });
        let thread_key = stored((home.clone(), id.clone()));
        let is_expanded = move || {
            let key = thread_key.get();
            fold_overrides
                .with(|map| map.get(&key).copied())
                .unwrap_or_else(|| thread_sig.with(|t| t.default_expanded(desk)))
        };
        let fold = SessionFold {
            count: Rc::new(move || thread_sig.with(|t| t.children.len())),
            expanded: Rc::new(is_expanded),
            tone: Rc::new(move || thread_sig.with(SessionThread::fold_tone)),
            summary: Rc::new(move || thread_sig.with(SessionThread::promoted_summary)),
            on_toggle: Rc::new(move || {
                let next = !untracked(is_expanded);
                let key = thread_key.get();
                fold_overrides.update(|map| {
                    map.insert(key, next);
                });
            }),
        };
        let keep_prominent: Rc<dyn Fn() -> bool> =
            Rc::new(move || thread_sig.with(SessionThread::has_active_or_unsettled_child));
        let parent_el = listed_with_fold(
            desk,
            rex_open,
            goals_open,
            host,
            id.clone(),
            open_row,
            in_pinned,
            Some(fold),
            keep_prominent,
        );
        let parent_wrapped = nav.wrap(NavKey::Session(home, id), parent_el);
        let show_children = move || !thread_sig.with(|t| t.children.is_empty()) && is_expanded();
        let children = move || thread_sig.with(|t| t.children.clone());
        let child_tree = when(show_children, move || {
            nested_tree(each(
                children,
                |c: &NestedChild| c.listed.key(),
                move |child_sig, _| {
                    let (chome, cid, chost, via) = child_sig.with_untracked(|c| {
                        let (chome, cid) = c.listed.key();
                        (chome, cid, c.listed.host, c.via_parent.clone())
                    });
                    let el = nested_child_row(desk, rex_open, goals_open, chost, cid.clone(), via);
                    nav.wrap(NavKey::Session(chome, cid), el)
                },
            ))
        });
        view().child(parent_wrapped).child(child_tree).into_element()
    }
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
            let can_beside =
                crate::ui::panes() && !desk.is_open(&host, &session.id) && !desk.stage().is_beside(&host, &session.id);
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
    rex_open: rex::Open,
    goals_open: goals::Open,
    open_row: Signal<Option<String>>,
    in_pinned: bool,
    nav: RemoteSidebarNav,
) -> impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy {
    move |row, _| {
        row.with_untracked(|known| {
            let (home, id) = known.key();
            let el = listed(desk, rex_open, goals_open, known.host, id.clone(), open_row, in_pinned);
            nav.wrap(NavKey::Session(home, id), el)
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
        let goal =
            host.session_goal(&session.id).map(|g| GoalMark { title: g.title, lead: g.lead, completed: g.completed });
        Face {
            state: shown_state(&session),
            folders: session.projects.iter().cloned().map(SharedString::from).collect(),
            id: session.id.0.clone().into(),
            worktree_branch: session.worktree_branch.clone().filter(|b| !b.is_empty()).map(SharedString::from),
            from,
            goal,
            title: session.title.clone().into(),
            computer,
            remote: desk.several() && host.elsewhere(),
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
        SessionState::Running if session.retrying() => "Retrying".into(),
        SessionState::Running if ended(session) => "In the background".into(),
        SessionState::Running if session.since_ms == 0 => SharedString::default(),
        SessionState::Running => brief(now_ms, session.since_ms).into(),
        SessionState::Stopped if session.paused.is_some() => {
            format!("Waits for {}", session.paused.as_ref().map_or("", |paused| paused.name.as_str())).into()
        }
        SessionState::Done | SessionState::Stopped => brief(now_ms, session.updated_ms).into(),
    }
}

pub(super) use crate::timeline::shown_state;

/// What stands for a session its computer no longer lists, while its row or its open view goes:
/// stopped and settled, with nothing in it.
pub(super) fn gone(id: &SessionId) -> SessionSummary {
    SessionSummary {
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        project_paths: Vec::new(),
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
    use alton_proto::{CiState, PrOffer};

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

        let retrying = SessionSummary {
            settled: false,
            recovery: Some(alton_proto::Recovery {
                turn: 1,
                attempts: 0,
                limit: 2,
                why: "The agent stopped unexpectedly.".into(),
                retry_ms: 5_000,
                given_up: false,
            }),
            ..of(SessionState::Stopped, since(1.0), since(0.1))
        };
        assert!(!ended(&retrying));
        let keys: Vec<&str> = acts(&retrying, false, false).into_iter().map(|a| a.key).collect();
        assert!(
            !keys.contains(&SETTLE) && !keys.contains(&ARCHIVE),
            "retrying row must not offer Settle/Archive: {keys:?}"
        );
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
                effort: None,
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
                effort: None,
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

    #[test]
    fn sidebar_selection_highlights_at_most_one_session_across_hosts_and_rex() -> Result<(), String> {
        use std::sync::{Mutex, OnceLock};

        use nsh_engine::{EngineConfig, Points, Root};
        use nsh_testing::Headless;

        type BenchOutcome = Mutex<Option<Result<(), String>>>;
        static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
        let result = RESULT.get_or_init(|| Mutex::new(None));
        *result.lock().unwrap() = None;

        #[component]
        fn InboxSelectionBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let root = std::env::temp_dir().join(format!("alton-inbox-sel-{}", std::process::id()));
                let mac_home = root.join("mac");
                let pc_home = root.join("pc");
                let _ = std::fs::create_dir_all(&mac_home);
                let _ = std::fs::create_dir_all(&pc_home);

                let outcome = (|| -> Result<(), String> {
                    let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
                    let rex_open = rex::Open::new();
                    let goals_open = goals::Open::new();
                    let hosts = untracked(|| desk.hosts());
                    let (mac, pc) = (hosts[0], hosts[1]);
                    let w1365 = SessionId("w1365".into());
                    let w213 = SessionId("w213".into());

                    // Even if both hosts somehow had an open session id, only the current host's
                    // row is selected in the sidebar.
                    desk.open_on(&mac, &w1365);
                    pc.open(&w213);
                    let mac_sel = untracked(|| is_row_selected(desk, rex_open, goals_open, mac, &w1365));
                    let pc_sel = untracked(|| is_row_selected(desk, rex_open, goals_open, pc, &w213));
                    if !mac_sel || pc_sel {
                        return Err(format!("expected only mac selected (mac={mac_sel}, pc={pc_sel})"));
                    }

                    // While Rex is active, no Alton session row is selected.
                    rex_open.start_creating(desk, mac);
                    let mac_sel_rex = untracked(|| is_row_selected(desk, rex_open, goals_open, mac, &w1365));
                    let pc_sel_rex = untracked(|| is_row_selected(desk, rex_open, goals_open, pc, &w213));
                    if mac_sel_rex || pc_sel_rex {
                        return Err(format!(
                            "expected no Alton row selected while Rex is active (mac={mac_sel_rex}, pc={pc_sel_rex})"
                        ));
                    }

                    // While Goals Board is active, no Alton session row is selected.
                    goals_open.open_board(desk, rex_open);
                    let mac_sel_goals = untracked(|| is_row_selected(desk, rex_open, goals_open, mac, &w1365));
                    let pc_sel_goals = untracked(|| is_row_selected(desk, rex_open, goals_open, pc, &w213));
                    if mac_sel_goals || pc_sel_goals {
                        return Err(format!(
                            "expected no Alton row selected while Goals is active (mac={mac_sel_goals}, pc={pc_sel_goals})"
                        ));
                    }

                    let hosts_to_end = (mac, pc);
                    let dir_to_clean = root.clone();
                    cleanup(move || {
                        hosts_to_end.0.end();
                        hosts_to_end.1.end();
                        let _ = std::fs::remove_dir_all(&dir_to_clean);
                    });
                    Ok(())
                })();

                *RESULT.get().unwrap().lock().unwrap() = Some(outcome);
                view().w(px(40.0)).h(px(20.0)).test_id("inbox-sel-bench-done").child(text("done"))
            })
        }

        let mut cfg = EngineConfig::new(Root::of::<InboxSelectionBench>());
        cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:inbox-sel-bench-done")?;
        drop(app);
        result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
    }

    #[test]
    fn group_session_threads_promotes_parent_flattens_chains_resolves_cross_host_and_breaks_cycles() {
        let mk =
            |id: &str, state: SessionState, settled: bool, pinned: bool, from: Option<(&str, &str)>| SessionSummary {
                state,
                settled,
                pinned,
                from: from.map(|(sid, on)| alton_proto::Asker {
                    session: SessionId(sid.into()),
                    title: String::new(),
                    on: on.into(),
                    hops: 1,
                }),
                ..gone(&SessionId(id.into()))
            };

        // 1. Done parent + Working child + cross-host Done child -> promotes to Working, Working child first.
        let parent_done = mk("w1369", SessionState::Done, false, false, None);
        let child_remote_done = mk("w214", SessionState::Done, false, false, Some(("w1369", "RockyMac")));
        let child_working = mk("w1371", SessionState::Running, false, false, Some(("w1369", "")));

        // 2. Settled parent + Waiting child -> promotes to NeedsYou.
        let parent_settled = mk("w1320", SessionState::Done, true, false, None);
        let child_waiting = mk("w1321", SessionState::Waiting, false, false, Some(("w1320", "RockyMac")));

        // 3. Multi-level chain w1350 -> w1352 -> w1355 -> flattened to 1 level under w1350 with via cue.
        let grand_root = mk("w1350", SessionState::Done, false, false, None);
        let mid_child = mk("w1352", SessionState::Done, false, false, Some(("w1350", "")));
        let grand_child = mk("w1355", SessionState::Done, false, false, Some(("w1352", "")));

        // 4. Orphaned child (parent archived or offline host) stays top-level.
        let archived_parent = SessionSummary { archived: true, ..mk("w1200", SessionState::Done, false, false, None) };
        let orphan = mk("w1340", SessionState::Done, false, false, Some(("w1200", "")));
        let offline_orphan = mk("w1341", SessionState::Done, false, false, Some(("w99", "OfflineBox")));

        // 5. Cycle a <-> b resolves deterministically without dropping either session.
        let cyc_a = mk("w800", SessionState::Done, false, false, Some(("w801", "")));
        let cyc_b = mk("w801", SessionState::Done, false, false, Some(("w800", "")));

        let items: Vec<((&str, &str), &SessionSummary)> = vec![
            (("RockyMac", "w1369"), &parent_done),
            (("ROCKYPC", "w214"), &child_remote_done),
            (("RockyMac", "w1371"), &child_working),
            (("RockyMac", "w1320"), &parent_settled),
            (("RockyMac", "w1321"), &child_waiting),
            (("RockyMac", "w1350"), &grand_root),
            (("RockyMac", "w1352"), &mid_child),
            (("RockyMac", "w1355"), &grand_child),
            (("RockyMac", "w1200"), &archived_parent),
            (("RockyMac", "w1340"), &orphan),
            (("RockyMac", "w1341"), &offline_orphan),
            (("RockyMac", "w800"), &cyc_a),
            (("RockyMac", "w801"), &cyc_b),
        ];

        let threads = group_session_threads(&items, |(child_host, _), asker| {
            let on = asker.on.trim();
            let target_host = if on.is_empty() {
                *child_host
            } else if on == "RockyMac" {
                "RockyMac"
            } else if on == "ROCKYPC" {
                "ROCKYPC"
            } else {
                return None;
            };
            let target_id = items.iter().find(|((h, id), _)| *h == target_host && *id == asker.session.0.as_str())?.0.1;
            Some((target_host, target_id))
        });

        let by_root = |id: &str| threads.iter().find(|t| t.root.1 == id).cloned();

        let t_1369 = by_root("w1369").expect("w1369 root thread");
        assert_eq!(t_1369.bucket, InboxBucket::Working, "working child promotes Done parent to Working");
        assert_eq!(
            t_1369.children,
            vec![(("RockyMac", "w1371"), None), (("ROCKYPC", "w214"), None)],
            "working child sorts before done cross-host child"
        );

        let t_1320 = by_root("w1320").expect("w1320 root thread");
        assert_eq!(t_1320.bucket, InboxBucket::NeedsYou, "waiting child promotes Settled parent to NeedsYou");
        assert_eq!(t_1320.children, vec![(("RockyMac", "w1321"), None)]);

        let t_1350 = by_root("w1350").expect("w1350 chain root");
        assert_eq!(t_1350.bucket, InboxBucket::Done);
        assert_eq!(
            t_1350.children,
            vec![(("RockyMac", "w1352"), None), (("RockyMac", "w1355"), Some("w1352".to_owned()))],
            "grandchild flattens to 1 level with immediate parent cue"
        );

        assert!(by_root("w1200").is_none(), "archived parent is excluded");
        let t_orphan = by_root("w1340").expect("orphan stays top-level");
        assert!(t_orphan.children.is_empty());
        let t_offline = by_root("w1341").expect("offline-parent child stays top-level");
        assert!(t_offline.children.is_empty());

        let t_cyc = by_root("w800").expect("cycle keeps earliest node as root");
        assert_eq!(t_cyc.children, vec![(("RockyMac", "w801"), None)]);
    }
}
