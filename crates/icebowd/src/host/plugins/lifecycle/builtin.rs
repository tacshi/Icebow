//! First-party built-in plugins bundled inside `icebowd` from the repository's `plugins/` folder.
//!
//! Embedded at compile time so desktop apps, packaged binaries, and `icebowd` worktrees all expose
//! the same catalog without runtime filesystem path assumptions.

use std::{path::Path, sync::OnceLock};

use anyhow::{Context, Result, bail};
use icebow_proto::{BuiltInPlugin, PluginAuthSpec};

use super::super::{
    folder::hash_files,
    manifest::{MANIFEST_FILE, PluginManifest},
};

struct BundledPlugin {
    id: &'static str,
    /// Seeded once on a fresh host (disabled by default); users can delete it and reinstall later.
    /// Non-seeded built-ins stay in the catalog and install on demand.
    seeded: bool,
    files: &'static [(&'static str, &'static str)],
}

macro_rules! bundled_file {
    ($plugin:literal, $rel:literal) => {
        ($rel, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/", $plugin, "/", $rel)))
    };
}

/// The host conversation every built-in `server.mjs` imports as `./sdk.mjs`. The repository keeps one
/// copy, outside the plugins' own folders, and each installed plugin gets its own: the sandbox lets
/// a plugin read no other folder.
const SDK: (&str, &str) = ("sdk.mjs", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/sdk.mjs")));

const BUNDLED_PLUGINS: &[BundledPlugin] = &[
    BundledPlugin {
        id: "linear",
        seeded: false,
        files: &[
            bundled_file!("linear", "icebow-plugin.json"),
            bundled_file!("linear", "server.mjs"),
            SDK,
            bundled_file!("linear", "ui/board.html"),
        ],
    },
    BundledPlugin {
        id: "notion",
        seeded: false,
        files: &[bundled_file!("notion", "icebow-plugin.json"), bundled_file!("notion", "server.mjs"), SDK],
    },
    BundledPlugin {
        id: "figma",
        seeded: false,
        files: &[bundled_file!("figma", "icebow-plugin.json"), bundled_file!("figma", "server.mjs"), SDK],
    },
    BundledPlugin {
        id: "slack",
        seeded: false,
        files: &[bundled_file!("slack", "icebow-plugin.json"), bundled_file!("slack", "server.mjs"), SDK],
    },
    BundledPlugin {
        id: "discord",
        seeded: false,
        files: &[bundled_file!("discord", "icebow-plugin.json"), bundled_file!("discord", "server.mjs"), SDK],
    },
    BundledPlugin {
        id: "atlassian",
        seeded: false,
        files: &[bundled_file!("atlassian", "icebow-plugin.json"), bundled_file!("atlassian", "server.mjs"), SDK],
    },
    BundledPlugin {
        id: "azure-devops",
        seeded: false,
        files: &[bundled_file!("azure-devops", "icebow-plugin.json"), bundled_file!("azure-devops", "server.mjs"), SDK],
    },
    BundledPlugin {
        id: "preview-tunnel",
        seeded: true,
        files: &[
            bundled_file!("preview-tunnel", "icebow-plugin.json"),
            bundled_file!("preview-tunnel", "server.mjs"),
            SDK,
            bundled_file!("preview-tunnel", "ui/panel.html"),
        ],
    },
    BundledPlugin {
        id: "mobile-ota",
        seeded: false,
        files: &[
            bundled_file!("mobile-ota", "icebow-plugin.json"),
            bundled_file!("mobile-ota", "server.mjs"),
            SDK,
            bundled_file!("mobile-ota", "projects.mjs"),
            bundled_file!("mobile-ota", "inspect.mjs"),
            bundled_file!("mobile-ota", "named-tunnel.mjs"),
            bundled_file!("mobile-ota", "tunnels.mjs"),
            bundled_file!("mobile-ota", "ui/panel.html"),
            bundled_file!("mobile-ota", "skills/release/SKILL.md"),
        ],
    },
    BundledPlugin {
        id: "soniox",
        seeded: false,
        files: &[bundled_file!("soniox", "icebow-plugin.json"), bundled_file!("soniox", "server.mjs"), SDK],
    },
    BundledPlugin {
        id: "speech-server",
        seeded: false,
        files: &[
            bundled_file!("speech-server", "icebow-plugin.json"),
            bundled_file!("speech-server", "server.mjs"),
            SDK,
        ],
    },
    BundledPlugin { id: "tv-remote", seeded: false, files: &[bundled_file!("tv-remote", "icebow-plugin.json")] },
];

/// The skills in the folder `skills` of a plugin's `files`, each of which is a folder itself.
fn skills_in(skills: &str, files: &[(&str, &str)]) -> Vec<String> {
    let skill = |path: &str| {
        let name = path.strip_prefix(skills)?.strip_prefix('/')?.strip_suffix("/SKILL.md")?;
        (!name.contains('/')).then(|| name.to_owned())
    };
    files.iter().filter_map(|(path, _)| skill(path)).collect()
}

fn manifest_to_catalog_entry(manifest: PluginManifest, files: &[(&str, &str)]) -> BuiltInPlugin {
    let skills = manifest.skills.as_deref().map(|rel| skills_in(rel, files)).unwrap_or_default();
    let connectors = manifest.declared_auth_specs().into_iter().map(|a| connector_label(&a)).collect();
    BuiltInPlugin {
        icon: manifest.shown_icon(),
        id: manifest.id,
        name: manifest.name,
        version: manifest.version,
        description: manifest.description,
        tier: manifest.tier,
        commands: manifest.commands.into_iter().map(|c| c.name).collect(),
        skills,
        sources: manifest.sources.into_iter().map(|s| s.prefix).collect(),
        canvases: manifest.canvases.into_iter().map(|c| c.id).collect(),
        tools: manifest.tools.into_iter().map(|t| t.name).collect(),
        schedules: manifest.schedules.into_iter().map(|s| s.id).collect(),
        secrets: manifest.secrets.into_iter().map(|s| s.key).collect(),
        connectors,
        platforms: manifest.platforms,
    }
}

fn connector_label(auth: &PluginAuthSpec) -> String {
    if auth.label.is_empty() { auth.provider.clone() } else { auth.label.clone() }
}

/// Returns the catalog of all first-party plugins bundled into `icebowd`.
pub(crate) fn catalog() -> Vec<BuiltInPlugin> {
    static CATALOG: OnceLock<Vec<BuiltInPlugin>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            BUNDLED_PLUGINS
                .iter()
                .filter_map(|bundle| {
                    let (_, raw) = bundle.files.iter().find(|(rel, _)| *rel == MANIFEST_FILE)?;
                    let manifest: PluginManifest = serde_json::from_str(raw).ok()?;
                    Some(manifest_to_catalog_entry(manifest, bundle.files))
                })
                .collect()
        })
        .clone()
}

