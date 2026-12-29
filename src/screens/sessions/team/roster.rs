//! Docked Team roster view: unified team header, pinned Lead row, child member rows with inline
//! `#N Status` task chips and live step rails, and a quiet footer link to open tasks.

use icebow_proto::{SessionId, TeamMember, TeamMemberState, TeamSnapshot, TeamTask};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    FocusedMember, InMain, Panel, TeamTab, chip, member_display_name, member_meta_items, member_tree_steps,
    resolve_member_host,
    status::{self, TasksTabActivity},
    tinted_chip,
};
use crate::{
    host::Host,
    i18n::{Tr, tr, tr_args, tr_args_string},
    keybindings::NavZone,
    screens::github,
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Type, auto_collapse_hold, branch_status_mark, concise_outcome,
        disclosure_chevron, fingers, format_elapsed_ms, icon, ink, label, live_clock_ms, pressable, quiet_tree_card,
        small_icon_button, stage_scroll, step_rail_list, touch_target, tree_divider, tree_header_glyph,
        tree_row_divider,
    },
};

fn member_outcome_line(member: &TeamMember) -> Option<SharedString> {
    if status::member_is_display_active(member) {
        return None;
    }
    if !member.activity.trim().is_empty() {
        return concise_outcome(&member.activity);
    }
    None
}

fn member_subtitle_view(member: impl Fn() -> TeamMember + Copy + 'static) -> AnyElement {
    dynamic(move || {
        let m = member();
        if let Some(outcome) = member_outcome_line(&m) {
            let is_failed = status::is_failed(status::effective_state(&m));
            return label(outcome, Type::Meta)
                .number_of_lines(1)
                .min_w(px(0.0))
                .style_with(move |s| {
                    if is_failed {
                        s.text_color(crate::ui::paint::DESTRUCTIVE)
                    } else {
                        s.text_color(crate::ui::paint::MUTED_FG)
                    }
                })
                .into_element();
        }
        let items = member_meta_items(&m);
        if items.is_empty() {
            return view().into_element();
        }
        view().flex_row().flex_wrap().items_center().gap_1().children(items).into_element()
    })
    .into_element()
}

fn member_task_chip(sid: Stored<SessionId>, is_active: Memo<bool>, tasks_list: Memo<Vec<TeamTask>>) -> AnyElement {
    let badge = computed(move || tasks_list.with(|t| status::primary_task_tag(&sid.get(), t, is_active.get())));
    dynamic(move || match badge.get() {
        Some((text, live)) => untracked(move || tinted_chip(SharedString::from(text), live).into_element()),
        None => view().into_element(),
    })
    .into_element()
}

