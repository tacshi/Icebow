//! Project GitHub browser and in-app Pull Request / Issue detail view with built-in Action Intents
//! (*Work on issue*, *Brainstorm / Plan*, *Review PR*, *Carry on / Fix*, *Resolve conflicts*,
//! `expectedHeadSha`-verified *Merge PR*, and, once merged, *Delete branch* and *Revert*).

use crate::i18n::tr_string;
use crate::i18n::{Tr, tr, tr_args};
use std::rc::Rc;

use icebow_proto::{CheckRollup, GitHubKind, Mergeability, ProjectId, PullSummary, ReviewDecision};
use nsh_base::theme;
use nsh_core::{
    element::{LinkedSignal, linked_signal},
    prelude::*,
};

use crate::{
    host::Host,
    keybindings::{NavZone, focus_scope},
    timeline,
    ui::{
        BarButton, GH_READING, GitHubTone, Icon, NavFocusable, PageBar, Pick, PickStyle, SegmentedStyle, Size,
        SwipeRule, Type, Variant, button, for_form, gh_badge, gh_item_row, gh_meta_pill, gh_search_input, glides,
        label, note, panes, pick as pick_one, result_frame_with, result_sheet_stack, segmented, sheet_page_body,
        small_icon_button, stacked, swipe_committed, swipe_spring,
    },
};

mod detail;
mod markdown;
mod offer;
mod pulls;
mod state;
mod surface;
mod team;

pub(super) use offer::offer_banner;
#[cfg(test)]
pub(super) use pulls::tests as pulls_tests;
pub(super) use pulls::{
    disambiguated_repo_name, distinct_repo_slugs, pr_dedup_key, pr_label_prefix, pr_matches_link, primary_pull_request,
    pull_request_chip_state, pull_requests, running_checks,
};
pub(super) use state::{
    DetailMode, Open, cached_detail, close, open_default, open_link, parse_github_repo_slug, toggle_auto_wake,
};
pub(in crate::screens) use surface::GitHubSurface;
pub(super) use team::{pull_chips as team_pull_chips, pulls_of as team_pulls_of, under_line as team_pulls_under_line};

use detail::{empty_state, issue_tone, item_detail_view, pr_glyph_tone, quiet};
use state::browsable_projects;

pub(super) fn browser_title() -> SharedString {
    tr("palette.cmd.github.title")
}

const READING: f32 = GH_READING;
/// How wide the list is beside the one picked from it.
const LIST: f32 = 340.0;

/// The project GitHub overlay: lists PRs & Issues, of one project or all of them, and shows the
/// one picked in-app with Action Intents, beside the list where there is room, else instead of it.
/// Its frame is made once, as it opens, and what it shows changes inside it: a frame made again
/// would open again, fading in over the sessions under it.
pub(super) fn screen(host: Host, open: Open) -> impl IntoElement {
    when(
        move || open.is_open(),
        move || {
            let empty = computed(move || open.is_empty());
            if !is_desktop() {
                return touch_sheet(host, open, empty).into_element();
            }
            focus_scope(
                NavZone::Session,
                move || open.is_open(),
                true,
                Some(Rc::new(move || {
                    open.back(host);
                    true
                })),
                move || {
                    let middle = dynamic(move || {
                        (heads_in_bar() && !empty.get()).then(|| untracked(|| heads(host, open, false)))
                    });
                    let tools = dynamic(move || {
                        (!empty.get()).then(|| {
                            small_icon_button(Icon::Refresh, || tr("app.screens_github.refresh_github"))
                                .on_press(move || open.refresh(host))
                                .nav_focus_in_trap(0, 800, false, move || {
                                    open.refresh(host);
                                    true
                                })
                        })
                    });
                    let body = dynamic(move || {
                        if empty.get() {
                            return untracked(no_repositories).into_element();
                        }
                        untracked(|| {
                            for_form(move || {
                                if panes() {
                                    side_by_side(host, open).into_element()
                                } else {
                                    one_at_a_time(host, open)
                                }
                            })
                            .into_element()
                        })
                    });
                    result_frame_with(
                        Icon::PullRequest,
                        browser_title,
                        SharedString::default(),
                        Some(middle),
                        move || open.back(host),
                        tools,
                        Vec::new(),
                        body,
                    )
                },
            )
        },
    )
}

