//! Buttons: one look, three variants, three sizes (DESIGN.md, "The `ui` layer").

use nsh_base::{ButtonElement, theme};
use nsh_core::{
    element::{IntoChild, StyleRefinement},
    prelude::*,
};

use super::{
    icons::{Icon, icon, icon_of},
    motion,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// An outlined button on the card surface.
    Default,
    /// The one commit on a surface: ink.
    Primary,
    /// Deny, Let go, Revoke.
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Sm,
    Md,
    /// A request's choices.
    Lg,
}

impl Size {
    pub(super) fn height(self) -> f32 {
        match (self, tokens::compact()) {
            (Size::Sm, false) => 30.0,
            (Size::Sm, true) => 34.0,
            (Size::Md, false) => 34.0,
            (Size::Md, true) => 40.0,
            (Size::Lg, false) => 40.0,
            (Size::Lg, true) => 44.0,
        }
    }

    fn icon(self) -> f32 {
        match self {
            Size::Sm => 14.0,
            Size::Md | Size::Lg => 16.0,
        }
    }

    fn step(self) -> Type {
        match self {
            Size::Sm | Size::Md => Type::Step,
            Size::Lg => Type::Body,
        }
    }
}

/// The focus ring every control shows to a keyboard: outside the edge, with room to show.
pub(super) fn focus_ring(s: StyleRefinement) -> StyleRefinement {
    s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(2.0))
}

fn dressed(element: ButtonElement, variant: Variant, size: Size) -> ButtonElement {
    let scale = motion::press_scale(false);
    let element = element
        .h(px(size.height()))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Medium))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.5));
    let element = match size {
        Size::Sm => element.px_2p5().gap_1p5(),
        Size::Md => element.px_3().gap_1p5(),
        Size::Lg => element.px_4().gap_2(),
    };
    match variant {
        Variant::Default => element
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .text_color(|| theme().foreground)
            .hover(|s| s.bg(|| theme().muted))
            .active(move |s| s.bg(|| theme().border).scale(scale)),
        Variant::Primary => element
            .bg(|| theme().primary)
            .text_color(|| theme().primary_foreground)
            .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
            .active(move |s| s.bg(|| tokens::ink(Ink::PrimaryHover)).scale(scale)),
        Variant::Danger => element
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .text_color(|| theme().destructive)
            .hover(|s| s.bg(|| theme().destructive.opacity(0.08)))
            .active(move |s| s.bg(|| theme().destructive.opacity(0.14)).scale(scale)),
    }
}

fn label_text(content: impl IntoReactive<SharedString>, variant: Variant, size: Size) -> Text {
    let content = label(content, size.step()).number_of_lines(1);
    if variant == Variant::Primary { content.font_weight(FontWeight::SEMIBOLD) } else { content }
}

pub fn button(variant: Variant, size: Size, content: impl IntoReactive<SharedString>) -> ButtonElement {
    dressed(nsh_base::button(), variant, size).child(label_text(content, variant, size))
}

pub fn icon_text_button(
    variant: Variant,
    size: Size,
    glyph: Icon,
    content: impl IntoReactive<SharedString>,
) -> ButtonElement {
    dressed(nsh_base::button(), variant, size).child(icon(glyph, size.icon())).child(label_text(content, variant, size))
}

/// An icon-only button: a rounded square, 34pt on a computer and 40pt on a phone.
fn square(element: ButtonElement) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = tokens::control();
    element
        .size(px(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Medium))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .active(move |s| s.scale(scale))
}

