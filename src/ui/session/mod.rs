use std::{cell::Cell, rc::Rc, time::Duration};

use icebow_proto::{RequestDetail, SessionState};

use nsh_base::{MenuButtonItem, theme};
use nsh_core::{element::IntoChild, prelude::*};

mod asking;
mod compaction;
mod drawing;
mod errand;
mod error_card;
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
pub use turn::InlineCanvasRenderer;

use super::{
    button::{NavFocusable, focus_ring, hint_on, mobile_hit_slop, small_icon_button},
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
    /// Running turn has gone unusually quiet and is approaching automatic stall recovery.
    pub quiet: bool,
}

/// How much of a receding row shows.
const RECEDED: f32 = 0.78;
/// How long the inline copy-ID button stays checked after copying.
const ID_COPIED_FOR: Duration = Duration::from_secs(2);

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

/// What a row says to a screen reader: its title, its project and id, its worktree branch, and its
/// state, as the row shows them, rather than every word on it run together.
fn row_name(face: &Face) -> SharedString {
    let project = format!("{} {}", project_line(&face.folders), face.id);
    let branch = face.worktree_branch.as_deref().map(|b| format!("branch {b}")).unwrap_or_default();
    let from = face.from.as_ref().map_or("", |origin| origin.spoken.as_str());
    let holds = if face.holds.is_empty() { String::new() } else { format!("holds {}", face.holds) };
    let pinned = if face.pinned { "pinned" } else { "" };
    let muted = if face.muted { "muted" } else { "" };
    let beside = if face.beside { "open beside" } else { "" };
    let quiet = if face.quiet { "quiet" } else { "" };
    let parts = [
        face.title.as_str(),
        project.trim(),
        branch.as_str(),
        from,
        holds.as_str(),
        spoken(face.state),
        quiet,
        pinned,
        beside,
        muted,
    ];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ").into()
}

pub use super::widgets::{RowSwipes, SwipeAct, SwipeTone};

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

fn session_row_hero_key(key: &str) -> impl Fn() -> Option<std::sync::Arc<str>> + 'static {
    let hero_key = (!key.is_empty()).then(|| std::sync::Arc::<str>::from(format!("session-hero:{key}")));
    move || {
        if !tokens::panes() && os() != nsh_core::platform::Os::Ios { hero_key.clone() } else { None }
    }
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
        let copy_key = is_desktop().then_some(key);
        let top = top_line(face, small, head, badge_surface, hide_pin, promoted_summary, copy_key);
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
            return view()
                .relative()
                .group()
                .shared_bounds(session_row_hero_key(key))
                .child(row)
                .child(settle)
                .child(fold_toggle);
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
            .shared_bounds(session_row_hero_key(key))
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
            SessionState::Running if face.with(|f| f.quiet) => tokens::ink(Ink::Attention),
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
                let (when, quiet) = face.with(|f| (f.when.clone(), f.quiet));
                (!when.is_empty()).then_some((when, quiet))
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
            .child(host_chip)
            .child(beside_mark)
            .child(id_label)
            .child(state_label);

        if !is_desktop() {
            btn = btn.min_h(px(tokens::touch_target()));
        }

        view().shared_bounds(session_row_hero_key(key)).child(btn)
    }
}

