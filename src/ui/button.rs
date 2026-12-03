use std::rc::Rc;

use nsh_base::{ButtonElement, MenuButtonItem, theme};
use nsh_core::{
    element::{IntoChild, StyleRefinement, header::HeaderItem},
    prelude::*,
};

use super::{
    icons::{Icon, icon, icon_of},
    motion,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Default,
    Primary,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Sm,
    Md,
}

impl Size {
    pub(super) fn height(self) -> f32 {
        if !is_desktop() {
            return tokens::touch_target();
        }
        match (self, tokens::fingers()) {
            (Size::Sm, false) => 30.0,
            (Size::Sm, true) => 34.0,
            (Size::Md, false) => 34.0,
            (Size::Md, true) => 40.0,
        }
    }

    fn icon(self) -> f32 {
        match self {
            Size::Sm => 14.0,
            Size::Md => 16.0,
        }
    }
}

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
    let element = if is_desktop() { element } else { element.min_w(px(tokens::touch_target())) };
    let element = match size {
        Size::Sm => element.px_2p5().gap_1p5(),
        Size::Md => element.px_3().gap_1p5(),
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

fn label_text(content: impl IntoReactive<SharedString>, variant: Variant) -> Text {
    let content = label(content, Type::Step).number_of_lines(1);
    if variant == Variant::Primary { content.font_weight(STRONG) } else { content }
}

pub fn button(variant: Variant, size: Size, content: impl IntoReactive<SharedString>) -> ButtonElement {
    dressed(nsh_base::button(), variant, size).child(label_text(content, variant))
}

pub fn icon_text_button(
    variant: Variant,
    size: Size,
    glyph: Icon,
    content: impl IntoReactive<SharedString>,
) -> ButtonElement {
    dressed(nsh_base::button(), variant, size).child(icon(glyph, size.icon())).child(label_text(content, variant))
}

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

pub fn glyph_tile(glyph: Icon) -> View {
    view()
        .size(px(TILE))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().muted_foreground)
        .child(icon(glyph, 16.0))
}

pub const TILE: f32 = 30.0;

pub fn tile_row<M>(
    lead: impl IntoElement,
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
        .child(lead)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
                .child(under),
        )
        .child(end)
}

fn hint(name: impl IntoReactive<SharedString>) -> impl IntoElement {
    hint_on(name, Placement::Bottom)
}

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

pub fn icon_button(glyph: Icon, name: &'static str) -> ButtonElement {
    square(nsh_base::button())
        .accessibility_label(name)
        .child(hint(name))
        .text_color(|| theme().muted_foreground)
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .child(icon(glyph, 18.0))
}

pub fn icon_button_of(
    glyph: impl Fn() -> Icon + Copy + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    square(nsh_base::button())
        .accessibility_label(move || Some(name()))
        .child(hint(name))
        .text_color(|| theme().muted_foreground)
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .child(icon_of(glyph, 18.0))
}

pub fn small_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    small_button(name, Placement::Bottom).child(icon(glyph, 16.0))
}

pub fn small_icon_button_of(
    glyph: impl Fn() -> Icon + Copy + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    small_button(name, Placement::Bottom).child(icon_of(glyph, 16.0))
}

pub fn waiting_icon_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    waits: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let dot = || {
        view()
            .absolute()
            .top(px(4.0))
            .right(px(4.0))
            .size(px(8.0))
            .rounded_full()
            .border_2()
            .border_color(|| theme().background)
            .bg(|| tokens::ink(Ink::Attention))
    };
    small_button(name, Placement::Bottom).child(icon(glyph, 16.0)).child(when(waits, dot))
}

pub fn way_button(glyph: Icon, name: &'static str, open: impl Fn() -> bool + 'static) -> ButtonElement {
    small_button(move || name.into(), Placement::Bottom)
        .disabled(move || !open())
        .disabled_style(|s| s.opacity(0.4))
        .child(icon(glyph, 16.0))
}

pub fn foot_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    small_button(name, Placement::Top).child(icon(glyph, 16.0))
}

pub fn corner_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    corner_icon_button_of(move || glyph, name)
}

