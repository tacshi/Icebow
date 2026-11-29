//! A session: its row in a list, the open one with the room to itself, its steps, and a request
//! it raised.

use std::time::Duration;
use tern_proto::SessionState;

use nsh_base::{ButtonElement, TextViewSelectionEvent, text_view, theme};
use nsh_core::{element::IntoChild, prelude::*};

use super::{
    button::{focus_ring, small_icon_button},
    icons::{Icon, icon_of},
    motion,
    status::status_glyph,
    text::{Type, code_tile, label, quoted},
    tokens::{self, Corner, Ink},
};

/// From a session's glyph to everything under its title: the glyph's slot and the gap after it.
const UNDER_TITLE: f32 = 30.0;

/// What every drawing of a session shows. Each can follow a signal.
pub struct SessionRow<State, Title, Where, By, Says, When> {
    pub state: State,
    /// The request, as the person wrote it.
    pub title: Title,
    /// The projects it runs in.
    pub projects: Where,
    /// What a person calls the agent that took its latest turn: empty for none.
    pub agent: By,
    /// One sentence a person can read.
    pub says: Says,
    /// When it last moved, or that it is working or needs you.
    pub when: When,
}

impl<State, Title, Where, By, Says, When> SessionRow<State, Title, Where, By, Says, When>
where
    State: Fn() -> SessionState + Copy + 'static,
    Title: IntoReactive<SharedString>,
    Where: Fn() -> SharedString + Copy + 'static,
    By: Fn() -> SharedString + Copy + 'static,
    Says: IntoReactive<SharedString>,
    When: IntoReactive<SharedString>,
{
    /// What both drawings are made of: the head (the glyph, the request, when it last moved),
    /// and to go under it where it runs and its one sentence. `listed` is a row's size and
    /// single lines; otherwise the open session's, whole.
    fn parts(self, listed: bool) -> (View, View, Text) {
        let Self { state, title, projects, agent, says, when: moved } = self;
        let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
        // A phone's rows are a step larger than a sidebar's: they are read at arm's length.
        let phone = tokens::compact();
        let (step, line) = match (listed, phone) {
            (true, false) => (Type::Body, 20.0),
            (true, true) => (Type::Title, 22.0),
            (false, _) => (Type::Head, 28.0),
        };
        let lines = if listed { 1_u32 } else { 0 };
        let name = label(title, step)
            .font_weight(FontWeight::SEMIBOLD)
            .flex_1()
            .min_w(px(0.0))
            .line_height(px(line))
            .number_of_lines(lines);
        let time =
            label(moved, Type::Meta).line_height(px(line)).number_of_lines(1).style_with(move |s| match state() {
                SessionState::Running => s.font_weight(FontWeight::SEMIBOLD).text_color(|| tokens::ink(Ink::Live)),
                SessionState::Waiting => {
                    s.font_weight(FontWeight::SEMIBOLD).text_color(|| tokens::ink(Ink::AttentionText))
                }
                SessionState::Done | SessionState::Stopped => s.text_color(|| theme().muted_foreground),
            });
        let glyph = view().h(px(line)).justify_center().child(status_glyph(state));
        let head = view().flex_row().items_start().gap_2p5().child(glyph).child(name).child(time);
        // In a list a long sentence is cut: the list stays a list.
        let sentence = label(says, if listed && !phone { Type::Step } else { Type::Body })
            .mt_1()
            .text_pretty()
            .number_of_lines(lines)
            .style_with(move |s| {
                if live() { s.text_color(|| theme().foreground) } else { s.text_color(|| theme().muted_foreground) }
            });
        let folders = label(projects, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0));
        // After where it runs, the agent that took its turn: its maker's logo and its name.
        let by = when(
            move || !agent().is_empty(),
            move || {
                view()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .items_center()
                    .gap_1()
                    .child(label("\u{00b7}", Type::Meta))
                    .child(icon_of(move || Icon::of_agent(&agent()), 12.0))
                    .child(label(agent, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
            },
        );
        // Heard as one line ("storefront · Claude Code"): the logo is a picture of the name beside it.
        let spoken = move || match agent() {
            agent if agent.is_empty() => projects(),
            agent => format!("{} \u{00b7} {agent}", projects()).into(),
        };
        let place = view()
            .flex_row()
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .items_center()
            .gap_1()
            .text_color(|| theme().muted_foreground)
            .accessible(true)
            .label(spoken)
            .child(folders)
            .child(by);
        let place = view().flex_row().flex_wrap().items_center().gap_x_2().gap_y_1().child(place);
        (head, place, sentence)
    }

    /// The session in a list, beside the open session or as the whole of a narrow window: a short row,
    /// pressed anywhere on it, that never opens in place. `open` marks the row of the session that
    /// is open.
    pub fn listed(self, open: impl Fn() -> bool + 'static, on_press: impl Fn() + 'static) -> ButtonElement {
        let (head, place, sentence) = self.parts(true);
        nsh_base::button()
            .items_stretch()
            .px_2p5()
            .py_2()
            .rounded(|| tokens::corner(Corner::Medium))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .style_when(open, |s| s.bg(|| theme().muted))
            .focus_visible(focus_ring)
            .on_press(on_press)
            .child(head)
            .child(view().pl(px(UNDER_TITLE)).child(place).child(sentence))
    }

    /// The session with the room to itself: the open one. Nothing of it is pressed. `results`
    /// (what it left to open) stand on the line that says where it ran, and `detail` (the
    /// answer, steps, a request, tools) under its sentence. While `full` (what the detail shows
    /// says the sentence again, and more: the agent's answer in full, or a request's card), the
    /// one sentence steps aside.
    pub fn opened<R, D>(
        self,
        full: impl Fn() -> bool + 'static,
        results: impl IntoChild<R>,
        detail: impl IntoChild<D>,
    ) -> View {
        let (head, place, sentence) = self.parts(false);
        // Where it ran, and on the same line what it left there to open: one place for both.
        let under = view()
            .pl(px(UNDER_TITLE))
            .child(place.child(results))
            .child(sentence.style_when(full, |s| s.hidden()))
            .child(view().mt_3().gap_3().child(detail));
        // It arrives where it stands: beside the list, or in the list's place.
        let arrives = motion().entering(motion::line_arrives());
        view().bind_motion(&arrives).child(head).child(under)
    }
}

/// Something a row offers to do from its menu: what the menu calls it, and what it is known by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Act {
    pub key: &'static str,
    pub name: &'static str,
}

