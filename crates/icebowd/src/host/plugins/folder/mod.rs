//! The folder a plugin comes in: its files, read without leaving it, and whether they are the same as
//! before; the skills it holds; and where it is put together before it is installed.

pub(super) mod skills;
pub(super) mod staging;

use std::{
    collections::BTreeMap,
    path::{Component, Path},
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

/// Reads a UTF-8 sibling asset strictly inside `plugin_dir`, rejecting parent traversals and
/// symlink escapes outside `plugin_dir`.
pub(in crate::host::plugins) fn read_plugin_asset(plugin_dir: &Path, rel: &str) -> Result<String> {
    let rel_path = Path::new(rel);
    if !is_safe_relative(rel_path) {
        bail!("Asset path `{rel}` must be a relative path inside the plugin folder.");
    }
    let root = std::fs::canonicalize(plugin_dir)
        .with_context(|| format!("could not resolve plugin folder {}", plugin_dir.display()))?;
    let target =
        std::fs::canonicalize(plugin_dir.join(rel_path)).with_context(|| format!("could not find asset `{rel}`"))?;
    if !target.starts_with(&root) {
        bail!("Asset `{rel}` resolves outside the plugin folder.");
    }
    std::fs::read_to_string(&target).with_context(|| format!("could not read `{}`", target.display()))
}

/// Computes a deterministic SHA-256 hex digest over `(relative_path, content)` pairs.
pub(in crate::host::plugins) fn hash_files(files: &[(&str, &[u8])]) -> String {
    let mut sorted: BTreeMap<String, &[u8]> = BTreeMap::new();
    for (rel, bytes) in files {
        sorted.insert(rel.replace('\\', "/"), *bytes);
    }
    let mut hasher = Sha256::new();
    for (rel, bytes) in sorted {
        hasher.update((rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    hex_lower(&hasher.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(in crate::host::plugins) fn is_safe_relative(path: &Path) -> bool {
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(part) if part != ".git" => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}
