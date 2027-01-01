use crate::i18n::{Tr, tr, tr_args};
use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, MenuButtonItem, theme};
use nsh_core::{
    element::{IntoChild, StyleRefinement},
    prelude::*,
};

use super::{
    icons::{Emblem, Icon, ProviderLogo, character, icon, icon_of, icon_of_sized, logo_tile},
    motion,
    text::{STRONG, Type, label, mono},
    tokens::{self, Corner, Ink, TILE},
};
use crate::keybindings::{ActionId, current_keybindings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Default,
    Soft,
    Primary,
    Ghost,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Xs,
    Sm,
    Md,
}

impl Size {
    pub(crate) fn height(self) -> f32 {
        if !is_desktop() {
            return match self {
                Size::Xs => 28.0,
                Size::Sm => 32.0,
                Size::Md => 40.0,
            };
        }
        match (self, room::fingers()) {
            (Size::Xs, false) => 24.0,
            (Size::Xs, true) => 28.0,
            (Size::Sm, false) => 30.0,
            (Size::Sm, true) => 34.0,
            (Size::Md, false) => 34.0,
            (Size::Md, true) => 40.0,
        }
    }

    fn icon(self) -> f32 {
        match self {
            Size::Xs => 12.0,
            Size::Sm => 14.0,
            Size::Md => 16.0,
        }
    }

    /// What is between its icon, its words and what goes beside them.
    fn gap(self) -> f32 {
        match self {
            Size::Xs => 4.0,
            Size::Sm | Size::Md => 6.0,
        }
    }

    pub(super) fn corner(self) -> Corner {
        match self {
            Size::Xs => Corner::Small,
            Size::Sm | Size::Md => Corner::Medium,
        }
    }

    pub(super) fn text(self) -> Type {
        match self {
            Size::Xs => Type::Meta,
            Size::Sm | Size::Md => Type::Step,
        }
    }
}

pub(crate) fn focus_ring(s: StyleRefinement) -> StyleRefinement {
    s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(2.0))
}

/// High-visibility `Ink::Live` focus outline shown on filled primary buttons focused by spatial
/// multi-zone Navigate mode.
pub(crate) fn nav_focus_ring(s: StyleRefinement) -> StyleRefinement {
    s.outline(px(2.0)).outline_color(|| tokens::ink(Ink::Live)).outline_offset(px(2.0))
}

/// High-visibility inset `Ink::Live` ring and wash for chips, icon buttons, tabs, and non-primary
/// controls focused by spatial multi-zone Navigate mode. Drawn inside the control's bounds so
/// `overflow_hidden` parents and horizontal scroll strips never clip the focus indicator.
pub(crate) fn nav_focus_surface(s: StyleRefinement) -> StyleRefinement {
    s.bg(|| tokens::ink(Ink::LiveWash))
        .text_color(crate::ui::paint::FOREGROUND)
        .outline(px(2.0))
        .outline_color(|| tokens::ink(Ink::Live))
        .outline_offset(px(-2.0))
}