pub fn corner_icon_button_of(
    glyph: impl Fn() -> Icon + Copy + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = if tokens::fingers() { 24.0 } else { 20.0 };
    let reach = if tokens::fingers() { tokens::touch_target() - side } else { 0.0 };
    nsh_base::button()
        .size(px(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_color(|| theme().muted_foreground)
        .hit_slop(EdgeInsets { top: px(reach), right: px(reach), bottom: px(0.0), left: px(0.0) })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .active(move |s| s.bg(|| theme().border).scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(hint_on(name, Placement::Top))
        .child(icon_of(glyph, if tokens::fingers() { 14.0 } else { 12.0 }))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Updates {
    Unheard,
    Waiting,
    Busy(Updating),
}

/// An update under way, as the foot of the list shows it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Updating {
    /// What it does: "Updating Claude Code", "Checking for updates".
    pub doing: SharedString,
    /// How much of it is done, from 0 to 1, once that is known.
    pub share: Option<f32>,
    /// How far it has come, as "46%", or how much has come while its size is not known.
    pub said: SharedString,
}

/// Where the agents' updates stand at the foot of the list: a button that looks for them, one
/// named Update that installs those waiting, or, while they come, what is updating and a bar that
/// fills as it does.
pub fn update_button(stands: impl Fn() -> Updates + 'static, on_press: impl Fn() + Copy + 'static) -> View {
    let stands = computed(stands);
    let updating =
        move || stands.with(|stands| if let Updates::Busy(updating) = stands { Some(updating.clone()) } else { None });
    let look = when(
        move || stands.with(|stands| *stands == Updates::Unheard),
        move || {
            small_button(|| "Check for updates".into(), Placement::Top)
                .on_press(on_press)
                .child(icon(Icon::Refresh, 16.0))
        },
    );
    let install = when(
        move || stands.with(|stands| *stands == Updates::Waiting),
        move || {
            let scale = motion::press_scale(true);
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(tokens::small()))
                .px_2()
                .rounded(|| tokens::corner(Corner::Small))
                .text_color(|| theme().foreground)
                .transition_all()
                .duration(motion::INSTANT)
                .hover(|s| s.bg(|| theme().muted))
                .active(move |s| s.bg(|| theme().border).scale(scale))
                .focus_visible(focus_ring)
                .accessibility_label(|| Some(SharedString::from("Install updates")))
                .on_press(on_press)
                .child(icon(Icon::Refresh, 14.0))
                .child(label("Update", Type::Meta).font_weight(STRONG))
        },
    );
    let busy = when(move || updating().is_some(), move || update_progress(move || updating().unwrap_or_default()));
    view().flex_1().flex_row().items_center().justify_end().min_w(px(0.0)).child(look).child(install).child(busy)
}

/// An update under way: what it does and how much has come, over a bar that fills as it comes,
/// or glows while how much is not known.
fn update_progress(updating: impl Fn() -> Updating + Copy + 'static) -> View {
    let share = move || updating().share;
    let filled = when(
        move || share().is_some(),
        move || {
            view()
                .h_full()
                .rounded_full()
                .bg(|| tokens::ink(Ink::Live))
                .transition_all()
                .duration(motion::BASE)
                .style_with(move |s| s.w(relative(share().unwrap_or_default().max(0.02))))
        },
    );
    let glowing = when(
        move || share().is_none(),
        || {
            let glow = motion();
            if !reduce_motion() {
                let _ = glow.play(motion::glows());
            }
            view().w_full().h_full().rounded_full().bg(|| tokens::ink(Ink::Live)).bind_motion(&glow)
        },
    );
    let said = move || updating().said;
    let line = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(label(move || updating().doing, Type::Micro).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(label(said, Type::Micro).number_of_lines(1).tabular_nums().text_color(|| theme().muted_foreground));
    let bar =
        view().h(px(3.0)).w_full().rounded_full().overflow_hidden().bg(|| theme().muted).child(filled).child(glowing);
    view()
        .flex_1()
        .min_w(px(0.0))
        .max_w(px(220.0))
        .gap_1()
        .px_1()
        .accessible(true)
        .role(AccessibilityRole::Progressbar)
        .label(move || {
            let (doing, said) = (updating().doing, updating().said);
            SharedString::from(if said.is_empty() { doing.to_string() } else { format!("{doing}, {said}") })
        })
        .test_id("updating")
        .child(line)
        .child(bar)
}

const MESSAGE_ACT: f32 = 26.0;

fn told(name: &'static str, about: Option<&'static str>) -> impl IntoElement {
    let says = view()
        .max_w(px(260.0))
        .px_2p5()
        .py_1p5()
        .gap_0p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().foreground)
        .shadow_lg()
        .child(label(name, Type::Step).font_weight(FontWeight::MEDIUM).text_color(|| theme().background))
        .child(
            about.map(|about| label(about, Type::Meta).text_pretty().text_color(|| theme().background.opacity(0.68))),
        );
    nsh_base::tooltip().placement(Placement::Top).offset(px(6.0)).child(says)
}

pub fn message_act(
    glyph: impl Fn() -> Icon + 'static,
    name: &'static str,
    about: Option<&'static str>,
) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = if tokens::fingers() { tokens::small() } else { MESSAGE_ACT };
    nsh_base::button()
        .size(px(side))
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
        .accessibility_label(name)
        .child(told(name, about))
        .child(icon_of(glyph, 15.0))
}

fn small_button(name: impl Fn() -> SharedString + Copy + 'static, hint: Placement) -> ButtonElement {
    let scale = motion::press_scale(true);
    nsh_base::button()
        .size(px(tokens::small()))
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

pub fn commit_icon_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> &'static str + 'static,
) -> ButtonElement {
    let side = if tokens::fingers() { tokens::control() } else { LINE_BUTTON };
    square(nsh_base::button())
        .size(px(side))
        .rounded(move || px(side / 2.0))
        .accessibility_label(move || Some(SharedString::from(name())))
        .bg(|| theme().primary)
        .text_color(|| theme().primary_foreground)
        .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
        .disabled_style(|s| s.bg(|| theme().muted).text_color(|| theme().muted_foreground))
        .child(icon_of(glyph, 16.0))
}

/// A tool that opens a panel and puts it away (the terminal, the simulator), drawn where its
/// panel comes from: in the window's bar, as the bar's other buttons are, filled while its panel
/// is open; in the Line, its bare glyph in a round button as large as its commit button, turning
/// to a chevron that puts the panel away.
pub fn tool_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    if tokens::panels_hang() {
        return small_icon_button(glyph, name)
            .style_when(open, |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
            .selected(open);
    }
    let side = if tokens::fingers() { tokens::control() } else { LINE_BUTTON };
    let glyph = computed(move || if open() { away_glyph() } else { glyph });
    let face = dynamic(move || {
        let now = glyph.get();
        untracked(|| {
            let swap = motion().entering(motion::glyph_swaps());
            view().bind_motion(&swap).child(icon(now, 16.0))
        })
    });
    square(nsh_base::button())
        .size(px(side))
        .rounded(move || px(side / 2.0))
        .text_color(|| theme().muted_foreground)
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .style_when(open, |s| s.text_color(|| theme().foreground))
        .selected(open)
        .accessibility_label(move || Some(name()))
        .child(hint_on(name, Placement::Top))
        .child(face)
}

/// The glyph that puts a panel away, pointing back to its tool.
pub fn away_glyph() -> Icon {
    if tokens::panels_hang() { Icon::ChevronUp } else { Icon::ChevronDown }
}

pub const LINE_BUTTON: f32 = 28.0;

/// Status dot shown on a capsule [`BarButton`] when something needs attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    Attention,
    Danger,
}

