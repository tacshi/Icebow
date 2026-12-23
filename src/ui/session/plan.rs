//! A plan of the agent's as a tile, for the timeline that shows it and the card that asks about it.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr_args, tr_string},
    keybindings::ActionId,
    ui::{
        button::{NavFocusable, action_badge, bindable, focus_ring},
        icons::{Icon, icon},
        motion,
        text::{STRONG, Type, label},
        tokens::{self, Corner},
    },
};

/// What a plan is called: its first line, without the marks of a heading or a leading "Plan:".
pub fn plan_name(plan: &str) -> String {
    let first = plan.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    let plain = first.trim_start_matches('#').trim().replace("**", "").replace('`', "");
    let plain = match plain.get(..5) {
        Some(lead) if lead.eq_ignore_ascii_case("plan:") => plain[5..].trim().to_owned(),
        _ => plain,
    };
    if plain.is_empty() { tr_string("sessions.plan.default_name") } else { plain }
}

/// How a plan begins after its name, at a glance: the words of its next few lines, without the
/// marks Markdown writes them with.
fn plan_opening(plan: &str) -> String {
    let plain = |line: &str| {
        let line = line.trim_start_matches(['#', '>', ' ', '\t']);
        let line = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).unwrap_or(line);
        line.replace("**", "").replace('`', "")
    };
    let mut fenced = false;
    let prose = plan.lines().map(str::trim).filter(|line| {
        let fence = line.starts_with("```") || line.starts_with("~~~");
        fenced ^= fence;
        !fence && !fenced && !line.is_empty()
    });
    prose.skip(1).take(4).map(plain).collect::<Vec<_>>().join(" ")
}

/// A plan the agent asks, or asked, to carry out, as a tile to press to read it whole: its name and
/// how it begins.
pub(super) fn plan_tile(
    plan: impl Fn() -> SharedString + Copy + 'static,
    on_read: impl Fn() + 'static,
) -> impl IntoElement {
    plan_tile_bound(plan, || false, on_read)
}

/// Like [`plan_tile`], showing an inline `CardInspect` badge while `active` holds and supporting
/// right-click "Bind key…".
pub fn plan_tile_bound(
    plan: impl Fn() -> SharedString + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    on_read: impl Fn() + 'static,
) -> AnyElement {
    let name = move || SharedString::from(plan_name(&plan()));
    let opening = move || SharedString::from(plan_opening(&plan()));
    let named = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Plan, 16.0)))
        .child(label(name, Type::Body).font_weight(STRONG).number_of_lines(2).flex_1().min_w(px(0.0)));
    let read = view()
        .flex_row()
        .items_center()
        .gap_1()
        .text_color(|| theme().foreground)
        .child(label(Tr("sessions.plan.read_whole"), Type::Step).font_weight(STRONG))
        .child(icon(Icon::ChevronRight, 14.0))
        .child(action_badge(ActionId::CardInspect, false, active));
    let on_read = Rc::new(on_read);
    let on_read_nav = Rc::clone(&on_read);
    let tile = nsh_base::button()
        .items_stretch()
        .p_3()
        .gap_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(tr_args("sessions.plan.read_whole_a11y", &[("name", &name())])))
        .test_id("plan-tile")
        .on_press(move || on_read())
        .nav_focus_in_scope(10, 15, false, move || {
            on_read_nav();
            true
        })
        .child(named)
        .child(when(
            move || !opening().is_empty(),
            move || label(opening, Type::Step).number_of_lines(3).text_pretty().text_color(|| theme().muted_foreground),
        ))
        .child(read);
    bindable(ActionId::CardInspect, tile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_begins_with_the_words_after_its_name_without_their_marks() {
        let plan = "# Plan: Fix the Tuesday times\n\n## Context\n\nThe **Tuesday** tide is early.\n\n- Read `tides.csv`\n```sh\nmake test\n```\n- Fix it\n- Run the tests";
        assert_eq!(plan_opening(plan), "Context The Tuesday tide is early. Read tides.csv Fix it");
        assert_eq!(plan_opening("Only a name"), "");
        assert_eq!(plan_name(plan), "Fix the Tuesday times");
        assert_eq!(
            plan_name(
                "## **Rename** `postcode`

Then the tests."
            ),
            "Rename postcode"
        );
        assert_eq!(
            plan_name(
                "  
"
            ),
            "The plan"
        );
    }
}
