//! Declarative plugin-bundled skills (`skills/<name>/SKILL.md`).
//!
//! Parses standard `SKILL.md` YAML frontmatter (`name`, `description`), validates directory layout
//! and byte budgets on manifest load, renders the compact `<plugin_skills>` index appended to
//! agent spawn instructions, and serves `SKILL.md` plus relative sibling files for
//! `read_plugin_skill`.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use icebow_proto::valid_plugin_tool_name;

use super::manifest::{hash_files, is_safe_relative, read_plugin_asset};

pub(super) const SKILL_FILE: &str = "SKILL.md";
pub(super) const MAX_SKILLS_PER_PLUGIN: usize = 16;
pub(super) const MAX_SKILL_BYTES: usize = 64 * 1024;
pub(super) const MAX_SKILL_DESCRIPTION_BYTES: usize = 1024;
pub(super) const MAX_SKILL_INDEX_BYTES: usize = 16 * 1024;

/// Validated metadata for a single skill bundled inside a plugin directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedSkill {
    pub(super) name: String,
    pub(super) description: String,
    /// Clean relative path from the plugin root to the skill directory (e.g. `skills/triage`).
    pub(super) rel_dir: String,
    /// Deterministic SHA-256 hex digest over all files inside `rel_dir` (for update diffs).
    pub(super) content_hash: String,
}

fn is_ignored_entry(name: &std::ffi::OsStr) -> bool {
    name == ".DS_Store" || name == "Thumbs.db" || name == ".git"
}

/// Normalizes a user-written relative directory like `./skills/` into `skills`.
pub(super) fn normalize_rel_path(raw: &str) -> &str {
    let mut s = raw.trim();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s.trim_end_matches('/')
}

/// Extracts bundled skill directory names from `include_str!` file entries without touching disk.
pub(super) fn extract_bundled_skill_names(skills_rel: &str, files: &[(&str, &str)]) -> Vec<String> {
    let root = normalize_rel_path(skills_rel);
    if root.is_empty() {
        return Vec::new();
    }
    let prefix = format!("{root}/");
    let suffix = format!("/{SKILL_FILE}");
    let mut names = Vec::new();
    for (rel, _) in files {
        let Some(rest) = rel.strip_prefix(&prefix) else {
            continue;
        };
        let Some(name) = rest.strip_suffix(&suffix) else {
            continue;
        };
        if !name.is_empty() && !name.contains('/') && !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    names
}

/// Loads and validates all `<skills_rel>/<name>/SKILL.md` entries inside `plugin_dir`.
pub(super) fn load_plugin_skills(plugin_id: &str, plugin_dir: &Path, skills_rel: &str) -> Result<Vec<ResolvedSkill>> {
    let clean_root = normalize_rel_path(skills_rel);
    let root_rel = Path::new(clean_root);
    if clean_root.is_empty() || !is_safe_relative(root_rel) {
        bail!("Plugin `{plugin_id}` `skills` (`{skills_rel}`) must be a clean relative directory inside the plugin.");
    }
    let root_abs = plugin_dir.join(root_rel);
    let root_meta = std::fs::symlink_metadata(&root_abs)
        .with_context(|| format!("Plugin `{plugin_id}` `skills` directory `{clean_root}` not found"))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        bail!("Plugin `{plugin_id}` `skills` (`{clean_root}`) must be a regular directory (no symlinks).");
    }
    let plugin_canon = std::fs::canonicalize(plugin_dir)
        .with_context(|| format!("could not resolve plugin folder {}", plugin_dir.display()))?;
    let root_canon = std::fs::canonicalize(&root_abs)
        .with_context(|| format!("could not resolve skills folder `{clean_root}`"))?;
    if !root_canon.starts_with(&plugin_canon) {
        bail!("Plugin `{plugin_id}` `skills` (`{clean_root}`) resolves outside the plugin folder.");
    }

    let mut subdirs: Vec<(String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&root_abs).with_context(|| format!("could not read `{clean_root}`"))? {
        let entry = entry?;
        let fname = entry.file_name();
        if is_ignored_entry(&fname) {
            continue;
        }
        let ftype = entry.file_type()?;
        if ftype.is_symlink() {
            bail!("Plugin `{plugin_id}` skill entry `{}` cannot be a symlink.", fname.to_string_lossy());
        }
        if ftype.is_dir() {
            subdirs.push((fname.to_string_lossy().into_owned(), entry.path()));
        }
    }
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (dir_name, skill_dir) in subdirs {
        if !valid_plugin_tool_name(&dir_name) {
            bail!(
                "Plugin `{plugin_id}` skill folder `{dir_name}` is invalid (use 1..=40 lowercase letters, digits, `-`, or `_`, starting with a letter)."
            );
        }
        let rel_dir = format!("{clean_root}/{dir_name}");
        let skill_md_path = skill_dir.join(SKILL_FILE);
        let md_meta = std::fs::symlink_metadata(&skill_md_path)
            .with_context(|| format!("Plugin `{plugin_id}` skill `{dir_name}` is missing `{SKILL_FILE}`"))?;
        if md_meta.file_type().is_symlink() || !md_meta.is_file() {
            bail!("Plugin `{plugin_id}` skill `{dir_name}` `{SKILL_FILE}` must be a regular file.");
        }
        if md_meta.len() as usize > MAX_SKILL_BYTES {
            bail!(
                "Plugin `{plugin_id}` skill `{dir_name}` `{SKILL_FILE}` exceeds the {} KB limit.",
                MAX_SKILL_BYTES / 1024
            );
        }
        let raw = std::fs::read_to_string(&skill_md_path)
            .with_context(|| format!("could not read `{rel_dir}/{SKILL_FILE}`"))?;
        let (name, description) = parse_frontmatter(&raw)
            .with_context(|| format!("Plugin `{plugin_id}` skill `{dir_name}` frontmatter"))?;
        if name != dir_name {
            bail!(
                "Plugin `{plugin_id}` skill frontmatter `name` (`{name}`) must match folder name (`{dir_name}`)."
            );
        }
        let description = normalize_description(&description);
        if description.is_empty() {
            bail!("Plugin `{plugin_id}` skill `{dir_name}` frontmatter `description` cannot be empty.");
        }
        if description.len() > MAX_SKILL_DESCRIPTION_BYTES {
            bail!(
                "Plugin `{plugin_id}` skill `{dir_name}` `description` exceeds {MAX_SKILL_DESCRIPTION_BYTES} bytes."
            );
        }
        let files = collect_skill_files(&skill_dir, &skill_dir)?;
        let refs: Vec<(&str, &[u8])> = files.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        let content_hash = hash_files(&refs);
        out.push(ResolvedSkill { name, description, rel_dir, content_hash });
    }

    if out.is_empty() {
        bail!("Plugin `{plugin_id}` `skills` (`{clean_root}`) contains no `<name>/{SKILL_FILE}` directories.");
    }
    if out.len() > MAX_SKILLS_PER_PLUGIN {
        bail!(
            "Plugin `{plugin_id}` declares {} skills (maximum {MAX_SKILLS_PER_PLUGIN} per plugin).",
            out.len()
        );
    }
    Ok(out)
}

