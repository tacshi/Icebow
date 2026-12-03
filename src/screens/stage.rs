//! The Right Stage shell: docks live surfaces (Terminal, Simulator, future plugin Canvases) beside
//! the conversation on wide/medium windows, expands to full workspace on demand, supports an
//! internal vertical split (e.g. Canvas/Simulator above Terminal), and degrades to a sheet on
//! phones and narrow windows.

use std::{cell::Cell, rc::Rc};

use nsh_base::theme;
use nsh_core::{
    LayoutAnimation, LayoutCurve, LayoutTransition, keymap::When, platform::Os, prelude::*, time::unix_ms,
};

use crate::{
    desk::Desk,
    stage::{
        MIN_SPLIT_TOTAL_HEIGHT, MIN_STAGE_WIDTH, Presentation, Stage, Surface, SurfaceContext, SurfaceId,
        clamp_split_ratio, clamp_stage_width, should_park_side,
    },
    ui::{
        BASE, Corner, INSTANT, Icon, LineField, MARGIN, Type, across_width, arriving, compact, corner,
        foot_icon_button, icon_of, label, panes, room_above, room_below, wide_stage,
    },
};

const HEAD: f32 = 34.0;
const GRIP: f32 = 6.0;
const DOUBLE_TAP_MS: f64 = 400.0;

fn animate_shell() {
    if !reduce_motion() {
        let slide = LayoutTransition::new(LayoutCurve::EaseOut, BASE);
        animate_layout(LayoutAnimation { create: None, update: Some(slide), delete: None });
    }
}

fn animate_split() {
    if !reduce_motion() {
        let slide = LayoutTransition::new(LayoutCurve::EaseOut, INSTANT);
        animate_layout(LayoutAnimation { create: None, update: Some(slide), delete: None });
    }
}

fn dragged(
    view: View,
    from: impl Fn() + 'static,
    by: impl Fn(Point<Points>) + 'static,
    on_double_tap: impl Fn() + 'static,
) -> View {
    let last_tap = Rc::new(Cell::new(0.0_f64));
    let moved_any = Rc::new(Cell::new(false));
    let moved_start = moved_any.clone();
    let moved_drag = moved_any.clone();
    view.claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            moved_start.set(false);
            from();
        })
        .on_responder_move(move |event: &ResponderEvent| {
            if event.gesture.delta.x.0.abs() > 2.0 || event.gesture.delta.y.0.abs() > 2.0 {
                moved_drag.set(true);
            }
            by(event.gesture.delta);
        })
        .on_responder_release(move |_: &ResponderEvent| {
            if moved_any.get() {
                return;
            }
            let now = unix_ms();
            if now - last_tap.get() <= DOUBLE_TAP_MS {
                last_tap.set(0.0);
                on_double_tap();
            } else {
                last_tap.set(now);
            }
        })
}

/// Coordinates auto-parking of the left Inbox sidebar, pruning unavailable/out-of-scope surfaces,
/// and Stage-level desktop keyboard shortcuts.
pub(crate) fn controller(desk: Desk) {
    let stage = desk.stage();

    // Auto-park left Inbox on medium widths (820..1180px) when Stage opens docked, and restore
    // it when Stage closes or the window widens past WIDE_STAGE_BREAKPOINT.
    let wants_park = computed(move || {
        should_park_side(across_width(), panes(), stage.is_docked() && !desk.glancing())
    });
    let was_parked = Cell::new(false);
    effect(move || {
        let park = wants_park.get();
        let prev = was_parked.replace(park);
        if park == prev {
            return;
        }
        untracked(|| {
            if park {
                if desk.side() {
                    animate_shell();
                    desk.park_side();
                }
            } else if stage.parked_side() {
                animate_shell();
                desk.unpark_side();
            }
        });
    });

    // Animate shell layout when Stage opens or closes in docked mode.
    let docked_visible = computed(move || panes() && stage.is_open() && !desk.glancing());
    let was_visible = Cell::new(false);
    effect(move || {
        let now = docked_visible.get();
        if was_visible.replace(now) != now {
            animate_shell();
        }
    });

    // Prune surfaces that become unavailable or belong to another session.
    effect(move || {
        let active_session = desk.current().open_session().map(|s| s.id);
        let surfaces = stage.surfaces();
        for surface in &surfaces {
            let _ = surface.spec().available.get();
        }
        untracked(|| stage.prune_unavailable(active_session.as_ref()));
    });

    if !is_desktop() {
        return;
    }

    let first = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
    on_key_with("mod+shift+]", first, move |_| {
        if untracked(|| stage.is_open()) {
            stage.cycle(1);
        }
    });
    on_key_with("mod+shift+[", first, move |_| {
        if untracked(|| stage.is_open()) {
            stage.cycle(-1);
        }
    });
    let split_key = if os() == Os::MacOs { "mod+shift+j" } else { "ctrl+shift+`" };
    on_key_with(split_key, first, move |_| {
        if untracked(|| stage.is_open() && panes()) {
            if let Some(candidate) = untracked(|| stage.splittable_candidate()) {
                animate_split();
                stage.toggle_split_below(candidate);
            } else if untracked(|| stage.split_bottom().is_some()) {
                animate_split();
                stage.unsplit();
            }
        }
    });
}

