//! A plan an agent asks, or asked, to carry out, whole on a page of its own. While it asks, the
//! person reads it, quotes what they would change and says how, and approves it, or sends it back
//! with what they said; one the session keeps from before is there to read again.

use alton_proto::{Request, SessionId};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::requests;
use crate::{
    host::{Host, Reviewed},
    ui::{
        Corner, Icon, Size, Type, Variant, button, compact, corner, label, plan_name, quotes_going, reading,
        result_frame,
    },
};

const READING: f32 = 720.0;

/// What the person says about a plan its agent asks to carry out, and their answers to it.
fn feedback(host: Host, session: &SessionId, request: &Request) -> View {
    let (draft, quotes) = host.feedback();
    let saying = move || {
        draft.with(|draft| !draft.trim().is_empty())
            || quotes.with(|quotes| quotes.iter().any(|quote| !quote.reply.trim().is_empty()))
    };
    let field = input()
        .multiline(true)
        .value(move || draft.get())
        .on_change(move |text: &str| draft.set(text.to_owned()))
        .placeholder("Say what to change in the plan")
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label("What to change in the plan")
        .max_h(px(160.0))
        .px_3()
        .py_2()
        .rounded(|| corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_size(px(if compact() { 16.0 } else { 14.0 }));
    let revise =
        when(saying, move || button(Variant::Primary, Size::Sm, "Revise the plan").on_press(move || host.revise()));
    let choices = requests::plan_buttons(host, session, request, saying, move || host.close_plan());
    let row = view().flex_row().flex_wrap().gap_2().child(revise).children(choices);
    let foot = view()
        .w_full()
        .max_w(px(READING))
        .self_center()
        .px_5()
        .pt_3()
        .pb_4()
        .gap_2p5()
        .child(quotes_going(quotes))
        .child(field)
        .child(row);
    view().border_t_1().border_color(|| theme().border).bg(|| theme().background).child(foot)
}

/// The open plan's page: while its agent asks to carry it out, with room to say what to change and
/// its answers; else to read.
pub(in crate::screens) fn review(host: Host) -> impl IntoElement {
    when(
        move || host.reviewed().is_some(),
        move || {
            let Some(Reviewed { session, plan, asks }) = untracked(|| host.reviewed()) else {
                return view().into_element();
            };
            let of = {
                let session = stored(session.clone());
                move || host.session(&session.get()).map(|known| SharedString::from(known.title)).unwrap_or_default()
            };
            let name = SharedString::from(plan_name(&plan));
            let (at, words) = (stored(session.clone()), stored(plan));
            let prose = reading(
                move || words.get(),
                move |quote| host.ask_about(&at.get(), quote),
                move |command| host.run(&at.get(), command),
            );
            let hint = match (asks.is_some(), compact()) {
                (false, _) => None,
                (true, true) => Some("Select words to quote them and say what to change."),
                (true, false) => Some(
                    "Select any words of the plan to quote them and say what to change: its agent plans again \
                     with what you say.",
                ),
            };
            let hint = hint.map(|hint| label(hint, Type::Meta).text_pretty().text_color(|| theme().muted_foreground));
            let page = scroll().flex_1().min_h(px(0.0)).child(
                view()
                    .w_full()
                    .max_w(px(READING))
                    .self_center()
                    .px_5()
                    .py_5()
                    .gap_4()
                    .test_id("plan-review")
                    .child(hint)
                    .child(prose),
            );
            let foot = asks.map(|request| feedback(host, &session, &request));
            let body = view().flex_1().min_h(px(0.0)).child(page).child(foot);
            result_frame(Icon::Plan, name, of, move || host.close_plan(), None::<View>, body)
        },
    )
}
