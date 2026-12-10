use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use alton_proto::{Canvas, CanvasShareResult, build_standalone_canvas_html};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::process::Command;

const SHARE_TIMEOUT: Duration = Duration::from_secs(90);
const TEMPORARY_TTL_MS: u64 = 60 * 60 * 1000;
const COMPATIBILITY_DATE: &str = "2026-01-01";
static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

/// Cloudflare/Wrangler environment variables that must be stripped so `wrangler deploy --temporary`
/// always runs unauthenticated against Cloudflare Drop instead of failing against a logged-in
/// account or reading a user's unrelated Wrangler config.
const STRIPPED_CLOUDFLARE_ENV_VARS: &[&str] = &[
    "CLOUDFLARE_API_TOKEN",
    "CLOUDFLARE_API_KEY",
    "CLOUDFLARE_EMAIL",
    "CLOUDFLARE_ACCOUNT_ID",
    "CLOUDFLARE_ENV",
    "CLOUDFLARE_API_HEADERS",
    "CLOUDFLARE_ACCESS_CLIENT_ID",
    "CLOUDFLARE_ACCESS_CLIENT_SECRET",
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
    /// directory while preserving package manager caches and tool-manager paths. Required when a
    /// legacy `~/.wrangler` directory exists or Wrangler ignores `XDG_CONFIG_HOME` on the host OS.
    FullHome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Runner {
    name: &'static str,
    program: PathBuf,
    args: &'static [&'static str],
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Publishes a standalone HTML snapshot of `canvas` to Cloudflare's temporary Workers deployment
/// backend (the same 60-minute + claim-URL system behind `https://www.cloudflare.com/drop/`).
pub(super) async fn publish_canvas(canvas: &Canvas, theme: Option<&Value>) -> Result<CanvasShareResult> {
    let runners = discover_runners();
    if runners.is_empty() {
        bail!(
            "Cloudflare Wrangler is not installed and no package runner (npx, bunx, pnpm) was found. \
             Export the standalone HTML instead and drop it onto cloudflare.com/drop."
        );
    }

    let standalone_html = build_standalone_canvas_html(&canvas.html, &canvas.title, &canvas.state, theme);
    let worker_name = worker_name_for(&canvas.title, &canvas.id);
    let staging = create_staging_dir(&worker_name, &standalone_html)?;
    let real_home = real_home_dir();

    let (url, claim_url, runner) = deploy_with_runners(&runners, &staging.0, real_home.as_deref()).await?;
    let expires_at = now_ms().saturating_add(TEMPORARY_TTL_MS);
    Ok(CanvasShareResult { url, claim_url, expires_at: Some(expires_at), runner: runner.to_owned() })
}

async fn deploy_with_runners(
    runners: &[Runner],
    staging_dir: &Path,
    real_home: Option<&Path>,
) -> Result<(String, Option<String>, &'static str)> {
    let initial_isolation =
        if has_legacy_wrangler_home(real_home) { AuthIsolation::FullHome } else { AuthIsolation::XdgOnly };

    let mut last_err: Option<anyhow::Error> = None;
    for (idx, runner) in runners.iter().enumerate() {
        let attempt = match run_deploy(runner, staging_dir, initial_isolation, real_home).await {
            Ok(urls) => Ok(urls),
            Err(err)
                if initial_isolation == AuthIsolation::XdgOnly
                    && looks_like_already_authenticated(&err.to_string()) =>
            {
                run_deploy(runner, staging_dir, AuthIsolation::FullHome, real_home).await
            }
            Err(err) => Err(err),
        };

        match attempt {
            Ok((url, claim_url)) => return Ok((url, claim_url, runner.name)),
            Err(err) => {
                let has_next = idx + 1 < runners.len();
                let is_old_global_wrangler =
                    runner.name == "wrangler" && has_next && looks_like_unsupported_temporary_flag(&err.to_string());
                let is_missing_runner = has_next
                    && err.chain().any(|cause| {
                        cause.downcast_ref::<std::io::Error>().is_some_and(|io_err| {
                            matches!(io_err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied)
                        })
                    });
                if is_old_global_wrangler || is_missing_runner {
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
    let specs: &[(&'static str, &'static [&'static str])] = &[
        ("wrangler", &["deploy", "--temporary"]),
        ("bunx", &["wrangler@latest", "deploy", "--temporary"]),
        ("npx", &["--yes", "wrangler@latest", "deploy", "--temporary"]),
        ("pnpm", &["dlx", "wrangler@latest", "deploy", "--temporary"]),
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

fn create_staging_dir(worker_name: &str, html: &str) -> Result<TempDirGuard> {
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("alton-canvas-share-{}-{}-{}", std::process::id(), now_ms(), seq));
    std::fs::create_dir_all(&dir).context("Could not prepare temporary folder for canvas publish")?;
    let guard = TempDirGuard(dir.clone());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .context("Could not restrict permissions on temporary canvas publish folder")?;
    }
    let public = dir.join("public");
    std::fs::create_dir_all(&public).context("Could not prepare temporary public folder for canvas publish")?;
    std::fs::create_dir_all(dir.join("xdg-config")).context("Could not prepare isolated Wrangler config folder")?;
    std::fs::create_dir_all(dir.join("home")).context("Could not prepare isolated home folder")?;
    #[cfg(windows)]
    std::fs::create_dir_all(dir.join("appdata")).context("Could not prepare isolated AppData folder")?;
    std::fs::write(public.join("index.html"), html).context("Could not write standalone canvas HTML")?;
    let config = json!({
        "name": worker_name,
        "compatibility_date": COMPATIBILITY_DATE,
        "assets": {
            "directory": "./public"
        }
    });
    std::fs::write(dir.join("wrangler.jsonc"), serde_json::to_string_pretty(&config)?)
        .context("Could not write temporary Wrangler configuration")?;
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

fn has_legacy_wrangler_home(real_home: Option<&Path>) -> bool {
    real_home.is_some_and(|dir| dir.join(".wrangler").is_dir())
}

fn env_is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

fn preserve_path_if_exists(cmd: &mut Command, var: &str, path: PathBuf) {
    if !env_is_set(var) && path.exists() {
        cmd.env(var, path);
    }
}

fn apply_isolated_auth_env(cmd: &mut Command, staging_dir: &Path, isolation: AuthIsolation, real_home: Option<&Path>) {
    for var in STRIPPED_CLOUDFLARE_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd.env("NO_COLOR", "1")
        .env("CI", "1")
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
    cmd.env("XDG_CONFIG_HOME", staging_dir.join("xdg-config"));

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

        let isolated_home = staging_dir.join("home");
        cmd.env("HOME", &isolated_home);
        #[cfg(windows)]
        {
            cmd.env("USERPROFILE", &isolated_home);
            cmd.env("APPDATA", staging_dir.join("appdata"));
        }
    }
}

async fn run_deploy(
    runner: &Runner,
    staging_dir: &Path,
    isolation: AuthIsolation,
    real_home: Option<&Path>,
) -> Result<(String, Option<String>)> {
    let mut cmd = Command::new(&runner.program);
    cmd.args(runner.args)
        .current_dir(staging_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    apply_isolated_auth_env(&mut cmd, staging_dir, isolation, real_home);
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

    parse_wrangler_output(&combined).ok_or_else(|| {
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
        "alton-canvas".to_owned()
    } else if slug.starts_with("alton-") {
        slug.to_owned()
    } else {
        format!("alton-{slug}")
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

fn parse_wrangler_output(raw: &str) -> Option<(String, Option<String>)> {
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

fn looks_like_unsupported_temporary_flag(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("unknown argument: temporary")
        || lower.contains("unknown arguments: temporary")
        || lower.contains("unknown option '--temporary'")
        || lower.contains("unexpected argument '--temporary'")
}

fn looks_like_already_authenticated(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("already authenticated with cloudflare")
        || lower.contains("temporary preview accounts are only for unauthenticated use")
        || (lower.contains("already authenticated") && lower.contains("--temporary"))
}

fn summarize_error(raw: &str) -> String {
    let cleaned = strip_ansi(raw);
    let lines: Vec<&str> = cleaned.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let best = lines
        .iter()
        .rev()
        .find(|line| {
            let l = line.to_ascii_lowercase();
            l.contains("error") || l.contains("unknown argument") || l.contains("failed") || l.contains("not found")
        })
        .or_else(|| lines.last())
        .copied()
        .unwrap_or("unexpected Wrangler output");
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
    fn parses_wrangler_temporary_output_with_ansi_and_claim_url() {
        let sample = "\x1b[32mTotal Upload:\x1b[0m 12.40 KiB / gzip: 4.10 KiB\n\
                      Uploaded alton-pricing-calc (1.23 sec)\n\
                      Deployed alton-pricing-calc triggers (0.45 sec)\n\
                        \x1b[4mhttps://alton-pricing-calc.temp-abc123.workers.dev\x1b[0m\n\
                        Claim URL: https://dash.cloudflare.com/claim?token=secret_tok_99\n";
        let (url, claim) = parse_wrangler_output(sample).expect("parsed urls");
        assert_eq!(url, "https://alton-pricing-calc.temp-abc123.workers.dev");
        assert_eq!(claim.as_deref(), Some("https://dash.cloudflare.com/claim?token=secret_tok_99"));
    }

    #[test]
    fn parses_workers_url_even_without_claim_url() {
        let sample = "Published my-site\n  https://alton-demo.xyz.workers.dev.\n";
        let (url, claim) = parse_wrangler_output(sample).expect("parsed workers url");
        assert_eq!(url, "https://alton-demo.xyz.workers.dev");
        assert_eq!(claim, None);
    }

    #[test]
    fn sanitizes_worker_names_to_valid_cloudflare_slugs() {
        assert_eq!(worker_name_for("Pricing Calculator", "pricing_calc"), "alton-pricing-calc");
        assert_eq!(worker_name_for("My App!!!", ""), "alton-my-app");
        assert_eq!(worker_name_for("alton-demo", "alton-demo"), "alton-demo");
        assert_eq!(worker_name_for("???", ""), "alton-canvas");
    }

    #[test]
    fn detects_older_wrangler_missing_temporary_flag() {
        assert!(looks_like_unsupported_temporary_flag("ERROR: Unknown argument: temporary"));
        assert!(!looks_like_unsupported_temporary_flag("network unreachable"));
    }

    #[test]
    fn detects_already_authenticated_temporary_error() {
        assert!(looks_like_already_authenticated(
            "Cloudflare publish failed via bunx: ✘ [ERROR] You're already authenticated with Cloudflare, so `--temporary` can't be used. Temporary preview accounts are only for unauthenticated use."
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
    async fn retries_with_isolated_home_when_wrangler_sees_existing_auth() {
        use std::os::unix::fs::PermissionsExt;

        let staging = create_staging_dir("alton-test", "<h1>hi</h1>").expect("staging dir");
        let fake_home = staging.0.join("real-home");
        std::fs::create_dir_all(fake_home.join(".bun").join("install").join("cache")).unwrap();
        std::fs::write(fake_home.join(".npmrc"), "registry=https://example.invalid\n").unwrap();

        let script = staging.0.join("fake-wrangler.sh");
        let body = format!(
            "#!/bin/sh\n\
             if [ -n \"$CLOUDFLARE_API_TOKEN\" ] || [ \"$CLOUDFLARE_AUTH_USE_KEYRING\" != \"false\" ]; then\n\
               echo '✘ [ERROR] leaked cloudflare auth env' >&2\n\
               exit 1\n\
             fi\n\
             if [ \"$XDG_CONFIG_HOME\" != \"{xdg}\" ]; then\n\
               echo '✘ [ERROR] XDG_CONFIG_HOME not isolated' >&2\n\
               exit 1\n\
             fi\n\
             if [ \"$HOME\" != \"{iso_home}\" ]; then\n\
               echo \"✘ [ERROR] You're already authenticated with Cloudflare, so \\`--temporary\\` can't be used. Temporary preview accounts are only for unauthenticated use.\" >&2\n\
               exit 1\n\
             fi\n\
             if [ -z \"$BUN_INSTALL\" ] || [ -z \"$npm_config_userconfig\" ]; then\n\
               echo '✘ [ERROR] expected preserved package manager paths' >&2\n\
               exit 1\n\
             fi\n\
             echo 'https://alton-test.temp-abc.workers.dev'\n\
             echo 'Claim URL: https://dash.cloudflare.com/claim?token=ok'\n",
            xdg = staging.0.join("xdg-config").display(),
            iso_home = staging.0.join("home").display(),
        );
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let runner = Runner { name: "bunx", program: script, args: &["wrangler@latest", "deploy", "--temporary"] };
        let (url, claim, name) =
            deploy_with_runners(&[runner], &staging.0, Some(&fake_home)).await.expect("fallback succeeds");
        assert_eq!(name, "bunx");
        assert_eq!(url, "https://alton-test.temp-abc.workers.dev");
        assert_eq!(claim.as_deref(), Some("https://dash.cloudflare.com/claim?token=ok"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn uses_isolated_home_immediately_when_legacy_wrangler_dir_exists() {
        use std::os::unix::fs::PermissionsExt;

        let staging = create_staging_dir("alton-legacy", "<h1>hi</h1>").expect("staging dir");
        let fake_home = staging.0.join("real-home");
        std::fs::create_dir_all(fake_home.join(".wrangler").join("config")).unwrap();

        let script = staging.0.join("fake-wrangler-legacy.sh");
        let calls_file = staging.0.join("calls.log");
        let body = format!(
            "#!/bin/sh\n\
             echo call >> \"{calls}\"\n\
             if [ \"$HOME\" != \"{iso_home}\" ]; then\n\
               echo '✘ [ERROR] expected FullHome on first attempt' >&2\n\
               exit 1\n\
             fi\n\
             echo 'https://alton-legacy.temp-xyz.workers.dev'\n",
            calls = calls_file.display(),
            iso_home = staging.0.join("home").display(),
        );
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let runner = Runner { name: "wrangler", program: script, args: &["deploy", "--temporary"] };
        let (url, _, _) =
            deploy_with_runners(&[runner], &staging.0, Some(&fake_home)).await.expect("legacy home isolated");
        assert_eq!(url, "https://alton-legacy.temp-xyz.workers.dev");
        let calls = std::fs::read_to_string(&calls_file).unwrap();
        assert_eq!(calls.lines().count(), 1);
        let mode = std::fs::metadata(&staging.0).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "staging dir must be mode 0700");
    }

    #[tokio::test]
    async fn falls_back_to_next_runner_when_first_runner_binary_disappears() {
        let staging = create_staging_dir("alton-missing", "<h1>hi</h1>").expect("staging dir");
        let missing = Runner {
            name: "wrangler",
            program: staging.0.join("does-not-exist-wrangler"),
            args: &["deploy", "--temporary"],
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let fallback_script = staging.0.join("ok-npx.sh");
            std::fs::write(&fallback_script, "#!/bin/sh\necho 'https://alton-missing.temp-ok.workers.dev'\n").unwrap();
            let mut perms = std::fs::metadata(&fallback_script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fallback_script, perms).unwrap();
            let fallback =
                Runner { name: "npx", program: fallback_script, args: &["--yes", "wrangler@latest", "deploy"] };
            let (url, _, used) = deploy_with_runners(&[missing, fallback], &staging.0, None).await.unwrap();
            assert_eq!(used, "npx");
            assert_eq!(url, "https://alton-missing.temp-ok.workers.dev");
        }
    }
}
