//! Styled card-based Goal sidebar controls, rows, inline editors, completion confirmation dialog,
//! and composer goal pills.
//!
//! Motion inventory:
//! - Card arrival (`goal_card`): `motion::result_arrives()` (subtle fade/rise on open; instant
//!   under reduced motion).
//! - Complete confirmation dialog (`goal_complete_confirm_dialog`): `ModalAnimation::Fade` on the
//!   dialog overlay paired with `motion::result_arrives()` on the card (instant under reduced motion).
//! - Project search field (`goal_project_search`): `motion::INSTANT` border/background focus
//!   transition.
//! - Pressable controls (fold header, goal rows, action bar, icon buttons, session rows,
//!   composer pill): `motion::INSTANT` hover/active surface transitions with subtle press scale
//!   (`motion::press_scale`).

use nsh_base::{ButtonElement, input, theme};
use nsh_core::{element::IntoChild, prelude::*};

use crate::ui::{
    button::{Size, Variant, button, focus_ring, hint_on, icon_text_button, mobile_hit_slop, small_icon_button},
    icons::{Icon, icon, icon_of},
    motion,
    status::project_dot,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

/// Visual tone for a goal's status pill and list indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalTone {
    Neutral,
    Live,
    Attention,
    Success,
}

impl GoalTone {
    fn dot_ink(self) -> AdaptiveColor {
        match self {
            Self::Neutral => theme().muted_foreground.opacity(0.5),
            Self::Live => tokens::ink(Ink::Live),
            Self::Attention => tokens::ink(Ink::Attention),
            Self::Success => tokens::ink(Ink::Success),
        }
    }

    fn text_ink(self) -> AdaptiveColor {
        match self {
            Self::Neutral => theme().muted_foreground,
            Self::Live => tokens::ink(Ink::Live),
            Self::Attention => tokens::ink(Ink::AttentionText),
            Self::Success => tokens::ink(Ink::Success),
        }
    }

    fn badge_bg(self) -> AdaptiveColor {
        match self {
            Self::Neutral => theme().muted,
            Self::Live => tokens::ink(Ink::LiveWash),
            Self::Attention => tokens::ink(Ink::AttentionWash),
            Self::Success => tokens::ink(Ink::Success).opacity(0.13),
        }
    }
}

/// Visual tone for a linked session's run state inside the Goal detail card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalSessionTone {
    Attention,
    Live,
    Neutral,
}

/// Visual tone for a linked session's CI state inside the Goal detail card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalCiTone {
    Success,
    Danger,
    Neutral,
}

/// What a linked session row displays inside a Goal detail card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalSessionItem {
    pub title: SharedString,
    pub coordinator: bool,
    pub state: &'static str,
    pub state_tone: GoalSessionTone,
    pub ci: Option<(&'static str, GoalCiTone)>,
    pub files: Option<SharedString>,
}

fn sidebar_hover_bg() -> AdaptiveColor {
    if is_desktop() && tokens::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted }
}