/// `row` with what it offers to do behind it, in the menu the system has for a row: a
/// secondary click opens it on a computer, a held finger on a phone. `on_act` is told which was
/// chosen. A row that offers nothing has no menu.
pub fn offering(
    row: impl IntoElement + 'static,
    acts: impl Fn() -> Vec<Act> + Copy + 'static,
    on_act: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let act = move |act: ReadSignal<Act>, _| {
        let Act { key, name } = act.get_untracked();
        nsh_base::menu_item()
            .on_select(move || on_act(key))
            .px_3()
            .py_2()
            .rounded(|| tokens::corner(Corner::Small))
            .hover(|s| s.bg(|| theme().muted))
            .child(label(name, Type::Step))
    };
    nsh_base::context_menu()
        .popup_style(|s| {
            s.p_1()
                .min_w(px(180.0))
                .rounded(|| tokens::corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
        })
        .disabled(move || acts().is_empty())
        .trigger(row)
        .child(each(acts, |act: &Act| act.key, act))
}

/// What the person said to continue a session, in their own words, under the words of the session
/// they pointed at, if any: it heads what the agent then said and did. Said by another session's
/// agent and not the person, a quiet line over it says which (`from`).
pub fn said(
    text: impl IntoReactive<SharedString>,
    about: impl Fn() -> Option<SharedString> + Copy + 'static,
    from: impl Fn() -> Option<SharedString> + Copy + 'static,
) -> impl IntoElement {
    view()
        .gap_1p5()
        .child(when(
            move || from().is_some(),
            move || {
                label(move || format!("From the agent of {}", from().unwrap_or_default()), Type::Meta)
                    .text_pretty()
                    .text_color(|| theme().muted_foreground)
            },
        ))
        .child(when(move || about().is_some(), move || quoted(move || about().unwrap_or_default())))
        .child(label(text, Type::Body).font_weight(FontWeight::SEMIBOLD).text_pretty())
}

/// Something said to a session that waits to be sent, and what it is known by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub key: SharedString,
    pub text: SharedString,
}

