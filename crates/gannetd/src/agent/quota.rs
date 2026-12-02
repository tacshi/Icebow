//! How Gannet reads each agent's remaining quota, reset timers, and provider-granted reset tickets.
//!
//! - **Codex**: asks Codex's own `codex app-server` over stdio (`account/rateLimits/read`), so
//!   Gannet never touches OpenAI credentials.
//! - **Claude Code**: reads its sign-in ephemerally (`~/.claude/.credentials.json`, or the macOS
//!   Keychain item Claude Code wrote) and calls Anthropic's OAuth usage endpoint; never stores tokens.
//! - **Antigravity & others**: records spent state and reset times passively when a turn reports
//!   a rate-limit error (`Out::Spent`).

use std::{process::Stdio, time::Duration};

use gannet_proto::{AgentQuota, QuotaCredits, QuotaWindow, ResetTicket, ResetTickets};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

use super::account::{CLAUDE, CODEX, codex_cli};
use crate::projects::home_dir;

const ASKED_FOR: Duration = Duration::from_secs(15);
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

/// Asks an agent for its current quota snapshot when supported; `None` if unsupported, signed out,
/// or unavailable.
pub(crate) async fn ask(id: &str, server: &[String], version: &str) -> Option<AgentQuota> {
    match id {
        CODEX => codex(server).await,
        CLAUDE => claude(version).await,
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
            Some(prefix) => format!("{prefix} · {base_label}"),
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
    let balance = value.get("balance").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    Some(QuotaCredits { unlimited, balance })
}

/// Reads Claude Code's sign-in ephemerally and queries Anthropic's OAuth usage endpoint. Returns
/// `None` when Claude Code is not signed in here.
async fn claude(version: &str) -> Option<AgentQuota> {
    let token = claude_credentials_token(now_ms()).await?;
    let agent_ver = if version.trim().is_empty() { "2.0.0" } else { version.trim() };
    let client = reqwest::Client::builder().timeout(ASKED_FOR).build().ok()?;
    let response = client
        .get(CLAUDE_USAGE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", format!("claude-code/{agent_ver}"))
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

/// Parses Anthropic's `/api/oauth/usage` JSON into a normalized `AgentQuota`.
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
        let Some(used) = bucket.get("utilization").and_then(Value::as_f64) else { continue };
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
    let credits = value
        .get("extra_usage")
        .filter(|extra| extra.get("is_enabled").and_then(Value::as_bool) == Some(true))
        .map(|extra| {
            let balance = match (
                extra.get("used_credits").and_then(Value::as_f64),
                extra.get("monthly_limit").and_then(Value::as_f64),
            ) {
                (Some(used), Some(limit)) => format!("${:.2} / ${:.2}", used / 100.0, limit / 100.0),
                _ => "Enabled".to_owned(),
            };
            QuotaCredits { unlimited: false, balance }
        });
    if windows.is_empty() && credits.is_none() {
        return None;
    }
    Some(AgentQuota { checked_ms: now_ms, windows, reset_tickets: None, credits, spent: false })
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
}
