//! Styled `ui`-layer controls for `Settings → Plugins` (write-only secrets, scorecard pills,
//! and local plugin folder installation).

use alton_proto::PluginScorecard;
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{Size, Variant, button},
    settings::{danger_row_button, note, row_button},
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink},
};

/// Masked write-only secret input for a plugin secret key. Never displays stored secret values.
pub(crate) fn plugin_secret_field(
    field_label: SharedString,
    configured: impl Fn() -> bool + Copy + 'static,
    on_save: impl Fn(String) + Copy + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> View {
    let editing = signal(false);
    let typed = signal(String::new());
    let commit = move || {
        let secret = typed.get_untracked().trim().to_owned();
        if secret.is_empty() {
            return;
        }
        typed.set(String::new());
        editing.set(false);
        dismiss_keyboard();
        on_save(secret);
    };

    let saved_state = when(
        move || configured() && !editing.get(),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(view().size(px(7.0)).rounded_full().bg(|| tokens::ink(Ink::Success)))
                .child(note("Stored in host Keychain").flex_1().min_w(px(0.0)))
                .child(row_button("Replace").on_press(move || editing.set(true)))
                .child(danger_row_button("Clear").on_press(move || {
                    editing.set(false);
                    typed.set(String::new());
                    on_clear();
                }))
        },
    );

    let entry = when(
        move || !configured() || editing.get(),
        move || {
            let lbl = field_label.clone();
            let field = input()
                .value(move || typed.get())
                .on_change(move |text: &str| typed.set(text.to_owned()))
                .on_submit(move |_: &str| commit())
                .masked(true)
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .placeholder("Paste secret value\u{2026}")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(lbl)
                .flex_1()
                .min_w(px(0.0))
                .h(px(tokens::control()))
                .px_3()
                .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
                .rounded(|| tokens::corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card);
            let save = button(Variant::Default, Size::Md, "Save")
                .disabled(move || typed.with(|s| s.trim().is_empty()))
                .on_press(commit);
            let cancel = when(
                move || editing.get(),
                move || {
                    row_button("Cancel").on_press(move || {
                        typed.set(String::new());
                        editing.set(false);
                        dismiss_keyboard();
                    })
                },
            );
            view().flex_row().items_center().gap_2().child(field).child(save).child(cancel)
        },
    );

    view().gap_1p5().child(saved_state).child(entry)
}

/// Compact scorecard strip summarizing plugin calls, latency percentiles, and circuit breaker state.
pub(crate) fn plugin_scorecard_strip(
    sandboxed: impl Fn() -> bool + Copy + 'static,
    scorecard: impl Fn() -> PluginScorecard + Copy + 'static,
) -> View {
    let summary_line = move || -> SharedString {
        let sc = scorecard();
        let sb = if sandboxed() { "Sandboxed" } else { "Host process" };
        if sc.calls_ok == 0 && sc.calls_err == 0 {
            return format!("{sb} \u{00b7} Idle (0 calls)").into();
        }
        format!(
            "{sb} \u{00b7} {} ok \u{00b7} {} err \u{00b7} p50 {}ms / p95 {}ms \u{00b7} {} restarts",
            sc.calls_ok, sc.calls_err, sc.p50_latency_ms, sc.p95_latency_ms, sc.restarts
        )
        .into()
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

/// Folder path bar for installing a local plugin package on the host's own screen.
pub(crate) fn plugin_install_bar(
    path: Signal<String>,
    on_submit: impl Fn() + Copy + 'static,
    on_browse: Option<Box<dyn Fn()>>,
) -> View {
    let field = input()
        .value(move || path.get())
        .on_change(move |t: &str| path.set(t.to_owned()))
        .on_submit(move |_: &str| on_submit())
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .placeholder("/path/to/plugin-folder (containing alton-plugin.json)")
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label("Plugin folder path")
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .px_3()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card);

    let mut row = view().flex_row().items_center().gap_2().child(field);
    if let Some(browse) = on_browse {
        row = row.child(button(Variant::Default, Size::Md, "Browse\u{2026}").on_press(browse));
    }
    row.child(
        button(Variant::Primary, Size::Md, "Install")
            .disabled(move || path.with(|s| s.trim().is_empty()))
            .on_press(on_submit),
    )
}
