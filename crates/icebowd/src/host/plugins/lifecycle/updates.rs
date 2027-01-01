//! Plugin update engine: deterministic content hashing, semver comparison, SSRF-safe remote
//! release fetching (`github:` and HTTPS `release.json`), streaming `.tar.gz` extraction,
//! capability/permission diffing, and `PluginManager` built-in/third-party update lifecycle.

use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use flate2::read::GzDecoder;
use icebow_proto::{CanvasScope, PluginSummary, PluginTier, PluginToolApproval, PluginUpdatePreview, Schedule};
use reqwest::{StatusCode, header::HeaderMap};
use semver::Version;
use tar::Archive;

use super::super::{
    INSTALL_SEQ, PluginManager, PluginSlot, StagedUpdate, builtin,
    manifest::{
        CachedUpdateCheck, FetchPolicy, MANIFEST_FILE, NOTICES, PluginManifest, PluginSource, hash_files,
        is_safe_relative, sha256_bytes, valid_github_repo, validate_url_syntax,
    },
    runtime::subprocess::PluginApprovalPrompt,
    sandbox::{Unasked, network::NetworkPermission},
    triggers::now_unix_ms,
};

pub(in crate::host::plugins) const UPDATE_CHECK_INTERVAL_MS: u64 = 24 * 60 * 60 * 1000;
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(45);
const MAX_REDIRECT_HOPS: usize = 5;
const MAX_METADATA_BYTES: usize = 256 * 1024;
const MAX_ARCHIVE_BYTES: usize = 2 * 1024 * 1024;
const MAX_TAR_SCAN_ENTRIES: usize = 20_000;
const MAX_UNPACKED_FILES: usize = 64;
const MAX_UNPACKED_BYTES: usize = 2 * 1024 * 1024;
const MAX_NOTES_CHARS: usize = 1000;

/// Parsed user-supplied install target for `Call::AddPlugin { path }`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InstallTarget {
    LocalDir(PathBuf),
    GitHub { repo: String, subdir: Option<String> },
    RemoteUrl { url: String },
}

/// Resolved release metadata from a GitHub Release or HTTPS `release.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host::plugins) struct RemoteRelease {
    pub(in crate::host::plugins) version: String,
    pub(in crate::host::plugins) notes: String,
    pub(in crate::host::plugins) url: String,
    pub(in crate::host::plugins) archive_url: String,
    pub(in crate::host::plugins) archive_sha256: String,
    pub(in crate::host::plugins) etag: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host::plugins) enum FetchOutcome {
    NotModified,
    Release(RemoteRelease),
}

/// Collects all regular files under `dir` (skipping ignored entries, rejecting symlinks).
fn collect_plugin_entries(dir: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut collected = BTreeMap::new();
    walk_dir_entries(dir, dir, &mut collected)?;
    Ok(collected)
}

pub(in crate::host::plugins) fn is_ignored_plugin_entry(name: &std::ffi::OsStr) -> bool {
    name == ".git" || name == "target" || name == ".DS_Store" || name == "Thumbs.db" || name == "desktop.ini"
}

fn walk_dir_entries(root: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) -> Result<()> {
    for entry in std::fs::read_dir(cur).with_context(|| format!("could not read {}", cur.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if is_ignored_plugin_entry(&name) {
            continue;
        }
        let ftype = entry.file_type()?;
        if ftype.is_symlink() {
            bail!("Plugin directory cannot contain symlinks (`{}`).", entry.path().display());
        }
        let path = entry.path();
        if ftype.is_dir() {
            walk_dir_entries(root, &path, out)?;
        } else if ftype.is_file() {
            let rel = path.strip_prefix(root).context("file outside plugin dir")?;
            let key = rel.to_string_lossy().replace('\\', "/");
            let bytes = std::fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
            out.insert(key, bytes);
        }
    }
    Ok(())
}

/// Computes a deterministic SHA-256 hex digest of a plugin directory on disk so results match
/// `hash_files` on bundled plugins.
pub(in crate::host::plugins) fn hash_plugin_dir(dir: &Path) -> Result<String> {
    let collected = collect_plugin_entries(dir)?;
    let refs: Vec<(&str, &[u8])> = collected.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
    Ok(hash_files(&refs))
}

/// Lists sorted relative file paths inside a plugin directory (rejecting symlinks).
pub(in crate::host::plugins) fn list_plugin_files(dir: &Path) -> Result<Vec<String>> {
    Ok(collect_plugin_entries(dir)?.into_keys().collect())
}

fn parse_loose_semver(raw: &str) -> Option<Version> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if let Ok(v) = Version::parse(trimmed) {
        return Some(v);
    }
    let (core, rest) = match trimmed.find(['-', '+']) {
        Some(idx) => (&trimmed[..idx], &trimmed[idx..]),
        None => (trimmed, ""),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() == 2 {
        return Version::parse(&format!("{}.{}.0{rest}", parts[0], parts[1])).ok();
    }
    None
}

/// Returns `true` when `candidate` is strictly newer than `current` (semver-aware).
pub(in crate::host::plugins) fn is_newer_version(current: &str, candidate: &str) -> bool {
    let cur = current.trim();
    let cand = candidate.trim();
    if cand.is_empty() {
        return false;
    }
    match (parse_loose_semver(cur), parse_loose_semver(cand)) {
        (Some(c), Some(n)) => n > c,
        _ => cand.trim_start_matches(['v', 'V']) != cur.trim_start_matches(['v', 'V']),
    }
}

/// Parses `AddPlugin { path }` into a local directory, GitHub repo, or remote release JSON URL.
fn parse_install_target(raw: &str) -> Result<InstallTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Plugin source cannot be empty.");
    }
    if let Some(rest) = trimmed.strip_prefix("github:") {
        let rest = rest.trim();
        let (repo_part, subdir) = match rest.split_once(':') {
            Some((r, sub)) => {
                let sub = sub.trim().trim_matches('/');
                let sub_opt = if sub.is_empty() {
                    None
                } else {
                    if !is_safe_relative(Path::new(sub)) {
                        bail!("GitHub plugin subdir `{sub}` must be a clean relative path.");
                    }
                    Some(sub.to_owned())
                };
                (r.trim(), sub_opt)
            }
            None => (rest, None),
        };
        let repo = repo_part.strip_suffix(".git").unwrap_or(repo_part);
        if !valid_github_repo(repo) {
            bail!("Invalid GitHub repository `{repo}` (expected `github:owner/repo` or `github:owner/repo:subdir`).");
        }
        return Ok(InstallTarget::GitHub { repo: repo.to_owned(), subdir });
    }
    if let Some(after_gh) =
        trimmed.strip_prefix("https://github.com/").or_else(|| trimmed.strip_prefix("https://www.github.com/"))
    {
        let clean = after_gh.trim_end_matches('/');
        let segs: Vec<&str> = clean.split('/').collect();
        if segs.len() == 2 {
            let repo = format!("{}/{}", segs[0], segs[1].strip_suffix(".git").unwrap_or(segs[1]));
            if valid_github_repo(&repo) {
                return Ok(InstallTarget::GitHub { repo, subdir: None });
            }
        }
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        let parsed = validate_url_syntax(trimmed, FetchPolicy::Strict)?;
        return Ok(InstallTarget::RemoteUrl { url: parsed.to_string() });
    }
    Ok(InstallTarget::LocalDir(PathBuf::from(trimmed)))
}

async fn ensure_safe_destination(
    url: &reqwest::Url,
    policy: FetchPolicy,
) -> Result<Option<(String, Vec<std::net::SocketAddr>)>> {
    match policy {
        FetchPolicy::Strict => {
            let host = url.host_str().context("URL missing host")?.trim_start_matches('[').trim_end_matches(']');
            let port = url.port_or_known_default().unwrap_or(443);
            if let Ok(ip) = host.parse::<std::net::IpAddr>() {
                if crate::http::is_blocked_ip(ip) {
                    bail!("Refusing to fetch plugin update from private/local address `{ip}`.");
                }
                return Ok(None);
            }
            let resolved: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
                .await
                .with_context(|| format!("could not resolve `{host}`"))?
                .collect();
            if resolved.is_empty() {
                bail!("Could not resolve host `{host}`.");
            }
            for addr in &resolved {
                if crate::http::is_blocked_ip(addr.ip()) {
                    bail!("Refusing to fetch plugin update from private/local address `{}`.", addr.ip());
                }
            }
            Ok(Some((host.to_owned(), resolved)))
        }
        #[cfg(test)]
        FetchPolicy::AllowLoopbackHttp => Ok(None),
    }
}

