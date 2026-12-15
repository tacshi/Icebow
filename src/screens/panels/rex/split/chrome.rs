//! Split-pane chrome and overlays: trailing pane header action controls, minimized floating dock
//! bar, GPU-translated drag ghost pill, drop preview overlay, and empty-state helper.

use std::rc::Rc;

use nsh_base::{MenuButtonItem, theme};
use nsh_core::prelude::*;

use super::{
    super::{DropTarget, PaneSlot, RexRowState, RexTarget},
    PaneDragChannels, SPLIT_GUTTER,
};
use crate::{
    host::RexSizeMismatch,
    keybindings::{ActionId, NavZone},
    ui::{
        Corner, INSTANT, Icon, NavFocusable, STRONG, Size, Type, Variant, action_tooltip, button, corner, hint_on,
        icon, icon_of, label, mono, press_scale, sized_icon_button, small_icon_button, system_menu,
    },
};

fn pane_action_btn_size() -> f32 {
    if is_desktop() { 22.0 } else { 36.0 }
}

fn pane_action_btn_slop() -> f32 {
    if is_desktop() { 0.0 } else { 4.0 }
}

fn pane_action_icon_size() -> f32 {
    if is_desktop() { 16.0 } else { 18.0 }
}

fn pane_header_icon_button(glyph: Icon, name: impl Fn() -> SharedString + Copy + 'static) -> nsh_base::ButtonElement {
    sized_icon_button(glyph, pane_action_icon_size(), pane_action_btn_size(), pane_action_btn_slop(), name)
}

/// Compact 1-tap Fit chip shown when a live Rex pane's server grid differs from this viewport's
/// capacity (`[FitScreen icon] {cols}c`, without "Fit" text). Uses theme tokens, native button
/// semantics, desktop tooltip, screen-reader label, and 44pt vertical touch target on mobile.
pub(in crate::screens::panels::rex) fn rex_fit_chip(
    mismatch: RexSizeMismatch,
    test_id: &str,
    on_fit: Rc<dyn Fn()>,
) -> nsh_base::ButtonElement {
    let desktop = is_desktop();
    let cols_label = SharedString::from(format!("{}c", mismatch.server.0));
    let spoken =
        SharedString::from(format!("Fit terminal to this screen ({} by {})", mismatch.server.0, mismatch.server.1));
    let tip = format!(
        "Fit to this pane ({}\u{00d7}{} \u{2192} {}\u{00d7}{})",
        mismatch.server.0, mismatch.server.1, mismatch.viewport.0, mismatch.viewport.1
    );
    let height = if desktop { 22.0 } else { 26.0 };
    let pad_x = if desktop { 6.0 } else { 8.0 };
    let icon_size = if desktop { 12.0 } else { 13.0 };
    let on_press_cb = on_fit.clone();
    let on_remote_cb = on_fit;
    let scale = press_scale(true);

    let chip = nsh_base::button()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap_1()
        .h(px(height))
        .px(px(pad_x))
        .rounded_full()
        .border_1()
        .border_color(|| theme().border.opacity(0.85))
        .bg(|| theme().muted.opacity(0.75))
        .text_color(|| theme().foreground)
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).border_color(|| theme().foreground.opacity(0.25)))
        .active(move |s| s.bg(|| theme().muted).scale(scale))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
        .accessibility_label(move || Some(spoken.clone()))
        .test_id(test_id)
        .on_press(move || on_press_cb())
        .nav_focus_scoped(NavZone::Session, 1, 90, false, move || {
            on_remote_cb();
            true
        })
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::FitScreen, icon_size)))
        .child(mono(move || cols_label.clone(), Type::Micro).tabular_nums().number_of_lines(1_u32));

    if desktop {
        chip.child(hint_on(tip, Placement::Bottom))
    } else {
        chip.hit_slop(EdgeInsets { top: px(9.0), right: px(4.0), bottom: px(9.0), left: px(4.0) })
    }
}