fn no_repositories() -> View {
    view().flex_1().items_center().justify_center().px_6().child(
        label(Tr("app.screens_github.no_github_repositories_in_this_hosts_pro"), Type::Meta)
            .text_pretty()
            .text_color(|| theme().muted_foreground),
    )
}

fn needs_github_sign_in(host: Host, open: Open) -> bool {
    host.github_signed_in() == Some(false)
        && open.project().map_or_else(|| browsable_projects(host).is_empty(), |id| state::is_on_github(host, &id))
}

/// Shown in place of the list when this computer's GitHub connector is signed out, instead of the
/// sign-in hint `gh` itself prints: a button straight to GitHub's sign-in in Settings → Connectors.
fn not_connected(open: Open) -> AnyElement {
    let connect = button(Variant::Primary, Size::Md, Tr("app.screens_github.connect_github"))
        .test_id("github-connect")
        .on_press(move || open.connect_github())
        .nav_focus_in_scope(2, 10, true, move || {
            open.connect_github();
            true
        });
    empty_state(
        Icon::PullRequest,
        tr("app.screens_github.github_isnt_connected"),
        tr("app.screens_github.sign_in_to_github_on_this_computer_to_se"),
        Some(connect.into_element()),
    )
}

/// The list of pull requests or issues browsed, its filter and state above it. Its rows show which one is
/// picked; a `chevron` on each says it opens instead of the list (no room beside it).
fn list_pane(host: Host, open: Open, chevron: bool) -> View {
    let query = signal(untracked(|| open.query()));
    let kind = computed(move || open.kind());
    let all = computed(move || open.is_all_projects());

    let state_toggle = segmented(
        "app.screens_github.item_state",
        SegmentedStyle::Standard,
        vec![("open", None, crate::i18n::Tr("github.state.open")), ("all", None, crate::i18n::Tr("palette.scope.all"))],
        move || if open.is_all_states() { "all" } else { "open" },
        move |picked| open.set_state_and_query(host, picked, query.get_untracked()),
    );
    let search = gh_search_input(
        move || query.get(),
        tr_string("app.screens_github.filter"),
        move |text| query.set(text),
        move || open.set_query(host, query.get_untracked()),
        move || {
            query.set(String::new());
            open.clear_query(host);
        },
    );
    let controls = view()
        .flex_shrink_0()
        .px_3()
        .py_2p5()
        .gap_2()
        .border_b_1()
        .border_color(|| theme().border)
        .child((!heads_in_bar()).then(|| heads(host, open, true)))
        .child(
            view().flex_row().items_center().gap_2().child(search).child(view().flex_shrink_0().child(state_toggle)),
        );

    let listed = computed(move || host.github().with(|g| (g.list.clone(), g.list_loading, g.list_error.clone())));
    let signed_out = computed(move || needs_github_sign_in(host, open));
    let items = dynamic(move || {
        let (list, loading, list_error) = listed.get();
        let kind = kind.get();
        let all = all.get();
        if loading && list.is_none() {
            return quiet(tr("app.screens_github.loading_from_github"));
        }
        let Some(list) = list else {
            if signed_out.get() {
                return not_connected(open);
            }
            if let Some(why) = list_error.filter(|w| !w.trim().is_empty()) {
                return view()
                    .flex_1()
                    .py_6()
                    .px_6()
                    .items_center()
                    .justify_center()
                    .child(label(why, Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground))
                    .into_element();
            }
            return quiet(tr("app.screens_github.could_not_load_github_items"));
        };
        let quota_note = (!list.note.is_empty()).then(|| {
            let text = SharedString::from(list.note.clone());
            note(move || text.clone())
        });
        let now_ms = host.now_ms();
        let names: Vec<(ProjectId, String)> =
            untracked(|| browsable_projects(host)).into_iter().map(|p| (p.id, p.name)).collect();
        let shown = untracked(|| open.project());
        let where_of = move |listed: &Option<ProjectId>| listed.clone().or_else(|| shown.clone());
        let named = move |project: &Option<ProjectId>| {
            let project = project.as_ref()?;
            all.then(|| names.iter().find(|(id, _)| id == project).map(|(_, name)| name.clone()))?
        };
        let is_picked = move |project: Option<ProjectId>, number: u64| {
            let picked = computed(move || open.is_picked(project.as_ref(), kind, number));
            move || picked.get()
        };
        let rows: Vec<AnyElement> = if kind == GitHubKind::Issue {
            list.issues
                .into_iter()
                .map(|issue| {
                    let number = issue.number;
                    let project = where_of(&issue.project);
                    let age =
                        if issue.updated_ms > 0 { timeline::brief(now_ms, issue.updated_ms) } else { String::new() };
                    let mut parts: Vec<String> = named(&project).into_iter().collect();
                    if !issue.author.is_empty() {
                        parts.push(format!("@{}", issue.author));
                    }
                    if issue.comment_count > 0 {
                        parts.push(format!("{} comments", issue.comment_count));
                    }
                    let mut pills: Vec<View> =
                        issue.linked_sessions.iter().map(|s| gh_meta_pill(s.0.clone())).collect();
                    pills.extend(issue.labels.iter().take(2).cloned().map(gh_meta_pill));
                    let spoken = tr_args(
                        "app.screens_github.issue_number_title",
                        &[("number", &issue.number), ("title", &issue.title)],
                    );
                    let selected = is_picked(project.clone(), number);
                    gh_item_row(
                        Icon::Issue,
                        issue_tone(&issue.state),
                        number,
                        issue.title.into(),
                        age.into(),
                        parts.join(" \u{b7} ").into(),
                        pills,
                        spoken,
                        selected,
                        chevron,
                        move || open.pick_row(host, project.clone(), GitHubKind::Issue, number),
                    )
                    .into_element()
                })
                .collect()
        } else {
            list.pulls
                .into_iter()
                .map(|pull| {
                    let number = pull.number;
                    let project = where_of(&pull.project);
                    let (glyph, tone) = pr_glyph_tone(&pull.state, pull.draft);
                    let age =
                        if pull.updated_ms > 0 { timeline::brief(now_ms, pull.updated_ms) } else { String::new() };
                    let mut parts: Vec<String> = named(&project).into_iter().collect();
                    if !pull.author.is_empty() {
                        parts.push(format!("@{}", pull.author));
                    }
                    if !pull.head_branch.is_empty() {
                        parts.push(pull.head_branch.clone());
                    }
                    let spoken = tr_args(
                        "app.screens_github.pull_request_number_title",
                        &[("number", &pull.number), ("title", &pull.title)],
                    );
                    let pills = pull_pills(&pull);
                    let selected = is_picked(project.clone(), number);
                    gh_item_row(
                        glyph,
                        tone,
                        number,
                        pull.title.into(),
                        age.into(),
                        parts.join(" \u{b7} ").into(),
                        pills,
                        spoken,
                        selected,
                        chevron,
                        move || open.pick_row(host, project.clone(), GitHubKind::PullRequest, number),
                    )
                    .into_element()
                })
                .collect()
        };
        if rows.is_empty() {
            let none = if kind == GitHubKind::Issue {
                tr("app.screens_github.no_matching_issues")
            } else {
                tr("app.screens_github.no_matching_pull_requests")
            };
            return view().w_full().min_w(px(0.0)).gap_3().child(quota_note).child(quiet(none)).into_element();
        }
        view().w_full().min_w(px(0.0)).gap_1().child(quota_note).children(rows).into_element()
    });

    let rows = scroll()
        .flex_1()
        .min_h(px(0.0))
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .child(view().w_full().max_w(px(READING)).self_center().px_2().py_2().child(items));
    view().flex_1().min_h(px(0.0)).child(controls).child(rows)
}

