//! What an agent asks the person besides leave to do something: to approve its plan, which the
//! person can read whole first, and questions, answered by picking or in their own words.

use std::rc::Rc;

use icebow_proto::{OptionChoice, Question, QuestionAnswer};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    keybindings::{ActionId, current_keybindings},
    ui::{
        button::{NavFocusable, action_badge, bindable, focus_ring, small_icon_button},
        icons::{Icon, icon},
        motion,
        text::{STRONG, Type, label, mono},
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
        .accessibility_label(move || Some(SharedString::from(format!("Read the whole plan: {}", name()))))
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
    /// several, else in place of the one picked before. Returns whether `value` is now picked.
    fn pick(&self, question: &str, many: bool, value: &str) -> bool {
        let mut picked_now = false;
        self.change(question, |answer| match answer.picked.iter().position(|picked| picked == value) {
            Some(at) => drop(answer.picked.remove(at)),
            None if many => {
                answer.picked.push(value.to_owned());
                picked_now = true;
            }
            None => {
                answer.picked = vec![value.to_owned()];
                picked_now = true;
            }
        });
        picked_now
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

    /// Whether the question at `index` has a valid answer given so far.
    pub fn answered(&self, index: usize) -> bool {
        self.1.with(|questions| {
            let Some(question) = questions.get(index) else {
                return false;
            };
            self.0.with(|all| {
                let answer = all.iter().find(|a| a.question == question.id);
                let has_answer = answer.is_some_and(|a| !a.picked.is_empty() || !a.written.trim().is_empty());
                has_answer && question.answer_error(answer).is_none()
            })
        })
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
    question_index: usize,
    option: &OptionChoice,
    index: usize,
    nav: QuestionNav,
    active: impl Fn() -> bool + Copy + 'static,
) -> AnyElement {
    let (asked, many) = (stored(question.id.clone()), question.many);
    let value = stored(option.value.clone());
    let picked = move || nav.answers.picks(&asked.get(), &value.get());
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
    let focused_opt = move || active() && nav.is_option_focused(question_index, index);
    let badge =
        ActionId::card_choice(index).map(|act| when(move || !focused_opt(), move || action_badge(act, false, active)));
    let ok_hint = when(focused_opt, move || {
        let cue = move || -> SharedString {
            if !many && picked() {
                SharedString::from(if nav.is_last() { "OK Answer" } else { "OK Next" })
            } else if many && picked() {
                SharedString::from("OK Unpick")
            } else {
                SharedString::from("OK Pick")
            }
        };
        let is_submit = move || !many && picked();
        view()
            .flex_shrink_0()
            .px_2()
            .py_0p5()
            .rounded_full()
            .bg(move || if is_submit() { theme().primary } else { tokens::ink(tokens::Ink::Live) })
            .child(mono(cue, Type::Micro).font_weight(STRONG).text_color(|| theme().primary_foreground))
    });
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
        .style_when(focused_opt, |s| {
            s.bg(|| tokens::ink(tokens::Ink::Selection)).border_color(|| tokens::ink(tokens::Ink::Live))
        })
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            let state = if picked() { ", picked" } else { "" };
            Some(SharedString::from(format!("{name}{state}")))
        })
        .on_press(move || {
            let _ = nav.pick_option(question_index, &value.get());
        })
        .nav_focus_in_scope_when(
            10,
            (20 + index).min(u16::MAX as usize) as u16,
            false,
            move || nav.at.get() == question_index,
            move || {
                let _ = nav.pick_option(question_index, &value.get());
                true
            },
        )
        .child(mark(many, picked))
        .child(words)
        .child(ok_hint)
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
    focused_option: Signal<Option<usize>>,
}

impl QuestionNav {
    /// Whether `(question_index, option_index)` currently holds the remote/D-pad option cursor.
    pub fn is_option_focused(self, question_index: usize, option_index: usize) -> bool {
        self.at.get() == question_index && self.focused_option.get() == Some(option_index)
    }

    /// Number of selectable options on the currently visible question.
    pub fn current_option_count(self) -> usize {
        let idx = self.at.get_untracked();
        self.questions.with(|qs| qs.get(idx).map_or(0, |q| q.options.len()))
    }

    /// Moves the remote/D-pad option highlight up (`-1`) or down (`+1`) on the current question.
    /// Returns `false` if the current question has no options.
    pub fn step_option(self, delta: isize) -> bool {
        let count = self.current_option_count();
        if count == 0 {
            return false;
        }
        let next = match self.focused_option.get_untracked() {
            Some(cur) => (cur as isize + delta).rem_euclid(count as isize) as usize,
            None if delta >= 0 => 0,
            None => count - 1,
        };
        self.focused_option.set(Some(next));
        true
    }