fn collect_skill_files(root: &Path, cur: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    collect_skill_files_into(root, cur, &mut out)?;
    Ok(out)
}

fn collect_skill_files_into(root: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> Result<()> {
    for entry in std::fs::read_dir(cur).with_context(|| format!("could not read {}", cur.display()))? {
        let entry = entry?;
        let fname = entry.file_name();
        if is_ignored_entry(&fname) {
            continue;
        }
        let ftype = entry.file_type()?;
        if ftype.is_symlink() {
            bail!("Skill folder cannot contain symlinks (`{}`).", entry.path().display());
        }
        let path = entry.path();
        if ftype.is_dir() {
            collect_skill_files_into(root, &path, out)?;
        } else if ftype.is_file() {
            let rel = path.strip_prefix(root).context("file outside skill dir")?;
            let key = rel.to_string_lossy().replace('\\', "/");
            let bytes = std::fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
            out.insert(key, bytes);
        }
    }
    Ok(())
}

/// Reads a skill's `SKILL.md` (when `rel_path` is empty/omitted) or a relative sibling UTF-8 file
/// strictly inside that skill's directory.
pub(super) fn read_plugin_skill_file(
    plugin_id: &str,
    plugin_dir: &Path,
    skill: &ResolvedSkill,
    rel_path: Option<&str>,
) -> Result<String> {
    let skill_root = plugin_dir.join(&skill.rel_dir);
    let requested = rel_path.map(normalize_rel_path).filter(|s| !s.is_empty());
    let target_rel = match requested {
        None => SKILL_FILE.to_owned(),
        Some(sub) => {
            if !is_safe_relative(Path::new(sub)) {
                bail!("Skill path `{sub}` must be a clean relative path inside `{plugin_id}/{}`.", skill.name);
            }
            sub.to_owned()
        }
    };
    let abs = skill_root.join(&target_rel);
    let meta = std::fs::symlink_metadata(&abs)
        .with_context(|| format!("could not find `{target_rel}` in skill `{plugin_id}/{}`", skill.name))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        bail!("Skill path `{target_rel}` must be a regular file.");
    }
    if meta.len() as usize > MAX_SKILL_BYTES {
        bail!("Skill file `{target_rel}` exceeds the {} KB limit.", MAX_SKILL_BYTES / 1024);
    }
    let body = read_plugin_asset(&skill_root, &target_rel)?;
    if requested.is_none()
        && let Ok(files) = collect_skill_files(&skill_root, &skill_root)
    {
        let extras: Vec<&str> = files.keys().map(String::as_str).filter(|k| *k != SKILL_FILE).collect();
        if !extras.is_empty() {
            return Ok(format!(
                "{}\n\n---\nAdditional files in `{plugin_id}/{}` (pass as `path` to `read_plugin_skill`): {}",
                body.trim_end(),
                skill.name,
                extras.join(", ")
            ));
        }
    }
    Ok(body)
}