/// Extension helpers for wiring desktop interactive controls into generalized spatial Navigate
/// mode with automatic layout-bounds measurement, scroll-into-view, and focus highlight.
pub(crate) trait NavFocusable: Sized {
    /// Registers this control in spatial Navigate mode using the nearest enclosing
    /// [`crate::keybindings::FocusScope`] (falling back to `fallback_zone`), tracking live layout
    /// bounds and scrolling into view on focus.
    fn nav_focus_scoped(
        self,
        fallback_zone: crate::keybindings::NavZone,
        row: u8,
        order: u16,
        preferred: bool,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self {
        self.nav_focus_scoped_when(fallback_zone, row, order, preferred, || true, on_activate)
    }

    /// Same as [`Self::nav_focus_scoped`], gated by `enabled()` (combined with any enclosing
    /// scope's enabled gate).
    fn nav_focus_scoped_when(
        self,
        fallback_zone: crate::keybindings::NavZone,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: impl Fn() -> bool + 'static,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self;

    /// Same as [`Self::nav_focus_scoped_when`], drawing an outer `Ink::Live` ring suited to
    /// filled primary buttons (such as Send/Stop or Merge).
    fn nav_focus_ring_scoped_when(
        self,
        fallback_zone: crate::keybindings::NavZone,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: impl Fn() -> bool + 'static,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self;

    /// Registers this control only when rendered inside an enclosing trapping
    /// [`crate::keybindings::FocusScope`] (such as Settings, popovers, or modal dialogs),
    /// leaving standalone/overlay uses (like Command Palette) untouched.
    fn nav_focus_in_trap(self, row: u8, order: u16, preferred: bool, on_activate: impl Fn() -> bool + 'static) -> Self {
        self.nav_focus_in_trap_when(row, order, preferred, || true, on_activate)
    }

    /// Same as [`Self::nav_focus_in_trap`], additionally gated by `enabled()`.
    fn nav_focus_in_trap_when(
        self,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: impl Fn() -> bool + 'static,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self {
        if let Some(scope) = crate::keybindings::current_focus_scope().filter(|s| s.trap) {
            self.nav_focus_scoped_when(scope.zone, row, order, preferred, enabled, on_activate)
        } else {
            self
        }
    }

    /// Same as [`Self::nav_focus_in_trap_when`], drawing an outer `Ink::Live` focus ring
    /// suited to toggle switches and filled primary buttons.
    fn nav_focus_ring_in_trap_when(
        self,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: impl Fn() -> bool + 'static,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self {
        if let Some(scope) = crate::keybindings::current_focus_scope().filter(|s| s.trap) {
            self.nav_focus_ring_scoped_when(scope.zone, row, order, preferred, enabled, on_activate)
        } else {
            self
        }
    }

    /// Registers this control when rendered inside any enclosing
    /// [`crate::keybindings::FocusScope`] (trapping modals, Stage surfaces, or scoped panes),
    /// while leaving unscoped surfaces (like Command Palette) untouched.
    fn nav_focus_in_scope(
        self,
        row: u8,
        order: u16,
        preferred: bool,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self {
        self.nav_focus_in_scope_when(row, order, preferred, || true, on_activate)
    }

    /// Same as [`Self::nav_focus_in_scope`], additionally gated by `enabled()`.
    fn nav_focus_in_scope_when(
        self,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: impl Fn() -> bool + 'static,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self {
        if let Some(scope) = crate::keybindings::current_focus_scope() {
            self.nav_focus_scoped_when(scope.zone, row, order, preferred, enabled, on_activate)
        } else {
            self
        }
    }

    /// Same as [`Self::nav_focus_in_scope`], drawing an outer `Ink::Live` focus ring suited to
    /// toggle switches and filled primary buttons.
    fn nav_focus_ring_in_scope(
        self,
        row: u8,
        order: u16,
        preferred: bool,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self {
        self.nav_focus_ring_in_scope_when(row, order, preferred, || true, on_activate)
    }

    /// Same as [`Self::nav_focus_in_scope_when`], drawing an outer `Ink::Live` focus ring
    /// suited to toggle switches and filled primary buttons.
    fn nav_focus_ring_in_scope_when(
        self,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: impl Fn() -> bool + 'static,
        on_activate: impl Fn() -> bool + 'static,
    ) -> Self {
        if let Some(scope) = crate::keybindings::current_focus_scope() {
            self.nav_focus_ring_scoped_when(scope.zone, row, order, preferred, enabled, on_activate)
        } else {
            self
        }
    }
}

trait NavFocusDyn: Sized {
    #[allow(clippy::too_many_arguments)]
    fn nav_focus_scoped_when_dyn(
        self,
        fallback_zone: crate::keybindings::NavZone,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: Box<dyn Fn() -> bool>,
        on_activate: Rc<dyn Fn() -> bool>,
    ) -> Self;

    #[allow(clippy::too_many_arguments)]
    fn nav_focus_ring_scoped_when_dyn(
        self,
        fallback_zone: crate::keybindings::NavZone,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: Box<dyn Fn() -> bool>,
        on_activate: Rc<dyn Fn() -> bool>,
    ) -> Self;
}

macro_rules! impl_nav_focus_dyn_method {
    ($name:ident, $style:ident) => {
        fn $name(
            self,
            fallback_zone: crate::keybindings::NavZone,
            row: u8,
            order: u16,
            preferred: bool,
            enabled: Box<dyn Fn() -> bool>,
            on_activate: Rc<dyn Fn() -> bool>,
        ) -> Self {
            if !is_desktop() {
                return self;
            }
            let Some(kb) = current_keybindings() else {
                return self;
            };
            let el = element_ref();
            let handle = kb.nav().register_focus_scoped_when(
                fallback_zone,
                row,
                order,
                preferred,
                Some(el),
                enabled,
                on_activate,
            );
            handle.measure_now();
            self.element_ref(&el)
                .on_layout(move |_: &Bounds<Points>| handle.measure_now())
                .style_when(move || handle.is_focused(), $style)
        }
    };
}

macro_rules! impl_nav_focusable {
    ($($elem:ty),+ $(,)?) => {
        $(
            impl NavFocusDyn for $elem {
                impl_nav_focus_dyn_method!(nav_focus_scoped_when_dyn, nav_focus_surface);
                impl_nav_focus_dyn_method!(nav_focus_ring_scoped_when_dyn, nav_focus_ring);
            }

            impl NavFocusable for $elem {
                fn nav_focus_scoped_when(
                    self,
                    fallback_zone: crate::keybindings::NavZone,
                    row: u8,
                    order: u16,
                    preferred: bool,
                    enabled: impl Fn() -> bool + 'static,
                    on_activate: impl Fn() -> bool + 'static,
                ) -> Self {
                    self.nav_focus_scoped_when_dyn(
                        fallback_zone,
                        row,
                        order,
                        preferred,
                        Box::new(enabled),
                        Rc::new(on_activate),
                    )
                }

                fn nav_focus_ring_scoped_when(
                    self,
                    fallback_zone: crate::keybindings::NavZone,
                    row: u8,
                    order: u16,
                    preferred: bool,
                    enabled: impl Fn() -> bool + 'static,
                    on_activate: impl Fn() -> bool + 'static,
                ) -> Self {
                    self.nav_focus_ring_scoped_when_dyn(
                        fallback_zone,
                        row,
                        order,
                        preferred,
                        Box::new(enabled),
                        Rc::new(on_activate),
                    )
                }
            }
        )+
    };
}

impl_nav_focusable!(
    ButtonElement,
    nsh_base::TabElement,
    nsh_base::SwitchElement,
    nsh_base::CheckboxElement,
    nsh_base::LinkElement,
);

pub(super) fn mobile_hit_slop(height: f32, target: f32) -> EdgeInsets {
    let reach = ((target - height) / 2.0).max(0.0);
    EdgeInsets { top: px(reach), right: px(4.0), bottom: px(reach), left: px(4.0) }
}

fn square_hit_slop(side: f32) -> EdgeInsets {
    if is_desktop() {
        return EdgeInsets::all(px(0.0));
    }
    let reach = ((room::touch_target() - side) / 2.0).max(0.0);
    EdgeInsets::all(px(reach))
}

/// Base interactive surface primitive for custom screen controls (rows, tabs, headers, triggers)
/// with standard keyboard focus ring and disabled opacity.
pub fn pressable() -> ButtonElement {
    nsh_base::button().focus_visible(focus_ring).disabled_style(|s| s.opacity(0.5))
}

/// Shared [`Size`] button geometry, mobile hit-slop, instant transition, focus ring, and disabled
/// state for app controls whose surface or icons switch reactively across states.
pub(super) fn sized_button(size: Size) -> ButtonElement {
    let height = size.height();
    let element = nsh_base::button()
        .min_h(px(height))
        .max_w(relative(1.0))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(move || tokens::corner(size.corner()))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.5));
    let element = if is_desktop() {
        element
    } else {
        let target = room::touch_target();
        element.min_w(px(target)).hit_slop(mobile_hit_slop(height, target))
    };
    let element = element.gap(px(size.gap()));
    match size {
        Size::Xs => element.px_2p5(),
        Size::Sm => element.px_3(),
        Size::Md => element.px_3p5(),
    }
}

fn dressed(variant: Variant, size: Size) -> ButtonElement {
    let scale = motion::press_scale(false);
    let element = sized_button(size);
    match variant {
        Variant::Default => element
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
            .text_color(crate::ui::paint::FOREGROUND)
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale)),
        Variant::Soft => element
            .bg(|| theme().muted.opacity(0.65))
            .text_color(crate::ui::paint::FOREGROUND)
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale)),
        Variant::Primary => element
            .bg(crate::ui::paint::PRIMARY)
            .text_color(crate::ui::paint::PRIMARY_FG)
            .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
            .active(move |s| s.bg(|| tokens::ink(Ink::PrimaryHover)).scale(scale)),
        Variant::Ghost => element
            .text_color(crate::ui::paint::MUTED_FG)
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .active(move |s| s.bg(crate::ui::paint::BORDER).text_color(crate::ui::paint::FOREGROUND).scale(scale)),
        Variant::Danger => element
            .border_1()
            .border_color(|| theme().destructive.opacity(0.28))
            .bg(|| theme().destructive.opacity(0.05))
            .text_color(crate::ui::paint::DESTRUCTIVE)
            .hover(|s| s.bg(|| theme().destructive.opacity(0.11)).border_color(|| theme().destructive.opacity(0.45)))
            .active(move |s| s.bg(|| theme().destructive.opacity(0.18)).scale(scale)),
    }
}

fn label_text(content: impl IntoReactive<SharedString>, variant: Variant, size: Size) -> Text {
    let content = label(content, size.text()).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0));
    match variant {
        Variant::Primary => content.font_weight(STRONG),
        Variant::Default | Variant::Soft | Variant::Ghost | Variant::Danger => content.font_weight(FontWeight::MEDIUM),
    }
}

pub fn button(variant: Variant, size: Size, content: impl IntoReactive<SharedString>) -> ButtonElement {
    dressed(variant, size).child(label_text(content, variant, size))
}

