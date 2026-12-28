//! Shared clipboard paste and file/photo upload helpers for built-in Terminal and Rex panes.
//!
//! Uploads stage local files onto the paired host via `Host::hand_over` (`~/.icebow/attached/<id>/<name>`)
//! and insert shell-quoted absolute paths at the terminal cursor without auto-pressing Enter so users
//! can review or pass them directly to shell commands and CLI coding agents.

use crate::i18n::tr_string;
use crate::i18n::{tr, tr_args_string};
use icebow_ground::{IN_BROWSER, files};
use std::{path::PathBuf, rc::Rc};

use nsh_core::{element::desktop::MenuItem, prelude::*};

use crate::{desk::Desk, host::Host};

/// Source picker for uploading local assets into a terminal pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalUploadSource {
    Photos,
    Files,
}

/// Target shell quoting dialect for pasting uploaded file paths into a terminal pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalShellDialect {
    Posix,
    PowerShell,
    #[allow(dead_code)]
    Cmd,
}

fn looks_like_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/'))
        || path.starts_with(r"\\")
}

fn dialect_for_host(host: Host, paths: &[String]) -> TerminalShellDialect {
    let windows_host = if !host.elsewhere() {
        cfg!(windows)
    } else {
        host.settings().is_some_and(|s| s.system.to_ascii_lowercase().contains("windows"))
            || paths.iter().any(|p| looks_like_windows_path(p))
    };
    if windows_host { TerminalShellDialect::PowerShell } else { TerminalShellDialect::Posix }
}

/// Quotes `path` safely for `dialect`, leaving plain safe paths unquoted for readability and
/// escaping shell metacharacters, spaces, apostrophes, and leading `@`/`~` prefixes.
pub(crate) fn shell_quote_path_for(path: &str, dialect: TerminalShellDialect) -> String {
    if path.is_empty() {
        return match dialect {
            TerminalShellDialect::Cmd => "\"\"".to_owned(),
            TerminalShellDialect::Posix | TerminalShellDialect::PowerShell => "''".to_owned(),
        };
    }
    let bad_leading = path.starts_with('@') || path.starts_with('~') || path.starts_with('-');
    let plain = !bad_leading
        && match dialect {
            TerminalShellDialect::Posix => path
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '@' | ',')),
            TerminalShellDialect::PowerShell | TerminalShellDialect::Cmd => path.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '/' | '\\' | '.' | '_' | '-' | '+' | ':' | '@' | ',')
            }),
        };
    if plain {
        return path.to_owned();
    }
    match dialect {
        TerminalShellDialect::Posix => {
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
        TerminalShellDialect::PowerShell => {
            let mut out = String::with_capacity(path.len() + 2);
            out.push('\'');
            for ch in path.chars() {
                if ch == '\'' {
                    out.push_str("''");
                } else {
                    out.push(ch);
                }
            }
            out.push('\'');
            out
        }
        TerminalShellDialect::Cmd => {
            let mut out = String::with_capacity(path.len() + 2);
            out.push('"');
            for ch in path.chars() {
                match ch {
                    '"' => out.push_str("\"\""),
                    '%' => out.push_str("%%"),
                    _ => out.push(ch),
                }
            }
            out.push('"');
            out
        }
    }
}

/// Quotes `path` safely, auto-detecting Windows drive/UNC paths vs POSIX paths.
pub(crate) fn shell_quote_path(path: &str) -> String {
    let dialect =
        if looks_like_windows_path(path) { TerminalShellDialect::PowerShell } else { TerminalShellDialect::Posix };
    shell_quote_path_for(path, dialect)
}

/// Formats one or more uploaded file paths for insertion at a terminal prompt, separated by
/// spaces with a trailing space so the user can keep typing immediately.
pub(crate) fn shell_quote_paths_for(paths: &[String], dialect: TerminalShellDialect) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let mut out = paths.iter().map(|p| shell_quote_path_for(p, dialect)).collect::<Vec<_>>().join(" ");
    out.push(' ');
    out
}

#[allow(dead_code)]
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
            TerminalUploadSource::Files if IN_BROWSER => desk.pick_held(Vec::new()).await.map(Some),
            TerminalUploadSource::Files => file_dialog()
                .title(tr_string("app.terminal_upload.choose_files_title"))
                .button_label(tr_string("app.terminal_upload.upload_button"))
                .open_files()
                .await
                .map(Some)
                .map_err(|why| {
                    tr_args_string("app.terminal_upload.the_file_chooser_could_not_open_why", &[("why", &why)])
                }),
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
            let _ = uploading.try_set(true);
            let uploaded = host.hand_over(files.clone()).await;
            let _ = uploading.try_set(false);
            // Nothing keeps them for another try if that failed: the person chooses again.
            files::handed_over(files.iter().map(PathBuf::as_path));
            match uploaded {
                Ok(paths) => paths,
                Err(why) => {
                    host.say(why);
                    return;
                }
            }
        };

        let dialect = dialect_for_host(host, &paths);
        let inserted = shell_quote_paths_for(&paths, dialect);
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
        assert_eq!(shell_quote_path("@splat/file.png"), "'@splat/file.png'");
        assert_eq!(
            shell_quote_path(r"C:\Users\rocky\.icebow\attached\ab12\img.png"),
            r"C:\Users\rocky\.icebow\attached\ab12\img.png"
        );
        assert_eq!(
            shell_quote_path(r"C:\Users\rocky\My Folder\it's $(bad) & more.png"),
            r"'C:\Users\rocky\My Folder\it''s $(bad) & more.png'"
        );
        assert_eq!(shell_quote_path_for("@splat.txt", TerminalShellDialect::PowerShell), "'@splat.txt'");
        assert_eq!(
            shell_quote_path_for(r"C:\My Files\100% done.png", TerminalShellDialect::Cmd),
            r#""C:\My Files\100%% done.png""#
        );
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
