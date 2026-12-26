//! Rex host configuration persistence, hostname normalization, and message formatting helpers.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{EmbeddedTailscaleStatus, RexHostConfig};
use serde::{Deserialize, Serialize};

use super::client::RexPerformRequest;

const REX_CONFIG_FILE: &str = "rex.json";
const REX_DISCOVERED_OVERRIDES_FILE: &str = "rex-discovered.json";
const REX_SYNC_META_FILE: &str = "rex-sync.json";
const BRACKETED_PASTE_START: &str = "\x1b[200~";
const BRACKETED_PASTE_END: &str = "\x1b[201~";

pub(super) fn format_inbound_rex_message(
    host_label: &str,
    req: &RexPerformRequest,
    body: &str,
    reply_back_armed: bool,
) -> String {
    let mut from_parts = vec![format!("host: {host_label}")];
    if let Some(sid) = &req.session_id {
        from_parts.push(format!("session: {sid}"));
    }
    if let Some(bid) = &req.block_id {
        from_parts.push(format!("block: {bid}"));
    }
    if let Some(label) = req.requester_label.as_deref().or(req.requester_name.as_deref()) {
        from_parts.push(format!("client: {label}"));
    }
    let header = format!("[From Rex ({})]", from_parts.join(" · "));

    let reply_hint = if reply_back_armed {
        match (&req.session_id, &req.block_id) {
            (Some(sid), Some(bid)) => format!(
                "\n\n(Your final reply will be delivered back to that Rex pane automatically, or you can call `message_rex` with host=\"{host_label}\", session=\"{sid}\", block=\"{bid}\" directly.)"
            ),
            (Some(sid), None) => format!(
                "\n\n(Your final reply will be delivered back to that Rex session automatically, or you can call `message_rex` with host=\"{host_label}\", session=\"{sid}\" directly.)"
            ),
            _ => "\n\n(Your final reply will be delivered back to the calling Rex pane automatically.)".to_owned(),
        }
    } else {
        match (&req.session_id, &req.block_id) {
            (Some(sid), Some(bid)) => format!(
                "\n\n(To reply to that Rex pane, call `message_rex` with host=\"{host_label}\", session=\"{sid}\", block=\"{bid}\".)"
            ),
            (Some(sid), None) => format!(
                "\n\n(To reply to that Rex session, call `message_rex` with host=\"{host_label}\", session=\"{sid}\".)"
            ),
            _ => {
                format!("\n\n(To inspect or reply to Rex, call `list_rex` / `message_rex` for host=\"{host_label}\".)")
            }
        }
    };
    format!("{header}\n\n{body}{reply_hint}")
}

/// Strips terminal control bytes (C0 `\x00..=\x08`, `\x0b..=\x0c`, `\x0e..=\x1f`, DEL `\x7f`,
/// C1 `\u{0080}..=\u{009f}`, and embedded bracketed-paste markers) from untrusted automated
/// `reply_back` text so prompt-injected agent output cannot send Ctrl-C, Ctrl-D, Ctrl-Z, or raw
/// ANSI/OSC escape sequences to a Rex terminal.
pub(super) fn sanitize_reply_back_text(raw: &str) -> String {
    let stripped = raw
        .replace(BRACKETED_PASTE_START, "")
        .replace(BRACKETED_PASTE_END, "")
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    stripped
        .chars()
        .filter(
            |&c| !matches!(c, '\x00'..='\x08' | '\x0b'..='\x0c' | '\x0e'..='\x1f' | '\x7f' | '\u{0080}'..='\u{009f}'),
        )
        .collect()
}

/// Encodes sanitized automated `reply_back` text strictly inside bracketed paste markers.
pub(super) fn encode_reply_back_input(text: &str) -> (String, bool) {
    let clean = sanitize_reply_back_text(text);
    let body = clean.trim_end_matches('\n');
    if body.is_empty() {
        return (String::new(), false);
    }
    (format!("{BRACKETED_PASTE_START}{body}{BRACKETED_PASTE_END}"), true)
}

/// Verifies whether a Rex terminal pane is actively running a TUI / coding agent expecting a reply
/// rather than an idle interactive shell prompt where submitting text + `\r` would execute shell commands.
pub(super) fn is_safe_reply_back_pane(
    title: Option<&str>,
    program_state: Option<&str>,
    program_kind: Option<&str>,
) -> bool {
    icebow_proto::is_rex_safe_reply_back_pane(title, program_state, program_kind)
}

