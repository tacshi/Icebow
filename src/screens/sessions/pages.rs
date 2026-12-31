//! Session pages: the start page (recent projects and keyboard shortcuts), empty/offline/pairing
//! states, the single-column navigation stack, and the split-pane content switcher.

use crate::i18n::{Tr, tr, tr_args};
use icebow_client::Link;
use icebow_ground::IN_BROWSER;
use icebow_proto::ProjectId;
use nsh_core::prelude::*;

use super::super::{
    github, palette,
    panels::rex,
    settings::{self, Open},
};
use super::{
    bars::Bars,
    chrome::{
        Showing, WhereListed, agents_quota, any_rex_shown, effective_sidebar_tab, list_search, offline_peers_banner,
        on_computer, showing, sidebar_tab_bar,
    },
    feed::{opened, page_session_id},
    inbox::inbox,
};
use crate::{
    desk::{Desk, MergedProject, merged_subtitle},
    host::{Host, ShownPage, this_device},
    keybindings::{NavZone, PaneActive, focus_scope},
    prefs::LocalHost,
    scanner::scans,
    timeline,
    ui::{
        LineField, NavFocusable, STRONG, Size, TILE, Type, Variant, button, column_list, column_list_with_pull,
        connecting_notice, hint_with_detail, home, home_around_line, just_chat_row, label, listing_with, note,
        on_a_computer, page_notice, pairing, panes, path_line, picked_tile_row, project_mark, row_button, rule,
        search_field, stack, stacked_over_picture, suggestion, waiting,
    },
};

fn close_sheet_for_list(desk: Desk) {
    if !panes() && untracked(|| desk.stage().is_open()) {
        desk.stage().close();
    }
}

fn back_to_list(desk: Desk, host: Host) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    close_sheet_for_list(desk);
    host.close_session();
}

fn leave_rex_to_list(desk: Desk, rex_open: rex::Open) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    close_sheet_for_list(desk);
    rex_open.close();
}

fn session_hero_key(host: Host, shown: &ShownPage) -> Option<std::sync::Arc<str>> {
    let ShownPage::Session(id) = shown else {
        return None;
    };
    if id.0.is_empty() {
        return None;
    }
    let row_key = if !host.elsewhere() {
        format!("session-{}", id.0)
    } else {
        let computer = host.computer_name().to_lowercase();
        let words: Vec<&str> = computer.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
        format!("session-{}-on-{}", id.0, words.join("-"))
    };
    Some(std::sync::Arc::from(format!("session-hero:{row_key}")))
}

fn stop_composing(desk: Desk, composing: Signal<bool>) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    close_sheet_for_list(desk);
    composing.set(false);
}

/// True on a fresh desktop install before the user chooses client-only vs local host.
fn asking_mode(desk: Desk) -> bool {
    desk.prefs().local_host() == LocalHost::Ask && !desk.hosts().iter().any(Host::has_host)
}

/// Above the list in one column on a computer: on `Rex` the field that searches it and its filter,
/// on `Sessions` the field while they are searched.
fn search_head(desk: Desk, finder: ElementRef, rex_open: rex::Open) -> impl IntoElement {
    let on_rex = computed(move || effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex);
    let searched = computed(move || desk.searching().is_some());
    dynamic(move || {
        let field = if on_rex.get() {
            untracked(|| list_search(desk, finder, rex_open, || false))
        } else if searched.get() {
            let typed = move || desk.searching().unwrap_or_default();
            untracked(|| {
                search_field(finder, typed, move |typed| desk.set_search(Some(typed)), move || desk.set_search(None))
            })
        } else {
            return None;
        };
        Some(view().mt_1().mb_1p5().child(field))
    })
}

