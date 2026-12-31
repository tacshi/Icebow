//! Project GitHub browser and in-app Pull Request / Issue detail view with built-in Action Intents
//! (*Work on issue*, *Brainstorm*, *Agent review*, *Work on PR*, *Resolve conflicts*, *Approve*,
//! `expectedHeadSha`-verified *Merge PR*, and, once merged, *Delete branch* and *Revert*).

use std::rc::Rc;

use icebow_proto::GitHubKind;
use nsh_core::{
    element::{LinkedSignal, linked_signal},
    prelude::*,
};

use crate::{
    i18n::{Tr, tr},
    keybindings::{ActionId, NavZone, OverlayKeys, current_keybindings, focus_scope},
    ui::{
        BarButton, Icon, NavFocusable, PageBar, SwipeRule, Type, focus_ring, fold_posture, for_form, glides, icon,
        label, panes, pressable, refresh_spin, result_frame_with, result_sheet_stack, sheet_page_body,
        small_refresh_button, stacked, swipe_committed, swipe_spring,
    },
};

mod detail;
mod empty;
mod list;
mod markdown;
mod offer;
mod pulls;
mod queue;
mod repos;
mod sessions;
mod standing;
mod state;
mod surface;
mod team;

pub(super) use offer::offer_banner;
#[cfg(test)]
pub(super) use pulls::tests as pulls_tests;
pub(super) use pulls::{
    PrStanding, PrState, cached_pr_ci_state, disambiguated_repo_name, distinct_repo_slugs, finished_prs_group_summary,
    has_open_pull_request, link_repo_slug, open_prs_group_summary, pr_can_show_running_checks, pr_dedup_key,
    pr_group_tooltip_detail, pr_item_key, pr_label_prefix, pr_matches_link, pr_row_prefix, pr_standing_with_ci,
    primary_pull_request, pull_request_chip_state, pull_request_chip_state_with_ci, pull_requests, running_checks,
    split_under_line_prs, waits_to_merge,
};
pub(super) use state::{DetailMode, Open, cached_detail, open_link, parse_github_repo_slug, toggle_auto_wake};
pub(in crate::screens) use surface::GitHubSurface;
pub(super) use team::{
    TeamPull, pull_chips as team_pull_chips, pulls_led_by as team_pulls_led_by, pulls_of as team_pulls_of,
    under_line_chips as team_pulls_under_line_chips,
};

use detail::item_detail_view;
use empty::{empty_state, quiet};
use list::{heads, list_pane, needs_github_sign_in, unfold_as_one_closes};
use repos::Picked;

pub(super) fn browser_title() -> SharedString {
    tr("palette.cmd.github.title")
}

/// How wide the list is beside the one picked from it.
const LIST: f32 = 340.0;

/// The GitHub overlay: lists PRs & Issues, of one repository or all of every computer's, and shows the
/// one picked in-app with Action Intents, beside the list where there is room, else instead of it.
/// Its frame is made once, as it opens, and what it shows changes inside it: a frame made again
/// would open again, fading in over the sessions under it.
pub(super) fn screen(open: Open) -> impl IntoElement {
    when(
        move || open.is_open(),
        move || {
            OverlayKeys::provide();
            step_by_keys(open);
            unfold_as_one_closes(open);
            let empty = computed(move || open.is_empty());
            if !is_desktop() {
                return touch_sheet(open, empty).into_element();
            }
            focus_scope(
                NavZone::Session,
                move || open.is_open(),
                true,
                Some(Rc::new(move || {
                    open.back();
                    true
                })),
                move || {
                    let middle =
                        dynamic(move || (heads_in_bar() && !empty.get()).then(|| untracked(|| heads(open, false))));
                    let tools = dynamic(move || {
                        (!empty.get()).then(|| {
                            let spin = refresh_spin(move || open.is_refreshing());
                            let trigger = move || {
                                open.refresh();
                                spin.trigger();
                            };
                            small_refresh_button(|| tr("app.screens_github.refresh_github"), spin)
                                .test_id("gh-browser-refresh")
                                .on_press(trigger)
                                .nav_focus_in_trap(0, 800, false, move || {
                                    trigger();
                                    true
                                })
                        })
                    });
                    let body = dynamic(move || {
                        if empty.get() {
                            return untracked(no_repositories).into_element();
                        }
                        untracked(|| {
                            for_form(
                                move || {
                                    if panes() { side_by_side(open).into_element() } else { one_at_a_time(open) }
                                },
                            )
                            .into_element()
                        })
                    });
                    result_frame_with(
                        Icon::PullRequest,
                        browser_title,
                        SharedString::default(),
                        Some(middle),
                        move || open.back(),
                        tools,
                        Vec::new(),
                        body,
                    )
                },
            )
        },
    )
}

