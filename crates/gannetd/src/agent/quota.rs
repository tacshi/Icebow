//! How Gannet reads each agent's remaining quota, reset timers, and provider-granted reset tickets.
//!
//! - **Codex**: asks Codex's own `codex app-server` over stdio (`account/rateLimits/read`), so
//!   Gannet never touches OpenAI credentials.
//! - **Claude Code**: asks Claude Code's own CLI over stdio (`control_request` `get_usage`, the
//!   same protocol T3 Code uses) so Claude handles Keychain access and token refresh itself; falls
//!   back to Anthropic's OAuth usage endpoint if an older CLI lacks `get_usage`.
//! - **Antigravity**: reads `agy`'s Google OAuth sign-in ephemerally from the system keyring
//!   (refreshing ephemerally on expiry/401 without modifying stored credentials) and queries Google's
//!   Cloud Code `loadCodeAssist` + `retrieveUserQuotaSummary` endpoints (as OpenUsage does).
//! - **Others**: records spent state and reset times passively when a turn reports a rate-limit
//!   error (`Out::Spent`).

use std::{collections::HashMap, path::Path, process::Stdio, sync::Arc, time::Duration};

use gannet_proto::{AgentQuota, Bytes, QuotaCredits, QuotaWindow, ResetTicket, ResetTickets};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

use super::{
    account::{AGY, CLAUDE, CODEX, codex_cli},
    install::on_path,
};
use crate::projects::home_dir;

const ASKED_FOR: Duration = Duration::from_secs(20);
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// OpenAI sells ChatGPT credits at 4¢ each; Codex reports only the count.
const CODEX_CREDIT_USD: f64 = 0.04;
/// Matches OpenUsage's Claude CLI user agent so Anthropic's OAuth usage fallback isn't rejected.
const CLAUDE_FALLBACK_USER_AGENT: &str = "claude-cli/2.1.294 (external, cli)";

/// Google OAuth installed-application credentials shipped by Antigravity (same as OpenUsage).
const ANTIGRAVITY_CLIENT_ID: &str = "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com";
const ANTIGRAVITY_CLIENT_SECRET: &str = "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";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const CLOUD_CODE_PROD_URL: &str = "https://cloudcode-pa.googleapis.com";
const CLOUD_CODE_DAILY_URL: &str = "https://daily-cloudcode-pa.googleapis.com";
const LOAD_CODE_ASSIST_PATH: &str = "/v1internal:loadCodeAssist";
const QUOTA_SUMMARY_PATH: &str = "/v1internal:retrieveUserQuotaSummary";
const GO_KEYRING_B64_PREFIX: &str = "go-keyring-base64:";
const REFRESH_MARGIN_MS: u64 = 60_000;
const ARGON_GROUP_NAME: &str = "Gemini 4 Argon";

const ANTIGRAVITY_BUCKETS: [(&str, &str, u64); 4] = [
    ("gemini-5h", "Gemini \u{00b7} 5-hour", 300),
    ("gemini-weekly", "Gemini \u{00b7} Weekly", 10_080),
    ("3p-5h", "Claude/GPT \u{00b7} 5-hour", 300),
    ("3p-weekly", "Claude/GPT \u{00b7} Weekly", 10_080),
];

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

/// Builds a TLS-configured HTTP client using `ring` + `webpki-roots` (required because `gannetd`
/// builds `reqwest` with `rustls-no-provider` and no global CryptoProvider).
fn http_client() -> Option<reqwest::Client> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    reqwest::Client::builder().tls_backend_preconfigured(tls).timeout(ASKED_FOR).build().ok()
}

/// Asks an agent for its current quota snapshot when supported; `None` if unsupported, signed out,
/// or unavailable.
pub(crate) async fn ask(id: &str, server: &[String]) -> Option<AgentQuota> {
    match id {
        CODEX => codex(server).await,
        CLAUDE => claude(server).await,
        AGY => antigravity().await,
        _ => None,
    }
}

/// Merges a passive `Out::Spent { until_ms }` error into any existing quota snapshot so the UI
/// reflects exhausted quota and its reset countdown immediately, even for agents without live poll.
pub(crate) fn spent_snapshot(existing: Option<&AgentQuota>, until_ms: u64, now_ms: u64) -> AgentQuota {
    let mut quota = existing.cloned().unwrap_or_default();
    quota.checked_ms = now_ms;
    quota.spent = true;
    if let Some(binding) = quota.windows.iter_mut().min_by_key(|window| {
        let mins = if window.window_mins == 0 { u64::MAX } else { window.window_mins };
        (window.remaining_pct, mins)
    }) {
        binding.remaining_pct = 0;
        if until_ms > 0 {
            binding.resets_at_ms = until_ms;
        }
    } else {
        quota.windows.push(QuotaWindow {
            id: "session".to_owned(),
            label: "Session".to_owned(),
            remaining_pct: 0,
            window_mins: 0,
            resets_at_ms: until_ms,
        });
    }
    quota
}

/// Queries Codex's own `app-server` JSON-RPC endpoint (`account/rateLimits/read`) over stdio.
async fn codex(server: &[String]) -> Option<AgentQuota> {
    let mut argv = codex_cli(server)?;
    argv.push("app-server".to_owned());
    let (program, args) = argv.split_first()?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let mut lines = BufReader::new(child.stdout.take()?).lines();

    let result = tokio::time::timeout(ASKED_FOR, async {
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "gannet", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        write_line(&mut stdin, &init).await?;
        read_answer(&mut lines, 1).await?;

        let ready = json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} });
        write_line(&mut stdin, &ready).await?;

        let read = json!({ "jsonrpc": "2.0", "id": 2, "method": "account/rateLimits/read", "params": {} });
        write_line(&mut stdin, &read).await?;
        read_answer(&mut lines, 2).await
    })
    .await
    .ok()
    .flatten()?;

    let _ = child.kill().await;
    parse_codex(&result, now_ms())
}

async fn write_line(stdin: &mut tokio::process::ChildStdin, value: &Value) -> Option<()> {
    let mut line = serde_json::to_string(value).ok()?;
    line.push('\n');
    stdin.write_all(line.as_bytes()).await.ok()?;
    stdin.flush().await.ok()
}

