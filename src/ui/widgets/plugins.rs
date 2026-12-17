//! Styled `ui`-layer controls for `Settings → Plugins` (write-only secrets, scorecard pills,
//! and local plugin folder installation).

use std::rc::Rc;

use icebow_proto::PluginScorecard;
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{NavFocusable, Size, Variant, button},
    motion,
    settings::{
        fields::{SecretDrawerCopy, secret_edit_box},
        rows::{note, row_toggle_button},
    },
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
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
    let dot = when(configured, || view().size(px(7.0)).flex_shrink_0().rounded_full().bg(|| tokens::ink(Ink::Success)));
    let summary = note(move || SharedString::from(if configured() { "Stored in host Keychain" } else { "Not set" }))
        .flex_1()
        .min_w(px(100.0));
    let edit_btn = row_toggle_button(
        move || {
            SharedString::from(if open.get() {
                "Done"
            } else if configured() {
                "Edit"
            } else {
                "Set"
            })
        },
        move || open.get(),
    )
    .accessibility_label(move || {
        let name = field_label();
        Some(SharedString::from(if open.get() {
            format!("Done editing {name}")
        } else if configured() {
            format!("Edit {name}")
        } else {
            format!("Set {name}")
        }))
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
            title: "Keychain secret",
            saved_hint: "Stored in host Keychain",
            unset_hint: "Not set",
            placeholder_unset: "Paste secret value\u{2026}",
            placeholder_saved: "Paste new secret value\u{2026}",
            clear_label: "Clear",
            password_autofill: false,
            trim_input: true,
        },
        on_save,
        on_clear,
    );
    view().gap_2().child(top).child(drawer)
}

/// Formats the compact scorecard summary line without mislabeling stopped or disabled plugins as
/// running in the host process.
pub(crate) fn plugin_scorecard_summary(enabled: bool, running: bool, sandboxed: bool, sc: &PluginScorecard) -> String {
    if !enabled {
        return "Disabled \u{00b7} Not running".to_owned();
    }
    if running {
        let sb = if sandboxed { "Sandboxed" } else { "Host process" };
        if sc.calls_ok == 0 && sc.calls_err == 0 {
            return format!("{sb} \u{00b7} Running (0 calls)");
        }
        return format!(
            "{sb} \u{00b7} {} ok \u{00b7} {} err \u{00b7} p50 {}ms / p95 {}ms \u{00b7} {} restarts",
            sc.calls_ok, sc.calls_err, sc.p50_latency_ms, sc.p95_latency_ms, sc.restarts
        );
    }
    if sc.calls_ok == 0 && sc.calls_err == 0 {
        return "Idle \u{00b7} Starts on first use".to_owned();
    }
    format!(
        "Idle \u{00b7} {} ok \u{00b7} {} err \u{00b7} p50 {}ms / p95 {}ms \u{00b7} {} restarts",
        sc.calls_ok, sc.calls_err, sc.p50_latency_ms, sc.p95_latency_ms, sc.restarts
    )
}

/// Compact scorecard strip summarizing plugin calls, latency percentiles, and circuit breaker state.
pub(crate) fn plugin_scorecard_strip(
    enabled: impl Fn() -> bool + Copy + 'static,
    running: impl Fn() -> bool + Copy + 'static,
    sandboxed: impl Fn() -> bool + Copy + 'static,
    scorecard: impl Fn() -> PluginScorecard + Copy + 'static,
) -> View {
    let summary_line = move || -> SharedString {
        let sc = scorecard();
        plugin_scorecard_summary(enabled(), running(), sandboxed(), &sc).into()
    };
    let breaker = when(
        move || scorecard().breaker_open,
        move || {
            label("Circuit breaker open (5 errors) \u{00b7} Reload to reset", Type::Micro)
                .font_weight(STRONG)
                .text_color(|| theme().destructive)
        },
    );
    view()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().muted)
        .child(label(summary_line, Type::Micro).tabular_nums().text_color(|| theme().muted_foreground))
        .child(breaker)
}

/// Path/URL bar for installing a plugin from a local folder, `github:owner/repo[:subdir]`, or
/// `https://.../release.json`.
pub(crate) fn plugin_install_bar(
    path: Signal<String>,
    placeholder: &'static str,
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
        .label("Plugin folder path or remote URL")
        .flex_1()
        .min_w(px(160.0))
        .h(px(tokens::control()))
        .px_3()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card);

    let mut row = view().flex_row().flex_wrap().items_center().gap_2().child(field);
    if let Some(browse) = on_browse {
        let browse: Rc<dyn Fn()> = Rc::from(browse);
        let browse_nav = Rc::clone(&browse);
        row = row.child(
            button(Variant::Default, Size::Md, "Browse\u{2026}").on_press(move || browse()).nav_focus_in_scope(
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
        button(Variant::Primary, Size::Md, "Install")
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
    view().gap_2().px_3().py_2p5().rounded(|| tokens::corner(Corner::Medium)).bg(|| theme().muted).test_id(test_id)
}

/// Reusable card container for plugin source installation forms (`Settings → Plugins`).
pub(crate) fn plugin_source_card() -> View {
    view()
        .gap_2()
        .p_3()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border.opacity(0.6))
        .bg(|| theme().card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scorecard_summary_distinguishes_disabled_idle_and_running_states() {
        let empty = PluginScorecard::default();
        assert_eq!(plugin_scorecard_summary(false, false, false, &empty), "Disabled \u{00b7} Not running");
        assert_eq!(plugin_scorecard_summary(true, false, false, &empty), "Idle \u{00b7} Starts on first use");
        assert_eq!(plugin_scorecard_summary(true, true, true, &empty), "Sandboxed \u{00b7} Running (0 calls)");
        assert_eq!(plugin_scorecard_summary(true, true, false, &empty), "Host process \u{00b7} Running (0 calls)");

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
            plugin_scorecard_summary(true, true, true, &used),
            "Sandboxed \u{00b7} 4 ok \u{00b7} 1 err \u{00b7} p50 12ms / p95 48ms \u{00b7} 0 restarts"
        );
        assert_eq!(
            plugin_scorecard_summary(true, false, false, &used),
            "Idle \u{00b7} 4 ok \u{00b7} 1 err \u{00b7} p50 12ms / p95 48ms \u{00b7} 0 restarts"
        );
    }
}
