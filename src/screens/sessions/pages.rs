//! Session pages: the start page (recent projects and keyboard shortcuts), empty/offline/pairing
//! states, the single-column navigation stack, and the split-pane content switcher.

use crate::i18n::{Tr, tr, tr_args};
use icebow_client::Link;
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
        Showing, WhereListed, agents_quota, any_rex_shown, offline_peers_banner, on_computer, rex_filter_control,
        showing, sidebar_tab_bar,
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
        connecting_notice, home, home_around_line, just_chat_row, label, listing_with, note, notice, pairing, panes,
        path_line, picked_tile_row, project_mark, row_button, rule, search_field, stack, stacked, suggestion, waiting,
    },
};

fn back_to_list(host: Host) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    host.close_session();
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

fn stop_composing(composing: Signal<bool>) {
    if !is_desktop() {
        dismiss_keyboard();
    }
    composing.set(false);
}

/// True on a fresh desktop install before the user chooses client-only vs local host.
fn asking_mode(desk: Desk) -> bool {
    desk.prefs().local_host() == LocalHost::Ask && !desk.hosts().iter().any(Host::has_host)
}

/// Above the sessions in one column on a computer: the field, while they are searched.
fn search_head(desk: Desk, finder: ElementRef) -> impl IntoElement {
    when(
        move || desk.searching().is_some(),
        move || {
            let typed = move || desk.searching().unwrap_or_default();
            let field =
                search_field(finder, typed, move |typed| desk.set_search(Some(typed)), move || desk.set_search(None));
            view().mt_1().mb_1p5().child(field)
        },
    )
}

/// Above the sessions on a phone or a tablet: only the quiet offline-computer strip when any
/// paired peer is offline while another is connected (search and quick commands are opened by
/// pulling down on the list).
pub(super) fn quiet_head(desk: Desk, settings_open: Open) -> impl IntoElement {
    offline_peers_banner(desk, settings_open)
}

