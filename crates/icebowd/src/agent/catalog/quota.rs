//! How Icebow reads each agent's remaining quota, reset timers, and provider-granted reset tickets.
//!
//! - **Codex**: asks Codex's own `codex app-server` over stdio (`account/rateLimits/read`), so
//!   Icebow never touches OpenAI credentials.
//! - **Claude Code**: asks Claude Code's own CLI over stdio (`control_request` `get_usage`, the
//!   same protocol T3 Code uses) so Claude handles Keychain access and token refresh itself; falls
//!   back to Anthropic's OAuth usage endpoint if an older CLI lacks `get_usage`. Its reset tickets
//!   are the exception (see `claude_resets`).
//! - **Antigravity**: asks Antigravity's own `agy` CLI (`agy usage --json`, falling back to
//!   `agy -p /usage --output-format json` on `agy` 1.1.11..1.5.21), so Icebow never touches Google
//!   OAuth credentials or private `cloudcode-pa` endpoints.
//! - **Others**: records spent state and reset times passively when a turn reports a rate-limit
//!   error (`Out::Spent`).

mod claude_resets;

use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant},
};

use icebow_proto::{AgentQuota, QuotaCredits, QuotaWindow, ResetTicket, ResetTickets};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

use super::account::{AGY, CLAUDE, CODEX, claude_cli_candidates, codex_cli};
use crate::{machine::program::on_path, projects::home_dir, time::parse_rfc3339_ms};

const ASKED_FOR: Duration = Duration::from_secs(20);
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// OpenAI sells ChatGPT credits at 4¢ each; Codex reports only the count.
const CODEX_CREDIT_USD: f64 = 0.04;
/// Matches OpenUsage's Claude CLI user agent so Anthropic's OAuth usage fallback isn't rejected.
const CLAUDE_FALLBACK_USER_AGENT: &str = "claude-cli/2.1.294 (external, cli)";
/// How long Codex has to tell the quota after a reset, which it is not needed for.
const READ_AFTER: Duration = Duration::from_secs(3);
/// Headless `agy` can unpack its runtime on a cold launch, so allow extra headroom.
const AGY_ASKED_FOR: Duration = Duration::from_secs(30);
/// Earliest `agy` release where `-p /usage --output-format json` is answered locally instead of
/// being sent as a model prompt.
const AGY_PRINT_USAGE_MIN_VERSION: (u64, u64, u64) = (1, 1, 11);

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

/// Builds a TLS-configured HTTP client using `ring` + `webpki-roots` (required because `icebowd`
/// builds `reqwest` with `rustls-no-provider` and no global CryptoProvider).
fn http_client() -> Option<reqwest::Client> {
    crate::http::client(ASKED_FOR).ok()
}

/// Result of asking an agent for its current quota snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QuotaOutcome {
    Available(AgentQuota),
    /// The agent explicitly reported that no account is signed in.
    SignedOut,
    /// The agent or its active account explicitly does not expose live quota readings.
    Unsupported,
    /// Quota is supported, but the live check failed transiently.
    Unavailable,
}

/// Whether Icebow supports live quota polling for the built-in agent `id`.
pub(crate) fn supports(id: &str) -> bool {
    matches!(id, CODEX | CLAUDE | AGY)
}

/// Asks an agent for its current quota snapshot when supported.
pub(crate) async fn ask(id: &str, server: &[String], prefer_global: bool, cli_override: Option<&str>) -> QuotaOutcome {
    match id {
        CODEX => {
            codex(server, prefer_global, cli_override).await.map_or(QuotaOutcome::Unavailable, QuotaOutcome::Available)
        }
        CLAUDE => claude(server, prefer_global, cli_override).await,
        AGY => antigravity(server).await,
        _ => QuotaOutcome::Unsupported,
    }
}

/// Merges a passive `Out::Spent { until_ms }` error into any existing quota snapshot so the UI
/// reflects exhausted quota and its reset countdown immediately, even for agents without live poll.
/// Of an agent with several pools only the one `model` draws on is spent, and none is when it is
/// not known which: the next poll says.
pub(crate) fn spent_snapshot(
    existing: Option<&AgentQuota>,
    model: Option<&str>,
    until_ms: u64,
    now_ms: u64,
) -> AgentQuota {
    let mut quota = existing.cloned().unwrap_or_default();
    let pool = if quota.has_pools() {
        let Some(pool) = model.and_then(|model| quota.pool_of(model)).map(str::to_owned) else { return quota };
        Some(pool)
    } else {
        quota.spent = true;
        None
    };
    quota.checked_ms = now_ms;
    let spent = quota.windows.iter_mut().filter(|window| pool.as_ref().is_none_or(|pool| &window.pool == pool));
    if let Some(binding) = spent.min_by_key(|window| {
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
            ..Default::default()
        });
    }
    quota
}