/// A row that is pressed: a glyph on a tile, two lines beside it, and what `end` puts last.
pub fn tile_row<M>(
    glyph: Icon,
    name: impl IntoReactive<SharedString>,
    under: impl IntoChild<M>,
    end: impl IntoElement,
) -> ButtonElement {
    nsh_base::button()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_2p5()
        .p_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .child(
            view()
                .size(px(30.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(|| tokens::corner(Corner::Small))
                .bg(|| theme().muted)
                .text_color(|| theme().muted_foreground)
                .child(icon(glyph, 16.0)),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(label(name, Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1))
                .child(under),
        )
        .child(end)
}

/// What a button with no words on it is for, shown under it on a computer while the pointer
/// rests there: a glyph alone is a guess. It is a child of its button, and takes no room in it.
fn hint(name: impl IntoReactive<SharedString>) -> impl IntoElement {
    hint_on(name, Placement::Bottom)
}

/// The same, on the side `on`: over a button at the foot of the window, where under it is
/// out of the window.
fn hint_on(name: impl IntoReactive<SharedString>, on: Placement) -> impl IntoElement {
    let says = view()
        .px_2()
        .py_1()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().foreground)
        .shadow_lg()
        .child(label(name, Type::Meta).number_of_lines(1).text_color(|| theme().background));
    nsh_base::tooltip().placement(on).offset(px(6.0)).child(says)
}

/// A quiet icon-only button. `name` is what a screen reader says, and what shows over it
/// while the pointer rests on it.
pub fn icon_button(glyph: Icon, name: &'static str) -> ButtonElement {
    square(nsh_base::button())
        .accessibility_label(name)
        .child(hint(name))
        .text_color(|| theme().muted_foreground)
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .child(icon(glyph, 18.0))
}

/// A smaller quiet icon button, for a bar or the end of a row, where a full control would crowd.
/// `name` is what a screen reader says, and what shows under it while the pointer rests on it:
/// a bar's buttons stand at the top of the window.
pub fn small_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    small_button(name, Placement::Bottom).child(icon(glyph, 16.0))
}

/// A bar's small icon button that goes somewhere, back or forward: dimmed, and not pressed,
/// while `open` says there is nowhere to go.
pub fn way_button(glyph: Icon, name: &'static str, open: impl Fn() -> bool + 'static) -> ButtonElement {
    small_button(move || name.into(), Placement::Bottom)
        .disabled(move || !open())
        .disabled_style(|s| s.opacity(0.4))
        .child(icon(glyph, 16.0))
}

/// The same at the foot of a list, where what it says shows over it.
pub fn foot_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    small_button(name, Placement::Top).child(icon(glyph, 16.0))
}

/// How the updates an [`update_button`] brings stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Updates {
    /// None is known of: pressed, it looks, and brings any it finds.
    Unheard,
    /// Some are waiting: pressed, it brings them.
    Waiting,
    /// It is looking, or bringing them, now.
    Busy,
}

/// The button at the foot of a list that looks for updates and brings them in one press. It
/// turns while it does, and has a dot while some are waiting.
pub fn update_button(stands: impl Fn() -> Updates + Copy + 'static, on_press: impl Fn() + 'static) -> ButtonElement {
    let name = move || {
        SharedString::from(match stands() {
            Updates::Unheard => "Check for updates",
            Updates::Waiting => "Install updates",
            Updates::Busy => "Updating\u{2026}",
        })
    };
    let busy = move || stands() == Updates::Busy;
    let turning = when(busy, || {
        let turn = motion();
        let _ = turn.play(MotionPreset::Spin);
        view().bind_motion(&turn).size(px(16.0)).child(icon(Icon::Arc, 16.0))
    });
    let dot = view()
        .absolute()
        .top(px(5.0))
        .right(px(5.0))
        .size(px(6.0))
        .rounded_full()
        .bg(|| tokens::ink(Ink::Live))
        .style_when(move || stands() != Updates::Waiting, |s| s.hidden());
    small_button(name, Placement::Top)
        .relative()
        .disabled(busy)
        .on_press(on_press)
        .child(turning)
        .child(when(move || !busy(), || icon(Icon::Refresh, 16.0)))
        .child(dot)
}

/// What a small icon button is made of, but its glyph: its hint shows on the side `hint`.
fn small_button(name: impl Fn() -> SharedString + Copy + 'static, hint: Placement) -> ButtonElement {
    let scale = motion::press_scale(true);
    nsh_base::button()
        .size(px(28.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .active(move |s| s.bg(|| theme().border).scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(hint_on(name, hint))
}

/// The Line's own button: ink when it can act, muted when it cannot. `name` is what a screen
/// reader says, and follows the glyph.
pub fn commit_icon_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> &'static str + 'static,
) -> ButtonElement {
    square(nsh_base::button())
        .accessibility_label(move || Some(SharedString::from(name())))
        .bg(|| theme().primary)
        .text_color(|| theme().primary_foreground)
        .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
        .disabled_style(|s| s.bg(|| theme().muted).text_color(|| theme().muted_foreground))
        .child(icon_of(glyph, 18.0))
}
