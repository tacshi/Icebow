use serde::{Deserialize, Serialize};

/// Default HTTPS port used by Rex's built-in Tailscale server.
pub const DEFAULT_REX_PORT: u16 = 443;

fn default_rex_port() -> u16 {
    DEFAULT_REX_PORT
}

fn is_default_rex_port(port: &u16) -> bool {
    *port == DEFAULT_REX_PORT
}

fn default_true() -> bool {
    true
}

/// Persisted configuration for one Rex server (Tailscale MagicDNS, `ssh://`, `unix://`, or HTTP/HTTPS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RexHostConfig {
    pub id: String,
    pub label: String,
    /// Primary endpoint: Tailscale MagicDNS hostname (e.g. `rex.tail1234.ts.net`), short tailnet
    /// node name, or an explicit Rex endpoint URI (`ssh://user@host`, `unix:///path`, `https://...`).
    pub host: String,
    /// Optional ordered fallback endpoints (e.g. additional `ssh://` addresses tried in order after `host`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<String>,
    #[serde(default = "default_rex_port", skip_serializing_if = "is_default_rex_port")]
    pub port: u16,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Whether OSC 7501 `blocked` pane transitions on this Rex server push phone notifications.
    #[serde(default = "default_true")]
    pub notify_blocked: bool,
    /// Optional icon name (e.g. `"cloud"`, `"computer"`, `"rex"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Returns `true` when `host` is a Tailscale MagicDNS name or short tailnet node name that dials
/// through Icebow's built-in `tsnet` rather than `ssh://`, `unix://`, or direct HTTP/HTTPS.
pub fn rex_host_requires_tailscale(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ssh://")
        || lower.starts_with("unix://")
        || lower.starts_with('/')
        || lower.starts_with("http://")
        || lower.starts_with("ws://")
    {
        return false;
    }
    if let Some(rest) = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("wss://")) {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_only = authority.rsplit_once(':').map_or(authority, |(h, _)| h).trim_end_matches('.');
        return host_only.ends_with(".ts.net") || !host_only.contains('.');
    }
    let authority = lower.split(['/', '?', '#']).next().unwrap_or("");
    let host_only = if authority.starts_with('[') {
        authority.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, _)| h)
    }
    .trim_end_matches('.');
    if host_only == "localhost"
        || host_only.ends_with(".localhost")
        || host_only.ends_with(".local")
        || host_only.ends_with(".lan")
        || host_only.ends_with(".home.arpa")
    {
        return false;
    }
    host_only.parse::<std::net::IpAddr>().is_err()
}

/// Live connection state of one Rex bridge target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RexHostState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Error,
}

/// Live status snapshot of one configured or discovered Rex server.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexHostStatus {
    pub id: String,
    pub label: String,
    pub host: String,
    /// Ordered fallback endpoints configured or discovered for this host (excluding `host` when duplicated).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<String>,
    #[serde(default = "default_rex_port", skip_serializing_if = "is_default_rex_port")]
    pub port: u16,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub notify_blocked: bool,
    #[serde(default)]
    pub state: RexHostState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub session_count: usize,
    /// Number of terminal blocks on this Rex server currently in OSC 7501 `blocked` state.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub blocked_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Optional Rex host icon hint (e.g. `"cloud"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Label of the parent Rex server that reported this host via `hosts.list`, if auto-discovered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovered_from: Option<String>,
    /// Stable host identity reported by the Rex server in `welcome` / `server.status`, used to
    /// deduplicate the same Rex server reached through multiple paired Icebow computers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_host_id: Option<String>,
    /// True when this Rex server runs on the same physical machine as this Icebow host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_local: bool,
}

/// Minimum normalized width/height of a Rex floating layer (`[x, y, w, h]`).
pub const REX_FLOAT_MIN_SIZE: f32 = 0.18;
/// Minimum normalized split ratio for a Rex tiled pane divider.
pub const REX_SPLIT_MIN_RATIO: f32 = 0.10;
/// Maximum normalized split ratio for a Rex tiled pane divider.
pub const REX_SPLIT_MAX_RATIO: f32 = 0.90;

/// Clamps a Rex split divider ratio to the canonical `[0.10, 0.90]` range (defaulting non-finite
/// values to `0.5`).
pub fn clamp_rex_split_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() { ratio.clamp(REX_SPLIT_MIN_RATIO, REX_SPLIT_MAX_RATIO) } else { 0.5 }
}

