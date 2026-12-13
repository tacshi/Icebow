//! Rex host configuration persistence, hostname normalization, and message formatting helpers.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use alton_proto::{EmbeddedTailscaleStatus, RexHostConfig};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::client::RexPerformRequest;

const REX_CONFIG_FILE: &str = "rex.json";
const REX_DISCOVERED_OVERRIDES_FILE: &str = "rex-discovered.json";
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

fn is_shell_program_name(name: &str) -> bool {
    let base = name.trim().rsplit(['/', '\\']).next().unwrap_or(name).trim_start_matches('-').to_ascii_lowercase();
    matches!(
        base.as_str(),
        "shell"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "nu"
            | "nushell"
            | "pwsh"
            | "pwsh.exe"
            | "powershell"
            | "powershell.exe"
            | "cmd"
            | "cmd.exe"
            | "dash"
            | "ksh"
            | "tcsh"
            | "csh"
    )
}

fn is_bare_shell_title(title: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_shell_program_name(trimmed) {
        return true;
    }
    let first_token = trimmed.split_whitespace().next().unwrap_or(trimmed);
    is_shell_program_name(first_token)
}

fn title_looks_like_coding_agent(title: &str) -> bool {
    let low = title.to_ascii_lowercase();
    const KNOWN_AGENTS: &[&str] =
        &["claude", "codex", "opencode", "aider", "gemini", "amp", "goose", "cursor", "antigravity", "agy", "alton"];
    low.split(|c: char| !c.is_ascii_alphanumeric()).filter(|tok| !tok.is_empty()).any(|tok| KNOWN_AGENTS.contains(&tok))
}

/// Verifies whether a Rex terminal pane is actively running a TUI / coding agent expecting a reply
/// rather than an idle interactive shell prompt where submitting text + `\r` would execute shell commands.
pub(super) fn is_safe_reply_back_pane(
    title: Option<&str>,
    program_state: Option<&str>,
    program_kind: Option<&str>,
) -> bool {
    if let Some(kind) = program_kind.map(str::trim).filter(|s| !s.is_empty())
        && is_shell_program_name(kind)
    {
        return false;
    }
    let bare_shell_title = title.is_some_and(is_bare_shell_title);
    if let Some(state) = program_state.map(str::trim).filter(|s| !s.is_empty()) {
        let state_low = state.to_ascii_lowercase();
        let has_non_shell_kind = program_kind.map(str::trim).is_some_and(|k| !k.is_empty());
        if bare_shell_title && !has_non_shell_kind {
            return false;
        }
        return matches!(state_low.as_str(), "working" | "blocked" | "waiting" | "idle" | "done");
    }
    matches!(
        title.map(str::trim).filter(|s| !s.is_empty()),
        Some(t) if !bare_shell_title && title_looks_like_coding_agent(t)
    )
}

/// Formats an Alton session's completed reply for automatic `reply_back` delivery into a Rex pane.
pub(super) fn format_outbound_rex_reply(
    computer: Option<&str>,
    alton_session_id: &str,
    state: &str,
    reply_text: Option<&str>,
    active_client_label: &str,
) -> String {
    let clean_computer = computer.map(sanitize_reply_back_text);
    let where_str = clean_computer.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Alton");
    let clean_session = sanitize_reply_back_text(alton_session_id);
    let clean_state = sanitize_reply_back_text(state);
    let clean_label = sanitize_reply_back_text(active_client_label);
    let clean_reply = reply_text.map(sanitize_reply_back_text);
    let header = format!("[From Alton ({where_str} · session {clean_session} · {clean_state})]");
    let body = clean_reply.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("(no text reply)");
    format!(
        "{header}\n\n{body}\n\n(To continue this thread, run: rex -C {clean_label} do alton.message_session session={clean_session} message=\"...\" reply_back=true --json)"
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
    if normalized.contains('\n') {
        let sanitized = normalized.replace(BRACKETED_PASTE_END, "");
        (format!("{BRACKETED_PASTE_START}{sanitized}{BRACKETED_PASTE_END}"), true)
    } else {
        (normalized, true)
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
