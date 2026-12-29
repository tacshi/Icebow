//! Dedicated cloud repository picker view and fixed entry row for `WherePicker`.

use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, theme};
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args, tr_string},
    keybindings::NavZone,
    ui::{
        button::{
            NavFocusable, Size, Variant, button, focus_ring, forge_tile, glyph_tile, small_icon_button, tile_row,
        },
        icons::{Icon, icon},
        layout::keyed_search,
        motion,
        text::{STRONG, Type, label},
    },
};

pub(super) const CLOUD_SECTIONS: f32 = 360.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloudReposStatus {
    /// Target computer's Icebow does not advertise `Feature::ManagedRepos`.
    #[default]
    Unsupported,
    /// Target computer is currently offline and has no cached repositories.
    Offline,
    /// Host supports managed repositories, but no code host is connected yet.
    NoCodeHost,
    /// Host supports managed repositories and at least one code host is connected.
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRepo {
    pub key: SharedString,
    /// The computer a session on it starts on.
    pub computer: SharedString,
    pub kind: icebow_proto::ForgeKind,
    pub host: SharedString,
    pub full_name: SharedString,
    pub name: SharedString,
    pub subtitle: SharedString,
    pub description: SharedString,
    /// Already present on that computer (user folder or managed copy).
    pub local: bool,
    pub chosen: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudReposView {
    pub status: CloudReposStatus,
    /// Connected code host display names (for example `github.com`, `codeberg.org`).
    pub hosts: Vec<SharedString>,
    pub repos: Vec<CloudRepo>,
    /// Short name of the currently selected cloud repository, if any.
    pub chosen_name: Option<SharedString>,
    pub loading: bool,
    pub searching_remote: bool,
    pub error: Option<SharedString>,
}

impl CloudReposView {
    pub fn ready(&self) -> bool {
        self.status == CloudReposStatus::Ready
    }
}

#[derive(Clone)]
pub struct CloudReposPicker {
    pub state: Rc<dyn Fn() -> CloudReposView>,
    pub on_open: Rc<dyn Fn(bool)>,
    pub on_search_remote: Rc<dyn Fn(String)>,
    pub on_pick: Rc<dyn Fn(&CloudRepo)>,
    /// Opens Settings → Connectors so the person can connect a code host.
    pub on_connect: Option<Rc<dyn Fn()>>,
}

pub(super) fn matches_cloud_repo(repo: &CloudRepo, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name = repo.name.to_lowercase();
    let full = repo.full_name.to_lowercase();
    let host = repo.host.to_lowercase();
    let desc = repo.description.to_lowercase();
    trimmed.split_whitespace().all(|term| {
        let term = term.to_lowercase();
        name.contains(&term) || full.contains(&term) || host.contains(&term) || desc.contains(&term)
    })
}

/// Decides whether the dedicated Cloud repos view should trigger a debounced remote search.
/// Once at least two characters are typed, remote search fires even when partial cached matches
/// exist so older repositories outside the ~200-repo warm cache are still discoverable.
pub(super) fn should_schedule_cloud_remote_search(
    trimmed: &str,
    status: CloudReposStatus,
    has_cached: bool,
    last_searched: &str,
) -> bool {
    if trimmed.is_empty() || status != CloudReposStatus::Ready || last_searched == trimmed {
        return false;
    }
    trimmed.chars().count() >= 2 || !has_cached
}

pub(super) fn split_cloud_repos(repos: &[CloudRepo], query: &str) -> (Vec<CloudRepo>, Vec<CloudRepo>) {
    let mut remote = Vec::new();
    let mut local = Vec::new();
    for repo in repos {
        if !matches_cloud_repo(repo, query) {
            continue;
        }
        if repo.local {
            local.push(repo.clone());
        } else {
            remote.push(repo.clone());
        }
    }
    (remote, local)
}

pub(super) fn cloud_hosts_summary(hosts: &[SharedString]) -> Option<SharedString> {
    match hosts {
        [] => None,
        [one] => Some(one.clone()),
        [a, b] => Some(format!("{a} \u{00b7} {b}").into()),
        [a, b, rest @ ..] => Some(format!("{a} \u{00b7} {b} +{}", rest.len()).into()),
    }
}

fn muted(says: impl IntoReactive<SharedString>, kind: Type) -> Text {
    label(says, kind).text_color(crate::ui::paint::MUTED_FG)
}

fn rule() -> View {
    view().h(px(1.0)).mx_1p5().my_1().bg(crate::ui::paint::BORDER)
}

fn tick(ticked: impl Fn() -> bool + 'static) -> View {
    view()
        .size(px(18.0))
        .flex_shrink_0()
        .text_color(crate::ui::paint::LIVE)
        .style_when(move || !ticked(), |s| s.opacity(0.0))
        .child(icon(Icon::Check, 18.0))
}

fn cloud_entry_subtitle(view_state: &CloudReposView, folder_query: &str, several: bool, device: &str) -> SharedString {
    match view_state.status {
        CloudReposStatus::Ready => {
            let trimmed = folder_query.trim();
            if !trimmed.is_empty() {
                let matches = view_state.repos.iter().filter(|r| matches_cloud_repo(r, trimmed)).count();
                return match matches {
                    0 => tr_args("app.line_picker.search_for_query", &[("query", &trimmed)]),
                    1 => tr("app.line_picker.one_matching_repo"),
                    n => tr_args("app.line_picker.n_matching_repos", &[("count", &n)]),
                };
            }
            if let Some(chosen) = &view_state.chosen_name {
                return chosen.clone();
            }
            cloud_hosts_summary(&view_state.hosts).unwrap_or_default()
        }
        CloudReposStatus::NoCodeHost => tr("app.line_picker.connect_a_code_host_in_settings"),
        CloudReposStatus::Unsupported => {
            if several && !device.is_empty() {
                tr_args("app.line_picker.update_icebow_on_device", &[("device", &device)])
            } else {
                tr("app.line_picker.update_icebow_to_use_this")
            }
        }
        CloudReposStatus::Offline => {
            if several && !device.is_empty() {
                tr_args("app.line_picker.device_is_offline", &[("device", &device)])
            } else {
                tr("app.line_picker.computer_is_offline")
            }
        }
    }
}

/// Fixed "Browse cloud repos…" entry row pinned in `WherePicker`'s footer beside "Add a folder…".
pub(super) fn cloud_entry_row(
    cloud_view: Memo<CloudReposView>,
    folder_query: Signal<String>,
    several: impl Fn() -> bool + Copy + 'static,
    active_name: impl Fn() -> SharedString + Copy + 'static,
    on_open: impl Fn() + Copy + 'static,
) -> ButtonElement {
    let interactive =
        move || cloud_view.with(|v| matches!(v.status, CloudReposStatus::Ready | CloudReposStatus::NoCodeHost));
    let has_chosen = move || cloud_view.with(|v| v.ready() && v.chosen_name.is_some());
    let subtitle_text = move || {
        let q = folder_query.get();
        let dev = active_name();
        let many = several();
        cloud_view.with(|v| cloud_entry_subtitle(v, &q, many, &dev))
    };
    let subtitle = when(
        move || !subtitle_text().is_empty(),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(when(
                    move || has_chosen() && folder_query.with(|q| q.trim().is_empty()),
                    || view().size(px(6.0)).flex_shrink_0().rounded_full().bg(crate::ui::paint::LIVE),
                ))
                .child(muted(subtitle_text, Type::Micro).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        },
    );
    let trailing = when(interactive, || {
        view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 15.0))
    });
    let desktop = is_desktop();
    let row = tile_row(glyph_tile(Icon::Cloud), tr("app.line_picker.browse_cloud_repos"), subtitle, trailing)
        .test_id("where-cloud-repos")
        .disabled(move || !interactive())
        .style_when(move || !interactive(), |s| s.opacity(0.6))
        .style_when(has_chosen, |s| s.bg(|| theme().muted.opacity(0.55)))
        .accessibility_label(move || {
            let base = tr_string("app.line_picker.browse_cloud_repos");
            let sub = subtitle_text();
            Some(if sub.is_empty() { SharedString::from(base) } else { SharedString::from(format!("{base}, {sub}")) })
        })
        .on_press(on_open)
        .nav_focus_in_trap(195, 10, false, move || {
            if interactive() {
                on_open();
                true
            } else {
                false
            }
        });
    if desktop { row } else { row.min_h(px(room::touch_target())) }
}