/// Clamps normalized floating-layer bounds `[x, y, w, h]` into `[0.0, 1.0]` using the canonical
/// minimum pane size (`0.18`).
pub fn clamp_rex_floating_bounds([x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let w = if w.is_finite() { w.clamp(REX_FLOAT_MIN_SIZE, 1.0) } else { 0.70 };
    let h = if h.is_finite() { h.clamp(REX_FLOAT_MIN_SIZE, 1.0) } else { 0.72 };
    let x = if x.is_finite() { x.clamp(0.0, (1.0 - w).max(0.0)) } else { 0.15 };
    let y = if y.is_finite() { y.clamp(0.0, (1.0 - h).max(0.0)) } else { 0.12 };
    [x, y, w, h]
}

/// True when `host` is a loopback or unspecified local address (`localhost`, `*.localhost`,
/// `127.0.0.0/8`, `::1`, `0.0.0.0`, `::`).
pub fn is_rex_loopback_host(host: &str) -> bool {
    is_loopback_host_name(host)
}

/// True when `raw_host` points to a machine-local Rex transport (`unix://` socket or loopback TCP).
pub fn rex_endpoint_is_local(raw_host: &str) -> bool {
    let s = raw_host.trim();
    if s.is_empty() {
        return false;
    }
    if s.starts_with('/') || strip_scheme_ci(s, "unix://").is_some() {
        return true;
    }
    let host_part = if let Some(rest) = strip_scheme_ci(s, "http://")
        .or_else(|| strip_scheme_ci(s, "https://"))
        .or_else(|| strip_scheme_ci(s, "ws://"))
        .or_else(|| strip_scheme_ci(s, "wss://"))
    {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        split_authority_host(authority)
    } else if let Some(rest) = strip_scheme_ci(s, "ssh://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        split_authority_host(host_port)
    } else {
        let authority = s.split(['/', '?', '#']).next().unwrap_or("");
        split_authority_host(authority)
    };
    is_loopback_host_name(host_part)
}

/// True when `raw_host` refers to a Rex server running on the same physical computer described by
/// `machine_names` (its computer name, Settings name, system Tailscale DNS name, or built-in
/// `icebow-<slug>` hostname), either via a machine-local transport or a matching Tailscale/DNS node
/// such as `<machine>-rex.tail1234.ts.net`.
pub fn rex_endpoint_matches_machine(raw_host: &str, machine_names: &[&str]) -> bool {
    if rex_endpoint_is_local(raw_host) {
        return true;
    }
    let Some(short_host) = rex_endpoint_short_host(raw_host) else {
        return false;
    };
    let slugs = machine_slugs(machine_names);
    slugs.iter().any(|slug| rex_short_host_matches_slug(&short_host, slug))
}

/// True when `label` is an automatic/default or Tailscale/machine label for a local Rex server
/// (rather than an explicit custom nickname set by the user), so the UI should render `"This Mac"`
/// (desktop) or the real computer name like `"RockyMac"` (mobile).
pub fn rex_label_is_default_for_local_machine(label: &str, raw_host: &str, machine_names: &[&str]) -> bool {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "server" | "localhost" | "127.0.0.1" | "::1" | "rex" | "local" | "this mac" | "this pc" | "this computer"
    ) {
        return true;
    }
    let host_trimmed = raw_host.trim().trim_end_matches('.');
    if !host_trimmed.is_empty() && lower == host_trimmed.to_ascii_lowercase() {
        return true;
    }
    if let Some(short_host) = rex_endpoint_short_host(raw_host)
        && lower == short_host
    {
        return true;
    }
    let label_slugs = raw_name_slugs(trimmed);
    let computer_slugs = machine_slugs(machine_names);
    label_slugs.iter().any(|ls| computer_slugs.iter().any(|cs| rex_short_host_matches_slug(ls, cs)))
}

/// Derives a canonical portable cross-device sync key for a routable Rex server endpoint.
///
/// Returns `None` for empty inputs or machine-local transports (`unix://`, `/path`, `localhost`,
/// loopback IPs) so machine-local servers stay scoped to their owning computer and never leak
/// across paired devices.
pub fn canonical_rex_sync_key(raw_host: &str, default_port: u16, magic_dns_suffix: Option<&str>) -> Option<String> {
    let s = raw_host.trim();
    if s.is_empty() || rex_endpoint_is_local(s) {
        return None;
    }
    if let Some(rest) = strip_scheme_ci(s, "ssh://") {
        let normalized = rest.trim_end_matches('/').to_ascii_lowercase();
        return (!normalized.is_empty()).then(|| format!("ssh://{normalized}"));
    }
    if let Some((scheme, rest, scheme_default_port)) = strip_scheme_ci(s, "https://")
        .map(|r| ("https", r, 443_u16))
        .or_else(|| strip_scheme_ci(s, "http://").map(|r| ("http", r, 80_u16)))
    {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let (host_raw, explicit_port) = split_authority_host_port(authority);
        let host = host_raw.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() || is_loopback_host_name(&host) {
            return None;
        }
        let port = explicit_port.unwrap_or(scheme_default_port);
        return Some(format!("{scheme}://{host}:{port}"));
    }
    let authority = s.split(['/', '?', '#']).next().unwrap_or("");
    let (host_raw, explicit_port) = split_authority_host_port(authority);
    let host = host_raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || is_loopback_host_name(&host) {
        return None;
    }
    let port = explicit_port.unwrap_or(if default_port == 0 { DEFAULT_REX_PORT } else { default_port });
    let fqdn = if host.contains('.') {
        host
    } else if let Some(suffix) =
        magic_dns_suffix.map(|v| v.trim().trim_matches('.').to_ascii_lowercase()).filter(|v| !v.is_empty())
    {
        format!("{host}.{suffix}")
    } else {
        host
    };
    Some(format!("{fqdn}:{port}"))
}

