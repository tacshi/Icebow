//! The Right Stage shell: docks live surfaces (Terminal, Simulator, future plugin Canvases) beside
//! the conversation on wide/medium windows, expands to full workspace on demand, supports an
//! internal vertical split (e.g. Canvas/Simulator above Terminal), and degrades to a sheet on
//! phones and narrow windows.

use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_base::theme;
use nsh_core::{
    LayoutAnimation, LayoutCurve, LayoutTransition,
    element::{LinkedSignal, linked_signal},
    prelude::*,
    time::unix_ms,
};

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{ActionId, NavMode, NavZone, current_keybindings, focus_scope},
    stage::{
        GitHubSurfaceProbe, MIN_SPLIT_TOTAL_HEIGHT, MIN_STAGE_WIDTH, Presentation, Shown, Stage, Surface,
        SurfaceContext, SurfaceId, clamp_split_ratio, clamp_stage_width, should_close_github_surface,
        should_close_session_surface, should_park_side,
    },
    ui::{
        BASE, Corner, INSTANT, Icon, Ink, LineField, MARGIN, NavFocusable, SwipeRule, Type, across_width, arriving,
        compact, corner, icon_of, ink, label, panes, room_above, room_below, sized_icon_button, small, stage_moves,
        swipe_committed, swipe_exit, swipe_spring, wide_stage,
    },
};

const HEAD: f32 = 34.0;
const GRIP: f32 = 6.0;
const DOUBLE_TAP_MS: f64 = 400.0;

fn stage_head_height() -> f32 {
    if is_desktop() { HEAD } else { 44.0 }
}

fn stage_action_btn_size() -> f32 {
    if is_desktop() { small() } else { 36.0 }
}

fn stage_action_btn_slop() -> f32 {
    if is_desktop() { 0.0 } else { 4.0 }
}

fn stage_action_icon_size() -> f32 {
    if is_desktop() { 16.0 } else { 18.0 }
}

fn stage_header_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> nsh_base::ButtonElement {
    sized_icon_button(glyph, stage_action_icon_size(), stage_action_btn_size(), stage_action_btn_slop(), name)
}

fn animate_split() {
    if !reduce_motion() {
        let slide = LayoutTransition::new(LayoutCurve::EaseOut, INSTANT);
        animate_layout(LayoutAnimation { create: None, update: Some(slide), delete: None });
    }
}

fn dragged(
    view: View,
    stage: Stage,
    from: impl Fn() + 'static,
    by: impl Fn(Point<Points>) + 'static,
    on_done: impl Fn() + 'static,
    on_double_tap: impl Fn() + 'static,
) -> View {
    let last_tap = Rc::new(Cell::new(0.0_f64));
    let moved_any = Rc::new(Cell::new(false));
    let held = Rc::new(Cell::new(false));
    let moved_start = moved_any.clone();
    let moved_drag = moved_any.clone();
    let held_grant = held.clone();
    let held_release = held.clone();
    let held_terminate = held.clone();
    cleanup(move || {
        if held.replace(false) {
            stage.end_resize();
        }
    });
    view.claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            if !held_grant.replace(true) {
                stage.begin_resize();
            }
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
            if held_release.replace(false) {
                stage.end_resize();
            }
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
        .on_responder_terminate(move |_: &ResponderEvent| {
            if held_terminate.replace(false) {
                stage.end_resize();
            }
        })
}

fn session_is_settled(host: Host, id: &icebow_proto::SessionId) -> bool {
    host.session(id).is_some_and(|s| s.settled || s.archived)
}

/// Closes any Right Stage surfaces owned by a settled/archived session (or a merged PR) that does
/// not match the newly active `(host, session)`. Closing the last open surface automatically
/// closes the Stage while leaving unrelated surfaces (Terminal, Simulator, etc.) open.
fn close_settled_surfaces(
    stage: Stage,
    prev: Option<&(Host, icebow_proto::SessionId)>,
    active: Option<&(Host, icebow_proto::SessionId)>,
) {
    let active_pair = active.map(|(h, id)| (h, id));
    let prev_summary = prev.and_then(|(h, id)| h.session(id).map(|s| (*h, s)));
    let active_summary = active.map(|(h, id)| (h, id, h.session(id)));

    batch(|| {
        if let Some(item) = stage.opened_github_item() {
            let (repo, detail) = super::github::cached_detail(item.host, &item.project, item.kind, item.number);
            let (linked, detail_merged) = match detail.as_ref() {
                Some(icebow_proto::GitHubDetail::Pull(p)) => {
                    (p.summary.linked_sessions.as_slice(), p.summary.state.eq_ignore_ascii_case("merged"))
                }
                Some(icebow_proto::GitHubDetail::Issue(i)) => (i.summary.linked_sessions.as_slice(), false),
                None => (&[][..], false),
            };
            let probe = GitHubSurfaceProbe {
                host: &item.host,
                kind: item.kind,
                number: item.number,
                repo: &repo,
                origin_session: item.session.as_ref(),
                detail_linked_sessions: linked,
                detail_merged,
            };
            let prev_ref = prev_summary.as_ref().map(|(h, s)| (h, s));
            let active_ref = active_summary.as_ref().map(|(h, id, s)| (*h, *id, s.as_ref()));
            if should_close_github_surface(&probe, prev_ref, active_ref, |id| item.host.session(id)) {
                stage.close_opened_github_item();
            }
        }

        if let Some((host, session)) = stage.opened_folder()
            && should_close_session_surface(&host, &session, session_is_settled(host, &session), active_pair)
        {
            stage.close_surface(&SurfaceId::files());
        }

        if let Some((host, file)) = stage.opened_file()
            && should_close_session_surface(&host, &file.session, session_is_settled(host, &file.session), active_pair)
        {
            stage.close_opened_file();
        }

        if let Some((host, reviewed)) = stage.opened_plan()
            && should_close_session_surface(
                &host,
                &reviewed.session,
                session_is_settled(host, &reviewed.session),
                active_pair,
            )
        {
            stage.close_opened_plan();
        }

        if let Some(preview) = stage.opened_preview()
            && let Some(owner) = preview.session.as_ref()
            && should_close_session_surface(&preview.host, owner, session_is_settled(preview.host, owner), active_pair)
        {
            stage.close_opened_preview();
        }
    });
}

