//! Text and masked credential input fields with local draft buffers and Save/Cancel/Clear flows.

use crate::ui::room;
use nsh_base::{Input, input, theme};
use nsh_core::{AutoFill, element::IntoChild, prelude::*};

#[cfg(test)]
use super::rows::note;
use super::rows::row_button;
use crate::{
    i18n::{Tr, tr_args},
    ui::{
        button::{NavFocusable, Size, Variant, button},
        motion,
        text::{Type, label},
        tokens::{self, Ink},
    },
};

/// What the person types in place of words kept elsewhere, until they keep it or let it go.
#[derive(Clone, Copy)]
struct Typing<Kept, Keep> {
    typed: Signal<Option<String>>,
    kept: Kept,
    on_keep: Keep,
}

impl<Kept, Keep> Typing<Kept, Keep>
where
    Kept: Fn() -> SharedString + Copy + 'static,
    Keep: Fn(String) + Copy + 'static,
{
    fn new(kept: Kept, on_keep: Keep) -> Self {
        Self { typed: signal(None), kept, on_keep }
    }

    /// What its field shows: what is typed, else what is kept.
    fn shown(self) -> String {
        self.typed.get().unwrap_or_else(|| (self.kept)().to_string())
    }

    fn type_in(self, text: &str) {
        self.typed.set(Some(text.to_owned()));
    }

    fn differs(self) -> bool {
        draft_differs(self.typed, self.kept)
    }

    fn keep(self) {
        let changed = self.typed.get_untracked().filter(|_| self.differs());
        // Saving can remove the field and dispose its local signals.
        self.let_go();
        if let Some(text) = changed {
            (self.on_keep)(text.trim().to_owned());
        }
        dismiss_keyboard();
    }

    fn let_go(self) {
        self.typed.set(None);
    }
}

fn styled_input(placeholder: impl IntoReactive<String>, field_label: SharedString) -> Input {
    let height = Size::Md.height();
    let field = input()
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(field_label)
        .flex_1()
        .min_w(px(0.0))
        .h(px(height))
        .px_3()
        .text_size(px(Size::Md.text().size()))
        .rounded(|| tokens::corner(Size::Md.corner()))
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .focus(|s| s.border_color(crate::ui::paint::RING))
        .bg(|| if tokens::grouped() { theme().card } else { theme().background });
    if is_desktop() {
        // Settings hold names and keys; Windows would rewrite them.
        field.auto_correct(false)
    } else {
        let reach = ((room::touch_target() - height) / 2.0).max(0.0);
        field.hit_slop(EdgeInsets { top: px(reach), right: px(0.0), bottom: px(reach), left: px(0.0) })
    }
}

/// Reusable Settings text/secret input styled with Icebow's `ui` layer tokens and mobile hit-slop.
pub fn settings_input(
    placeholder: impl IntoReactive<String>,
    field_label: impl Into<SharedString>,
    masked: bool,
) -> Input {
    let mut field = styled_input(placeholder, field_label.into()).min_w(px(160.0));
    if masked {
        field = field.masked(true).auto_fill(AutoFill::Password);
    }
    field
}

pub fn kept_field(
    name: impl Into<SharedString>,
    kept: impl Fn() -> SharedString + Copy + 'static,
    invites: impl IntoReactive<String>,
    plain: bool,
    on_keep: impl Fn(String) + Copy + 'static,
) -> View {
    let typing = Typing::new(kept, on_keep);
    let field = styled_input(invites, name.into())
        .value(move || typing.shown())
        .on_change(move |text: &str| typing.type_in(text))
        .on_submit(move |_: &str| typing.keep());
    let field = if plain { field.auto_capitalize(AutoCapitalize::None).auto_correct(false) } else { field };
    let save = button(Variant::Default, Size::Md, Tr("common.save"))
        .disabled(move || !typing.differs())
        .on_press(move || typing.keep())
        .nav_focus_in_scope_when(
            2,
            150,
            false,
            move || typing.differs(),
            move || {
                typing.keep();
                true
            },
        );
    view().flex_row().items_center().gap_2().child(field).child(save)
}

