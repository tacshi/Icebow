use std::rc::Rc;

use nsh_base::{ButtonElement, MenuButtonElement, MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::{
    element::{IntoChild, StyleRefinement, desktop::MenuItem, header::HeaderItem},
    prelude::*,
};

use super::{
    icons::{Icon, ProviderLogo, icon, icon_of, provider_badge},
    motion,
    text::{STRONG, Type, label, mono},
    tokens::{self, Corner, Ink},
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
    pub(super) fn height(self) -> f32 {
        if !is_desktop() {
            return match self {
                Size::Xs => 28.0,
                Size::Sm => 32.0,
                Size::Md => 40.0,
            };
        }
        match (self, tokens::fingers()) {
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

pub(super) fn focus_ring(s: StyleRefinement) -> StyleRefinement {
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
        .text_color(|| theme().foreground)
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
    let reach = ((tokens::touch_target() - side) / 2.0).max(0.0);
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
        let target = tokens::touch_target();
        element.min_w(px(target)).hit_slop(mobile_hit_slop(height, target))
    };
    match size {
        Size::Xs => element.px_2p5().gap_1(),
        Size::Sm => element.px_3().gap_1p5(),
        Size::Md => element.px_3p5().gap_1p5(),
    }
}

fn dressed(variant: Variant, size: Size) -> ButtonElement {
    let scale = motion::press_scale(false);
    let element = sized_button(size);
    match variant {
        Variant::Default => element
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .text_color(|| theme().foreground)
            .hover(|s| s.bg(|| theme().muted))
            .active(move |s| s.bg(|| theme().border).scale(scale)),
        Variant::Soft => element
            .bg(|| theme().muted.opacity(0.65))
            .text_color(|| theme().foreground)
            .hover(|s| s.bg(|| theme().muted))
            .active(move |s| s.bg(|| theme().border).scale(scale)),
        Variant::Primary => element
            .bg(|| theme().primary)
            .text_color(|| theme().primary_foreground)
            .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
            .active(move |s| s.bg(|| tokens::ink(Ink::PrimaryHover)).scale(scale)),
        Variant::Ghost => element
            .text_color(|| theme().muted_foreground)
            .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
            .active(move |s| s.bg(|| theme().border).text_color(|| theme().foreground).scale(scale)),
        Variant::Danger => element
            .border_1()
            .border_color(|| theme().destructive.opacity(0.28))
            .bg(|| theme().destructive.opacity(0.05))
            .text_color(|| theme().destructive)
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
    let kb = current_keybindings();
    let badge = move || {
        let kb = kb?;
        if !kb.show_card_badges() || !active() {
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
            let is_pad = move || badge().is_some_and(|b| b.is_gamepad);
            let plugin_icon = move || badge().and_then(|b| b.plugin_icon);
            let is_hw = move || is_pad() || plugin_icon().is_some();
            let pad_icon = when(is_pad, move || {
                view()
                    .flex_shrink_0()
                    .text_color(move || if on_primary { theme().primary_foreground } else { theme().muted_foreground })
                    .child(icon(Icon::Gamepad, 10.0))
            });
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
            let chip = view()
                .flex_row()
                .flex_shrink_0()
                .gap_0p5()
                .min_w(px(18.0))
                .h(px(18.0))
                .ml_0p5()
                .items_center()
                .justify_center()
                .border_1()
                .style_when(is_hw, |s| s.px_1p5().rounded_full())
                .style_when(move || !is_hw(), |s| s.px_1().rounded(|| tokens::corner(Corner::Small)));
            if on_primary {
                chip.border_color(|| theme().primary_foreground.opacity(0.35))
                    .bg(|| theme().primary_foreground.opacity(0.16))
                    .child(pad_icon)
                    .child(plug_icon)
                    .child(mono(text, Type::Micro).text_color(|| theme().primary_foreground))
            } else {
                chip.border_color(|| theme().border)
                    .bg(move || if is_hw() { theme().muted } else { theme().background.opacity(0.85) })
                    .child(pad_icon)
                    .child(plug_icon)
                    .child(mono(text, Type::Micro).text_color(|| theme().muted_foreground))
            }
        },
    )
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
            Some(badge) if !badge.is_empty() => SharedString::from(format!("Bind key ({badge})\u{2026}")),
            _ => SharedString::from("Bind key\u{2026}"),
        };
        list.push(BindItem { key: "bind", name: bind_label });
        if !kb.bindings_for(action).is_empty() {
            list.push(BindItem { key: "clear", name: SharedString::from("Unbind") });
        }
        if kb.is_customized(action) {
            list.push(BindItem { key: "reset", name: SharedString::from("Reset to default") });
        }
        list.push(BindItem { key: "all", name: SharedString::from("All shortcuts\u{2026}") });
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
            .rounded(|| tokens::corner(Corner::Small))
            .hover(|s| s.bg(|| theme().muted))
            .child(label(name, Type::Step))
    };
    nsh_base::context_menu()
        .popup_style(|s| {
            s.p_1()
                .min_w(px(184.0))
                .rounded(|| tokens::corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
        })
        .items(move || items().into_iter().map(|it| MenuButtonItem::new(it.key, it.name)).collect::<Vec<_>>())
        .on_select(move |key: &SharedString| on_select(key.as_str()))
        .trigger(trigger)
        .child(each(items, |it: &BindItem| it.key, row))
        .into_element()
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
    button(variant, size, content).child(action_badge(action, variant == Variant::Primary, active))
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
    icon_text_button(variant, size, glyph, content).child(action_badge(action, variant == Variant::Primary, active))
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
        .style_when(open, |s| s.bg(|| theme().muted));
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

/// Leading slot for a connection row, showing the provider's full-color logo badge over the
/// same muted surface [`glyph_tile`] uses, so logo and generic-glyph rows share one tile.
pub fn provider_tile(logo: ProviderLogo) -> View {
    view()
        .size(px(TILE))
        .flex_shrink_0()
        .overflow_hidden()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .border_1()
        .border_color(|| theme().border.opacity(0.28))
        .child(provider_badge(logo, TILE))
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
        .active(|s| s.bg(|| theme().border))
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
        .text_color(|| tokens::ink(Ink::Live))
        .style_when(move || !picked(), |s| s.opacity(0.0))
        .child(icon(Icon::Check, 16.0));
    let end = view().flex_row().flex_shrink_0().items_center().gap_2().child(end).child(tick);
    tile_row(lead, name, under, end).style_when(picked, |s| s.bg(|| tokens::ink(Ink::Selection))).selected(picked)
}

fn hint(name: impl IntoReactive<SharedString>) -> impl IntoElement {
    hint_on(name, Placement::Bottom)
}

pub fn hint_on(name: impl IntoReactive<SharedString>, on: Placement) -> impl IntoElement {
    let says = view()
        .px_2()
        .py_1()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().foreground)
        .shadow_lg()
        .child(label(name, Type::Meta).number_of_lines(1).text_color(|| theme().background));
    nsh_base::tooltip().placement(on).offset(px(6.0)).child(says)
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
    let has_detail = move || !detail().is_empty();
    let says = view()
        .max_w(px(340.0))
        .px_2()
        .py_1()
        .style_when(has_detail, |s| s.gap_0p5())
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().foreground)
        .shadow_lg()
        .when_some(test_id, |v, id| v.test_id(id))
        .child(
            label(name, Type::Meta)
                .text_pretty()
                .style_with(move |s| {
                    if has_detail() { s.font_weight(FontWeight::MEDIUM) } else { s.font_weight(FontWeight::NORMAL) }
                })
                .text_color(|| theme().background),
        )
        .child(when(has_detail, move || {
            label(detail, Type::Meta).text_pretty().text_color(|| theme().background.opacity(0.68))
        }));
    nsh_base::tooltip().placement(on).offset(px(6.0)).disabled(move || name().is_empty()).child(says)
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
    small_button_sized(tokens::section_header_height(), name, Placement::Bottom).child(icon(glyph, 16.0))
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

pub fn sidebar_icon_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    small_button(name, Placement::Bottom)
        .hover(move |s| {
            s.bg(move || if on_sidebar() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
                .text_color(|| theme().foreground)
        })
        .child(icon(glyph, 16.0))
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
    small_button(name, Placement::Top)
        .hover(|s| {
            s.bg(|| if is_desktop() && tokens::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
                .text_color(|| theme().foreground)
        })
        .child(icon(glyph, 16.0))
}

fn dock_badge_bg(tone: icebow_proto::PluginDockBadgeTone) -> AdaptiveColor {
    match tone {
        icebow_proto::PluginDockBadgeTone::Live => tokens::ink(Ink::Live),
        icebow_proto::PluginDockBadgeTone::Attention => tokens::ink(Ink::Attention),
        icebow_proto::PluginDockBadgeTone::Danger => AdaptiveColor::from(theme().destructive),
        icebow_proto::PluginDockBadgeTone::Neutral | icebow_proto::PluginDockBadgeTone::Unknown => {
            AdaptiveColor::from(theme().primary)
        }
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
                        .border_color(|| theme().background)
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
                                .text_color(|| theme().primary_foreground),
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
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    badge: impl Fn() -> Option<icebow_proto::PluginDockBadge> + Copy + 'static,
) -> ButtonElement {
    foot_icon_button(glyph, name)
        .selected(open)
        .style_when(open, |s| {
            s.bg(|| if is_desktop() && tokens::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
                .text_color(|| theme().foreground)
        })
        .child(dock_badge_overlay(badge))
}

/// Sidebar/corner-footer menu button for plugin `dock` overflow or collapsed mode: opens an
/// upward anchored popover menu (or native sheet on mobile), or runs directly when `press_single`
/// is true and only one app is listed.
pub fn foot_menu_button(
    key: &'static str,
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    badge: impl Fn() -> Option<icebow_proto::PluginDockBadge> + Copy + 'static,
    actions: impl Fn() -> Vec<BarAction> + 'static,
    press_single: bool,
) -> AnyElement {
    let menu: BarMenu = Rc::new(actions);
    if press_single {
        let count_menu = menu.clone();
        let many = computed(move || count_menu().len() > 1);
        return dynamic(move || {
            let trigger = foot_dock_button(glyph, name, open, badge);
            if many.get() {
                bar_menu_trigger(key, name, menu.clone(), trigger, Placement::Top, Align::Start)
            } else {
                let menu = menu.clone();
                trigger
                    .test_id(key)
                    .on_press(move || {
                        if let Some(action) = untracked(|| menu()).into_iter().next() {
                            (action.press)();
                        }
                    })
                    .into_element()
            }
        })
        .into_element();
    }
    let trigger = foot_dock_button(glyph, name, open, badge);
    bar_menu_trigger(key, name, menu, trigger, Placement::Top, Align::Start)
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
        .hit_slop(square_hit_slop(side))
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
    let look =
        when(
            move || stands.with(|stands| *stands == Updates::Unheard),
            move || {
                small_button(|| "Check for updates".into(), Placement::Top)
                    .hover(|s| {
                        s.bg(|| {
                            if is_desktop() && tokens::panes() {
                                tokens::ink(Ink::SidebarAccent)
                            } else {
                                theme().muted
                            }
                        })
                        .text_color(|| theme().foreground)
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
                .nav_focus_scoped(crate::keybindings::NavZone::Sidebar, 30, 30, false, move || {
                    on_press();
                    true
                })
                .child(icon(Icon::Update, 14.0))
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
        .child(when(
            move || !said().is_empty(),
            move || label(said, Type::Micro).number_of_lines(1).tabular_nums().text_color(|| theme().muted_foreground),
        ));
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
    nsh_base::tooltip().placement(Placement::Bottom).offset(px(6.0)).child(says)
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
        .hit_slop(square_hit_slop(side))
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

fn small_button_sized(side: f32, name: impl Fn() -> SharedString + Copy + 'static, hint: Placement) -> ButtonElement {
    let scale = motion::press_scale(true);
    nsh_base::button()
        .size(px(side))
        .hit_slop(square_hit_slop(side))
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

fn small_button(name: impl Fn() -> SharedString + Copy + 'static, hint: Placement) -> ButtonElement {
    small_button_sized(tokens::small(), name, hint)
}

fn commit_side() -> f32 {
    if tokens::fingers() { tokens::control() } else { LINE_BUTTON }
}

fn commit_glyph() -> f32 {
    if tokens::fingers() { 22.0 } else { 16.0 }
}

/// Total outer height of the floating bottom tools [`capsule`] and [`capsule_button`]:
/// `52pt` on iOS (`44pt` control + `8pt` glass padding), `56dp` on Android 13+ with native
/// glass (`48dp` control + `8dp` padding), and `58dp` on older Android (`48dp` control + `8dp`
/// padding + `2dp` frosted border).
pub fn capsule_height() -> f32 {
    let base = tokens::control() + 8.0;
    if uses_native_glass() { base } else { base + 2.0 }
}

/// Diameter of inline circular actions (Talk, Stop, Send) and the voice-dictation `Done` pill
/// inside the phone capsule composer (`38pt` on iOS, `42dp` on Android), keeping full platform
/// touch targets (`44×44pt` / `48×48dp`) via `hit_slop`.
pub fn capsule_action_size() -> f32 {
    if os() == nsh_core::platform::Os::Ios { 38.0 } else { 42.0 }
}

/// Vertical and trailing padding inside the phone capsule composer's `1pt` border so its
/// single-row outer height matches [`capsule_height`] and stays concentric with
/// [`capsule_action_size`].
pub fn capsule_inset() -> f32 {
    (capsule_height() - 2.0 - capsule_action_size()) / 2.0
}

fn capsule_action_hit_slop() -> EdgeInsets {
    if is_desktop() {
        return EdgeInsets::all(px(0.0));
    }
    let reach = ((tokens::touch_target() - capsule_action_size()) / 2.0).max(0.0);
    EdgeInsets::all(px(reach))
}

pub fn commit_icon_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> &'static str + 'static,
) -> ButtonElement {
    let side = commit_side();
    square(nsh_base::button())
        .size(px(side))
        .rounded(move || px(side / 2.0))
        .accessibility_label(move || Some(SharedString::from(name())))
        .bg(|| theme().primary)
        .text_color(|| theme().primary_foreground)
        .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
        .disabled_style(|s| s.bg(|| theme().muted).text_color(|| theme().muted_foreground))
        .child(icon_of(glyph, commit_glyph()))
}

/// Circular primary action button inset concentrically inside a single-line `rounded_full()`
/// input of height [`tokens::control`] (`3pt` top/bottom/right clearance on every viewport, while
/// keeping full platform touch targets via `hit_slop`).
pub fn inline_commit_icon_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> &'static str + 'static,
) -> ButtonElement {
    let side = tokens::control() - 6.0;
    let glyph_size = if tokens::fingers() { 18.0 } else { 16.0 };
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
        .accessibility_label(move || Some(SharedString::from(name())))
        .bg(|| theme().primary)
        .text_color(|| theme().primary_foreground)
        .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
        .disabled_style(|s| s.bg(|| theme().muted).text_color(|| theme().muted_foreground))
        .child(icon_of(glyph, glyph_size))
}

/// Compact circular primary action button (`38pt` on iOS / `42dp` on Android, full platform touch
/// target via `hit_slop`) inside the phone capsule composer.
pub fn capsule_commit_icon_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> &'static str + 'static,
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
        .accessibility_label(move || Some(SharedString::from(name())))
        .bg(|| theme().primary)
        .text_color(|| theme().primary_foreground)
        .hover(|s| s.bg(|| tokens::ink(Ink::PrimaryHover)))
        .disabled_style(|s| s.bg(|| theme().muted).text_color(|| theme().muted_foreground))
        .child(icon_of(glyph, 18.0))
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
        .hover(|s| s.bg(|| theme().border))
        .active(move |s| s.bg(|| theme().border).scale(scale))
        .disabled_style(|s| s.bg(|| theme().muted).text_color(|| theme().muted_foreground))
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
        .hover(|s| s.bg(|| theme().border))
        .active(move |s| s.bg(|| theme().border).scale(scale))
        .disabled_style(|s| s.bg(|| theme().muted).text_color(|| theme().muted_foreground))
        .child(icon(glyph, 18.0))
}

/// External circular `+` trigger matching [`capsule_height`] (`52pt` on iOS / `58dp` on Android)
/// beside the phone capsule composer, optionally showing a quiet top-right status dot when context
/// usage crosses the warning threshold.
pub fn capsule_plus_button(
    name: impl Fn() -> SharedString + Copy + 'static,
    alert_dot: impl Fn() -> Option<AdaptiveColor> + Copy + 'static,
) -> ButtonElement {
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
                .border_color(|| theme().background)
                .bg(move || alert_dot().unwrap_or_else(|| tokens::ink(Ink::Attention)))
                .accessibility_elements_hidden(true)
        },
    );
    nsh_base::button()
        .test_id("capsule-plus")
        .relative()
        .size(px(side))
        .hit_slop(square_hit_slop(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .active(move |s| s.bg(|| theme().muted).scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(icon(Icon::Plus, 18.0))
        .child(dot)
}

/// A tool that opens a panel and puts it away (the terminal, the simulator), drawn in the bar
/// where its panel hangs from, filled while its panel is open.
pub fn tool_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    small_icon_button(glyph, name)
        .style_when(open, |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .selected(open)
}

/// The glyph that puts a panel away, pointing back up to the bar.
pub fn away_glyph() -> Icon {
    Icon::ChevronUp
}

pub const LINE_BUTTON: f32 = 28.0;

/// One action inside a [`BarButton`]'s menu.
#[derive(Clone)]
pub struct BarAction {
    pub key: SharedString,
    pub icon: Icon,
    pub symbol: &'static str,
    pub name: SharedString,
    pub checked: bool,
    pub press: Rc<dyn Fn()>,
}

type BarMenu = Rc<dyn Fn() -> Vec<BarAction>>;

type BarBadge = Rc<dyn Fn() -> Option<SharedString>>;

/// A button of the bar the system draws over a page on a phone. iOS draws
/// it as its own, with an SF Symbol; where it does not (Android, headless
/// runs), it is Icebow's, pressing the same.
#[derive(Clone)]
pub struct BarButton {
    key: &'static str,
    icon: Icon,
    symbol: &'static str,
    name: Rc<dyn Fn() -> SharedString>,
    press: Rc<dyn Fn()>,
    menu: Option<BarMenu>,
    press_single: bool,
    shown: Option<Holds>,
    waits: Option<(Holds, &'static str)>,
    open: Option<(Holds, &'static str)>,
    badge: Option<BarBadge>,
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
            menu: None,
            press_single: false,
            shown: None,
            waits: None,
            open: None,
            badge: None,
        }
    }

    /// A bar button that opens a menu of actions instead of pressing directly.
    pub fn menu(
        key: &'static str,
        icon: Icon,
        symbol: &'static str,
        name: impl Fn() -> SharedString + 'static,
        actions: impl Fn() -> Vec<BarAction> + 'static,
    ) -> Self {
        Self {
            key,
            icon,
            symbol,
            name: Rc::new(name),
            press: Rc::new(|| {}),
            menu: Some(Rc::new(actions)),
            press_single: false,
            shown: None,
            waits: None,
            open: None,
            badge: None,
        }
    }

    /// Formats a numeric badge count (`None` when zero, `"1"`..`"99"`, or `"99+"`).
    #[cfg(test)]
    pub fn count_badge(count: usize) -> Option<SharedString> {
        match count {
            0 => None,
            1..=99 => Some(SharedString::from(count.to_string())),
            _ => Some(SharedString::from("99+")),
        }
    }

    /// When a menu currently has only one action, pressing the button runs it directly instead of
    /// opening a 1-item menu.
    pub fn press_single(self) -> Self {
        Self { press_single: true, ..self }
    }

    pub fn shown_when(self, shown: impl Fn() -> bool + 'static) -> Self {
        Self { shown: Some(Rc::new(shown)), ..self }
    }

    /// While `waits`, Icebow's button wears a dot and iOS's shows `symbol`.
    pub fn waiting(self, waits: impl Fn() -> bool + 'static, symbol: &'static str) -> Self {
        Self { waits: Some((Rc::new(waits), symbol)), ..self }
    }

    /// A tool's button: while `open`, the panel it opens is, Icebow's button is filled as
    /// [`tool_button`]'s, and iOS's shows `symbol`.
    pub fn open_while(self, open: impl Fn() -> bool + 'static, symbol: &'static str) -> Self {
        Self { open: Some((Rc::new(open), symbol)), ..self }
    }

    /// Optional badge on iOS header bar buttons (`""` for a dot badge, or short text like `"3"`
    /// or `"99+"`; `None` hides the badge).
    pub fn badge(self, badge: impl Fn() -> Option<SharedString> + 'static) -> Self {
        Self { badge: Some(Rc::new(badge)), ..self }
    }

    /// The SF Symbol it shows now.
    pub(super) fn symbol(&self) -> &'static str {
        match (&self.waits, &self.open) {
            (Some((waits, symbol)), _) if waits() => symbol,
            (_, Some((open, symbol))) if open() => symbol,
            _ => self.symbol,
        }
    }

    /// The badge text shown on iOS header items (`Some("")` for a dot, `Some("3")` for text,
    /// `None` for no badge). Avoids double-badging when `waits` already swaps to a badge symbol.
    fn badge_text(&self) -> Option<SharedString> {
        if let Some(badge) = &self.badge {
            return badge();
        }
        if let Some((waits, symbol)) = &self.waits
            && waits()
            && !symbol.contains("badge")
        {
            return Some(SharedString::default());
        }
        None
    }

    /// Whether this button currently occupies a slot in the navigation bar.
    pub(super) fn visible(&self) -> bool {
        if !self.shown.as_ref().is_none_or(|shown| shown()) {
            return false;
        }
        self.menu.as_ref().is_none_or(|menu| !menu().is_empty())
    }

    /// The system's button, while it is shown.
    pub(super) fn item(&self) -> Option<HeaderItem> {
        if !self.shown.as_ref().is_none_or(|shown| shown()) {
            return None;
        }
        let mut item = HeaderItem::symbol(self.symbol()).key(self.key).label((self.name)().as_str());
        if let Some(text) = self.badge_text() {
            item = item.badge(text.as_str());
        }
        if let Some(menu) = &self.menu {
            let actions = menu();
            if actions.is_empty() {
                return None;
            }
            if self.press_single && actions.len() == 1 {
                let press = actions[0].press.clone();
                return Some(item.on_press(move || press()));
            }
            let entries = actions.into_iter().map(|action| {
                let press = action.press;
                let entry = MenuItem::new(action.name.as_str()).symbol(action.symbol).on_select(move || press());
                if action.checked { entry.checked(true) } else { entry }
            });
            return Some(item.menu(entries));
        }
        let press = self.press.clone();
        Some(item.on_press(move || press()))
    }

    /// Icebow's, while it is shown.
    pub(super) fn drawn(self) -> impl IntoElement {
        let shown = copied(self.shown.clone().unwrap_or_else(|| Rc::new(|| true)));
        when(shown, move || {
            let (name, press) = (copied(self.name.clone()), self.press.clone());
            let mut button = match (&self.waits, &self.open) {
                (Some((waits, _)), _) => waiting_icon_button(self.icon, name, copied(waits.clone())),
                (None, Some((open, _))) => tool_button(self.icon, name, copied(open.clone())),
                (None, None) => small_icon_button(self.icon, name),
            };
            if let Some(badge) = self.badge.clone() {
                let suppressed = self.waits.as_ref().map(|(waits, _)| waits.clone());
                button = button.child(bar_badge_overlay(badge, suppressed, false));
            }
            match self.menu.clone() {
                Some(menu) if self.press_single => {
                    let key = self.key;
                    let icon = self.icon;
                    let waits = self.waits.clone();
                    let open = self.open.clone();
                    let badge = self.badge.clone();
                    let count_menu = menu.clone();
                    let many = computed(move || count_menu().len() > 1);
                    dynamic(move || {
                        let mut button = match (&waits, &open) {
                            (Some((waits, _)), _) => waiting_icon_button(icon, name, copied(waits.clone())),
                            (None, Some((open, _))) => tool_button(icon, name, copied(open.clone())),
                            (None, None) => small_icon_button(icon, name),
                        };
                        if let Some(badge) = badge.clone() {
                            let suppressed = waits.as_ref().map(|(waits, _)| waits.clone());
                            button = button.child(bar_badge_overlay(badge, suppressed, false));
                        }
                        if many.get() {
                            bar_menu_trigger(key, name, menu.clone(), button, Placement::Bottom, Align::End)
                        } else {
                            let menu = menu.clone();
                            button
                                .test_id(key)
                                .on_press(move || {
                                    if let Some(action) = untracked(|| menu()).into_iter().next() {
                                        (action.press)();
                                    }
                                })
                                .into_element()
                        }
                    })
                    .into_element()
                }
                Some(menu) => bar_menu_trigger(self.key, name, menu, button, Placement::Bottom, Align::End),
                None => button.test_id(self.key).on_press(move || press()).into_element(),
            }
        })
    }

    /// Drawn as a round touch target inside a floating bottom [`capsule`].
    fn in_capsule(self) -> impl IntoElement {
        let shown = copied(self.shown.clone().unwrap_or_else(|| Rc::new(|| true)));
        when(shown, move || {
            let scale = motion::press_scale(true);
            let (name, press) = (copied(self.name.clone()), self.press.clone());
            let waits = self.waits.as_ref().map(|(waits, _)| copied(waits.clone()));
            let open = self.open.as_ref().map(|(open, _)| copied(open.clone()));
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
                .child(hint_on(name, Placement::Top))
                .child(icon(self.icon, 18.0));
            if let Some(open) = open {
                button = button.style_when(open, |s| s.bg(|| theme().muted)).selected(open);
            }
            if let Some(waits) = waits {
                button = button.child(when(waits, || {
                    view()
                        .absolute()
                        .top(px(6.0))
                        .right(px(8.0))
                        .size(px(8.0))
                        .rounded_full()
                        .border_2()
                        .border_color(|| theme().background)
                        .bg(|| tokens::ink(Ink::Attention))
                }));
            }
            if let Some(badge) = self.badge.clone() {
                let suppressed = self.waits.as_ref().map(|(waits, _)| waits.clone());
                button = button.child(bar_badge_overlay(badge, suppressed, true));
            }
            match self.menu.clone() {
                Some(menu) => bar_menu_trigger(self.key, name, menu, button, Placement::Top, Align::Start),
                None => button.test_id(self.key).on_press(move || press()).into_element(),
            }
        })
    }
}

fn bar_badge_overlay(badge: BarBadge, suppressed: Option<Holds>, in_capsule: bool) -> impl IntoElement {
    let badge = copied(badge);
    let suppressed = suppressed.map(copied);
    let value = move || {
        if suppressed.is_some_and(|s| s()) {
            return None;
        }
        badge()
    };
    when(
        move || value().is_some(),
        move || {
            let text = move || value().unwrap_or_default();
            let is_dot = move || text().is_empty();
            let (dot_top, dot_right, pill_top, pill_right) =
                if in_capsule { (6.0, 8.0, 3.0, 4.0) } else { (4.0, 4.0, 1.0, 1.0) };
            dynamic(move || {
                if is_dot() {
                    view()
                        .absolute()
                        .top(px(dot_top))
                        .right(px(dot_right))
                        .size(px(8.0))
                        .rounded_full()
                        .border_2()
                        .border_color(|| theme().background)
                        .bg(|| tokens::ink(Ink::Attention))
                        .pointer_events(PointerEvents::None)
                        .accessibility_elements_hidden(true)
                        .into_element()
                } else {
                    view()
                        .absolute()
                        .top(px(pill_top))
                        .right(px(pill_right))
                        .min_w(px(14.0))
                        .h(px(14.0))
                        .px_1()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(|| theme().primary)
                        .pointer_events(PointerEvents::None)
                        .accessibility_elements_hidden(true)
                        .child(
                            label(text, Type::Micro)
                                .tabular_nums()
                                .font_weight(STRONG)
                                .text_color(|| theme().primary_foreground),
                        )
                        .into_element()
                }
            })
        },
    )
}

fn bar_menu_items(actions: &[BarAction]) -> Vec<MenuButtonItem> {
    actions
        .iter()
        .map(|action| {
            let item = MenuButtonItem::new(action.key.clone(), action.name.clone()).icon(action.symbol);
            if action.checked { item.checked(true) } else { item }
        })
        .collect()
}

fn bar_menu_trigger(
    key: &'static str,
    name: impl Fn() -> SharedString + Copy + 'static,
    menu: BarMenu,
    trigger: ButtonElement,
    placement: Placement,
    align: Align,
) -> AnyElement {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        let items = {
            let menu = menu.clone();
            move || bar_menu_items(&menu())
        };
        let select = move |id: &str| {
            if let Some(action) = menu().into_iter().find(|action| action.key.as_ref() == id) {
                (action.press)();
            }
        };
        return system_menu(name, items, select, trigger).test_id(key).into_element();
    }
    let listed = signal(false);
    let list = move || {
        let rows = menu().into_iter().map(|action| {
            let press = action.press;
            let row = nsh_base::button()
                .flex_row()
                .items_center()
                .gap_2p5()
                .px_2()
                .h(px(tokens::control()))
                .rounded(|| tokens::corner(Corner::Small))
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .test_id(action.key.as_ref())
                .accessibility_label(action.name.clone())
                .on_press(move || {
                    listed.set(false);
                    press();
                })
                .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(action.icon, 16.0)))
                .child(label(action.name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1));
            if action.checked {
                row.child(view().flex_shrink_0().text_color(|| tokens::ink(Ink::Live)).child(icon(Icon::Check, 14.0)))
            } else {
                row
            }
        });
        view()
            .w(px(tokens::floating(228.0)))
            .p_1p5()
            .gap_0p5()
            .rounded(|| tokens::corner(Corner::Large))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .children(rows)
    };
    motion::animate_popover(
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open);
                }
            })
            .placement(placement)
            .align(align)
            .offset(px(6.0))
            .margin(px(tokens::MARGIN))
            .trigger(trigger.test_id(key).selected(move || listed.get()))
            .child(dynamic(list)),
        placement,
        align,
    )
    .into_element()
}

fn uses_native_glass() -> bool {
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
            .border_color(|| theme().border)
            .bg(|| theme().card.opacity(0.92))
            .backdrop_blur(px(16.0))
            .shadow_sm()
    }
}

pub(super) fn frosted(pill: View) -> View {
    frosted_surface(pill, false)
}

pub(super) fn frosted_interactive(pill: View) -> View {
    frosted_surface(pill, true)
}

/// Bar buttons Icebow draws, gathered in one floating capsule at the bottom of the list: of glass
/// on iOS and Android 13+, of the card surface frosted elsewhere.
pub fn capsule(buttons: impl IntoIterator<Item = BarButton>) -> View {
    let gathered = view().flex_row().items_center().gap_0p5().p_1().flex_shrink_0().rounded_full();
    frosted_interactive(buttons.into_iter().fold(gathered, |row, button| row.child(button.in_capsule())))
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
        frosted_interactive(view().flex_shrink_0().rounded_full().child(trigger))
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
) -> MenuButtonElement {
    nsh_base::menu_button()
        .items(items)
        .accessibility_label(move || Some(name()))
        .on_select(move |id: &SharedString| on_select(id))
        .child(view().min_w(px(0.0)).flex_shrink(1.0).accessibility_elements_hidden(true).child(content))
}

fn keycap_base(min_width: f32) -> ButtonElement {
    let target = tokens::touch_target();
    let height = (target - 10.0).max(32.0);
    let reach_y = ((target - height) / 2.0).max(0.0);
    let scale = motion::press_scale(true);
    nsh_base::button()
        .min_w(px(min_width))
        .h(px(height))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_color(|| theme().foreground)
        .hit_slop(EdgeInsets { top: px(reach_y), right: px(2.0), bottom: px(reach_y), left: px(2.0) })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .active(move |s| s.bg(|| theme().muted).scale(scale))
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.45))
}

