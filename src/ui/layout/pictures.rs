use crate::i18n::l;
use crate::i18n::tr;
use crate::i18n::{Tr, tr_args};
use crate::ui::room::{self, FoldPosture};
use nsh_core::time::unix_ms;

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub name: SharedString,
    pub src: SharedString,
}

/// The size a picture of `natural` pixels shows at in `room`: whole, and no larger than its
/// pixels, a point to each.
pub(super) fn fitted(natural: (f32, f32), room: (f32, f32)) -> (f32, f32) {
    let (wide, high) = natural;
    if wide <= 0.0 || high <= 0.0 {
        return room;
    }
    let scale = (room.0 / wide).min(room.1 / high).min(1.0);
    (wide * scale, high * scale)
}

/// Whether `at`, in a page of `room`, lands on its picture, shown at `shown` in its middle.
pub(super) fn on_picture(at: Point<Points>, shown: (f32, f32), room: (f32, f32)) -> bool {
    let (left, top) = ((room.0 - shown.0) / 2.0, (room.1 - shown.1) / 2.0);
    (left..=left + shown.0).contains(&at.x.0) && (top..=top + shown.1).contains(&at.y.0)
}

/// Whether `src` is an inline SVG picture (such as an agent sketch).
fn is_svg(src: &str) -> bool {
    src.starts_with("data:image/svg+xml")
}

/// How large the buttons over the dark canvas are drawn: a finger reaches a little beyond.
const SCRIM_BUTTON: f32 = 40.0;

/// A circular translucent icon button over the dark full-screen picture canvas.
fn scrim_icon_button(glyph: impl Fn() -> Icon + 'static, name: impl Fn() -> SharedString + 'static) -> ButtonElement {
    nsh_base::button()
        .size(px(SCRIM_BUTTON))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(|| tokens::ink(Ink::ScrimForeground).opacity(0.14))
        .text_color(|| tokens::ink(Ink::ScrimForeground))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .active(|s| s.bg(|| tokens::ink(Ink::ScrimForeground).opacity(0.24)))
        .hit_slop({
            let reach = px(((room::touch_target() - SCRIM_BUTTON) / 2.0).max(0.0));
            EdgeInsets { top: reach, right: reach, bottom: reach, left: reach }
        })
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(icon_of(glyph, 18.0))
}

const MAX_ZOOM: f32 = 4.0;
const DOUBLE_TAP_ZOOM: f32 = 2.5;
const DOUBLE_TAP_MS: f64 = 280.0;
const SINGLE_TAP_DELAY_MS: u64 = 260;
const MOBILE_BAR_HEIGHT: f32 = 52.0;
const MOBILE_BAR_GAP: f32 = 8.0;

/// Resting stage size and vertical scroll content insets for a mobile full-screen picture page:
/// clears the status bar, floating top bar, home indicator, and horizontal safe-area cutouts while
/// letting the enclosing zoom scroll view expand edge-to-edge when zoomed. Partly folded, the
/// picture rests on the right page of a book, and above the fold of a tabletop.
pub(super) fn mobile_stage(
    room: (f32, f32),
    safe: nsh_core::EdgeInsets,
    posture: FoldPosture,
) -> ((f32, f32), nsh_core::EdgeInsets) {
    let top = safe.top.0 + MOBILE_BAR_HEIGHT + MOBILE_BAR_GAP;
    let bottom = match posture {
        FoldPosture::Tabletop { hinge_top, .. } => (room.1 - hinge_top).max(0.0),
        _ => safe.bottom.0.max(MOBILE_BAR_GAP),
    };
    if let FoldPosture::Book { hinge_right, right_width, .. } = posture {
        let insets =
            nsh_core::EdgeInsets { top: px(top), right: safe.right, bottom: px(bottom), left: px(hinge_right) };
        return ((right_width, (room.1 - top - bottom).max(0.0)), insets);
    }
    let side = safe.left.0.max(safe.right.0);
    let insets = nsh_core::EdgeInsets { top: px(top), right: px(0.0), bottom: px(bottom), left: px(0.0) };
    let size = ((room.0 - side * 2.0).max(0.0), (room.1 - top - bottom).max(0.0));
    (size, insets)
}

