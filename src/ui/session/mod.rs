use std::rc::Rc;

use alton_proto::{RequestDetail, SessionState};

use nsh_base::{MenuButtonItem, theme};
use nsh_core::{element::IntoChild, prelude::*};

mod asking;
mod compaction;
mod drawing;
mod errand;
mod glance;
mod notice;
mod plugin_card;
pub(super) mod prose;
mod step;
mod subagents;
mod tile;
pub(super) mod todos;
pub(super) mod turn;
mod words;

pub use asking::{Answers, plan_name, plan_tile_bound, questions_form};
pub use errand::{ErrandSelection, errand_request_body};
pub use glance::{Spot, glance, steps_aside};
pub use notice::{RoleCardStatus, RoleCards};
pub use tile::{Glanced, glanced};

use super::{
    button::{focus_ring, hint_on, mobile_hit_slop, small_icon_button},
    icons::{Icon, icon, icon_of},
    motion,
    status::{session_badge_on, spoken},
    text::{STRONG, Type, code_tile, label, mono},
    tokens::{self, Corner, Ink},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// Caller session id (e.g. `w65`), shown inline as `← w65`.
    pub id: SharedString,
    /// Spoken origin for screen readers (e.g. `from w65 on ROCKYPC` or `from w65`).
    pub spoken: SharedString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalMark {
    /// The goal's title, shown in the badge's hover tooltip and spoken to screen readers.
    pub title: SharedString,
    /// True when this session is the goal's lead / coordinator session.
    pub lead: bool,
    /// True when the goal is already completed (renders more quietly).
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub state: SessionState,
    pub folders: Vec<SharedString>,
    /// Its id on its computer (`w4`), as agents and its worktree's branch name it.
    pub id: SharedString,
    /// The git branch checked out in its worktree, when the session runs apart from the folder.
    pub worktree_branch: Option<SharedString>,
    /// The session whose agent started this one, if created via `start_session`.
    pub from: Option<Origin>,
    /// The goal this session belongs to, if any.
    pub goal: Option<GoalMark>,
    pub title: SharedString,
    /// The computer it runs on.
    pub computer: SharedString,
    /// True when the session runs on another paired computer (so the row emphasizes the remote
    /// machine name and nested child rows show a host chip).
    pub remote: bool,
    /// Agents that have worked on this session, oldest first and ending with the active one.
    pub agents: Vec<SharedString>,
    pub when: SharedString,
    pub settles: bool,
    /// Settled or archived once its work finished: its row fades until pointed at, focused or
    /// opened, so the Done ones stand out.
    pub recedes: bool,
    /// What it holds that only one session at a time uses, as its agent claimed it.
    pub holds: SharedString,
    /// Muted: notifications and badge increments are suppressed for this session.
    pub muted: bool,
    /// Pinned above Working in the session list.
    pub pinned: bool,
    /// Currently open as the companion session in the Right Stage.
    pub beside: bool,
}

/// How much of a receding row shows.
const RECEDED: f32 = 0.78;

/// The project a row names: its first folder, and how many more it works in.
fn project_line(folders: &[SharedString]) -> SharedString {
    match folders {
        [] => "Chat".into(),
        [only] => only.clone(),
        [first, more @ ..] => format!("{first} +{}", more.len()).into(),
    }
}

/// Whether `branch` is this session's own auto-created worktree branch (`<id>`).
fn is_own_worktree_branch(id: &str, branch: &str) -> bool {
    !id.is_empty() && branch == id
}

/// A custom or switched worktree branch that differs from the session's own auto-created branch.
pub(super) fn custom_worktree_branch(face: &Face) -> Option<SharedString> {
    let branch = face.worktree_branch.as_ref()?;
    (!is_own_worktree_branch(&face.id, branch)).then(|| branch.clone())
}

/// Spoken goal membership for screen readers (`lead for goal …`, `goal …`, `completed goal …`).
pub(super) fn goal_spoken(goal: &GoalMark) -> String {
    let title = goal.title.trim();
    match (goal.completed, goal.lead, title.is_empty()) {
        (true, _, true) => "completed goal".to_owned(),
        (true, _, false) => format!("completed goal {title}"),
        (false, true, true) => "goal lead".to_owned(),
        (false, true, false) => format!("lead for goal {title}"),
        (false, false, true) => "goal".to_owned(),
        (false, false, false) => format!("goal {title}"),
    }
}

/// Hover tooltip copy for the inline goal badge (`Lead · …`, `Goal · …`, `Completed goal · …`).
fn goal_tooltip(goal: &GoalMark) -> SharedString {
    let title = goal.title.trim();
    SharedString::from(match (goal.completed, goal.lead, title.is_empty()) {
        (true, _, true) => "Completed goal".to_owned(),
        (true, _, false) => format!("Completed goal \u{00b7} {title}"),
        (false, true, true) => "Goal lead".to_owned(),
        (false, true, false) => format!("Lead \u{00b7} {title}"),
        (false, false, true) => "Goal".to_owned(),
        (false, false, false) => format!("Goal \u{00b7} {title}"),
    })
}

/// What a row says to a screen reader: its title, its project and id, its worktree branch, and its
/// state, as the row shows them, rather than every word on it run together.
fn row_name(face: &Face) -> SharedString {
    let project = format!("{} {}", project_line(&face.folders), face.id);
    let branch = face.worktree_branch.as_deref().map(|b| format!("branch {b}")).unwrap_or_default();
    let from = face.from.as_ref().map_or("", |origin| origin.spoken.as_str());
    let goal = face.goal.as_ref().map(goal_spoken).unwrap_or_default();
    let holds = if face.holds.is_empty() { String::new() } else { format!("holds {}", face.holds) };
    let pinned = if face.pinned { "pinned" } else { "" };
    let muted = if face.muted { "muted" } else { "" };
    let beside = if face.beside { "open beside" } else { "" };
    let parts = [
        face.title.as_str(),
        project.trim(),
        branch.as_str(),
        from,
        goal.as_str(),
        holds.as_str(),
        spoken(face.state),
        pinned,
        beside,
        muted,
    ];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ").into()
}

/// Visual tone of a touch swipe action revealed behind a session row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeTone {
    Neutral,
    Success,
    Attention,
    Danger,
}

impl SwipeTone {
    fn bg(self) -> AdaptiveColor {
        match self {
            Self::Neutral => theme().secondary,
            Self::Success => tokens::ink(Ink::Success),
            Self::Attention => tokens::ink(Ink::Attention),
            Self::Danger => theme().destructive,
        }
    }

    fn fg(self) -> AdaptiveColor {
        match self {
            Self::Neutral => theme().secondary_foreground,
            Self::Success | Self::Attention | Self::Danger => tokens::ink(Ink::ScrimForeground),
        }
    }
}

/// One action revealed behind a swiped session row on touch devices.
#[derive(Clone)]
pub struct SwipeAct {
    pub key: &'static str,
    pub label: &'static str,
    pub glyph: Icon,
    pub tone: SwipeTone,
    pub on_press: Rc<dyn Fn()>,
}

/// Touch swipe actions for one session row: an optional leading full-swipe action (swipe right)
/// and trailing revealed buttons (swipe left), coordinated across the list by `open_row`.
#[derive(Clone)]
pub struct RowSwipes {
    pub open_row: Signal<Option<String>>,
    pub leading: Rc<dyn Fn() -> Option<SwipeAct>>,
    pub trailing: Rc<dyn Fn() -> Vec<SwipeAct>>,
}

const SWIPE_ACT_W: f32 = 60.0;
const LEADING_MAX: f32 = 84.0;

/// Urgency tone of hidden sub-sessions surfaced on a parent session's disclosure pill or status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFoldTone {
    Neutral,
    Live,
    Attention,
}

/// Reactive promoted status summary surfaced on a resting parent's top line when a child is active.
pub type FoldSummary = Rc<dyn Fn() -> Option<(SharedString, SessionFoldTone)>>;

/// Interactive fold controls for a parent session row that owns spawned sub-sessions.
#[derive(Clone)]
pub struct SessionFold {
    pub count: Rc<dyn Fn() -> usize>,
    pub expanded: Rc<dyn Fn() -> bool>,
    pub tone: Rc<dyn Fn() -> SessionFoldTone>,
    pub summary: FoldSummary,
    pub on_toggle: Rc<dyn Fn()>,
}

fn sidebar_row_wash() -> AdaptiveColor {
    if is_desktop() && tokens::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted }
}