/// Returns keyboard focus to the Line on desktop (or dismisses the touch keyboard) whenever the
/// Stage closes while holding focus.
fn hand_back(whole: ElementRef, stage: Stage, field: LineField) {
    let inside = signal(false);
    whole.on_focus_in(move || {
        inside.set(true);
        field.let_go();
    });
    whole.on_focus_out(move || {
        if untracked(|| stage.is_open()) {
            inside.set(false);
        }
    });
    effect(move || {
        if stage.is_open() {
            untracked(|| field.let_go());
        } else if inside.get_untracked() {
            inside.set(false);
            if is_desktop() {
                field.focus();
            } else {
                dismiss_keyboard();
            }
        }
    });
}

fn fill_button(stage: Stage) -> impl IntoElement {
    let tool = |glyph: Icon, name: &'static str| foot_icon_button(glyph, move || name.into());
    dynamic(move || {
        let full = stage.is_full();
        let (glyph, name) = if full { (Icon::Shrink, "Back to a window") } else { (Icon::Expand, "Fill the window") };
        untracked(|| tool(glyph, name).on_press(move || stage.toggle_full()))
    })
}

fn close_button(label_text: Memo<SharedString>, on_close: impl Fn() + 'static) -> impl IntoElement {
    foot_icon_button(Icon::Close, move || label_text.get()).on_press(on_close)
}

/// Compact top surface switcher shown only when `> 1` surface is open and the Stage is not
/// vertically split.
fn switcher_bar(stage: Stage, can_split: impl Fn() -> bool + Copy + 'static, field: LineField) -> impl IntoElement {
    let open = move || stage.open_order();
    let primary = move || stage.primary();
    let pills = each(
        open,
        |id: &SurfaceId| id.clone(),
        move |id, _| {
            let target = id.get_untracked();
            let chosen = target.clone();
            let selected = computed(move || primary().as_ref() == Some(&target));
            let spec = stage.surface(&chosen).map(|s| s.spec());
            let glyph = spec.as_ref().map_or(Icon::Terminal, |s| s.icon);
            let fallback_title = chosen.0.clone();
            let title = spec.as_ref().map(|s| s.title).unwrap_or_else(|| computed(move || fallback_title.clone()));
            let switch_to = chosen.clone();
            let close_id = chosen.clone();
            let close_aria = spec
                .as_ref()
                .map(|s| s.close_label)
                .unwrap_or_else(|| computed(|| SharedString::from("Close surface")));
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(HEAD - 8.0))
                .pl_2()
                .pr_1()
                .rounded(|| corner(Corner::Small))
                .transition_colors()
                .duration(INSTANT)
                .text_color(move || if selected.get() { theme().foreground } else { theme().muted_foreground })
                .style_when(move || selected.get(), |s| s.bg(|| theme().muted))
                .hover(|s| s.text_color(|| theme().foreground))
                .accessibility_label(move || Some(title.get()))
                .on_press(move || stage.focus_surface(switch_to.clone()))
                .child(icon_of(move || glyph, 12.0))
                .child(label(move || title.get(), Type::Meta).number_of_lines(1))
                .child(
                    foot_icon_button(Icon::Close, move || close_aria.get())
                        .size(px(18.0))
                        .on_press(move || stage.close_surface(&close_id)),
                )
        },
    );
    let split_btn = when(
        move || can_split() && stage.splittable_candidate().is_some(),
        move || {
            foot_icon_button(Icon::Stacked, || "Split below".into()).on_press(move || {
                if let Some(candidate) = untracked(|| stage.splittable_candidate()) {
                    animate_split();
                    stage.toggle_split_below(candidate);
                }
            })
        },
    );
    let close_active = move || {
        if let Some(id) = untracked(|| stage.primary()) {
            stage.close_surface(&id);
        } else {
            stage.close();
        }
        if !untracked(|| stage.is_open()) {
            if is_desktop() {
                field.focus();
            } else {
                dismiss_keyboard();
            }
        }
    };
    let close_label = move || -> SharedString {
        stage
            .primary()
            .and_then(|id| stage.surface(&id))
            .map(|s| s.spec().close_label.get())
            .unwrap_or_else(|| "Hide panel".into())
    };
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(px(HEAD))
        .px_1p5()
        .border_b(px(1.0))
        .border_color(|| theme().border)
        .child(
            scroll()
                .horizontal()
                .flex_1()
                .min_w(px(0.0))
                .label("Stage surfaces")
                .child(view().flex_row().items_center().gap_1().child(pills)),
        )
        .child(split_btn)
        .child(when(move || !compact(), move || fill_button(stage)))
        .child(foot_icon_button(Icon::Close, close_label).on_press(close_active))
}