/// Compact inline keycap/controller badge rendered inside a card button when its action is bound
/// and badges are active (adapting automatically to keyboard vs Xbox/PS/Switch glyphs).
pub fn action_badge(
    action: ActionId,
    on_primary: bool,
    active: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    action_badge_inner(action, on_primary, stored(Rc::new(active)))
}

fn action_badge_inner(action: ActionId, on_primary: bool, active: Stored<Rc<dyn Fn() -> bool>>) -> AnyElement {
    let kb = current_keybindings();
    let badge = move || {
        let kb = kb?;
        if !kb.show_card_badges() || !active.get()() {
            return None;
        }
        let info = kb.primary_badge_info(action)?;
        if info.plugin_icon.is_some() && kb.nav().mode() == crate::keybindings::NavMode::Navigate {
            return None;
        }
        Some(info)
    };
    when(
        move || badge().is_some(),
        move || {
            let text = move || badge().map(|b| b.label).unwrap_or_default();
            let plugin_icon = move || badge().and_then(|b| b.plugin_icon).map(Icon::of_input_plugin);
            let is_hw = move || plugin_icon().is_some();
            let plug_icon = dynamic(move || {
                plugin_icon().map(|ic| {
                    view()
                        .flex_shrink_0()
                        .text_color(
                            move || {
                                if on_primary { theme().primary_foreground } else { theme().muted_foreground }
                            },
                        )
                        .child(icon(ic, 10.0))
                })
            });
            let chip = cap()
                .ml_0p5()
                .style_when(is_hw, |s| s.px_1p5().rounded_full())
                .style_when(move || !is_hw(), |s| s.px_1().rounded(crate::ui::paint::CORNER_SM));
            if on_primary {
                chip.border_color(|| theme().primary_foreground.opacity(0.35))
                    .bg(|| theme().primary_foreground.opacity(0.16))
                    .child(plug_icon)
                    .child(mono(text, Type::Micro).text_color(crate::ui::paint::PRIMARY_FG))
            } else {
                chip.border_color(crate::ui::paint::BORDER)
                    .bg(move || if is_hw() { theme().muted } else { theme().background.opacity(0.85) })
                    .child(plug_icon)
                    .child(mono(text, Type::Micro).text_color(crate::ui::paint::MUTED_FG))
            }
        },
    )
    .into_element()
}

fn cap() -> View {
    view().flex_row().flex_shrink_0().gap_0p5().min_w(px(18.0)).h(px(18.0)).items_center().justify_center().border_1()
}

/// Names a button of a remote outside of what it presses, as [`action_badge`] does inside.
pub fn remote_cap(name: impl Fn() -> SharedString + 'static) -> View {
    cap()
        .px_1p5()
        .rounded_full()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::MUTED)
        .text_color(crate::ui::paint::MUTED_FG)
        .child(view().flex_shrink_0().child(icon(Icon::Remote, 10.0)))
        .child(mono(name, Type::Micro))
}

/// Wraps any desktop button with a right-click context menu ("Bind key…", "Clear binding",
/// "Reset to default", "All shortcuts…") tied to `action`.
pub fn bindable(action: ActionId, trigger: impl IntoElement + 'static) -> AnyElement {
    let Some(kb) = current_keybindings().filter(|_| is_desktop()) else {
        return trigger.into_element();
    };
    #[derive(Clone, PartialEq, Eq)]
    struct BindItem {
        key: &'static str,
        name: SharedString,
    }
    let items = move || {
        let mut list = Vec::with_capacity(4);
        let bind_label = match kb.primary_badge(action) {
            Some(badge) if !badge.is_empty() => tr_args("app.ui_button.bind_key_badge", &[("badge", &badge)]),
            _ => tr("app.ui_button.bind_key"),
        };
        list.push(BindItem { key: "bind", name: bind_label });
        if !kb.bindings_for(action).is_empty() {
            list.push(BindItem { key: "clear", name: tr("app.ui_button.unbind") });
        }
        if kb.is_customized(action) {
            list.push(BindItem { key: "reset", name: tr("app.ui_button.reset_to_default") });
        }
        list.push(BindItem { key: "all", name: tr("app.widgets_key_recorder.all_shortcuts") });
        list
    };
    let on_select = move |key: &str| match key {
        "bind" => kb.open_quick_bind(action),
        "clear" => kb.clear_action(action),
        "reset" => kb.reset_action(action),
        "all" => kb.open_shortcuts_settings(),
        _ => {}
    };
    let row = move |item: ReadSignal<BindItem>, _| {
        let key = item.with_untracked(|it| it.key);
        let name = move || item.with(|it| it.name.clone());
        nsh_base::menu_item()
            .on_select(move || on_select(key))
            .px_3()
            .py_1p5()
            .rounded(crate::ui::paint::CORNER_SM)
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .child(label(name, Type::Step))
    };
    nsh_base::context_menu()
        .popup_style(|s| {
            s.p_1()
                .min_w(px(184.0))
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD)
                .shadow_lg()
        })
        .items(move || items().into_iter().map(|it| MenuButtonItem::new(it.key, it.name)).collect::<Vec<_>>())
        .on_select(move |key: &SharedString| on_select(key.as_str()))
        .trigger(trigger)
        .child(each(items, |it: &BindItem| it.key, row))
        .into_element()
}

/// `button` saying `says`, with `badge` beside it or, where the button has no room for both, under
/// it: a chord spelled out ("Alt+Shift+Enter") would cut short what the button says it does.
fn badged(button: ButtonElement, says: impl IntoElement, badge: impl IntoElement) -> ButtonElement {
    button.flex_wrap().content_center().py_1().child(says).child(badge)
}

/// A styled card/action button that shows an inline keycap/controller badge when `active` holds
/// and supports right-click "Bind key…".
pub fn action_button(
    variant: Variant,
    size: Size,
    content: impl IntoReactive<SharedString>,
    action: ActionId,
    active: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let badge = action_badge(action, variant == Variant::Primary, active);
    badged(dressed(variant, size), label_text(content, variant, size), badge)
}

/// A styled card/action button with a leading icon and inline keycap/controller badge when
/// `active` holds.
pub fn icon_action_button(
    variant: Variant,
    size: Size,
    glyph: Icon,
    content: impl IntoReactive<SharedString>,
    action: ActionId,
    active: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let badge = action_badge(action, variant == Variant::Primary, active);
    // One thing to the button, so its words never go under their own icon.
    let says = view()
        .flex_row()
        .items_center()
        .gap(px(size.gap()))
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .child(icon(glyph, size.icon()))
        .child(label_text(content, variant, size));
    badged(dressed(variant, size), says, badge)
}

/// Formats a toolbar tooltip name with the live bound shortcut for `action` (when on desktop).
pub fn action_tooltip(
    base: impl Fn() -> SharedString + Copy + 'static,
    action: ActionId,
) -> impl Fn() -> SharedString + Copy + 'static {
    let kb = current_keybindings();
    move || {
        let text = base();
        match kb {
            Some(kb) => kb.tooltip_with_shortcut(text, action),
            None => text,
        }
    }
}

