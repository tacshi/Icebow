//! Settings → Shortcuts: keybinding profiles (Default plus presets contributed by enabled
//! input plugins), couch mode, card badge visibility, and live keyboard + plugin trigger editor.

use crate::i18n::l;
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    i18n::{Tr, tr},
    keybindings::{ActionGroup, ActionId, BadgeMode, Preset},
    plugins::DesktopPlugins,
    ui::{
        Icon, NavFocusable, RowIconTone, STRONG, SegmentedStyle, Size, Type, Variant, binding_chips, button, group_of,
        icon, key_recorder, label, note, row_button, row_ghost_icon_button, rule, segmented, setting,
        small_icon_button, toggle,
    },
};

pub(in crate::screens::settings) fn shortcuts(desk: Desk) -> impl IntoElement {
    shortcuts_view(desk.keybindings(), Some(desk.plugins()))
}

pub(crate) fn shortcuts_view(kb: crate::keybindings::Keybindings, plugins: Option<DesktopPlugins>) -> impl IntoElement {
    let filter = signal(String::new());
    let recording_action: Signal<Option<ActionId>> = signal(None);

    cleanup(move || {
        kb.set_recording_flag(false);
    });

    // --- Profile & input plugin status -----------------------------------------------------
    let show_profile_group = move || !kb.plugin_presets().is_empty() || kb.has_any_overrides();
    let profile_group = when(show_profile_group, move || {
        let preset_row = when(
            move || !kb.plugin_presets().is_empty(),
            move || {
                let preset_control = dynamic(move || {
                    let mut presets: Vec<(&'static str, Option<Icon>, Reactive<SharedString>)> =
                        vec![("default", None, Tr("common.default").into_reactive())];
                    for p in kb.plugin_presets() {
                        presets.push((p.key, None, SharedString::from(p.name).into_reactive()));
                    }
                    untracked(|| {
                        segmented(
                            "app.settings_general.shortcut_profile",
                            SegmentedStyle::Standard,
                            presets,
                            move || {
                                let eff = kb.effective_preset_key();
                                if let Some(p) = kb.plugin_presets().into_iter().find(|p| p.key == eff) {
                                    p.key
                                } else {
                                    "default"
                                }
                            },
                            move |key| {
                                recording_action.set(None);
                                kb.set_preset(Preset::from_key(key));
                            },
                        )
                        .into_element()
                    })
                });
                let preset_about = move || kb.effective_preset_about();
                setting(Tr("settings.shortcuts.preset"), preset_about, preset_control, false)
            },
        );

        let plugin_status_rows = plugins.map(|p| p.shortcuts_status_rows(move || recording_action.set(None)));

        let reset_all = when(
            move || kb.has_any_overrides(),
            move || {
                let has_above = move || !kb.plugin_presets().is_empty();
                let confirm_reset = move || {
                    recording_action.set(None);
                    crate::ui::confirm_destructive(
                        tr("confirm.reset_shortcuts_title"),
                        tr("confirm.reset_shortcuts_about"),
                        tr("settings.shortcuts.reset_all"),
                        move || kb.reset_all(),
                    );
                };
                view().child(when(has_above, rule)).child(setting(
                    Tr("settings.shortcuts.reset_title"),
                    Tr("settings.shortcuts.reset_about"),
                    row_button(Tr("settings.shortcuts.reset_all"), true)
                        .test_id("shortcuts-reset-all")
                        .on_press(confirm_reset)
                        .nav_focus_in_trap(2, 25, false, move || {
                            confirm_reset();
                            true
                        }),
                    false,
                ))
            },
        );

        group_of(Tr("settings.shortcuts.profile"), view().child(preset_row).child(plugin_status_rows).child(reset_all))
    });

    // --- Behavior & badges -----------------------------------------------------------------
    let badge_options = vec![
        (BadgeMode::Auto.key(), None, Tr("common.auto")),
        (BadgeMode::Always.key(), None, Tr("settings.general.keep_awake.always")),
        (BadgeMode::Off.key(), None, Tr("settings.general.keep_awake.off")),
    ];
    let badge_control = segmented(
        "app.settings_general.card_button_badges",
        SegmentedStyle::Standard,
        badge_options,
        move || kb.badge_mode().key(),
        move |key| {
            if let Some(mode) = BadgeMode::from_key(key) {
                kb.set_badge_mode(mode);
            }
        },
    );

    let behavior_group = group_of(
        Tr("settings.shortcuts.behavior"),
        view()
            .child(setting(
                Tr("settings.shortcuts.badges.title"),
                Tr("settings.shortcuts.badges.about"),
                badge_control,
                false,
            ))
            .child(rule())
            .child(setting(
                Tr("settings.shortcuts.couch.title"),
                Tr("settings.shortcuts.couch.about"),
                toggle(
                    l("app.settings_general.couch_remote_mode"),
                    move || kb.couch_mode(),
                    move |on| kb.set_couch_mode(on),
                ),
                false,
            ))
            .child(rule())
            .child(setting(
                Tr("settings.shortcuts.arrival_guard.title"),
                Tr("settings.shortcuts.arrival_guard.about"),
                toggle(
                    l("app.settings_general.arrival_safety_guard"),
                    move || kb.arrival_guard_ms() > 0,
                    move |on| kb.set_arrival_guard_ms(if on { 300 } else { 0 }),
                ),
                false,
            )),
    );

    // --- Filter bar ------------------------------------------------------------------------
    let search_bar = view()
        .mb_2()
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(36.0))
        .px_3()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Search, 14.0)))
        .child(
            input()
                .value(move || filter.get())
                .on_change(move |text: &str| filter.set(text.to_owned()))
                .placeholder(Tr("settings.shortcuts.filter_placeholder"))
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(tr("app.settings_general.filter_shortcuts"))
                .test_id("shortcuts-filter")
                .auto_correct(false)
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(13.5)),
        )
        .child(when(
            move || filter.with(|q| !q.is_empty()),
            move || {
                small_icon_button(Icon::Close, || tr("common.clear"))
                    .on_press(move || filter.set(String::new()))
                    .nav_focus_in_trap(2, 40, false, move || {
                        filter.set(String::new());
                        true
                    })
            },
        ));

    // --- Grouped action rows ---------------------------------------------------------------
    let groups_view = dynamic(move || {
        let query = filter.get().trim().to_ascii_lowercase();
        let current_os = try_os().unwrap_or(nsh_core::platform::Os::Windows);
        let _presets = kb.plugin_presets();
        untracked(|| {
            let mut rendered = Vec::new();
            for group in ActionGroup::ALL {
                let actions: Vec<ActionId> = ActionId::ALL
                    .into_iter()
                    .filter(|&a| {
                        if a.group() != group || !kb.action_visible(a) {
                            return false;
                        }
                        if query.is_empty() {
                            return true;
                        }
                        let bindings_text: String = kb
                            .bindings_for(a)
                            .iter()
                            .map(|b| format!("{} {}", b.canonical(), kb.format_binding(b, current_os)))
                            .collect::<Vec<_>>()
                            .join(" ");
                        let hay = format!("{} {} {} {}", a.label(), a.description(), a.id(), bindings_text)
                            .to_ascii_lowercase();
                        query.split_whitespace().all(|tok| hay.contains(tok))
                    })
                    .collect();
                if actions.is_empty() {
                    continue;
                }
                let rows: Vec<View> = actions
                    .into_iter()
                    .enumerate()
                    .map(|(idx, action)| action_row(kb, action, idx > 0, recording_action))
                    .collect();
                rendered.push(group_of(group.title(), view().children(rows)));
            }
            if rendered.is_empty() {
                return view().py_4().child(note(Tr("settings.shortcuts.filter_empty"))).into_element();
            }
            view().children(rendered).into_element()
        })
    });

    let tip = view()
        .mb_4()
        .px_1()
        .child(label(Tr("settings.shortcuts.tip"), Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG));

    view()
        .test_id("settings-shortcuts")
        .child(profile_group)
        .child(behavior_group)
        .child(search_bar)
        .child(tip)
        .child(groups_view)
}

