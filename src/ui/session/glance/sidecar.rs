//! An agent beside a session, in a box of its own on the session's tile of Glance: what it is
//! doing or asks, what it said last and how far along it is, or one line while it has less to say.

use std::rc::Rc;

use icebow_proto::SessionState;
use nsh_base::theme;
use nsh_core::{MouseEvent, prelude::*};

use super::{
    Spot,
    doing::{DOING_LINE, Doing, now, said_compact, todo_bar, todos_counted},
    pressed_by,
};
use crate::{
    i18n::{tr, tr_args},
    timeline::Glimpse,
    ui::{
        button::focus_ring,
        icons::{Icon, icon, icon_of},
        motion,
        text::{Type, label},
        tokens::{self, Ink},
    },
};

/// An agent beside a session, in the Stage, as the session's tile shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct GlancedSidecar {
    /// What tells it from the others beside the session.
    pub key: SharedString,
    /// What it is called by, as `codex`.
    pub handle: SharedString,
    pub agent: SharedString,
    pub state: SessionState,
    pub glimpse: Glimpse,
    /// What it asks the person, while it needs them.
    pub asks: Option<SharedString>,
}

impl GlancedSidecar {
    /// Whether it finished, so that all there is to say is that its reply is unread.
    pub(super) fn replied(&self) -> bool {
        matches!(self.state, SessionState::Done | SessionState::Stopped)
    }

    fn doing(&self) -> Doing {
        if self.replied() { Doing::replied() } else { Doing::of(self.state, &self.glimpse, self.asks.as_ref()) }
    }

    /// What a screen reader says of it.
    pub(super) fn spoken(&self) -> SharedString {
        let stands = match self.state {
            SessionState::Waiting => "app.session_row.needs_you",
            SessionState::Running => "app.row.working",
            SessionState::Done | SessionState::Stopped => "app.session_row.new_reply",
        };
        let name = tr_args("app.row.sidecar", &[("name", &self.handle), ("what", &tr(stands))]);
        if self.replied() { name } else { format!("{name}: {}", self.doing().words()).into() }
    }
}

/// How a box is drawn among those on its tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Drawn {
    /// The most lines of what its agent said last; none folds it to its one line.
    pub said: u32,
    /// The first of them, which wears the Stage's mark.
    pub first: bool,
    /// How many more agents there are than the tile has room for.
    pub more: usize,
}

/// The box of `sidecar`, which opens it in the Stage of its session when pressed. `pointed` says
/// whether the pointer is on it, and so not on the tile's own part.
pub(super) fn sidecar_box(
    sidecar: ReadSignal<GlancedSidecar>,
    drawn: Memo<Drawn>,
    spot: Spot,
    pointed: Signal<bool>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    cleanup(move || {
        let _ = pointed.try_set(false);
    });
    let state = move || sidecar.with(|sidecar| sidecar.state);
    let asking = move || state() == SessionState::Waiting;
    let todos = move || sidecar.with(|sidecar| sidecar.glimpse.todos).filter(|_| state() == SessionState::Running);
    let opened = move || drawn.with(|drawn| drawn.said > 0);
    let logo = icon_of(move || sidecar.with(|sidecar| Icon::of_agent(&sidecar.agent)), 14.0);
    let doing = computed(move || sidecar.with(GlancedSidecar::doing));
    let counted = when(move || todos().is_some(), move || todos_counted(todos));
    let more = when(
        move || drawn.with(|drawn| drawn.more > 0),
        move || {
            label(move || format!("+{}", drawn.with(|drawn| drawn.more)), Type::Micro)
                .flex_shrink_0()
                .tabular_nums()
                .text_color(crate::ui::paint::MUTED_FG)
        },
    );
    let mark = when(
        move || drawn.with(|drawn| drawn.first),
        || view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::SideBySide, 12.0)),
    );
    let line = view()
        .flex_row()
        .min_h(px(DOING_LINE))
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .child(view().flex_shrink_0().text_color(crate::ui::paint::FOREGROUND).child(logo))
        .child(now(doing))
        .child(counted)
        .child(more)
        .child(mark);
    let words = said_compact(
        move || sidecar.with(|sidecar| sidecar.glimpse.said.clone().unwrap_or_default()),
        move || drawn.with(|drawn| drawn.said),
    );
    let bar = when(move || opened() && todos().is_some(), move || todo_bar(todos).mt_0p5());
    let comes = motion().entering(motion::words_rise());
    let handle = sidecar.with_untracked(|sidecar| sidecar.handle.clone());
    let on_press: Rc<dyn Fn()> = Rc::new(on_press);
    let on_key = Rc::clone(&on_press);
    let touch = crate::ui::room::fingers();
    view()
        .items_stretch()
        .flex_shrink_0()
        .gap_1()
        .px_2p5()
        .when(touch, |v| v.min_h(px(crate::ui::room::touch_target())).justify_center().py_2())
        .when(!touch, |v| v.py_1p5())
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .border_color(
            move || {
                if asking() { tokens::ink(Ink::Attention).opacity(0.5) } else { theme().border.opacity(0.0) }
            },
        )
        // Over the tile's own colour, which changes as it is pointed at or its session asks.
        .bg(move || if asking() { tokens::ink(Ink::AttentionWash) } else { theme().foreground.opacity(0.05) })
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .when(is_desktop(), |v| {
            v.hover(move |s| {
                s.bg(move || if asking() { tokens::ink(Ink::AttentionWash) } else { theme().foreground.opacity(0.1) })
                    .border_color(
                        move || {
                            if asking() { tokens::ink(Ink::Attention) } else { theme().border.opacity(0.0) }
                        },
                    )
            })
        })
        .active(|s| {
            s.bg(
                move || {
                    if asking() { tokens::ink(Ink::Attention).opacity(0.3) } else { theme().foreground.opacity(0.15) }
                },
            )
            .scale(motion::press_scale(false))
        })
        .on_mouse_enter(move |_: &MouseEvent| pointed.set(true))
        .on_mouse_leave(move |_: &MouseEvent| pointed.set(false))
        // A plain view, as the base's button does not say when it takes the focus.
        .focusable(true)
        .focus_visible(|s| focus_ring(s).outline_offset(px(0.0)))
        .role(AccessibilityRole::Button)
        .bind_motion(&comes)
        .test_id(&format!("glance-sidecar-{handle}"))
        .label(move || sidecar.with(GlancedSidecar::spoken))
        .on_focus(move || spot.took_focus_within())
        .on_blur(move || spot.lost_focus_within())
        .on_press(move || on_press())
        .on_key_down(move |event: &KeyEvent| {
            if pressed_by(event) {
                on_key();
            }
        })
        .child(line)
        .child(words)
        .child(bar)
}