fn compact_icon_button(
    glyph: impl Fn() -> Icon + Copy + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    on_sidebar: bool,
) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = if is_desktop() { if tokens::fingers() { 28.0 } else { 24.0 } } else { 32.0 };
    let mut btn = nsh_base::button()
        .size(px(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(move |s| {
            s.bg(move || if on_sidebar { sidebar_hover_bg() } else { theme().muted }).text_color(|| theme().foreground)
        })
        .active(move |s| s.bg(|| theme().border).scale(scale))
        .style_when(active, move |s| {
            s.bg(move || if on_sidebar { sidebar_hover_bg() } else { theme().muted }).text_color(|| theme().foreground)
        })
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(hint_on(name, Placement::Bottom))
        .child(icon_of(glyph, 14.0));
    if !is_desktop() {
        let reach = ((tokens::touch_target() - side) / 2.0).max(0.0);
        btn = btn.hit_slop(EdgeInsets::all(px(reach)));
    }
    btn
}

/// Collapsible `Goals` section header matching `fold()`'s left-aligned chevron + tabular count
/// rhythm, paired with a right-aligned `+` trigger to start a new goal in one click.
pub fn goals_fold_header(
    open_count: impl Fn() -> usize + Copy + 'static,
    has_active: impl Fn() -> bool + Copy + 'static,
    expanded: impl Fn() -> bool + Copy + 'static,
    creating: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + 'static,
    on_new: impl Fn() + 'static,
) -> View {
    let toggle = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .min_h(px(if tokens::fingers() { tokens::small() } else { 0.0 }))
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(sidebar_hover_bg).text_color(|| theme().foreground))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .test_id("goals")
        .accessibility_label(move || {
            let n = open_count();
            let state = if expanded() { "shown" } else { "folded" };
            Some(SharedString::from(format!("Goals: {n} open, {state}")))
        })
        .on_press(on_toggle)
        .child(icon_of(move || if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0))
        .child(label("Goals", Type::Meta).font_weight(STRONG))
        .child(when(
            move || open_count() > 0,
            move || label(move || SharedString::from(open_count().to_string()), Type::Meta).tabular_nums(),
        ))
        .child(when(
            move || !expanded() && has_active(),
            move || view().size(px(6.0)).ml_0p5().rounded_full().bg(|| tokens::ink(Ink::Live)),
        ));

    let add = compact_icon_button(
        move || if creating() { Icon::Close } else { Icon::Plus },
        move || SharedString::from(if creating() { "Cancel new goal" } else { "New goal" }),
        creating,
        true,
    )
    .test_id("new-goal")
    .on_press(on_new);

    view().flex_row().items_center().justify_between().gap_2().pr_1().child(toggle).child(add)
}

/// Elevated sidebar card container shared by the Goal detail inspector and inline creation flow.
pub fn goal_card<M>(content: impl IntoChild<M>) -> View {
    let arrives = motion().entering(motion::result_arrives());
    view()
        .bind_motion(&arrives)
        .mx_0p5()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .child(content)
}

/// Hairline separator spanning edge-to-edge inside a [`goal_card`].
pub fn goal_divider() -> View {
    view().w_full().h(px(1.0)).bg(|| theme().border)
}

/// Two-line scannable Goal list row matching Alton's sidebar session row rhythm.
#[allow(clippy::too_many_arguments)]
pub fn goal_list_row(
    project: SharedString,
    project_hue_key: &str,
    title: SharedString,
    status: SharedString,
    tone: GoalTone,
    session_count: usize,
    completed: bool,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let spoken = SharedString::from(format!("{status} \u{00b7} {title}"));
    let show_dot = tone != GoalTone::Neutral;

    let top = view()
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
                .child(project_dot(project_hue_key, 6.0))
                .child(label(project, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground)),
        )
        .child(
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(when(move || show_dot, move || view().size(px(5.5)).rounded_full().bg(move || tone.dot_ink())))
                .child(
                    label(status, Type::Micro)
                        .font_weight(if tone == GoalTone::Neutral { FontWeight::NORMAL } else { STRONG })
                        .text_color(move || tone.text_ink()),
                ),
        );

    let trailing = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_0p5()
        .text_color(|| theme().muted_foreground)
        .child(when(
            move || session_count > 0,
            move || label(SharedString::from(session_count.to_string()), Type::Micro).tabular_nums(),
        ))
        .child(icon(Icon::ChevronRight, 12.0));

    let bottom = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            label(title, Type::Step)
                .flex_1()
                .min_w(px(0.0))
                .font_weight(STRONG)
                .number_of_lines(1)
                .text_color(|| theme().foreground),
        )
        .child(trailing);

    nsh_base::button()
        .w_full()
        .items_stretch()
        .px_2p5()
        .py_2()
        .gap_0p5()
        .rounded(|| tokens::corner(Corner::Medium))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| sidebar_hover_bg().opacity(0.65)).opacity(1.0))
        .active(|s| s.bg(|| theme().border))
        .style_when(move || completed, |s| s.opacity(0.68))
        .focus_visible(|s| focus_ring(s).opacity(1.0))
        .accessibility_label(spoken)
        .on_press(on_press)
        .child(top)
        .child(bottom)
}

