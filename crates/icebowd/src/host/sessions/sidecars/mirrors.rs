//! Copies of a session's repositories for its sidecar on another computer, packed here and unpacked
//! there.

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::Result;
use icebow_proto::{Call, HostId, MissedMirror, SessionId, SidecarMirror};
use serde_json::{Value, json};

use super::{super::Sessions, local::repo_branch_base};
use crate::{attached, files, store::Kept};

const MIRROR_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_MIRROR_REPOS: usize = 4;

fn missed_one(name: &str, why: &str) -> MissedMirror {
    MissedMirror { name: name.to_owned(), why: why.to_owned() }
}

impl Sessions {
    pub(super) fn canonical_repo_key_from_remote(remote: &icebow_proto::ForgeRemote) -> Option<String> {
        let lowered = remote.repo.trim().trim_matches('/').to_ascii_lowercase();
        let repo = lowered.strip_suffix(".git").unwrap_or(&lowered).trim_end_matches('/');
        if repo.is_empty() {
            return None;
        }
        let raw_host = remote.host.trim();
        let host = if !raw_host.is_empty() {
            raw_host.to_ascii_lowercase()
        } else {
            match remote.kind {
                icebow_proto::ForgeKind::GitHub => "github.com".to_owned(),
                icebow_proto::ForgeKind::GitLab => "gitlab.com".to_owned(),
                icebow_proto::ForgeKind::Bitbucket => "bitbucket.org".to_owned(),
                icebow_proto::ForgeKind::Codeberg => "codeberg.org".to_owned(),
                icebow_proto::ForgeKind::Gitea | icebow_proto::ForgeKind::Plugin | icebow_proto::ForgeKind::Unknown => {
                    return None;
                }
            }
        };
        Some(format!("{host}/{repo}"))
    }

    fn matching_local_repo_for_key(&self, repo_key: &str) -> Option<PathBuf> {
        let want = repo_key.trim();
        if want.is_empty() {
            return None;
        }
        let projects = self.store().projects().ok()?;
        projects
            .into_iter()
            .find(|p| p.canonical_repo_key().as_deref().is_some_and(|k| k.eq_ignore_ascii_case(want)))
            .map(|p| PathBuf::from(p.path))
            .filter(|p| files::is_repository(p))
    }

    /// The mirror worktrees `child` already works in. Each is named after the `SidecarMirror` it
    /// was unpacked from.
    pub(super) fn sidecar_mirrors(&self, child: &SessionId) -> Vec<Kept> {
        let root = files::bundle::sidecar_mirrors_root(self.shared.home());
        let mut places = self.store().places(child).unwrap_or_default();
        places.retain(|place| place.path.starts_with(&root));
        places
    }

