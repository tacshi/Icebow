use super::*;
use crate::i18n::{l, tr};
use crate::ui::room;

fn result_tile(glyph: Reactive<Icon>) -> View {
    view()
        .size(px(28.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .child(icon_of(move || glyph.get(), 15.0))
}

fn result_bar<L, M, T>(
    lead: impl IntoChild<L>,
    glyph: Option<Reactive<Icon>>,
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    middle: Option<impl IntoChild<M>>,
    tools: impl IntoChild<T>,
) -> View {
    let between = middle.is_some();
    let middle = middle.map(|middle| view().flex_1().min_w(px(0.0)).items_start().child(middle));
    let of = of.into_reactive();
    let has_of = of.clone();
    let named = if between { view().flex_shrink_0().max_w(px(220.0)) } else { view().flex_1() };
    let named = named.min_w(px(0.0)).child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1)).child(when(
        move || !has_of.get().is_empty(),
        move || label(of.clone(), Type::Micro).number_of_lines(1).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
    ));
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .border_b(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .child(lead)
        .child(glyph.map(result_tile))
        .child(named)
        .child(middle)
        .child(tools)
}

/// A result over the sessions, which opens as it is made. What it shows changes in place through
/// what it is given bound (closures, signals, regions): made again, it would open again.
#[allow(dead_code)]
pub fn result_frame<T, B>(
    glyph: impl IntoReactive<Icon>,
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
) -> AnyElement {
    result_frame_with(glyph, name, of, None::<View>, on_back, tools, Vec::new(), body)
}

/// A result over the sessions, as `result_frame`, with `middle` in its bar between its name and
/// its tools on a computer, or in the leading slot beside `tools` under the sheet's title bar on
/// a touch device (or below the title bar when `bar_tools` occupy the navigation bar); `bar_tools`,
/// when given, sit in the sheet's own navigation bar beside Close rather than in an extra strip
/// under it.
#[allow(clippy::too_many_arguments)]
pub fn result_frame_with<M, T, B>(
    glyph: impl IntoReactive<Icon>,
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    middle: Option<impl IntoChild<M>>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    bar_tools: Vec<BarButton>,
    body: impl IntoChild<B>,
) -> AnyElement {
    if !is_desktop() {
        return result_sheet_with(name, of, middle, on_back, tools, bar_tools, body, Vec::new()).into_element();
    }
    let opens = motion().entering(motion::result_opens());
    let back = icon_button(Icon::Back, l("app.layout_sheets.back_to_sessions")).on_press(on_back).nav_focus_in_trap(
        0,
        0,
        false,
        move || {
            on_back();
            true
        },
    );
    let bar = result_bar(back, Some(glyph.into_reactive()), name, of, middle, tools);
    view()
        .absolute()
        .inset(px(0.0))
        .bind_motion(&opens)
        .bg(crate::ui::paint::BACKGROUND)
        .test_id("result")
        .child(bar)
        .child(view().flex_1().min_h(px(0.0)).child(body))
        .into_element()
}

/// A result on a phone or a tablet: the system's sheet, under a bar of its
/// own naming it, what it is of and its tools above it.
fn result_sheet<T, B>(
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
    rests: Vec<SheetDetent>,
) -> impl IntoElement {
    result_sheet_with(name, of, None::<View>, on_back, tools, Vec::new(), body, rests)
}

#[allow(clippy::too_many_arguments)]
fn result_sheet_with<M, T, B>(
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    middle: Option<impl IntoChild<M>>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    bar_tools: Vec<BarButton>,
    body: impl IntoChild<B>,
    rests: Vec<SheetDetent>,
) -> impl IntoElement {
    result_sheet_in(name, of, middle, on_back, tools, bar_tools, None::<(bool, fn())>, body, rests)
}

#[allow(clippy::too_many_arguments)]
fn result_sheet_in<M, T, B, F>(
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    middle: Option<impl IntoChild<M>>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    mut bar_tools: Vec<BarButton>,
    expandable: Option<(bool, F)>,
    body: impl IntoChild<B>,
    rests: Vec<SheetDetent>,
) -> impl IntoElement
where
    F: Fn() + Copy + 'static,
{
    let name = name.into_reactive();
    let has_bar_tools = !bar_tools.is_empty();
    let full_screen = expandable.as_ref().is_some_and(|(full, _)| *full);
    if let Some((full, toggle)) = expandable {
        let (icon, symbol, label) = if full {
            (Icon::Shrink, "arrow.down.right.and.arrow.up.left", tr("app.layout_sheets.exit_full_screen"))
        } else {
            (Icon::Expand, "arrow.up.left.and.arrow.down.right", tr("app.layout_sheets.full_screen"))
        };
        bar_tools.push(BarButton::new("toggle-full-screen", icon, symbol, move || label.clone(), toggle));
    }
    let close =
        BarButton::new("close-result", Icon::Close, "xmark", || tr("app.layout_sheets.back_to_sessions"), on_back);
    bar_tools.push(close);
    let (lead, below) = if !has_bar_tools { (middle, None) } else { (None, middle) };
    let head = (!has_bar_tools).then(|| {
        let of = of.into_reactive();
        let has_of = of.clone();
        let of = when(
            move || !has_of.get().is_empty(),
            move || {
                label(of.clone(), Type::Micro)
                    .flex_1()
                    .min_w(px(0.0))
                    .number_of_lines(1)
                    .tabular_nums()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        );
        let left = match lead {
            Some(lead) => view().flex_1().min_w(px(0.0)).flex_row().items_center().gap_2().child(lead).child(of),
            None => view().flex_1().min_w(px(0.0)).child(of),
        };
        view().flex_row().items_center().gap_2().px_4().pt_1().pb_2().child(left).child(tools)
    });
    let middle = below.map(|middle| view().flex_shrink_0().child(middle));
    let shown = || keyboard_height().0 > 0.0;
    let content_ref = element_ref();
    let content_width = signal(0.0_f32);
    nsh_core::element::watch_measure(
        move || content_ref.node(),
        move |m: &nsh_core::Measurement, _root: nsh_core::Size<Points>| {
            let w = m.frame.size.width.0;
            if (content_width.get_untracked() - w).abs() > 0.5 {
                content_width.set(w);
            }
        },
    );
    let book_lead = move || match room::fold_posture() {
        room::FoldPosture::Book { hinge_right, .. } => {
            let measured = content_width.get();
            let win_w = window().width.0;
            if measured <= 0.0 || measured >= win_w - 1.0 { hinge_right } else { 0.0 }
        }
        _ => 0.0,
    };
    let inner = view()
        .flex_1()
        .min_h(px(0.0))
        .px_safe_area()
        .style_with(move |s| {
            let lead = book_lead();
            if lead > 0.0 { s.pl(px(lead)) } else { s }
        })
        .pb_safe_area()
        .style_when(shown, |s| s.pb(px(0.0)))
        .test_id("result")
        .child(head)
        .child(middle)
        .child(view().flex_1().min_h(px(0.0)).child(body));
    let content = view()
        .element_ref(&content_ref)
        .flex_1()
        .min_h(px(0.0))
        .pb_keyboard()
        .when(full_screen, |v| v.bg(crate::ui::paint::BACKGROUND))
        .child(inner);
    let page = stacked("result", Some(PageBar::new(move || name.get()).trail(bar_tools)), on_back, content);
    let folded = move || !matches!(room::fold_posture(), room::FoldPosture::Flat);
    let rests =
        computed(move || if full_screen || folded() { Vec::new() } else { rests_on(room::short_touch(), &rests) });
    let presentation = move || {
        if full_screen || folded() { ModalPresentation::FullScreen } else { ModalPresentation::PageSheet }
    };
    nsh_base::dialog()
        .presentation(presentation)
        .grabber(move || rests.with(|rests| rests.len() > 1))
        .detents(move || rests.get())
        .test_id("sheet")
        .on_cancel(on_back)
        .child(stack(page, None::<View>))
}

/// The heights of `rests` a sheet has on a screen that is `short` or not: half of a short one is a
/// bar and a line or two, so a sheet there opens at its full height.
pub(super) fn rests_on(short: bool, rests: &[SheetDetent]) -> Vec<SheetDetent> {
    match rests {
        [_, .., tallest] if short => vec![*tallest],
        all => all.to_vec(),
    }
}

/// Safe-area and keyboard insets for one page inside a mobile/tablet result sheet.
pub fn sheet_page_body<B>(body: impl IntoChild<B>) -> View {
    let shown = || keyboard_height().0 > 0.0;
    let inner =
        view().flex_1().min_h(px(0.0)).px_safe_area().pb_safe_area().style_when(shown, |s| s.pb(px(0.0))).child(body);
    view().flex_1().min_h(px(0.0)).pb_keyboard().child(inner)
}

/// A touch result sheet hosting a native [`nav_stack`] (`root` with optional pushed `over` page),
/// so pushed detail screens get native iOS swipe-back while pull-down dismisses the sheet. What is
/// `told` shows over either page: the sheet lies over where the app tells it.
pub fn result_sheet_stack<O>(
    root: NavPage,
    over: impl IntoChild<O>,
    told: impl Fn() -> Option<SharedString> + Copy + 'static,
    on_close: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let presentation = move || {
        if matches!(room::fold_posture(), room::FoldPosture::Flat) {
            ModalPresentation::PageSheet
        } else {
            ModalPresentation::FullScreen
        }
    };
    nsh_base::dialog()
        .presentation(presentation)
        .test_id("sheet")
        .on_cancel(on_close)
        .child(view().flex_1().min_h(px(0.0)).test_id("result").child(stack(root, over)).child(toast_in_sheet(told)))
}

const DIALOG: f32 = 520.0;

/// A dialog titled `name`. `of` is a quiet second line for what the title does not say (an account,
/// a session); empty, it is not shown.
pub fn dialog_frame<B>(
    name: impl Into<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_close: impl Fn() + Copy + 'static,
    body: impl IntoChild<B>,
) -> AnyElement {
    dialog_frame_with(name, of, on_close, None::<View>, body)
}

pub fn dialog_frame_with<T, B>(
    name: impl Into<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_close: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
) -> AnyElement {
    let name: SharedString = name.into();
    if !is_desktop() {
        let body = scroll().flex_1().label(name.clone()).child(body);
        let rests = vec![SheetDetent::Medium, SheetDetent::Large];
        return result_sheet(name, of, on_close, tools, body, rests).into_element();
    }
    let name_for_dialog = name.clone();
    let of = of.into_reactive();
    let tools_slot = std::cell::RefCell::new(Some(view().flex_row().items_center().gap_1().child(tools)));
    let body_slot = std::cell::RefCell::new(Some(view().child(body)));
    let trapped_card = crate::keybindings::focus_scope(
        crate::keybindings::NavZone::Session,
        || true,
        true,
        Some(std::rc::Rc::new(move || {
            on_close();
            true
        })),
        move || {
            let close = small_icon_button(Icon::Close, crate::i18n::l("common.close"))
                .on_press(on_close)
                .nav_focus_in_trap(0, 900, false, move || {
                    on_close();
                    true
                });
            let tools_el = tools_slot.borrow_mut().take();
            let body_el = body_slot.borrow_mut().take();
            let actions = view().flex_row().items_center().gap_1().child(tools_el).child(close);
            view()
                .w(|| px(room::floating(DIALOG)))
                .max_h(|| relative(if room::compact() { 0.85 } else { 0.8 }))
                .overflow_hidden()
                .rounded(crate::ui::paint::CORNER_LG)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD)
                .shadow_xl()
                .test_id("dialog")
                .child(
                    result_bar(None::<View>, None, name.clone(), of.clone(), None::<View>, actions).pl(px(room::INSET)),
                )
                .child(scroll().flex_shrink(1.0).min_h(px(0.0)).label(name.clone()).child(body_el))
        },
    );
    let backdrop = overlay()
        .inset_0()
        .focusable(false)
        .bg(|| tokens::ink(Ink::Scrim).opacity(0.45))
        .test_id("backdrop")
        .on_press(on_close);
    let middle = view()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(room::MARGIN))
        .pointer_events(PointerEvents::BoxNone)
        .child(trapped_card);
    let room = overlay()
        .inset_0()
        .pt_safe_area()
        .px_safe_area()
        .pb_safe_area()
        .pointer_events(PointerEvents::BoxNone)
        .child(middle);
    nsh_base::dialog()
        .label(name_for_dialog)
        .animation(ModalAnimation::Fade)
        .on_cancel(on_close)
        .child(backdrop)
        .child(room)
        .into_element()
}
