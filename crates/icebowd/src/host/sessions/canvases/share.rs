use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Canvas, CanvasShareResult, build_standalone_canvas_html};
use serde_json::Value;
use tokio::process::Command;

const SHARE_TIMEOUT: Duration = Duration::from_secs(90);
const TEMPORARY_TTL_MS: u64 = 60 * 60 * 1000;
static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

/// Cloudflare CLI environment variables that must be stripped so `cf deploy ./public
/// --temporary-account` always runs unauthenticated against Cloudflare Drop instead of failing
/// against a logged-in account or reading unrelated user configuration.
const STRIPPED_CLOUDFLARE_ENV_VARS: &[&str] = &[
    "CLOUDFLARE_API_TOKEN",
    "CLOUDFLARE_API_KEY",
    "CLOUDFLARE_EMAIL",
    "CLOUDFLARE_ACCOUNT_ID",
    "CLOUDFLARE_ENV",
    "CLOUDFLARE_API_HEADERS",
    "CLOUDFLARE_ACCESS_CLIENT_ID",
    "CLOUDFLARE_ACCESS_CLIENT_SECRET",
    "CLOUDFLARE_AUTH_PROFILE",
    "CLOUDFLARE_COMPLIANCE_REGION",
    "CLOUDFLARE_CI_OVERRIDE_WORKER_NAME",
    "CF_API_TOKEN",
    "CF_API_KEY",
    "CF_EMAIL",
    "CF_ACCOUNT_ID",
    "WRANGLER_HOME",
    "WRANGLER_CONFIG_PATH",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthIsolation {
    /// Strips Cloudflare auth env vars and points `XDG_CONFIG_HOME` at an empty staging directory
    /// while leaving `HOME` intact so package manager caches, registries, and shims work natively.
    XdgOnly,
    /// Additionally points `HOME` (and `USERPROFILE`/`APPDATA` on Windows) at an empty staging
    /// directory while preserving package manager caches and tool-manager paths. Used as a fallback
    /// if the CLI still detects existing credentials outside `XDG_CONFIG_HOME`.
    FullHome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Runner {
    name: &'static str,
    program: PathBuf,
    args: &'static [&'static str],
}

struct StagingDir {
    root: PathBuf,
    project_dir: PathBuf,
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Publishes a standalone HTML snapshot of `canvas` to Cloudflare's temporary Workers deployment
/// backend (the same 60-minute + claim-URL system behind `https://www.cloudflare.com/drop/`).
pub(super) async fn publish_canvas(canvas: &Canvas, theme: Option<&Value>) -> Result<CanvasShareResult> {
    let runners = discover_runners();
    if runners.is_empty() {
        bail!(
            "Cloudflare CLI (cf) is not installed and no package runner (npx, bunx, pnpm) was found. \
             Export the standalone HTML instead and drop it onto cloudflare.com/drop."
        );
    }

    let standalone_html = build_standalone_canvas_html(&canvas.html, &canvas.title, &canvas.state, theme);
    let worker_name = worker_name_for(&canvas.title, &canvas.id);
    let staging = create_staging_dir(&worker_name, &standalone_html)?;
    let real_home = real_home_dir();

    let (url, claim_url, runner) =
        deploy_with_runners(&runners, &staging.root, &staging.project_dir, real_home.as_deref()).await?;
    let expires_at = now_ms().saturating_add(TEMPORARY_TTL_MS);
    Ok(CanvasShareResult { url, claim_url, expires_at: Some(expires_at), runner: runner.to_owned() })
}

async fn deploy_with_runners(
    runners: &[Runner],
    staging_root: &Path,
    project_dir: &Path,
    real_home: Option<&Path>,
) -> Result<(String, Option<String>, &'static str)> {
    let mut last_err: Option<anyhow::Error> = None;
    for (idx, runner) in runners.iter().enumerate() {
        let attempt = match run_deploy(runner, staging_root, project_dir, AuthIsolation::XdgOnly, real_home).await {
            Ok(urls) => Ok(urls),
            Err(err) if looks_like_already_authenticated(&err.to_string()) => {
                run_deploy(runner, staging_root, project_dir, AuthIsolation::FullHome, real_home).await
            }
            Err(err) => Err(err),
        };

        match attempt {
            Ok((url, claim_url)) => return Ok((url, claim_url, runner.name)),
            Err(err) => {
                let has_next = idx + 1 < runners.len();
                let is_incompatible_global_cf = matches!(runner.name, "cloudflare" | "cf")
                    && has_next
                    && looks_like_incompatible_cf_cli(&err.to_string());
                let is_missing_runner = has_next
                    && err.chain().any(|cause| {
                        cause.downcast_ref::<std::io::Error>().is_some_and(|io_err| {
                            matches!(io_err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied)
                        })
                    });
                if is_incompatible_global_cf || is_missing_runner {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("Could not publish canvas to Cloudflare Drop.")))
}

fn discover_runners() -> Vec<Runner> {
    // Prefer the unambiguous `cloudflare` bin alias bundled with the `cf` package before `cf` so a
    // colliding `cf` binary (such as Cloud Foundry CLI) is skipped when `cloudflare` is installed.
    let specs: &[(&'static str, &'static [&'static str])] = &[
        ("cloudflare", &["deploy", "./public", "--temporary-account"]),
        ("cf", &["deploy", "./public", "--temporary-account"]),
        ("bunx", &["cf@latest", "deploy", "./public", "--temporary-account"]),
        ("npx", &["--yes", "cf@latest", "deploy", "./public", "--temporary-account"]),
        ("pnpm", &["dlx", "cf@latest", "deploy", "./public", "--temporary-account"]),
    ];
    let mut found = Vec::new();
    for (name, args) in specs {
        if let Some(program) = find_on_path(name) {
            found.push(Runner { name, program, args });
        }
    }
    found
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    std::env::split_paths(&path)
        .flat_map(|folder| endings.iter().map(move |ending| folder.join(format!("{name}{ending}"))))
        .find(|candidate| candidate.is_file())
}

fn create_staging_dir(worker_name: &str, html: &str) -> Result<StagingDir> {
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("icebow-canvas-share-{}-{}-{}", std::process::id(), now_ms(), seq));
    std::fs::create_dir_all(&root).context("Could not prepare temporary folder for canvas publish")?;
    // `cf deploy ./public` derives the Worker name from the working directory basename when no
    // `cloudflare.config.ts` or `package.json` is present.
    let project_dir = root.join(worker_name);
    let guard = StagingDir { root: root.clone(), project_dir: project_dir.clone() };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .context("Could not restrict permissions on temporary canvas publish folder")?;
    }
    let public = project_dir.join("public");
    std::fs::create_dir_all(&public).context("Could not prepare temporary public folder for canvas publish")?;
    std::fs::create_dir_all(root.join("xdg-config")).context("Could not prepare isolated Cloudflare config folder")?;
    std::fs::create_dir_all(root.join("home")).context("Could not prepare isolated home folder")?;
    #[cfg(windows)]
    std::fs::create_dir_all(root.join("appdata")).context("Could not prepare isolated AppData folder")?;
    std::fs::write(public.join("index.html"), html).context("Could not write standalone canvas HTML")?;
    Ok(guard)
}

fn real_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from)
    }
}

fn env_is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

fn preserve_path_if_exists(cmd: &mut Command, var: &str, path: PathBuf) {
    if !env_is_set(var) && path.exists() {
        cmd.env(var, path);
    }
}

fn apply_isolated_auth_env(cmd: &mut Command, staging_root: &Path, isolation: AuthIsolation, real_home: Option<&Path>) {
    for var in STRIPPED_CLOUDFLARE_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd.env("NO_COLOR", "1")
        .env("CI", "1")
        .env("CF_SEND_TELEMETRY", "false")
        .env("WRANGLER_SEND_METRICS", "false")
        .env("WRANGLER_SEND_ERROR_REPORTS", "false")
        .env("CLOUDFLARE_AUTH_USE_KEYRING", "false");

    // Preserve mise config before redirecting XDG_CONFIG_HOME so mise-managed runners still resolve.
    if !env_is_set("MISE_CONFIG_DIR") {
        let prev_xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| real_home.map(|h| h.join(".config")));
        if let Some(mise_cfg) = prev_xdg.map(|d| d.join("mise")).filter(|p| p.is_dir()) {
            cmd.env("MISE_CONFIG_DIR", mise_cfg);
        }
    }
    cmd.env("XDG_CONFIG_HOME", staging_root.join("xdg-config"));

    if isolation == AuthIsolation::FullHome {
        if let Some(home) = real_home {
            preserve_path_if_exists(cmd, "BUN_INSTALL", home.join(".bun"));
            preserve_path_if_exists(cmd, "BUN_INSTALL_CACHE_DIR", home.join(".bun").join("install").join("cache"));
            if !env_is_set("npm_config_cache") && !env_is_set("NPM_CONFIG_CACHE") {
                let npm_cache = home.join(".npm");
                if npm_cache.exists() {
                    cmd.env("npm_config_cache", npm_cache);
                }
            }
            if !env_is_set("npm_config_userconfig") && !env_is_set("NPM_CONFIG_USERCONFIG") {
                let npmrc = home.join(".npmrc");
                if npmrc.is_file() {
                    cmd.env("npm_config_userconfig", npmrc);
                }
            }
            preserve_path_if_exists(cmd, "VOLTA_HOME", home.join(".volta"));
            preserve_path_if_exists(cmd, "ASDF_DATA_DIR", home.join(".asdf"));
            preserve_path_if_exists(cmd, "MISE_DATA_DIR", home.join(".local").join("share").join("mise"));
            preserve_path_if_exists(cmd, "XDG_CACHE_HOME", home.join(".cache"));
            #[cfg(target_os = "macos")]
            preserve_path_if_exists(cmd, "PNPM_HOME", home.join("Library").join("pnpm"));
            #[cfg(all(unix, not(target_os = "macos")))]
            preserve_path_if_exists(cmd, "PNPM_HOME", home.join(".local").join("share").join("pnpm"));
        }

        let isolated_home = staging_root.join("home");
        cmd.env("HOME", &isolated_home);
        #[cfg(windows)]
        {
            cmd.env("USERPROFILE", &isolated_home);
            cmd.env("APPDATA", staging_root.join("appdata"));
        }
    }
}