fn strip_scheme_ci<'a>(s: &'a str, scheme: &str) -> Option<&'a str> {
    s.get(..scheme.len())?.eq_ignore_ascii_case(scheme).then(|| &s[scheme.len()..])
}

fn split_authority_host_port(authority: &str) -> (&str, Option<u16>) {
    if let Some(rest) = authority.strip_prefix('[')
        && let Some((host, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (host, port);
    }
    if let Some((host, port_str)) = authority.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (host, Some(port));
    }
    (authority, None)
}

fn split_authority_host(authority: &str) -> &str {
    split_authority_host_port(authority).0
}

fn is_loopback_host_name(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed.to_ascii_lowercase().ends_with(".localhost")
        || trimmed == "::1"
        || trimmed == "::"
        || trimmed == "0.0.0.0"
        || trimmed.starts_with("127.")
}

fn rex_endpoint_short_host(raw_host: &str) -> Option<String> {
    let s = raw_host.trim();
    if s.is_empty()
        || s.starts_with('/')
        || strip_scheme_ci(s, "unix://").is_some()
        || strip_scheme_ci(s, "ssh://").is_some()
    {
        return None;
    }
    let rest = strip_scheme_ci(s, "https://")
        .or_else(|| strip_scheme_ci(s, "http://"))
        .or_else(|| strip_scheme_ci(s, "wss://"))
        .or_else(|| strip_scheme_ci(s, "ws://"))
        .unwrap_or(s);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = split_authority_host(authority).trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.parse::<std::net::IpAddr>().is_ok() || is_loopback_host_name(&host) {
        return None;
    }
    let short = host.split('.').next().unwrap_or("").trim();
    (!short.is_empty()).then(|| short.to_owned())
}

fn slugify(raw: &str, drop_apostrophes: bool) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if drop_apostrophes && matches!(ch, '\'' | '\u{2019}') {
            continue;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    slug.trim_matches('-').to_owned()
}

fn raw_name_slugs(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !out.iter().any(|existing| existing == &s) {
            out.push(s);
        }
    };
    let head = if trimmed.contains('.') && !trimmed.contains(' ') {
        trimmed.split('.').next().unwrap_or(trimmed)
    } else {
        trimmed
    };
    push(slugify(head, true));
    push(slugify(head, false));
    out
}

fn machine_slugs(machine_names: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |slug: String| {
        if slug.is_empty()
            || matches!(
                slug.as_str(),
                "rex"
                    | "localhost"
                    | "local"
                    | "server"
                    | "this-mac"
                    | "this-pc"
                    | "this-computer"
                    | "your-host"
                    | "another-computer"
            )
        {
            return;
        }
        if !out.iter().any(|existing| existing == &slug) {
            out.push(slug);
        }
    };
    for &name in machine_names {
        for slug in raw_name_slugs(name) {
            if let Some(stripped) = slug.strip_prefix("icebow-").filter(|s| !s.is_empty()) {
                push(stripped.to_owned());
            }
            push(slug);
        }
    }
    out
}

fn rex_short_host_matches_slug(short_host: &str, slug: &str) -> bool {
    if short_host == slug {
        return true;
    }
    if let Some(after) = short_host.strip_prefix(slug) {
        if after == "-rex" {
            return true;
        }
        if let Some(suffix) = after.strip_prefix("-rex-")
            && !suffix.is_empty()
            && suffix.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    if let Some(after) = short_host.strip_prefix("rex-")
        && after == slug
    {
        return true;
    }
    false
}

fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

/// Split orientation matching Rex's `session.view` / `session.new_split` vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RexSplitDirection {
    /// Side-by-side (`before` on the left, `after` on the right).
    Horizontal,
    /// Stacked (`before` on top, `after` on the bottom).
    Vertical,
}

impl RexSplitDirection {
    pub fn as_rex_str(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }
}

/// Which side of an anchor block a split or move places a pane on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RexSplitSide {
    /// Left (for horizontal) or top (for vertical).
    Before,
    /// Right (for horizontal) or bottom (for vertical).
    After,
}