/// Above the list on a phone or a tablet: the quiet offline-computer strip when any paired peer is
/// offline while another is connected and, on the `Rex` tab, the field that searches it with its
/// filter, as on a computer. (Sessions and quick commands are searched by pulling down on the list.)
pub(super) fn touch_head(desk: Desk, settings_open: Open, finder: ElementRef, rex_open: rex::Open) -> impl IntoElement {
    let on_rex = computed(move || effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex);
    // What is typed goes with the field: it would narrow `Sessions` too, with nothing there to clear it.
    effect(move || {
        if !on_rex.get() {
            desk.set_search(None);
        }
    });
    let search = when(move || on_rex.get(), move || list_search(desk, finder, rex_open, || false).mt_1().mb_1p5());
    view().child(offline_peers_banner(desk, settings_open)).child(search)
}

pub(super) fn connecting_headline(names: &[&str]) -> SharedString {
    match names {
        [] => tr("app.status.connecting"),
        [only] if !only.is_empty() => tr_args("app.sessions_pages.connecting_to_only", &[("only", &only)]),
        [_] => tr("app.status.connecting"),
        [_, _, ..] => tr("app.sessions_pages.connecting_to_your_computers"),
    }
}

fn connecting_page(desk: Desk, host: Host, settings_open: Open) -> AnyElement {
    let offline_hosts = move || -> Vec<Host> {
        let paired: Vec<Host> = desk.hosts().into_iter().filter(|h| h.has_host() && !h.connected()).collect();
        if paired.is_empty() { vec![host] } else { paired }
    };
    let headline = move || {
        let hosts = offline_hosts();
        let names: Vec<SharedString> = hosts.into_iter().map(|h| h.host_name().unwrap_or_default()).collect();
        let refs: Vec<&str> = names.iter().map(SharedString::as_str).collect();
        connecting_headline(&refs)
    };
    let peers = move || -> Vec<(SharedString, bool)> {
        offline_hosts().into_iter().map(|h| (h.computer_name(), h.offline_settled())).collect()
    };
    let settled = move || {
        let hosts = offline_hosts();
        !hosts.is_empty() && hosts.into_iter().all(|h| h.offline_settled())
    };
    let settled_note = move || -> SharedString {
        if offline_hosts().len() > 1 {
            tr("app.sessions_pages.still_trying_they_may_be_asleep_or_on_an")
        } else {
            tr("app.sessions_pages.still_trying_it_may_be_asleep_or_on_anot")
        }
    };
    connecting_notice(headline, peers, settled, settled_note, move || {
        // A page works with the host it came from alone.
        if IN_BROWSER {
            return view().into_element();
        }
        button(Variant::Default, Size::Md, Tr("app.sessions_pages.add_another_computer"))
            .on_press(move || settings_open.set(Some(settings::PAIRED)))
            .nav_focus_scoped(NavZone::Session, 1, 10, true, move || {
                settings_open.set(Some(settings::PAIRED));
                true
            })
            .into_element()
    })
    .into_element()
}