/// A compact tactile keycap inside the floating mobile terminal pill (e.g. `Esc`, `Tab`, `/`, `|`).
pub fn key_button(caption: &'static str, name: &'static str, monospace: bool) -> ButtonElement {
    let face = if monospace {
        mono(caption, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1)
    } else {
        label(caption, Type::Meta).font_weight(FontWeight::MEDIUM).number_of_lines(1)
    };
    keycap_base(34.0).px_2p5().accessibility_label(name).child(face)
}

/// A sticky modifier keycap (`Ctrl`, `Shift`, `Alt`) whose filled primary pill and accessibility
/// selection state show when it is armed for the next key.
pub fn key_toggle_button(
    caption: &'static str,
    name: &'static str,
    armed: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    keycap_base(38.0)
        .px_2p5()
        .accessibility_label(name)
        .selected(armed)
        .style_when(armed, |s| s.bg(|| theme().primary).text_color(|| theme().primary_foreground))
        .child(label(caption, Type::Meta).font_weight(FontWeight::MEDIUM).number_of_lines(1))
}

/// A standalone floating circular glass/frosted action button beside the terminal key pill
/// (e.g. hide/show software keyboard).
pub fn key_circle_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    let side = tokens::touch_target();
    let scale = motion::press_scale(true);
    let trigger = nsh_base::button()
        .size_full()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .active(move |s| s.bg(|| theme().muted).scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .on_press(on_press)
        .child(icon_of(glyph, 17.0));
    frosted_interactive(view().size(px(side)).flex_shrink_0().rounded_full().child(trigger))
}

