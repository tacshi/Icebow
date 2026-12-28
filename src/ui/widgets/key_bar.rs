use crate::i18n::Tr;
use crate::i18n::tr;
use crate::ui::room;
use nsh_base::{ButtonElement, MenuButtonItem, theme};
use nsh_core::{element::IntoChild, prelude::*};

use crate::ui::button::{focus_ring, frosted_interactive};
use crate::ui::layout::system_menu;
use crate::ui::{
    icons::{Icon, icon, icon_of},
    motion, status,
    text::{Type, label, mono},
};

fn keycap_base(min_width: f32) -> ButtonElement {
    let target = room::touch_target();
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
        .text_color(crate::ui::paint::FOREGROUND)
        .hit_slop(EdgeInsets { top: px(reach_y), right: px(2.0), bottom: px(reach_y), left: px(2.0) })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .active(move |s| s.bg(crate::ui::paint::MUTED).scale(scale))
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.45))
}

/// A compact tactile keycap inside the floating mobile terminal pill (e.g. `Home`, `/`, `|`).
pub fn key_button(caption: &'static str, name: &'static str, monospace: bool) -> ButtonElement {
    let face = if monospace {
        mono(caption, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1)
    } else {
        label(crate::i18n::tr_or_literal(caption), Type::Meta).font_weight(FontWeight::MEDIUM).number_of_lines(1)
    };
    keycap_base(34.0).px_2p5().accessibility_label(move || Some(crate::i18n::tr_or_literal(name))).child(face)
}

/// A compact vector-icon keycap inside the floating mobile terminal pill (e.g. `⎋`, `⇥`).
pub fn key_icon_button(glyph: Icon, name: &'static str) -> ButtonElement {
    keycap_base(32.0)
        .px_2()
        .accessibility_label(move || Some(crate::i18n::tr_or_literal(name)))
        .child(icon(glyph, 15.0))
}

/// A sticky vector-icon modifier keycap (`⌃`, `⌥`, `⇧`, `⌘`) whose filled primary pill and
/// accessibility selection state show when it is armed for the next key.
pub fn key_icon_toggle_button(
    glyph: Icon,
    name: &'static str,
    armed: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    keycap_base(32.0)
        .px_2()
        .accessibility_label(move || Some(crate::i18n::tr_or_literal(name)))
        .selected(armed)
        .style_when(armed, |s| s.bg(crate::ui::paint::PRIMARY).text_color(crate::ui::paint::PRIMARY_FG))
        .child(icon(glyph, 15.0))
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
        .accessibility_label(move || Some(crate::i18n::tr_or_literal(name)))
        .selected(armed)
        .style_when(armed, |s| s.bg(crate::ui::paint::PRIMARY).text_color(crate::ui::paint::PRIMARY_FG))
        .child(
            label(crate::i18n::tr_or_literal(caption), Type::Meta).font_weight(FontWeight::MEDIUM).number_of_lines(1),
        )
}