fn fold_toggle_button(key: &str, fold: SessionFold, fingers: bool) -> impl IntoElement {
    let toggle_key = stored(format!("{key}-toggle"));
    let count = fold.count;
    let expanded = fold.expanded;
    let tone = fold.tone;
    let on_toggle = fold.on_toggle;
    let has_children = {
        let count = Rc::clone(&count);
        move || count() > 0
    };
    when(has_children, move || {
        let toggle_h = if fingers { 24.0 } else { 20.0 };
        let top_y = if fingers { 31.0 } else { 29.0 };
        let count_for_label = Rc::clone(&count);
        let expanded_for_label = Rc::clone(&expanded);
        let tone_for_label = Rc::clone(&tone);
        let count_for_text = Rc::clone(&count);
        let expanded_for_icon = Rc::clone(&expanded);
        let expanded_for_dot = Rc::clone(&expanded);
        let tone_for_dot = Rc::clone(&tone);
        let tone_for_dot_bg = Rc::clone(&tone);
        let expanded_for_bg = Rc::clone(&expanded);
        let tone_for_bg = Rc::clone(&tone);
        let expanded_for_border = Rc::clone(&expanded);
        let tone_for_border = Rc::clone(&tone);
        let expanded_for_fg = Rc::clone(&expanded);
        let tone_for_fg = Rc::clone(&tone);
        let expanded_for_hover = Rc::clone(&expanded);
        let tone_for_hover = Rc::clone(&tone);
        let on_toggle = Rc::clone(&on_toggle);

        let show_dot = move || !expanded_for_dot() && tone_for_dot() != SessionFoldTone::Neutral;
        let dot = when(show_dot, move || {
            let tone_for_dot_bg = Rc::clone(&tone_for_dot_bg);
            view().size(px(5.0)).flex_shrink_0().rounded_full().bg(move || match tone_for_dot_bg() {
                SessionFoldTone::Attention => tokens::ink(Ink::Attention),
                SessionFoldTone::Live => tokens::ink(Ink::Live),
                SessionFoldTone::Neutral => theme().muted_foreground,
            })
        });

        let mut btn = nsh_base::button()
            .absolute()
            .right(px(8.0))
            .top(px(top_y))
            .h(px(toggle_h))
            .px_1p5()
            .flex_row()
            .items_center()
            .gap_0p5()
            .rounded(px(5.0))
            .border_1()
            .bg(move || {
                if expanded_for_bg() {
                    theme().foreground.opacity(0.07)
                } else {
                    match tone_for_bg() {
                        SessionFoldTone::Attention => tokens::ink(Ink::AttentionWash),
                        SessionFoldTone::Live => tokens::ink(Ink::LiveWash),
                        SessionFoldTone::Neutral => theme().foreground.opacity(0.07),
                    }
                }
            })
            .border_color(move || {
                if expanded_for_border() {
                    theme().foreground.opacity(0.0)
                } else {
                    match tone_for_border() {
                        SessionFoldTone::Attention => tokens::ink(Ink::Attention).opacity(0.45),
                        SessionFoldTone::Live => tokens::ink(Ink::Live).opacity(0.28),
                        SessionFoldTone::Neutral => theme().foreground.opacity(0.0),
                    }
                }
            })
            .text_color(move || {
                if expanded_for_fg() {
                    theme().muted_foreground
                } else {
                    match tone_for_fg() {
                        SessionFoldTone::Attention => tokens::ink(Ink::AttentionText),
                        SessionFoldTone::Live => tokens::ink(Ink::Live),
                        SessionFoldTone::Neutral => theme().muted_foreground,
                    }
                }
            })
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(move |s| {
                let expanded_for_hover = Rc::clone(&expanded_for_hover);
                let tone_for_hover = Rc::clone(&tone_for_hover);
                s.bg(move || {
                    if !expanded_for_hover() && tone_for_hover() != SessionFoldTone::Neutral {
                        match tone_for_hover() {
                            SessionFoldTone::Attention => tokens::ink(Ink::Attention).opacity(0.22),
                            SessionFoldTone::Live => tokens::ink(Ink::Live).opacity(0.18),
                            SessionFoldTone::Neutral => sidebar_row_wash(),
                        }
                    } else {
                        sidebar_row_wash()
                    }
                })
                .text_color(|| theme().foreground)
            })
            .active(|s| s.bg(|| theme().border))
            .focus_visible(focus_ring)
            .test_id(&toggle_key.get())
            .accessibility_label(move || {
                let n = count_for_label();
                let verb = if expanded_for_label() { "Hide" } else { "Show" };
                let noun = if n == 1 { "sub-session" } else { "sub-sessions" };
                let note = if expanded_for_label() {
                    ""
                } else {
                    match tone_for_label() {
                        SessionFoldTone::Attention => ", needs attention",
                        SessionFoldTone::Live => ", working",
                        SessionFoldTone::Neutral => "",
                    }
                };
                Some(SharedString::from(format!("{verb} {n} {noun}{note}")))
            })
            .on_press(move || on_toggle())
            .child(dot)
            .child(
                label(move || SharedString::from(count_for_text().to_string()), Type::Micro)
                    .tabular_nums()
                    .font_weight(STRONG),
            )
            .child(icon_of(move || if expanded_for_icon() { Icon::ChevronDown } else { Icon::ChevronRight }, 11.0));
        if !is_desktop() {
            btn = btn.hit_slop(mobile_hit_slop(toggle_h, tokens::touch_target()));
        }
        btn
    })
}

pub struct SessionRow<Of>(pub Of);

impl<Of: Fn() -> Face + Copy + 'static> SessionRow<Of> {
    /// The row, known to UI tests and assistive tools as `key`, and selected while `open`.
    #[allow(dead_code)]
    pub fn listed(
        self,
        key: &str,
        open: impl Fn() -> bool + Copy + 'static,
        on_press: impl Fn() + 'static,
        on_settle: impl Fn() + Copy + 'static,
    ) -> View {
        self.listed_with_swipes_and_fold(key, open, on_press, on_settle, None, false, None)
    }

    /// Like [`Self::listed`], attaching touch swipe actions on non-desktop devices when `swipes` is given.
    #[allow(dead_code)]
    pub fn listed_with_swipes(
        self,
        key: &str,
        open: impl Fn() -> bool + Copy + 'static,
        on_press: impl Fn() + 'static,
        on_settle: impl Fn() + Copy + 'static,
        swipes: Option<RowSwipes>,
        hide_pin: bool,
    ) -> View {
        self.listed_with_swipes_and_fold(key, open, on_press, on_settle, swipes, hide_pin, None)
    }

    /// Like [`Self::listed_with_swipes`], attaching an optional sibling disclosure pill for
    /// foldable spawned sub-sessions.
    #[allow(clippy::too_many_arguments)]
    pub fn listed_with_swipes_and_fold(
        self,
        key: &str,
        open: impl Fn() -> bool + Copy + 'static,
        on_press: impl Fn() + 'static,
        on_settle: impl Fn() + Copy + 'static,
        swipes: Option<RowSwipes>,
        hide_pin: bool,
        fold: Option<SessionFold>,
    ) -> View {
        let face = computed(self.0);
        let settles = move || face.with(|face| face.settles);
        let beside = move || face.with(|face| face.beside);
        let recedes = move || face.with(|face| face.recedes) && !open() && !beside();
        let fingers = tokens::fingers();
        let (step, line) = if fingers { (Type::Title, 22.0) } else { (Type::Body, 20.0) };
        let (small, head) = if fingers { (Type::Step, 20.0) } else { (Type::Meta, 18.0) };
        let badge_surface = move || {
            if open() {
                tokens::ink(Ink::Selection)
            } else if is_desktop() && tokens::panes() {
                tokens::ink(Ink::Sidebar)
            } else {
                theme().background
            }
        };
        let promoted_summary = fold.as_ref().map(|f| Rc::clone(&f.summary));
        let top = top_line(face, small, head, badge_surface, hide_pin, promoted_summary);
        let name = label(move || face.with(|face| face.title.clone()), step)
            .flex_1()
            .min_w(px(0.0))
            .font_weight(STRONG)
            .line_height(px(line))
            .number_of_lines(1_u32);
        let fold_count = fold.as_ref().map(|f| Rc::clone(&f.count));
        let has_fold_pill = move || fold_count.as_ref().is_some_and(|c| c() > 0);
        let title_row = view()
            .mt_1()
            .flex_row()
            .items_center()
            .style_when(has_fold_pill, move |s| s.pr(px(if fingers { 50.0 } else { 44.0 })))
            .text_color(|| theme().foreground)
            .child(name);
        let sub_line = row_meta(key, face, small, head);
        let fold_toggle = fold.map(|f| fold_toggle_button(key, f, fingers));

        let Some(swipes) = swipes.filter(|_| !is_desktop()) else {
            let wash = sidebar_row_wash;
            let row = nsh_base::button()
                .items_stretch()
                .px_2p5()
                .py_2()
                .rounded(|| tokens::corner(Corner::Medium))
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .group_hover(move |s| s.bg(move || wash().opacity(0.6)))
                .style_when(open, |s| s.bg(|| tokens::ink(Ink::Selection)))
                .active(|s| s.bg(|| theme().border))
                .style_when(move || beside() && !open(), move |s| s.bg(move || wash().opacity(0.45)))
                .style_when(recedes, |s| s.opacity(RECEDED).group_hover(|s| s.opacity(1.0)))
                .focus_visible(|s| focus_ring(s).opacity(1.0))
                .test_id(key)
                .accessibility_label(move || Some(face.with(row_name)))
                .selected(open)
                .on_press(on_press)
                .child(top)
                .child(title_row)
                .child(sub_line);
            let settle = when(settles, move || {
                small_icon_button(Icon::Settle, || "Settle".into())
                    .absolute()
                    .top(px(head / 2.0 - 4.0))
                    .right(px(4.0))
                    .opacity(0.0)
                    .pointer_events(PointerEvents::None)
                    .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
                    .focus_visible(|s| s.opacity(1.0))
                    .on_press(on_settle)
            });
            return view().relative().group().child(row).child(settle).child(fold_toggle);
        };

        let row_id = stored(key.to_owned());
        let open_row = swipes.open_row;
        let is_swiped = move || row_id.with(|k| open_row.with(|cur| cur.as_deref() == Some(k.as_str())));
        let dragging = signal(false);
        let drag_x = animated_value(0.0);

        effect(move || {
            let mine = row_id.with(|k| open_row.with(|cur| cur.as_deref() == Some(k.as_str())));
            if !mine && !dragging.get_untracked() {
                if reduce_motion() {
                    drag_x.set(0.0);
                } else {
                    let _ = drag_x.spring(0.0, motion::swipe_spring(0.0));
                }
            }
        });

        let leading_fn = swipes.leading;
        let trailing_fn = swipes.trailing;
        let leading_for_end = leading_fn.clone();
        let trailing_for_end = trailing_fn.clone();
        let leading_for_cond = leading_fn.clone();
        let leading_for_ui = leading_fn.clone();
        let trailing_for_ui = trailing_fn.clone();
        let leading_enabled = leading_fn.clone();
        let trailing_enabled = trailing_fn.clone();

        let can_swipe = move || leading_enabled().is_some() || !trailing_enabled().is_empty();

        let clamped_x = drag_x
            .node()
            .interpolate(&[-3.0 * SWIPE_ACT_W - 20.0, LEADING_MAX], &[-3.0 * SWIPE_ACT_W - 20.0, LEADING_MAX]);

        let leading_tray = when(
            move || dragging.get() && leading_for_cond().is_some(),
            move || {
                let Some(act) = leading_for_ui() else { return view().into_element() };
                let tone = act.tone;
                let glyph = act.glyph;
                let text_label = act.label;
                view()
                    .absolute()
                    .inset_0()
                    .flex_row()
                    .items_center()
                    .justify_start()
                    .pointer_events(PointerEvents::None)
                    .child(
                        view()
                            .h_full()
                            .w(px(LEADING_MAX))
                            .items_center()
                            .justify_center()
                            .gap_0p5()
                            .rounded(|| tokens::corner(Corner::Medium))
                            .bg(move || tone.bg())
                            .text_color(move || tone.fg())
                            .child(icon(glyph, 16.0))
                            .child(label(text_label, Type::Micro).font_weight(STRONG)),
                    )
                    .into_element()
            },
        );

        let trailing_for_open = trailing_for_ui.clone();
        let make_trailing_tray = move |acts: Vec<SwipeAct>, interactive: bool| {
            if acts.is_empty() {
                return view().into_element();
            }
            let buttons: Vec<AnyElement> = acts
                .into_iter()
                .map(|act| {
                    let act_id = format!("{}-swipe-{}", row_id.get(), act.key);
                    let press = act.on_press;
                    let tone = act.tone;
                    let glyph = act.glyph;
                    let text_label = act.label;
                    nsh_base::button()
                        .h_full()
                        .w(px(SWIPE_ACT_W))
                        .items_center()
                        .justify_center()
                        .gap_0p5()
                        .bg(move || tone.bg())
                        .text_color(move || tone.fg())
                        .focus_visible(focus_ring)
                        .test_id(&act_id)
                        .accessibility_label(move || Some(SharedString::from(text_label)))
                        .on_press(move || {
                            open_row.set(None);
                            drag_x.set(0.0);
                            press();
                        })
                        .child(icon(glyph, 16.0))
                        .child(label(text_label, Type::Micro).font_weight(STRONG))
                        .into_element()
                })
                .collect();
            view()
                .absolute()
                .inset_0()
                .flex_row()
                .items_stretch()
                .justify_end()
                .pointer_events(if interactive { PointerEvents::BoxNone } else { PointerEvents::None })
                .child(
                    view()
                        .flex_row()
                        .items_stretch()
                        .overflow_hidden()
                        .rounded(|| tokens::corner(Corner::Medium))
                        .children(buttons),
                )
                .into_element()
        };
        let trailing_tray_behind = when(move || dragging.get(), move || make_trailing_tray(trailing_for_ui(), false));
        let trailing_tray_open =
            when(move || is_swiped() && !dragging.get(), move || make_trailing_tray(trailing_for_open(), true));

        let on_row_press = move || {
            if is_swiped() {
                open_row.set(None);
                if reduce_motion() {
                    drag_x.set(0.0);
                } else {
                    let _ = drag_x.spring(0.0, motion::swipe_spring(0.0));
                }
                return;
            }
            if open_row.with_untracked(Option::is_some) {
                open_row.set(None);
            }
            on_press();
        };

        let row = nsh_base::button()
            .items_stretch()
            .px_2p5()
            .py_2()
            .rounded(|| tokens::corner(Corner::Medium))
            .bg(|| theme().background)
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .style_when(open, |s| s.bg(|| tokens::ink(Ink::Selection)))
            .active(|s| s.bg(|| theme().border))
            .style_when(move || beside() && !open(), |s| s.bg(|| theme().muted.opacity(0.45)))
            .style_when(recedes, |s| s.opacity(RECEDED))
            .focus_visible(|s| focus_ring(s).opacity(1.0))
            .test_id(key)
            .accessibility_label(move || Some(face.with(row_name)))
            .selected(open)
            .on_press(on_row_press)
            .child(top)
            .child(title_row)
            .child(sub_line);

        let foreground = view()
            .bind_translate_x(&clamped_x)
            .pan_values(Some(&drag_x), None)
            .pan_activation(PanActivation::default().active_offset_x(px(12.0)).fail_offset_y(px(8.0)))
            .pan_enabled(can_swipe)
            .on_pan_start(move |_: &PanEvent| {
                dragging.set(true);
                let mine = row_id.get();
                if open_row.with_untracked(|cur| cur.as_deref().is_some_and(|k| k != mine)) {
                    open_row.set(None);
                }
            })
            .on_pan_end(move |event: &PanEvent| {
                dragging.set(false);
                let pos = event.value_x.unwrap_or(event.translation.x.0);
                let delta = event.translation.x.0;
                let leading = untracked(|| leading_for_end());
                let trailing_count = untracked(|| trailing_for_end().len());
                let trailing_w = (trailing_count as f32) * SWIPE_ACT_W;
                let was_open = row_id.with(|k| open_row.with_untracked(|cur| cur.as_deref() == Some(k.as_str())));

                // Leading full-swipe commit (only when dragging rightward from closed).
                if !was_open
                    && pos > 0.0
                    && let Some(act) = leading
                    && motion::swipe_committed(
                        event.cancelled,
                        pos,
                        event.velocity_x,
                        220.0,
                        motion::SwipeRule::HORIZONTAL_ROW,
                    )
                {
                    if reduce_motion() {
                        drag_x.set(0.0);
                    } else {
                        let _ = drag_x.spring(0.0, motion::swipe_spring(event.velocity_x));
                    }
                    (act.on_press)();
                    return;
                }

                // Trailing reveal / close.
                if trailing_count > 0 {
                    let should_open = if was_open {
                        // Stay open unless dragged or flicked rightward past half-way.
                        let closing = delta > 0.0
                            && motion::swipe_committed(
                                event.cancelled,
                                delta,
                                event.velocity_x,
                                trailing_w.max(120.0),
                                motion::SwipeRule::HORIZONTAL_ROW,
                            );
                        !closing && pos < -trailing_w * 0.45
                    } else {
                        pos < 0.0
                            && motion::swipe_committed(
                                event.cancelled,
                                -pos,
                                -event.velocity_x,
                                trailing_w.max(120.0),
                                motion::SwipeRule::HORIZONTAL_ROW,
                            )
                    };
                    if should_open {
                        open_row.set(Some(row_id.get()));
                        if reduce_motion() {
                            drag_x.set(-trailing_w);
                        } else {
                            let _ = drag_x.spring(-trailing_w, motion::swipe_spring(event.velocity_x));
                        }
                        return;
                    }
                }

                if was_open {
                    open_row.set(None);
                }
                if reduce_motion() {
                    drag_x.set(0.0);
                } else {
                    let _ = drag_x.spring(0.0, motion::swipe_spring(event.velocity_x));
                }
            })
            .child(view().relative().child(row).child(fold_toggle));

        view()
            .relative()
            .overflow_hidden()
            .rounded(|| tokens::corner(Corner::Medium))
            .child(leading_tray)
            .child(trailing_tray_behind)
            .child(foreground)
            .child(trailing_tray_open)
    }
}

