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
    #[serde(default = "default_rex_port", skip_serializing_if = "is_default_rex_port")]
    pub port: u16,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Whether OSC 7501 `blocked` pane transitions on this Rex server push phone notifications.
    #[serde(default = "default_true")]
    pub notify_blocked: bool,
    /// Optional icon name (e.g. `"cloud"` from Rex's `hosts.list`).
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

fn strip_scheme_ci<'a>(s: &'a str, scheme: &str) -> Option<&'a str> {
    s.get(..scheme.len())?.eq_ignore_ascii_case(scheme).then(|| &s[scheme.len()..])
}

fn split_authority_host(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[')
        && let Some((host, _)) = rest.split_once(']')
    {
        return host;
    }
    if let Some((host, port_str)) = authority.rsplit_once(':')
        && !host.contains(':')
        && port_str.parse::<u16>().is_ok()
    {
        return host;
    }
    authority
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
        &["claude", "codex", "opencode", "aider", "gemini", "amp", "goose", "cursor", "antigravity", "agy"];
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
}
