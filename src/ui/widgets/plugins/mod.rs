//! Styled `ui`-layer controls for `Settings → Plugins` (write-only secrets, trouble strips,
//! and local plugin folder installation).

mod actions;
pub(crate) use actions::{
    PluginActionChoice, PluginActionDoneFn, PluginActionOutcome, PluginActionsStyle, ReplyPluginActions,
    RunPluginActionFn, SelectionPluginActions, plugin_actions_button,
};

use crate::ui::room;
use std::rc::Rc;

use icebow_proto::PluginScorecard;
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args},
    ui::{
        button::{NavFocusable, Size, Variant, button},
        motion,
        settings::{
            fields::{SecretDrawerCopy, secret_edit_box},
            rows::{note, row_toggle_button},
        },
        text::{STRONG, Type, label},
    },
};

/// Collapsible masked write-only secret control for a plugin secret key. Rests as a compact status
/// line + `Set` / `Edit` button so unset secrets never show empty inputs and disabled `Save` buttons.
pub(crate) fn plugin_secret_field(
    field_label: impl Fn() -> SharedString + Copy + 'static,
    configured: impl Fn() -> bool + Copy + 'static,
    on_save: impl Fn(String) + Copy + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> View {
    let open = signal(false);
    let toggle = move || {
        motion::glides();
        let next = !open.get_untracked();
        open.set(next);
        if !next {
            dismiss_keyboard();
        }
    };
    let dot = when(configured, || view().size(px(7.0)).flex_shrink_0().rounded_full().bg(crate::ui::paint::SUCCESS));
    let summary = note(move || if configured() { tr("common.saved") } else { tr("settings.plugins.secret.not_set") })
        .flex_1()
        .min_w(px(100.0));
    let edit_btn = row_toggle_button(
        move || {
            if open.get() {
                tr("common.done")
            } else if configured() {
                tr("common.edit")
            } else {
                tr("settings.plugins.secret.set")
            }
        },
        move || open.get(),
    )
    .accessibility_label(move || {
        let name = field_label();
        Some(if open.get() {
            tr_args("settings.plugins.secret.done_editing_a11y", &[("name", &name)])
        } else if configured() {
            tr_args("settings.plugins.secret.edit_a11y", &[("name", &name)])
        } else {
            tr_args("settings.plugins.secret.set_a11y", &[("name", &name)])
        })
    })
    .on_press(toggle)
    .nav_focus_in_scope(2, 150, false, move || {
        toggle();
        true
    });
    let top = view().flex_row().items_center().gap_2().child(dot).child(summary).child(edit_btn);
    let drawer = secret_edit_box(
        field_label,
        open,
        configured,
        || false,
        SecretDrawerCopy {
            title: "settings.plugins.secret.title",
            saved_hint: "common.saved",
            unset_hint: "settings.plugins.secret.not_set",
            placeholder_unset: "settings.plugins.secret.placeholder_unset",
            placeholder_saved: "settings.plugins.secret.placeholder_saved",
            clear_label: "common.clear",
            password_autofill: false,
            trim_input: true,
        },
        on_save,
        on_clear,
    );
    view().gap_2().child(top).child(drawer)
}

/// What a plugin's details say of its runtime: that it stopped, or how many calls failed. Empty
/// while all goes well, or while it is turned off.
pub(crate) fn plugin_trouble(enabled: bool, sc: &PluginScorecard) -> SharedString {
    if !enabled {
        return SharedString::default();
    }
    if sc.breaker_open {
        return tr("settings.plugins.scorecard.breaker_open");
    }
    match sc.calls_err {
        0 => SharedString::default(),
        1 => tr("settings.plugins.scorecard.error_one"),
        n => tr_args("settings.plugins.scorecard.error_many", &[("count", &n)]),
    }
}

/// Strip saying what [`plugin_trouble`] does, when it says anything.
pub(crate) fn plugin_trouble_strip(says: impl Fn() -> SharedString + Copy + 'static) -> impl IntoElement {
    when(
        move || !says().is_empty(),
        move || {
            view()
                .px_3()
                .py_2()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(crate::ui::paint::MUTED)
                .child(label(says, Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::DESTRUCTIVE))
        },
    )
}

/// Path/URL bar for installing a plugin from a local folder, `github:owner/repo[:subdir]`, or
/// `https://.../release.json`.
pub(crate) fn plugin_install_bar(
    path: Signal<String>,
    placeholder: impl IntoReactive<String>,
    on_submit: impl Fn() + Copy + 'static,
    on_browse: Option<Box<dyn Fn()>>,
) -> View {
    let field = input()
        .value(move || path.get())
        .on_change(move |t: &str| path.set(t.to_owned()))
        .on_submit(move |_: &str| on_submit())
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(Tr("settings.plugins.install_path_a11y"))
        .flex_1()
        .min_w(px(160.0))
        .h(px(room::control()))
        .px_3()
        .text_size(px(if room::fingers() { 16.0 } else { 14.0 }))
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD);

    let mut row = view().flex_row().flex_wrap().items_center().gap_2().child(field);
    if let Some(browse) = on_browse {
        let browse: Rc<dyn Fn()> = Rc::from(browse);
        let browse_nav = Rc::clone(&browse);
        row = row.child(
            button(Variant::Default, Size::Md, Tr("common.browse")).on_press(move || browse()).nav_focus_in_scope(
                2,
                140,
                false,
                move || {
                    browse_nav();
                    true
                },
            ),
        );
    }
    let can_submit = move || !path.with(|s| s.trim().is_empty());
    row.child(
        button(Variant::Primary, Size::Md, Tr("common.install"))
            .disabled(move || !can_submit())
            .on_press(on_submit)
            .nav_focus_ring_in_scope_when(2, 150, false, can_submit, move || {
                on_submit();
                true
            }),
    )
}

/// Reusable quiet surface box for inline plugin update status and permission review inside a
/// plugin row's details section (no nested heavy border).
pub(crate) fn plugin_update_box(test_id: &str) -> View {
    view().gap_2().px_3().py_2p5().rounded(crate::ui::paint::CORNER_MD).bg(crate::ui::paint::MUTED).test_id(test_id)
}

/// Reusable card container for plugin source installation forms (`Settings → Plugins`).
pub(crate) fn plugin_source_card() -> View {
    view()
        .gap_2()
        .p_3()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(|| theme().border.opacity(0.6))
        .bg(crate::ui::paint::CARD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_details_speak_only_of_errors_and_a_stopped_plugin() {
        let mut sc = PluginScorecard { calls_ok: 4, p50_latency_ms: 12, ..PluginScorecard::default() };
        assert_eq!(plugin_trouble(true, &sc), "");
        sc.calls_err = 1;
        assert_eq!(plugin_trouble(true, &sc), "1 call failed");
        sc.calls_err = 3;
        assert_eq!(plugin_trouble(true, &sc), "3 calls failed");
        assert_eq!(plugin_trouble(false, &sc), "");
        sc.breaker_open = true;
        assert!(plugin_trouble(true, &sc).starts_with("Stopped after 5 errors"));
    }
}