/// Returns all bundled built-in plugin identifiers.
pub(crate) fn all_ids() -> impl Iterator<Item = &'static str> {
    BUNDLED_PLUGINS.iter().map(|b| b.id)
}

/// Returns the essential built-in plugin identifiers seeded once on a fresh host.
pub(crate) fn seeded_ids() -> impl Iterator<Item = &'static str> {
    BUNDLED_PLUGINS.iter().filter(|b| b.seeded).map(|b| b.id)
}

/// Returns whether `id` matches one of Icebow's bundled first-party plugins.
pub(crate) fn is_built_in(id: &str) -> bool {
    let trimmed = id.trim();
    BUNDLED_PLUGINS.iter().any(|b| b.id == trimmed)
}

/// Returns the deterministic SHA-256 content hash of bundled built-in plugin `id`.
pub(crate) fn content_hash(id: &str) -> Option<String> {
    let bundle = BUNDLED_PLUGINS.iter().find(|b| b.id == id.trim())?;
    let files: Vec<(&str, &[u8])> = bundle.files.iter().map(|(rel, text)| (*rel, text.as_bytes())).collect();
    Some(hash_files(&files))
}

/// Returns the manifest version of bundled built-in plugin `id`.
pub(crate) fn version(id: &str) -> Option<String> {
    let bundle = BUNDLED_PLUGINS.iter().find(|b| b.id == id.trim())?;
    let (_, raw) = bundle.files.iter().find(|(rel, _)| *rel == MANIFEST_FILE)?;
    let manifest: PluginManifest = serde_json::from_str(raw).ok()?;
    Some(manifest.version)
}