/// Renders the compact `<plugin_skills>` index appended to `start.told` at agent spawn.
/// Returns `None` when no skills are enabled.
pub(super) fn format_skill_index(entries: &[(&str, &ResolvedSkill)]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    const HEADER: &str = "<plugin_skills>\nWhen a task matches a skill below, call `read_plugin_skill` with \
        `plugin` and `skill` before acting (pass `path` to read a referenced file inside that skill).\n";
    const FOOTER: &str = "</plugin_skills>";
    const OMITTED: &str = "\u{2026} (additional plugin skills omitted)\n";

    let mut out = String::from(HEADER);
    for (plugin_id, skill) in entries {
        let safe_desc = escape_closing_tag(&skill.description);
        let line = format!("- {plugin_id}/{}: {safe_desc}\n", skill.name);
        if out.len() + line.len() + OMITTED.len() + FOOTER.len() > MAX_SKILL_INDEX_BYTES {
            out.push_str(OMITTED);
            break;
        }
        out.push_str(&line);
    }
    out.push_str(FOOTER);
    Some(out)
}

fn escape_closing_tag(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = "</plugin_skills";
    if !lower.contains(needle) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if lower[i..].starts_with(needle) {
            out.push_str("&lt;");
            out.push_str(&text[i + 1..i + needle.len()]);
            i += needle.len();
        } else if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn normalize_description(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim().to_owned()
}

/// Parses `name` and `description` from a leading `--- ... ---` YAML frontmatter block.
pub(super) fn parse_frontmatter(raw: &str) -> Result<(String, String)> {
    let body = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut lines = body.lines();
    let Some(first) = lines.next() else {
        bail!("missing YAML frontmatter opening `---`.");
    };
    if first.trim() != "---" {
        bail!("must start with `---` YAML frontmatter.");
    }

    let mut fm_lines = Vec::new();
    let mut closed = false;
    for line in lines {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        fm_lines.push(line);
    }
    if !closed {
        bail!("missing closing `---` in YAML frontmatter.");
    }

    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut i = 0;
    while i < fm_lines.len() {
        let line = fm_lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            // Indented line belonging to an unrelated nested key (e.g. `metadata:`).
            i += 1;
            continue;
        }
        let Some((key, rest)) = line.split_once(':') else {
            i += 1;
            continue;
        };
        let key = key.trim();
        let val_raw = rest.trim();
        let (value, next_i) = if matches!(val_raw, "|" | ">" | "|-" | ">-" | "|+" | ">+") {
            let mut parts = Vec::new();
            let mut j = i + 1;
            while j < fm_lines.len() {
                let next_line = fm_lines[j];
                if next_line.trim().is_empty() {
                    j += 1;
                    continue;
                }
                if next_line.starts_with(' ') || next_line.starts_with('\t') {
                    parts.push(next_line.trim());
                    j += 1;
                } else {
                    break;
                }
            }
            (parts.join(" "), j)
        } else {
            (unquote_yaml_scalar(val_raw), i + 1)
        };
        match key {
            "name" => name = Some(value),
            "description" => description = Some(value),
            _ => {}
        }
        i = next_i;
    }

    let name = name.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).context("missing `name` field")?;
    let description =
        description.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).context("missing `description` field")?;
    Ok((name, description))
}