fn should_sync_opened_file(
    prev: Option<(&std::path::Path, &icebow_proto::SessionId, &str, bool)>,
    now: (&std::path::Path, &icebow_proto::SessionId, &str, bool),
    is_open: bool,
    is_visible: bool,
    same_host: bool,
) -> bool {
    if !is_open || !same_host {
        return true;
    }
    let (home, session, path, loaded) = now;
    let finished_same_load =
        prev.is_some_and(|(ph, ps, _, was_loaded)| !was_loaded && loaded && ph == home && ps == session);
    let switched_target =
        !finished_same_load && prev.is_some_and(|(ph, ps, pp, _)| ph != home || ps != session || pp != path);
    let freshly_requested = !loaded || prev.is_none() || switched_target;
    freshly_requested && !is_visible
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

    // When switching away from a session (to another session, host, or Home), close any Right
    // Stage surfaces belonging to a settled/archived session (or a merged PR) rather than the
    // newly active session. If no other surfaces remain, Stage closes automatically.
    let last_active = stored(None::<(Host, Option<icebow_proto::SessionId>)>);
    effect(move || {
        let host = desk.current();
        let (_, session_id) = host.line_of();
        let now = (host, session_id);
        let prev = last_active.with(|slot| slot.replace(now.clone()));
        let Some(prev) = prev else { return };
        if prev == now {
            return;
        }
        let prev_session = prev.1.map(|id| (prev.0, id));
        let next_session = now.1.map(|id| (now.0, id));
        untracked(|| {
            close_settled_surfaces(stage, prev_session.as_ref(), next_session.as_ref());
            if let Some((host, session)) = &next_session
                && stage.is_surface_open(&SurfaceId::files())
            {
                stage.follow_folder(*host, session);
            }
        });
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
    // closes Stage altogether), and open File in Right Stage whenever any host opens `opened_file`
    // directly (such as `/artifact [query]` resolving asynchronously in `Host::hear_artifacts`).
    let file_surface_id = SurfaceId::file();
    let file_open_id = file_surface_id.clone();
    let was_file_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&file_surface_id);
        let prev = was_file_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_opened_file());
        }
    });
    let last_file_req = stored(None::<(std::path::PathBuf, icebow_proto::SessionId, String, bool)>);
    effect(move || {
        let prev_home = last_file_req.with(|slot| slot.as_ref().map(|(h, _, _, _)| h.clone()));
        let mut active: Option<(Host, icebow_proto::SessionId, String, bool)> = None;
        for host in desk.hosts() {
            if let Some(open) = host.opened_file() {
                let is_new_host = prev_home.as_ref().is_some_and(|h| *h != *host.place().home());
                if is_new_host || active.is_none() {
                    active = Some((host, open.session, open.path, open.loaded.is_some()));
                }
            }
        }
        let key = active.as_ref().map(|(h, s, p, loaded)| (h.place().home().clone(), s.clone(), p.clone(), *loaded));
        let prev = last_file_req.replace(key);
        if let Some((host, session, path, loaded)) = active {
            if let Some(held) = untracked(|| stage.folder_file_of(host)) {
                let finished = prev.as_ref().is_some_and(|(ph, ps, _, was_loaded)| {
                    !was_loaded && loaded && ph == host.place().home() && *ps == session
                });
                if held == path || finished {
                    untracked(|| stage.hold_folder_file(&path));
                    return;
                }
                untracked(|| stage.release_folder_file());
            }
            let (is_open, is_visible, same_host) = untracked(|| {
                (
                    stage.is_surface_open(&file_open_id),
                    stage.is_surface_visible(&file_open_id),
                    stage.file_host().as_ref().is_some_and(|h| *h == host),
                )
            });
            let prev_ref = prev.as_ref().map(|(ph, ps, pp, was_loaded)| (ph.as_path(), ps, pp.as_str(), *was_loaded));
            let place = host.place();
            let now_ref = (place.home().as_path(), &session, path.as_str(), loaded);
            if should_sync_opened_file(prev_ref, now_ref, is_open, is_visible, same_host) {
                untracked(|| stage.sync_file_in_stage(host));
            }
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

    // Open Changes in the Files surface whenever any host opens `shown` (from the Changes button,
    // Command Palette, etc.).
    let changes_open_id = SurfaceId::files();
    let last_changes_req = Cell::new(None::<(std::path::PathBuf, icebow_proto::SessionId, bool)>);
    effect(move || {
        let active = desk.hosts().into_iter().find_map(|host| {
            let shown = host.shown()?;
            Some((host, shown.session, shown.loaded))
        });
        let key = active.as_ref().map(|(h, s, loaded)| (h.place().home().clone(), s.clone(), *loaded));
        let prev = last_changes_req.replace(key.clone());
        if let Some((host, _, loaded)) = active {
            let freshly_requested = !loaded || prev.is_none();
            let showing = untracked(|| {
                stage.is_surface_open(&changes_open_id) && stage.files_tab() == crate::stage::FilesTab::Changes
            });
            if freshly_requested || !showing {
                untracked(|| stage.sync_changes_in_stage(host));
            }
        }
    });

    // Open Handed/Attached files in the Files surface whenever any host opens `files` (from the
    // Files surface's Handed tab, Command Palette, etc.), and let go of all the Files surface
    // showed when Stage closes it.
    let files_surface_id = SurfaceId::files();
    let files_open_id = files_surface_id.clone();
    let last_files_req = Cell::new(None::<(std::path::PathBuf, icebow_proto::SessionId, bool, bool)>);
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
            let showing = untracked(|| {
                stage.is_surface_open(&files_open_id) && stage.files_tab() == crate::stage::FilesTab::Handed
            });
            if freshly_requested || !showing {
                untracked(|| stage.sync_handed_files_in_stage(host));
            }
        }
    });
    let was_files_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&files_surface_id);
        let prev = was_files_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_files());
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

    let kb = desk.keybindings();
    kb.register_action_when(
        ActionId::CloseFocused,
        move || stage.close_target().is_some(),
        move || {
            let Some(target) = untracked(|| stage.close_target()) else {
                return false;
            };
            stage.close_surface(&target);
            true
        },
    );

    if !is_desktop() {
        return;
    }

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
        stage.set_focused(true);
        field.let_go();
    });
    whole.on_focus_out(move || {
        if untracked(|| stage.is_open()) {
            inside.set(false);
            stage.set_focused(false);
        }
    });
    cleanup(move || {
        stage.set_focused(false);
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
                                || id == SurfaceId::files()
                    )
                });
            if !keep_line_focus {
                untracked(|| field.let_go());
            }
        } else {
            stage.set_focused(false);
            if inside.get_untracked() {
                inside.set(false);
                if is_desktop() {
                    field.focus();
                } else {
                    dismiss_keyboard();
                }
            }
        }
    });
}

fn fill_button(stage: Stage, focusable: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    let tool = |glyph: Icon, name: &'static str| stage_header_icon_button(glyph, move || name.into());
    let is_full = computed(move || stage.is_full());
    dynamic(move || {
        let full = is_full.get();
        let (glyph, name) =
            if full { (Icon::StageDock, "Back to a window") } else { (Icon::StageExpand, "Fill the window") };
        untracked(|| {
            tool(glyph, name).on_press(move || stage.toggle_full()).nav_focus_scoped_when(
                NavZone::Stage,
                0,
                800,
                false,
                focusable,
                move || {
                    stage.toggle_full();
                    true
                },
            )
        })
    })
}