/// Indented vertical thread container (`12px` left margin) for nested child sessions under an
/// expanded parent session row.
pub fn nested_tree<M>(content: impl IntoChild<M>) -> View {
    view()
        .ml(px(12.0))
        .pl(px(7.0))
        .mt_0p5()
        .mb_1()
        .border_l(px(1.5))
        .border_color(|| theme().border)
        .gap_0p5()
        .child(content)
}

/// Compact 1-line nested child session row sitting inside [`nested_tree`].
pub struct NestedSessionRow<Of>(pub Of);

impl<Of: Fn() -> Face + Copy + 'static> NestedSessionRow<Of> {
    pub fn listed(
        self,
        key: &str,
        via_parent: Option<SharedString>,
        open: impl Fn() -> bool + Copy + 'static,
        on_press: impl Fn() + 'static,
    ) -> View {
        let face = computed(self.0);
        let state = move || face.with(|f| f.state);
        let beside = move || face.with(|f| f.beside);
        let recedes = move || face.with(|f| f.recedes) && !open() && !beside();
        let fingers = tokens::fingers();
        let wash = sidebar_row_wash;

        let dot = view().size(px(6.0)).flex_shrink_0().rounded_full().bg(move || match state() {
            SessionState::Waiting => tokens::ink(Ink::Attention),
            SessionState::Running => tokens::ink(Ink::Live),
            SessionState::Done | SessionState::Stopped => theme().muted_foreground.opacity(0.48),
        });

        let via = via_parent.filter(|v| !v.is_empty()).map(|parent_id| {
            mono(SharedString::from(format!("\u{21b3} {parent_id}")), Type::Micro)
                .flex_shrink_0()
                .tabular_nums()
                .text_color(|| theme().muted_foreground.opacity(0.8))
        });

        let title = label(move || face.with(|f| f.title.clone()), if fingers { Type::Step } else { Type::Meta })
            .flex_1()
            .min_w(px(0.0))
            .font_weight(FontWeight::MEDIUM)
            .number_of_lines(1_u32)
            .text_color(|| theme().foreground);

        let goal = computed(move || face.with(|f| f.goal.clone()));
        let goal_pill = when(move || goal.with(Option::is_some), move || goal_badge(face, goal));

        let remote_computer = move || face.with(|f| (f.remote && !f.computer.is_empty()).then(|| f.computer.clone()));
        let host_chip = when(
            move || remote_computer().is_some(),
            move || {
                view()
                    .flex_shrink_0()
                    .px_1()
                    .h(px(15.0))
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(|| theme().foreground.opacity(0.12))
                    .bg(|| theme().foreground.opacity(0.06))
                    .child(
                        mono(move || remote_computer().unwrap_or_default(), Type::Micro)
                            .number_of_lines(1_u32)
                            .text_color(|| theme().muted_foreground),
                    )
            },
        );

        let beside_mark = when(beside, || {
            view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::SideBySide, 11.0))
        });

        let id_label = mono(move || face.with(|f| f.id.clone()), Type::Micro)
            .flex_shrink_0()
            .tabular_nums()
            .number_of_lines(1_u32)
            .text_color(|| theme().muted_foreground);

        let active_state = move || match state() {
            SessionState::Waiting => Some((SharedString::from("Needs"), true)),
            SessionState::Running => {
                let when = face.with(|f| f.when.clone());
                (!when.is_empty()).then_some((when, false))
            }
            SessionState::Done | SessionState::Stopped => None,
        };
        let state_label = when(
            move || active_state().is_some(),
            move || {
                label(move || active_state().map(|(text, _)| text).unwrap_or_default(), Type::Micro)
                    .flex_shrink_0()
                    .tabular_nums()
                    .font_weight(STRONG)
                    .number_of_lines(1_u32)
                    .text_color(move || {
                        if active_state().is_some_and(|(_, waiting)| waiting) {
                            tokens::ink(Ink::AttentionText)
                        } else {
                            tokens::ink(Ink::Live)
                        }
                    })
            },
        );

        let mut btn = nsh_base::button()
            .w_full()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2()
            .py(px(if fingers { 9.0 } else { 5.5 }))
            .rounded(|| tokens::corner(Corner::Small))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(move |s| s.bg(move || wash().opacity(0.65)).opacity(1.0))
            .style_when(open, |s| s.bg(|| tokens::ink(Ink::Selection)))
            .active(|s| s.bg(|| theme().border))
            .style_when(move || beside() && !open(), move |s| s.bg(move || wash().opacity(0.45)))
            .style_when(recedes, |s| s.opacity(RECEDED))
            .focus_visible(|s| focus_ring(s).opacity(1.0))
            .test_id(key)
            .accessibility_label(move || Some(face.with(row_name)))
            .selected(open)
            .on_press(on_press)
            .child(dot)
            .child(via)
            .child(title)
            .child(goal_pill)
            .child(host_chip)
            .child(beside_mark)
            .child(id_label)
            .child(state_label);

        if !is_desktop() {
            btn = btn.min_h(px(tokens::touch_target()));
        }

        view().child(btn)
    }
}