async fn read_answer(lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>, id: u64) -> Option<Value> {
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg.get("id").and_then(Value::as_u64) == Some(id) {
            return msg.get("result").cloned();
        }
    }
    None
}

/// Parses Codex's `GetAccountRateLimitsResponse` JSON into a normalized `AgentQuota`.
pub(crate) fn parse_codex(value: &Value, now_ms: u64) -> Option<AgentQuota> {
    let mut windows = Vec::new();
    let main = value.get("rateLimits")?;
    let main_id = main.get("limitId").and_then(Value::as_str).unwrap_or("codex");
    push_codex_snapshot(&mut windows, main, main_id, None);

    if let Some(buckets) = value.get("rateLimitsByLimitId").and_then(Value::as_object) {
        let mut keys: Vec<&String> = buckets.keys().collect();
        keys.sort();
        for key in keys {
            if key == main_id {
                continue;
            }
            let Some(bucket) = buckets.get(key) else { continue };
            let prefix = bucket
                .get("limitName")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .or_else(|| bucket.get("normalModelSlug").and_then(Value::as_str).filter(|slug| !slug.is_empty()))
                .unwrap_or(key.as_str());
            push_codex_snapshot(&mut windows, bucket, key, Some(prefix));
        }
    }

    let reset_tickets = value.get("rateLimitResetCredits").and_then(parse_codex_reset_credits);
    let credits = main.get("credits").and_then(parse_codex_credits);
    let spent = value.get("ordinaryUsageAllowed").and_then(Value::as_bool) == Some(false);

    if windows.is_empty() && reset_tickets.is_none() && credits.is_none() && !spent {
        return None;
    }

    Some(AgentQuota { checked_ms: now_ms, windows, reset_tickets, credits, spent })
}

fn push_codex_snapshot(windows: &mut Vec<QuotaWindow>, snapshot: &Value, bucket_id: &str, prefix: Option<&str>) {
    for (slot, fallback_label) in [("primary", "Session"), ("secondary", "Weekly")] {
        let Some(window) = snapshot.get(slot).filter(|w| w.is_object()) else { continue };
        let Some(used) = window.get("usedPercent").and_then(Value::as_i64) else { continue };
        let remaining_pct = (100 - used).clamp(0, 100) as u8;
        let window_mins = window.get("windowDurationMins").and_then(Value::as_i64).unwrap_or(0).max(0) as u64;
        let resets_at_ms = window
            .get("resetsAt")
            .and_then(Value::as_i64)
            .filter(|ts| *ts > 0)
            .map_or(0, |ts| (ts as u64).saturating_mul(1000));
        let base_label = duration_label(window_mins, fallback_label);
        let label = match prefix {
            Some(prefix) => format!("{prefix} \u{00b7} {base_label}"),
            None => base_label,
        };
        windows.push(QuotaWindow {
            id: format!("{bucket_id}:{slot}"),
            label,
            remaining_pct,
            window_mins,
            resets_at_ms,
        });
    }
}

fn duration_label(mins: u64, fallback: &str) -> String {
    match mins {
        0 => fallback.to_owned(),
        300 => "5-hour".to_owned(),
        1_440 => "Daily".to_owned(),
        10_080 => "Weekly".to_owned(),
        m if m % 1_440 == 0 => format!("{}-day", m / 1_440),
        m if m % 60 == 0 => format!("{}-hour", m / 60),
        m => format!("{m}m"),
    }
}

fn parse_codex_reset_credits(value: &Value) -> Option<ResetTickets> {
    let available = value.get("availableCount")?.as_i64()?.max(0) as u32;
    let mut items = Vec::new();
    if let Some(list) = value.get("credits").and_then(Value::as_array) {
        for credit in list {
            let status = credit.get("status").and_then(Value::as_str).unwrap_or("available");
            if status != "available" {
                continue;
            }
            let id = credit.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let title = credit
                .get("title")
                .and_then(Value::as_str)
                .or_else(|| credit.get("description").and_then(Value::as_str))
                .unwrap_or_default()
                .to_owned();
            let expires_at_ms = credit
                .get("expiresAt")
                .and_then(Value::as_i64)
                .filter(|ts| *ts > 0)
                .map_or(0, |ts| (ts as u64).saturating_mul(1000));
            items.push(ResetTicket { id, title, expires_at_ms });
        }
    }
    let next_expires_ms =
        items.iter().filter(|item| item.expires_at_ms > 0).map(|item| item.expires_at_ms).min().unwrap_or(0);
    Some(ResetTickets { available, next_expires_ms, items })
}

fn parse_codex_credits(value: &Value) -> Option<QuotaCredits> {
    let unlimited = value.get("unlimited").and_then(Value::as_bool).unwrap_or(false);
    let has_credits = value.get("hasCredits").and_then(Value::as_bool).unwrap_or(false);
    if !unlimited && !has_credits {
        return None;
    }
    let balance = value.get("balance").and_then(Value::as_str).unwrap_or_default().trim();
    let balance = balance.parse::<f64>().map_or_else(|_| balance.to_owned(), codex_credit_dollars);
    Some(QuotaCredits { unlimited, balance })
}

/// Codex reports its balance as a bare credit count (`"72594.0407795000"`); OpenAI sells them at
/// 4¢ each, so it reads as dollars (`$2.9K`), as OpenUsage shows it.
fn codex_credit_dollars(credits: f64) -> String {
    let dollars = credits.max(0.0).floor() * CODEX_CREDIT_USD;
    let short = |value: f64, unit: &str| {
        let text = format!("{value:.1}");
        format!("${}{unit}", text.strip_suffix(".0").unwrap_or(&text))
    };
    match dollars {
        d if d >= 1_000_000.0 => short(d / 1_000_000.0, "M"),
        d if d >= 1_000.0 => short(d / 1_000.0, "K"),
        d => format!("${d:.2}"),
    }
}

enum ClaudeCliOutcome {
    Available(AgentQuota),
    Unavailable,
    Failed,
}

