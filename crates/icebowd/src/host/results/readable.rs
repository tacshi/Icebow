//! Which files a session may show and open: those of the folders it works in, and those its agent
//! was given, made, or looked at, each found by the path that the words of the session name it by.

use std::{
    collections::VecDeque,
    path::{Component, Path, PathBuf},
};

use anyhow::Result;
use icebow_proto::{HandedFile, Item, SessionId, StepKind, StepStatus};

use super::{Results, kinds::image_mime_for};
use crate::{attached, projects::modified_ms, store::Timed};

pub(super) struct ReadableFile {
    pub folder: PathBuf,
    pub file: PathBuf,
    pub lines: Option<(u32, u32)>,
}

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
fn extra_readable_roots(icebow_home: &Path, user_home: Option<&Path>, session: &SessionId) -> Vec<PathBuf> {
    extra_readable_roots_scoped(icebow_home, user_home, session, None)
}

pub(super) fn safe_agent_session_id(agent_session: Option<&str>) -> Option<&str> {
    agent_session.map(str::trim).filter(|id| {
        !id.is_empty()
            && *id != "."
            && *id != ".."
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

pub(in crate::host) fn extra_readable_roots_scoped(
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

pub(in crate::host) fn session_attached_roots(icebow_home: &Path, attached_files: &[HandedFile]) -> Vec<PathBuf> {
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
pub(in crate::host) fn session_viewed_images(items: &[Timed], folders: &[PathBuf]) -> Vec<PathBuf> {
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
pub(super) fn resolve_readable(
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

pub(super) fn clean_display_path(path: &Path) -> String {
    let written = path.to_string_lossy();
    if cfg!(windows)
        && let Some(plain) = written.strip_prefix(r"\\?\")
        && plain.as_bytes().get(1..3) == Some(b":\\")
    {
        return plain.to_owned();
    }
    written.into_owned()
}

impl Results {
    pub(super) fn resolve_session_file(
        &self,
        session: &SessionId,
        path: &str,
    ) -> Result<(Option<ReadableFile>, Vec<PathBuf>)> {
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

    /// The picture at `path`, wherever it is, when `session`'s agent looked at that very one.
    pub(super) fn viewed_image(&self, session: &SessionId, path: &str) -> Option<ReadableFile> {
        let (folders, items) = {
            let store = self.store();
            (store.folders(session).unwrap_or_default(), store.reading_steps(session).unwrap_or_default())
        };
        resolve_viewed_image_path(&session_viewed_images(&items, &folders), &folders, path)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::kinds::{is_known_binary_file, is_pdf_file, read_utf8_capped},
        *,
    };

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

        let session = SessionId("w-61c4rt".into());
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
    fn worktree_origin_paths_remap_to_worktree_or_fall_back_to_origin() {
        let tmp = std::env::temp_dir().join(format!("icebow-wt-origin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let origin = tmp.join("origin/Icebow");
        let worktree = tmp.join("worktrees/w-1a5sfj/Icebow");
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
        let session = SessionId("w-88b5ey".into());
        let other_session = SessionId("w-89q3nd".into());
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
        assert_eq!(resolve("../w-89q3nd/secret.dmg"), None);
        assert_eq!(resolve("handed/../w-89q3nd/secret.dmg"), None);
        assert_eq!(resolve("./SKILL.md"), None);
        assert_eq!(resolve("./secret.dmg"), None);
        assert_eq!(resolve("%2e%2e/w-89q3nd/secret.dmg"), None);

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