impl RexSplitSide {
    pub fn as_rex_str(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

/// How `Call::RexAddPane` places a new shell terminal inside an existing Rex session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RexAddMode {
    /// Create a new window (tab) via `session.new_window`.
    #[default]
    Window,
    /// Split the anchor pane side by side (`horizontal` / `after`).
    SplitRight,
    /// Split the anchor pane top to bottom (`vertical` / `after`).
    SplitDown,
}

/// Recursive binary split layout tree mirroring Rex's tiled window layout from `session.view`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RexLayoutNode {
    Block {
        block_id: String,
    },
    Split {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        split_id: String,
        direction: RexSplitDirection,
        ratio: f32,
        before: Box<RexLayoutNode>,
        after: Box<RexLayoutNode>,
    },
}

impl PartialEq for RexLayoutNode {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Block { block_id: a }, Self::Block { block_id: b }) => a == b,
            (
                Self::Split { split_id: sa, direction: da, ratio: ra, before: ba, after: aa },
                Self::Split { split_id: sb, direction: db, ratio: rb, before: bb, after: ab },
            ) => sa == sb && da == db && ra.to_bits() == rb.to_bits() && ba == bb && aa == ab,
            _ => false,
        }
    }
}

impl Eq for RexLayoutNode {}

/// One floating layer inside a Rex window from `session.view`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RexFloatingLayerInfo {
    pub layer_id: String,
    /// Normalized `[x, y, w, h]` fractions of the window width and height.
    pub bounds: [f32; 4],
    /// True when Rex reports `state: "minimized"`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub minimized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<RexLayoutNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block_ids: Vec<String>,
}

impl PartialEq for RexFloatingLayerInfo {
    fn eq(&self, other: &Self) -> bool {
        self.layer_id == other.layer_id
            && self.bounds.map(f32::to_bits) == other.bounds.map(f32::to_bits)
            && self.minimized == other.minimized
            && self.layout == other.layout
            && self.block_ids == other.block_ids
    }
}

impl Eq for RexFloatingLayerInfo {}

/// One window (tab) inside a Rex session, with its tiled split tree, floating layers, and focused/zoomed block.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexWindowInfo {
    pub window_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_block_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoomed_block_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<RexLayoutNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating_layers: Vec<RexFloatingLayerInfo>,
}

/// One Rex block (pane) visible inside a connected Rex session.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexBlockInfo {
    pub block_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub creator_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_detail: Option<String>,
    /// Clean foreground process basename reported by `com.superlogical.terminal.process` (e.g. `"zsh"`, `"brew"`, `"cargo"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// Safe program/script basenames from `foreground` wrappers and `ancestors` (e.g. `["brew.rb", "brew"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub process_ancestors: Vec<String>,
}

/// One Rex session and its windows/blocks on a connected Rex server.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexSessionInfo {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<RexBlockInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_window_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<RexWindowInfo>,
}

/// Full host detail returned by `Call::RexList`, including live sessions and terminal blocks.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexHostDetail {
    pub id: String,
    pub label: String,
    pub host: String,
    /// Ordered fallback endpoints configured or discovered for this host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<String>,
    #[serde(default = "default_rex_port", skip_serializing_if = "is_default_rex_port")]
    pub port: u16,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub notify_blocked: bool,
    #[serde(default)]
    pub state: RexHostState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<RexSessionInfo>,
    /// Optional Rex host icon hint (e.g. `"cloud"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Label of the parent Rex server that reported this host via `hosts.list`, if auto-discovered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovered_from: Option<String>,
    /// Stable host identity reported by the Rex server in `welcome` / `server.status`, used to
    /// deduplicate the same Rex server reached through multiple paired Icebow computers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_host_id: Option<String>,
    /// True when this Rex server runs on the same physical machine as this Icebow host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_local: bool,
}

/// Snapshot returned by `Call::RexList`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexListSnapshot {
    #[serde(default)]
    pub hosts: Vec<RexHostDetail>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rex_reply_hint: String,
}

/// Terminal output and OSC 7501 metadata returned by `Call::RexRead`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexPaneSnapshot {
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub session_label: String,
    #[serde(default)]
    pub block_id: String,
    #[serde(default)]
    pub block_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub process_ancestors: Vec<String>,
    #[serde(default)]
    pub output: String,
}