async fn run_deploy(
    runner: &Runner,
    staging_root: &Path,
    project_dir: &Path,
    isolation: AuthIsolation,
    real_home: Option<&Path>,
) -> Result<(String, Option<String>)> {
    let mut cmd = Command::new(&runner.program);
    cmd.args(runner.args)
        .current_dir(project_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    apply_isolated_auth_env(&mut cmd, staging_root, isolation, real_home);
    crate::http::apply_proxy_env(&mut cmd);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = tokio::time::timeout(SHARE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("Publishing via {} timed out after {}s.", runner.name, SHARE_TIMEOUT.as_secs()))?
        .with_context(|| format!("Could not start {}", runner.name))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}");

    if !output.status.success() {
        let detail = summarize_error(&combined);
        bail!("Cloudflare publish failed via {}: {detail}", runner.name);
    }

    parse_cf_output(&combined).ok_or_else(|| {
        let detail = summarize_error(&combined);
        anyhow::anyhow!("Published via {}, but could not read the live workers.dev URL ({detail}).", runner.name)
    })
}

fn worker_name_for(title: &str, id: &str) -> String {
    let source = if !id.trim().is_empty() { id.trim() } else { title.trim() };
    let mut slug = String::with_capacity(48);
    let mut last_dash = false;
    for ch in source.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "icebow-canvas".to_owned()
    } else if slug.starts_with("icebow-") {
        slug.to_owned()
    } else {
        format!("icebow-{slug}")
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn clean_url_token(raw: &str) -> &str {
    raw.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | '.' | ';'))
}