/// Top header bar inside the Goal detail card: `‹ All goals` back trigger on the left, compact
/// Complete/Reopen and Edit icon buttons on the right.
pub fn goal_detail_header(
    open: bool,
    editing: impl Fn() -> bool + Copy + 'static,
    on_back: impl Fn() + 'static,
    on_toggle_complete: impl Fn() + 'static,
    on_toggle_edit: impl Fn() + 'static,
) -> View {
    let scale = motion::press_scale(false);
    let back_h = if is_desktop() { 24.0 } else { 32.0 };
    let mut back = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_0p5()
        .h(px(back_h))
        .pl_1()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .active(move |s| s.bg(|| theme().border).scale(scale))
        .focus_visible(focus_ring)
        .on_press(on_back)
        .child(icon(Icon::ChevronLeft, 13.0))
        .child(label("All goals", Type::Meta).font_weight(FontWeight::MEDIUM));
    if !is_desktop() {
        back = back.hit_slop(mobile_hit_slop(back_h, tokens::touch_target()));
    }

    let complete_btn = compact_icon_button(
        move || if open { Icon::Check } else { Icon::Refresh },
        move || SharedString::from(if open { "Complete goal" } else { "Reopen goal" }),
        || false,
        false,
    )
    .on_press(on_toggle_complete);

    let edit_btn = compact_icon_button(|| Icon::Edit, || "Edit goal".into(), editing, false).on_press(on_toggle_edit);

    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_1p5()
        .pt_1p5()
        .pb_1()
        .child(back)
        .child(view().flex_row().items_center().gap_0p5().child(complete_btn).child(edit_btn))
}

/// Goal identity block inside the detail card: project eyebrow + status pill, title, and optional
/// objective.
pub fn goal_identity(
    project: SharedString,
    project_hue_key: &str,
    title: SharedString,
    objective: SharedString,
    status: SharedString,
    tone: GoalTone,
) -> View {
    let show_dot = tone != GoalTone::Neutral;
    let badge = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(move || tone.badge_bg())
        .child(when(move || show_dot, move || view().size(px(5.5)).rounded_full().bg(move || tone.dot_ink())))
        .child(label(status, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(move || tone.text_ink()));

    let eyebrow = view()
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
                .child(project_dot(project_hue_key, 6.0))
                .child(label(project, Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground)),
        )
        .child(badge);

    let has_objective = !objective.is_empty();
    let mut block = view()
        .gap_1()
        .child(eyebrow)
        .child(label(title, Type::Body).font_weight(STRONG).line_height(px(19.0)).text_color(|| theme().foreground));
    if has_objective {
        block = block.child(label(objective, Type::Meta).line_height(px(17.0)).text_color(|| theme().muted_foreground));
    }
    block
}

/// Live state of a goal's lead agent, driving the primary action inside the Goal detail card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalLeadState {
    Idle,
    Working,
    Waiting,
}

