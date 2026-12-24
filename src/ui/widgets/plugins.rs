//! Styled `ui`-layer controls for `Settings → Plugins` (write-only secrets, scorecard pills,
//! and local plugin folder installation).

use std::rc::Rc;

use icebow_proto::PluginScorecard;
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr, tr_args, tr_args_string, tr_string},
    ui::{
        button::{NavFocusable, Size, Variant, button},
        motion,
        settings::{
            fields::{SecretDrawerCopy, secret_edit_box},
            rows::{note, row_toggle_button},
        },
        text::{STRONG, Type, label},
        tokens::{self},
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

/// Formats the compact scorecard summary line for a plugin's runtime status and metrics.
pub(crate) fn plugin_scorecard_summary(enabled: bool, running: bool, sc: &PluginScorecard) -> String {
    if !enabled {
        return tr_string("settings.plugins.scorecard.disabled");
    }
    if running {
        if sc.calls_ok == 0 && sc.calls_err == 0 {
            return tr_string("settings.plugins.scorecard.running_zero");
        }
        return tr_args_string(
            "settings.plugins.scorecard.running_stats",
            &[
                ("ok", &sc.calls_ok),
                ("err", &sc.calls_err),
                ("p50", &sc.p50_latency_ms),
                ("p95", &sc.p95_latency_ms),
                ("restarts", &sc.restarts),
            ],
        );
    }
    if sc.calls_ok == 0 && sc.calls_err == 0 {
        return tr_string("settings.plugins.scorecard.idle_zero");
    }
    tr_args_string(
        "settings.plugins.scorecard.idle_stats",
        &[
            ("ok", &sc.calls_ok),
            ("err", &sc.calls_err),
            ("p50", &sc.p50_latency_ms),
            ("p95", &sc.p95_latency_ms),
            ("restarts", &sc.restarts),
        ],
    )
}

/// Compact scorecard strip summarizing plugin calls, latency percentiles, and circuit breaker state.
pub(crate) fn plugin_scorecard_strip(
    enabled: impl Fn() -> bool + Copy + 'static,
    running: impl Fn() -> bool + Copy + 'static,
    scorecard: impl Fn() -> PluginScorecard + Copy + 'static,
) -> View {
    let summary_line = move || -> SharedString {
        let sc = scorecard();
        plugin_scorecard_summary(enabled(), running(), &sc).into()
    };
    let breaker = when(
        move || scorecard().breaker_open,
        move || {
            label(Tr("settings.plugins.scorecard.breaker_open"), Type::Micro)
                .font_weight(STRONG)
                .text_color(crate::ui::paint::DESTRUCTIVE)
        },
    );
    view()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(crate::ui::paint::MUTED)
        .child(label(summary_line, Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG))
        .child(breaker)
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
        .h(px(tokens::control()))
        .px_3()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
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
    fn scorecard_summary_distinguishes_disabled_idle_and_running_states() {
        let empty = PluginScorecard::default();
        assert_eq!(plugin_scorecard_summary(false, false, &empty), "Disabled \u{00b7} Not running");
        assert_eq!(plugin_scorecard_summary(true, false, &empty), "Idle \u{00b7} Starts on first use");
        assert_eq!(plugin_scorecard_summary(true, true, &empty), "Running (0 calls)");

        let used = PluginScorecard {
            calls_ok: 4,
            calls_err: 1,
            p50_latency_ms: 12,
            p95_latency_ms: 48,
            restarts: 0,
            breaker_open: false,
            ..PluginScorecard::default()
        };
        assert_eq!(
            plugin_scorecard_summary(true, true, &used),
            "Running \u{00b7} 4 ok \u{00b7} 1 err \u{00b7} p50 12ms / p95 48ms \u{00b7} 0 restarts"
        );
        assert_eq!(
            plugin_scorecard_summary(true, false, &used),
            "Idle \u{00b7} 4 ok \u{00b7} 1 err \u{00b7} p50 12ms / p95 48ms \u{00b7} 0 restarts"
        );
    }
}