/// Queries Claude Code's quota via its own CLI stdio `get_usage` control request (so Claude itself
/// handles Keychain access and OAuth token refresh), falling back to `/api/oauth/usage` only if
/// neither `claude-agent-acp --cli` nor `claude` on PATH supports `get_usage`.
async fn claude(server: &[String]) -> Option<AgentQuota> {
    if !server.is_empty() {
        let mut bundled = server.to_vec();
        bundled.push("--cli".to_owned());
        match claude_cli_quota(&bundled).await {
            ClaudeCliOutcome::Available(quota) => return Some(quota),
            ClaudeCliOutcome::Unavailable => return None,
            ClaudeCliOutcome::Failed => {}
        }
    }
    if let Some(own) = on_path("claude") {
        let argv = [own.to_string_lossy().into_owned()];
        match claude_cli_quota(&argv).await {
            ClaudeCliOutcome::Available(quota) => return Some(quota),
            ClaudeCliOutcome::Unavailable => return None,
            ClaudeCliOutcome::Failed => {}
        }
    }
    claude_oauth_fallback().await
}

fn has_managed_claude_mcp() -> bool {
    let path = if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode/managed-mcp.json"
    } else if cfg!(windows) {
        r"C:\ProgramData\ClaudeCode\managed-mcp.json"
    } else {
        "/etc/claude-code/managed-mcp.json"
    };
    Path::new(path).is_file()
}

/// Runs a headless `claude --output-format stream-json --input-format stream-json` process without
/// sending a user prompt, invokes `initialize` + `get_usage` (`skip_behaviors: true`), and parses
/// the returned `rate_limits`.
async fn claude_cli_quota(base_argv: &[String]) -> ClaudeCliOutcome {
    let Some((program, base_args)) = base_argv.split_first() else {
        return ClaudeCliOutcome::Failed;
    };
    let mut cmd = Command::new(program);
    cmd.args(base_args)
        .args([
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--mcp-config",
            r#"{"mcpServers":{}}"#,
            "--settings",
            r#"{"disableAllHooks":true}"#,
        ])
        .env("ENABLE_CLAUDEAI_MCP_SERVERS", "false")
        .env("CLAUDE_CODE_AUTO_CONNECT_IDE", "0")
        .env("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL", "1")
        .env_remove("FORCE_CODE_TERMINAL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if !has_managed_claude_mcp() {
        cmd.arg("--strict-mcp-config");
    }

    let Ok(mut child) = cmd.spawn() else {
        return ClaudeCliOutcome::Failed;
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill().await;
        return ClaudeCliOutcome::Failed;
    };
    let mut lines = BufReader::new(stdout).lines();

    let payload = tokio::time::timeout(ASKED_FOR, async {
        let init = json!({
            "type": "control_request",
            "request_id": "1",
            "request": { "subtype": "initialize" }
        });
        write_line(&mut stdin, &init).await?;
        read_claude_control(&mut lines, "1").await?;

        let usage = json!({
            "type": "control_request",
            "request_id": "2",
            "request": { "subtype": "get_usage", "skip_behaviors": true }
        });
        write_line(&mut stdin, &usage).await?;
        read_claude_control(&mut lines, "2").await
    })
    .await
    .ok()
    .flatten();

    let _ = child.kill().await;

    let Some(response) = payload else {
        return ClaudeCliOutcome::Failed;
    };
    parse_claude_get_usage(&response, now_ms())
}

async fn read_claude_control(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    request_id: &str,
) -> Option<Value> {
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg.get("type").and_then(Value::as_str) != Some("control_response") {
            continue;
        }
        let Some(resp) = msg.get("response").filter(|v| v.is_object()) else { continue };
        if resp.get("request_id").and_then(Value::as_str) != Some(request_id) {
            continue;
        }
        if resp.get("subtype").and_then(Value::as_str) != Some("success") {
            return None;
        }
        return resp.get("response").cloned();
    }
    None
}

fn parse_claude_get_usage(response: &Value, now_ms: u64) -> ClaudeCliOutcome {
    if response.get("rate_limits_available").and_then(Value::as_bool) != Some(true) {
        return ClaudeCliOutcome::Unavailable;
    }
    let Some(rate_limits) = response.get("rate_limits").filter(|v| v.is_object()) else {
        return ClaudeCliOutcome::Unavailable;
    };
    match parse_claude(rate_limits, now_ms) {
        Some(quota) => ClaudeCliOutcome::Available(quota),
        None => ClaudeCliOutcome::Unavailable,
    }
}

/// Fallback when an older Claude CLI lacks `get_usage`: reads Claude Code's sign-in ephemerally
/// and calls Anthropic's OAuth usage endpoint directly.
async fn claude_oauth_fallback() -> Option<AgentQuota> {
    let token = claude_credentials_token(now_ms()).await?;
    let client = http_client()?;
    let response = client
        .get(CLAUDE_USAGE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", CLAUDE_FALLBACK_USER_AGENT)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: Value = response.json().await.ok()?;
    parse_claude(&body, now_ms())
}

/// Claude Code's sign-in: `~/.claude/.credentials.json` where it keeps a file (Linux, Windows), else
/// on macOS the Keychain item it writes through `/usr/bin/security`, read back the same way so the
/// Keychain trusts the reader without asking.
async fn claude_credentials_token(now_ms: u64) -> Option<String> {
    let path = home_dir()?.join(".claude").join(".credentials.json");
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) if cfg!(target_os = "macos") => claude_keychain().await?,
        Err(_) => return None,
    };
    claude_token_of(&text, now_ms)
}

async fn claude_keychain() -> Option<String> {
    let mut asking = Command::new("/usr/bin/security");
    asking
        .args(["find-generic-password", "-s", "Claude Code-credentials", "-w"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let told = tokio::time::timeout(ASKED_FOR, asking.output()).await.ok()?.ok()?;
    told.status.success().then(|| String::from_utf8_lossy(&told.stdout).trim().to_owned())
}

fn claude_token_of(text: &str, now_ms: u64) -> Option<String> {
    let json: Value = serde_json::from_str(text).ok()?;
    let oauth = json.get("claudeAiOauth")?;
    if let Some(expires) = oauth.get("expiresAt").and_then(Value::as_u64)
        && expires > 0
        && expires <= now_ms
    {
        return None;
    }
    let token = oauth.get("accessToken").and_then(Value::as_str)?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

fn scope_slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_sep = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_sep = false;
        } else if !last_sep {
            out.push('_');
            last_sep = true;
        }
    }
    out.trim_end_matches('_').to_owned()
}