fn copy_id_button(key: &str, face: Memo<Face>, height: f32) -> impl IntoElement {
    let btn_key = stored(format!("{key}-copy-id"));
    let has_id = move || face.with(|f| !f.id.is_empty());
    when(has_id, move || {
        let copied = signal(false);
        let epoch = Rc::new(Cell::new(0u64));
        let tip = move || SharedString::from(if copied.get() { "Copied" } else { "Copy ID" });
        let on_copy = move || {
            let value = untracked(move || face.with(|f| f.id.clone()));
            if value.is_empty() {
                return;
            }
            drop(set_clipboard_text(value.to_string()));
            let next = epoch.get().wrapping_add(1);
            epoch.set(next);
            copied.set(true);
            let epoch = Rc::clone(&epoch);
            drop(spawn(async move {
                timer(ID_COPIED_FOR).await;
                if epoch.get() == next {
                    let _ = copied.try_set(false);
                }
            }));
        };
        nsh_base::button()
            .size(px(height))
            .ml(px(-2.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .hit_slop(EdgeInsets::all(px(3.0)))
            .rounded(|| tokens::corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .opacity(0.0)
            .pointer_events(PointerEvents::None)
            .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
            .hover(move |s| {
                s.bg(|| theme().foreground.opacity(0.08))
                    .text_color(move || if copied.get() { tokens::ink(Ink::Success) } else { theme().foreground })
            })
            .active(|s| s.bg(|| theme().foreground.opacity(0.14)).scale(motion::press_scale(false)))
            .style_when(
                move || copied.get(),
                |s| s.opacity(1.0).pointer_events(PointerEvents::Auto).text_color(|| tokens::ink(Ink::Success)),
            )
            .focus_visible(|s| focus_ring(s).opacity(1.0).pointer_events(PointerEvents::Auto))
            .test_id(&btn_key.get())
            .accessibility_label(move || Some(tip()))
            .child(hint_on(tip, Placement::Top))
            .on_press(on_copy)
            .child(icon_of(move || if copied.get() { Icon::Check } else { Icon::Copy }, 12.0))
    })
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
    copy_key: Option<&str>,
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
    let copy_btn = copy_key.map(|key| copy_id_button(key, face, height));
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
                        SessionState::Running if face.with(|f| f.quiet) => {
                            s.font_weight(STRONG).text_color(|| tokens::ink(Ink::AttentionText))
                        }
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
        .child(origin)
        .child(copy_btn);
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
    pub destructive: bool,
}

impl Act {
    pub const fn new(key: &'static str, name: &'static str, symbol: &'static str) -> Self {
        Self { key, name, symbol, destructive: false }
    }

    pub const fn destructive(key: &'static str, name: &'static str, symbol: &'static str) -> Self {
        Self { key, name, symbol, destructive: true }
    }
}

pub fn offering(
    row: impl IntoElement + 'static,
    acts: impl Fn() -> Vec<Act> + Copy + 'static,
    on_act: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let act = move |act: ReadSignal<Act>, _| {
        let Act { key, name, destructive, .. } = act.get_untracked();
        nsh_base::menu_item()
            .on_select(move || on_act(key))
            .px_3()
            .py_2()
            .rounded(|| tokens::corner(Corner::Small))
            .hover(|s| s.bg(|| theme().muted))
            .child(label(name, Type::Step).style_when(move || destructive, |s| s.text_color(|| theme().destructive)))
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
            acts()
                .iter()
                .map(|act| MenuButtonItem::new(act.key, act.name).icon(act.symbol).destructive(act.destructive))
                .collect::<Vec<_>>()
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
        let key_nav = key.clone();
        let text = move || waiting.with(|waiting| waiting.text.clone());
        let name = move || SharedString::from(format!("Take back \u{201c}{}\u{201d}", text()));
        view()
            .flex_row()
            .items_start()
            .gap_2()
            .child(label(text, Type::Body).flex_1().min_w(px(0.0)).text_pretty())
            .child(small_icon_button(Icon::Close, name).on_press(move || on_take_back(&key)).nav_focus_in_scope(
                10,
                30,
                false,
                move || {
                    on_take_back(&key_nav);
                    true
                },
            ))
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
                .nav_focus_in_scope(10, (10 + index).min(u16::MAX as usize) as u16, false, move || {
                    open.update(|v| *v = !*v);
                    true
                })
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

/// What Icebow itself offers, like watching the CI of a push: a request card with a cross in its
/// corner, so the person can ignore it and leave things as they are.
pub fn offer_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    on_ignore: impl Fn() + 'static,
) -> View {
    let title = label(title, Type::Body).font_weight(STRONG).pr(px(tokens::small()));
    let on_ignore = Rc::new(on_ignore);
    let on_ignore_nav = Rc::clone(&on_ignore);
    let ignore = super::button::bindable(
        crate::keybindings::ActionId::CardReject,
        small_icon_button(Icon::Close, || "Ignore".into()).on_press(move || on_ignore()).nav_focus_in_scope(
            10,
            90,
            false,
            move || {
                on_ignore_nav();
                true
            },
        ),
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
    let choices = view().gap_2().style_when(|| !tokens::compact(), |s| s.flex_row().flex_wrap()).child(choices);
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

/// Quiet inline recovery strip shown below the feed when a session is stopped: keeps
/// `"Stopped by you."` lightweight, and renders errors or automatic retries as a structured card
/// with recovery guidance, optional collapsible details, and one-click actions.
pub fn stopped_strip<A>(
    why: impl IntoReactive<SharedString>,
    retrying: impl IntoReactive<bool>,
    action: impl IntoChild<A>,
) -> View {
    error_card::stopped_error_strip(why, retrying, action)
}

/// Inline attention banner shown below the live feed when a running turn has gone unusually quiet
/// before Icebow automatically stops and retries it.
pub fn stall_warning_strip<A>(
    title: impl IntoReactive<SharedString>,
    badge: impl IntoReactive<SharedString>,
    body: impl IntoReactive<SharedString>,
    action: impl IntoChild<A>,
) -> View {
    error_card::stall_warning_strip(title, badge, body, action)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(all: &[&'static str]) -> Vec<SharedString> {
        all.iter().map(|&name| SharedString::from(name)).collect()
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
    fn session_row_shows_inline_origin_only_when_created_by_another_session() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;

        let face = |id: &'static str, title: &'static str, from: Option<Origin>| Face {
            state: SessionState::Running,
            folders: vec!["Icebow".into()],
            id: id.into(),
            worktree_branch: None,
            from,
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
            quiet: false,
        };

        let spawned = face(
            "w115",
            "Composer caret fix verification",
            Some(Origin { id: "w65".into(), spoken: "from w65 on ROCKYPC".into() }),
        );
        let direct = face("w114", "Onboarding experience design", None);
        assert_eq!(row_name(&spawned), "Composer caret fix verification, Icebow w115, from w65 on ROCKYPC, Running");
        assert_eq!(row_name(&direct), "Onboarding experience design, Icebow w114, Running");
        let mut chat_row = direct.clone();
        chat_row.folders.clear();
        assert_eq!(row_name(&chat_row), "Onboarding experience design, Chat w114, Running");
        let mut beside_row = spawned.clone();
        beside_row.beside = true;
        assert_eq!(
            row_name(&beside_row),
            "Composer caret fix verification, Icebow w115, from w65 on ROCKYPC, Running, open beside"
        );
        let mut pinned_row = direct.clone();
        pinned_row.pinned = true;
        assert_eq!(row_name(&pinned_row), "Onboarding experience design, Icebow w114, Running, pinned");

        #[component]
        fn RowHarness() -> impl IntoElement {
            let spawned_face = move || Face {
                state: SessionState::Running,
                folders: vec!["Icebow".into()],
                id: "w115".into(),
                worktree_branch: None,
                from: Some(Origin { id: "w65".into(), spoken: "from w65 on ROCKYPC".into() }),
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
                quiet: false,
            };
            let direct_face = move || Face {
                state: SessionState::Running,
                folders: vec!["Icebow".into()],
                id: "w114".into(),
                worktree_branch: None,
                from: None,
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
                quiet: false,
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
        assert!(!is_own_worktree_branch("w1187", "icebow/w1187"));
        assert!(!is_own_worktree_branch("w1187", "w1188"));
        assert!(!is_own_worktree_branch("w1187", "fix/oauth"));
        assert!(!is_own_worktree_branch("", ""));

        let mk = |id: &'static str, worktree_branch: Option<&'static str>| Face {
            state: SessionState::Done,
            folders: vec!["Homepage".into()],
            id: id.into(),
            worktree_branch: worktree_branch.map(SharedString::from),
            from: None,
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
            quiet: false,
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
                    quiet: false,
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
                quiet: false,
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
                            Act::new("pin", "Pin", "pin"),
                            Act::new("settle", "Settle", "checkmark.circle"),
                            Act::new("archive", "Archive", "archivebox"),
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
                folders: vec!["Icebow".into()],
                id: "w1320".into(),
                worktree_branch: Some("w1320".into()),
                from: None,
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
                quiet: false,
            };
            let remote_row = move || Face {
                state: SessionState::Running,
                folders: vec!["MyGo".into()],
                id: "w42".into(),
                worktree_branch: None,
                from: None,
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
                quiet: false,
            };
            let local_with_claim = move || Face {
                state: SessionState::Done,
                folders: vec!["Icebow".into()],
                id: "w1319".into(),
                worktree_branch: None,
                from: None,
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
                quiet: false,
            };
            let remote_with_claim = move || Face {
                state: SessionState::Running,
                folders: vec!["Icebow".into()],
                id: "w205".into(),
                worktree_branch: Some("w205".into()),
                from: None,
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
                quiet: false,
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
            folders: vec!["Icebow".into()],
            id: "w1319".into(),
            worktree_branch: None,
            from: None,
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
            quiet: false,
        };
        assert_eq!(row_name(&claimed_face), "Hold screen verification, Icebow w1319, holds screen, Running");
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
                folders: vec!["Icebow".into()],
                id: "w1369".into(),
                worktree_branch: None,
                from: None,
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
                quiet: false,
            };
            let child_face = move || Face {
                state: SessionState::Running,
                folders: vec!["Icebow".into()],
                id: "w1371".into(),
                worktree_branch: None,
                from: Some(Origin { id: "w1369".into(), spoken: "from w1369".into() }),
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
                quiet: false,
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

    #[test]
    fn session_row_hover_copy_id_copies_without_opening_row_and_skips_mobile() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Points, Root, Size};
        use nsh_testing::Headless;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static ROW_PRESSED: AtomicUsize = AtomicUsize::new(0);
        static MENU_COPIED: AtomicUsize = AtomicUsize::new(0);
        ROW_PRESSED.store(0, Ordering::SeqCst);
        MENU_COPIED.store(0, Ordering::SeqCst);

        #[component]
        fn CopyIdHarness() -> impl IntoElement {
            let settled_row = move || Face {
                state: SessionState::Done,
                folders: vec!["Leaflet".into()],
                id: "w-xee1d4".into(),
                worktree_branch: Some("w-xee1d4".into()),
                from: None,
                title: "Clarify Plus requirement and Chinese support".into(),
                computer: "This Mac".into(),
                remote: false,
                agents: vec!["Codex".into()],
                when: "6m".into(),
                settles: false,
                recedes: true,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
                quiet: false,
            };
            let spawned_row = move || Face {
                state: SessionState::Running,
                folders: vec!["Icebow".into()],
                id: "w-abc123".into(),
                worktree_branch: None,
                from: Some(Origin { id: "w-root1".into(), spoken: "from w-root1".into() }),
                title: "Verify spawned row spacing".into(),
                computer: "ROCKYPC".into(),
                remote: true,
                agents: vec!["Antigravity".into()],
                when: "2m".into(),
                settles: false,
                recedes: false,
                holds: SharedString::default(),
                muted: false,
                pinned: false,
                beside: false,
                quiet: false,
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let row = SessionRow(settled_row).listed(
                    "session-w-xee1d4",
                    || false,
                    || {
                        ROW_PRESSED.fetch_add(1, Ordering::SeqCst);
                    },
                    || {},
                );
                let wrapped = offering(
                    row,
                    || vec![Act::new("pin", "Pin", "pin"), Act::new("copy-id", "Copy ID", "doc.on.doc")],
                    |key| {
                        if key == "copy-id" {
                            MENU_COPIED.fetch_add(1, Ordering::SeqCst);
                        }
                    },
                );
                view().flex_1().w(px(300.0)).p_2().gap_2().child(wrapped).child(SessionRow(spawned_row).listed(
                    "session-w-abc123",
                    || false,
                    || {},
                    || {},
                ))
            })
        }

        // Desktop: inline hover copy button sits beside the ID and copies without firing row press.
        let mut config = EngineConfig::new(Root::of::<CopyIdHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(320.0), Points(320.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:session-w-xee1d4").unwrap();
        app.wait_for("id:session-w-xee1d4-copy-id").unwrap();
        app.wait_for("id:session-w-abc123-copy-id").unwrap();

        let row_bounds = app.screen().layout("id:session-w-xee1d4").unwrap().unwrap().bounds;
        let id_bounds = app.screen().layout("text:/^w-xee1d4$/").unwrap().unwrap().bounds;
        let copy_bounds = app.screen().layout("id:session-w-xee1d4-copy-id").unwrap().unwrap().bounds;
        assert!(
            copy_bounds.origin.x.0 >= id_bounds.origin.x.0 + id_bounds.size.width.0,
            "copy button sits immediately to the right of the session ID: id={id_bounds:?} copy={copy_bounds:?}"
        );
        assert!(
            copy_bounds.origin.x.0 + copy_bounds.size.width.0 <= row_bounds.origin.x.0 + row_bounds.size.width.0,
            "copy button stays inside the row bounds"
        );
        let id_mid_y = id_bounds.origin.y.0 + id_bounds.size.height.0 * 0.5;
        let copy_mid_y = copy_bounds.origin.y.0 + copy_bounds.size.height.0 * 0.5;
        assert!(
            (id_mid_y - copy_mid_y).abs() <= 2.0,
            "copy button aligns vertically with the session ID: id_y={id_mid_y} copy_y={copy_mid_y}"
        );

        // Spawned row: copy button sits after `← w-root1` without leaving a gap between ID and origin.
        let spawned_origin = app.screen().layout("text:/^\\u{2190} w-root1$/").unwrap().unwrap().bounds;
        let spawned_copy = app.screen().layout("id:session-w-abc123-copy-id").unwrap().unwrap().bounds;
        assert!(
            spawned_copy.origin.x.0 >= spawned_origin.origin.x.0 + spawned_origin.size.width.0,
            "spawned row copy button sits after the origin cue"
        );

        app.hover("id:session-w-xee1d4").unwrap();
        app.press("id:session-w-xee1d4-copy-id").unwrap();
        app.wait_for("label:Copied").unwrap();
        assert_eq!(ROW_PRESSED.load(Ordering::SeqCst), 0, "pressing copy ID must not trigger row open");

        // Pressing the row itself still opens it.
        app.press("id:session-w-xee1d4").unwrap();
        assert_eq!(ROW_PRESSED.load(Ordering::SeqCst), 1, "pressing the row surface must still open the session");

        // Context menu offers Copy ID and triggers on_act("copy-id").
        app.right_click("id:session-w-xee1d4").unwrap();
        app.wait_for("text:/^Copy ID$/").unwrap();
        app.press("text:/^Copy ID$/").unwrap();
        assert_eq!(MENU_COPIED.load(Ordering::SeqCst), 1, "context menu Copy ID must fire on_act");

        // Mobile: no inline hover-only copy button is rendered.
        let mut mobile = EngineConfig::new(Root::of::<CopyIdHarness>());
        mobile.environment.os = Os::Ios;
        mobile.viewport = Size::new(Points(320.0), Points(320.0));
        let mut mobile_app = Headless::start(mobile).unwrap();
        mobile_app.wait_for("id:session-w-xee1d4").unwrap();
        assert_eq!(
            mobile_app.screen().count("id:session-w-xee1d4-copy-id").unwrap(),
            0,
            "mobile rows must not render hover-only inline copy button"
        );
    }
}
