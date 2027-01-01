//! Docked Team roster view: summary header matching Tasks' progress grammar, a concentric
//! `Corner::Large` quiet panel card with `6pt`-inset `Corner::Small` member surfaces that enclose
//! each member's header, circular Stop action, and live step rail, single-line metadata rows, and
//! a quiet footer link to open tasks.

use icebow_proto::{SessionId, TeamMember, TeamMemberState, TeamSnapshot, TeamTask, TeamTaskStatus};
use nsh_base::theme;
use nsh_core::{FadingEdge, prelude::*};

use super::{
    BOARD_COLUMN, FocusedMember, InMain, Panel, PillTone, TeamTab, member_custom_branch, member_display_name,
    member_tree_steps, moves_from, open_move, pill_chip, resolve_member_host,
    status::{self, TasksTabActivity},
    task_progress_bar,
};
use crate::{
    host::Host,
    i18n::{Tr, tr, tr_args, tr_args_string},
    keybindings::NavZone,
    screens::github,
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Type, branch_status_mark, concise_outcome, disclosure_chevron,
        fingers, format_elapsed_ms, icon, ink, inset_row_divider, inset_step_rail_list, label, live_clock_ms,
        live_settled, mono, pressable, quiet_panel_card, small_icon_button_sized, stage_scroll, stop_circle_button,
        touch_target, tree_divider, tree_header_glyph,
    },
};

/// Shared horizontal mark slot width (`18pt`) and mark-to-text gap (`10pt`) matching Tasks.
const MARK_SLOT_W: f32 = 18.0;
const MARK_GAP: f32 = 10.0;
/// Content spine inside a `12pt`-padded member block (`12 + 18 + 10 = 40pt`).
const ROSTER_SPINE: f32 = 40.0;

fn member_outcome_line(member: &TeamMember) -> Option<SharedString> {
    if status::member_is_display_active(member) {
        return None;
    }
    if !member.activity.trim().is_empty() {
        return concise_outcome(&member.activity);
    }
    None
}

fn meta_dot() -> AnyElement {
    label("\u{00b7}", Type::Micro).flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).opacity(0.48).into_element()
}

/// Crisp card-tinted pill with a live dot marking the member currently shown in Main.
fn viewing_pill() -> View {
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(px(20.0))
        .px_2()
        .rounded_full()
        .bg(crate::ui::paint::CARD)
        .border(px(0.5))
        .border_color(|| ink(Ink::Live).opacity(0.24))
        .child(view().size(px(5.0)).rounded_full().flex_shrink_0().bg(crate::ui::paint::LIVE))
        .child(
            label(Tr("app.sessions_team.viewing"), Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::LIVE),
        )
}

/// Unified single-line metadata row under a member's title: role badge (Lead / NeedsYou),
/// semantic `#N Status` task chip, agent icon + name (+ model), monospace `@handle` (for child
/// members), and optional custom branch / remote computer.
fn member_meta_line(
    member: impl Fn() -> TeamMember + Copy + 'static,
    tasks_list: Memo<Vec<TeamTask>>,
    is_lead: bool,
) -> AnyElement {
    let sid = stored(untracked(member).session);
    let state = computed(move || status::effective_state(&member()));
    let task_badge = computed(move || tasks_list.with(|t| status::primary_task_badge(&sid.get(), t, state.get())));
    dynamic(move || {
        let m = member();
        let cur_state = state.get();
        let active = status::member_is_display_active(&m);
        let mut parts: Vec<AnyElement> = Vec::new();
        let mut has_leading_chip = false;

        if is_lead {
            parts.push(
                pill_chip(tr("app.sessions_team.lead"), if active { PillTone::Live } else { PillTone::Neutral })
                    .into_element(),
            );
            has_leading_chip = true;
        }
        if cur_state == TeamMemberState::NeedsYou {
            parts.push(pill_chip(tr("app.sessions_team.needs_you"), PillTone::Review).into_element());
            has_leading_chip = true;
        }
        if let Some((tag, tone)) = task_badge.get() {
            parts.push(pill_chip(SharedString::from(tag), tone).into_element());
            has_leading_chip = true;
        }

        let mut text_items: Vec<AnyElement> = Vec::new();
        let agent = m.agent_name.trim();
        let model = m.model.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let provider_label = match (agent, model) {
            ("", Some(model)) => Some(model.to_owned()),
            (agent, Some(model)) if !agent.is_empty() => Some(format!("{agent} \u{00b7} {model}")),
            (agent, _) if !agent.is_empty() => Some(agent.to_owned()),
            _ => None,
        };
        if let Some(provider) = provider_label {
            let glyph = (!agent.is_empty()).then(|| {
                view()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .accessibility_elements_hidden(true)
                    .child(icon(Icon::of_agent(agent), 11.5))
            });
            text_items.push(
                view()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .items_center()
                    .gap_1()
                    .child(glyph)
                    .child(
                        label(provider, Type::Micro)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .into_element(),
            );
        }
        if !is_lead {
            text_items.push(
                mono(format!("@{}", m.session.0), Type::Micro)
                    .number_of_lines(1)
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .opacity(0.84)
                    .into_element(),
            );
        }
        if let Some(branch) = member_custom_branch(&m) {
            text_items.push(
                label(branch.to_owned(), Type::Micro)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::MUTED_FG)
                    .into_element(),
            );
        }
        if !m.computer.trim().is_empty() {
            text_items.push(
                label(m.computer.clone(), Type::Micro)
                    .number_of_lines(1)
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .into_element(),
            );
        }

        if has_leading_chip && !text_items.is_empty() {
            parts.push(meta_dot());
        }
        for (i, item) in text_items.into_iter().enumerate() {
            if i > 0 {
                parts.push(meta_dot());
            }
            parts.push(item);
        }

        view().flex_row().flex_wrap().items_center().gap_x(px(5.0)).gap_y(px(3.0)).children(parts).into_element()
    })
    .into_element()
}