fn format_minor_amount(minor: f64, exponent: u32, currency: &str) -> String {
    let scale = 10_f64.powi(exponent as i32);
    let amount = minor / scale;
    let decimals = exponent as usize;
    if currency.eq_ignore_ascii_case("USD") {
        format!("${amount:.decimals$}")
    } else {
        format!("{currency} {amount:.decimals$}")
    }
}

/// Parses Anthropic's `rate_limits` object (from CLI `get_usage` or `/api/oauth/usage`) into a
/// normalized `AgentQuota`.
pub(crate) fn parse_claude(value: &Value, now_ms: u64) -> Option<AgentQuota> {
    let specs = [
        ("five_hour", "5h", "5-hour", 300_u64),
        ("seven_day", "7d", "Weekly", 10_080_u64),
        ("seven_day_sonnet", "7d_sonnet", "Sonnet weekly", 10_080_u64),
        ("seven_day_opus", "7d_opus", "Opus weekly", 10_080_u64),
    ];
    let mut windows = Vec::new();
    for (field, id, label, window_mins) in specs {
        let Some(bucket) = value.get(field).filter(|b| b.is_object()) else { continue };
        let Some(used) = bucket.get("utilization").and_then(Value::as_f64).filter(|u| u.is_finite()) else {
            continue;
        };
        let remaining_pct = (100.0 - used).round().clamp(0.0, 100.0) as u8;
        let resets_at_ms = bucket.get("resets_at").and_then(Value::as_str).and_then(parse_rfc3339_ms).unwrap_or(0);
        windows.push(QuotaWindow {
            id: id.to_owned(),
            label: label.to_owned(),
            remaining_pct,
            window_mins,
            resets_at_ms,
        });
    }

    if let Some(scoped) = value.get("model_scoped").and_then(Value::as_array) {
        for entry in scoped {
            let Some(name) = entry.get("display_name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(used) = entry.get("utilization").and_then(Value::as_f64).filter(|u| u.is_finite()) else {
                continue;
            };
            let id = format!("7d_{}", scope_slug(name));
            if windows.iter().any(|w| w.id == id) {
                continue;
            }
            let resets_at_ms = entry.get("resets_at").and_then(Value::as_str).and_then(parse_rfc3339_ms).unwrap_or(0);
            windows.push(QuotaWindow {
                id,
                label: format!("{name} weekly"),
                remaining_pct: (100.0 - used).round().clamp(0.0, 100.0) as u8,
                window_mins: 10_080,
                resets_at_ms,
            });
        }
    }

    if let Some(limits) = value.get("limits").and_then(Value::as_array) {
        for entry in limits {
            if entry.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
                continue;
            }
            let Some(name) = entry
                .get("scope")
                .and_then(|s| s.get("model"))
                .and_then(|m| m.get("display_name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(used) = entry.get("percent").and_then(Value::as_f64).filter(|u| u.is_finite()) else {
                continue;
            };
            let id = format!("7d_{}", scope_slug(name));
            if windows.iter().any(|w| w.id == id) {
                continue;
            }
            let resets_at_ms = entry.get("resets_at").and_then(Value::as_str).and_then(parse_rfc3339_ms).unwrap_or(0);
            windows.push(QuotaWindow {
                id,
                label: format!("{name} weekly"),
                remaining_pct: (100.0 - used).round().clamp(0.0, 100.0) as u8,
                window_mins: 10_080,
                resets_at_ms,
            });
        }
    }

    let credits = parse_claude_spend(value).or_else(|| parse_claude_extra_usage(value));
    if windows.is_empty() && credits.is_none() {
        return None;
    }
    Some(AgentQuota { checked_ms: now_ms, windows, reset_tickets: None, credits, spent: false })
}

fn parse_claude_spend(value: &Value) -> Option<QuotaCredits> {
    let spend = value.get("spend")?;
    if spend.get("enabled").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let used = spend.get("used")?;
    let limit = spend.get("limit")?;
    let used_minor = used.get("amount_minor").and_then(Value::as_f64)?;
    let limit_minor = limit.get("amount_minor").and_then(Value::as_f64)?;
    let currency = used.get("currency").and_then(Value::as_str)?.trim();
    let limit_currency = limit.get("currency").and_then(Value::as_str)?.trim();
    let exponent = used.get("exponent").and_then(Value::as_u64)? as u32;
    let limit_exponent = limit.get("exponent").and_then(Value::as_u64)? as u32;
    if currency.is_empty() || currency != limit_currency || exponent != limit_exponent || limit_minor <= 0.0 {
        return None;
    }
    let balance = format!(
        "{} / {}",
        format_minor_amount(used_minor, exponent, currency),
        format_minor_amount(limit_minor, exponent, currency)
    );
    Some(QuotaCredits { unlimited: false, balance })
}

fn parse_claude_extra_usage(value: &Value) -> Option<QuotaCredits> {
    let extra = value.get("extra_usage")?;
    if extra.get("is_enabled").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let currency =
        extra.get("currency").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or("USD");
    let exponent = extra.get("decimal_places").and_then(Value::as_u64).unwrap_or(2) as u32;
    let balance =
        match (extra.get("used_credits").and_then(Value::as_f64), extra.get("monthly_limit").and_then(Value::as_f64)) {
            (Some(used), Some(limit)) if limit > 0.0 => format!(
                "{} / {}",
                format_minor_amount(used, exponent, currency),
                format_minor_amount(limit, exponent, currency)
            ),
            (Some(used), _) => format_minor_amount(used, exponent, currency),
            _ => "Enabled".to_owned(),
        };
    Some(QuotaCredits { unlimited: false, balance })
}

struct AntigravityCreds {
    access_token: String,
    refresh_token: Option<String>,
    expires_at_ms: Option<u64>,
}

fn antigravity_user_agent() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "windows",
        _ => "linux",
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    };
    format!("antigravity/hub/2.24.0 (aidev_client; os_type={os}; arch={arch})")
}