fn nothing(
    desk: Desk,
    host: Host,
    field: LineField,
    composing: Signal<bool>,
    settings_open: Open,
    showing: Showing,
) -> AnyElement {
    match showing {
        Showing::Sessions => view().flex_1().into_element(),
        Showing::Reaching => connecting_page(desk, host, settings_open),
        Showing::Nothing => {
            let add = move || {
                if host.elsewhere() {
                    settings_open.set(Some(settings::PROJECTS));
                } else {
                    host.add_project();
                }
            };
            let ask = move || {
                desk.drafts().draft().set(tr("app.sessions_pages.what_can_you_do_for_me_here").to_string());
                if !panes() && !is_desktop() {
                    composing.set(true);
                }
                field.focus();
            };
            let folder = button(Variant::Primary, Size::Md, Tr("app.sessions_pages.add_project_folder"))
                .test_id("start-add-project")
                .self_center()
                .on_press(add)
                .nav_focus_scoped(NavZone::Session, 1, 10, true, move || {
                    add();
                    true
                });
            let try_asking = suggestion(tr("app.sessions_pages.what_can_you_do_for_me_here"))
                .self_center()
                .on_press(ask)
                .nav_focus_scoped(NavZone::Session, 2, 10, false, move || {
                    ask();
                    true
                });
            let tries = view().gap_3().child(folder).child(try_asking);
            home(tr("app.sessions_pages.nothing_here_yet"), tries).into_element()
        }
        Showing::NoHost => dynamic(move || match desk.start_failed() {
            Some(why) => untracked(|| {
                let again = button(Variant::Primary, Size::Md, Tr("common.try_again"))
                    .on_press(move || desk.start_host())
                    .nav_focus_ring_scoped_when(
                        NavZone::Session,
                        1,
                        10,
                        true,
                        || true,
                        move || {
                            desk.start_host();
                            true
                        },
                    );
                page_notice(tr("app.sessions_pages.icebows_host_did_not_start"), why, again).into_element()
            }),
            None => untracked(|| {
                view().flex_1().child(waiting(tr("app.sessions_pages.starting_icebows_host"))).into_element()
            }),
        })
        .into_element(),
        Showing::Lost => page_notice(
            tr("app.sessions_pages.the_host_cannot_be_reached"),
            move || match host.link() {
                Link::Lost(why) => crate::i18n::said(&why),
                _ => SharedString::default(),
            },
            when(
                move || !host.elsewhere() && desk.host_astray(),
                move || {
                    button(Variant::Primary, Size::Md, Tr("updates.host.restart"))
                        .on_press(move || desk.replace_host())
                        .nav_focus_ring_scoped_when(
                            NavZone::Session,
                            1,
                            10,
                            true,
                            || true,
                            move || {
                                desk.replace_host();
                                true
                            },
                        )
                },
            ),
        )
        .into_element(),
        Showing::Unpaired => {
            // Choosing a remote computer leaves the host unpaired until a code is entered.
            let asking = computed(move || asking_mode(desk));
            dynamic(move || {
                if asking.get() {
                    return settings::role(desk).into_element();
                }
                pairing_page(desk, host)
            })
            .into_element()
        }
    }
}

fn pairing_page(desk: Desk, host: Host) -> AnyElement {
    let about = if IN_BROWSER {
        tr("settings.paired.add_help_page")
    } else if scans() {
        tr_args("settings.paired.add_help_scan", &[("device", &crate::i18n::tr_device(this_device()))])
    } else {
        tr("settings.paired.add_help_code")
    };
    let local_option = on_a_computer().then(|| {
        view()
            .mt_5()
            .pt_4()
            .border_t(px(1.0))
            .border_color(crate::ui::paint::BORDER)
            .gap_2()
            .items_start()
            .child(note(tr("app.sessions_pages.you_can_also_run_a_local_host_on_this_co")))
            .child(
                row_button(tr("app.sessions_pages.start_local_host_instead"), false)
                    .on_press(move || desk.set_local_host(true))
                    .nav_focus_scoped(NavZone::Session, 2, 10, false, move || {
                        desk.set_local_host(true);
                        true
                    }),
            )
    });
    page_notice(
        tr("app.sessions_pages.pair_with_your_computer"),
        about,
        view()
            .child(pairing(
                host.pairing(),
                move || host.pairing_now(),
                move || host.pair(),
                move |text: &str| host.given(text),
            ))
            .child(local_option),
    )
    .into_element()
}

fn filling(desk: Desk) -> Showing {
    if desk.has_sessions() || any_rex_shown(desk) {
        Showing::Sessions
    } else if desk.starting_local_host() {
        Showing::NoHost
    } else {
        showing(desk.current())
    }
}