/// The [`mobile_stage`] of a viewer of `room` now, clear of what covers the window.
fn mobile_stage_now(room: (f32, f32)) -> ((f32, f32), nsh_core::EdgeInsets) {
    let (mut safe, covered) = (safe_area(), room::occlusion_insets());
    safe.top += covered.top;
    mobile_stage(room, safe, room::fold_posture())
}

/// Whether releasing a downward drag on the full-screen picture viewer (`distance` points down at
/// `velocity_y` points per second, in a viewport `height` tall) should dismiss it.
pub(super) fn picture_swiped_away(cancelled: bool, distance: f32, velocity_y: f32, height: f32) -> bool {
    motion::swipe_committed(cancelled, distance, velocity_y, height, motion::SwipeRule::VERTICAL_DISMISS)
}

/// Duration (ms) and easing for sliding a dismissed picture the rest of the way off screen.
pub(super) fn dismiss_exit(distance: f32, velocity_y: f32, height: f32) -> (f32, Easing) {
    motion::swipe_exit(distance, velocity_y, height, motion::SwipeRule::VERTICAL_DISMISS.flick_velocity)
}

fn flash_feedback(flag: Signal<bool>, gen_store: Stored<u64>) -> std::rc::Rc<dyn Fn()> {
    let generation = gen_store.with(|g| {
        *g += 1;
        *g
    });
    std::rc::Rc::new(move || {
        if gen_store.try_with(|g| *g == generation) == Some(true) {
            let _ = flag.try_set(true);
            spawn(async move {
                timer(std::time::Duration::from_millis(1500)).await;
                if gen_store.try_with(|g| *g == generation) == Some(true) {
                    let _ = flag.try_set(false);
                }
            });
        }
    })
}

fn svg_card_size(room: (f32, f32), natural: Option<(f32, f32)>) -> (f32, f32) {
    let pad = 24.0;
    let avail = ((room.0 - pad * 2.0).max(0.0), (room.1 - pad * 2.0).max(0.0));
    match natural.map(|nat| fitted(nat, avail)) {
        Some((w, h)) if w > 0.0 && h > 0.0 => (w + pad, h + pad),
        _ => (avail.0.max(1.0), avail.1.max(1.0)),
    }
}

#[allow(clippy::too_many_arguments)]
fn mobile_zoom_page(
    framed: View,
    page_index: usize,
    src_is_svg: impl Fn() -> bool + Copy + 'static,
    natural: Signal<Option<(f32, f32)>>,
    room: Signal<(f32, f32)>,
    at: Signal<usize>,
    chrome: Signal<bool>,
    zoomed: Signal<bool>,
    dismissing: Signal<bool>,
    tap_gen: Stored<u64>,
) -> Scroll {
    let zoom_ref = element_ref();
    let page_scale = signal(1.0_f32);
    effect(move || {
        if at.get() != page_index && page_scale.get_untracked() > 1.01 {
            zoom_ref.zoom_to(1.0, None, false);
            page_scale.set(1.0);
        }
    });
    let last_tap = stored(0.0_f64);
    let on_tap = move |event: &PressEvent| {
        if dismissing.get_untracked() {
            return;
        }
        let now = unix_ms();
        let generation = tap_gen.with(|g| {
            *g += 1;
            *g
        });
        let prev = last_tap.with(|t| *t);
        if now - prev <= DOUBLE_TAP_MS {
            last_tap.replace(0.0);
            if page_scale.get_untracked() > 1.05 {
                zoom_ref.zoom_to(1.0, None, !reduce_motion());
            } else {
                zoom_ref.zoom_to(DOUBLE_TAP_ZOOM, Some(event.position), !reduce_motion());
            }
        } else {
            last_tap.replace(now);
            let next = !chrome.get_untracked();
            spawn(async move {
                timer(std::time::Duration::from_millis(SINGLE_TAP_DELAY_MS)).await;
                if tap_gen.try_with(|g| *g == generation) == Some(true) {
                    let _ = chrome.try_set(next);
                }
            });
        }
    };
    let stage = move || mobile_stage_now(room.get()).0;
    let stage_insets = move || mobile_stage_now(room.get()).1;
    let content = framed.style_with(move |s| {
        if src_is_svg() {
            let (w, h) = svg_card_size(stage(), natural.get());
            s.p_3().rounded(crate::ui::paint::CORNER_LG).bg(crate::ui::paint::CARD).overflow_hidden().w(px(w)).h(px(h))
        } else {
            s.w_full().h_full()
        }
    });
    scroll()
        .element_ref(&zoom_ref)
        .w_full()
        .h_full()
        .content_inset(stage_insets)
        .zoom_range(1.0, MAX_ZOOM)
        .center_content(true)
        .bounces_zoom(true)
        .scrollbar(ScrollbarSetting::Hidden)
        .on_scroll(move |moved: &ScrollEvent| {
            let scale = moved.zoom_scale;
            if (scale - page_scale.get_untracked()).abs() > 0.005 {
                page_scale.set(scale);
            }
            if at.get_untracked() == page_index {
                let is_zoomed = scale > 1.01;
                if zoomed.get_untracked() != is_zoomed {
                    zoomed.set(is_zoomed);
                }
            }
        })
        .child(
            view()
                .w(move || px(stage().0))
                .h(move || px(stage().1))
                .items_center()
                .justify_center()
                .focusable(false)
                .test_id(&format!("picture-page-{page_index}"))
                .on_press(on_tap)
                .child(content),
        )
}