/// What was said to a session while it ran, waiting to be sent: under a line that says when it
/// goes, each in the person's words with a way to take it back, and `send` under them, for a
/// Session that waits for the person to send it.
pub fn waiting_list<S>(
    heading: impl Fn() -> SharedString + 'static,
    all: impl Fn() -> Vec<Waiting> + Copy + 'static,
    on_take_back: impl Fn(&SharedString) + Copy + 'static,
    send: impl IntoChild<S>,
) -> impl IntoElement {
    let row = move |waiting: ReadSignal<Waiting>, _| {
        let key = waiting.with_untracked(|waiting| waiting.key.clone());
        let text = move || waiting.with(|waiting| waiting.text.clone());
        let name = move || SharedString::from(format!("Take back \u{201c}{}\u{201d}", text()));
        view()
            .flex_row()
            .items_start()
            .gap_2()
            .child(label(text, Type::Body).flex_1().min_w(px(0.0)).text_pretty())
            .child(small_icon_button(Icon::Close, name).on_press(move || on_take_back(&key)))
    };
    view()
        .gap_1p5()
        .child(label(heading, Type::Meta).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().muted_foreground))
        .child(view().gap_1().child(each(all, |waiting: &Waiting| waiting.key.clone(), row)))
        .child(send)
}

/// One line of what a session's agent did in a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub text: SharedString,
    /// Whether it is something the agent said on its way, and not something it did.
    pub said: bool,
}

/// What the agent did and said on its way, in the order it happened. What it did is a sentence
/// a step, quiet, behind a dot; the last one is live while the session runs. What it said between
/// steps stands in its own words, as its last message does, and may be Markdown.
pub fn step_list(
    steps: impl Fn() -> Vec<Step> + Copy + 'static,
    running: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let count = computed(move || steps().len());
    view().gap_1().child(each(
        // Lines are only ever added, so a line's place is its identity.
        move || steps().into_iter().enumerate().collect::<Vec<_>>(),
        |step: &(usize, Step)| step.0,
        move |step, _| {
            let arrives = motion().entering(motion::line_arrives());
            let words = move || step.with(|step| step.1.text.clone());
            if step.with_untracked(|step| step.1.said) {
                // Its own words: read as prose, with room above and below among the steps.
                let said = text_view()
                    .markdown(move || Some(words()))
                    .gap_1p5()
                    .text_size(px(13.0))
                    .line_height(px(19.0))
                    .text_color(|| theme().foreground);
                return view().bind_motion(&arrives).py_1().child(said).into_element();
            }
            let last = move || running() && step.with(|step| step.0 + 1) == count.get();
            view()
                .bind_motion(&arrives)
                .flex_row()
                .items_baseline()
                .gap_1p5()
                .child(
                    view()
                        .size(px(5.0))
                        .flex_shrink_0()
                        // Lifts the dot from the baseline to the middle of the letters.
                        .mb_1()
                        .rounded_full()
                        .style_with(
                            move |s| {
                                if last() { s.bg(|| tokens::ink(Ink::Live)) } else { s.bg(|| theme().border) }
                            },
                        ),
                )
                .child(label(words, Type::Step).flex_1().min_w(px(0.0)).style_with(move |s| {
                    if last() { s.text_color(|| theme().foreground) } else { s.text_color(|| theme().muted_foreground) }
                }))
                .into_element()
        },
    ))
}

/// A picture of a session's, shown where it is listed: whole, never cropped, as wide as its
/// column and no taller than 320pt, on the muted ground until it has loaded. `name` is what
/// it is called, for whoever cannot see it.
pub fn picture(src: impl Fn() -> SharedString + 'static, name: impl Fn() -> SharedString + 'static) -> View {
    view()
        .h(px(320.0))
        .rounded(|| tokens::corner(Corner::Medium))
        .overflow_hidden()
        .bg(|| theme().muted)
        .accessible(true)
        .label(move || SharedString::from(format!("Picture: {}", name())))
        .child(
            image(move || nsh_core::element::ImageSrc::from(src()))
                .flex_1()
                .object_fit(nsh_core::ResizeMode::Contain)
                .fade_duration(180.0),
        )
}