/// A standalone floating circular glass/frosted action button beside the terminal key pill
/// (e.g. hide/show software keyboard).
pub fn key_circle_button(
    glyph: impl Fn() -> Icon + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    let side = room::touch_target();
    let scale = motion::press_scale(true);
    let trigger = nsh_base::button()
        .size_full()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .active(move |s| s.bg(crate::ui::paint::MUTED).scale(scale))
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

/// Pinned leading attach/paste menu button inside the floating mobile terminal pill. `on_shown`
/// hears a menu the app draws open and go.
pub fn key_attach_menu_button(
    items: impl Fn() -> Vec<MenuButtonItem> + 'static,
    uploading: impl Fn() -> bool + 'static,
    on_select: impl Fn(&str) + 'static,
    on_shown: impl Fn(bool) + 'static,
) -> View {
    let target = room::touch_target();
    let face = view()
        .min_w(px(target))
        .h(px(target))
        .px_2p5()
        .rounded_full()
        .items_center()
        .justify_center()
        .text_color(crate::ui::paint::FOREGROUND)
        .child(dynamic(move || {
            if uploading() { status::muted_ring(14.0).into_element() } else { icon(Icon::Attach, 15.0).into_element() }
        }));
    let trigger = system_menu(|| tr("app.widgets_key_bar.attach_or_paste"), items, on_select, face)
        .on_shown(move |shown: &bool| on_shown(*shown))
        .test_id("terminal-key-bar-attach");
    view().flex_row().items_center().child(trigger).child(key_bar_divider())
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
    let side = room::touch_target();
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
        .bg(crate::ui::paint::PRIMARY)
        .text_color(crate::ui::paint::PRIMARY_FG)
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
        .label(Tr("app.widgets_key_bar.direction_wheel_drag_or_tap_to_move_curs"))
        .test_id("terminal-direction-wheel")
        .child(dial)
        .child(indicator)
}

/// Floating Liquid Glass / frosted accessory bar sitting above the mobile software keyboard:
/// a horizontally scrollable key pill on the left, the circular direction wheel beside it, and a
/// circular keyboard dismiss button on the trailing edge.
#[allow(dead_code)]
pub fn key_bar_frame<K, W, T>(keys: impl IntoChild<K>, wheel: impl IntoChild<W>, trailing: impl IntoChild<T>) -> View {
    key_bar_frame_with_leading(None::<fn() -> SharedString>, None::<View>, keys, wheel, trailing)
}

/// Shared floating Liquid Glass / frosted accessory bar with an optional leading target badge
/// shown on multi-pane tablet layouts (`panes()`) so users always know which terminal receives
/// keys from the single shared bar.
#[allow(dead_code)]
pub fn key_bar_frame_with_target<F, K, W, T>(
    target: Option<F>,
    keys: impl IntoChild<K>,
    wheel: impl IntoChild<W>,
    trailing: impl IntoChild<T>,
) -> View
where
    F: Fn() -> SharedString + Copy + 'static,
{
    key_bar_frame_with_leading(target, None::<View>, keys, wheel, trailing)
}

/// Shared floating Liquid Glass / frosted accessory bar with an optional pinned leading control
/// inside the glass pill (e.g. file upload / attach menu) and an optional tablet target badge.
pub fn key_bar_frame_with_leading<F, L, K, W, T>(
    target: Option<F>,
    leading: Option<L>,
    keys: impl IntoChild<K>,
    wheel: impl IntoChild<W>,
    trailing: impl IntoChild<T>,
) -> View
where
    F: Fn() -> SharedString + Copy + 'static,
    L: IntoElement,
{
    let side = room::touch_target();
    let target_chip = target.map(|label_fn| {
        when(
            move || room::panes() && !label_fn().is_empty(),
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
                        view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Terminal, 13.0)),
                    )
                    .child(
                        label(label_fn, Type::Meta)
                            .font_weight(FontWeight::MEDIUM)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(key_bar_divider())
            },
        )
    });
    let has_leading = leading.is_some();
    let leading_slot = leading.map(|el| view().flex_row().flex_shrink_0().items_center().pl_1p5().child(el));
    let rail = scroll()
        .horizontal()
        .fading_edge_length(|| nsh_core::FadingEdge { start: px(0.0), end: px(24.0) })
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .keyboard_taps(KeyboardTaps::Always)
        .label(Tr("app.widgets_key_bar.terminal_keys"))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_0p5()
                .pl(px(if has_leading { 2.0 } else { 6.0 }))
                .pr_5()
                .h_full()
                .child(keys),
        );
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
            .child(leading_slot)
            .child(rail),
    );
    let row = view()
        .flex_row()
        .w_full()
        .items_center()
        .gap_2()
        .style_when(room::panes, |s| s.max_w(px(880.0)))
        .child(pill)
        .child(wheel)
        .child(trailing);
    view()
        .flex_shrink_0()
        .w_full()
        .items_center()
        .px_2p5()
        .py_1p5()
        .bg(crate::ui::paint::BACKGROUND)
        .style_when(room::panes, |s| s.border_t_1().border_color(|| theme().border.opacity(0.5)))
        .test_id("terminal-key-bar")
        .child(row)
}