/// Confirmation returned by `Call::RexSend`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexSendOutcome {
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub session_label: String,
    #[serde(default)]
    pub block_id: String,
    #[serde(default)]
    pub block_label: String,
    #[serde(default)]
    pub bytes_written: u64,
    #[serde(default)]
    pub submitted: bool,
    #[serde(default)]
    pub watching_status: bool,
    #[serde(default)]
    pub client_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// Confirmation returned by `Call::RexStart`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexStartOutcome {
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub session_label: String,
    #[serde(default)]
    pub block_id: String,
    #[serde(default)]
    pub block_label: String,
    /// Actual placement mode performed by `Call::RexAddPane` (may differ from requested mode when
    /// `session.new_split` falls back to `session.new_window`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_mode: Option<RexAddMode>,
    #[serde(default)]
    pub watching_status: bool,
    #[serde(default)]
    pub client_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// Normalizes a Rex terminal working directory reported via OSC 7 (such as
/// `file://RockyMac.local/Users/shibang` or `file:///C:/Users/dev`) into a clean filesystem path.
pub fn clean_rex_pwd(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.get(..7).filter(|head| head.eq_ignore_ascii_case("file://")).map(|_| &trimmed[7..]) else {
        return trimmed.to_owned();
    };
    let path_part = if rest.starts_with('/') {
        rest
    } else if let Some(idx) = rest.find('/') {
        &rest[idx..]
    } else {
        return trimmed.to_owned();
    };
    let decoded = percent_decode_path(path_part);
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        decoded[1..].to_owned()
    } else {
        decoded
    }
}

fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_rex_shell_program_name(name: &str) -> bool {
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

fn is_rex_bare_shell_title(title: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_rex_shell_program_name(trimmed) {
        return true;
    }
    let first_token = trimmed.split_whitespace().next().unwrap_or(trimmed);
    is_rex_shell_program_name(first_token)
}

fn is_rex_shell_prompt_title(title: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return false;
    }
    if is_rex_bare_shell_title(trimmed) {
        return true;
    }
    // Standard shell prompt titles like `user@host:~/Code/Icebow` or `user@devbox: /repo`.
    let head = trimmed.split_whitespace().next().unwrap_or(trimmed);
    if let Some((user_host, _)) = head.split_once(':')
        && let Some((user, host)) = user_host.split_once('@')
        && !user.is_empty()
        && !host.is_empty()
        && !user.contains(['/', '\\'])
        && !host.contains(['/', '\\'])
    {
        return true;
    }
    // Pure filesystem paths like `~/Code/codex`, `/Users/dev/Icebow`, or `C:\Users\dev\repo`.
    let bytes = trimmed.as_bytes();
    trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/'))
}

fn rex_name_looks_like_coding_agent(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    const KNOWN_AGENTS: &[&str] =
        &["claude", "codex", "opencode", "aider", "gemini", "amp", "goose", "cursor", "antigravity", "agy", "grok"];
    low.split(|c: char| !c.is_ascii_alphanumeric()).filter(|tok| !tok.is_empty()).any(|tok| KNOWN_AGENTS.contains(&tok))
}

fn rex_pane_looks_like_agent(
    title: Option<&str>,
    block_label: Option<&str>,
    program_state: Option<&str>,
    program_kind: Option<&str>,
    include_error: bool,
) -> bool {
    if let Some(kind) = program_kind.map(str::trim).filter(|s| !s.is_empty())
        && is_rex_shell_program_name(kind)
    {
        return false;
    }
    let clean_title = title.map(str::trim).filter(|s| !s.is_empty());
    let bare_shell_title = clean_title.is_some_and(is_rex_bare_shell_title);
    if let Some(state) = program_state.map(str::trim).filter(|s| !s.is_empty()) {
        let state_low = state.to_ascii_lowercase();
        let has_non_shell_kind = program_kind.map(str::trim).is_some_and(|k| !k.is_empty());
        if bare_shell_title && !has_non_shell_kind {
            return false;
        }
        return matches!(state_low.as_str(), "working" | "blocked" | "waiting" | "idle" | "done")
            || (include_error && state_low == "error");
    }
    if let Some(t) = clean_title {
        return !is_rex_shell_prompt_title(t) && rex_name_looks_like_coding_agent(t);
    }
    block_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|lbl| !is_rex_shell_prompt_title(lbl) && rex_name_looks_like_coding_agent(lbl))
}

/// Returns `true` when a Rex terminal pane appears to be running a coding agent or OSC 7501 TUI
/// rather than a plain interactive shell (used to decide whether to promote inline agent actions
/// such as **Continue in Icebow** in the toolbar).
pub fn is_rex_agent_pane(
    title: Option<&str>,
    block_label: Option<&str>,
    program_state: Option<&str>,
    program_kind: Option<&str>,
) -> bool {
    rex_pane_looks_like_agent(title, block_label, program_state, program_kind, true)
}