/// Shared roster row for both the pinned Lead session (`is_lead = true`) and each child member.
/// Memoizes tone, task chip, and elapsed display so 100 ms ticks and unrelated board posts do not
/// clone the snapshot or rebuild status marks.
#[allow(clippy::too_many_arguments)]
fn team_roster_branch(
    panel: Panel,
    gh: github::Open,
    member: impl Fn() -> TeamMember + Copy + 'static,
    tasks_list: Memo<Vec<TeamTask>>,
    clock: Signal<f64>,
    is_lead: bool,
    nav_order: u16,
    show_divider: impl Fn() -> bool + Copy + 'static,
) -> View {
    let Panel { desk, root_host, .. } = panel;
    let touch = fingers();
    let sid = stored(untracked(member).session);
    let row_test_id =
        stored(if is_lead { "team-member-lead".to_owned() } else { format!("team-member-{}", sid.get().0) });
    let stop_test_id = stored(if is_lead { "team-stop-lead".to_owned() } else { format!("team-stop-{}", sid.get().0) });

    let is_active = computed(move || status::member_is_display_active(&member()));
    let tone = computed(move || tasks_list.with(|t| status::member_row_tone_from(&member(), t, is_lead)));
    let (holding_collapse, settled_live) = auto_collapse_hold(move || is_active.get());
    let show_steps = move || is_active.get() || holding_collapse.get();

    let in_main = computed(move || panel.member_in_main(&member()));
    let shown_beside = move || in_main.get() == InMain::Beside;

    let elapsed_bounds = computed(move || {
        let m = member();
        (m.created_ms, m.updated_ms)
    });
    let elapsed_text = computed(move || {
        let (created_ms, updated_ms) = elapsed_bounds.get();
        if created_ms == 0 {
            return None;
        }
        let active = is_active.get();
        let ms = if active {
            (clock.get() as u64).saturating_sub(created_ms)
        } else if updated_ms >= created_ms {
            updated_ms.saturating_sub(created_ms)
        } else {
            return None;
        };
        Some(format_elapsed_ms(ms))
    });

    let mark = dynamic(move || {
        let t = tone.get();
        let animate = settled_live.get();
        untracked(move || branch_status_mark(t, animate))
    });
    let identity_tag: AnyElement = if is_lead {
        dynamic(move || {
            let active = is_active.get();
            untracked(move || tinted_chip(tr("app.sessions_team.lead"), active).into_element())
        })
        .into_element()
    } else {
        label(format!("@{}", sid.get().0), Type::Micro).text_color(crate::ui::paint::MUTED_FG).into_element()
    };
    let task_chip = member_task_chip(sid, is_active, tasks_list);
    let subtitle = member_subtitle_view(member);
    let open_member = move || panel.open(FocusedMember::of(&untracked(member)));

    let main_btn = pressable()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_start()
        .gap_2()
        .px_3()
        .py(px(if touch { 10.0 } else { 8.0 }))
        .min_h(px(if touch { touch_target() } else { 36.0 }))
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .style_when(shown_beside, |s| s.bg(crate::ui::paint::SELECTION))
        .selected(shown_beside)
        .hover(move |s| s.bg(move || if shown_beside() { ink(Ink::Selection) } else { theme().muted.opacity(0.45) }))
        .active(move |s| s.bg(move || if shown_beside() { ink(Ink::Selection) } else { theme().muted.opacity(0.75) }))
        .test_id(&row_test_id.get())
        .accessibility_label(move || {
            let viewing = in_main.get() != InMain::No;
            Some(tasks_list.with(|t| status::spoken_member_label(&member(), t, is_lead, viewing, !viewing)))
        })
        .on_press(open_member)
        .nav_focus_scoped(NavZone::Stage, 1, nav_order, false, move || {
            open_member();
            true
        })
        .child(mark)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            label(move || SharedString::from(member_display_name(&member())), Type::Step)
                                .line_height(px(20.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(crate::ui::paint::FOREGROUND)
                                .min_w(px(0.0))
                                .flex_shrink(1.0),
                        )
                        .child(identity_tag)
                        .child(task_chip),
                )
                .child(subtitle),
        )
        .child(
            view()
                .min_h(px(20.0))
                .flex_row()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .child(when(
                    move || elapsed_text.with(Option::is_some),
                    move || {
                        label(move || elapsed_text.get().unwrap_or_default(), Type::Micro)
                            .tabular_nums()
                            .text_color(crate::ui::paint::MUTED_FG)
                    },
                ))
                .child(when(move || in_main.get() != InMain::No, || chip(tr("app.sessions_team.viewing"))))
                .child(when(move || !shown_beside(), || disclosure_chevron(|| false))),
        );

    let can_stop = computed(move || {
        let m = member();
        status::member_is_display_active(&m) && resolve_member_host(desk, root_host, m.host.as_ref()).is_some()
    });
    let stop_btn = when(
        move || can_stop.get(),
        move || {
            let stop_label = move || {
                let title = member_display_name(&member());
                SharedString::from(tr_args_string("app.sessions_team.stop_m_title", &[("m_title", &title)]))
            };
            view().pr_2().child(small_icon_button(Icon::Stop, stop_label).test_id(&stop_test_id.get()).on_press(
                move || {
                    let m = untracked(member);
                    if let Some(mh) = untracked(|| resolve_member_host(desk, root_host, m.host.as_ref())) {
                        mh.stop(&m.session);
                    }
                },
            ))
        },
    );

    let steps_list = when(
        move || show_steps() && !member_tree_steps(&member()).is_empty(),
        move || {
            dynamic(move || {
                let current_tone = tone.get();
                let steps = member_tree_steps(&member());
                untracked(move || step_rail_list(steps, current_tone))
            })
        },
    );

    let made = {
        let pulls = computed(move || github::team_pulls_of(desk, root_host, &member()));
        when(
            move || pulls.with(|pulls| !pulls.is_empty()),
            move || {
                view().flex_row().flex_wrap().gap_1p5().pl(px(36.0)).pr_3().pb_2().child(github::team_pull_chips(
                    gh,
                    pulls,
                    NavZone::Stage,
                    || true,
                ))
            },
        )
    };

    view()
        .child(when(show_divider, tree_row_divider))
        .child(view().flex_row().items_center().child(main_btn).child(stop_btn))
        .child(steps_list)
        .child(made)
}