fn suggested_asks() -> [SharedString; 3] {
    [
        tr("app.sessions_pages.what_can_you_do_for_me_here"),
        tr("app.sessions_pages.find_the_largest_files_in_my_downloads_f"),
        tr("app.sessions_pages.summarise_the_pdfs_in_my_documents_folde"),
    ]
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
        button(Variant::Default, Size::Md, Tr("app.sessions_pages.add_another_computer"))
            .on_press(move || settings_open.set(Some(settings::PAIRED)))
            .nav_focus_scoped(NavZone::Session, 1, 10, true, move || {
                settings_open.set(Some(settings::PAIRED));
                true
            })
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
            let offer = move |(idx, says): (usize, SharedString)| {
                let chosen = says.clone();
                let take = move || {
                    desk.drafts().draft().set(chosen.to_string());
                    if !panes() && !is_desktop() {
                        composing.set(true);
                    }
                    field.focus();
                };
                suggestion(says).self_center().on_press(take.clone()).nav_focus_scoped(
                    NavZone::Session,
                    (idx + 1) as u8,
                    10,
                    idx == 0,
                    move || {
                        take();
                        true
                    },
                )
            };
            let tries = view().gap_2().child(suggested_asks().into_iter().enumerate().map(offer).collect::<Vec<_>>());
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
                notice(tr("app.sessions_pages.icebows_host_did_not_start"), why, again).into_element()
            }),
            None => untracked(|| {
                view().flex_1().child(waiting(tr("app.sessions_pages.starting_icebows_host"))).into_element()
            }),
        })
        .into_element(),
        Showing::Lost => notice(
            tr("app.sessions_pages.the_host_cannot_be_reached"),
            move || match host.link() {
                Link::Lost(why) => SharedString::from(why),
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
        Showing::Unpaired if asking_mode(desk) => settings::role(desk).into_element(),
        Showing::Unpaired => {
            let asking = asking_mode(desk);
            let title = if asking {
                tr("app.sessions_pages.how_will_you_use_icebow_here")
            } else {
                tr("app.sessions_pages.pair_with_your_computer")
            };
            let about = if asking {
                "Connect to a computer that already runs Icebow, or start a local host on this one. You can change \
                 this anytime in Settings \u{2192} General."
                    .to_owned()
            } else if scans() {
                format!(
                    "On the computer, open Icebow\u{2019}s Settings, then Devices, and choose Add a device. Type the \
                     code it shows, or scan it. This {} needs to be on the same Wi\u{2011}Fi.",
                    this_device()
                )
            } else {
                "On the computer, open Icebow\u{2019}s Settings, then Devices, and choose Add a device. Type the code \
                 it shows. On another network, paste its long code instead."
                    .to_owned()
            };
            let local_option = is_desktop().then(|| {
                let label = if asking {
                    tr("app.sessions_pages.start_local_host")
                } else {
                    tr("app.sessions_pages.start_local_host_instead")
                };
                let hint = if asking {
                    tr("app.sessions_pages.or_run_agents_directly_on_this_computers")
                } else {
                    tr("app.sessions_pages.you_can_also_run_a_local_host_on_this_co")
                };
                view()
                    .mt_5()
                    .pt_4()
                    .border_t(px(1.0))
                    .border_color(crate::ui::paint::BORDER)
                    .gap_2()
                    .items_start()
                    .child(note(hint))
                    .child(row_button(label, false).on_press(move || desk.set_local_host(true)).nav_focus_scoped(
                        NavZone::Session,
                        2,
                        10,
                        false,
                        move || {
                            desk.set_local_host(true);
                            true
                        },
                    ))
            });
            notice(
                title,
                SharedString::from(about),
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
    }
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

#[allow(clippy::too_many_arguments)]
pub(super) fn column(
    desk: Desk,
    field: LineField,
    finder: ElementRef,
    bars: Option<Bars>,
    gh: github::Open,
    rex_open: rex::Open,
    palette_open: palette::Open,
    composing: Signal<bool>,
    settings_open: Open,
) -> impl IntoElement {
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
                    let head = quiet_head(desk, settings_open);
                    column_list_with_pull(head, groups, folds, move || palette_open.set(Some(palette::Mode::All)))
                        .into_element()
                } else {
                    let tabs = when(
                        move || any_rex_shown(desk),
                        move || {
                            view()
                                .mt_1()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .child(view().flex_1().min_w(px(0.0)).child(sidebar_tab_bar(desk, rex_open)))
                                .child(rex_filter_control(desk, rex_open, || false))
                        },
                    );
                    let search = search_head(desk, finder);
                    let peers =
                        when(move || desk.searching().is_none(), move || offline_peers_banner(desk, settings_open));
                    let quota = when(
                        move || desk.searching().is_none() && desk.prefs().quota_strip(),
                        move || view().pb_1().child(agents_quota(desk, false)),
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
    let stage = desk.stage();
    let has_overlay = move || {
        let cur = host.get();
        palette_open.with(Option::is_some)
            || settings_open.with(Option::is_some)
            || super::pictures_host_of(desk, cur).is_some()
            || stage.is_open()
            || desk.glancing()
            || gh.is_open()
            || cur.tray().is_some()
            || cur.background().is_some()
    };
    let dismiss_overlay = move || {
        let cur = untracked(|| host.get());
        if palette_open.with_untracked(Option::is_some) {
            palette_open.set(None);
            return;
        }
        if settings_open.with_untracked(Option::is_some) {
            settings::back(settings_open);
            return;
        }
        if let Some(pictures_host) = untracked(|| super::pictures_host_of(desk, cur)) {
            pictures_host.close_pictures();
            return;
        }
        if untracked(|| stage.is_open()) {
            stage.close();
            if !is_desktop() {
                dismiss_keyboard();
            }
            return;
        }
        if untracked(|| desk.glancing()) {
            desk.set_glancing(false);
            return;
        }
        batch(|| {
            cur.close_tray();
            gh.close();
            cur.close_background();
        });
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
                    .bg(crate::ui::paint::BACKGROUND)
                    .shared_bounds(move || {
                        if !panes() && os() != nsh_core::platform::Os::Ios { hero_key.clone() } else { None }
                    })
                    .child(opened(desk, host, id, field, gh));
                let page = stacked(key, bar, move || back_to_list(host), body)
                    .pop_on_back(move || !is_desktop() && !has_overlay())
                    .on_back_press(dismiss_overlay);
                Some(if use_shared && bars.is_none() { page.animation(ScreenAnimation::Shared) } else { page })
            }
            Some(Page::Rex(key)) => {
                let bar = bars.map(Bars::rex_page);
                Some(
                    stacked(
                        key,
                        bar,
                        move || {
                            if !is_desktop() {
                                dismiss_keyboard();
                            }
                            rex_open.close();
                        },
                        rex::main_view(desk, rex_open),
                    )
                    .pop_on_back(move || !is_desktop() && !has_overlay())
                    .pop_on_swipe(move || !is_desktop() && !has_overlay() && !rex_open.has_prev_pane())
                    .on_back_press(dismiss_overlay),
                )
            }
            Some(Page::Composing) => {
                let bar = bars.map(Bars::composing);
                Some(
                    stacked("new-session", bar, move || stop_composing(composing), start(desk, field))
                        .pop_on_back(move || !is_desktop() && !has_overlay())
                        .on_back_press(dismiss_overlay),
                )
            }
            None => None,
        })
    });
    stack(stacked("under", bars.map(Bars::list), || {}, list), session)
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

fn shortcut_hint() -> SharedString {
    if os() == nsh_core::platform::Os::MacOs {
        tr("app.sessions_pages.0_for_no_project_1_to_5_picks_a_project")
    } else {
        tr("app.sessions_pages.ctrl_0_for_no_project_ctrl_1_to_ctrl_5_p")
    }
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
        let first = KeyOptions { over_focused: true.into(), ..KeyOptions::default() };
        on_key_with("mod+0", first, move |_| choose_chat());
        for at in 0..RECENT {
            on_key_with(&format!("mod+{}", at + 1), first, move |_| {
                if let Some(entry) = recent.get_untracked().get(at) {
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
        picked_tile_row(lead, move || name.get(), under, ago, move || picked.get())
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
            listed.open();
        }
    };
    let folderless = move || desk.current().chose_none();
    let chat_subtitle = move || {
        let current = desk.current();
        let multiple = desk.hosts().into_iter().filter(|h| h.has_host() || *h == current).count() > 1;
        if multiple && desk.remote_attachment_host().is_none() {
            tr("app.sessions_pages.full_agent_routes_to_the_best_computer")
        } else {
            tr("app.sessions_pages.full_agent_not_tied_to_a_folder")
        }
    };
    let listed = move || {
        let head = label(Tr("app.sessions_pages.where_to_run"), Type::Meta)
            .font_weight(STRONG)
            .text_color(crate::ui::paint::MUTED_FG);
        let chat_shortcut = desktop.then(|| if os() == nsh_core::platform::Os::MacOs { "\u{2318}0" } else { "Ctrl+0" });
        let just_chat = just_chat_row(chat_subtitle, folderless, chat_shortcut, choose_chat);
        let pinned_row = dynamic(move || pinned.get().map(|entry| project(signal(entry).read_only()).into_element()));
        let rows = view()
            .gap_0p5()
            .child(just_chat)
            .child(view().px_2().py_0p5().child(rule()))
            .child(each(move || recent.get(), key, move |known, _| project(known)))
            .child(pinned_row);
        let listed = listing_with(head, more, move || all() > RECENT, open_all, rows);
        let hint = desktop.then(|| note(shortcut_hint()).text_center().px_2p5());
        view().gap_3().child(listed).child(hint)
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