/// Verifies whether a Rex terminal pane is actively running a TUI / coding agent expecting a reply
/// rather than an idle interactive shell prompt where submitting text + `\r` would execute shell
/// commands.
pub fn is_rex_safe_reply_back_pane(
    title: Option<&str>,
    program_state: Option<&str>,
    program_kind: Option<&str>,
) -> bool {
    rex_pane_looks_like_agent(title, None, program_state, program_kind, false)
}

/// Parsed fields from a Rex server pairing QR code or `rex://pair?...` deep link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexPairInfo {
    pub host: String,
    pub endpoints: Vec<String>,
    pub name: Option<String>,
    pub port: Option<u16>,
    pub icon: Option<String>,
}

fn percent_decode_pair_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses a `rex://pair` URI (from a server's pairing QR code or deep link) into host, optional
/// fallback endpoints, suggested server name, port, and icon.
pub fn parse_rex_pair_url(raw: &str) -> Option<RexPairInfo> {
    let trimmed = raw.trim();
    let rest = strip_scheme_ci(trimmed, "rex://")?;
    let (path_part, query_part) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q.split('#').next().unwrap_or(q))),
        None => (rest.split('#').next().unwrap_or(rest), None),
    };
    let path_trimmed = path_part.trim_matches('/');
    let mut path_segments = path_trimmed.split('/');
    let action = path_segments.next()?.trim();
    if !action.eq_ignore_ascii_case("pair") {
        return None;
    }

    let mut host: Option<String> =
        path_segments.next().map(percent_decode_pair_component).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let mut endpoints: Vec<String> = Vec::new();
    let mut name: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut icon: Option<String> = None;

    let mut push_endpoint = |candidate: String| {
        let ep = candidate.trim().to_owned();
        if ep.is_empty() || ep.chars().any(char::is_control) {
            return;
        }
        if host.is_none() {
            host = Some(ep);
        } else if host.as_deref().is_none_or(|h| !h.eq_ignore_ascii_case(&ep))
            && !endpoints.iter().any(|e| e.eq_ignore_ascii_case(&ep))
        {
            endpoints.push(ep);
        }
    };

    if let Some(query) = query_part {
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k_raw, v_raw) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode_pair_component(k_raw).trim().to_ascii_lowercase();
            let val = percent_decode_pair_component(v_raw).trim().to_owned();
            if val.is_empty() || val.chars().any(char::is_control) {
                continue;
            }
            match key.as_str() {
                "host" | "address" | "addr" | "url" | "endpoint" | "ssh" | "server" => {
                    push_endpoint(val);
                }
                "endpoints" | "addresses" | "hosts" | "fallbacks" => {
                    for part in val.split([',', ';', '\n']) {
                        push_endpoint(part.to_owned());
                    }
                }
                "name" | "label" | "hostname" | "title" if name.is_none() => {
                    name = Some(val);
                }
                "port" => {
                    if let Ok(p) = val.parse::<u16>()
                        && p > 0
                    {
                        port = Some(p);
                    }
                }
                "icon" if icon.is_none() => {
                    icon = Some(val);
                }
                _ => {}
            }
        }
    }

    let primary = host?;
    let suggested_icon = icon.or_else(|| {
        Some(
            suggest_rex_host_icon(&primary, name.as_deref().unwrap_or_default(), rex_endpoint_is_local(&primary))
                .to_owned(),
        )
    });
    Some(RexPairInfo { host: primary, endpoints, name, port, icon: suggested_icon })
}

/// Suggests an appropriate host icon (`"computer"`, `"cloud"`, or `"rex"`) from the endpoint,
/// host label, and whether it runs locally.
pub fn suggest_rex_host_icon(host: &str, label: &str, is_local: bool) -> &'static str {
    if is_local || rex_endpoint_is_local(host) {
        return "computer";
    }
    let h = host.trim().to_ascii_lowercase();
    let l = label.trim().to_ascii_lowercase();
    let combined = format!("{l} {h}");
    if combined.contains("mac")
        || combined.contains("book")
        || combined.contains("studio")
        || combined.contains("mini")
        || combined.contains("imac")
        || combined.contains("desktop")
        || combined.contains("laptop")
        || combined.contains("workstation")
        || combined.contains("pc")
    {
        return "computer";
    }
    if h.starts_with("ssh://")
        || combined.contains("cloud")
        || combined.contains("prod")
        || combined.contains("staging")
        || combined.contains("vps")
        || combined.contains("aws")
        || combined.contains("gcp")
        || combined.contains("ec2")
        || combined.contains("fly")
        || combined.contains("server")
        || combined.contains("bwg")
        || combined.contains("do-")
        || combined.contains("hetzner")
    {
        return "cloud";
    }
    if h.ends_with(".ts.net") {
        return "computer";
    }
    "rex"
}