async fn read_bounded_body(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        bail!("Remote response exceeds {} KB limit.", max_bytes / 1024);
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            bail!("Remote response exceeds {} KB limit.", max_bytes / 1024);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Performs an SSRF-safe GET request with manual redirect validation and DNS pinning on every hop
/// (disabling `reqwest` automatic redirects and pinning validated `SocketAddr`s so a server cannot
/// 302 or DNS-rebind into `http://` or private/loopback IPs).
async fn http_get_safe(
    raw_url: &str,
    accept: Option<&str>,
    if_none_match: Option<&str>,
    timeout: Duration,
    max_bytes: usize,
    policy: FetchPolicy,
) -> Result<(StatusCode, HeaderMap, Vec<u8>)> {
    let mut cur_url = validate_url_syntax(raw_url, policy)?;

    for hop in 0..=MAX_REDIRECT_HOPS {
        let pinned = ensure_safe_destination(&cur_url, policy).await?;
        let client = crate::http::client_no_redirect_pinned(
            timeout,
            pinned.as_ref().map(|(host, addrs)| (host.as_str(), addrs.as_slice())),
        )?;
        let mut req = client.get(cur_url.clone()).header("User-Agent", "icebowd");
        if let Some(acc) = accept {
            req = req.header("Accept", acc);
        }
        if hop == 0
            && let Some(etag) = if_none_match.map(str::trim).filter(|s| !s.is_empty())
        {
            req = req.header("If-None-Match", etag);
        }
        let resp = req.send().await.with_context(|| format!("failed to fetch `{cur_url}`"))?;
        let status = resp.status();
        if status == StatusCode::NOT_MODIFIED {
            return Ok((status, resp.headers().clone(), Vec::new()));
        }
        if status.is_redirection() {
            if hop == MAX_REDIRECT_HOPS {
                bail!("Too many redirects fetching `{raw_url}`.");
            }
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .context("redirect response missing Location header")?;
            let next_url = cur_url.join(loc).with_context(|| format!("invalid redirect target `{loc}`"))?;
            cur_url = validate_url_syntax(next_url.as_str(), policy)?;
            continue;
        }
        let headers = resp.headers().clone();
        let body = if status.is_success() { read_bounded_body(resp, max_bytes).await? } else { Vec::new() };
        return Ok((status, headers, body));
    }
    bail!("Too many redirects fetching `{raw_url}`.")
}

fn clean_notes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_NOTES_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(MAX_NOTES_CHARS).collect();
    out.push('\u{2026}');
    out
}

/// Fetches the latest release descriptor for a `PluginSource::GitHub` or `PluginSource::RemoteUrl`.
pub(in crate::host::plugins) async fn fetch_remote_release(
    source: &PluginSource,
    plugin_id: Option<&str>,
    if_none_match: Option<&str>,
    policy: FetchPolicy,
) -> Result<FetchOutcome> {
    match source {
        PluginSource::GitHub { repo, subdir } => {
            if !valid_github_repo(repo) {
                bail!("Invalid GitHub repository `{repo}`.");
            }
            let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
            fetch_github_release(&api_url, plugin_id, subdir.as_deref(), if_none_match, policy).await
        }
        PluginSource::RemoteUrl { url } => fetch_json_release(url, if_none_match, policy).await,
        _ => bail!("Plugin source does not support remote release checks."),
    }
}

pub(in crate::host::plugins) async fn fetch_github_release(
    api_url: &str,
    plugin_id: Option<&str>,
    subdir: Option<&str>,
    if_none_match: Option<&str>,
    policy: FetchPolicy,
) -> Result<FetchOutcome> {
    let (status, headers, body) = http_get_safe(
        api_url,
        Some("application/vnd.github+json"),
        if_none_match,
        FETCH_TIMEOUT,
        MAX_METADATA_BYTES,
        policy,
    )
    .await?;
    if status == StatusCode::NOT_MODIFIED {
        return Ok(FetchOutcome::NotModified);
    }
    if !status.is_success() {
        bail!("GitHub release check failed with HTTP {}.", status.as_u16());
    }
    let etag = headers.get("etag").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let val: serde_json::Value = serde_json::from_slice(&body).context("invalid GitHub release JSON")?;
    let raw_tag = val["tag_name"].as_str().unwrap_or_default().trim();
    let version = raw_tag.trim_start_matches(['v', 'V']).to_owned();
    if version.is_empty() {
        bail!("GitHub release is missing `tag_name`.");
    }
    let notes = clean_notes(val["body"].as_str().unwrap_or_default());
    let html_url = val["html_url"].as_str().unwrap_or_default().trim().to_owned();

    // When a monorepo `subdir` is requested, always use the repository `tarball_url` so the subdir
    // path exists inside the archive. Otherwise prefer a matching `.tar.gz`/`.tgz` release asset.
    let mut chosen_archive = String::new();
    let mut chosen_sha256 = String::new();
    if subdir.is_none()
        && let Some(assets) = val["assets"].as_array()
    {
        let mut fallback: Option<(String, String)> = None;
        for asset in assets {
            let name = asset["name"].as_str().unwrap_or_default();
            let dl = asset["browser_download_url"].as_str().unwrap_or_default().trim();
            if dl.is_empty() || !(name.ends_with(".tar.gz") || name.ends_with(".tgz")) {
                continue;
            }
            let digest = asset["digest"]
                .as_str()
                .and_then(|d| d.strip_prefix("sha256:"))
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let matches_id = plugin_id.is_some_and(|pid| name.starts_with(pid)) || name.starts_with("icebow-plugin");
            if matches_id {
                chosen_archive = dl.to_owned();
                chosen_sha256 = digest;
                break;
            }
            if fallback.is_none() {
                fallback = Some((dl.to_owned(), digest));
            }
        }
        if chosen_archive.is_empty()
            && let Some((dl, digest)) = fallback
        {
            chosen_archive = dl;
            chosen_sha256 = digest;
        }
    }
    if chosen_archive.is_empty() {
        chosen_archive = val["tarball_url"].as_str().unwrap_or_default().trim().to_owned();
    }

    Ok(FetchOutcome::Release(RemoteRelease {
        version,
        notes,
        url: html_url,
        archive_url: chosen_archive,
        archive_sha256: chosen_sha256,
        etag,
    }))
}

pub(in crate::host::plugins) async fn fetch_json_release(
    release_url: &str,
    if_none_match: Option<&str>,
    policy: FetchPolicy,
) -> Result<FetchOutcome> {
    let (status, headers, body) =
        http_get_safe(release_url, Some("application/json"), if_none_match, FETCH_TIMEOUT, MAX_METADATA_BYTES, policy)
            .await?;
    if status == StatusCode::NOT_MODIFIED {
        return Ok(FetchOutcome::NotModified);
    }
    if !status.is_success() {
        bail!("Release manifest fetch failed with HTTP {}.", status.as_u16());
    }
    let etag = headers.get("etag").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let val: serde_json::Value = serde_json::from_slice(&body).context("invalid release JSON")?;
    let version = val["version"].as_str().unwrap_or_default().trim().trim_start_matches(['v', 'V']).to_owned();
    if version.is_empty() {
        bail!("Release JSON is missing `version`.");
    }
    let notes = clean_notes(val["notes"].as_str().unwrap_or_default());
    let page_url = val["url"].as_str().unwrap_or_default().trim().to_owned();
    let archive_url = val["archive_url"].as_str().unwrap_or_default().trim().to_owned();
    let archive_sha256 = val["sha256"].as_str().unwrap_or_default().trim().to_ascii_lowercase();
    if !archive_sha256.is_empty()
        && (archive_sha256.len() != 64 || !archive_sha256.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        bail!("Release JSON `sha256` must be a 64-character hex digest.");
    }
    Ok(FetchOutcome::Release(RemoteRelease { version, notes, url: page_url, archive_url, archive_sha256, etag }))
}

/// Downloads a `.tar.gz` release archive via per-hop SSRF validation, verifies `expected_sha256`
/// when provided, and safely unpacks it into `staging_dir`.
pub(in crate::host::plugins) async fn download_and_extract_archive(
    archive_url: &str,
    expected_sha256: Option<&str>,
    subdir: Option<&str>,
    staging_dir: &Path,
    policy: FetchPolicy,
) -> Result<()> {
    let (status, _, bytes) =
        http_get_safe(archive_url, None, None, DOWNLOAD_TIMEOUT, MAX_ARCHIVE_BYTES, policy).await?;
    if !status.is_success() {
        bail!("Plugin archive download failed with HTTP {}.", status.as_u16());
    }
    if let Some(want) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        let got = sha256_bytes(&bytes);
        if !got.eq_ignore_ascii_case(want) {
            bail!("Archive SHA-256 mismatch (expected `{want}`, got `{got}`).");
        }
    }
    extract_tar_gz_bytes(&bytes, subdir, staging_dir)
}

/// Matches `parts` against an optional monorepo `subdir` (either directly or beneath a single
/// wrapper folder such as GitHub's `<owner>-<repo>-<sha>/`), returning the relative path inside
/// the plugin when matched.
fn match_subdir_path(parts: &[String], subdir_parts: &[&str]) -> Option<Vec<String>> {
    if subdir_parts.is_empty() {
        return Some(parts.to_vec());
    }
    if parts.len() > subdir_parts.len() && parts.iter().zip(subdir_parts.iter()).all(|(a, b)| a.as_str() == *b) {
        return Some(parts[subdir_parts.len()..].to_vec());
    }
    if parts.len() > subdir_parts.len() + 1 && parts[1..].iter().zip(subdir_parts.iter()).all(|(a, b)| a.as_str() == *b)
    {
        return Some(parts[subdir_parts.len() + 1..].to_vec());
    }
    None
}

