//! Shared clipboard paste and file/photo upload helpers for built-in Terminal and Rex panes.
//!
//! Uploads stage local files onto the paired host via `icebow_client::attach` (`~/.icebow/attached/<id>/<name>`)
//! and insert shell-quoted absolute paths at the terminal cursor without auto-pressing Enter so users
//! can review or pass them directly to shell commands and CLI coding agents.

use crate::i18n::tr_string;
use crate::i18n::{tr, tr_args_string};
use std::rc::Rc;

use nsh_core::{element::desktop::MenuItem, file_dialog::OpenDialog, prelude::*};

use crate::{
    desk::Desk,
    host::{Host, off_thread},
};

/// Source picker for uploading local assets into a terminal pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalUploadSource {
    Photos,
    Files,
}

/// Quotes `path` safely for POSIX shells (`sh`, `zsh`, `bash`), leaving plain safe paths
/// unquoted for readability and wrapping paths containing spaces or shell metacharacters in
/// single quotes (`'` escaped as `'\''`).
pub(crate) fn shell_quote_path(path: &str) -> String {
    if path.is_empty() {
        return "''".to_owned();
    }
    let plain =
        path.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '@' | ','));
    if plain {
        return path.to_owned();
    }
    let mut out = String::with_capacity(path.len() + 2);
    out.push('\'');
    for ch in path.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Formats one or more uploaded file paths for insertion at a terminal prompt, separated by
/// spaces with a trailing space so the user can keep typing immediately.
pub(crate) fn shell_quote_paths(paths: &[String]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let mut out = paths.iter().map(|p| shell_quote_path(p)).collect::<Vec<_>>().join(" ");
    out.push(' ');
    out
}

/// Reads the device clipboard asynchronously and delivers non-empty text to `on_paste`.
pub(crate) fn paste_clipboard(host: Host, on_paste: Rc<dyn Fn(&str)>) {
    host.spawn_task(async move {
        let text = clipboard_text().await;
        if text.is_empty() {
            host.say(tr("app.terminal_upload.clipboard_is_empty"));
            return;
        }
        on_paste(&text);
    });
}

/// Picks local photo(s) or file(s), uploads them to `host` when remote (or keeps local paths when
/// targeting the local computer), and inserts the shell-quoted path(s) into the terminal via
/// `on_insert`.
pub(crate) fn upload_and_insert(
    desk: Desk,
    host: Host,
    source: TerminalUploadSource,
    uploading: Signal<bool>,
    on_insert: Rc<dyn Fn(&str)>,
) {
    host.spawn_task(async move {
        let picked = match source {
            TerminalUploadSource::Photos => desk.pick_gallery_paths().await,
            TerminalUploadSource::Files => pick_paths(
                OpenDialog::files()
                    .multiple(true)
                    .title(tr_string("app.terminal_upload.choose_files_title"))
                    .button_label(tr_string("app.terminal_upload.upload_button")),
            )
            .await
            .map_err(|why| tr_args_string("app.terminal_upload.the_file_chooser_could_not_open_why", &[("why", &why)])),
        };
        let files = match picked {
            Ok(Some(files)) if !files.is_empty() => files,
            Ok(_) => return,
            Err(why) => {
                host.say(why);
                return;
            }
        };

        let paths = if !host.elsewhere() {
            files.into_iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>()
        } else {
            let address = host.place().host();
            let _ = uploading.try_set(true);
            let uploaded = off_thread(move || icebow_client::attach(&address, &files)).await;
            let _ = uploading.try_set(false);
            match uploaded {
                Some(Ok(paths)) => paths,
                Some(Err(why)) => {
                    host.say(why);
                    return;
                }
                None => {
                    host.say(tr("app.terminal_upload.the_file_could_not_be_uploaded"));
                    return;
                }
            }
        };

        let inserted = shell_quote_paths(&paths);
        if !inserted.is_empty() {
            on_insert(&inserted);
        }
    });
}

/// Builds the native long-press / selection edit menu items shared across terminal surfaces:
/// optional `Quote` (when text is selected in built-in Terminal), `Paste`, and optional file/photo
/// upload actions.
pub(crate) fn terminal_selection_menu(
    quote: Option<Rc<dyn Fn()>>,
    paste: Rc<dyn Fn()>,
    upload_photo: Option<Rc<dyn Fn()>>,
    upload_files: Option<Rc<dyn Fn()>>,
) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if let Some(on_quote) = quote {
        items.push(MenuItem::new(tr_string("app.terminal_stage.quote")).on_select(move || on_quote()));
    }
    items.push(
        MenuItem::new(tr_string("app.terminal_keys.paste")).symbol("doc.on.clipboard").on_select(move || paste()),
    );
    if upload_photo.is_some() || upload_files.is_some() {
        items.push(MenuItem::separator());
        if let Some(on_photo) = upload_photo {
            items.push(
                MenuItem::new(tr_string("app.terminal_upload.upload_photo"))
                    .symbol("photo.on.rectangle")
                    .on_select(move || on_photo()),
            );
        }
        if let Some(on_files) = upload_files {
            items.push(
                MenuItem::new(tr_string("app.terminal_upload.upload_file"))
                    .symbol("paperclip")
                    .on_select(move || on_files()),
            );
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_path_leaves_safe_paths_plain_and_escapes_spaces_and_quotes() {
        assert_eq!(
            shell_quote_path("/Users/rocky/.icebow/attached/ab12/img.png"),
            "/Users/rocky/.icebow/attached/ab12/img.png"
        );
        assert_eq!(shell_quote_path("/Users/rocky/My Folder/a b.txt"), "'/Users/rocky/My Folder/a b.txt'");
        assert_eq!(shell_quote_path("/tmp/it's $(bad).png"), "'/tmp/it'\\''s $(bad).png'");
        assert_eq!(shell_quote_path(""), "''");
    }

    #[test]
    fn shell_quote_paths_joins_with_trailing_space() {
        assert_eq!(shell_quote_paths(&[]), "");
        assert_eq!(
            shell_quote_paths(&["/tmp/a.png".into(), "/tmp/my photo.jpg".into()]),
            "/tmp/a.png '/tmp/my photo.jpg' "
        );
    }

    #[test]
    fn terminal_selection_menu_includes_paste_and_optional_quote_and_uploads() {
        let items =
            terminal_selection_menu(Some(Rc::new(|| {})), Rc::new(|| {}), Some(Rc::new(|| {})), Some(Rc::new(|| {})));
        // Quote + Paste + Separator + Upload Photo + Upload File.
        assert_eq!(items.len(), 5);

        let paste_with_uploads =
            terminal_selection_menu(None, Rc::new(|| {}), Some(Rc::new(|| {})), Some(Rc::new(|| {})));
        assert_eq!(paste_with_uploads.len(), 4);

        let paste_only = terminal_selection_menu(None, Rc::new(|| {}), None, None);
        assert_eq!(paste_only.len(), 1);
    }
}