/// Renders one registered surface pane inside the Stage body container, positioned reactively so
/// switching tabs, splitting, or toggling Full never unmounts a `keep_alive` surface.
fn surface_pane(
    desk: Desk,
    stage: Stage,
    surface: Rc<dyn Surface>,
    panes_active: bool,
    split_active: impl Fn() -> bool + Copy + 'static,
    top_height: impl Fn() -> f32 + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let spec = surface.spec();
    let id = spec.id.clone();
    let id_vis = id.clone();
    let id_pres = id.clone();
    let id_top = id.clone();
    let id_bot = id.clone();
    let id_close = id.clone();
    let keep_alive = spec.keep_alive;

    let active = computed(move || {
        if !stage.is_open() || (panes_active && desk.glancing()) {
            return false;
        }
        let primary = stage.primary();
        if primary.as_ref() == Some(&id_vis) {
            return true;
        }
        split_active() && stage.split_bottom().as_ref() == Some(&id_vis)
    });
    let presentation = computed(move || stage.presentation_of(&id_pres, panes_active, split_active()));
    let ctx = SurfaceContext { stage, presentation, active, field };

    let is_split_top = computed(move || split_active() && stage.primary().as_ref() == Some(&id_top));
    let is_split_bottom = computed(move || split_active() && stage.split_bottom().as_ref() == Some(&id_bot));

    let surface_owns = surface.clone();
    let owns_chrome = computed(move || surface_owns.owns_chrome(presentation.get()));

    let leading = surface.header_leading(ctx);
    let tools = surface.header_tools(ctx);
    let has_own_bar_parts = leading.is_some() || tools.is_some();

    let header_title = {
        let icon = spec.icon;
        let title = spec.title.clone();
        move || {
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(view().text_color(|| theme().muted_foreground).child(icon_of(move || icon, 13.0)))
                .child(label(move || title.get(), Type::Meta).number_of_lines(1).flex_shrink(1.0))
        }
    };

    // Show the pane's header when:
    // - single surface open (unified bar with Fill + Close), OR
    // - split active (each split half owns its own compact bar + Unsplit + Close), OR
    // - multi-tabbed AND this surface provides its own leading/tools (sub-bar below switcher).
    let show_header = move || {
        if owns_chrome.get() {
            return false;
        }
        let multi_tabbed = !split_active() && stage.open_order().len() > 1;
        !multi_tabbed || has_own_bar_parts
    };
    let show_stage_actions = move || split_active() || stage.open_order().len() <= 1;

    let close_aria = spec.close_label;
    let header = {
        let id_close = id_close.clone();
        let leading = leading;
        let tools = tools;
        let leading_el = match leading {
            Some(el) => view().flex_row().flex_1().min_w(px(0.0)).items_center().gap_1().child(el),
            None => header_title(),
        };
        let unsplit = when(move || split_active() && !is_split_bottom.get(), move || {
            foot_icon_button(Icon::Stacked, || "Unsplit panel".into()).on_press(move || {
                animate_split();
                stage.unsplit();
            })
        });
        let fill = when(
            move || !compact() && show_stage_actions() && !is_split_bottom.get(),
            move || fill_button(stage),
        );
        let close = when(show_stage_actions, move || {
            let id_close = id_close.clone();
            close_button(close_aria, move || {
                stage.close_surface(&id_close);
                if !untracked(|| stage.is_open()) {
                    if is_desktop() {
                        field.focus();
                    } else {
                        dismiss_keyboard();
                    }
                }
            })
        });
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .h(px(HEAD))
            .px_1p5()
            .border_b(px(1.0))
            .border_color(|| theme().border)
            .style_when(move || !show_header(), |s| s.hidden())
            .child(leading_el)
            .child(tools)
            .child(unsplit)
            .child(fill)
            .child(close)
    };

    let body_content = if keep_alive {
        surface.body(ctx)
    } else {
        let surface_body = surface.clone();
        when(move || active.get(), move || surface_body.body(ctx)).into_element()
    };

    let inner = view()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || owns_chrome.get(), |s| s.pointer_events(PointerEvents::BoxNone))
        .child(header)
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .relative()
                .style_when(move || owns_chrome.get(), |s| s.pointer_events(PointerEvents::BoxNone))
                .child(body_content),
        );

    let owns_phone_sheet = !panes_active && surface.owns_chrome(Presentation::Sheet);
    let pane_view = view()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .top(move || {
            if is_split_bottom.get() {
                Length::from(px(top_height()))
            } else {
                Length::from(px(0.0))
            }
        })
        .h(move || {
            if is_split_top.get() {
                Length::from(px(top_height()))
            } else {
                auto()
            }
        })
        .bottom(move || {
            if is_split_top.get() {
                auto()
            } else {
                Length::from(px(0.0))
            }
        })
        .overflow_hidden()
        .style_when(move || owns_chrome.get(), |s| s.pointer_events(PointerEvents::BoxNone))
        .style_when(move || !active.get(), |s| s.hidden())
        .style_when(move || is_split_bottom.get(), |s| s.border_t(px(1.0)).border_color(|| theme().border))
        .child(inner);
    if owns_phone_sheet { pane_view } else { pane_view.test_id(id.as_str()) }
}