fn desktop_picture_page(
    page: View,
    framed: View,
    src_is_svg: impl Fn() -> bool + Copy + 'static,
    shown: impl Fn() -> Option<(f32, f32)> + Copy + 'static,
    room: Signal<(f32, f32)>,
    on_back: impl Fn() + Copy + 'static,
) -> View {
    let framed =
        framed.rounded(crate::ui::paint::CORNER_MD).overflow_hidden().style_when(src_is_svg, |s| s.p_3()).style_with(
            move |s| match shown() {
                Some((wide, high)) => s.w(px(wide)).h(px(high)).bg(crate::ui::paint::CARD),
                None => s.w_full().h_full(),
            },
        );
    let beside = move |pressed: &PressEvent| {
        let room = room.get_untracked();
        if !untracked(shown).is_some_and(|shown| on_picture(pressed.position, shown, room)) {
            on_back();
        }
    };
    page.items_center().justify_center().focusable(false).on_press(beside).child(framed)
}

fn picture_step_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
    at: Signal<usize>,
    count: impl Fn() -> usize + Copy + 'static,
    go: impl Fn(usize) + Copy + 'static,
    to: fn(usize) -> Option<usize>,
) -> View {
    let edge = view().absolute().top_0().bottom_0().justify_center().px_2().pointer_events(PointerEvents::BoxNone);
    let edge = if glyph == Icon::ChevronLeft { edge.left_0() } else { edge.right_0() };
    let goes = move || to(at.get()).is_some_and(|to| to < count());
    edge.child(when(goes, move || {
        let order = if glyph == Icon::ChevronLeft { 10 } else { 20 };
        icon_button(glyph, name)
            .bg(crate::ui::paint::CARD)
            .shadow_lg()
            .on_press(move || {
                if let Some(to) = to(at.get_untracked()) {
                    go(to);
                }
            })
            .nav_focus_in_trap(1, order, false, move || {
                if let Some(to) = to(at.get_untracked()) {
                    go(to);
                }
                true
            })
    }))
}

fn picture_chevrons(
    over: bool,
    chrome: Signal<bool>,
    at: Signal<usize>,
    count: impl Fn() -> usize + Copy + 'static,
    go: impl Fn(usize) + Copy + 'static,
) -> AnyElement {
    when(
        || !room::compact(),
        move || {
            view()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .style_with(|s| match room::fold_posture() {
                    FoldPosture::Tabletop { hinge_top, .. } => s.bottom(px(window().height.0 - hinge_top)),
                    _ => s.bottom(px(0.0)),
                })
                .transition_opacity()
                .duration(motion::INSTANT)
                .ease_out()
                .style_when(move || !over && !chrome.get(), |s| s.opacity(0.0))
                .pointer_events(move || if over || chrome.get() { PointerEvents::BoxNone } else { PointerEvents::None })
                .child(picture_step_button(
                    Icon::ChevronLeft,
                    l("app.layout_pictures.previous_picture"),
                    at,
                    count,
                    go,
                    |at| at.checked_sub(1),
                ))
                .child(picture_step_button(
                    Icon::ChevronRight,
                    l("app.layout_pictures.next_picture"),
                    at,
                    count,
                    go,
                    |at| Some(at + 1),
                ))
        },
    )
    .into_element()
}

