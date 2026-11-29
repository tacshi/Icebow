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

const UNDER_TITLE: f32 = 30.0;

pub struct SessionRow<State, Title, Where, By, Says, When> {
    pub state: State,
    pub title: Title,
    pub projects: Where,
    pub agent: By,
    pub says: Says,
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
    fn parts(self, listed: bool) -> (View, View, Text) {
        let Self { state, title, projects, agent, says, when: moved } = self;
        let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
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
        let sentence = label(says, if listed && !phone { Type::Step } else { Type::Body })
            .mt_1()
            .text_pretty()
            .number_of_lines(lines)
            .style_with(move |s| {
                if live() { s.text_color(|| theme().foreground) } else { s.text_color(|| theme().muted_foreground) }
            });
        let folders = label(projects, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0));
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

    pub fn opened<R, D>(
        self,
        full: impl Fn() -> bool + 'static,
        results: impl IntoChild<R>,
        detail: impl IntoChild<D>,
    ) -> View {
        let (head, place, sentence) = self.parts(false);
        let under = view()
            .pl(px(UNDER_TITLE))
            .child(place.child(results))
            .child(sentence.style_when(full, |s| s.hidden()))
            .child(view().mt_3().gap_3().child(detail));
        let arrives = motion().entering(motion::line_arrives());
        view().bind_motion(&arrives).child(head).child(under)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Act {
    pub key: &'static str,
    pub name: &'static str,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub text: SharedString,
    pub said: bool,
}

pub fn step_list(
    steps: impl Fn() -> Vec<Step> + Copy + 'static,
    running: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let count = computed(move || steps().len());
    view().gap_1().child(each(
        move || steps().into_iter().enumerate().collect::<Vec<_>>(),
        |step: &(usize, Step)| step.0,
        move |step, _| {
            let arrives = motion().entering(motion::line_arrives());
            let words = move || step.with(|step| step.1.text.clone());
            if step.with_untracked(|step| step.1.said) {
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
                .child(view().size(px(5.0)).flex_shrink_0().mb_1().rounded_full().style_with(move |s| {
                    if last() { s.bg(|| tokens::ink(Ink::Live)) } else { s.bg(|| theme().border) }
                }))
                .child(label(words, Type::Step).flex_1().min_w(px(0.0)).style_with(move |s| {
                    if last() { s.text_color(|| theme().foreground) } else { s.text_color(|| theme().muted_foreground) }
                }))
                .into_element()
        },
    ))
}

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

#[derive(Clone, PartialEq)]
struct Marked {
    words: SharedString,
    at: (f32, f32),
}

const LINGER: Duration = Duration::from_millis(400);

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

pub fn request_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    let arrives = motion().entering(motion::request_arrives());
    let choices = view().gap_2().child(choices);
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
        .child(code_tile(command).bg(|| theme().card))
        .child(label(place, Type::Meta).text_color(|| theme().muted_foreground))
        .child(view().gap_2().child(choices).child(means))
}