/// Shared body of the Stage (switcher bar + mounted surfaces + optional vertical split handle).
fn stage_inner(desk: Desk, stage: Stage, panes_active: bool, field: LineField) -> impl IntoElement {
    let room = signal(0.0_f32);
    let split_active = move || panes_active && stage.split_bottom().is_some() && room.get() >= MIN_SPLIT_TOTAL_HEIGHT;
    let top_height = move || {
        let total = room.get();
        let ratio = clamp_split_ratio(stage.split_ratio(), total);
        (total * ratio).round()
    };

    let primary_owns_chrome = move || {
        let Some(id) = stage.primary() else { return false };
        let Some(surface) = stage.surface(&id) else { return false };
        let pres = stage.presentation_of(&id, panes_active, split_active());
        surface.owns_chrome(pres)
    };
    let show_switcher = move || !split_active() && stage.open_order().len() > 1 && !primary_owns_chrome();

    let split_grip = move || {
        let began = signal(0.0_f32);
        let handle = view()
            .absolute()
            .left(px(0.0))
            .right(px(0.0))
            .top(move || px(top_height() - GRIP / 2.0))
            .h(px(GRIP))
            .transition_colors()
            .duration(INSTANT)
            .hover(|s| s.bg(|| theme().ring))
            .test_id("stage-split-resize");
        dragged(
            handle,
            move || began.set(untracked(top_height)),
            move |moved| {
                let total = room.get_untracked();
                if total > 0.0 {
                    let next_top = began.get_untracked() + moved.y.0;
                    stage.set_split_ratio(clamp_split_ratio(next_top / total, total));
                }
            },
            move || stage.reset_split_ratio(),
        )
    };

    let surface_ids = move || stage.surface_ids();
    let host = view()
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .style_when(primary_owns_chrome, |s| s.pointer_events(PointerEvents::BoxNone))
        .on_layout(move |bounds: &Bounds<Points>| {
            if (room.get_untracked() - bounds.size.height.0).abs() > 0.5 {
                room.set(bounds.size.height.0);
            }
        })
        .child(each(
            surface_ids,
            |id: &SurfaceId| id.clone(),
            move |id, _| {
                let id = id.get_untracked();
                stage
                    .surface(&id)
                    .map(|surface| surface_pane(desk, stage, surface, panes_active, split_active, top_height, field))
            },
        ))
        .child(when(split_active, split_grip));

    view()
        .flex_1()
        .min_h(px(0.0))
        .style_when(primary_owns_chrome, |s| s.pointer_events(PointerEvents::BoxNone))
        .child(when(show_switcher, move || {
            switcher_bar(stage, move || panes_active && room.get() >= MIN_SPLIT_TOTAL_HEIGHT, field)
        }))
        .child(host)
}

