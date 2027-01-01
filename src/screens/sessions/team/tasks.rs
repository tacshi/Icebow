//! The team's tasks in its panel: progress summary, what is active and what waits, who does what,
//! and structured task details with semantic segmented status controls.

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use icebow_proto::{TeamMember, TeamMemberState, TeamSnapshot, TeamTask, TeamTaskEdit, TeamTaskStatus};
use nsh_base::theme;
use nsh_core::{FadingEdge, prelude::*};

use super::{
    BOARD_COLUMN, Entry, FocusedMember, InMain, Panel, dotted, frosted_composer_dock, member_display_name,
    member_is_active, member_subtitle,
    status::{self, task_status_name as status_name},
    task_progress_bar,
};
use crate::{
    keybindings::NavZone,
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Type, brief_text, crisp_ring, disclosure_chevron, fingers, icon, ink,
        inset_row_divider, label, line_arrives, mono, press_scale, pressable, quiet_panel_card, segment_tab,
        segment_track, stage_scroll, touch_hit_slop, touch_target,
    },
};

/// Pipeline order used left-to-right in wide Kanban mode and keyboard navigation ordering.
const COURSE: [TeamTaskStatus; 4] =
    [TeamTaskStatus::Todo, TeamTaskStatus::Doing, TeamTaskStatus::Review, TeamTaskStatus::Done];

/// Active-first order used when stacked vertically in a narrow docked panel.
const STACKED_COURSE: [TeamTaskStatus; 4] =
    [TeamTaskStatus::Doing, TeamTaskStatus::Review, TeamTaskStatus::Todo, TeamTaskStatus::Done];

/// The width from which there is room for all of [`COURSE`] side by side.
const SIDE_BY_SIDE: f32 = 760.0;

/// Shared horizontal content spine inside a concentric task item (`12pt` row pad + `18pt` mark slot + `10pt` gap).
const TASK_SPINE: f32 = 40.0;

/// Default bottom clearance reserved under the scroll content before the composer reports its height.
const INITIAL_COMPOSER_CLEARANCE: f32 = 64.0;

pub(super) const TASK_ENTRY: Entry = Entry {
    asks: "app.sessions_team.add_a_task",
    spoken: "app.sessions_team.add_a_task",
    send: "common.add",
    lead_icon: Some(Icon::Plus),
    send_icon: None,
    multiline: false,
    test_ids: ["team-task-input", "team-task-send"],
};

/// The tasks of a team as the panel shows them.
#[derive(Clone, Copy)]
pub(super) struct Tasks {
    pub panel: Panel,
    /// The new task being written, kept while the panel shows something else.
    pub draft: Signal<String>,
    /// The task whose details show.
    pub opened: Signal<Option<u32>>,
}

/// How a task stands, for its mark and the status cue under its title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Waits,
    Ready,
    /// Its owner has a turn going, or rests between two.
    Doing {
        works: bool,
    },
    NeedsYou,
    /// Its owner stopped or failed before it was done.
    Left,
    Review,
    Done,
}

impl Standing {
    fn of(task: &TeamTask, team: &TeamSnapshot, lead: Option<&TeamMember>) -> Self {
        match task.status {
            TeamTaskStatus::Done | TeamTaskStatus::Removed => return Self::Done,
            TeamTaskStatus::Todo | TeamTaskStatus::Unknown => {
                return if task.waits_for(&team.tasks).is_empty() { Self::Ready } else { Self::Waits };
            }
            TeamTaskStatus::Doing | TeamTaskStatus::Review => {}
        }
        let review = task.status == TeamTaskStatus::Review;
        if review && status::reviewer_state(task, team, lead) == Some(TeamMemberState::NeedsYou) {
            return Self::NeedsYou;
        }
        match status::owner_state(task, team, lead) {
            Some(TeamMemberState::NeedsYou) => Self::NeedsYou,
            Some(TeamMemberState::Stopped | TeamMemberState::Failed) if !review => Self::Left,
            _ if review => Self::Review,
            state => Self::Doing { works: state.is_some_and(member_is_active) },
        }
    }

    /// What it says beside who does the task, if its place in the list does not say it all.
    fn says(self, task: &TeamTask, team: &TeamSnapshot) -> String {
        match self {
            Self::Ready => tr_string("app.sessions_team.task_ready"),
            Self::Waits => {
                let first: Vec<String> = task.waits_for(&team.tasks).iter().map(|id| format!("#{id}")).collect();
                tr_args_string("app.sessions_team.task_after", &[("tasks", &first.join(", "))])
            }
            Self::NeedsYou => tr_string("app.sessions_team.needs_you"),
            Self::Left => tr_string("app.sessions_team.task_owner_stopped"),
            Self::Doing { .. } | Self::Review | Self::Done => String::new(),
        }
    }

    fn mark(self) -> AnyElement {
        let slot = view().w(px(18.0)).h(px(20.0)).items_center().justify_center().flex_shrink_0();
        match self {
            Self::Ready => slot
                .child(
                    view()
                        .size(px(12.0))
                        .rounded_full()
                        .border(px(1.5))
                        .border_color(|| theme().foreground.opacity(0.55)),
                )
                .into_element(),
            Self::Waits => slot
                .text_color(|| theme().muted_foreground.opacity(0.58))
                .child(icon(Icon::DashedCircle, 13.5))
                .into_element(),
            Self::Doing { works: true } => slot.child(crisp_ring(Ink::Live, 13.5)).into_element(),
            Self::Doing { works: false } => slot
                .child(
                    view()
                        .size(px(12.0))
                        .rounded_full()
                        .bg(crate::ui::paint::LIVE_WASH)
                        .border(px(1.5))
                        .border_color(crate::ui::paint::LIVE)
                        .items_center()
                        .justify_center()
                        .child(view().size(px(5.0)).rounded_full().bg(crate::ui::paint::LIVE)),
                )
                .into_element(),
            Self::Review => slot
                .child(
                    view()
                        .size(px(12.0))
                        .rounded_full()
                        .bg(crate::ui::paint::ATTENTION_WASH)
                        .border(px(1.5))
                        .border_color(crate::ui::paint::ATTENTION_TEXT)
                        .items_center()
                        .justify_center()
                        .child(view().size(px(5.0)).rounded_full().bg(crate::ui::paint::ATTENTION_TEXT)),
                )
                .into_element(),
            Self::NeedsYou => slot
                .child(
                    view()
                        .size(px(14.0))
                        .rounded_full()
                        .items_center()
                        .justify_center()
                        .bg(crate::ui::paint::ATTENTION_WASH)
                        .child(view().size(px(7.0)).rounded_full().bg(crate::ui::paint::ATTENTION)),
                )
                .into_element(),
            Self::Left => slot.text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 13.5)).into_element(),
            Self::Done => slot.text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 14.0)).into_element(),
        }
    }
}