fn close_button(
    label_text: impl Fn() -> SharedString + Copy + 'static,
    focusable: impl Fn() -> bool + Copy + 'static,
    on_close: impl Fn() + 'static,
) -> impl IntoElement {
    let on_close = std::rc::Rc::new(on_close);
    let close_for_remote = std::rc::Rc::clone(&on_close);
    stage_header_icon_button(Icon::Close, label_text).on_press(move || on_close()).nav_focus_scoped_when(
        NavZone::Stage,
        0,
        900,
        false,
        focusable,
        move || {
            close_for_remote();
            true
        },
    )
}

/// Compact top surface switcher shown whenever the top pane has `> 1` open surface (including
/// while vertically split, where the bottom pane owns its own header).
fn switcher_bar(
    stage: Stage,
    shown: Shown,
    split_active: impl Fn() -> bool + Copy + 'static,
    can_split: impl Fn() -> bool + Copy + 'static,
    focusable: impl Fn() -> bool + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let open = move || shown.switcher_tabs(split_active());
    let primary = move || shown.primary();
    let desktop = is_desktop();
    let pill_h = if desktop { HEAD - 8.0 } else { 36.0 };
    let pill_max_w = if desktop { 180.0 } else { 220.0 };
    let tab_icon_size = if desktop { 12.0 } else { 15.0 };
    let tab_text_type = if desktop { Type::Meta } else { Type::Step };
    let close_size = if desktop { 20.0 } else { 32.0 };
    let close_icon_size = if desktop { 14.0 } else { 16.0 };
    let tab_v_slop = if desktop { 0.0 } else { 4.0 };
    let close_slop = if desktop {
        EdgeInsets::all(px(3.0))
    } else {
        EdgeInsets { top: px(6.0), right: px(4.0), bottom: px(6.0), left: px(2.0) }
    };
    let pills = each(
        open,
        |id: &SurfaceId| id.clone(),
        move |id, idx| {
            let target = id.get_untracked();
            let chosen = target.clone();
            let selected = computed(move || primary().as_ref() == Some(&target));
            let spec = stage.spec_of(&chosen);
            let glyph = spec.as_ref().map_or(Icon::Terminal, |s| s.icon);
            let fallback_title = chosen.0.clone();
            let title = spec.as_ref().map(|s| s.title).unwrap_or_else(|| computed(move || fallback_title.clone()));
            let switch_to = chosen.clone();
            let switch_remote = chosen.clone();
            let close_id = chosen.clone();
            let close_id_nav = chosen.clone();
            let close_id_aux = chosen.clone();
            let tab_test_id = format!("stage-tab-{}", chosen.as_str());
            let close_test_id = format!("stage-tab-close-{}", chosen.as_str());
            let close_aria = spec
                .as_ref()
                .map(|s| s.close_label)
                .unwrap_or_else(|| computed(|| SharedString::from("Close surface")));
            let order = 100_u16.saturating_add((idx.get_untracked().min(99) as u16) * 2);
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .h(px(pill_h))
                .max_w(px(pill_max_w))
                .rounded(|| corner(Corner::Small))
                .transition_colors()
                .duration(INSTANT)
                .style_when(move || selected.get(), |s| s.bg(|| ink(Ink::Selection)))
                .on_aux_click(move |event: &AuxClickEvent| {
                    if event.button == AuxClickButton::Middle {
                        stage.close_surface(&close_id_aux);
                    }
                })
                .child(
                    crate::ui::pressable()
                        .flex_row()
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .h_full()
                        .items_center()
                        .gap(px(if desktop { 4.0 } else { 6.0 }))
                        .pl(px(if desktop { 8.0 } else { 10.0 }))
                        .pr(px(if desktop { 4.0 } else { 6.0 }))
                        .rounded(|| corner(Corner::Small))
                        .hit_slop(EdgeInsets {
                            top: px(tab_v_slop),
                            right: px(0.0),
                            bottom: px(tab_v_slop),
                            left: px(0.0),
                        })
                        .transition_colors()
                        .duration(INSTANT)
                        .text_color(move || if selected.get() { theme().foreground } else { theme().muted_foreground })
                        .role(AccessibilityRole::Tab)
                        .selected(move || selected.get())
                        .active(|s| s.bg(|| theme().border))
                        .hover(|s| s.text_color(|| theme().foreground))
                        .accessibility_label(move || Some(title.get()))
                        .test_id(&tab_test_id)
                        .on_press(move || stage.focus_surface(switch_to.clone()))
                        .nav_focus_scoped_when(NavZone::Stage, 0, order, false, focusable, move || {
                            stage.focus_surface(switch_remote.clone());
                            true
                        })
                        .child(view().flex_shrink_0().child(icon_of(move || glyph, tab_icon_size)))
                        .child(
                            label(move || title.get(), tab_text_type)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0)),
                        ),
                )
                .child(
                    sized_icon_button(Icon::Close, close_icon_size, close_size, 0.0, move || close_aria.get())
                        .hit_slop(close_slop)
                        .mr(px(2.0))
                        .test_id(&close_test_id)
                        .on_press(move || stage.close_surface(&close_id))
                        .nav_focus_scoped_when(
                            NavZone::Stage,
                            0,
                            order.saturating_add(1),
                            false,
                            focusable,
                            move || {
                                stage.close_surface(&close_id_nav);
                                true
                            },
                        ),
                )
        },
    );
    let split_btn =
        when(
            move || !split_active() && can_split() && stage.splittable_candidate().is_some(),
            move || {
                let do_split = move || {
                    if let Some(candidate) = untracked(|| stage.splittable_candidate()) {
                        animate_split();
                        stage.toggle_split_below(candidate);
                    }
                };
                stage_header_icon_button(Icon::Stacked, || "Split below".into())
                    .on_press(do_split)
                    .nav_focus_scoped_when(NavZone::Stage, 0, 750, false, focusable, move || {
                        do_split();
                        true
                    })
            },
        );
    let unsplit_btn =
        when(split_active, move || {
            let do_unsplit = move || {
                animate_split();
                stage.unsplit();
            };
            stage_header_icon_button(Icon::Stacked, || "Unsplit panel".into())
                .on_press(do_unsplit)
                .nav_focus_scoped_when(NavZone::Stage, 0, 750, false, focusable, move || {
                    do_unsplit();
                    true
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
        .h(px(stage_head_height()))
        .px(px(if desktop { 6.0 } else { 8.0 }))
        .bg(|| theme().muted.opacity(0.22))
        .border_b(px(1.0))
        .border_color(|| theme().border.opacity(0.6))
        .test_id("stage-switcher")
        .child(
            // Keep taps active while Terminal or another input holds keyboard focus, and disable
            // horizontal bounce so a short 2-3 tab strip never steals slightly sloppy touch taps.
            scroll()
                .horizontal()
                .bounces(false)
                .scrollbar(false)
                .keyboard_taps(KeyboardTaps::Always)
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .label("Stage surfaces")
                .child(view().flex_row().items_center().h_full().gap(px(if desktop { 4.0 } else { 6.0 })).child(pills)),
        )
        .child(split_btn)
        .child(unsplit_btn)
        .child(when(move || !compact(), move || fill_button(stage, focusable)))
        .child(close_button(close_label, focusable, close_active))
}

/// Renders one registered surface pane inside the Stage body container, positioned reactively so
/// switching tabs, splitting, or toggling Full never unmounts a `keep_alive` surface.
#[allow(clippy::too_many_arguments)]
fn surface_pane(
    glancing: impl Fn() -> bool + Copy + 'static,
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
        if !shown.is_open() || (panes_active && glancing()) {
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
    let owns_phone_sheet = !panes_active && surface.owns_chrome(Presentation::Sheet);
    let id_test = id.clone();
    let pane_ref = element_ref();
    {
        let id_in = id.clone();
        let id_out = id.clone();
        let id_hide = id.clone();
        let id_clean = id.clone();
        pane_ref.on_focus_in(move || {
            stage.set_focused_surface(Some(id_in.clone()));
        });
        pane_ref.on_focus_out(move || {
            stage.clear_focused_surface(&id_out);
        });
        effect(move || {
            if !active.get() {
                untracked(|| stage.clear_focused_surface(&id_hide));
            }
        });
        cleanup(move || {
            stage.clear_focused_surface(&id_clean);
        });
    }

    let pane_view = view()
        .element_ref(&pane_ref)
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
        .child(focus_scope(
            NavZone::Stage,
            move || active.get(),
            false,
            None,
            move || {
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
                                view()
                                    .flex_shrink_0()
                                    .text_color(|| theme().muted_foreground)
                                    .child(icon_of(move || icon, 13.0)),
                            )
                            .child(
                                label(move || title.get(), Type::Meta)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0)),
                            )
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
                    let leading_el = match leading {
                        Some(el) => view().flex_row().flex_1().min_w(px(0.0)).items_center().gap_1().child(el),
                        None => view()
                            .flex_row()
                            .flex_1()
                            .min_w(px(0.0))
                            .items_center()
                            .child(when(show_stage_actions, header_title)),
                    };
                    let header_focusable = move || stage.is_open() && active.get() && show_header();
                    let unsplit = when(
                        move || split_active() && show_stage_actions() && !is_split_bottom.get(),
                        move || {
                            let do_unsplit = move || {
                                animate_split();
                                stage.unsplit();
                            };
                            stage_header_icon_button(Icon::Stacked, || "Unsplit panel".into())
                                .on_press(do_unsplit)
                                .nav_focus_scoped_when(NavZone::Stage, 0, 700, false, header_focusable, move || {
                                    do_unsplit();
                                    true
                                })
                        },
                    );
                    let fill = when(
                        move || !compact() && show_stage_actions() && !is_split_bottom.get(),
                        move || fill_button(stage, header_focusable),
                    );
                    let close = when(show_stage_actions, move || {
                        let id_close = id_close.clone();
                        close_button(
                            move || close_aria.get(),
                            header_focusable,
                            move || {
                                stage.close_surface(&id_close);
                                if !untracked(|| stage.is_open()) {
                                    if is_desktop() {
                                        field.focus();
                                    } else {
                                        dismiss_keyboard();
                                    }
                                }
                            },
                        )
                    });
                    view()
                        .flex_row()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .h(px(stage_head_height()))
                        .px(px(if is_desktop() { 6.0 } else { 8.0 }))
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

                view()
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
                    )
            },
        ));
    if owns_phone_sheet { pane_view } else { pane_view.test_id(id_test.as_str()) }
}