/// Primary action inside an open Goal detail card:
/// - `Idle`: `Start goal` + a quiet 1-line explanation that a lead agent will clarify details,
///   delegate work, and close the goal when finished.
/// - `Working`: live teal `Open lead session`.
/// - `Waiting`: warm attention amber `Answer lead agent` when the lead is waiting on a question.
pub fn goal_lead_action(
    lead: impl Fn() -> GoalLeadState + Copy + 'static,
    connected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    let scale = motion::press_scale(false);
    let height = Size::Sm.height();
    let mut btn = nsh_base::button()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(height))
        .px_2p5()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .disabled(move || !connected())
        .disabled_style(|s| s.opacity(0.5))
        .bg(move || match lead() {
            GoalLeadState::Idle => theme().primary,
            GoalLeadState::Working => tokens::ink(Ink::LiveWash),
            GoalLeadState::Waiting => tokens::ink(Ink::AttentionWash),
        })
        .text_color(move || match lead() {
            GoalLeadState::Idle => theme().primary_foreground,
            GoalLeadState::Working => tokens::ink(Ink::Live),
            GoalLeadState::Waiting => tokens::ink(Ink::AttentionText),
        })
        .border_1()
        .border_color(move || match lead() {
            GoalLeadState::Idle => theme().primary.opacity(0.0),
            GoalLeadState::Working => tokens::ink(Ink::Live).opacity(0.25),
            GoalLeadState::Waiting => tokens::ink(Ink::Attention).opacity(0.45),
        })
        .hover(move |s| {
            s.bg(move || match lead() {
                GoalLeadState::Idle => tokens::ink(Ink::PrimaryHover),
                GoalLeadState::Working => tokens::ink(Ink::Live).opacity(0.18),
                GoalLeadState::Waiting => tokens::ink(Ink::Attention).opacity(0.24),
            })
        })
        .active(move |s| {
            s.bg(move || match lead() {
                GoalLeadState::Idle => tokens::ink(Ink::PrimaryHover),
                GoalLeadState::Working => tokens::ink(Ink::Live).opacity(0.24),
                GoalLeadState::Waiting => tokens::ink(Ink::Attention).opacity(0.32),
            })
            .scale(scale)
        })
        .test_id("run-goal")
        .on_press(on_press)
        .child(when(
            move || lead() == GoalLeadState::Waiting,
            move || view().size(px(6.5)).rounded_full().bg(|| tokens::ink(Ink::Attention)),
        ))
        .child(when(
            move || lead() != GoalLeadState::Waiting,
            move || icon_of(move || if lead() == GoalLeadState::Working { Icon::External } else { Icon::Run }, 13.0),
        ))
        .child(
            label(
                move || {
                    SharedString::from(match lead() {
                        GoalLeadState::Idle => "Start goal",
                        GoalLeadState::Working => "Open lead session",
                        GoalLeadState::Waiting => "Answer lead agent",
                    })
                },
                Type::Meta,
            )
            .font_weight(STRONG)
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0)),
        );
    if !is_desktop() {
        btn = btn.hit_slop(mobile_hit_slop(height, tokens::touch_target()));
    }

    let hint = when(
        move || lead() == GoalLeadState::Idle,
        move || {
            label(
                "A lead agent will clarify details with you, delegate tasks, and close the goal when done.",
                Type::Micro,
            )
            .line_height(px(15.0))
            .text_color(|| theme().muted_foreground)
        },
    );

    view().gap_1p5().child(btn).child(hint)
}

/// Completed-goal block: quiet `Reopen goal` action plus a 1-line note explaining that no agents
/// will be invoked on a completed goal until reopened.
pub fn goal_completed_action(on_reopen: impl Fn() + 'static) -> View {
    view()
        .gap_1p5()
        .child(
            icon_text_button(Variant::Default, Size::Sm, Icon::Refresh, "Reopen goal")
                .w_full()
                .rounded(|| tokens::corner(Corner::Small))
                .on_press(on_reopen),
        )
        .child(
            label("Completed \u{2014} no agents will run on this unless reopened.", Type::Micro)
                .line_height(px(15.0))
                .text_color(|| theme().muted_foreground),
        )
}

