//! The list of sessions beside or under the open one: the group each is listed in (it needs the
//! person, it is pinned, it works, it is done or settled), and the row that shows it, with what can
//! be done to it from there.

mod sync;
mod threads;

use crate::i18n::tr_args_string;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    hash::Hash,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use icebow_proto::{Call, Claim, SessionId, SessionState, SessionSummary, Simulator, claimed_devices};
use nsh_core::prelude::*;

#[cfg(test)]
use self::sync::visible_sessions_to_sync;
use self::{
    sync::{INBOX_PAGE_CAP, visible_sessions_to_sync_with},
    threads::{NestedChild, RowThread, SessionThread, build_inbox_threads},
};
use super::{
    super::panels::rex,
    chrome::{any_rex_shown, effective_sidebar_tab, plugin_origin},
};
#[cfg(test)]
use crate::desk::{
    order::group_session_threads,
    settling::{SettlePlan, settle_plan},
};
use crate::{
    desk::{
        Desk, Listed,
        order::{InboxBucket, SidecarActivity, ended, pick_from_ordered, resting},
        settling::{archive_session, session_can_archive, settle_session, single_row_standing, thread_standing},
    },
    host::Host,
    i18n::{Tr, tr, tr_args},
    keybindings::{ActionId, Keybindings, NavHandlers, NavMode, NavPriority, NavZone},
    timeline::{brief, on_its_way},
    ui::{
        Act, Face, Icon, NestedSessionRow, Origin, RowExtras, RowSwipes, STRONG, SessionFold, SessionRow, SettlesWith,
        Size, SwipeAct, SwipeTone, Tone, Type, Variant, button, fold, group, grouped_rows, icon, label, mono,
        nested_tree, offering,
    },
};

pub(super) use crate::desk::order::{at_work, needs_you};