/// Reads `agy`'s OAuth sign-in ephemerally from the system keyring and queries Google's Cloud Code
/// `loadCodeAssist` + `retrieveUserQuotaSummary` endpoints (matching OpenUsage).
async fn antigravity() -> Option<AgentQuota> {
    let raw = antigravity_keyring().await?;
    let creds = parse_antigravity_creds(&raw)?;
    let client = http_client()?;
    let now = now_ms();

    let needs_refresh = creds.access_token.is_empty()
        || creds.expires_at_ms.is_some_and(|exp| exp <= now.saturating_add(REFRESH_MARGIN_MS));

    let mut token = creds.access_token;
    let mut refreshed = false;
    if needs_refresh {
        if let Some(rt) = creds.refresh_token.as_deref()
            && let Some(fresh) = refresh_antigravity_token(&client, rt).await
        {
            token = fresh;
            refreshed = true;
        } else if token.is_empty() {
            return None;
        }
    }

    let user_agent = antigravity_user_agent();
    let project = match load_code_assist_project(&client, &token, &user_agent).await {
        CloudCodeResult::Ok(project) => project,
        CloudCodeResult::Unauthorized if !refreshed => {
            let rt = creds.refresh_token.as_deref()?;
            token = refresh_antigravity_token(&client, rt).await?;
            refreshed = true;
            match load_code_assist_project(&client, &token, &user_agent).await {
                CloudCodeResult::Ok(project) => project,
                _ => None,
            }
        }
        _ => None,
    };

    let bodies = match fetch_antigravity_summaries(&client, &token, &user_agent, project.as_deref()).await {
        CloudCodeResult::Ok(bodies) => bodies,
        CloudCodeResult::Unauthorized if !refreshed => {
            let rt = creds.refresh_token.as_deref()?;
            token = refresh_antigravity_token(&client, rt).await?;
            match fetch_antigravity_summaries(&client, &token, &user_agent, project.as_deref()).await {
                CloudCodeResult::Ok(bodies) => bodies,
                _ => return None,
            }
        }
        _ => return None,
    };

    parse_antigravity(&bodies, now_ms())
}

async fn antigravity_keyring() -> Option<String> {
    if let Some(secret) = antigravity_os_keyring().await {
        return Some(secret);
    }
    let fallback = home_dir()?.join(".gemini").join("antigravity-cli").join("antigravity-oauth-token");
    std::fs::read_to_string(fallback).ok()
}

