//! Editing the file the panel shows, by hand.

use nsh_base::{Editor, EditorApi, EditorChange, EditorScrollBeyond, editor};
use nsh_core::prelude::*;

use super::{CODE_FONT_SIZE, CODE_LINE_HEIGHT, code_editor_styles, file_key};
use crate::{
    host::{FileEdit, Host, OpenedFile},
    i18n::{Tr, tr},
    keybindings::{ActionId, NavZone},
    ui::{Icon, NavFocusable, Type, label, note, row_button, small_icon_button},
};

/// What the panel shows, and the draft of it when it is being edited.
pub(super) fn drafted(open: Option<(Host, OpenedFile)>) -> Option<(Host, OpenedFile, FileEdit)> {
    let (host, open) = open?;
    let draft = host.draft(&open)?;
    Some((host, open, draft))
}

/// Stops editing, once the person agrees to lose what was not saved.
fn stop(host: Host, open: OpenedFile, draft: &FileEdit) {
    if !draft.changed {
        host.drop_draft(&open);
        return;
    }
    crate::ui::confirm_destructive(
        tr("app.panels_file.discard_title"),
        tr("app.panels_file.discard_about"),
        tr("app.panels_file.discard"),
        move || host.drop_draft(&open),
    );
}

/// The panel's buttons for editing: one to begin, or those to save and to stop.
pub(super) fn tools(open: impl Fn() -> Option<(Host, OpenedFile)> + Copy + 'static) -> impl IntoElement {
    let now = move || untracked(|| drafted(open()));
    let begins = move || {
        open().is_some_and(|(host, open)| {
            host.draft(&open).is_none() && open.loaded.is_some_and(|loaded| loaded.can_edit)
        })
    };
    let begin = move || {
        if let Some((host, open)) = untracked(open) {
            host.edit_file(&open);
        }
    };
    let edit = when(begins, move || {
        small_icon_button(Icon::Edit, || tr("app.panels_file.edit")).on_press(begin).nav_focus_scoped(
            NavZone::Stage,
            0,
            390,
            false,
            move || {
                begin();
                true
            },
        )
    });
    let is_changed = move || drafted(open()).is_some_and(|(_, _, draft)| draft.changed);
    let can_save = move || drafted(open()).is_some_and(|(_, _, draft)| draft.changed && !draft.writing);
    let save = move || {
        if let Some((host, open, _)) = now() {
            host.write_draft(&open, false);
        }
    };
    let leave = move || {
        if let Some((host, open, draft)) = now() {
            stop(host, open, &draft);
        }
    };
    let editing = when(
        move || drafted(open()).is_some(),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(when(is_changed, || {
                    label(Tr("app.panels_file.unsaved"), Type::Micro)
                        .text_color(crate::ui::paint::MUTED_FG)
                        .test_id("file-unsaved")
                }))
                .child(
                    small_icon_button(Icon::Check, || tr("app.panels_file.save"))
                        .disabled(move || !can_save())
                        .on_press(save)
                        .nav_focus_scoped_when(NavZone::Stage, 0, 390, false, can_save, move || {
                            save();
                            true
                        }),
                )
                .child(
                    small_icon_button(Icon::Close, || tr("app.panels_file.stop_editing"))
                        .on_press(leave)
                        .nav_focus_scoped(NavZone::Stage, 0, 395, false, move || {
                            leave();
                            true
                        }),
                )
        },
    );
    view().flex_row().items_center().child(edit).child(editing)
}

/// The file as it is typed.
pub(super) fn editing(
    open: impl Fn() -> Option<(Host, OpenedFile)> + Copy + 'static,
    is_full: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let overtaken = when(
        move || drafted(open()).is_some_and(|(_, _, draft)| draft.overtaken.is_some()),
        move || {
            let mine = move || {
                if let Some((host, open)) = untracked(open) {
                    host.write_draft(&open, true);
                }
            };
            let theirs = move || {
                if let Some((host, open)) = untracked(open) {
                    host.drop_draft(&open);
                }
            };
            view()
                .px_3()
                .py_2()
                .gap_2()
                .border_b(px(1.0))
                .border_color(crate::ui::paint::BORDER)
                .test_id("file-overtaken")
                .child(note(Tr("app.panels_file.changed_meanwhile")))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(row_button(Tr("app.panels_file.keep_mine"), false).on_press(mine).nav_focus_scoped(
                            NavZone::Stage,
                            1,
                            10,
                            false,
                            move || {
                                mine();
                                true
                            },
                        ))
                        .child(row_button(Tr("app.panels_file.take_theirs"), true).on_press(theirs).nav_focus_scoped(
                            NavZone::Stage,
                            1,
                            20,
                            false,
                            move || {
                                theirs();
                                true
                            },
                        )),
                )
        },
    );
    // An editor of its own for each file, so that undo never brings back another's text.
    let key = computed(move || file_key(&open()));
    let typing = component_ref::<Editor>();
    let field = dynamic(move || {
        key.get();
        let (host, file) = untracked(open)?;
        let (text, language) =
            (host.draft_text(&file), untracked(|| host.draft(&file)).map(|draft| draft.language).unwrap_or_default());
        let typed_in = file.clone();
        Some(
            editor()
                .component_ref(&typing)
                .value(text)
                .language((!language.is_empty()).then_some(language))
                .on_change(move |change: &EditorChange| host.type_in_draft(&typed_in, change.value.clone()))
                .line_numbers(true)
                .scroll_beyond_last_line(EditorScrollBeyond::None)
                .font_size(px(CODE_FONT_SIZE))
                .line_height(px(CODE_LINE_HEIGHT))
                .styles(move || code_editor_styles(is_full()))
                .auto_focus(true)
                .accessibility_label(file.name.clone())
                .flex_1()
                .min_h(px(0.0)),
        )
    });
    if let Some(kb) = crate::keybindings::current_keybindings() {
        kb.register_action_when(
            ActionId::StageSaveFile,
            move || drafted(open()).is_some(),
            move || {
                let Some((host, open, draft)) = untracked(|| drafted(open())) else { return false };
                if draft.changed {
                    host.write_draft(&open, false);
                }
                true
            },
        );
    }
    view().flex_1().min_h(px(0.0)).w_full().test_id("file-editor").child(overtaken).child(
        view()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .test_id("file-editor-room")
            // The editor takes no press below its last line, which would leave the keyboard nowhere.
            .on_press(move || {
                if let Some(typing) = typing.api::<EditorApi>() {
                    typing.focus();
                }
            })
            .child(field),
    )
}
