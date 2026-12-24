//! Claude Code's usage-limit resets, the ones its `/limit-reset` offers and spends.
//!
//! Anthropic grants them (`cedar_ember`) on its OAuth usage endpoint, and only to a caller naming
//! itself as Claude Code. The CLI has no stdio request that reads or spends them, so this asks
//! Anthropic with Claude Code's own sign-in.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    process::Stdio,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use icebow_proto::{ResetTicket, ResetTickets};
use serde_json::{Value, json};
use tokio::process::Command;

use super::{CLAUDE_FALLBACK_USER_AGENT, claude_credentials_token, http_client, now_ms, uuid_v4};
use crate::time::parse_rfc3339_ms;

const GRANTS_URL: &str = "https://api.anthropic.com/api/oauth/usage?cedar_ember=1&skip_spend=1";
const PROFILE_URL: &str = "https://api.anthropic.com/api/oauth/profile";
const ORGANIZATIONS_URL: &str = "https://api.anthropic.com/api/organizations";
/// The usage endpoint rate-limits hard, and grants change rarely.
const KEPT_FOR: Duration = Duration::from_secs(15 * 60);
const VERSION_ASKED_FOR: Duration = Duration::from_secs(10);

/// What the last reading found, and for which sign-in.
struct Reading {
    sign_in: u64,
    at: Instant,
    tickets: Option<ResetTickets>,
}

struct Known {
    reading: Option<Reading>,
    /// The grant and request id of a claim whose answer never settled it: asked again under the
    /// same id, Anthropic answers `already_used` rather than spending another reset.
    unsettled: Option<(String, String)>,
}

static KNOWN: Mutex<Known> = Mutex::new(Known { reading: None, unsettled: None });

fn known() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The resets the signed-in account can spend, `None` when it has none. `clis` are the Claude Code
/// invocations to take a version from.
pub(super) async fn tickets(clis: &[Vec<String>]) -> Option<ResetTickets> {
    let token = claude_credentials_token(now_ms()).await?;
    let mut hasher = DefaultHasher::new();
    token.hash(&mut hasher);
    let sign_in = hasher.finish();
    let unexpired = |tickets: &ResetTickets| tickets.next_expires_ms == 0 || tickets.next_expires_ms > now_ms();
    let kept = known()
        .reading
        .as_ref()
        .filter(|reading| reading.sign_in == sign_in)
        .map(|reading| (reading.at.elapsed() < KEPT_FOR, reading.tickets.clone()));
    if let Some((true, tickets)) = &kept {
        return tickets.clone().filter(unexpired);
    }
    let tickets = match get(GRANTS_URL, &token, &user_agent(clis).await).await {
        Some(usage) => parse_grants(&usage, now_ms()),
        // A refused reading says nothing about the grants, and asking again at once only prolongs it.
        None => kept.and_then(|(_, tickets)| tickets).filter(unexpired),
    };
    known().reading = Some(Reading { sign_in, at: Instant::now(), tickets: tickets.clone() });
    tickets
}