/// Header row for the `Sessions` sub-section inside the Goal detail card, housing the manual
/// `+ New` session trigger right beside the session list so the distinction between delegating
/// the whole goal vs. working in an individual session is self-evident.
pub fn goal_sessions_header(count: usize, open: bool, on_new_session: impl Fn() + Copy + 'static) -> View {
    let left = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(label("Sessions", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
        .child(when(
            move || count > 0,
            move || {
                label(SharedString::from(count.to_string()), Type::Micro)
                    .tabular_nums()
                    .text_color(|| theme().muted_foreground)
            },
        ));

    let actions = when(
        move || open,
        move || {
            let scale = motion::press_scale(false);
            let h = if is_desktop() { 22.0 } else { 30.0 };

            let mut new_btn = nsh_base::button()
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(h))
                .px_1p5()
                .rounded(|| tokens::corner(Corner::Small))
                .text_color(|| theme().muted_foreground)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
                .active(move |s| s.bg(|| theme().border).scale(scale))
                .focus_visible(focus_ring)
                .test_id("goal-session")
                .accessibility_label("New session for goal")
                .child(hint_on("Start a single session for this goal", Placement::Bottom))
                .on_press(on_new_session)
                .child(icon(Icon::Plus, 12.0))
                .child(label("New", Type::Micro).font_weight(FontWeight::MEDIUM));

            if !is_desktop() {
                new_btn = new_btn.hit_slop(mobile_hit_slop(h, tokens::touch_target()));
            }
            new_btn
        },
    );

    view().flex_row().items_center().justify_between().gap_2().child(left).child(actions)
}

/// Compact two-line linked session row inside the Goal detail card.
pub fn goal_linked_session_row(item: GoalSessionItem, on_press: impl Fn() + 'static) -> ButtonElement {
    let dot_ink = move || match item.state_tone {
        GoalSessionTone::Attention => tokens::ink(Ink::Attention),
        GoalSessionTone::Live => tokens::ink(Ink::Live),
        GoalSessionTone::Neutral => theme().muted_foreground.opacity(0.5),
    };
    let state_ink = move || match item.state_tone {
        GoalSessionTone::Attention => tokens::ink(Ink::AttentionText),
        GoalSessionTone::Live => tokens::ink(Ink::Live),
        GoalSessionTone::Neutral => theme().muted_foreground,
    };

    let coord_badge =
        when(
            move || item.coordinator,
            move || {
                view().flex_shrink_0().px_1p5().py_0p5().rounded(px(4.0)).bg(|| tokens::ink(Ink::LiveWash)).child(
                    label("Lead", Type::Micro).font_weight(FontWeight::MEDIUM).text_color(|| tokens::ink(Ink::Live)),
                )
            },
        );

    let row1 = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .min_w(px(0.0))
        .child(view().size(px(6.0)).flex_shrink_0().rounded_full().bg(dot_ink))
        .child(
            label(item.title.clone(), Type::Meta)
                .flex_1()
                .min_w(px(0.0))
                .font_weight(STRONG)
                .number_of_lines(1)
                .text_color(|| theme().foreground),
        )
        .child(coord_badge);

    let mut row2 = view().flex_row().items_center().gap_1().pl_3().child(
        label(item.state, Type::Micro)
            .font_weight(if item.state_tone == GoalSessionTone::Neutral {
                FontWeight::NORMAL
            } else {
                FontWeight::MEDIUM
            })
            .text_color(state_ink),
    );
    if let Some((ci_text, ci_tone)) = item.ci {
        let ci_ink = move || match ci_tone {
            GoalCiTone::Success => tokens::ink(Ink::Success),
            GoalCiTone::Danger => theme().destructive,
            GoalCiTone::Neutral => theme().muted_foreground,
        };
        row2 = row2
            .child(label("\u{00b7}", Type::Micro).text_color(|| theme().muted_foreground))
            .child(label(ci_text, Type::Micro).text_color(ci_ink));
    }
    if let Some(files) = item.files {
        row2 = row2
            .child(label("\u{00b7}", Type::Micro).text_color(|| theme().muted_foreground))
            .child(label(files, Type::Micro).text_color(|| theme().muted_foreground));
    }

    nsh_base::button()
        .w_full()
        .items_stretch()
        .px_2()
        .py_1p5()
        .gap_0p5()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .on_press(on_press)
        .child(row1)
        .child(row2)
}

/// Compact confirmation dialog presented before marking an open goal complete.
pub fn goal_complete_confirm_dialog(
    title: impl Fn() -> SharedString + Copy + 'static,
    active_sessions: impl Fn() -> usize + Copy + 'static,
    on_cancel: impl Fn() + Copy + 'static,
    on_confirm: impl Fn() + Copy + 'static,
) -> AnyElement {
    let arrives = motion().entering(motion::result_arrives());
    let heading = move || SharedString::from(format!("Complete \u{201c}{}\u{201d}?", title()));
    let active_notice = when(
        move || active_sessions() > 0,
        move || {
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(view().size(px(6.0)).flex_shrink_0().rounded_full().bg(|| tokens::ink(Ink::Attention)))
                .child(
                    label(
                        move || {
                            let n = active_sessions();
                            let noun = if n == 1 { "session is" } else { "sessions are" };
                            SharedString::from(format!("{n} {noun} still active and will keep running."))
                        },
                        Type::Meta,
                    )
                    .flex_1()
                    .min_w(px(0.0))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(18.0))
                    .text_color(|| tokens::ink(Ink::AttentionText)),
                )
        },
    );
    let detail = label(
        move || {
            SharedString::from(if active_sessions() > 0 {
                "No new agents will run on this goal unless you reopen it."
            } else {
                "No more agents will run on this goal unless you reopen it."
            })
        },
        Type::Meta,
    )
    .line_height(px(18.0))
    .text_color(|| theme().muted_foreground);

    let body = view()
        .gap_2()
        .child(
            label(heading, Type::Body)
                .font_weight(STRONG)
                .number_of_lines(2)
                .line_height(px(20.0))
                .text_color(|| theme().foreground),
        )
        .child(active_notice)
        .child(detail);

    let actions = view()
        .flex_row()
        .items_center()
        .justify_end()
        .gap_2()
        .pt_1()
        .child(button(Variant::Default, Size::Sm, "Cancel").test_id("cancel-complete-goal").on_press(on_cancel))
        .child(button(Variant::Primary, Size::Sm, "Complete").test_id("confirm-complete-goal").on_press(on_confirm));

    let card = view()
        .bind_motion(&arrives)
        .w(|| px(tokens::floating(360.0)))
        .p_4()
        .gap_3()
        .rounded(|| tokens::corner(Corner::Large))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .shadow_xl()
        .test_id("complete-goal-dialog")
        .child(body)
        .child(actions);

    let backdrop = overlay()
        .inset_0()
        .focusable(false)
        .bg(|| tokens::ink(Ink::Scrim).opacity(0.45))
        .test_id("backdrop")
        .on_press(on_cancel);
    let middle = view()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(tokens::MARGIN))
        .pointer_events(PointerEvents::BoxNone)
        .child(card);
    let room = overlay()
        .inset_0()
        .pt_safe_area()
        .px_safe_area()
        .pb_safe_area()
        .pointer_events(PointerEvents::BoxNone)
        .child(middle);

    nsh_base::dialog()
        .label("Complete goal")
        .animation(ModalAnimation::Fade)
        .on_cancel(on_cancel)
        .child(backdrop)
        .child(room)
        .into_element()
}