    /// Toggles the currently highlighted option. On single-choice questions, tapping OK on an
    /// already-picked option returns `false` so OK falls through to submit the card.
    pub fn activate_focused_option(self) -> bool {
        let Some(opt_idx) = self.focused_option.get_untracked() else {
            return false;
        };
        let q_idx = self.at.get_untracked();
        let meta = self.questions.with(|qs| {
            let q = qs.get(q_idx)?;
            let opt = q.options.get(opt_idx)?;
            Some((q.id.clone(), q.many, opt.value.clone()))
        });
        let Some((qid, many, value)) = meta else {
            return false;
        };
        if !many && untracked(|| self.answers.picks(&qid, &value)) {
            return false;
        }
        self.pick_option(q_idx, &value)
    }

    /// Whether the pager is currently on the final (or only) question.
    pub fn is_last(self) -> bool {
        let count = self.questions.with(|qs| qs.len());
        self.at.get() + 1 >= count
    }

    /// Whether the currently shown question has a valid answer.
    pub fn current_answered(self) -> bool {
        self.answers.answered(self.at.get())
    }

    fn reset_focus_for_page(self) {
        let initial = (current_keybindings().is_some_and(|kb| kb.has_active_input_plugin())
            && self.current_option_count() > 0)
            .then_some(0);
        self.focused_option.set(initial);
    }

    /// Picks or toggles `value` on `question_index`, advancing to the next question when a
    /// single-choice option is picked on a non-last page.
    fn pick_option(self, question_index: usize, value: &str) -> bool {
        let target = self.questions.with(|qs| {
            let q = qs.get(question_index)?;
            Some((q.id.clone(), q.many, qs.len()))
        });
        let Some((qid, many, count)) = target else {
            return false;
        };
        let picked = self.answers.pick(&qid, many, value);
        if picked && !many && question_index + 1 < count && self.at.get_untracked() == question_index {
            self.at.set(question_index + 1);
            self.reset_focus_for_page();
        }
        true
    }

    pub fn toggle_option(self, option_index: usize) -> bool {
        let idx = self.at.get_untracked();
        let value = self.questions.with(|qs| Some(qs.get(idx)?.options.get(option_index)?.value.clone()));
        match value {
            Some(value) => self.pick_option(idx, &value),
            None => false,
        }
    }

    pub fn prev_page(self) -> bool {
        let cur = self.at.get_untracked();
        if cur == 0 {
            return false;
        }
        self.at.set(cur - 1);
        self.reset_focus_for_page();
        true
    }

    pub fn next_page(self) -> bool {
        let count = self.questions.with(|qs| qs.len());
        let cur = self.at.get_untracked();
        if cur + 1 >= count {
            return false;
        }
        self.at.set(cur + 1);
        self.reset_focus_for_page();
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
        self.reset_focus_for_page();
        true
    }
}