/// What a listed pull request is besides its title: its sessions, a draft or a fork, whether it
/// conflicts, how its checks and reviews stand.
fn pull_pills(pull: &PullSummary) -> Vec<View> {
    let mut pills: Vec<View> = pull.linked_sessions.iter().map(|s| gh_meta_pill(s.0.clone())).collect();
    if pull.draft {
        pills.push(gh_meta_pill(tr("app.github_detail.draft")));
    }
    if pull.fork {
        pills.push(gh_meta_pill(tr("app.screens_github.fork")));
    }
    if pull.mergeable == Mergeability::Conflicting && pull.state.eq_ignore_ascii_case("open") {
        pills.push(gh_badge(Icon::Conflict, tr("app.screens_github.conflicts"), GitHubTone::Danger));
    }
    match pull.checks {
        CheckRollup::Failed => {
            pills.push(gh_badge(Icon::Conflict, tr("app.screens_github.checks_failed"), GitHubTone::Danger))
        }
        CheckRollup::Pending => pills.push(gh_badge(Icon::Arc, tr("common.running"), GitHubTone::Warning)),
        CheckRollup::AwaitingApproval => {
            pills.push(gh_badge(Icon::Eye, tr("app.screens_github.needs_approval"), GitHubTone::Warning))
        }
        CheckRollup::Passed => {
            pills.push(gh_badge(Icon::Check, tr("app.screens_github.checks_passed"), GitHubTone::Success))
        }
        CheckRollup::None | CheckRollup::Unknown => {}
    }
    match pull.review_decision {
        ReviewDecision::Approved => {
            pills.push(gh_badge(Icon::Check, tr("app.github_detail.approved"), GitHubTone::Success))
        }
        ReviewDecision::ChangesRequested => {
            pills.push(gh_badge(Icon::Comment, tr("app.github_detail.changes_requested"), GitHubTone::Danger))
        }
        _ => {}
    }
    if let Some(ref rev_sha) = pull.reviewed_head_sha {
        if rev_sha == &pull.head_sha {
            pills.push(gh_meta_pill(tr("app.screens_github.reviewed")));
        } else {
            pills.push(gh_badge(Icon::Refresh, tr("app.screens_github.new_commits"), GitHubTone::Accent));
        }
    }
    pills
}