/// Shared body of the Stage (switcher bar + mounted surfaces + optional vertical split handle).
fn stage_inner(
    glancing: impl Fn() -> bool + Copy + 'static,
    stage: Stage,
    shown: Shown,
    panes_active: bool,
    field: LineField,
) -> impl IntoElement {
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
            stage,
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
                    surface_pane(glancing, stage, shown, spec, surface, panes_active, split_active, top_height, field)
                })
            },
        ))
        .child(when(split_active, split_grip));

    view()
        .flex_1()
        .min_h(px(0.0))
        .style_when(primary_owns_chrome, |s| s.pointer_events(PointerEvents::BoxNone))
        .child(when(show_switcher, move || {
            let switcher_focusable = move || stage.is_open() && !(panes_active && glancing());
            switcher_bar(
                stage,
                shown,
                split_active,
                move || panes_active && room.get() >= MIN_SPLIT_TOTAL_HEIGHT,
                switcher_focusable,
                field,
            )
        }))
        .child(host)
}

/// The Right Stage docked in the main flex row (used when `panes()` is true: `>= 820px`).
/// Switches seamlessly between `Docked` (fixed resizable width) and `Full` (`flex_1()`) with zero
/// surface unmounting.
///
/// Opening or closing animates the Stage slot's width in lockstep with the conversation beside it
/// via a scoped `LayoutAnimation`, while the inner panel stays pinned at its full width inside the
/// clipped slot so surfaces (Terminal, Preview, Simulator) glide in and out without reflowing.
pub(crate) fn docked(
    desk: Desk,
    side_visible: impl Fn() -> bool + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    docked_with(desk.stage(), move || desk.glancing(), side_visible, field)
}