/// A button of the bar the system draws over a page on a phone. iOS draws
/// it as its own, with an SF Symbol; where it does not (Android, headless
/// runs), it is Gannet's, pressing the same.
#[derive(Clone)]
pub struct BarButton {
    key: &'static str,
    icon: Icon,
    symbol: &'static str,
    name: Rc<dyn Fn() -> SharedString>,
    press: Rc<dyn Fn()>,
    shown: Option<Holds>,
    waits: Option<(Holds, &'static str)>,
    dot: Option<Rc<dyn Fn() -> Option<Dot>>>,
    open: Option<(Holds, &'static str)>,
}

type Holds = Rc<dyn Fn() -> bool>;

impl BarButton {
    pub fn new(
        key: &'static str,
        icon: Icon,
        symbol: &'static str,
        name: impl Fn() -> SharedString + 'static,
        press: impl Fn() + 'static,
    ) -> Self {
        Self {
            key,
            icon,
            symbol,
            name: Rc::new(name),
            press: Rc::new(press),
            shown: None,
            waits: None,
            dot: None,
            open: None,
        }
    }

    pub fn shown_when(self, shown: impl Fn() -> bool + 'static) -> Self {
        Self { shown: Some(Rc::new(shown)), ..self }
    }

    /// While `waits`, Gannet's button wears a dot and iOS's shows `symbol`.
    pub fn waiting(self, waits: impl Fn() -> bool + 'static, symbol: &'static str) -> Self {
        Self { waits: Some((Rc::new(waits), symbol)), ..self }
    }

    /// When `dot` returns a tone, Gannet's capsule button wears a status dot in that tone.
    pub fn dot_when(self, dot: impl Fn() -> Option<Dot> + 'static) -> Self {
        Self { dot: Some(Rc::new(dot)), ..self }
    }

    /// A tool's button: while `open`, the panel it opens is, Gannet's button is filled as
    /// [`tool_button`]'s, and iOS's shows `symbol`.
    pub fn open_while(self, open: impl Fn() -> bool + 'static, symbol: &'static str) -> Self {
        Self { open: Some((Rc::new(open), symbol)), ..self }
    }

    /// The SF Symbol it shows now.
    pub(super) fn symbol(&self) -> &'static str {
        match (&self.waits, &self.open) {
            (Some((waits, symbol)), _) if waits() => symbol,
            (_, Some((open, symbol))) if open() => symbol,
            _ => self.symbol,
        }
    }

    /// The system's button, while it is shown.
    pub(super) fn item(&self) -> Option<HeaderItem> {
        if !self.shown.as_ref().is_none_or(|shown| shown()) {
            return None;
        }
        let press = self.press.clone();
        Some(HeaderItem::symbol(self.symbol()).key(self.key).label((self.name)().as_str()).on_press(move || press()))
    }

    /// Gannet's, while it is shown.
    pub(super) fn drawn(self) -> impl IntoElement {
        let shown = copied(self.shown.clone().unwrap_or_else(|| Rc::new(|| true)));
        when(shown, move || {
            let (name, press) = (copied(self.name.clone()), self.press.clone());
            let button = match (&self.waits, &self.open) {
                (Some((waits, _)), _) => waiting_icon_button(self.icon, name, copied(waits.clone())),
                (None, Some((open, _))) => tool_button(self.icon, name, copied(open.clone())),
                (None, None) => small_icon_button(self.icon, name),
            };
            button.test_id(self.key).on_press(move || press())
        })
    }

    /// Drawn as a round touch target inside a floating bottom [`capsule`].
    fn in_capsule(self) -> impl IntoElement {
        let shown = copied(self.shown.clone().unwrap_or_else(|| Rc::new(|| true)));
        when(shown, move || {
            let scale = motion::press_scale(true);
            let (name, press) = (copied(self.name.clone()), self.press.clone());
            let waits = self.waits.as_ref().map(|(waits, _)| copied(waits.clone()));
            let custom_dot = self.dot.as_ref().map(|dot| copied(dot.clone()));
            let open = self.open.as_ref().map(|(open, _)| copied(open.clone()));
            let dot_view = |tone: Box<dyn Fn() -> Dot>| {
                view()
                    .absolute()
                    .top(px(6.0))
                    .right(px(8.0))
                    .size(px(8.0))
                    .rounded_full()
                    .border_2()
                    .border_color(|| theme().background)
                    .bg(move || match tone() {
                        Dot::Attention => tokens::ink(Ink::Attention),
                        Dot::Danger => theme().destructive,
                    })
            };
            let mut button = nsh_base::button()
                .h(px(tokens::control()))
                .w(px(44.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_color(|| theme().foreground)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted))
                .active(move |s| s.bg(|| theme().border).scale(scale))
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(name()))
                .test_id(self.key)
                .on_press(move || press())
                .child(hint_on(name, Placement::Top))
                .child(icon(self.icon, 18.0));
            if let Some(open) = open {
                button = button.style_when(open, |s| s.bg(|| theme().muted)).selected(open);
            }
            if let Some(waits) = waits {
                button = button.child(when(waits, move || dot_view(Box::new(|| Dot::Attention))));
            } else if let Some(dot) = custom_dot {
                button = button.child(when(
                    move || dot().is_some(),
                    move || dot_view(Box::new(move || dot().unwrap_or(Dot::Attention))),
                ));
            }
            button
        })
    }
}