/// Whether the project and kind listed sit in the full-width top bar: only on a computer with
/// room for the list beside the one picked (inside the window's title bar). On a phone, tablet,
/// or narrow desktop window they sit in the list header directly above the filter row.
fn heads_in_bar() -> bool {
    is_desktop() && panes()
}

/// Which project is listed and whether pull requests or issues. When `fill` is true (stacked
/// above the filter row in the list header), the kind segmented control stays on the same row and
/// expands to the trailing edge so it aligns with the Open / All control below, letting long
/// project names truncate inside the picker.
fn heads(host: Host, open: Open, fill: bool) -> View {
    let kind = computed(move || open.kind());
    let ways = vec![
        ("pr", Some(Icon::PullRequest), crate::i18n::Tr("github.kind.pull_requests")),
        ("issue", Some(Icon::Issue), crate::i18n::Tr("github.kind.issues")),
    ];
    let chosen = move || if kind.get() == GitHubKind::Issue { "issue" } else { "pr" };
    let on_choose = move |picked: &'static str| {
        let next = if picked == "issue" { GitHubKind::Issue } else { GitHubKind::PullRequest };
        open.set_kind(host, next);
    };
    let style = if fill { SegmentedStyle::Fill } else { SegmentedStyle::Standard };
    let tabs = segmented("app.screens_github.github_kind", style, ways, chosen, on_choose);
    view()
        .flex_row()
        .when(!fill, |v| v.flex_wrap())
        .items_center()
        .gap_2()
        .min_w(px(0.0))
        .child(project_pick(host, open))
        .child(view().flex_shrink_0().when(fill, |v| v.flex_grow(1.0)).child(tabs))
}

