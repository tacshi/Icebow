//! Text and masked credential input fields with local draft buffers and Save/Cancel/Clear flows.

use nsh_base::{input, theme};
use nsh_core::{AutoFill, element::IntoChild, prelude::*};

use super::rows::{danger_row_button, note, row_button};
use crate::ui::{
    button::{Size, Variant, button},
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
        if let Some(text) = self.typed.get_untracked().filter(|_| self.differs()) {
            (self.on_keep)(text.trim().to_owned());
        }
        self.let_go();
        dismiss_keyboard();
    }

    fn let_go(self) {
        self.typed.set(None);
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
    let field = input()
        .value(move || typing.shown())
        .on_change(move |text: &str| typing.type_in(text))
        .on_submit(move |_: &str| typing.keep())
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name.into())
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .px_3()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card);
    let field = if plain { field.auto_capitalize(AutoCapitalize::None).auto_correct(false) } else { field };
    let save =
        button(Variant::Default, Size::Md, "Save").disabled(move || !typing.differs()).on_press(move || typing.keep());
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
            let mut row = view().flex_row().items_center().gap_2();
            if show_dot {
                row = row.child(view().size(px(7.0)).rounded_full().bg(|| tokens::ink(Ink::Success)));
            }
            row.child(note(saved_note).flex_1().min_w(px(0.0)))
                .child(row_button(change_lbl).on_press(move || editing.set(true)))
                .child(danger_row_button(clear_lbl).on_press(move || {
                    editing.set(false);
                    typed.set(String::new());
                    on_clear();
                }))
        },
    );
    let placeholder = copy.placeholder;
    let autofill = copy.password_autofill;
    let entry = when(
        move || !kept() || editing.get(),
        move || {
            let mut field = input()
                .value(move || typed.get())
                .on_change(move |text: &str| typed.set(text.to_owned()))
                .on_submit(move |_: &str| commit())
                .masked(true)
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .placeholder(placeholder)
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(field_label())
                .flex_1()
                .min_w(px(0.0))
                .h(px(tokens::control()))
                .px_3()
                .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
                .rounded(|| tokens::corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card);
            if autofill {
                field = field.auto_fill(AutoFill::Password);
            }
            let save = button(Variant::Default, Size::Md, "Save")
                .disabled(move || busy() || typed.with(|s| if trim_input { s.trim().is_empty() } else { s.is_empty() }))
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
    view().gap_1p5().child(saved).child(entry)
}

/// A masked password control for pre-saving, changing, or forgetting a computer's Face ID unlock
/// password in Settings.
pub fn unlock_password_field(
    kept: Signal<bool>,
    saving: Signal<bool>,
    on_save: impl Fn(String) + Copy + 'static,
    on_forget: impl Fn() + Copy + 'static,
) -> View {
    masked_secret_field(
        || SharedString::from("Face ID unlock password"),
        move || kept.get(),
        move || saving.get(),
        MaskedFieldCopy {
            saved_note: "Password saved for Face ID unlock.",
            show_dot: false,
            change_label: "Change",
            clear_label: "Forget",
            placeholder: "Computer password for Face ID unlock",
            password_autofill: true,
            trim_input: false,
        },
        on_save,
        on_forget,
    )
}

/// How tall a field of words starts, and how tall it grows before it scrolls.
const WORDS: (f32, f32) = (88.0, 280.0);

/// Words the person may change, in a field of several lines called `name`: Save keeps what they
/// typed and Cancel lets it go; once their words differ from `altons`, Alton's own (none for
/// words wholly theirs), a button puts Alton's back.
pub fn kept_words(
    name: SharedString,
    kept: impl Fn() -> SharedString + Copy + 'static,
    altons: impl Fn() -> SharedString + Copy + 'static,
    invites: &'static str,
    on_keep: impl Fn(String) + Copy + 'static,
) -> View {
    kept_words_with(name, kept, altons, invites, on_keep, None::<View>)
}

pub(super) fn kept_words_with<E>(
    name: SharedString,
    kept: impl Fn() -> SharedString + Copy + 'static,
    altons: impl Fn() -> SharedString + Copy + 'static,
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
        .bg(|| theme().background);
    let theirs = move || !altons().is_empty() && kept().trim() != altons().trim();
    let back = when(
        move || theirs() && !typing.differs(),
        move || row_button("Use Alton\u{2019}s words").on_press(move || on_keep(altons().to_string())),
    );
    let cancel = when(move || typing.differs(), move || row_button("Cancel").on_press(move || typing.let_go()));
    let save =
        button(Variant::Default, Size::Sm, "Save").disabled(move || !typing.differs()).on_press(move || typing.keep());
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
