//! Inline Quick-Bind modal opened by right-clicking any bindable button ("Bind key…"), plus
//! the reusable live key + plugin trigger recorder control shared with Settings → Shortcuts.

use crate::i18n::{Tr, l, tr, tr_args_string};
use std::rc::Rc;

use nsh_base::{shortcut_input, theme};
use nsh_core::{KeyEvent, platform::Os, prelude::*};

use crate::{
    keybindings::{ActionId, Binding, Keybindings, NavZone, focus_scope, recorded_binding},
    ui::{
        Corner, INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, button, corner, icon, label, mono,
        overlay_presence, palette_closes, palette_opens, small_icon_button,
    },
};

/// Result of pressing a key or plugin button inside the live recorder.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingCapture {
    None,
    Error(String),
    Conflict { binding: Binding, conflicts: Vec<ActionId> },
}

/// Reusable live key & plugin button recorder box. Focuses automatically on mount so the user can
/// immediately press a keyboard shortcut or enabled input-plugin trigger.
pub(crate) fn key_recorder(kb: Keybindings, action: ActionId, on_done: impl Fn() + Copy + 'static) -> impl IntoElement {
    let pending = signal(PendingCapture::None);
    let capture_ref = element_ref();

    let commit = move |binding: Binding| {
        let conflicts = untracked(|| kb.conflicts(action, &binding));
        if conflicts.is_empty() {
            let _ = pending.try_set(PendingCapture::None);
            kb.add_binding(action, binding, false);
            on_done();
        } else {
            let _ = pending.try_set(PendingCapture::Conflict { binding, conflicts });
        }
    };

    let plugin_id = kb.start_plugin_capture(move |binding| {
        commit(binding);
    });
    cleanup(move || {
        kb.stop_plugin_capture(plugin_id);
    });

    // Only a view on screen takes the focus, which the recorder is from the next frame.
    spawn(async move {
        next_frame().await;
        capture_ref.focus();
    });

    let record = move |recorded: &SharedString| {
        // Empty is its "cleared", which adding a binding has no use for.
        if recorded.is_empty() {
            return;
        }
        match recorded_binding(recorded, try_os().unwrap_or(Os::Windows)) {
            Ok(binding) => commit(binding),
            Err(err) => pending.set(PendingCapture::Error(err)),
        }
    };

    // What the input leaves to the app bubbles here: Escape, and bare Backspace and Delete, which
    // can be bound.
    let on_key_down = move |event: &KeyEvent| {
        let mods = event.modifiers;
        if event.repeat || mods.ctrl || mods.alt || mods.shift || mods.cmd {
            return;
        }
        match event.key.as_str() {
            "Escape" => {
                pending.set(PendingCapture::None);
                on_done();
            }
            "Backspace" => commit(Binding::key("backspace")),
            "Delete" => commit(Binding::key("delete")),
            _ => {}
        }
    };

    let prompt_text = move || -> SharedString {
        if let Some((_, prompt)) = kb.active_recorder_hint() {
            SharedString::from(prompt)
        } else {
            tr("app.widgets_key_recorder.press_any_key")
        }
    };
    let prompt_icon = move || {
        if let Some((ic, _)) = kb.active_recorder_hint() { Icon::of_input_plugin(ic) } else { Icon::Keyboard }
    };

    // Always empty, so it shows the prompt while it records.
    let recorder = shortcut_input()
        .element_ref(&capture_ref)
        .value(Some(SharedString::default()))
        .placeholder(move || Some(prompt_text()))
        .accessibility_label(l("app.widgets_key_recorder.press_any_key_to_bind_press_escape_to_ca"))
        .on_change(record)
        .flex_1()
        .min_w(px(0.0))
        .py_2p5()
        .text_size(px(Type::Step.size()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(crate::ui::paint::FOREGROUND);

    let capture_box = view()
        .on_key_down(on_key_down)
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::RING)
        .bg(|| crate::ui::ink(Ink::LiveWash))
        .test_id("key-recorder")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    view()
                        .flex_shrink_0()
                        .text_color(|| crate::ui::ink(Ink::Live))
                        .child(dynamic(move || icon(prompt_icon(), 15.0))),
                )
                .child(recorder),
        )
        .child(
            button(Variant::Ghost, Size::Xs, Tr("common.cancel"))
                .test_id("key-recorder-cancel")
                .on_press(move || {
                    pending.set(PendingCapture::None);
                    on_done();
                })
                .nav_focus_in_trap(2, 70, false, move || {
                    pending.set(PendingCapture::None);
                    on_done();
                    true
                }),
        );

    let feedback = dynamic(move || match pending.get() {
        PendingCapture::None => None::<View>,
        PendingCapture::Error(msg) => Some(
            view().pt_1().child(label(SharedString::from(msg), Type::Micro).text_color(crate::ui::paint::DESTRUCTIVE)),
        ),
        PendingCapture::Conflict { binding, conflicts } => {
            let current_os = try_os().unwrap_or(Os::Windows);
            let shown = kb.format_binding(&binding, current_os);
            let names: Vec<SharedString> = conflicts.iter().map(|a| a.label()).collect();
            let msg = tr_args_string(
                "app.widgets_key_recorder.shown_is_already_bound_to_other",
                &[("shown", &shown), ("other", &names.join(", "))],
            );
            let b_replace = binding.clone();
            let b_replace_nav = binding.clone();
            let b_keep = binding.clone();
            let b_keep_nav = binding;
            Some(
                view()
                    .mt_2()
                    .p_2p5()
                    .gap_2()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(|| crate::ui::ink(Ink::Attention).opacity(0.4))
                    .bg(|| crate::ui::ink(Ink::AttentionWash))
                    .child(
                        label(SharedString::from(msg), Type::Micro)
                            .text_pretty()
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_1p5()
                            .child(
                                button(Variant::Default, Size::Xs, Tr("app.widgets_key_recorder.keep_both"))
                                    .on_press(move || {
                                        let _ = pending.try_set(PendingCapture::None);
                                        kb.add_binding(action, b_keep.clone(), false);
                                        on_done();
                                    })
                                    .nav_focus_in_trap(2, 71, false, move || {
                                        let _ = pending.try_set(PendingCapture::None);
                                        kb.add_binding(action, b_keep_nav.clone(), false);
                                        on_done();
                                        true
                                    }),
                            )
                            .child(
                                button(Variant::Primary, Size::Xs, Tr("app.widgets_key_recorder.replace"))
                                    .on_press(move || {
                                        let _ = pending.try_set(PendingCapture::None);
                                        kb.add_binding(action, b_replace.clone(), true);
                                        on_done();
                                    })
                                    .nav_focus_in_trap(2, 72, false, move || {
                                        let _ = pending.try_set(PendingCapture::None);
                                        kb.add_binding(action, b_replace_nav.clone(), true);
                                        on_done();
                                        true
                                    }),
                            ),
                    ),
            )
        }
    });

    view().gap_1().child(capture_box).child(feedback)
}