/// The keys that go through the list, except while the one picked asks something.
fn step_by_keys(open: Open) {
    let Some(kb) = current_keybindings() else { return };
    for (action, by) in [(ActionId::GitHubPrev, -1), (ActionId::GitHubNext, 1)] {
        kb.register_action_when(action, move || !open.is_deciding(), move || open.step(by));
    }
}

fn no_repositories() -> View {
    view().flex_1().items_center().justify_center().px_6().child(
        label(Tr("app.screens_github.no_github_repositories_in_this_hosts_pro"), Type::Meta)
            .text_pretty()
            .text_color(crate::ui::paint::MUTED_FG),
    )
}

/// Whether the project and kind listed sit in the full-width top bar: only on a computer with
/// room for the list beside the one picked (inside the window's title bar). On a phone, tablet,
/// or narrow desktop window they sit in the list header directly above the filter row.
fn heads_in_bar() -> bool {
    is_desktop() && panes()
}

/// Touch GitHub sheet: on tablets (`panes()`), shows list beside detail with swipe-left collapse
/// and leading-edge swipe-right reveal; on phones (`!panes()`), pushes detail onto a native
/// [`nav_stack`] so iOS/Android swipe-back returns to the list while pull-down dismisses the sheet.
fn touch_sheet(open: Open, empty: Memo<bool>) -> impl IntoElement {
    let has_picked = computed(move || !empty.get() && open.has_picked());
    let list_hidden = linked_signal(move || {
        let _ = has_picked.get();
        false
    });
    let close_all = move || open.close();
    let told = move || open.desk().trouble();
    let make_trail = move || {
        vec![
            BarButton::new(
                "refresh-github",
                Icon::Refresh,
                "arrow.clockwise",
                || tr("app.screens_github.refresh_github"),
                move || open.refresh(),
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
                untracked(|| side_by_side_touch(open, list_hidden, has_picked)).into_element()
            });
            let bar = PageBar::new(browser_title).lead([toggle]).trail(make_trail());
            let root = stacked("github-split", Some(bar), close_all, sheet_page_body(body));
            return result_sheet_stack(root, None::<View>, told, close_all).into_element();
        }
        let picked = computed(move || (!empty.get()).then(|| open.picked()).flatten());
        let list_body = dynamic(move || {
            if empty.get() {
                untracked(no_repositories).into_element()
            } else {
                untracked(|| list_pane(open, true)).into_element()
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
            let key =
                format!("github-{}-{}", if target.kind == GitHubKind::Issue { "issue" } else { "pr" }, target.number);
            let title = SharedString::from(format!("#{}", target.number));
            let bar = PageBar::new(move || title.clone()).trail(make_trail());
            Some(untracked(|| stacked(key, Some(bar), move || open.clear_picked(), sheet_page_body(detail_pane(open)))))
        });
        result_sheet_stack(root, detail, told, close_all).into_element()
    })
}

