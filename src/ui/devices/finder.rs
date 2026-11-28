//! The viewfinder: a pane a camera's picture fills, and four corner marks around it that say
//! whether a code is in view (DESIGN.md, "The `ui` layer").

use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use crate::ui::{
    motion,
    tokens::{self, Corner, Ink},
};

/// How wide and tall the viewfinder is, marks and all.
const ACROSS: f32 = 240.0;
/// How far the marks stand outside the pane.
const CLEAR: f32 = 14.0;
/// A mark's arm, its stroke, and the curve it follows, which is its own and not the pane's.
const MARK: f32 = 36.0;
const STROKE: f32 = 3.0;
const CURVE: f32 = 22.0;

/// A square pane showing `picture`, with a mark standing clear of each corner. The marks are
/// ink until a code is `seen`, then the teal that says something is going on.
pub fn viewfinder<M>(seen: impl Fn() -> bool + Copy + 'static, picture: impl IntoChild<M>) -> View {
    let mark = move || {
        view().absolute().size(px(MARK)).transition_all().duration(motion::BASE).ease_out().style_with(move |s| {
            if seen() { s.border_color(|| tokens::ink(Ink::Live)) } else { s.border_color(|| theme().foreground) }
        })
    };
    let (stroke, curve) = (px(STROKE), px(CURVE));
    view()
        .relative()
        .size(px(ACROSS))
        .flex_shrink_0()
        .p(px(CLEAR))
        .child(
            view()
                .flex_1()
                .rounded(|| tokens::corner(Corner::Medium))
                .overflow_hidden()
                .bg(|| theme().muted)
                .child(picture),
        )
        .child(mark().top_0().left_0().border_t(stroke).border_l(stroke).rounded_tl(curve))
        .child(mark().top_0().right_0().border_t(stroke).border_r(stroke).rounded_tr(curve))
        .child(mark().bottom(px(0.0)).left_0().border_b(stroke).border_l(stroke).rounded_bl(curve))
        .child(mark().bottom(px(0.0)).right_0().border_b(stroke).border_r(stroke).rounded_br(curve))
}
