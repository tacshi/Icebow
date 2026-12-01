use gannet_proto::SessionState;

use nsh_base::{MenuButtonItem, theme};
use nsh_core::{element::IntoChild, prelude::*};

mod drawing;
pub(super) mod plan;
pub(super) mod turn;

use super::{
    button::{focus_ring, small_icon_button},
    icons::{Icon, icon_of},
    motion,
    status::session_badge,
    text::{STRONG, Type, code_tile, label},
    tokens::{self, Corner, Ink},
};

const UNDER_TITLE: f32 = 30.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub state: SessionState,
    pub folders: Vec<SharedString>,
    pub title: SharedString,
    pub place: SharedString,
    pub agent: SharedString,
    pub says: SharedString,
    pub when: SharedString,
    pub settles: bool,
    /// What it holds that only one session at a time uses, as its agent claimed it.
    pub holds: SharedString,
}

pub struct SessionRow<Of>(pub Of);

impl<Of: Fn() -> Face + Copy + 'static> SessionRow<Of> {
    pub fn listed(
        self,
        open: impl Fn() -> bool + 'static,
        on_press: impl Fn() + 'static,
        on_settle: impl Fn() + Copy + 'static,
    ) -> View {
        let face = computed(self.0);
        let state = move || face.with(|face| face.state);
        let settles = move || face.with(|face| face.settles);
        let live = move || matches!(state(), SessionState::Running | SessionState::Waiting);
        let fingers = tokens::fingers();
        let (step, line) = if fingers { (Type::Title, 22.0) } else { (Type::Body, 20.0) };
        let name = label(move || face.with(|face| face.title.clone()), step)
            .font_weight(STRONG)
            .flex_1()
            .min_w(px(0.0))
            .line_height(px(line))
            .number_of_lines(1_u32);
        let moved = move || face.with(|face| face.when.clone());
        let time = label(moved, Type::Meta).line_height(px(line)).number_of_lines(1).style_with(move |s| {
            let s = match state() {
                SessionState::Running => s.font_weight(STRONG).text_color(|| tokens::ink(Ink::Live)),
                SessionState::Waiting => s.font_weight(STRONG).text_color(|| tokens::ink(Ink::AttentionText)),
                SessionState::Done | SessionState::Stopped => s.text_color(|| theme().muted_foreground),
            };
            if settles() { s.group_hover(|s| s.opacity(0.0)) } else { s }
        });
        let folders = move || face.with(|face| face.folders.clone());
        let glyph = view().h(px(line)).justify_center().child(session_badge(folders, state));
        let head = view().flex_row().items_start().gap_2p5().child(glyph).child(name).child(time);
        let says = move || face.with(|face| face.says.clone());
        let sentence = label(says, if fingers { Type::Body } else { Type::Step })
            .mt_1()
            .text_pretty()
            .number_of_lines(1_u32)
            .style_with(move |s| {
                if live() { s.text_color(|| theme().foreground) } else { s.text_color(|| theme().muted_foreground) }
            });
        let (projects, agent) =
            (move || face.with(|face| face.place.clone()), move || face.with(|face| face.agent.clone()));
        let holds = move || face.with(|face| face.holds.clone());
        let row = nsh_base::button()
            .items_stretch()
            .px_2p5()
            .py_2()
            .rounded(|| tokens::corner(Corner::Medium))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .group_hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .style_when(open, |s| s.bg(|| theme().muted))
            .focus_visible(focus_ring)
            .on_press(on_press)
            .child(head)
            .child(view().pl(px(UNDER_TITLE)).child(place(projects, agent, holds)).child(sentence));
        let settle = when(settles, move || {
            small_icon_button(Icon::Settle, || "Settle".into())
                .absolute()
                .top(px(line / 2.0 - 6.0))
                .right(px(4.0))
                .opacity(0.0)
                .pointer_events(PointerEvents::None)
                .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
                .focus_visible(|s| s.opacity(1.0))
                .on_press(on_settle)
        });
        view().relative().group().child(row).child(settle)
    }
}

pub fn unfolded<D>(detail: impl IntoChild<D>) -> View {
    let arrives = motion().entering(motion::line_arrives());
    view().bind_motion(&arrives).pt_2().gap_4().child(detail)
}

fn place(
    projects: impl Fn() -> SharedString + Copy + 'static,
    agent: impl Fn() -> SharedString + Copy + 'static,
    holds: impl Fn() -> SharedString + Copy + 'static,
) -> View {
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
        },
    );
    let held = when(
        move || !holds().is_empty(),
        move || {
            let holds = move || SharedString::from(format!("\u{00b7} holds {}", holds()));
            label(holds, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0))
        },
    );
    let spoken = move || {
        let by = match agent() {
            agent if agent.is_empty() => projects(),
            agent => format!("{} \u{00b7} {agent}", projects()).into(),
        };
        match holds() {
            holds if holds.is_empty() => by,
            holds => format!("{by} \u{00b7} holds {holds}").into(),
        }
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
        .child(by)
        .child(held);
    view().flex_row().flex_wrap().items_center().gap_x_2().gap_y_1().child(place)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Act {
    pub key: &'static str,
    pub name: &'static str,
    /// Its SF Symbol, in the system's menu.
    pub symbol: &'static str,
}

pub fn offering(
    row: impl IntoElement + 'static,
    acts: impl Fn() -> Vec<Act> + Copy + 'static,
    on_act: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let act = move |act: ReadSignal<Act>, _| {
        let Act { key, name, .. } = act.get_untracked();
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
        .items(move || {
            acts().iter().map(|act| MenuButtonItem::new(act.key, act.name).icon(act.symbol)).collect::<Vec<_>>()
        })
        .on_select(move |key: &SharedString| {
            if let Some(act) = acts().into_iter().find(|act| act.key == key.as_str()) {
                on_act(act.key);
            }
        })
        .trigger(row)
        .child(each(acts, |act: &Act| act.key, act))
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
        .child(label(heading, Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
        .child(view().gap_1().child(each(all, |waiting: &Waiting| waiting.key.clone(), row)))
        .child(send)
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

pub fn request_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    means: Vec<SharedString>,
) -> View {
    card(label(title, Type::Body).font_weight(STRONG), command, place, choices, means)
}

/// What Gannet itself offers, like watching the CI of a push: a request card with a cross in its
/// corner, so the person can ignore it and leave things as they are.
pub fn offer_card<M>(
    title: impl IntoReactive<SharedString>,
    command: impl IntoReactive<SharedString>,
    place: impl IntoReactive<SharedString>,
    choices: impl IntoChild<M>,
    on_ignore: impl Fn() + 'static,
) -> View {
    let title = label(title, Type::Body).font_weight(STRONG).pr(px(tokens::small()));
    let ignore = small_icon_button(Icon::Close, || "Ignore".into()).absolute().top_2().right_2().on_press(on_ignore);
    card(title, command, place, choices, Vec::new()).relative().child(ignore)
}

fn card<M>(
    title: impl IntoElement,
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
        .child(title)
        .child(code_tile(command).bg(|| theme().card))
        .child(label(place, Type::Meta).text_color(|| theme().muted_foreground))
        .child(view().gap_2().child(choices).child(means))
}