fn frosted(pill: View) -> View {
    if os() == nsh_core::platform::Os::Ios {
        pill.glass_effect(nsh_core::GlassEffect::Regular)
    } else {
        pill.border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card.opacity(0.92))
            .backdrop_blur(px(16.0))
            .shadow_sm()
    }
}

/// Bar buttons Gannet draws, gathered in one floating capsule at the bottom of the list: of glass
/// on iOS, of the card surface frosted elsewhere.
pub fn capsule(buttons: impl IntoIterator<Item = BarButton>) -> View {
    let gathered = view().flex_row().items_center().gap_0p5().p_1().flex_shrink_0().rounded_full();
    frosted(buttons.into_iter().fold(gathered, |row, button| row.child(button.in_capsule())))
}

/// A standalone round action beside a bottom [`capsule`] (e.g. New session in a sidebar), of the
/// same glass or frosted surface.
pub fn capsule_button(button: BarButton) -> impl IntoElement {
    let shown = copied(button.shown.clone().unwrap_or_else(|| Rc::new(|| true)));
    when(shown, move || {
        let scale = motion::press_scale(true);
        let (name, press) = (copied(button.name.clone()), button.press.clone());
        let side = tokens::control() + 8.0;
        let trigger = nsh_base::button()
            .size(px(side))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(|| theme().foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted))
            .active(move |s| s.bg(|| theme().border).scale(scale))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(name()))
            .test_id(button.key)
            .on_press(move || press())
            .child(hint_on(name, Placement::Top))
            .child(icon(button.icon, 18.0));
        frosted(view().flex_shrink_0().rounded_full().child(trigger))
    })
}