pub(super) fn column(
    desk: Desk,
    field: LineField,
    finder: ElementRef,
    bars: Option<Bars>,
    ways: super::Ways,
) -> impl IntoElement {
    let gh = ways.gh;
    let rex_open = ways.rex;
    let palette_open = ways.palette;
    let composing = ways.composing;
    let settings_open = ways.open;
    let host = computed(move || desk.current());
    let open = computed(move || desk.current().shown_page());
    let active_rex = computed(move || rex_open.active());
    let filling = computed(move || filling(desk));
    let welcoming = computed(move || settings::welcome_step(desk));
    let list = dynamic(move || {
        if let Some(step) = welcoming.get() {
            return untracked(|| settings::welcome(desk, step, settings_open));
        }
        let now = filling.get();
        if now == Showing::Sessions {
            return untracked(|| {
                let (groups, folds) = inbox(desk, rex_open);
                if bars.is_some() {
                    let head = touch_head(desk, settings_open, finder, rex_open);
                    column_list_with_pull(head, groups, folds, move || palette_open.set(Some(palette::Mode::All)))
                        .into_element()
                } else {
                    let tabs =
                        when(move || any_rex_shown(desk), move || view().mt_1().child(sidebar_tab_bar(desk, rex_open)));
                    let search = search_head(desk, finder, rex_open);
                    // The field of `Rex` is always there, so there only what is typed in it is a search.
                    let searched = computed(move || {
                        let on_rex = effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex;
                        desk.searching().is_some_and(|typed| !on_rex || !typed.is_empty())
                    });
                    let peers = when(move || !searched.get(), move || offline_peers_banner(desk, settings_open));
                    let quota = when(
                        move || !searched.get() && desk.prefs().quota_strip(),
                        move || view().pt_2().pb_1().child(agents_quota(desk, false)),
                    );
                    let head = view().gap_1p5().child(tabs).child(search).child(peers).child(quota);
                    column_list(head, groups, folds).into_element()
                }
            });
        }
        let host = host.get();
        untracked(|| nothing(desk, host, field, composing, settings_open, now))
    });
    #[derive(Clone, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    enum Page {
        Opened(Host, ShownPage),
        Rex(String),
        Composing,
    }
    let page = computed(move || {
        if let Some(active) = active_rex.get() {
            return Some(Page::Rex(active.page_key()));
        }
        match open.get() {
            Some(shown) => Some(Page::Opened(host.get(), shown)),
            None if bars.is_some() && composing.get() => Some(Page::Composing),
            None => None,
        }
    });
    let has_overlay = move || ways.has_back_overlay(true);
    let bar_back_blocked = move || ways.bar_back_blocked();
    let dismiss_overlay = move || {
        let _ = ways.dismiss_top_overlay(true);
    };
    let session = dynamic(move || {
        let target = page.get();
        untracked(|| match target {
            Some(Page::Opened(host, shown)) => {
                let key = shown.key(host);
                let hero_key = session_hero_key(host, &shown);
                let id = page_session_id(host, shown);
                let use_shared = os() != nsh_core::platform::Os::Ios;
                let bar = bars.map(|bars| {
                    let bar = bars.session(host, move || id.get());
                    if use_shared { bar.animation(ScreenAnimation::Shared) } else { bar }
                });
                let body = view()
                    .flex_1()
                    .min_h(px(0.0))
                    .bg(crate::ui::ground)
                    .shared_bounds(move || {
                        if !panes() && os() != nsh_core::platform::Os::Ios { hero_key.clone() } else { None }
                    })
                    .child(opened(desk, host, id, field, gh));
                let page = stacked_over_picture(key, bar, move || back_to_list(desk, host), body)
                    .pop_on_back(move || !is_desktop() && !bar_back_blocked())
                    .pop_on_swipe(move || !is_desktop() && !has_overlay())
                    .on_back_press(dismiss_overlay);
                Some(if use_shared && bars.is_none() { page.animation(ScreenAnimation::Shared) } else { page })
            }
            Some(Page::Rex(key)) => {
                let bar = bars.map(Bars::rex_page);
                Some(
                    stacked_over_picture(
                        key,
                        bar,
                        move || leave_rex_to_list(desk, rex_open),
                        rex::main_view(desk, rex_open),
                    )
                    .pop_on_back(move || !is_desktop() && !bar_back_blocked())
                    .pop_on_swipe(move || !is_desktop() && !has_overlay() && !rex_open.has_prev_pane())
                    .on_back_press(dismiss_overlay),
                )
            }
            Some(Page::Composing) => {
                let bar = bars.map(Bars::composing);
                Some(
                    stacked_over_picture(
                        "new-session",
                        bar,
                        move || stop_composing(desk, composing),
                        start(desk, field),
                    )
                    .pop_on_back(move || !is_desktop() && !bar_back_blocked())
                    .pop_on_swipe(move || !is_desktop() && !has_overlay())
                    .on_back_press(dismiss_overlay),
                )
            }
            None => None,
        })
    });
    stack(stacked_over_picture("under", bars.map(Bars::list), || {}, list), session)
}

