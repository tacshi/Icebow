use nsh_base::{ButtonElement, theme};
use nsh_core::prelude::*;

use super::{
    button::focus_ring,
    icons::{Icon, data_url, icon, icon_of},
    motion,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

fn chosen(names: &[SharedString]) -> SharedString {
    match names {
        [] => "No folder".into(),
        [only] => only.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()).into(),
    }
}

pub(crate) fn dot(here: impl Fn() -> bool + 'static) -> View {
    view().size(px(7.0)).flex_shrink_0().rounded_full().style_with(move |s| {
        if here() { s.bg(|| tokens::ink(Ink::Live)) } else { s.bg(|| theme().muted_foreground.opacity(0.45)) }
    })
}

pub fn where_chip(names: impl Fn() -> Vec<SharedString> + Copy + 'static) -> ButtonElement {
    line_chip(None, move || chosen(&names()), "Where")
}

pub fn agent_chip(name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    let logo = move || icon_of(move || Icon::of_agent(&name()), 16.0);
    if !tokens::compact() {
        return line_chip(Some(logo()), name, "Agent");
    }
    nsh_base::button()
        .h(px(tokens::control()))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .pl_2p5()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().muted)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("Agent: {}", name()))))
        .child(logo())
        .child(view().flex_shrink_0().child(icon(Icon::ChevronDown, 14.0)))
}

fn line_chip(lead: Option<Svg>, says: impl Fn() -> SharedString + Copy + 'static, what: &'static str) -> ButtonElement {
    let inset = if lead.is_some() { 10.0 } else { 12.0 };
    nsh_base::button()
        .h(px(tokens::control()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(280.0))
        .items_center()
        .gap_1p5()
        .pl(px(inset))
        .pr_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().muted)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("{what}: {}", says()))))
        .child(lead)
        .child(label(says, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(view().flex_shrink_0().child(icon(Icon::ChevronDown, 14.0)))
}

pub fn place_mark(names: impl Fn() -> Vec<SharedString> + Copy + 'static) -> View {
    let says = move || match names().as_slice() {
        [] => SharedString::from("Runs in no folder"),
        several => format!("Runs in {}", chosen(several)).into(),
    };
    view()
        .h(px(tokens::control()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .pl_3()
        .pr_2()
        .text_color(|| theme().muted_foreground)
        .accessible(true)
        .label(says)
        .child(icon(Icon::Folder, 14.0))
        .child(label(move || chosen(&names()), Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResultKind {
    Changes,
    File,
    Attached,
    Page { left: f32, kept: bool },
}

fn life_ring(left: f32, kept: bool, side: f32) -> View {
    const R: f32 = 13.5;
    let around = 2.0 * std::f32::consts::PI * R;
    let shown = if kept { 1.0 } else { left.clamp(0.0, 1.0) };
    let circle = |dash: String| {
        data_url(&format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linecap="round"><circle cx="16" cy="16" r="{R}" transform="rotate(-90 16 16)" {dash}/></svg>"#
        ))
    };
    let arc = circle(format!(r#"stroke-dasharray="{:.2} {:.2}""#, around * shown, around));
    let color = move || match (kept, left < 0.08) {
        (true, _) => tokens::ink(Ink::Attention),
        (false, true) => theme().destructive,
        (false, false) => tokens::ink(Ink::Live),
    };
    view()
        .size(px(side))
        .flex_shrink_0()
        .relative()
        .child(svg(circle(String::new())).absolute().size(px(side)).text_color(|| theme().border))
        .child(svg(arc).absolute().size(px(side)).text_color(color))
}

pub fn result_chip(
    kind: ResultKind,
    name: &'static str,
    says: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    let arrives = motion().entering(motion::result_arrives());
    let mark = match kind {
        ResultKind::Changes => icon(Icon::Changes, 13.0).into_element(),
        ResultKind::File => icon(Icon::File, 13.0).into_element(),
        ResultKind::Attached => icon(Icon::Attach, 13.0).into_element(),
        ResultKind::Page { left, kept } => life_ring(left, kept, 14.0).into_element(),
    };
    nsh_base::button()
        .bind_motion(&arrives)
        .h(px(if tokens::compact() { 28.0 } else { 22.0 }))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .pl_1p5()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().border))
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("{name}, {}", says()))))
        .child(mark)
        .child(label(says, Type::Meta).font_weight(FontWeight::SEMIBOLD).number_of_lines(1).tabular_nums())
}

pub fn suggestion(content: impl IntoReactive<SharedString>) -> ButtonElement {
    nsh_base::button()
        .self_start()
        .px_3()
        .py_1p5()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.border_color(|| theme().muted_foreground))
        .active(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .child(label(content, Type::Step))
}
