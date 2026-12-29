//! The Right Stage shell: docks live surfaces (Terminal, Simulator, future plugin Canvases) beside
//! the conversation on wide/medium windows, expands to full workspace on demand, supports an
//! internal vertical split (e.g. Canvas/Simulator above Terminal), and degrades to a sheet on
//! phones and narrow windows.

use crate::i18n::l;
use crate::i18n::{Tr, tr};
use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_base::theme;
use nsh_core::{
    LayoutAnimation, LayoutCurve, LayoutTransition,
    element::{LinkedSignal, linked_signal, watch_measure},
    prelude::*,
    time::unix_ms,
};

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{ActionId, NavMode, NavZone, current_keybindings, focus_scope},
    stage::{
        GitHubSurfaceProbe, MIN_SPLIT_PANE_HEIGHT, MIN_SPLIT_TOTAL_HEIGHT, MIN_STAGE_WIDTH, Presentation, Shown, Stage,
        Surface, SurfaceBadge, SurfaceContext, SurfaceId, clamp_split_ratio, clamp_stage_width,
        should_close_github_surface, should_close_session_surface, should_park_side_in_posture,
    },
    ui::{
        BASE, FoldPosture, INSTANT, Icon, Ink, LineField, MARGIN, NavFocusable, STRONG, SwipeRule, Type, across,
        arriving, compact, docks_beside, fold_posture, icon_of, ink, label, panes, room_above, room_below,
        sized_icon_button, small, stage_moves, swipe_committed, swipe_exit, swipe_spring, touch_target, wide_stage,
    },
};

const HEAD: f32 = 34.0;
const MIN_TABLETOP_KEYBOARD_SPLIT_HEIGHT: f32 = 240.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct DockedStageLayout {
    width: f32,
    resizable: bool,
}