#[allow(clippy::too_many_arguments)]
fn mobile_picture_bar(
    chrome: Signal<bool>,
    name: impl Fn() -> SharedString + Copy + 'static,
    count: impl Fn() -> usize + Copy + 'static,
    of: impl Fn() -> SharedString + Copy + 'static,
    close: ButtonElement,
    quote: Option<ButtonElement>,
    copy: Option<ButtonElement>,
    save: ButtonElement,
) -> View {
    let title_col = view()
        .flex_1()
        .min_w(px(0.0))
        .style_with(|s| match room::fold_posture() {
            // The name ends before the fold, with its button and their gaps before it.
            FoldPosture::Book { left_width, .. } => s.max_w(px(left_width - SCRIM_BUTTON - 20.0)),
            _ => s,
        })
        .gap_0p5()
        .pointer_events(PointerEvents::None)
        .child(
            label(name, Type::Step)
                .font_weight(STRONG)
                .number_of_lines(1)
                .text_color(|| tokens::ink(Ink::ScrimForeground)),
        )
        .child(when(
            move || count() > 1,
            move || {
                label(of, Type::Micro)
                    .number_of_lines(1)
                    .tabular_nums()
                    .text_color(|| tokens::ink(Ink::ScrimForeground).opacity(0.72))
            },
        ));
    view()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .pt_safe_area()
        .px_safe_area()
        .pb(px(MOBILE_BAR_GAP))
        .bg_linear_to_b()
        .gradient_from(|| tokens::ink(Ink::Scrim).opacity(0.84))
        .gradient_via(|| tokens::ink(Ink::Scrim).opacity(0.68))
        .gradient_via_position(Percentage(0.75))
        .gradient_to(|| tokens::ink(Ink::Scrim).opacity(0.0))
        .transition_opacity()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(move || !chrome.get(), |s| s.opacity(0.0))
        .pointer_events(move || if chrome.get() { PointerEvents::BoxNone } else { PointerEvents::None })
        .test_id("picture-bar")
        .child(view().h(|| px(room::occlusion_insets().top.0)))
        .child(
            view()
                .style_with(|s| {
                    let covered = room::occlusion_insets();
                    s.ml(covered.left).mr(covered.right)
                })
                .justify_between()
                .h(px(MOBILE_BAR_HEIGHT))
                .px_3()
                .flex_row()
                .items_center()
                .gap_2()
                .child(close)
                .child(title_col)
                .child(view().flex_row().items_center().gap_1p5().child(quote).child(copy).child(save)),
        )
}