/// Compact inline goal badge sitting after the session ID in `top_line`: crosshair-only for linked
/// sessions, soft live-teal `Lead` pill for an active goal's coordinator, and muted when completed.
fn goal_badge(face: Memo<Face>, goal: Memo<Option<GoalMark>>) -> View {
    let is_lead = move || goal.with(|g| g.as_ref().is_some_and(|g| g.lead));
    let active_lead = move || goal.with(|g| g.as_ref().is_some_and(|g| g.lead && !g.completed));
    let completed = move || goal.with(|g| g.as_ref().is_some_and(|g| g.completed));
    let tip = move || goal.with(|g| g.as_ref().map(goal_tooltip).unwrap_or_default());
    let fingers = tokens::fingers();
    let height = if fingers { 18.0 } else { 16.0 };
    let glyph = if fingers { 11.5 } else { 10.5 };
    let text_line = if fingers { 13.0 } else { 12.0 };
    let badge_id = untracked(|| {
        let id = face.with(|face| face.id.clone());
        if id.is_empty() { "goal-badge".to_owned() } else { format!("session-{id}-goal") }
    });
    view()
        .test_id(&badge_id)
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap_0p5()
        .h(px(height))
        .rounded(px(4.0))
        .border_1()
        .style_with(move |s| if is_lead() { s.pl_1().pr_1p5() } else { s.px_1() })
        .bg(move || if active_lead() { tokens::ink(Ink::LiveWash) } else { theme().foreground.opacity(0.06) })
        .border_color(move || {
            if active_lead() { tokens::ink(Ink::Live).opacity(0.25) } else { theme().foreground.opacity(0.12) }
        })
        .text_color(move || if active_lead() { tokens::ink(Ink::Live) } else { theme().muted_foreground })
        .style_when(completed, |s| s.opacity(0.65))
        .child(hint_on(tip, Placement::Top))
        .child(icon(Icon::Flag, glyph).flex_shrink_0())
        .child(when(is_lead, move || {
            label("Lead", Type::Micro).font_weight(STRONG).line_height(px(text_line)).number_of_lines(1_u32)
        }))
}

/// The top line of a session's row or tile: its mark, its project and id, and its trailing flags
/// and time, which a row that settles fades together for its Settle button when pointed at.
fn top_line(
    face: Memo<Face>,
    small: Type,
    height: f32,
    surface: impl Fn() -> AdaptiveColor + Copy + 'static,
    hide_pin: bool,
    promoted: Option<FoldSummary>,
) -> View {
    let state = move || face.with(|face| face.state);
    let settles = move || face.with(|face| face.settles);
    let folders = move || face.with(|face| face.folders.clone());
    let glyph = session_badge_on(folders, state, surface);
    let project = label(move || face.with(|face| project_line(&face.folders)), small)
        .number_of_lines(1_u32)
        .flex_shrink(1.0)
        .min_w(px(0.0));
    let id = label(move || face.with(|face| face.id.clone()), small)
        .flex_shrink_0()
        .tabular_nums()
        .number_of_lines(1_u32)
        .text_color(|| theme().muted_foreground);
    let goal = computed(move || face.with(|face| face.goal.clone()));
    let goal_pill = when(move || goal.with(Option::is_some), move || goal_badge(face, goal));
    let from_id = move || face.with(|face| face.from.as_ref().map(|origin| origin.id.clone()));
    let origin = when(
        move || from_id().is_some(),
        move || {
            label(move || format!("\u{2190} {}", from_id().unwrap_or_default()), small)
                .flex_shrink_0()
                .tabular_nums()
                .number_of_lines(1_u32)
                .text_color(|| theme().muted_foreground)
        },
    );
    let beside_mark = when(
        move || face.with(|face| face.beside),
        move || view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::SideBySide, 11.0)),
    );
    let promoted_check = promoted.clone();
    let promoted_label = promoted.clone();
    let promoted_tone = promoted;
    let time_text = move |src: &Option<FoldSummary>| -> SharedString {
        if matches!(state(), SessionState::Done | SessionState::Stopped)
            && let Some((text, _)) = src.as_ref().and_then(|f| f())
        {
            return text;
        }
        face.with(|face| face.when.clone())
    };
    let time = when(
        move || !time_text(&promoted_check).is_empty(),
        move || {
            let promoted_label = promoted_label.clone();
            let promoted_tone = promoted_tone.clone();
            label(move || time_text(&promoted_label), small).flex_shrink_0().number_of_lines(1_u32).style_with(
                move |s| {
                    if matches!(state(), SessionState::Done | SessionState::Stopped)
                        && let Some((_, tone)) = promoted_tone.as_ref().and_then(|f| f())
                    {
                        return match tone {
                            SessionFoldTone::Attention => {
                                s.font_weight(STRONG).text_color(|| tokens::ink(Ink::AttentionText))
                            }
                            SessionFoldTone::Live => s.font_weight(STRONG).text_color(|| tokens::ink(Ink::Live)),
                            SessionFoldTone::Neutral => s.text_color(|| theme().muted_foreground),
                        };
                    }
                    match state() {
                        SessionState::Running => s.font_weight(STRONG).text_color(|| tokens::ink(Ink::Live)),
                        SessionState::Waiting => s.font_weight(STRONG).text_color(|| tokens::ink(Ink::AttentionText)),
                        SessionState::Done | SessionState::Stopped => s.text_color(|| theme().muted_foreground),
                    }
                },
            )
        },
    );
    let named = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(project)
        .child(id)
        .child(goal_pill)
        .child(origin);
    let pinned = move || !hide_pin && face.with(|face| face.pinned);
    let pinned_icon = when(pinned, || {
        view().flex_shrink_0().text_color(|| theme().muted_foreground.opacity(0.75)).child(icon(Icon::Pin, 11.0))
    });
    let muted = move || face.with(|face| face.muted);
    let muted_icon = when(muted, || {
        view().flex_shrink_0().text_color(|| theme().muted_foreground.opacity(0.75)).child(icon(Icon::BellOff, 11.0))
    });
    let trail = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .style_with(move |s| if settles() { s.group_hover(|s| s.opacity(0.0)) } else { s })
        .child(pinned_icon)
        .child(beside_mark)
        .child(muted_icon)
        .child(time);
    view()
        .flex_row()
        .h(px(height))
        .items_center()
        .gap_2()
        .text_color(|| theme().muted_foreground)
        .child(glyph)
        .child(named)
        .child(trail)
}

pub fn unfolded<D>(detail: impl IntoChild<D>) -> View {
    let arrives = motion().entering(motion::line_arrives());
    view().bind_motion(&arrives).pt_2().gap_4().child(detail)
}

/// At most this many distinct provider icons are stacked on a session row.
const MAX_AGENT_ICONS: usize = 3;
/// Diameter of each overlapping provider chip when a session has switched providers.
const AGENT_CHIP: f32 = 18.0;
/// Size of the glyph inside a stacked provider chip.
const AGENT_CHIP_GLYPH: f32 = 11.0;
/// Horizontal overlap between adjacent stacked provider chips.
const AGENT_CHIP_OVERLAP: f32 = -6.0;
/// Opacity of prior (inactive) provider glyphs inside a stack so the active one always wins.
const PRIOR_AGENT_OPACITY: f32 = 0.5;

/// Distinct provider icons for a session's agent history, oldest first and ending with the active
/// provider, capped at `MAX_AGENT_ICONS`.
fn agent_icons(agents: &[SharedString]) -> Vec<Icon> {
    let mut icons = Vec::new();
    for agent in agents {
        if agent.trim().is_empty() {
            continue;
        }
        let mark = Icon::of_agent(agent);
        icons.retain(|&seen| seen != mark);
        icons.push(mark);
    }
    if icons.len() > MAX_AGENT_ICONS {
        let drop_count = icons.len() - MAX_AGENT_ICONS;
        icons.drain(..drop_count);
    }
    icons
}

fn agent_stack(icons: &[Icon]) -> Option<View> {
    match icons {
        [] => None,
        [only] => Some(view().flex_shrink_0().items_center().justify_center().child(icon(*only, 14.0))),
        many => {
            let last = many.len() - 1;
            let chips = many.iter().enumerate().map(|(index, &mark)| {
                let active = index == last;
                let glyph = if active {
                    view().text_color(|| theme().foreground).child(icon(mark, AGENT_CHIP_GLYPH))
                } else {
                    view().opacity(PRIOR_AGENT_OPACITY).child(icon(mark, AGENT_CHIP_GLYPH))
                };
                let chip = view()
                    .size(px(AGENT_CHIP))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(|| theme().card)
                    .border_1()
                    .border_color(|| theme().border)
                    .child(glyph);
                if index > 0 { chip.ml(px(AGENT_CHIP_OVERLAP)) } else { chip }
            });
            Some(view().flex_row().items_center().flex_shrink_0().children(chips))
        }
    }
}

fn spoken_agents(agents: &[SharedString]) -> Option<String> {
    let names: Vec<&str> = agents.iter().map(|agent| agent.trim()).filter(|agent| !agent.is_empty()).collect();
    match names.as_slice() {
        [] => None,
        [only] => Some((*only).to_owned()),
        [prior @ .., current] => Some(format!("{current} (earlier {})", prior.join(", "))),
    }
}

