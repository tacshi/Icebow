//! What an agent asks the person besides leave to do something: to approve its plan, which the
//! person can read whole first, and questions, answered by picking or in their own words.

use alton_proto::{OptionChoice, Question, QuestionAnswer};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    keybindings::ActionId,
    ui::{
        button::{action_badge, bindable, focus_ring, small_icon_button},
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
    if plain.is_empty() { "The plan".to_owned() } else { plain }
}

/// How a plan begins after its name, at a glance: the words of its next few lines, without the
/// marks Markdown writes them with.
pub(crate) fn plan_opening(plan: &str) -> String {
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
pub fn plan_tile(plan: impl Fn() -> SharedString + Copy + 'static, on_read: impl Fn() + 'static) -> impl IntoElement {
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
        .child(label("Read the whole plan", Type::Step).font_weight(STRONG))
        .child(icon(Icon::ChevronRight, 14.0))
        .child(action_badge(ActionId::CardInspect, false, active));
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
        .accessibility_label(move || Some(SharedString::from(format!("Read the whole plan: {}", name()))))
        .test_id("plan-tile")
        .on_press(on_read)
        .child(named)
        .child(when(
            move || !opening().is_empty(),
            move || label(opening, Type::Step).number_of_lines(3).text_pretty().text_color(|| theme().muted_foreground),
        ))
        .child(read);
    bindable(ActionId::CardInspect, tile)
}

/// The person's answers to the questions so far, kept as they pick and write.
#[derive(Clone, Copy)]
pub struct Answers(Signal<Vec<QuestionAnswer>>, Stored<Vec<Question>>);

impl Answers {
    pub fn to(questions: &[Question]) -> Self {
        let blank = |question: &Question| QuestionAnswer { question: question.id.clone(), ..QuestionAnswer::default() };
        Self(signal(questions.iter().map(blank).collect()), stored(questions.to_vec()))
    }

    fn change(&self, question: &str, change: impl FnOnce(&mut QuestionAnswer)) {
        self.0.update(|all| {
            if let Some(answer) = all.iter_mut().find(|answer| answer.question == question) {
                change(answer);
            }
        });
    }

    fn picks(&self, question: &str, value: &str) -> bool {
        self.0.with(|all| {
            all.iter().any(|answer| answer.question == question && answer.picked.iter().any(|v| v == value))
        })
    }

    /// Picks `value`, or lets it go if it was picked: one of several for a question that takes
    /// several, else in place of the one picked before.
    fn pick(&self, question: &str, many: bool, value: &str) {
        self.change(question, |answer| match answer.picked.iter().position(|picked| picked == value) {
            Some(at) => drop(answer.picked.remove(at)),
            None if many => answer.picked.push(value.to_owned()),
            None => answer.picked = vec![value.to_owned()],
        });
    }

    fn written(&self, question: &str) -> String {
        self.0
            .with(|all| all.iter().find(|answer| answer.question == question).map(|a| a.written.clone()))
            .unwrap_or_default()
    }

    fn write(&self, question: &str, text: &str) {
        self.change(question, |answer| text.clone_into(&mut answer.written));
    }

    /// Leaves `question` unanswered: nothing picked, nothing written.
    fn clear(&self, question: &str) {
        self.change(question, |answer| {
            answer.picked.clear();
            answer.written.clear();
        });
    }

    /// Whether anything is picked or written yet.
    pub fn given(&self) -> bool {
        self.0.with(|all| {
            all.iter().any(|answer| !answer.picked.is_empty() || !answer.written.trim().is_empty())
                && self.1.with(|questions| {
                    questions.iter().all(|q| q.answer_error(all.iter().find(|a| a.question == q.id)).is_none())
                })
        })
    }

    pub fn all(&self) -> Vec<QuestionAnswer> {
        self.0.get_untracked()
    }
}

const MARK: f32 = 18.0;

/// A round mark for a question of one answer, a square one for a question of several: filled once
/// picked.
fn mark(many: bool, picked: impl Fn() -> bool + Copy + 'static) -> View {
    let shape = view()
        .size(px(MARK))
        .flex_shrink_0()
        .mt(px(1.0))
        .items_center()
        .justify_center()
        .border_1()
        .border_color(|| theme().muted_foreground.opacity(0.6))
        .style_when(picked, |s| s.border_color(|| theme().primary).bg(|| theme().primary));
    match many {
        true => shape
            .rounded(|| tokens::corner(Corner::Small))
            .child(when(picked, || view().text_color(|| theme().primary_foreground).child(icon(Icon::Check, 13.0)))),
        false => shape
            .rounded_full()
            .child(when(picked, || view().size(px(6.0)).rounded_full().bg(|| theme().primary_foreground))),
    }
}

fn option_row(
    question: &Question,
    option: &OptionChoice,
    index: usize,
    answers: Answers,
    active: impl Fn() -> bool + Copy + 'static,
) -> AnyElement {
    let (asked, many) = (stored(question.id.clone()), question.many);
    let value = stored(option.value.clone());
    let picked = move || answers.picks(&asked.get(), &value.get());
    let about = (!option.about.is_empty()).then(|| {
        label(SharedString::from(option.about.clone()), Type::Meta)
            .text_pretty()
            .text_color(|| theme().muted_foreground)
    });
    let words = view()
        .flex_1()
        .min_w(px(0.0))
        .gap_0p5()
        .child(label(SharedString::from(option.name.clone()), Type::Step).font_weight(FontWeight::MEDIUM).text_pretty())
        .child(about);
    let name = option.name.clone();
    let badge = ActionId::card_choice(index).map(|act| action_badge(act, false, active));
    let row = nsh_base::button()
        .flex_row()
        .items_start()
        .gap_2p5()
        .px_3()
        .py_2()
        .min_h(px(if tokens::fingers() { 44.0 } else { 0.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .style_when(picked, |s| s.border_color(|| theme().primary))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            let state = if picked() { ", picked" } else { "" };
            Some(SharedString::from(format!("{name}{state}")))
        })
        .on_press(move || answers.pick(&asked.get(), many, &value.get()))
        .child(mark(many, picked))
        .child(words)
        .child(badge);
    match ActionId::card_choice(index) {
        Some(act) => bindable(act, row),
        None => row.into_element(),
    }
}

/// How tall the field for the person's own answer starts: room for two lines, as it grows with
/// what they write.
const OWN_WORDS: f32 = 60.0;

/// A field for the person's own answer to `question`: beside the options when it has some, as
/// its whole answer when it has none.
fn own_words(question: &Question, answers: Answers) -> impl IntoElement + use<> {
    let id = stored(question.id.clone());
    let alone = question.options.is_empty();
    let placeholder = if alone { "Your answer" } else { "Or write your own answer" };
    let about = if question.header.is_empty() { &question.text } else { &question.header };
    input()
        .multiline(true)
        .value(move || answers.written(&id.get()))
        .on_change(move |text: &str| answers.write(&id.get(), text))
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(SharedString::from(format!("Your own answer to {about}")))
        .min_h(px(OWN_WORDS))
        .max_h(px(160.0))
        .px_3()
        .py_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
}

/// Keyboard/controller handle for driving a mounted [`questions_form`] (toggling options on the
/// current question, stepping pages, and skipping optional questions).
#[derive(Clone, Copy)]
pub struct QuestionNav {
    questions: Stored<Vec<Question>>,
    answers: Answers,
    at: Signal<usize>,
}

impl QuestionNav {
    pub fn toggle_option(self, option_index: usize) -> bool {
        let idx = self.at.get_untracked();
        let target = self.questions.with(|qs| {
            let q = qs.get(idx)?;
            let opt = q.options.get(option_index)?;
            Some((q.id.clone(), q.many, opt.value.clone()))
        });
        if let Some((qid, many, value)) = target {
            self.answers.pick(&qid, many, &value);
            true
        } else {
            false
        }
    }

    pub fn prev_page(self) -> bool {
        let cur = self.at.get_untracked();
        if cur == 0 {
            return false;
        }
        self.at.set(cur - 1);
        true
    }

    pub fn next_page(self) -> bool {
        let count = self.questions.with(|qs| qs.len());
        let cur = self.at.get_untracked();
        if cur + 1 >= count {
            return false;
        }
        self.at.set(cur + 1);
        true
    }

    pub fn skip(self) -> bool {
        let cur = self.at.get_untracked();
        let meta = self.questions.with(|qs| {
            let count = qs.len();
            let q = qs.get(cur)?;
            Some((q.id.clone(), q.required, count))
        });
        let Some((qid, required, count)) = meta else {
            return false;
        };
        if required || cur + 1 >= count {
            return false;
        }
        self.answers.clear(&qid);
        self.at.set((cur + 1).min(count - 1));
        true
    }
}

/// One question: the word or two that names it, what it asks unless the card already says it,
/// what can be picked, and room for the person's own answer.
fn question_block(
    question: Question,
    answers: Answers,
    asked_above: bool,
    active: impl Fn() -> bool + Copy + 'static,
) -> View {
    let named = match (question.header.is_empty(), question.many) {
        (true, false) => None,
        (true, true) => Some("Pick any".to_owned()),
        (false, false) => Some(question.header.clone()),
        (false, true) => Some(format!("{} \u{00b7} pick any", question.header)),
    };
    let header = named.map(|named| {
        label(SharedString::from(named), Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground)
    });
    let asks = (!asked_above).then(|| label(SharedString::from(question.text.clone()), Type::Body).text_pretty());
    let options: Vec<AnyElement> = question
        .options
        .iter()
        .enumerate()
        .map(|(idx, option)| option_row(&question, option, idx, answers, active))
        .collect();
    let own = (question.own || question.options.is_empty()).then(|| own_words(&question, answers));
    let error =
        computed(move || answers.0.with(|all| question.answer_error(all.iter().find(|a| a.question == question.id))));
    let hint = when(
        move || error.get().is_some(),
        move || label(move || SharedString::from(error.get().unwrap_or_default()), Type::Meta),
    );
    view().gap_2().child(header).child(asks).child(view().gap_1p5().children(options)).child(own).child(hint)
}

/// The questions an agent asks. With a single question, the card's title asks it, so it is not
/// said again; with several, they come one at a time, with a way to step between them and to
/// skip one.
pub fn questions_form(
    questions: &[Question],
    answers: Answers,
    title: &str,
    active: impl Fn() -> bool + Copy + 'static,
) -> (View, QuestionNav) {
    let alone = questions.len() == 1;
    let at = signal(0usize);
    let nav = QuestionNav { questions: stored(questions.to_vec()), answers, at };
    let blocks: Vec<View> = questions
        .iter()
        .enumerate()
        .map(|(n, question)| {
            let block = question_block(question.clone(), answers, alone && question.text == title, active);
            if alone { block } else { block.style_when(move || at.get() != n, |s| s.hidden()) }
        })
        .collect();
    let pager = (!alone).then(|| pager(questions, answers, at, active));
    (view().gap_3().test_id("questions").child(pager).children(blocks), nav)
}

/// Where the person is among several questions, `‹ m/n ›`, and Skip, which leaves the question
/// unanswered and goes on to the next; a question that must be answered has none, nor the last.
fn pager(
    questions: &[Question],
    answers: Answers,
    at: Signal<usize>,
    active: impl Fn() -> bool + Copy + 'static,
) -> View {
    let count = questions.len();
    let asked = stored(questions.iter().map(|q| (q.id.clone(), q.required)).collect::<Vec<_>>());
    let last = move || at.get() + 1 == count;
    let step =
        |glyph: Icon, name: &'static str, action: ActionId, ends: fn(usize, usize) -> bool, by: fn(usize) -> usize| {
            let stuck = move || ends(at.get(), count);
            let btn = small_icon_button(glyph, move || name.into())
                .disabled(stuck)
                .style_when(stuck, |s| s.opacity(0.35))
                .on_press(move || at.update(|n| *n = by(*n).min(count - 1)));
            bindable(action, btn)
        };
    let back =
        step(Icon::ChevronLeft, "Previous question", ActionId::CardPrevPage, |n, _| n == 0, |n| n.saturating_sub(1));
    let next = step(Icon::ChevronRight, "Next question", ActionId::CardNextPage, |n, count| n + 1 == count, |n| n + 1);
    let place = label(move || SharedString::from(format!("{}/{count}", at.get() + 1)), Type::Meta)
        .font_weight(FontWeight::MEDIUM)
        .text_color(|| theme().muted_foreground);
    let skippable = move || !last() && !asked.get()[at.get()].1;
    let skip = move || {
        let btn = nsh_base::button()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(|| tokens::corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
            .focus_visible(focus_ring)
            .accessibility_label("Skip this question")
            .on_press(move || {
                let n = at.get_untracked();
                answers.clear(&asked.get()[n].0);
                at.set((n + 1).min(count - 1));
            })
            .child(label("Skip", Type::Step).font_weight(FontWeight::MEDIUM))
            .child(action_badge(ActionId::CardSkip, false, active));
        bindable(ActionId::CardSkip, btn)
    };
    view()
        .flex_row()
        .items_center()
        .gap_1()
        .test_id("question-pager")
        .child(back)
        .child(place)
        .child(next)
        .child(view().flex_1())
        .child(when(skippable, skip))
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