fn cloud_repo_row(
    repo: ReadSignal<CloudRepo>,
    focused: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&CloudRepo) + Copy + 'static,
) -> View {
    let reach = element_ref();
    effect(move || {
        if focused() {
            reach.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(false));
        }
    });
    let name = move || repo.with(|r| r.name.clone());
    let subtitle = move || repo.with(|r| r.subtitle.clone());
    let chosen = move || repo.with(|r| r.chosen);
    let kind = repo.with_untracked(|r| r.kind);
    let pick_press = move || {
        let item = repo.get_untracked();
        on_pick(&item);
    };
    let desktop = is_desktop();
    let row = tile_row(forge_tile(kind), name, muted(subtitle, Type::Micro).number_of_lines(1), tick(chosen))
        .selected(chosen)
        .accessibility_label(move || {
            let item = repo.get();
            let state = if item.chosen { ", chosen" } else { "" };
            let local = if item.local { ", local" } else { "" };
            Some(SharedString::from(format!("{}, {}{local}{state}", item.name, item.subtitle)))
        })
        .on_press(pick_press)
        .nav_focus_in_trap(30, 10, false, move || {
            pick_press();
            true
        });
    let row = if desktop { row } else { row.min_h(px(room::touch_target())) };
    view()
        .element_ref(&reach)
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(move || !focused() && chosen(), |s| s.bg(|| theme().muted.opacity(0.55)))
        .style_when(focused, |s| s.bg(crate::ui::paint::SELECTION))
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .child(row)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn cloud_repos_view(
    cloud: Stored<Option<CloudReposPicker>>,
    cloud_view: Memo<CloudReposView>,
    cloud_query: Signal<String>,
    cloud_highlighted: Signal<usize>,
    cloud_navigated: Signal<bool>,
    last_remote_query: Stored<String>,
    several: impl Fn() -> bool + Copy + 'static,
    active_name: impl Fn() -> SharedString + Copy + 'static,
    on_back: impl Fn() + Copy + 'static,
    on_close: impl Fn() + Copy + 'static,
    on_escape_handled: impl Fn() + Copy + 'static,
) -> View {
    let split = computed(move || {
        let q = cloud_query.get();
        cloud_view.with(|v| if v.ready() { split_cloud_repos(&v.repos, &q) } else { (Vec::new(), Vec::new()) })
    });
    let remote_repos = move || split.with(|(remote, _)| remote.clone());
    let local_repos = move || split.with(|(_, local)| local.clone());
    let remote_len = move || split.with(|(remote, _)| remote.len());
    let total_len = move || split.with(|(remote, local)| remote.len() + local.len());
    let searching = move || !cloud_query.with(String::is_empty);
    let show_highlight = move || searching() || cloud_navigated.get();

    let clear_search = move || {
        cloud_query.set(String::new());
        cloud_highlighted.set(0);
        cloud_navigated.set(false);
    };
    let refresh = move || {
        last_remote_query.with(String::clear);
        if let Some(on_open) = cloud.with(|c| c.as_ref().map(|p| p.on_open.clone())) {
            on_open(true);
        }
    };
    let connect = move || {
        if let Some(on_connect) = cloud.with(|c| c.as_ref().and_then(|p| p.on_connect.clone())) {
            on_close();
            on_connect();
        }
    };
    let pick_repo = move |repo: &CloudRepo| {
        if let Some(on_pick) = cloud.with(|c| c.as_ref().map(|p| p.on_pick.clone())) {
            on_pick(repo);
        }
        on_close();
    };

    let on_key = move |key: &str| match key {
        "ArrowDown" | "ArrowUp" => {
            let len = total_len();
            if len == 0 {
                return;
            }
            let at = cloud_highlighted.get_untracked();
            let to = match (show_highlight(), key) {
                (false, _) => 0,
                (true, "ArrowDown") => (at + 1).min(len - 1),
                (true, _) => at.saturating_sub(1),
            };
            cloud_highlighted.set(to);
            cloud_navigated.set(true);
        }
        "Enter" if show_highlight() => {
            let at = cloud_highlighted.get_untracked();
            let picked = split.with_untracked(|(remote, local)| remote.iter().chain(local).nth(at).cloned());
            if let Some(repo) = picked {
                pick_repo(&repo);
            }
        }
        "Escape" => {
            if searching() {
                clear_search();
            } else {
                on_back();
            }
            on_escape_handled();
        }
        _ => {}
    };

    let desktop = is_desktop();
    let back = nsh_base::button()
        .test_id("where-cloud-back")
        .flex_row()
        .items_center()
        .gap_1()
        .px_1p5()
        .py_1()
        .when(!desktop, |b| b.min_h(px(room::touch_target())))
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .focus_visible(focus_ring)
        .accessibility_label(tr("app.line_picker.back_to_folders"))
        .on_press(on_back)
        .nav_focus_scoped(NavZone::Session, 0, 0, false, move || {
            on_back();
            true
        })
        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronLeft, 15.0)))
        .child(label(Tr("app.line_picker.cloud_repos"), Type::Step).font_weight(STRONG));

    let refresh_btn = when(
        move || cloud_view.with(CloudReposView::ready),
        move || {
            let busy = move || cloud_view.with(|v| v.loading || v.searching_remote);
            small_icon_button(Icon::Refresh, || tr("app.line_picker.refresh_code_host_repositories"))
                .test_id("where-cloud-refresh")
                .disabled(busy)
                .style_when(busy, |s| s.opacity(0.45))
                .on_press(refresh)
                .nav_focus_in_trap(0, 10, false, move || {
                    if !busy() {
                        refresh();
                    }
                    true
                })
        },
    );

    let header = view().flex_row().items_center().justify_between().gap_1().child(back).child(refresh_btn);

    let body = dynamic(move || {
        let status = cloud_view.with(|v| v.status);
        match status {
            CloudReposStatus::NoCodeHost => {
                let has_connect = cloud.with(|c| c.as_ref().and_then(|p| p.on_connect.as_ref()).is_some());
                let btn_size = if desktop { Size::Sm } else { Size::Md };
                view()
                    .child(rule())
                    .child(
                        view()
                            .px_2()
                            .py_3()
                            .gap_2p5()
                            .child(view().flex_row().items_center().gap_2().child(glyph_tile(Icon::Plug)).child(
                                label(Tr("app.line_picker.no_code_host_connected"), Type::Step).font_weight(STRONG),
                            ))
                            .child(muted(tr("app.line_picker.connect_code_host_hint"), Type::Meta).text_pretty())
                            .child(has_connect.then(|| {
                                view().pt_0p5().child(
                                    button(Variant::Primary, btn_size, Tr("app.line_picker.connect_a_code_host"))
                                        .test_id("where-cloud-connect")
                                        .on_press(connect)
                                        .nav_focus_in_trap(10, 0, true, move || {
                                            connect();
                                            true
                                        }),
                                )
                            })),
                    )
                    .into_element()
            }
            CloudReposStatus::Unsupported => {
                let msg = move || {
                    let dev = active_name();
                    if several() && !dev.is_empty() {
                        tr_args("app.line_picker.update_icebow_on_device_cloud", &[("device", &dev)])
                    } else {
                        tr("app.line_picker.update_icebow_cloud")
                    }
                };
                view().child(rule()).child(muted(msg, Type::Step).px_2().py_3().text_pretty()).into_element()
            }
            CloudReposStatus::Offline => {
                let msg = move || {
                    let dev = active_name();
                    if several() && !dev.is_empty() {
                        tr_args("app.line_picker.device_offline_cloud", &[("device", &dev)])
                    } else {
                        tr("app.line_picker.computer_offline_cloud")
                    }
                };
                view().child(rule()).child(muted(msg, Type::Step).px_2().py_3().text_pretty()).into_element()
            }
            CloudReposStatus::Ready => {
                let search_bar = {
                    let typed = move || cloud_query.get();
                    let on_type = move |text: String| {
                        cloud_query.set(text);
                        cloud_highlighted.set(0);
                    };
                    view().mx_1().mb_1().child(keyed_search(
                        element_ref(),
                        Tr("app.line_picker.search_repositories"),
                        typed,
                        on_type,
                        clear_search,
                        on_key,
                        desktop,
                    ))
                };

                let status_strip = dynamic(move || {
                    let view_state = cloud_view.get();
                    if let Some(err) = view_state.error {
                        let has_connect = cloud.with(|c| c.as_ref().and_then(|p| p.on_connect.as_ref()).is_some());
                        return view()
                            .mx_1()
                            .mb_1()
                            .px_2()
                            .py_1p5()
                            .gap_1p5()
                            .rounded(crate::ui::paint::CORNER_SM)
                            .bg(|| theme().muted.opacity(0.65))
                            .child(label(err, Type::Micro).text_color(crate::ui::paint::DESTRUCTIVE).text_pretty())
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        button(Variant::Soft, Size::Sm, Tr("common.retry"))
                                            .test_id("where-cloud-retry")
                                            .on_press(refresh),
                                    )
                                    .child(has_connect.then(|| {
                                        button(Variant::Ghost, Size::Sm, Tr("settings.nav.connectors"))
                                            .on_press(connect)
                                    })),
                            )
                            .into_element();
                    }
                    if view_state.searching_remote {
                        return muted(tr("app.line_picker.searching_code_hosts"), Type::Micro)
                            .px_2()
                            .pb_1()
                            .into_element();
                    }
                    if view_state.loading && !view_state.repos.is_empty() {
                        return muted(tr("app.line_picker.refreshing_repositories"), Type::Micro)
                            .px_2()
                            .pb_1()
                            .into_element();
                    }
                    view().into_element()
                });

                let remote_list = each(
                    remote_repos,
                    |repo: &CloudRepo| repo.key.clone(),
                    move |repo: ReadSignal<CloudRepo>, at: ReadSignal<usize>| {
                        let focused = move || show_highlight() && cloud_highlighted.get() == at.get();
                        cloud_repo_row(repo, focused, pick_repo)
                    },
                );

                let local_section = when(
                    move || split.with(|(_, local)| !local.is_empty()),
                    move || {
                        let local_heading = move || {
                            let dev = active_name();
                            if several() && !dev.is_empty() {
                                tr_args("app.line_picker.already_on_device", &[("device", &dev)])
                            } else {
                                tr("app.line_picker.already_on_this_computer")
                            }
                        };
                        view()
                            .gap_0p5()
                            .child(when(move || remote_len() > 0, rule))
                            .child(
                                muted(local_heading, Type::Micro)
                                    .font_weight(STRONG)
                                    .role(AccessibilityRole::Header)
                                    .px_1p5()
                                    .py_0p5(),
                            )
                            .child(each(
                                local_repos,
                                |repo: &CloudRepo| repo.key.clone(),
                                move |repo: ReadSignal<CloudRepo>, at: ReadSignal<usize>| {
                                    let focused =
                                        move || show_highlight() && cloud_highlighted.get() == remote_len() + at.get();
                                    cloud_repo_row(repo, focused, pick_repo)
                                },
                            ))
                    },
                );

                let loading_empty = when(
                    move || cloud_view.with(|v| v.loading && v.repos.is_empty()),
                    || muted(tr("app.line_picker.looking_up_repositories"), Type::Step).px_2().py_2(),
                );

                let empty = when(
                    move || {
                        total_len() == 0 && !cloud_view.with(|v| v.loading || v.searching_remote || v.error.is_some())
                    },
                    move || {
                        let says = move || {
                            if searching() {
                                tr("app.line_picker.no_matching_repositories")
                            } else {
                                tr("app.line_picker.no_cloud_repos_yet")
                            }
                        };
                        view().px_2().py_2().gap_2().child(muted(says, Type::Step).text_pretty()).child(when(
                            move || !searching(),
                            move || {
                                view().child(button(Variant::Soft, Size::Sm, Tr("common.refresh")).on_press(refresh))
                            },
                        ))
                    },
                );

                view()
                    .gap_0p5()
                    .child(search_bar)
                    .child(status_strip)
                    .child(scroll().max_h(px(CLOUD_SECTIONS)).label(Tr("app.line_picker.cloud_repos")).child(
                        view().gap_0p5().child(loading_empty).child(empty).child(remote_list).child(local_section),
                    ))
                    .into_element()
            }
        }
    });

    view().gap_0p5().child(header).child(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        line::{Computer, Place, WherePicker},
        settings::projects::FolderBrowser,
    };

    fn sample_cloud_repos() -> Vec<CloudRepo> {
        vec![
            CloudRepo {
                key: "github.com/acme/billing".into(),
                computer: SharedString::default(),
                kind: icebow_proto::ForgeKind::GitHub,
                host: "github.com".into(),
                full_name: "acme/billing".into(),
                name: "billing".into(),
                subtitle: "acme \u{00b7} github.com".into(),
                description: "Invoice and billing service".into(),
                local: false,
                chosen: false,
            },
            CloudRepo {
                key: "codeberg.org/rocky/notes".into(),
                computer: SharedString::default(),
                kind: icebow_proto::ForgeKind::Codeberg,
                host: "codeberg.org".into(),
                full_name: "rocky/notes".into(),
                name: "notes".into(),
                subtitle: "rocky \u{00b7} codeberg.org".into(),
                description: "Engineering handbook".into(),
                local: false,
                chosen: false,
            },
            CloudRepo {
                key: "github.com/tacshi/icebow".into(),
                computer: SharedString::default(),
                kind: icebow_proto::ForgeKind::GitHub,
                host: "github.com".into(),
                full_name: "tacshi/Icebow".into(),
                name: "Icebow".into(),
                subtitle: "tacshi \u{00b7} github.com".into(),
                description: "AI agent workspace".into(),
                local: true,
                chosen: true,
            },
        ]
    }

    fn many_local_places(count: usize) -> Vec<Place> {
        (0..count)
            .map(|i| Place {
                key: format!("p{i}").into(),
                name: if i == 0 { "Icebow".into() } else { format!("Project-{i:02}").into() },
                path: format!("C:/Code/Project-{i:02}").into(),
                repository: true,
                chosen: i == 0,
            })
            .collect()
    }

    #[component]
    fn CloudPickerBench() -> impl IntoElement {
        let computers = signal(vec![
            Computer {
                key: "pc".into(),
                name: "ROCKYPC".into(),
                here: true,
                says: "Connected".into(),
                match_note: None,
                chosen: true,
                browsed: false,
                places: many_local_places(20),
            },
            Computer {
                key: "mac".into(),
                name: "This Mac".into(),
                here: true,
                says: "".into(),
                match_note: None,
                chosen: false,
                browsed: true,
                places: vec![],
            },
        ]);
        let listed = signal(false);
        let cloud_state = signal(CloudReposView {
            status: CloudReposStatus::Ready,
            hosts: vec!["github.com".into(), "codeberg.org".into()],
            repos: sample_cloud_repos(),
            chosen_name: None,
            loading: false,
            searching_remote: false,
            error: None,
        });
        let picked = signal(String::new());
        let refreshed = signal(0_u32);
        let connected_clicks = signal(0_u32);

        let content = move || {
            let trigger = nsh_base::button().test_id("open-where").child(text(move || {
                SharedString::from(format!(
                    "Picked:[{}] Refreshes:{} Connects:{}",
                    picked.get(),
                    refreshed.get(),
                    connected_clicks.get()
                ))
            }));
            let picker = WherePicker {
                computers: move || computers.get(),
                on_choose: |_: &SharedString| {},
                on_pick: |_: &SharedString, _: &SharedString| {},
                on_toggle: |_: &SharedString, _: &SharedString| {},
                on_chat: || {},
                on_add: || {},
                browser: FolderBrowser {
                    listing: || None,
                    on_open: |_: Option<SharedString>| {},
                    on_take: |_: SharedString| {},
                },
                listed,
                all_devices: None,
                cloud: Some(CloudReposPicker {
                    state: Rc::new(move || cloud_state.get()),
                    on_open: Rc::new(move |force| {
                        if force {
                            refreshed.update(|n| *n += 1);
                            cloud_state.update(|v| v.error = None);
                        }
                    }),
                    on_search_remote: Rc::new(|_| {}),
                    on_pick: Rc::new(move |repo: &CloudRepo| {
                        picked.set(repo.full_name.to_string());
                        cloud_state.update(|v| {
                            v.chosen_name = (!repo.local).then(|| repo.name.clone());
                            for r in &mut v.repos {
                                r.chosen = r.key == repo.key;
                            }
                        });
                    }),
                    on_connect: Some(Rc::new(move || {
                        connected_clicks.update(|n| *n += 1);
                    })),
                }),
            };
            let controls = view()
                .flex_row()
                .gap_2()
                .child(
                    nsh_base::button()
                        .test_id("set-no-code-host")
                        .on_press(move || {
                            cloud_state.set(CloudReposView {
                                status: CloudReposStatus::NoCodeHost,
                                ..CloudReposView::default()
                            });
                        })
                        .child(text("NoHost")),
                )
                .child(
                    nsh_base::button()
                        .test_id("set-unsupported")
                        .on_press(move || {
                            cloud_state.set(CloudReposView {
                                status: CloudReposStatus::Unsupported,
                                ..CloudReposView::default()
                            });
                        })
                        .child(text("OldHost")),
                )
                .child(
                    nsh_base::button()
                        .test_id("set-error")
                        .on_press(move || {
                            cloud_state.update(|v| {
                                v.status = CloudReposStatus::Ready;
                                v.error = Some("Token expired".into());
                            });
                        })
                        .child(text("Err")),
                );
            view().size_full().p_6().gap_4().items_start().justify_end().child(controls).child(picker.build(trigger))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(content).into_element()
        } else {
            content().into_element()
        }
    }

    fn start_bench(os: nsh_core::platform::Os, width: f32, height: f32) -> nsh_testing::Headless {
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<CloudPickerBench>());
        config.environment.os = os;
        config.viewport = nsh_core::Size { width: px(width), height: px(height) };
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("id:open-where").unwrap();
        app
    }

    #[test]
    fn cloud_picker_entry_stays_visible_with_long_folder_list_and_supports_keyboard_flow() {
        let mut app = start_bench(nsh_core::platform::Os::MacOs, 800.0, 640.0);
        app.press("id:open-where").unwrap();

        // Fixed Browse cloud repos row is visible without scrolling even with 20 local folders,
        // and no redundant inline Code hosts section appears in the folder list.
        app.wait_for("id:where-cloud-repos").unwrap();
        app.wait_for("text:github.com \u{00b7} codeberg.org").unwrap();
        assert_eq!(app.screen().count("text:Code hosts").unwrap(), 0);

        // Open dedicated Cloud repos view: uncloned repos appear first, already-local repos under
        // "Already on ROCKYPC".
        app.press("id:where-cloud-repos").unwrap();
        app.wait_for("id:where-cloud-back").unwrap();
        app.wait_for("id:where-cloud-refresh").unwrap();
        app.wait_for("label:billing, acme \u{00b7} github.com").unwrap();
        app.wait_for("text:Already on ROCKYPC").unwrap();
        app.wait_for("label:Icebow, tacshi \u{00b7} github.com, local, chosen").unwrap();

        // Refresh button invokes on_open(true).
        app.press("id:where-cloud-refresh").unwrap();
        app.wait_for("text:Picked:[] Refreshes:1 Connects:0").unwrap();

        // Searching filters by description and Escape clears search first, then second Escape
        // returns to Folders while keeping the popover open.
        app.type_text("label:Search repositories", "handbook").unwrap();
        app.wait_for("label:notes, rocky \u{00b7} codeberg.org").unwrap();
        assert_eq!(app.screen().count("label:billing, acme \u{00b7} github.com").unwrap(), 0);

        app.press_key("escape").unwrap();
        app.wait_for("label:billing, acme \u{00b7} github.com").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("id:where-cloud-repos").unwrap();

        // Typing a non-local repo query in Folders updates the Browse cloud repos subtitle and
        // carries the query straight into Cloud repos on click, where Enter picks it and closes.
        app.type_text("label:Search folders", "billing").unwrap();
        app.wait_for("text:1 match").unwrap();
        app.press("id:where-cloud-repos").unwrap();
        app.wait_for("label:billing, acme \u{00b7} github.com").unwrap();
        app.submit("label:Search repositories").unwrap();
        app.wait_for("text:Picked:[acme/billing] Refreshes:1 Connects:0").unwrap();
        app.wait_for_gone("id:where-cloud-back", std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn cloud_picker_handles_no_code_host_unsupported_and_error_states() {
        let mut app = start_bench(nsh_core::platform::Os::MacOs, 800.0, 640.0);

        // No code host connected: row remains visible and leads to Connect a code host.
        app.press("id:set-no-code-host").unwrap();
        app.press("id:open-where").unwrap();
        app.wait_for("id:where-cloud-repos").unwrap();
        app.wait_for("text:Connect a code host in Settings").unwrap();
        app.press("id:where-cloud-repos").unwrap();
        app.wait_for("text:No code host connected").unwrap();
        app.wait_for("id:where-cloud-connect").unwrap();
        app.press("id:where-cloud-connect").unwrap();
        app.wait_for("text:Picked:[] Refreshes:0 Connects:1").unwrap();
        app.wait_for_gone("id:where-cloud-connect", std::time::Duration::from_secs(2)).unwrap();

        // Unsupported host: row explains briefly and stays disabled.
        app.press("id:set-unsupported").unwrap();
        app.press("id:open-where").unwrap();
        app.wait_for("id:where-cloud-repos").unwrap();
        app.wait_for("text:Update Icebow on ROCKYPC").unwrap();
        assert!(app.press("id:where-cloud-repos").unwrap_err().contains("is disabled"));
        assert_eq!(app.screen().count("id:where-cloud-back").unwrap(), 0);
        app.press("id:open-where").unwrap();

        // Error state inside Cloud repos view exposes Retry.
        app.press("id:set-error").unwrap();
        app.press("id:open-where").unwrap();
        app.press("id:where-cloud-repos").unwrap();
        app.wait_for("text:Token expired").unwrap();
        app.wait_for("id:where-cloud-retry").unwrap();
        app.press("id:where-cloud-retry").unwrap();
        app.wait_for("text:Picked:[] Refreshes:1 Connects:1").unwrap();
    }

    #[test]
    fn cloud_picker_works_in_mobile_sheet() {
        let mut app = start_bench(nsh_core::platform::Os::Ios, 390.0, 844.0);
        app.press("id:open-where").unwrap();
        app.wait_for("id:done-choosing").unwrap();
        app.wait_for("id:where-cloud-repos").unwrap();

        app.press("id:where-cloud-repos").unwrap();
        app.wait_for("id:where-cloud-back").unwrap();
        app.wait_for("label:billing, acme \u{00b7} github.com").unwrap();

        // Back returns to folders inside the same sheet.
        app.press("id:where-cloud-back").unwrap();
        app.wait_for("id:where-cloud-repos").unwrap();

        // Picking a cloud repo closes the sheet.
        app.press("id:where-cloud-repos").unwrap();
        app.press("label:notes, rocky \u{00b7} codeberg.org").unwrap();
        app.wait_for("text:Picked:[rocky/notes] Refreshes:0 Connects:0").unwrap();
        app.wait_for_gone("id:done-choosing", std::time::Duration::from_secs(2)).unwrap();
    }
}
