//! The questions an agent asks the person, answered by picking or in their own words.

use crate::ui::room;
use icebow_proto::{OptionChoice, Question, QuestionAnswer};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    keybindings::{ActionId, current_keybindings},
    ui::{
        button::{NavFocusable, action_badge, bindable, focus_ring, small_icon_button},
        icons::{Icon, icon},
        motion,
        text::{STRONG, Type, label, mono},
        tokens::{self},
    },
};

/// The person's answers to the questions so far, kept as they pick and write.
#[derive(Clone, Copy)]
pub struct Answers(Signal<Vec<QuestionAnswer>>, Stored<Vec<Question>>);

impl Answers {
    /// The answers to `questions`, kept in `given`, which holds one for each.
    pub fn to(questions: &[Question], given: Signal<Vec<QuestionAnswer>>) -> Self {
        Self(given, stored(questions.to_vec()))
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

    fn error_for(&self, question: &Question) -> Option<String> {
        self.0.with(|all| question.answer_error(all.iter().find(|a| a.question == question.id)).map(str::to_owned))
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
        .style_when(picked, |s| s.border_color(crate::ui::paint::PRIMARY).bg(crate::ui::paint::PRIMARY));
    match many {
        true => shape
            .rounded(crate::ui::paint::CORNER_SM)
            .child(when(picked, || view().text_color(crate::ui::paint::PRIMARY_FG).child(icon(Icon::Check, 13.0)))),
        false => shape
            .rounded_full()
            .child(when(picked, || view().size(px(6.0)).rounded_full().bg(crate::ui::paint::PRIMARY_FG))),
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
        label(SharedString::from(option.about.clone()), Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG)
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
                if nav.is_last() { tr("sessions.asks.ok_answer") } else { tr("sessions.asks.ok_next") }
            } else if many && picked() {
                tr("sessions.asks.ok_unpick")
            } else {
                tr("sessions.asks.ok_pick")
            }
        };
        let is_submit = move || !many && picked();
        view()
            .flex_shrink_0()
            .px_2()
            .py_0p5()
            .rounded_full()
            .bg(move || if is_submit() { theme().primary } else { tokens::ink(tokens::Ink::Live) })
            .child(mono(cue, Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::PRIMARY_FG))
    });
    let row = nsh_base::button()
        .flex_row()
        .items_start()
        .gap_2p5()
        .px_3()
        .py_2()
        .min_h(px(if room::fingers() { room::touch_target() } else { 0.0 }))
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(|| theme().muted.opacity(0.32))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .style_when(picked, |s| s.bg(crate::ui::paint::CARD).border_color(crate::ui::paint::PRIMARY))
        .style_when(focused_opt, |s| {
            s.bg(|| tokens::ink(tokens::Ink::Selection)).border_color(|| tokens::ink(tokens::Ink::Live))
        })
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            Some(if picked() {
                tr_args("sessions.asks.option_picked_a11y", &[("name", &name)])
            } else {
                SharedString::from(name.clone())
            })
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
    let placeholder = if alone { Tr("sessions.asks.your_answer") } else { Tr("sessions.asks.write_own_answer") };
    let about = if question.header.is_empty() { question.text.clone() } else { question.header.clone() };
    input()
        .multiline(true)
        .value(move || answers.written(&id.get()))
        .on_change(move |text: &str| answers.write(&id.get(), text))
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(move || tr_args("sessions.asks.own_answer_a11y", &[("about", &about)]))
        .min_h(px(OWN_WORDS))
        .max_h(px(160.0))
        .px_3()
        .py_2()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .text_size(px(if room::fingers() { 16.0 } else { 14.0 }))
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
    /// already-picked option returns `false` so OK falls through to advance or submit the card.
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

    /// Picks or toggles `value` on `question_index` without advancing pages, so the person can
    /// also type their own words or change their pick before moving on.
    fn pick_option(self, question_index: usize, value: &str) -> bool {
        let target = self.questions.with(|qs| {
            let q = qs.get(question_index)?;
            Some((q.id.clone(), q.many))
        });
        let Some((qid, many)) = target else {
            return false;
        };
        self.answers.pick(&qid, many, value);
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
        (true, true) => Some(tr_string("sessions.asks.pick_any")),
        (false, false) => Some(question.header.clone()),
        (false, true) => Some(tr_args_string("sessions.asks.header_pick_any", &[("header", &question.header)])),
    };
    let header = named.map(|named| {
        label(SharedString::from(named), Type::Meta).font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG)
    });
    let asks = (!asked_above).then(|| label(SharedString::from(question.text.clone()), Type::Body).text_pretty());
    let options: Vec<AnyElement> = question
        .options
        .iter()
        .enumerate()
        .map(|(idx, option)| option_row(&question, question_index, option, idx, nav, active))
        .collect();
    let own = (question.own || question.options.is_empty()).then(|| own_words(&question, answers));
    let error = computed(move || answers.error_for(&question));
    let hint = when(
        move || error.get().is_some(),
        move || {
            label(move || SharedString::from(error.get().unwrap_or_default()), Type::Meta)
                .text_color(crate::ui::paint::DESTRUCTIVE)
        },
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
    let pager = (questions.len() > 1).then(|| pager(questions, nav, active));
    (view().gap_3().test_id("questions").child(pager).children(blocks), nav)
}