/// Compact inline search field at the top of the multi-project New Goal picker.
pub fn goal_project_search(
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + 'static,
    on_clear: impl Fn() + Copy + 'static,
    on_key: impl Fn(&str) + 'static,
) -> View {
    let h = if tokens::fingers() { tokens::control() } else { 30.0 };
    view()
        .h(px(h))
        .flex_row()
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_1()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted.opacity(0.45))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.bg(|| theme().card).border_color(|| theme().ring))
        .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Search, 13.0)))
        .child(
            input()
                .test_id("goal-project-search")
                .value(typed)
                .on_change(move |text: &str| on_type(text.to_owned()))
                .on_key_press(move |key: &str| on_key(key))
                .placeholder("Choose a project")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label("Choose a project")
                .return_key_type(ReturnKeyType::Search)
                .auto_correct(false)
                .auto_focus(is_desktop())
                .submit_behavior(SubmitBehavior::Submit)
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .text_size(px(if tokens::fingers() { 15.0 } else { 13.0 })),
        )
        .child(when(
            move || !typed().is_empty(),
            move || small_icon_button(Icon::Close, || "Clear search".into()).on_press(on_clear),
        ))
}

/// Compact selectable project row inside the multi-project New Goal card.
pub fn goal_project_option_row(
    name: impl Fn() -> SharedString + 'static,
    project_hue_key: &str,
    highlighted: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    nsh_base::button()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(highlighted, |s| s.bg(|| tokens::ink(Ink::Selection)))
        .hover(|s| s.bg(|| theme().muted))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .on_press(on_press)
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_2()
                .child(project_dot(project_hue_key, 7.0))
                .child(label(name, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1)),
        )
        .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronRight, 12.0)))
}