fn is_workers_dev_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_no_port = host.split(':').next().unwrap_or("");
    host_no_port.ends_with(".workers.dev") && host_no_port.len() > ".workers.dev".len()
}

fn is_claim_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://dash.cloudflare.com/")
        && (lower.contains("claim") || lower.contains("temporary") || lower.contains("token="))
}

fn parse_cf_output(raw: &str) -> Option<(String, Option<String>)> {
    let cleaned = strip_ansi(raw);
    let mut workers_url: Option<String> = None;
    let mut claim_url: Option<String> = None;
    let mut fallback_dash_url: Option<String> = None;

    for line in cleaned.lines() {
        let lower_line = line.to_ascii_lowercase();
        for token in line.split_whitespace() {
            let candidate = clean_url_token(token);
            if !candidate.starts_with("https://") {
                continue;
            }
            if workers_url.is_none() && is_workers_dev_url(candidate) {
                workers_url = Some(candidate.to_owned());
            } else if claim_url.is_none() && is_claim_url(candidate) {
                claim_url = Some(candidate.to_owned());
            } else if fallback_dash_url.is_none()
                && candidate.starts_with("https://dash.cloudflare.com/")
                && lower_line.contains("claim")
            {
                fallback_dash_url = Some(candidate.to_owned());
            }
        }
    }

    workers_url.map(|url| (url, claim_url.or(fallback_dash_url)))
}

