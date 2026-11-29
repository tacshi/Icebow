//! Chips: where a session runs (in which folders) and with which agent, what it left behind,
//! and a request someone might send.

use nsh_base::{ButtonElement, theme};
use nsh_core::prelude::*;

use super::{
    button::focus_ring,
    icons::{Icon, data_url, icon, icon_of},
    motion,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

/// What the project chip says for the projects chosen.
fn chosen(names: &[SharedString]) -> SharedString {
    match names {
        [] => "No folder".into(),
        [only] => only.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()).into(),
    }
}

/// A dot for whether a computer is heard.
pub(crate) fn dot(here: impl Fn() -> bool + 'static) -> View {
    view().size(px(7.0)).flex_shrink_0().rounded_full().style_with(move |s| {
        if here() { s.bg(|| tokens::ink(Ink::Live)) } else { s.bg(|| theme().muted_foreground.opacity(0.45)) }
    })
}

/// Where the next request will run: a button as tall as the Line's other controls, saying the
/// folders chosen on the computer the bar names.
pub fn where_chip(names: impl Fn() -> Vec<SharedString> + Copy + 'static) -> ButtonElement {
    line_chip(None, move || chosen(&names()), "Where")
}

/// Which agent the next request goes to: the same button, with its maker's logo before that
/// agent's name. In the phone form the row has no room for two names, and where a session runs
/// matters more at a glance than which agent takes it: there it is the logo alone, the agent's
/// name heard by a screen reader and read in the list it opens.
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

/// A chip in the Line's lower row: what is chosen, after a glyph for it where it has one (`lead`),
/// and a chevron for the list it opens. A screen reader hears what it is for (`what`) before
/// what it says.
fn line_chip(lead: Option<Svg>, says: impl Fn() -> SharedString + Copy + 'static, what: &'static str) -> ButtonElement {
    // A glyph has room of its own around it, so it stands as near the edge as the phone form's.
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

/// Where an open session runs. That was settled when it started, so this only says it: words in
/// the chip's place and at its height, with nothing that looks pressable.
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

/// What kind of thing a session left behind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResultKind {
    /// The files it changed.
    Changes,
    File,
    /// What was attached to what was said in it.
    Attached,
    /// A page, with the share of its lifespan that is left (0 to 1), or kept for good.
    Page {
        left: f32,
        kept: bool,
    },
}

/// A page's time left, as an arc `side` across. Kept pages show a full sulphur ring; under 8% it
/// turns red.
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

/// A result of a session, to open. It stands on the session's project line, which already says where,
/// so it says only what (`says`: "5 files", a file's name, a page's name and time left), and it
/// is no taller than that line needs: a tag in a line of text, not a control in a bar. On a
/// phone it is taller, for a finger. `name` is the kind, for whoever cannot see the glyph.
/// A filled rounded rectangle, never a pill and never outlined.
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

/// A request someone might send, offered above the Line. It can wrap, so a rounded rectangle.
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