/// Shared compact status pill used across task metadata rows.
fn status_pill(text: String, bg: fn() -> AdaptiveColor, fg: fn() -> AdaptiveColor) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.5))
        .rounded(px(5.0))
        .bg(bg)
        .child(label(text, Type::Micro).font_weight(STRONG).text_color(fg))
}

/// Renders localized prerequisite chips (`After [#1] [#2]`, `[#1] [#2] の後`, `在 [#1] [#2] 之后`)
/// with one live status-tinted chip per unresolved dependency.
fn waiting_dep_chips(task: &TeamTask, team: &TeamSnapshot) -> View {
    const SENTINEL: &str = "\u{0000}";
    let template = tr_args_string("app.sessions_team.task_after", &[("tasks", &SENTINEL)]);
    let (prefix, suffix) = template.split_once(SENTINEL).unwrap_or((template.as_str(), ""));
    let prefix = prefix.trim();
    let suffix = suffix.trim();

    let chips: Vec<AnyElement> = task
        .waits_for(&team.tasks)
        .into_iter()
        .map(|dep_id| {
            let dep_status = team.tasks.iter().find(|x| x.id == dep_id).map_or(TeamTaskStatus::Todo, place);
            let (chip_bg, chip_fg) = match dep_status {
                TeamTaskStatus::Doing => (crate::ui::paint::LIVE_WASH, crate::ui::paint::LIVE),
                TeamTaskStatus::Review => (crate::ui::paint::ATTENTION_WASH, crate::ui::paint::ATTENTION_TEXT),
                _ => (crate::ui::paint::MUTED, crate::ui::paint::MUTED_FG),
            };
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap(px(3.5))
                .px_1p5()
                .py(px(1.5))
                .rounded(px(5.0))
                .bg(chip_bg)
                .child(
                    view()
                        .size(px(5.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .accessibility_elements_hidden(true)
                        .bg(move || status_dot_color(dep_status)),
                )
                .child(mono(format!("#{dep_id}"), Type::Micro).tabular_nums().text_color(chip_fg))
                .into_element()
        })
        .collect();

    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1()
        .child(
            (!prefix.is_empty()).then(|| label(prefix.to_owned(), Type::Micro).text_color(crate::ui::paint::MUTED_FG)),
        )
        .children(chips)
        .child(
            (!suffix.is_empty()).then(|| label(suffix.to_owned(), Type::Micro).text_color(crate::ui::paint::MUTED_FG)),
        )
}

/// Which part of [`COURSE`] shows `task`: one a newer Icebow put elsewhere is still to do.
fn place(task: &TeamTask) -> TeamTaskStatus {
    if COURSE.contains(&task.status) { task.status } else { TeamTaskStatus::Todo }
}

fn owner_of<'a>(task: &TeamTask, team: &'a TeamSnapshot) -> Option<&'a TeamMember> {
    let owner = task.owner.as_ref()?;
    team.members.iter().find(|member| member.session == *owner)
}

/// Who does `task`: the session's title and its agent.
fn owner_name(task: &TeamTask, team: &TeamSnapshot) -> String {
    match (owner_of(task, team), &task.owner) {
        (Some(member), _) => dotted([&member_display_name(member), member.agent_name.as_str()]),
        (None, Some(owner)) if *owner == team.root => tr_string("app.sessions_team.lead"),
        (None, Some(owner)) => format!("@{}", owner.0),
        (None, None) => String::new(),
    }
}

fn reviewer_of<'a>(task: &TeamTask, team: &'a TeamSnapshot) -> Option<&'a TeamMember> {
    let reviewer = task.reviewer.as_ref()?;
    team.members.iter().find(|member| member.session == *reviewer)
}

/// Who reviews `task`: the session's title and its agent.
fn reviewer_name(task: &TeamTask, team: &TeamSnapshot) -> String {
    match (reviewer_of(task, team), &task.reviewer) {
        (Some(member), _) => dotted([&member_display_name(member), member.agent_name.as_str()]),
        (None, Some(reviewer)) if *reviewer == team.root => tr_string("app.sessions_team.lead"),
        (None, Some(reviewer)) => format!("@{}", reviewer.0),
        (None, None) => String::new(),
    }
}

fn member_visit_card(
    panel: Panel,
    member: TeamMember,
    role_badge: Option<SharedString>,
    test_id: &'static str,
    a11y_key: &'static str,
    nav: u16,
    touch: bool,
) -> AnyElement {
    if panel.member_in_main(&member) == InMain::Beside {
        return view().into_element();
    }
    let target = FocusedMember::of(&member);
    let title = member_display_name(&member);
    let sub = dotted([&member_subtitle(&member), &format!("@{}", member.session.0)]);
    let glyph = Icon::of_agent(&member.agent_name);
    let visit_press = move || panel.open(target.clone());
    let visit_nav = visit_press.clone();
    pressable()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .min_h(px(if touch { touch_target() } else { 38.0 }))
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::CARD)
        .border(px(0.5))
        .border_color(crate::ui::paint::BORDER)
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::SELECTION).border_color(|| ink(Ink::Live).opacity(0.3)))
        .test_id(test_id)
        .accessibility_label(move || Some(tr(a11y_key)))
        .on_press(visit_press)
        .nav_focus_scoped(NavZone::Stage, 3, nav, false, move || {
            visit_nav();
            true
        })
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_2()
                .child(
                    view()
                        .size(px(22.0))
                        .rounded(px(6.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .bg(crate::ui::paint::CARD)
                        .border(px(0.5))
                        .border_color(crate::ui::paint::BORDER)
                        .text_color(crate::ui::paint::FOREGROUND)
                        .accessibility_elements_hidden(true)
                        .child(icon(glyph, 12.5)),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .min_w(px(0.0))
                                .child(role_badge.map(|badge| {
                                    status_pill(
                                        badge.to_string(),
                                        crate::ui::paint::ATTENTION_WASH,
                                        crate::ui::paint::ATTENTION_TEXT,
                                    )
                                }))
                                .child(
                                    label(title, Type::Meta)
                                        .font_weight(STRONG)
                                        .number_of_lines(1)
                                        .flex_shrink(1.0)
                                        .min_w(px(0.0))
                                        .text_color(crate::ui::paint::FOREGROUND),
                                ),
                        )
                        .child(label(sub, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)),
                ),
        )
        .child(
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_0p5()
                .text_color(crate::ui::paint::LIVE)
                .child(label(Tr("app.sessions_team.inspect"), Type::Micro).font_weight(STRONG))
                .child(icon(Icon::ChevronRight, 12.0)),
        )
        .into_element()
}