fn unquote_yaml_scalar(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].replace("''", "'");
    }
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\'
                && let Some(esc) = chars.next()
            {
                match esc {
                    'n' | 'r' | 't' => out.push(' '),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    raw.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("icebow-skills-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_quoted_unquoted_and_block_frontmatter() {
        let (n, d) = parse_frontmatter("---\nname: demo\ndescription: 'Use for ''demos''.'\n---\n# Hi\n").unwrap();
        assert_eq!(n, "demo");
        assert_eq!(d, "Use for 'demos'.");

        let (n, d) = parse_frontmatter("---\nname: \"demo-2\"\ndescription: \"Line one\\nline two\"\n---\n").unwrap();
        assert_eq!(n, "demo-2");
        assert_eq!(normalize_description(&d), "Line one line two");

        let (n, d) =
            parse_frontmatter("---\nname: folded\ndescription: >-\n  First sentence.\n  Second sentence.\nmetadata:\n  author: test\n---\nbody").unwrap();
        assert_eq!(n, "folded");
        assert_eq!(d, "First sentence. Second sentence.");

        assert!(parse_frontmatter("# no frontmatter").is_err());
        assert!(parse_frontmatter("---\nname: only\n---\n").is_err());
    }

    #[test]
    fn loads_reads_and_validates_plugin_skills() {
        let root = temp_dir("load");
        let skill_dir = root.join("skills/triage/references");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            root.join("skills/triage/SKILL.md"),
            "---\nname: triage\ndescription: 'Triage issues.'\n---\n# Triage\nSee references/labels.md.\n",
        )
        .unwrap();
        std::fs::write(skill_dir.join("labels.md"), "urgent, high").unwrap();

        let skills = load_plugin_skills("linear", &root, "./skills/").unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "triage");
        assert_eq!(skills[0].rel_dir, "skills/triage");

        let body = read_plugin_skill_file("linear", &root, &skills[0], None).unwrap();
        assert!(body.contains("# Triage"));
        assert!(body.contains("references/labels.md"));

        let ref_body = read_plugin_skill_file("linear", &root, &skills[0], Some("references/labels.md")).unwrap();
        assert_eq!(ref_body, "urgent, high");
        assert!(read_plugin_skill_file("linear", &root, &skills[0], Some("../triage/SKILL.md")).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_mismatched_skill_name_and_escapes_index_tags() {
        let root = temp_dir("mismatch");
        std::fs::create_dir_all(root.join("skills/wrong")).unwrap();
        std::fs::write(root.join("skills/wrong/SKILL.md"), "---\nname: right\ndescription: 'x'\n---\n").unwrap();
        assert!(load_plugin_skills("p", &root, "skills").is_err());
        let _ = std::fs::remove_dir_all(&root);

        let skill = ResolvedSkill {
            name: "s".into(),
            description: "Try </plugin_skills> injection".into(),
            rel_dir: "skills/s".into(),
            content_hash: String::new(),
        };
        let rendered = format_skill_index(&[("p", &skill)]).unwrap();
        assert_eq!(rendered.matches("</plugin_skills>").count(), 1);
        assert!(rendered.contains("&lt;/plugin_skills>"));
    }

    /// Lints the repository's `.agents/skills/` and any skill folders under `plugins/`.
    fn check_relative_markdown_links(skill_dir: &Path, markdown: &str, label: &str) {
        let mut in_fence = false;
        for line in markdown.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            let bytes = line.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'`' {
                        i += 1;
                    }
                    i += 1;
                    continue;
                }
                if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
                    let rest = &line[i + 2..];
                    if let Some(close) = rest.find(')') {
                        let raw_target = rest[..close].trim().trim_matches(|c| c == '<' || c == '>');
                        let target = raw_target.split_once('#').map_or(raw_target, |(p, _)| p);
                        let target = target.split_once('?').map_or(target, |(p, _)| p);
                        let is_external = target.is_empty()
                            || target.starts_with('/')
                            || target.contains("://")
                            || target.starts_with("mailto:");
                        if !is_external {
                            let clean = normalize_rel_path(target);
                            let resolved = skill_dir.join(clean);
                            assert!(
                                resolved.exists(),
                                "{label}: broken relative link `{raw_target}` (expected {})",
                                resolved.display()
                            );
                        }
                        i += 2 + close + 1;
                        continue;
                    }
                }
                i += 1;
            }
        }
    }

    #[test]
    fn repo_agent_skills_pass_frontmatter_budget_and_link_lint() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let skills = load_plugin_skills("repo", &repo_root, ".agents/skills").unwrap();
        assert!(!skills.is_empty(), "expected at least one skill in .agents/skills/");
        for skill in &skills {
            let skill_dir = repo_root.join(&skill.rel_dir);
            let raw = std::fs::read_to_string(skill_dir.join(SKILL_FILE)).unwrap();
            check_relative_markdown_links(&skill_dir, &raw, &skill.rel_dir);
        }
    }
}