/// Extracts unique, well-formed `https://` URLs from an SSH login banner or error message,
/// trimming trailing sentence punctuation cleanly.
pub fn extract_https_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = text;
    while let Some(idx) = rest.find("https://").or_else(|| {
        let lower = rest.to_ascii_lowercase();
        lower.find("https://")
    }) {
        let candidate_slice = &rest[idx..];
        let end = candidate_slice
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`' | '\x1b'))
            .unwrap_or(candidate_slice.len());
        let raw_url = &candidate_slice[..end];
        let trimmed = raw_url.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}']);
        if trimmed.len() > "https://".len()
            && !trimmed.chars().any(char::is_control)
            && !urls.iter().any(|existing| existing == trimmed)
        {
            urls.push(trimmed.to_owned());
        }
        rest = &candidate_slice[end.max(1)..];
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_of_other_scripts_is_read_without_breaking() {
        for host in ["r\u{e9}seau-\u{e9}t\u{e9}", "\u{4e3b}\u{673a}\u{4e3b}\u{673a}", "ssh:/\u{e9}x"] {
            assert!(!rex_endpoint_is_local(host), "{host}");
        }
        assert!(rex_endpoint_is_local("HTTP://127.0.0.1:80"));
    }

    #[test]
    fn parses_rex_pair_urls_with_multi_endpoints_and_icon_suggestion() {
        let info = parse_rex_pair_url(
            "rex://pair?host=ssh%3A%2F%2Fdev%40prod.example.com&endpoints=ssh%3A%2F%2Fdev%4010.0.0.5&name=Prod+Box",
        )
        .expect("parses rex://pair");
        assert_eq!(info.host, "ssh://dev@prod.example.com");
        assert_eq!(info.endpoints, vec!["ssh://dev@10.0.0.5"]);
        assert_eq!(info.name.as_deref(), Some("Prod Box"));
        assert_eq!(info.icon.as_deref(), Some("cloud"));

        let simple = parse_rex_pair_url("rex://pair/studio-mac.tail123.ts.net?name=Studio+Mac&port=8443")
            .expect("parses path host");
        assert_eq!(simple.host, "studio-mac.tail123.ts.net");
        assert_eq!(simple.port, Some(8443));
        assert_eq!(simple.icon.as_deref(), Some("computer"));

        assert!(parse_rex_pair_url("icebow1:abc").is_none());
        assert!(parse_rex_pair_url("rex://other?host=foo").is_none());
    }

    #[test]
    fn extracts_https_urls_from_ssh_login_messages() {
        let msg = "To authenticate, visit:\n  https://login.tailscale.com/a/9f4c21a8e0.\nThen retry.";
        assert_eq!(extract_https_urls(msg), vec!["https://login.tailscale.com/a/9f4c21a8e0"]);

        let multi =
            "Primary: https://sso.example.com/auth, docs: https://docs.example.com/ssh) and http://ignored.local";
        assert_eq!(extract_https_urls(multi), vec!["https://sso.example.com/auth", "https://docs.example.com/ssh"]);
    }

    #[test]
    fn clean_rex_pwd_strips_osc7_file_uri_and_decodes_percent_escapes() {
        assert_eq!(clean_rex_pwd("file://RockyMac.local/Users/shibang"), "/Users/shibang");
        assert_eq!(clean_rex_pwd("file:///Users/shibang/My%20Project"), "/Users/shibang/My Project");
        assert_eq!(clean_rex_pwd("FILE://host/C:/Users/dev/Icebow"), "C:/Users/dev/Icebow");
        assert_eq!(clean_rex_pwd("file:///C:/Users/dev"), "C:/Users/dev");
        assert_eq!(clean_rex_pwd("~/code/icebow"), "~/code/icebow");
        assert_eq!(clean_rex_pwd("/Users/shibang/code"), "/Users/shibang/code");
        // Multi-byte UTF-8 paths where byte index 7 falls inside a multi-byte codepoint:
        assert_eq!(clean_rex_pwd("/home/日本"), "/home/日本");
        assert_eq!(clean_rex_pwd("~/项目/测试"), "~/项目/测试");
        assert_eq!(clean_rex_pwd("FILE://RockyMac.local/Users/日本"), "/Users/日本");
        assert_eq!(clean_rex_pwd("file://RockyMac.local/Users/%E6%97%A5%E6%9C%AC"), "/Users/日本");
    }

    #[test]
    fn rex_agent_pane_detection_distinguishes_agents_from_shells() {
        // Plain interactive shells (including directories named Icebow or matching agent names).
        assert!(!is_rex_agent_pane(None, None, None, None));
        assert!(!is_rex_agent_pane(None, Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("zsh"), Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("-bash"), Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("/bin/zsh"), Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("shibang@RockyMac:~/Code/personal/rust/Icebow"), Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("shibang@RockyMac:~/Code/codex"), Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("user@devbox: ~/claude"), Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("~/Code/opencode"), Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("/Users/dev/gemini"), Some("shell"), None, None));
        assert!(!is_rex_agent_pane(Some("C:\\Users\\dev\\codex"), Some("shell"), None, None));
        // Stale agent block label after returning to a shell prompt does not trigger.
        assert!(!is_rex_agent_pane(Some("shibang@RockyMac:~/Code/Icebow"), Some("claude"), None, None));
        // Explicit shell program_kind overrides everything.
        assert!(!is_rex_agent_pane(Some("Claude Code"), Some("claude"), Some("idle"), Some("shell")));
        // Bare shell title with OSC 7501 state but no non-shell kind stays hidden.
        assert!(!is_rex_agent_pane(Some("zsh"), Some("shell"), Some("done"), None));

        // Coding agents via title, OSC 7501 status, or fallback block_label.
        assert!(is_rex_agent_pane(Some("Claude Code - icebow"), Some("shell"), None, None));
        assert!(is_rex_agent_pane(Some("✳ Claude Code"), Some("shell"), None, None));
        assert!(is_rex_agent_pane(Some("codex"), Some("shell"), None, None));
        assert!(is_rex_agent_pane(Some("OpenCode"), None, None, None));
        assert!(is_rex_agent_pane(Some("agy"), None, None, None));
        assert!(is_rex_agent_pane(None, Some("claude"), None, None));
        assert!(is_rex_agent_pane(Some("agent"), None, Some("blocked"), Some("agent")));
        assert!(is_rex_agent_pane(Some("zsh"), None, Some("working"), Some("agent")));
        assert!(is_rex_agent_pane(Some("shibang@RockyMac:~/Code/Icebow"), Some("shell"), Some("working"), None));

        // Errored agents can be handed off in the UI, but must not receive automated reply_back input.
        assert!(is_rex_agent_pane(Some("agent"), None, Some("error"), None));
        assert!(!is_rex_safe_reply_back_pane(Some("agent"), Some("error"), None));
    }

    #[test]
    fn rex_local_machine_matching_handles_tailscale_unix_loopback_and_custom_labels() {
        assert!(rex_endpoint_is_local("unix:///Users/shibang/Library/Application Support/rex/server.sock"));
        assert!(rex_endpoint_is_local("http://127.0.0.1:7297"));
        assert!(rex_endpoint_is_local("localhost:7297"));
        assert!(!rex_endpoint_is_local("rockymac-rex.taild4099.ts.net"));
        assert!(!rex_endpoint_is_local("ssh://shibang@66.112.219.194"));

        let names = ["RockyMac", "icebow-rockymac.taild4099.ts.net"];
        assert!(rex_endpoint_matches_machine("rockymac-rex.taild4099.ts.net", &names));
        assert!(rex_endpoint_matches_machine("rockymac-rex-1.taild4099.ts.net", &names));
        assert!(rex_endpoint_matches_machine("rockymac.taild4099.ts.net", &names));
        assert!(rex_endpoint_matches_machine("rex-rockymac.taild4099.ts.net", &names));
        assert!(rex_endpoint_matches_machine("unix:///tmp/server.sock", &names));
        assert!(!rex_endpoint_matches_machine("rockypc-rex.taild4099.ts.net", &names));
        assert!(!rex_endpoint_matches_machine("studio-rex.taild4099.ts.net", &names));
        assert!(!rex_endpoint_matches_machine("ssh://shibang@66.112.219.194", &names));
        assert!(!rex_endpoint_matches_machine("rockymac-2-rex.taild4099.ts.net", &names));

        let apostrophe = ["Rocky's MacBook Pro"];
        assert!(rex_endpoint_matches_machine("rockys-macbook-pro-rex.tail123.ts.net", &apostrophe));
        assert!(rex_endpoint_matches_machine("rocky-s-macbook-pro-rex.tail123.ts.net", &apostrophe));

        // Default Tailscale/local labels are eligible for "This Mac" / real computer name replacement.
        assert!(rex_label_is_default_for_local_machine("rockymac-rex", "rockymac-rex.taild4099.ts.net", &names));
        assert!(rex_label_is_default_for_local_machine("RockyMac", "rockymac-rex.taild4099.ts.net", &names));
        assert!(rex_label_is_default_for_local_machine("server", "unix:///tmp/server.sock", &names));
        assert!(rex_label_is_default_for_local_machine("127.0.0.1", "http://127.0.0.1:7297", &names));
        // Explicit custom nicknames set by the user are preserved.
        assert!(!rex_label_is_default_for_local_machine("Work Rig", "rockymac-rex.taild4099.ts.net", &names));
        assert!(!rex_label_is_default_for_local_machine("HomeMac", "http://127.0.0.1:7297", &names));
    }
}