/// How many projects the start page offers, the latest used first: the rest are under All
/// projects.
const RECENT: usize = 5;

/// How long the start page takes what comes in before its projects keep their places.
const SETTLES: std::time::Duration = std::time::Duration::from_secs(2);

/// `ranked` in the order `kept` already shows, so that using a project while the page shows moves
/// none; one new comes after the one shown ranked just above it, or first. `kept` becomes what is
/// shown.
pub(super) fn keep_order<T, K: PartialEq>(kept: &mut Vec<K>, ranked: Vec<T>, key: impl Fn(&T) -> K) -> Vec<T> {
    let (mut first, mut known) = (Vec::new(), Vec::<(usize, T, Vec<T>)>::new());
    for one in ranked {
        match (kept.iter().position(|seen| *seen == key(&one)), known.last_mut()) {
            (Some(at), _) => known.push((at, one, Vec::new())),
            (None, Some((_, _, after))) => after.push(one),
            (None, None) => first.push(one),
        }
    }
    known.sort_by_key(|(at, ..)| *at);
    first.extend(known.into_iter().flat_map(|(_, one, after)| std::iter::once(one).chain(after)));
    *kept = first.iter().map(&key).collect();
    first
}

/// The keys that pick the project `at` this place in the list, or the chat above them at 0.
fn pick_keys(at: usize) -> SharedString {
    if os() == nsh_core::platform::Os::MacOs { format!("\u{2318}{at}") } else { format!("Ctrl+{at}") }.into()
}