/// Lock-anchored active resource claim segment (`[Lock] screen`), optionally preceded by a muted
/// middot when another metadata item (remote computer or custom branch) sits before it.
fn claim_segment(
    holds: impl Fn() -> SharedString + Copy + 'static,
    preceded: impl Fn() -> bool + Copy + 'static,
    size: Type,
) -> impl IntoElement {
    when(
        move || !holds().is_empty(),
        move || {
            let sep = when(preceded, move || label("\u{00b7}", size).flex_shrink_0());
            let claim = view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .gap_1()
                .text_color(|| tokens::ink(Ink::AttentionText))
                .child(icon(Icon::Lock, 12.0).flex_shrink_0())
                .child(label(holds, size).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0)));
            view().flex_row().flex_shrink(1.0).min_w(px(0.0)).items_center().gap_1p5().child(sep).child(claim)
        },
    )
}

/// Third line for sidebar `SessionRow`: always rendered with the session's computer (muted for
/// the local machine, slightly stronger contrast for remote hosts), any custom worktree branch
/// and active resource claim on the left, and its provider icon stack on the right.
fn row_meta(key: &str, face: Memo<Face>, size: Type, height: f32) -> View {
    let computer = move || face.with(|face| face.computer.clone());
    let remote = move || face.with(|face| face.remote);
    let branch = move || face.with(custom_worktree_branch);
    let holds = move || face.with(|face| face.holds.clone());
    let agents = move || face.with(|face| face.agents.clone());
    let has_computer = move || !computer().is_empty();
    let on_computer = when(has_computer, move || {
        view()
            .flex_row()
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .items_center()
            .gap_1p5()
            .style_with(move |s| {
                if remote() {
                    s.text_color(|| theme().foreground.opacity(0.85))
                } else {
                    s.text_color(|| theme().muted_foreground)
                }
            })
            .child(icon(Icon::Computer, 13.0).flex_shrink_0())
            .child(label(computer, size).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0)))
    });
    let on_branch = when(
        move || branch().is_some(),
        move || {
            let sep = when(has_computer, move || label("\u{00b7}", size).flex_shrink_0());
            view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .gap_1()
                .child(sep)
                .child(icon(Icon::Branch, 11.0).flex_shrink_0())
                .child(
                    label(move || branch().unwrap_or_default(), size)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
        },
    );
    let held = claim_segment(holds, move || has_computer() || branch().is_some(), size);
    let left = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(on_computer)
        .child(on_branch)
        .child(held);
    let agents_id = stored(format!("{key}-agents"));
    let marks = computed(move || agent_icons(&agents()));
    let by = dynamic(move || {
        let icons = marks.get();
        let id = agents_id.get();
        untracked(|| agent_stack(&icons).map(|stack| stack.test_id(&id)))
    });
    view()
        .mt_1()
        .h(px(height))
        .flex_row()
        .items_center()
        .gap_2()
        .text_color(|| theme().muted_foreground)
        .child(left)
        .child(by)
}