pub(super) fn minimized_floating_bar(
    minimized: Memo<Vec<PaneSlot>>,
    on_restore: Rc<dyn Fn(RexTarget, String)>,
    on_close: Rc<dyn Fn(RexTarget)>,
) -> impl IntoElement {
    dynamic(move || {
        let items = minimized.get();
        if items.is_empty() {
            return None;
        }
        let restore = on_restore.clone();
        let close = on_close.clone();
        Some(
            view()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .bottom(px(10.0))
                .items_center()
                .pointer_events(PointerEvents::BoxNone)
                .test_id("rex-minimized-floating-bar")
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .border_1()
                        .border_color(|| theme().border.opacity(0.8))
                        .bg(|| theme().card.opacity(0.95))
                        .shadow_md()
                        .children(items.into_iter().filter_map(move |slot| {
                            let layer_id = slot.floating.as_ref()?.layer_id.clone();
                            let target = slot.pane.target.clone();
                            let block_id = target.block_id.clone();
                            let title = slot
                                .pane
                                .title
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| {
                                    let lbl = target.block_label.trim();
                                    if lbl.is_empty() { "shell" } else { lbl }
                                })
                                .to_owned();
                            let state = RexRowState::from_raw(slot.pane.program_state.as_deref());
                            let restore_cb = restore.clone();
                            let restore_target = target.clone();
                            let close_cb = close.clone();
                            let title_shared = SharedString::from(title);

                            let lead = match state {
                                RexRowState::Blocked | RexRowState::Working | RexRowState::Error => {
                                    view().size(px(6.0)).rounded_full().bg(move || state.dot_color()).into_element()
                                }
                                RexRowState::Done | RexRowState::Idle => icon(Icon::FloatPane, 12.0).into_element(),
                            };

                            let desktop = is_desktop();
                            let chip_h = if desktop { 24.0 } else { 38.0 };
                            let close_side = if desktop { 18.0 } else { 32.0 };
                            let close_slop = if desktop { 0.0 } else { 6.0 };
                            Some(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_0p5()
                                    .rounded_full()
                                    .bg(|| theme().muted.opacity(0.65))
                                    .pl(px(if desktop { 8.0 } else { 12.0 }))
                                    .pr_1()
                                    .h(px(chip_h))
                                    .child({
                                        let restore_cb_remote = restore_cb.clone();
                                        let restore_target_remote = restore_target.clone();
                                        let layer_id_remote = layer_id.clone();
                                        nsh_base::button()
                                            .flex_row()
                                            .items_center()
                                            .gap_1p5()
                                            .h_full()
                                            .hit_slop(EdgeInsets {
                                                top: px(if desktop { 0.0 } else { 3.0 }),
                                                right: px(0.0),
                                                bottom: px(if desktop { 0.0 } else { 3.0 }),
                                                left: px(0.0),
                                            })
                                            .text_color(|| theme().foreground)
                                            .accessibility_label(format!("Restore floating pane {title_shared}"))
                                            .test_id(&format!("rex-restore-float-{block_id}"))
                                            .on_press(move || restore_cb(restore_target.clone(), layer_id.clone()))
                                            .nav_focus_scoped(NavZone::Session, 4, 10, false, move || {
                                                restore_cb_remote(
                                                    restore_target_remote.clone(),
                                                    layer_id_remote.clone(),
                                                );
                                                true
                                            })
                                            .child(lead)
                                            .child(
                                                label(
                                                    move || title_shared.clone(),
                                                    if desktop { Type::Micro } else { Type::Meta },
                                                )
                                                .font_weight(STRONG)
                                                .max_w(px(140.0))
                                                .number_of_lines(1_u32),
                                            )
                                    })
                                    .child({
                                        let close_cb_remote = close_cb.clone();
                                        let target_remote = target.clone();
                                        small_icon_button(Icon::Close, || "Close this pane".into())
                                            .size(px(close_side))
                                            .hit_slop(EdgeInsets::all(px(close_slop)))
                                            .test_id(&format!("rex-minimized-close-{block_id}"))
                                            .on_press(move || close_cb(target.clone()))
                                            .nav_focus_scoped(NavZone::Session, 4, 20, false, move || {
                                                close_cb_remote(target_remote.clone());
                                                true
                                            })
                                    }),
                            )
                        })),
                ),
        )
    })
}