fn action_row(
    kb: crate::keybindings::Keybindings,
    action: ActionId,
    with_rule: bool,
    recording_action: Signal<Option<ActionId>>,
) -> View {
    let is_recording = move || recording_action.get() == Some(action);
    let words = view()
        .flex_1()
        .min_w(px(0.0))
        .gap_0p5()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(
                    label(action.label(), Type::Body).font_weight(FontWeight::MEDIUM).flex_shrink(1.0).min_w(px(0.0)),
                )
                .child(when(
                    move || kb.is_customized(action),
                    || {
                        view()
                            .flex_shrink_0()
                            .px_1p5()
                            .py(px(1.0))
                            .rounded_full()
                            .bg(|| crate::ui::ink(crate::ui::Ink::LiveWash))
                            .child(
                                label(Tr("settings.shortcuts.custom"), Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(|| crate::ui::ink(crate::ui::Ink::Live)),
                            )
                    },
                )),
        )
        .child(label(action.description(), Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG));

    let record_btn = button(Variant::Default, Size::Xs, move || {
        if is_recording() { tr("common.cancel") } else { tr("settings.shortcuts.bind") }
    })
    .test_id(&format!("bind-{}", action.id()))
    .on_press(move || {
        if recording_action.get_untracked() == Some(action) {
            recording_action.set(None);
        } else {
            recording_action.set(Some(action));
        }
    })
    .nav_focus_in_trap(2, 60, false, move || {
        if recording_action.get_untracked() == Some(action) {
            recording_action.set(None);
        } else {
            recording_action.set(Some(action));
        }
        true
    });

    let reset_btn = when(
        move || kb.is_customized(action),
        move || {
            row_ghost_icon_button(
                || Icon::Rewind,
                RowIconTone::Neutral,
                || false,
                || tr("common.reset"),
                move || SharedString::from(format!("{}: {}", tr("common.reset"), action.label())),
            )
            .test_id(&format!("reset-{}", action.id()))
            .on_press(move || kb.reset_action(action))
            .nav_focus_in_trap(2, 61, false, move || {
                kb.reset_action(action);
                true
            })
        },
    );

    let narrow = crate::ui::compact();
    let controls = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .when(!narrow, |v| v.justify_end().max_w(px(280.0)).flex_shrink_0())
        .gap_1p5()
        .child(binding_chips(kb, action))
        .child(record_btn)
        .child(reset_btn);

    let main_row = if narrow {
        view().py_2p5().gap_2().child(words).child(controls)
    } else {
        view().py_2p5().flex_row().items_center().justify_between().gap_4().child(words).child(controls)
    };

    let recorder =
        when(is_recording, move || view().pb_2p5().child(key_recorder(kb, action, move || recording_action.set(None))));

    view().child(with_rule.then(rule)).child(main_row).child(recorder)
}
