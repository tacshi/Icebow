use nsh_base::theme;
use nsh_core::prelude::*;

use crate::i18n::Tr;
use crate::ui::{Icon, Type, icon, icons::character, label, motion, note, paint, pressable, text::display_family};

pub fn heading(title: impl IntoReactive<SharedString>) -> Text {
    label(title, Type::Head)
        .font_family(display_family)
        .text_size(px(26.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_pretty()
}

fn guide(side: f32) -> View {
    let entrance = motion().entering(motion::request_arrives());
    view().flex_shrink_0().bind_motion(&entrance).child(character(side))
}

pub fn introduction() -> View {
    let orbit = |side| {
        view().absolute().size(px(side)).rounded_full().border_1().border_color(|| theme().primary.opacity(0.16))
    };
    view()
        .h(px(136.0))
        .items_center()
        .justify_center()
        .child(orbit(136.0))
        .child(orbit(112.0).bg(|| theme().primary.opacity(0.06)))
        .child(guide(96.0))
}

pub fn choice(glyph: Icon, title: Tr, about: Tr) -> nsh_base::ButtonElement {
    pressable()
        .flex_row()
        .items_center()
        .gap_4()
        .p_4()
        .rounded(paint::CORNER_LG)
        .border_1()
        .border_color(paint::BORDER)
        .bg(paint::CARD)
        .transition_all()
        .duration(motion::duration_ms(motion::INSTANT))
        .ease_out()
        .hover(|s| s.border_color(paint::PRIMARY).bg(|| theme().primary.opacity(0.05)))
        .active(|s| s.bg(|| theme().primary.opacity(0.12)))
        .child(icon(glyph, 26.0).text_color(paint::PRIMARY))
        .child(view().flex_1().min_w(px(0.0)).gap_1().child(label(title, Type::Title)).child(note(about)))
        .child(icon(Icon::ArrowRight, 16.0).text_color(paint::MUTED_FG))
}

/// Only the current stop carries the character. Earlier steps may have been skipped.
pub fn trail(steps: &[Icon], current: usize, counter: impl IntoReactive<SharedString>) -> View {
    let mut line = view().flex_row().items_center().gap_1p5().flex_1().max_w(px(300.0));
    for (index, &glyph) in steps.iter().enumerate() {
        let tone = if index < current { paint::PRIMARY } else { paint::MUTED_FG };
        if index > 0 {
            let color = if index <= current { paint::PRIMARY } else { paint::BORDER };
            line = line.child(view().flex_1().h(px(2.0)).rounded_full().bg(color));
        }
        line = if index == current {
            line.child(guide(36.0).test_id("welcome-current"))
        } else {
            line.child(icon(glyph, 16.0).text_color(tone))
        };
    }
    view().flex_row().items_center().gap_4().child(line).child(label(counter, Type::Meta).text_color(paint::MUTED_FG))
}
