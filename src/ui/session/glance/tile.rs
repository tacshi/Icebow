//! A session as a tile of Glance: its row's top line and its title, then what it is doing or
//! asks, what its agent said last, how far through its to-dos it is, and where it runs.

use crate::i18n::{tr, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::SessionState;
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{GLANCED, Spot};
use crate::ui::session::{
    row::{Face, custom_worktree_branch, place, project_line, top_line},
    turn::step::{STEP_ICON_SLOT, StepGlyphKind, classify_doing, running_glyph},
};
use crate::{
    timeline::Glimpse,
    ui::{
        button::focus_ring,
        icons::{Icon, icon},
        motion,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

/// A session as Glance shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Glanced {
    pub face: Face,
    pub glimpse: Glimpse,
    /// What it asks the person, while it needs them.
    pub asks: Option<SharedString>,
    /// The pull request it follows, as `PR #31`.
    pub pull: Option<SharedString>,
}

const SAID_LINE: f32 = 16.0;

/// The tile of a session at its `spot` in Glance, which opens the session when pressed. The tile
/// of the session the pane showed, which went into it as Glance opened, is marked.
pub fn glanced(of: impl Fn() -> Glanced + 'static, spot: Spot, on_press: impl Fn() + 'static) -> View {
    let seen = computed(of);
    let face = computed(move || seen.with(|seen| seen.face.clone()));
    let state = move || face.with(|face| face.state);
    let title = label(move || face.with(|face| face.title.clone()), Type::Body)
        .font_weight(STRONG)
        .line_height(px(19.0))
        .number_of_lines(2_u32);
    let (computer, agents) =
        (move || face.with(|face| face.computer.clone()), move || face.with(|face| face.agents.clone()));
    let branch = move || face.with(custom_worktree_branch);
    let holds = move || face.with(|face| face.holds.clone());
    let on_press: Rc<dyn Fn()> = Rc::new(on_press);
    let on_key = Rc::clone(&on_press);
    spot.register_activate(Rc::clone(&on_press));
    let tile = view()
        .w_full()
        .items_stretch()
        .h(px(GLANCED))
        .p_3()
        .gap_2()
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(move || state() != SessionState::Waiting, |s| s.group_hover(|s| s.bg(crate::ui::paint::MUTED)))
        .style_when(move || state() == SessionState::Waiting, |s| s.bg(crate::ui::paint::ATTENTION_WASH))
        .style_when(move || spot.came_from(), |s| s.border_color(crate::ui::paint::RING))
        .style_when(move || spot.is_focused(), focus_ring)
        .active(|s| s.bg(crate::ui::paint::MUTED).scale(motion::press_scale(false)))
        .focusable(true)
        .focus_visible(|s| focus_ring(s).opacity(1.0))
        .role(AccessibilityRole::Button)
        .label(move || spoken(&seen.get()))
        .element_ref(&spot.reach())
        .on_focus(move || spot.took_focus())
        .on_blur(move || spot.lost_focus())
        .on_press(move || on_press())
        .on_key_down(move |event: &KeyEvent| {
            if !event.repeat
                && !event.is_composing
                && !event.modifiers.ctrl
                && !event.modifiers.alt
                && !event.modifiers.cmd
                && matches!(event.key.as_str(), "Enter" | " " | "Space")
            {
                on_key();
            }
        })
        .child(top_line(
            face,
            Type::Meta,
            18.0,
            move || if state() == SessionState::Waiting { tokens::ink(Ink::AttentionWash) } else { theme().card },
            false,
            None,
            None,
        ))
        .child(title)
        .child(now(seen, state))
        .child(view().flex_1().min_h(px(0.0)).child(said(seen)))
        .child(along(seen))
        .child(place(computer, branch, holds, agents, Type::Meta));
    view().group().child(tile)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TileMark {
    Running(StepGlyphKind),
    Waiting,
    Done,
    Stopped,
}

/// What the session is doing: the step its turn is on, what it asks, or how it ended.
fn now(seen: Memo<Glanced>, state: impl Fn() -> SessionState + Copy + 'static) -> View {
    let words = move || {
        seen.with(|seen| match seen.face.state {
            SessionState::Running => {
                seen.glimpse.doing.as_deref().map_or_else(|| tr("host.working"), crate::i18n::said)
            }
            SessionState::Waiting => seen.asks.clone().unwrap_or_else(|| tr("app.glance_tile.waiting_for_you")),
            SessionState::Done => tr("common.done"),
            SessionState::Stopped => tr("common.stopped"),
        })
    };
    let mark = |stands: TileMark| match stands {
        TileMark::Running(kind) => running_glyph(kind),
        TileMark::Waiting => view().size(px(7.0)).rounded_full().bg(crate::ui::paint::ATTENTION).into_element(),
        TileMark::Done => view().text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 14.0)).into_element(),
        TileMark::Stopped => view().size(px(7.0)).rounded(px(1.5)).bg(crate::ui::paint::MUTED_FG).into_element(),
    };
    let shown = computed(move || match state() {
        SessionState::Running => seen.with(|seen| {
            let text = seen.glimpse.doing.as_deref().unwrap_or("Working\u{2026}");
            TileMark::Running(classify_doing(text, seen.glimpse.doing_kind))
        }),
        SessionState::Waiting => TileMark::Waiting,
        SessionState::Done => TileMark::Done,
        SessionState::Stopped => TileMark::Stopped,
    });
    let mark = dynamic(move || {
        let stands = shown.get();
        untracked(|| mark(stands))
    });
    let said = rising(computed(words), move |words| {
        label(words, Type::Step).font_weight(STRONG).number_of_lines(1_u32).style_with(move |s| match state() {
            SessionState::Waiting => s.text_color(crate::ui::paint::ATTENTION_TEXT),
            SessionState::Running => s.text_color(crate::ui::paint::FOREGROUND),
            SessionState::Done | SessionState::Stopped => s.text_color(crate::ui::paint::MUTED_FG),
        })
    });
    let said = view().flex_1().min_w(px(0.0)).child(said);
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(view().w(px(STEP_ICON_SLOT)).items_center().justify_center().flex_shrink_0().child(mark))
        .child(said)
}

/// The last thing its agent said, its latest words up to three lines.
fn said(seen: Memo<Glanced>) -> impl IntoElement {
    let words = computed(move || seen.with(|seen| seen.glimpse.said.clone().unwrap_or_default()));
    when(
        move || !words.with(|words| words.is_empty()),
        move || {
            let shown = move |words: SharedString| {
                label(words, Type::Meta)
                    .line_height(px(SAID_LINE))
                    .number_of_lines(3_u32)
                    .text_color(crate::ui::paint::MUTED_FG)
            };
            view().border_l(px(2.0)).border_color(crate::ui::paint::BORDER).pl_2().child(rising(words, shown))
        },
    )
}

/// `words` as they change, each new one fading in a few points below where it comes to rest.
fn rising(words: Memo<SharedString>, shown: impl Fn(SharedString) -> Text + Copy + 'static) -> impl IntoElement {
    dynamic(move || {
        let now = words.get();
        untracked(|| {
            let rises = motion().entering(motion::words_rise());
            view().bind_motion(&rises).child(shown(now))
        })
    })
}

/// How far along it is: its to-dos done of all, else the steps of its turn; and the pull request
/// it follows.
fn along(seen: Memo<Glanced>) -> View {
    let todos = move || seen.with(|seen| seen.glimpse.todos);
    let steps = move || seen.with(|seen| seen.glimpse.steps);
    let pull = move || seen.with(|seen| seen.pull.clone());
    let fraction = move || todos().map_or(0.0, |(done, all)| done as f32 / all.max(1) as f32);
    let bar = when(
        move || todos().is_some(),
        move || {
            let filled = view()
                .h_full()
                .rounded_full()
                .bg(crate::ui::paint::LIVE)
                .transition_all()
                .duration(motion::BASE)
                .ease_out()
                .style_with(move |s| s.w(relative(fraction())));
            let track =
                view().flex_1().h(px(4.0)).rounded_full().overflow_hidden().bg(crate::ui::paint::MUTED).child(filled);
            let counted = move || {
                let (done, all) = todos().unwrap_or_default();
                SharedString::from(format!("{done} of {all}"))
            };
            view()
                .flex_row()
                .flex_1()
                .items_center()
                .gap_2()
                .child(track)
                .child(label(counted, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG))
        },
    );
    let counted = when(
        move || todos().is_none() && steps() > 0,
        move || {
            let words = move || {
                let steps = steps();
                SharedString::from(if steps == 1 { "1 step".to_owned() } else { format!("{steps} steps") })
            };
            label(words, Type::Micro).flex_1().text_color(crate::ui::paint::MUTED_FG)
        },
    );
    let chip = when(
        move || pull().is_some(),
        move || {
            view().px_1p5().py_0p5().rounded_full().bg(crate::ui::paint::MUTED).child(
                label(move || pull().unwrap_or_default(), Type::Micro)
                    .font_weight(STRONG)
                    .text_color(crate::ui::paint::MUTED_FG),
            )
        },
    );
    let how_far = view().flex_row().flex_1().min_w(px(0.0)).items_center().child(bar).child(counted);
    view().flex_row().items_center().gap_2().min_h(px(16.0)).child(how_far).child(chip)
}

/// What a screen reader says of a tile.
fn spoken(seen: &Glanced) -> SharedString {
    let Glanced { face, glimpse, asks, pull } = seen;
    let mut said = vec![format!("{} {}", project_line(&face.folders), face.id)];
    if let Some(branch) = &face.worktree_branch {
        said.push(format!("branch {branch}"));
    }
    if let Some(from) = &face.from {
        said.push(from.spoken.to_string());
    }
    said.push(face.title.to_string());
    let stands = match face.state {
        SessionState::Running => glimpse.doing.as_ref().map_or(tr_string("app.glance_tile.working"), |doing| {
            tr_args_string("app.glance_tile.working_doing", &[("doing", &doing)])
        }),
        SessionState::Waiting => asks.as_ref().map_or(tr_string("app.glance_tile.needs_you"), |asks| {
            tr_args_string("app.glance_tile.needs_you_asks", &[("asks", &asks)])
        }),
        SessionState::Done => tr_string("common.done"),
        SessionState::Stopped => tr_string("common.stopped"),
    };
    said.push(stands);
    if let Some((done, all)) = glimpse.todos {
        said.push(tr_args_string("app.glance_tile.done_of_all_to_dos_done", &[("done", &done), ("all", &all)]));
    }
    if let Some(pull) = pull {
        said.push(pull.to_string());
    }
    said.push(format!("on {}", face.computer));
    SharedString::from(said.join(", "))
}