/// Words selected in an answer, and where they are in it.
#[derive(Clone, PartialEq)]
struct Marked {
    words: SharedString,
    /// The middle of the selection's top edge, in the answer's own points.
    at: (f32, f32),
}

/// How long the button stays after the selection goes: pressing it is what ends the selection.
const LINGER: Duration = Duration::from_millis(400);

/// What the agent said when it finished, in full. It writes Markdown, and this shows it as such.
/// Words selected in it grow a button at the selection; pressed, `on_ask` gets the words.
pub fn answer(words: impl Fn() -> SharedString + 'static, on_ask: impl Fn(SharedString) + Copy + 'static) -> View {
    let marked = signal(None::<Marked>);
    let shown = text_view()
        .markdown(move || Some(words()))
        .selectable(true)
        .on_selection_change(move |event: &TextViewSelectionEvent| {
            let words = SharedString::from(event.text.split_whitespace().collect::<Vec<_>>().join(" "));
            match event.bounds {
                Some(bounds) if !words.is_empty() => {
                    let at = (bounds.origin.x.0 + bounds.size.width.0 / 2.0, bounds.origin.y.0);
                    marked.set(Some(Marked { words, at }));
                }
                // The selection went. If a press on the button took it, the button must still
                // be there to take the press.
                _ => {
                    let was = marked.get_untracked();
                    spawn(async move {
                        timer(LINGER).await;
                        if marked.get_untracked() == was {
                            marked.set(None);
                        }
                    });
                }
            }
        })
        .gap_2p5()
        .text_size(px(14.0))
        .line_height(px(21.0))
        .text_color(|| theme().foreground);
    let ask = when(
        move || marked.with(Option::is_some),
        move || {
            let at = move || marked.with(|marked| marked.as_ref().map_or((0.0, 0.0), |marked| marked.at));
            // Centred over the selection, a little above it, and never off the answer's start.
            view().absolute().left(move || px((at().0 - 62.0).max(0.0))).top(move || px(at().1 - 36.0)).child(
                nsh_base::button()
                    .h(px(30.0))
                    .px_3()
                    .flex_row()
                    .items_center()
                    .rounded(|| tokens::corner(Corner::Medium))
                    .bg(|| theme().primary)
                    .text_color(|| theme().primary_foreground)
                    .shadow_lg()
                    .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
                    .focus_visible(focus_ring)
                    .on_press(move || {
                        if let Some(marked) = marked.get_untracked() {
                            on_ask(marked.words);
                        }
                        marked.set(None);
                    })
                    .child(label("Ask about this", Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1)),
            )
        },
    );
    view().relative().child(shown).child(ask)
}

/// Something the agent needs from a person: what will happen, where, and the choices. A choice
/// is a button with a short name, so the choices share a line; `means` says under them, in
/// full, what a choice named short stands for. Nothing is cut: a name too long for the line
/// takes the next one.
pub fn request_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    let arrives = motion().entering(motion::request_arrives());
    let choices = view().gap_2().child(choices);
    // On a phone the choices stack, each as wide as the card.
    let choices = if tokens::compact() { choices } else { choices.flex_row().flex_wrap() };
    let means = (!means.is_empty()).then(|| {
        let lines =
            means.into_iter().map(|line| label(line, Type::Meta).text_pretty().text_color(|| theme().muted_foreground));
        view().gap_1().children(lines)
    });
    view()
        .bind_motion(&arrives)
        .p_3p5()
        .gap_3()
        .rounded(|| tokens::corner(Corner::Large))
        .bg(|| tokens::ink(Ink::AttentionWash))
        .child(label(title, Type::Body).font_weight(FontWeight::SEMIBOLD))
        // On the request's wash, the tile is the card's white.
        .child(code_tile(command).bg(|| theme().card))
        .child(label(place, Type::Meta).text_color(|| theme().muted_foreground))
        .child(view().gap_2().child(choices).child(means))
}