fn start(desk: Desk, field: LineField) -> impl IntoElement {
    let kept = std::cell::RefCell::new(Vec::new());
    // While what the computers know comes in, the projects go as ranked; then they keep their
    // places, so that sessions working elsewhere move none under the pointer.
    let settling = signal(true);
    set_timeout(SETTLES, move || {
        let _ = settling.try_set(false);
    });
    let merged_all = computed(move || desk.merged_recent_projects());
    let recent = computed(move || {
        let ranked = merged_all.get();
        let unheard = desk.hosts().into_iter().any(|host| host.connected() && !host.sessions_heard());
        if settling.get() || unheard {
            kept.borrow_mut().clear();
        }
        let shown = keep_order(&mut kept.borrow_mut(), ranked, |entry| entry.key.clone());
        shown.into_iter().take(RECENT).collect::<Vec<_>>()
    });
    let pick = move |there: Host, project: &ProjectId| {
        desk.start_in(&there, project);
        field.focus();
    };
    let choose_chat = move || {
        desk.chat_auto();
        field.focus();
    };
    let looked = std::cell::Cell::new(false);
    effect(move || {
        if looked.get() {
            return;
        }
        let here = desk.current();
        if !here.chose_none() || here.chose_none_explicit() {
            return looked.set(true);
        }
        if here.connected() {
            if !here.sessions_heard() {
                return;
            }
            if let Some((latest, _)) = here.projects_by_recent().into_iter().next() {
                looked.set(true);
                let id = latest.id;
                untracked(|| here.work_in(&id));
            }
        } else if let Some((latest, _)) = here.projects_by_recent().into_iter().next() {
            looked.set(true);
            let id = latest.id;
            untracked(|| here.work_in(&id));
        } else if let Some((there, latest, _)) =
            desk.recent_projects().into_iter().find(|(there, ..)| there.connected())
        {
            if !there.sessions_heard() {
                return;
            }
            looked.set(true);
            untracked(|| desk.start_in(&there, &latest.id));
        }
    });
    let desktop = is_desktop();
    if desktop {
        let shortcuts_blocked = move || desk.keybindings().sessions_are_covered() || desk.pending_rex_pair().is_some();
        let first = KeyOptions { over_focused: true.into(), ..KeyOptions::default() };
        on_key_with("mod+0", first, move |_| {
            if !untracked(shortcuts_blocked) {
                choose_chat();
            }
        });
        for at in 0..RECENT {
            on_key_with(&format!("mod+{}", at + 1), first, move |_| {
                if !untracked(shortcuts_blocked)
                    && let Some(entry) = recent.get_untracked().get(at)
                {
                    pick(entry.host, &entry.project.id);
                }
            });
        }
    }
    let project = move |known: ReadSignal<MergedProject>| {
        let name = computed(move || known.with(|entry| SharedString::from(entry.project.name.clone())));
        let lead = dynamic(move || project_mark(&name.get(), TILE));
        let under = dynamic(move || {
            known.with(|entry| {
                let others = entry.other_count();
                if others > 0 {
                    note(merged_subtitle(&entry.host.computer_name(), others)).number_of_lines(1).into_element()
                } else {
                    let computer =
                        on_computer(desk, entry.host).map(|computer| note(computer).number_of_lines(1).flex_shrink_0());
                    let path = path_line(entry.host.written(&entry.project.path)).flex_shrink(1.0).min_w(px(0.0));
                    view().flex_row().items_center().gap_1p5().min_w(px(0.0)).child(computer).child(path).into_element()
                }
            })
        });
        let used = move || {
            known.with(|entry| {
                if entry.used_ms == 0 {
                    SharedString::from("")
                } else {
                    SharedString::from(timeline::brief(entry.host.now_ms(), entry.used_ms))
                }
            })
        };
        let ago = note(used).number_of_lines(1).tabular_nums();
        let picked = computed(move || {
            let current = desk.current();
            known.with(|entry| {
                entry.copies.iter().any(|copy| copy.host == current && copy.host.works_in(&copy.project.id))
            })
        });
        let spoken = move || {
            known.with(|entry| {
                let title = &entry.project.name;
                if entry.other_count() > 0 {
                    let primary = entry.host.computer_name();
                    let others: Vec<String> =
                        entry.copies.iter().skip(1).map(|copy| copy.host.computer_name().to_string()).collect();
                    tr_args(
                        "app.sessions_pages.work_in_title_on_primary_also_on_others",
                        &[("title", &title), ("primary", &primary), ("others", &others.join(", "))],
                    )
                } else {
                    tr_args("app.sessions_pages.work_in_title", &[("title", &title)])
                }
            })
        };
        let activate = move || {
            let (there, id) = known.with_untracked(|entry| (entry.host, entry.project.id.clone()));
            pick(there, &id);
        };
        let place = computed(move || {
            known.with(|entry| recent.with(|list| list.iter().position(|listed| listed.key == entry.key)))
        });
        let keys = move || place.get().map(|at| pick_keys(at + 1)).unwrap_or_default();
        let hint = desktop.then(|| {
            hint_with_detail(keys, SharedString::default, Placement::Top, None).disabled(move || place.get().is_none())
        });
        picked_tile_row(lead, move || name.get(), under, ago, move || picked.get())
            .child(hint)
            .accessibility_label(spoken)
            .on_press(activate)
            .nav_focus_scoped(NavZone::Session, 1, 20, false, move || {
                activate();
                true
            })
    };
    let pinned = computed(move || {
        let here = desk.current();
        if here.chose_none() {
            return None;
        }
        let active = here.projects().into_iter().find(|(_, ticked)| *ticked).map(|(p, _)| p)?;
        let in_recent = recent.with(|list| list.iter().any(|entry| entry.contains_copy(&here, &active.id)));
        if in_recent {
            return None;
        }
        merged_all
            .with(|list| list.iter().find(|entry| entry.contains_copy(&here, &active.id)).cloned())
            .or_else(|| Some(MergedProject::single(here, &here.key(), active, 0)))
    });
    let key = |entry: &MergedProject| entry.key.clone();
    let all = move || merged_all.with(Vec::len);
    let more = move || tr_args("app.sessions_pages.all_projects_n", &[("n", &all())]);
    let where_listed = use_context::<WhereListed>();
    let open_all = move || {
        if let Some(listed) = where_listed {
            listed.open_all();
        }
    };
    let folderless = move || desk.current().chose_none();
    let chat_subtitle = move || {
        let current = desk.current();
        let multiple = desk.hosts().into_iter().filter(|h| h.has_host() || *h == current).count() > 1;
        if multiple && desk.remote_attachment_host().is_none() {
            tr("app.sessions_pages.needs_no_folder_best_computer")
        } else {
            tr("app.sessions_pages.needs_no_folder")
        }
    };
    let listed = move || {
        let head = label(Tr("app.sessions_pages.where_to_run"), Type::Meta)
            .font_weight(STRONG)
            .text_color(crate::ui::paint::MUTED_FG);
        let chat_shortcut = desktop.then(|| pick_keys(0));
        let just_chat = just_chat_row(chat_subtitle, folderless, chat_shortcut, choose_chat);
        let pinned_row = dynamic(move || pinned.get().map(|entry| project(signal(entry).read_only()).into_element()));
        let rows = view()
            .gap_0p5()
            .child(just_chat)
            .child(view().px_2().py_0p5().child(rule()))
            .child(each(move || recent.get(), key, move |known, _| project(known)))
            .child(pinned_row);
        listing_with(head, more, move || all() > RECENT, open_all, rows)
    };
    let listed = view().child(when(move || !recent.with(Vec::is_empty), listed));
    if panes() {
        home_around_line(tr("app.sessions_pages.what_should_we_work_on"), listed).into_element()
    } else {
        home(tr("app.sessions_pages.what_should_we_work_on"), listed).into_element()
    }
}