async fn antigravity_os_keyring() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let mut asking = Command::new("/usr/bin/security");
        asking
            .args(["find-generic-password", "-s", "gemini", "-a", "antigravity", "-w"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let told = tokio::time::timeout(ASKED_FOR, asking.output()).await.ok()?.ok()?;
        told.status.success().then(|| String::from_utf8_lossy(&told.stdout).trim().to_owned())
    }
    #[cfg(target_os = "linux")]
    {
        let mut asking = Command::new("secret-tool");
        asking
            .args(["lookup", "service", "gemini", "username", "antigravity"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let told = tokio::time::timeout(ASKED_FOR, asking.output()).await.ok()?.ok()?;
        told.status.success().then(|| String::from_utf8_lossy(&told.stdout).trim().to_owned())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Decodes a `zalando/go-keyring` payload (plain JSON or `go-keyring-base64:<base64>`) into
/// Antigravity OAuth tokens.
fn parse_antigravity_creds(raw: &str) -> Option<AntigravityCreds> {
    let trimmed = raw.trim();
    let decoded = if let Some(b64) = trimmed.strip_prefix(GO_KEYRING_B64_PREFIX) {
        let mut clean: String = b64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        while !clean.len().is_multiple_of(4) {
            clean.push('=');
        }
        let bytes = Bytes::from_base64(&clean)?.0;
        String::from_utf8(bytes).ok()?
    } else {
        trimmed.to_owned()
    };

    let json: Value = serde_json::from_str(&decoded).ok()?;
    let token_obj = json.get("token").unwrap_or(&json);
    let access_token = token_obj.get("access_token").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let refresh_token = token_obj
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if access_token.is_empty() && refresh_token.is_none() {
        return None;
    }
    let expires_at_ms = token_obj.get("expiry").and_then(Value::as_str).and_then(parse_rfc3339_ms);
    Some(AntigravityCreds { access_token, refresh_token, expires_at_ms })
}

fn form_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

async fn refresh_antigravity_token(client: &reqwest::Client, refresh_token: &str) -> Option<String> {
    let body = format!(
        "client_id={}&client_secret={}&refresh_token={}&grant_type=refresh_token",
        form_encode_component(ANTIGRAVITY_CLIENT_ID),
        form_encode_component(ANTIGRAVITY_CLIENT_SECRET),
        form_encode_component(refresh_token),
    );
    let response = client
        .post(GOOGLE_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let json: Value = response.json().await.ok()?;
    let token = json.get("access_token").and_then(Value::as_str)?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

enum CloudCodeResult<T> {
    Ok(T),
    Unauthorized,
    Failed,
}

async fn load_code_assist_project(
    client: &reqwest::Client,
    token: &str,
    user_agent: &str,
) -> CloudCodeResult<Option<String>> {
    let payload = json!({
        "metadata": {
            "ideType": "ANTIGRAVITY",
            "platform": "PLATFORM_UNSPECIFIED",
            "pluginType": "GEMINI"
        }
    });
    for base in [CLOUD_CODE_PROD_URL, CLOUD_CODE_DAILY_URL] {
        let url = format!("{base}{LOAD_CODE_ASSIST_PATH}");
        let Ok(resp) = client
            .post(&url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("Authorization", format!("Bearer {token}"))
            .header("User-Agent", user_agent)
            .json(&payload)
            .send()
            .await
        else {
            continue;
        };
        if resp.status().as_u16() == 401 {
            return CloudCodeResult::Unauthorized;
        }
        if resp.status().is_success() {
            let project = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("cloudaicompanionProject")?.as_str().map(str::trim).map(str::to_owned))
                .filter(|s| !s.is_empty());
            return CloudCodeResult::Ok(project);
        }
    }
    CloudCodeResult::Failed
}

async fn fetch_antigravity_summaries(
    client: &reqwest::Client,
    token: &str,
    user_agent: &str,
    project: Option<&str>,
) -> CloudCodeResult<Vec<Value>> {
    let payload = match project {
        Some(project) => json!({ "project": project }),
        None => json!({}),
    };
    let mut bodies = Vec::new();
    let mut saw_unauthorized = false;
    // Daily has the live counters; prod can return untouched windows and is only used when daily
    // fails or omits buckets.
    for (index, base) in [CLOUD_CODE_DAILY_URL, CLOUD_CODE_PROD_URL].into_iter().enumerate() {
        let url = format!("{base}{QUOTA_SUMMARY_PATH}");
        let Ok(resp) = client
            .post(&url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .header("Authorization", format!("Bearer {token}"))
            .header("User-Agent", user_agent)
            .json(&payload)
            .send()
            .await
        else {
            continue;
        };
        if resp.status().as_u16() == 401 {
            saw_unauthorized = true;
            continue;
        }
        if resp.status().is_success()
            && let Ok(body) = resp.json::<Value>().await
        {
            let complete = index == 0 && is_complete_antigravity_summary(&body);
            bodies.push(body);
            if complete {
                break;
            }
        }
    }
    if !bodies.is_empty() {
        CloudCodeResult::Ok(bodies)
    } else if saw_unauthorized {
        CloudCodeResult::Unauthorized
    } else {
        CloudCodeResult::Failed
    }
}

fn summary_groups(value: &Value) -> Option<&[Value]> {
    value
        .get("response")
        .and_then(|r| r.get("groups"))
        .and_then(Value::as_array)
        .or_else(|| value.get("groups").and_then(Value::as_array))
        .map(Vec::as_slice)
}

fn is_complete_antigravity_summary(value: &Value) -> bool {
    let Some(groups) = summary_groups(value) else { return false };
    let mut seen = Vec::new();
    for group in groups {
        if group.get("displayName").and_then(Value::as_str) == Some(ARGON_GROUP_NAME) {
            continue;
        }
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else { continue };
        for bucket in buckets {
            if let Some(id) = bucket.get("bucketId").and_then(Value::as_str)
                && bucket.get("remainingFraction").and_then(Value::as_f64).is_some_and(f64::is_finite)
            {
                seen.push(id);
            }
        }
    }
    ANTIGRAVITY_BUCKETS.iter().all(|(id, _, _)| seen.contains(id))
}

/// Parses one or more `retrieveUserQuotaSummary` responses (preferring earlier responses per
/// bucket so `daily` wins over `prod`) into a normalized `AgentQuota`.
pub(crate) fn parse_antigravity(bodies: &[Value], now_ms: u64) -> Option<AgentQuota> {
    let group_lists: Vec<&[Value]> = bodies.iter().filter_map(summary_groups).collect();
    if group_lists.is_empty() {
        return None;
    }

    let mut pooled: HashMap<&str, (f64, u64)> = HashMap::new();
    for groups in &group_lists {
        for group in *groups {
            if group.get("displayName").and_then(Value::as_str) == Some(ARGON_GROUP_NAME) {
                continue;
            }
            let Some(buckets) = group.get("buckets").and_then(Value::as_array) else { continue };
            for bucket in buckets {
                let Some(id) = bucket.get("bucketId").and_then(Value::as_str) else { continue };
                if !ANTIGRAVITY_BUCKETS.iter().any(|(known, _, _)| *known == id) || pooled.contains_key(id) {
                    continue;
                }
                let Some(fraction) = bucket.get("remainingFraction").and_then(Value::as_f64).filter(|f| f.is_finite())
                else {
                    continue;
                };
                let resets_at_ms =
                    bucket.get("resetTime").and_then(Value::as_str).and_then(parse_rfc3339_ms).unwrap_or(0);
                pooled.insert(id, (fraction, resets_at_ms));
            }
        }
    }

    let mut windows: Vec<QuotaWindow> = ANTIGRAVITY_BUCKETS
        .iter()
        .filter_map(|&(id, label, window_mins)| {
            let &(fraction, resets_at_ms) = pooled.get(id)?;
            Some(QuotaWindow {
                id: id.to_owned(),
                label: label.to_owned(),
                remaining_pct: (fraction.clamp(0.0, 1.0) * 100.0).round() as u8,
                window_mins,
                resets_at_ms,
            })
        })
        .collect();

    if let Some(argon) = group_lists.iter().find_map(|groups| parse_argon_weekly(groups)) {
        let pos = windows.iter().position(|w| w.id == "3p-5h" || w.id == "3p-weekly").unwrap_or(windows.len());
        windows.insert(pos, argon);
    }

    if windows.is_empty() {
        return None;
    }
    Some(AgentQuota { checked_ms: now_ms, windows, reset_tickets: None, credits: None, spent: false })
}

fn parse_argon_weekly(groups: &[Value]) -> Option<QuotaWindow> {
    let mut weekly = Vec::new();
    for group in groups {
        if group.get("displayName").and_then(Value::as_str) != Some(ARGON_GROUP_NAME) {
            continue;
        }
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else { continue };
        for bucket in buckets {
            if bucket.get("window").and_then(Value::as_str) == Some("weekly") {
                weekly.push(bucket);
            }
        }
    }
    if weekly.len() != 1 {
        return None;
    }
    let bucket = weekly[0];
    let id = bucket.get("bucketId").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
    if ANTIGRAVITY_BUCKETS.iter().any(|(known, _, _)| *known == id) {
        return None;
    }
    if let Some(disabled) = bucket.get("disabled") {
        match disabled.as_bool() {
            Some(true) => return None,
            Some(false) => {}
            None if disabled.is_null() => {}
            None => return None,
        }
    }
    let fraction = bucket.get("remainingFraction").and_then(Value::as_f64).filter(|f| f.is_finite())?;
    let resets_at_ms = bucket.get("resetTime").and_then(Value::as_str).and_then(parse_rfc3339_ms).unwrap_or(0);
    Some(QuotaWindow {
        id: id.to_owned(),
        label: "Argon \u{00b7} Weekly".to_owned(),
        remaining_pct: (fraction.clamp(0.0, 1.0) * 100.0).round() as u8,
        window_mins: 10_080,
        resets_at_ms,
    })
}

/// Parses an RFC 3339 / ISO 8601 UTC or offset timestamp into Unix milliseconds.
pub(crate) fn parse_rfc3339_ms(input: &str) -> Option<u64> {
    let s = input.trim();
    if s.len() < 20 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    let second: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let rest = s.get(19..)?;
    let (frac_ms, tz) = if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_end = after_dot.find(|c: char| !c.is_ascii_digit()).unwrap_or(after_dot.len());
        let digits = &after_dot[..digits_end];
        let mut ms: u64 = 0;
        let mut scale = 100;
        for ch in digits.chars().take(3) {
            ms += (ch as u64 - '0' as u64) * scale;
            scale /= 10;
        }
        (ms as i64, &after_dot[digits_end..])
    } else {
        (0_i64, rest)
    };

    let offset_secs: i64 = if tz == "Z" || tz == "z" {
        0
    } else if tz.len() >= 6 && (tz.starts_with('+') || tz.starts_with('-')) {
        let sign = if tz.starts_with('+') { 1 } else { -1 };
        let off_h: i64 = tz.get(1..3)?.parse().ok()?;
        let off_m: i64 = tz.get(4..6)?.parse().ok()?;
        sign * (off_h * 3600 + off_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs;
    let total_ms = secs.checked_mul(1000)?.checked_add(frac_ms)?;
    u64::try_from(total_ms).ok()
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_client_builds_with_preconfigured_rustls_ring() {
        assert!(http_client().is_some());
    }

    #[test]
    fn parses_codex_rate_limits_with_reset_tickets_and_credits() {
        let payload = json!({
            "ordinaryUsageAllowed": true,
            "rateLimits": {
                "limitId": "codex",
                "primary": { "usedPercent": 82, "windowDurationMins": 300, "resetsAt": 1_800_003_600 },
                "secondary": { "usedPercent": 36, "windowDurationMins": 10_080, "resetsAt": 1_800_400_000 },
                "credits": { "hasCredits": true, "unlimited": false, "balance": "$12.50" }
            },
            "rateLimitResetCredits": {
                "availableCount": 2,
                "credits": [
                    { "id": "rc1", "title": "Bonus reset", "grantedAt": 1_799_000_000, "expiresAt": 1_800_500_000, "status": "available" },
                    { "id": "rc2", "title": "Used reset", "grantedAt": 1_798_000_000, "expiresAt": 1_799_500_000, "status": "redeemed" },
                    { "id": "rc3", "title": "Weekly reset", "grantedAt": 1_799_100_000, "expiresAt": 1_800_200_000, "status": "available" }
                ]
            }
        });
        let quota = parse_codex(&payload, 1_800_000_000_000).unwrap();
        assert!(!quota.spent);
        assert_eq!(quota.windows.len(), 2);
        assert_eq!(quota.windows[0].label, "5-hour");
        assert_eq!(quota.windows[0].remaining_pct, 18);
        assert_eq!(quota.windows[0].resets_at_ms, 1_800_003_600_000);
        assert_eq!(quota.windows[1].label, "Weekly");
        assert_eq!(quota.windows[1].remaining_pct, 64);

        let tickets = quota.reset_tickets.unwrap();
        assert_eq!(tickets.available, 2);
        assert_eq!(tickets.items.len(), 2);
        assert_eq!(tickets.next_expires_ms, 1_800_200_000_000);

        let credits = quota.credits.unwrap();
        assert!(!credits.unlimited);
        assert_eq!(credits.balance, "$12.50");
    }

    #[test]
    fn codex_spent_session_leaves_weekly_and_reads_credits_as_dollars() {
        let payload = json!({
            "ordinaryUsageAllowed": false,
            "rateLimits": {
                "limitId": "codex",
                "primary": { "usedPercent": 100, "windowDurationMins": 300, "resetsAt": 1_796_268_734 },
                "secondary": { "usedPercent": 21, "windowDurationMins": 10_080, "resetsAt": 1_796_797_177 },
                "credits": { "hasCredits": true, "unlimited": false, "balance": "72594.0407795000" }
            }
        });
        let quota = parse_codex(&payload, 1_796_254_035_000).unwrap();
        assert!(quota.is_spent());
        assert_eq!(quota.windows[0].remaining_pct, 0);
        assert_eq!(quota.windows[1].remaining_pct, 79);
        assert_eq!(quota.credits.unwrap().balance, "$2.9K");
        assert_eq!(codex_credit_dollars(250.0), "$10.00");
        assert_eq!(codex_credit_dollars(50_000_000.0), "$2M");
    }

    #[test]
    fn parses_claude_oauth_usage_and_rfc3339_timestamps() {
        let payload = json!({
            "five_hour": { "utilization": 28.4, "resets_at": "2026-04-11T07:00:00.528743+00:00" },
            "seven_day": { "utilization": 13.0, "resets_at": "2026-04-17T00:59:59Z" },
            "seven_day_opus": null,
            "seven_day_sonnet": { "utilization": 1.0, "resets_at": "2026-04-16T03:00:00+00:00" },
            "extra_usage": { "is_enabled": false, "monthly_limit": null, "used_credits": null }
        });
        let quota = parse_claude(&payload, 1_775_890_000_000).unwrap();
        assert_eq!(quota.windows.len(), 3);
        assert_eq!(quota.windows[0].label, "5-hour");
        assert_eq!(quota.windows[0].remaining_pct, 72);
        assert!(quota.windows[0].resets_at_ms > 0);
        assert_eq!(quota.windows[1].label, "Weekly");
        assert_eq!(quota.windows[1].remaining_pct, 87);
        assert_eq!(quota.windows[2].label, "Sonnet weekly");
        assert_eq!(quota.windows[2].remaining_pct, 99);
        assert!(quota.credits.is_none());
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T01:00:00+01:00"), Some(0));
    }

    #[test]
    fn parses_claude_get_usage_with_model_scoped_and_spend() {
        let response = json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": { "utilization": 92, "resets_at": "2026-12-02T14:20:00.116989+00:00" },
                "seven_day": { "utilization": 17, "resets_at": "2026-12-05T05:00:00.117016+00:00" },
                "model_scoped": [
                    { "display_name": "Fable", "utilization": 40.0, "resets_at": "2026-12-05T05:00:00Z" }
                ],
                "limits": [
                    {
                        "kind": "weekly_scoped",
                        "percent": 40.0,
                        "resets_at": "2026-12-05T05:00:00Z",
                        "scope": { "model": { "display_name": "Fable" } }
                    }
                ],
                "spend": {
                    "enabled": true,
                    "used": { "amount_minor": 1250, "currency": "USD", "exponent": 2 },
                    "limit": { "amount_minor": 5000, "currency": "USD", "exponent": 2 }
                }
            }
        });
        let ClaudeCliOutcome::Available(quota) = parse_claude_get_usage(&response, 1_796_215_600_000) else {
            panic!("expected available quota");
        };
        assert_eq!(quota.windows.len(), 3);
        assert_eq!(quota.windows[0].remaining_pct, 8);
        assert_eq!(quota.windows[1].remaining_pct, 83);
        assert_eq!(quota.windows[2].id, "7d_fable");
        assert_eq!(quota.windows[2].label, "Fable weekly");
        assert_eq!(quota.windows[2].remaining_pct, 60);
        assert_eq!(quota.credits.unwrap().balance, "$12.50 / $50.00");

        let unavailable = json!({ "rate_limits_available": false, "rate_limits": null });
        assert!(matches!(parse_claude_get_usage(&unavailable, 1_796_215_600_000), ClaudeCliOutcome::Unavailable));
    }

    #[test]
    fn decodes_antigravity_go_keyring_credentials() {
        let json_str = r#"{"token":{"access_token":"ya29.abc","refresh_token":"1//def","expiry":"2026-12-03T02:38:21.424486+13:00"}}"#;
        let encoded = format!("{GO_KEYRING_B64_PREFIX}{}", Bytes(json_str.as_bytes().to_vec()).base64());
        let creds = parse_antigravity_creds(&encoded).unwrap();
        assert_eq!(creds.access_token, "ya29.abc");
        assert_eq!(creds.refresh_token.as_deref(), Some("1//def"));
        assert!(creds.expires_at_ms.unwrap() > 0);

        let plain = parse_antigravity_creds(json_str).unwrap();
        assert_eq!(plain.access_token, "ya29.abc");
    }

    #[test]
    fn parses_antigravity_quota_summary_and_merges_daily_over_prod_with_argon() {
        let daily = json!({
            "groups": [
                {
                    "displayName": "Gemini Models",
                    "buckets": [
                        { "bucketId": "gemini-weekly", "remainingFraction": 0.95119745, "resetTime": "2026-12-09T10:14:11Z" },
                        { "bucketId": "gemini-5h", "remainingFraction": 0.80478984, "resetTime": "2026-12-02T15:14:11Z" }
                    ]
                },
                {
                    "displayName": "Gemini 4 Argon",
                    "buckets": [
                        { "bucketId": "argon-weekly-1", "window": "weekly", "remainingFraction": 0.62, "resetTime": "2026-12-09T10:14:11Z" }
                    ]
                }
            ]
        });
        let prod = json!({
            "groups": [
                {
                    "displayName": "Gemini Models",
                    "buckets": [
                        { "bucketId": "gemini-weekly", "remainingFraction": 1.0, "resetTime": "2026-12-09T12:00:00Z" },
                        { "bucketId": "gemini-5h", "remainingFraction": 1.0, "resetTime": "2026-12-02T17:00:00Z" }
                    ]
                },
                {
                    "displayName": "Claude and GPT models",
                    "buckets": [
                        { "bucketId": "3p-5h", "remainingFraction": 0.5, "resetTime": "2026-12-02T15:00:00Z" },
                        { "bucketId": "3p-weekly", "remainingFraction": 0.75, "resetTime": "2026-12-09T10:00:00Z" }
                    ]
                }
            ]
        });
        assert!(!is_complete_antigravity_summary(&daily));
        assert!(is_complete_antigravity_summary(&prod));

        let quota = parse_antigravity(&[daily, prod], 1_796_215_600_000).unwrap();
        let summary: Vec<(&str, &str, u8)> =
            quota.windows.iter().map(|w| (w.id.as_str(), w.label.as_str(), w.remaining_pct)).collect();
        assert_eq!(
            summary,
            vec![
                ("gemini-5h", "Gemini \u{00b7} 5-hour", 80),
                ("gemini-weekly", "Gemini \u{00b7} Weekly", 95),
                ("argon-weekly-1", "Argon \u{00b7} Weekly", 62),
                ("3p-5h", "Claude/GPT \u{00b7} 5-hour", 50),
                ("3p-weekly", "Claude/GPT \u{00b7} Weekly", 75),
            ]
        );
        assert_eq!(quota.binding_window().map(|w| w.id.as_str()), Some("3p-5h"));
    }

    #[test]
    fn claude_token_skips_expired_sign_ins() {
        let live = r#"{"claudeAiOauth":{"accessToken":" tok ","expiresAt":2000}}"#;
        assert_eq!(claude_token_of(live, 1000).as_deref(), Some("tok"));
        assert_eq!(claude_token_of(live, 3000), None);
        assert_eq!(claude_token_of("{}", 1000), None);
    }

    #[test]
    fn spent_snapshot_marks_binding_window_zero_or_adds_session_window() {
        let fresh = spent_snapshot(None, 2_000_000, 1_000_000);
        assert!(fresh.is_spent());
        assert_eq!(fresh.windows.len(), 1);
        assert_eq!(fresh.windows[0].remaining_pct, 0);
        assert_eq!(fresh.windows[0].resets_at_ms, 2_000_000);

        let existing = AgentQuota {
            windows: vec![
                QuotaWindow {
                    id: "5h".into(),
                    label: "5-hour".into(),
                    remaining_pct: 12,
                    window_mins: 300,
                    resets_at_ms: 0,
                },
                QuotaWindow {
                    id: "7d".into(),
                    label: "Weekly".into(),
                    remaining_pct: 60,
                    window_mins: 10_080,
                    resets_at_ms: 0,
                },
            ],
            ..AgentQuota::default()
        };
        let merged = spent_snapshot(Some(&existing), 3_000_000, 1_000_000);
        assert!(merged.is_spent());
        assert_eq!(merged.windows[0].remaining_pct, 0);
        assert_eq!(merged.windows[0].resets_at_ms, 3_000_000);
        assert_eq!(merged.windows[1].remaining_pct, 60);
    }

    #[tokio::test]
    #[ignore = "reads live quota from installed agents: pass --ignored"]
    async fn reads_live_quota_from_installed_agents() {
        let home = home_dir().unwrap().join(".gannet");
        let agents = super::super::known::Agents::open(&home, super::super::known::KnownAgent::known());
        for id in [CLAUDE, CODEX, AGY] {
            let Some((name, server)) = agents.start(id) else {
                eprintln!("{id}: not installed");
                continue;
            };
            let quota = ask(id, &server).await;
            eprintln!("{name} ({id}): {quota:#?}");
            assert!(quota.is_some(), "expected live quota for {name} ({id})");
        }
    }
}