fn status_dot_color(status: TeamTaskStatus) -> AdaptiveColor {
    match status {
        TeamTaskStatus::Doing => ink(Ink::Live),
        TeamTaskStatus::Review => ink(Ink::Attention),
        TeamTaskStatus::Done => ink(Ink::Success),
        TeamTaskStatus::Todo | TeamTaskStatus::Removed | TeamTaskStatus::Unknown => {
            theme().muted_foreground.opacity(0.5)
        }
    }
}

/// The place of a control in the order the arrow keys go through the tasks: the row of task `id`
/// under `status`, or the `nth` control of its details.
fn nav_order(status: TeamTaskStatus, id: u32, nth: u16) -> u16 {
    let place = COURSE.iter().position(|place| *place == status).unwrap_or_default() as u16;
    let id = id.min(2047) as u16;
    (place << 14) + (id << 3) + nth.min(7)
}

impl Tasks {
    /// The team's tasks under what each goes through, over a frosted field for a new one. Updates
    /// redraw only the tasks they change and nothing else.
    pub fn show(self, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> AnyElement {
        let across = signal(0.0_f32);
        let composer_h = signal(INITIAL_COMPOSER_CLEARANCE);
        // Side by side shows every column in pipeline order; stacked shows active work first and
        // omits empty groups.
        let places = computed(move || {
            let side_by_side = across.get() >= SIDE_BY_SIDE;
            let tasks = snap().tasks;
            let order = if side_by_side { COURSE } else { STACKED_COURSE };
            let shows = |status: &TeamTaskStatus| side_by_side || tasks.iter().any(|task| place(task) == *status);
            let places: Vec<_> = order.into_iter().filter(|_| !tasks.is_empty()).filter(shows).collect();
            (side_by_side, places)
        });
        let lists = dynamic(move || {
            let (side_by_side, places) = places.get();
            if places.is_empty() {
                let none = label(Tr("app.sessions_team.no_tasks_yet"), Type::Meta).text_pretty();
                return view()
                    .p_6()
                    .pb(move || px(composer_h.get() + 16.0))
                    .items_center()
                    .child(none.text_color(crate::ui::paint::MUTED_FG))
                    .into_element();
            }
            let summary = untracked(|| self.summary_header(snap));
            let lists = places.into_iter().map(|status| self.list(status, side_by_side, snap));
            let lists: Vec<View> = untracked(|| lists.collect());
            let groups = if side_by_side {
                view().flex_row().items_start().gap_3().children(lists)
            } else {
                view().gap_3p5().children(lists)
            };
            let inner = view()
                .w_full()
                .when(!side_by_side, |v| v.max_w(px(BOARD_COLUMN)))
                .px_3p5()
                .pt_3()
                .pb(move || px(composer_h.get() + 12.0))
                .gap_3p5();
            view().items_center().child(inner.child(summary).child(groups)).into_element()
        });
        let add = move || {
            let title = self.draft.get_untracked().trim().to_owned();
            if title.is_empty() {
                return;
            }
            let edit = TeamTaskEdit { title: Some(title), ..TeamTaskEdit::default() };
            if self.panel.root_host.change_task(&untracked(snap).root, edit) {
                self.draft.set(String::new());
            }
        };
        let composer = frosted_composer_dock(TASK_ENTRY.field(self.draft, add))
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .on_layout(move |bounds: &Bounds<Points>| {
                let h = bounds.size.height.0;
                if h > 0.0 && (composer_h.get_untracked() - h).abs() > 0.5 {
                    composer_h.set(h);
                }
            });
        view()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .test_id("team-tasks")
            .on_layout(move |bounds: &Bounds<Points>| {
                let now = bounds.size.width.0;
                if (across.get_untracked() - now).abs() > 0.5 {
                    across.set(now);
                }
            })
            .child(stage_scroll().fading_edge_length(|| FadingEdge::both(px(12.0))).child(lists))
            .child(composer)
            .into_element()
    }

    fn summary_header(self, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> View {
        let stats = computed(move || {
            let team = snap();
            let lead = status::lead_member(self.panel.root_host, &team);
            let total = team.tasks.len();
            let mut done = 0usize;
            let mut review = 0usize;
            let mut doing = 0usize;
            let mut todo = 0usize;
            let mut needs_you = 0usize;
            for task in &team.tasks {
                if Standing::of(task, &team, lead.as_ref()) == Standing::NeedsYou {
                    needs_you += 1;
                }
                match place(task) {
                    TeamTaskStatus::Done => done += 1,
                    TeamTaskStatus::Review => review += 1,
                    TeamTaskStatus::Doing => doing += 1,
                    TeamTaskStatus::Todo | TeamTaskStatus::Removed | TeamTaskStatus::Unknown => todo += 1,
                }
            }
            (total, done, review, doing, todo, needs_you)
        });

        let breakdown = dynamic(move || {
            let (_, _, review, doing, todo, needs_you) = stats.get();
            let mut items: Vec<AnyElement> = Vec::new();
            let mut push = |text: SharedString, color: fn() -> AdaptiveColor, strong: bool| {
                if !items.is_empty() {
                    items.push(
                        label("\u{00b7}", Type::Micro)
                            .text_color(crate::ui::paint::MUTED_FG)
                            .opacity(0.5)
                            .into_element(),
                    );
                }
                let el = label(text, Type::Micro).tabular_nums().text_color(color);
                items.push(if strong { el.font_weight(FontWeight::MEDIUM) } else { el }.into_element());
            };
            if needs_you > 0 {
                push(
                    tr_args("app.sessions_team.n_needs_you", &[("n", &needs_you)]),
                    crate::ui::paint::ATTENTION_TEXT,
                    true,
                );
            }
            if doing > 0 {
                push(tr_args("app.sessions_team.task_n_doing", &[("n", &doing)]), crate::ui::paint::LIVE, true);
            }
            if review > 0 {
                push(
                    tr_args("app.sessions_team.task_n_in_review", &[("n", &review)]),
                    crate::ui::paint::MUTED_FG,
                    false,
                );
            }
            if todo > 0 {
                push(tr_args("app.sessions_team.task_n_todo", &[("n", &todo)]), crate::ui::paint::MUTED_FG, false);
            }
            view().flex_row().flex_wrap().items_center().gap_1p5().children(items).into_element()
        });

        let bar = dynamic(move || {
            let (total, done, review, doing, todo, _) = stats.get();
            if total == 0 {
                return view().into_element();
            }
            task_progress_bar(done, review, doing, todo).into_element()
        });

        view()
            .gap_1p5()
            .px_0p5()
            .test_id("team-tasks-summary")
            .child(
                view()
                    .flex_row()
                    .items_baseline()
                    .justify_between()
                    .gap_2()
                    .child(
                        label(move || status::done_line(&snap()), Type::Meta)
                            .font_weight(STRONG)
                            .tabular_nums()
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(breakdown),
            )
            .child(bar)
    }

    fn list(
        self,
        status: TeamTaskStatus,
        side_by_side: bool,
        snap: impl Fn() -> TeamSnapshot + Copy + 'static,
    ) -> View {
        let tasks = computed(move || snap().tasks.into_iter().filter(|task| place(task) == status).collect::<Vec<_>>());
        let count = move || tasks.with(Vec::len);
        // Memoize non-emptiness so adding/moving tasks within a group updates `each` in place
        // without remounting `quiet_tree_card` or replaying open-detail animations.
        let has_tasks = computed(move || count() > 0);
        let is_active_group = matches!(status, TeamTaskStatus::Doing | TeamTaskStatus::Review);
        let has_live = move || {
            tasks.with(|list| {
                let team = snap();
                let lead = status::lead_member(self.panel.root_host, &team);
                match status {
                    TeamTaskStatus::Doing => list.iter().any(|task| {
                        matches!(Standing::of(task, &team, lead.as_ref()), Standing::Doing { works: true })
                    }),
                    TeamTaskStatus::Review => list
                        .iter()
                        .any(|task| status::reviewer_state(task, &team, lead.as_ref()).is_some_and(member_is_active)),
                    _ => false,
                }
            })
        };
        let heading = view()
            .flex_row()
            .items_center()
            .justify_between()
            .px_1()
            .pb_1p5()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(
                        view()
                            .size(px(6.0))
                            .rounded_full()
                            .flex_shrink_0()
                            .accessibility_elements_hidden(true)
                            .bg(move || status_dot_color(status)),
                    )
                    .child(label(move || status_name(status), Type::Micro).font_weight(STRONG).text_color(move || {
                        if is_active_group { theme().foreground } else { theme().muted_foreground }
                    })),
            )
            .child(
                view().px_1p5().py(px(1.0)).rounded_full().bg(crate::ui::paint::MUTED).child(
                    label(move || SharedString::from(count().to_string()), Type::Micro)
                        .tabular_nums()
                        .text_color(crate::ui::paint::MUTED_FG),
                ),
            );
        let rows = move || {
            view().p_1p5().gap_0p5().child(each(
                move || tasks.get(),
                |task: &TeamTask| task.id,
                move |task, at| {
                    let id = task.with_untracked(|task| task.id);
                    let is_open = move || self.opened.get() == Some(id);
                    let show_divider = move || {
                        let idx = at.get();
                        if idx == 0 || is_open() {
                            return false;
                        }
                        let prev_open =
                            tasks.with(|list| list.get(idx - 1).is_some_and(|p| self.opened.get() == Some(p.id)));
                        !prev_open
                    };
                    let item = view()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .border_1()
                        .transition_colors()
                        .duration(INSTANT)
                        .ease_out()
                        .style_with(move |s| {
                            if is_open() {
                                s.bg(|| theme().muted.opacity(0.55)).border_color(|| theme().border.opacity(0.65))
                            } else {
                                s.bg(|| theme().card.opacity(0.0)).border_color(|| theme().border.opacity(0.0))
                            }
                        })
                        .child(self.row(task, snap))
                        .child(when(is_open, move || self.details(task, snap)));
                    view().child(when(show_divider, || inset_row_divider(TASK_SPINE))).child(item)
                },
            ))
        };
        let card = when(move || has_tasks.get(), move || quiet_panel_card(has_live, rows()));
        let empty_col = when(
            move || side_by_side && !has_tasks.get(),
            || {
                view()
                    .py_4()
                    .px_3()
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(|| theme().border.opacity(0.65))
                    .items_center()
                    .child(
                        label(Tr("app.sessions_team.task_none_in_column"), Type::Micro)
                            .text_color(crate::ui::paint::MUTED_FG)
                            .opacity(0.75),
                    )
            },
        );
        let list =
            view().test_id(&format!("team-tasks-{}", status.as_str())).child(heading).child(card).child(empty_col);
        if side_by_side { list.flex_1().min_w(px(0.0)) } else { list.w_full() }
    }

    fn row(self, task: ReadSignal<TeamTask>, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> impl IntoElement {
        let touch = fingers();
        let (id, order) = task.with_untracked(|task| (task.id, nav_order(place(task), task.id, 0)));
        let standing = computed(move || {
            task.with(|task| {
                let team = snap();
                let lead = status::lead_member(self.panel.root_host, &team);
                Standing::of(task, &team, lead.as_ref())
            })
        });
        let is_open = move || self.opened.get() == Some(id);
        let turn = move || self.opened.update(|opened| *opened = (*opened != Some(id)).then_some(id));
        let under_spoken = computed(move || {
            task.with(|task| {
                let team = snap();
                let reviewer_spoken = if task.status == TeamTaskStatus::Review {
                    let rev = reviewer_name(task, &team);
                    if rev.is_empty() {
                        String::new()
                    } else {
                        tr_args_string("app.sessions_team.task_reviewer", &[("name", &rev)])
                    }
                } else {
                    String::new()
                };
                dotted([&standing.get().says(task, &team), &owner_name(task, &team), &reviewer_spoken])
            })
        });
        let mark = dynamic(move || {
            let standing = standing.get();
            untracked(|| standing.mark())
        });
        let meta_row = dynamic(move || {
            let t = task.get();
            let team = snap();
            let stand = standing.get();
            let says = stand.says(&t, &team);
            let owner = owner_of(&t, &team);
            let owner_text = owner_name(&t, &team);

            let mut parts: Vec<AnyElement> = vec![
                mono(format!("#{id}"), Type::Micro)
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .opacity(0.8)
                    .into_element(),
            ];
            let sep = || {
                label("\u{00b7}", Type::Micro)
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .opacity(0.45)
                    .into_element()
            };

            if !says.is_empty() {
                parts.push(sep());
                let cue: AnyElement = match stand {
                    Standing::Ready => {
                        status_pill(says, crate::ui::paint::LIVE_WASH, crate::ui::paint::LIVE).into_element()
                    }
                    Standing::Waits => waiting_dep_chips(&t, &team).into_element(),
                    Standing::NeedsYou => {
                        status_pill(says, crate::ui::paint::ATTENTION_WASH, crate::ui::paint::ATTENTION_TEXT)
                            .into_element()
                    }
                    Standing::Left => {
                        status_pill(says, crate::ui::paint::DANGER_WASH, crate::ui::paint::DESTRUCTIVE).into_element()
                    }
                    Standing::Doing { .. } | Standing::Review | Standing::Done => view().into_element(),
                };
                parts.push(cue);
            }

            if !owner_text.is_empty() {
                parts.push(sep());
                let glyph = owner.map(|m| {
                    view()
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .accessibility_elements_hidden(true)
                        .child(icon(Icon::of_agent(&m.agent_name), 11.5))
                });
                parts.push(
                    view()
                        .flex_row()
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1()
                        .child(glyph)
                        .child(
                            label(owner_text, Type::Micro)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .into_element(),
                );
            }

            if t.status == TeamTaskStatus::Review {
                let rev_text = reviewer_name(&t, &team);
                if !rev_text.is_empty() {
                    parts.push(sep());
                    let rev_glyph = reviewer_of(&t, &team).map(|m| {
                        view()
                            .flex_shrink_0()
                            .text_color(crate::ui::paint::ATTENTION_TEXT)
                            .accessibility_elements_hidden(true)
                            .child(icon(Icon::of_agent(&m.agent_name), 11.0))
                    });
                    let rev_label = tr_args("app.sessions_team.task_reviewer", &[("name", &rev_text)]);
                    parts.push(
                        view()
                            .flex_row()
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .py(px(1.5))
                            .rounded(px(5.0))
                            .bg(crate::ui::paint::ATTENTION_WASH)
                            .test_id(&format!("team-task-{id}-reviewer"))
                            .child(rev_glyph)
                            .child(
                                label(rev_label, Type::Micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .text_color(crate::ui::paint::ATTENTION_TEXT),
                            )
                            .into_element(),
                    );
                }
            }

            view().flex_row().flex_wrap().items_center().gap_1p5().children(parts).into_element()
        });

        let is_done = move || standing.get() == Standing::Done;

        pressable()
            .w_full()
            .flex_row()
            .items_start()
            .gap_2p5()
            .px_3()
            .py(px(if touch { 10.5 } else { 9.0 }))
            .min_h(px(if touch { touch_target() } else { 38.0 }))
            .rounded(crate::ui::paint::CORNER_SM)
            .transition_colors()
            .duration(INSTANT)
            .ease_out()
            .hover(move |s| {
                s.bg(move || if is_open() { theme().card.opacity(0.0) } else { theme().muted.opacity(0.65) })
            })
            .active(move |s| {
                s.bg(move || if is_open() { theme().card.opacity(0.0) } else { theme().muted.opacity(0.85) })
            })
            .test_id(&format!("team-task-{id}"))
            .accessibility_label(move || {
                let said = task.with(|task| format!("#{id} {}, {}", task.title, status_name(place(task))));
                Some(
                    under_spoken
                        .with(|under| if under.is_empty() { said.into() } else { format!("{said}, {under}").into() }),
                )
            })
            .expanded(move || Some(is_open()))
            .on_press(turn)
            .nav_focus_scoped(NavZone::Stage, 3, order, false, move || {
                turn();
                true
            })
            .child(mark)
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_1()
                    .child(
                        label(move || SharedString::from(task.with(|task| task.title.clone())), Type::Step)
                            .line_height(px(19.0))
                            .font_weight(FontWeight::MEDIUM)
                            .style_with(move |s| {
                                if is_done() {
                                    s.text_color(crate::ui::paint::MUTED_FG).line_through()
                                } else {
                                    s.text_color(crate::ui::paint::FOREGROUND)
                                }
                            }),
                    )
                    .child(meta_row),
            )
            .child(
                view()
                    .w(px(18.0))
                    .h(px(20.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .child(disclosure_chevron(is_open)),
            )
    }

    /// Expanded task details aligned to [`TASK_SPINE`]: description prose, inspectable owner card,
    /// prerequisite list with live status, semantic segmented status switcher, and remove action.
    fn details(self, task: ReadSignal<TeamTask>, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> View {
        let words = move || SharedString::from(task.with(|task| task.details.clone()));
        let owner = computed(move || {
            task.with(|task| {
                let team = snap();
                if let Some(member) = owner_of(task, &team) {
                    return Some(member.clone());
                }
                if task.owner.as_ref() == Some(&team.root) {
                    return status::lead_member(self.panel.root_host, &team);
                }
                None
            })
        });
        let reviewer = computed(move || {
            task.with(|task| {
                let team = snap();
                if task.reviewer.is_some() && task.reviewer == task.owner {
                    return None;
                }
                if let Some(member) = reviewer_of(task, &team) {
                    return Some(member.clone());
                }
                if task.reviewer.as_ref() == Some(&team.root) {
                    return status::lead_member(self.panel.root_host, &team);
                }
                None
            })
        });
        let (id, at) = task.with_untracked(|task| (task.id, place(task)));
        let touch = fingers();

        let visit = dynamic(move || {
            let Some(member) = owner.get() else {
                return view().into_element();
            };
            member_visit_card(
                self.panel,
                member,
                None,
                "team-task-owner",
                "app.sessions_team.open_its_session",
                nav_order(at, id, 1),
                touch,
            )
        });

        let visit_reviewer = dynamic(move || {
            let Some(member) = reviewer.get() else {
                return view().into_element();
            };
            member_visit_card(
                self.panel,
                member,
                Some(tr("app.sessions_team.reviewer")),
                "team-task-reviewer",
                "app.sessions_team.open_reviewer_session",
                nav_order(at, id, 2),
                touch,
            )
        });

        let deps_list = dynamic(move || {
            let after = task.with(|t| t.after.clone());
            if after.is_empty() {
                return view().into_element();
            }
            let team = snap();
            let rows: Vec<AnyElement> = after
                .into_iter()
                .map(|dep_id| {
                    let dep = team.tasks.iter().find(|x| x.id == dep_id);
                    let dep_status = dep.map_or(TeamTaskStatus::Todo, place);
                    let dep_title: SharedString = dep
                        .map(|d| SharedString::from(d.title.clone()))
                        .unwrap_or_else(|| SharedString::from(format!("#{dep_id}")));
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(crate::ui::paint::MUTED)
                        .child(
                            view()
                                .size(px(5.5))
                                .rounded_full()
                                .flex_shrink_0()
                                .accessibility_elements_hidden(true)
                                .bg(move || status_dot_color(dep_status)),
                        )
                        .child(
                            mono(format!("#{dep_id}"), Type::Micro)
                                .tabular_nums()
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(
                            label(dep_title, Type::Micro)
                                .flex_1()
                                .min_w(px(0.0))
                                .number_of_lines(1)
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .child(
                            label(status_name(dep_status), Type::Micro)
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .into_element()
                })
                .collect();
            view()
                .gap_1()
                .child(
                    label(Tr("app.sessions_team.task_depends_on"), Type::Micro)
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .children(rows)
                .into_element()
        });

        let moves = dynamic(move || {
            let now = task.with(place);
            let scale = press_scale(false);
            let seg_h = if touch { 28.0 } else { 22.0 };
            let mut nav_idx = 3u16;
            let segments: Vec<AnyElement> =
                COURSE
                    .into_iter()
                    .map(|status| {
                        let is_current = status == now;
                        let press = move || {
                            if is_current {
                                return;
                            }
                            let edit = TeamTaskEdit { task: Some(id), status: Some(status), ..TeamTaskEdit::default() };
                            self.panel.root_host.change_task(&untracked(snap).root, edit);
                        };
                        let mut btn = segment_tab(move || is_current, seg_h).on_press(press);
                        if !is_current {
                            let nth = nav_idx;
                            nav_idx += 1;
                            btn = btn
                                .active(move |s| s.scale(scale))
                                .test_id(&format!("team-task-to-{}", status.as_str()))
                                .nav_focus_scoped(NavZone::Stage, 3, nav_order(at, id, nth), false, move || {
                                    press();
                                    true
                                });
                        }
                        btn.child(
                            label(move || status_name(status), Type::Micro)
                                .number_of_lines(1)
                                .font_weight(if is_current { STRONG } else { FontWeight::MEDIUM }),
                        )
                        .into_element()
                    })
                    .collect();

            let segmented = segment_track("app.sessions_team.task_status_group", seg_h).children(segments);

            let remove_h = if touch { 30.0 } else { 24.0 };
            let remove_slop = touch_hit_slop(remove_h);
            let remove_press = move || {
                let edit =
                    TeamTaskEdit { task: Some(id), status: Some(TeamTaskStatus::Removed), ..TeamTaskEdit::default() };
                self.panel.root_host.change_task(&untracked(snap).root, edit);
            };
            let remove = pressable()
                .flex_row()
                .items_center()
                .justify_center()
                .gap_1()
                .h(px(remove_h))
                .when(!is_desktop(), |b| b.min_w(px(touch_target())).hit_slop(remove_slop))
                .px_2()
                .rounded(px(6.0))
                .text_color(crate::ui::paint::MUTED_FG)
                .transition_colors()
                .duration(INSTANT)
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::DANGER_WASH).text_color(crate::ui::paint::DESTRUCTIVE))
                .active(move |s| {
                    s.bg(crate::ui::paint::DANGER_WASH).text_color(crate::ui::paint::DESTRUCTIVE).scale(scale)
                })
                .test_id("team-task-to-removed")
                .on_press(remove_press)
                .nav_focus_scoped(NavZone::Stage, 3, nav_order(at, id, 7), false, move || {
                    remove_press();
                    true
                })
                .child(icon(Icon::Trash, 12.0))
                .child(label(Tr("common.remove"), Type::Micro).font_weight(FontWeight::MEDIUM));

            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .pt_2()
                .border_t(px(0.5))
                .border_color(|| theme().border.opacity(0.65))
                .child(segmented)
                .child(remove)
                .into_element()
        });

        let arrives = motion().entering(line_arrives());
        view()
            .bind_motion(&arrives)
            .pl(px(TASK_SPINE))
            .pr_3()
            .pb_3()
            .gap_2p5()
            .test_id("team-task-details")
            .child(when(move || !words().is_empty(), move || brief_text(words, Type::Meta)))
            .child(visit)
            .child(visit_reviewer)
            .child(deps_list)
            .child(moves)
    }
}

#[cfg(test)]
mod tests {
    use icebow_client::Update;
    use icebow_proto::{SessionId, SessionState, SessionSummary, SessionTeam};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::{
        super::{TeamSurface, TeamTab, tests::sample_snapshot},
        *,
    };
    use crate::{
        desk::Desk,
        screens::{github, sessions::inbox::gone},
        stage::{Presentation, Surface, SurfaceContext},
        ui::LineField,
    };

    fn task(id: u32, status: TeamTaskStatus, owner: Option<&str>, after: &[u32]) -> TeamTask {
        let owner = owner.map(|owner| SessionId(owner.into()));
        TeamTask { id, title: format!("Task {id}"), status, owner, after: after.to_vec(), ..TeamTask::default() }
    }

    #[test]
    fn a_task_stands_as_its_owner_does_and_says_what_its_place_does_not() {
        let mut team = sample_snapshot();
        team.members[1].state = TeamMemberState::Stopped;
        team.tasks = vec![
            task(1, TeamTaskStatus::Doing, Some("w-fe"), &[]),
            task(2, TeamTaskStatus::Doing, Some("w-gpu"), &[]),
            task(3, TeamTaskStatus::Review, Some("w-gpu"), &[]),
            task(4, TeamTaskStatus::Doing, Some("w-root"), &[]),
            task(5, TeamTaskStatus::Todo, None, &[1, 2]),
            task(6, TeamTaskStatus::Todo, None, &[]),
            task(7, TeamTaskStatus::Done, Some("w-gpu"), &[]),
        ];
        let stands: Vec<_> = team.tasks.iter().map(|task| Standing::of(task, &team, None)).collect();
        assert_eq!(
            stands,
            [
                Standing::NeedsYou,
                Standing::Left,
                Standing::Review,
                Standing::Doing { works: false },
                Standing::Waits,
                Standing::Ready,
                Standing::Done
            ]
        );
        let running_lead = status::lead_member_from_summary(
            &SessionSummary {
                state: SessionState::Running,
                settled: false,
                turns: 2,
                ..gone(&SessionId("w-root".into()))
            },
            &team.title,
        );
        assert_eq!(Standing::of(&team.tasks[3], &team, Some(&running_lead)), Standing::Doing { works: true });
        let blocked_lead = status::lead_member_from_summary(
            &SessionSummary {
                state: SessionState::Waiting,
                settled: false,
                turns: 2,
                ..gone(&SessionId("w-root".into()))
            },
            &team.title,
        );
        assert_eq!(Standing::of(&team.tasks[3], &team, Some(&blocked_lead)), Standing::NeedsYou);
        let says = |at: usize| stands[at].says(&team.tasks[at], &team);
        assert_eq!([says(1), says(2), says(4), says(5)], ["Owner stopped", "", "After #1, #2", "Ready"]);
        assert_eq!(owner_name(&team.tasks[0], &team), "Frontend panel \u{b7} Codex");
        assert_eq!(owner_name(&team.tasks[3], &team), "Lead");
        assert_eq!((status::left_to_do(&team), status::done_line(&team).to_string()), (6, "1 of 7 done".to_owned()));

        // An In-review task with a blocked reviewer surfaces NeedsYou, and reviewer_name formats
        // members, Lead, and fallback session IDs cleanly.
        let mut reviewed = task(8, TeamTaskStatus::Review, Some("w-gpu"), &[]);
        reviewed.reviewer = Some(SessionId("w-fe".into()));
        assert_eq!(Standing::of(&reviewed, &team, None), Standing::NeedsYou);
        assert_eq!(reviewer_name(&reviewed, &team), "Frontend panel \u{b7} Codex");
        reviewed.reviewer = Some(SessionId("w-root".into()));
        assert_eq!(reviewer_name(&reviewed, &team), "Lead");
        assert_eq!(Standing::of(&reviewed, &team, Some(&running_lead)), Standing::Review);
        assert_eq!(Standing::of(&reviewed, &team, Some(&blocked_lead)), Standing::NeedsYou);
    }

    #[test]
    fn a_team_that_is_only_planned_opens_on_its_tasks() {
        let mut team = sample_snapshot();
        team.tasks = vec![task(1, TeamTaskStatus::Todo, None, &[])];
        assert_eq!(TeamTab::Members.opening(&team, true), TeamTab::Members);
        team.members.clear();
        assert_eq!(TeamTab::Members.opening(&team, true), TeamTab::Tasks);
        // Auto teams with no members and no tasks yet also open on Tasks.
        team.tasks.clear();
        assert_eq!(TeamTab::Members.opening(&team, true), TeamTab::Tasks);
        assert_eq!(TeamTab::Board.opening(&team, true), TeamTab::Board);
        assert_eq!(TeamTab::Tasks.opening(&team, false), TeamTab::Members);
    }

    /// The panel of a team whose lead has only planned: two tasks, the second after the first. The
    /// button starts a session for the first.
    #[component]
    fn PlannedHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-tasks-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let root = SessionId("w-root".into());
        let lead = SessionSummary {
            state: SessionState::Running,
            team: Some(SessionTeam {
                root: root.clone(),
                root_host: None,
                root_computer: None,
                is_root: true,
                working: 0,
                waiting: 0,
                needs_you: 0,
                total_members: 0,
                has_tasks: true,
                planned: false,
            }),
            ..gone(&root)
        };
        let mut team = sample_snapshot();
        let mut members = std::mem::take(&mut team.members);
        members.truncate(1);
        members[0].state = TeamMemberState::Working;
        let first = task(1, TeamTaskStatus::Todo, None, &[]);
        team.tasks = vec![
            TeamTask { details: "They survive a restart.".into(), ..first },
            task(2, TeamTaskStatus::Todo, None, &[1]),
        ];
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::SupportsTeamTasks(true));
        host.hear_for_test(Update::Sessions(vec![lead, gone(&SessionId("w-fe".into()))]));
        host.hear_for_test(Update::Team(Box::new(team.clone())));
        host.open(&root);

        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let surface = TeamSurface::new(desk, gh);
        let ctx = SurfaceContext {
            stage: desk.stage(),
            presentation: computed(|| Presentation::Docked),
            active: computed(|| true),
            in_switcher: computed(|| false),
            field: LineField::default(),
        };
        let team_for_add = team.clone();
        let members_for_add = members.clone();
        let start = move || {
            let mut team = team.clone();
            team.members.clone_from(&members);
            (team.tasks[0].status, team.tasks[0].owner) = (TeamTaskStatus::Doing, Some(members[0].session.clone()));
            host.hear_for_test(Update::Team(Box::new(team)));
        };
        let add_todo = move || {
            let mut team = team_for_add.clone();
            team.members.clone_from(&members_for_add);
            team.tasks.push(task(3, TeamTaskStatus::Todo, None, &[]));
            host.hear_for_test(Update::Team(Box::new(team)));
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .child(nsh_base::button().test_id("start").on_press(start.clone()).child(text("Start")))
                        .child(nsh_base::button().test_id("add-todo").on_press(add_todo.clone()).child(text("Add"))),
                )
                .child(view().h(px(40.0)).children(surface.header_leading(ctx)))
                .child(surface.body(ctx))
        })
    }

    fn planned(width: f32) -> Headless {
        let mut config = EngineConfig::new(Root::of::<PlannedHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(width), Points(720.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:team-task-1").unwrap();
        app
    }

    #[test]
    fn a_planned_team_shows_what_is_ready_and_a_started_task_leads_to_its_session() {
        let mut app = planned(420.0);
        app.wait_for("id:team-tasks-summary").unwrap();
        app.wait_for("text:0 of 2 done").unwrap();
        app.wait_for("text:Ready").unwrap();
        app.wait_for("label:/#2 Task 2, To do, After #1/").unwrap();
        app.wait_for("text:After").unwrap();
        let shows = |app: &Headless, what: &str| app.screen().layout(what).unwrap().is_some();
        assert!(shows(&app, "id:team-tab-tasks") && !shows(&app, "id:team-tasks-doing"));

        assert!(app.screen().selected("id:team-tab-tasks").unwrap());
        let unfolded = |app: &Headless| app.screen().accessibility_state("id:team-task-1").unwrap().expanded;
        assert_eq!(unfolded(&app), Some(false));
        app.press("id:team-task-1").unwrap();
        app.wait_for("text:They survive a restart.").unwrap();
        app.wait_for("id:team-task-to-doing").unwrap();
        assert_eq!(unfolded(&app), Some(true));

        // It moves once the team's computer says so, not at the press.
        app.press("id:team-task-to-doing").unwrap();
        assert!(!shows(&app, "id:team-tasks-doing"));
        assert!(!shows(&app, "id:team-task-owner") && !shows(&app, "id:team-task-to-todo"));

        // Its details stay open as it moves on, and active Doing moves above Todo when stacked.
        app.press("id:start").unwrap();
        app.wait_for("id:team-tasks-doing").unwrap();
        app.wait_for("text:Frontend panel \u{b7} Codex").unwrap();
        let doing_y = app.screen().layout("id:team-tasks-doing").unwrap().unwrap().bounds.origin.y.0;
        let todo_y = app.screen().layout("id:team-tasks-todo").unwrap().unwrap().bounds.origin.y.0;
        assert!(doing_y < todo_y, "stacked tasks put active Doing ({doing_y}) above Todo ({todo_y})");

        app.press("id:team-task-owner").unwrap();
        app.wait_for("id:team-member-feed").unwrap();
    }

    #[test]
    fn a_new_task_is_kept_in_its_field_until_the_teams_computer_can_be_asked() {
        let mut app = planned(420.0);
        app.type_text("id:team-task-input", "Check drafts on Windows").unwrap();
        app.press("id:team-task-send").unwrap();
        assert_eq!(app.screen().input_text("id:team-task-input").unwrap(), Some("Check drafts on Windows"));
    }

    #[test]
    fn the_arrow_keys_go_down_the_tasks_and_through_the_details_of_each() {
        let at = |status, id, nth| nav_order(status, id, nth);
        let (todo, done) = (TeamTaskStatus::Todo, TeamTaskStatus::Done);
        let order =
            [at(todo, 1, 0), at(todo, 1, 1), at(todo, 1, 7), at(todo, 2, 0), at(todo, u32::MAX, 7), at(done, 1, 0)];
        assert!(order.is_sorted_by(|one, next| one < next), "{order:?}");
    }

    #[test]
    fn tasks_go_side_by_side_where_there_is_room() {
        let app = &mut planned(1000.0);
        app.wait_for("id:team-tasks-done").unwrap();
        let lefts = ["todo", "doing", "review", "done"].map(|place| {
            let bounds = app.screen().layout(&format!("id:team-tasks-{place}")).unwrap().unwrap().bounds;
            (bounds.origin.y.0, bounds.origin.x.0)
        });
        assert!(lefts.windows(2).all(|two| two[0].0 == two[1].0 && two[0].1 + 200.0 < two[1].1), "{lefts:?}");
    }

    #[test]
    fn task_title_metadata_and_details_share_one_content_spine() {
        let mut app = planned(420.0);
        app.press("id:team-task-1").unwrap();
        app.wait_for("text:They survive a restart.").unwrap();
        let left_of = |query: &str| app.screen().layout(query).unwrap().expect(query).bounds.origin.x.0;
        let title_x = left_of("text:Task 1");
        let id_x = left_of("text:#1 >> nth=0");
        let details_x = left_of("text:They survive a restart.");
        assert!(
            (title_x - id_x).abs() < 0.5 && (title_x - details_x).abs() < 0.5,
            "title ({title_x}), #id ({id_x}), and details ({details_x}) must share one leading spine"
        );
    }

    #[test]
    fn adding_a_sibling_task_keeps_open_task_details_mounted() {
        let mut app = planned(420.0);
        app.press("id:team-task-1").unwrap();
        app.wait_for("text:They survive a restart.").unwrap();
        assert_eq!(app.screen().accessibility_state("id:team-task-1").unwrap().expanded, Some(true));

        app.press("id:add-todo").unwrap();
        app.wait_for("id:team-task-3").unwrap();
        app.wait_for("text:0 of 3 done").unwrap();
        assert_eq!(app.screen().accessibility_state("id:team-task-1").unwrap().expanded, Some(true));
        assert!(app.screen().layout("text:They survive a restart.").unwrap().is_some());
    }
}