/// Which repository is listed, all of them first; none while there is
/// only one.
fn project_pick(host: Host, open: Open) -> impl IntoElement {
    let projects = computed(move || {
        let each = browsable_projects(host).into_iter().map(|p| Pick {
            key: p.id.0.into(),
            name: p.name.into(),
            about: "".into(),
        });
        let all = Pick { key: "".into(), name: crate::i18n::tr("github.all_projects"), about: "".into() };
        std::iter::once(all).chain(each).collect::<Vec<_>>()
    });
    let chosen = move || open.project().map_or_else(SharedString::default, |p| p.0.into());
    let choose = move |key: &SharedString| {
        let project = (!key.is_empty()).then(|| ProjectId(key.to_string()));
        open.set_project(host, project);
    };
    let many = computed(move || projects.with(|all| all.len() > 2));
    when(
        move || many.get(),
        move || {
            view().min_w(px(0.0)).flex_shrink(1.0).child(pick_one(
                PickStyle::Standard,
                || tr("app.files_changes.project"),
                move || projects.get(),
                chosen,
                || false,
                choose,
            ))
        },
    )
}

/// Touch GitHub sheet: on tablets (`panes()`), shows list beside detail with swipe-left collapse
/// and leading-edge swipe-right reveal; on phones (`!panes()`), pushes detail onto a native
/// [`nav_stack`] so iOS/Android swipe-back returns to the list while pull-down dismisses the sheet.
fn touch_sheet(host: Host, open: Open, empty: Memo<bool>) -> impl IntoElement {
    let has_picked = computed(move || !empty.get() && open.has_picked());
    let list_hidden = linked_signal(move || {
        let _ = has_picked.get();
        false
    });
    let close_all = move || close(host, open);
    let make_trail = move || {
        vec![
            BarButton::new(
                "refresh-github",
                Icon::Refresh,
                "arrow.clockwise",
                || tr("app.screens_github.refresh_github"),
                move || open.refresh(host),
            )
            .shown_when(move || !empty.get()),
            BarButton::new(
                "close-result",
                Icon::Close,
                "xmark",
                || tr("app.screens_github.back_to_sessions"),
                close_all,
            ),
        ]
    };

    for_form(move || {
        if panes() {
            let toggle = BarButton::new(
                "toggle-github-list",
                Icon::Sidebar,
                "sidebar.left",
                move || {
                    if list_hidden.get() {
                        tr("app.screens_github.show_github_list")
                    } else {
                        tr("app.screens_github.hide_github_list")
                    }
                },
                move || {
                    glides();
                    list_hidden.set(!list_hidden.get());
                },
            )
            .shown_when(move || has_picked.get());
            let body = dynamic(move || {
                if empty.get() {
                    return untracked(no_repositories).into_element();
                }
                untracked(|| side_by_side_touch(host, open, list_hidden, has_picked)).into_element()
            });
            let bar = PageBar::new(browser_title).lead(toggle).trail(make_trail());
            let root = stacked("github-split", Some(bar), close_all, sheet_page_body(body));
            return result_sheet_stack(root, None::<View>, close_all).into_element();
        }
        let picked = computed(move || (!empty.get()).then(|| open.picked()).flatten());
        let list_body = dynamic(move || {
            if empty.get() {
                untracked(no_repositories).into_element()
            } else {
                untracked(|| list_pane(host, open, true)).into_element()
            }
        });
        let root = stacked(
            "github-list",
            Some(PageBar::new(browser_title).trail(make_trail())),
            close_all,
            sheet_page_body(list_body),
        );
        let detail = dynamic(move || {
            let target = picked.get()?;
            let key = format!(
                "github-{}-{}",
                if target.kind() == GitHubKind::Issue { "issue" } else { "pr" },
                target.number()
            );
            let title = SharedString::from(format!("#{}", target.number()));
            let bar = PageBar::new(move || title.clone()).trail(make_trail());
            Some(untracked(|| {
                stacked(key, Some(bar), move || open.clear_picked(host), sheet_page_body(detail_pane(host, open)))
            }))
        });
        result_sheet_stack(root, detail, close_all).into_element()
    })
}