/// Formats an Icebow session's completed reply for automatic `reply_back` delivery into a Rex pane.
pub(super) fn format_outbound_rex_reply(
    computer: Option<&str>,
    icebow_session_id: &str,
    state: &str,
    reply_text: Option<&str>,
    active_client_label: &str,
) -> String {
    let clean_computer = computer.map(sanitize_reply_back_text);
    let where_str = clean_computer.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Icebow");
    let clean_session = sanitize_reply_back_text(icebow_session_id);
    let clean_state = sanitize_reply_back_text(state);
    let clean_label = sanitize_reply_back_text(active_client_label);
    let clean_reply = reply_text.map(sanitize_reply_back_text);
    let header = format!("[From Icebow ({where_str} · session {clean_session} · {clean_state})]");
    let body = clean_reply.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("(no text reply)");
    format!(
        "{header}\n\n{body}\n\n(To continue this thread, run: rex -C {clean_label} do icebow.message_session session={clean_session} message=\"...\" reply_back=true --json)"
    )
}

/// Encodes text for `com.superlogical.terminal.write`.
///
/// When `submit` is true:
/// - Strips trailing `\r`/`\n` so we always submit with a single explicit `\r` after a short pause.
/// - Wraps multiline bodies (containing internal newlines) in bracketed paste
///   (`\x1b[200~...\x1b[201~`) so TUI coding agents (Claude Code, Codex, OpenCode) do not submit
///   prematurely on embedded newlines, while keeping single-line shell commands plain.
///
/// Returns `(payload_to_write, should_send_enter)`.
pub(super) fn encode_terminal_input(text: &str, submit: bool) -> (String, bool) {
    if !submit {
        return (text.to_owned(), false);
    }
    let body = text.trim_end_matches(['\r', '\n']);
    if body.is_empty() {
        return (String::new(), true);
    }
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let mut sanitized = normalized;
    while sanitized.contains(BRACKETED_PASTE_END) {
        sanitized = sanitized.replace(BRACKETED_PASTE_END, "");
    }
    sanitized.retain(|c| c == '\n' || c == '\t' || !c.is_control());
    if sanitized.contains('\n') {
        (format!("{BRACKETED_PASTE_START}{sanitized}{BRACKETED_PASTE_END}"), true)
    } else {
        (sanitized, true)
    }
}

pub(super) fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max_lines {
        text.trim_end().to_owned()
    } else {
        lines[lines.len() - max_lines..].join("\n").trim_end().to_owned()
    }
}

pub(super) fn active_magic_dns_suffix(status: &EmbeddedTailscaleStatus) -> Option<String> {
    if let Some(dns) = status.dns_name.as_deref() {
        let trimmed = dns.trim().trim_end_matches('.');
        if let Some((_, suffix)) = trimmed.split_once('.')
            && !suffix.is_empty()
        {
            return Some(suffix.to_ascii_lowercase());
        }
    }
    status.tailnet_name.as_deref().map(|s| s.trim().trim_matches('.').to_ascii_lowercase()).filter(|s| s.contains('.'))
}

/// Validates and normalizes a user-supplied Rex Tailscale hostname (stripping scheme/path/trailing
/// dot and rejecting invalid characters or raw IP addresses, since Rex's Tailscale TLS cert is
/// issued for its MagicDNS name).
#[cfg(test)]
pub(in crate::host::devices) fn normalize_rex_host(raw: &str) -> Result<String> {
    let mut s = raw.trim();
    if s.is_empty() {
        bail!("Enter a Rex Tailscale hostname, such as rex.your-tailnet.ts.net or rex.");
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("Rex hostname must not contain spaces or control characters.");
    }
    for scheme in ["https://", "http://", "wss://", "ws://"] {
        if let Some(rest) = s.strip_prefix(scheme) {
            s = rest;
            break;
        }
    }
    if s.contains('@') {
        bail!("Rex hostname must not include credentials.");
    }
    // Drop optional path/query and optional :port suffix.
    s = s.split(['/', '?', '#']).next().unwrap_or("");
    if let Some((h, _port)) = s.rsplit_once(':') {
        s = h;
    }
    let s = s.trim_end_matches('.').to_ascii_lowercase();
    if s.is_empty() || s.len() > 253 {
        bail!("Rex hostname must be a valid DNS name.");
    }
    if s.parse::<std::net::IpAddr>().is_ok() {
        bail!("Use Rex's Tailscale MagicDNS name (e.g. rex.your-tailnet.ts.net) rather than a raw IP address.");
    }
    if s.starts_with('.') || s.starts_with('-') || s.ends_with('-') || s.contains("..") {
        bail!("Rex hostname `{s}` is not a valid DNS name.");
    }
    if !s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.') {
        bail!("Rex hostname `{s}` contains invalid characters.");
    }
    Ok(s)
}