/// Quiet footer link at the bottom of the Team card while unfinished tasks remain, jumping
/// directly to the Tasks tab.
fn team_tasks_footer(
    root_host: Host,
    root_id: Stored<SessionId>,
    members: Memo<Vec<TeamMember>>,
    tasks_list: Memo<Vec<TeamTask>>,
    lead: Memo<Option<TeamMember>>,
    tab: Signal<TeamTab>,
    focused_member: Signal<Option<FocusedMember>>,
) -> AnyElement {
    let open_count = computed(move || {
        if !root_host.supports_team_tasks() {
            return 0;
        }
        tasks_list.with(|t| status::left_to_do_in(t))
    });
    when(
        move || open_count.get() > 0,
        move || {
            let touch = fingers();
            let activity = computed(move || {
                members.with(|m| {
                    tasks_list
                        .with(|t| lead.with(|l| status::tasks_tab_activity_from(&root_id.get(), m, t, l.as_ref())))
                })
            });
            let preview = computed(move || {
                tasks_list.with(|t| {
                    status::next_open_task_in(t)
                        .map(|task| SharedString::from(format!("\u{00b7} #{} {}", task.id, task.title)))
                        .unwrap_or_default()
                })
            });
            let go = move || {
                focused_member.set(None);
                tab.set(TeamTab::Tasks);
            };
            view().child(tree_divider()).child(
                pressable()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(if touch { 10.0 } else { 8.0 }))
                    .min_h(px(if touch { touch_target() } else { 36.0 }))
                    .transition_colors()
                    .duration(INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(|| theme().muted.opacity(0.45)))
                    .active(|s| s.bg(|| theme().muted.opacity(0.75)))
                    .test_id("team-roster-open-tasks")
                    .accessibility_label(move || {
                        let count = status::tasks_open_label(open_count.get());
                        let next = preview.get();
                        Some(SharedString::from(if next.is_empty() {
                            count.to_string()
                        } else {
                            format!("{count} {next}")
                        }))
                    })
                    .on_press(go)
                    .nav_focus_scoped(NavZone::Stage, 1, 900, false, move || {
                        go();
                        true
                    })
                    .child(
                        view()
                            .w(px(16.0))
                            .h(px(20.0))
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .text_color(move || match activity.get() {
                                TasksTabActivity::Running => ink(Ink::Live),
                                TasksTabActivity::NeedsYou => ink(Ink::AttentionText),
                                TasksTabActivity::Quiet => theme().muted_foreground,
                            })
                            .child(icon(Icon::Plan, 13.5)),
                    )
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(
                                label(move || status::tasks_open_label(open_count.get()), Type::Micro)
                                    .font_weight(STRONG)
                                    .number_of_lines(1)
                                    .flex_shrink_0()
                                    .text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(
                                label(move || preview.get(), Type::Micro)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .text_color(crate::ui::paint::MUTED_FG),
                            ),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .child(
                                label(Tr("app.sessions_team.tasks"), Type::Micro)
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(disclosure_chevron(|| false)),
                    ),
            )
        },
    )
    .into_element()
}