/// Maximum number of recently opened session feeds kept mounted (hidden) for instant tab switches.
const WARM_PANES: usize = 5;

/// Updates the stable-order `pool` and MRU `lru` queue when `active` is shown.
/// Returns `true` only when `pool` membership changed (admission or eviction), avoiding unnecessary
/// list diffing on warm switches.
pub(super) fn touch_warm_pool<T: Clone + PartialEq>(
    pool: &mut Vec<T>,
    lru: &mut Vec<T>,
    active: T,
    cap: usize,
) -> bool {
    if let Some(pos) = lru.iter().position(|item| *item == active) {
        lru.remove(pos);
    }
    lru.push(active.clone());
    if pool.contains(&active) {
        return false;
    }
    pool.push(active.clone());
    while pool.len() > cap {
        let Some(victim_idx) = lru.iter().position(|item| *item != active) else {
            break;
        };
        let victim = lru.remove(victim_idx);
        pool.retain(|item| *item != victim);
    }
    true
}

pub(super) fn pane(
    desk: Desk,
    field: LineField,
    gh: github::Open,
    rex_open: rex::Open,
    composing: Signal<bool>,
    settings_open: Open,
) -> impl IntoElement {
    #[derive(Clone, PartialEq)]
    enum Pane {
        Rex,
        Opened(Host, ShownPage),
        Welcome(&'static str),
        Start,
        Nothing(Host, Showing),
    }
    let shown = computed(move || {
        if rex_open.is_active() {
            return Pane::Rex;
        }
        let host = desk.current();
        if let Some(page) = host.shown_page() {
            return Pane::Opened(host, page);
        }
        if let Some(step) = settings::welcome_step(desk) {
            return Pane::Welcome(step);
        }
        match showing(host) {
            Showing::Sessions | Showing::Nothing if desk.has_sessions() || !desk.projects().is_empty() => Pane::Start,
            other => Pane::Nothing(host, other),
        }
    });
    let initial_pool = untracked(|| match shown.get_untracked() {
        Pane::Opened(host, page) => vec![(host, page)],
        _ => Vec::new(),
    });
    let pool: Signal<Vec<(Host, ShownPage)>> = signal(initial_pool.clone());
    let lru: Stored<Vec<(Host, ShownPage)>> = stored(initial_pool);
    effect(move || {
        let current = shown.get();
        let hosts = desk.hosts();
        untracked(|| {
            let active_opened = match &current {
                Pane::Opened(host, page) => Some((*host, page.clone())),
                _ => None,
            };
            let mut next_pool = pool.get_untracked();
            let mut changed = false;
            lru.with(|order| {
                // Drop ended/removed hosts and inactive optimistic-start placeholders (whose
                // `started_view` clears once the user navigates away, promoting to `Session(id)`).
                let keep = |(h, p): &(Host, ShownPage)| {
                    let is_active = active_opened.as_ref().is_some_and(|(ah, ap)| ah == h && ap == p);
                    if is_active {
                        return true;
                    }
                    if matches!(p, ShownPage::Started(_)) {
                        return false;
                    }
                    hosts.contains(h)
                };
                let before = next_pool.len();
                next_pool.retain(keep);
                order.retain(keep);
                if next_pool.len() != before {
                    changed = true;
                }
                if let Some(entry) = active_opened
                    && touch_warm_pool(&mut next_pool, order, entry, WARM_PANES)
                {
                    changed = true;
                }
            });
            if changed {
                pool.set(next_pool);
            }
        });
    });

    let non_opened = computed(move || match shown.get() {
        Pane::Opened(..) => None,
        other => Some(other),
    });

    let cached_sessions = each(
        move || pool.get(),
        |(host, page): &(Host, ShownPage)| page.key(*host),
        move |entry, _| {
            let (host, page) = entry.get_untracked();
            let page_match = page.clone();
            let active = computed(move || {
                shown.with(|current| matches!(current, Pane::Opened(h, p) if *h == host && *p == page_match))
            });
            PaneActive::provide(active);
            let id = page_session_id(host, page);
            view().absolute().inset(px(0.0)).style_when(move || !active.get(), |s| s.hidden()).child(focus_scope(
                NavZone::Session,
                move || active.get() && !desk.glancing() && !desk.stage().is_full(),
                false,
                None,
                move || opened(desk, host, id, field, gh),
            ))
        },
    );

    let other_pane = when(
        move || non_opened.with(Option::is_some),
        move || {
            view().absolute().inset(px(0.0)).child(dynamic(move || {
                let Some(current) = non_opened.get() else {
                    return view().into_element();
                };
                let pane_visible = move || !desk.glancing() && !desk.stage().is_full();
                untracked(|| match current {
                    Pane::Rex => focus_scope(
                        NavZone::Session,
                        move || rex_open.is_active() && pane_visible(),
                        false,
                        None,
                        move || rex::main_view(desk, rex_open),
                    ),
                    Pane::Opened(..) => view().into_element(),
                    Pane::Welcome(step) => focus_scope(NavZone::Session, pane_visible, false, None, move || {
                        settings::welcome(desk, step, settings_open)
                    }),
                    Pane::Start => focus_scope(NavZone::Session, pane_visible, false, None, move || start(desk, field)),
                    Pane::Nothing(host, other) => focus_scope(NavZone::Session, pane_visible, false, None, move || {
                        nothing(desk, host, field, composing, settings_open, other)
                    }),
                })
            }))
        },
    );

    view().flex_1().min_h(px(0.0)).relative().child(cached_sessions).child(other_pane)
}