/// Subtle vertical separator between logical groups of keys inside the floating mobile key pill.
pub fn key_bar_divider() -> View {
    view().w(px(1.0)).h(px(16.0)).mx_0p5().flex_shrink_0().bg(|| theme().border.opacity(0.75))
}

/// Cardinal direction highlighted on [`key_direction_wheel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelDirection {
    Up,
    Down,
    Left,
    Right,
}

impl WheelDirection {
    fn chevron(self) -> Icon {
        match self {
            Self::Up => Icon::ChevronUp,
            Self::Down => Icon::ChevronDown,
            Self::Left => Icon::ChevronLeft,
            Self::Right => Icon::ChevronRight,
        }
    }
}

pub fn key_direction_wheel(
    engaged: impl Fn() -> bool + Copy + 'static,
    active_dir: impl Fn() -> Option<WheelDirection> + Copy + 'static,
    turbo: impl Fn() -> bool + Copy + 'static,
    thumb_x: &AnimatedValue,
    thumb_y: &AnimatedValue,
) -> View {
    let side = tokens::touch_target();
    let last_dir = signal(WheelDirection::Up);
    effect(move || {
        if let Some(dir) = active_dir() {
            last_dir.set(dir);
        }
    });

    let rim_chevron = |dir: WheelDirection, glyph: Icon| {
        let is_active = move || active_dir() == Some(dir);
        view()
            .pointer_events(PointerEvents::None)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .scale(move || if is_active() && !reduce_motion() { 1.22_f32 } else { 1.0 })
            .text_color(move || match active_dir() {
                Some(active) if active == dir => theme().primary,
                Some(_) => theme().muted_foreground.opacity(0.28),
                None if engaged() => theme().foreground.opacity(0.68),
                None => theme().muted_foreground.opacity(0.68),
            })
            .child(icon(glyph, 9.0))
    };

    let puck_active = move || engaged() || active_dir().is_some();
    let puck_halo = view()
        .absolute()
        .size(px(18.0))
        .rounded_full()
        .pointer_events(PointerEvents::None)
        .bind_translate_x(thumb_x)
        .bind_translate_y(thumb_y)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .bg(move || {
            if active_dir().is_some() {
                theme().primary.opacity(0.22)
            } else if engaged() {
                theme().primary.opacity(0.14)
            } else {
                theme().primary.opacity(0.0)
            }
        });

    let puck = view()
        .size(px(10.0))
        .rounded_full()
        .items_center()
        .justify_center()
        .pointer_events(PointerEvents::None)
        .bind_translate_x(thumb_x)
        .bind_translate_y(thumb_y)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .bg(move || if puck_active() { theme().primary } else { theme().foreground });

    let inner = view()
        .relative()
        .size_full()
        .rounded_full()
        .items_center()
        .justify_center()
        .pointer_events(PointerEvents::None)
        .border_1()
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .border_color(move || {
            if active_dir().is_some() {
                theme().primary.opacity(0.36)
            } else if engaged() {
                theme().primary.opacity(0.22)
            } else {
                theme().border.opacity(0.0)
            }
        })
        .bg(move || {
            if active_dir().is_some() {
                theme().primary.opacity(0.16)
            } else if engaged() {
                theme().primary.opacity(0.10)
            } else {
                theme().primary.opacity(0.0)
            }
        })
        .child(view().absolute().top(px(2.5)).child(rim_chevron(WheelDirection::Up, Icon::ChevronUp)))
        .child(view().absolute().bottom(px(2.5)).child(rim_chevron(WheelDirection::Down, Icon::ChevronDown)))
        .child(view().absolute().left(px(2.5)).child(rim_chevron(WheelDirection::Left, Icon::ChevronLeft)))
        .child(view().absolute().right(px(2.5)).child(rim_chevron(WheelDirection::Right, Icon::ChevronRight)))
        .child(puck_halo)
        .child(puck);

    let dial = frosted_interactive(
        view().size(px(side)).flex_shrink_0().rounded_full().pointer_events(PointerEvents::None).child(inner),
    )
    .pointer_events(PointerEvents::None)
    .transition_all()
    .duration(motion::INSTANT)
    .ease_out()
    .scale(move || if engaged() && !reduce_motion() { 1.22_f32 } else { 1.0 });

    let badge_size = 30.0_f32;
    let badge_visible = move || engaged() && active_dir().is_some();
    let indicator = view()
        .absolute()
        .left(px((side - badge_size) * 0.5))
        .bottom(px(side + 12.0))
        .size(px(badge_size))
        .rounded_full()
        .items_center()
        .justify_center()
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .bg(|| theme().primary)
        .text_color(|| theme().primary_foreground)
        .shadow_md()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .opacity(move || if badge_visible() { 1.0_f32 } else { 0.0_f32 })
        .translate_y(move || px(if badge_visible() || reduce_motion() { 0.0 } else { 4.0 }))
        .scale(move || {
            if reduce_motion() {
                1.0_f32
            } else if !badge_visible() {
                0.85_f32
            } else if turbo() {
                1.12_f32
            } else {
                1.0_f32
            }
        })
        .test_id("terminal-direction-wheel-indicator")
        .child(icon_of(move || last_dir.get().chevron(), 15.0));

    view()
        .relative()
        .size(px(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .hit_slop(EdgeInsets { top: px(6.0), right: px(2.0), bottom: px(6.0), left: px(2.0) })
        // Keep the wheel statically layered above sibling key-bar pills so engaging/releasing a
        // touch never reorders native subviews mid-gesture.
        .z_index(10)
        .accessible(true)
        .label("Direction wheel, drag or tap to move cursor")
        .test_id("terminal-direction-wheel")
        .child(dial)
        .child(indicator)
}

/// Floating Liquid Glass / frosted accessory bar sitting above the mobile software keyboard:
/// a horizontally scrollable key pill on the left, the circular direction wheel beside it, and a
/// circular keyboard dismiss button on the trailing edge.
pub fn key_bar_frame<K, W, T>(keys: impl IntoChild<K>, wheel: impl IntoChild<W>, trailing: impl IntoChild<T>) -> View {
    key_bar_frame_with_target(None::<fn() -> SharedString>, keys, wheel, trailing)
}

/// Shared floating Liquid Glass / frosted accessory bar with an optional leading target badge
/// shown on multi-pane tablet layouts (`panes()`) so users always know which terminal receives
/// keys from the single shared bar.
pub fn key_bar_frame_with_target<F, K, W, T>(
    target: Option<F>,
    keys: impl IntoChild<K>,
    wheel: impl IntoChild<W>,
    trailing: impl IntoChild<T>,
) -> View
where
    F: Fn() -> SharedString + Copy + 'static,
{
    let side = tokens::touch_target();
    let target_chip = target.map(|label_fn| {
        when(
            move || tokens::panes() && !label_fn().is_empty(),
            move || {
                view()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1p5()
                    .pl_3()
                    .pr_1()
                    .max_w(px(184.0))
                    .pointer_events(PointerEvents::None)
                    .test_id("terminal-key-bar-target")
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(|| theme().muted_foreground)
                            .child(icon(Icon::Terminal, 13.0)),
                    )
                    .child(
                        label(label_fn, Type::Meta)
                            .font_weight(FontWeight::MEDIUM)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(key_bar_divider())
            },
        )
    });
    let rail = scroll()
        .horizontal()
        .fading_edge_length(|| nsh_core::FadingEdge { start: px(0.0), end: px(24.0) })
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .keyboard_taps(KeyboardTaps::Always)
        .label("Terminal keys")
        .child(view().flex_row().items_center().gap_0p5().pl_1p5().pr_5().h_full().child(keys));
    let pill = frosted_interactive(
        view()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .h(px(side))
            .items_center()
            .rounded_full()
            .overflow_hidden()
            .child(target_chip)
            .child(rail),
    );
    let row = view()
        .flex_row()
        .w_full()
        .items_center()
        .gap_2()
        .style_when(tokens::panes, |s| s.max_w(px(880.0)))
        .child(pill)
        .child(wheel)
        .child(trailing);
    view()
        .flex_shrink_0()
        .w_full()
        .items_center()
        .px_2p5()
        .py_1p5()
        .bg(|| theme().background)
        .style_when(tokens::panes, |s| s.border_t_1().border_color(|| theme().border.opacity(0.5)))
        .test_id("terminal-key-bar")
        .child(row)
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
    fn bar_menu_items_carry_symbols_and_only_tick_open_tools() {
        let actions = vec![
            BarAction {
                key: "look-at-screen".into(),
                icon: Icon::Screen,
                symbol: "display",
                name: "Screen".into(),
                checked: false,
                press: Rc::new(|| {}),
            },
            BarAction {
                key: "terminal-button".into(),
                icon: Icon::Terminal,
                symbol: "terminal",
                name: "Terminal".into(),
                checked: true,
                press: Rc::new(|| {}),
            },
        ];
        let items = bar_menu_items(&actions);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id.as_ref(), "look-at-screen");
        assert_eq!(items[0].icon.as_deref(), Some("display"));
        assert_eq!(items[0].checked, None);
        assert_eq!(items[1].id.as_ref(), "terminal-button");
        assert_eq!(items[1].icon.as_deref(), Some("terminal"));
        assert_eq!(items[1].checked, Some(true));

        let empty = BarButton::menu("computer-tools", Icon::Computer, "display", || "Computer tools".into(), Vec::new);
        assert!(empty.item().is_none(), "an empty bar menu produces no header item");
        let full = BarButton::menu(
            "computer-tools",
            Icon::Computer,
            "display",
            || "Computer tools".into(),
            move || actions.clone(),
        );
        assert!(full.item().is_some(), "a non-empty bar menu produces a native header item");

        let single = BarButton::menu(
            "look-at-screen",
            Icon::Screen,
            "display",
            || "Screen".into(),
            || {
                vec![BarAction {
                    key: "look-at-screen:one".into(),
                    icon: Icon::Screen,
                    symbol: "display",
                    name: "Mac Studio".into(),
                    checked: false,
                    press: Rc::new(|| {}),
                }]
            },
        )
        .press_single();
        assert!(single.item().is_some(), "a single-action press_single bar button produces a direct header item");
    }

    #[test]
    fn bar_button_badges_format_counts_and_avoid_double_badging() {
        assert_eq!(BarButton::count_badge(0), None);
        assert_eq!(BarButton::count_badge(1), Some(SharedString::from("1")));
        assert_eq!(BarButton::count_badge(99), Some(SharedString::from("99")));
        assert_eq!(BarButton::count_badge(100), Some(SharedString::from("99+")));

        let counted = BarButton::new("open-results", Icon::Tray, "tray.full", || "Results".into(), || {})
            .badge(|| BarButton::count_badge(4));
        assert_eq!(counted.badge_text(), Some(SharedString::from("4")));
        assert!(counted.item().is_some());

        let waiting_plain = BarButton::new("screen", Icon::Screen, "monochrome:display", || "Screen".into(), || {})
            .waiting(|| true, "display");
        assert_eq!(waiting_plain.badge_text(), Some(SharedString::default()));

        let waiting_badged_symbol =
            BarButton::new("screen", Icon::Screen, "monochrome:display", || "Screen".into(), || {})
                .waiting(|| true, "display.trianglebadge.exclamationmark");
        assert_eq!(waiting_badged_symbol.badge_text(), None);
    }
}