/// Where a session runs: its computer, any custom worktree branch and what it holds there, and its
/// agent(s) at the end (used by Glance tiles).
fn place(
    computer: impl Fn() -> SharedString + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
    holds: impl Fn() -> SharedString + Copy + 'static,
    agents: impl Fn() -> Vec<SharedString> + Copy + 'static,
    size: Type,
) -> View {
    let on_branch = when(
        move || branch().is_some(),
        move || {
            view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .gap_1()
                .child(label("\u{00b7}", size).flex_shrink_0())
                .child(icon(Icon::Branch, 11.0).flex_shrink_0())
                .child(
                    label(move || branch().unwrap_or_default(), size)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
        },
    );
    let held = claim_segment(holds, || true, size);
    let on = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(icon(Icon::Computer, 14.0).flex_shrink_0())
        .child(label(computer, size).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(0.0)))
        .child(on_branch)
        .child(held);
    let marks = computed(move || agent_icons(&agents()));
    let by = dynamic(move || {
        let icons = marks.get();
        untracked(|| agent_stack(&icons))
    });
    let spoken = move || {
        let mut said = computer().to_string();
        if let Some(branch) = branch() {
            said.push_str(&format!(", branch {branch}"));
        }
        if !holds().is_empty() {
            said.push_str(&format!(", holds {}", holds()));
        }
        if let Some(used) = spoken_agents(&agents()) {
            said.push_str(&format!(", {used}"));
        }
        SharedString::from(said)
    };
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .text_color(|| theme().muted_foreground)
        .accessible(true)
        .label(spoken)
        .child(on)
        .child(by)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Act {
    pub key: &'static str,
    pub name: &'static str,
    /// Its SF Symbol, in the system's menu.
    pub symbol: &'static str,
}

pub fn offering(
    row: impl IntoElement + 'static,
    acts: impl Fn() -> Vec<Act> + Copy + 'static,
    on_act: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let act = move |act: ReadSignal<Act>, _| {
        let Act { key, name, .. } = act.get_untracked();
        nsh_base::menu_item()
            .on_select(move || on_act(key))
            .px_3()
            .py_2()
            .rounded(|| tokens::corner(Corner::Small))
            .hover(|s| s.bg(|| theme().muted))
            .child(label(name, Type::Step))
    };
    nsh_base::context_menu()
        .popup_style(|s| {
            s.p_1()
                .min_w(px(180.0))
                .rounded(|| tokens::corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
        })
        .disabled(move || acts().is_empty())
        .items(move || {
            acts().iter().map(|act| MenuButtonItem::new(act.key, act.name).icon(act.symbol)).collect::<Vec<_>>()
        })
        .on_select(move |key: &SharedString| {
            if let Some(act) = acts().into_iter().find(|act| act.key == key.as_str()) {
                on_act(act.key);
            }
        })
        .trigger(row)
        .child(each(acts, |act: &Act| act.key, act))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub key: SharedString,
    pub text: SharedString,
}

pub fn waiting_list<S>(
    heading: impl Fn() -> SharedString + 'static,
    all: impl Fn() -> Vec<Waiting> + Copy + 'static,
    on_take_back: impl Fn(&SharedString) + Copy + 'static,
    send: impl IntoChild<S>,
) -> impl IntoElement {
    let row = move |waiting: ReadSignal<Waiting>, _| {
        let key = waiting.with_untracked(|waiting| waiting.key.clone());
        let text = move || waiting.with(|waiting| waiting.text.clone());
        let name = move || SharedString::from(format!("Take back \u{201c}{}\u{201d}", text()));
        view()
            .flex_row()
            .items_start()
            .gap_2()
            .child(label(text, Type::Body).flex_1().min_w(px(0.0)).text_pretty())
            .child(small_icon_button(Icon::Close, name).on_press(move || on_take_back(&key)))
    };
    view()
        .gap_1p5()
        .child(label(heading, Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
        .child(view().gap_1().child(each(all, |waiting: &Waiting| waiting.key.clone(), row)))
        .child(send)
}

pub fn picture(src: impl Fn() -> SharedString + 'static, name: impl Fn() -> SharedString + 'static) -> View {
    view()
        .h(px(320.0))
        .rounded(|| tokens::corner(Corner::Medium))
        .overflow_hidden()
        .bg(|| theme().muted)
        .accessible(true)
        .label(move || SharedString::from(format!("Picture: {}", name())))
        .child(
            image(move || nsh_core::element::ImageSrc::from(src()))
                .flex_1()
                .object_fit(nsh_core::ResizeMode::Contain)
                .fade_duration(180.0),
        )
}

pub fn request_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    details: Vec<RequestDetail>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    let command = command.into_reactive();
    let has_command = command.clone();
    let has_details = !details.is_empty();
    let body = view()
        .gap_2()
        .child(when(move || !has_command.get().is_empty(), move || code_tile(command.clone()).bg(|| theme().card)))
        .child(has_details.then(|| request_details(details)));
    asking_card(title, body, place, choices, means)
}

pub(super) fn request_details(details: Vec<RequestDetail>) -> View {
    let items: Vec<View> = details
        .into_iter()
        .enumerate()
        .map(|(index, detail)| {
            let open = signal(false);
            let title = stored(SharedString::from(detail.label));
            let body = stored(SharedString::from(detail.text));
            let toggle = nsh_base::button()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .min_h(px(if tokens::fingers() { tokens::small() } else { 28.0 }))
                .rounded(|| tokens::corner(Corner::Small))
                .bg(|| theme().card)
                .border_1()
                .border_color(|| theme().border.opacity(0.75))
                .text_color(|| theme().foreground)
                .transition_all()
                .duration(motion::INSTANT)
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .test_id(&format!("request-detail-{index}"))
                .accessibility_label(move || {
                    let verb = if open.get() { "Hide" } else { "Show" };
                    Some(SharedString::from(format!("{verb} {}", title.get())))
                })
                .on_press(move || open.update(|v| *v = !*v))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .flex_1()
                        .child(view().text_color(|| theme().muted_foreground).child(icon_of(
                            move || if open.get() { Icon::ChevronDown } else { Icon::ChevronRight },
                            13.0,
                        )))
                        .child(label(move || title.get(), Type::Meta).font_weight(STRONG)),
                )
                .child(
                    label(move || SharedString::from(if open.get() { "Hide" } else { "Show" }), Type::Micro)
                        .text_color(|| theme().muted_foreground),
                );
            let expanded = when(
                move || open.get(),
                move || {
                    view()
                        .rounded(|| tokens::corner(Corner::Small))
                        .bg(|| theme().card)
                        .border_1()
                        .border_color(|| theme().border.opacity(0.6))
                        .px_3()
                        .py_2p5()
                        .child(
                            label(move || body.get(), Type::Meta)
                                .text_pretty()
                                .selectable(true)
                                .text_color(|| theme().foreground),
                        )
                },
            );
            view().gap_1p5().child(toggle).child(expanded)
        })
        .collect();
    view().gap_1p5().children(items)
}

/// What the agent asks, about `what` it shows: its plan, or its questions.
pub fn asking_card<W, M>(
    title: impl IntoReactive<SharedString>,
    what: impl IntoChild<W>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    card(label(title, Type::Body).font_weight(STRONG), what, place, choices, means)
}

/// What Alton itself offers, like watching the CI of a push: a request card with a cross in its
/// corner, so the person can ignore it and leave things as they are.
pub fn offer_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    on_ignore: impl Fn() + 'static,
) -> View {
    let title = label(title, Type::Body).font_weight(STRONG).pr(px(tokens::small()));
    let ignore = super::button::bindable(
        crate::keybindings::ActionId::CardReject,
        small_icon_button(Icon::Close, || "Ignore".into()).on_press(on_ignore),
    );
    let ignore = view().absolute().top_2().right_2().child(ignore);
    let command = command.into_reactive();
    let has_command = command.clone();
    let what = when(move || !has_command.get().is_empty(), move || code_tile(command.clone()).bg(|| theme().card));
    card(title, what, place, choices, Vec::new()).relative().child(ignore)
}

fn card<W, M>(
    title: impl IntoElement,
    what: impl IntoChild<W>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    let arrives = motion().entering(motion::request_arrives());
    let choices = view().gap_2().child(choices);
    let choices = if tokens::compact() { choices } else { choices.flex_row().flex_wrap() };
    let means = (!means.is_empty()).then(|| {
        let lines =
            means.into_iter().map(|line| label(line, Type::Meta).text_pretty().text_color(|| theme().muted_foreground));
        view().gap_1().children(lines)
    });
    let place = place.into_reactive();
    let has_place = place.clone();
    view()
        .bind_motion(&arrives)
        .p_3p5()
        .gap_3()
        .rounded(|| tokens::corner(Corner::Large))
        .bg(|| tokens::ink(Ink::AttentionWash))
        .child(title)
        .child(what)
        .child(when(
            move || !has_place.get().is_empty(),
            move || label(place.clone(), Type::Meta).text_color(|| theme().muted_foreground),
        ))
        .child(view().gap_2().child(choices).child(means))
}

/// Quiet inline recovery strip shown below the feed when a session is stopped: displays why it
/// stopped beside (or above, on compact widths) an optional one-click Resume button.
pub fn stopped_strip<A>(why: impl IntoReactive<SharedString>, action: impl IntoChild<A>) -> View {
    let text = label(why, Type::Step)
        .text_pretty()
        .text_color(|| theme().muted_foreground)
        .style_with(|s| if tokens::compact() { s.w_full() } else { s.flex_1().min_w(px(0.0)) });
    view()
        .test_id("stopped")
        .style_with(|s| {
            if tokens::compact() {
                s.flex_col().items_start().gap_2p5()
            } else {
                s.flex_row().items_center().justify_between().gap_3()
            }
        })
        .child(text)
        .child(action)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(all: &[&'static str]) -> Vec<SharedString> {
        all.iter().map(|&name| SharedString::from(name)).collect()
    }

    #[test]
    fn project_line_says_chat_when_empty_and_names_folders_otherwise() {
        assert_eq!(project_line(&[]), "Chat");
        assert_eq!(project_line(&names(&["Alton"])), "Alton");
        assert_eq!(project_line(&names(&["Alton", "aSnap"])), "Alton +1");
    }

    #[test]
    fn stacked_provider_icons_deduplicate_keep_active_last_and_cap_at_three() {
        assert_eq!(agent_icons(&names(&["Claude Code"])), vec![Icon::Claude]);
        assert_eq!(agent_icons(&names(&["Claude Code", "Antigravity"])), vec![Icon::Claude, Icon::Antigravity]);
        assert_eq!(
            agent_icons(&names(&["Claude Code", "Antigravity", "Claude Code"])),
            vec![Icon::Antigravity, Icon::Claude]
        );
        assert_eq!(
            agent_icons(&names(&["Custom", "Claude Code", "Codex", "Antigravity"])),
            vec![Icon::Claude, Icon::OpenAi, Icon::Antigravity]
        );
    }

    #[test]
    fn spoken_agents_names_the_active_provider_first_and_earlier_ones_after() {
        assert_eq!(spoken_agents(&names(&[])), None);
        assert_eq!(spoken_agents(&names(&["Antigravity"])), Some("Antigravity".into()));
        assert_eq!(
            spoken_agents(&names(&["Claude Code", "Codex", "Antigravity"])),
            Some("Antigravity (earlier Claude Code, Codex)".into())
        );
    }

    #[test]
    fn session_row_shows_inline_origin_only_when_created_by_another_session() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        let face = |id: &'static str, title: &'static str, from: Option<Origin>| Face {
            state: SessionState::Running,
            folders: vec!["Alton".into()],
            id: id.into(),
            worktree_branch: None,
            from,
            goal: None,
            title: title.into(),
            computer: "This Mac".into(),
            remote: false,
            agents: vec!["Claude Code".into()],
            when: "2m".into(),
            settles: false,
            recedes: false,
            holds: SharedString::default(),
            muted: false,
            pinned: false,
            beside: false,
        };

        let spawned = face(
            "w115",
            "Composer caret fix verification",
            Some(Origin { id: "w65".into(), spoken: "from w65 on ROCKYPC".into() }),
        );
        let direct = face("w114", "Onboarding experience design", None);
        assert_eq!(row_name(&spawned), "Composer caret fix verification, Alton w115, from w65 on ROCKYPC, Running");
        assert_eq!(row_name(&direct), "Onboarding experience design, Alton w114, Running");
        let mut chat_row = direct.clone();
        chat_row.folders.clear();
        assert_eq!(row_name(&chat_row), "Onboarding experience design, Chat w114, Running");
        let mut beside_row = spawned.clone();
        beside_row.beside = true;
        assert_eq!(
            row_name(&beside_row),
            "Composer caret fix verification, Alton w115, from w65 on ROCKYPC, Running, open beside"
        );
        let mut pinned_row = direct.clone();
        pinned_row.pinned = true;
        assert_eq!(row_name(&pinned_row), "Onboarding experience design, Alton w114, Running, pinned");

        #[component]
        fn RowHarness() -> impl IntoElement {
            let spawned_face = move || Face {
                state: SessionState::Running,
                folders: vec!["Alton".into()],
                id: "w115".into(),
                worktree_branch: None,
                from: Some(Origin { id: "w65".into(), spoken: "from w65 on ROCKYPC".into() }),
                goal: None,
                title: "Composer caret fix verification".into(),
                computer: "This Mac".into(),
                remote: false,
                agents: vec!["Claude Code".into()],
                when: "2m".into(),
                settles: false,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
            };
            let direct_face = move || Face {
                state: SessionState::Running,
                folders: vec!["Alton".into()],
                id: "w114".into(),
                worktree_branch: None,
                from: None,
                goal: None,
                title: "Onboarding experience design".into(),
                computer: "This Mac".into(),
                remote: false,
                agents: vec!["Claude Code".into()],
                when: "4m".into(),
                settles: false,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .w(px(280.0))
                    .p_2()
                    .gap_2()
                    .child(SessionRow(spawned_face).listed("session-w115", || false, || {}, || {}))
                    .child(SessionRow(direct_face).listed("session-w114", || false, || {}, || {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<RowHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(300.0), Points(400.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:session-w115").unwrap();
        app.wait_for("id:session-w114").unwrap();
        app.wait_for("\u{2190} w65").unwrap();
        assert_eq!(app.screen().count("\u{2190} w65").unwrap(), 1);
    }

    #[test]
    fn session_row_distinguishes_own_worktree_from_custom_branch() {
        assert!(is_own_worktree_branch("w1187", "w1187"));
        assert!(!is_own_worktree_branch("w1187", "wt/w1187"));
        assert!(!is_own_worktree_branch("w1187", "alton/w1187"));
        assert!(!is_own_worktree_branch("w1187", "w1188"));
        assert!(!is_own_worktree_branch("w1187", "fix/oauth"));
        assert!(!is_own_worktree_branch("", ""));

        let mk = |id: &'static str, worktree_branch: Option<&'static str>| Face {
            state: SessionState::Done,
            folders: vec!["Homepage".into()],
            id: id.into(),
            worktree_branch: worktree_branch.map(SharedString::from),
            from: None,
            goal: None,
            title: "Refine hero spacing".into(),
            computer: "MacBook".into(),
            remote: false,
            agents: vec!["Antigravity".into()],
            when: "2m".into(),
            settles: false,
            recedes: false,
            holds: SharedString::default(),
            muted: false,
            pinned: false,
            beside: false,
        };

        let own = mk("w1187", Some("w1187"));
        let custom = mk("w1185", Some("fix/oauth"));
        let direct = mk("w1184", None);

        assert_eq!(custom_worktree_branch(&own), None);
        assert_eq!(custom_worktree_branch(&custom), Some("fix/oauth".into()));
        assert_eq!(custom_worktree_branch(&direct), None);

        assert_eq!(row_name(&own), "Refine hero spacing, Homepage w1187, branch w1187, Done");
        assert_eq!(row_name(&custom), "Refine hero spacing, Homepage w1185, branch fix/oauth, Done");
        assert_eq!(row_name(&direct), "Refine hero spacing, Homepage w1184, Done");

        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn BranchRowHarness() -> impl IntoElement {
            let mk_face = |id: &'static str, title: &'static str, worktree_branch: Option<&'static str>| {
                move || Face {
                    state: SessionState::Done,
                    folders: vec!["Homepage".into()],
                    id: id.into(),
                    worktree_branch: worktree_branch.map(SharedString::from),
                    from: None,
                    goal: None,
                    title: title.into(),
                    computer: "MacBook".into(),
                    remote: false,
                    agents: vec!["Antigravity".into()],
                    when: "2m".into(),
                    settles: false,
                    recedes: false,
                    holds: SharedString::default(),
                    muted: false,
                    pinned: false,
                    beside: false,
                }
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .w(px(300.0))
                    .p_2()
                    .gap_2()
                    .child(SessionRow(mk_face("w1187", "Own worktree", Some("w1187"))).listed(
                        "session-w1187",
                        || false,
                        || {},
                        || {},
                    ))
                    .child(SessionRow(mk_face("w1185", "Custom branch", Some("fix/oauth"))).listed(
                        "session-w1185",
                        || false,
                        || {},
                        || {},
                    ))
                    .child(SessionRow(mk_face("w1184", "Direct folder", None)).listed(
                        "session-w1184",
                        || false,
                        || {},
                        || {},
                    ))
            })
        }

        let mut config = EngineConfig::new(Root::of::<BranchRowHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(300.0), Points(400.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:session-w1187").unwrap();
        app.wait_for("id:session-w1185").unwrap();
        app.wait_for("id:session-w1184").unwrap();
        app.wait_for("text:/^fix\\/oauth$/").unwrap();
        assert_eq!(
            app.screen().count("text:/^w1187$/").unwrap(),
            1,
            "own branch shows id once, not a second branch badge"
        );
        let own_id = app.screen().layout("text:/^w1187$/").unwrap().expect("own worktree id has layout");
        let direct_id = app.screen().layout("text:/^w1184$/").unwrap().expect("direct folder id has layout");
        assert!(
            (own_id.bounds.origin.x.0 - direct_id.bounds.origin.x.0).abs() < 0.5,
            "own worktree id aligns with direct folder id (no inline branch icon): own={}px direct={}px",
            own_id.bounds.origin.x.0,
            direct_id.bounds.origin.x.0
        );
        let custom_branch = app.screen().layout("text:/^fix\\/oauth$/").unwrap().expect("custom branch has layout");
        let custom_row = app.screen().layout("id:session-w1185").unwrap().expect("custom row has layout");
        assert!(custom_branch.bounds.size.width.0 > 0.0, "custom branch has positive width");
        assert!(
            custom_branch.bounds.origin.x.0 + custom_branch.bounds.size.width.0
                <= custom_row.bounds.origin.x.0 + custom_row.bounds.size.width.0,
            "custom branch stays within the 300px sidebar row"
        );
    }

    #[test]
    fn stopped_selected_session_row_on_windows_fires_settle_from_hover_and_context_menu() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static HOVER_SETTLED: AtomicUsize = AtomicUsize::new(0);
        static MENU_SETTLED: AtomicUsize = AtomicUsize::new(0);
        static ROW_PRESSED: AtomicUsize = AtomicUsize::new(0);
        HOVER_SETTLED.store(0, Ordering::SeqCst);
        MENU_SETTLED.store(0, Ordering::SeqCst);
        ROW_PRESSED.store(0, Ordering::SeqCst);

        #[component]
        fn WindowsSettleHarness() -> impl IntoElement {
            let w159 = move || Face {
                state: SessionState::Stopped,
                folders: vec!["Leaflet".into()],
                id: "w159".into(),
                worktree_branch: Some("w159".into()),
                from: None,
                goal: None,
                title: "Fix W1174 Issues On RockyMac".into(),
                computer: "This PC".into(),
                remote: false,
                agents: vec!["Antigravity".into()],
                when: "1d".into(),
                settles: true,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let swipes =
                    RowSwipes { open_row: signal(None), leading: Rc::new(|| None), trailing: Rc::new(Vec::new) };
                let row = SessionRow(w159).listed_with_swipes(
                    "session-w159",
                    || true,
                    || {
                        ROW_PRESSED.fetch_add(1, Ordering::SeqCst);
                    },
                    || {
                        HOVER_SETTLED.fetch_add(1, Ordering::SeqCst);
                    },
                    Some(swipes),
                    false,
                );
                let wrapped = offering(
                    row,
                    || {
                        vec![
                            Act { key: "pin", name: "Pin", symbol: "pin" },
                            Act { key: "settle", name: "Settle", symbol: "checkmark.circle" },
                            Act { key: "archive", name: "Archive", symbol: "archivebox" },
                        ]
                    },
                    |key| {
                        if key == "settle" {
                            MENU_SETTLED.fetch_add(1, Ordering::SeqCst);
                        }
                    },
                );
                view().flex_1().w(px(300.0)).p_2().child(wrapped)
            })
        }

        let mut config = EngineConfig::new(Root::of::<WindowsSettleHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(320.0), Points(240.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:session-w159").unwrap();

        // 1) Hovering the selected Stopped row reveals the Settle icon button and pressing it fires on_settle.
        app.hover("id:session-w159").unwrap();
        app.press("label:Settle").unwrap();
        assert_eq!(HOVER_SETTLED.load(Ordering::SeqCst), 1, "hover Settle icon button must fire on_settle on Windows");

        // 2) Right-clicking the row opens the context menu and selecting Settle fires on_act("settle").
        app.right_click("id:session-w159").unwrap();
        app.wait_for("text:/^Settle$/").unwrap();
        app.press("text:/^Settle$/").unwrap();
        assert_eq!(MENU_SETTLED.load(Ordering::SeqCst), 1, "context menu Settle must fire on_act on Windows");
    }

    #[test]
    fn three_line_session_row_shows_local_and_remote_computers_with_trailing_provider_icon() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        #[component]
        fn ThreeLineRowHarness() -> impl IntoElement {
            let local_plain = move || Face {
                state: SessionState::Running,
                folders: vec!["Alton".into()],
                id: "w1320".into(),
                worktree_branch: Some("w1320".into()),
                from: None,
                goal: None,
                title: "Three-line local row".into(),
                computer: "This Mac".into(),
                remote: false,
                agents: vec!["Antigravity".into()],
                when: "1m".into(),
                settles: false,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
            };
            let remote_row = move || Face {
                state: SessionState::Running,
                folders: vec!["MyGo".into()],
                id: "w42".into(),
                worktree_branch: None,
                from: None,
                goal: None,
                title: "Fix Tailscale reconnect".into(),
                computer: "Studio PC".into(),
                remote: true,
                agents: vec!["Codex".into()],
                when: "6m".into(),
                settles: false,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
            };
            let local_with_claim = move || Face {
                state: SessionState::Done,
                folders: vec!["Alton".into()],
                id: "w1319".into(),
                worktree_branch: None,
                from: None,
                goal: None,
                title: "Hold screen verification".into(),
                computer: "This Mac".into(),
                remote: false,
                agents: vec!["Claude Code".into()],
                when: "5m".into(),
                settles: true,
                recedes: false,
                holds: "screen".into(),
                muted: false,
                pinned: false,
                beside: false,
            };
            let remote_with_claim = move || Face {
                state: SessionState::Running,
                folders: vec!["Alton".into()],
                id: "w205".into(),
                worktree_branch: Some("w205".into()),
                from: None,
                goal: None,
                title: "Codex Task Planning Features".into(),
                computer: "ROCKYPC".into(),
                remote: true,
                agents: vec!["Antigravity".into()],
                when: "21m".into(),
                settles: false,
                recedes: false,
                holds: "iOS simulator".into(),
                muted: false,
                pinned: false,
                beside: false,
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .w(px(300.0))
                    .p_2()
                    .gap_2()
                    .child(SessionRow(local_plain).listed("session-w1320", || false, || {}, || {}))
                    .child(SessionRow(remote_row).listed("session-w42", || false, || {}, || {}))
                    .child(SessionRow(local_with_claim).listed("session-w1319", || false, || {}, || {}))
                    .child(SessionRow(remote_with_claim).listed("session-w205", || false, || {}, || {}))
            })
        }

        let mut config = EngineConfig::new(Root::of::<ThreeLineRowHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(320.0), Points(500.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:session-w1320").unwrap();
        app.wait_for("id:session-w42").unwrap();
        app.wait_for("id:session-w1319").unwrap();
        app.wait_for("id:session-w205").unwrap();

        assert_eq!(app.screen().count("text:/^This Mac$/").unwrap(), 2, "local rows display This Mac on line 3");
        assert_eq!(app.screen().count("text:/^Studio PC$/").unwrap(), 1, "remote computer name must render on line 3");
        assert_eq!(
            app.screen().count("text:/^screen$/").unwrap(),
            1,
            "local claim renders resource name with lock icon on line 3"
        );
        assert_eq!(
            app.screen().count("text:/^holds /").unwrap(),
            0,
            "lock-anchored claim segment replaces bare 'holds ' prefix"
        );
        assert_eq!(app.screen().count("text:/^ROCKYPC$/").unwrap(), 1, "remote host renders before claim");
        assert_eq!(app.screen().count("text:/^iOS simulator$/").unwrap(), 1, "remote claim renders after middot");
        assert_eq!(
            app.screen().count("text:/^\\u{00b7}$/").unwrap(),
            2,
            "middots appear between computer and claim on both local and remote claim rows"
        );

        let local_h = app.screen().layout("id:session-w1320").unwrap().unwrap().bounds.size.height.0;
        let remote_h = app.screen().layout("id:session-w42").unwrap().unwrap().bounds.size.height.0;
        let claim_h = app.screen().layout("id:session-w1319").unwrap().unwrap().bounds.size.height.0;
        assert!(
            (local_h - remote_h).abs() < 0.5,
            "local ({local_h}px) and remote ({remote_h}px) rows must share uniform 3-line height"
        );
        assert!(
            (local_h - claim_h).abs() < 0.5,
            "local ({local_h}px) and claim ({claim_h}px) rows must share uniform 3-line height"
        );

        let title = app.screen().layout("text:/^Fix Tailscale reconnect$/").unwrap().unwrap().bounds;
        let computer = app.screen().layout("text:/^Studio PC$/").unwrap().unwrap().bounds;
        let provider = app.screen().layout("id:session-w42-agents").unwrap().unwrap().bounds;
        assert!(
            computer.origin.y.0 >= title.origin.y.0 + title.size.height.0 - 1.0,
            "computer sits on line 3 below the title"
        );
        assert!(
            provider.origin.y.0 >= title.origin.y.0 + title.size.height.0 - 1.0,
            "provider icon sits on line 3 below the title, not on line 2"
        );
        assert!(
            provider.origin.x.0 > computer.origin.x.0 + computer.size.width.0,
            "provider icon sits to the right of the computer label on line 3"
        );
        let comp_mid_y = computer.origin.y.0 + computer.size.height.0 * 0.5;
        let prov_mid_y = provider.origin.y.0 + provider.size.height.0 * 0.5;
        assert!(
            (comp_mid_y - prov_mid_y).abs() <= 2.0,
            "provider icon vertically aligns with computer label on line 3: comp={comp_mid_y}px prov={prov_mid_y}px"
        );

        let claimed_face = Face {
            state: SessionState::Running,
            folders: vec!["Alton".into()],
            id: "w1319".into(),
            worktree_branch: None,
            from: None,
            goal: None,
            title: "Hold screen verification".into(),
            computer: "This Mac".into(),
            remote: false,
            agents: vec!["Claude Code".into()],
            when: "5m".into(),
            settles: false,
            recedes: false,
            holds: "screen".into(),
            muted: false,
            pinned: false,
            beside: false,
        };
        assert_eq!(row_name(&claimed_face), "Hold screen verification, Alton w1319, holds screen, Running");
    }

    #[test]
    fn session_row_renders_inline_goal_badge_on_top_line_without_growing_row_height() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        let mk = |id: &'static str, title: &'static str, from: Option<Origin>, goal: Option<GoalMark>| Face {
            state: SessionState::Running,
            folders: vec!["Alton".into()],
            id: id.into(),
            worktree_branch: None,
            from,
            goal,
            title: title.into(),
            computer: "RockyMac".into(),
            remote: false,
            agents: vec!["Antigravity".into()],
            when: "5m".into(),
            settles: false,
            recedes: false,
            holds: SharedString::default(),
            muted: false,
            pinned: false,
            beside: false,
        };

        let plain = mk("w1365", "Fix multi-selection bug", None, None);
        let linked = mk(
            "w1366",
            "Extract remote nav hooks",
            Some(Origin { id: "w1340".into(), spoken: "from w1340".into() }),
            Some(GoalMark { title: "Decouple TV remote into plugin".into(), lead: false, completed: false }),
        );
        let lead = mk(
            "w1340",
            "Decouple TV remote into plugin",
            None,
            Some(GoalMark { title: "Decouple TV remote into plugin".into(), lead: true, completed: false }),
        );
        let done_goal = mk(
            "w1349",
            "Goal mode navigation polish",
            None,
            Some(GoalMark { title: "Simplified Lead-first Goals UI".into(), lead: true, completed: true }),
        );

        assert_eq!(row_name(&plain), "Fix multi-selection bug, Alton w1365, Running");
        assert_eq!(
            row_name(&linked),
            "Extract remote nav hooks, Alton w1366, from w1340, goal Decouple TV remote into plugin, Running"
        );
        assert_eq!(
            row_name(&lead),
            "Decouple TV remote into plugin, Alton w1340, lead for goal Decouple TV remote into plugin, Running"
        );
        assert_eq!(
            row_name(&done_goal),
            "Goal mode navigation polish, Alton w1349, completed goal Simplified Lead-first Goals UI, Running"
        );
        assert_eq!(goal_tooltip(linked.goal.as_ref().unwrap()), "Goal \u{00b7} Decouple TV remote into plugin");
        assert_eq!(goal_tooltip(lead.goal.as_ref().unwrap()), "Lead \u{00b7} Decouple TV remote into plugin");
        assert_eq!(
            goal_tooltip(done_goal.goal.as_ref().unwrap()),
            "Completed goal \u{00b7} Simplified Lead-first Goals UI"
        );

        #[component]
        fn GoalBadgeHarness() -> impl IntoElement {
            let mk_face = |id: &'static str,
                           title: &'static str,
                           from_id: Option<&'static str>,
                           goal: Option<(&'static str, bool)>| {
                move || Face {
                    state: SessionState::Running,
                    folders: vec!["Alton".into()],
                    id: id.into(),
                    worktree_branch: None,
                    from: from_id.map(|fid| Origin { id: fid.into(), spoken: format!("from {fid}").into() }),
                    goal: goal.map(|(gtitle, lead)| GoalMark { title: gtitle.into(), lead, completed: false }),
                    title: title.into(),
                    computer: "RockyMac".into(),
                    remote: false,
                    agents: vec!["Antigravity".into()],
                    when: "5m".into(),
                    settles: false,
                    recedes: false,
                    holds: SharedString::default(),
                    muted: false,
                    pinned: false,
                    beside: false,
                }
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .w(px(286.0))
                    .p_2()
                    .gap_2()
                    .child(SessionRow(mk_face("w1365", "Plain session", None, None)).listed(
                        "session-w1365",
                        || false,
                        || {},
                        || {},
                    ))
                    .child(
                        SessionRow(mk_face(
                            "w1366",
                            "Linked goal worker",
                            Some("w1340"),
                            Some(("Decouple TV remote into plugin", false)),
                        ))
                        .listed("session-w1366", || true, || {}, || {}),
                    )
                    .child(
                        SessionRow(mk_face(
                            "w1340",
                            "Lead goal session",
                            None,
                            Some(("Decouple TV remote into plugin", true)),
                        ))
                        .listed("session-w1340", || false, || {}, || {}),
                    )
            })
        }

        let mut config = EngineConfig::new(Root::of::<GoalBadgeHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(310.0), Points(420.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:session-w1365").unwrap();
        app.wait_for("id:session-w1366-goal").unwrap();
        app.wait_for("id:session-w1340-goal").unwrap();

        assert_eq!(app.screen().count("id:session-w1365-goal").unwrap(), 0, "plain session renders no goal badge");
        assert_eq!(app.screen().count("text:/^Lead$/").unwrap(), 1, "only the Lead session badge shows the Lead label");

        let plain_row = app.screen().layout("id:session-w1365").unwrap().unwrap().bounds;
        let linked_row = app.screen().layout("id:session-w1366").unwrap().unwrap().bounds;
        let lead_row = app.screen().layout("id:session-w1340").unwrap().unwrap().bounds;
        assert!(
            (plain_row.size.height.0 - linked_row.size.height.0).abs() < 0.5,
            "linked goal badge must keep 3-line row height: plain={}px linked={}px",
            plain_row.size.height.0,
            linked_row.size.height.0
        );
        assert!(
            (plain_row.size.height.0 - lead_row.size.height.0).abs() < 0.5,
            "lead goal badge must keep 3-line row height: plain={}px lead={}px",
            plain_row.size.height.0,
            lead_row.size.height.0
        );

        let linked_badge = app.screen().layout("id:session-w1366-goal").unwrap().unwrap().bounds;
        let lead_badge = app.screen().layout("id:session-w1340-goal").unwrap().unwrap().bounds;
        let linked_id = app.screen().layout("text:/^w1366$/").unwrap().unwrap().bounds;
        let linked_origin = app.screen().layout("text:/^\\u{2190} w1340$/").unwrap().unwrap().bounds;
        assert!(
            linked_badge.origin.x.0 >= linked_id.origin.x.0 + linked_id.size.width.0 - 0.5,
            "goal badge sits after the session id"
        );
        assert!(
            linked_origin.origin.x.0 >= linked_badge.origin.x.0 + linked_badge.size.width.0 - 0.5,
            "origin tag sits after the goal badge"
        );
        assert!(
            lead_badge.size.width.0 > linked_badge.size.width.0,
            "lead badge ({}px) is wider than icon-only linked badge ({}px)",
            lead_badge.size.width.0,
            linked_badge.size.width.0
        );
        assert!(
            lead_badge.origin.x.0 + lead_badge.size.width.0 <= lead_row.origin.x.0 + lead_row.size.width.0,
            "lead badge stays inside the 286px sidebar row"
        );
    }

    #[test]
    fn foldable_parent_row_and_nested_tree_render_toggle_and_12px_indent() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root};
        use nsh_testing::Headless;

        #[component]
        fn FoldableTreeHarness() -> impl IntoElement {
            let expanded = signal(true);
            let parent_face = move || Face {
                state: SessionState::Done,
                folders: vec!["Alton".into()],
                id: "w1369".into(),
                worktree_branch: None,
                from: None,
                goal: None,
                title: "Goal Module UI Redesign Sketches".into(),
                computer: "RockyMac".into(),
                remote: false,
                agents: vec!["Antigravity".into()],
                when: "3m".into(),
                settles: false,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
            };
            let child_face = move || Face {
                state: SessionState::Running,
                folders: vec!["Alton".into()],
                id: "w1371".into(),
                worktree_branch: None,
                from: Some(Origin { id: "w1369".into(), spoken: "from w1369".into() }),
                goal: None,
                title: "Parent-child session tree design".into(),
                computer: "ROCKYPC".into(),
                remote: true,
                agents: vec!["Antigravity".into()],
                when: "4m".into(),
                settles: false,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
            };
            let fold = SessionFold {
                count: Rc::new(|| 2),
                expanded: Rc::new(move || expanded.get()),
                tone: Rc::new(|| SessionFoldTone::Live),
                summary: Rc::new(|| Some((SharedString::from("1 working"), SessionFoldTone::Live))),
                on_toggle: Rc::new(move || expanded.update(|e| *e = !*e)),
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .w(px(304.0))
                    .p_2()
                    .child(SessionRow(parent_face).listed_with_swipes_and_fold(
                        "session-w1369",
                        || false,
                        || {},
                        || {},
                        None,
                        false,
                        Some(fold.clone()),
                    ))
                    .child(when(
                        move || expanded.get(),
                        move || {
                            nested_tree(NestedSessionRow(child_face).listed(
                                "session-w1371",
                                Some("w1352".into()),
                                || true,
                                || {},
                            ))
                        },
                    ))
            })
        }

        let mut config = EngineConfig::new(Root::of::<FoldableTreeHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(320.0), Points(360.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:session-w1369").unwrap();
        app.wait_for("id:session-w1369-toggle").unwrap();
        app.wait_for("id:session-w1371").unwrap();

        let parent = app.screen().layout("id:session-w1369").unwrap().unwrap().bounds;
        let toggle = app.screen().layout("id:session-w1369-toggle").unwrap().unwrap().bounds;
        let child = app.screen().layout("id:session-w1371").unwrap().unwrap().bounds;

        assert!(
            toggle.origin.x.0 + toggle.size.width.0 <= parent.origin.x.0 + parent.size.width.0 + 0.5,
            "disclosure pill stays inside the 320px sidebar parent row"
        );
        let indent = child.origin.x.0 - parent.origin.x.0;
        assert!(
            (18.0..=23.0).contains(&indent),
            "nested child row is indented by 12px margin + 1.5px border + 7px padding (~20.5px), got {indent}px"
        );
        assert!(
            child.origin.x.0 + child.size.width.0 <= parent.origin.x.0 + parent.size.width.0 + 0.5,
            "nested child row fits cleanly inside the 320px sidebar"
        );
        assert_eq!(app.screen().count("text:/^1 working$/").unwrap(), 1, "promoted parent shows active child summary");
        assert_eq!(app.screen().count("text:/^ROCKYPC$/").unwrap(), 1, "remote child shows compact host chip");

        app.press("id:session-w1369-toggle").unwrap();
        app.wait_for_gone("id:session-w1371", std::time::Duration::from_secs(2)).unwrap();
        app.press("id:session-w1369-toggle").unwrap();
        app.wait_for("id:session-w1371").unwrap();
    }
}