/// Queries Codex's own `app-server` JSON-RPC endpoint (`account/rateLimits/read`) over stdio.
async fn codex(server: &[String], prefer_global: bool, cli_override: Option<&str>) -> Option<AgentQuota> {
    let mut argv = codex_cli(server, prefer_global, cli_override)?;
    argv.push("app-server".to_owned());
    let (program, args) = argv.split_first()?;
    let mut cmd = Command::new(program);
    crate::http::apply_proxy_env(&mut cmd);
    let mut child = cmd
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
                "clientInfo": { "name": "icebow", "version": env!("CARGO_PKG_VERSION") }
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

/// Redeems one provider-granted reset ticket (Codex `account/rateLimitResetCredit/consume`, or a
/// Claude usage-limit reset) and returns the refreshed quota snapshot when available.
pub(crate) async fn use_reset_ticket(
    id: &str,
    server: &[String],
    prefer_global: bool,
    cli_override: Option<&str>,
    ticket_id: Option<&str>,
) -> anyhow::Result<Option<AgentQuota>> {
    match id {
        CODEX => codex_use_reset_ticket(server, prefer_global, cli_override, ticket_id).await,
        CLAUDE => {
            let clis = claude_cli_candidates(server, prefer_global, cli_override);
            claude_resets::claim(&clis, ticket_id).await?;
            Ok(match claude(server, prefer_global, cli_override).await {
                QuotaOutcome::Available(quota) => Some(quota),
                _ => None,
            })
        }
        _ => anyhow::bail!("This agent does not support redeeming reset tickets from Icebow."),
    }
}

fn uuid_v4() -> anyhow::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|err| anyhow::anyhow!("Could not generate idempotency key: {err}"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    ))
}

async fn codex_use_reset_ticket(
    server: &[String],
    prefer_global: bool,
    cli_override: Option<&str>,
    ticket_id: Option<&str>,
) -> anyhow::Result<Option<AgentQuota>> {
    let mut argv = codex_cli(server, prefer_global, cli_override)
        .ok_or_else(|| anyhow::anyhow!("Codex CLI was not found on this computer."))?;
    argv.push("app-server".to_owned());
    redeem(&argv, ticket_id, ASKED_FOR).await
}

/// What Codex is asked to use and has not said what came of, by the ticket. It may have been used, so asking
/// again is asking for the same.
#[derive(Default)]
struct Unanswered(BTreeMap<Option<String>, Use>);

struct Use {
    key: String,
    /// When it was asked for last.
    at: Instant,
    /// Whether Codex was told of it.
    told: bool,
}

/// Who asks for a ticket long after that means another one.
const MEANS_THE_SAME: Duration = Duration::from_secs(10 * 60);

static UNANSWERED: Mutex<Unanswered> = Mutex::new(Unanswered(BTreeMap::new()));

impl Unanswered {
    /// The key to ask for `ticket` with, which all who ask for it have until Codex answers one of them.
    fn key_for(&mut self, ticket: &Option<String>, now: Instant) -> anyhow::Result<String> {
        self.0.retain(|_, one| now.duration_since(one.at) < MEANS_THE_SAME);
        if let Some(one) = self.0.get_mut(ticket) {
            one.at = now;
            return Ok(one.key.clone());
        }
        let key = uuid_v4()?;
        self.0.insert(ticket.clone(), Use { key: key.clone(), at: now, told: false });
        Ok(key)
    }

    /// Codex is told of `key` now. Gives whether it was before.
    fn tells(&mut self, ticket: &Option<String>, key: &str) -> bool {
        match self.0.get_mut(ticket) {
            Some(one) if one.key == key => std::mem::replace(&mut one.told, true),
            // Another that asked with it has its answer already.
            _ => true,
        }
    }

    fn answered(&mut self, ticket: &Option<String>, key: &str) {
        if self.0.get(ticket).is_some_and(|one| one.key == key) {
            self.0.remove(ticket);
        }
    }
}