/// Resolves a normalized Rex host against the active tailnet's MagicDNS suffix when a short
/// single-label hostname (like `rex`) was entered.
pub(in crate::host::devices) fn resolve_rex_host(host: &str, magic_dns_suffix: Option<&str>) -> Result<String> {
    if host.contains('.') {
        return Ok(host.to_owned());
    }
    let Some(suffix) = magic_dns_suffix.filter(|s| !s.is_empty()) else {
        bail!(
            "Built-in Tailscale MagicDNS suffix is not known yet; sign in to built-in Tailscale or enter the full `.ts.net` name."
        );
    };
    Ok(format!("{host}.{suffix}"))
}

pub(super) fn make_rex_id_among(seed: &str, existing_ids: &[String]) -> String {
    let base: String = seed
        .split('.')
        .next()
        .unwrap_or("rex")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "rex" } else { base };
    if !existing_ids.iter().any(|id| id == base) {
        return base.to_owned();
    }
    for i in 2..=999 {
        let candidate = format!("{base}-{i}");
        if !existing_ids.iter().any(|id| id == &candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", existing_ids.len() + 1)
}

pub(super) fn make_rex_id(host: &str, existing: &[RexHostConfig]) -> String {
    let ids: Vec<String> = existing.iter().map(|c| c.id.clone()).collect();
    make_rex_id_among(host, &ids)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DiscoveredHostOverride {
    pub enabled: bool,
    pub notify_blocked: bool,
}

pub(super) fn discovered_override_key(parent_id: &str, rex_entry_id: Option<&str>, label: &str) -> String {
    match rex_entry_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(entry_id) => format!("{parent_id}::id:{entry_id}"),
        None => format!("{parent_id}::label:{}", label.trim().to_ascii_lowercase()),
    }
}

fn config_path(home: &Path) -> PathBuf {
    home.join(REX_CONFIG_FILE)
}

fn discovered_overrides_path(home: &Path) -> PathBuf {
    home.join(REX_DISCOVERED_OVERRIDES_FILE)
}

pub(super) fn load_configs(home: &Path) -> Vec<RexHostConfig> {
    std::fs::read(config_path(home)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub(super) fn save_configs(home: &Path, configs: &[RexHostConfig]) -> Result<()> {
    write_private_json(&config_path(home), configs)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct RexSyncMeta {
    #[serde(default)]
    pub updated_ms: HashMap<String, u64>,
    #[serde(default)]
    pub tombstones: HashMap<String, u64>,
}

fn now_sync_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |since| (since.as_millis() as u64).max(1))
}

fn bump_sync_ms(prev: u64) -> u64 {
    now_sync_ms().max(prev.saturating_add(1))
}

impl RexSyncMeta {
    pub fn prev_ts(&self, key: &str) -> u64 {
        self.updated_ms.get(key).copied().unwrap_or(0).max(self.tombstones.get(key).copied().unwrap_or(0))
    }

    pub fn record_active(&mut self, key: String) -> u64 {
        let next = bump_sync_ms(self.prev_ts(&key));
        self.tombstones.remove(&key);
        self.updated_ms.insert(key, next);
        next
    }

    pub fn record_deleted(&mut self, key: String) -> u64 {
        let next = bump_sync_ms(self.prev_ts(&key));
        self.updated_ms.remove(&key);
        self.tombstones.insert(key, next);
        next
    }
}

fn sync_meta_path(home: &Path) -> PathBuf {
    home.join(REX_SYNC_META_FILE)
}

pub(super) fn load_sync_meta(home: &Path) -> RexSyncMeta {
    std::fs::read(sync_meta_path(home)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub(super) fn save_sync_meta(home: &Path, meta: &RexSyncMeta) -> Result<()> {
    write_private_json(&sync_meta_path(home), meta)
}

pub(super) fn load_discovered_overrides(home: &Path) -> HashMap<String, DiscoveredHostOverride> {
    std::fs::read(discovered_overrides_path(home))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn save_discovered_overrides(
    home: &Path,
    overrides: &HashMap<String, DiscoveredHostOverride>,
) -> Result<()> {
    write_private_json(&discovered_overrides_path(home), overrides)
}

fn write_private_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::{
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        f.write_all(&bytes)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, path).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}