/// Renders removable binding pills for an `ActionId`.
pub(crate) fn binding_chips(kb: Keybindings, action: ActionId) -> impl IntoElement {
    dynamic(move || {
        let current_os = try_os().unwrap_or(Os::Windows);
        let bindings = kb.bindings_for(action);
        untracked(|| {
            if bindings.is_empty() {
                return label(Tr("app.widgets_key_recorder.unbound"), Type::Micro)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .into_element();
            }
            let chips: Vec<View> = bindings
                .into_iter()
                .map(|binding| {
                    let plugin_icon = kb.plugin_icon_for_binding(&binding).map(Icon::of_input_plugin);
                    let is_plugin = binding.is_plugin();
                    let display = kb.format_binding(&binding, current_os);
                    let remove_target = binding.clone();
                    let remove_target_nav = binding;
                    let spoken = SharedString::from(if is_plugin {
                        tr_args_string("app.widgets_key_recorder.remove_button_display", &[("display", &display)])
                    } else {
                        tr_args_string("app.widgets_key_recorder.remove_display", &[("display", &display)])
                    });
                    let remove_btn = nsh_base::button()
                        .size(px(16.0))
                        .items_center()
                        .justify_center()
                        .when(is_plugin, |b| b.rounded_full())
                        .when(!is_plugin, |b| b.rounded(crate::ui::paint::CORNER_SM))
                        .text_color(crate::ui::paint::MUTED_FG)
                        .focus_visible(crate::ui::button::focus_ring)
                        .transition_all()
                        .duration(INSTANT)
                        .hover(move |s| {
                            s.bg(move || if is_plugin { theme().background } else { theme().muted })
                                .text_color(crate::ui::paint::FOREGROUND)
                        })
                        .accessibility_label(move || Some(spoken.clone()))
                        .on_press(move || kb.remove_binding(action, &remove_target))
                        .nav_focus_in_trap(2, 55, false, move || {
                            kb.remove_binding(action, &remove_target_nav);
                            true
                        })
                        .child(icon(Icon::Close, 10.0));
                    if is_plugin {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .pl_2()
                            .pr_1()
                            .min_h(px(24.0))
                            .rounded_full()
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .bg(crate::ui::paint::MUTED)
                            .child(plugin_icon.map(|glyph| {
                                view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(glyph, 11.0))
                            }))
                            .child(
                                mono(SharedString::from(display), Type::Micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(remove_btn)
                    } else {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .pl_2()
                            .pr_1()
                            .h(px(24.0))
                            .rounded(crate::ui::paint::CORNER_SM)
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .bg(crate::ui::paint::BACKGROUND)
                            .child(
                                mono(SharedString::from(display), Type::Micro).text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(remove_btn)
                    }
                })
                .collect();
            view().flex_row().flex_wrap().items_center().gap_1p5().children(chips).into_element()
        })
    })
}

/// Lightweight overlay dialog shown when the user right-clicks any bindable button and chooses
/// "Bind key…".
pub(crate) fn quick_bind_overlay(kb: Keybindings) -> impl IntoElement {
    let is_open = move || kb.quick_bind_target().is_some();
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, palette_opens, palette_closes);
    let last_action = signal(ActionId::CardPrimary);
    effect(move || {
        if let Some(action) = kb.quick_bind_target() {
            last_action.set(action);
        }
    });

    when(on_screen, move || {
        let close = move || kb.close_quick_bind();
        focus_scope(
            NavZone::Session,
            is_open,
            true,
            Some(Rc::new(move || {
                close();
                true
            })),
            move || {
                let backdrop = view()
                    .absolute()
                    .inset_0()
                    .bg(|| crate::ui::ink(Ink::Scrim).opacity(0.3))
                    .bind_motion(&backdrop_motion)
                    .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
                    .on_press(close);

                let content = dynamic(move || {
                    let action = last_action.get();
                    untracked(|| {
                        let head = view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                view()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap_0p5()
                                    .child(label(action.label(), Type::Body).font_weight(STRONG))
                                    .child(
                                        label(action.description(), Type::Micro)
                                            .text_pretty()
                                            .text_color(crate::ui::paint::MUTED_FG),
                                    ),
                            )
                            .child(
                                small_icon_button(Icon::Close, || tr("common.close"))
                                    .on_press(close)
                                    .nav_focus_in_trap(0, 100, false, move || {
                                        close();
                                        true
                                    }),
                            );

                        let current_row = view()
                            .gap_1()
                            .child(
                                label(Tr("app.widgets_key_recorder.current_bindings"), Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(binding_chips(kb, action));

                        let footer = view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .pt_1()
                            .child(
                                button(Variant::Ghost, Size::Xs, Tr("app.widgets_key_recorder.all_shortcuts"))
                                    .on_press(move || kb.open_shortcuts_settings())
                                    .nav_focus_in_trap(3, 10, false, move || {
                                        kb.open_shortcuts_settings();
                                        true
                                    }),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .child(when(
                                        move || kb.is_customized(action),
                                        move || {
                                            button(Variant::Default, Size::Xs, Tr("common.reset"))
                                                .on_press(move || kb.reset_action(action))
                                                .nav_focus_in_trap(3, 20, false, move || {
                                                    kb.reset_action(action);
                                                    true
                                                })
                                        },
                                    ))
                                    .child(
                                        button(Variant::Default, Size::Xs, Tr("common.done"))
                                            .on_press(close)
                                            .nav_focus_in_trap(3, 30, true, move || {
                                                close();
                                                true
                                            }),
                                    ),
                            );

                        view()
                            .w_full()
                            .max_w(px(420.0))
                            .p_4()
                            .gap_3()
                            .rounded(|| corner(Corner::Largest))
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .bg(crate::ui::paint::CARD)
                            .shadow_2xl()
                            .test_id("quick-bind-dialog")
                            .child(head)
                            .child(when(is_open, move || key_recorder(kb, action, close)))
                            .child(current_row)
                            .child(footer)
                    })
                });

                let center = view()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(view().w_full().max_w(px(420.0)).bind_motion(&card_motion).child(content));

                view()
                    .absolute()
                    .inset_0()
                    .role(AccessibilityRole::Dialog)
                    .label(move || last_action.get().label())
                    .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
                    .child(backdrop)
                    .child(center)
            },
        )
    })
}
