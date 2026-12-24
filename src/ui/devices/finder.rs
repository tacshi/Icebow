use nsh_core::{element::IntoChild, prelude::*};

use crate::ui::motion;

const ACROSS: f32 = 240.0;
const CLEAR: f32 = 14.0;
const MARK: f32 = 36.0;
const STROKE: f32 = 3.0;
const CURVE: f32 = 22.0;

pub fn viewfinder<M>(seen: impl Fn() -> bool + Copy + 'static, picture: impl IntoChild<M>) -> View {
    let mark = move || {
        view().absolute().size(px(MARK)).transition_all().duration(motion::BASE).ease_out().style_with(move |s| {
            if seen() { s.border_color(crate::ui::paint::LIVE) } else { s.border_color(crate::ui::paint::FOREGROUND) }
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
                .rounded(crate::ui::paint::CORNER_MD)
                .overflow_hidden()
                .bg(crate::ui::paint::MUTED)
                .child(picture),
        )
        .child(mark().top_0().left_0().border_t(stroke).border_l(stroke).rounded_tl(curve))
        .child(mark().top_0().right_0().border_t(stroke).border_r(stroke).rounded_tr(curve))
        .child(mark().bottom(px(0.0)).left_0().border_b(stroke).border_l(stroke).rounded_bl(curve))
        .child(mark().bottom(px(0.0)).right_0().border_b(stroke).border_r(stroke).rounded_br(curve))
}