/// Tablet side-by-side GitHub view: swipe left across the list pane to collapse it for wider PR
/// reading, and swipe right from the leading edge of the detail pane to reveal it again.
fn side_by_side_touch(open: Open, list_hidden: LinkedSignal<bool>, has_picked: Memo<bool>) -> View {
    const WIDEST_LIST: f32 = 600.0;
    let drag_x = animated_value(0.0);
    let slide_left = drag_x.node().interpolate(&[-WIDEST_LIST, 0.0], &[-WIDEST_LIST, 0.0]);
    let row_ref = element_ref();
    let row_frame = signal((0.0_f32, 0.0_f32));
    nsh_core::element::watch_measure(
        move || row_ref.node(),
        move |m: &nsh_core::Measurement, _root: nsh_core::Size<Points>| {
            let next = (m.page.x.0, m.frame.size.width.0);
            let prev = row_frame.get_untracked();
            if (prev.0 - next.0).abs() > 0.5 || (prev.1 - next.1).abs() > 0.5 {
                row_frame.set(next);
            }
        },
    );
    let book_split = move || {
        let (x, w) = row_frame.get();
        crate::ui::book_split_in(x, w, window().width.0, fold_posture())
    };
    let book_hinge = move || book_split().map_or(0.0, |(_, h)| h);
    let list_w = move || book_split().map_or(LIST, |(left, _)| left);
    let list = view()
        .style_with(move |s| s.w(px(list_w())))
        .flex_shrink_0()
        .min_h(px(0.0))
        .overflow_hidden()
        .style_when(move || book_hinge() == 0.0, |s| s.border_r_1().border_color(crate::ui::paint::BORDER))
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
            let span = untracked(list_w);
            if swipe_committed(event.cancelled, -dx, -event.velocity_x, span, SwipeRule::HORIZONTAL_PANE) {
                drag_x.set(0.0);
                glides();
                list_hidden.set(true);
            } else if dx >= 0.0 || reduce_motion() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, swipe_spring(event.velocity_x));
            }
        })
        .child(list_pane(open, false));

    let hinge_spacer = crate::ui::fold_gutter("github-book-hinge", move || match book_split() {
        Some((left, hinge)) if list_hidden.get() => left + hinge,
        Some((_, hinge)) => hinge,
        None => 0.0,
    });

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
                    if swipe_committed(
                        event.cancelled,
                        dx,
                        event.velocity_x,
                        untracked(list_w),
                        SwipeRule::HORIZONTAL_PANE,
                    ) {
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
        .child(detail_pane(open))
        .child(reveal_edge);

    view().element_ref(&row_ref).flex_1().min_h(px(0.0)).flex_row().child(list).child(hinge_spacer).child(detail)
}

/// The list, and beside it the one picked from it.
fn side_by_side(open: Open) -> View {
    let list = view()
        .w(px(LIST))
        .flex_shrink_0()
        .min_h(px(0.0))
        .overflow_hidden()
        .border_r_1()
        .border_color(crate::ui::paint::BORDER)
        .child(list_pane(open, false));
    view()
        .flex_1()
        .min_h(px(0.0))
        .flex_row()
        .child(list)
        .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).overflow_hidden().child(detail_pane(open)))
}

/// The list, or the one picked from it instead.
fn one_at_a_time(open: Open) -> AnyElement {
    let shows_one = computed(move || open.has_picked());
    dynamic(move || {
        if shows_one.get() {
            untracked(|| {
                let back_btn = pressable()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_1()
                    .rounded(crate::ui::paint::CORNER_SM)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                    .focus_visible(focus_ring)
                    .test_id("github-detail-back")
                    .accessibility_label(|| Some(tr("app.line_file_browser.back")))
                    .on_press(move || open.clear_picked())
                    .nav_focus_in_trap(1, 5, false, move || {
                        open.clear_picked();
                        true
                    })
                    .child(icon(Icon::ChevronLeft, 14.0))
                    .child(label(Tr("app.line_file_browser.back"), Type::Step));
                let bar = view()
                    .flex_shrink_0()
                    .flex_row()
                    .items_center()
                    .px_3()
                    .py_1p5()
                    .border_b_1()
                    .border_color(crate::ui::paint::BORDER)
                    .child(back_btn);
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(bar)
                    .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).overflow_hidden().child(detail_pane(open)))
            })
            .into_element()
        } else {
            untracked(|| list_pane(open, true)).into_element()
        }
    })
    .into_element()
}

/// The pull request or issue picked, as it comes from GitHub, or what to pick while none is.
fn detail_pane(open: Open) -> impl IntoElement {
    let picked = computed(move || open.picked_with_kind());
    let host = move || open.picked().map(|picked| picked.source.host);
    let detail = computed(move || host()?.github().with(|g| g.detail.clone()));
    let loading = computed(move || host().is_some_and(|host| host.github().with(|g| g.detail_loading)));
    let signed_out = computed(move || needs_github_sign_in(open));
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
        let Picked { source, kind, number } = picked;
        item_detail_view(source.host, DetailMode::Browser(open), source.project, kind, number, detail, loading)
    })
}

#[cfg(test)]
mod tests;