fn docked_with(
    stage: Stage,
    glancing: impl Fn() -> bool + Copy + 'static,
    side_visible: impl Fn() -> bool + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let whole = element_ref();
    let slot_ref = element_ref();
    hand_back(whole, stage, field);

    let visible = computed(move || stage.is_open() && !glancing());
    let on_screen = signal(untracked(|| visible.get()));
    let shown = Shown::new(stage, computed(move || on_screen.get()));
    let full = move || stage.is_full() && !glancing();
    let min_surface =
        move || shown.primary().and_then(|id| stage.spec_of(&id)).map_or(MIN_STAGE_WIDTH, |s| s.min_width);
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
            .cursor(Cursor::ColResize)
            .test_id("stage-resize");
        dragged(
            handle,
            stage,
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
        if is_desktop() {
            px(0.0)
        } else if full() {
            px(safe_area().top.0)
        } else {
            px(above().max(safe_area().top.0))
        }
    };

    let drag_x = animated_value(0.0);
    let open_gen = {
        let count = Cell::new(0_u64);
        computed(move || {
            if visible.get() {
                count.set(count.get().wrapping_add(1));
            }
            count.get()
        })
    };
    let swipe_dismissing = linked_signal(move || {
        let _ = open_gen.get();
        false
    });
    effect(move || {
        if visible.get() {
            drag_x.set(0.0);
        }
    });
    animate_docked(stage, glancing, visible, on_screen, swipe_dismissing, slot_ref);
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
            .top(px(stage_head_height()))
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
        .style_when(move || !on_screen.get(), |s| s.hidden())
        .bind_translate_x(&right_slide)
        .child(stage_inner(glancing, stage, shown, true, field))
        .child(when(move || is_desktop() && visible.get() && !full(), resize_grip))
        .child(when(move || !is_desktop() && visible.get(), touch_close_edge));

    let kb = current_keybindings();
    let stage_remote_focused = move || kb.is_some_and(|kb| kb.nav().mode() == NavMode::Stage);
    let stage_remote_nav = move || {
        kb.is_some_and(|kb| {
            kb.nav().mode() == NavMode::Navigate && kb.nav().zone() == crate::keybindings::NavZone::Stage
        })
    };
    let panel = view()
        .element_ref(&whole)
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(px(0.0))
        .min_h(px(0.0))
        .bg(|| theme().background)
        .overflow_hidden()
        .pt(tablet_top)
        .style_when(full, |s| s.right(px(0.0)))
        .style_when(move || !full(), |s| s.border_l(px(1.0)).border_color(|| theme().border))
        .style_when(
            move || !full() && stage_remote_focused(),
            |s| s.border_l(px(2.0)).border_color(|| ink(Ink::Attention)),
        )
        .style_when(move || !full() && stage_remote_nav(), |s| s.border_l(px(2.0)).border_color(|| ink(Ink::Live)))
        .style_when(move || !visible.get(), |s| s.pointer_events(PointerEvents::None))
        .w(move || if full() { auto() } else { Length::from(px(width())) })
        .test_id("stage")
        .child(panel_body);

    // Always kept in the row (width 0 when closed, clipped) so the native layout animation glides
    // both the Stage slot and the conversation beside it smoothly from their real frames.
    view()
        .element_ref(&slot_ref)
        .relative()
        .flex_shrink_0()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .test_id("stage-slot")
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

/// Coordinates the docked Stage slot's native layout slide and `on_screen` visibility: opening
/// reveals content immediately and glides the slot open; closing glides the slot shut while keeping
/// `on_screen` true until the transition completes. Opening/leaving Full, Glance, and reduced
/// motion update at once; swipe-dismiss hides the already-offscreen body immediately.
fn animate_docked(
    stage: Stage,
    glancing: impl Fn() -> bool + Copy + 'static,
    visible: Memo<bool>,
    on_screen: Signal<bool>,
    swipe_dismissing: LinkedSignal<bool>,
    slot_ref: ElementRef,
) {
    let hide_gen = stored(0_u64);
    let was = Cell::new(None::<(bool, bool, bool)>);
    effect(move || {
        let now = (visible.get(), glancing(), stage.is_full());
        let Some((was_visible, was_glancing, was_full)) = was.replace(Some(now)) else {
            return;
        };
        let (open, glancing, full) = now;
        if open == was_visible {
            return;
        }
        untracked(|| {
            let epoch = hide_gen.with(|g| {
                *g = g.wrapping_add(1);
                *g
            });
            let swiped = !open && swipe_dismissing.get_untracked();
            let at_once = reduce_motion() || glancing != was_glancing || full || was_full;
            if !at_once {
                stage_moves(slot_ref);
            }
            if open {
                on_screen.set(true);
            } else if at_once || swiped {
                on_screen.set(false);
            } else {
                drop(set_timeout(Duration::from_millis(BASE as u64 + 30), move || {
                    let current = hide_gen.try_with(|g| *g);
                    if current == Some(epoch) && !visible.get_untracked() {
                        let _ = on_screen.try_set(false);
                    }
                }));
            }
        });
    });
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
    let open = computed(move || stage.is_open());
    let dismissing = linked_signal(move || {
        let _ = open.get();
        false
    });
    effect(move || {
        if open.get() {
            drag_y.set(0.0);
            drag_x.set(0.0);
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
                    .top(px(stage_head_height()))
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
        .child(crate::keybindings::focus_scope(
            NavZone::Stage,
            move || stage.is_open() && !desk.glancing(),
            true,
            Some(Rc::new(move || {
                stage.close();
                true
            })),
            move || stage_inner(move || desk.glancing(), stage, shown, false, field),
        ))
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;
    use crate::{
        prefs::Prefs,
        stage::{DEFAULT_STAGE_WIDTH, SurfaceScope, SurfaceSpec},
    };

    struct TestSurface(&'static AtomicBool);

    impl Surface for TestSurface {
        fn spec(&self) -> SurfaceSpec {
            SurfaceSpec {
                id: SurfaceId::terminal(),
                scope: SurfaceScope::Host,
                title: computed(|| SharedString::from("Terminal")),
                close_label: computed(|| SharedString::from("Hide the terminal")),
                icon: Icon::Terminal,
                symbol: "terminal",
                min_width: MIN_STAGE_WIDTH,
                can_split_bottom: true,
                keep_alive: true,
                available: computed(|| true),
                badge: computed(|| None),
            }
        }

        fn body(&self, ctx: SurfaceContext) -> AnyElement {
            let active = self.0;
            effect(move || {
                active.store(ctx.active.get(), Ordering::SeqCst);
            });
            view().flex_1().test_id("test-surface-body").child(label("Shell output", Type::Body)).into_element()
        }
    }

    #[test]
    fn docked_stage_slot_slides_flush_with_beside_and_collapses_in_glance() -> Result<(), String> {
        static ACTIVE: AtomicBool = AtomicBool::new(false);
        ACTIVE.store(false, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("icebow-stage-test-{}", std::process::id()));

        #[component]
        fn StageBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let dir = std::env::temp_dir().join(format!("icebow-stage-test-{}", std::process::id()));
                let prefs = Prefs::start(dir);
                let glancing = signal(false);
                let stage = Stage::new(prefs, glancing);
                stage.register(TestSurface(&ACTIVE));
                let field = LineField::default();

                let controls = view()
                    .h(px(44.0))
                    .flex_shrink_0()
                    .flex_row()
                    .child(
                        nsh_base::button()
                            .test_id("toggle-stage")
                            .on_press(move || {
                                stage.toggle(SurfaceId::terminal());
                            })
                            .child(label("Toggle", Type::Body)),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("toggle-full")
                            .on_press(move || stage.toggle_full())
                            .child(label("Full", Type::Body)),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("toggle-glance")
                            .on_press(move || glancing.update(|g| *g = !*g))
                            .child(label("Glance", Type::Body)),
                    );

                let beside = view()
                    .flex_1()
                    .min_w(px(0.0))
                    .style_when(move || stage.is_full() && !glancing.get(), |s| s.hidden())
                    .test_id("beside")
                    .child(label("Conversation", Type::Body));

                let body = view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
                    stage,
                    move || glancing.get(),
                    || true,
                    field,
                ));

                view().flex_1().min_h(px(0.0)).child(controls).child(body)
            })
        }

        let mut config = EngineConfig::new(Root::of::<StageBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(1440.0), Points(900.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:beside")?;

        // Closed: beside fills the full width, slot is clipped at 0px, and surface is inactive.
        let beside = app.screen().layout("id:beside")?.ok_or("beside missing")?.bounds;
        assert!((beside.size.width.0 - 1440.0).abs() <= 0.5, "beside fills window when closed: {beside:?}");
        assert!(!ACTIVE.load(Ordering::SeqCst), "surface starts inactive when closed");
        assert!(app.screen().layout("id:test-surface-body")?.is_none(), "surface body stays hidden when closed");

        // Open: slot grows to target width flush with beside, panel sits at slot's leading edge.
        app.press("id:toggle-stage")?;
        app.wait_for("id:test-surface-body")?;
        assert!(ACTIVE.load(Ordering::SeqCst), "surface activates immediately on open");
        let beside_open = app.screen().layout("id:beside")?.ok_or("beside missing")?.bounds;
        let slot_open = app.screen().layout("id:stage-slot")?.ok_or("stage-slot missing")?.bounds;
        let panel_open = app.screen().layout("id:stage")?.ok_or("stage panel missing")?.bounds;
        let expected_beside = 1440.0 - DEFAULT_STAGE_WIDTH;
        assert!(
            (beside_open.size.width.0 - expected_beside).abs() <= 0.5,
            "beside shrinks flush with slot: {beside_open:?}"
        );
        assert!(
            (slot_open.origin.x.0 - expected_beside).abs() <= 0.5
                && (slot_open.size.width.0 - DEFAULT_STAGE_WIDTH).abs() <= 0.5,
            "slot occupies trailing width: {slot_open:?}"
        );
        assert!(
            (panel_open.origin.x.0 - slot_open.origin.x.0).abs() <= 0.5
                && (panel_open.size.width.0 - DEFAULT_STAGE_WIDTH).abs() <= 0.5,
            "panel aligns to slot leading edge with full target width: {panel_open:?}"
        );

        // Close: slot targets 0px while surface stays active during the slide-out, then deactivates.
        app.press("id:toggle-stage")?;
        let beside_closing = app.screen().layout("id:beside")?.ok_or("beside missing")?.bounds;
        assert!(
            (beside_closing.size.width.0 - 1440.0).abs() <= 0.5,
            "beside expands to full width: {beside_closing:?}"
        );
        assert!(ACTIVE.load(Ordering::SeqCst), "surface remains active while slide-out animation runs");
        std::thread::sleep(Duration::from_millis(BASE as u64 + 80));
        app.wait_for("id:beside")?;
        assert!(!ACTIVE.load(Ordering::SeqCst), "surface deactivates once close slide completes");

        // Rapid close -> reopen cancels the pending hide timer so surface stays active.
        app.press("id:toggle-stage")?;
        app.wait_for("id:test-surface-body")?;
        app.press("id:toggle-stage")?;
        std::thread::sleep(Duration::from_millis(50));
        app.press("id:toggle-stage")?;
        std::thread::sleep(Duration::from_millis(BASE as u64 + 80));
        app.wait_for("id:test-surface-body")?;
        assert!(ACTIVE.load(Ordering::SeqCst), "reopening mid-close cancels stale hide timer");

        // Full + Glance: full Stage takes 100%, and entering Glance collapses slot to 0px immediately.
        app.press("id:toggle-full")?;
        let slot_full = app.screen().layout("id:stage-slot")?.ok_or("stage-slot missing")?.bounds;
        assert!((slot_full.size.width.0 - 1440.0).abs() <= 0.5, "full stage takes full width: {slot_full:?}");
        app.press("id:toggle-glance")?;
        let beside_glance = app.screen().layout("id:beside")?.ok_or("beside missing")?.bounds;
        assert!(
            (beside_glance.size.width.0 - 1440.0).abs() <= 0.5,
            "beside reclaims full width when glancing: {beside_glance:?}"
        );
        assert!(app.screen().layout("id:stage-slot")?.is_none(), "full stage slot collapses in Glance");
        assert!(!ACTIVE.load(Ordering::SeqCst), "surface deactivates immediately in Glance");
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn docked_stage_hides_immediately_when_reduce_motion_is_enabled() -> Result<(), String> {
        static ACTIVE: AtomicBool = AtomicBool::new(false);
        ACTIVE.store(false, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("icebow-stage-rm-test-{}", std::process::id()));

        #[component]
        fn ReducedBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                let dir = std::env::temp_dir().join(format!("icebow-stage-rm-test-{}", std::process::id()));
                let prefs = Prefs::start(dir);
                let glancing = signal(false);
                let stage = Stage::new(prefs, glancing);
                stage.register(TestSurface(&ACTIVE));
                let field = LineField::default();

                let beside = view().flex_1().min_w(px(0.0)).test_id("beside").child(
                    nsh_base::button()
                        .test_id("toggle-stage")
                        .on_press(move || {
                            stage.toggle(SurfaceId::terminal());
                        })
                        .child(label("Toggle", Type::Body)),
                );

                view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
                    stage,
                    move || glancing.get(),
                    || true,
                    field,
                ))
            })
        }

        let mut config = EngineConfig::new(Root::of::<ReducedBench>());
        config.environment.os = Os::MacOs;
        config.environment.reduce_motion = true;
        config.viewport = Size::new(Points(1440.0), Points(900.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:beside")?;

        app.press("id:toggle-stage")?;
        app.wait_for("id:test-surface-body")?;
        assert!(ACTIVE.load(Ordering::SeqCst));

        app.press("id:toggle-stage")?;
        assert!(!ACTIVE.load(Ordering::SeqCst), "reduce_motion deactivates surface immediately on close");
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn tablet_fullscreen_stage_clears_top_safe_area_status_bar() -> Result<(), String> {
        static ACTIVE: AtomicBool = AtomicBool::new(false);
        ACTIVE.store(false, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("icebow-stage-ipad-test-{}", std::process::id()));

        #[component]
        fn TabletStageBench() -> impl IntoElement {
            let dir = std::env::temp_dir().join(format!("icebow-stage-ipad-test-{}", std::process::id()));
            let prefs = Prefs::start(dir);
            let glancing = signal(false);
            let stage = Stage::new(prefs, glancing);
            stage.register(TestSurface(&ACTIVE));
            stage.open(SurfaceId::terminal());
            let field = LineField::default();

            let beside = view()
                .flex_1()
                .min_w(px(0.0))
                .style_when(move || stage.is_full(), |s| s.hidden())
                .test_id("beside")
                .child(
                    nsh_base::button()
                        .test_id("toggle-full")
                        .on_press(move || stage.toggle_full())
                        .child(label("Full", Type::Body)),
                );

            view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
                stage,
                move || glancing.get(),
                || true,
                field,
            ))
        }

        let mut config = EngineConfig::new(Root::of::<TabletStageBench>());
        config.environment.os = Os::Ios;
        config.environment.safe_area = EdgeInsets { top: px(24.0), right: px(0.0), bottom: px(20.0), left: px(0.0) };
        config.viewport = Size::new(Points(1180.0), Points(820.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:test-surface-body")?;

        // Docked: terminal pane stays below the 24pt iPad status bar even before Overhead reports.
        let docked_body = app.screen().layout("id:test-surface-body")?.ok_or("docked body missing")?.bounds;
        assert!(
            docked_body.origin.y.0 >= 24.0 + 44.0 - 0.5,
            "docked tablet stage header must clear top safe area: {docked_body:?}"
        );

        // Fullscreen: terminal header still clears the 24pt iPad status bar instead of starting at y=0.
        app.press("id:toggle-full")?;
        app.wait_for("id:test-surface-body")?;
        let full_body = app.screen().layout("id:test-surface-body")?.ok_or("full body missing")?.bounds;
        assert!(
            full_body.origin.y.0 >= 24.0 + 44.0 - 0.5,
            "fullscreen tablet stage header must clear top safe area: {full_body:?}"
        );

        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    struct SecondTestSurface;

    impl Surface for SecondTestSurface {
        fn spec(&self) -> SurfaceSpec {
            SurfaceSpec {
                id: SurfaceId::github(),
                scope: SurfaceScope::Host,
                title: computed(|| SharedString::from("PR #465")),
                close_label: computed(|| SharedString::from("Close pull request")),
                icon: Icon::PullRequest,
                symbol: "arrow.triangle.pull",
                min_width: 400.0,
                can_split_bottom: false,
                keep_alive: false,
                available: computed(|| true),
                badge: computed(|| None),
            }
        }

        fn body(&self, _ctx: SurfaceContext) -> AnyElement {
            view().flex_1().test_id("second-surface-body").child(label("PR body", Type::Body)).into_element()
        }
    }

    #[test]
    fn tablet_stage_switcher_tabs_are_tappable_and_closable() -> Result<(), String> {
        static ACTIVE: AtomicBool = AtomicBool::new(false);
        ACTIVE.store(false, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("icebow-stage-switcher-test-{}", std::process::id()));

        #[component]
        fn SwitcherBench() -> impl IntoElement {
            let dir = std::env::temp_dir().join(format!("icebow-stage-switcher-test-{}", std::process::id()));
            let prefs = Prefs::start(dir);
            let glancing = signal(false);
            let stage = Stage::new(prefs, glancing);
            stage.register(TestSurface(&ACTIVE));
            stage.register(SecondTestSurface);
            stage.open(SurfaceId::terminal());
            stage.open(SurfaceId::github());
            stage.focus_surface(SurfaceId::terminal());
            let field = LineField::default();

            let beside = view().flex_1().min_w(px(0.0)).test_id("beside").child(
                nsh_base::button()
                    .test_id("open-pr")
                    .on_press(move || {
                        stage.open(SurfaceId::github());
                        stage.focus_surface(SurfaceId::terminal());
                    })
                    .child(label("Open PR", Type::Body)),
            );
            view().flex_1().flex_row().min_h(px(0.0)).child(beside).child(docked_with(
                stage,
                move || glancing.get(),
                || true,
                field,
            ))
        }

        let mut config = EngineConfig::new(Root::of::<SwitcherBench>());
        config.environment.os = Os::Ios;
        config.environment.safe_area = EdgeInsets { top: px(24.0), right: px(0.0), bottom: px(20.0), left: px(0.0) };
        config.viewport = Size::new(Points(1180.0), Points(820.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:stage-switcher")?;
        let switcher = app.screen().layout("id:stage-switcher")?.ok_or("switcher missing")?.bounds;
        let term_tab = app.screen().layout("id:stage-tab-terminal")?.ok_or("term tab missing")?.bounds;
        let gh_tab = app.screen().layout("id:stage-tab-github")?.ok_or("gh tab missing")?.bounds;
        let gh_close = app.screen().layout("id:stage-tab-close-github")?.ok_or("gh close missing")?.bounds;

        // Touch switcher bar and tab targets match Rex's 44pt header / 36pt pill touch ergonomics.
        assert!((switcher.size.height.0 - 44.0).abs() <= 0.5, "tablet switcher bar should be 44pt tall: {switcher:?}");
        assert!((term_tab.size.height.0 - 36.0).abs() <= 0.5, "tablet terminal tab should be 36pt tall: {term_tab:?}");
        assert!((gh_tab.size.height.0 - 36.0).abs() <= 0.5, "tablet PR tab should be 36pt tall: {gh_tab:?}");
        assert!(
            gh_close.size.width.0 >= 31.5 && gh_close.size.height.0 >= 31.5,
            "tablet PR tab close button should be generously sized: {gh_close:?}"
        );
        assert!(
            gh_close.origin.x.0 >= gh_tab.origin.x.0 + gh_tab.size.width.0 - 0.5,
            "tab close button must sit beside the tab trigger without overlapping it: tab={gh_tab:?}, close={gh_close:?}"
        );

        // Tapping the PR tab focuses it and shows its body.
        app.press("id:stage-tab-github")?;
        app.wait_for("id:second-surface-body")?;

        // Tapping the PR tab's close button closes it and collapses the switcher back to Terminal.
        app.press("id:stage-tab-close-github")?;
        app.wait_for("id:test-surface-body")?;
        assert!(
            app.screen().layout("id:stage-switcher")?.is_none(),
            "closing the second surface collapses the switcher bar"
        );
        assert!(app.screen().layout("id:second-surface-body")?.is_none(), "closed PR surface body is no longer shown");

        // Reopen PR as an inactive tab beside Terminal and close it directly without focusing it first.
        app.press("id:open-pr")?;
        app.wait_for("id:stage-tab-close-github")?;
        app.press("id:stage-tab-close-github")?;
        app.wait_for("id:test-surface-body")?;
        assert!(
            app.screen().layout("id:stage-switcher")?.is_none(),
            "closing an inactive PR tab removes it and collapses the switcher bar"
        );

        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn width_and_split_ratio_previews_do_not_notify_stage_state_readers() {
        use std::sync::{Arc, Mutex};

        type Outcome = Arc<Mutex<Option<Result<(), String>>>>;
        let outcome: Outcome = Arc::new(Mutex::new(None));
        static SLOT: Mutex<Option<Outcome>> = Mutex::new(None);
        *SLOT.lock().unwrap() = Some(Arc::clone(&outcome));

        #[component]
        fn StageSignalBench() -> impl IntoElement {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let dir = std::env::temp_dir().join(format!("icebow-stage-signal-{}", std::process::id()));
                let stage = Stage::new(Prefs::start(dir.clone()), signal(false));
                stage.open(SurfaceId::terminal());

                let (state_reads, width_reads, split_reads) =
                    (Rc::new(Cell::new(0_usize)), Rc::new(Cell::new(0_usize)), Rc::new(Cell::new(0_usize)));
                let (s_m, w_m, r_m) = (Rc::clone(&state_reads), Rc::clone(&width_reads), Rc::clone(&split_reads));
                let state_memo = computed(move || {
                    s_m.set(s_m.get() + 1);
                    (stage.is_open(), stage.is_full(), stage.primary())
                });
                let width_memo = computed(move || {
                    w_m.set(w_m.get() + 1);
                    stage.width()
                });
                let split_memo = computed(move || {
                    r_m.set(r_m.get() + 1);
                    stage.split_ratio()
                });

                let _ = (state_memo.get(), width_memo.get(), split_memo.get());
                stage.preview_width(640.0);
                stage.preview_width(640.0);
                stage.preview_split_ratio(0.62);
                stage.preview_split_ratio(0.62);
                let _ = (state_memo.get(), width_memo.get(), split_memo.get());

                assert_eq!(state_reads.get(), 1, "preview drags must not wake StageState subscribers");
                assert_eq!(width_reads.get(), 2);
                assert_eq!(split_reads.get(), 2);
                let _ = std::fs::remove_dir_all(&dir);
            }))
            .map_err(|_| "Stage signal isolation test panicked".to_owned());
            if let Some(slot) = SLOT.lock().unwrap().take() {
                *slot.lock().unwrap() = Some(res);
            }
            text("stage-ok").test_id("stage-signal-ok")
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<StageSignalBench>())).unwrap();
        app.wait_for("id:stage-signal-ok").unwrap();
        outcome.lock().unwrap().clone().unwrap().unwrap();
    }

    #[test]
    fn should_sync_opened_file_opens_and_focuses_without_stealing_on_load_completion() {
        let a = std::path::Path::new("/a");
        let b = std::path::Path::new("/b");
        let s1 = icebow_proto::SessionId("s1".into());
        let s2 = icebow_proto::SessionId("s2".into());

        // Fresh direct read while Stage File surface is closed.
        assert!(should_sync_opened_file(None, (a, &s1, "/a/plan.md", false), false, false, false));

        // Already opened synchronously by `Stage::open_file_in_stage` (same host, open, visible).
        assert!(!should_sync_opened_file(None, (a, &s1, "/a/plan.md", false), true, true, true));

        // Fresh request while File is a background tab on the same host brings it to front.
        assert!(should_sync_opened_file(
            Some((a, &s1, "/a/old.md", true)),
            (a, &s1, "/a/new.md", false),
            true,
            false,
            true,
        ));

        // Completing an in-flight load while File is a background tab must not steal focus,
        // even when `hear_file_read` canonicalizes the path.
        assert!(!should_sync_opened_file(
            Some((a, &s1, "~/plan.md", false)),
            (a, &s1, "/Users/me/plan.md", true),
            true,
            false,
            true,
        ));

        // Direct read on another host syncs even if File is already open and visible for host A.
        assert!(should_sync_opened_file(
            Some((a, &s1, "/a/plan.md", true)),
            (b, &s2, "/b/plan.md", false),
            true,
            true,
            false,
        ));
    }

    #[test]
    fn stage_close_target_follows_focus_split_full_and_glance_state() {
        use std::sync::{Arc, Mutex};

        type Outcome = Arc<Mutex<Option<Result<(), String>>>>;
        let outcome: Outcome = Arc::new(Mutex::new(None));
        static SLOT: Mutex<Option<Outcome>> = Mutex::new(None);
        *SLOT.lock().unwrap() = Some(Arc::clone(&outcome));

        #[component]
        fn StageCloseTargetBench() -> impl IntoElement {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let dir = std::env::temp_dir().join(format!("icebow-stage-close-target-{}", std::process::id()));
                let glancing = signal(false);
                let stage = Stage::new(Prefs::start(dir.clone()), glancing);

                // Closed stage never captures Cmd+W.
                assert_eq!(stage.close_target(), None);

                // Open docked GitHub + Terminal split: unfocused docked Stage yields Cmd+W to the window.
                stage.open(SurfaceId::github());
                stage.toggle_split_below(SurfaceId::terminal());
                assert_eq!(stage.close_target(), None, "unfocused docked Stage must not capture Cmd+W");

                // Focusing the bottom Terminal split targets Terminal specifically.
                stage.set_focused(true);
                stage.set_focused_surface(Some(SurfaceId::terminal()));
                assert_eq!(stage.close_target(), Some(SurfaceId::terminal()));

                // Focusing the top GitHub surface targets GitHub specifically.
                stage.set_focused_surface(Some(SurfaceId::github()));
                assert_eq!(stage.close_target(), Some(SurfaceId::github()));

                // Clearing focused surface while Stage chrome stays focused falls back to primary.
                stage.clear_focused_surface(&SurfaceId::github());
                assert_eq!(stage.close_target(), Some(SurfaceId::github()));

                // Full-screen Stage fills the window, so it captures Cmd+W even without inner widget focus.
                stage.set_focused(false);
                stage.toggle_full();
                assert_eq!(stage.close_target(), Some(SurfaceId::github()));

                // Glance covers the Stage, so Cmd+W is never captured while glancing.
                glancing.set(true);
                assert_eq!(stage.close_target(), None);
                glancing.set(false);
                assert_eq!(stage.close_target(), Some(SurfaceId::github()));

                // Closing surfaces cleans up focus state when Stage becomes empty.
                stage.close_surface(&SurfaceId::github());
                assert_eq!(stage.close_target(), Some(SurfaceId::terminal()));
                stage.close_surface(&SurfaceId::terminal());
                assert!(!stage.is_open());
                assert!(!stage.is_focused());
                assert_eq!(stage.close_target(), None);

                let _ = std::fs::remove_dir_all(&dir);
            }))
            .map_err(|_| "Stage close_target test panicked".to_owned());
            if let Some(slot) = SLOT.lock().unwrap().take() {
                *slot.lock().unwrap() = Some(res);
            }
            text("close-target-ok").test_id("stage-close-target-ok")
        }

        let mut app = Headless::start(EngineConfig::new(Root::of::<StageCloseTargetBench>())).unwrap();
        app.wait_for("id:stage-close-target-ok").unwrap();
        outcome.lock().unwrap().clone().unwrap().unwrap();
    }
}