/// Maximum number of visible sessions proactively synced per host. Kept well below `icebow-client`'s
/// `MAX_WATCHED` (96) so explicitly opened sessions, Glance tiles, and Beside sessions never cause
/// watch-eviction thrashing against the inbox set.
const VISIBLE_SYNC_CAP: usize = 48;
const SEARCH_SYNC_DEBOUNCE: Duration = Duration::from_millis(200);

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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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
        self.kb.nav().on_list()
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
    let all_threads = computed(move || build_inbox_threads(desk));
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
            let wrap: rex::WrapTabNav =
                Rc::new(move |rid, sid, bid, el| nav.wrap(NavKey::Rex(host_key.clone(), rid, sid, bid), el));
            rex::sidebar_search_row(desk, known.host, rex_open, row_memo, show_host, open_row, wrap)
        }
    };
    let threads_in = move |bucket: InboxBucket| {
        move || all_threads.with(|all| all.iter().filter(|t| t.bucket == bucket).cloned().collect::<Vec<_>>())
    };
    let thread_rows = move |bucket: InboxBucket, in_pinned: bool| {
        grouped_rows(each(
            threads_in(bucket),
            SessionThread::key,
            threaded_row(desk, rex_open, open_row, in_pinned, nav),
        ))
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
        let rows = grouped_rows(each(items, SessionThread::key, threaded_row(desk, rex_open, open_row, false, nav)));
        view().child(rows).child(when(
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
                group(
                    Tr("sessions.group.working"),
                    Tone::Live,
                    working_total,
                    None,
                    thread_rows(InboxBucket::Working, false),
                )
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
                let wrap: rex::WrapTabNav =
                    Rc::new(move |rid, sid, bid, el| nav.wrap(NavKey::Rex(host_key.clone(), rid, sid, bid), el));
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
    desk.ask_where_it_was_said(move || !on_rex_tab.get());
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
                    let rex_rows = grouped_rows(each(
                        move || found_rex.get().unwrap_or_default(),
                        ListedRex::key,
                        rex_row(show_host),
                    ));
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
                    let session_rows = grouped_rows(each(
                        move || found.get().unwrap_or_default(),
                        Listed::key,
                        found_row(listed_row(desk, rex_open, open_row, false, nav, all_threads)),
                    ));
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
        let hosts = desk.hosts();
        let settled_visible = desk.settled_open().get() && !looking();
        let found_keys = debounced_found.get();
        let show_done = show_all_done.get();
        let show_settled = show_all_settled.get();
        let beside = desk.stage().beside();
        desk.with_sidecar_activity(|sidecars| {
            crate::host::with_all_sessions_structural(&hosts, |slices| {
                let homes: Vec<PathBuf> =
                    slices.iter().map(|(h, _)| h.with_home(std::path::Path::to_path_buf)).collect();
                let host_idx_of = |home: &std::path::Path| homes.iter().position(|h| h.as_path() == home);
                let mut open_ids: Vec<(usize, SessionId)> = Vec::new();
                for (idx, (host, _)) in slices.iter().enumerate() {
                    if let Some(open) = host.open_session() {
                        open_ids.push((idx, open.id));
                    }
                }
                if let Some((beside_host, beside_id)) = beside
                    && let Some(idx) = beside_host.with_home(host_idx_of)
                {
                    let entry = (idx, beside_id);
                    if !open_ids.contains(&entry) {
                        open_ids.push(entry);
                    }
                }
                let found_indexed: Option<Vec<(usize, SessionId)>> = found_keys.as_ref().map(|keys| {
                    keys.iter()
                        .filter_map(|(home, id)| host_idx_of(home.as_path()).map(|idx| (idx, id.clone())))
                        .collect()
                });
                let indexed_sidecars: HashMap<(usize, &str), &SidecarActivity> = if sidecars.is_empty() {
                    HashMap::new()
                } else {
                    sidecars
                        .iter()
                        .filter_map(|((home, id), act)| {
                            host_idx_of(home.as_path()).map(|idx| ((idx, id.0.as_str()), act))
                        })
                        .collect()
                };
                let total_hint: usize = slices.iter().map(|(_, s)| s.len()).sum();
                let mut pairs: Vec<(usize, &SessionSummary)> = Vec::with_capacity(total_hint);
                for (idx, (_, sessions)) in slices.iter().enumerate() {
                    for session in *sessions {
                        pairs.push((idx, session));
                    }
                }
                pairs.sort_by_key(|(_, s)| std::cmp::Reverse(s.updated_ms));
                let picked = visible_sessions_to_sync_with(
                    &pairs,
                    |&host_idx, id| indexed_sidecars.get(&(host_idx, id.0.as_str())).copied(),
                    &open_ids,
                    settled_visible,
                    show_done,
                    show_settled,
                    found_indexed.as_deref(),
                    VISIBLE_SYNC_CAP,
                );
                picked.into_iter().map(|(idx, id)| (homes[idx].clone(), id)).collect::<Vec<(PathBuf, SessionId)>>()
            })
        })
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
            let mut newly_started: Vec<(PathBuf, SessionId, u64)> = Vec::new();
            for host in &hosts {
                if let Some((id, seq)) = host.started_session() {
                    newly_started.push((host.with_home(std::path::Path::to_path_buf), id, seq));
                }
            }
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
            let target = pending_session_reveal.with(|p| p.clone());
            let ready = target.and_then(|(home, id)| {
                let host = hosts.iter().find(|h| h.home_eq(&home))?;
                if host.has_session_id(&id) {
                    pending_session_reveal.with(|p| *p = None);
                    Some((home, id))
                } else {
                    None
                }
            });
            if let Some((home, id)) = ready {
                let nav_key = NavKey::Session(home, id);
                set_timeout(Duration::from_millis(60), move || {
                    nav.reveal_animated(&nav_key);
                });
            }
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
                    if respect_collapse && rex_open.hides_tabs(item.host, &item.row) {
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
                    if thread.is_unfolded(desk) {
                        for child in thread.children {
                            let (chome, cid) = child.key();
                            dst.push(NavKey::Session(chome, cid));
                        }
                    }
                }
            };
            push_threads(threads_in(InboxBucket::NeedsYou)(), &mut out);
            push_threads(threads_in(InboxBucket::Pinned)(), &mut out);
            push_threads(threads_in(InboxBucket::Working)(), &mut out);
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
                    if !session.archived {
                        host.command(Call::Pin { session: id, pinned: !session.pinned });
                    }
                    true
                }
                NavKey::Rex(..) => false,
            }
        };

        // The highlighted session, while it can be settled.
        let to_settle = computed(move || {
            if !nav.active() {
                return None;
            }
            // What the highlight was on may have left the list since, as when searching or on Rex's tab.
            let at = nav.cursor.get().filter(|at| nav_items.with(|items| items.contains(at)))?;
            let NavKey::Session(home, id) = at else { return None };
            let host = desk.hosts().into_iter().find(|host| *host.place().home() == home)?;
            let key = (home, id);
            let as_thread = all_threads.with(|all| all.iter().find(|t| t.key() == key).map(SessionThread::can_settle));
            let can = as_thread.unwrap_or_else(|| {
                host.session(&key.1).is_some_and(|s| single_row_standing(desk, host, &s).can_settle)
            });
            can.then_some((host, key.1))
        });
        kb.register_action_when(
            ActionId::SessionSettle,
            move || to_settle.with(Option::is_some),
            move || {
                let Some((host, id)) = to_settle.get_untracked() else { return false };
                let key = (host.place().home().clone(), id.clone());
                // Its own sessions settle with it, and what has settled is not next in line.
                let passed = all_threads.with_untracked(|all| {
                    let with_it = all.iter().filter(|t| t.key() == key || t.bucket == InboxBucket::Settled);
                    with_it
                        .flat_map(|t| std::iter::once(t.key()).chain(t.children.iter().map(NestedChild::key)))
                        .map(|(home, id)| NavKey::Session(home, id))
                        .collect::<HashSet<_>>()
                });
                let next = next_to_settle(&nav_items.get_untracked(), &NavKey::Session(key.0, key.1), &passed);
                settle_session(desk, host, &id);
                nav.focus(next);
                true
            },
        );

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
                        if thread.is_unfolded(desk) {
                            desk.set_unfolded(key, false);
                            return true;
                        }
                    } else if let Some(parent) = threads.iter().find(|t| t.children.iter().any(|c| c.key() == key)) {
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
                        && !thread.is_unfolded(desk)
                    {
                        desk.set_unfolded(key, true);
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

/// Where the highlight goes as the session at `at` settles: to the next row down that has not
/// `passed` too, or else to the one above.
fn next_to_settle(items: &[NavKey], at: &NavKey, passed: &HashSet<NavKey>) -> Option<NavKey> {
    let place = items.iter().position(|item| item == at)?;
    let (above, below) = items.split_at(place);
    below.iter().find(|item| *item != at && !passed.contains(item)).or_else(|| above.last()).cloned()
}

fn is_row_selected(desk: Desk, rex_open: rex::Open, host: Host, id: &SessionId) -> bool {
    !rex_open.is_active() && desk.is_open(&host, id)
}

#[allow(clippy::too_many_arguments)]
fn listed_with_fold(
    desk: Desk,
    rex_open: rex::Open,
    host: Host,
    id: SessionId,
    open_row: Signal<Option<String>>,
    in_pinned: bool,
    nav: RemoteSidebarNav,
    fold: Option<SessionFold>,
    thread: Option<RowThread>,
) -> impl IntoElement {
    let key = untracked(|| row_key(host, &id));
    let nav_key = NavKey::Session(host.place().home().clone(), id.clone());
    let id = stored(id);
    let id = move || id.get();
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let thread_for_menu = thread.clone();
    let thread = stored(thread);
    let standing = move || {
        thread.with(|t| match t {
            Some(t) => (t.standing)(),
            None => single_row_standing(desk, host, &of()),
        })
    };
    let do_settle = move || {
        thread.with(|t| match t {
            Some(t) => (t.on_settle)(),
            None => host.command(Call::Settle { session: id() }),
        });
    };
    let do_archive = move || {
        thread.with(|t| match t {
            Some(t) => (t.on_archive)(),
            None => host.command(Call::Archive { session: id(), archived: true }),
        });
    };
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
            } else if standing().can_settle {
                Some(SwipeAct {
                    key: SETTLE,
                    label: "sessions.act.settle",
                    glyph: Icon::Settle,
                    tone: SwipeTone::Success,
                    on_press: Rc::new(do_settle),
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
            if standing().can_archive {
                items.push(SwipeAct {
                    key: ARCHIVE,
                    label: "sessions.act.archive",
                    glyph: Icon::Archive,
                    tone: SwipeTone::Danger,
                    on_press: Rc::new(do_archive),
                });
            }
            items
        }),
    };
    let selected = computed(move || is_row_selected(desk, rex_open, host, &id()));
    let settles_with = settles_with(desk, nav, nav_key, selected, move || standing().can_settle);
    let row = SessionRow(move || {
        let mut f = face(desk, host, of)();
        let s = standing();
        f.settles = s.can_settle;
        if s.keep_prominent {
            f.recedes = false;
        }
        f
    })
    .listed_with(
        &key,
        move || selected.get(),
        open,
        do_settle,
        RowExtras { swipes: Some(swipes), hide_pin: in_pinned, fold, settles_with: Some(settles_with) },
    );
    acted_on_with(desk, rex_open, host, id, row, thread_for_menu)
}

/// The button of a remote that settles the session of the row at `key` now: the one highlighted while
/// the remote is on the list, or else the one open.
fn settles_with(
    desk: Desk,
    nav: RemoteSidebarNav,
    key: NavKey,
    open: Memo<bool>,
    can_settle: impl Fn() -> bool + 'static,
) -> SettlesWith {
    Rc::new(move || {
        let about_it = if nav.active() { nav.is_focused(&key) } else { open.get() };
        (about_it && can_settle()).then(|| desk.plugins().remote_settles_with()).flatten()
    })
}

fn nested_child_row(
    desk: Desk,
    rex_open: rex::Open,
    host: Host,
    id: SessionId,
    via_parent: Option<SharedString>,
    nav: RemoteSidebarNav,
) -> impl IntoElement {
    let key = untracked(|| row_key(host, &id));
    let nav_key = NavKey::Session(host.place().home().clone(), id.clone());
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
    let can_settle = move || single_row_standing(desk, host, &of()).can_settle;
    let settles_with = settles_with(desk, nav, nav_key, selected, can_settle);
    let row = NestedSessionRow(face(desk, host, of)).listed(
        &key,
        via_parent,
        move || selected.get(),
        open,
        Some(settles_with),
    );
    acted_on_with(desk, rex_open, host, id, row, None)
}

fn threaded_row(
    desk: Desk,
    rex_open: rex::Open,
    open_row: Signal<Option<String>>,
    in_pinned: bool,
    nav: RemoteSidebarNav,
) -> impl Fn(ReadSignal<SessionThread>, ReadSignal<usize>) -> AnyElement + Copy {
    move |thread_sig, _| {
        let (home, id, host) = thread_sig.with_untracked(|t| {
            let (home, id) = t.key();
            (home, id, t.host)
        });
        let thread_key = stored((home.clone(), id.clone()));
        let is_expanded = move || thread_sig.with(|thread| thread.is_unfolded(desk));
        let fold = SessionFold {
            count: Rc::new(move || thread_sig.with(SessionThread::fold_count)),
            expanded: Rc::new(is_expanded),
            tone: Rc::new(move || thread_sig.with(SessionThread::fold_tone)),
            summary: Rc::new(move || thread_sig.with(SessionThread::promoted_summary)),
            on_toggle: Rc::new(move || {
                if thread_sig.with_untracked(|t| t.children.is_empty()) {
                    let (_, root_id) = thread_key.get();
                    batch(|| {
                        rex_open.close();
                        desk.open_on(&host, &root_id);
                    });
                    desk.stage().open(crate::stage::SurfaceId::team());
                    return;
                }
                desk.set_unfolded(thread_key.get(), !untracked(is_expanded));
            }),
        };
        let row_thread = RowThread {
            standing: Rc::new(move || thread_sig.with(SessionThread::row_standing)),
            on_settle: Rc::new(move || thread_sig.with_untracked(SessionThread::settle)),
            on_archive: Rc::new(move || thread_sig.with_untracked(SessionThread::archive)),
        };
        let parent_el =
            listed_with_fold(desk, rex_open, host, id.clone(), open_row, in_pinned, nav, Some(fold), Some(row_thread));
        let parent_wrapped = nav.wrap(NavKey::Session(home, id), parent_el);
        let children = move || thread_sig.with(|t| t.children.clone());
        let child_tree = when(is_expanded, move || {
            nested_tree(each(children, NestedChild::key, move |child_sig, _| {
                let (chome, cid, chost, via) = child_sig.with_untracked(|c| {
                    let (chome, cid) = c.key();
                    (chome, cid, c.host, c.via_parent.clone())
                });
                let el = nested_child_row(desk, rex_open, chost, cid.clone(), via, nav);
                nav.wrap(NavKey::Session(chome, cid), el)
            }))
        });
        view().child(parent_wrapped).child(child_tree).into_element()
    }
}

/// A session's row or tile, `shown`, with what can be done to the session from its menu.
pub(super) fn acted_on(
    desk: Desk,
    rex_open: rex::Open,
    host: Host,
    id: impl Fn() -> SessionId + Copy + 'static,
    shown: impl IntoElement + 'static,
) -> impl IntoElement {
    let standing = computed(move || thread_standing(desk, host, &id()));
    let thread = RowThread {
        standing: Rc::new(move || standing.get()),
        on_settle: Rc::new(move || settle_session(desk, host, &id())),
        on_archive: Rc::new(move || archive_session(desk, host, &id())),
    };
    acted_on_with(desk, rex_open, host, id, shown, Some(thread))
}

fn acted_on_with(
    desk: Desk,
    rex_open: rex::Open,
    host: Host,
    id: impl Fn() -> SessionId + Copy + 'static,
    shown: impl IntoElement + 'static,
    thread: Option<RowThread>,
) -> impl IntoElement {
    let of = move || host.session(&id()).unwrap_or_else(|| gone(&id()));
    let thread = stored(thread);
    let act = move |key: &'static str| {
        let session = id();
        // These open the session, which a Rex conversation would stand in front of.
        if matches!(key, START_TEAM | MOVE) {
            rex_open.close();
        }
        match key {
            BESIDE => desk.stage().open_beside(untracked(|| desk.current()), &host, &session),
            START_TEAM => desk.open_team_setup_for(host, &session),
            MOVE => desk.open_move(host, &session),
            PIN => host.command(Call::Pin { session, pinned: true }),
            UNPIN => host.command(Call::Pin { session, pinned: false }),
            SETTLE => thread.with(|t| match t {
                Some(t) => (t.on_settle)(),
                None => host.command(Call::Settle { session }),
            }),
            ARCHIVE => thread.with(|t| match t {
                Some(t) => (t.on_archive)(),
                None => host.command(Call::Archive { session, archived: true }),
            }),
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
            let can_archive = thread.with(|t| match t {
                Some(t) => (t.standing)().can_archive,
                None => session_can_archive(desk, host, &session),
            });
            let can_settle = thread.with(|t| match t {
                Some(t) => (t.standing)().can_settle,
                None => can_archive && !session.settled,
            });
            let can_start_team = desk.can_start_team_for(host, &session);
            let mut acts = acts_with(&session, muted, can_beside, can_settle, can_archive, can_start_team);
            if desk.can_move(host, &session) {
                let at = acts.iter().position(|act| matches!(act.key, PIN | UNPIN)).unwrap_or(0);
                let symbol = "desktopcomputer.and.arrow.down";
                acts.insert(at, Act::new(MOVE, "app.moving.move_to_ellipsis", symbol).with_icon(Icon::MoveTo));
            }
            acts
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
const START_TEAM: &str = "start-team";
const MOVE: &str = "move-to";
const PIN: &str = "pin";
const UNPIN: &str = "unpin";
const SETTLE: &str = "settle";
const ARCHIVE: &str = "archive";
const RESTORE: &str = "restore";
const MUTE: &str = "mute";
const UNMUTE: &str = "unmute";
const COPY_ID: &str = "copy-id";

fn acts(
    session: &SessionSummary,
    muted: bool,
    can_beside: bool,
    has_active_sidecars: bool,
    can_start_team: bool,
) -> Vec<Act> {
    let can_archive = !session.archived && ended(session) && !has_active_sidecars;
    acts_with(session, muted, can_beside, can_archive && !session.settled, can_archive, can_start_team)
}

fn acts_with(
    session: &SessionSummary,
    muted: bool,
    can_beside: bool,
    can_settle: bool,
    can_archive: bool,
    can_start_team: bool,
) -> Vec<Act> {
    let act = |key, name, symbol, glyph| Act::new(key, name, symbol).with_icon(glyph);
    let archive = act(ARCHIVE, "sessions.act.archive", "archivebox", Icon::Archive);
    let mut items = Vec::new();
    if can_beside && !session.archived {
        items.push(act(BESIDE, "sessions.act.open_beside", "rectangle.split.2x1", Icon::SideBySide));
    }
    if can_start_team {
        items.push(act(START_TEAM, "app.sessions_team.start_a_team_ellipsis", "person.2", Icon::People));
    }
    if !session.archived && session.role.is_none() {
        items.push(if session.pinned {
            act(UNPIN, "sessions.act.unpin", "pin.slash", Icon::Pin)
        } else {
            act(PIN, "sessions.act.pin", "pin", Icon::Pin)
        });
    }
    if session.archived {
        items.push(act(RESTORE, "settings.sessions.bring_back", "arrow.uturn.backward", Icon::Rewind));
    } else {
        if can_settle {
            items.push(act(SETTLE, "sessions.act.settle", "checkmark.circle", Icon::Settle));
        }
        if can_archive {
            items.push(archive);
        }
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
    all_threads: Memo<Vec<SessionThread>>,
) -> impl Fn(ReadSignal<Listed>, ReadSignal<usize>) -> AnyElement + Copy {
    move |row, _| {
        row.with_untracked(|known| {
            let (home, id) = known.key();
            let host = known.host;
            let key = (home.clone(), id.clone());
            let row_thread = RowThread {
                standing: {
                    let key = key.clone();
                    Rc::new(move || {
                        all_threads.with(|all| {
                            all.iter().find(|t| t.key() == key).map(SessionThread::row_standing).unwrap_or_else(|| {
                                let session = host.session(&key.1).unwrap_or_else(|| gone(&key.1));
                                single_row_standing(desk, host, &session)
                            })
                        })
                    })
                },
                on_settle: {
                    let id = key.1.clone();
                    Rc::new(move || settle_session(desk, host, &id))
                },
                on_archive: {
                    let id = key.1.clone();
                    Rc::new(move || archive_session(desk, host, &id))
                },
            };
            let el =
                listed_with_fold(desk, rex_open, host, id.clone(), open_row, in_pinned, nav, None, Some(row_thread));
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
                .px_2p5()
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

fn holds_text(claims: &[Claim], simulators: &[Simulator]) -> SharedString {
    if claims.is_empty() {
        return SharedString::default();
    }
    claims.iter().map(|claim| claim.display_with_simulators(simulators)).collect::<Vec<_>>().join(", ").into()
}

fn holds_label(host: Host, claims: &[Claim]) -> SharedString {
    if claims.is_empty() {
        return SharedString::default();
    }
    let needs_lookup =
        claims.iter().any(|claim| claim.resolved_label().is_none() && !claimed_devices(&claim.what).is_empty());
    let running = if needs_lookup { host.simulators().running() } else { Vec::new() };
    holds_text(claims, &running)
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
            .unwrap_or_else(|| when_line_lazy(&session, || host.now_ms()));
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
            plugin: plugin_origin(host, &session),
            scheduled: session.is_scheduled(),
            title: SharedString::from(session.clean_title().to_owned()),
            computer,
            moves_to: session.moving.as_ref().filter(|moved| moved.under_way()).map(|moved| desk.moved_name(moved)),
            remote: desk.several() && host.elsewhere(),
            agents: session_agents(&session),
            when,
            settles: acts(&session, muted, false, active_sidecars, false).iter().any(|act| act.key == SETTLE),
            recedes: !session.pinned && !active_sidecars && resting(&session) && (session.settled || session.archived),
            holds: holds_label(host, &session.claims),
            muted,
            pinned: session.pinned,
            beside: desk.stage().is_beside(&host, &session.id),
            quiet: session.active_stall_warning().is_some(),
            sidecar,
        }
    }
}

/// What a row says of a session's time: how long its turn has run, that it needs the person, or
/// how long ago it finished. Reads `now_ms` lazily so rows whose label does not depend on wall
/// clock time (`Waiting`, `Retrying`, `In background`, `Paused`) do not subscribe to clock ticks.
fn when_line_lazy(session: &SessionSummary, now_ms: impl FnOnce() -> f64) -> SharedString {
    match shown_state(session) {
        SessionState::Waiting => tr("sessions.group.needs_you"),
        SessionState::Running if session.retrying() => tr("sessions.status.retrying"),
        SessionState::Running if on_its_way(session) => {
            brief(now_ms(), session.moving.as_ref().map_or(0, |moved| moved.at_ms)).into()
        }
        SessionState::Running if ended(session) => tr("sessions.status.in_background"),
        SessionState::Running if session.active_stall_warning().is_some() => {
            let warn = session.active_stall_warning().unwrap();
            let elapsed = brief(now_ms(), warn.since_ms);
            if elapsed.is_empty() || elapsed == crate::i18n::tr_string("app.time.now") {
                tr("sessions.status.quiet")
            } else {
                tr_args("sessions.status.quiet_elapsed", &[("elapsed", &elapsed)])
            }
        }
        SessionState::Running if session.since_ms == 0 => SharedString::default(),
        SessionState::Running => brief(now_ms(), session.since_ms).into(),
        SessionState::Stopped if session.paused.is_some() => {
            let name = session.paused.as_ref().map_or("", |paused| paused.name.as_str());
            tr_args("sessions.status.waits_for", &[("name", &name)])
        }
        SessionState::Done | SessionState::Stopped => brief(now_ms(), session.updated_ms).into(),
    }
}

/// What a row says of a session's time: how long its turn has run, that it needs the person, or
/// how long ago it finished.
pub(super) fn when_line(session: &SessionSummary, now_ms: f64) -> SharedString {
    when_line_lazy(session, || now_ms)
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
        schedule: None,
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
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
    }
}

#[cfg(test)]
mod remote_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod tests;
