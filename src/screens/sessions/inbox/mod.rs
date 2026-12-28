//! The list of sessions beside or under the open one: the group each is listed in (it needs the
//! person, it is pinned, it works, it is done or settled), and the row that shows it, with what can
//! be done to it from there.

use crate::i18n::tr_args_string;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    hash::Hash,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use icebow_proto::{Call, SessionId, SessionState, SessionSummary};
use nsh_core::prelude::*;

use super::{
    super::panels::rex,
    chrome::{any_rex_shown, effective_sidebar_tab},
};
use crate::{
    desk::{
        Desk, Listed, begun as session_begun,
        order::{
            InboxBucket, SessionKey, SidecarActivity, ended, group_session_threads, in_done, in_pinned, in_settled,
            in_working, is_team_root, pick_from_ordered, resolve_asker_parent, resting, team_inbox_summary,
            thread_begun,
        },
    },
    host::Host,
    i18n::{Tr, tr, tr_args},
    keybindings::{ActionId, Keybindings, NavHandlers, NavMode, NavPriority, NavZone},
    timeline::brief,
    ui::{
        Act, Face, Icon, Ink, NestedSessionRow, Origin, RowSwipes, STRONG, SessionFold, SessionFoldTone, SessionRow,
        Size, SwipeAct, SwipeTone, Tone, Type, Variant, button, fold, group, icon, ink, label, mono, nested_tree,
        offering,
    },
};

pub(super) use crate::desk::order::{at_work, needs_you};

const INBOX_PAGE_CAP: usize = 60;
/// Maximum number of visible sessions proactively synced per host. Kept well below `icebow-client`'s
/// `MAX_WATCHED` (96) so explicitly opened sessions, Glance tiles, and Beside sessions never cause
/// watch-eviction thrashing against the inbox set.
const VISIBLE_SYNC_CAP: usize = 48;
/// Maximum number of search matches proactively synced per host after the user pauses typing.
const SEARCH_SYNC_CAP: usize = 16;
const SEARCH_SYNC_DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Clone, PartialEq)]
struct NestedChild {
    listed: Listed,
    sidecars: SidecarActivity,
    via_parent: Option<SharedString>,
}

#[derive(Clone, PartialEq)]
struct SessionThread {
    root: Listed,
    bucket: InboxBucket,
    sidecars: SidecarActivity,
    children: Vec<NestedChild>,
}

impl SessionThread {
    fn key(&self) -> SessionKey {
        self.root.key()
    }

    fn is_team(&self) -> bool {
        is_team_root(&self.root.session)
    }

    fn fold_count(&self) -> usize {
        if let Some(team) = self.root.session.team.as_ref().filter(|t| t.is_root && t.total_members > 0) {
            return (team.total_members as usize).max(self.children.len());
        }
        self.children.len()
    }

    fn fold_tone(&self) -> SessionFoldTone {
        if let Some(team) = self.root.session.team.as_ref().filter(|t| t.is_root && t.total_members > 0) {
            if team.needs_you > 0 {
                return SessionFoldTone::Attention;
            }
            if team.working > 0 {
                return SessionFoldTone::Live;
            }
        }
        if self.children.iter().any(|c| needs_you(&c.listed.session) || c.sidecars.has_waiting()) {
            SessionFoldTone::Attention
        } else if self.children.iter().any(|c| at_work(&c.listed.session) || c.sidecars.has_working()) {
            SessionFoldTone::Live
        } else {
            SessionFoldTone::Neutral
        }
    }

    fn promoted_summary(&self) -> Option<(SharedString, SessionFoldTone)> {
        let team_summary =
            self.root.session.team.as_ref().filter(|t| t.is_root && t.total_members > 0).and_then(team_inbox_summary);
        if let Some((text, true, _)) = team_summary {
            return Some((SharedString::from(text), SessionFoldTone::Attention));
        }
        if !needs_you(&self.root.session) && self.sidecars.has_waiting() {
            return None;
        }
        if let Some((text, _, true)) = team_summary {
            return Some((SharedString::from(text), SessionFoldTone::Live));
        }
        if resting(&self.root.session) {
            let waiting =
                self.children.iter().filter(|c| needs_you(&c.listed.session) || c.sidecars.has_waiting()).count();
            if waiting > 0 {
                return Some((
                    tr_args("sessions.status.waiting_count", &[("count", &waiting)]),
                    SessionFoldTone::Attention,
                ));
            }
            if self.sidecars.has_working() {
                return None;
            }
            let working =
                self.children.iter().filter(|c| at_work(&c.listed.session) || c.sidecars.has_working()).count();
            if working > 0 {
                return Some((tr_args("sessions.status.working_count", &[("count", &working)]), SessionFoldTone::Live));
            }
        }
        if let Some((text, _, _)) = team_summary {
            return Some((SharedString::from(text), SessionFoldTone::Neutral));
        }
        None
    }

    fn has_active_or_unsettled_child(&self) -> bool {
        self.sidecars.is_active()
            || self.root.session.team.as_ref().is_some_and(|t| t.is_root && (t.working > 0 || t.needs_you > 0))
            || self.children.iter().any(|c| !in_settled(&c.listed.session) || c.sidecars.is_active())
    }

    fn default_expanded(&self, desk: Desk) -> bool {
        if self.is_team() {
            return false;
        }
        self.children.iter().any(|c| {
            needs_you(&c.listed.session)
                || at_work(&c.listed.session)
                || c.sidecars.is_active()
                || desk.is_open(&c.listed.host, &c.listed.session.id)
                || desk.stage().is_beside(&c.listed.host, &c.listed.session.id)
        })
    }

    fn contains_open(&self, desk: Desk) -> bool {
        desk.is_open(&self.root.host, &self.root.session.id)
            || self.children.iter().any(|c| desk.is_open(&c.listed.host, &c.listed.session.id))
    }

    fn begun(&self) -> u64 {
        let sidecar_begun =
            self.children.iter().map(|c| c.sidecars.working_begun).fold(self.sidecars.working_begun, u64::max);
        thread_begun(&self.root.session, self.children.iter().map(|c| &c.listed.session), sidecar_begun)
    }
}

