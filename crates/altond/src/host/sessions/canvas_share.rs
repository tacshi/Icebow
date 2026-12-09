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

    let mut last_err: Option<anyhow::Error> = None;
    for (idx, runner) in runners.iter().enumerate() {
        match run_deploy(runner, &staging.0).await {
            Ok((url, claim_url)) => {
                let expires_at = now_ms().saturating_add(TEMPORARY_TTL_MS);
                return Ok(CanvasShareResult {
                    url,
                    claim_url,
                    expires_at: Some(expires_at),
                    runner: runner.name.to_owned(),
                });
            }
            Err(err) => {
                let is_old_global_wrangler = runner.name == "wrangler"
                    && idx + 1 < runners.len()
                    && looks_like_unsupported_temporary_flag(&err.to_string());
                if is_old_global_wrangler {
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
    let public = dir.join("public");
    std::fs::create_dir_all(&public).context("Could not prepare temporary folder for canvas publish")?;
    let guard = TempDirGuard(dir.clone());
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

async fn run_deploy(runner: &Runner, staging_dir: &Path) -> Result<(String, Option<String>)> {
    let mut cmd = Command::new(&runner.program);
    cmd.args(runner.args)
        .current_dir(staging_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env("NO_COLOR", "1")
        .env("CI", "1")
        .env("WRANGLER_SEND_METRICS", "false");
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
        summary.truncate(217);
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
}