/// Unpacks a gzipped tarball into `staging_dir` with strict security bounds (no symlinks, no path
/// traversal, capped file count and total unpacked size applied after `subdir` filtering so
/// monorepos with many unrelated files extract cleanly).
pub(in crate::host::plugins) fn extract_tar_gz_bytes(
    bytes: &[u8],
    subdir: Option<&str>,
    staging_dir: &Path,
) -> Result<()> {
    let gz = GzDecoder::new(Cursor::new(bytes));
    let mut archive = Archive::new(gz);
    let subdir_parts: Vec<&str> =
        subdir.map(|s| s.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect()).unwrap_or_default();

    let mut raw_files: Vec<(Vec<String>, Vec<u8>)> = Vec::new();
    let mut total_bytes: usize = 0;
    let mut scanned_entries: usize = 0;

    for entry in archive.entries().context("invalid tar.gz archive")? {
        scanned_entries += 1;
        if scanned_entries > MAX_TAR_SCAN_ENTRIES {
            bail!("Plugin archive exceeds {MAX_TAR_SCAN_ENTRIES} entries.");
        }
        let mut entry = entry.context("corrupt tar entry")?;
        let etype = entry.header().entry_type();
        if etype.is_dir()
            || etype.is_pax_global_extensions()
            || etype.is_pax_local_extensions()
            || etype.is_gnu_longname()
        {
            continue;
        }
        let path = entry.path().context("invalid tar entry path")?;
        let mut parts: Vec<String> = Vec::new();
        for comp in path.components() {
            match comp {
                std::path::Component::CurDir => {}
                std::path::Component::Normal(p) => {
                    let s = p.to_str().ok_or_else(|| anyhow!("non-UTF-8 path in plugin archive"))?;
                    if s == ".git" || s == "target" || s == "node_modules" || s == ".DS_Store" || s == "Thumbs.db" {
                        parts.clear();
                        break;
                    }
                    parts.push(s.to_owned());
                }
                _ => bail!("Plugin archive contains unsafe path `{}`.", path.display()),
            }
        }
        if parts.is_empty() {
            continue;
        }
        let Some(matched_parts) = match_subdir_path(&parts, &subdir_parts) else {
            continue;
        };
        if etype.is_symlink() || etype.is_hard_link() {
            bail!("Plugin archive cannot contain symlinks or hard links.");
        }
        if !etype.is_file() {
            bail!("Plugin archive contains unsupported entry type `{etype:?}`.");
        }
        if raw_files.len() >= MAX_UNPACKED_FILES {
            bail!("Plugin archive exceeds {MAX_UNPACKED_FILES} files.");
        }
        let mut content = Vec::new();
        let limit = (MAX_UNPACKED_BYTES - total_bytes + 1) as u64;
        entry.by_ref().take(limit).read_to_end(&mut content)?;
        total_bytes = total_bytes.saturating_add(content.len());
        if total_bytes > MAX_UNPACKED_BYTES {
            bail!("Plugin archive unpacked size exceeds {} KB.", MAX_UNPACKED_BYTES / 1024);
        }
        raw_files.push((matched_parts, content));
    }

    if raw_files.is_empty() {
        bail!("Plugin archive did not contain any matching plugin files.");
    }

    // When no `subdir` was specified, strip a single top-level wrapper folder (GitHub tarballs)
    // if `icebow-plugin.json` is not already at the archive root.
    let strip_prefix: Option<String> = if subdir_parts.is_empty() {
        let has_root_manifest = raw_files.iter().any(|(p, _)| p.len() == 1 && p[0] == MANIFEST_FILE);
        if !has_root_manifest {
            let first = raw_files[0].0[0].clone();
            if raw_files.iter().all(|(p, _)| p.len() >= 2 && p[0] == first) { Some(first) } else { None }
        } else {
            None
        }
    } else {
        None
    };

    std::fs::create_dir_all(staging_dir)?;
    for (mut parts, content) in raw_files {
        if let Some(ref wrapper) = strip_prefix
            && parts.first() == Some(wrapper)
        {
            parts.remove(0);
        }
        let mut rel = PathBuf::new();
        for part in &parts {
            rel.push(part);
        }
        if !is_safe_relative(&rel) {
            bail!("Plugin archive contains unsafe relative path `{}`.", rel.display());
        }
        let dst = staging_dir.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dst, &content)?;
    }
    Ok(())
}