/// One question: the word or two that names it, what it asks unless the card already says it,
/// what can be picked, and room for the person's own answer.
fn question_block(
    question: Question,
    question_index: usize,
    nav: QuestionNav,
    asked_above: bool,
    active: impl Fn() -> bool + Copy + 'static,
) -> View {
    let answers = nav.answers;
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
        .map(|(idx, option)| option_row(&question, question_index, option, idx, nav, active))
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
    let nav = QuestionNav { questions: stored(questions.to_vec()), answers, at, focused_option: signal(None) };
    nav.reset_focus_for_page();
    let blocks: Vec<View> = questions
        .iter()
        .enumerate()
        .map(|(n, question)| {
            let block = question_block(question.clone(), n, nav, alone && question.text == title, active);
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
                .on_press(move || at.update(|n| *n = by(*n).min(count - 1)))
                .nav_focus_in_scope_when(
                    10,
                    if action == ActionId::CardPrevPage { 5 } else { 6 },
                    false,
                    move || !stuck(),
                    move || {
                        at.update(|n| *n = by(*n).min(count - 1));
                        true
                    },
                );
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
            .nav_focus_in_scope(10, 8, false, move || {
                let n = at.get_untracked();
                answers.clear(&asked.get()[n].0);
                at.set((n + 1).min(count - 1));
                true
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

    fn option(name: &str) -> OptionChoice {
        OptionChoice { value: name.to_owned(), name: name.to_owned(), about: String::new() }
    }

    fn single(id: &str, options: &[&str]) -> Question {
        Question {
            id: id.to_owned(),
            text: format!("Question {id}?"),
            options: options.iter().map(|n| option(n)).collect(),
            own: true,
            ..Question::default()
        }
    }

    fn multi(id: &str, options: &[&str]) -> Question {
        Question { many: true, ..single(id, options) }
    }

    #[test]
    fn picking_a_single_choice_auto_advances_except_on_deselect_multi_or_last() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let questions =
            vec![single("q1", &["Alpha", "Beta"]), multi("q2", &["North", "South"]), single("q3", &["Yes", "No"])];
        let answers = Answers::to(&questions);
        let nav =
            QuestionNav { questions: stored(questions), answers, at: signal(0usize), focused_option: signal(None) };

        assert!(!nav.is_last());
        assert!(!nav.current_answered());

        // Picking a single-choice option on page 1 auto-advances to page 2.
        assert!(nav.pick_option(0, "Alpha"));
        assert_eq!(nav.at.get_untracked(), 1);
        assert!(answers.picks("q1", "Alpha"));

        // Going back and deselecting the already-picked option stays on page 1.
        assert!(nav.prev_page());
        assert_eq!(nav.at.get_untracked(), 0);
        assert!(nav.current_answered());
        assert!(nav.pick_option(0, "Alpha"));
        assert_eq!(nav.at.get_untracked(), 0, "deselecting must not auto-advance");
        assert!(!nav.current_answered());

        // Picking via keyboard shortcut on a single-choice question auto-advances too.
        assert!(nav.toggle_option(1));
        assert_eq!(nav.at.get_untracked(), 1);
        assert!(answers.picks("q1", "Beta"));

        // Multi-choice picks on a non-last page do not auto-advance, and enable Next.
        assert!(!nav.current_answered());
        assert!(nav.toggle_option(0));
        assert_eq!(nav.at.get_untracked(), 1, "multi-choice must stay so more options can be picked");
        assert!(nav.current_answered());
        assert!(nav.toggle_option(1));
        assert_eq!(nav.at.get_untracked(), 1);

        // Stepping to the last question keeps focus there even after picking a single-choice option.
        assert!(nav.next_page());
        assert_eq!(nav.at.get_untracked(), 2);
        assert!(nav.is_last());
        assert!(nav.pick_option(2, "Yes"));
        assert_eq!(nav.at.get_untracked(), 2);
        assert!(answers.picks("q3", "Yes"));
    }

    #[test]
    fn current_answered_requires_valid_non_empty_input() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let questions = vec![
            Question {
                id: "count".into(),
                text: "How many?".into(),
                numeric: Some(icebow_proto::Numeric::Integer),
                ..Question::default()
            },
            single("q2", &["Done"]),
        ];
        let answers = Answers::to(&questions);
        let nav =
            QuestionNav { questions: stored(questions), answers, at: signal(0usize), focused_option: signal(None) };

        assert!(!nav.current_answered());
        answers.write("count", "   ");
        assert!(!nav.current_answered(), "blank whitespace does not count as answered");
        answers.write("count", "abc");
        assert!(!nav.current_answered(), "invalid integer must not enable Next");
        answers.write("count", "42");
        assert!(nav.current_answered());
    }

    #[test]
    fn remote_option_cursor_steps_wraps_toggles_and_falls_through_to_submit() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let questions = vec![
            single("q1", &["Alpha", "Beta"]),
            multi("q2", &["North", "South"]),
            Question { id: "free".into(), text: "Explain".into(), own: true, ..Question::default() },
        ];
        let answers = Answers::to(&questions);
        let nav =
            QuestionNav { questions: stored(questions), answers, at: signal(0usize), focused_option: signal(None) };

        // Step down -> focuses option 0 ("Alpha"), step up -> wraps to option 1 ("Beta").
        assert!(nav.step_option(1));
        assert!(nav.is_option_focused(0, 0));
        assert!(nav.step_option(-1));
        assert!(nav.is_option_focused(0, 1));

        // Activating focused single-choice option picks "Beta" and auto-advances to q2, clearing cursor.
        assert!(nav.activate_focused_option());
        assert!(answers.picks("q1", "Beta"));
        assert_eq!(nav.at.get_untracked(), 1);
        assert!(!nav.is_option_focused(1, 0));

        // On multi-choice q2, stepping and activating toggles both options without advancing.
        assert!(nav.step_option(1));
        assert!(nav.activate_focused_option());
        assert!(answers.picks("q2", "North"));
        assert!(nav.step_option(1));
        assert!(nav.activate_focused_option());
        assert!(answers.picks("q2", "South"));
        assert_eq!(nav.at.get_untracked(), 1);

        // Going back to q1 and activating the already-picked option returns false so OK submits/advances.
        assert!(nav.prev_page());
        assert!(nav.step_option(-1)); // index 1 ("Beta", already picked)
        assert!(!nav.activate_focused_option());

        // Free-text question with no options returns false on step_option so D-pad scrolls the feed.
        assert!(nav.next_page());
        assert!(nav.next_page());
        assert!(!nav.step_option(1));
        assert!(!nav.activate_focused_option());
    }
}
