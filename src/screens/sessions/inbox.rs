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

use icebow_proto::{Call, SessionId, SessionState, SessionSummary};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    super::panels::rex,
    chrome::{any_rex_shown, effective_sidebar_tab},
};
use crate::{
    desk::{
        Desk, Listed, begun as session_begun,
        order::{
            InboxBucket, SessionKey, ended, group_session_threads, in_done, in_pinned, in_settled, in_working,
            pick_from_ordered, resolve_asker_parent, resting, thread_begun,
        },
    },
    host::Host,
    keybindings::{ActionId, Keybindings, NavHandlers, NavMode, NavPriority, NavZone},
    timeline::brief,
    ui::{
        Act, Corner, Face, Icon, Ink, NestedSessionRow, Origin, RowSwipes, STRONG, SessionFold, SessionFoldTone,
        SessionRow, Size, SwipeAct, SwipeTone, Tone, Type, Variant, button, corner, fold, group, icon, ink, label,
        mono, nested_tree, offering,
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
        thread_begun(&self.root.session, self.children.iter().map(|c| &c.listed.session))
    }
}

fn is_thread_expanded(desk: Desk, thread: &SessionThread, fold_overrides: Signal<HashMap<SessionKey, bool>>) -> bool {
    if thread.children.is_empty() {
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
            .rounded(|| corner(Corner::Medium))
            .style_when(focused, |s| s.bg(|| ink(Ink::Selection)).border_1().border_color(|| ink(Ink::Live)))
            .child(content)
            .into_element()
    }

    /// Focus wrapper for rows inside an overflow-clipped `rex_pill_card`: uses an inset outline
    /// whose outer corners match the card's inner corner radius so focus rings are never clipped.
    fn wrap_in_pill(self, key: NavKey, is_first: bool, is_last: bool, content: impl IntoElement) -> AnyElement {
        let stored_key = stored(key.clone());
        let row_ref = self.register_ref(key);
        let focused = move || self.is_focused(&stored_key.get());
        let inner_r = move || px(crate::ui::rex_pill_inner_radius());
        view()
            .element_ref(&row_ref)
            .when(is_first, |v| v.rounded_tl(inner_r).rounded_tr(inner_r))
            .when(is_last, |v| v.rounded_bl(inner_r).rounded_br(inner_r))
            .style_when(focused, |s| {
                s.bg(|| ink(Ink::Selection)).outline(px(2.0)).outline_color(|| ink(Ink::Live)).outline_offset(px(-2.0))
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
    let all: Vec<ListedRex> = untracked(|| {
        let mut out = Vec::new();
        for (host, group) in rex::collect_rex_servers_untracked(desk) {
            for row in group.sessions {
                if !row.is_empty() {
                    out.push(ListedRex { host, row });
                }
            }
        }
        out
    });
    let query = untracked(|| desk.searching());
    let trimmed = query.as_deref().map(str::trim).filter(|q| !q.is_empty());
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
    let all_sessions = computed(move || {
        desk.sessions().into_iter().filter(|listed| listed.session.role.is_none()).collect::<Vec<_>>()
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
                        .style_when(
                            move || nav.is_focused(&NavKey::NewSession),
                            |s| s.bg(|| ink(Ink::Selection)).border_color(|| ink(Ink::Live)),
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
                        .style_when(
                            move || nav.is_focused(&NavKey::NewInRepo),
                            |s| s.bg(|| ink(Ink::Selection)).border_color(|| ink(Ink::Live)),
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
                                .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Folder, 14.0)))
                                .child(label("New in repo\u{2026}", Type::Step).font_weight(STRONG)),
                        )
                        .child(view().px_1p5().py_0p5().rounded_full().bg(|| theme().muted).child(
                            mono("OK", Type::Micro).font_weight(STRONG).text_color(|| theme().muted_foreground),
                        ));
                view()
                    .gap_1p5()
                    .child(nav.track(NavKey::NewSession, new_row))
                    .child(nav.track(NavKey::NewInRepo, repo_row))
            },
        );
    let session_groups = view()
        .gap_3()
        .child(remote_new_row)
        .child(when(
            move || needs_total() > 0,
            move || group("Needs you", Tone::Attention, needs_total, None, thread_rows(InboxBucket::NeedsYou, false)),
        ))
        .child(when(
            move || pinned_total() > 0,
            move || group("Pinned", Tone::Neutral, pinned_total, None, thread_rows(InboxBucket::Pinned, true)),
        ))
        .child(when(
            move || working_total() > 0,
            move || {
                let body = each(
                    working_threads,
                    SessionThread::key,
                    threaded_row(desk, rex_open, open_row, fold_overrides, false, nav),
                );
                group("Working", Tone::Live, working_total, None, body)
            },
        ))
        .child(when(
            move || done_total() > 0,
            move || {
                let done_source: Rc<dyn Fn() -> Vec<SessionThread>> = Rc::new(threads_in(InboxBucket::Done));
                group("Done", Tone::Neutral, done_total, None, capped_thread_rows(done_source, show_all_done))
            },
        ))
        .child(when(
            move || all_sessions.with(Vec::is_empty),
            move || label("No sessions yet", Type::Meta).px_3p5().py_2().text_color(|| theme().muted_foreground),
        ))
        .child(when(
            move || !all_sessions.with(Vec::is_empty) && active_icebow_total() == 0,
            move || label("All caught up", Type::Meta).px_3p5().py_2().text_color(|| theme().muted_foreground),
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
                                    SharedString::from("No active Rex tabs")
                                } else {
                                    SharedString::from("All sessions are empty")
                                }
                            },
                            Type::Meta,
                        )
                        .text_color(|| theme().muted_foreground),
                    )
                    .child(
                        button(Variant::Default, Size::Sm, move || {
                            if active_filter() {
                                SharedString::from("Show all")
                            } else {
                                SharedString::from("Show empty")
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
                        SharedString::from("Connecting to Rex\u{2026}")
                    } else if any_rex_shown(desk) {
                        SharedString::from("No connected Rex servers")
                    } else {
                        SharedString::from("No Rex servers configured")
                    }
                };
                label(text, Type::Meta).px_3p5().py_2().text_color(|| theme().muted_foreground)
            },
        ));
    let folds = view().gap_3().child(when(
        move || !on_rex_tab.get() && settled_total() > 0,
        move || {
            let open = move || desk.settled_open().get();
            let settled_source: Rc<dyn Fn() -> Vec<SessionThread>> = Rc::new(settled_shown);
            let body = view().child(capped_thread_rows(settled_source, show_all_settled));
            fold("Settled", settled_total, open, move || desk.settled_open().update(|open| *open = !*open), body)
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
    let session_matches = move || found.with(|found| found.as_ref().map_or(0, Vec::len));
    let rex_matches = move || found_rex.with(|found| found.as_ref().map_or(0, Vec::len));
    let results = move || {
        dynamic(move || {
            if on_rex_tab.get() {
                let show_host = multi_rex_servers.get();
                untracked(|| {
                    let rex_rows =
                        each(move || found_rex.get().unwrap_or_default(), ListedRex::key, rex_row(show_host));
                    group("Found", Tone::Neutral, rex_matches, Some("No Rex session matches"), rex_rows).into_element()
                })
            } else {
                untracked(|| {
                    let session_rows = each(
                        move || found.get().unwrap_or_default(),
                        Listed::key,
                        listed_row(desk, rex_open, open_row, false, nav),
                    );
                    group("Found", Tone::Neutral, session_matches, Some("No session matches"), session_rows)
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
        let pairs: Vec<(PathBuf, &SessionSummary)> =
            all.iter().map(|listed| (listed.host.place().home().clone(), &listed.session)).collect();
        visible_sessions_to_sync(
            &pairs,
            &[],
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
                    if ended(&session) && !session.settled && !session.archived {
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
                host.say(format!("Copied {}.", session.0));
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
const COPY_ID: &str = "copy-id";

fn acts(session: &SessionSummary, muted: bool, can_beside: bool) -> Vec<Act> {
    let act = Act::new;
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
    if !session.id.0.is_empty() {
        items.push(act(COPY_ID, "Copy ID", "doc.on.doc"));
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
        Face {
            state: shown_state(&session),
            folders: session.projects.iter().cloned().map(SharedString::from).collect(),
            id: session.id.0.clone().into(),
            worktree_branch: session.worktree_branch.clone().filter(|b| !b.is_empty()).map(SharedString::from),
            from,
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
            quiet: session.active_stall_warning().is_some(),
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
        SessionState::Running if session.active_stall_warning().is_some() => {
            let warn = session.active_stall_warning().unwrap();
            let elapsed = brief(now_ms, warn.since_ms);
            if elapsed.is_empty() || elapsed == "now" { "Quiet".into() } else { format!("Quiet {elapsed}").into() }
        }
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
        stall_warning: None,
        project_paths: Vec::new(),
        locked_project_paths: Vec::new(),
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
    use icebow_proto::{CiState, PrOffer};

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
        let task = icebow_proto::Task {
            id: "t1".into(),
            name: "dev server".into(),
            kind: String::new(),
            state: icebow_proto::TaskState::Running,
            says: String::new(),
            since_ms: 0,
            ended_ms: 0,
            can_stop: true,
        };
        let serving = SessionSummary { tasks: vec![task], ..of(SessionState::Done, 0, since(3.0)) };
        assert_eq!(when_line(&serving, now), "In the background");

        let retrying = SessionSummary {
            settled: false,
            recovery: Some(icebow_proto::Recovery {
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

        let quiet = SessionSummary {
            settled: false,
            stall_warning: Some(icebow_proto::StallWarning {
                since_ms: since(5.0),
                retry_at_ms: 0,
                step: "Run single hung CI test".into(),
                steered: false,
                checked_in: false,
                can_nudge: true,
            }),
            ..of(SessionState::Running, since(8.0), since(5.0))
        };
        assert_eq!(when_line(&quiet, now), "Quiet 5m");
    }

    #[test]
    fn a_session_that_offers_what_follows_its_push_needs_you_until_it_is_put_away() {
        let pushed = |state| icebow_proto::Ci {
            state,
            branch: "main".into(),
            commit: "abc1234".into(),
            failed: Vec::new(),
            url: String::new(),
            since_ms: 0,
            pr: None,
        };
        let watched =
            |offer| icebow_proto::PrWatchState { number: 7, pending_offer: Some(offer), ..Default::default() };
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
            icebow_proto::Paused { agent: "claude-agent-acp".into(), name: "Claude Code".into(), ..Default::default() };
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
        assert_eq!(keys(false, false), vec![PIN, SETTLE, ARCHIVE, MUTE, COPY_ID]);
        assert_eq!(keys(true, false), vec![PIN, SETTLE, ARCHIVE, UNMUTE, COPY_ID]);
        assert_eq!(keys(false, true), vec![BESIDE, PIN, SETTLE, ARCHIVE, MUTE, COPY_ID]);
        let pinned = SessionSummary { pinned: true, ..done.clone() };
        assert_eq!(
            acts(&pinned, false, false).into_iter().map(|act| act.key).collect::<Vec<_>>(),
            vec![UNPIN, SETTLE, ARCHIVE, MUTE, COPY_ID]
        );
        let sidecar = SessionSummary {
            role: Some(icebow_proto::SessionSidecar {
                agent_id: "codex-acp".into(),
                handle: "codex".into(),
                label: "Codex".into(),
                parent: SessionId("w0".into()),
                parent_host: None,
                access: icebow_proto::SidecarAccess::ReadOnly,
                model: None,
                effort: None,
            }),
            ..done.clone()
        };
        assert!(!acts(&sidecar, false, false).iter().any(|act| act.key == PIN), "a sidecar cannot be pinned");
        assert!(acts(&sidecar, false, false).iter().any(|act| act.key == COPY_ID), "a sidecar can still copy its ID");
        let archived = SessionSummary { archived: true, ..done.clone() };
        let archived_keys: Vec<_> = acts(&archived, false, true).into_iter().map(|act| act.key).collect();
        assert_eq!(archived_keys, vec![RESTORE, COPY_ID]);
        let nameless = SessionSummary { id: SessionId(String::new()), ..done };
        assert!(!acts(&nameless, false, false).iter().any(|act| act.key == COPY_ID), "empty id omits Copy ID");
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
            role: Some(icebow_proto::SessionSidecar {
                agent_id: "codex-acp".into(),
                handle: "codex".into(),
                label: "Codex".into(),
                parent: SessionId("w-work-new".into()),
                parent_host: None,
                access: icebow_proto::SidecarAccess::ReadOnly,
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
                let root = std::env::temp_dir().join(format!("icebow-inbox-sel-{}", std::process::id()));
                let mac_home = root.join("mac");
                let pc_home = root.join("pc");
                let _ = std::fs::create_dir_all(&mac_home);
                let _ = std::fs::create_dir_all(&pc_home);

                let outcome = (|| -> Result<(), String> {
                    let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
                    let rex_open = rex::Open::new();
                    let hosts = untracked(|| desk.hosts());
                    let (mac, pc) = (hosts[0], hosts[1]);
                    let w1365 = SessionId("w1365".into());
                    let w213 = SessionId("w213".into());

                    // Even if both hosts somehow had an open session id, only the current host's
                    // row is selected in the sidebar.
                    desk.open_on(&mac, &w1365);
                    pc.open(&w213);
                    let mac_sel = untracked(|| is_row_selected(desk, rex_open, mac, &w1365));
                    let pc_sel = untracked(|| is_row_selected(desk, rex_open, pc, &w213));
                    if !mac_sel || pc_sel {
                        return Err(format!("expected only mac selected (mac={mac_sel}, pc={pc_sel})"));
                    }

                    // While Rex is active, no Icebow session row is selected.
                    rex_open.start_creating(desk, mac);
                    let mac_sel_rex = untracked(|| is_row_selected(desk, rex_open, mac, &w1365));
                    let pc_sel_rex = untracked(|| is_row_selected(desk, rex_open, pc, &w213));
                    if mac_sel_rex || pc_sel_rex {
                        return Err(format!(
                            "expected no Icebow row selected while Rex is active (mac={mac_sel_rex}, pc={pc_sel_rex})"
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
                from: from.map(|(sid, on)| icebow_proto::Asker {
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
