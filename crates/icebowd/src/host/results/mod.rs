//! What a session leaves to look at: the files its agent handed over or was given, and its changes,
//! each behind a door of its own, and opened in the person's editor. Also what was said and done in it,
//! where it is found by its words (`words`).

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    io::Read,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::UNIX_EPOCH,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    ArtifactFile, FileChangeKind, FileListing, HandedFile, Item, Opener, Patched, PatchedFile, PatchedProject,
    PatchedTurn, SessionId, ShownFile, StepKind, StepStatus,
};
use serde_json::{Value, json};

mod edits;
mod words;

use super::shared::{Change, Screen, Settings, Shared};
use crate::{
    attached,
    files::{self, How},
    machine::editors::Editor,
    router::{self, Told},
    store::{Kept, Store, Timed},
};

/// File `path` of `folders` (from the first, as words name it), and the folder it is in; `None`
/// when it is no file there, or leads out of them all.
#[cfg(test)]
fn within(folders: &[PathBuf], path: &str) -> Option<(PathBuf, PathBuf)> {
    let file = folders.first()?.join(path).canonicalize().ok().filter(|file| file.is_file())?;
    folders.iter().find_map(|folder| {
        let folder = folder.canonicalize().ok()?;
        file.starts_with(&folder).then(|| (folder, file.clone()))
    })
}

const MAX_READ_FILE: usize = 400 * 1024;
const MOST_SHOWN_IMAGE: u64 = 16 * 1024 * 1024;

/// Splits an optional `#L10` or `#L10-L20` fragment from a linked file address.
fn split_fragment(raw: &str) -> (&str, Option<(u32, u32)>) {
    let (before, frag) = match raw.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (raw, None),
    };
    let before = before.split_once('?').map_or(before, |(path, _)| path);
    let lines = frag.and_then(parse_line_fragment);
    (before, lines)
}

fn parse_line_fragment(frag: &str) -> Option<(u32, u32)> {
    let rest = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l'))?;
    match rest.split_once('-') {
        Some((start, end)) => {
            let start = start.parse::<u32>().ok().filter(|&n| n > 0)?;
            let end = end.strip_prefix('L').or_else(|| end.strip_prefix('l')).unwrap_or(end);
            let end = end.parse::<u32>().ok().filter(|&n| n > 0)?;
            Some((start.min(end), start.max(end)))
        }
        None => {
            let line = rest.parse::<u32>().ok().filter(|&n| n > 0)?;
            Some((line, line))
        }
    }
}

/// Directories outside a session's project folders that agents legitimately read or write
/// user-facing artifacts, MCP tool schemas, and skills in (such as Antigravity's `brain/`
/// walkthroughs, `mcp/` tool schemas, agent `skills/` folders, Claude's plans, and this
/// session's handed/received folders).
#[cfg(test)]
pub(super) fn extra_readable_roots(icebow_home: &Path, user_home: Option<&Path>, session: &SessionId) -> Vec<PathBuf> {
    extra_readable_roots_scoped(icebow_home, user_home, session, None)
}