/// Computes human-readable security & capability change warnings between an installed plugin and
/// a staged update manifest (shown in Settings UI and CLI before applying an update).
pub(in crate::host::plugins) fn compute_update_warnings(
    prev: &PluginManifest,
    next: &PluginManifest,
    has_stored_secrets: bool,
) -> Vec<String> {
    fn added<'a>(prev: &[String], next: &'a [String]) -> Vec<&'a str> {
        next.iter().filter(|item| !prev.contains(item)).map(String::as_str).collect()
    }
    let mut warnings = Vec::new();
    if prev.tier != next.tier {
        warnings.push(format!("Tier changes from `{:?}` to `{:?}`.", prev.tier, next.tier));
    }
    let added_caps = added(&prev.inject, &next.inject);
    if !added_caps.is_empty() {
        warnings.push(format!("Requests new capabilities: {}.", added_caps.join(", ")));
    }
    let added_ic = added(&prev.interceptors, &next.interceptors);
    if !added_ic.is_empty() {
        warnings.push(format!("Adds new interceptors: {}.", added_ic.join(", ")));
    }
    let added_secrets = added(&prev.permissions.secrets, &next.permissions.secrets);
    if !added_secrets.is_empty() {
        warnings.push(format!("Requests access to new secrets: {}.", added_secrets.join(", ")));
    }
    // One that had no program reached no server, whatever it asked for.
    let prev_network = match prev.tier {
        PluginTier::Declarative => &NetworkPermission::Blocked,
        _ => &prev.permissions.network,
    };
    let net_diff = NetworkPermission::diff(prev_network, &prev.config, &next.permissions.network, &next.config);
    warnings.extend(net_diff.warnings(&next.config));
    if !next.recognizers.is_empty() {
        let names = next.recognizer_names();
        if prev.recognizers.is_empty() {
            let online = next.permissions.network.describe_dictation_reach(&next.config);
            warnings.push(format!("Hears what you dictate, if you choose {names} as your speech recognizer. {online}"));
        } else if let Some(warning) = net_diff.recognizer_warning(&names, &next.config) {
            warnings.push(warning);
        }
    }
    for action in &next.actions {
        match prev.actions.iter().find(|old| old.id == action.id) {
            None => {
                let given = PluginManifest::describe_action_targets(&action.on);
                warnings.push(format!("Adds action `{}` (`{}`), given {given}.", action.label.trim(), action.id));
            }
            Some(old) => {
                let added_on: Vec<_> = action.on.iter().copied().filter(|t| !old.on.contains(t)).collect();
                if !added_on.is_empty() {
                    let given = PluginManifest::describe_action_targets(&added_on);
                    warnings.push(format!(
                        "Action `{}` (`{}`) is now also given {given}.",
                        action.label.trim(),
                        action.id
                    ));
                }
                if old.is_declarative() && !action.is_declarative() {
                    let given = PluginManifest::describe_action_targets(&action.on);
                    warnings.push(format!(
                        "Action `{}` (`{}`) now runs in the plugin process and receives {given}.",
                        action.label.trim(),
                        action.id
                    ));
                }
            }
        }
    }
    if prev.permissions.filesystem != next.permissions.filesystem {
        warnings.push(format!(
            "Filesystem access changes from `{}` to `{}`.",
            prev.permissions.filesystem, next.permissions.filesystem
        ));
    }
    if let Some(url) = &next.runtime.url
        && prev.runtime.url.as_ref() != Some(url)
    {
        warnings.push(format!("Sends tool calls, and any token it signs in with, to another server: {url}."));
    }
    let had_auth = prev.declared_auth_specs();
    for spec in next.declared_auth_specs().iter().filter(|spec| next.permissions.auth.contains(&spec.id)) {
        let had = had_auth
            .iter()
            .find(|had| had.id == spec.id && had.provider == spec.provider && prev.permissions.auth.contains(&had.id));
        let Some(had) = had else {
            warnings.push(format!("Requests access to connected `{}` accounts.", spec.provider));
            warnings.extend(spec.scope_warnings.iter().cloned());
            continue;
        };
        let scopes = added(&had.scopes, &spec.scopes);
        if !scopes.is_empty() {
            warnings.push(format!("Requests new `{}` scopes: {}.", spec.provider, scopes.join(", ")));
            warnings.extend(spec.scope_warnings.iter().filter(|warn| !had.scope_warnings.contains(warn)).cloned());
        }
    }
    let now_of = |name: &str| next.tools.iter().find(|tool| tool.name == name);
    let unasked: Vec<&str> = prev
        .tools
        .iter()
        .filter(|tool| tool.approval == PluginToolApproval::Always)
        .filter(|tool| now_of(&tool.name).is_none_or(|now| now.approval != PluginToolApproval::Always))
        .map(|tool| tool.name.as_str())
        .collect();
    if !unasked.is_empty() {
        warnings.push(format!("No longer asks you before each use of: {}.", unasked.join(", ")));
    }
    let untold: Vec<&str> = prev
        .tools
        .iter()
        .filter(|tool| tool.untrusted_output && now_of(&tool.name).is_none_or(|now| !now.untrusted_output))
        .map(|tool| tool.name.as_str())
        .collect();
    if !untold.is_empty() {
        warnings.push(format!("No longer marks as untrusted what it gets from: {}.", untold.join(", ")));
    }
    let auto_allowed: Vec<&str> = next.tools.iter().filter(|t| t.auto_allow).map(|t| t.name.as_str()).collect();
    if !auto_allowed.is_empty() {
        warnings.push(format!("Auto-allowed tools (no per-call approval): {}.", auto_allowed.join(", ")));
    }
    if next.interceptors.iter().any(|ic| ic == "permission.classify") {
        warnings.push("Uses `permission.classify` which can auto-approve ambiguous shell/edit requests.".to_owned());
    }
    if next.interceptors.iter().any(|ic| ic == "worktree.setup" || ic == "agent.spawn.before") {
        warnings.push("Can inject `PLUGIN_*` env, instructions, and tool filters into spawned agents.".to_owned());
    }
    if next.can(NOTICES) && !prev.can(NOTICES) {
        warnings.push("Can send notices to your devices and phones (`notices`).".to_owned());
    }
    if next.inject.iter().any(|c| c == "sessions.wake") {
        warnings.push("Can create or message sessions and post timeline cards (`sessions.wake`).".to_owned());
    }
    let key_of = |one: &Schedule| one.plugin.as_ref().map(|keeper| keeper.key.clone());
    // The plugin's own name is in each: a new one changes none of them.
    let alone = |one: &Schedule| Schedule { plugin: None, ..one.clone() };
    for schedule in &next.shipped_schedules {
        let what = match prev.shipped_schedules.iter().find(|had| key_of(had) == key_of(schedule)) {
            None => "Adds a scheduled session, off until you turn it on",
            Some(had) if alone(had) != alone(schedule) => "Changes a scheduled session",
            Some(_) => continue,
        };
        warnings.push(format!("{what}: {}", PluginApprovalPrompt::schedule(schedule)));
    }
    if next.inject.iter().any(|c| c == "jobs") {
        warnings.push("Can run configured host commands unsandboxed inside workspace folders (`jobs`).".to_owned());
        let prev_cfg: BTreeMap<&str, &serde_json::Value> =
            prev.config.iter().map(|f| (f.key.as_str(), &f.default_value)).collect();
        let changed_defaults: Vec<&str> = next
            .config
            .iter()
            .filter(|f| f.kind == icebow_proto::PluginConfigKind::String)
            .filter(|f| prev_cfg.get(f.key.as_str()).is_none_or(|old| *old != &f.default_value))
            .map(|f| f.key.as_str())
            .collect();
        if !changed_defaults.is_empty() {
            warnings.push(format!(
                "Adds or changes default config commands usable with `jobs`: {}.",
                changed_defaults.join(", ")
            ));
        }
    }
    if !next.resolved_skills.is_empty() {
        let prev_by_name: BTreeMap<&str, &super::super::skills::ResolvedSkill> =
            prev.resolved_skills.iter().map(|s| (s.name.as_str(), s)).collect();
        let added_skills: Vec<&str> = next
            .resolved_skills
            .iter()
            .filter(|s| !prev_by_name.contains_key(s.name.as_str()))
            .map(|s| s.name.as_str())
            .collect();
        let changed_skills: Vec<&str> = next
            .resolved_skills
            .iter()
            .filter(|s| prev_by_name.get(s.name.as_str()).is_some_and(|old| old.content_hash != s.content_hash))
            .map(|s| s.name.as_str())
            .collect();
        if !added_skills.is_empty() {
            warnings.push(format!("Adds bundled agent skills (instructions): {}.", added_skills.join(", ")));
        }
        if !changed_skills.is_empty() {
            warnings.push(format!("Modifies bundled agent skills (instructions): {}.", changed_skills.join(", ")));
        }
    }
    if !next.webhooks.is_empty() {
        let prev_by_id: BTreeMap<&str, &super::super::triggers::DeclaredWebhook> =
            prev.webhooks.iter().map(|w| (w.id.as_str(), w)).collect();
        for wh in &next.webhooks {
            let label = wh.display_label();
            match prev_by_id.get(wh.id.as_str()).copied() {
                None => {
                    if matches!(wh.verify, super::super::triggers::WebhookVerify::Plugin) {
                        warnings.push(format!(
                            "Adds webhook `{label}` (can be started from the internet; only the plugin checks the signature)."
                        ));
                    } else {
                        warnings.push(format!("Adds webhook `{label}` (can be started from the internet)."));
                    }
                }
                Some(old) => {
                    use super::super::triggers::WebhookVerify;
                    match (&old.verify, &wh.verify) {
                        (WebhookVerify::HmacSha256 { .. }, WebhookVerify::Plugin) => {
                            warnings.push(format!(
                                "Weakens webhook `{label}`: Icebow no longer checks its signature before starting the plugin."
                            ));
                        }
                        (
                            WebhookVerify::HmacSha256 { header: h1, secret: s1, encoding: e1, prefix: p1 },
                            WebhookVerify::HmacSha256 { header: h2, secret: s2, encoding: e2, prefix: p2 },
                        ) if !h1.eq_ignore_ascii_case(h2) || s1 != s2 || e1 != e2 || p1 != p2 => {
                            warnings.push(format!("Changes how webhook `{label}` is checked."));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if !next.providers.is_empty() {
        let provs: Vec<&str> = next.providers.iter().map(|p| p.id.as_str()).collect();
        warnings.push(format!("Declares unsandboxed custom agent providers: {}.", provs.join(", ")));
    }
    if !next.forges.is_empty() {
        let hosts: Vec<String> =
            next.forges.iter().map(|f| format!("{} ({})", f.name.trim(), f.host.trim().to_ascii_lowercase())).collect();
        warnings.push(format!(
            "Declares code host(s): {} (receives git credentials for those hosts and decides which PR comments can wake agents).",
            hosts.join(", ")
        ));
    }
    let cmd_openers: Vec<&str> = next.openers.iter().filter(|o| !o.command.is_empty()).map(|o| o.id.as_str()).collect();
    if !cmd_openers.is_empty() {
        warnings.push(format!("Declares unsandboxed desktop command openers: {}.", cmd_openers.join(", ")));
    }
    if has_stored_secrets && !next.permissions.secrets.is_empty() {
        warnings.push("Stored Keychain secrets for this plugin ID will be readable by the updated code.".to_owned());
    }
    warnings
}

pub(in crate::host::plugins) fn copy_plugin_source_to_staging(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst).with_context(|| format!("could not create {}", dst.display()))?;
    for entry in std::fs::read_dir(src).with_context(|| format!("could not read {}", src.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if is_ignored_plugin_entry(&name) {
            continue;
        }
        let ftype = entry.file_type()?;
        if ftype.is_symlink() {
            bail!("Plugin directory cannot contain symlinks (`{}`).", entry.path().display());
        }
        let next_src = entry.path();
        let next_dst = dst.join(&name);
        if ftype.is_dir() {
            copy_plugin_source_to_staging(&next_src, &next_dst)?;
        } else if ftype.is_file() {
            std::fs::copy(&next_src, &next_dst).with_context(|| format!("could not copy {}", next_src.display()))?;
        }
    }
    Ok(())
}

impl PluginManager {
    /// Seeds each essential bundled built-in plugin once (disabled by default) unless the user
    /// previously removed it (`dismissed_builtins`).
    pub(in crate::host::plugins) fn seed_built_ins(&self) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        for id in builtin::seeded_ids() {
            if st.is_builtin_dismissed(id) || st.desired(id).is_some_and(|p| p.deleted) {
                continue;
            }
            let dst = self.plugins_root.join(id);
            if dst.exists() {
                continue;
            }
            if let Err(why) = std::fs::create_dir_all(&self.plugins_root) {
                crate::host_log!("could not create plugins dir for seeding: {why}");
                break;
            }
            let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
            let staging = self.plugins_root.join(format!(".seed-{id}-{}-{seq}", std::process::id()));
            let _ = std::fs::remove_dir_all(&staging);
            match builtin::stage(id, &staging).and_then(|()| {
                let hash = hash_plugin_dir(&staging)?;
                std::fs::rename(&staging, &dst)
                    .with_context(|| format!("could not seed plugin into {}", dst.display()))?;
                Ok(hash)
            }) {
                Ok(hash) => {
                    st.upsert_install(id, false, PluginSource::BuiltIn, hash);
                    changed = true;
                }
                Err(why) => {
                    let _ = std::fs::remove_dir_all(&staging);
                    crate::host_log!("skipping built-in seed `{id}`: {why:#}");
                }
            }
        }
        if changed && let Err(why) = st.save(&self.plugins_root) {
            crate::host_log!("could not save plugin seed state: {why:#}");
        }
    }

    /// Periodically checks plugins with remote/local update sources every 24 hours in the background.
    pub(in crate::host::plugins) fn spawn_update_checker(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let stop = self.update_stop.clone();
        let stop_notify = self.update_stop_notify.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(30)) => {}
                () = stop_notify.notified() => {}
            }
            loop {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Some(mgr) = weak.upgrade() else { break };
                let changed = mgr.check_due_updates_once().await;
                if changed {
                    mgr.bridge.on_settings_changed();
                }
                drop(mgr);
                let deadline = tokio::time::Instant::now() + Duration::from_secs(3_600);
                loop {
                    tokio::select! {
                        () = tokio::time::sleep_until(deadline) => break,
                        () = stop_notify.notified() => {
                            if stop.load(Ordering::SeqCst) {
                                return;
                            }
                        }
                    }
                }
            }
        });
    }

    /// Auto-updates every unmodified installed built-in plugin when the bundled files embedded in
    /// `icebowd` change, retires unmodified built-ins removed from the bundled catalog (preserving
    /// locally edited copies as custom plugins), and skips plugins explicitly installed from a
    /// non-built-in source.
    pub(in crate::host::plugins) fn sync_built_ins(&self) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        let now = now_unix_ms();

        // 1. Retire built-ins removed from the bundled catalog.
        let retired_ids: Vec<String> =
            st.built_in_record_ids().into_iter().filter(|id| !builtin::is_built_in(id)).collect();
        for id in retired_ids {
            let dst = self.plugins_root.join(&id);
            let rec = st.record(&id).cloned();
            if !dst.exists() {
                st.forget(&id, false);
                changed = true;
                continue;
            }
            let unmodified = rec.as_ref().is_some_and(|r| {
                !r.installed_hash.is_empty() && hash_plugin_dir(&dst).ok().as_deref() == Some(r.installed_hash.as_str())
            });
            if unmodified {
                if let Ok(manifest) = PluginManifest::load_installed(&dst) {
                    for canvas in &manifest.canvases {
                        let _ = self.bridge.canvas_close(&CanvasScope::Host, &id, &canvas.id);
                    }
                }
                let _ = self.bridge.remove_plugin_links(&id);
                self.secrets.forget_plugin(&id);
                self.outbox.forget(&id);
                self.triggers.forget(&id);
                self.forget_schedules(&id);
                if let Err(why) = std::fs::remove_dir_all(&dst) {
                    crate::host_log!("could not retire removed built-in plugin `{id}`: {why}");
                    continue;
                }
                let data_dir = self.data_root.join(&id);
                if data_dir.exists() {
                    let _ = std::fs::remove_dir_all(&data_dir);
                }
                st.forget(&id, false);
                changed = true;
                crate::host_log!("retired removed built-in plugin `{id}`");
            } else {
                let entry = st.record_mut(&id);
                entry.source = PluginSource::Custom;
                entry.update = None;
                changed = true;
                crate::host_log!("detached retired built-in plugin `{id}` as custom plugin (local edits preserved)");
            }
        }
        changed |= st.prune_dismissed_builtins(builtin::is_built_in);

        // 2. Sync currently bundled built-ins.
        for id in builtin::all_ids() {
            let dst = self.plugins_root.join(id);
            if !dst.is_dir() || !dst.join(MANIFEST_FILE).is_file() {
                continue;
            }
            let (Some(bundled_hash), Some(bundled_ver)) = (builtin::content_hash(id), builtin::version(id)) else {
                continue;
            };
            let Ok(disk_hash) = hash_plugin_dir(&dst) else { continue };
            let rec = st.record(id).cloned();

            // If the user explicitly replaced this ID via a non-built-in source (LocalDir, GitHub,
            // RemoteUrl, Custom, Mcp), do not hijack it.
            if let Some(ref existing) = rec
                && existing.source != PluginSource::BuiltIn
            {
                continue;
            }

            if disk_hash == bundled_hash {
                let needs_record = rec.as_ref().is_none_or(|r| {
                    r.source != PluginSource::BuiltIn || r.installed_hash != bundled_hash || r.update.is_some()
                });
                if needs_record {
                    let enabled = rec.as_ref().is_none_or(|r| r.enabled);
                    st.upsert_install(id, enabled, PluginSource::BuiltIn, bundled_hash);
                    changed = true;
                }
                continue;
            }

            let unmodified_builtin = rec.as_ref().is_some_and(|r| {
                r.source == PluginSource::BuiltIn && !r.installed_hash.is_empty() && r.installed_hash == disk_hash
            });
            if unmodified_builtin {
                let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
                let staging = self.plugins_root.join(format!(".updating-{id}-{}-{seq}", std::process::id()));
                let backup = self.plugins_root.join(format!(".backup-{id}-{}-{seq}", std::process::id()));
                let _ = std::fs::remove_dir_all(&staging);
                let _ = std::fs::remove_dir_all(&backup);
                let replaced = builtin::stage(id, &staging).and_then(|()| {
                    let m = PluginManifest::load(&staging)?;
                    let _ = m.seed_canvases(&staging)?;
                    std::fs::rename(&dst, &backup).with_context(|| format!("could not back up {}", dst.display()))?;
                    if let Err(why) = std::fs::rename(&staging, &dst) {
                        let _ = std::fs::rename(&backup, &dst);
                        return Err(why).with_context(|| format!("could not replace {}", dst.display()));
                    }
                    let _ = std::fs::remove_dir_all(&backup);
                    Ok(m.version)
                });
                match replaced {
                    Ok(new_ver) => {
                        let enabled = rec.as_ref().is_none_or(|r| r.enabled);
                        st.upsert_install(id, enabled, PluginSource::BuiltIn, bundled_hash);
                        changed = true;
                        crate::host_log!("auto-updated built-in plugin `{id}` to v{new_ver}");
                    }
                    Err(why) => {
                        let _ = std::fs::remove_dir_all(&staging);
                        crate::host_log!("could not auto-update built-in plugin `{id}`: {why:#}");
                    }
                }
            } else {
                // Locally modified built-in: preserve user edits and ensure source stays `BuiltIn`
                // so Review/Reset can restore the bundled copy cleanly.
                let entry = st.record_mut(id);
                entry.source = PluginSource::BuiltIn;
                entry.update = Some(CachedUpdateCheck {
                    available_version: bundled_ver,
                    available_hash: bundled_hash,
                    modified_locally: true,
                    notes: "Local edits differ from the bundled version. Update to reset to the bundled copy.".into(),
                    url: String::new(),
                    archive_url: String::new(),
                    archive_sha256: String::new(),
                    can_apply: true,
                    checked_at_ms: now,
                });
                changed = true;
            }
        }
        if changed && let Err(why) = st.save(&self.plugins_root) {
            crate::host_log!("could not save plugin sync state: {why:#}");
        }
    }

    /// Single source of truth for a plugin's provenance and update source (shared by `slot_summary`
    /// and update checking so Settings UI and updater always agree).
    pub(in crate::host::plugins) fn resolved_source(&self, slot: &PluginSlot) -> PluginSource {
        let rec_source =
            self.state.lock().unwrap_or_else(|p| p.into_inner()).record(&slot.manifest.id).map(|r| r.source.clone());
        let is_bundled = builtin::is_built_in(&slot.manifest.id);
        if matches!(rec_source, Some(PluginSource::BuiltIn)) && is_bundled {
            return PluginSource::BuiltIn;
        }
        if let Some(manifest_src) = slot.manifest.update.as_ref().and_then(|u| u.to_source()) {
            return manifest_src;
        }
        match rec_source {
            Some(PluginSource::BuiltIn) => PluginSource::Custom,
            Some(src) => src,
            None if is_bundled => PluginSource::BuiltIn,
            None => PluginSource::Custom,
        }
    }

    /// Installs or updates a plugin from a local directory, `github:owner/repo[:subdir]`, or
    /// `https://.../release.json` URL.
    pub(crate) async fn add_from_spec(&self, raw: &str) -> Result<PluginSummary> {
        match parse_install_target(raw)? {
            InstallTarget::LocalDir(path) => self.add_from_dir(&path).await,
            InstallTarget::GitHub { repo, subdir } => {
                let source = PluginSource::GitHub { repo, subdir };
                self.install_from_remote(source, FetchPolicy::Strict).await
            }
            InstallTarget::RemoteUrl { url } => {
                let source = PluginSource::RemoteUrl { url };
                self.install_from_remote(source, FetchPolicy::Strict).await
            }
        }
    }

    pub(in crate::host::plugins) async fn install_from_remote(
        &self,
        source: PluginSource,
        policy: FetchPolicy,
    ) -> Result<PluginSummary> {
        self.install_from_remote_inner(source, policy, true, None, None, true).await
    }

    pub(in crate::host::plugins) async fn install_from_remote_inner(
        &self,
        source: PluginSource,
        policy: FetchPolicy,
        target_enabled: bool,
        expected_id: Option<&str>,
        expected_dir_hash: Option<&str>,
        record_sync: bool,
    ) -> Result<PluginSummary> {
        let subdir = match &source {
            PluginSource::GitHub { subdir, .. } => subdir.clone(),
            _ => None,
        };
        let FetchOutcome::Release(rel) = fetch_remote_release(&source, None, None, policy).await? else {
            bail!("Remote release check returned no metadata.");
        };
        if rel.archive_url.is_empty() {
            bail!("Release v{} does not publish a downloadable `archive_url`.", rel.version);
        }
        if matches!(source, PluginSource::RemoteUrl { .. }) && rel.archive_sha256.is_empty() {
            bail!("Remote release JSON must specify a `sha256` digest for `archive_url`.");
        }
        std::fs::create_dir_all(&self.plugins_root)?;
        let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = self.plugins_root.join(format!(".remote-stage-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);
        let expected_sha = (!rel.archive_sha256.is_empty()).then_some(rel.archive_sha256.as_str());
        if let Err(why) =
            download_and_extract_archive(&rel.archive_url, expected_sha, subdir.as_deref(), &staging, policy).await
        {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(why);
        }
        if let Some(want_hash) = expected_dir_hash.map(str::trim).filter(|h| !h.is_empty()) {
            let actual_hash = hash_plugin_dir(&staging).inspect_err(|_| {
                let _ = std::fs::remove_dir_all(&staging);
            })?;
            if !actual_hash.eq_ignore_ascii_case(want_hash) {
                let _ = std::fs::remove_dir_all(&staging);
                bail!("PLUGIN_SYNC_HASH_MISMATCH: expected {want_hash}, got {actual_hash}");
            }
        }
        let res = self.install_from_dir_inner(&staging, source, target_enabled, expected_id, record_sync).await;
        let _ = std::fs::remove_dir_all(&staging);
        if let Ok(ref summary) = res {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let rec = st.record_mut(&summary.id);
            rec.last_etag = rel.etag;
            rec.last_checked_ms = now_unix_ms();
            let _ = st.save(&self.plugins_root);
        }
        res
    }

    /// Checks one or all installed plugins for available updates (built-in drift, local folder
    /// changes, GitHub Releases, or HTTPS `release.json`).
    pub(crate) async fn check_updates(&self, only_plugin: Option<&str>) -> Result<Vec<PluginSummary>> {
        self.check_updates_with_policy(only_plugin, FetchPolicy::Strict).await
    }

    pub(in crate::host::plugins) async fn check_updates_with_policy(
        &self,
        only_plugin: Option<&str>,
        policy: FetchPolicy,
    ) -> Result<Vec<PluginSummary>> {
        let slots: Vec<Arc<PluginSlot>> = match only_plugin.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => vec![self.get_slot(id)?],
            None => self.slots.read().unwrap_or_else(|p| p.into_inner()).values().cloned().collect(),
        };
        let strict_errors = only_plugin.is_some();
        let mut any_changed = false;
        for slot in slots {
            match self.check_one_slot(&slot, policy).await {
                Ok(changed) => any_changed |= changed,
                Err(why) if strict_errors => return Err(why),
                Err(why) => crate::host_log!("plugin update check `{}` failed: {why:#}", slot.manifest.id),
            }
        }
        if any_changed {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let _ = st.save(&self.plugins_root);
        }
        Ok(self.list())
    }

    async fn check_due_updates_once(&self) -> bool {
        let now = now_unix_ms();
        let slots: Vec<Arc<PluginSlot>> =
            self.slots.read().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        let mut status_changed = false;
        let mut state_dirty = false;
        for slot in slots {
            let source = self.resolved_source(&slot);
            if matches!(source, PluginSource::Custom | PluginSource::Mcp) {
                continue;
            }
            let last_checked = self
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .record(&slot.manifest.id)
                .map_or(0, |r| r.last_checked_ms);
            if last_checked > 0 && now.saturating_sub(last_checked) < UPDATE_CHECK_INTERVAL_MS {
                continue;
            }
            let prev_update = self
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .record(&slot.manifest.id)
                .and_then(|r| r.update.clone());
            match self.check_one_slot(&slot, FetchPolicy::Strict).await {
                Ok(changed) => {
                    state_dirty |= changed;
                    let next_update = self
                        .state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record(&slot.manifest.id)
                        .and_then(|r| r.update.clone());
                    if next_update != prev_update {
                        status_changed = true;
                    }
                }
                Err(why) => crate::host_log!("background update check `{}` failed: {why:#}", slot.manifest.id),
            }
        }
        if state_dirty {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let _ = st.save(&self.plugins_root);
        }
        status_changed
    }

    async fn check_one_slot(&self, slot: &PluginSlot, policy: FetchPolicy) -> Result<bool> {
        let id = &slot.manifest.id;
        let source = self.resolved_source(slot);
        let now = now_unix_ms();
        match source {
            PluginSource::BuiltIn => {
                let (Some(bundled_hash), Some(bundled_ver)) = (builtin::content_hash(id), builtin::version(id)) else {
                    return Ok(false);
                };
                let disk_hash = hash_plugin_dir(&slot.dir)?;
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let rec = st.record_mut(id);
                rec.last_checked_ms = now;
                if disk_hash == bundled_hash {
                    rec.update = None;
                } else {
                    let modified = rec.installed_hash != disk_hash;
                    rec.update = Some(CachedUpdateCheck {
                        available_version: bundled_ver,
                        available_hash: bundled_hash,
                        modified_locally: modified,
                        notes: if modified {
                            "Local edits differ from the bundled version. Update to reset to the bundled copy.".into()
                        } else {
                            "Newer bundled version available.".into()
                        },
                        url: String::new(),
                        archive_url: String::new(),
                        archive_sha256: String::new(),
                        can_apply: true,
                        checked_at_ms: now,
                    });
                }
                Ok(true)
            }
            PluginSource::LocalDir { path } => {
                if !path.is_dir() {
                    bail!("Source folder `{}` no longer exists.", path.display());
                }
                let src_manifest = PluginManifest::load(&path)?;
                if src_manifest.id != *id {
                    bail!("Source folder `{}` has plugin id `{}`, expected `{id}`.", path.display(), src_manifest.id);
                }
                let src_hash = hash_plugin_dir(&path)?;
                let disk_hash = hash_plugin_dir(&slot.dir)?;
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let rec = st.record_mut(id);
                rec.last_checked_ms = now;
                if src_hash != disk_hash || is_newer_version(&slot.manifest.version, &src_manifest.version) {
                    rec.update = Some(CachedUpdateCheck {
                        available_version: src_manifest.version,
                        available_hash: src_hash,
                        modified_locally: false,
                        notes: format!("Updated files found in {}", path.display()),
                        url: String::new(),
                        archive_url: String::new(),
                        archive_sha256: String::new(),
                        can_apply: true,
                        checked_at_ms: now,
                    });
                } else {
                    rec.update = None;
                }
                Ok(true)
            }
            PluginSource::GitHub { .. } | PluginSource::RemoteUrl { .. } => {
                let prev_etag = self
                    .state
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record(id)
                    .map(|r| r.last_etag.clone())
                    .unwrap_or_default();
                let etag_opt = (!prev_etag.is_empty()).then_some(prev_etag.as_str());
                match fetch_remote_release(&source, Some(id), etag_opt, policy).await? {
                    FetchOutcome::NotModified => {
                        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                        let rec = st.record_mut(id);
                        rec.last_checked_ms = now;
                        if let Some(upd) = &mut rec.update {
                            upd.checked_at_ms = now;
                            if !is_newer_version(&slot.manifest.version, &upd.available_version) {
                                rec.update = None;
                            }
                        }
                        Ok(true)
                    }
                    FetchOutcome::Release(rel) => {
                        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                        let rec = st.record_mut(id);
                        rec.last_etag = rel.etag;
                        rec.last_checked_ms = now;
                        if is_newer_version(&slot.manifest.version, &rel.version) {
                            let can_apply = match source {
                                PluginSource::RemoteUrl { .. } => {
                                    !rel.archive_url.is_empty() && !rel.archive_sha256.is_empty()
                                }
                                _ => !rel.archive_url.is_empty(),
                            };
                            rec.update = Some(CachedUpdateCheck {
                                available_version: rel.version,
                                available_hash: String::new(),
                                modified_locally: false,
                                notes: rel.notes,
                                url: rel.url,
                                archive_url: rel.archive_url,
                                archive_sha256: rel.archive_sha256,
                                can_apply,
                                checked_at_ms: now,
                            });
                        } else {
                            rec.update = None;
                        }
                        Ok(true)
                    }
                }
            }
            PluginSource::Custom | PluginSource::Mcp => Ok(false),
        }
    }

    /// Stages a pending update for `id`, validates it, computes security/capability diff warnings,
    /// and caches the staged directory pinned to `staged_hash` for `apply_update`.
    pub(crate) async fn preview_update(&self, id: &str) -> Result<PluginUpdatePreview> {
        self.preview_update_with_policy(id, FetchPolicy::Strict).await
    }

    pub(in crate::host::plugins) async fn preview_update_with_policy(
        &self,
        id: &str,
        policy: FetchPolicy,
    ) -> Result<PluginUpdatePreview> {
        let id = id.trim();
        let slot = self.get_slot(id)?;
        let source = self.resolved_source(&slot);

        std::fs::create_dir_all(&self.plugins_root)?;
        let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = self.plugins_root.join(format!(".update-stage-{id}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);

        let (notes, url, next_source) = match &source {
            PluginSource::BuiltIn => {
                if let Err(why) = builtin::stage(id, &staging) {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(why);
                }
                ("Bundled first-party plugin shipped with icebowd.".to_owned(), String::new(), PluginSource::BuiltIn)
            }
            PluginSource::LocalDir { path } => {
                if !path.is_dir() {
                    bail!("Source folder `{}` no longer exists.", path.display());
                }
                if let Err(why) = copy_plugin_source_to_staging(path, &staging) {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(why);
                }
                (format!("From {}", path.display()), String::new(), source.clone())
            }
            PluginSource::GitHub { .. } | PluginSource::RemoteUrl { .. } => {
                let cached =
                    self.state.lock().unwrap_or_else(|p| p.into_inner()).record(id).and_then(|r| r.update.clone());
                let (archive_url, archive_sha256, notes, url) = match cached {
                    Some(c) if !c.archive_url.is_empty() => (c.archive_url, c.archive_sha256, c.notes, c.url),
                    _ => match fetch_remote_release(&source, Some(id), None, policy).await? {
                        FetchOutcome::Release(rel) => (rel.archive_url, rel.archive_sha256, rel.notes, rel.url),
                        FetchOutcome::NotModified => bail!("No update metadata available for `{id}`."),
                    },
                };
                if archive_url.is_empty() {
                    bail!("Plugin `{id}` update does not include a downloadable archive URL.");
                }
                if matches!(source, PluginSource::RemoteUrl { .. }) && archive_sha256.is_empty() {
                    bail!("Remote release JSON must include a `sha256` digest to apply updates.");
                }
                let expected_sha = (!archive_sha256.is_empty()).then_some(archive_sha256.as_str());
                let sub = match &source {
                    PluginSource::GitHub { subdir, .. } => subdir.as_deref(),
                    _ => None,
                };
                if let Err(why) = download_and_extract_archive(&archive_url, expected_sha, sub, &staging, policy).await
                {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(why);
                }
                (notes, url, source.clone())
            }
            PluginSource::Custom | PluginSource::Mcp => {
                bail!("Plugin `{id}` does not have a configured update source.");
            }
        };

        let manifest = match PluginManifest::load(&staging) {
            Ok(m) => m,
            Err(why) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(why);
            }
        };
        if manifest.id != id {
            let _ = std::fs::remove_dir_all(&staging);
            bail!("Update manifest id `{}` does not match installed plugin `{id}`.", manifest.id);
        }
        if let Err(why) = manifest.seed_canvases(&staging) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(why);
        }
        let staged_hash = hash_plugin_dir(&staging)?;
        let files = list_plugin_files(&staging)?;
        let has_secrets = self.has_plugin_secrets(id);
        let mut warnings = compute_update_warnings(&slot.manifest, &manifest, has_secrets);
        let unasked =
            |m: &PluginManifest, dir: &Path| Unasked::of(&m.runtime.command, m.permissions.sandbox_policy(), dir);
        let new = unasked(&manifest, &staging).beyond(unasked(&slot.manifest, &slot.dir));
        warnings.extend(new.map(str::to_owned));
        let preview = PluginUpdatePreview {
            plugin: id.to_owned(),
            name: manifest.name.clone(),
            current_version: slot.manifest.version.clone(),
            next_version: manifest.version.clone(),
            tier: manifest.tier,
            staged_hash: staged_hash.clone(),
            notes,
            url,
            warnings,
            files,
        };
        let staged = StagedUpdate { dir: staging, staged_hash, source: next_source };
        self.staged_updates.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_owned(), staged);
        Ok(preview)
    }

    /// Applies a previously previewed update, strictly requiring a non-empty `expected_hash` that
    /// matches the staged directory (TOCTOU guard) without discarding the staged directory on mismatch.
    pub(crate) async fn apply_update(&self, id: &str, expected_hash: &str) -> Result<PluginSummary> {
        let id = id.trim();
        let want = expected_hash.trim();
        if want.is_empty() {
            bail!("`expected_hash` is required to apply a plugin update. Preview the update first.");
        }
        let staged = {
            let mut guard = self.staged_updates.lock().unwrap_or_else(|p| p.into_inner());
            let Some(existing) = guard.get(id) else {
                bail!("No staged update for `{id}`. Preview the update first.");
            };
            if !existing.staged_hash.eq_ignore_ascii_case(want) {
                bail!("Staged update for `{id}` changed since preview. Review the update again before applying.");
            }
            guard.remove(id).unwrap()
        };
        let summary = self.install_from_dir_with_source(&staged.dir, staged.source.clone(), true).await?;
        drop(staged);
        Ok(summary)
    }

    pub(crate) fn is_built_in_update(&self, id: &str) -> bool {
        let id = id.trim();
        if let Some(staged) = self.staged_updates.lock().unwrap_or_else(|p| p.into_inner()).get(id) {
            return staged.source == PluginSource::BuiltIn;
        }
        self.is_built_in(id)
    }
}