/// Spends one reset of the grant `ticket_id`, or of the one Anthropic would spend next.
pub(super) async fn claim(clis: &[Vec<String>], ticket_id: Option<&str>) -> anyhow::Result<()> {
    let grant = ticket_id
        .map(str::to_owned)
        .or_else(|| {
            let known = known();
            Some(known.reading.as_ref()?.tickets.as_ref()?.items.first()?.id.clone())
        })
        .filter(|id| is_grant_id(id))
        .ok_or_else(|| anyhow::anyhow!("No Claude reset is available."))?;
    let token = claude_credentials_token(now_ms()).await.ok_or_else(|| {
        anyhow::anyhow!("Claude Code\u{2019}s sign-in is missing or expired. Sign in again, then retry.")
    })?;
    let agent = user_agent(clis).await;
    let organization = get(PROFILE_URL, &token, &agent)
        .await
        .and_then(|profile| profile.get("organization")?.get("uuid")?.as_str().map(str::to_owned))
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
        .ok_or_else(|| anyhow::anyhow!("Could not read your Claude account. Nothing was used."))?;

    let request_id = match &known().unsettled {
        Some((of, request_id)) if *of == grant => request_id.clone(),
        _ => uuid_v4()?,
    };
    let client = http_client().ok_or_else(|| anyhow::anyhow!("Could not reach Claude. Nothing was used."))?;
    known().unsettled = Some((grant.clone(), request_id.clone()));
    let unanswered =
        || anyhow::anyhow!("Claude did not confirm the reset. Check your limits in a moment before trying it again.");
    let response = client
        .post(format!("{ORGANIZATIONS_URL}/{organization}/reset_rate_limits"))
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", agent)
        .json(&json!({ "program": "cedar_ember", "grant_id": grant, "request_id": request_id }))
        .send()
        .await
        .map_err(|_| unanswered())?;
    let status = response.status();
    if matches!(status.as_u16(), 401 | 403) {
        anyhow::bail!("Claude rejected this sign-in. Sign in again, then retry.");
    }
    if !status.is_success() {
        anyhow::bail!("Claude could not use the reset (HTTP {}). Try again in a moment.", status.as_u16());
    }
    let answer: Value = response.json().await.map_err(|_| unanswered())?;
    let claimed = parse_claim(&answer);
    let mut known = known();
    known.reading = None;
    if claimed != Claimed::Unconfirmed {
        known.unsettled = None;
    }
    match claimed {
        Claimed::Reset => Ok(()),
        Claimed::NothingToReset => {
            anyhow::bail!("Nothing to reset right now \u{2014} your Claude limits don\u{2019}t need it.")
        }
        Claimed::Gone => anyhow::bail!("That Claude reset is no longer available."),
        Claimed::NotNow => anyhow::bail!("That Claude reset can\u{2019}t be used right now. Try again later."),
        Claimed::Unconfirmed => Err(unanswered()),
        Claimed::Refused => anyhow::bail!("Claude refused the reset."),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claimed {
    Reset,
    NothingToReset,
    Gone,
    NotNow,
    Unconfirmed,
    Refused,
}

fn parse_claim(answer: &Value) -> Claimed {
    let said = |key: &str| answer.get(key).and_then(Value::as_str).unwrap_or_default();
    match (said("result"), said("reason")) {
        ("reset" | "already_used", _) => Claimed::Reset,
        ("not_limited", _) => Claimed::NothingToReset,
        ("reset_unconfirmed" | "stamp_indeterminate", _) | (_, "reset_unconfirmed" | "stamp_indeterminate") => {
            Claimed::Unconfirmed
        }
        ("cooldown", _) | (_, "cooldown" | "paused" | "low_priority_active") => Claimed::NotNow,
        ("ineligible", _) | (_, "no_grant" | "unknown_grant" | "not_next_grant") => Claimed::Gone,
        _ => Claimed::Refused,
    }
}

fn is_grant_id(id: &str) -> bool {
    (1..=40).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// Reads the `cedar_ember` block of a usage answer. Anthropic spends grants in its own order, so
/// only the next one is listed to be used; `available` counts every live one.
fn parse_grants(usage: &Value, now_ms: u64) -> Option<ResetTickets> {
    let block = usage.get("cedar_ember")?;
    if block.get("eligible").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let next = block.get("next_grant_id")?.as_str()?;
    let mut available = 0_u32;
    let mut ticket = None;
    for grant in block.get("grants")?.as_array()? {
        let Some(id) = grant.get("id").and_then(Value::as_str) else { continue };
        let left = grant.get("resets_left").and_then(Value::as_u64).unwrap_or(0).min(u64::from(u32::MAX)) as u32;
        let time = |key: &str| grant.get(key).and_then(Value::as_str).and_then(parse_rfc3339_ms).unwrap_or(0);
        let (starts_at_ms, expires_at_ms) = (time("starts_at"), time("ends_at"));
        let paused = grant.get("paused").and_then(Value::as_bool) == Some(true);
        if left == 0 || paused || starts_at_ms > now_ms || (expires_at_ms > 0 && expires_at_ms <= now_ms) {
            continue;
        }
        available = available.saturating_add(left);
        if id == next {
            let title = grant.get("label").and_then(Value::as_str).unwrap_or_default().to_owned();
            ticket = Some(ResetTicket { id: id.to_owned(), title, expires_at_ms });
        }
    }
    let ticket = ticket?;
    Some(ResetTickets { available, next_expires_ms: ticket.expires_at_ms, items: vec![ticket] })
}

async fn get(url: &str, token: &str, agent: &str) -> Option<Value> {
    let response = http_client()?
        .get(url)
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", agent)
        .header("Accept", "application/json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

/// Names the installed Claude Code: Anthropic withholds grants from versions it finds too old.
async fn user_agent(clis: &[Vec<String>]) -> String {
    for argv in clis {
        let Some((program, args)) = argv.split_first() else { continue };
        let mut cmd = Command::new(program);
        cmd.args(args).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        let Ok(Ok(out)) = tokio::time::timeout(VERSION_ASKED_FOR, cmd.output()).await else { continue };
        let text = String::from_utf8_lossy(&out.stdout);
        let version = text.split_whitespace().next().filter(|word| word.starts_with(|c: char| c.is_ascii_digit()));
        if let Some(version) = version.filter(|_| out.status.success()) {
            return format!("claude-cli/{version} (external, cli)");
        }
    }
    CLAUDE_FALLBACK_USER_AGENT.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> u64 {
        parse_rfc3339_ms(text).unwrap()
    }

    #[test]
    fn lists_the_next_grant_and_counts_every_live_one() {
        let grant = |id: &str, left: u64, ends: &str, paused: bool| {
            json!({ "id": id, "label": format!("Label {id}"), "resets_left": left,
                    "starts_at": "2026-12-01T00:00:00+00:00", "ends_at": ends, "paused": paused })
        };
        let usage = json!({ "cedar_ember": {
            "eligible": true,
            "next_grant_id": "soon",
            "grants": [
                grant("later", 2, "2027-02-01T00:00:00+00:00", false),
                grant("soon", 1, "2026-12-25T07:59:00+00:00", false),
                grant("spent", 0, "2027-02-01T00:00:00+00:00", false),
                grant("held", 1, "2027-02-01T00:00:00+00:00", true),
                grant("over", 1, "2026-12-02T00:00:00+00:00", false),
            ],
        }});
        let now = at("2026-12-24T00:00:00+00:00");
        let tickets = parse_grants(&usage, now).unwrap();
        assert_eq!(tickets.available, 3);
        assert_eq!(tickets.next_expires_ms, at("2026-12-25T07:59:00+00:00"));
        assert_eq!(tickets.items.len(), 1);
        assert_eq!((tickets.items[0].id.as_str(), tickets.items[0].title.as_str()), ("soon", "Label soon"));

        assert_eq!(parse_grants(&usage, at("2026-12-26T00:00:00+00:00")), None, "the next grant has expired");
        assert_eq!(parse_grants(&json!({ "cedar_ember": null }), now), None);
        assert_eq!(parse_grants(&json!({ "cedar_ember": { "eligible": false, "grants": [] } }), now), None);
    }

    #[test]
    fn reads_claim_answers() {
        let claimed = |result: &str, reason: &str| parse_claim(&json!({ "result": result, "reason": reason }));
        assert_eq!(claimed("reset", ""), Claimed::Reset);
        assert_eq!(claimed("already_used", ""), Claimed::Reset);
        assert_eq!(claimed("not_limited", ""), Claimed::NothingToReset);
        assert_eq!(claimed("ineligible", "unknown_grant"), Claimed::Gone);
        assert_eq!(claimed("unavailable", "not_next_grant"), Claimed::Gone);
        assert_eq!(claimed("unavailable", "paused"), Claimed::NotNow);
        assert_eq!(claimed("reset_unconfirmed", ""), Claimed::Unconfirmed);
        assert_eq!(claimed("unavailable", "not_authorized"), Claimed::Refused);
        assert!(is_grant_id("full-reset-2612"));
        assert!(!is_grant_id("../x"));
    }
}