/// Returns the platforms bundled built-in plugin `id` runs on (empty means all).
pub(crate) fn platforms(id: &str) -> Option<Vec<String>> {
    catalog().into_iter().find(|b| b.id == id.trim()).map(|b| b.platforms)
}

/// Writes the embedded files for built-in plugin `id` into `staging_dir`.
pub(crate) fn stage(id: &str, staging_dir: &Path) -> Result<()> {
    let trimmed = id.trim();
    let Some(bundle) = BUNDLED_PLUGINS.iter().find(|b| b.id == trimmed) else {
        let known = BUNDLED_PLUGINS.iter().map(|b| b.id).collect::<Vec<_>>().join(", ");
        bail!("Unknown built-in plugin `{trimmed}` (available: {known}).");
    };
    std::fs::create_dir_all(staging_dir)
        .with_context(|| format!("could not create staging dir {}", staging_dir.display()))?;
    for (rel, contents) in bundle.files {
        let dst = staging_dir.join(rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("could not create dir {}", parent.display()))?;
        }
        std::fs::write(&dst, contents)
            .with_context(|| format!("could not write built-in plugin file {}", dst.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn collect_relative_files(base: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_relative_files(base, &path, out);
            } else if path.is_file() {
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(rel);
            }
        }
    }

    #[test]
    fn bundled_plugins_cover_repo_plugins_and_validate_cleanly() {
        let repo_plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let mut disk_ids = BTreeSet::new();
        for entry in std::fs::read_dir(&repo_plugins).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() && path.join(MANIFEST_FILE).is_file() {
                disk_ids.insert(entry.file_name().to_string_lossy().into_owned());
            }
        }
        let bundled_ids: BTreeSet<String> = BUNDLED_PLUGINS.iter().map(|b| b.id.to_owned()).collect();
        assert_eq!(bundled_ids, disk_ids, "BUNDLED_PLUGINS must include every plugin in plugins/");

        let list = catalog();
        assert_eq!(list.len(), BUNDLED_PLUGINS.len());
        let seeded: BTreeSet<&str> = seeded_ids().collect();
        assert_eq!(seeded, BTreeSet::from(["preview-tunnel"]));
        let tmp = std::env::temp_dir().join(format!("icebow-builtin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        for bundle in BUNDLED_PLUGINS {
            assert!(is_built_in(bundle.id));
            let mut disk_files = BTreeSet::new();
            collect_relative_files(&repo_plugins.join(bundle.id), &repo_plugins.join(bundle.id), &mut disk_files);
            if disk_files.contains("server.mjs") {
                disk_files.insert(SDK.0.to_owned());
            }
            let bundled_files: BTreeSet<String> = bundle.files.iter().map(|(rel, _)| (*rel).to_owned()).collect();
            assert_eq!(
                bundled_files, disk_files,
                "BUNDLED_PLUGINS files for `{}` must match plugins/{}/",
                bundle.id, bundle.id
            );

            let stage_dir = tmp.join(bundle.id);
            stage(bundle.id, &stage_dir).unwrap();
            let manifest = PluginManifest::load(&stage_dir).unwrap();
            assert_eq!(manifest.id, bundle.id);
            manifest.seed_canvases(&stage_dir).unwrap();
        }

        assert!(!is_built_in("nonexistent"));
        assert!(stage("nonexistent", &tmp.join("nope")).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