fn copied<R: 'static>(f: Rc<dyn Fn() -> R>) -> impl Fn() -> R + Copy + 'static {
    let kept = stored(f);
    move || {
        let f = kept.with(|f| f.clone());
        f()
    }
}

/// `content` opens the system's own menu of `items` when pressed (phones
/// and tablets); the chosen item's id goes to `on_select`. The system's
/// button covers the content and is what screen readers find, as `name`.
pub fn system_menu<M>(
    name: impl Fn() -> SharedString + 'static,
    items: impl Fn() -> Vec<MenuButtonItem> + 'static,
    on_select: impl Fn(&str) + 'static,
    content: impl IntoChild<M>,
) -> impl IntoElement {
    nsh_base::menu_button()
        .items(items)
        .accessibility_label(move || Some(name()))
        .on_select(move |id: &SharedString| on_select(id))
        .child(view().accessibility_elements_hidden(true).child(content))
}

#[cfg(test)]
mod target_tests {
    use super::*;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn Actions() -> impl IntoElement {
        view()
            .items_start()
            .child(button(Variant::Primary, Size::Sm, "OK").test_id("ok"))
            .child(button(Variant::Default, Size::Md, "No").test_id("no"))
    }

    #[test]
    fn phone_action_targets_fit_both_platforms() {
        for (os, minimum) in [(Os::Ios, 44.0), (Os::Android, 48.0)] {
            let mut config = EngineConfig::new(Root::of::<Actions>());
            config.environment.os = os;
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:ok").unwrap();
            for id in ["id:ok", "id:no"] {
                let size = app.screen().layout(id).unwrap().unwrap().bounds.size;
                assert!(size.width.0 >= minimum && size.height.0 >= minimum, "{os:?} {id}: {size:?}");
            }
        }
    }
}