/// Shared concentric member surface for both the pinned Lead session (`is_lead = true`) and each
/// child member. Encloses the row header, inline circular Stop button, live step rail, outcome
/// takeaway, and PR chips inside one `Corner::Small` (`7pt`) surface inset inside the card.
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
    let card_test_id =
        stored(if is_lead { "team-member-card-lead".to_owned() } else { format!("team-member-card-{}", sid.get().0) });
    let stop_test_id = stored(if is_lead { "team-stop-lead".to_owned() } else { format!("team-stop-{}", sid.get().0) });
    let move_test_id = stored(format!("team-move-{}", sid.get().0));

    let is_active = computed(move || status::member_is_display_active(&member()));
    let tone = computed(move || tasks_list.with(|t| status::member_row_tone_from(&member(), t, is_lead)));
    let settled_live = live_settled(move || is_active.get());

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

    let mark = view().w(px(MARK_SLOT_W)).h(px(22.0)).items_center().justify_center().flex_shrink_0().child(dynamic(
        move || {
            let t = tone.get();
            let animate = settled_live.get();
            untracked(move || branch_status_mark(t, animate))
        },
    ));
    let meta_line = member_meta_line(member, tasks_list, is_lead);
    let open_member = move || panel.open(FocusedMember::of(&untracked(member)));

    // Full-card sibling button behind the content overlay so clicking/tapping anywhere on the
    // padding, header, steps, outcome, or chevron opens the member with crisp hover & press
    // feedback while keeping `stop_btn` and PR chips as independent sibling buttons.
    let card_btn = pressable()
        .absolute()
        .inset_0()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .style_with(move |s| {
            if shown_beside() {
                s.bg(crate::ui::paint::SELECTION).border_color(|| ink(Ink::Live).opacity(0.18))
            } else {
                s.bg(|| theme().card.opacity(0.0)).border_color(|| theme().border.opacity(0.0))
            }
        })
        .hover(move |s| s.bg(move || if shown_beside() { ink(Ink::Selection) } else { theme().muted.opacity(0.65) }))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .selected(shown_beside)
        .test_id(&row_test_id.get())
        .accessibility_label(move || {
            let viewing = in_main.get() != InMain::No;
            Some(tasks_list.with(|t| status::spoken_member_label(&member(), t, is_lead, viewing, !viewing)))
        })
        .on_press(open_member)
        .nav_focus_scoped(NavZone::Stage, 1, nav_order, false, move || {
            open_member();
            true
        });

    let header_body = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_start()
        .gap_2p5()
        .min_h(px(if touch { touch_target() - 16.0 } else { 36.0 }))
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .child(mark)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(5.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .min_h(px(22.0))
                        .child(
                            label(move || SharedString::from(member_display_name(&member())), Type::Step)
                                .line_height(px(20.0))
                                .number_of_lines(1)
                                .text_color(crate::ui::paint::FOREGROUND)
                                .min_w(px(0.0))
                                .flex_1()
                                .style_with(move |s| {
                                    s.font_weight(if shown_beside() { STRONG } else { FontWeight::MEDIUM })
                                }),
                        )
                        .child(
                            view()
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
                                .child(when(move || in_main.get() != InMain::No, viewing_pill)),
                        ),
                )
                .child(meta_line),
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
            stop_circle_button(stop_label, shown_beside).test_id(&stop_test_id.get()).on_press(move || {
                let m = untracked(member);
                if let Some(mh) = untracked(|| resolve_member_host(desk, root_host, m.host.as_ref())) {
                    mh.stop(&m.session);
                }
            })
        },
    );
    let from = computed(move || {
        let m = member();
        moves_from(desk, root_host, m.host.as_ref(), &m.session)
    });
    let move_btn = when(
        move || from.get().is_some(),
        move || {
            let name = move || {
                let title = member_display_name(&member());
                tr_args("app.sessions_team.move_m_title_to", &[("m_title", &title)])
            };
            let side = if touch { 28.0 } else { 24.0 };
            small_icon_button_sized(Icon::MoveTo, side, name).test_id(&move_test_id.get()).on_press(move || {
                if let Some(host) = from.get_untracked() {
                    open_move(desk, host, &sid.get());
                }
            })
        },
    );
    let chevron = when(
        move || !shown_beside(),
        || {
            view()
                .w(px(14.0))
                .h(px(22.0))
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(disclosure_chevron(|| false))
        },
    );

    let trailing_actions = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .min_h(px(22.0))
        .flex_shrink_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(view().flex_shrink_0().pointer_events(PointerEvents::Auto).child(move_btn))
        .child(view().flex_shrink_0().pointer_events(PointerEvents::Auto).child(stop_btn))
        .child(view().pointer_events(PointerEvents::None).accessibility_elements_hidden(true).child(chevron));

    let steps =
        computed(move || if shown_beside() || !is_active.get() { Vec::new() } else { member_tree_steps(&member()) });
    let steps_list = when(
        move || steps.with(|s| !s.is_empty()),
        move || {
            dynamic(move || {
                let current_tone = tone.get();
                let current_steps = steps.get();
                untracked(move || {
                    view()
                        .pointer_events(PointerEvents::None)
                        .accessibility_elements_hidden(true)
                        .child(inset_step_rail_list(current_steps, current_tone, MARK_SLOT_W, MARK_GAP))
                        .into_element()
                })
            })
        },
    );

    let outcome_text =
        computed(
            move || {
                if shown_beside() || !steps.with(Vec::is_empty) { None } else { member_outcome_line(&member()) }
            },
        );
    let outcome = when(
        move || outcome_text.with(Option::is_some),
        move || {
            dynamic(move || {
                let Some(text) = outcome_text.get() else {
                    return view().into_element();
                };
                let is_failed = status::is_failed(status::effective_state(&member()));
                view()
                    .pl(px(MARK_SLOT_W + MARK_GAP))
                    .pointer_events(PointerEvents::None)
                    .accessibility_elements_hidden(true)
                    .child(label(text, Type::Micro).number_of_lines(1).style_with(move |s| {
                        if is_failed {
                            s.text_color(crate::ui::paint::DESTRUCTIVE)
                        } else {
                            s.text_color(crate::ui::paint::MUTED_FG)
                        }
                    }))
                    .into_element()
            })
        },
    );

    let made = {
        let pulls = computed(move || github::team_pulls_of(desk, root_host, &member()));
        when(
            move || pulls.with(|pulls| !pulls.is_empty()),
            move || {
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_1p5()
                    .pl(px(MARK_SLOT_W + MARK_GAP))
                    .pointer_events(PointerEvents::BoxNone)
                    .child(github::team_pull_chips(gh, pulls, NavZone::Stage, || true))
            },
        )
    };

    let card_content = view()
        .px_3()
        .py(px(if touch { 11.0 } else { 10.0 }))
        .gap_2()
        .pointer_events(PointerEvents::BoxNone)
        .child(
            view()
                .flex_row()
                .items_start()
                .gap_1p5()
                .pointer_events(PointerEvents::BoxNone)
                .child(header_body)
                .child(trailing_actions),
        )
        .child(steps_list)
        .child(outcome)
        .child(made);

    let member_card = view().relative().test_id(&card_test_id.get()).child(card_btn).child(card_content);

    view().child(when(show_divider, || inset_row_divider(ROSTER_SPINE))).child(member_card)
}