fn looks_like_incompatible_cf_cli(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("unknown argument: temporary-account")
        || lower.contains("unknown arguments: temporary-account")
        || lower.contains("unknown option '--temporary-account'")
        || lower.contains("unexpected argument '--temporary-account'")
        || lower.contains("not a registered command")
        || lower.contains("unknown command")
        || lower.contains("flag provided but not defined")
}

fn looks_like_already_authenticated(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("already authenticated with cloudflare")
        || lower.contains("temporary preview accounts are only for unauthenticated use")
        || (lower.contains("already authenticated")
            && (lower.contains("--temporary-account") || lower.contains("--temporary")))
}

fn summarize_error(raw: &str) -> String {
    let cleaned = strip_ansi(raw);
    let lines: Vec<&str> = cleaned.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let best = lines
        .iter()
        .rev()
        .find(|line| {
            let l = line.to_ascii_lowercase();
            l.contains("error")
                || l.contains("unknown argument")
                || l.contains("unknown command")
                || l.contains("not a registered command")
                || l.contains("failed")
                || l.contains("not found")
        })
        .or_else(|| lines.last())
        .copied()
        .unwrap_or("unexpected cf output");
    let mut summary = best.to_owned();
    if summary.len() > 220 {
        let mut cut = 217;
        while cut > 0 && !summary.is_char_boundary(cut) {
            cut -= 1;
        }
        summary.truncate(cut);
        summary.push_str("...");
    }
    summary
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cf_temporary_output_with_ansi_box_drawing_and_claim_url() {
        let sample = "├  Deploy\n\
                      │  Temporary account ready:\n\
                      │    Account: temp-abc123 (created)\n\
                      │    Claim within: 60 minutes\n\
                      │    Claim URL: https://dash.cloudflare.com/claim-preview?claimToken=secret_tok_99\n\
                      │  \x1b[32mTotal Upload:\x1b[0m 12.40 KiB / gzip: 4.10 KiB\n\
                      │  Deployed icebow-pricing-calc triggers (0.45 sec)\n\
                      │    \x1b[4mhttps://icebow-pricing-calc.temp-abc123.workers.dev\x1b[0m\n";
        let (url, claim) = parse_cf_output(sample).expect("parsed urls");
        assert_eq!(url, "https://icebow-pricing-calc.temp-abc123.workers.dev");
        assert_eq!(claim.as_deref(), Some("https://dash.cloudflare.com/claim-preview?claimToken=secret_tok_99"));
    }

    #[test]
    fn parses_workers_url_even_without_claim_url() {
        let sample = "Published my-site\n  https://icebow-demo.xyz.workers.dev.\n";
        let (url, claim) = parse_cf_output(sample).expect("parsed workers url");
        assert_eq!(url, "https://icebow-demo.xyz.workers.dev");
        assert_eq!(claim, None);
    }

    #[test]
    fn sanitizes_worker_names_to_valid_cloudflare_slugs() {
        assert_eq!(worker_name_for("Pricing Calculator", "pricing_calc"), "icebow-pricing-calc");
        assert_eq!(worker_name_for("My App!!!", ""), "icebow-my-app");
        assert_eq!(worker_name_for("icebow-demo", "icebow-demo"), "icebow-demo");
        assert_eq!(worker_name_for("???", ""), "icebow-canvas");
    }

    #[test]
    fn detects_incompatible_global_cf_binaries() {
        assert!(looks_like_incompatible_cf_cli("ERROR: Unknown argument: temporary-account"));
        assert!(looks_like_incompatible_cf_cli("FAILED\n'deploy' is not a registered command. See 'cf help -a'"));
        assert!(looks_like_incompatible_cf_cli("Incorrect Usage: flag provided but not defined: -temporary-account"));
        assert!(!looks_like_incompatible_cf_cli("network unreachable"));
    }

    #[test]
    fn detects_already_authenticated_temporary_error() {
        assert!(looks_like_already_authenticated(
            "Cloudflare publish failed via bunx: You're already authenticated with Cloudflare, so `--temporary-account` can't be used. Temporary preview accounts are only for unauthenticated use."
        ));
        assert!(looks_like_already_authenticated("Temporary preview accounts are only for unauthenticated use."));
        assert!(!looks_like_already_authenticated("network unreachable"));
    }

    #[test]
    fn summarizes_long_multibyte_errors_without_panicking() {
        let long = format!("✘ [ERROR] {}结束", "あ".repeat(120));
        let summary = summarize_error(&long);
        assert!(summary.ends_with("..."));
        assert!(summary.len() <= 220);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn retries_with_isolated_home_when_cf_sees_existing_auth() {
        use std::os::unix::fs::PermissionsExt;

        let staging = create_staging_dir("icebow-test", "<h1>hi</h1>").expect("staging dir");
        assert_eq!(staging.project_dir.file_name().and_then(|n| n.to_str()), Some("icebow-test"));
        assert!(staging.project_dir.join("public").join("index.html").is_file());
        let mode = std::fs::metadata(&staging.root).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "staging root must be mode 0700");

        let fake_home = staging.root.join("real-home");
        std::fs::create_dir_all(fake_home.join(".bun").join("install").join("cache")).unwrap();
        std::fs::write(fake_home.join(".npmrc"), "registry=https://example.invalid\n").unwrap();

        let script = staging.root.join("fake-cf.sh");
        let body = format!(
            "#!/bin/sh\n\
             if [ -n \"$CLOUDFLARE_API_TOKEN\" ] || [ -n \"$CLOUDFLARE_AUTH_PROFILE\" ] || [ \"$CF_SEND_TELEMETRY\" != \"false\" ] || [ \"$CLOUDFLARE_AUTH_USE_KEYRING\" != \"false\" ]; then\n\
               echo 'Error: leaked cloudflare auth or telemetry env' >&2\n\
               exit 1\n\
             fi\n\
             if [ \"$XDG_CONFIG_HOME\" != \"{xdg}\" ]; then\n\
               echo 'Error: XDG_CONFIG_HOME not isolated' >&2\n\
               exit 1\n\
             fi\n\
             if [ \"$HOME\" != \"{iso_home}\" ]; then\n\
               echo \"You're already authenticated with Cloudflare, so \\`--temporary-account\\` can't be used. Temporary preview accounts are only for unauthenticated use.\" >&2\n\
               exit 1\n\
             fi\n\
             if [ -z \"$BUN_INSTALL\" ] || [ -z \"$npm_config_userconfig\" ]; then\n\
               echo 'Error: expected preserved package manager paths' >&2\n\
               exit 1\n\
             fi\n\
             echo '│  https://icebow-test.temp-abc.workers.dev'\n\
             echo '│  Claim URL: https://dash.cloudflare.com/claim-preview?claimToken=ok'\n",
            xdg = staging.root.join("xdg-config").display(),
            iso_home = staging.root.join("home").display(),
        );
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let runner =
            Runner { name: "bunx", program: script, args: &["cf@latest", "deploy", "./public", "--temporary-account"] };
        let (url, claim, name) = deploy_with_runners(&[runner], &staging.root, &staging.project_dir, Some(&fake_home))
            .await
            .expect("fallback succeeds");
        assert_eq!(name, "bunx");
        assert_eq!(url, "https://icebow-test.temp-abc.workers.dev");
        assert_eq!(claim.as_deref(), Some("https://dash.cloudflare.com/claim-preview?claimToken=ok"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn falls_back_when_global_cf_is_not_cloudflare_cli() {
        use std::os::unix::fs::PermissionsExt;

        let staging = create_staging_dir("icebow-collide", "<h1>hi</h1>").expect("staging dir");
        let cloud_foundry = staging.root.join("fake-cloudfoundry-cf.sh");
        std::fs::write(&cloud_foundry, "#!/bin/sh\necho \"'deploy' is not a registered command.\" >&2\nexit 1\n")
            .unwrap();
        let mut perms = std::fs::metadata(&cloud_foundry).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&cloud_foundry, perms).unwrap();

        let fallback_script = staging.root.join("ok-npx.sh");
        std::fs::write(&fallback_script, "#!/bin/sh\necho 'https://icebow-collide.temp-ok.workers.dev'\n").unwrap();
        let mut perms = std::fs::metadata(&fallback_script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fallback_script, perms).unwrap();

        let colliding =
            Runner { name: "cf", program: cloud_foundry, args: &["deploy", "./public", "--temporary-account"] };
        let fallback = Runner {
            name: "npx",
            program: fallback_script,
            args: &["--yes", "cf@latest", "deploy", "./public", "--temporary-account"],
        };
        let (url, _, used) =
            deploy_with_runners(&[colliding, fallback], &staging.root, &staging.project_dir, None).await.unwrap();
        assert_eq!(used, "npx");
        assert_eq!(url, "https://icebow-collide.temp-ok.workers.dev");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn falls_back_to_next_runner_when_first_runner_binary_disappears() {
        use std::os::unix::fs::PermissionsExt;

        let staging = create_staging_dir("icebow-missing", "<h1>hi</h1>").expect("staging dir");
        let missing = Runner {
            name: "cloudflare",
            program: staging.root.join("does-not-exist-cloudflare"),
            args: &["deploy", "./public", "--temporary-account"],
        };
        let fallback_script = staging.root.join("ok-npx.sh");
        std::fs::write(&fallback_script, "#!/bin/sh\necho 'https://icebow-missing.temp-ok.workers.dev'\n").unwrap();
        let mut perms = std::fs::metadata(&fallback_script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fallback_script, perms).unwrap();
        let fallback = Runner {
            name: "npx",
            program: fallback_script,
            args: &["--yes", "cf@latest", "deploy", "./public", "--temporary-account"],
        };
        let (url, _, used) =
            deploy_with_runners(&[missing, fallback], &staging.root, &staging.project_dir, None).await.unwrap();
        assert_eq!(used, "npx");
        assert_eq!(url, "https://icebow-missing.temp-ok.workers.dev");
    }
}