#[allow(clippy::too_many_arguments)]
fn mobile_pictures_dialog(
    strip: Scroll,
    chevrons: AnyElement,
    bar: View,
    room: Signal<(f32, f32)>,
    chrome: Signal<bool>,
    zoomed: Signal<bool>,
    dismissing: Signal<bool>,
    tap_gen: Stored<u64>,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    let drag_y = animated_value(0.0);
    let viewport_h = animated_value(room.get_untracked().1.max(320.0));
    effect(move || {
        let h = room.get().1;
        if h > 0.0 {
            viewport_h.set(h);
        }
    });
    let down = drag_y.node().interpolate_with(
        &[0.0, 1.0],
        AnimationOutput::Numbers(vec![0.0, 1.0]),
        Interpolation {
            extrapolate_left: Extrapolate::Clamp,
            extrapolate_right: Extrapolate::Extend,
            easing: Easing::Linear,
        },
    );
    let progress = down.div(&viewport_h).interpolate(&[0.0, 0.5], &[0.0, 1.0]);
    let scrim_opacity = progress.interpolate(&[0.0, 1.0], &[1.0, 0.0]);
    let chrome_opacity = down.interpolate(&[0.0, 24.0], &[1.0, 0.0]);
    let picture_scale = progress.interpolate(&[0.0, 1.0], &[1.0, 0.88]);
    let can_slide = move || !zoomed.get() && !dismissing.get();
    let canvas = view().flex_1().bind_translate_y(&down);
    let canvas = if reduce_motion() { canvas } else { canvas.bind_scale(&picture_scale) }.child(strip);
    let chrome_layer = view()
        .absolute()
        .inset_0()
        .pointer_events(move || if dismissing.get() { PointerEvents::None } else { PointerEvents::BoxNone })
        .bind_opacity(&chrome_opacity)
        .child(chevrons)
        .child(bar);
    let ground = overlay()
        .inset_0()
        .closing(move || dismissing.get())
        .focusable(false)
        .bg(|| tokens::ink(Ink::Scrim))
        .bind_opacity(&scrim_opacity);
    let front = overlay()
        .inset_0()
        .closing(move || dismissing.get())
        .pan_values(None, Some(&drag_y))
        .pan_enabled(can_slide)
        .pan_scroll_handoff(can_slide)
        .on_pan_start(move |_: &PanEvent| {
            tap_gen.with(|g| *g += 1);
        })
        .on_pan_end(move |event: &PanEvent| {
            if dismissing.get_untracked() {
                return;
            }
            let distance = event.value_y.unwrap_or(event.translation.y.0);
            let height = room.get_untracked().1.max(320.0);
            if picture_swiped_away(event.cancelled, distance, event.velocity_y, height) {
                dismissing.set(true);
                if reduce_motion() || distance >= height - 1.0 {
                    on_back();
                } else {
                    let (ms, easing) = dismiss_exit(distance, event.velocity_y, height);
                    spawn(async move {
                        let _ = drag_y.timing(height, ms, easing).await;
                        on_back();
                    });
                }
                return;
            }
            if distance <= 0.0 || reduce_motion() {
                drag_y.set(0.0);
            } else {
                let _ = drag_y.spring(0.0, motion::swipe_spring(event.velocity_y));
            }
        })
        .child(canvas)
        .child(chrome_layer);
    nsh_base::dialog()
        .label(Tr("app.layout_pictures.pictures"))
        .animation(move || if dismissing.get() { ModalAnimation::None } else { ModalAnimation::Fade })
        .presentation(ModalPresentation::FullScreen)
        .supported_orientations([Orientation::Portrait, Orientation::Landscape])
        .status_bar_translucent(true)
        .status_bar(move || {
            StatusBarSetting::default().foreground(StatusBarStyle::Light).hidden(!chrome.get()).animated(true)
        })
        .on_cancel(on_back)
        .child(ground)
        .child(front)
        .into_element()
}

fn desktop_pictures_dialog(
    strip: Scroll,
    chevrons: AnyElement,
    name: impl Fn() -> SharedString + Copy + 'static,
    count: impl Fn() -> usize + Copy + 'static,
    of: impl Fn() -> SharedString + Copy + 'static,
    corner: View,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    let caption = view()
        .self_center()
        .max_w(relative(1.0))
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1p5()
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(crate::ui::paint::CARD)
        .shadow_lg()
        .pointer_events(PointerEvents::None)
        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(when(
            move || count() > 1,
            move || label(of, Type::Micro).number_of_lines(1).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
        ));
    let stage = view()
        .flex_1()
        .gap_3()
        .style_with(|s| s.px(px(if room::compact() { room::MARGIN } else { TURNERS })))
        .pt(px(CLOSER))
        .pb_4()
        .pointer_events(PointerEvents::BoxNone)
        .child(strip)
        .child(caption);
    let backdrop = overlay()
        .inset_0()
        .focusable(false)
        .bg(|| tokens::ink(Ink::Scrim).opacity(0.78))
        .test_id("backdrop")
        .on_press(on_back);
    let front = overlay()
        .inset_0()
        .pt_safe_area()
        .px_safe_area()
        .pb_safe_area()
        .pointer_events(PointerEvents::BoxNone)
        .child(stage)
        .child(chevrons)
        .child(corner);
    nsh_base::dialog()
        .label(Tr("app.layout_pictures.pictures"))
        .animation(ModalAnimation::Fade)
        .on_cancel(on_back)
        .child(backdrop)
        .child(front)
        .into_element()
}