    /// Unpacks or refreshes ephemeral read-only mirror worktrees for `mirrors` uploaded from a
    /// parent host. Always deletes temporary uploaded bundle/patch files after unpacking.
    /// Returns the mirrored places, what the sidecar is told of all of them, and those there is no
    /// current copy of.
    pub(super) fn apply_remote_mirrors(
        &self,
        remote_parent: &SessionId,
        existing_child: Option<&SessionId>,
        mirrors: &[SidecarMirror],
    ) -> (Vec<Kept>, Vec<String>, Vec<MissedMirror>) {
        if mirrors.is_empty() {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let home = self.shared.home();
        let mut existing_mirrors = existing_child.map(|id| self.sidecar_mirrors(id)).unwrap_or_default();

        let mut kept = Vec::new();
        let mut notes = Vec::new();
        let mut missed = Vec::new();
        for mirror in mirrors {
            let label = if mirror.name.is_empty() { "repo" } else { mirror.name.as_str() };
            let bundle_path = match (&mirror.bundle_id, &mirror.bundle_name) {
                (Some(id), Some(name)) => attached::kept_file(home, id, name),
                _ => None,
            };
            let patch_path = match (&mirror.patch_id, &mirror.patch_name) {
                (Some(id), Some(name)) => attached::kept_file(home, id, name),
                _ => None,
            };

            let base_repo = self.matching_local_repo_for_key(&mirror.repo_key);
            // Taken out once matched: older hosts may send two repositories under one name.
            let mirror_dir = match existing_mirrors.iter().position(|existing| existing.name == label) {
                Some(at) => existing_mirrors.remove(at).path,
                None => files::bundle::allocate_sidecar_mirror_path(home, &remote_parent.0, &mirror.name),
            };

            let unpacked = files::bundle::unpack_sidecar_mirror(
                &mirror_dir,
                base_repo.as_deref(),
                bundle_path.as_deref(),
                patch_path.as_deref(),
                &mirror.head,
            );

            // Best-effort cleanup of uploaded temporary bundle/patch files.
            if let Some(ref p) = bundle_path {
                let _ = std::fs::remove_file(p);
                if let Some(parent) = p.parent() {
                    let _ = std::fs::remove_dir(parent);
                }
            }
            if let Some(ref p) = patch_path {
                let _ = std::fs::remove_file(p);
                if let Some(parent) = p.parent() {
                    let _ = std::fs::remove_dir(parent);
                }
            }

            match unpacked {
                Ok(dir) => {
                    let short = |commit: &str| commit.chars().take(10).collect::<String>();
                    let short_head = short(&mirror.head);
                    let base_hint = mirror
                        .base
                        .as_deref()
                        .map(short)
                        .map(|base| format!(", base {base} — run `git diff {base}` to inspect all session changes"))
                        .unwrap_or_default();
                    notes.push(format!(
                        "Mirrored parent workspace \"{label}\" at {} (HEAD {short_head}{base_hint}).",
                        dir.display()
                    ));
                    kept.push(Kept {
                        position: kept.len() as u32,
                        name: label.to_owned(),
                        path: dir,
                        before: String::new(),
                        after: None,
                        shown: None,
                        files: 0,
                    });
                }
                Err(why) => {
                    crate::host_log!(
                        "could not unpack sidecar mirror for {} ({}): {why:#}",
                        mirror.name,
                        remote_parent.0
                    );
                    let one = MissedMirror { name: label.to_owned(), why: "its copy could not be unpacked".to_owned() };
                    notes.push(files::bundle::told_missed(&one));
                    missed.push(one);
                }
            }
        }
        (kept, notes, missed)
    }

    /// `context` with what the sidecar has no current copy of said first.
    pub(super) fn context_with_missed(missed: &[MissedMirror], context: Option<String>) -> Option<String> {
        let parts: Vec<String> = missed.iter().map(files::bundle::told_missed).chain(context).collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// Answers `Call::SidecarMirrorBase` on the remote peer: reports matching local repositories,
    /// any existing mirror worktree HEAD for `child`, and known commit SHAs (`have`) so the parent
    /// host can produce tiny incremental git bundles.
    pub(in crate::host) fn sidecar_mirror_base(
        &self,
        _parent: &SessionId,
        child: Option<&SessionId>,
        repos: &[String],
        names: &[String],
    ) -> Result<Value> {
        let projects = self.store().projects().unwrap_or_default();
        let existing_mirrors = child.map(|id| self.sidecar_mirrors(id)).unwrap_or_default();

        let mut results = Vec::new();
        for (idx, repo_key) in repos.iter().enumerate() {
            let mut have: Vec<String> = Vec::new();
            let mut mirror_head: Option<String> = None;

            let existing = names.get(idx).and_then(|name| existing_mirrors.iter().find(|m| &m.name == name));
            if let Some(mirror) = existing {
                let tips = files::bundle::collect_repo_have_tips(&mirror.path);
                mirror_head = tips.first().cloned();
                for sha in tips {
                    if !have.contains(&sha) {
                        have.push(sha);
                    }
                }
            }

            let local_repo = (!repo_key.trim().is_empty())
                .then(|| {
                    projects
                        .iter()
                        .find(|p| p.canonical_repo_key().as_deref().is_some_and(|k| k.eq_ignore_ascii_case(repo_key)))
                        .map(|p| PathBuf::from(&p.path))
                })
                .flatten();
            let has_local = local_repo.as_deref().is_some_and(files::is_repository);
            if let Some(ref local) = local_repo
                && files::is_repository(local)
            {
                for sha in files::bundle::collect_repo_have_tips(local) {
                    if !have.contains(&sha) {
                        have.push(sha);
                    }
                }
            }

            results.push(json!({
                "repo_key": repo_key,
                "has_local": has_local,
                "mirror_head": mirror_head,
                "have": have,
            }));
        }
        Ok(json!({ "repos": results }))
    }

    /// Probes the peer for known commit SHAs, packs minimal incremental git bundles + uncommitted
    /// patches for the parent session's git folders, and uploads them to the peer. Never fails a
    /// `@provider` consult — any error or unsupported older peer gracefully falls back to Layer 1+2.
    /// Also returns a line for each repository the sidecar has no current copy of, to be told it.
    pub(super) async fn prepare_remote_mirrors(
        self: &Arc<Self>,
        parent: &SessionId,
        folders: &[PathBuf],
        peer_id: &HostId,
        own_name: &str,
        existing_child: Option<&SessionId>,
        diff_unchanged: bool,
    ) -> (Vec<SidecarMirror>, Vec<MissedMirror>) {
        let projects = self.store().projects().unwrap_or_default();
        let mut repo_targets: Vec<(PathBuf, String, String)> = Vec::new();
        for folder in folders {
            if !files::is_repository(folder) {
                continue;
            }
            let path_str = folder.to_string_lossy();
            let repo_key = projects
                .iter()
                .find(|p| p.path == path_str.as_ref())
                .and_then(|p| p.canonical_repo_key())
                .or_else(|| self.forge.detect_remote(folder).and_then(|r| Self::canonical_repo_key_from_remote(&r)))
                .unwrap_or_default();
            let name =
                folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".to_owned());
            repo_targets.push((folder.clone(), repo_key, name));
            if repo_targets.len() >= MAX_MIRROR_REPOS {
                break;
            }
        }
        if repo_targets.is_empty() {
            return (Vec::new(), Vec::new());
        }

        let home = self.shared.home().to_path_buf();
        let repo_keys: Vec<String> = repo_targets.iter().map(|(_, k, _)| k.clone()).collect();
        // Named before any repository is skipped below, so a repository keeps its name whichever
        // of the others are sent with it.
        let folder_names: Vec<String> = repo_targets.iter().map(|(_, _, n)| n.clone()).collect();
        let names = files::bundle::distinct_mirror_names(&folder_names);
        for (target, name) in repo_targets.iter_mut().zip(&names) {
            target.2.clone_from(name);
        }
        let probe = crate::vouch::ask_timeout(
            &home,
            peer_id,
            own_name.to_owned(),
            Call::SidecarMirrorBase { parent: parent.clone(), child: existing_child.cloned(), repos: repo_keys, names },
            MIRROR_PROBE_TIMEOUT,
        )
        .await;
        let Ok(probe_val) = probe else {
            // Peer may be an older Icebow version without mirror support; gracefully degrade.
            let asked = if existing_child.is_some() { repo_targets.as_slice() } else { &[] };
            let unsaid = "this computer did not say which copies it has";
            return (Vec::new(), asked.iter().map(|(_, _, name)| missed_one(name, unsaid)).collect());
        };
        let peer_infos = probe_val["repos"].as_array().cloned().unwrap_or_default();

        let peer_door = icebow_client::Host::Linked {
            home: icebow_link::other(&home, peer_id),
            code: None,
            name: own_name.to_owned(),
        };
        let stage_root = files::bundle::allocate_mirror_stage(&home, &parent.0);

        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            let mut missed = Vec::new();
            for (idx, (folder, repo_key, name)) in repo_targets.into_iter().enumerate() {
                let peer_info = peer_infos.get(idx);
                let mirror_head = peer_info.and_then(|v| v["mirror_head"].as_str()).map(str::to_owned);
                let have: Vec<String> = peer_info
                    .and_then(|v| v["have"].as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default();

                let current_head = match files::git_output(&folder, &["rev-parse", "--verify", "HEAD"]) {
                    Some(h) => h,
                    None => {
                        missed.push(missed_one(&name, "it has no commit yet"));
                        continue;
                    }
                };
                // Skip uploading when the follow-up turn's diff & HEAD are already synced in the mirror.
                if diff_unchanged && mirror_head.as_deref() == Some(current_head.as_str()) {
                    continue;
                }

                let stage = stage_root.join(format!("r{idx}"));
                let packed = match files::bundle::pack_incremental(
                    &folder,
                    &stage,
                    &have,
                    files::bundle::MAX_MIRROR_BUNDLE_BYTES,
                ) {
                    Ok(p) if !p.skipped_too_large => p,
                    Ok(_) => {
                        let _ = std::fs::remove_dir_all(&stage);
                        missed.push(missed_one(&name, "it is too large to copy"));
                        continue;
                    }
                    Err(why) => {
                        crate::host_log!("sidecar mirror pack skipped for {}: {why:#}", folder.display());
                        let _ = std::fs::remove_dir_all(&stage);
                        missed.push(missed_one(&name, "it could not be packed"));
                        continue;
                    }
                };

                let mut to_upload: Vec<PathBuf> = Vec::new();
                let has_bundle = if let Some(ref b) = packed.bundle {
                    to_upload.push(b.clone());
                    true
                } else {
                    false
                };
                let has_patch = if let Some(ref p) = packed.patch {
                    to_upload.push(p.clone());
                    true
                } else {
                    false
                };

                let uploaded = if to_upload.is_empty() {
                    Ok(Vec::new())
                } else {
                    icebow_client::attach_ids(&peer_door, &to_upload).map_err(anyhow::Error::msg)
                };
                let _ = std::fs::remove_dir_all(&stage);
                let uploaded = match uploaded {
                    Ok(u) => u,
                    Err(why) => {
                        crate::host_log!("sidecar mirror upload failed for {}: {why:#}", folder.display());
                        missed.push(missed_one(&name, "it could not be sent"));
                        continue;
                    }
                };

                let mut cursor = 0usize;
                let (bundle_id, bundle_name) = if has_bundle {
                    let pair = uploaded.get(cursor).cloned();
                    cursor += 1;
                    match pair {
                        Some((id, fname)) => (Some(id), Some(fname)),
                        None => {
                            missed.push(missed_one(&name, "it could not be sent"));
                            continue;
                        }
                    }
                } else {
                    (None, None)
                };
                let (patch_id, patch_name) = if has_patch {
                    match uploaded.get(cursor).cloned() {
                        Some((id, fname)) => (Some(id), Some(fname)),
                        None => {
                            missed.push(missed_one(&name, "it could not be sent"));
                            continue;
                        }
                    }
                } else {
                    (None, None)
                };

                let base = repo_branch_base(&folder);
                out.push(SidecarMirror {
                    repo_key,
                    name,
                    head: packed.head,
                    base,
                    bundle_id,
                    bundle_name,
                    patch_id,
                    patch_name,
                });
            }
            let _ = std::fs::remove_dir_all(&stage_root);
            (out, missed)
        })
        .await
        .unwrap_or_default()
    }
}
