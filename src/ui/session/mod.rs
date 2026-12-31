use crate::i18n::tr_args;
use nsh_core::{element::IntoChild, prelude::*};

mod asks;
mod error_card;
mod glance;
mod moving;
pub(crate) mod parallel_tree;
mod plan;
mod row;
pub(super) mod turn;

pub use asks::{Answers, ErrandSelection, asking_card, errand_request_body, offer_card, questions_form, request_card};
pub use error_card::{stall_warning_strip, stopped_strip};
pub use glance::{Glanced, GlancedSidecar, Spot, glance, glanced, should_park_side_for_glance, steps_aside};
pub use moving::{OnItsWay, moved_line, moves_strip, on_its_way_card, stayed_card};
pub use parallel_tree::{
    TreeStep, TreeStepStatus, TreeTone, auto_collapse_hold, branch_status_mark, concise_outcome, disclosure_chevron,
    format_elapsed_ms, inset_row_divider, inset_step_rail_list, live_clock_ms, quiet_panel_card, step_rail_list,
    tree_divider, tree_header_glyph, tree_meta_text,
};
pub use plan::{plan_name, plan_tile_bound};
pub use row::{
    Act, Face, NestedSessionRow, Origin, PluginOrigin, RowExtras, RowSwipes, SessionFold, SessionFoldTone, SessionRow,
    SettlesWith, SidecarRowBadge, SidecarRowState, SwipeAct, SwipeTone, grouped_rows, is_own_worktree_branch,
    nested_tree, offering, row_card,
};
pub(crate) use turn::StartedCards;
pub use turn::{
    Finding, HandBack, InlineCanvasRenderer, Marks, PluginEmblems, RoleCardStatus, RoleCards, ScheduledTurnContext,
    ScheduledTurnInfo, TeamBoardCards,
};

use crate::ui::{
    button::{NavFocusable, small_icon_button},
    icons::Icon,
    motion,
    text::{STRONG, Type, label},
};

pub fn unfolded<D>(detail: impl IntoChild<D>) -> View {
    let arrives = motion().entering(motion::line_arrives());
    view().bind_motion(&arrives).pt_2().gap_4().child(detail)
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
        let name = move || tr_args("app.ui_session.take_back_what", &[("what", &text())]);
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
        .child(label(heading, Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG))
        .child(view().gap_1().child(each(all, |waiting: &Waiting| waiting.key.clone(), row)))
        .child(send)
}

pub fn picture(src: impl Fn() -> SharedString + 'static, name: impl Fn() -> SharedString + 'static) -> View {
    view()
        .h(px(320.0))
        .rounded(crate::ui::paint::CORNER_MD)
        .overflow_hidden()
        .bg(crate::ui::paint::MUTED)
        .accessible(true)
        .label(move || tr_args("app.layout_pictures.picture_name", &[("name", &name())]))
        .child(
            image(move || nsh_core::element::ImageSrc::from(src()))
                .flex_1()
                .object_fit(nsh_core::ResizeMode::Contain)
                .fade_duration(180.0),
        )
}