/// Pictures to look at one after another, from the `first`.
pub fn pictures(
    all: impl Fn() -> Vec<Shot> + Copy + 'static,
    first: usize,
    on_copy: impl Fn(Shot, std::rc::Rc<dyn Fn()>) + Copy + 'static,
    on_save: impl Fn(Shot, std::rc::Rc<dyn Fn()>) + Copy + 'static,
    on_quote: Option<impl Fn(Shot) + Clone + 'static>,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    let over = is_desktop();
    let pager = element_ref();
    let room = signal((0.0_f32, 0.0_f32));
    let last_width = stored(0.0_f32);
    let at = signal(first);
    let chrome = signal(true);
    let zoomed = signal(false);
    let dismissing = signal(false);
    let tap_gen = stored(0_u64);
    let count = move || all().len();
    let go = move |to: usize| {
        let to = to.min(count().saturating_sub(1));
        at.set(to);
        zoomed.set(false);
        let x = Points(to as f32 * room.get_untracked().0);
        pager.scroll_to(Point::new(x, Points(0.0)), !reduce_motion());
    };
    let page = move |shot: ReadSignal<(usize, Shot)>, _| {
        let page_index = shot.with_untracked(|(index, _)| *index);
        let name = move || shot.with(|(_, shot)| shot.name.clone());
        let src_is_svg = move || shot.with(|(_, shot)| is_svg(&shot.src));
        let natural = signal(None::<(f32, f32)>);
        let shown = move || natural.get().map(|natural| fitted(natural, room.get()));
        let picture = image(move || nsh_core::element::ImageSrc::from(shot.with(|(_, shot)| shot.src.clone())))
            .flex_1()
            .object_fit(nsh_core::ResizeMode::Contain)
            .fade_duration(motion::INSTANT)
            .on_load(move |size: &Size<DevicePixels>| natural.set(Some((size.width.0 as f32, size.height.0 as f32))));
        let framed = view()
            .accessible(true)
            .label(move || tr_args("app.layout_pictures.picture_name", &[("name", &name())]))
            .child(picture);
        let page = view().w(move || px(room.get().0)).h_full();
        if !over {
            return page.child(mobile_zoom_page(
                framed, page_index, src_is_svg, natural, room, at, chrome, zoomed, dismissing, tap_gen,
            ));
        }
        desktop_picture_page(page, framed, src_is_svg, shown, room, on_back)
    };
    let strip = move || {
        scroll()
            .horizontal()
            .paging(true)
            .scrollable(move || over || (!zoomed.get() && !dismissing.get()))
            .scrollbar(ScrollbarSetting::Hidden)
            .flex_1()
            .element_ref(&pager)
            .test_id("pictures")
            .label(Tr("app.layout_pictures.pictures"))
            .on_layout(move |bounds: &Bounds<Points>| {
                let (w, h) = (bounds.size.width.0, bounds.size.height.0);
                room.set((w, h));
                if (w - last_width.with(|lw| *lw)).abs() > 0.5 {
                    last_width.replace(w);
                    let x = Points(at.get_untracked() as f32 * w);
                    pager.scroll_to(Point::new(x, Points(0.0)), false);
                }
            })
            .on_scroll(move |moved: &ScrollEvent| {
                let width = room.get_untracked().0;
                if width > 0.0 {
                    let shown = (moved.offset.x.0 / width).round().max(0.0) as usize;
                    if shown != at.get_untracked() {
                        at.set(shown);
                        zoomed.set(false);
                    }
                }
            })
            .child(view().flex_row().h_full().child(each(
                move || all().into_iter().enumerate().collect::<Vec<_>>(),
                |(index, _): &(usize, Shot)| *index,
                page,
            )))
    };
    let options = || KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() };
    let copied = signal(false);
    let copy_gen = stored(0_u64);
    let saved = signal(false);
    let save_gen = stored(0_u64);
    effect(move || {
        let _ = at.get();
        copy_gen.with(|g| *g += 1);
        copied.set(false);
        save_gen.with(|g| *g += 1);
        saved.set(false);
    });
    let copy_current = move || {
        if let Some(shot) = untracked(all).get(at.get_untracked()).cloned() {
            on_copy(shot, flash_feedback(copied, copy_gen));
        }
    };
    let save_current = move || {
        if let Some(shot) = untracked(all).get(at.get_untracked()).cloned() {
            on_save(shot, flash_feedback(saved, save_gen));
        }
    };
    on_key_with("left", options(), move |_| go(at.get_untracked().saturating_sub(1)));
    on_key_with("right", options(), move |_| go(at.get_untracked() + 1));
    if over {
        on_key_with("mod+c", options(), move |_| copy_current());
    }
    let quote_current: Option<std::rc::Rc<dyn Fn()>> = on_quote.map(|on_quote| {
        std::rc::Rc::new(move || {
            if let Some(shot) = untracked(all).get(at.get_untracked()).cloned() {
                on_quote(shot);
            }
        }) as std::rc::Rc<dyn Fn()>
    });
    let quote_label = || tr("app.layout_pictures.quote_picture");
    let copy_glyph = move || if copied.get() { Icon::Check } else { Icon::Copy };
    let copy_label = move || -> SharedString {
        if copied.get() { tr("common.copied") } else { tr("app.layout_pictures.copy_picture") }
    };
    let save_glyph = move || if saved.get() { Icon::Check } else { Icon::Download };
    let save_label = move || -> SharedString {
        if saved.get() { tr("common.saved") } else { tr("app.layout_pictures.save_picture") }
    };
    let name = move || all().get(at.get()).map(|shot| shot.name.clone()).unwrap_or_default();
    let of = move || tr_args("i18n_fixes.index_of_total", &[("index", &(at.get() + 1)), ("total", &count())]);
    if !over {
        let chevrons = picture_chevrons(over, chrome, at, count, go);
        let close = scrim_icon_button(|| Icon::Close, || tr("common.close")).test_id("close-picture").on_press(on_back);
        let quote = quote_current.as_ref().map(|quote| {
            let quote = std::rc::Rc::clone(quote);
            scrim_icon_button(|| Icon::Quote, quote_label).test_id("quote-picture").on_press(move || quote())
        });
        let copy = (!cfg!(target_os = "android"))
            .then(|| scrim_icon_button(copy_glyph, copy_label).test_id("copy-picture").on_press(copy_current));
        let save = scrim_icon_button(save_glyph, save_label).test_id("save-picture").on_press(save_current);
        let bar = mobile_picture_bar(chrome, name, count, of, close, quote, copy, save);
        return mobile_pictures_dialog(strip(), chevrons, bar, room, chrome, zoomed, dismissing, tap_gen, on_back);
    }
    crate::keybindings::focus_scope(
        crate::keybindings::NavZone::Session,
        || true,
        true,
        Some(std::rc::Rc::new(move || {
            on_back();
            true
        })),
        move || {
            let chevrons = picture_chevrons(over, chrome, at, count, go);
            let copy = icon_button_of(copy_glyph, copy_label)
                .bg(crate::ui::paint::CARD)
                .shadow_lg()
                .test_id("copy-picture")
                .on_press(copy_current)
                .nav_focus_in_trap(0, 20, false, move || {
                    copy_current();
                    true
                });
            let save = icon_button_of(save_glyph, save_label)
                .bg(crate::ui::paint::CARD)
                .shadow_lg()
                .test_id("save-picture")
                .on_press(save_current)
                .nav_focus_in_trap(0, 30, false, move || {
                    save_current();
                    true
                });
            let quote = quote_current.as_ref().map(|quote| {
                let quote_press = std::rc::Rc::clone(quote);
                let quote_nav = std::rc::Rc::clone(quote);
                icon_button(Icon::Quote, l("app.layout_pictures.quote_picture"))
                    .bg(crate::ui::paint::CARD)
                    .shadow_lg()
                    .test_id("quote-picture")
                    .on_press(move || quote_press())
                    .nav_focus_in_trap(0, 10, false, move || {
                        quote_nav();
                        true
                    })
            });
            let close = icon_button(Icon::Close, l("common.close"))
                .bg(crate::ui::paint::CARD)
                .shadow_lg()
                .on_press(on_back)
                .nav_focus_in_trap(0, 40, true, move || {
                    on_back();
                    true
                });
            let corner = view()
                .absolute()
                .top_2()
                .right_2()
                .flex_row()
                .items_center()
                .gap_2()
                .child(quote)
                .child(copy)
                .child(save)
                .child(close);
            desktop_pictures_dialog(strip(), chevrons, name, count, of, corner, on_back)
        },
    )
}
