//! One file of a session, read to be shown on a device or to a plugin, or opened in an editor.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use icebow_proto::{SessionId, ShownFile};

use super::{
    Results, edits,
    kinds::*,
    readable::{ReadableFile, clean_display_path},
};
use crate::{attached, host::shared::Screen};

/// Resolves `raw_path` to a folder when it is one of `folders` or a folder inside one of them.
fn resolve_folder(folders: &[PathBuf], raw_path: &str) -> Option<PathBuf> {
    let asked = Path::new(raw_path.trim()).canonicalize().ok().filter(|asked| asked.is_dir())?;
    folders
        .iter()
        .filter_map(|folder| folder.canonicalize().ok())
        .any(|folder| asked.starts_with(&folder))
        .then_some(asked)
}

impl Results {
    /// Opens `path`, a file of `session`'s folders or agent artifact folders, in the editor this
    /// host opens things in. Only allowed files, and only in an editor: what opens it never runs it.
    pub(in crate::host) fn open_file(&self, session: &SessionId, path: &str, screen: Screen) -> Result<()> {
        if screen == Screen::Elsewhere {
            bail!("A file opens on the computer its session runs on.")
        }
        let editor = self.editor(screen).context("This computer has no editor Icebow opens files in.")?;
        if let Some(folder) = resolve_folder(&self.store().folders(session)?, path) {
            return editor.open(&folder, &[]);
        }
        let (found, _) = self.resolve_session_file(session, path)?;
        let ReadableFile { folder, file, lines } = found.context("That file cannot be opened from this session.")?;
        editor.open(&folder, &[(file, lines.map(|(start, _)| start))])
    }

    /// Reads `path`, a linked file of `session`'s folders or agent artifact folders (such as
    /// Antigravity's `walkthrough.md` or a handed-over media/document file), so any device can
    /// display, open, or download it inside Icebow.
    pub(in crate::host) fn read_file(&self, session: &SessionId, path: &str, screen: Screen) -> Result<ShownFile> {
        self.ensure_here(session)?;
        let (found, picture_roots) = self.resolve_session_file(session, path)?;
        let found = found.or_else(|| self.viewed_image(session, path));
        let ReadableFile { file, lines, .. } =
            found.context("That file is not available to display from this session.")?;
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "File".into());
        let display_path = clean_display_path(&file);
        let can_open = self.editor(screen).is_some();
        let bytes = std::fs::metadata(&file)?.len();
        // As a file that is only opened or taken elsewhere is told of.
        let shown = ShownFile {
            download: self.register_linked(session, &file, &name),
            name,
            path: display_path,
            text: String::new(),
            markdown: false,
            language: String::new(),
            cut: false,
            lines: None,
            can_open,
            bytes,
            can_edit: false,
            binary: true,
        };
        if let Some(mime) = image_mime_for(&file) {
            if bytes > MOST_SHOWN_IMAGE {
                return Ok(shown);
            }
            let raw = std::fs::read(&file)?;
            let read = file.to_string_lossy();
            let kept = match attached::shown_already(self.shared.home(), session, &raw) {
                Some(kept) => kept,
                None => match attached::keep_shown(self.shared.home(), session, mime, &raw, Some(&read))? {
                    Some(kept) => kept,
                    None => attached::keep_shown(self.shared.home(), session, mime, &raw, None)?
                        .context("That image could not be prepared to display.")?,
                },
            };
            let text = format!("![{}]({})", shown.name, kept.in_words());
            return Ok(ShownFile { text, markdown: true, binary: false, ..shown });
        }
        if is_known_binary_file(&file) {
            return Ok(shown);
        }
        let Some((text, cut)) = read_utf8_capped(&file, MAX_READ_FILE)? else { return Ok(shown) };
        let can_edit = !cut && edits::editable(&self.store().folders(session)?, &file, &text);
        let markdown = is_markdown_file(&file);
        let text = if markdown {
            attached::keep_pictures_in(self.shared.home(), session, file.parent(), &picture_roots, &text)
        } else {
            text
        };
        let language = if markdown { String::new() } else { language_for(&file).to_owned() };
        Ok(ShownFile { text, markdown, language, cut, lines, can_edit, binary: false, ..shown })
    }

    /// Reads `path` within `session`'s authorized folders for a `file` plugin action.
    /// Returns `(display_path, Some((text, cut)))` for text files (capped at 64 KB),
    /// or `(display_path, None)` for binary/image files.
    pub(in crate::host) fn read_file_for_action(
        &self,
        session: &SessionId,
        path: &str,
    ) -> Result<(String, Option<(String, bool)>)> {
        self.ensure_here(session)?;
        let (found, _) = self.resolve_session_file(session, path)?;
        let ReadableFile { file, .. } = found.context("That file is not available from this session.")?;
        let display_path = clean_display_path(&file);
        if image_mime_for(&file).is_some() || is_known_binary_file(&file) {
            return Ok((display_path, None));
        }
        let text = read_utf8_capped(&file, icebow_proto::MAX_ACTION_TEXT_BYTES)?;
        Ok((display_path, text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_opens_in_an_editor_only_from_within_the_folders_of_its_session() {
        let home = std::env::temp_dir().join(format!("icebow-open-folder-{}", std::process::id()));
        let tides = home.join("tides");
        std::fs::create_dir_all(tides.join("src")).unwrap();
        std::fs::create_dir_all(home.join("elsewhere")).unwrap();
        std::fs::write(tides.join("src/moon.rs"), "").unwrap();
        let folders = [tides.clone()];
        let found = |path: &Path| resolve_folder(&folders, &path.to_string_lossy());
        assert!(found(&tides).is_some_and(|folder| folder.ends_with("tides")));
        assert!(found(&tides.join("src")).is_some_and(|folder| folder.ends_with("src")));
        assert_eq!(found(&tides.join("src/moon.rs")), None);
        assert_eq!(found(&home.join("elsewhere")), None);
        assert_eq!(found(&tides.join("../elsewhere")), None);
        drop(std::fs::remove_dir_all(&home));
    }
}