#[derive(Clone)]
pub(in crate::screens::panels::rex) struct PaneHeaderActions {
    pub block_id: String,
    pub show_continue: Rc<dyn Fn() -> bool>,
    pub adding: Rc<dyn Fn() -> bool>,
    pub loading: Rc<dyn Fn() -> bool>,
    pub is_floating: Rc<dyn Fn() -> bool>,
    pub can_float: Rc<dyn Fn() -> bool>,
    pub can_zoom: Rc<dyn Fn() -> bool>,
    pub on_copy: Rc<dyn Fn()>,
    pub on_add_window: Rc<dyn Fn()>,
    pub on_continue: Rc<dyn Fn()>,
    pub on_reconnect: Rc<dyn Fn()>,
    pub on_split_right: Rc<dyn Fn()>,
    pub on_split_down: Rc<dyn Fn()>,
    pub on_float: Rc<dyn Fn()>,
    pub on_minimize: Rc<dyn Fn()>,
    pub on_zoom: Rc<dyn Fn()>,
    pub on_close: Rc<dyn Fn()>,
}

/// Trailing action buttons inside every Rex pane header (single, split, zoomed, or floating).
///
/// Desktop order: `[Continue?] [Refresh] | [Split right] [Split down] [Float] [Zoom] [Close]`
/// (or `[Continue?] [Refresh] | [Minimize] [Dock] [Close]` on floating panes, and
/// `[Continue?] [Refresh] | [Restore split] [Close]` when zoomed).
/// iPad order: `[••• (Copy, Continue, New tab, Reconnect)] [Split right] [Split down] [Float] [Zoom] [Close]`
/// using touch-sized controls (`36pt` visual / `44pt` hit slop) so single and split tabs expose
/// identical tools in the exact same positions.
pub(in crate::screens::panels::rex) fn pane_actions_view(
    is_zoomed: impl Fn() -> bool + Copy + 'static,
    is_focused: impl Fn() -> bool + Copy + 'static,
    actions: PaneHeaderActions,
) -> impl IntoElement {
    dynamic(move || {
        let a = actions.clone();
        let floating = (a.is_floating)();
        let tools_visible = move || floating || is_zoomed() || is_focused();
        let desktop_pane_tools = is_desktop().then(|| {
            let loading = a.loading.clone();
            let loading_remote = loading.clone();
            let on_continue = a.on_continue.clone();
            let on_continue_remote = on_continue.clone();
            let on_reconnect = a.on_reconnect.clone();
            let on_reconnect_remote = on_reconnect.clone();
            let block_id = a.block_id.clone();
            let continue_btn = (a.show_continue)().then(|| {
                small_icon_button(Icon::MessageForward, || "Continue in Alton".into())
                    .size(px(22.0))
                    .test_id(&format!("rex-pane-continue-{block_id}"))
                    .on_press(move || on_continue())
                    .nav_focus_scoped_when(NavZone::Session, 1, 100, false, tools_visible, move || {
                        on_continue_remote();
                        true
                    })
            });

            view()
                .flex_row()
                .items_center()
                .gap_0p5()
                .flex_shrink_0()
                .child(continue_btn)
                .child(
                    small_icon_button(Icon::Refresh, || "Reconnect terminal stream".into())
                        .size(px(22.0))
                        .test_id(&format!("rex-pane-refresh-{block_id}"))
                        .disabled(move || loading())
                        .on_press(move || on_reconnect())
                        .nav_focus_scoped_when(
                            NavZone::Session,
                            1,
                            110,
                            false,
                            move || tools_visible() && !loading_remote(),
                            move || {
                                on_reconnect_remote();
                                true
                            },
                        ),
                )
                .child(
                    view()
                        .w(px(1.0))
                        .h(px(12.0))
                        .mx_0p5()
                        .flex_shrink_0()
                        .bg(|| theme().border.opacity(0.65))
                        .pointer_events(PointerEvents::None),
                )
        });

        let mobile_pane_more = (!is_desktop()).then(|| {
            let loading = a.loading.clone();
            let adding = a.adding.clone();
            let on_copy = a.on_copy.clone();
            let on_continue = a.on_continue.clone();
            let on_add_window = a.on_add_window.clone();
            let on_reconnect = a.on_reconnect.clone();
            let block_id = a.block_id.clone();
            let trigger = view()
                .size(px(pane_action_btn_size()))
                .hit_slop(EdgeInsets::all(px(pane_action_btn_slop())))
                .items_center()
                .justify_center()
                .rounded(|| corner(Corner::Small))
                .text_color(|| theme().muted_foreground)
                .child(icon_of(|| Icon::More, pane_action_icon_size()));
            system_menu(
                || "Pane actions".into(),
                move || {
                    vec![MenuButtonItem::section(
                        "Actions",
                        vec![
                            MenuButtonItem::new("act:copy", "Copy output").icon("doc.on.doc"),
                            MenuButtonItem::new("act:continue", "Continue in Alton").icon("arrow.up.right.square"),
                            MenuButtonItem::new("act:add", "New tab").icon("plus").disabled(adding()),
                            MenuButtonItem::new("act:reconnect", "Reconnect terminal stream")
                                .icon("arrow.clockwise")
                                .disabled(loading()),
                        ],
                    )]
                },
                move |picked| match picked {
                    "act:copy" => on_copy(),
                    "act:continue" => on_continue(),
                    "act:add" => on_add_window(),
                    "act:reconnect" => on_reconnect(),
                    _ => {}
                },
                trigger,
            )
            .test_id(&format!("rex-pane-more-{block_id}"))
        });

        let on_float = a.on_float.clone();
        let on_minimize = a.on_minimize.clone();
        let on_zoom = a.on_zoom.clone();
        let on_close = a.on_close.clone();
        let can_float = a.can_float.clone();
        let can_zoom = a.can_zoom.clone();
        let block_id = a.block_id;

        let btn_gap = if is_desktop() { 2.0 } else { 4.0 };
        if floating {
            let on_minimize_remote = on_minimize.clone();
            let on_float_remote = on_float.clone();
            let can_float_remote = can_float.clone();
            let on_close_remote = on_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .style_when(move || !is_focused(), |s| s.opacity(0.65).group_hover(|g| g.opacity(1.0)))
                .child(desktop_pane_tools)
                .child(mobile_pane_more)
                .child(
                    pane_header_icon_button(Icon::Minus, || "Minimize floating pane".into())
                        .test_id(&format!("rex-pane-minimize-{block_id}"))
                        .on_press(move || on_minimize())
                        .nav_focus_scoped(NavZone::Session, 1, 140, false, move || {
                            on_minimize_remote();
                            true
                        }),
                )
                .child(
                    pane_header_icon_button(Icon::FloatPane, || "Dock pane".into())
                        .rounded_full()
                        .bg(|| theme().ring.opacity(0.16))
                        .text_color(|| theme().ring)
                        .disabled(move || !can_float())
                        .test_id(&format!("rex-pane-float-{block_id}"))
                        .on_press(move || on_float())
                        .nav_focus_scoped_when(
                            NavZone::Session,
                            1,
                            150,
                            false,
                            move || can_float_remote(),
                            move || {
                                on_float_remote();
                                true
                            },
                        ),
                )
                .child(
                    pane_header_icon_button(Icon::Close, || "Close this pane".into())
                        .test_id(&format!("rex-split-close-{block_id}"))
                        .on_press(move || on_close())
                        .nav_focus_scoped(NavZone::Session, 1, 160, false, move || {
                            on_close_remote();
                            true
                        }),
                )
                .into_element()
        } else if is_zoomed() {
            let on_zoom_remote = on_zoom.clone();
            let on_close_remote = on_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .child(desktop_pane_tools)
                .child(mobile_pane_more)
                .child(
                    pane_header_icon_button(
                        Icon::Shrink,
                        action_tooltip(|| "Restore split".into(), ActionId::StageZoomTerminal),
                    )
                    .rounded_full()
                    .bg(|| theme().ring.opacity(0.16))
                    .text_color(|| theme().ring)
                    .test_id("rex-pane-zoom-restore")
                    .on_press(move || on_zoom())
                    .nav_focus_scoped(NavZone::Session, 1, 150, true, move || {
                        on_zoom_remote();
                        true
                    }),
                )
                .child(
                    pane_header_icon_button(Icon::Close, || "Close this pane".into())
                        .test_id(&format!("rex-split-close-{block_id}"))
                        .on_press(move || on_close())
                        .nav_focus_scoped(NavZone::Session, 1, 160, false, move || {
                            on_close_remote();
                            true
                        }),
                )
                .into_element()
        } else {
            let adding_r = a.adding.clone();
            let adding_r_remote = adding_r.clone();
            let adding_d = a.adding;
            let adding_d_remote = adding_d.clone();
            let on_split_right = a.on_split_right;
            let on_split_right_remote = on_split_right.clone();
            let on_split_down = a.on_split_down;
            let on_split_down_remote = on_split_down.clone();
            let on_float_remote = on_float.clone();
            let can_float_remote = can_float.clone();
            let on_zoom_remote = on_zoom.clone();
            let can_zoom_remote = can_zoom.clone();
            let on_close_remote = on_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .test_id(&format!("rex-pane-actions-{block_id}"))
                .style_when(
                    move || !is_focused(),
                    |s| {
                        s.opacity(0.0)
                            .pointer_events(PointerEvents::None)
                            .group_hover(|g| g.opacity(1.0).pointer_events(PointerEvents::Auto))
                    },
                )
                .child(desktop_pane_tools)
                .child(mobile_pane_more)
                .child(
                    pane_header_icon_button(
                        Icon::SideBySide,
                        action_tooltip(|| "Split right".into(), ActionId::StageSplitTerminal),
                    )
                    .disabled(move || adding_r())
                    .test_id(&format!("rex-pane-split-right-{block_id}"))
                    .on_press(move || on_split_right())
                    .nav_focus_scoped_when(
                        NavZone::Session,
                        1,
                        120,
                        false,
                        move || is_focused() && !adding_r_remote(),
                        move || {
                            on_split_right_remote();
                            true
                        },
                    ),
                )
                .child(
                    pane_header_icon_button(
                        Icon::Stacked,
                        action_tooltip(|| "Split down".into(), ActionId::StageSplitTerminalDown),
                    )
                    .disabled(move || adding_d())
                    .test_id(&format!("rex-pane-split-down-{block_id}"))
                    .on_press(move || on_split_down())
                    .nav_focus_scoped_when(
                        NavZone::Session,
                        1,
                        130,
                        false,
                        move || is_focused() && !adding_d_remote(),
                        move || {
                            on_split_down_remote();
                            true
                        },
                    ),
                )
                .child(
                    pane_header_icon_button(Icon::FloatPane, || "Float pane".into())
                        .disabled(move || !can_float())
                        .test_id(&format!("rex-pane-float-{block_id}"))
                        .on_press(move || on_float())
                        .nav_focus_scoped_when(
                            NavZone::Session,
                            1,
                            140,
                            false,
                            move || is_focused() && can_float_remote(),
                            move || {
                                on_float_remote();
                                true
                            },
                        ),
                )
                .child(
                    pane_header_icon_button(
                        Icon::Expand,
                        action_tooltip(|| "Zoom this pane".into(), ActionId::StageZoomTerminal),
                    )
                    .disabled(move || !can_zoom())
                    .test_id(&format!("rex-pane-zoom-{block_id}"))
                    .on_press(move || on_zoom())
                    .nav_focus_scoped_when(
                        NavZone::Session,
                        1,
                        150,
                        false,
                        move || is_focused() && can_zoom_remote(),
                        move || {
                            on_zoom_remote();
                            true
                        },
                    ),
                )
                .child(
                    pane_header_icon_button(Icon::Close, || "Close this pane".into())
                        .test_id(&format!("rex-split-close-{block_id}"))
                        .on_press(move || on_close())
                        .nav_focus_scoped_when(NavZone::Session, 1, 160, false, is_focused, move || {
                            on_close_remote();
                            true
                        }),
                )
                .into_element()
        }
    })
}