/// Where the person is among several questions, `‹ m/n ›`, and Skip, which leaves the question
/// unanswered and goes on to the next; a question that must be answered has none, nor the last.
fn pager(questions: &[Question], nav: QuestionNav, active: impl Fn() -> bool + Copy + 'static) -> View {
    let at = nav.at;
    let count = questions.len();
    let asked = stored(questions.iter().map(|q| (q.id.clone(), q.required)).collect::<Vec<_>>());
    let last = move || at.get() + 1 >= count;
    let step = |glyph: Icon, name: &'static str, action: ActionId, ends: fn(usize, usize) -> bool| {
        let stuck = move || ends(at.get(), count);
        let is_prev = action == ActionId::CardPrevPage;
        let btn = small_icon_button(glyph, move || crate::i18n::tr_or_literal(name))
            .disabled(stuck)
            .style_when(stuck, |s| s.opacity(0.35))
            .on_press(move || {
                let _ = if is_prev { nav.prev_page() } else { nav.next_page() };
            })
            .nav_focus_in_scope_when(
                10,
                if is_prev { 5 } else { 6 },
                false,
                move || !stuck(),
                move || if is_prev { nav.prev_page() } else { nav.next_page() },
            );
        bindable(action, btn)
    };
    let back = step(Icon::ChevronLeft, "sessions.asks.prev_question", ActionId::CardPrevPage, |n, _| n == 0);
    let next =
        step(Icon::ChevronRight, "sessions.asks.next_question", ActionId::CardNextPage, |n, count| n + 1 >= count);
    let place = label(move || SharedString::from(format!("{}/{count}", at.get() + 1)), Type::Meta)
        .font_weight(FontWeight::MEDIUM)
        .text_color(crate::ui::paint::MUTED_FG);
    let skippable = move || !last() && asked.get().get(at.get()).is_some_and(|(_, required)| !required);
    let skip = move || {
        let btn = nsh_base::button()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .focus_visible(focus_ring)
            .accessibility_label(|| Some(tr("sessions.asks.skip_question_a11y")))
            .on_press(move || {
                let _ = nav.skip();
            })
            .nav_focus_in_scope(10, 8, false, move || nav.skip())
            .child(label(Tr("common.skip"), Type::Step).font_weight(FontWeight::MEDIUM))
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

    fn blank(questions: &[Question]) -> Answers {
        Answers::to(questions, signal(questions.iter().map(Question::unanswered).collect()))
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
    fn picking_options_stays_on_current_page_until_explicit_next() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let questions =
            vec![single("q1", &["Alpha", "Beta"]), multi("q2", &["North", "South"]), single("q3", &["Yes", "No"])];
        let answers = blank(&questions);
        let nav =
            QuestionNav { questions: stored(questions), answers, at: signal(0usize), focused_option: signal(None) };

        assert!(!nav.is_last());
        assert!(!nav.current_answered());

        // Picking a single-choice option on page 1 stays on page 1 so the user can also type.
        assert!(nav.pick_option(0, "Alpha"));
        assert_eq!(nav.at.get_untracked(), 0, "picking a single-choice option must not auto-advance");
        assert!(answers.picks("q1", "Alpha"));
        assert!(nav.current_answered());

        // Deselecting the picked option stays on page 1 and marks it unanswered again.
        assert!(nav.pick_option(0, "Alpha"));
        assert_eq!(nav.at.get_untracked(), 0);
        assert!(!nav.current_answered());

        // Picking via keyboard shortcut on a single-choice question also stays on page 1.
        assert!(nav.toggle_option(1));
        assert_eq!(nav.at.get_untracked(), 0, "keyboard toggle must not auto-advance");
        assert!(answers.picks("q1", "Beta"));
        answers.write("q1", "with extra context");
        assert_eq!(answers.written("q1"), "with extra context");
        assert!(nav.current_answered());

        // Explicit Next moves to page 2.
        assert!(nav.next_page());
        assert_eq!(nav.at.get_untracked(), 1);

        // Multi-choice picks on a non-last page stay on page 2 and enable Next.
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
        let answers = blank(&questions);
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
        let answers = blank(&questions);
        let nav =
            QuestionNav { questions: stored(questions), answers, at: signal(0usize), focused_option: signal(None) };

        // Step down -> focuses option 0 ("Alpha"), step up -> wraps to option 1 ("Beta").
        assert!(nav.step_option(1));
        assert!(nav.is_option_focused(0, 0));
        assert!(nav.step_option(-1));
        assert!(nav.is_option_focused(0, 1));

        // Activating focused single-choice option picks "Beta" and stays on q1 so the user can
        // edit or press OK again to advance.
        assert!(nav.activate_focused_option());
        assert!(answers.picks("q1", "Beta"));
        assert_eq!(nav.at.get_untracked(), 0);
        assert!(nav.is_option_focused(0, 1));

        // Activating the already-picked option returns false so OK falls through to Next/submit.
        assert!(!nav.activate_focused_option());

        // Advancing to q2 clears the cursor; on multi-choice q2, stepping and activating toggles
        // both options without advancing.
        assert!(nav.next_page());
        assert_eq!(nav.at.get_untracked(), 1);
        assert!(!nav.is_option_focused(1, 0));
        assert!(nav.step_option(1));
        assert!(nav.activate_focused_option());
        assert!(answers.picks("q2", "North"));
        assert!(nav.step_option(1));
        assert!(nav.activate_focused_option());
        assert!(answers.picks("q2", "South"));
        assert_eq!(nav.at.get_untracked(), 1);

        // Free-text question with no options returns false on step_option so D-pad scrolls the feed.
        assert!(nav.next_page());
        assert!(!nav.step_option(1));
        assert!(!nav.activate_focused_option());
    }

    #[test]
    fn empty_questions_form_does_not_panic() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let answers = blank(&[]);
        let (_view, nav) = questions_form(&[], answers, "Empty", || true);
        assert_eq!(nav.at.get_untracked(), 0);
        assert!(!nav.next_page());
        assert!(!nav.prev_page());
    }
}