/// Like [`kept_field`], but shows `Save` only when the field has unsaved edits so resting
/// Settings cards stay uncluttered. Pressing Enter also saves.
pub fn quiet_kept_field(
    name: impl Into<SharedString>,
    kept: impl Fn() -> SharedString + Copy + 'static,
    invites: impl IntoReactive<String>,
    plain: bool,
    on_keep: impl Fn(String) + Copy + 'static,
) -> View {
    let typing = Typing::new(kept, on_keep);
    let field = styled_input(invites, name.into())
        .value(move || typing.shown())
        .on_change(move |text: &str| typing.type_in(text))
        .on_submit(move |_: &str| typing.keep());
    let field = if plain { field.auto_capitalize(AutoCapitalize::None).auto_correct(false) } else { field };
    let save = when(
        move || typing.differs(),
        move || {
            button(Variant::Primary, Size::Md, Tr("common.save"))
                .on_press(move || typing.keep())
                .nav_focus_ring_in_scope_when(
                    2,
                    150,
                    false,
                    move || typing.differs(),
                    move || {
                        typing.keep();
                        true
                    },
                )
        },
    );
    view().flex_row().items_center().gap_2().child(field).child(save)
}

#[cfg(test)]
pub(crate) struct MaskedFieldCopy {
    pub saved_note: &'static str,
    pub show_dot: bool,
    pub change_label: &'static str,
    pub clear_label: &'static str,
    pub placeholder: &'static str,
    pub password_autofill: bool,
    pub trim_input: bool,
}

/// Shared masked write-only credential control used by Face ID unlock passwords and plugin Keychain secrets.
#[cfg(test)]
pub(super) fn masked_secret_field(
    field_label: impl Fn() -> SharedString + Copy + 'static,
    kept: impl Fn() -> bool + Copy + 'static,
    busy: impl Fn() -> bool + Copy + 'static,
    copy: MaskedFieldCopy,
    on_save: impl Fn(String) + Copy + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> View {
    let editing = signal(false);
    let typed = signal(String::new());
    let trim_input = copy.trim_input;
    let commit = move || {
        let raw = typed.get_untracked();
        let val = if trim_input { raw.trim().to_owned() } else { raw };
        if val.is_empty() || busy() {
            return;
        }
        typed.set(String::new());
        editing.set(false);
        dismiss_keyboard();
        on_save(val);
    };
    let saved_note = copy.saved_note;
    let show_dot = copy.show_dot;
    let change_lbl = copy.change_label;
    let clear_lbl = copy.clear_label;
    let saved = when(
        move || kept() && !editing.get(),
        move || {
            let mut row = view().flex_row().flex_wrap().items_center().gap_2();
            if show_dot {
                row = row.child(view().size(px(7.0)).flex_shrink_0().rounded_full().bg(crate::ui::paint::SUCCESS));
            }
            row.child(note(saved_note).flex_1().min_w(px(120.0)))
                .child(row_button(change_lbl, false).on_press(move || editing.set(true)).nav_focus_in_scope(
                    2,
                    150,
                    false,
                    move || {
                        editing.set(true);
                        true
                    },
                ))
                .child(
                    row_button(clear_lbl, true)
                        .on_press(move || {
                            editing.set(false);
                            typed.set(String::new());
                            on_clear();
                        })
                        .nav_focus_in_scope(2, 160, false, move || {
                            editing.set(false);
                            typed.set(String::new());
                            on_clear();
                            true
                        }),
                )
        },
    );
    let placeholder = copy.placeholder;
    let autofill = copy.password_autofill;
    let entry = when(
        move || !kept() || editing.get(),
        move || {
            let mut field = styled_input(placeholder, field_label())
                .min_w(px(140.0))
                .value(move || typed.get())
                .on_change(move |text: &str| typed.set(text.to_owned()))
                .on_submit(move |_: &str| commit())
                .masked(true)
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false);
            if autofill {
                field = field.auto_fill(AutoFill::Password);
            }
            let can_save =
                move || !busy() && typed.with(|s| !(if trim_input { s.trim().is_empty() } else { s.is_empty() }));
            let save = button(Variant::Default, Size::Md, Tr("common.save"))
                .disabled(move || !can_save())
                .on_press(commit)
                .nav_focus_in_scope_when(2, 150, false, can_save, move || {
                    commit();
                    true
                });
            let cancel = when(
                move || editing.get(),
                move || {
                    row_button(Tr("common.cancel"), false)
                        .on_press(move || {
                            typed.set(String::new());
                            editing.set(false);
                            dismiss_keyboard();
                        })
                        .nav_focus_in_scope(2, 160, false, move || {
                            typed.set(String::new());
                            editing.set(false);
                            dismiss_keyboard();
                            true
                        })
                },
            );
            view().flex_row().flex_wrap().items_center().gap_2().child(field).child(save).child(cancel)
        },
    );
    view().gap_1p5().child(saved).child(entry)
}