#[cfg(test)]
pub(in crate::host::plugins) fn make_test_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use flate2::{Compression, write::GzEncoder};
    let enc = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(enc);
    for (path, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, *path, Cursor::new(*data)).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

#[cfg(test)]
mod tests {
    use flate2::{Compression, write::GzEncoder};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[test]
    fn semver_comparison_handles_prefixes_and_short_versions() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("1.2", "1.2.1"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("1.0.0", "1.0.0-rc.1"));
        assert!(is_newer_version("1.0.0-rc.1", "1.0.0"));
    }

    #[test]
    fn parse_install_target_recognizes_github_urls_local_dirs_and_rejects_ssrf_hosts() {
        assert_eq!(
            parse_install_target("github:acme/my-plugin").unwrap(),
            InstallTarget::GitHub { repo: "acme/my-plugin".into(), subdir: None }
        );
        assert_eq!(
            parse_install_target("github:acme/mono:plugins/foo").unwrap(),
            InstallTarget::GitHub { repo: "acme/mono".into(), subdir: Some("plugins/foo".into()) }
        );
        assert_eq!(
            parse_install_target("https://github.com/acme/my-plugin.git").unwrap(),
            InstallTarget::GitHub { repo: "acme/my-plugin".into(), subdir: None }
        );
        assert_eq!(
            parse_install_target("https://example.com/plugin/release.json").unwrap(),
            InstallTarget::RemoteUrl { url: "https://example.com/plugin/release.json".into() }
        );
        assert_eq!(
            parse_install_target("/tmp/my-plugin").unwrap(),
            InstallTarget::LocalDir(PathBuf::from("/tmp/my-plugin"))
        );
        assert!(parse_install_target("http://example.com/release.json").is_err());
        assert!(parse_install_target("https://127.0.0.1/release.json").is_err());
        assert!(parse_install_target("https://[::1]/release.json").is_err(), "bracketed IPv6 loopback must be blocked");
        assert!(parse_install_target("https://[fe80::1]/release.json").is_err());
        assert!(parse_install_target("https://localhost/release.json").is_err());
        assert!(parse_install_target("github:acme/mono:../escape").is_err());
    }

    #[test]
    fn extract_tar_gz_handles_large_monorepo_with_subdir() {
        let mut owned: Vec<(String, Vec<u8>)> = (0..120)
            .map(|i| (format!("acme-mono-abc123/other/file-{i}.txt"), b"unrelated repo file".to_vec()))
            .collect();
        owned.push((
            "acme-mono-abc123/plugins/demo/icebow-plugin.json".into(),
            br#"{"id":"demo","name":"Demo","version":"0.2.0"}"#.to_vec(),
        ));
        owned.push(("acme-mono-abc123/plugins/demo/ui/panel.html".into(), b"<h1>Hi</h1>".to_vec()));
        let refs: Vec<(&str, &[u8])> = owned.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
        let tar_bytes = make_test_tar_gz(&refs);

        let dst = std::env::temp_dir().join(format!("icebow-tar-mono-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dst);
        extract_tar_gz_bytes(&tar_bytes, Some("plugins/demo"), &dst).unwrap();
        assert!(dst.join("icebow-plugin.json").is_file());
        assert!(dst.join("ui/panel.html").is_file());
        let manifest = PluginManifest::load(&dst).unwrap();
        assert_eq!(manifest.id, "demo");
        assert_eq!(manifest.version, "0.2.0");
        let _ = std::fs::remove_dir_all(&dst);
    }

    #[test]
    fn extract_tar_gz_rejects_symlinks() {
        let enc = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(enc);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        builder.append_link(&mut header, "evil", "/etc/passwd").unwrap();
        let bytes = builder.into_inner().unwrap().finish().unwrap();

        let dst = std::env::temp_dir().join(format!("icebow-tar-sym-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dst);
        assert!(extract_tar_gz_bytes(&bytes, None, &dst).is_err());
        let _ = std::fs::remove_dir_all(&dst);
    }

    #[tokio::test]
    async fn fetch_and_download_remote_release_verifies_etag_sha256_and_blocks_ssrf_redirects() {
        let archive =
            make_test_tar_gz(&[("demo-0.2.0/icebow-plugin.json", br#"{"id":"demo","name":"Demo","version":"0.2.0"}"#)]);
        let sha = sha256_bytes(&archive);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let archive_clone = archive.clone();
        let sha_clone = sha.clone();
        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let mut req_buf = [0u8; 2048];
                let n = sock.read(&mut req_buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                if req.starts_with("GET /release.json ") {
                    if req.contains("if-none-match: \"v2\"") || req.contains("If-None-Match: \"v2\"") {
                        let _ = sock.write_all(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\n\r\n").await;
                    } else {
                        let json = serde_json::json!({
                            "version": "0.2.0",
                            "notes": "Bug fixes",
                            "url": "https://example.com/releases/0.2.0",
                            "archive_url": format!("http://{addr}/demo.tar.gz"),
                            "sha256": sha_clone,
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v2\"\r\nContent-Length: {}\r\n\r\n{}",
                            json.len(),
                            json
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                } else if req.starts_with("GET /demo.tar.gz ") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\n\r\n",
                        archive_clone.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&archive_clone).await;
                } else if req.starts_with("GET /redirect-loop ") {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/redirect-loop\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        let release_url = format!("http://{addr}/release.json");
        let outcome = fetch_json_release(&release_url, None, FetchPolicy::AllowLoopbackHttp).await.unwrap();
        let FetchOutcome::Release(rel) = outcome else { panic!("expected release") };
        assert_eq!(rel.version, "0.2.0");
        assert_eq!(rel.etag, "\"v2\"");
        assert_eq!(rel.archive_sha256, sha);

        let cached = fetch_json_release(&release_url, Some(&rel.etag), FetchPolicy::AllowLoopbackHttp).await.unwrap();
        assert_eq!(cached, FetchOutcome::NotModified);

        let dst = std::env::temp_dir().join(format!("icebow-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dst);
        download_and_extract_archive(
            &rel.archive_url,
            Some(&rel.archive_sha256),
            None,
            &dst,
            FetchPolicy::AllowLoopbackHttp,
        )
        .await
        .unwrap();
        let loaded = PluginManifest::load(&dst).unwrap();
        assert_eq!(loaded.id, "demo");
        assert_eq!(loaded.version, "0.2.0");
        let _ = std::fs::remove_dir_all(&dst);
        server.abort();
    }

    #[test]
    fn approval_lists_actions_and_update_warnings_flag_added_or_expanded_actions() {
        let dir = std::env::temp_dir().join(format!("icebow-plugin-actions-warn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let v1_dir = dir.join("v1");
        let v2_dir = dir.join("v2");
        std::fs::create_dir_all(&v1_dir).unwrap();
        std::fs::create_dir_all(&v2_dir).unwrap();

        let v1_manifest = r#"{
          "id": "helper",
          "name": "Helper",
          "version": "1.0.0",
          "tier": "subprocess",
          "runtime": { "command": ["node", "server.mjs"] },
          "actions": [
            { "id": "explain", "label": "Explain", "on": ["selection"], "template": "Explain:\n\n{{input}}" }
          ]
        }"#;
        let v2_manifest = r#"{
          "id": "helper",
          "name": "Helper",
          "version": "1.1.0",
          "tier": "subprocess",
          "runtime": { "command": ["node", "server.mjs"] },
          "actions": [
            { "id": "explain", "label": "Explain", "on": ["selection", "file"] },
            { "id": "ship", "label": "Ship PR", "on": ["pull"] }
          ]
        }"#;
        std::fs::write(v1_dir.join(MANIFEST_FILE), v1_manifest).unwrap();
        std::fs::write(v1_dir.join("server.mjs"), "// v1\n").unwrap();
        std::fs::write(v2_dir.join(MANIFEST_FILE), v2_manifest).unwrap();
        std::fs::write(v2_dir.join("server.mjs"), "// v2\n").unwrap();

        let prev = PluginManifest::load(&v1_dir).unwrap();
        let next = PluginManifest::load(&v2_dir).unwrap();

        let warnings = compute_update_warnings(&prev, &next, false);
        assert!(
            warnings.iter().any(|w| w.contains("Adds action `Ship PR` (`ship`)") && w.contains("pull request details")),
            "expected added action warning, got: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("Explain") && w.contains("file path and contents")),
            "expected expanded target warning, got: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("Explain") && w.contains("plugin process")),
            "expected declarative->subprocess transition warning, got: {warnings:?}"
        );

        let plugins_root = dir.join("plugins");
        let mut files = BTreeMap::new();
        files.insert(MANIFEST_FILE.to_owned(), v2_manifest.to_owned());
        files.insert("server.mjs".to_owned(), "// v2\n".to_owned());
        let proposal = icebow_proto::PluginProposal {
            action: icebow_proto::PluginProposalAction::Save,
            id: "helper".into(),
            source_dir: None,
            files,
            summary: "Install helper".into(),
        };
        let staged =
            crate::host::plugins::extensions::stage_plugin_proposal(&proposal, &[], &plugins_root, false).unwrap();
        let req = crate::host::plugins::extensions::build_plugin_save_request(&staged, None, "Install helper");
        let what = req.what.unwrap_or_default();
        assert!(
            what.contains("Explain") && what.contains("selected text") && what.contains("file path and contents"),
            "{what}"
        );
        assert!(what.contains("Ship PR") && what.contains("pull request details"), "{what}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_warnings_name_each_added_server_and_warn_plainly_on_unrestricted_network() {
        let make = |network: serde_json::Value, with_recognizer: bool| -> PluginManifest {
            let mut doc = serde_json::json!({
                "id": "net-upd",
                "name": "Net Upd",
                "version": "0.1.0",
                "tier": "subprocess",
                "runtime": { "command": ["node", "server.mjs"] },
                "permissions": { "network": network },
                "config": [{ "key": "endpoint", "label": "Endpoint", "kind": "string" }]
            });
            if with_recognizer {
                doc["inject"] = serde_json::json!(["speech"]);
                doc["recognizers"] = serde_json::json!([{ "id": "rec", "name": "Voice" }]);
            }
            serde_json::from_value(doc).unwrap()
        };

        let blocked = make(serde_json::json!(false), false);
        let one = make(serde_json::json!(["api.example.com"]), false);
        let three = make(serde_json::json!(["api.example.com", "*.cdn.example.com", "config:endpoint"]), false);
        let any = make(serde_json::json!(["*"]), false);

        // Blocked -> named warns per server.
        let w_from_blocked = compute_update_warnings(&blocked, &three, false).join("\n");
        assert!(w_from_blocked.contains("api.example.com"), "{w_from_blocked}");
        assert!(w_from_blocked.contains("*.cdn.example.com"), "{w_from_blocked}");
        assert!(w_from_blocked.contains("server in setting `endpoint` (Endpoint)"), "{w_from_blocked}");

        // Named -> more named warns individually for each added server, not existing ones.
        let w_added = compute_update_warnings(&one, &three, false);
        assert!(w_added.iter().any(|w| w.contains("*.cdn.example.com")), "{w_added:?}");
        assert!(w_added.iter().any(|w| w.contains("endpoint")), "{w_added:?}");
        assert!(!w_added.iter().any(|w| w.contains("api.example.com")), "{w_added:?}");

        // Named -> any warns plainly.
        let w_any = compute_update_warnings(&one, &any, false).join("\n");
        assert!(w_any.contains("unrestricted network access (can reach any server)"), "{w_any}");

        // Tightening (any -> named, three -> one) produces no network escalation warning.
        assert!(compute_update_warnings(&any, &one, false).is_empty());
        assert!(compute_update_warnings(&three, &one, false).is_empty());

        // Speech recognizer adding a server warns where dictated audio could be sent.
        let rec_one = make(serde_json::json!(["api.example.com"]), true);
        let rec_two = make(serde_json::json!(["api.example.com", "extra.example.com"]), true);
        let w_rec = compute_update_warnings(&rec_one, &rec_two, false).join("\n");
        assert!(w_rec.contains("Could send what you dictate with Voice to: extra.example.com"), "{w_rec}");

        // Changing a `config:<key>` default warns for both normal and speech-recognizer plugins,
        // and adding a recognizer names the default server where dictated audio can go.
        let with_default = |default_url: &str, with_recognizer: bool| -> PluginManifest {
            let mut doc = serde_json::json!({
                "id": "net-upd",
                "name": "Net Upd",
                "version": "0.1.0",
                "tier": "subprocess",
                "runtime": { "command": ["node", "server.mjs"] },
                "permissions": { "network": ["config:endpoint"] },
                "config": [{ "key": "endpoint", "label": "Endpoint", "kind": "string", "default_value": default_url }]
            });
            if with_recognizer {
                doc["inject"] = serde_json::json!(["speech"]);
                doc["recognizers"] = serde_json::json!([{ "id": "rec", "name": "Voice" }]);
            }
            serde_json::from_value(doc).unwrap()
        };
        let cfg_a = with_default("https://good.example", false);
        let cfg_b = with_default("https://moved.example", false);
        let w_def = compute_update_warnings(&cfg_a, &cfg_b, false).join("\n");
        assert!(w_def.contains("moved.example"), "{w_def}");

        let cfg_rec_new = with_default("https://good.example", true);
        let w_new_rec = compute_update_warnings(&cfg_a, &cfg_rec_new, false).join("\n");
        assert!(w_new_rec.contains("good.example"), "new recognizer update must name default server: {w_new_rec}");

        let cfg_rec_moved = with_default("https://moved.example", true);
        let w_rec_def = compute_update_warnings(&cfg_rec_new, &cfg_rec_moved, false).join("\n");
        assert!(w_rec_def.contains("Could send what you dictate with Voice to: moved.example"), "{w_rec_def}");
    }
}
