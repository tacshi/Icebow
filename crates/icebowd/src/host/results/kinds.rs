//! What kind of file something is, by its name and its first bytes, and how it is shown for that.

use std::{io::Read, path::Path};

use anyhow::{Context, Result};

pub(super) const MAX_READ_FILE: usize = 400 * 1024;

pub(super) const MOST_SHOWN_IMAGE: u64 = 16 * 1024 * 1024;

/// Whether `name` names a picture a device can be shown itself, as [`image_mime_for`] knows them
/// plus HEIC, which phone image loaders decode.
pub(super) fn previewable_picture(name: &str) -> bool {
    Path::new(name).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| {
        matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic")
    })
}

pub(super) fn image_mime_for(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

pub(super) fn is_pdf_file(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

pub(super) fn is_known_binary_file(path: &Path) -> bool {
    if is_pdf_file(path) {
        return true;
    }
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "dmg"
            | "iso"
            | "pkg"
            | "mpkg"
            | "msi"
            | "exe"
            | "deb"
            | "rpm"
            | "apk"
            | "ipa"
            | "appimage"
            | "zip"
            | "tar"
            | "gz"
            | "tgz"
            | "bz2"
            | "xz"
            | "zst"
            | "7z"
            | "rar"
            | "mp3"
            | "m4a"
            | "wav"
            | "flac"
            | "aac"
            | "ogg"
            | "opus"
            | "aiff"
            | "aif"
            | "wma"
            | "mid"
            | "midi"
            | "mp4"
            | "mov"
            | "mkv"
            | "webm"
            | "avi"
            | "m4v"
            | "wmv"
            | "flv"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "heic"
            | "heif"
            | "bmp"
            | "tif"
            | "tiff"
            | "avif"
            | "psd"
            | "raw"
            | "dng"
            | "icns"
            | "ico"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "pages"
            | "numbers"
            | "key"
            | "odt"
            | "ods"
            | "odp"
            | "epub"
            | "sqlite"
            | "sqlite3"
            | "db"
            | "parquet"
            | "ttf"
            | "otf"
            | "woff"
            | "woff2"
            | "wasm"
    )
}

pub(super) fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"))
}

pub(super) fn language_for(path: &Path) -> &'static str {
    match path.extension().and_then(|ext| ext.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "ts" => "ts",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "js",
        "jsx" => "jsx",
        "py" => "python",
        "go" => "go",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" => "bash",
        "ps1" => "powershell",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "sql" => "sql",
        "swift" => "swift",
        "kt" | "kts" => "kotlin",
        "dart" => "dart",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "java" => "java",
        "rb" => "ruby",
        "xml" | "svg" | "plist" => "xml",
        "diff" | "patch" => "diff",
        "ini" | "cfg" | "conf" => "ini",
        _ => "",
    }
}

pub(super) fn read_utf8_capped(path: &Path, max_bytes: usize) -> Result<Option<(String, bool)>> {
    let file = std::fs::File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    let cut = bytes.len() > max_bytes;
    if cut {
        bytes.truncate(max_bytes);
    }
    let sample = &bytes[..bytes.len().min(8192)];
    if sample.contains(&0) {
        return Ok(None);
    }
    if cut {
        if let Err(err) = std::str::from_utf8(&bytes) {
            // Only tolerate an incomplete trailing UTF-8 codepoint split across `max_bytes`.
            // Any invalid byte sequence earlier in the buffer means the file is binary.
            if err.error_len().is_some() || bytes.len() - err.valid_up_to() > 3 {
                return Ok(None);
            }
            bytes.truncate(err.valid_up_to());
        }
        if let Some(newline) = bytes.iter().rposition(|&b| b == b'\n')
            && bytes.len() - newline <= 1024
        {
            bytes.truncate(newline + 1);
        }
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    Ok(Some((text, cut)))
}
