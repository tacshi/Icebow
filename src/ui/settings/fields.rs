//! Text and masked credential input fields with local draft buffers and Save/Cancel/Clear flows.

use nsh_base::{Input, input, theme};
use nsh_core::{AutoFill, element::IntoChild, prelude::*};

use super::rows::{note, row_button};
use crate::ui::{
    button::{NavFocusable, Size, Variant, button},
    tokens::{self, Corner, Ink},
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
        self.typed.with(|typed| typed.as_ref().is_some_and(|typed| typed.trim() != (self.kept)().trim()))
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

fn styled_input(placeholder: &'static str, field_label: SharedString) -> Input {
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
        .border_color(|| theme().border)
        .focus(|s| s.border_color(|| theme().ring))
        .bg(|| if tokens::grouped() { theme().card } else { theme().background });
    if is_desktop() {
        field
    } else {
        let reach = ((tokens::touch_target() - height) / 2.0).max(0.0);
        field.hit_slop(EdgeInsets { top: px(reach), right: px(0.0), bottom: px(reach), left: px(0.0) })
    }
}

pub fn kept_field(
    name: impl Into<SharedString>,
    kept: impl Fn() -> SharedString + Copy + 'static,
    invites: &'static str,
    plain: bool,
    on_keep: impl Fn(String) + Copy + 'static,
) -> View {
    let typing = Typing::new(kept, on_keep);
    let field = styled_input(invites, name.into())
        .value(move || typing.shown())
        .on_change(move |text: &str| typing.type_in(text))
        .on_submit(move |_: &str| typing.keep());
    let field = if plain { field.auto_capitalize(AutoCapitalize::None).auto_correct(false) } else { field };
    let save = button(Variant::Default, Size::Md, "Save")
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
    invites: &'static str,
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
            button(Variant::Primary, Size::Md, "Save").on_press(move || typing.keep()).nav_focus_ring_in_scope_when(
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
pub(crate) fn masked_secret_field(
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
                row = row.child(view().size(px(7.0)).flex_shrink_0().rounded_full().bg(|| tokens::ink(Ink::Success)));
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
            let save = button(Variant::Default, Size::Md, "Save")
                .disabled(move || !can_save())
                .on_press(commit)
                .nav_focus_in_scope_when(2, 150, false, can_save, move || {
                    commit();
                    true
                });
            let cancel = when(
                move || editing.get(),
                move || {
                    row_button("Cancel", false)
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

/// How tall a field of words starts, and how tall it grows before it scrolls.
const WORDS: (f32, f32) = (88.0, 280.0);

/// Words the person may change, in a field of several lines called `name`: Save keeps what they
/// typed and Cancel lets it go; once their words differ from `icebows`, Icebow's own (none for
/// words wholly theirs), a button puts Icebow's back.
pub fn kept_words(
    name: SharedString,
    kept: impl Fn() -> SharedString + Copy + 'static,
    icebows: impl Fn() -> SharedString + Copy + 'static,
    invites: &'static str,
    on_keep: impl Fn(String) + Copy + 'static,
) -> View {
    kept_words_with(name, kept, icebows, invites, on_keep, None::<View>)
}

pub(super) fn kept_words_with<E>(
    name: SharedString,
    kept: impl Fn() -> SharedString + Copy + 'static,
    icebows: impl Fn() -> SharedString + Copy + 'static,
    invites: &'static str,
    on_keep: impl Fn(String) + Copy + 'static,
    leading: impl IntoChild<E>,
) -> View {
    let typing = Typing::new(kept, on_keep);
    let field = input()
        .multiline(true)
        .value(move || typing.shown())
        .on_change(move |text: &str| typing.type_in(text))
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name)
        .min_h(px(WORDS.0))
        .max_h(px(WORDS.1))
        .px_3()
        .py_2()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .focus(|s| s.border_color(|| theme().ring))
        .bg(|| theme().background);
    let theirs = move || !icebows().is_empty() && kept().trim() != icebows().trim();
    let back = when(
        move || theirs() && !typing.differs(),
        move || {
            row_button("Use Icebow\u{2019}s words", false)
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
            row_button("Cancel", false).on_press(move || typing.let_go()).nav_focus_in_scope(2, 145, false, move || {
                typing.let_go();
                true
            })
        },
    );
    let save = button(Variant::Default, Size::Sm, "Save")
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
    let acts = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(leading)
        .child(view().flex_1())
        .child(back)
        .child(cancel)
        .child(save);
    view().gap_2().child(field).child(acts)
}