fn safe_agent_session_id(agent_session: Option<&str>) -> Option<&str> {
    agent_session.map(str::trim).filter(|id| {
        !id.is_empty()
            && *id != "."
            && *id != ".."
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

pub(super) fn extra_readable_roots_scoped(
    icebow_home: &Path,
    user_home: Option<&Path>,
    session: &SessionId,
    agent_session: Option<&str>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let safe_conv = safe_agent_session_id(agent_session);
    if let Some(home) = user_home {
        for brain in [
            home.join(".gemini").join("antigravity-cli").join("brain"),
            home.join(".gemini").join("antigravity").join("brain"),
        ] {
            match safe_conv {
                Some(conv) => {
                    let scoped = brain.join(conv);
                    if scoped.is_dir() {
                        roots.push(scoped);
                    }
                }
                None => roots.push(brain),
            }
        }
        roots.extend([
            home.join(".gemini").join("antigravity-cli").join("mcp"),
            home.join(".gemini").join("antigravity").join("mcp"),
            home.join(".gemini").join("antigravity-cli").join("builtin").join("skills"),
            home.join(".gemini").join("antigravity").join("builtin").join("skills"),
            home.join(".gemini").join("antigravity-cli").join("skills"),
            home.join(".gemini").join("antigravity").join("skills"),
            home.join(".gemini").join("config").join("skills"),
            home.join(".agents").join("skills"),
            home.join(".claude").join("plans"),
            home.join(".claude").join("skills"),
            home.join(".codex").join("skills"),
            home.join(".config").join("opencode").join("skills"),
            home.join(".config").join("agents").join("skills"),
        ]);
    }
    if attached::valid_session(session) {
        roots.push(icebow_home.join("handed").join(&session.0));
        roots.push(icebow_home.join("received").join(&session.0));
        roots.push(icebow_home.join("shown").join(&session.0));
    }
    roots
}

pub(super) fn session_attached_roots(icebow_home: &Path, attached_files: &[HandedFile]) -> Vec<PathBuf> {
    attached_files
        .iter()
        .filter(|file| file.at.len() == 16 && file.at.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|file| icebow_home.join("attached").join(&file.at))
        .collect()
}

/// Canonical paths of image files that completed file-reading steps in a session actually viewed.
/// Each entry is an exact file (never its parent directory), so users can review images an agent
/// viewed outside the project tree (such as screenshots in a temp directory) without exposing
/// sibling files.
pub(super) fn session_viewed_images(items: &[Timed], folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = Vec::new();
    for timed in items {
        let Item::Step { detail: Some(detail), .. } = &timed.item else {
            continue;
        };
        if detail.status != StepStatus::Done || detail.kind != Some(StepKind::Read) {
            continue;
        }
        let Some(step_file) = detail.file.as_ref() else {
            continue;
        };
        let raw = step_file.path.trim();
        if raw.is_empty() {
            continue;
        }
        let candidate = attached::path_at(raw)
            .or_else(|| {
                detail.cwd.as_deref().and_then(attached::path_at).map(|cwd| cwd.join(raw)).filter(|path| path.is_file())
            })
            .or_else(|| folders.iter().map(|folder| folder.join(raw)).find(|path| path.is_file()));
        let Some(path) = candidate else {
            continue;
        };
        if image_mime_for(&path).is_none() {
            continue;
        }
        if let Ok(canon) = path.canonicalize()
            && canon.is_file()
            && !seen.contains(&canon)
        {
            seen.push(canon);
        }
    }
    seen
}

fn resolve_viewed_image_path(viewed: &[PathBuf], folders: &[PathBuf], raw_path: &str) -> Option<ReadableFile> {
    let (clean, _) = split_fragment(raw_path.trim());
    if clean.is_empty() || viewed.is_empty() {
        return None;
    }
    let decoded = (!clean.starts_with("file://")).then(|| percent_decode_path(clean)).flatten();
    for candidate_str in std::iter::once(clean).chain(decoded.as_deref()) {
        let path = attached::path_at(candidate_str)
            .or_else(|| folders.iter().map(|folder| folder.join(candidate_str)).find(|path| path.is_file()));
        let Some(path) = path else {
            continue;
        };
        if image_mime_for(&path).is_none() {
            continue;
        }
        if let Ok(canon) = path.canonicalize()
            && canon.is_file()
            && viewed.contains(&canon)
        {
            let folder = canon.parent().map(Path::to_path_buf).unwrap_or_else(|| canon.clone());
            return Some(ReadableFile { folder, file: canon, lines: None });
        }
    }
    None
}

/// Directories owned exclusively by `session` that relative links (such as `./app.dmg` or
/// `./walkthrough.md`) may resolve against in addition to the session's project folders.
fn session_relative_roots(
    icebow_home: &Path,
    user_home: Option<&Path>,
    session: &SessionId,
    agent_session: Option<&str>,
    attached_files: &[HandedFile],
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if attached::valid_session(session) {
        roots.push(icebow_home.join("handed").join(&session.0));
        roots.push(icebow_home.join("received").join(&session.0));
        roots.push(icebow_home.join("shown").join(&session.0));
    }
    roots.extend(session_attached_roots(icebow_home, attached_files));
    if let (Some(home), Some(conv)) = (user_home, safe_agent_session_id(agent_session)) {
        for brain in [
            home.join(".gemini").join("antigravity-cli").join("brain").join(conv),
            home.join(".gemini").join("antigravity").join("brain").join(conv),
        ] {
            if brain.is_dir() {
                roots.push(brain);
            }
        }
    }
    roots
}

struct ReadableFile {
    folder: PathBuf,
    file: PathBuf,
    lines: Option<(u32, u32)>,
}

const BUILD_OUTPUT_SUBDIRS: &[&str] = &[
    "dist",
    "release",
    "releases",
    "artifacts",
    "out",
    "output",
    "packaging",
    "build",
    "target/release",
    "target/release/bundle/dmg",
];

fn percent_decode_path(raw: &str) -> Option<String> {
    if !raw.contains('%') {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut changed = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = raw.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            if byte == 0 {
                return None;
            }
            out.push(byte);
            changed = true;
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    if !changed {
        return None;
    }
    String::from_utf8(out).ok()
}

fn strip_leading_dot_slash(mut raw: &str) -> &str {
    loop {
        if let Some(rest) = raw.strip_prefix("./").or_else(|| raw.strip_prefix(".\\")) {
            raw = rest;
        } else {
            return raw;
        }
    }
}

/// Ensures a relative path never climbs above its base directory via `..` and names at least one
/// normal path segment.
fn stays_within_relative(path: &Path) -> bool {
    let mut depth: usize = 0;
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    depth > 0
}

fn is_bare_filename(raw: &str) -> bool {
    if raw.is_empty() || raw.contains(['/', '\\', '\0']) {
        return false;
    }
    let mut components = Path::new(raw).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn authorize_resolved(
    folders: &[PathBuf],
    origins: &[(PathBuf, PathBuf)],
    extra_roots: &[PathBuf],
    file: PathBuf,
    lines: Option<(u32, u32)>,
) -> Option<ReadableFile> {
    if let Some((folder, file)) = folders.iter().find_map(|folder| {
        let folder = folder.canonicalize().ok()?;
        file.starts_with(&folder).then(|| (folder, file.clone()))
    }) {
        return Some(ReadableFile { folder, file, lines });
    }
    if let Some((folder, file)) = origins.iter().find_map(|(worktree, origin)| {
        let origin = origin.canonicalize().ok()?;
        let rel = file.strip_prefix(&origin).ok()?;
        if let Ok(worktree) = worktree.canonicalize()
            && let Ok(in_worktree) = worktree.join(rel).canonicalize()
            && in_worktree.is_file()
            && in_worktree.starts_with(&worktree)
        {
            return Some((worktree, in_worktree));
        }
        Some((origin, file.clone()))
    }) {
        return Some(ReadableFile { folder, file, lines });
    }
    let allowed = extra_roots.iter().any(|root| root.canonicalize().is_ok_and(|root| file.starts_with(&root)));
    if !allowed {
        return None;
    }
    let folder = file.parent().map(Path::to_path_buf).unwrap_or_else(|| file.clone());
    Some(ReadableFile { folder, file, lines })
}

fn resolve_under_root(
    root: &Path,
    rel: &str,
    folders: &[PathBuf],
    origins: &[(PathBuf, PathBuf)],
    extra_roots: &[PathBuf],
    lines: Option<(u32, u32)>,
) -> Option<ReadableFile> {
    if !stays_within_relative(Path::new(rel)) {
        return None;
    }
    let file = root.join(rel).canonicalize().ok().filter(|file| file.is_file())?;
    authorize_resolved(folders, origins, extra_roots, file, lines)
}

fn find_in_handed_subdirs(handed_dir: &Path, filename: &str) -> Option<PathBuf> {
    const MAX_DEPTH: usize = 3;
    const MAX_ENTRIES: usize = 256;
    let canon_handed = handed_dir.canonicalize().ok()?;
    let mut queue = VecDeque::from([(handed_dir.to_path_buf(), 0_usize)]);
    let mut seen = 0_usize;
    let mut best: Option<(u64, PathBuf)> = None;
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                break;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    queue.push_back((entry.path(), depth + 1));
                }
                continue;
            }
            if !kind.is_file() || entry.file_name().to_string_lossy() != filename {
                continue;
            }
            let Ok(canon) = entry.path().canonicalize() else { continue };
            if !canon.is_file() || !canon.starts_with(&canon_handed) {
                continue;
            }
            let mtime = std::fs::metadata(&canon).map(|m| modified_ms(&m)).unwrap_or(0);
            if best.as_ref().is_none_or(|(best_mtime, _)| mtime > *best_mtime) {
                best = Some((mtime, canon));
            }
        }
        if seen > MAX_ENTRIES {
            break;
        }
    }
    best.map(|(_, path)| path)
}

fn find_in_build_subdirs(roots: &[PathBuf], filename: &str) -> Option<PathBuf> {
    const MAX_NESTED_DIRS: usize = 32;
    let mut best: Option<(u64, PathBuf)> = None;
    let mut consider = |candidate: PathBuf, canon_root: &Path| {
        let Ok(canon) = candidate.canonicalize() else { return };
        if !canon.is_file() || !canon.starts_with(canon_root) {
            return;
        }
        let mtime = std::fs::metadata(&canon).map(|m| modified_ms(&m)).unwrap_or(0);
        if best.as_ref().is_none_or(|(best_mtime, _)| mtime > *best_mtime) {
            best = Some((mtime, canon));
        }
    };
    for root in roots {
        let Ok(canon_root) = root.canonicalize() else { continue };
        for sub in BUILD_OUTPUT_SUBDIRS {
            let dir = root.join(sub);
            if !dir.is_dir() {
                continue;
            }
            consider(dir.join(filename), &canon_root);
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten().take(MAX_NESTED_DIRS) {
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_dir() && !kind.is_symlink() {
                    consider(entry.path().join(filename), &canon_root);
                }
            }
        }
    }
    best.map(|(_, path)| path)
}

/// Resolves a linked file path (a `file://` URL, `~/` path, absolute path, or relative path) if
/// and only if it is an existing file inside `folders`, a worktree's `origins`, or `extra_roots`.
/// Relative links check `folders`, session-owned `relative_roots` (such as `handed/<session>`),
/// worktree `origins`, and common build output subdirectories for bare filenames. When `raw_path`
/// points into a worktree's origin repository, prefers the matching file inside the worktree if it
/// exists there.
#[cfg(test)]
fn resolve_readable(
    folders: &[PathBuf],
    extra_roots: &[PathBuf],
    user_home: Option<&Path>,
    raw_path: &str,
) -> Option<ReadableFile> {
    resolve_readable_with_origins(folders, &[], extra_roots, user_home, raw_path)
}

#[cfg(test)]
fn resolve_readable_with_origins(
    folders: &[PathBuf],
    origins: &[(PathBuf, PathBuf)],
    extra_roots: &[PathBuf],
    user_home: Option<&Path>,
    raw_path: &str,
) -> Option<ReadableFile> {
    resolve_readable_with_session_roots(folders, origins, &[], extra_roots, None, None, user_home, raw_path)
}

#[allow(clippy::too_many_arguments)]
fn resolve_readable_with_session_roots(
    folders: &[PathBuf],
    origins: &[(PathBuf, PathBuf)],
    relative_roots: &[PathBuf],
    extra_roots: &[PathBuf],
    handed_dir: Option<&Path>,
    received_dir: Option<&Path>,
    user_home: Option<&Path>,
    raw_path: &str,
) -> Option<ReadableFile> {
    let (clean, lines) = split_fragment(raw_path.trim());
    if clean.is_empty() {
        return None;
    }
    if let Some(found) = resolve_clean_path(
        folders,
        origins,
        relative_roots,
        extra_roots,
        handed_dir,
        received_dir,
        user_home,
        clean,
        lines,
    ) {
        return Some(found);
    }
    if !clean.starts_with("file://")
        && let Some(decoded) = percent_decode_path(clean)
    {
        return resolve_clean_path(
            folders,
            origins,
            relative_roots,
            extra_roots,
            handed_dir,
            received_dir,
            user_home,
            &decoded,
            lines,
        );
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn resolve_clean_path(
    folders: &[PathBuf],
    origins: &[(PathBuf, PathBuf)],
    relative_roots: &[PathBuf],
    extra_roots: &[PathBuf],
    handed_dir: Option<&Path>,
    received_dir: Option<&Path>,
    user_home: Option<&Path>,
    clean: &str,
    lines: Option<(u32, u32)>,
) -> Option<ReadableFile> {
    if let Some(path) = attached::path_at(clean) {
        let file = path.canonicalize().ok().filter(|file| file.is_file())?;
        return authorize_resolved(folders, origins, extra_roots, file, lines);
    }
    if let Some(rest) = clean.strip_prefix("~/") {
        let file = user_home?.join(rest).canonicalize().ok().filter(|file| file.is_file())?;
        return authorize_resolved(folders, origins, extra_roots, file, lines);
    }
    if clean.contains("://") {
        return None;
    }
    if !stays_within_relative(Path::new(clean)) {
        return None;
    }
    for folder in folders {
        if let Some(found) = resolve_under_root(folder, clean, folders, origins, extra_roots, lines) {
            return Some(found);
        }
    }
    for root in relative_roots {
        if let Some(found) = resolve_under_root(root, clean, folders, origins, extra_roots, lines) {
            return Some(found);
        }
    }
    let stripped = strip_leading_dot_slash(clean);
    if let (Some(handed), Some(rest)) =
        (handed_dir, stripped.strip_prefix("handed/").or_else(|| stripped.strip_prefix("handed\\")))
        && let Some(found) = resolve_under_root(handed, rest, folders, origins, extra_roots, lines)
    {
        return Some(found);
    }
    if let (Some(received), Some(rest)) =
        (received_dir, stripped.strip_prefix("received/").or_else(|| stripped.strip_prefix("received\\")))
        && let Some(found) = resolve_under_root(received, rest, folders, origins, extra_roots, lines)
    {
        return Some(found);
    }
    for (_, origin) in origins {
        if let Some(found) = resolve_under_root(origin, clean, folders, origins, extra_roots, lines) {
            return Some(found);
        }
    }
    if is_bare_filename(stripped) {
        if let Some(handed) = handed_dir
            && let Some(file) = find_in_handed_subdirs(handed, stripped)
            && let Some(found) = authorize_resolved(folders, origins, extra_roots, file, lines)
        {
            return Some(found);
        }
        if let Some(file) = find_in_build_subdirs(folders, stripped)
            && let Some(found) = authorize_resolved(folders, origins, extra_roots, file, lines)
        {
            return Some(found);
        }
        let origin_paths: Vec<PathBuf> = origins.iter().map(|(_, origin)| origin.clone()).collect();
        if let Some(file) = find_in_build_subdirs(&origin_paths, stripped)
            && let Some(found) = authorize_resolved(folders, origins, extra_roots, file, lines)
        {
            return Some(found);
        }
    }
    None
}

/// Resolves `raw_path` to a folder when it is one of `folders` or a folder inside one of them.
fn resolve_folder(folders: &[PathBuf], raw_path: &str) -> Option<PathBuf> {
    let asked = Path::new(raw_path.trim()).canonicalize().ok().filter(|asked| asked.is_dir())?;
    folders
        .iter()
        .filter_map(|folder| folder.canonicalize().ok())
        .any(|folder| asked.starts_with(&folder))
        .then_some(asked)
}

fn clean_display_path(path: &Path) -> String {
    let written = path.to_string_lossy();
    if cfg!(windows)
        && let Some(plain) = written.strip_prefix(r"\\?\")
        && plain.as_bytes().get(1..3) == Some(b":\\")
    {
        return plain.to_owned();
    }
    written.into_owned()
}

/// Whether `name` names a picture a device can be shown itself, as [`image_mime_for`] knows them
/// plus HEIC, which phone image loaders decode.
fn previewable_picture(name: &str) -> bool {
    Path::new(name).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| {
        matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic")
    })
}

fn image_mime_for(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn is_pdf_file(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

fn is_known_binary_file(path: &Path) -> bool {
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

fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"))
}

fn language_for(path: &Path) -> &'static str {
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

fn read_utf8_capped(path: &Path, max_bytes: usize) -> Result<Option<(String, bool)>> {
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

const MOST_OPENED: usize = 12;
const MOST_LINKED_PER_SESSION: usize = 128;
const OPEN_IN: &str = "open_in";
const SESSION_DIR_KINDS: [&str; 3] = ["handed", "received", "shown"];

fn session_dir_candidates_under(home: &Path) -> Vec<(SessionId, PathBuf)> {
    let mut found = Vec::new();
    for kind in SESSION_DIR_KINDS {
        let Ok(entries) = std::fs::read_dir(home.join(kind)) else { continue };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            let session = SessionId(name);
            if attached::valid_session(&session) {
                found.push((session, entry.path()));
            }
        }
    }
    found
}

fn linked_token() -> Option<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) struct Results {
    shared: Arc<Shared>,
    editors: Vec<Editor>,
    handed: Mutex<HashMap<SessionId, router::Door>>,
    linked: Mutex<HashMap<SessionId, Vec<(String, PathBuf)>>>,
    plugins: std::sync::OnceLock<Arc<super::plugins::PluginManager>>,
}

impl Results {
    pub(super) fn new(shared: Arc<Shared>, editors: Vec<Editor>) -> Arc<Self> {
        Arc::new(Self {
            shared,
            editors,
            handed: Mutex::new(HashMap::new()),
            linked: Mutex::new(HashMap::new()),
            plugins: std::sync::OnceLock::new(),
        })
    }

    pub(super) fn attach_plugins(&self, plugins: Arc<super::plugins::PluginManager>) {
        let _ = self.plugins.set(plugins);
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    pub(super) fn serves(&self, port: u16) -> bool {
        let handed = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        handed.values().any(|door| door.port() == port)
    }

    pub(super) fn outbox(&self, session: &SessionId) -> Result<PathBuf> {
        anyhow::ensure!(attached::valid_session(session), "That is not a session on this host.");
        let outbox = self.shared.home().join("handed").join(&session.0);
        std::fs::create_dir_all(&outbox).with_context(|| format!("could not make {}", outbox.display()))?;
        Ok(outbox)
    }

    pub(super) fn inbox(&self, session: &SessionId) -> Result<PathBuf> {
        anyhow::ensure!(attached::valid_session(session), "That is not a session on this host.");
        let inbox = self.shared.home().join("received").join(&session.0);
        std::fs::create_dir_all(&inbox).with_context(|| format!("could not make {}", inbox.display()))?;
        Ok(inbox)
    }

    /// Removes `session`'s per-session folders (`handed`, `received`, `shown`) if they are empty.
    /// `std::fs::remove_dir` never deletes non-empty directories, so handed or received files stay safe.
    pub(super) fn prune_empty_session_dirs(&self, session: &SessionId) {
        if !attached::valid_session(session) {
            return;
        }
        for kind in SESSION_DIR_KINDS {
            let dir = self.shared.home().join(kind).join(&session.0);
            if std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
                let _ = std::fs::remove_dir(&dir);
            }
        }
    }

    /// Lists per-session subdirectories under `handed`, `received`, and `shown` that may be pruned
    /// when empty and no longer backed by a live agent.
    pub(super) fn session_dir_candidates(&self) -> Vec<(SessionId, PathBuf)> {
        session_dir_candidates_under(self.shared.home())
    }

    pub(super) fn handed_files(&self, session: &SessionId) -> Vec<HandedFile> {
        if !attached::valid_session(session) {
            return Vec::new();
        }
        let Ok(kept) = std::fs::read_dir(self.shared.home().join("handed").join(&session.0)) else { return Vec::new() };
        let file = |entry: std::fs::DirEntry| {
            let kind = entry.file_type().ok()?;
            if !kind.is_file() {
                return None;
            }
            let about = std::fs::symlink_metadata(entry.path()).ok().filter(std::fs::Metadata::is_file)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Some(HandedFile { name, bytes: about.len(), at: String::new(), place: String::new() })
        };
        let mut files: Vec<HandedFile> = kept.flatten().filter_map(file).collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        files
    }

    pub(super) fn close_doors(&self, session: &SessionId) {
        self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(session);
        self.linked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(session);
    }

    fn register_linked(&self, session: &SessionId, file: &Path, name: &str) -> String {
        if name.is_empty() || name.contains(['/', '\\', '\0']) {
            return String::new();
        }
        let mut linked = self.linked.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entries = linked.entry(session.clone()).or_default();
        if let Some(pos) = entries.iter().position(|(_, known)| known == file) {
            let entry = entries.remove(pos);
            let token = entry.0.clone();
            entries.push(entry);
            return format!("linked/{token}/{name}");
        }
        let Some(token) = linked_token() else {
            return String::new();
        };
        entries.push((token.clone(), file.to_path_buf()));
        if entries.len() > MOST_LINKED_PER_SESSION {
            let excess = entries.len() - MOST_LINKED_PER_SESSION;
            entries.drain(0..excess);
        }
        format!("linked/{token}/{name}")
    }

    /// Registers every picture in `listing` behind `session`'s door and fills in each entry's
    /// `preview` key and the listing's `from` base, so a browsing device can show the picture
    /// itself (a thumbnail in the list, a full look on press) before choosing it. Registration is
    /// a token, not a copy: the door serves the file itself when a device asks for it.
    pub(super) fn previews(self: &Arc<Self>, session: &SessionId, listing: &mut FileListing) {
        let mut any = false;
        for entry in &mut listing.entries {
            if !entry.is_dir && previewable_picture(&entry.name) {
                let key = self.register_linked(session, Path::new(&entry.path), &entry.name);
                if !key.is_empty() {
                    entry.preview = key;
                    any = true;
                }
            }
        }
        if any {
            listing.from = self.files_door(session).unwrap_or_default();
        }
    }

    fn linked_file(&self, session: &SessionId, token: &str, expected_name: &str) -> Option<PathBuf> {
        if token.len() != 32
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
            || expected_name.is_empty()
            || expected_name.contains(['/', '\\', '\0'])
        {
            return None;
        }
        let path = {
            let linked = self.linked.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            linked.get(session)?.iter().find(|(known, _)| known == token).map(|(_, path)| path.clone())?
        };
        let actual_name = path.file_name()?.to_string_lossy();
        if actual_name != expected_name {
            return None;
        }
        std::fs::symlink_metadata(&path).ok().filter(std::fs::Metadata::is_file)?;
        Some(path)
    }

    pub(super) fn look_handed(&self, session: &SessionId) -> Option<Vec<HandedFile>> {
        let files = self.handed_files(session);
        if let Ok(Some(event)) = self.store().handed(session, &files) {
            self.tell(Change::Shell(event));
            return Some(files);
        }
        None
    }

    /// The file kept beside `session` at `at` by `name`: a picture it shows, or one another
    /// session let it show, or a file sent with one of its messages, or with another session's
    /// when a step of this one looked at it.
    pub(super) fn kept_for(&self, session: &SessionId, at: &str, name: &str) -> Option<PathBuf> {
        if let Some(shown) = attached::shown_file(self.shared.home(), session, at, name) {
            return Some(shown);
        }
        if let Some(owner) = self.store().picture_owner(session, at, name).ok()? {
            return attached::shown_file(self.shared.home(), &owner, "shown", name);
        }
        let named = |file: &HandedFile| file.at == at && file.name == name;
        let known =
            self.attached_files(session).iter().any(named) || self.store().looked_at(session).ok()?.iter().any(named);
        known.then(|| attached::kept_file(self.shared.home(), at, name)).flatten()
    }

    pub(super) fn files_door(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        anyhow::ensure!(attached::valid_session(session), "That session is no longer on this host.");
        let mut doors = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(door) = doors.get(session) {
            return Ok(door.files());
        }
        let (host, of) = (Arc::downgrade(self), session.clone());
        let told = move |path: &str, asked: &HashMap<String, String>| {
            let host = host.upgrade()?;
            let name = asked.get("name").filter(|_| path == router::GET)?;
            match name.split_once('/') {
                None => {
                    host.handed_files(&of).iter().any(|file| file.name == *name).then_some(())?;
                    let file = host.shared.home().join("handed").join(&of.0).join(name);
                    std::fs::symlink_metadata(&file).ok().filter(std::fs::Metadata::is_file)?;
                    Some(Told::File(file))
                }
                Some(("linked", rest)) => {
                    let (token, expected_name) = rest.split_once('/')?;
                    host.linked_file(&of, token, expected_name).map(Told::File)
                }
                Some((at, name)) => host.kept_for(&of, at, name).map(Told::File),
            }
        };
        let door = router::open("", Arc::new(told))?;
        let files = door.files();
        doors.insert(session.clone(), door);
        Ok(files)
    }

    pub(super) fn open_files(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
        if self.handed_files(session).is_empty() {
            bail!("That session has handed over no files.")
        }
        self.files_door(session)
    }

    pub(super) fn attached_files(&self, session: &SessionId) -> Vec<HandedFile> {
        self.store().attached(session).unwrap_or_default()
    }

    pub(super) fn open_attached(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
        self.files_door(session)
    }

    pub(super) fn ensure_changes(&self, session: &SessionId) -> Result<()> {
        if self.store().kept(session, None)?.is_empty() {
            bail!("That session has changed no files.")
        }
        Ok(())
    }

    pub(super) fn openers(&self, screen: Screen) -> Vec<Opener> {
        let mut out: Vec<Opener> = if screen == Screen::Elsewhere {
            Vec::new()
        } else {
            self.editors.iter().map(|editor| Opener { id: editor.id.clone(), name: editor.name.clone() }).collect()
        };
        if let Some(plugins) = self.plugins.get() {
            out.extend(plugins.openers(screen != Screen::Elsewhere));
        }
        out
    }

    pub(super) fn opener(&self, screen: Screen) -> Option<String> {
        let chosen = Settings::read(&self.shared, |s| s.get(OPEN_IN)).ok().flatten()?;
        self.openers(screen).iter().any(|offered| offered.id == chosen).then_some(chosen)
    }

    fn editor(&self, screen: Screen) -> Option<&Editor> {
        if screen == Screen::Elsewhere {
            return None;
        }
        let chosen = self.opener(screen);
        self.editors.iter().find(|editor| Some(&editor.id) == chosen.as_ref()).or(self.editors.first())
    }

    /// What a session changed, as diffs: one turn or all of them, each project with its changed
    /// files, and the whole patch or only the one file asked for.
    pub(super) async fn patched(
        &self,
        session: &SessionId,
        turn: Option<u64>,
        all_turns: bool,
        project: Option<u32>,
        file: Option<String>,
    ) -> Result<Value> {
        let kept = self.store().kept(session, None)?;
        let mut turns: Vec<PatchedTurn> = Vec::new();
        for (number, _) in &kept {
            if turns.last().is_none_or(|known| known.turn != *number) {
                let said = self.store().said(session, *number).unwrap_or_default();
                turns.push(PatchedTurn { turn: *number, said });
            }
        }
        let latest = turns.first().map(|known| known.turn).context("That session has changed no files.")?;
        let chosen = turn.filter(|asked| turns.iter().any(|known| known.turn == *asked)).unwrap_or(latest);
        let places: Vec<Kept> = if all_turns {
            // `kept` is ordered by turn DESC, position ASC:
            // first entry per position has latest `after`; last entry has earliest `before`.
            let mut merged: BTreeMap<u32, Kept> = BTreeMap::new();
            for (_, place) in kept {
                merged
                    .entry(place.position)
                    .and_modify(|existing| {
                        existing.before = place.before.clone();
                    })
                    .or_insert(place);
            }
            merged.into_values().collect()
        } else {
            kept.into_iter().filter(|(number, _)| *number == chosen).map(|(_, place)| place).collect()
        };
        let scratch = self.shared.home().join("tmp");
        let projects = tokio::task::spawn_blocking(move || {
            let patched = |place: Kept| {
                let after = place.stands(&scratch, all_turns)?;
                let after = after.as_str();
                let changed = files::changed(&place.path, &place.before, after).unwrap_or_default();
                let listed: Vec<PatchedFile> = changed
                    .into_iter()
                    .map(|item| PatchedFile {
                        path: item.path,
                        kind: match item.how {
                            files::How::Added => FileChangeKind::Added,
                            files::How::Changed => FileChangeKind::Changed,
                            files::How::Removed => FileChangeKind::Removed,
                        },
                        added: item.lines.map(|(a, _)| a),
                        removed: item.lines.map(|(_, r)| r),
                    })
                    .collect();
                let target_file = match (&file, project) {
                    (Some(path), None) => Some(path.as_str()),
                    (Some(path), Some(at)) if at == place.position => Some(path.as_str()),
                    _ => None,
                };
                let (text, cut, loaded_file) = match target_file {
                    Some(path) => {
                        let (text, cut) = files::diff(&place.path, &place.before, after, path).ok()?;
                        (text, cut, Some(path.to_owned()))
                    }
                    None if file.is_some() && project.is_some() => (String::new(), false, None),
                    None => {
                        let (text, cut) = files::patch(&place.path, &place.before, after).ok()?;
                        (text, cut, None)
                    }
                };
                Some(PatchedProject {
                    at: place.position,
                    name: place.name,
                    text,
                    cut,
                    files: listed,
                    file: loaded_file,
                })
            };
            places.into_iter().filter_map(patched).collect::<Vec<_>>()
        })
        .await?;
        Ok(json!({ "patched": Patched { session: session.clone(), turn: chosen, all_turns, turns, projects } }))
    }

    fn landing(repository: &Kept, after: &str, file: &str) -> (PathBuf, Option<u32>) {
        let line = files::diff(&repository.path, &repository.before, after, file)
            .ok()
            .and_then(|(shown, _)| files::first_change(&shown));
        (repository.path.join(file), line)
    }

    pub(super) fn open_in(&self, session: &SessionId, opener: &str, screen: Screen) -> Result<()> {
        if !self.openers(screen).iter().any(|offered| offered.id == opener) {
            bail!("This host cannot open things there.")
        }
        Settings::write(&self.shared, |s| s.set(OPEN_IN, opener))?;
        let kept = self.store().kept(session, None)?;
        let Some(latest) = kept.first().map(|(turn, _)| *turn) else { bail!("That session has changed no files.") };
        let is_plugin_opener = opener.starts_with("plugin:");
        let editor = if is_plugin_opener { None } else { Some(self.editors.iter().find(|editor| editor.id == opener)) };
        for (_, repository) in kept.into_iter().filter(|(turn, _)| *turn == latest) {
            let Some(after) = repository.stands(&self.shared.home().join("tmp"), false) else { continue };
            let after = after.as_str();
            let changed = files::changed(&repository.path, &repository.before, after)?;
            let still_there = changed.iter().filter(|file| file.how != How::Removed).take(MOST_OPENED);
            let landings: Vec<_> = still_there.map(|file| Self::landing(&repository, after, &file.path)).collect();
            if is_plugin_opener {
                if let Some(plugins) = self.plugins.get() {
                    let changed_files: Vec<(String, Option<u32>, FileChangeKind)> = changed
                        .iter()
                        .map(|item| {
                            let kind = match item.how {
                                How::Added => FileChangeKind::Added,
                                How::Changed => FileChangeKind::Changed,
                                How::Removed => FileChangeKind::Removed,
                            };
                            let line = landings.iter().find(|(p, _)| p.ends_with(&item.path)).and_then(|(_, l)| *l);
                            (item.path.clone(), line, kind)
                        })
                        .collect();
                    let patch_text = files::patch(&repository.path, &repository.before, after)
                        .map(|(txt, _)| txt)
                        .unwrap_or_default();
                    plugins.open_in(
                        opener,
                        screen != Screen::Elsewhere,
                        super::plugins::PluginOpenTarget {
                            session,
                            worktree: &repository.path,
                            landings: &landings,
                            changed_files: &changed_files,
                            patch_text: &patch_text,
                        },
                    )?;
                }
            } else if let Some(Some(ed)) = editor {
                ed.open(&repository.path, &landings)?;
            }
        }
        Ok(())
    }

    fn resolve_session_file(&self, session: &SessionId, path: &str) -> Result<(Option<ReadableFile>, Vec<PathBuf>)> {
        let (folders, origins, agent_session, attached_files) = {
            let store = self.store();
            (
                store.folders(session)?,
                store.worktree_origins(session).unwrap_or_default(),
                store.agent_session(session).ok().flatten(),
                store.attached(session).unwrap_or_default(),
            )
        };
        let user_home = crate::projects::home_dir();
        let mut extra =
            extra_readable_roots_scoped(self.shared.home(), user_home.as_deref(), session, agent_session.as_deref());
        extra.extend(session_attached_roots(self.shared.home(), &attached_files));
        let relative = session_relative_roots(
            self.shared.home(),
            user_home.as_deref(),
            session,
            agent_session.as_deref(),
            &attached_files,
        );
        let (handed_dir, received_dir) = if attached::valid_session(session) {
            (
                Some(self.shared.home().join("handed").join(&session.0)),
                Some(self.shared.home().join("received").join(&session.0)),
            )
        } else {
            (None, None)
        };
        let found = resolve_readable_with_session_roots(
            &folders,
            &origins,
            &relative,
            &extra,
            handed_dir.as_deref(),
            received_dir.as_deref(),
            user_home.as_deref(),
            path,
        );
        let mut picture_roots = folders;
        picture_roots.extend(extra);
        Ok((found, picture_roots))
    }

    /// Opens `path`, a file of `session`'s folders or agent artifact folders, in the editor this
    /// host opens things in. Only allowed files, and only in an editor: what opens it never runs it.
    pub(super) fn open_file(&self, session: &SessionId, path: &str, screen: Screen) -> Result<()> {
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
    pub(super) fn read_file(&self, session: &SessionId, path: &str, screen: Screen) -> Result<ShownFile> {
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
        let (found, picture_roots) = self.resolve_session_file(session, path)?;
        let found = match found {
            Some(found) => Some(found),
            None => {
                let (folders, items) = {
                    let store = self.store();
                    (store.folders(session).unwrap_or_default(), store.items_after(session, None).unwrap_or_default())
                };
                let viewed = session_viewed_images(&items, &folders);
                resolve_viewed_image_path(&viewed, &folders, path)
            }
        };
        let ReadableFile { file, lines, .. } =
            found.context("That file is not available to display from this session.")?;
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "File".into());
        let display_path = clean_display_path(&file);
        let can_open = self.editor(screen).is_some();
        let bytes = std::fs::metadata(&file)?.len();
        let download = self.register_linked(session, &file, &name);
        if let Some(mime) = image_mime_for(&file) {
            if bytes > MOST_SHOWN_IMAGE {
                return Ok(ShownFile {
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
                    download,
                });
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
            return Ok(ShownFile {
                name: name.clone(),
                path: display_path,
                text: format!("![{name}]({})", kept.in_words()),
                markdown: true,
                language: String::new(),
                cut: false,
                lines: None,
                can_open,
                bytes,
                can_edit: false,
                binary: false,
                download,
            });
        }
        if is_known_binary_file(&file) {
            return Ok(ShownFile {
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
                download,
            });
        }
        let Some((text, cut)) = read_utf8_capped(&file, MAX_READ_FILE)? else {
            return Ok(ShownFile {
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
                download,
            });
        };
        let can_edit = !cut && edits::editable(&self.store().folders(session)?, &file, &text);
        let markdown = is_markdown_file(&file);
        let text = if markdown {
            attached::keep_pictures_in(self.shared.home(), session, file.parent(), &picture_roots, &text)
        } else {
            text
        };
        let language = if markdown { String::new() } else { language_for(&file).to_owned() };
        Ok(ShownFile {
            name,
            path: display_path,
            text,
            markdown,
            language,
            cut,
            lines,
            can_open,
            bytes,
            can_edit,
            binary: false,
            download,
        })
    }

    /// Lists user-facing artifacts belonging to `session` (Antigravity conversation `brain/`
    /// documents and files handed over by the session), ordered most recently modified first.
    pub(super) fn session_artifacts(&self, session: &SessionId) -> Result<Vec<ArtifactFile>> {
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
        let agent_session = self.store().agent_session(session).ok().flatten();
        let user_home = crate::projects::home_dir();
        Ok(collect_session_artifacts(self.shared.home(), user_home.as_deref(), session, agent_session.as_deref()))
    }
}

/// Returns whether a filename inside an Antigravity `brain/<conv>` directory is a user-facing
/// artifact rather than a dotfile or internal metadata/version sidecar.
fn is_user_facing_brain_artifact(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".metadata.json") || lower.ends_with(".resolved") {
        return false;
    }
    if let Some((_, suffix)) = lower.rsplit_once(".resolved.")
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    true
}

fn modified_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

fn collect_session_artifacts(
    icebow_home: &Path,
    user_home: Option<&Path>,
    session: &SessionId,
    agent_session: Option<&str>,
) -> Vec<ArtifactFile> {
    let mut dirs: Vec<(PathBuf, &'static str, bool)> = Vec::new();
    if let (Some(home), Some(conv)) = (user_home, safe_agent_session_id(agent_session)) {
        for brain in [
            home.join(".gemini").join("antigravity-cli").join("brain").join(conv),
            home.join(".gemini").join("antigravity").join("brain").join(conv),
        ] {
            if brain.is_dir() {
                dirs.push((brain, "artifact", true));
            }
        }
    }
    if attached::valid_session(session) {
        let handed = icebow_home.join("handed").join(&session.0);
        if handed.is_dir() {
            dirs.push((handed, "handed", false));
        }
    }
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<ArtifactFile> = Vec::new();
    for (dir, source, filter_brain) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if !kind.is_file() {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if filter_brain {
                if !is_user_facing_brain_artifact(&name) {
                    continue;
                }
            } else if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let canonical = path.canonicalize().unwrap_or(path);
            if !seen.insert(canonical.clone()) {
                continue;
            }
            out.push(ArtifactFile {
                name,
                path: clean_display_path(&canonical),
                bytes: meta.len(),
                modified_ms: modified_ms(&meta),
                source: source.to_owned(),
            });
        }
    }
    out.sort_by(|a, b| {
        b.modified_ms
            .cmp(&a.modified_ms)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_opens_from_the_folders_of_its_session_and_from_nowhere_else() {
        let home = std::env::temp_dir().join(format!("icebow-within-{}", std::process::id()));
        let (first, second) = (home.join("tides"), home.join("charts"));
        for folder in [&first, &second] {
            std::fs::create_dir_all(folder.join("src")).unwrap();
        }
        std::fs::write(first.join("src/moon.rs"), "").unwrap();
        std::fs::write(second.join("src/sun.rs"), "").unwrap();
        std::fs::write(home.join("secret.txt"), "").unwrap();
        let folders = [first.clone(), second.clone()];
        let found = |path: &str| within(&folders, path).map(|(folder, file)| (folder.ends_with("tides"), file));
        let (first_here, moon) = found("src/moon.rs").unwrap();
        assert!(first_here && moon.ends_with("tides/src/moon.rs"));
        let sun = second.join("src/sun.rs").to_string_lossy().into_owned();
        assert_eq!(found(&sun).map(|(first_here, _)| first_here), Some(false));
        assert_eq!(found("../secret.txt"), None);
        assert_eq!(found("src"), None);
        assert_eq!(found("src/gone.rs"), None);
        drop(std::fs::remove_dir_all(&home));
    }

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

    #[test]
    fn linked_file_addresses_parse_line_fragments_and_respect_allowed_roots() {
        assert_eq!(split_fragment("file:///a/walkthrough.md"), ("file:///a/walkthrough.md", None));
        assert_eq!(split_fragment("file:///a/host.rs#L10"), ("file:///a/host.rs", Some((10, 10))));
        assert_eq!(split_fragment("file:///a/host.rs#L10-L25"), ("file:///a/host.rs", Some((10, 25))));
        assert_eq!(split_fragment("file:///a/host.rs#L25-10"), ("file:///a/host.rs", Some((10, 25))));

        let tmp = std::env::temp_dir().join(format!("icebow-readable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let project = tmp.join("project");
        let user_home = tmp.join("user");
        let icebow_home = tmp.join("icebow");
        let brain = user_home.join(".gemini/antigravity-cli/brain/conv-1");
        let mcp = user_home.join(".gemini/antigravity-cli/mcp/icebow");
        let skill = user_home.join(".agents/skills/demo");
        let gemini_config = user_home.join(".gemini/antigravity-cli");
        let ssh = user_home.join(".ssh");
        for dir in [&project, &brain, &mcp, &skill, &ssh, &icebow_home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let walkthrough = brain.join("walkthrough.md");
        let mcp_schema = mcp.join("remote_job.json");
        let skill_doc = skill.join("SKILL.md");
        let mcp_config = gemini_config.join("mcp_config.json");
        let code = project.join("main.rs");
        let secret = ssh.join("id_rsa");
        std::fs::write(&walkthrough, "# Walkthrough\nAll done.").unwrap();
        std::fs::write(&mcp_schema, "{\"name\":\"remote_job\"}").unwrap();
        std::fs::write(&skill_doc, "# Demo skill").unwrap();
        std::fs::write(&mcp_config, "{\"secret\":\"nope\"}").unwrap();
        std::fs::write(&code, "fn main() {}\n").unwrap();
        std::fs::write(&secret, "PRIVATE KEY").unwrap();

        let session = SessionId("w61".into());
        let extra = extra_readable_roots(&icebow_home, Some(&user_home), &session);
        let folders = [project.clone()];

        let url = format!("{}#L1-L2", attached::address(&walkthrough));
        let found = resolve_readable(&folders, &extra, Some(&user_home), &url).unwrap();
        assert_eq!(found.file, walkthrough.canonicalize().unwrap());
        assert_eq!(found.lines, Some((1, 2)));

        let found_mcp = resolve_readable(&folders, &extra, Some(&user_home), &mcp_schema.to_string_lossy()).unwrap();
        assert_eq!(found_mcp.file, mcp_schema.canonicalize().unwrap());

        let found_skill = resolve_readable(&folders, &extra, Some(&user_home), &skill_doc.to_string_lossy()).unwrap();
        assert_eq!(found_skill.file, skill_doc.canonicalize().unwrap());

        assert!(
            resolve_readable(&folders, &extra, Some(&user_home), &mcp_config.to_string_lossy()).is_none(),
            "mcp_config.json outside mcp/ must remain rejected"
        );

        let code_url = attached::address(&code);
        let found = resolve_readable(&folders, &extra, Some(&user_home), &code_url).unwrap();
        assert_eq!(found.folder, project.canonicalize().unwrap());
        assert_eq!(found.file, code.canonicalize().unwrap());

        let secret_url = attached::address(&secret);
        assert!(
            resolve_readable(&folders, &extra, Some(&user_home), &secret_url).is_none(),
            "files outside project and artifact roots must be rejected"
        );

        let (text, cut) = read_utf8_capped(&walkthrough, 1024).unwrap().unwrap();
        assert_eq!(text, "# Walkthrough\nAll done.");
        assert!(!cut);
        let (short, cut) = read_utf8_capped(&walkthrough, 10).unwrap().unwrap();
        assert_eq!(short, "# Walkthro");
        assert!(cut);

        let bin = project.join("blob.bin");
        std::fs::write(&bin, [0_u8, 1, 2, 3]).unwrap();
        assert_eq!(read_utf8_capped(&bin, 1024).unwrap(), None);

        // Regression test: large binary files without NUL bytes in the first 8 KB (like PDFs with
        // an ASCII `%PDF-1.4` header followed by high-bit bytes) must be detected as binary rather
        // than popped back to `%PDF-1.4\n`.
        let mut fake_pdf = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
        fake_pdf.extend_from_slice(&[b'a'; 128]);
        let pdf_like = project.join("flyer.pdf");
        std::fs::write(&pdf_like, &fake_pdf).unwrap();
        assert_eq!(read_utf8_capped(&pdf_like, 64).unwrap(), None);
        assert!(is_pdf_file(&pdf_like));

        // Cutting a valid UTF-8 file in the middle of a multi-byte character still succeeds.
        let utf8_file = project.join("cjk.txt");
        std::fs::write(&utf8_file, "abc\u{4E2D}\u{6587}def").unwrap();
        let (trimmed, cut) = read_utf8_capped(&utf8_file, 5).unwrap().unwrap();
        assert_eq!(trimmed, "abc");
        assert!(cut);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn empty_session_dirs_are_listed_and_pruned_without_touching_files_or_other_dirs() {
        let tmp = std::env::temp_dir().join(format!("icebow-prune-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let shared = Shared::open(&tmp).unwrap();
        let results = Results::new(shared, Vec::new());
        let empty = SessionId("w1".into());
        let kept = SessionId("w2".into());

        let empty_outbox = results.outbox(&empty).unwrap();
        let empty_inbox = results.inbox(&empty).unwrap();
        let empty_shown = tmp.join("shown").join(&empty.0);
        std::fs::create_dir_all(&empty_shown).unwrap();

        let kept_outbox = results.outbox(&kept).unwrap();
        std::fs::write(kept_outbox.join("report.txt"), b"done").unwrap();
        let kept_inbox = results.inbox(&kept).unwrap();

        let unrelated_dir = tmp.join("handed").join("keep-me");
        std::fs::create_dir_all(&unrelated_dir).unwrap();
        let stray_file = tmp.join("handed").join("w3");
        std::fs::write(&stray_file, b"file").unwrap();

        let candidates = results.session_dir_candidates();
        assert!(candidates.iter().any(|(s, p)| *s == empty && *p == empty_outbox));
        assert!(candidates.iter().any(|(s, p)| *s == empty && *p == empty_inbox));
        assert!(candidates.iter().any(|(s, p)| *s == empty && *p == empty_shown));
        assert!(!candidates.iter().any(|(_, p)| *p == unrelated_dir));
        assert!(!candidates.iter().any(|(_, p)| *p == stray_file));

        results.prune_empty_session_dirs(&empty);
        assert!(!empty_outbox.exists());
        assert!(!empty_inbox.exists());
        assert!(!empty_shown.exists());

        results.prune_empty_session_dirs(&kept);
        assert!(kept_outbox.join("report.txt").is_file(), "non-empty outbox must stay");
        assert!(!kept_inbox.exists(), "empty inbox of a session with handed files is still pruned");
        assert!(unrelated_dir.is_dir());
        assert!(stray_file.is_file());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn session_artifacts_collects_brain_and_handed_files_and_filters_internal_noise() {
        assert!(is_user_facing_brain_artifact("implementation_plan.md"));
        assert!(is_user_facing_brain_artifact("walkthrough.md"));
        assert!(!is_user_facing_brain_artifact(".DS_Store"));
        assert!(!is_user_facing_brain_artifact("implementation_plan.md.metadata.json"));
        assert!(!is_user_facing_brain_artifact("implementation_plan.md.resolved"));
        assert!(!is_user_facing_brain_artifact("implementation_plan.md.resolved.0"));
        assert!(is_user_facing_brain_artifact("notes.resolved.md"));

        let tmp = std::env::temp_dir().join(format!("icebow-artifacts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let user_home = tmp.join("user");
        let icebow_home = tmp.join("icebow");
        let session = SessionId("w77".into());
        let brain = user_home.join(".gemini/antigravity-cli/brain/conv-77");
        let other_brain = user_home.join(".gemini/antigravity-cli/brain/conv-other");
        let handed = icebow_home.join("handed/w77");
        for dir in [&brain, &other_brain, &handed, &brain.join(".system_generated"), &brain.join("scratch")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(brain.join("implementation_plan.md"), "# Plan\n").unwrap();
        std::fs::write(brain.join("implementation_plan.md.metadata.json"), "{}").unwrap();
        std::fs::write(brain.join("implementation_plan.md.resolved.0"), "# Old\n").unwrap();
        std::fs::write(brain.join(".hidden.md"), "hidden").unwrap();
        std::fs::write(brain.join("scratch/tmp.md"), "scratch").unwrap();
        std::fs::write(other_brain.join("other_plan.md"), "other session").unwrap();
        std::fs::write(handed.join("export.md"), "# Export\n").unwrap();
        std::fs::write(handed.join(".dotfile"), "ignore").unwrap();

        let listed = collect_session_artifacts(&icebow_home, Some(&user_home), &session, Some("conv-77"));
        let names: Vec<(&str, &str)> = listed.iter().map(|a| (a.name.as_str(), a.source.as_str())).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&("implementation_plan.md", "artifact")));
        assert!(names.contains(&("export.md", "handed")));

        // Every returned artifact path must be readable via `resolve_readable` for the same session.
        let extra = extra_readable_roots_scoped(&icebow_home, Some(&user_home), &session, Some("conv-77"));
        for artifact in &listed {
            assert!(
                resolve_readable(&[], &extra, Some(&user_home), &artifact.path).is_some(),
                "artifact path {} must be readable via Call::ReadFile",
                artifact.path
            );
        }

        // Without an agent session id, only handed files are listed (never another conversation's brain).
        let handed_only = collect_session_artifacts(&icebow_home, Some(&user_home), &session, None);
        assert_eq!(handed_only.len(), 1);
        assert_eq!(handed_only[0].name, "export.md");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn worktree_origin_paths_remap_to_worktree_or_fall_back_to_origin() {
        let tmp = std::env::temp_dir().join(format!("icebow-wt-origin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let origin = tmp.join("origin/Icebow");
        let worktree = tmp.join("worktrees/w1/Icebow");
        let other = tmp.join("other/Secret");
        for dir in [origin.join("src"), worktree.join("src"), other.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let origin_main = origin.join("src/main.rs");
        let worktree_main = worktree.join("src/main.rs");
        let origin_only = origin.join("src/only_origin.rs");
        let secret = other.join("secret.rs");
        std::fs::write(&origin_main, "origin").unwrap();
        std::fs::write(&worktree_main, "worktree").unwrap();
        std::fs::write(&origin_only, "origin only").unwrap();
        std::fs::write(&secret, "secret").unwrap();

        let folders = [worktree.clone()];
        let origins = [(worktree.clone(), origin.clone())];

        // Path pointing at origin remaps to the live worktree copy when present.
        let found = resolve_readable_with_origins(&folders, &origins, &[], None, &origin_main.to_string_lossy())
            .expect("origin path should remap to worktree");
        assert_eq!(found.file, worktree_main.canonicalize().unwrap());
        assert_eq!(found.folder, worktree.canonicalize().unwrap());

        // Path pointing at a file that only exists in origin falls back to origin.
        let found_origin = resolve_readable_with_origins(&folders, &origins, &[], None, &origin_only.to_string_lossy())
            .expect("origin-only file should fall back to origin");
        assert_eq!(found_origin.file, origin_only.canonicalize().unwrap());
        assert_eq!(found_origin.folder, origin.canonicalize().unwrap());

        // Unrelated directory remains rejected.
        assert!(resolve_readable_with_origins(&folders, &origins, &[], None, &secret.to_string_lossy()).is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn relative_links_resolve_handed_received_build_outputs_origins_and_encoded_names() {
        let tmp = std::env::temp_dir().join(format!("icebow-rel-download-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let project = tmp.join("worktree/GPTVoice");
        let origin = tmp.join("origin/GPTVoice");
        let user_home = tmp.join("user");
        let icebow_home = tmp.join("icebow");
        let session = SessionId("w88".into());
        let other_session = SessionId("w89".into());
        let handed = icebow_home.join("handed").join(&session.0);
        let handed_sub = handed.join("release");
        let other_handed = icebow_home.join("handed").join(&other_session.0);
        let received = icebow_home.join("received").join(&session.0);
        let attached_dir = icebow_home.join("attached").join("0123456789abcdef");
        let brain = user_home.join(".gemini/antigravity-cli/brain/conv-88");
        let skill = user_home.join(".agents/skills/demo");
        let dist = project.join("dist");
        let packaging_sub = project.join("packaging/macos");
        for dir in [
            &project,
            &origin,
            &handed_sub,
            &other_handed,
            &received,
            &attached_dir,
            &brain,
            &skill,
            &dist,
            &packaging_sub,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let handed_dmg = handed.join("gptvoice-0.1.0-arm64.dmg");
        let handed_nested = handed_sub.join("nested-build.dmg");
        let handed_spaced = handed.join("GPTVoice 0.1.0.dmg");
        let other_secret = other_handed.join("secret.dmg");
        let received_zip = received.join("logs.zip");
        let attached_pdf = attached_dir.join("spec.pdf");
        let walkthrough = brain.join("walkthrough.md");
        let skill_doc = skill.join("SKILL.md");
        let dist_dmg = dist.join("dist-only.dmg");
        let pkg_dmg = packaging_sub.join("pkg-only.dmg");
        let origin_dmg = origin.join("origin-only.dmg");
        let secret_parent = tmp.join("outside.txt");
        for (path, body) in [
            (&handed_dmg, b"dmg-bytes".as_slice()),
            (&handed_nested, b"nested"),
            (&handed_spaced, b"spaced"),
            (&other_secret, b"other"),
            (&received_zip, b"zip"),
            (&attached_pdf, b"%PDF-1.4"),
            (&walkthrough, b"# Walkthrough"),
            (&skill_doc, b"# Skill"),
            (&dist_dmg, b"dist-dmg"),
            (&pkg_dmg, b"pkg-dmg"),
            (&origin_dmg, b"origin-dmg"),
            (&secret_parent, b"nope"),
        ] {
            std::fs::write(path, body).unwrap();
        }

        let attached_files =
            vec![HandedFile { name: "spec.pdf".into(), bytes: 8, at: "0123456789abcdef".into(), place: String::new() }];
        let mut extra = extra_readable_roots_scoped(&icebow_home, Some(&user_home), &session, Some("conv-88"));
        extra.extend(session_attached_roots(&icebow_home, &attached_files));
        let relative =
            session_relative_roots(&icebow_home, Some(&user_home), &session, Some("conv-88"), &attached_files);
        let folders = [project.clone()];
        let origins = [(project.clone(), origin.clone())];
        let resolve = |raw: &str| {
            resolve_readable_with_session_roots(
                &folders,
                &origins,
                &relative,
                &extra,
                Some(&handed),
                Some(&received),
                Some(&user_home),
                raw,
            )
            .map(|r| r.file)
        };

        // Handed files resolve from `./name`, bare `name`, `handed/name`, nested subdir, and percent-encoded paths.
        assert_eq!(resolve("./gptvoice-0.1.0-arm64.dmg"), Some(handed_dmg.canonicalize().unwrap()));
        assert_eq!(resolve("gptvoice-0.1.0-arm64.dmg"), Some(handed_dmg.canonicalize().unwrap()));
        assert_eq!(resolve("./handed/gptvoice-0.1.0-arm64.dmg"), Some(handed_dmg.canonicalize().unwrap()));
        assert_eq!(resolve("handed/gptvoice-0.1.0-arm64.dmg"), Some(handed_dmg.canonicalize().unwrap()));
        assert_eq!(resolve("./nested-build.dmg"), Some(handed_nested.canonicalize().unwrap()));
        assert_eq!(resolve("./GPTVoice%200.1.0.dmg"), Some(handed_spaced.canonicalize().unwrap()));

        // Works even when the session has no project folders at all.
        let no_folders = resolve_readable_with_session_roots(
            &[],
            &[],
            &relative,
            &extra,
            Some(&handed),
            Some(&received),
            Some(&user_home),
            "./gptvoice-0.1.0-arm64.dmg",
        );
        assert_eq!(no_folders.map(|r| r.file), Some(handed_dmg.canonicalize().unwrap()));

        // Received, attached, scoped brain, build output subdirs, and worktree origin all resolve cleanly.
        assert_eq!(resolve("./logs.zip"), Some(received_zip.canonicalize().unwrap()));
        assert_eq!(resolve("received/logs.zip"), Some(received_zip.canonicalize().unwrap()));
        assert_eq!(resolve("./spec.pdf"), Some(attached_pdf.canonicalize().unwrap()));
        assert_eq!(resolve("./walkthrough.md"), Some(walkthrough.canonicalize().unwrap()));
        assert_eq!(resolve("./dist-only.dmg"), Some(dist_dmg.canonicalize().unwrap()));
        assert_eq!(resolve("./pkg-only.dmg"), Some(pkg_dmg.canonicalize().unwrap()));
        assert_eq!(resolve("./origin-only.dmg"), Some(origin_dmg.canonicalize().unwrap()));

        // Security: traversal, other sessions, and non-session shared roots (skills) remain blocked for relative links.
        assert_eq!(resolve("../outside.txt"), None);
        assert_eq!(resolve("../../outside.txt"), None);
        assert_eq!(resolve("../w89/secret.dmg"), None);
        assert_eq!(resolve("handed/../w89/secret.dmg"), None);
        assert_eq!(resolve("./SKILL.md"), None);
        assert_eq!(resolve("./secret.dmg"), None);
        assert_eq!(resolve("%2e%2e/w89/secret.dmg"), None);

        // Known binary extensions are classified immediately as binary without text sniffing.
        assert!(is_known_binary_file(&handed_dmg));
        assert!(is_known_binary_file(&received_zip));
        assert!(is_known_binary_file(&attached_pdf));
        assert!(!is_known_binary_file(&walkthrough));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn viewed_image_fallback_allows_exact_agent_read_images_only() {
        let tmp = std::env::temp_dir().join(format!("icebow-viewed-img-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let project = tmp.join("project");
        let temp_r2 = tmp.join("temp-r2");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&temp_r2).unwrap();

        let viewed_png = temp_r2.join("av.png");
        let sibling_png = temp_r2.join("other.png");
        let failed_png = temp_r2.join("failed.png");
        let secret_txt = temp_r2.join("secret.txt");
        for path in [&viewed_png, &sibling_png, &failed_png] {
            std::fs::write(path, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]).unwrap();
        }
        std::fs::write(&secret_txt, "secret").unwrap();

        let step_item = |seq: u64, status: StepStatus, path: &Path| Timed {
            seq: icebow_proto::Seq(seq),
            at: 1,
            item: Item::Step {
                text: format!("Read {}", path.display()),
                moment: false,
                detail: Some(icebow_proto::StepDetail {
                    id: format!("s{seq}"),
                    status,
                    kind: Some(StepKind::Read),
                    file: Some(icebow_proto::StepFile { path: path.to_string_lossy().into_owned(), lines: None }),
                    ..icebow_proto::StepDetail::default()
                }),
            },
        };
        let items = vec![
            step_item(1, StepStatus::Done, &viewed_png),
            step_item(2, StepStatus::Failed, &failed_png),
            step_item(3, StepStatus::Done, &secret_txt),
        ];
        let folders = vec![project];
        let viewed = session_viewed_images(&items, &folders);

        assert_eq!(viewed, vec![viewed_png.canonicalize().unwrap()]);
        assert_eq!(
            resolve_viewed_image_path(&viewed, &folders, &viewed_png.to_string_lossy()).map(|r| r.file),
            Some(viewed_png.canonicalize().unwrap())
        );
        assert!(resolve_viewed_image_path(&viewed, &folders, &sibling_png.to_string_lossy()).is_none());
        assert!(resolve_viewed_image_path(&viewed, &folders, &failed_png.to_string_lossy()).is_none());
        assert!(resolve_viewed_image_path(&viewed, &folders, &secret_txt.to_string_lossy()).is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