#[derive(Clone, Copy)]
pub(crate) struct SecretDrawerCopy {
    pub title: &'static str,
    pub saved_hint: &'static str,
    pub unset_hint: &'static str,
    pub placeholder_unset: &'static str,
    pub placeholder_saved: &'static str,
    pub clear_label: &'static str,
    pub password_autofill: bool,
    pub trim_input: bool,
}

fn drawer_header(
    title: &'static str,
    kept: impl Fn() -> bool + Copy + 'static,
    saved_hint: &'static str,
    unset_hint: &'static str,
) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            label(move || crate::i18n::tr_or_literal(title), Type::Meta)
                .font_weight(FontWeight::MEDIUM)
                .text_color(crate::ui::paint::MUTED_FG)
                .flex_1()
                .min_w(px(0.0)),
        )
        .child(
            label(move || crate::i18n::tr_or_literal(if kept() { saved_hint } else { unset_hint }), Type::Micro)
                .text_color(crate::ui::paint::MUTED_FG)
                .flex_shrink_0(),
        )
}

fn drawer_shell<H: IntoElement, F: IntoElement, A: IntoElement>(header: H, field: F, actions: A) -> View {
    view()
        .gap_2()
        .p_2p5()
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(crate::ui::paint::MUTED)
        .child(header)
        .child(field)
        .child(actions)
}

fn drawer_actions<C: IntoElement, K: IntoElement, S: IntoElement>(clear: C, cancel: K, save: S) -> View {
    view().flex_row().flex_wrap().items_center().gap_2().child(clear).child(view().flex_1()).child(cancel).child(save)
}

/// Collapsible inline box for editing a write-only credential on demand (without outer indent).
#[allow(clippy::too_many_arguments)]
pub(crate) fn secret_edit_box(
    field_label: impl Fn() -> SharedString + Copy + 'static,
    open: Signal<bool>,
    kept: impl Fn() -> bool + Copy + 'static,
    busy: impl Fn() -> bool + Copy + 'static,
    copy: SecretDrawerCopy,
    on_save: impl Fn(String) + Copy + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let title = copy.title;
    let saved_hint = copy.saved_hint;
    let unset_hint = copy.unset_hint;
    let placeholder_unset = copy.placeholder_unset;
    let placeholder_saved = copy.placeholder_saved;
    let clear_lbl = copy.clear_label;
    let autofill = copy.password_autofill;
    let trim_input = copy.trim_input;
    when(
        move || open.get(),
        move || {
            let typed = signal(String::new());
            let close = move || {
                motion::glides();
                open.set(false);
                dismiss_keyboard();
            };
            let commit = move || {
                let raw = typed.get_untracked();
                let val = if trim_input { raw.trim().to_owned() } else { raw };
                if val.is_empty() || busy() {
                    return;
                }
                typed.set(String::new());
                close();
                on_save(val);
            };
            let header = drawer_header(title, kept, saved_hint, unset_hint);
            let mut field = styled_input(
                move || {
                    crate::i18n::tr_or_literal(if kept() { placeholder_saved } else { placeholder_unset }).to_string()
                },
                field_label(),
            )
            .w_full()
            .value(move || typed.get())
            .on_change(move |text: &str| typed.set(text.to_owned()))
            .on_submit(move |_: &str| commit())
            .masked(true)
            .auto_capitalize(AutoCapitalize::None)
            .auto_correct(false);
            if autofill {
                field = field.auto_fill(AutoFill::Password);
            }
            let can_save =
                move || !busy() && typed.with(|s| !(if trim_input { s.trim().is_empty() } else { s.is_empty() }));
            let forget = when(kept, move || {
                row_button(move || crate::i18n::tr_or_literal(clear_lbl), true)
                    .on_press(move || {
                        typed.set(String::new());
                        close();
                        on_clear();
                    })
                    .nav_focus_in_scope(2, 140, false, move || {
                        typed.set(String::new());
                        close();
                        on_clear();
                        true
                    })
            });
            let cancel = row_button(Tr("common.cancel"), false)
                .on_press(move || {
                    typed.set(String::new());
                    close();
                })
                .nav_focus_in_scope(2, 150, false, move || {
                    typed.set(String::new());
                    close();
                    true
                });
            let save_label =
                move || if busy() { crate::i18n::tr("common.saving") } else { crate::i18n::tr("common.save") };
            let save = button(Variant::Primary, Size::Sm, save_label)
                .disabled(move || !can_save())
                .on_press(commit)
                .nav_focus_ring_in_scope_when(2, 160, false, can_save, move || {
                    commit();
                    true
                });
            let actions = drawer_actions(forget, cancel, save);
            drawer_shell(header, field, actions)
        },
    )
}