fn docked_stage_layout(
    desired: f32,
    window_width: f32,
    side_visible: bool,
    min_surface: f32,
    posture: FoldPosture,
) -> DockedStageLayout {
    if let FoldPosture::Book { right_width, .. } = posture
        && !side_visible
    {
        return DockedStageLayout { width: right_width, resizable: false };
    }
    DockedStageLayout { width: clamp_stage_width(desired, window_width, side_visible, min_surface), resizable: true }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct StageSplitLayout {
    top_height: f32,
    hinge_height: f32,
    bottom_top: f32,
    resizable: bool,
}

fn tabletop_hinge_in_host(total_height: f32, host_top_y: f32, posture: FoldPosture) -> Option<(f32, f32)> {
    let FoldPosture::Tabletop { hinge_top, hinge_bottom, .. } = posture else { return None };
    if total_height <= 0.0 {
        return None;
    }
    let local_top = (hinge_top - host_top_y).clamp(0.0, total_height);
    let local_bottom = (hinge_bottom - host_top_y).clamp(local_top, total_height);
    let below = total_height - local_bottom;
    (local_top >= MIN_SPLIT_PANE_HEIGHT && below >= MIN_SPLIT_PANE_HEIGHT).then_some((local_top, local_bottom))
}

fn tabletop_unsplit_bottom(total_height: f32, host_top_y: f32, posture: FoldPosture) -> f32 {
    let FoldPosture::Tabletop { hinge_top, .. } = posture else { return 0.0 };
    if total_height <= 0.0 {
        return 0.0;
    }
    let local_top = (hinge_top - host_top_y).clamp(0.0, total_height);
    if local_top < MIN_SPLIT_PANE_HEIGHT { 0.0 } else { (total_height - local_top).max(0.0) }
}

fn can_split_stage_in_posture(
    panes_active: bool,
    total_height: f32,
    host_top_y: f32,
    posture: FoldPosture,
    keyboard_open: bool,
) -> bool {
    if matches!(posture, FoldPosture::Tabletop { .. }) {
        return tabletop_hinge_in_host(total_height, host_top_y, posture).is_some()
            || total_height >= MIN_SPLIT_TOTAL_HEIGHT
            || (keyboard_open && total_height >= MIN_TABLETOP_KEYBOARD_SPLIT_HEIGHT);
    }
    panes_active && total_height >= MIN_SPLIT_TOTAL_HEIGHT
}

fn stage_split_layout(
    desired_ratio: f32,
    total_height: f32,
    host_top_y: f32,
    posture: FoldPosture,
) -> StageSplitLayout {
    if let Some((local_top, local_bottom)) = tabletop_hinge_in_host(total_height, host_top_y, posture) {
        let top = local_top.round();
        let bottom = local_bottom.round();
        return StageSplitLayout {
            top_height: top,
            hinge_height: (bottom - top).max(0.0),
            bottom_top: bottom,
            resizable: false,
        };
    }
    let top = (total_height * clamp_split_ratio(desired_ratio, total_height)).round();
    StageSplitLayout { top_height: top, hinge_height: 0.0, bottom_top: top, resizable: true }
}
const GRIP: f32 = 6.0;
const DOUBLE_TAP_MS: f64 = 400.0;
/// Viewport height below which the mobile Stage sheet grabber tightens visually while keeping a
/// full 44pt touch target via vertical hit-slop (e.g. iPhone Duo outer cover landscape at 466pt).
const COMPACT_GRABBER_MAX_HEIGHT: f32 = 500.0;

fn stage_head_height() -> f32 {
    if is_desktop() { HEAD } else { touch_target() }
}

fn stage_action_btn_size() -> f32 {
    if is_desktop() { small() } else { 32.0 }
}

fn stage_action_btn_slop() -> f32 {
    if is_desktop() { 0.0 } else { ((touch_target() - stage_action_btn_size()) / 2.0).max(0.0) }
}

fn stage_action_icon_size() -> f32 {
    if is_desktop() { 16.0 } else { 18.0 }
}

fn stage_header_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> nsh_base::ButtonElement {
    sized_icon_button(glyph, stage_action_icon_size(), stage_action_btn_size(), stage_action_btn_slop(), name)
}

fn header_divider() -> impl IntoElement {
    let height = if is_desktop() { 14.0 } else { 18.0 };
    view().flex_shrink_0().w(px(1.0)).h(px(height)).mx(px(2.0)).bg(|| theme().border.opacity(0.6))
}

fn animate_split() {
    if !reduce_motion() {
        let slide = LayoutTransition::new(LayoutCurve::EaseOut, INSTANT);
        animate_layout(LayoutAnimation { create: None, update: Some(slide), delete: None });
    }
}

pub(in crate::screens) fn dragged(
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
                origin_session: item.session.as_ref().map(|(host, id)| (host, id)),
                detail_linked_sessions: linked,
                detail_merged,
            };
            let prev_ref = prev_summary.as_ref().map(|(h, s)| (h, s));
            let active_ref = active_summary.as_ref().map(|(h, id, s)| (*h, *id, s.as_ref()));
            if should_close_github_surface(&probe, prev_ref, active_ref, |host, id| host.session(id)) {
                stage.close_opened_github_item();
            }
        }

        if let Some((host, session)) = stage.opened_folder()
            && should_close_session_surface(&host, &session, session_is_settled(host, &session), active_pair)
        {
            stage.close_surface(&SurfaceId::files());
        }

        if let Some((host, files)) = stage.opened_handed_files()
            && should_close_session_surface(
                &host,
                &files.session,
                session_is_settled(host, &files.session),
                active_pair,
            )
        {
            stage.close_opened_handed_files();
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

        if let Some((host, session)) = stage.beside() {
            let summary = host.session(&session);
            let is_bound_sidecar =
                stage.beside_parent().is_some() || summary.as_ref().is_some_and(|s| s.role.is_some());
            if !is_bound_sidecar {
                let beside_settled = summary.is_some_and(|s| s.settled || s.archived);
                if should_close_session_surface(&host, &session, beside_settled, active_pair) {
                    stage.close_beside();
                }
            }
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

    // Auto-park left Inbox on medium widths / Book pose when Stage opens docked, or when Glance
    // cannot fit at least two columns beside the sidebar (`< GLANCE_SIDE_BREAKPOINT`), and restore
    // it once neither needs the width.
    let wants_park = computed(move || {
        let width = across();
        let split = panes();
        should_park_side_in_posture(width, split, stage.is_docked() && !desk.glancing(), fold_posture())
            || crate::ui::should_park_side_for_glance(width, split, desk.glancing())
    });
    let was_parked = Cell::new(false);
    effect(move || {
        let park = wants_park.get();
        let prev = was_parked.replace(park);
        if park == prev {
            return;
        }
        untracked(|| {
            if desk.glancing() {
                crate::ui::glides();
            }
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
            untracked(|| {
                if stage.beside_parent().is_some() {
                    stage.suspend_beside();
                } else {
                    stage.close_beside();
                }
            });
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
        let active = stage
            .file_opened_on(&desk.hosts(), prev_home.as_deref())
            .map(|(host, open)| (host, open.session, open.path, open.loaded.is_some()));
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
        } else if prev.is_some() && untracked(|| stage.shows_folder_file()) {
            untracked(|| stage.release_folder_file());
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

    // Open Handed/Attached files in the Handed surface whenever any host opens `files` (from
    // Results or the Command Palette), and clear them when Stage closes the Handed surface.
    let handed_surface_id = SurfaceId::handed();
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
            if freshly_requested {
                untracked(|| stage.sync_handed_files_in_stage(host));
            }
        }
    });
    let was_handed_open = Cell::new(false);
    effect(move || {
        let open = stage.is_surface_open(&handed_surface_id);
        let prev = was_handed_open.replace(open);
        if prev && !open {
            untracked(|| stage.clear_opened_handed_files());
        }
    });
    let files_surface_id = SurfaceId::files();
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
                                || id == SurfaceId::handed()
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
    let tool = |glyph: Icon, name: &'static str| stage_header_icon_button(glyph, l(name));
    let is_full = computed(move || stage.is_full());
    dynamic(move || {
        let full = is_full.get();
        let (glyph, name) = if full {
            (Icon::StageDock, "app.screens_simulator.back_to_a_window")
        } else {
            (Icon::StageExpand, "app.screens_stage.fill_the_window")
        };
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

#[allow(clippy::too_many_arguments)]
fn surface_context(
    glancing: impl Fn() -> bool + Copy + 'static,
    stage: Stage,
    shown: Shown,
    id: SurfaceId,
    panes_active: bool,
    split_active: impl Fn() -> bool + Copy + 'static,
    show_switcher: impl Fn() -> bool + Copy + 'static,
    field: LineField,
) -> SurfaceContext {
    let id_vis = id.clone();
    let id_pres = id.clone();
    let id_bot = id;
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
    let in_switcher = computed(move || {
        let is_bottom = split_active() && shown.split_bottom().as_ref() == Some(&id_bot);
        !is_bottom && show_switcher()
    });
    SurfaceContext { stage, presentation, active, in_switcher, field }
}

/// Compact top surface switcher shown whenever the top pane has `> 1` open surface (including
/// while vertically split, where the bottom pane owns its own header). Surfaces that do not need
/// a dedicated sub-bar collapse into this single row: their optional `active_tab_content` renders
/// inline inside the active pill and their `header_tools` hoist left of the Stage controls.
#[allow(clippy::too_many_arguments)]
fn switcher_bar(
    glancing: impl Fn() -> bool + Copy + 'static,
    stage: Stage,
    shown: Shown,
    panes_active: bool,
    split_active: impl Fn() -> bool + Copy + 'static,
    show_switcher: impl Fn() -> bool + Copy + 'static,
    can_split: impl Fn() -> bool + Copy + 'static,
    focusable: impl Fn() -> bool + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let open = move || shown.switcher_tabs(split_active());
    let primary = move || shown.primary();
    let desktop = is_desktop();
    let pill_h = if desktop { HEAD - 8.0 } else { 36.0 };
    let pill_max_w = 180.0;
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
    let open_keys = move || {
        open()
            .into_iter()
            .map(|id| {
                let generation = stage.surface_generation(&id);
                (id, generation)
            })
            .collect::<Vec<_>>()
    };
    let pills = each(
        open_keys,
        |key: &(SurfaceId, Option<u64>)| key.clone(),
        move |key, idx| {
            let (target, generation) = key.get_untracked();
            let chosen = target.clone();
            let selected = computed(move || primary().as_ref() == Some(&target));
            let pair = generation.and_then(|generation| stage.surface_entry(&chosen, generation));
            let spec = pair.as_ref().map(|(s, _)| s.clone());
            let surface = pair.map(|(_, s)| s);
            let glyph = spec.as_ref().map_or(Icon::Terminal, |s| s.icon);
            let fallback_title = chosen.0.clone();
            let title = spec.as_ref().map(|s| s.title).unwrap_or_else(|| computed(move || fallback_title.clone()));
            let badge = spec.as_ref().map(|s| s.badge).unwrap_or_else(|| computed(|| None));
            let close_id = chosen.clone();
            let close_id_nav = chosen.clone();
            let close_id_aux = chosen.clone();
            let close_test_id = format!("stage-tab-close-{}", chosen.as_str());
            let close_aria = spec
                .as_ref()
                .map(|s| s.close_label)
                .unwrap_or_else(|| computed(|| tr("app.screens_stage.close_surface")));
            let order = 100_u16.saturating_add((idx.get_untracked().min(99) as u16) * 2);

            let tab_ctx = surface_context(
                glancing,
                stage,
                shown,
                chosen.clone(),
                panes_active,
                split_active,
                show_switcher,
                field,
            );
            let tab_surface = surface.clone();
            let tab_icon_fn = surface.as_ref().and_then(|s| s.tab_icon());
            let tab_chosen = chosen.clone();
            let standard_tab = move || {
                let switch_to = tab_chosen.clone();
                let switch_remote = tab_chosen.clone();
                let tab_icon_fn = tab_icon_fn.clone();
                let tab_test_id = format!("stage-tab-{}", tab_chosen.as_str());
                let status_dot = when(
                    move || matches!(badge.get(), Some(SurfaceBadge::Attention | SurfaceBadge::Live)),
                    move || {
                        let dot_color = move || match badge.get() {
                            Some(SurfaceBadge::Attention) => ink(Ink::Attention),
                            Some(SurfaceBadge::Live) => ink(Ink::Live),
                            _ => theme().muted_foreground,
                        };
                        view().size(px(6.0)).rounded_full().flex_shrink_0().bg(dot_color)
                    },
                );
                let count_badge = when(
                    move || matches!(badge.get(), Some(SurfaceBadge::Count(n)) if n > 0),
                    move || {
                        let count = move || match badge.get() {
                            Some(SurfaceBadge::Count(n)) => SharedString::from(n.to_string()),
                            _ => SharedString::default(),
                        };
                        view()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded_full()
                            .bg(crate::ui::paint::MUTED)
                            .text_color(crate::ui::paint::MUTED_FG)
                            .child(label(count, Type::Micro).tabular_nums().font_weight(STRONG))
                    },
                );
                crate::ui::pressable()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .max_w(px(pill_max_w))
                    .h(px(pill_h))
                    .items_center()
                    .gap(px(if desktop { 4.0 } else { 6.0 }))
                    .pl(px(if desktop { 8.0 } else { 10.0 }))
                    .pr(px(if desktop { 4.0 } else { 6.0 }))
                    .rounded(crate::ui::paint::CORNER_SM)
                    .hit_slop(EdgeInsets { top: px(tab_v_slop), right: px(0.0), bottom: px(tab_v_slop), left: px(0.0) })
                    .transition_colors()
                    .duration(INSTANT)
                    .text_color(move || if selected.get() { theme().foreground } else { theme().muted_foreground })
                    .role(AccessibilityRole::Tab)
                    .selected(move || selected.get())
                    .active(|s| s.bg(crate::ui::paint::BORDER))
                    .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
                    .accessibility_label(move || Some(title.get()))
                    .test_id(&tab_test_id)
                    .on_press(move || stage.focus_surface(switch_to.clone()))
                    .nav_focus_scoped_when(NavZone::Stage, 0, order, false, focusable, move || {
                        stage.focus_surface(switch_remote.clone());
                        true
                    })
                    .child(
                        view()
                            .flex_shrink_0()
                            .child(icon_of(move || tab_icon_fn.as_ref().map_or(glyph, |f| f()), tab_icon_size)),
                    )
                    .child(label(move || title.get(), tab_text_type).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
                    .child(status_dot)
                    .child(count_badge)
                    .into_element()
            };
            let has_custom_tab = signal(false);
            let leading = dynamic(move || {
                let is_selected = selected.get();
                if is_selected && let Some(custom) = tab_surface.as_ref().and_then(|s| s.active_tab_content(tab_ctx)) {
                    if !has_custom_tab.get_untracked() {
                        has_custom_tab.set(true);
                    }
                    return custom;
                }
                if has_custom_tab.get_untracked() {
                    has_custom_tab.set(false);
                }
                untracked(&standard_tab)
            });

            let pill_ref = element_ref();
            let pill_laid_out = signal(false);
            effect(move || {
                if pill_laid_out.get() && selected.get() {
                    pill_ref.reveal(
                        RevealOptions::default().horizontal(ScrollAlignment::Nearest).animated(!reduce_motion()),
                    );
                }
            });

            view()
                .element_ref(&pill_ref)
                .on_layout(move |_: &Bounds<Points>| {
                    if !pill_laid_out.get_untracked() {
                        pill_laid_out.set(true);
                    }
                })
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .h(px(pill_h))
                .rounded(crate::ui::paint::CORNER_SM)
                .transition_colors()
                .duration(INSTANT)
                .style_when(move || selected.get() && !has_custom_tab.get(), |s| s.bg(crate::ui::paint::SELECTION))
                .style_when(
                    move || has_custom_tab.get(),
                    |s| s.bg(crate::ui::paint::SEGMENT).border(px(0.5)).border_color(|| theme().border.opacity(0.65)),
                )
                .on_aux_click(move |event: &AuxClickEvent| {
                    if event.button == AuxClickButton::Middle {
                        stage.close_surface(&close_id_aux);
                    }
                })
                .child(leading)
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

    // Hoist the active top surface's `header_tools` into this unified row whenever that surface
    // does not render its own sub-header bar beneath the switcher.
    let primary_key = computed(move || {
        shown.primary().and_then(|id| stage.surface_generation(&id).map(|generation| (id, generation)))
    });
    let hoisted_tools = dynamic(move || {
        let Some((id, generation)) = primary_key.get() else {
            return view().into_element();
        };
        untracked(|| {
            let Some((_, surface)) = stage.surface_entry(&id, generation) else {
                return view().into_element();
            };
            let ctx = surface_context(glancing, stage, shown, id, panes_active, split_active, show_switcher, field);
            let hoists = surface.clone();
            when(
                move || !hoists.needs_sub_header(ctx),
                move || {
                    surface.header_tools(ctx).map(|tools| {
                        let surface_vis = surface.clone();
                        let divider = when(move || surface_vis.header_tools_visible(ctx), header_divider);
                        view().flex_row().flex_shrink_0().items_center().gap_1().child(tools).child(divider)
                    })
                },
            )
            .into_element()
        })
    });

    let split_btn = when(
        move || !split_active() && can_split() && stage.splittable_candidate().is_some(),
        move || {
            let do_split = move || {
                if let Some(candidate) = untracked(|| stage.splittable_candidate()) {
                    animate_split();
                    stage.toggle_split_below(candidate);
                }
            };
            stage_header_icon_button(Icon::Stacked, || tr("app.screens_stage.split_below"))
                .on_press(do_split)
                .nav_focus_scoped_when(NavZone::Stage, 0, 750, false, focusable, move || {
                    do_split();
                    true
                })
        },
    );
    let unsplit_btn = when(split_active, move || {
        let do_unsplit = move || {
            animate_split();
            stage.unsplit();
        };
        stage_header_icon_button(Icon::Stacked, || tr("app.screens_stage.unsplit_panel"))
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
            .unwrap_or_else(|| tr("app.screens_stage.hide_panel"))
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
                .fading_edge_length(|| nsh_core::FadingEdge::both(px(12.0)))
                .keyboard_taps(KeyboardTaps::Always)
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .label(Tr("app.screens_stage.stage_surfaces"))
                .child(view().flex_row().items_center().h_full().gap(px(if desktop { 4.0 } else { 6.0 })).child(pills)),
        )
        .child(hoisted_tools)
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
    show_switcher: impl Fn() -> bool + Copy + 'static,
    split_layout: impl Fn() -> StageSplitLayout + Copy + 'static,
    unsplit_bottom: impl Fn() -> f32 + Copy + 'static,
    field: LineField,
) -> impl IntoElement {
    let id = spec.id.clone();
    let id_top = id.clone();
    let id_bot = id.clone();
    let id_close = id.clone();
    let keep_alive = spec.keep_alive;

    let ctx = surface_context(glancing, stage, shown, id.clone(), panes_active, split_active, show_switcher, field);
    let active = ctx.active;
    let presentation = ctx.presentation;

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

    view()
        .element_ref(&pane_ref)
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .top(
            move || {
                if is_split_bottom.get() { Length::from(px(split_layout().bottom_top)) } else { Length::from(px(0.0)) }
            },
        )
        .h(move || if is_split_top.get() { Length::from(px(split_layout().top_height)) } else { auto() })
        .bottom(move || {
            if is_split_top.get() {
                auto()
            } else if is_split_bottom.get() {
                Length::from(px(0.0))
            } else {
                Length::from(px(unsplit_bottom()))
            }
        })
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
                // Show the pane's header when:
                // - single top surface (unified bar with Fill + Close, plus Unsplit if split), OR
                // - bottom split pane (owns its own compact bar + Close), OR
                // - top pane is multi-tabbed AND this surface needs its own sub-bar (Terminal,
                //   Preview, Simulator). Surfaces that don't need a sub-bar hoist their tools
                //   into `switcher_bar` instead, so mounting this header conditionally via `when`
                //   guarantees `header_tools` is never mounted in two places at once.
                let surface_bar = surface.clone();
                let top_multi_tabbed = move || !is_split_bottom.get() && shown.switcher_tabs(split_active()).len() > 1;
                let show_header = computed(move || {
                    if owns_chrome.get() {
                        return false;
                    }
                    !top_multi_tabbed() || surface_bar.needs_sub_header(ctx)
                });
                let show_stage_actions = move || is_split_bottom.get() || !top_multi_tabbed();

                let header = {
                    let surface_hdr = surface.clone();
                    let spec_icon = spec.icon;
                    let spec_title = spec.title;
                    let close_aria = spec.close_label;
                    let id_close = id_close.clone();
                    when(
                        move || show_header.get(),
                        move || {
                            let leading = surface_hdr.header_leading(ctx);
                            let tools = surface_hdr.header_tools(ctx);
                            let has_tools = tools.is_some();
                            let header_title = move || {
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
                                            .text_color(crate::ui::paint::MUTED_FG)
                                            .child(icon_of(move || spec_icon, 13.0)),
                                    )
                                    .child(
                                        label(move || spec_title.get(), Type::Meta)
                                            .number_of_lines(1)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0)),
                                    )
                            };
                            let leading_el = match leading {
                                Some(el) => view().flex_row().flex_1().min_w(px(0.0)).items_center().gap_1().child(el),
                                None => view()
                                    .flex_row()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .items_center()
                                    .child(when(show_stage_actions, header_title)),
                            };
                            let header_focusable = move || stage.is_open() && active.get() && show_header.get();
                            let surface_vis = surface_hdr.clone();
                            let divider = when(
                                move || has_tools && show_stage_actions() && surface_vis.header_tools_visible(ctx),
                                header_divider,
                            );
                            let unsplit = when(
                                move || split_active() && show_stage_actions() && !is_split_bottom.get(),
                                move || {
                                    let do_unsplit = move || {
                                        animate_split();
                                        stage.unsplit();
                                    };
                                    stage_header_icon_button(Icon::Stacked, || tr("app.screens_stage.unsplit_panel"))
                                        .on_press(do_unsplit)
                                        .nav_focus_scoped_when(
                                            NavZone::Stage,
                                            0,
                                            700,
                                            false,
                                            header_focusable,
                                            move || {
                                                do_unsplit();
                                                true
                                            },
                                        )
                                },
                            );
                            let fill = when(
                                move || !compact() && show_stage_actions() && !is_split_bottom.get(),
                                move || fill_button(stage, header_focusable),
                            );
                            let id_close = id_close.clone();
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
                                .child(leading_el)
                                .child(tools)
                                .child(divider)
                                .child(unsplit)
                                .child(fill)
                                .child(close)
                        },
                    )
                };

                let body_content = if keep_alive {
                    surface.body(ctx)
                } else {
                    let surface_body = surface.clone();
                    when(move || active.get(), move || surface_body.body(ctx)).into_element()
                };

                let body_wrap = view()
                    .flex_1()
                    .min_h(px(0.0))
                    .relative()
                    .style_when(move || owns_chrome.get(), |s| s.pointer_events(PointerEvents::BoxNone))
                    .child(body_content);
                let body_wrap = if owns_phone_sheet { body_wrap } else { body_wrap.test_id(id_test.as_str()) };

                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .style_when(move || owns_chrome.get(), |s| s.pointer_events(PointerEvents::BoxNone))
                    .child(header)
                    .child(body_wrap)
            },
        ))
}

/// Shared body of the Stage (switcher bar + mounted surfaces + optional vertical split handle).
fn stage_inner(
    glancing: impl Fn() -> bool + Copy + 'static,
    stage: Stage,
    shown: Shown,
    panes_active: bool,
    field: LineField,
) -> impl IntoElement {
    let host_ref = element_ref();
    let room = signal(0.0_f32);
    let host_top_y = signal(0.0_f32);
    watch_measure(
        move || host_ref.node(),
        move |m: &Measurement, _root: Size<Points>| {
            let h = m.frame.size.height.0;
            if (room.get_untracked() - h).abs() > 0.5 {
                room.set(h);
            }
            let y = m.page.y.0;
            if (host_top_y.get_untracked() - y).abs() > 0.5 {
                host_top_y.set(y);
            }
        },
    );
    let can_split = move || {
        can_split_stage_in_posture(
            panes_active,
            room.get(),
            host_top_y.get(),
            fold_posture(),
            keyboard_height().0 > 0.0,
        )
    };
    let split_active = move || shown.split_bottom().is_some() && can_split();
    let split_layout = move || stage_split_layout(stage.split_ratio(), room.get(), host_top_y.get(), fold_posture());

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
            .top(move || px(split_layout().top_height - GRIP / 2.0))
            .h(px(GRIP))
            .cursor(Cursor::RowResize)
            .test_id("stage-split-resize");
        dragged(
            handle,
            stage,
            move || began.set(untracked(|| split_layout().top_height)),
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

    let tabletop_hinge = when(
        move || split_active() && split_layout().hinge_height > 0.0,
        move || {
            view()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .top(move || px(split_layout().top_height))
                .h(move || px(split_layout().hinge_height))
                .bg(crate::ui::paint::BACKGROUND)
                .pointer_events(PointerEvents::None)
                .accessibility_elements_hidden(true)
                .test_id("stage-tabletop-hinge")
        },
    );

    let unsplit_tabletop_bottom = move || {
        if split_active() {
            return 0.0;
        }
        // Simulator arranges its own upper/lower Tabletop split.
        if shown.primary().is_some_and(|id| id == SurfaceId::simulator()) {
            return 0.0;
        }
        tabletop_unsplit_bottom(room.get(), host_top_y.get(), fold_posture())
    };
    let surface_keys = move || stage.surface_keys();
    let host = view()
        .element_ref(&host_ref)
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
            surface_keys,
            |key: &(SurfaceId, u64)| key.clone(),
            move |key, _| {
                let (id, generation) = key.get_untracked();
                stage.surface_entry(&id, generation).map(|(spec, surface)| {
                    surface_pane(
                        glancing,
                        stage,
                        shown,
                        spec,
                        surface,
                        panes_active,
                        split_active,
                        show_switcher,
                        split_layout,
                        unsplit_tabletop_bottom,
                        field,
                    )
                })
            },
        ))
        .child(tabletop_hinge)
        .child(when(move || split_active() && split_layout().resizable, split_grip));

    view()
        .flex_1()
        .min_h(px(0.0))
        .style_when(primary_owns_chrome, |s| s.pointer_events(PointerEvents::BoxNone))
        .child(when(show_switcher, move || {
            let switcher_focusable = move || stage.is_open() && !(panes_active && glancing());
            switcher_bar(
                glancing,
                stage,
                shown,
                panes_active,
                split_active,
                show_switcher,
                can_split,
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
    docks_beside(move || stage.is_open() && !glancing());
    let on_screen = signal(untracked(|| visible.get()));
    let shown = Shown::new(stage, computed(move || on_screen.get()));
    let full = move || stage.is_full() && !glancing();
    let min_surface =
        move || shown.primary().and_then(|id| stage.spec_of(&id)).map_or(MIN_STAGE_WIDTH, |s| s.min_width);
    let layout = move || {
        let side_up = side_visible() && wide_stage() && !matches!(fold_posture(), crate::ui::FoldPosture::Book { .. });
        docked_stage_layout(stage.width(), across(), side_up, min_surface(), fold_posture())
    };
    let width = move || layout().width;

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
                let clamped = clamp_stage_width(next, untracked(across), side_up, untracked(min_surface));
                stage.preview_width(clamped);
            },
            move || stage.commit_width(),
            move || stage.reset_width(),
        )
    };

    // On tablets (`panes() && !is_desktop()`), the docked Right Stage sits beside the left/center
    // navigation stacks inside `Top::System` (which has no top safe-area padding on `body`) and
    // has no system navigation bar above it — only the status bar (`safe_area().top`). Reading
    // `room_above()` here would add the sibling navigation bar's height once it reports layout,
    // shifting the docked Stage header down out of alignment with the sidebar and center bars.
    let tablet_top = move || {
        if is_desktop() { px(0.0) } else { px(safe_area().top.0) }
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
    let surface_owns_horizontal_pan = move || {
        let owns = |id: &SurfaceId| {
            id.as_str().starts_with("canvas:")
                || *id == SurfaceId::preview()
                || *id == SurfaceId::file()
                || *id == SurfaceId::github()
                || (*id == SurfaceId::files()
                    && (stage.files_tab() == crate::stage::FilesTab::Changes || stage.shows_folder_file()))
        };
        shown.primary().is_some_and(|id| owns(&id)) || stage.split_bottom().is_some_and(|id| owns(&id))
    };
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
            .pan_enabled(move || visible.get() && !swipe_dismissing.get() && !surface_owns_horizontal_pan())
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
        .style_when(move || !is_desktop() && !full(), |s| s.border_l(px(1.0)).border_color(crate::ui::paint::BORDER))
        .style_when(move || !on_screen.get(), |s| s.hidden())
        .bind_translate_x(&right_slide)
        .child(stage_inner(glancing, stage, shown, true, field))
        .child(when(move || is_desktop() && visible.get() && !full() && layout().resizable, resize_grip))
        .child(when(move || !is_desktop() && visible.get() && !surface_owns_horizontal_pan(), touch_close_edge));

    let kb = current_keybindings();
    let stage_remote_focused = move || kb.is_some_and(|kb| kb.nav().mode() == NavMode::Stage);
    let stage_remote_nav = move || {
        kb.is_some_and(|kb| {
            kb.nav().mode() == NavMode::Navigate && kb.nav().zone() == crate::keybindings::NavZone::Stage
        })
    };
    let panel = crate::ui::pictured_panel(view().absolute())
        .element_ref(&whole)
        .top(px(0.0))
        .bottom(px(0.0))
        .left(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .pt(tablet_top)
        .style_when(full, |s| s.right(px(0.0)))
        .style_when(move || is_desktop() && !full(), |s| s.border_l(px(1.0)).border_color(crate::ui::paint::BORDER))
        .style_when(
            move || !full() && stage_remote_focused(),
            |s| s.border_l(px(2.0)).border_color(crate::ui::paint::ATTENTION),
        )
        .style_when(move || !full() && stage_remote_nav(), |s| s.border_l(px(2.0)).border_color(crate::ui::paint::LIVE))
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
                let compact_grabber = move || window().height.0 < COMPACT_GRABBER_MAX_HEIGHT;
                view()
                    .flex_shrink_0()
                    .h(move || px(if compact_grabber() { 16.0 } else { 24.0 }))
                    .hit_slop(EdgeInsets { top: px(14.0), right: px(0.0), bottom: px(14.0), left: px(0.0) })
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
                    .child(view().w(px(36.0)).h(px(4.0)).rounded_full().bg(crate::ui::paint::BORDER))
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
        .style_when(move || !owns_sheet_chrome(), |s| s.bg(crate::ui::paint::BACKGROUND).overflow_hidden())
        .style_when(
            move || !owns_sheet_chrome() && !fills_over_line(),
            |s| s.border_b(px(1.0)).border_color(crate::ui::paint::BORDER).shadow_md(),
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
    let sheet_surface_owns_pan = move || {
        let owns = |id: &SurfaceId| {
            id.as_str().starts_with("canvas:")
                || *id == SurfaceId::preview()
                || *id == SurfaceId::file()
                || *id == SurfaceId::github()
                || (*id == SurfaceId::files()
                    && (stage.files_tab() == crate::stage::FilesTab::Changes || stage.shows_folder_file()))
        };
        shown.primary().is_some_and(|id| owns(&id)) || stage.split_bottom().is_some_and(|id| owns(&id))
    };
    let body = if !is_desktop() {
        body.pan_values(Some(&drag_x), None)
            .pan_activation(PanActivation::default().edge(PanEdge::Left))
            .pan_enabled(move || {
                stage.is_open() && !owns_sheet_chrome() && !dismissing.get() && !sheet_surface_owns_pan()
            })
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
mod tests;
