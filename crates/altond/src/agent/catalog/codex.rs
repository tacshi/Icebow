//! Resolves a globally installed `codex` CLI binary when it is strictly newer than the
//! `@openai/codex` version bundled inside a `codex-acp` installation.
//!
//! `codex-acp` honors `CODEX_PATH` to override its bundled `@openai/codex`, letting users pick up
//! newly released models and CLI fixes as soon as they upgrade `codex` (e.g. via Homebrew or npm)
//! without waiting for a new `@agentclientprotocol/codex-acp` release.

use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

use serde_json::Value;

use super::install::{newer, on_path};

pub(crate) const CODEX_PATH_ENV: &str = "CODEX_PATH";
const VERSION_TIMEOUT: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq, Eq)]
struct BinaryFingerprint {
    canonical: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug, Clone)]
struct CachedVersion {
    fingerprint: BinaryFingerprint,
    version: Option<String>,
}

fn version_cache() -> &'static Mutex<HashMap<PathBuf, CachedVersion>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedVersion>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fingerprint(path: &Path) -> Option<BinaryFingerprint> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let meta = std::fs::metadata(&canonical).ok()?;
    Some(BinaryFingerprint { canonical, modified: meta.modified().ok(), len: meta.len() })
}

fn valid_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('v');
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let first = parts.next()?;
    let second = parts.next()?;
    if first.is_empty() || second.is_empty() {
        return None;
    }
    if !core.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Parses `codex --version` stdout (e.g. `codex-cli 0.177.1`), requiring the `codex-cli` prefix
/// so an unrelated executable named `codex` on `PATH` is never treated as OpenAI's Codex CLI.
pub(super) fn parse_codex_cli_version(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let mut words = line.split_whitespace();
        let Some(name) = words.next() else { continue };
        if !name.eq_ignore_ascii_case("codex-cli") {
            continue;
        }
        let Some(raw_ver) = words.next() else { continue };
        if let Some(ver) = valid_version(raw_ver) {
            return Some(ver);
        }
    }
    None
}

fn read_package_version(package_json: &Path) -> Option<String> {
    let text = std::fs::read_to_string(package_json).ok()?;
    let parsed: Value = serde_json::from_str(&text).ok()?;
    valid_version(parsed["version"].as_str()?)
}

/// Reads the version of `@openai/codex` bundled beside `server` (the `codex-acp` entrypoint) by
/// walking ancestor directories for `node_modules/@openai/codex/package.json` (both nested and
/// hoisted npm layouts, including Windows `.cmd` shims).
pub(super) fn bundled_codex_version(server: &[String]) -> Option<String> {
    for candidate in server.iter().take(2) {
        let resolved = std::fs::canonicalize(candidate).unwrap_or_else(|_| PathBuf::from(candidate));
        for folder in resolved.ancestors() {
            let direct = folder.join("node_modules").join("@openai").join("codex").join("package.json");
            if let Some(ver) = read_package_version(&direct) {
                return Some(ver);
            }
            let nested = folder
                .join("node_modules")
                .join("@agentclientprotocol")
                .join("codex-acp")
                .join("node_modules")
                .join("@openai")
                .join("codex")
                .join("package.json");
            if let Some(ver) = read_package_version(&nested) {
                return Some(ver);
            }
        }
    }
    None
}

enum ProbeResult {
    Completed(Option<String>),
    TimedOut,
}

fn probe_codex_cli_version(program: &Path, timeout: Duration) -> ProbeResult {
    let mut child = match Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return ProbeResult::Completed(None),
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return ProbeResult::Completed(None);
                }
                let mut stdout = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = pipe.read_to_string(&mut stdout);
                }
                return ProbeResult::Completed(parse_codex_cli_version(&stdout));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return ProbeResult::TimedOut;
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return ProbeResult::Completed(None);
            }
        }
    }
}

fn cached_codex_cli_version(program: &Path) -> Option<String> {
    let fp = fingerprint(program)?;
    {
        let cache = version_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(program)
            && entry.fingerprint == fp
        {
            return entry.version.clone();
        }
    }
    match probe_codex_cli_version(program, VERSION_TIMEOUT) {
        ProbeResult::Completed(version) => {
            let mut cache = version_cache().lock().unwrap_or_else(|e| e.into_inner());
            cache.insert(program.to_path_buf(), CachedVersion { fingerprint: fp, version: version.clone() });
            version
        }
        ProbeResult::TimedOut => None,
    }
}

/// Returns whether `program` identifies itself as OpenAI's Codex CLI (`codex-cli <version>`).
pub(super) fn is_codex_cli(program: &Path) -> bool {
    cached_codex_cli_version(program).is_some()
}

/// Resolves a globally installed OpenAI Codex CLI (`codex`) on `PATH`, verified via
/// `codex --version` so unrelated executables named `codex` are ignored.
pub(super) fn global_codex_cli() -> Option<String> {
    let global_codex = on_path("codex")?;
    is_codex_cli(&global_codex).then(|| global_codex.to_string_lossy().into_owned())
}

/// Returns `global_codex`'s path if its reported `codex-cli` version is strictly newer than the
/// `@openai/codex` version bundled with `server`.
pub(super) fn newer_global_codex_with(server: &[String], global_codex: &Path) -> Option<String> {
    let bundled = bundled_codex_version(server)?;
    let global = cached_codex_cli_version(global_codex)?;
    newer(&global, &bundled).then(|| global_codex.to_string_lossy().into_owned())
}