/// Compact goal pill shown above the composer when composing a new session for a goal (or
/// coordinating one), with an inline unlink action.
pub fn goal_composer_draft_pill(
    coordinate: bool,
    title: SharedString,
    objective: SharedString,
    on_unlink: impl Fn() + 'static,
) -> View {
    let display_mode = if coordinate { "Lead" } else { "Goal" };
    let spoken_mode = if coordinate { "Coordinate" } else { "Goal" };
    let display = SharedString::from(format!("{display_mode} \u{00b7} {title}"));
    let spoken = SharedString::from(format!("{spoken_mode} \u{00b7} {title} \u{00b7} Unlink"));
    let scale = motion::press_scale(false);
    let h = if is_desktop() { 26.0 } else { 32.0 };
    let mut pill = nsh_base::button()
        .self_start()
        .max_w(relative(1.0))
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(h))
        .pl_2p5()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .border_color(move || if coordinate { tokens::ink(Ink::Live).opacity(0.24) } else { theme().border })
        .bg(move || if coordinate { tokens::ink(Ink::LiveWash) } else { theme().muted })
        .text_color(move || if coordinate { tokens::ink(Ink::Live) } else { theme().foreground })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(move |s| {
            s.bg(move || if coordinate { tokens::ink(Ink::Live).opacity(0.18) } else { theme().border.opacity(0.65) })
        })
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(spoken)
        .child(hint_on("Click to unlink goal", Placement::Top))
        .on_press(on_unlink)
        .child(icon(Icon::Crosshair, 13.0))
        .child(
            label(display, Type::Meta)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .child(view().opacity(0.7).child(icon(Icon::Close, 12.0)));
    if !is_desktop() {
        pill = pill.hit_slop(mobile_hit_slop(h, tokens::touch_target()));
    }

    let mut body = view().gap_1().child(pill);
    if coordinate {
        let note = if objective.is_empty() {
            SharedString::from("Add any context or hit Send \u{2014} the lead agent will ask if anything is unclear.")
        } else {
            objective
        };
        body = body.child(label(note, Type::Micro).pl_1().text_color(|| theme().muted_foreground));
    }
    body
}

/// Quiet read-only goal pill shown above the composer when viewing a session linked to a goal.
pub fn goal_composer_linked_pill(title: SharedString, progress: &'static str) -> View {
    let text = SharedString::from(format!("Goal \u{00b7} {title} \u{00b7} {progress}"));
    view()
        .self_start()
        .max_w(relative(1.0))
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted.opacity(0.75))
        .text_color(|| theme().muted_foreground)
        .child(icon(Icon::Crosshair, 12.0))
        .child(label(text, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
}