/// Has the Codex of `argv` use a ticket, for which it has `within`, and gives the quota after it if it
/// tells that as well.
async fn redeem(argv: &[String], ticket_id: Option<&str>, within: Duration) -> anyhow::Result<Option<AgentQuota>> {
    let (program, args) = argv.split_first().ok_or_else(|| anyhow::anyhow!("Missing Codex CLI command."))?;
    let mut cmd = Command::new(program);
    crate::http::apply_proxy_env(&mut cmd);
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| anyhow::anyhow!("Could not start Codex app-server: {err}"))?;
    let mut stdin = child.stdin.take().ok_or_else(|| anyhow::anyhow!("Codex app-server stdin unavailable."))?;
    let mut lines =
        BufReader::new(child.stdout.take().ok_or_else(|| anyhow::anyhow!("Codex app-server stdout unavailable."))?)
            .lines();

    let credit_id = ticket_id.map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned);
    let unanswered = || UNANSWERED.lock().unwrap_or_else(|e| e.into_inner());
    let key = unanswered().key_for(&credit_id, Instant::now())?;

    let uses = async {
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "icebow", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        write_line(&mut stdin, &init).await.ok_or_else(|| anyhow::anyhow!("Could not reach Codex app-server."))?;
        read_rpc_reply(&mut lines, 1).await?;

        let ready = json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} });
        write_line(&mut stdin, &ready)
            .await
            .ok_or_else(|| anyhow::anyhow!("Could not initialize Codex app-server."))?;

        let again = unanswered().tells(&credit_id, &key);
        let mut params = serde_json::Map::new();
        params.insert("idempotencyKey".to_owned(), json!(key));
        if let Some(credit_id) = &credit_id {
            params.insert("creditId".to_owned(), json!(credit_id));
        }
        let consume = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "account/rateLimitResetCredit/consume",
            "params": Value::Object(params),
        });
        write_line(&mut stdin, &consume)
            .await
            .ok_or_else(|| anyhow::anyhow!("Could not send reset ticket request to Codex."))?;
        let consumed = read_rpc_reply(&mut lines, 2).await?;
        anyhow::Ok((parse_codex_consume_outcome(&consumed)?, again))
    };
    let (outcome, again) = tokio::time::timeout(within, uses)
        .await
        .map_err(|_| anyhow::anyhow!("Timed out waiting for Codex to use the reset ticket."))??;
    unanswered().answered(&credit_id, &key);
    match outcome {
        CodexConsumeOutcome::Reset => {}
        CodexConsumeOutcome::AlreadyRedeemed if again => {}
        CodexConsumeOutcome::AlreadyRedeemed => anyhow::bail!("That reset ticket was already used."),
        CodexConsumeOutcome::NothingToReset => {
            anyhow::bail!("Nothing to reset right now \u{2014} Codex quota is not used yet.")
        }
        CodexConsumeOutcome::NoCredit => anyhow::bail!("No Codex reset tickets are available."),
    }

    let reads = async {
        let read = json!({ "jsonrpc": "2.0", "id": 3, "method": "account/rateLimits/read", "params": {} });
        write_line(&mut stdin, &read).await?;
        read_rpc_reply(&mut lines, 3).await.ok().and_then(|told| parse_codex(&told, now_ms()))
    };
    let refreshed = tokio::time::timeout(READ_AFTER, reads).await.unwrap_or_default();
    let _ = child.kill().await;
    Ok(refreshed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexConsumeOutcome {
    Reset,
    NothingToReset,
    NoCredit,
    AlreadyRedeemed,
}

fn parse_codex_consume_outcome(value: &Value) -> anyhow::Result<CodexConsumeOutcome> {
    match value.get("outcome").and_then(Value::as_str) {
        Some("reset") => Ok(CodexConsumeOutcome::Reset),
        Some("nothingToReset") => Ok(CodexConsumeOutcome::NothingToReset),
        Some("noCredit") => Ok(CodexConsumeOutcome::NoCredit),
        Some("alreadyRedeemed") => Ok(CodexConsumeOutcome::AlreadyRedeemed),
        Some(other) => anyhow::bail!("Codex returned an unexpected reset outcome: {other}."),
        None => anyhow::bail!("Codex did not report whether the reset ticket was applied."),
    }
}

async fn read_rpc_reply(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    id: u64,
) -> anyhow::Result<Value> {
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(error) = msg.get("error") {
            let detail = error
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Codex rejected the request.");
            anyhow::bail!("{detail}");
        }
        return msg.get("result").cloned().ok_or_else(|| anyhow::anyhow!("Codex returned an empty response."));
    }
    anyhow::bail!("Codex closed the connection before answering.")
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
            ..Default::default()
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
/// handles Keychain access and OAuth token refresh), ordering global `claude` vs `claude-agent-acp --cli`
/// according to `prefer_global`, and falling back to `/api/oauth/usage` only if neither supports `get_usage`.
async fn claude(server: &[String], prefer_global: bool, cli_override: Option<&str>) -> QuotaOutcome {
    let clis = claude_cli_candidates(server, prefer_global, cli_override);
    let mut quota = 'read: {
        for cli in &clis {
            match claude_cli_quota(cli).await {
                ClaudeCliOutcome::Available(quota) => break 'read quota,
                ClaudeCliOutcome::Unavailable => return QuotaOutcome::Unsupported,
                ClaudeCliOutcome::Failed => {}
            }
        }
        let Some(quota) = claude_oauth_fallback().await else { return QuotaOutcome::Unavailable };
        quota
    };
    quota.reset_tickets = claude_resets::tickets(&clis).await;
    QuotaOutcome::Available(quota)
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
    crate::http::apply_proxy_env(&mut cmd);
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
            ..Default::default()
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
                ..Default::default()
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
                ..Default::default()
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

fn agy_cli(server: &[String]) -> Option<String> {
    if let Some(program) = server.first().map(|part| part.trim()).filter(|part| !part.is_empty()) {
        return Some(program.to_owned());
    }
    on_path("agy").map(|path| path.to_string_lossy().into_owned())
}

struct AgyOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

async fn run_agy(program: &str, args: &[&str], timeout: Duration) -> Option<AgyOutput> {
    let mut cmd = Command::new(program);
    crate::http::apply_proxy_env(&mut cmd);
    cmd.args(args)
        // `agy` checks specifically for "true" (ignoring "1") to suppress passive self-updates.
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("BROWSER", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(timeout, cmd.output()).await.ok()?.ok()?;
    Some(AgyOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

fn is_unknown_usage_subcommand(stderr: &str, stdout: &str) -> bool {
    let text = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    text.contains("usage")
        && (text.contains("unexpected argument")
            || text.contains("unknown command")
            || text.contains("unknown subcommand"))
}

fn is_agy_signed_out(stderr: &str, stdout: &str) -> bool {
    let text = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    [
        "please sign in",
        "please log in",
        "not logged in",
        "not signed in",
        "unauthenticated",
        "authentication required",
        "login required",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

fn parse_agy_version(output: &str) -> Option<(u64, u64, u64)> {
    let token = output.split_whitespace().last()?.trim_start_matches('v');
    let core = token.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

async fn agy_version(program: &str) -> Option<(u64, u64, u64)> {
    let out = run_agy(program, &["--version"], Duration::from_secs(10)).await?;
    if !out.success {
        return None;
    }
    parse_agy_version(&out.stdout)
}

/// Queries Antigravity's quota through the official `agy` CLI (`agy usage --json` on 1.5.22+,
/// falling back to `agy -p /usage --output-format json` on 1.1.11..1.5.21) so Icebow never touches
/// OAuth credentials or Google's internal Cloud Code endpoints.
async fn antigravity(server: &[String]) -> QuotaOutcome {
    let Some(program) = agy_cli(server) else {
        return QuotaOutcome::Unavailable;
    };
    let Some(out) = run_agy(&program, &["usage", "--json"], AGY_ASKED_FOR).await else {
        return QuotaOutcome::Unavailable;
    };
    if out.success {
        return parse_antigravity_cli_usage(&out.stdout, now_ms())
            .map_or(QuotaOutcome::Unavailable, QuotaOutcome::Available);
    }
    if is_agy_signed_out(&out.stderr, &out.stdout) {
        return QuotaOutcome::SignedOut;
    }
    if !is_unknown_usage_subcommand(&out.stderr, &out.stdout) {
        return QuotaOutcome::Unavailable;
    }
    // Older `agy` (< 1.1.11) could send `-p /usage` as a model prompt; fail closed unless verified.
    let Some(version) = agy_version(&program).await else {
        return QuotaOutcome::Unavailable;
    };
    if version < AGY_PRINT_USAGE_MIN_VERSION {
        return QuotaOutcome::Unavailable;
    }
    let Some(fallback) =
        run_agy(&program, &["-p", "/usage", "--output-format", "json", "--print-timeout", "25s"], AGY_ASKED_FOR).await
    else {
        return QuotaOutcome::Unavailable;
    };
    if !fallback.success {
        return if is_agy_signed_out(&fallback.stderr, &fallback.stdout) {
            QuotaOutcome::SignedOut
        } else {
            QuotaOutcome::Unavailable
        };
    }
    parse_antigravity_cli_usage(&fallback.stdout, now_ms()).map_or(QuotaOutcome::Unavailable, QuotaOutcome::Available)
}

fn fraction_to_pct(fraction: f64) -> u8 {
    let clamped = fraction.clamp(0.0, 1.0);
    if clamped <= 0.0 {
        0
    } else if clamped < 0.01 {
        1
    } else {
        (clamped * 100.0).round() as u8
    }
}

fn antigravity_window_mins(window: &str, id: &str) -> u64 {
    if window.eq_ignore_ascii_case("5h") || id.ends_with("-5h") {
        300
    } else if window.eq_ignore_ascii_case("weekly") || id.ends_with("-weekly") {
        10_080
    } else {
        0
    }
}

fn antigravity_group_label(group_name: &str) -> &str {
    let trimmed = group_name.trim();
    if trimmed.eq_ignore_ascii_case("Gemini Models") {
        "Gemini"
    } else if trimmed.eq_ignore_ascii_case("Claude and GPT models") {
        "Claude/GPT"
    } else if trimmed.eq_ignore_ascii_case("Gemini 4 Argon") {
        "Argon"
    } else if trimmed.is_empty() {
        "agy"
    } else {
        trimmed
    }
}

/// The models a usage group says draw on it: agy describes each group as
/// "Models within this group: Gemini 4 Neon, Gemini 4 Carbon, …".
fn antigravity_group_models(group: &Value) -> Vec<String> {
    let listed = group
        .get("models")
        .and_then(Value::as_array)
        .map(|models| models.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>())
        .filter(|models| !models.is_empty());
    listed.unwrap_or_else(|| {
        let description = group.get("description").and_then(Value::as_str).unwrap_or_default();
        let Some((_, names)) = description.split_once(':') else { return Vec::new() };
        names.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect()
    })
}

fn antigravity_bucket_label(id: &str, group_name: &str, bucket_name: &str, window_mins: u64) -> String {
    match id {
        "gemini-5h" => "Gemini \u{00b7} 5-hour".to_owned(),
        "gemini-weekly" => "Gemini \u{00b7} Weekly".to_owned(),
        "3p-5h" => "Claude/GPT \u{00b7} 5-hour".to_owned(),
        "3p-weekly" => "Claude/GPT \u{00b7} Weekly".to_owned(),
        _ => {
            let group = antigravity_group_label(group_name);
            let suffix = match window_mins {
                300 => "5-hour",
                10_080 => "Weekly",
                _ => {
                    let trimmed = bucket_name.trim();
                    if trimmed.is_empty() { "Quota" } else { trimmed }
                }
            };
            format!("{group} \u{00b7} {suffix}")
        }
    }
}

/// Parses structured JSON output from `agy usage --json` or `agy -p /usage --output-format json`
/// into a normalized `AgentQuota`.
pub(crate) fn parse_antigravity_cli_usage(text: &str, now_ms: u64) -> Option<AgentQuota> {
    let trimmed = text.trim();
    let value: Value = serde_json::from_str(trimmed).ok().or_else(|| {
        let start = trimmed.find('{')?;
        let end = trimmed.rfind('}')?;
        serde_json::from_str(trimmed.get(start..=end)?).ok()
    })?;

    if value.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return None;
    }
    let command = value.get("command")?;
    if command.get("name").and_then(Value::as_str) != Some("usage") {
        return None;
    }
    let groups = command.get("data").and_then(|data| data.get("groups")).and_then(Value::as_array)?;

    let mut seen = HashSet::new();
    let mut windows = Vec::new();
    for group in groups {
        let group_name = group
            .get("name")
            .or_else(|| group.get("displayName"))
            .or_else(|| group.get("display_name"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else { continue };
        let pool = antigravity_group_label(group_name).to_owned();
        let models = antigravity_group_models(group);

        let mut group_windows = Vec::new();
        for bucket in buckets {
            if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(id) = bucket
                .get("id")
                .or_else(|| bucket.get("bucketId"))
                .or_else(|| bucket.get("bucket_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let Some(fraction) = bucket
                .get("remaining_fraction")
                .or_else(|| bucket.get("remainingFraction"))
                .or_else(|| {
                    bucket
                        .get("remaining")
                        .and_then(|r| r.get("remaining_fraction").or_else(|| r.get("remainingFraction")))
                })
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite())
            else {
                continue;
            };
            let window_str = bucket.get("window").and_then(Value::as_str).unwrap_or_default();
            let window_mins = antigravity_window_mins(window_str, id);
            let bucket_name = bucket
                .get("name")
                .or_else(|| bucket.get("displayName"))
                .or_else(|| bucket.get("display_name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            // Untouched buckets can report the Unix epoch (`1970-01-01T00:00:00Z` -> 0 ms).
            let resets_at_ms = bucket
                .get("reset_time")
                .or_else(|| bucket.get("resetTime"))
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_ms)
                .unwrap_or(0);
            group_windows.push(QuotaWindow {
                id: id.to_owned(),
                label: antigravity_bucket_label(id, group_name, bucket_name, window_mins),
                remaining_pct: fraction_to_pct(fraction),
                window_mins,
                resets_at_ms,
                pool: pool.clone(),
                models: models.clone(),
            });
        }
        // Show shorter windows (5-hour) before longer ones (Weekly), matching Claude and Codex.
        group_windows.sort_by_key(|w| if w.window_mins == 0 { u64::MAX } else { w.window_mins });
        windows.extend(group_windows);
    }

    if windows.is_empty() {
        return None;
    }
    Some(AgentQuota { checked_ms: now_ms, windows, reset_tickets: None, credits: None, spent: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_client_builds_with_preconfigured_rustls_ring() {
        assert!(http_client().is_some());
    }

    /// This very program as Codex's app-server, which writes what it is asked to use into `notes`.
    fn codex_that(does: &str, notes: &Path) -> Vec<String> {
        let own = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let part = format!("agent::catalog::quota::tests::{does}");
        let notes = notes.to_string_lossy().into_owned();
        vec![own, "--exact".into(), "--ignored".into(), "--nocapture".into(), part, notes]
    }

    fn plays_codex(outcome: Option<&str>) {
        use std::io::{BufRead, Write};

        let notes = std::env::args().next_back().unwrap();
        println!();
        for line in std::io::stdin().lock().lines() {
            let asked: Value = serde_json::from_str(&line.unwrap()).unwrap();
            match (asked["id"].as_u64(), outcome) {
                (Some(1), _) => println!("{}", json!({ "id": 1, "result": {} })),
                (Some(2), outcome) => {
                    let mut notes = std::fs::OpenOptions::new().create(true).append(true).open(&notes).unwrap();
                    let line = format!("{}\n", asked["params"]["idempotencyKey"].as_str().unwrap());
                    notes.write_all(line.as_bytes()).unwrap();
                    if let Some(outcome) = outcome {
                        println!("{}", json!({ "id": 2, "result": { "outcome": outcome } }));
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    #[ignore = "not a test: a Codex that uses a ticket and then falls silent"]
    fn resets() {
        plays_codex(Some("reset"));
    }

    #[test]
    #[ignore = "not a test: a Codex that never says what came of a ticket"]
    fn never_says() {
        plays_codex(None);
    }

    #[tokio::test]
    async fn a_ticket_that_was_used_counts_though_the_quota_is_not_told_after_it() {
        let notes = std::env::temp_dir().join(format!("icebow-ticket-used-{}", std::process::id()));
        let used = redeem(&codex_that("resets", &notes), None, Duration::from_secs(10)).await;
        assert!(matches!(used, Ok(None)), "{used:?}");
        let _ = std::fs::remove_file(&notes);
    }

    #[tokio::test]
    async fn a_ticket_asked_for_again_with_no_answer_yet_is_used_once() {
        let notes = std::env::temp_dir().join(format!("icebow-ticket-again-{}", std::process::id()));
        for codex in ["never_says", "never_says", "resets", "resets"] {
            let _ = redeem(&codex_that(codex, &notes), Some("ticket-1"), Duration::from_secs(4)).await;
        }
        let keys = std::fs::read_to_string(&notes).unwrap();
        let keys: Vec<_> = keys.lines().collect();
        assert_eq!(keys.len(), 4, "{keys:?}");
        assert!(keys[0] == keys[1] && keys[1] == keys[2], "it may have been used: {keys:?}");
        assert_ne!(keys[2], keys[3], "it was, so the next is another");
        let _ = std::fs::remove_file(&notes);
    }

    #[test]
    fn a_ticket_nobody_heard_of_is_another_one_after_a_while() {
        let (mut asked, ticket, now) = (Unanswered::default(), None, Instant::now());
        let first = asked.key_for(&ticket, now).unwrap();
        assert!(!asked.tells(&ticket, &first));
        let soon = now + MEANS_THE_SAME / 2;
        assert_eq!(asked.key_for(&ticket, soon).unwrap(), first);
        assert!(asked.tells(&ticket, &first), "it may have been used already");
        let later = asked.key_for(&ticket, soon + MEANS_THE_SAME).unwrap();
        assert_ne!(later, first);
        asked.answered(&ticket, &first);
        assert_eq!(asked.key_for(&ticket, soon + MEANS_THE_SAME).unwrap(), later, "a late answer is not about it");
    }

    #[tokio::test]
    async fn a_ticket_asked_for_twice_at_once_is_used_once() {
        let notes = std::env::temp_dir().join(format!("icebow-ticket-twice-{}", std::process::id()));
        let codex = codex_that("resets", &notes);
        let uses = || redeem(&codex, Some("ticket-twice"), Duration::from_secs(10));
        let (one, other) = tokio::join!(uses(), uses());
        assert!(one.is_ok() && other.is_ok(), "{one:?} {other:?}");
        let keys = std::fs::read_to_string(&notes).unwrap();
        let keys: Vec<_> = keys.lines().collect();
        assert!(keys.len() == 2 && keys[0] == keys[1], "{keys:?}");
        let _ = std::fs::remove_file(&notes);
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
    fn parses_claude_oauth_usage() {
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
    fn parses_agy_version_and_unknown_usage_errors() {
        assert_eq!(parse_agy_version("1.5.22\n"), Some((1, 5, 22)));
        assert_eq!(parse_agy_version("agy v1.1.11-rc.1"), Some((1, 1, 11)));
        assert_eq!(parse_agy_version("1.5"), None);
        assert_eq!(parse_agy_version(""), None);
        assert!(parse_agy_version("1.5.21").unwrap() >= AGY_PRINT_USAGE_MIN_VERSION);
        assert!(parse_agy_version("1.1.10").unwrap() < AGY_PRINT_USAGE_MIN_VERSION);

        assert!(is_unknown_usage_subcommand("Error: unexpected argument \"usage\".\n", ""));
        assert!(is_unknown_usage_subcommand("unknown command \"usage\"", ""));
        assert!(!is_unknown_usage_subcommand("Error: Please sign in to view account usage.", ""));
        assert!(is_agy_signed_out("Error: Please sign in to view account usage.", ""));
        assert!(is_agy_signed_out("", "authentication required"));
        assert!(!is_agy_signed_out("dial tcp: i/o timeout", ""));
    }

    #[test]
    fn parses_antigravity_cli_usage_report_with_ordering_disabled_and_epoch_resets() {
        let payload = json!({
            "conversation_id": "",
            "status": "SUCCESS",
            "duration_seconds": 0,
            "num_turns": 0,
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "Models within this group: Gemini 4 Neon, Orchestrator (Argon)",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.6816582083702087,
                                    "reset_time": "2026-12-09T10:14:11Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.9336268901824951,
                                    "reset_time": "2026-12-03T06:21:36Z"
                                }
                            ]
                        },
                        {
                            "name": "Gemini 4 Argon",
                            "buckets": [
                                {
                                    "id": "argon-weekly-1",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.004,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                },
                                {
                                    "id": "argon-disabled",
                                    "window": "weekly",
                                    "disabled": true,
                                    "remaining_fraction": 0.0
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "window": "weekly",
                                    "remaining_fraction": 0.8519142866134644,
                                    "reset_time": "2026-12-09T07:06:54Z"
                                },
                                {
                                    "id": "3p-5h",
                                    "window": "5h",
                                    "remaining_fraction": 0.7038286328315735,
                                    "reset_time": "2026-12-03T06:01:18Z"
                                }
                            ]
                        }
                    ]
                }
            }
        });

        let quota = parse_antigravity_cli_usage(&payload.to_string(), 1_796_261_000_000).unwrap();
        assert!(!quota.is_spent());
        let summary: Vec<(&str, &str, u8, u64)> =
            quota.windows.iter().map(|w| (w.id.as_str(), w.label.as_str(), w.remaining_pct, w.window_mins)).collect();
        assert_eq!(
            summary,
            vec![
                ("gemini-5h", "Gemini \u{00b7} 5-hour", 93, 300),
                ("gemini-weekly", "Gemini \u{00b7} Weekly", 68, 10_080),
                ("argon-weekly-1", "Argon \u{00b7} Weekly", 1, 10_080),
                ("3p-5h", "Claude/GPT \u{00b7} 5-hour", 70, 300),
                ("3p-weekly", "Claude/GPT \u{00b7} Weekly", 85, 10_080),
            ]
        );
        assert_eq!(quota.windows[2].resets_at_ms, 0, "Unix epoch reset_time is treated as inactive");
        assert!(quota.windows[0].resets_at_ms > 0);
        assert_eq!(quota.binding_window().map(|w| w.id.as_str()), Some("argon-weekly-1"));
        let pools: Vec<(&str, &str, Vec<&str>)> = quota
            .windows
            .iter()
            .map(|w| (w.id.as_str(), w.pool.as_str(), w.models.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(pools[0], ("gemini-5h", "Gemini", vec!["Gemini 4 Neon", "Orchestrator (Argon)"]));
        assert_eq!(pools[2], ("argon-weekly-1", "Argon", vec![]));
        assert_eq!(quota.glance_window(Some("Gemini 4 Neon")).map(|w| w.id.as_str()), Some("gemini-5h"));

        let failed = json!({ "status": "ERROR", "command": { "name": "usage", "data": { "groups": [] } } });
        assert_eq!(parse_antigravity_cli_usage(&failed.to_string(), 0), None);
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
        let fresh = spent_snapshot(None, None, 2_000_000, 1_000_000);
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
                    ..Default::default()
                },
                QuotaWindow {
                    id: "7d".into(),
                    label: "Weekly".into(),
                    remaining_pct: 60,
                    window_mins: 10_080,
                    resets_at_ms: 0,
                    ..Default::default()
                },
            ],
            ..AgentQuota::default()
        };
        let merged = spent_snapshot(Some(&existing), None, 3_000_000, 1_000_000);
        assert!(merged.is_spent());
        assert_eq!(merged.windows[0].remaining_pct, 0);
        assert_eq!(merged.windows[0].resets_at_ms, 3_000_000);
        assert_eq!(merged.windows[1].remaining_pct, 60);
    }

    #[test]
    fn spent_snapshot_spends_only_the_pool_the_model_draws_on() {
        let window = |pool: &str, remaining_pct, model: &str| QuotaWindow {
            id: format!("{pool}-5h"),
            remaining_pct,
            pool: pool.into(),
            models: vec![model.into()],
            ..Default::default()
        };
        let existing = AgentQuota {
            windows: vec![window("Gemini", 20, "Gemini 4 Neon"), window("Claude/GPT", 60, "Claude Opus 4.6")],
            ..Default::default()
        };
        let left = |model| {
            let quota = spent_snapshot(Some(&existing), model, 0, 1);
            (quota.spent, quota.windows[0].remaining_pct, quota.windows[1].remaining_pct)
        };
        assert_eq!(left(Some("Claude Opus 4.6 (Thinking)")), (false, 20, 0));
        assert_eq!(left(Some("Gemini 4 Neon (High)")), (false, 0, 60));
        assert_eq!(left(None), (false, 20, 60), "an unknown pool is left for the next poll");
    }

    #[test]
    fn parses_codex_reset_ticket_outcomes() {
        assert_eq!(parse_codex_consume_outcome(&json!({ "outcome": "reset" })).unwrap(), CodexConsumeOutcome::Reset);
        assert_eq!(
            parse_codex_consume_outcome(&json!({ "outcome": "nothingToReset" })).unwrap(),
            CodexConsumeOutcome::NothingToReset
        );
        assert_eq!(
            parse_codex_consume_outcome(&json!({ "outcome": "noCredit" })).unwrap(),
            CodexConsumeOutcome::NoCredit
        );
        assert_eq!(
            parse_codex_consume_outcome(&json!({ "outcome": "alreadyRedeemed" })).unwrap(),
            CodexConsumeOutcome::AlreadyRedeemed
        );
        assert!(parse_codex_consume_outcome(&json!({ "outcome": "unknown" })).is_err());
        assert!(parse_codex_consume_outcome(&json!({})).is_err());
    }

    #[tokio::test]
    #[ignore = "reads live quota from installed agents: pass --ignored"]
    async fn reads_live_quota_from_installed_agents() {
        let home = home_dir().unwrap().join(".icebow");
        let agents = super::super::known::Agents::open(&home, super::super::known::KnownAgent::known());
        for id in [CLAUDE, CODEX, AGY] {
            let Some((name, server)) = agents.start(id) else {
                eprintln!("{id}: not installed");
                continue;
            };
            let quota = ask(id, &server, true, None).await;
            eprintln!("{name} ({id}): {quota:#?}");
            assert!(matches!(quota, QuotaOutcome::Available(_)), "expected live quota for {name} ({id})");
        }
    }
}