/// Collapsible inline drawer for editing a write-only credential under an indented icon-tile row
/// (such as a computer's Face ID unlock password).
#[allow(clippy::too_many_arguments)]
pub(crate) fn secret_edit_drawer(
    field_label: impl Fn() -> SharedString + Copy + 'static,
    open: Signal<bool>,
    kept: impl Fn() -> bool + Copy + 'static,
    busy: impl Fn() -> bool + Copy + 'static,
    copy: SecretDrawerCopy,
    on_save: impl Fn(String) + Copy + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    when(
        move || open.get(),
        move || {
            view().pl(px(40.0)).pt_1().pb_2().child(secret_edit_box(
                field_label,
                open,
                kept,
                busy,
                copy,
                on_save,
                on_clear,
            ))
        },
    )
}

#[derive(Clone, Copy)]
pub(crate) struct TextDrawerCopy {
    pub title: &'static str,
    pub saved_hint: &'static str,
    pub unset_hint: &'static str,
    pub placeholder: &'static str,
    pub clear_label: &'static str,
    pub plain: bool,
}

/// Collapsible inline drawer for editing a plain-text per-item setting (such as a computer's
/// desktop `SSH host`) on demand, eliminating always-open inputs and disabled `Save` buttons.
pub(crate) fn text_edit_drawer(
    field_label: impl Fn() -> SharedString + Copy + 'static,
    open: Signal<bool>,
    kept: impl Fn() -> SharedString + Copy + 'static,
    copy: TextDrawerCopy,
    on_save: impl Fn(String) + Copy + 'static,
) -> impl IntoElement {
    when(
        move || open.get(),
        move || {
            let initial = untracked(kept).to_string();
            let typed = signal(initial);
            let close = move || {
                motion::glides();
                open.set(false);
                dismiss_keyboard();
            };
            let differs = move || typed.with(|t| t.trim() != kept().trim());
            let has_kept = move || !kept().trim().is_empty();
            let commit = move || {
                if !differs() {
                    return;
                }
                let next = typed.get_untracked().trim().to_owned();
                close();
                on_save(next);
            };
            let header = drawer_header(copy.title, has_kept, copy.saved_hint, copy.unset_hint);
            let mut field =
                styled_input(move || crate::i18n::tr_or_literal(copy.placeholder).to_string(), field_label())
                    .w_full()
                    .value(move || typed.get())
                    .on_change(move |text: &str| typed.set(text.to_owned()))
                    .on_submit(move |_: &str| commit());
            if copy.plain {
                field = field.auto_capitalize(AutoCapitalize::None).auto_correct(false);
            }
            let clear = when(has_kept, move || {
                row_button(move || crate::i18n::tr_or_literal(copy.clear_label), true)
                    .on_press(move || {
                        close();
                        on_save(String::new());
                    })
                    .nav_focus_in_scope(2, 140, false, move || {
                        close();
                        on_save(String::new());
                        true
                    })
            });
            let cancel =
                row_button(Tr("common.cancel"), false).on_press(close).nav_focus_in_scope(2, 150, false, move || {
                    close();
                    true
                });
            let save = button(Variant::Primary, Size::Sm, Tr("common.save"))
                .disabled(move || !differs())
                .on_press(commit)
                .nav_focus_ring_in_scope_when(2, 160, false, differs, move || {
                    commit();
                    true
                });
            let actions = drawer_actions(clear, cancel, save);
            view().pl(px(40.0)).pt_1().pb_2().child(drawer_shell(header, field, actions))
        },
    )
}

/// How tall a field of words starts, and how tall it grows before it scrolls.
const WORDS: (f32, f32) = (88.0, 280.0);

