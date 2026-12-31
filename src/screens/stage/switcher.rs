//! Compact top surface switcher shown whenever Stage's top pane has more than one open surface.
//! Surfaces without a dedicated sub-header collapse inline into this single row: compound surfaces
//! (`Team`, `Files`) render their inner sub-tabs separated by a crisp hairline before the tab's
//! close button, while the trailing panel controls offer a dedicated Hide Panel action.

use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    HEAD, animate_split, fill_button, header_divider, stage_head_height, stage_header_icon_button, surface_context,
};
use crate::{
    i18n::{Tr, tr},
    keybindings::NavZone,
    stage::{Shown, Stage, SurfaceBadge, SurfaceId},
    ui::{
        INSTANT, Icon, Ink, LineField, NavFocusable, STRONG, Type, compact, icon_of, ink, label, pressable,
        sized_icon_button, tab_strip,
    },
};

/// Compact top surface switcher shown whenever the top pane has `> 1` open surface (including
/// while vertically split, where the bottom pane owns its own header). Surfaces that do not need
/// a dedicated sub-bar collapse into this single row: their optional `active_tab_content` renders
/// inline inside the active pill and their `header_tools` hoist left of the Stage controls.
#[allow(clippy::too_many_arguments)]
pub(super) fn switcher_bar(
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
    let pill_h = if desktop { HEAD - 10.0 } else { 36.0 };
    let pill_max_w = 180.0;
    let strip = tab_strip();
    let tab_icon_size = if desktop { 12.5 } else { 15.0 };
    let tab_text_type = if desktop { Type::Meta } else { Type::Step };
    let close_size = if desktop { 18.0 } else { 32.0 };
    let close_icon_size = if desktop { 11.0 } else { 15.0 };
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
                pressable()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .max_w(px(pill_max_w))
                    .h(px(pill_h))
                    .items_center()
                    .gap(px(if desktop { 4.0 } else { 6.0 }))
                    .pl(px(if desktop { 9.0 } else { 10.0 }))
                    .pr(px(if desktop { 4.0 } else { 6.0 }))
                    .rounded(px(8.0))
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
                    .child(
                        label(move || title.get(), tab_text_type)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .font_weight(FontWeight::MEDIUM)
                            .style_when(move || selected.get(), |s| s.font_weight(STRONG)),
                    )
                    .child(status_dot)
                    .child(count_badge)
                    .into_element()
            };
            let has_custom_tab = signal(false);
            let tab_hovered = signal(false);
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

            let compound_sep = when(
                move || has_custom_tab.get(),
                move || {
                    view()
                        .flex_shrink_0()
                        .w(px(1.0))
                        .h(px(if desktop { 13.0 } else { 18.0 }))
                        .ml(px(if desktop { 2.0 } else { 3.0 }))
                        .mr(px(2.0))
                        .bg(|| theme().border.opacity(0.85))
                        .accessibility_elements_hidden(true)
                },
            );

            strip
                .tab(move || selected.get())
                .items_center()
                .h(px(pill_h))
                .rounded(px(8.0))
                .border(px(0.5))
                .transition_colors()
                .duration(INSTANT)
                .when(desktop, |v| {
                    v.on_mouse_enter(move |_: &MouseEvent| tab_hovered.set(true))
                        .on_mouse_leave(move |_: &MouseEvent| tab_hovered.set(false))
                })
                .style_with(move |s| {
                    if has_custom_tab.get() {
                        s.bg(crate::ui::paint::SEGMENT).border_color(|| theme().border.opacity(0.8))
                    } else if selected.get() {
                        s.bg(crate::ui::paint::SEGMENT_ACTIVE).border_color(|| theme().border.opacity(0.85)).shadow_sm()
                    } else if tab_hovered.get() {
                        s.bg(|| theme().muted.opacity(0.65)).border_color(|| theme().border.opacity(0.0))
                    } else {
                        s.bg(|| theme().card.opacity(0.0)).border_color(|| theme().border.opacity(0.0))
                    }
                })
                .on_aux_click(move |event: &AuxClickEvent| {
                    if event.button == AuxClickButton::Middle {
                        stage.close_surface(&close_id_aux);
                    }
                })
                .child(leading)
                .child(compound_sep)
                .child(
                    sized_icon_button(Icon::Close, close_icon_size, close_size, 0.0, move || close_aria.get())
                        .rounded(px(5.0))
                        .hit_slop(close_slop)
                        .mr(px(if desktop { 3.0 } else { 2.0 }))
                        .style_with(move |s| {
                            if !desktop || tab_hovered.get() {
                                s.opacity(1.0)
                            } else if selected.get() {
                                s.opacity(0.62)
                            } else {
                                s.opacity(0.36)
                            }
                        })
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
                    surface
                        .header_tools(ctx)
                        .map(|tools| view().flex_row().flex_shrink_0().items_center().gap_1().child(tools))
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
    let hide_stage = move || {
        stage.close();
        if is_desktop() {
            field.focus();
        } else {
            dismiss_keyboard();
        }
    };
    let hide_btn = stage_header_icon_button(Icon::StageHide, || tr("app.screens_stage.hide_panel"))
        .test_id("stage-hide-panel")
        .on_press(hide_stage)
        .nav_focus_scoped_when(NavZone::Stage, 0, 900, false, focusable, move || {
            hide_stage();
            true
        });
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(px(stage_head_height()))
        .px_2()
        .bg(|| theme().muted.opacity(0.28))
        .border_b(px(0.5))
        .border_color(|| theme().border.opacity(0.75))
        .test_id("stage-switcher")
        .child(
            // Keep taps active while Terminal or another input holds keyboard focus, and disable
            // horizontal bounce so a short 2-3 tab strip never steals slightly sloppy touch taps.
            scroll()
                .horizontal()
                .on_layout(strip.on_layout())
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
        .child(header_divider())
        .child(split_btn)
        .child(unsplit_btn)
        .child(when(move || !compact(), move || fill_button(stage, focusable)))
        .child(hide_btn)
}