/// Resolves the global `codex` binary on `PATH` when it is strictly newer than the `@openai/codex`
/// bundled with `server`.
pub(super) fn newer_global_codex(server: &[String]) -> Option<String> {
    let global_codex = on_path("codex")?;
    newer_global_codex_with(server, &global_codex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_dir(label: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("alton-codex-{label}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn parses_codex_cli_version_and_rejects_unrelated_tools() {
        assert_eq!(parse_codex_cli_version("codex-cli 0.177.1\n").as_deref(), Some("0.177.1"));
        assert_eq!(parse_codex_cli_version("codex-cli v0.178.0-alpha.3\n").as_deref(), Some("0.178.0-alpha.3"));
        assert_eq!(parse_codex_cli_version("warning: something\ncodex-cli 0.177.3\n").as_deref(), Some("0.177.3"));
        assert_eq!(parse_codex_cli_version("unrelated-tool 9.9.9\n"), None);
        assert_eq!(parse_codex_cli_version("codex-cli notaversion\n"), None);
        assert_eq!(parse_codex_cli_version(""), None);
    }

    #[test]
    fn reads_bundled_codex_version_from_nested_and_hoisted_npm_layouts() {
        let dir = unique_dir("bundled");
        let dist = dir.join("lib/node_modules/@agentclientprotocol/codex-acp/dist");
        let bundled = dir.join("lib/node_modules/@agentclientprotocol/codex-acp/node_modules/@openai/codex");
        let bin = dir.join("bin");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::create_dir_all(&bundled).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let entry = dist.join("index.js");
        std::fs::write(&entry, "// codex-acp\n").unwrap();
        std::fs::write(bundled.join("package.json"), r#"{"name":"@openai/codex","version":"0.176.1"}"#).unwrap();

        #[cfg(unix)]
        {
            let link = bin.join("codex-acp");
            std::os::unix::fs::symlink(&entry, &link).unwrap();
            assert_eq!(
                bundled_codex_version(&[link.to_string_lossy().into_owned()]).as_deref(),
                Some("0.176.1")
            );
        }

        // Direct node invocation with entrypoint as second arg.
        assert_eq!(
            bundled_codex_version(&["node".into(), entry.to_string_lossy().into_owned()]).as_deref(),
            Some("0.176.1")
        );

        // Windows-style shim layout at prefix root.
        let win_dir = unique_dir("bundled-win");
        let win_nested = win_dir.join("node_modules/@agentclientprotocol/codex-acp/node_modules/@openai/codex");
        std::fs::create_dir_all(&win_nested).unwrap();
        let shim = win_dir.join("codex-acp.cmd");
        std::fs::write(&shim, "@echo off\n").unwrap();
        std::fs::write(win_nested.join("package.json"), r#"{"name":"@openai/codex","version":"0.176.0"}"#).unwrap();
        assert_eq!(bundled_codex_version(&[shim.to_string_lossy().into_owned()]).as_deref(), Some("0.176.0"));

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&win_dir);
    }

    #[cfg(unix)]
    #[test]
    fn selects_global_codex_only_when_strictly_newer_and_invalidates_cache_on_upgrade() {
        let dir = unique_dir("compare");
        let dist = dir.join("pkg/dist");
        let bundled = dir.join("pkg/node_modules/@openai/codex");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::create_dir_all(&bundled).unwrap();
        let entry = dist.join("index.js");
        std::fs::write(&entry, "// codex-acp\n").unwrap();
        std::fs::write(bundled.join("package.json"), r#"{"name":"@openai/codex","version":"0.176.1"}"#).unwrap();
        let server = vec![entry.to_string_lossy().into_owned()];

        let older = dir.join("codex-older");
        write_script(&older, "#!/bin/sh\necho 'codex-cli 0.175.0'\n");
        assert_eq!(newer_global_codex_with(&server, &older), None);

        let equal = dir.join("codex-equal");
        write_script(&equal, "#!/bin/sh\necho 'codex-cli 0.176.1'\n");
        assert_eq!(newer_global_codex_with(&server, &equal), None);

        let unrelated = dir.join("codex-unrelated");
        write_script(&unrelated, "#!/bin/sh\necho 'my-other-tool 9.9.9'\n");
        assert!(!is_codex_cli(&unrelated));
        assert_eq!(newer_global_codex_with(&server, &unrelated), None);

        let newer_bin = dir.join("codex-newer");
        write_script(&newer_bin, "#!/bin/sh\necho 'codex-cli 0.177.1'\n");
        assert!(is_codex_cli(&newer_bin));
        assert_eq!(
            newer_global_codex_with(&server, &newer_bin).as_deref(),
            Some(newer_bin.to_string_lossy().as_ref())
        );

        // Symlink retargeting (like `brew upgrade codex`) invalidates the version cache.
        let v_old = dir.join("cellar-0.176.1");
        let v_new = dir.join("cellar-0.177.3");
        write_script(&v_old, "#!/bin/sh\necho 'codex-cli 0.176.1'\n");
        write_script(&v_new, "#!/bin/sh\necho 'codex-cli 0.177.3'\n");
        let link = dir.join("codex");
        std::os::unix::fs::symlink(&v_old, &link).unwrap();
        assert_eq!(newer_global_codex_with(&server, &link), None);

        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&v_new, &link).unwrap();
        assert_eq!(newer_global_codex_with(&server, &link).as_deref(), Some(link.to_string_lossy().as_ref()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