/// The Right Stage docked in the main flex row (used when `panes()` is true: `>= 820px`).
/// Switches seamlessly between `Docked` (fixed resizable width) and `Full` (`flex_1()`) with zero
/// surface unmounting.
pub(crate) fn docked(
    desk: Desk,
    side_visible: impl Fn() -> bool + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let stage = desk.stage();
    let whole = element_ref();
    hand_back(whole, stage, field);

    let visible = move || stage.is_open() && !desk.glancing();
    let full = move || stage.is_full();
    let min_surface = move || {
        stage
            .primary()
            .and_then(|id| stage.surface(&id))
            .map_or(MIN_STAGE_WIDTH, |s| s.spec().min_width)
    };
    let width = move || {
        let side_up = side_visible() && wide_stage();
        clamp_stage_width(stage.width(), across_width(), side_up, min_surface())
    };

    let resize_grip = move || {
        let began = signal(0.0_f32);
        let handle = view()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .bottom(px(0.0))
            .w(px(GRIP))
            .transition_colors()
            .duration(INSTANT)
            .hover(|s| s.bg(|| theme().ring))
            .test_id("stage-resize");
        dragged(
            handle,
            move || began.set(untracked(width)),
            move |moved| {
                let next = began.get_untracked() - moved.x.0;
                let side_up = untracked(|| side_visible() && wide_stage());
                let clamped = clamp_stage_width(next, untracked(across_width), side_up, untracked(min_surface));
                stage.set_width(clamped);
            },
            move || stage.reset_width(),
        )
    };

    let above = room_above();
    let tablet_top = move || {
        if !is_desktop() && !full() {
            px(above())
        } else {
            px(0.0)
        }
    };

    view()
        .element_ref(&whole)
        .relative()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(|| theme().background)
        .overflow_hidden()
        .pt(tablet_top)
        .style_when(move || !visible(), |s| s.hidden())
        .style_when(full, |s| s.flex_1())
        .style_when(
            move || !full(),
            |s| s.flex_shrink_0().border_l(px(1.0)).border_color(|| theme().border),
        )
        .w(move || if full() { auto() } else { Length::from(px(width())) })
        .test_id("stage")
        .child(stage_inner(desk, stage, true, field))
        .child(when(move || visible() && !full(), resize_grip))
}

/// Sheet / overlay presentation of the Stage on phones and narrow windows (`!panes()`, `< 820px`).
pub(crate) fn sheet(desk: Desk, field: LineField) -> impl IntoElement {
    let stage = desk.stage();
    let whole = element_ref();
    hand_back(whole, stage, field);

    let (lift, shown) = arriving(move || stage.is_open());
    let above = room_above();
    let below = room_below();

    let owns_sheet_chrome = move || {
        stage
            .primary()
            .and_then(|id| stage.surface(&id))
            .is_some_and(|s| s.owns_chrome(Presentation::Sheet))
    };
    let fills_over_line = move || compact() || stage.is_full();

    let panel = view()
        .element_ref(&whole)
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .top(move || {
            if owns_sheet_chrome() {
                px(0.0)
            } else {
                px(above())
            }
        })
        .bottom(move || {
            if owns_sheet_chrome() || fills_over_line() {
                px(0.0)
            } else {
                px(below() + MARGIN)
            }
        })
        .style_when(owns_sheet_chrome, |s| s.pointer_events(PointerEvents::BoxNone))
        .style_when(move || !owns_sheet_chrome(), |s| s.bg(|| theme().background).overflow_hidden())
        .style_when(
            move || !owns_sheet_chrome() && !fills_over_line(),
            |s| s.border_b(px(1.0)).border_color(|| theme().border).shadow_md(),
        )
        .style_when(move || !shown(), |s| s.hidden())
        .bind_motion(&lift)
        .origin_top()
        .test_id("stage")
        .child(stage_inner(desk, stage, false, field));

    view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(panel)
}
