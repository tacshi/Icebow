use gannet_proto::CiState;
use nsh_base::{ButtonElement, theme};
use nsh_core::{element::IntoChild, prelude::*};

use super::{
    button::focus_ring,
    icons::{Icon, data_url, icon, icon_of},
    motion,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

fn chosen(names: &[SharedString]) -> SharedString {
    match names {
        [] => "No folder".into(),
        [only] => only.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()).into(),
    }
}

fn on(computer: Option<SharedString>, folders: SharedString) -> SharedString {
    match computer {
        Some(computer) => format!("{computer} \u{00b7} {folders}").into(),
        None => folders,
    }
}

fn spoken_on(computer: Option<SharedString>) -> String {
    computer.map(|computer| format!(", on {computer}")).unwrap_or_default()
}

fn spoken_branch(branch: Option<SharedString>) -> String {
    branch.map(|branch| format!(", branch {branch}")).unwrap_or_default()
}

fn one_line(says: impl Fn() -> SharedString + Copy + 'static) -> Text {
    label(says, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0))
}

const BRANCH_MOST: f32 = 96.0;

fn place_named(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> View {
    let checked_out = when(
        move || branch().is_some(),
        move || {
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(icon(Icon::Branch, 12.0))
                .child(one_line(move || branch().unwrap_or_default()).max_w(px(BRANCH_MOST)))
        },
    );
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(one_line(move || on(computer(), chosen(&names()))))
        .child(checked_out)
}

pub fn where_chip(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> ButtonElement {
    let spoken = move || {
        let (folders, branch, on) = (chosen(&names()), spoken_branch(branch()), spoken_on(computer()));
        format!("Where: {folders}{branch}{on}").into()
    };
    line_chip(Some(icon(Icon::Folder, 14.0)), place_named(computer, names, branch), spoken)
}

fn unpraised(model: &str) -> &str {
    const PRAISE: &str = "(recommended)";
    let bare = model.trim_end();
    let cut = bare.len().checked_sub(PRAISE.len()).filter(|&cut| bare.is_char_boundary(cut));
    match cut {
        Some(cut) if bare[cut..].eq_ignore_ascii_case(PRAISE) && !bare[..cut].trim().is_empty() => {
            bare[..cut].trim_end()
        }
        _ => model,
    }
}

pub fn agent_chip(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    let says = move || match model() {
        model if model.is_empty() => agent(),
        model => SharedString::from(unpraised(&model).to_owned()),
    };
    let spoken = agent_spoken(agent, model);
    line_chip(Some(icon_of(move || Icon::of_agent(&agent()), 14.0)), one_line(says), spoken).min_w(px(LEAST_AGENT))
}

pub fn agent_spoken(
    agent: impl Fn() -> SharedString + Copy + 'static,
    model: impl Fn() -> SharedString + Copy + 'static,
) -> impl Fn() -> SharedString + Copy + 'static {
    move || match (agent(), model()) {
        (agent, model) if model.is_empty() => format!("Agent: {agent}").into(),
        (agent, model) => format!("Agent: {agent} \u{00b7} {model}").into(),
    }
}

pub const LEAST_AGENT: f32 = 92.0;

const BACKED: f32 = 0.88;

fn line_chip<D>(
    lead: Option<Svg>,
    body: impl IntoChild<D>,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    nsh_base::button()
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(280.0))
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().background.opacity(BACKED))
        .backdrop_blur(px(8.0))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .child(lead)
        .child(body)
        .child(view().flex_shrink_0().child(icon(Icon::ChevronDown, 12.0)))
}

pub fn worktree_check(
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    nsh_base::checkbox()
        .checked(checked)
        .on_change(move |apart: &bool| on_change(*apart))
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().background.opacity(BACKED))
        .backdrop_blur(px(8.0))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .accessibility_hint(|| Some(SharedString::from("Works on a branch in a folder of its own")))
        .indicator_style(|s| {
            s.size(px(14.0))
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .border_1()
                .border_color(|| theme().muted_foreground)
                .checked(|s| s.bg(|| theme().primary).border_color(|| theme().primary))
        })
        .indicator(when(checked, || view().text_color(|| theme().primary_foreground).child(icon(Icon::Check, 10.0))))
        .child(label("Worktree", Type::Step).number_of_lines(1))
}

pub fn place_mark(
    computer: impl Fn() -> Option<SharedString> + Copy + 'static,
    names: impl Fn() -> Vec<SharedString> + Copy + 'static,
    branch: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> View {
    let says = move || {
        let folders = match names().as_slice() {
            [] => "Runs in no folder".to_owned(),
            several => format!("Runs in {}", chosen(several)),
        };
        SharedString::from(format!("{folders}{}{}", spoken_branch(branch()), spoken_on(computer())))
    };
    view()
        .h(px(tokens::small()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .pl_2()
        .pr_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().background.opacity(BACKED))
        .backdrop_blur(px(8.0))
        .text_color(|| theme().muted_foreground)
        .accessible(true)
        .label(says)
        .child(icon(Icon::Folder, 14.0))
        .child(place_named(computer, names, branch))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResultKind {
    Changes,
    File,
    Attached,
    Page { left: f32, kept: bool },
    Ci(CiState),
}

fn ci_mark(state: CiState) -> View {
    match state {
        CiState::Running => {
            let turn = motion();
            let _ = turn.play(MotionPreset::Spin);
            view().bind_motion(&turn).text_color(|| tokens::ink(Ink::Live)).child(icon(Icon::Arc, 13.0))
        }
        CiState::Passed => view().text_color(|| tokens::ink(Ink::Success)).child(icon(Icon::Check, 13.0)),
        CiState::Failed => view().text_color(|| theme().destructive).child(icon(Icon::Close, 13.0)),
        CiState::Offered | CiState::PrOffered | CiState::PrOpening | CiState::Unknown => view(),
    }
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
        ResultKind::Ci(state) => ci_mark(state).into_element(),
    };
    nsh_base::button()
        .bind_motion(&arrives)
        .h(px(if tokens::fingers() { 28.0 } else { 22.0 }))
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
        .child(label(says, Type::Meta).font_weight(STRONG).number_of_lines(1).tabular_nums())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_the_agent_recommends_is_named_on_the_chip_without_saying_so() {
        assert_eq!(unpraised("Default (recommended)"), "Default");
        assert_eq!(unpraised("Sonnet (Recommended)"), "Sonnet");
        assert_eq!(unpraised("Opus 4.5 (1M context)"), "Opus 4.5 (1M context)");
        assert_eq!(unpraised("(recommended)"), "(recommended)");
        assert_eq!(unpraised("Haiku"), "Haiku");
    }
}