pub(super) fn drop_preview_overlay(
    target: Signal<Option<DropTarget>>,
    room: Signal<nsh_core::prelude::Size<Points>>,
) -> impl IntoElement {
    dynamic(move || {
        let target = target.get()?;
        let sz = room.get();
        let pad = SPLIT_GUTTER;
        let left = target.preview_rect.x * sz.width.0 + pad;
        let top = target.preview_rect.y * sz.height.0 + pad;
        let w = (target.preview_rect.w * sz.width.0 - pad * 2.0).max(0.0);
        let h = (target.preview_rect.h * sz.height.0 - pad * 2.0).max(0.0);
        let caption = SharedString::from(target.zone.label());

        Some(
            view()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(w))
                .h(px(h))
                .items_center()
                .justify_center()
                .rounded(|| corner(Corner::Medium))
                .border_2()
                .border_color(|| theme().ring)
                .bg(|| theme().ring.opacity(0.14))
                .pointer_events(PointerEvents::None)
                .test_id("rex-drop-preview")
                .child(
                    view()
                        .px_2p5()
                        .py_1()
                        .rounded(|| corner(Corner::Medium))
                        .border_1()
                        .border_color(|| theme().ring.opacity(0.45))
                        .bg(|| theme().card.opacity(0.95))
                        .shadow_sm()
                        .child(
                            label(move || caption.clone(), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(|| theme().foreground),
                        ),
                ),
        )
    })
}

