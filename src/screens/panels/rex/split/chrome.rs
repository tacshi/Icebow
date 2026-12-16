//! Rex-specific pane header additions (Fit chip, Continue/Reconnect/mobile `•••` extra tools) and
//! empty-state helper. Core split/float/zoom/minimize/dock/close controls are delegated to the
//! shared [`crate::ui::pane_stage`] widget module.

use std::rc::Rc;

use nsh_base::{MenuButtonItem, theme};
use nsh_core::prelude::*;

use crate::{
    host::RexSizeMismatch,
    keybindings::NavZone,
    ui::{
        Corner, INSTANT, Icon, NavFocusable, Size, Type, Variant, button, corner, hint_on, icon, icon_of, label, mono,
        pane_stage::{
            self, PaneActionIds, SharedPaneActions, pane_action_btn_size, pane_action_btn_slop, pane_action_icon_size,
        },
        press_scale, small_icon_button, system_menu,
    },
};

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

/// Trailing action buttons inside every Rex pane header (single, split, zoomed, or floating),
/// pairing Rex's extra tools (`Continue` + `Refresh` on desktop, `•••` menu on iPad) with the
/// shared [`pane_stage::pane_actions_view`] controls.
pub(in crate::screens::panels::rex) fn pane_actions_view(
    is_zoomed: impl Fn() -> bool + Copy + 'static,
    is_focused: impl Fn() -> bool + Copy + 'static,
    actions: PaneHeaderActions,
) -> impl IntoElement {
    let block_id = actions.block_id.clone();
    let adding_for_split = actions.adding.clone();
    let extra_actions = actions.clone();
    let extra_tools: Rc<dyn Fn() -> AnyElement> = Rc::new(move || {
        let a = extra_actions.clone();
        let floating = (a.is_floating)();
        let tools_visible = move || floating || is_zoomed() || is_focused();
        if is_desktop() {
            let loading = a.loading.clone();
            let loading_remote = loading.clone();
            let on_continue = a.on_continue.clone();
            let on_continue_remote = on_continue.clone();
            let on_reconnect = a.on_reconnect.clone();
            let on_reconnect_remote = on_reconnect.clone();
            let bid = a.block_id.clone();
            let continue_btn = (a.show_continue)().then(|| {
                small_icon_button(Icon::MessageForward, || "Continue in Icebow".into())
                    .size(px(22.0))
                    .test_id(&format!("rex-pane-continue-{bid}"))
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
                        .test_id(&format!("rex-pane-refresh-{bid}"))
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
                .into_element()
        } else {
            let loading = a.loading.clone();
            let adding = a.adding.clone();
            let on_copy = a.on_copy.clone();
            let on_continue = a.on_continue.clone();
            let on_add_window = a.on_add_window.clone();
            let on_reconnect = a.on_reconnect.clone();
            let bid = a.block_id.clone();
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
                            MenuButtonItem::new("act:continue", "Continue in Icebow").icon("arrow.up.right.square"),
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
            .test_id(&format!("rex-pane-more-{bid}"))
            .into_element()
        }
    });

    pane_stage::pane_actions_view(
        is_zoomed,
        is_focused,
        SharedPaneActions {
            nav_zone: NavZone::Session,
            ids: PaneActionIds {
                actions: SharedString::from(format!("rex-pane-actions-{block_id}")),
                split_right: SharedString::from(format!("rex-pane-split-right-{block_id}")),
                split_down: SharedString::from(format!("rex-pane-split-down-{block_id}")),
                float: SharedString::from(format!("rex-pane-float-{block_id}")),
                minimize: SharedString::from(format!("rex-pane-minimize-{block_id}")),
                zoom: SharedString::from(format!("rex-pane-zoom-{block_id}")),
                zoom_restore: SharedString::from("rex-pane-zoom-restore"),
                close: SharedString::from(format!("rex-split-close-{block_id}")),
            },
            extra_tools: Some(extra_tools),
            can_split: Rc::new(move || !adding_for_split()),
            can_close: Rc::new(|| true),
            is_floating: actions.is_floating,
            can_float: actions.can_float,
            can_zoom: actions.can_zoom,
            on_split_right: actions.on_split_right,
            on_split_down: actions.on_split_down,
            on_float: actions.on_float,
            on_minimize: actions.on_minimize,
            on_zoom: actions.on_zoom,
            on_close: actions.on_close,
        },
    )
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