/// A compact picker trigger matching [`Size::Sm`] buttons in height, surface, focus ring, and
/// touch target, while shrinking gracefully when space in a toolbar row is tight.
pub fn picker_button(open: impl Fn() -> bool + Copy + 'static) -> ButtonElement {
    let button = dressed(Variant::Default, Size::Sm)
        .pl_2p5()
        .pr_2()
        .flex_shrink(1.0)
        .selected(open)
        .style_when(open, |s| s.bg(crate::ui::paint::MUTED));
    if is_desktop() { button.min_w(px(0.0)) } else { button }
}

pub fn icon_text_button(
    variant: Variant,
    size: Size,
    glyph: Icon,
    content: impl IntoReactive<SharedString>,
) -> ButtonElement {
    dressed(variant, size).child(icon(glyph, size.icon())).child(label_text(content, variant, size))
}

pub fn icon_text_button_of(
    variant: Variant,
    size: Size,
    glyph: impl Fn() -> Icon + Copy + 'static,
    content: impl IntoReactive<SharedString>,
) -> ButtonElement {
    dressed(variant, size).child(icon_of(glyph, size.icon())).child(label_text(content, variant, size))
}

fn square(element: ButtonElement) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = room::control();
    element
        .size(px(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_MD)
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
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .text_color(crate::ui::paint::MUTED_FG)
        .child(icon(glyph, 16.0))
}

/// Leading tile of a `No project` row: Icebow's character, for a session in no folder of its own.
pub fn no_project_tile() -> View {
    view()
        .size(px(TILE))
        .flex_shrink_0()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .child(character(TILE))
}

/// Leading slot for a connection row, showing the provider's full-color logo badge over the
/// same muted surface [`glyph_tile`] uses, so logo and generic-glyph rows share one tile.
pub fn provider_tile(logo: ProviderLogo) -> View {
    logo_tile(logo, TILE)
}

/// Leading tile for a connected code-host repository: uses the forge's full-color logo badge when
/// unambiguous (`GitHub`, `GitLab`, `Bitbucket`, `Codeberg`), and falls back to `Icon::Code` for
/// Gitea/Forgejo or unknown hosts so no server wears the wrong brand.
pub fn forge_tile(kind: icebow_proto::ForgeKind) -> View {
    match kind {
        icebow_proto::ForgeKind::GitHub => provider_tile(ProviderLogo::GitHub),
        icebow_proto::ForgeKind::GitLab => provider_tile(ProviderLogo::GitLab),
        icebow_proto::ForgeKind::Bitbucket => provider_tile(ProviderLogo::Bitbucket),
        icebow_proto::ForgeKind::Codeberg => provider_tile(ProviderLogo::Codeberg),
        icebow_proto::ForgeKind::Gitea | icebow_proto::ForgeKind::Plugin | icebow_proto::ForgeKind::Unknown => {
            glyph_tile(Icon::Code)
        }
    }
}

pub fn tile_row<M>(
    lead: impl IntoElement,
    name: impl IntoReactive<SharedString>,
    under: impl IntoChild<M>,
    end: impl IntoElement,
) -> ButtonElement {
    tile_row_inner(lead, tile_name(name), under, end)
}

/// A [`tile_row`] with `marks` after its name, such as a badge: on a line of their own where the two
/// do not fit on one.
pub fn marked_tile_row<M>(
    lead: impl IntoElement,
    name: impl IntoReactive<SharedString>,
    marks: impl IntoElement,
    under: impl IntoChild<M>,
    end: impl IntoElement,
) -> ButtonElement {
    let named = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x_2()
        .gap_y_0p5()
        .child(tile_name(name).flex_shrink(1.0).min_w(px(0.0)))
        .child(marks);
    tile_row_inner(lead, named, under, end)
}

fn tile_name(name: impl IntoReactive<SharedString>) -> Text {
    label(name, Type::Step).font_weight(STRONG).number_of_lines(1)
}

fn tile_row_inner<M>(
    lead: impl IntoElement,
    named: impl IntoElement,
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
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .child(lead)
        .child(view().flex_1().min_w(px(0.0)).child(named).child(under))
        .child(end)
}

/// A `tile_row` that may be the one picked: shaded as the open session's row is, ticked, and
/// said to be selected.
pub fn picked_tile_row<M>(
    lead: impl IntoElement,
    name: impl IntoReactive<SharedString>,
    under: impl IntoChild<M>,
    end: impl IntoElement,
    picked: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    let tick = view()
        .size(px(16.0))
        .text_color(crate::ui::paint::LIVE)
        .style_when(move || !picked(), |s| s.opacity(0.0))
        .child(icon(Icon::Check, 16.0));
    let end = view().flex_row().flex_shrink_0().items_center().gap_2().child(end).child(tick);
    tile_row(lead, name, under, end).style_when(picked, |s| s.bg(crate::ui::paint::SELECTION)).selected(picked)
}

fn hint(name: impl IntoReactive<SharedString>) -> impl IntoElement {
    hint_on(name, Placement::Bottom)
}

pub fn hint_on(name: impl IntoReactive<SharedString>, on: Placement) -> impl IntoElement {
    hint_on_inner(name.into_reactive(), on)
}

fn hint_on_inner(name: Reactive<SharedString>, on: Placement) -> nsh_base::TooltipElement {
    let says = hint_bubble().child(label(name, Type::Meta).number_of_lines(1).text_color(crate::ui::paint::POPOVER_FG));
    nsh_base::tooltip().placement(on).offset(px(6.0)).child(says)
}

fn hint_bubble() -> View {
    view()
        .px_2()
        .py_1()
        .rounded(crate::ui::paint::CORNER_SM)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::POPOVER)
        .shadow_lg()
}

const COMMAND_HINT: f32 = 480.0;
const COMMAND_LINE: f32 = 16.0;

/// How many lines of a command its hint has room for above or below its row, wherever in a window
/// this tall the row is.
fn command_lines(window: f32) -> u32 {
    let beside_the_row = window / 2.0 - 48.0;
    (beside_the_row / COMMAND_LINE).max(3.0) as u32
}

/// Hover tooltip with the whole of a command that its row cuts to one line, its line breaks kept.
/// Only one too long for the room beside the row ends in an ellipsis.
pub fn command_hint(
    command: impl Fn() -> SharedString + Copy + 'static,
    test_id: &'static str,
) -> nsh_base::TooltipElement {
    let says = hint_bubble().max_w(|| px(room::floating(COMMAND_HINT))).test_id(test_id).child(
        mono(command, Type::Micro)
            .line_height(px(COMMAND_LINE))
            .number_of_lines(|| command_lines(window().height.0))
            .text_color(crate::ui::paint::POPOVER_FG),
    );
    nsh_base::tooltip().placement(Placement::Top).offset(px(6.0)).disabled(move || command().is_empty()).child(says)
}