fn is_thread_expanded(desk: Desk, thread: &SessionThread, fold_overrides: Signal<HashMap<SessionKey, bool>>) -> bool {
    if thread.is_team() || thread.children.is_empty() {
        return false;
    }
    let key = thread.key();
    fold_overrides.with(|map| map.get(&key).copied()).unwrap_or_else(|| thread.default_expanded(desk))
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
    host: Host,
    group: rex::RexServerGroup,
}

impl ListedRexServer {
    fn key(&self) -> (String, String) {
        (self.host.key().to_string(), self.group.host_id.clone())
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum NavKey {
    NewSession,
    NewInRepo,
    Session(PathBuf, SessionId),
    Rex(String, String, String, String),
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

    fn register_ref(self, key: NavKey) -> ElementRef {
        let row_ref = element_ref();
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
        row_ref
    }

    fn track(self, key: NavKey, content: impl IntoElement) -> AnyElement {
        let row_ref = self.register_ref(key);
        view().element_ref(&row_ref).child(content).into_element()
    }

    fn wrap(self, key: NavKey, content: impl IntoElement) -> AnyElement {
        let stored_key = stored(key.clone());
        let row_ref = self.register_ref(key);
        let focused = move || self.is_focused(&stored_key.get());
        view()
            .element_ref(&row_ref)
            .rounded(crate::ui::paint::CORNER_MD)
            .style_when(focused, |s| s.bg(crate::ui::paint::SELECTION).border_1().border_color(crate::ui::paint::LIVE))
            .child(content)
            .into_element()
    }

    /// Focus wrapper for rows inside an overflow-clipped `rex_pill_card`: uses an inset outline
    /// whose outer corners reactively match the card's inner corner radius so closing the first or
    /// last tab never leaves stale corner clipping.
    fn wrap_in_pill(
        self,
        key: NavKey,
        is_first: Rc<dyn Fn() -> bool>,
        is_last: Rc<dyn Fn() -> bool>,
        content: impl IntoElement,
    ) -> AnyElement {
        let stored_key = stored(key.clone());
        let row_ref = self.register_ref(key);
        let focused = move || self.is_focused(&stored_key.get());
        let inner_r = move || px(crate::ui::rex_pill_inner_radius());
        let first_tl = Rc::clone(&is_first);
        let first_tr = is_first;
        let last_bl = Rc::clone(&is_last);
        let last_br = is_last;
        view()
            .element_ref(&row_ref)
            .rounded_tl(move || if first_tl() { inner_r() } else { px(0.0) })
            .rounded_tr(move || if first_tr() { inner_r() } else { px(0.0) })
            .rounded_bl(move || if last_bl() { inner_r() } else { px(0.0) })
            .rounded_br(move || if last_br() { inner_r() } else { px(0.0) })
            .style_when(focused, |s| {
                s.bg(crate::ui::paint::SELECTION)
                    .outline(px(2.0))
                    .outline_color(|| ink(Ink::Live))
                    .outline_offset(px(-2.0))
            })
            .child(content)
            .into_element()
    }

    fn reveal(self, key: &NavKey) {
        let target = self.refs.with(|map| map.get(key).copied());
        if let Some(row_ref) = target {
            row_ref.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(false));
        }
    }

    fn reveal_animated(self, key: &NavKey) {
        let target = self.refs.with(|map| map.get(key).copied());
        if let Some(row_ref) = target {
            row_ref.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(!reduce_motion()));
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

/// Steps to the next (`dir = 1`, moving down) or previous (`dir = -1`, moving up) Rex session in
/// the exact top-to-bottom order shown on the Rex sidebar tab (respecting active search).
pub(super) fn step_rex_session(desk: Desk, rex_open: rex::Open, dir: isize) -> bool {
    let query = untracked(|| desk.searching());
    let trimmed = query.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let all: Vec<ListedRex> = untracked(|| {
        let filter = rex_open.filter();
        let hide_empty = rex_open.hide_empty();
        let mut out = Vec::new();
        for (host, group) in rex::collect_rex_servers_untracked(desk) {
            if trimmed.is_some() {
                for row in group.sessions {
                    if !row.is_empty() {
                        out.push(ListedRex { host, row });
                    }
                }
            } else {
                let filtered =
                    rex::filter_server_group(&group, filter, hide_empty, |tab| rex_open.effective_tab_state(host, tab));
                for row in filtered.sessions {
                    out.push(ListedRex { host, row });
                }
            }
        }
        out
    });
    let visible: Vec<&ListedRex> = match trimmed {
        Some(q) => all.iter().filter(|item| rex::matches_session_query(&item.row, q)).collect(),
        None => all.iter().collect(),
    };
    let current = untracked(|| {
        rex_open.picked().map(|(host, target)| (host.key().to_string(), target.host_id, target.session_id))
    });
    let Some(target) = pick_from_ordered(&visible, current.as_ref(), dir, ListedRex::key) else {
        return false;
    };
    rex_open.pick_session(desk, target.host, &target.row);
    true
}

pub(super) fn inbox(desk: Desk, rex_open: rex::Open) -> (impl IntoElement, impl IntoElement) {
    build_inbox(desk, rex_open, None)
}

pub(super) fn desktop_inbox(
    desk: Desk,
    rex_open: rex::Open,
    on_open_repos: impl Fn() + 'static,
) -> (impl IntoElement, impl IntoElement) {
    build_inbox(desk, rex_open, Some(Rc::new(on_open_repos)))
}

fn build_inbox(
    desk: Desk,
    rex_open: rex::Open,
    on_open_repos: Option<Rc<dyn Fn()>>,
) -> (impl IntoElement, impl IntoElement) {
    let kb = desk.keybindings();
    let nav = RemoteSidebarNav::new(kb);
    let open_row: Signal<Option<String>> = signal(None);
    let fold_overrides = desk.thread_folds();
    let all_threads = computed(move || {
        let sessions = desk.inbox_sessions();
        let sidecars = desk.sidecar_activity_map();
        let hosts = desk.hosts();
        let pairs: Vec<(SessionKey, &SessionSummary)> =
            sessions.iter().map(|listed| (listed.key(), &listed.session)).collect();
        let specs =
            group_session_threads(&pairs, &sidecars, |child_key, asker| resolve_asker_parent(child_key, asker, &hosts));
        let mut by_key: HashMap<SessionKey, Listed> = HashMap::with_capacity(sessions.len());
        for listed in sessions {
            by_key.entry(listed.key()).or_insert(listed);
        }
        specs
            .into_iter()
            .filter_map(|spec| {
                let root = by_key.remove(&spec.root)?;
                let root_sidecars = sidecars.get(&spec.root).cloned().unwrap_or_default();
                let children = spec
                    .children
                    .into_iter()
                    .filter_map(|(child_key, via)| {
                        let listed = by_key.remove(&child_key)?;
                        let child_sidecars = sidecars.get(&child_key).cloned().unwrap_or_default();
                        Some(NestedChild { listed, sidecars: child_sidecars, via_parent: via.map(SharedString::from) })
                    })
                    .collect();
                Some(SessionThread { root, bucket: spec.bucket, sidecars: root_sidecars, children })
            })
            .collect::<Vec<_>>()
    });
    let on_rex_tab = computed(move || effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex);
    let rex_servers = computed(move || {
        rex::collect_rex_servers(desk)
            .into_iter()
            .map(|(host, group)| ListedRexServer { host, group })
            .collect::<Vec<_>>()
    });
    let filtered_rex_servers = computed(move || {
        let filter = rex_open.filter();
        let hide_empty = rex_open.hide_empty();
        rex_servers.with(|servers| {
            servers
                .iter()
                .filter_map(|sv| {
                    let host = sv.host;
                    let filtered = rex::filter_server_group(&sv.group, filter, hide_empty, |tab| {
                        rex_open.effective_tab_state(host, tab)
                    });
                    if (filter == rex::RexFilter::Active || hide_empty) && filtered.sessions.is_empty() {
                        None
                    } else {
                        Some(ListedRexServer { host, group: filtered })
                    }
                })
                .collect::<Vec<_>>()
        })
    });
    let rex_loading = computed(move || {
        desk.hosts().into_iter().any(|host| host.rex_shown() && host.rex_cache().with(|r| r.list_loading))
    });
    let all_rex = computed(move || {
        rex_servers.with(|servers| {
            let mut out = Vec::new();
            for sv in servers {
                for row in &sv.group.sessions {
                    out.push(ListedRex { host: sv.host, row: row.clone() });
                }
            }
            out
        })
    });
    let multi_rex_servers = computed(move || rex_servers.with(|servers| servers.len() > 1));
    let rex_row = move |show_host: bool| {
        move |item: ReadSignal<ListedRex>, _: ReadSignal<usize>| {
            let known = item.get_untracked();
            let host_key = known.host.key().to_string();
            let row_memo = computed(move || item.with(|i| i.row.clone()));
            let wrap: rex::WrapTabNav = Rc::new(move |rid, sid, bid, is_first, is_last, el| {
                nav.wrap_in_pill(NavKey::Rex(host_key.clone(), rid, sid, bid), is_first, is_last, el)
            });
            rex::sidebar_search_row(desk, known.host, rex_open, row_memo, show_host, open_row, wrap)
        }
    };
    let threads_in = move |bucket: InboxBucket| {
        move || all_threads.with(|all| all.iter().filter(|t| t.bucket == bucket).cloned().collect::<Vec<_>>())
    };
    let thread_rows = move |bucket: InboxBucket, in_pinned: bool| {
        each(
            threads_in(bucket),
            SessionThread::key,
            threaded_row(desk, rex_open, open_row, fold_overrides, in_pinned, nav),
        )
    };
    let working_threads = move || {
        let mut all = threads_in(InboxBucket::Working)();
        all.sort_by_key(|thread| std::cmp::Reverse(thread.begun()));
        all
    };
    let bucket_count =
        move |bucket: InboxBucket| move || all_threads.with(|all| all.iter().filter(|t| t.bucket == bucket).count());
    let needs_total = bucket_count(InboxBucket::NeedsYou);
    let pinned_total = bucket_count(InboxBucket::Pinned);
    let working_total = bucket_count(InboxBucket::Working);
    let done_total = bucket_count(InboxBucket::Done);
    let settled_total = bucket_count(InboxBucket::Settled);
    let active_icebow_total = move || needs_total() + pinned_total() + working_total() + done_total();
    let settled_shown = move || {
        let open = desk.settled_open().get();
        all_threads.with(|all| {
            all.iter()
                .filter(|t| t.bucket == InboxBucket::Settled && (open || t.contains_open(desk)))
                .cloned()
                .collect::<Vec<_>>()
        })
    };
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
            .child(each(items, SessionThread::key, threaded_row(desk, rex_open, open_row, fold_overrides, false, nav)))
            .child(when(
                move || more_cond().is_some(),
                move || {
                    let more_label = Rc::clone(&more_label);
                    view().pt_1().items_center().child(
                        button(Variant::Default, Size::Sm, move || {
                            tr_args("app.sessions_inbox.show_n_more", &[("n", &more_label().unwrap_or(0))])
                        })
                        .on_press(move || show_all.set(true)),
                    )
                },
            ))
    };
    let open_repos_for_row = on_open_repos.clone();
    let remote_new_row = when(
        move || nav.in_sidebar_zone() && desk.current().has_host(),
        move || {
            let new_row = nsh_base::button()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2p5()
                .py_2()
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD)
                .style_when(
                    move || nav.is_focused(&NavKey::NewSession),
                    |s| s.bg(crate::ui::paint::SELECTION).border_color(crate::ui::paint::LIVE),
                )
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
                        .child(view().text_color(crate::ui::paint::LIVE).child(icon(Icon::Compose, 14.0)))
                        .child(label(Tr("app.sessions_inbox.new_session"), Type::Step).font_weight(STRONG)),
                )
                .child(
                    view()
                        .px_1p5()
                        .py_0p5()
                        .rounded_full()
                        .bg(crate::ui::paint::MUTED)
                        .child(mono("OK", Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG)),
                );
            let open_repos_btn = open_repos_for_row.clone();
            let repo_row = nsh_base::button()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2p5()
                .py_2()
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD)
                .style_when(
                    move || nav.is_focused(&NavKey::NewInRepo),
                    |s| s.bg(crate::ui::paint::SELECTION).border_color(crate::ui::paint::LIVE),
                )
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
                        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Folder, 14.0)))
                        .child(label(Tr("app.sessions_inbox.new_in_repo"), Type::Step).font_weight(STRONG)),
                )
                .child(
                    view()
                        .px_1p5()
                        .py_0p5()
                        .rounded_full()
                        .bg(crate::ui::paint::MUTED)
                        .child(mono("OK", Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG)),
                );
            view().gap_1p5().child(nav.track(NavKey::NewSession, new_row)).child(nav.track(NavKey::NewInRepo, repo_row))
        },
    );
    let session_groups = view()
        .gap_3()
        .child(remote_new_row)
        .child(when(
            move || needs_total() > 0,
            move || {
                group(
                    Tr("sessions.group.needs_you"),
                    Tone::Attention,
                    needs_total,
                    None,
                    thread_rows(InboxBucket::NeedsYou, false),
                )
            },
        ))
        .child(when(
            move || pinned_total() > 0,
            move || {
                group(
                    Tr("sessions.group.pinned"),
                    Tone::Neutral,
                    pinned_total,
                    None,
                    thread_rows(InboxBucket::Pinned, true),
                )
            },
        ))
        .child(when(
            move || working_total() > 0,
            move || {
                let body = each(
                    working_threads,
                    SessionThread::key,
                    threaded_row(desk, rex_open, open_row, fold_overrides, false, nav),
                );
                group(Tr("sessions.group.working"), Tone::Live, working_total, None, body)
            },
        ))
        .child(when(
            move || done_total() > 0,
            move || {
                let done_source: Rc<dyn Fn() -> Vec<SessionThread>> = Rc::new(threads_in(InboxBucket::Done));
                group(
                    Tr("sessions.group.done"),
                    Tone::Neutral,
                    done_total,
                    None,
                    capped_thread_rows(done_source, show_all_done),
                )
            },
        ))
        .child(when(
            move || all_threads.with(Vec::is_empty),
            move || {
                label(Tr("sessions.empty.no_sessions"), Type::Meta)
                    .px_3p5()
                    .py_2()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        ))
        .child(when(
            move || !all_threads.with(Vec::is_empty) && active_icebow_total() == 0,
            move || {
                label(Tr("sessions.empty.all_caught_up"), Type::Meta)
                    .px_3p5()
                    .py_2()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        ));
    let rex_groups = view()
        .gap_3()
        .child(each(
            move || filtered_rex_servers.get(),
            ListedRexServer::key,
            move |item: ReadSignal<ListedRexServer>, _: ReadSignal<usize>| {
                let sv0 = item.get_untracked();
                let host = sv0.host;
                let host_key = host.key().to_string();
                let group_memo = computed(move || item.with(|s| s.group.clone()));
                let wrap: rex::WrapTabNav = Rc::new(move |rid, sid, bid, is_first, is_last, el| {
                    nav.wrap_in_pill(NavKey::Rex(host_key.clone(), rid, sid, bid), is_first, is_last, el)
                });
                rex::sidebar_server_block(desk, host, rex_open, group_memo, open_row, wrap)
            },
        ))
        .child(when(
            move || !rex_servers.with(Vec::is_empty) && filtered_rex_servers.with(Vec::is_empty),
            move || {
                let active_filter = move || rex_open.filter() == rex::RexFilter::Active;
                view()
                    .w_full()
                    .py_4()
                    .px_3()
                    .items_center()
                    .gap_2()
                    .child(
                        label(
                            move || {
                                if active_filter() {
                                    tr("app.sessions_inbox.no_active_rex_tabs")
                                } else {
                                    tr("app.sessions_inbox.all_sessions_are_empty")
                                }
                            },
                            Type::Meta,
                        )
                        .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(
                        button(Variant::Default, Size::Sm, move || {
                            if active_filter() {
                                tr("app.sessions_inbox.show_all")
                            } else {
                                tr("app.sessions_inbox.show_empty")
                            }
                        })
                        .test_id("rex-filter-reset")
                        .on_press(move || {
                            if rex_open.filter() == rex::RexFilter::Active {
                                rex_open.set_filter(rex::RexFilter::All);
                            } else {
                                rex_open.toggle_hide_empty();
                            }
                        }),
                    )
            },
        ))
        .child(when(
            move || rex_servers.with(Vec::is_empty),
            move || {
                let text = move || {
                    if rex_loading.get() {
                        tr("app.sessions_inbox.connecting_to_rex")
                    } else if any_rex_shown(desk) {
                        tr("app.sessions_inbox.no_connected_rex_servers")
                    } else {
                        tr("app.sessions_inbox.no_rex_servers_configured")
                    }
                };
                label(text, Type::Meta).px_3p5().py_2().text_color(crate::ui::paint::MUTED_FG)
            },
        ));
    let folds = view().gap_3().child(when(
        move || !on_rex_tab.get() && settled_total() > 0,
        move || {
            let open = move || desk.settled_open().get();
            let settled_source: Rc<dyn Fn() -> Vec<SessionThread>> = Rc::new(settled_shown);
            let body = view().child(capped_thread_rows(settled_source, show_all_settled));
            fold(
                "sessions.group.settled",
                settled_total,
                open,
                move || desk.settled_open().update(|open| *open = !*open),
                body,
            )
        },
    ));
    desk.ask_where_it_was_said();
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
    let session_matches = move || found.with(|found| found.as_ref().map_or(0, Vec::len));
    let rex_matches = move || found_rex.with(|found| found.as_ref().map_or(0, Vec::len));
    let results = move || {
        dynamic(move || {
            if on_rex_tab.get() {
                let show_host = multi_rex_servers.get();
                untracked(|| {
                    let rex_rows =
                        each(move || found_rex.get().unwrap_or_default(), ListedRex::key, rex_row(show_host));
                    group(
                        Tr("sessions.group.found"),
                        Tone::Neutral,
                        rex_matches,
                        Some("sessions.search.no_rex"),
                        rex_rows,
                    )
                    .into_element()
                })
            } else {
                untracked(|| {
                    let session_rows = each(
                        move || found.get().unwrap_or_default(),
                        Listed::key,
                        found_row(listed_row(desk, rex_open, open_row, false, nav)),
                    );
                    group(
                        Tr("sessions.group.found"),
                        Tone::Neutral,
                        session_matches,
                        Some("sessions.search.no_session"),
                        session_rows,
                    )
                    .into_element()
                })
            }
        })
    };
    let active_groups = view()
        .child(view().style_when(move || on_rex_tab.get(), |s| s.hidden()).child(session_groups))
        .child(view().style_when(move || !on_rex_tab.get(), |s| s.hidden()).child(rex_groups));
    let groups = view()
        .child(view().gap_3().style_when(looking, |s| s.hidden()).child(active_groups))
        .child(when(looking, results));
    let folds = view().style_when(move || looking() || on_rex_tab.get(), |s| s.hidden()).child(folds);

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
        let settled_visible = desk.settled_open().get() && !looking();
        let found_keys = debounced_found.get();
        let mut open_ids: Vec<(PathBuf, SessionId)> = desk
            .hosts()
            .into_iter()
            .filter_map(|host| host.open_session().map(|s| (host.place().home().clone(), s.id)))
            .collect();
        if let Some((beside_host, beside_id)) = desk.stage().beside() {
            let entry = (beside_host.place().home().clone(), beside_id);
            if !open_ids.contains(&entry) {
                open_ids.push(entry);
            }
        }
        let pairs: Vec<(PathBuf, &SessionSummary)> =
            all.iter().map(|listed| (listed.host.place().home().clone(), &listed.session)).collect();
        let sidecars = desk.sidecar_activity_map();
        visible_sessions_to_sync(
            &pairs,
            &sidecars,
            &open_ids,
            settled_visible,
            show_all_done.get(),
            show_all_settled.get(),
            found_keys.as_deref(),
            VISIBLE_SYNC_CAP,
        )
    });
    let followed_targets: Stored<HashSet<(PathBuf, SessionId)>> = stored(HashSet::new());
    effect(move || {
        let targets = sync_targets.get();
        untracked(|| {
            let hosts = desk.hosts();
            let target_set: HashSet<(PathBuf, SessionId)> = targets.iter().cloned().collect();
            let newly_added: Vec<(PathBuf, SessionId)> = followed_targets.with(|seen| {
                seen.retain(|entry| target_set.contains(entry));
                targets.into_iter().filter(|entry| seen.insert(entry.clone())).collect()
            });
            for (home, id) in newly_added {
                if let Some(host) = hosts.iter().find(|h| *h.place().home() == home) {
                    host.follow(&id);
                }
            }
        });
    });
    effect(move || {
        if let Some((beside_host, beside_id)) = desk.stage().beside() {
            untracked(|| beside_host.follow(&beside_id));
        }
    });

    // Auto-scroll the sessions list ONLY when the user themselves creates a new Icebow session or
    // Rex session/tab (never on initial load, host reconnect, or agent-spawned sessions).
    {
        let last_started_seq: Stored<HashMap<PathBuf, u64>> = stored({
            let mut map = HashMap::new();
            for host in untracked(|| desk.hosts()) {
                if let Some((_, seq)) = untracked(|| host.started_session()) {
                    map.insert(host.place().home().clone(), seq);
                }
            }
            map
        });
        let pending_session_reveal: Stored<Option<(PathBuf, SessionId)>> = stored(None);
        effect(move || {
            let hosts = desk.hosts();
            let current_sessions = desk.sessions();
            let mut newly_started: Vec<(PathBuf, SessionId, u64)> = Vec::new();
            for host in &hosts {
                if let Some((id, seq)) = host.started_session() {
                    newly_started.push((host.place().home().clone(), id, seq));
                }
            }
            untracked(|| {
                for (home, id, seq) in newly_started {
                    let is_new = last_started_seq.with(|seen| {
                        let prev = seen.get(&home).copied();
                        if prev != Some(seq) {
                            seen.insert(home.clone(), seq);
                            true
                        } else {
                            false
                        }
                    });
                    if is_new {
                        pending_session_reveal.with(|p| *p = Some((home, id)));
                    }
                }
                let ready = pending_session_reveal.with(|p| {
                    let target = p.as_ref()?;
                    if current_sessions.iter().any(|l| l.key() == *target) { p.take() } else { None }
                });
                if let Some((home, id)) = ready {
                    let nav_key = NavKey::Session(home, id);
                    set_timeout(Duration::from_millis(60), move || {
                        nav.reveal_animated(&nav_key);
                    });
                }
            });
        });

        let last_rex_seqs: Stored<HashMap<PathBuf, (u64, u64)>> = stored({
            let mut map = HashMap::new();
            for host in untracked(|| desk.hosts()) {
                let seqs = host.rex_cache().with_untracked(|r| (r.start_seq, r.added_seq));
                map.insert(host.place().home().clone(), seqs);
            }
            map
        });
        let pending_rex_reveal: Stored<Option<(String, String, String, String)>> = stored(None);
        effect(move || {
            let hosts = desk.hosts();
            let mut created = Vec::new();
            for host in &hosts {
                let home = host.place().home().clone();
                let host_key = host.key().to_string();
                let (seqs, started_target, added_target) = host.rex_cache().with(|r| {
                    let s = r.last_started.as_ref().map(|o| {
                        let hid = if o.host_id.is_empty() { o.host.clone() } else { o.host_id.clone() };
                        (hid, o.session_id.clone(), o.block_id.clone())
                    });
                    let a = r.last_added.as_ref().map(|o| {
                        let hid = if o.host_id.is_empty() { o.host.clone() } else { o.host_id.clone() };
                        (hid, o.session_id.clone(), o.block_id.clone())
                    });
                    ((r.start_seq, r.added_seq), s, a)
                });
                let picked = match last_rex_seqs.with(|seen| seen.insert(home, seqs)) {
                    Some((start, _)) if seqs.0 > start => started_target,
                    Some((_, added)) if seqs.1 > added => added_target,
                    _ => None,
                };
                if let Some((rid, sid, bid)) = picked {
                    created.push((host_key, rid, sid, bid));
                }
            }
            let current_rex: Vec<(String, String, String, String)> = all_rex.with(|items| {
                let mut out = Vec::new();
                for item in items {
                    let host_key = item.host.key().to_string();
                    for tab in &item.row.tabs {
                        if let Some(primary) = tab.primary_pane() {
                            out.push((
                                host_key.clone(),
                                primary.target.host_id.clone(),
                                primary.target.session_id.clone(),
                                primary.target.block_id.clone(),
                            ));
                        }
                    }
                }
                out
            });
            untracked(|| {
                if let Some(latest) = created.pop() {
                    pending_rex_reveal.with(|p| *p = Some(latest));
                }
                let ready = pending_rex_reveal.with(|p| {
                    let target = p.as_ref()?;
                    let found = current_rex
                        .iter()
                        .find(|(hk, rid, sid, bid)| {
                            hk == &target.0
                                && rid.eq_ignore_ascii_case(&target.1)
                                && sid == &target.2
                                && (bid == &target.3 || target.3.is_empty())
                        })
                        .cloned();
                    if found.is_some() {
                        *p = None;
                    }
                    found
                });
                if let Some((hk, rid, sid, bid)) = ready {
                    let nav_key = NavKey::Rex(hk, rid, sid, bid);
                    set_timeout(Duration::from_millis(60), move || {
                        nav.reveal_animated(&nav_key);
                    });
                }
            });
        });
    }

    if is_desktop()
        && let Some(open_repos) = on_open_repos
    {
        let nav_items = computed(move || {
            let mut out: Vec<NavKey> = Vec::new();
            let push_rex_sessions = |list: Vec<ListedRex>, dst: &mut Vec<NavKey>, respect_collapse: bool| {
                for item in list {
                    if respect_collapse
                        && rex_open.is_session_collapsed(item.host, &item.row.host_id, &item.row.session_id)
                    {
                        continue;
                    }
                    let host_key = item.host.key().to_string();
                    for tab in &item.row.tabs {
                        if let Some(primary) = tab.primary_pane() {
                            dst.push(NavKey::Rex(
                                host_key.clone(),
                                primary.target.host_id.clone(),
                                primary.target.session_id.clone(),
                                primary.target.block_id.clone(),
                            ));
                        }
                    }
                }
            };
            if on_rex_tab.get() {
                if looking() {
                    push_rex_sessions(found_rex.get().unwrap_or_default(), &mut out, false);
                } else {
                    let visible: Vec<ListedRex> = filtered_rex_servers.with(|servers| {
                        servers
                            .iter()
                            .flat_map(|sv| {
                                sv.group.sessions.iter().map(|row| ListedRex { host: sv.host, row: row.clone() })
                            })
                            .collect()
                    });
                    push_rex_sessions(visible, &mut out, true);
                }
                return out;
            }
            if desk.current().has_host() {
                out.push(NavKey::NewSession);
                out.push(NavKey::NewInRepo);
            }
            if looking() {
                for item in found.get().unwrap_or_default() {
                    let (home, id) = item.key();
                    out.push(NavKey::Session(home, id));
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
            push_threads(threads_in(InboxBucket::NeedsYou)(), &mut out);
            push_threads(threads_in(InboxBucket::Pinned)(), &mut out);
            push_threads(working_threads(), &mut out);
            let done_items = threads_in(InboxBucket::Done)();
            let done_cap = if show_all_done.get() { done_items.len() } else { INBOX_PAGE_CAP };
            push_threads(done_items.into_iter().take(done_cap).collect(), &mut out);
            if desk.settled_open().get() {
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
                        Some(NavKey::Rex(host.key().to_string(), target.host_id, target.session_id, target.block_id))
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
                        rex_open.close();
                        desk.open_on(&host, &id);
                        kb.nav().set_mode(NavMode::Session);
                        true
                    } else {
                        false
                    }
                }
                NavKey::Rex(host_key, rex_host_id, rex_session_id, block_id) => {
                    let found_item = all_rex
                        .get_untracked()
                        .into_iter()
                        .find(|item| item.key() == (host_key.clone(), rex_host_id.clone(), rex_session_id.clone()));
                    if let Some(item) = found_item {
                        if let Some(tab) = item.row.tabs.iter().find(|t| t.contains_block(&block_id)) {
                            rex_open.pick_tab(desk, item.host, tab);
                        } else {
                            rex_open.pick_session(desk, item.host, &item.row);
                        }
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
                    if ended(&session)
                        && !untracked(|| desk.has_active_sidecars(host, &id))
                        && !session.settled
                        && !session.archived
                    {
                        host.command(Call::Settle { session: id });
                    } else if !session.archived {
                        host.command(Call::Pin { session: id, pinned: !session.pinned });
                    }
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
#[allow(clippy::too_many_arguments)]
fn visible_sessions_to_sync<K: Clone + Eq + Hash>(
    sessions: &[(K, &SessionSummary)],
    sidecars: &HashMap<(K, SessionId), SidecarActivity>,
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

    // 2. Needs you (including parents promoted by waiting sidecars, plus those waiting sidecars).
    for (host, session) in sessions {
        if session.role.is_none()
            && !session.archived
            && (needs_you(session)
                || sidecars.get(&(host.clone(), session.id.clone())).is_some_and(SidecarActivity::has_waiting))
        {
            push(host, &session.id);
        }
    }
    for (host, session) in sessions {
        if session.role.is_some() && !session.archived && needs_you(session) {
            push(host, &session.id);
        }
    }

    // 3. Working (newest begun first, including parents promoted by working sidecars, plus active sidecars).
    let mut working: Vec<(&(K, &SessionSummary), u64)> = sessions
        .iter()
        .filter_map(|entry @ (host, session)| {
            if session.role.is_some() || session.archived || session.pinned {
                return None;
            }
            let sc = sidecars.get(&(host.clone(), session.id.clone()));
            let promoted_working = sc.is_some_and(SidecarActivity::has_working);
            if in_working(session) || promoted_working {
                let begun_ms = if in_working(session) {
                    session_begun(session).max(sc.map_or(0, |s| s.working_begun))
                } else {
                    sc.map_or(0, |s| s.working_begun).max(session_begun(session))
                };
                Some((entry, begun_ms))
            } else {
                None
            }
        })
        .collect();
    working.sort_by_key(|(_, begun_ms)| std::cmp::Reverse(*begun_ms));
    for ((host, session), _) in working {
        push(host, &session.id);
    }
    for (host, session) in sessions {
        if session.role.is_some() && !session.archived && at_work(session) {
            push(host, &session.id);
        }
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

fn is_row_selected(desk: Desk, rex_open: rex::Open, host: Host, id: &SessionId) -> bool {
    !rex_open.is_active() && desk.is_open(&host, id)
}

fn listed(
    desk: Desk,
    rex_open: rex::Open,
    host: Host,
    id: SessionId,
    open_row: Signal<Option<String>>,
    in_pinned: bool,
) -> impl IntoElement {
    listed_with_fold(desk, rex_open, host, id, open_row, in_pinned, None, Rc::new(|| false))
}

#[allow(clippy::too_many_arguments)]
fn listed_with_fold(
    desk: Desk,
    rex_open: rex::Open,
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
            rex_open.close();
            desk.open_listed(&host, &id());
        });
    };
    let swipes = RowSwipes {
        open_row,
        leading: Rc::new(move || {
            let session = of();
            if session.archived {
                Some(SwipeAct {
                    key: RESTORE,
                    label: "settings.sessions.bring_back",
                    glyph: Icon::Rewind,
                    tone: SwipeTone::Success,
                    on_press: Rc::new(move || host.command(Call::Archive { session: id(), archived: false })),
                })
            } else if ended(&session) && !desk.has_active_sidecars(host, &session.id) && !session.settled {
                Some(SwipeAct {
                    key: SETTLE,
                    label: "sessions.act.settle",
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
                    label: "sessions.act.beside_short",
                    glyph: Icon::SideBySide,
                    tone: SwipeTone::Neutral,
                    on_press: Rc::new(move || desk.stage().open_beside(untracked(|| desk.current()), &host, &id())),
                });
            }
            items.push(SwipeAct {
                key: if muted { UNMUTE } else { MUTE },
                label: if muted { "sessions.act.unmute" } else { "sessions.act.mute" },
                glyph: Icon::BellOff,
                tone: SwipeTone::Attention,
                on_press: Rc::new(move || desk.toggle_mute(&host, &id())),
            });
            if ended(&session) && !desk.has_active_sidecars(host, &session.id) {
                items.push(SwipeAct {
                    key: ARCHIVE,
                    label: "sessions.act.archive",
                    glyph: Icon::Archive,
                    tone: SwipeTone::Danger,
                    on_press: Rc::new(move || host.command(Call::Archive { session: id(), archived: true })),
                });
            }
            items
        }),
    };
    let selected = computed(move || is_row_selected(desk, rex_open, host, &id()));
    let row = SessionRow(move || {
        let mut f = face(desk, host, of)();
        if keep_prominent.with(|k| k()) {
            f.recedes = false;
        }
        f
    })
    .listed_with_swipes_and_fold(
        &key,
        move || selected.get(),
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
            rex_open.close();
            desk.open_on(&host, &id());
        });
    };
    let selected = computed(move || is_row_selected(desk, rex_open, host, &id()));
    let row = NestedSessionRow(face(desk, host, of)).listed(&key, via_parent, move || selected.get(), open);
    acted_on(desk, host, id, row)
}

fn threaded_row(
    desk: Desk,
    rex_open: rex::Open,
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
            if thread_sig.with(SessionThread::is_team) {
                return false;
            }
            let key = thread_key.get();
            fold_overrides
                .with(|map| map.get(&key).copied())
                .unwrap_or_else(|| thread_sig.with(|t| t.default_expanded(desk)))
        };
        let open_team_id = stored(id.clone());
        let fold = SessionFold {
            count: Rc::new(move || thread_sig.with(SessionThread::fold_count)),
            expanded: Rc::new(is_expanded),
            tone: Rc::new(move || thread_sig.with(SessionThread::fold_tone)),
            summary: Rc::new(move || thread_sig.with(SessionThread::promoted_summary)),
            on_toggle: Rc::new(move || {
                if thread_sig.with_untracked(SessionThread::is_team) {
                    let root_id = open_team_id.get();
                    batch(|| {
                        rex_open.close();
                        desk.open_on(&host, &root_id);
                    });
                    host.team_read(&root_id);
                    desk.stage().open(crate::stage::SurfaceId::team());
                    return;
                }
                let next = !untracked(is_expanded);
                let key = thread_key.get();
                fold_overrides.update(|map| {
                    map.insert(key, next);
                });
            }),
        };
        let keep_prominent: Rc<dyn Fn() -> bool> =
            Rc::new(move || thread_sig.with(SessionThread::has_active_or_unsettled_child));
        let parent_el =
            listed_with_fold(desk, rex_open, host, id.clone(), open_row, in_pinned, Some(fold), keep_prominent);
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
                    let el = nested_child_row(desk, rex_open, chost, cid.clone(), via);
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
            COPY_ID if !session.0.is_empty() => {
                drop(set_clipboard_text(session.0.clone()));
                host.say(tr_args_string("app.sessions_inbox.copied_what", &[("what", &session.0)]));
            }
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
            let has_active_sidecars = session.role.is_none() && desk.has_active_sidecars(host, &session.id);
            acts(&session, muted, can_beside, has_active_sidecars)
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
const COPY_ID: &str = "copy-id";

fn acts(session: &SessionSummary, muted: bool, can_beside: bool, has_active_sidecars: bool) -> Vec<Act> {
    let act = |key, name, symbol, glyph| Act::new(key, name, symbol).with_icon(glyph);
    let archive = act(ARCHIVE, "sessions.act.archive", "archivebox", Icon::Archive);
    let mut items = Vec::new();
    if can_beside && !session.archived {
        items.push(act(BESIDE, "sessions.act.open_beside", "rectangle.split.2x1", Icon::SideBySide));
    }
    if !session.archived && session.role.is_none() {
        items.push(if session.pinned {
            act(UNPIN, "sessions.act.unpin", "pin.slash", Icon::Pin)
        } else {
            act(PIN, "sessions.act.pin", "pin", Icon::Pin)
        });
    }
    match (session.archived, ended(session) && !has_active_sidecars, session.settled) {
        (true, ..) => items.push(act(RESTORE, "settings.sessions.bring_back", "arrow.uturn.backward", Icon::Rewind)),
        (false, true, false) => {
            items.extend([act(SETTLE, "sessions.act.settle", "checkmark.circle", Icon::Settle), archive])
        }
        (false, true, true) => items.push(archive),
        (false, false, _) => {}
    }
    if !session.archived {
        items.push(if muted {
            act(UNMUTE, "sessions.act.unmute", "bell", Icon::Bell)
        } else {
            act(MUTE, "sessions.act.mute", "bell.slash", Icon::BellOff)
        });
    }
    if !session.id.0.is_empty() {
        items.push(act(COPY_ID, "sessions.act.copy_id", "doc.on.doc", Icon::Copy));
    }
    items
}

fn listed_row(
    desk: Desk,
    rex_open: rex::Open,
    open_row: Signal<Option<String>>,
    in_pinned: bool,
    nav: RemoteSidebarNav,
) -> impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy {
    move |row, _| {
        row.with_untracked(|known| {
            let (home, id) = known.key();
            let el = listed(desk, rex_open, known.host, id.clone(), open_row, in_pinned);
            nav.wrap(NavKey::Session(home, id), el)
        })
    }
}

/// A session the search found, over the message in it that has the words.
fn found_row(
    listed: impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy,
) -> impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy {
    move |row, index| {
        let (host, id) = row.with_untracked(|known| (known.host, known.session.id.clone()));
        let said = computed(move || host.said_in(&id).map(|one| SharedString::from(one.excerpt)));
        let message = move || {
            label(move || said.get().unwrap_or_default(), Type::Meta)
                .number_of_lines(2)
                .text_color(crate::ui::paint::MUTED_FG)
                .px_3()
                .pb_2()
        };
        view().child(listed(row, index)).child(when(move || said.with(Option::is_some), message)).into_element()
    }
}

fn session_agents(session: &SessionSummary) -> Vec<SharedString> {
    if !session.agents.is_empty() {
        return session.agents.iter().cloned().map(SharedString::from).collect();
    }
    if session.agent.is_empty() { Vec::new() } else { vec![SharedString::from(session.agent.clone())] }
}

fn session_origin(asker: &icebow_proto::Asker, host_name: &str) -> Origin {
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
        let sidecars = if session.role.is_none() {
            desk.sidecar_activity_for(host, &session.id)
        } else {
            SidecarActivity::default()
        };
        let own_state = shown_state(&session);
        let state = sidecars.effective_state(own_state);
        let sidecar_summary = sidecars.summary(own_state);
        let when = sidecar_summary
            .as_deref()
            .map(|text| SharedString::from(text.to_owned()))
            .unwrap_or_else(|| when_line(&session, host.now_ms()));
        let active_sidecars = sidecars.is_active();
        let sidecar = (session.role.is_none() && sidecar_summary.is_none())
            .then(|| {
                desk.sidecar_row_activity(host, &session.id).map(|(handle, kind, count)| {
                    let badge_state = match kind {
                        crate::desk::sidecars::SidecarActivityKind::Attention => crate::ui::SidecarRowState::Attention,
                        crate::desk::sidecars::SidecarActivityKind::Working => crate::ui::SidecarRowState::Working,
                        crate::desk::sidecars::SidecarActivityKind::Unread => crate::ui::SidecarRowState::Unread,
                    };
                    crate::ui::SidecarRowBadge { handle: handle.into(), state: badge_state, count }
                })
            })
            .flatten();
        Face {
            state,
            folders: session.projects.iter().cloned().map(SharedString::from).collect(),
            id: session.id.0.clone().into(),
            worktree_branch: session.worktree_branch.clone().filter(|b| !b.is_empty()).map(SharedString::from),
            from,
            title: session.title.clone().into(),
            computer,
            remote: desk.several() && host.elsewhere(),
            agents: session_agents(&session),
            when,
            settles: acts(&session, muted, false, active_sidecars).iter().any(|act| act.key == SETTLE),
            recedes: !session.pinned && !active_sidecars && resting(&session) && (session.settled || session.archived),
            holds: session.claims.iter().map(|claim| claim.what.as_str()).collect::<Vec<_>>().join(", ").into(),
            muted,
            pinned: session.pinned,
            beside: desk.stage().is_beside(&host, &session.id),
            quiet: session.active_stall_warning().is_some(),
            sidecar,
        }
    }
}

/// What a row says of a session's time: how long its turn has run, that it needs the person, or
/// how long ago it finished.
pub(super) fn when_line(session: &SessionSummary, now_ms: f64) -> SharedString {
    match shown_state(session) {
        SessionState::Waiting => tr("sessions.group.needs_you"),
        SessionState::Running if session.retrying() => tr("sessions.status.retrying"),
        SessionState::Running if ended(session) => tr("sessions.status.in_background"),
        SessionState::Running if session.active_stall_warning().is_some() => {
            let warn = session.active_stall_warning().unwrap();
            let elapsed = brief(now_ms, warn.since_ms);
            if elapsed.is_empty() || elapsed == crate::i18n::tr_string("app.time.now") {
                tr("sessions.status.quiet")
            } else {
                tr_args("sessions.status.quiet_elapsed", &[("elapsed", &elapsed)])
            }
        }
        SessionState::Running if session.since_ms == 0 => SharedString::default(),
        SessionState::Running => brief(now_ms, session.since_ms).into(),
        SessionState::Stopped if session.paused.is_some() => {
            let name = session.paused.as_ref().map_or("", |paused| paused.name.as_str());
            tr_args("sessions.status.waits_for", &[("name", &name)])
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
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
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
        team: None,
    }
}

#[cfg(test)]
mod tests;
