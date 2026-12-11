//! The Right Stage shell: docks live surfaces (Terminal, Simulator, future plugin Canvases) beside
//! the conversation on wide/medium windows, expands to full workspace on demand, supports an
//! internal vertical split (e.g. Canvas/Simulator above Terminal), and degrades to a sheet on
//! phones and narrow windows.

use std::{cell::Cell, rc::Rc};

use nsh_base::theme;
use nsh_core::{LayoutAnimation, LayoutCurve, LayoutTransition, prelude::*, time::unix_ms};

use crate::{
    desk::Desk,
    keybindings::ActionId,
    stage::{
        MIN_SPLIT_TOTAL_HEIGHT, MIN_STAGE_WIDTH, Presentation, Shown, Stage, Surface, SurfaceContext, SurfaceId,
        clamp_split_ratio, clamp_stage_width, should_park_side,
    },
    ui::{
        Corner, INSTANT, Icon, LineField, MARGIN, SwipeRule, Type, across_width, arriving, compact, corner, icon_of,
        label, panes, room_above, room_below, small_icon_button, stage_slides_in, stage_slides_out, swipe_committed,
        swipe_exit, swipe_spring, wide_stage,
    },
};

const HEAD: f32 = 34.0;
const GRIP: f32 = 6.0;
const DOUBLE_TAP_MS: f64 = 400.0;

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
    on_done: impl Fn() + 'static,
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
                on_done();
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
    let wants_park = computed(move || should_park_side(across_width(), panes(), stage.is_docked() && !desk.glancing()));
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
                    desk.set_side(Some(false));
                }
            } else if stage.parked_side() {
                desk.set_side(Some(true));
            }
        });
    });

    // Prune surfaces that become unavailable or belong to another session.
    effect(move || {
        let active_session = desk.current().open_session().map(|s| s.id);
        let surfaces = stage.surfaces();
        for (spec, _) in &surfaces {
            let _ = spec.available.get();
        }
        untracked(|| stage.prune_unavailable(active_session.as_ref()));
    });

    // Clear Stage's companion session target when the user closes the Session surface via Stage's
    // close button (or closes Stage altogether), and close it if the session disappears.
    let session_surface_id = SurfaceId::session();
    let was_session_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&session_surface_id);
        let prev = was_session_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_beside());
        }
    });
    effect(move || {
        if let Some((host, id)) = stage.beside()
            && host.has_sessions()
            && host.session(&id).is_none()
        {
            untracked(|| stage.close_beside());
        }
    });

    // Clear the opened file when the user closes the File surface via Stage's close button (or
    // closes Stage altogether).
    let file_surface_id = SurfaceId::file();
    let was_file_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&file_surface_id);
        let prev = was_file_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_opened_file());
        }
    });

    // Clear the opened GitHub item when the user closes the GitHub surface via Stage's close
    // button (or closes Stage altogether).
    let github_surface_id = SurfaceId::github();
    let was_github_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&github_surface_id);
        let prev = was_github_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_opened_github_item());
        }
    });

    // Clear the opened plan when the user closes the Plan surface via Stage's close button (or
    // closes Stage altogether).
    let plan_surface_id = SurfaceId::plan();
    let was_plan_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&plan_surface_id);
        let prev = was_plan_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_opened_plan());
        }
    });

    // Open Changes in Right Stage whenever any host opens `shown` (from Results tray, Command
    // Palette, etc.), and clear `host.close_result()` when Stage closes the Changes surface.
    let changes_surface_id = SurfaceId::changes();
    let changes_open_id = changes_surface_id.clone();
    let last_changes_req = Cell::new(None::<(std::path::PathBuf, alton_proto::SessionId, bool)>);
    effect(move || {
        let active = desk.hosts().into_iter().find_map(|host| {
            let shown = host.shown()?;
            Some((host, shown.session, shown.loaded))
        });
        let key = active.as_ref().map(|(h, s, loaded)| (h.place().home().clone(), s.clone(), *loaded));
        let prev = last_changes_req.replace(key.clone());
        if let Some((host, _, loaded)) = active {
            let freshly_requested = !loaded || prev.is_none();
            if freshly_requested || !untracked(|| stage.is_surface_open(&changes_open_id)) {
                untracked(|| stage.sync_changes_in_stage(host));
            }
        }
    });
    let was_changes_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&changes_surface_id);
        let prev = was_changes_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_opened_changes());
        }
    });

    // Open Handed/Attached files in Right Stage whenever any host opens `files` (from Results
    // tray, Command Palette, etc.), and clear `host.close_files()` when Stage closes the surface.
    let files_surface_id = SurfaceId::files();
    let files_open_id = files_surface_id.clone();
    let last_files_req = Cell::new(None::<(std::path::PathBuf, alton_proto::SessionId, bool, bool)>);
    effect(move || {
        let active = desk.hosts().into_iter().find_map(|host| {
            let files = host.files()?;
            Some((host, files.session, files.attached, files.from.is_some()))
        });
        let key =
            active.as_ref().map(|(h, s, attached, loaded)| (h.place().home().clone(), s.clone(), *attached, *loaded));
        let prev = last_files_req.replace(key);
        if let Some((host, session, attached, loaded)) = active {
            let switched_kind = prev.as_ref().is_some_and(|(_, ps, pa, _)| *ps != session || *pa != attached);
            let freshly_requested = !loaded || prev.is_none() || switched_kind;
            if freshly_requested || !untracked(|| stage.is_surface_open(&files_open_id)) {
                untracked(|| stage.sync_handed_files_in_stage(host));
            }
        }
    });
    let was_files_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&files_surface_id);
        let prev = was_files_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_opened_handed_files());
        }
    });

    // Clear the opened preview when the user closes the Preview surface via Stage's close button
    // (or closes Stage altogether), freeing the OS WebView and reporting status to the host.
    let preview_surface_id = SurfaceId::preview();
    let was_preview_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&preview_surface_id);
        let prev = was_preview_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_opened_preview());
        }
    });

    if !is_desktop() {
        return;
    }

    let kb = desk.keybindings();
    kb.register_action(ActionId::StageNextSurface, move || {
        if untracked(|| stage.is_open()) {
            stage.cycle(1, panes());
            true
        } else {
            false
        }
    });
    kb.register_action(ActionId::StagePrevSurface, move || {
        if untracked(|| stage.is_open()) {
            stage.cycle(-1, panes());
            true
        } else {
            false
        }
    });
    kb.register_action(ActionId::StageToggleSplit, move || {
        if untracked(|| stage.is_open() && panes()) {
            if let Some(candidate) = untracked(|| stage.splittable_candidate()) {
                animate_split();
                stage.toggle_split_below(candidate);
                return true;
            } else if untracked(|| stage.split_bottom().is_some()) {
                animate_split();
                stage.unsplit();
                return true;
            }
        }
        false
    });
    kb.register_action(ActionId::StageClose, move || {
        if untracked(|| stage.is_open()) {
            stage.close();
            true
        } else {
            false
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
            let keep_line_focus = is_desktop()
                && untracked(|| {
                    matches!(
                        stage.primary(),
                        Some(id)
                            if id == SurfaceId::file()
                                || id == SurfaceId::github()
                                || id == SurfaceId::plan()
                                || id == SurfaceId::changes()
                                || id == SurfaceId::files()
                    )
                });
            if !keep_line_focus {
                untracked(|| field.let_go());
            }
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
    let tool = |glyph: Icon, name: &'static str| small_icon_button(glyph, move || name.into());
    dynamic(move || {
        let full = stage.is_full();
        let (glyph, name) = if full { (Icon::Shrink, "Back to a window") } else { (Icon::Expand, "Fill the window") };
        untracked(|| tool(glyph, name).on_press(move || stage.toggle_full()))
    })
}

fn close_button(label_text: Memo<SharedString>, on_close: impl Fn() + 'static) -> impl IntoElement {
    small_icon_button(Icon::Close, move || label_text.get()).on_press(on_close)
}

/// Compact top surface switcher shown whenever the top pane has `> 1` open surface (including
/// while vertically split, where the bottom pane owns its own header).
fn switcher_bar(
    stage: Stage,
    shown: Shown,
    split_active: impl Fn() -> bool + Copy + 'static,
    can_split: impl Fn() -> bool + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let open = move || shown.switcher_tabs(split_active());
    let primary = move || shown.primary();
    let pills = each(
        open,
        |id: &SurfaceId| id.clone(),
        move |id, _| {
            let target = id.get_untracked();
            let chosen = target.clone();
            let selected = computed(move || primary().as_ref() == Some(&target));
            let spec = stage.spec_of(&chosen);
            let glyph = spec.as_ref().map_or(Icon::Terminal, |s| s.icon);
            let fallback_title = chosen.0.clone();
            let title = spec.as_ref().map(|s| s.title).unwrap_or_else(|| computed(move || fallback_title.clone()));
            let switch_to = chosen.clone();
            let close_id = chosen.clone();
            let tab_test_id = format!("stage-tab-{}", chosen.as_str());
            let close_aria = spec
                .as_ref()
                .map(|s| s.close_label)
                .unwrap_or_else(|| computed(|| SharedString::from("Close surface")));
            crate::ui::pressable()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .h(px(HEAD - 8.0))
                .max_w(px(180.0))
                .overflow_hidden()
                .pl_2()
                .pr_1()
                .rounded(|| corner(Corner::Small))
                .transition_colors()
                .duration(INSTANT)
                .text_color(move || if selected.get() { theme().foreground } else { theme().muted_foreground })
                .style_when(move || selected.get(), |s| s.bg(|| theme().muted))
                .hover(|s| s.text_color(|| theme().foreground))
                .accessibility_label(move || Some(title.get()))
                .test_id(&tab_test_id)
                .on_press(move || stage.focus_surface(switch_to.clone()))
                .child(view().flex_shrink_0().child(icon_of(move || glyph, 12.0)))
                .child(label(move || title.get(), Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
                .child(
                    small_icon_button(Icon::Close, move || close_aria.get())
                        .size(px(18.0))
                        .flex_shrink_0()
                        .hit_slop(EdgeInsets::all(px(if is_desktop() { 4.0 } else { 13.0 })))
                        .on_press(move || stage.close_surface(&close_id)),
                )
        },
    );
    let split_btn = when(
        move || !split_active() && can_split() && stage.splittable_candidate().is_some(),
        move || {
            small_icon_button(Icon::Stacked, || "Split below".into()).on_press(move || {
                if let Some(candidate) = untracked(|| stage.splittable_candidate()) {
                    animate_split();
                    stage.toggle_split_below(candidate);
                }
            })
        },
    );
    let unsplit_btn = when(split_active, move || {
        small_icon_button(Icon::Stacked, || "Unsplit panel".into()).on_press(move || {
            animate_split();
            stage.unsplit();
        })
    });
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
        shown
            .primary()
            .and_then(|id| stage.spec_of(&id))
            .map(|spec| spec.close_label.get())
            .unwrap_or_else(|| "Hide panel".into())
    };
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(px(HEAD))
        .px_1p5()
        .bg(|| theme().muted.opacity(0.22))
        .border_b(px(1.0))
        .border_color(|| theme().border.opacity(0.6))
        .test_id("stage-switcher")
        .child(
            scroll()
                .horizontal()
                .flex_1()
                .min_w(px(0.0))
                .label("Stage surfaces")
                .child(view().flex_row().items_center().gap_1().child(pills)),
        )
        .child(split_btn)
        .child(unsplit_btn)
        .child(when(move || !compact(), move || fill_button(stage)))
        .child(small_icon_button(Icon::Close, close_label).on_press(close_active))
}

/// Renders one registered surface pane inside the Stage body container, positioned reactively so
/// switching tabs, splitting, or toggling Full never unmounts a `keep_alive` surface.
#[allow(clippy::too_many_arguments)]
fn surface_pane(
    desk: Desk,
    stage: Stage,
    shown: Shown,
    spec: crate::stage::SurfaceSpec,
    surface: Rc<dyn Surface>,
    panes_active: bool,
    split_active: impl Fn() -> bool + Copy + 'static,
    top_height: impl Fn() -> f32 + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let id = spec.id.clone();
    let id_vis = id.clone();
    let id_pres = id.clone();
    let id_top = id.clone();
    let id_bot = id.clone();
    let id_close = id.clone();
    let keep_alive = spec.keep_alive;

    let active = computed(move || {
        if !shown.is_open() || (panes_active && desk.glancing()) {
            return false;
        }
        let primary = shown.primary();
        if primary.as_ref() == Some(&id_vis) {
            return true;
        }
        split_active() && shown.split_bottom().as_ref() == Some(&id_vis)
    });
    let presentation = computed(move || shown.presentation_of(&id_pres, panes_active, split_active()));
    let ctx = SurfaceContext { stage, presentation, active, field };

    let is_split_top = computed(move || split_active() && shown.primary().as_ref() == Some(&id_top));
    let is_split_bottom = computed(move || split_active() && shown.split_bottom().as_ref() == Some(&id_bot));

    let surface_owns = surface.clone();
    let owns_chrome = computed(move || surface_owns.owns_chrome(presentation.get()));

    let leading = surface.header_leading(ctx);
    let tools = surface.header_tools(ctx);
    let has_own_bar_parts = leading.is_some() || tools.is_some();

    let header_title = {
        let icon = spec.icon;
        let title = spec.title;
        move || {
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(
                    view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(move || icon, 13.0)),
                )
                .child(label(move || title.get(), Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        }
    };

    // Show the pane's header when:
    // - single top surface (unified bar with Fill + Close, plus Unsplit if split), OR
    // - bottom split pane (owns its own compact bar + Close), OR
    // - top pane is multi-tabbed AND this surface provides its own leading/tools (sub-bar below switcher).
    let top_multi_tabbed = move || !is_split_bottom.get() && shown.switcher_tabs(split_active()).len() > 1;
    let show_header = move || {
        if owns_chrome.get() {
            return false;
        }
        !top_multi_tabbed() || has_own_bar_parts
    };
    let show_stage_actions = move || is_split_bottom.get() || !top_multi_tabbed();

    let close_aria = spec.close_label;
    let header = {
        let id_close = id_close.clone();
        let leading = leading;
        let tools = tools;
        let leading_el = match leading {
            Some(el) => view().flex_row().flex_1().min_w(px(0.0)).items_center().gap_1().child(el),
            None => {
                view().flex_row().flex_1().min_w(px(0.0)).items_center().child(when(show_stage_actions, header_title))
            }
        };
        let unsplit = when(
            move || split_active() && show_stage_actions() && !is_split_bottom.get(),
            move || {
                small_icon_button(Icon::Stacked, || "Unsplit panel".into()).on_press(move || {
                    animate_split();
                    stage.unsplit();
                })
            },
        );
        let fill =
            when(move || !compact() && show_stage_actions() && !is_split_bottom.get(), move || fill_button(stage));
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
            .border_color(|| theme().border.opacity(0.6))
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
        .top(move || if is_split_bottom.get() { Length::from(px(top_height())) } else { Length::from(px(0.0)) })
        .h(move || if is_split_top.get() { Length::from(px(top_height())) } else { auto() })
        .bottom(move || if is_split_top.get() { auto() } else { Length::from(px(0.0)) })
        .overflow_hidden()
        .style_when(move || owns_chrome.get(), |s| s.pointer_events(PointerEvents::BoxNone))
        .style_when(move || !active.get(), |s| s.hidden())
        .style_when(move || is_split_bottom.get(), |s| s.border_t(px(1.0)).border_color(|| theme().border.opacity(0.6)))
        .child(inner);
    if owns_phone_sheet { pane_view } else { pane_view.test_id(id.as_str()) }
}

/// Shared body of the Stage (switcher bar + mounted surfaces + optional vertical split handle).
fn stage_inner(desk: Desk, stage: Stage, shown: Shown, panes_active: bool, field: LineField) -> impl IntoElement {
    let room = signal(0.0_f32);
    let split_active = move || panes_active && shown.split_bottom().is_some() && room.get() >= MIN_SPLIT_TOTAL_HEIGHT;
    let top_height = move || {
        let total = room.get();
        let ratio = clamp_split_ratio(stage.split_ratio(), total);
        (total * ratio).round()
    };

    let primary_owns_chrome = move || {
        let Some(id) = shown.primary() else { return false };
        let Some(surface) = stage.surface(&id) else { return false };
        let pres = shown.presentation_of(&id, panes_active, split_active());
        surface.owns_chrome(pres)
    };
    let show_switcher = move || shown.switcher_tabs(split_active()).len() > 1 && !primary_owns_chrome();

    let split_grip = move || {
        let began = signal(0.0_f32);
        let handle = view()
            .absolute()
            .left(px(0.0))
            .right(px(0.0))
            .top(move || px(top_height() - GRIP / 2.0))
            .h(px(GRIP))
            .cursor(Cursor::RowResize)
            .test_id("stage-split-resize");
        dragged(
            handle,
            move || began.set(untracked(top_height)),
            move |moved| {
                let total = room.get_untracked();
                if total > 0.0 {
                    let next_top = began.get_untracked() + moved.y.0;
                    stage.preview_split_ratio(clamp_split_ratio(next_top / total, total));
                }
            },
            move || stage.commit_split_ratio(),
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
                stage.surface_with_spec(&id).map(|(spec, surface)| {
                    surface_pane(desk, stage, shown, spec, surface, panes_active, split_active, top_height, field)
                })
            },
        ))
        .child(when(split_active, split_grip));

    view()
        .flex_1()
        .min_h(px(0.0))
        .style_when(primary_owns_chrome, |s| s.pointer_events(PointerEvents::BoxNone))
        .child(when(show_switcher, move || {
            switcher_bar(
                stage,
                shown,
                split_active,
                move || panes_active && room.get() >= MIN_SPLIT_TOTAL_HEIGHT,
                field,
            )
        }))
        .child(host)
}

/// The Right Stage docked in the main flex row (used when `panes()` is true: `>= 820px`).
/// Switches seamlessly between `Docked` (fixed resizable width) and `Full` (`flex_1()`) with zero
/// surface unmounting.
///
/// Opening or closing it resizes the conversation at once: the feed pins its end by jumping its
/// scroll offset, so rows gliding to new places in the same change would show the wrong part of
/// it. Only the panel moves: it slides in from the window's edge, and when it closes it slides
/// back out over the conversation, which has already taken the room it leaves.
pub(crate) fn docked(
    desk: Desk,
    side_visible: impl Fn() -> bool + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let stage = desk.stage();
    let whole = element_ref();
    hand_back(whole, stage, field);

    let on_screen = signal(false);
    let shown = Shown::new(stage, computed(move || on_screen.get()));
    let visible = computed(move || stage.is_open() && !desk.glancing());
    let full = move || stage.is_full();
    let min_surface =
        move || shown.primary().and_then(|id| stage.spec_of(&id)).map_or(MIN_STAGE_WIDTH, |s| s.min_width);
    let width = move || {
        let side_up = side_visible() && wide_stage();
        clamp_stage_width(stage.width(), across_width(), side_up, min_surface())
    };
    let slide = sliding(desk, visible, on_screen, width);

    let resize_grip = move || {
        let began = signal(0.0_f32);
        let handle = view()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .bottom(px(0.0))
            .w(px(GRIP))
            .cursor(Cursor::ColResize)
            .test_id("stage-resize");
        dragged(
            handle,
            move || began.set(untracked(width)),
            move |moved| {
                let next = began.get_untracked() - moved.x.0;
                let side_up = untracked(|| side_visible() && wide_stage());
                let clamped = clamp_stage_width(next, untracked(across_width), side_up, untracked(min_surface));
                stage.preview_width(clamped);
            },
            move || stage.commit_width(),
            move || stage.reset_width(),
        )
    };

    let above = room_above();
    let tablet_top = move || {
        if !is_desktop() && !full() { px(above()) } else { px(0.0) }
    };

    let drag_x = animated_value(0.0);
    let swipe_dismissing = signal(false);
    effect(move || {
        if visible.get() {
            drag_x.set(0.0);
            swipe_dismissing.set(false);
        }
    });
    let right_slide = drag_x.node().interpolate_with(
        &[0.0, 1.0],
        AnimationOutput::Numbers(vec![0.0, 1.0]),
        Interpolation {
            extrapolate_left: Extrapolate::Clamp,
            extrapolate_right: Extrapolate::Extend,
            easing: Easing::Linear,
        },
    );
    let touch_close_edge = move || {
        view()
            .absolute()
            .left(px(0.0))
            .top(px(HEAD))
            .bottom(px(0.0))
            .w(px(22.0))
            .test_id("stage-close-swipe")
            .pan_values(Some(&drag_x), None)
            .pan_activation(
                PanActivation::default()
                    .direction(PanDirection::Right)
                    .active_offset_x(px(12.0))
                    .fail_offset_y(px(10.0)),
            )
            .pan_enabled(move || visible.get() && !swipe_dismissing.get())
            .on_pan_end(move |event: &PanEvent| {
                if swipe_dismissing.get_untracked() {
                    return;
                }
                let dx = event.value_x.unwrap_or(event.translation.x.0);
                let span = untracked(width).max(MIN_STAGE_WIDTH);
                if swipe_committed(event.cancelled, dx, event.velocity_x, span, SwipeRule::HORIZONTAL_PANE) {
                    if untracked(full) {
                        drag_x.set(0.0);
                        stage.exit_full();
                    } else {
                        swipe_dismissing.set(true);
                        if reduce_motion() || dx >= span - 1.0 {
                            drag_x.set(0.0);
                            stage.close();
                            dismiss_keyboard();
                        } else {
                            let (ms, easing) =
                                swipe_exit(dx, event.velocity_x, span, SwipeRule::HORIZONTAL_PANE.flick_velocity);
                            spawn(async move {
                                let _ = drag_x.timing(span, ms, easing).await;
                                stage.close();
                                dismiss_keyboard();
                                drag_x.set(0.0);
                            });
                        }
                    }
                } else if dx <= 0.0 || reduce_motion() {
                    drag_x.set(0.0);
                } else {
                    let _ = drag_x.spring(0.0, swipe_spring(event.velocity_x));
                }
            })
    };

    let panel_body = view()
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .bind_translate_x(&right_slide)
        .child(stage_inner(desk, stage, shown, true, field))
        .child(when(move || is_desktop() && visible.get() && !full(), resize_grip))
        .child(when(move || !is_desktop() && visible.get(), touch_close_edge));

    let panel = view()
        .element_ref(&whole)
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .right(px(0.0))
        .min_h(px(0.0))
        .bg(|| theme().background)
        .overflow_hidden()
        .pt(tablet_top)
        .style_when(full, |s| s.left(px(0.0)))
        .style_when(move || !full(), |s| s.border_l(px(1.0)).border_color(|| theme().border))
        .w(move || if full() { auto() } else { Length::from(px(width())) })
        .bind_motion(&slide)
        .test_id("stage")
        .child(panel_body);

    // The room the Stage takes in the row: none once it closes, while the panel, drawn over the
    // conversation, slides away.
    view()
        .relative()
        .flex_shrink_0()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .style_when(move || !on_screen.get(), |s| s.hidden())
        .style_when(full, |s| s.flex_1())
        .w(move || {
            if full() {
                auto()
            } else if visible.get() {
                Length::from(px(width()))
            } else {
                Length::from(px(0.0))
            }
        })
        .child(panel)
}

/// The docked panel's slide, and whether it is `on_screen`: it slides in as `visible` turns on and
/// out as it turns off, staying on screen until it is gone. Opening or leaving Full, Glance, and
/// reduced motion show and hide it at once.
fn sliding(
    desk: Desk,
    visible: Memo<bool>,
    on_screen: Signal<bool>,
    width: impl Fn() -> f32 + Copy + 'static,
) -> Motion {
    let stage = desk.stage();
    let slide = motion();
    let was = Cell::new(None::<(bool, bool, bool)>);
    effect(move || {
        let now = (visible.get(), desk.glancing(), stage.is_full());
        let Some((was_visible, was_glancing, was_full)) = was.replace(Some(now)) else {
            on_screen.set(now.0);
            return;
        };
        let (open, glancing, full) = now;
        if open == was_visible {
            return;
        }
        untracked(|| {
            let at_once = reduce_motion() || glancing != was_glancing || full || was_full;
            // Past the window's edge, border and all.
            let travel = width() + 1.0;
            // The panel is brought back from past the edge only as it opens: put back as it
            // hides, it would show again for the moment its room is taken away, shrinking.
            if open {
                on_screen.set(true);
                if at_once {
                    slide.value(MotionChannel::TranslateX).set(0.0);
                } else {
                    let _ = slide.play(stage_slides_in(travel));
                }
            } else if at_once {
                on_screen.set(false);
            } else {
                let gone = slide.play(stage_slides_out(travel));
                drop(spawn(async move {
                    if gone.await && !visible.get_untracked() {
                        on_screen.set(false);
                    }
                }));
            }
        });
    });
    slide
}

/// Sheet / overlay presentation of the Stage on phones and narrow windows (`!panes()`, `< 820px`).
pub(crate) fn sheet(desk: Desk, field: LineField) -> impl IntoElement {
    let stage = desk.stage();
    let whole = element_ref();
    hand_back(whole, stage, field);

    let (lift, on_screen) = arriving(move || stage.is_open());
    let shown = Shown::new(stage, computed(on_screen));
    let above = room_above();
    let below = room_below();

    let owns_sheet_chrome =
        move || shown.primary().and_then(|id| stage.surface(&id)).is_some_and(|s| s.owns_chrome(Presentation::Sheet));
    let fills_over_line = move || compact() || stage.is_full();

    let drag_y = animated_value(0.0);
    let drag_x = animated_value(0.0);
    let sheet_h = signal(600.0_f32);
    let sheet_w = signal(390.0_f32);
    let dismissing = signal(false);
    effect(move || {
        if stage.is_open() {
            drag_y.set(0.0);
            drag_x.set(0.0);
            dismissing.set(false);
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
    let right = drag_x.node().interpolate_with(
        &[0.0, 1.0],
        AnimationOutput::Numbers(vec![0.0, 1.0]),
        Interpolation {
            extrapolate_left: Extrapolate::Clamp,
            extrapolate_right: Extrapolate::Extend,
            easing: Easing::Linear,
        },
    );
    let grabber = (!is_desktop()).then(|| {
        when(
            move || !owns_sheet_chrome(),
            move || {
                view()
                    .flex_shrink_0()
                    .h(px(24.0))
                    .items_center()
                    .justify_center()
                    .test_id("stage-sheet-grabber")
                    .pan_values(None, Some(&drag_y))
                    .pan_activation(
                        PanActivation::default()
                            .direction(PanDirection::Down)
                            .active_offset_y(px(8.0))
                            .fail_offset_x(px(14.0)),
                    )
                    .pan_enabled(move || stage.is_open() && !dismissing.get())
                    .on_pan_end(move |event: &PanEvent| {
                        if dismissing.get_untracked() {
                            return;
                        }
                        let distance = event.value_y.unwrap_or(event.translation.y.0);
                        let height = sheet_h.get_untracked().max(320.0);
                        if swipe_committed(
                            event.cancelled,
                            distance,
                            event.velocity_y,
                            height,
                            SwipeRule::VERTICAL_DISMISS,
                        ) {
                            dismissing.set(true);
                            if reduce_motion() || distance >= height - 1.0 {
                                stage.close();
                                dismiss_keyboard();
                                drag_y.set(0.0);
                            } else {
                                let (ms, easing) = swipe_exit(
                                    distance,
                                    event.velocity_y,
                                    height,
                                    SwipeRule::VERTICAL_DISMISS.flick_velocity,
                                );
                                spawn(async move {
                                    let _ = drag_y.timing(height, ms, easing).await;
                                    stage.close();
                                    dismiss_keyboard();
                                });
                            }
                        } else if distance <= 0.0 || reduce_motion() {
                            drag_y.set(0.0);
                        } else {
                            let _ = drag_y.spring(0.0, swipe_spring(event.velocity_y));
                        }
                    })
                    .child(view().w(px(36.0)).h(px(4.0)).rounded_full().bg(|| theme().border))
            },
        )
    });

    let back_edge_anchor = (!is_desktop()).then(|| {
        when(
            move || !owns_sheet_chrome(),
            move || {
                view()
                    .absolute()
                    .left(px(0.0))
                    .top(px(HEAD))
                    .bottom(px(0.0))
                    .w(px(4.0))
                    .pointer_events(PointerEvents::None)
                    .test_id("stage-sheet-back-edge")
            },
        )
    });

    let body = view()
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .style_when(owns_sheet_chrome, |s| s.pointer_events(PointerEvents::BoxNone))
        .style_when(move || !owns_sheet_chrome(), |s| s.bg(|| theme().background).overflow_hidden())
        .style_when(
            move || !owns_sheet_chrome() && !fills_over_line(),
            |s| s.border_b(px(1.0)).border_color(|| theme().border).shadow_md(),
        )
        .bind_translate_x(&right)
        .bind_translate_y(&down)
        .child(grabber)
        .child(stage_inner(desk, stage, shown, false, field))
        .child(back_edge_anchor);
    let body = if !is_desktop() {
        body.pan_values(Some(&drag_x), None)
            .pan_activation(PanActivation::default().edge(PanEdge::Left))
            .pan_enabled(move || stage.is_open() && !owns_sheet_chrome() && !dismissing.get())
            .on_pan_end(move |event: &PanEvent| {
                if dismissing.get_untracked() {
                    return;
                }
                let dx = event.value_x.unwrap_or(event.translation.x.0);
                let width = sheet_w.get_untracked().max(MIN_STAGE_WIDTH);
                if swipe_committed(event.cancelled, dx, event.velocity_x, width, SwipeRule::HORIZONTAL_PANE) {
                    dismissing.set(true);
                    if reduce_motion() || dx >= width - 1.0 {
                        stage.close();
                        dismiss_keyboard();
                        drag_x.set(0.0);
                    } else {
                        let (ms, easing) =
                            swipe_exit(dx, event.velocity_x, width, SwipeRule::HORIZONTAL_PANE.flick_velocity);
                        spawn(async move {
                            let _ = drag_x.timing(width, ms, easing).await;
                            stage.close();
                            dismiss_keyboard();
                        });
                    }
                } else if dx <= 0.0 || reduce_motion() {
                    drag_x.set(0.0);
                } else {
                    let _ = drag_x.spring(0.0, swipe_spring(event.velocity_x));
                }
            })
    } else {
        body
    };

    let panel = view()
        .element_ref(&whole)
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .top(move || if owns_sheet_chrome() { px(0.0) } else { px(above()) })
        .bottom(move || if owns_sheet_chrome() || fills_over_line() { px(0.0) } else { px(below() + MARGIN) })
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.height.0 > 0.0 && (sheet_h.get_untracked() - bounds.size.height.0).abs() > 0.5 {
                sheet_h.set(bounds.size.height.0);
            }
            if bounds.size.width.0 > 0.0 && (sheet_w.get_untracked() - bounds.size.width.0).abs() > 0.5 {
                sheet_w.set(bounds.size.width.0);
            }
        })
        .style_when(owns_sheet_chrome, |s| s.pointer_events(PointerEvents::BoxNone))
        .style_when(move || !on_screen(), |s| s.hidden())
        .bind_motion(&lift)
        .origin_top()
        .test_id("stage")
        .child(body);

    view().absolute().inset(px(0.0)).pointer_events(PointerEvents::BoxNone).child(panel)
}