/// Hover tooltip styled like [`hint_on`] that wraps long labels instead of truncating them, with
/// an optional muted detail line underneath. Returns [`nsh_base::TooltipElement`] so callers can
/// configure `disabled(...)` or `align(...)`.
pub fn hint_with_detail(
    name: impl Fn() -> SharedString + Copy + 'static,
    detail: impl Fn() -> SharedString + Copy + 'static,
    on: Placement,
    test_id: Option<&'static str>,
) -> nsh_base::TooltipElement {
    hint_with_detail_inner(stored(Rc::new(name)), stored(Rc::new(detail)), on, test_id)
}

fn hint_with_detail_inner(
    name: Stored<Rc<dyn Fn() -> SharedString>>,
    detail: Stored<Rc<dyn Fn() -> SharedString>>,
    on: Placement,
    test_id: Option<&'static str>,
) -> nsh_base::TooltipElement {
    let name = move || name.get()();
    let detail = move || detail.get()();
    let has_detail = move || !detail().is_empty();
    let says = hint_bubble()
        .max_w(px(340.0))
        .style_when(has_detail, |s| s.gap_0p5())
        .when_some(test_id, |v, id| v.test_id(id))
        .child(
            label(name, Type::Meta)
                .text_pretty()
                .style_with(move |s| {
                    if has_detail() { s.font_weight(FontWeight::MEDIUM) } else { s.font_weight(FontWeight::NORMAL) }
                })
                .text_color(crate::ui::paint::POPOVER_FG),
        )
        .child(when(has_detail, move || {
            label(detail, Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG)
        }));
    nsh_base::tooltip().placement(on).offset(px(6.0)).disabled(move || name().is_empty()).child(says)
}

pub fn icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    icon_button_inner(glyph, stored(Rc::new(name)))
}

fn icon_button_inner(glyph: Icon, name: Stored<Rc<dyn Fn() -> SharedString>>) -> ButtonElement {
    let name = move || name.get()();
    let scale = motion::press_scale(true);
    square(nsh_base::button())
        .accessibility_label(move || Some(name()))
        .child(hint(name))
        .text_color(crate::ui::paint::MUTED_FG)
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(move |s| s.bg(crate::ui::paint::BORDER).text_color(crate::ui::paint::FOREGROUND).scale(scale))
        .child(icon(glyph, 18.0))
}

pub fn icon_button_of(
    glyph: impl Fn() -> Icon + Copy + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    icon_button_of_inner(Box::new(glyph), stored(Rc::new(name)))
}

fn icon_button_of_inner(glyph: Box<dyn Fn() -> Icon>, name: Stored<Rc<dyn Fn() -> SharedString>>) -> ButtonElement {
    let name = move || name.get()();
    let scale = motion::press_scale(true);
    square(nsh_base::button())
        .accessibility_label(move || Some(name()))
        .child(hint(name))
        .text_color(crate::ui::paint::MUTED_FG)
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(move |s| s.bg(crate::ui::paint::BORDER).text_color(crate::ui::paint::FOREGROUND).scale(scale))
        .child(icon_of(glyph, 18.0))
}

pub fn small_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    small_button(name, Placement::Bottom).child(icon(glyph, 16.0))
}

/// Compact circular Stop control with a solid rounded stop glyph, subtle resting frame, and
/// destructive hover/active tint. Keeps full platform touch targets via `hit_slop`.
pub fn stop_circle_button(
    name: impl Fn() -> SharedString + Copy + 'static,
    on_selection: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    stop_circle_button_inner(stored(Rc::new(name)), stored(Rc::new(on_selection)))
}

fn stop_circle_button_inner(
    name: Stored<Rc<dyn Fn() -> SharedString>>,
    on_selection: Stored<Rc<dyn Fn() -> bool>>,
) -> ButtonElement {
    let name = move || name.get()();
    let on_selection = move || on_selection.get()();
    let scale = motion::press_scale(true);
    let side = if room::fingers() { 28.0 } else { 24.0 };
    nsh_base::button()
        .size(px(side))
        .hit_slop(square_hit_slop(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(|| theme().border.opacity(0.9))
        .bg(move || if on_selection() { theme().card.opacity(0.82) } else { theme().muted.opacity(0.85) })
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| {
            s.bg(crate::ui::paint::DANGER_WASH)
                .border_color(|| theme().destructive.opacity(0.38))
                .text_color(crate::ui::paint::DESTRUCTIVE)
        })
        .active(move |s| {
            s.bg(|| theme().destructive.opacity(0.18))
                .border_color(|| theme().destructive.opacity(0.5))
                .text_color(crate::ui::paint::DESTRUCTIVE)
                .scale(scale)
        })
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(hint_on(name, Placement::Bottom))
        .child(icon(Icon::StopFilled, if room::fingers() { 14.0 } else { 13.0 }))
}

/// Compact icon button with an explicit square visual size (`side`), preserving the platform
/// touch target via `hit_slop`. Useful inside bordered inputs and concentric pill containers.
pub fn small_icon_button_sized(
    glyph: Icon,
    side: f32,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    small_button_sized(side, name, Placement::Bottom).child(icon(glyph, 16.0))
}

/// Compact icon button sized to match a sidebar section header row (`section_header_height`)
/// without inflating its vertical spacing, while preserving the platform touch target via
/// `hit_slop`.
#[cfg(test)]
pub fn section_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    small_button_sized(room::section_header_height(), name, Placement::Bottom).child(icon(glyph, 16.0))
}

/// Icon button with an explicit visual size, icon glyph size, and touch hit-slop (e.g. pane headers
/// that stay 22pt compact on desktop and expand to 36pt + 4pt slop = 44pt touch targets on iPad).
pub fn sized_icon_button(
    glyph: Icon,
    glyph_size: f32,
    side: f32,
    slop: f32,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    small_button(name, Placement::Bottom)
        .size(px(side))
        .hit_slop(EdgeInsets::all(px(slop)))
        .child(icon(glyph, glyph_size))
}

fn refresh_glyph(glyph_size: f32, spin: motion::RefreshSpin) -> View {
    spin.bind_to(
        view().size(px(glyph_size)).flex_shrink_0().items_center().justify_center().pointer_events(PointerEvents::None),
    )
    .child(icon(Icon::Refresh, glyph_size))
}

/// Compact refresh icon button whose glyph rotates smoothly around its center when triggered,
/// keeping the button frame, hover wash, press scale, and tooltip upright.
pub fn small_refresh_button(
    name: impl Fn() -> SharedString + Copy + 'static,
    spin: motion::RefreshSpin,
) -> ButtonElement {
    small_button(name, Placement::Bottom)
        .style_when(move || spin.is_spinning(), |s| s.text_color(crate::ui::paint::FOREGROUND))
        .style_when(move || motion::is_reduced() && spin.is_loading(), |s| s.opacity(0.55))
        .child(refresh_glyph(16.0, spin))
}

/// Refresh icon button with explicit visual size, glyph size, and touch hit-slop (matching
/// [`sized_icon_button`]) whose glyph spins clockwise when triggered.
pub fn sized_refresh_button(
    glyph_size: f32,
    side: f32,
    slop: f32,
    name: impl Fn() -> SharedString + Copy + 'static,
    spin: motion::RefreshSpin,
) -> ButtonElement {
    small_button(name, Placement::Bottom)
        .size(px(side))
        .hit_slop(EdgeInsets::all(px(slop)))
        .style_when(move || spin.is_spinning(), |s| s.text_color(crate::ui::paint::FOREGROUND))
        .style_when(move || motion::is_reduced() && spin.is_loading(), |s| s.opacity(0.55))
        .child(refresh_glyph(glyph_size, spin))
}