/// The team's members. Keeps member nodes keyed by session ID so live state transitions,
/// curved semantic connectors, shimmer effects, and auto-collapse animations play smoothly
/// without resetting scroll position.
pub(super) fn render_team_roster(
    panel: Panel,
    gh: github::Open,
    snap: impl Fn() -> TeamSnapshot + Copy + 'static,
    tab: Signal<TeamTab>,
) -> AnyElement {
    let Panel { root_host, focused, .. } = panel;
    let touch = fingers();
    let root_id = stored(untracked(snap).root);
    let title = computed(move || snap().title);
    let members = computed(move || snap().members);
    let tasks_list = computed(move || snap().tasks);
    let wakes_paused = computed(move || snap().wakes_paused);
    let lead = computed(move || title.with(|t| status::lead_member_for(root_host, &root_id.get(), t)));
    let has_lead = computed(move || lead.with(Option::is_some));
    let any_active = computed(move || members.with(|m| lead.with(|l| status::team_any_active_from(m, l.as_ref()))));
    let elapsed_bounds = computed(move || members.with(|m| lead.with(|l| status::team_elapsed_bounds(m, l.as_ref()))));
    provide_context(root_host.clock());
    let clock = live_clock_ms(move || any_active.get());

    let attention_strip = dynamic(move || {
        let mut blocked: Vec<TeamMember> = members.with(|list| {
            list.iter()
                .filter(|m| {
                    status::effective_state(m) == TeamMemberState::NeedsYou && panel.member_in_main(m) != InMain::Beside
                })
                .cloned()
                .collect()
        });
        if let Some(root) = lead.get()
            && status::effective_state(&root) == TeamMemberState::NeedsYou
            && panel.member_in_main(&root) != InMain::Beside
        {
            blocked.insert(0, root);
        }
        if blocked.is_empty() {
            return view().into_element();
        }
        untracked(move || {
            let rows: Vec<AnyElement> = blocked
                .into_iter()
                .map(|m| {
                    let target = FocusedMember::of(&m);
                    let m_title = target.title.clone();
                    let test_id = format!("team-attention-{}", m.session.0);
                    let title: SharedString =
                        tr_args("app.sessions_team.m_title_needs_your_approval", &[("m_title", &m_title)]);
                    let activity: SharedString = m
                        .request_title
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| (!m.activity.trim().is_empty()).then_some(m.activity.as_str()))
                        .map_or_else(
                            || tr("app.sessions_team.waiting_for_permission"),
                            |line| SharedString::from(line.to_owned()),
                        );
                    pressable()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .min_h(px(if touch { touch_target() } else { 36.0 }))
                        .rounded(crate::ui::paint::CORNER_SM)
                        .bg(crate::ui::paint::ATTENTION_WASH)
                        .border_1()
                        .border_color(|| ink(Ink::Attention).opacity(0.35))
                        .transition_colors()
                        .duration(INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(|| ink(Ink::Attention).opacity(0.18)))
                        .test_id(&test_id)
                        .accessibility_label({
                            let spoken = tr_args_string(
                                "app.sessions_team.inspect_blocked_session_m_title",
                                &[("m_title", &m_title)],
                            );
                            move || Some(SharedString::from(spoken.clone()))
                        })
                        .on_press(move || panel.open(target.clone()))
                        .child(view().size(px(8.0)).rounded_full().flex_shrink_0().bg(crate::ui::paint::ATTENTION))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap_0p5()
                                .child(label(title, Type::Step).font_weight(STRONG).number_of_lines(1))
                                .child(
                                    label(activity, Type::Micro)
                                        .number_of_lines(1)
                                        .text_color(crate::ui::paint::MUTED_FG),
                                ),
                        )
                        .child(
                            label(Tr("app.sessions_team.inspect"), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::ATTENTION_TEXT),
                        )
                        .child(icon(Icon::ChevronRight, 13.0))
                        .into_element()
                })
                .collect();
            view().gap_1p5().children(rows).into_element()
        })
    });

    let paused_banner = when(
        move || wakes_paused.get(),
        || {
            view()
                .p_2p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(crate::ui::paint::ATTENTION_WASH)
                .border_1()
                .border_color(|| ink(Ink::Attention).opacity(0.35))
                .child(
                    label(Tr("app.sessions_team.automatic_board_wakes_paused_at_the_host_2"), Type::Micro)
                        .text_pretty()
                        .text_color(crate::ui::paint::ATTENTION_TEXT),
                )
        },
    );

    let heading = move || -> SharedString {
        title.with(|t| if t.trim().is_empty() { tr("app.sessions_team.team") } else { t.trim().to_owned().into() })
    };
    let count = computed(move || members.with(Vec::len));
    let summary_text = computed(move || {
        members.with(|m| tasks_list.with(|t| lead.with(|l| status::team_summary_line_from(m, t, l.as_ref()))))
    });
    let summary_tone = computed(move || {
        members.with(|m| tasks_list.with(|t| lead.with(|l| status::team_header_tone_from(m, t, l.as_ref()))))
    });
    let cluster_elapsed = computed(move || {
        let active = any_active.get();
        let now = if active { clock.get() as u64 } else { 0 };
        status::team_elapsed_from_bounds(elapsed_bounds.get(), active, now).map(format_elapsed_ms)
    });

    let header = view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .min_h(px(if touch { touch_target() } else { 36.0 }))
        .child(tree_header_glyph(Icon::People, move || summary_tone.get()))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(
                    label(heading, Type::Step)
                        .font_weight(STRONG)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(crate::ui::paint::FOREGROUND),
                )
                .child(
                    label(move || summary_text.get(), Type::Micro)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(move || summary_tone.get().summary_color()),
                ),
        )
        .child(when(
            move || cluster_elapsed.with(Option::is_some),
            move || {
                label(move || cluster_elapsed.get().unwrap_or_default(), Type::Micro)
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        ));

    let lead_branch = when(
        move || has_lead.get(),
        move || {
            let current_lead = move || {
                lead.get().unwrap_or_else(|| TeamMember {
                    session: root_id.get(),
                    parent: None,
                    title: String::new(),
                    host: None,
                    computer: String::new(),
                    agent_id: String::new(),
                    agent_name: String::new(),
                    model: None,
                    effort: None,
                    branch: None,
                    state: TeamMemberState::Waiting,
                    activity: String::new(),
                    request_title: None,
                    tasks: Vec::new(),
                    created_ms: 0,
                    updated_ms: 0,
                })
            };
            team_roster_branch(panel, gh, current_lead, tasks_list, clock, true, 0, || false)
        },
    );

    let body = view()
        .child(header)
        .child(tree_divider())
        .child(lead_branch)
        .child(when(
            move || count.get() == 0,
            move || {
                view().child(when(move || has_lead.get(), tree_row_divider)).child(
                    view().px_3().py_3().child(
                        label(Tr("app.sessions_team.no_child_sessions_started_yet"), Type::Meta)
                            .text_pretty()
                            .text_color(crate::ui::paint::MUTED_FG),
                    ),
                )
            },
        ))
        .child(each(
            move || members.get(),
            |m: &TeamMember| m.session.clone(),
            move |m, at| {
                let order = 1 + at.get_untracked().min(800) as u16;
                team_roster_branch(
                    panel,
                    gh,
                    move || m.get(),
                    tasks_list,
                    clock,
                    false,
                    order,
                    move || at.get() > 0 || has_lead.get(),
                )
            },
        ))
        .child(team_tasks_footer(root_host, root_id, members, tasks_list, lead, tab, focused));

    stage_scroll()
        .test_id("team-roster")
        .child(
            view()
                .p_3()
                .gap_3()
                .child(attention_strip)
                .child(paused_banner)
                .child(quiet_tree_card(move || any_active.get(), body)),
        )
        .into_element()
}
