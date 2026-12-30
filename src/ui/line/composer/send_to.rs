//! Who a message goes to, picked without typing an `@`: the agents to send to, or the models of
//! one of them, above the Line. What is chosen is the caller's, so that a TV remote or the arrow
//! keys can step it with the keyboard elsewhere.

use nsh_core::prelude::*;

use super::super::menu::{heading, row};
use crate::{
    i18n::{tr, tr_args},
    ui::{
        button::small_icon_button,
        icons::{Emblem, Icon, emblem_of},
        text::{STRONG, Type, label},
    },
};

const LIST_MAX_H: f32 = 264.0;
const NAMED: f32 = 220.0;

/// One agent, or one of its models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendToRow {
    pub key: SharedString,
    pub emblem: Emblem,
    pub title: SharedString,
    pub under: SharedString,
    /// Whether it leads on to models of its own.
    pub leads_on: bool,
}

impl SendToRow {
    /// The whole row as it is read aloud.
    fn spoken(&self) -> SharedString {
        if self.under.is_empty() { self.title.clone() } else { format!("{}, {}", self.title, self.under).into() }
    }
}

/// A button or key, and what it does here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendToHint {
    pub key: SharedString,
    pub does: SharedString,
}

pub struct SendToList<Title, Rows, Chosen, Note, Hints, Pick, Into, Back> {
    pub title: Title,
    pub rows: Rows,
    /// The key of the row chosen.
    pub chosen: Chosen,
    /// What is said along with it, or that it is being heard; empty when there is nothing.
    pub note: Note,
    pub hints: Hints,
    pub on_pick: Pick,
    pub on_lead: Into,
    /// Goes back from the models to the agents, or closes the list.
    pub on_back: Back,
    /// Whether the models of an agent are listed.
    pub inside: Memo<bool>,
}

impl<Title, Rows, Chosen, Note, Hints, Pick, Into, Back> SendToList<Title, Rows, Chosen, Note, Hints, Pick, Into, Back>
where
    Title: Fn() -> SharedString + Copy + 'static,
    Rows: Fn() -> Vec<SendToRow> + Copy + 'static,
    Chosen: Fn() -> SharedString + Copy + 'static,
    Note: Fn() -> SharedString + Copy + 'static,
    Hints: Fn() -> Vec<SendToHint> + Copy + 'static,
    Pick: Fn(&SharedString) + Copy + 'static,
    Into: Fn(&SharedString) + Copy + 'static,
    Back: Fn() + Copy + 'static,
{
    pub fn build(self) -> impl IntoElement {
        let Self { title, rows, chosen, note, hints, on_pick, on_lead, on_back, inside } = self;
        let back = when(
            move || inside.get(),
            move || {
                small_icon_button(Icon::ChevronLeft, || tr("app.line_send_to.back"))
                    .test_id("send-to-back")
                    .on_press(on_back)
            },
        );
        let close = when(
            move || !inside.get(),
            move || small_icon_button(Icon::Close, || tr("common.close")).test_id("send-to-close").on_press(on_back),
        );
        let head = view()
            .flex_row()
            .items_center()
            .child(back)
            .child(heading(title).flex_1().min_w(px(0.0)).number_of_lines(1))
            .child(close);
        let listed = scroll().max_h(px(LIST_MAX_H)).label(title).child(view().gap_0p5().child(each(
            rows,
            |row: &SendToRow| row.key.clone(),
            move |row, _| choice(row, chosen, on_pick, on_lead),
        )));
        let said = when(
            move || !note().is_empty(),
            move || label(note, Type::Meta).px_2().pt_1().number_of_lines(2).text_color(crate::ui::paint::FOREGROUND),
        );
        let keys = view().flex_row().flex_wrap().gap_x_3().px_2().py_1().child(each(
            hints,
            |hint: &SendToHint| hint.key.clone(),
            |hint, _| {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        label(move || hint.with(|hint| hint.key.clone()), Type::Micro)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(
                        label(move || hint.with(|hint| hint.does.clone()), Type::Micro)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
            },
        ));
        view()
            .test_id("send-to")
            .gap_0p5()
            .px_1()
            .pb_1p5()
            .border_b_1()
            .border_color(crate::ui::paint::BORDER)
            .child(head)
            .child(listed)
            .child(said)
            .child(keys)
    }
}

fn choice(
    row_of: ReadSignal<SendToRow>,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
    on_lead: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    let key = row_of.with_untracked(|row| row.key.clone());
    let at = {
        let key = key.clone();
        computed(move || chosen() == key)
    };
    // The keyboard goes with the choice, into the list as it opens. A row is laid out only after it
    // is made, and a long list of models opens on the one in use.
    let (reach, pressed, laid_out) = (element_ref(), element_ref(), signal(false));
    effect(move || {
        if laid_out.get() && at.get() {
            reach.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(false));
            pressed.focus();
        }
    });
    let title = move || row_of.with(|row| row.title.clone());
    let under = move || row_of.with(|row| row.under.clone());
    let picks = {
        let key = key.clone();
        row()
            .element_ref(&pressed)
            .flex_1()
            .min_w(px(0.0))
            .test_id(&format!("send-to-{key}"))
            .selected(move || at.get())
            .accessibility_label(move || Some(row_of.with(SendToRow::spoken)))
            .on_press(move || on_pick(&key))
            .child(emblem_of(move || row_of.with(|row| row.emblem), 14.0))
            .child(label(title, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink_0().max_w(px(NAMED)))
            .child(
                label(under, Type::Micro)
                    .number_of_lines(1)
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::MUTED_FG),
            )
    };
    let leads = when(
        move || row_of.with(|row| row.leads_on),
        move || {
            let key = key.clone();
            small_icon_button(Icon::ChevronRight, move || tr_args("app.line_send_to.models_of", &[("agent", &title())]))
                .test_id(&format!("send-to-models-{key}"))
                .on_press(move || on_lead(&key))
        },
    );
    view()
        .element_ref(&reach)
        .on_layout(move |_: &Bounds<Points>| {
            // Once: laid out again, it would take the keyboard back from another button of the list.
            if !laid_out.get_untracked() {
                laid_out.set(true);
            }
        })
        .flex_row()
        .items_center()
        .gap_1()
        .pr_1()
        .rounded(crate::ui::paint::CORNER_SM)
        .style_when(move || at.get(), |s| s.bg(crate::ui::paint::SELECTION))
        .child(picks)
        .child(leads)
}