pub fn sidebar_icon_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    small_button(name, Placement::Bottom)
        .hover(move |s| {
            s.bg(move || if on_sidebar() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
                .text_color(crate::ui::paint::FOREGROUND)
        })
        .child(icon(glyph, 16.0))
}

pub fn small_icon_button_of(
    glyph: impl Fn() -> Icon + Copy + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    small_button(name, Placement::Bottom).child(icon_of(glyph, 16.0))
}

fn waiting_dot() -> impl IntoElement {
    view()
        .absolute()
        .top(px(4.0))
        .right(px(4.0))
        .size(px(8.0))
        .rounded_full()
        .border_2()
        .border_color(crate::ui::paint::BACKGROUND)
        .bg(crate::ui::paint::ATTENTION)
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
}

pub fn waiting_icon_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    waits: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    small_button(name, Placement::Bottom).child(icon(glyph, 16.0)).child(when(waits, waiting_dot))
}

pub fn way_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + 'static,
) -> ButtonElement {
    small_button(name, Placement::Bottom)
        .disabled(move || !open())
        .disabled_style(|s| s.opacity(0.4))
        .child(icon(glyph, 16.0))
}

pub fn foot_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    foot_button(name).child(icon(glyph, 16.0))
}

fn foot_button(name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    small_button(name, Placement::Top).hover(|s| {
        s.bg(|| if is_desktop() && room::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
            .text_color(crate::ui::paint::FOREGROUND)
    })
}

pub fn waiting_foot_icon_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    waits: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    foot_icon_button(glyph, name).child(when(waits, waiting_dot))
}

pub(crate) fn dock_badge_bg(tone: icebow_proto::PluginDockBadgeTone) -> AdaptiveColor {
    match tone {
        icebow_proto::PluginDockBadgeTone::Live => tokens::ink(Ink::Live),
        icebow_proto::PluginDockBadgeTone::Attention => tokens::ink(Ink::Attention),
        icebow_proto::PluginDockBadgeTone::Danger => {
            if os() == nsh_core::platform::Os::Ios {
                AdaptiveColor::new(theme().destructive.light, nsh_core::color::rgb(0xD70015))
            } else {
                theme().destructive
            }
        }
        icebow_proto::PluginDockBadgeTone::Neutral | icebow_proto::PluginDockBadgeTone::Unknown => theme().primary,
    }
}

pub(crate) fn dock_badge_fg(tone: icebow_proto::PluginDockBadgeTone) -> AdaptiveColor {
    match tone {
        icebow_proto::PluginDockBadgeTone::Attention => tokens::ink(Ink::AttentionForeground),
        icebow_proto::PluginDockBadgeTone::Danger if os() == nsh_core::platform::Os::Ios => {
            tokens::ink(Ink::ScrimForeground)
        }
        icebow_proto::PluginDockBadgeTone::Live
        | icebow_proto::PluginDockBadgeTone::Danger
        | icebow_proto::PluginDockBadgeTone::Neutral
        | icebow_proto::PluginDockBadgeTone::Unknown => theme().primary_foreground,
    }
}

fn dock_badge_overlay(badge: impl Fn() -> Option<icebow_proto::PluginDockBadge> + Copy + 'static) -> impl IntoElement {
    let badge = computed(badge);
    when(
        move || badge.with(|b| b.as_ref().is_some_and(|b| !b.is_empty())),
        move || {
            dynamic(move || {
                let Some(current) = badge.get() else {
                    return view().into_element();
                };
                let Some(text) = current.label() else {
                    return view().into_element();
                };
                let tone = current.tone;
                if text.is_empty() {
                    view()
                        .absolute()
                        .top(px(4.0))
                        .right(px(4.0))
                        .size(px(8.0))
                        .rounded_full()
                        .border_2()
                        .border_color(crate::ui::paint::BACKGROUND)
                        .bg(move || dock_badge_bg(tone))
                        .pointer_events(PointerEvents::None)
                        .accessibility_elements_hidden(true)
                        .into_element()
                } else {
                    let text: SharedString = text.into();
                    view()
                        .absolute()
                        .top(px(1.0))
                        .right(px(1.0))
                        .min_w(px(14.0))
                        .h(px(14.0))
                        .px_1()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(move || dock_badge_bg(tone))
                        .pointer_events(PointerEvents::None)
                        .accessibility_elements_hidden(true)
                        .child(
                            label(text, Type::Micro)
                                .tabular_nums()
                                .font_weight(STRONG)
                                .text_color(move || dock_badge_fg(tone)),
                        )
                        .into_element()
                }
            })
        },
    )
}

/// Sidebar-footer icon button for a pinned plugin `dock` app: carries an active/open highlight and
/// an optional live badge dot/count overlay.
pub fn foot_dock_button(
    emblem: impl Fn() -> Emblem + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    badge: impl Fn() -> Option<icebow_proto::PluginDockBadge> + Copy + 'static,
) -> ButtonElement {
    let emblem = computed(emblem);
    foot_button(name)
        .child(dynamic(move || emblem.get().drawn(16.0)))
        .selected(open)
        .style_when(open, |s| {
            s.bg(|| if is_desktop() && room::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
                .text_color(crate::ui::paint::FOREGROUND)
        })
        .child(dock_badge_overlay(badge))
}

pub fn corner_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    corner_icon_button_of(move || glyph, name)
}