pub fn draft_differs(typed: Signal<Option<String>>, kept: impl Fn() -> SharedString) -> bool {
    typed.with(|value| value.as_ref().is_some_and(|text| text.trim() != kept().trim()))
}

/// A field of several lines called `name`, showing `shown`.
pub fn words_input(
    shown: impl Fn() -> SharedString + 'static,
    on_type: impl Fn(&str) + 'static,
    name: SharedString,
    invites: impl IntoReactive<String>,
) -> Input {
    input()
        .multiline(true)
        .value(move || shown().to_string())
        .on_change(move |text: &str| on_type(text))
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name)
        .min_h(px(WORDS.0))
        .max_h(px(WORDS.1))
        .px_3()
        .py_2()
        .text_size(px(if room::fingers() { 16.0 } else { 14.0 }))
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .focus(|s| s.border_color(crate::ui::paint::RING))
        .bg(crate::ui::paint::BACKGROUND)
}

/// Words the person may change, in a field of several lines called `name`: Save keeps what they
/// typed and Cancel lets it go; once their words differ from `icebows`, Icebow's own (none for
/// words wholly theirs), a button puts Icebow's back, and `leading` sits at the start of the same
/// action row.
pub fn kept_words_with<E>(
    typed: Signal<Option<String>>,
    name: SharedString,
    kept: impl Fn() -> SharedString + Copy + 'static,
    icebows: impl Fn() -> SharedString + Copy + 'static,
    invites: impl IntoReactive<String>,
    on_keep: impl Fn(String) + Copy + 'static,
    leading: impl IntoChild<E>,
) -> View {
    let typing = Typing { typed, kept, on_keep };
    let limit = move || {
        if icebows().is_empty() { icebow_proto::MAX_INSTRUCTION_CHARS } else { icebow_proto::MAX_TEMPLATE_CHARS }
    };
    let too_long = move || typed.with(|value| value.as_ref().is_some_and(|text| text.trim().chars().count() > limit()));
    let can_save = move || typing.differs() && !too_long();
    let warning = when(too_long, move || {
        label(move || tr_args("settings.instructions.shorten", &[("limit", &limit())]), Type::Step)
            .text_color(crate::ui::paint::DESTRUCTIVE)
    });
    let field = words_input(move || typing.shown().into(), move |text| typing.type_in(text), name, invites);
    let theirs = move || !icebows().is_empty() && kept().trim() != icebows().trim();
    let back = when(
        move || theirs() && !typing.differs(),
        move || {
            row_button(Tr("settings.instructions.use_icebows_words"), false)
                .on_press(move || on_keep(icebows().to_string()))
                .nav_focus_in_scope(2, 140, false, move || {
                    on_keep(icebows().to_string());
                    true
                })
        },
    );
    let cancel = when(
        move || typing.differs(),
        move || {
            row_button(Tr("common.cancel"), false).on_press(move || typing.let_go()).nav_focus_in_scope(
                2,
                145,
                false,
                move || {
                    typing.let_go();
                    true
                },
            )
        },
    );
    let scale = motion::press_scale(false);
    let save = button(Variant::Default, Size::Sm, Tr("common.save"))
        .disabled(move || !can_save())
        .style_when(can_save, |s| {
            s.bg(crate::ui::paint::PRIMARY)
                .border_color(crate::ui::paint::PRIMARY)
                .text_color(crate::ui::paint::PRIMARY_FG)
        })
        .hover(move |s| {
            s.bg(move || if can_save() { tokens::ink(Ink::PrimaryHover) } else { theme().background })
                .border_color(move || if can_save() { tokens::ink(Ink::PrimaryHover) } else { theme().border })
        })
        .active(move |s| {
            s.bg(move || if can_save() { tokens::ink(Ink::PrimaryHover) } else { theme().background })
                .border_color(move || if can_save() { tokens::ink(Ink::PrimaryHover) } else { theme().border })
                .scale(move || if can_save() { scale } else { 1.0 })
        })
        .on_press(move || typing.keep())
        .nav_focus_in_scope_when(2, 150, false, can_save, move || {
            typing.keep();
            true
        });
    let trailing =
        view().flex_row().items_center().justify_end().flex_grow(1.0).gap_2().child(back).child(cancel).child(save);
    let acts = view().flex_row().flex_wrap().items_center().justify_between().gap_2().child(leading).child(trailing);
    view().gap_2().child(field).child(warning).child(acts)
}