/// Tablet side-by-side GitHub view: swipe left across the list pane to collapse it for wider PR
/// reading, and swipe right from the leading edge of the detail pane to reveal it again.
fn side_by_side_touch(host: Host, open: Open, list_hidden: LinkedSignal<bool>, has_picked: Memo<bool>) -> View {
    let drag_x = animated_value(0.0);
    let slide_left = drag_x.node().interpolate(&[-LIST, 0.0], &[-LIST, 0.0]);
    let list = view()
        .w(px(LIST))
        .flex_shrink_0()
        .min_h(px(0.0))
        .overflow_hidden()
        .border_r_1()
        .border_color(|| theme().border)
        .test_id("github-list-pane")
        .style_when(move || list_hidden.get(), |s| s.hidden())
        .bind_translate_x(&slide_left)
        .pan_values(Some(&drag_x), None)
        .pan_activation(
            PanActivation::default().direction(PanDirection::Left).active_offset_x(px(14.0)).fail_offset_y(px(10.0)),
        )
        .pan_enabled(move || !list_hidden.get() && has_picked.get())
        .on_pan_end(move |event: &PanEvent| {
            let dx = event.value_x.unwrap_or(event.translation.x.0);
            if swipe_committed(event.cancelled, -dx, -event.velocity_x, LIST, SwipeRule::HORIZONTAL_PANE) {
                drag_x.set(0.0);
                glides();
                list_hidden.set(true);
            } else if dx >= 0.0 || reduce_motion() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, swipe_spring(event.velocity_x));
            }
        })
        .child(list_pane(host, open, false));

    let reveal_edge = when(
        move || list_hidden.get(),
        move || {
            view()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(24.0))
                .test_id("github-list-edge")
                .pan_activation(
                    PanActivation::default()
                        .direction(PanDirection::Right)
                        .active_offset_x(px(12.0))
                        .fail_offset_y(px(10.0)),
                )
                .on_pan_end(move |event: &PanEvent| {
                    let dx = event.translation.x.0;
                    if swipe_committed(event.cancelled, dx, event.velocity_x, LIST, SwipeRule::HORIZONTAL_PANE) {
                        glides();
                        list_hidden.set(false);
                    }
                })
        },
    );

    let detail = view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .relative()
        .overflow_hidden()
        .child(detail_pane(host, open))
        .child(reveal_edge);

    view().flex_1().min_h(px(0.0)).flex_row().child(list).child(detail)
}

/// The list, and beside it the one picked from it.
fn side_by_side(host: Host, open: Open) -> View {
    let list = view()
        .w(px(LIST))
        .flex_shrink_0()
        .min_h(px(0.0))
        .overflow_hidden()
        .border_r_1()
        .border_color(|| theme().border)
        .child(list_pane(host, open, false));
    view()
        .flex_1()
        .min_h(px(0.0))
        .flex_row()
        .child(list)
        .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).overflow_hidden().child(detail_pane(host, open)))
}

/// The list, or the one picked from it instead.
fn one_at_a_time(host: Host, open: Open) -> AnyElement {
    let shows_one = computed(move || open.has_picked());
    dynamic(move || {
        if shows_one.get() {
            untracked(|| detail_pane(host, open)).into_element()
        } else {
            untracked(|| list_pane(host, open, true)).into_element()
        }
    })
    .into_element()
}

/// The pull request or issue picked, as it comes from GitHub, or what to pick while none is.
fn detail_pane(host: Host, open: Open) -> impl IntoElement {
    let picked = computed(move || open.picked_with_kind());
    let detail = computed(move || host.github().with(|g| g.detail.clone()));
    let loading = computed(move || host.github().with(|g| g.detail_loading));
    let signed_out = computed(move || needs_github_sign_in(host, open));
    dynamic(move || {
        let Some((picked, kind)) = picked.get() else { return quiet("") };
        let Some(picked) = picked else {
            if signed_out.get() {
                return quiet("");
            }
            return if kind == GitHubKind::Issue {
                empty_state(
                    Icon::Issue,
                    tr("app.screens_github.no_issue_selected"),
                    tr("app.screens_github.pick_one_from_the_list_to_read_it_and_st"),
                    None,
                )
            } else {
                empty_state(
                    Icon::PullRequest,
                    tr("app.screens_github.no_pull_request_selected"),
                    tr("app.screens_github.pick_one_from_the_list_to_read_it_follow"),
                    None,
                )
            };
        };
        let (project, picked_kind, number) = picked.into_parts();
        item_detail_view(host, DetailMode::Browser(open), project, picked_kind, number, detail, loading)
    })
}

#[cfg(test)]
mod tests;