pub fn corner_icon_button_of(
    glyph: impl Fn() -> Icon + Copy + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = if room::fingers() { 24.0 } else { 20.0 };
    nsh_base::button()
        .size(px(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .text_color(crate::ui::paint::MUTED_FG)
        .hit_slop(square_hit_slop(side))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(hint_on(name, Placement::Top))
        .child(icon_of(glyph, if room::fingers() { 14.0 } else { 12.0 }))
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
/// named Update agents that installs those waiting, or, while they come, what is updating and a bar that
/// fills as it does.
pub fn update_button(stands: impl Fn() -> Updates + 'static, on_press: impl Fn() + Copy + 'static) -> View {
    let stands = computed(stands);
    let updating =
        move || stands.with(|stands| if let Updates::Busy(updating) = stands { Some(updating.clone()) } else { None });
    let look = when(
        move || stands.with(|stands| *stands == Updates::Unheard),
        move || {
            small_button(|| tr("app.ui_button.check_for_agent_updates"), Placement::Top)
                .hover(|s| {
                    s.bg(|| if is_desktop() && room::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
                        .text_color(crate::ui::paint::FOREGROUND)
                })
                .on_press(on_press)
                .nav_focus_scoped(crate::keybindings::NavZone::Sidebar, 30, 30, false, move || {
                    on_press();
                    true
                })
                .child(icon(Icon::UpdateCheck, 16.0))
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
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .h(px(room::small()))
                .px_2()
                .rounded(crate::ui::paint::CORNER_SM)
                .text_color(crate::ui::paint::FOREGROUND)
                .transition_all()
                .duration(motion::INSTANT)
                .hover(|s| s.bg(crate::ui::paint::MUTED))
                .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
                .focus_visible(focus_ring)
                .accessibility_label(|| Some(tr("app.ui_button.update_agents")))
                .on_press(on_press)
                .nav_focus_scoped(crate::keybindings::NavZone::Sidebar, 30, 30, false, move || {
                    on_press();
                    true
                })
                .child(icon(Icon::Update, 14.0))
                .child(
                    label(Tr("app.ui_button.update_agents"), Type::Meta)
                        .number_of_lines(1)
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .font_weight(STRONG),
                )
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
                .bg(crate::ui::paint::LIVE)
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
            view().w_full().h_full().rounded_full().bg(crate::ui::paint::LIVE).bind_motion(&glow)
        },
    );
    let said = move || updating().said;
    let line = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(label(move || updating().doing, Type::Micro).number_of_lines(1).flex_1().min_w(px(0.0)))
        .child(when(
            move || !said().is_empty(),
            move || label(said, Type::Micro).number_of_lines(1).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
        ));
    let bar = view()
        .h(px(3.0))
        .w_full()
        .rounded_full()
        .overflow_hidden()
        .bg(crate::ui::paint::MUTED)
        .child(filled)
        .child(glowing);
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

/// How wide a button under a message is.
pub(in crate::ui) fn message_act_side() -> f32 {
    if room::fingers() { room::small() } else { 26.0 }
}

fn told(name: &'static str, about: Option<&'static str>) -> impl IntoElement {
    let says = view()
        .max_w(px(260.0))
        .px_2p5()
        .py_1p5()
        .gap_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::FOREGROUND)
        .shadow_lg()
        .child(
            label(move || crate::i18n::tr_or_literal(name), Type::Step)
                .font_weight(FontWeight::MEDIUM)
                .text_color(crate::ui::paint::BACKGROUND),
        )
        .child(about.map(|about| {
            label(move || crate::i18n::tr_or_literal(about), Type::Meta)
                .text_pretty()
                .text_color(|| theme().background.opacity(0.68))
        }));
    nsh_base::tooltip().placement(Placement::Bottom).offset(px(6.0)).child(says)
}

pub fn message_act(
    glyph: impl Fn() -> Icon + 'static,
    name: &'static str,
    about: Option<&'static str>,
) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = message_act_side();
    nsh_base::button()
        .size(px(side))
        .hit_slop(square_hit_slop(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(crate::i18n::tr_or_literal(name)))
        .child(told(name, about))
        .child(icon_of(glyph, 15.0))
}

pub(in crate::ui) fn small_button_sized(
    side: f32,
    name: impl Fn() -> SharedString + Copy + 'static,
    hint: Placement,
) -> ButtonElement {
    small_button_sized_inner(side, stored(Rc::new(name)), hint)
}

fn small_button_sized_inner(side: f32, name: Stored<Rc<dyn Fn() -> SharedString>>, hint: Placement) -> ButtonElement {
    let name = move || name.get()();
    let scale = motion::press_scale(true);
    nsh_base::button()
        .size(px(side))
        .hit_slop(square_hit_slop(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(hint_on(name, hint))
}

fn small_button(name: impl Fn() -> SharedString + Copy + 'static, hint: Placement) -> ButtonElement {
    small_button_sized(room::small(), name, hint)
}

fn commit_side() -> f32 {
    if room::fingers() { room::control() } else { LINE_BUTTON }
}

fn commit_glyph() -> f32 {
    if room::fingers() { 22.0 } else { 16.0 }
}

fn commit_glyph_for(glyph: Icon) -> f32 {
    match (glyph, room::fingers()) {
        (Icon::StopFilled, true) => 20.0,
        (Icon::StopFilled, false) => 14.5,
        (_, true) => 22.0,
        (_, false) => 16.0,
    }
}

/// Total outer height of the floating bottom tools [`capsule`] and [`capsule_button`]:
/// `52pt` on iOS (`44pt` control + `8pt` glass padding), `56dp` on Android 13+ with native
/// glass (`48dp` control + `8dp` padding), and `58dp` on older Android (`48dp` control + `8dp`
/// padding + `2dp` frosted border).
pub fn capsule_height() -> f32 {
    let base = room::control() + 8.0;
    if uses_native_glass() { base } else { base + 2.0 }
}

/// Diameter of inline circular actions (Talk, Stop, Send) and the voice-dictation `Done` pill
/// inside the phone capsule composer (`38pt` on iOS, `42dp` on Android), keeping full platform
/// touch targets (`44×44pt` / `48×48dp`) via `hit_slop`.
pub fn capsule_action_size() -> f32 {
    if os() == nsh_core::platform::Os::Ios { 38.0 } else { 42.0 }
}

/// Vertical and trailing padding inside the phone capsule composer (and its `1pt` border where it
/// is frosted rather than of glass) so its single-row outer height matches [`capsule_height`] and
/// stays concentric with [`capsule_action_size`].
pub fn capsule_inset() -> f32 {
    let border = if uses_native_glass() { 0.0 } else { 2.0 };
    (capsule_height() - border - capsule_action_size()) / 2.0
}

fn capsule_action_hit_slop() -> EdgeInsets {
    if is_desktop() {
        return EdgeInsets::all(px(0.0));
    }
    let reach = ((room::touch_target() - capsule_action_size()) / 2.0).max(0.0);
    EdgeInsets::all(px(reach))
}

pub fn commit_icon_button<S: Into<SharedString>>(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> S + 'static,
) -> ButtonElement {
    let side = commit_side();
    let scale = motion::press_scale(true);
    square(nsh_base::button())
        .size(px(side))
        .rounded(move || px(side / 2.0))
        .accessibility_label(move || Some(name().into()))
        .bg(crate::ui::paint::PRIMARY)
        .text_color(crate::ui::paint::PRIMARY_FG)
        .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
        .active(move |s| s.bg(|| tokens::ink(Ink::PrimaryHover)).opacity(0.88).scale(scale))
        .disabled_style(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::MUTED_FG))
        .child(icon_of_sized(glyph, commit_glyph_for))
}

/// Circular primary action button inset concentrically inside a single-line `rounded_full()`
/// input of height [`room::control`] (`3pt` top/bottom/right clearance on every viewport, while
/// keeping full platform touch targets via `hit_slop`).
pub fn inline_commit_icon_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    let side = room::control() - 6.0;
    let glyph_size = if room::fingers() { 18.0 } else { 16.0 };
    let scale = motion::press_scale(true);
    nsh_base::button()
        .size(px(side))
        .hit_slop(square_hit_slop(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .active(move |s| s.scale(scale))
        .accessibility_label(move || Some(name()))
        .bg(crate::ui::paint::PRIMARY)
        .text_color(crate::ui::paint::PRIMARY_FG)
        .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
        .disabled_style(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::MUTED_FG))
        .child(icon_of(glyph, glyph_size))
}

/// Compact circular primary action button (`38pt` on iOS / `42dp` on Android, full platform touch
/// target via `hit_slop`) inside the phone capsule composer.
pub fn capsule_commit_icon_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = capsule_action_size();
    nsh_base::button()
        .size(px(side))
        .hit_slop(capsule_action_hit_slop())
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .active(move |s| s.scale(scale))
        .accessibility_label(move || Some(name()))
        .bg(crate::ui::paint::PRIMARY)
        .text_color(crate::ui::paint::PRIMARY_FG)
        .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
        .disabled_style(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::MUTED_FG))
        .child(icon_of_sized(glyph, |glyph| if glyph == Icon::StopFilled { 16.5 } else { 18.0 }))
}

/// A secondary round action button beside [`commit_icon_button`] in the Line (such as Talk while
/// Stop or Send holds the primary slot): matching diameter, round shape, and glyph scale on a
/// quiet surface so the primary action stays unmistakable.
pub fn secondary_commit_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    let side = commit_side();
    let scale = motion::press_scale(true);
    square(nsh_base::button())
        .size(px(side))
        .rounded(move || px(side / 2.0))
        .accessibility_label(move || Some(name()))
        .child(hint_on(name, Placement::Top))
        .bg(|| theme().secondary)
        .text_color(|| theme().secondary_foreground)
        .hover(|s| s.bg(crate::ui::paint::BORDER))
        .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
        .disabled_style(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::MUTED_FG))
        .child(icon(glyph, commit_glyph()))
}

/// Compact circular secondary action button (`38pt` on iOS / `42dp` on Android, full platform
/// touch target via `hit_slop`) beside [`capsule_commit_icon_button`] in the phone capsule
/// composer.
pub fn capsule_secondary_commit_icon_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> ButtonElement {
    let scale = motion::press_scale(true);
    let side = capsule_action_size();
    nsh_base::button()
        .size(px(side))
        .hit_slop(capsule_action_hit_slop())
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .bg(|| theme().secondary)
        .text_color(|| theme().secondary_foreground)
        .hover(|s| s.bg(crate::ui::paint::BORDER))
        .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
        .disabled_style(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::MUTED_FG))
        .child(icon(glyph, 18.0))
}