/// Quiet concentric footer link at the bottom of the Team card while unfinished tasks remain,
/// jumping directly to the Tasks tab.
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
                view().p_1p5().child(
                    pressable()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap_2p5()
                        .px_3()
                        .py(px(if touch { 10.0 } else { 8.0 }))
                        .min_h(px(if touch { touch_target() } else { 36.0 }))
                        .rounded(crate::ui::paint::CORNER_SM)
                        .transition_colors()
                        .duration(INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(|| theme().muted.opacity(0.65)))
                        .active(|s| s.bg(|| theme().muted.opacity(0.85)))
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
                                .w(px(MARK_SLOT_W))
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
                        .gap_2p5()
                        .px_3p5()
                        .py_2p5()
                        .min_h(px(if touch { touch_target() } else { 40.0 }))
                        .rounded(crate::ui::paint::CORNER_MD)
                        .bg(crate::ui::paint::ATTENTION_WASH)
                        .border_1()
                        .border_color(|| ink(Ink::Attention).opacity(0.38))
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
            view().gap_2().children(rows).into_element()
        })
    });

    let paused_banner = when(
        move || wakes_paused.get(),
        || {
            view()
                .px_3p5()
                .py_2p5()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(crate::ui::paint::ATTENTION_WASH)
                .border_1()
                .border_color(|| ink(Ink::Attention).opacity(0.38))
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
    let total_members_label = computed(move || {
        let total = count.get() + usize::from(has_lead.get());
        if total == 1 {
            tr("app.sessions_team.one_member")
        } else {
            SharedString::from(tr_args_string("app.sessions_team.n_members", &[("n", &total)]))
        }
    });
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
    let progress_counts = computed(move || {
        tasks_list.with(|list| {
            let (mut done, mut review, mut doing, mut todo) = (0usize, 0usize, 0usize, 0usize);
            for task in list {
                match task.status {
                    TeamTaskStatus::Done => done += 1,
                    TeamTaskStatus::Review => review += 1,
                    TeamTaskStatus::Doing => doing += 1,
                    TeamTaskStatus::Todo | TeamTaskStatus::Removed | TeamTaskStatus::Unknown => todo += 1,
                }
            }
            (list.len(), done, review, doing, todo)
        })
    });

    let summary_header = view()
        .gap_1p5()
        .px_0p5()
        .test_id("team-roster-summary")
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1p5()
                        .child(tree_header_glyph(Icon::People, move || summary_tone.get()))
                        .child(
                            label(heading, Type::Step)
                                .font_weight(STRONG)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::FOREGROUND),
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
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    label(move || summary_text.get(), Type::Micro)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(move || summary_tone.get().summary_color()),
                )
                .child(when(
                    move || count.get() > 0 || has_lead.get(),
                    move || {
                        label(move || total_members_label.get(), Type::Micro)
                            .tabular_nums()
                            .flex_shrink_0()
                            .text_color(crate::ui::paint::MUTED_FG)
                    },
                )),
        )
        .child(when(
            move || progress_counts.get().0 > 0,
            move || {
                dynamic(move || {
                    let (_, done, review, doing, todo) = progress_counts.get();
                    task_progress_bar(done, review, doing, todo)
                })
            },
        ));

    let lead_beside = computed(move || lead.get().is_some_and(|l| panel.member_in_main(&l) == InMain::Beside));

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

    let list_body = view()
        .p_1p5()
        .gap_0p5()
        .child(lead_branch)
        .child(when(
            move || count.get() == 0,
            move || {
                view()
                    .child(when(move || has_lead.get() && !lead_beside.get(), || inset_row_divider(ROSTER_SPINE)))
                    .child(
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
                let show_divider = move || {
                    let idx = at.get();
                    if idx == 0 && !has_lead.get() {
                        return false;
                    }
                    let cur_sel = panel.member_in_main(&m.get()) == InMain::Beside;
                    if cur_sel {
                        return false;
                    }
                    let prev_sel = if idx == 0 {
                        lead_beside.get()
                    } else {
                        members
                            .with(|list| list.get(idx - 1).is_some_and(|p| panel.member_in_main(p) == InMain::Beside))
                    };
                    !prev_sel
                };
                team_roster_branch(panel, gh, move || m.get(), tasks_list, clock, false, order, show_divider)
            },
        ));

    let body =
        view().child(list_body).child(team_tasks_footer(root_host, root_id, members, tasks_list, lead, tab, focused));

    stage_scroll()
        .fading_edge_length(|| FadingEdge::both(px(12.0)))
        .test_id("team-roster")
        .child(
            view().items_center().child(
                view()
                    .w_full()
                    .max_w(px(BOARD_COLUMN))
                    .px_3p5()
                    .pt_3()
                    .pb_4()
                    .gap_3()
                    .child(attention_strip)
                    .child(paused_banner)
                    .child(summary_header)
                    .child(quiet_panel_card(move || any_active.get(), body)),
            ),
        )
        .into_element()
}