pub(super) fn drag_ghost_pill(pane_drag: PaneDragChannels) -> impl IntoElement {
    dynamic(move || {
        let st = pane_drag.session.get()?;
        let text = st.label;

        Some(
            view()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .bind_translate_x(&pane_drag.ghost_x)
                .bind_translate_y(&pane_drag.ghost_y)
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(26.0))
                .px_2p5()
                .max_w(px(240.0))
                .overflow_hidden()
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().ring.opacity(0.5))
                .bg(|| theme().card.opacity(0.96))
                .shadow_lg()
                .pointer_events(PointerEvents::None)
                .test_id("rex-drag-ghost")
                .child(view().text_color(|| theme().ring).child(icon_of(|| Icon::Move, 12.0)))
                .child(
                    label(move || text.clone(), Type::Micro)
                        .font_weight(STRONG)
                        .number_of_lines(1_u32)
                        .text_color(|| theme().foreground),
                ),
        )
    })
}

pub(in crate::screens::panels::rex) fn empty_state_with_action(
    says: impl Into<SharedString>,
    action_title: &'static str,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let says: SharedString = says.into();
    let on_press = Rc::new(on_press);
    let on_press_nav = Rc::clone(&on_press);
    view()
        .flex_1()
        .py_8()
        .px_6()
        .gap_3()
        .items_center()
        .justify_center()
        .child(
            label(move || says.clone(), Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground),
        )
        .child(button(Variant::Default, Size::Sm, action_title).on_press(move || on_press()).nav_focus_in_scope(
            2,
            10,
            true,
            move || {
                on_press_nav();
                true
            },
        ))
        .into_element()
}