/// External circular `+` trigger matching [`capsule_height`] (`52pt` on iOS / `58dp` on Android)
/// beside the phone capsule composer, of the same glass (frosted where there is none), optionally
/// showing a quiet top-right status dot when context usage crosses the warning threshold.
pub fn capsule_plus_button(
    name: impl Fn() -> SharedString + Copy + 'static,
    alert_dot: impl Fn() -> Option<AdaptiveColor> + Copy + 'static,
) -> View {
    let scale = motion::press_scale(true);
    let side = capsule_height();
    let dot = when(
        move || alert_dot().is_some(),
        move || {
            view()
                .test_id("capsule-plus-alert")
                .absolute()
                .top(px(2.0))
                .right(px(2.0))
                .size(px(9.0))
                .rounded_full()
                .border_1()
                .border_color(crate::ui::paint::BACKGROUND)
                .bg(move || alert_dot().unwrap_or_else(|| tokens::ink(Ink::Attention)))
                .accessibility_elements_hidden(true)
        },
    );
    let trigger = nsh_base::button()
        .relative()
        .size_full()
        .hit_slop(square_hit_slop(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(move |s| s.bg(crate::ui::paint::MUTED).scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(icon(Icon::Plus, 18.0))
        .child(dot);
    frosted_interactive(view().test_id("capsule-plus").size(px(side)).flex_shrink_0().rounded_full().child(trigger))
}

/// A tool that opens a panel and puts it away (the terminal, the simulator), drawn in the bar
/// where its panel hangs from, filled while its panel is open.
pub fn tool_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    small_icon_button(glyph, name)
        .style_when(open, |s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .selected(open)
}

/// The glyph that puts a panel away, pointing back up to the bar.
pub fn away_glyph() -> Icon {
    Icon::ChevronUp
}

pub const LINE_BUTTON: f32 = 28.0;

pub(super) fn uses_native_glass() -> bool {
    match os() {
        nsh_core::platform::Os::Ios => true,
        nsh_core::platform::Os::Android => os_version().0 >= 33,
        _ => false,
    }
}

fn frosted_surface(pill: View, interactive: bool) -> View {
    if uses_native_glass() {
        let glass = if interactive {
            nsh_core::GlassEffect::Regular.interactive()
        } else {
            nsh_core::GlassEffect::Regular.into()
        };
        pill.glass_effect(glass).backdrop_blur(px(16.0))
    } else {
        pill.border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(|| theme().card.opacity(0.92))
            .backdrop_blur(px(16.0))
            .shadow_sm()
    }
}

pub(super) fn frosted(pill: View) -> View {
    frosted_surface(pill, false)
}

pub(crate) fn frosted_interactive(pill: View) -> View {
    frosted_surface(pill, true)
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
            .child(picker_button(|| false).test_id("pick").child(label("RockyMac", Type::Step).number_of_lines(1)))
    }

    #[test]
    fn phone_action_targets_fit_both_platforms() {
        for (os, minimum) in [(Os::Ios, 44.0), (Os::Android, 48.0)] {
            let mut config = EngineConfig::new(Root::of::<Actions>());
            config.environment.os = os;
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:ok").unwrap();
            for (id, expected_h) in [("id:ok", 32.0), ("id:no", 40.0), ("id:pick", 32.0)] {
                let size = app.screen().layout(id).unwrap().unwrap().bounds.size;
                let slop = mobile_hit_slop(size.height.0, minimum);
                let hit_w = size.width.0 + slop.left.0 + slop.right.0;
                let hit_h = size.height.0 + slop.top.0 + slop.bottom.0;
                assert!(
                    size.width.0 >= minimum && (size.height.0 - expected_h).abs() < 0.5,
                    "{os:?} {id} visual: {size:?}"
                );
                assert!(hit_w >= minimum && hit_h >= minimum, "{os:?} {id} hit target: {hit_w}x{hit_h}");
            }
        }
    }

    #[test]
    fn dock_badge_fg_uses_dark_ink_on_amber_and_white_on_ios_danger_pill() {
        use icebow_proto::PluginDockBadgeTone;

        #[component]
        fn BadgeProbe() -> impl IntoElement {
            tokens::take_the_systems_colours();
            let att = dock_badge_fg(PluginDockBadgeTone::Attention);
            let danger = dock_badge_fg(PluginDockBadgeTone::Danger);
            let neutral = dock_badge_fg(PluginDockBadgeTone::Neutral);
            assert_ne!(att.light, neutral.light, "amber attention badge must use dark foreground ink");
            assert_ne!(danger.dark, neutral.dark, "iOS dark-mode red danger badge must stay white, not black");
            view().size(px(20.0)).test_id("badge-probe")
        }

        let theme = nsh_base::Theme::from_json(include_str!("../../theme.json")).unwrap();
        let mut config = EngineConfig::new(Root::of::<BadgeProbe>().tokens(theme.into_tokens()));
        config.environment.os = Os::Ios;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:badge-probe").unwrap();
    }
}
