//! Single policy engine for `permissions.network` named-server allowlists.
//!
//! Used uniformly across manifest validation, the per-process HTTP proxy in `icebowd`, approval
//! cards, Settings summaries, and update warnings on every operating system.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::IpAddr,
    sync::{Arc, RwLock},
};

use anyhow::{Result, bail};
use icebow_proto::{PluginConfigField, PluginConfigKind, PluginConfigServer, PluginNetworkAccess};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::watch;

pub(in crate::host::plugins) const DEFAULT_HTTPS_PORT: u16 = 443;
const MAX_NETWORK_RULES: usize = 64;
const MAX_DOMAIN_LEN: usize = 253;

/// One validated server entry in `permissions.network`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::host::plugins) enum ServerRule {
    /// Exact public DNS name and port (default 443). HTTPS (`CONNECT`) only, public IPs only.
    Exact { host: String, port: u16 },
    /// Wildcard `*.<suffix>` (at least two DNS labels) and port (default 443). Leaves out
    /// `<suffix>` itself. HTTPS (`CONNECT`) only, public IPs only.
    Wildcard { suffix: String, port: u16 },
    /// Dynamic server parsed from a declared string setting `config:<key>`. The only way to allow
    /// `localhost`, local/private addresses, raw IPs, or plain `http://`.
    Config { key: String },
}

impl ServerRule {
    pub(in crate::host::plugins) fn parse(raw: &str) -> std::result::Result<Self, String> {
        if raw.is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!(
                "invalid server entry `{raw}`: entries must be non-empty without spaces or control characters."
            ));
        }
        if raw == "*" {
            return Err("`*` allows any server and cannot be combined with other entries; use `[\"*\"]` alone.".into());
        }
        if raw.contains("://") || raw.contains('/') || raw.contains('?') || raw.contains('#') || raw.contains('\\') {
            return Err(format!(
                "invalid server entry `{raw}`: list the server name (with optional `:port`) without a scheme or path."
            ));
        }
        if raw.contains('@') {
            return Err(format!("invalid server entry `{raw}`: credentials are not allowed."));
        }
        if let Some(key) = raw.strip_prefix("config:") {
            if key.is_empty() {
                return Err("`config:` entry must name a setting key (e.g. `config:server_url`).".into());
            }
            if key.contains(':') {
                return Err(format!(
                    "invalid entry `{raw}`: `config:<key>` takes its port from the setting's URL, not a `:port` suffix."
                ));
            }
            if !key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
                return Err(format!("invalid config key `{key}` in `permissions.network`."));
            }
            return Ok(Self::Config { key: key.to_owned() });
        }
        if raw.starts_with('[') || raw.matches(':').count() > 1 {
            return Err(format!(
                "raw IP address `{raw}` is not allowed in `permissions.network`; use a domain name or `config:<key>`."
            ));
        }
        let (host_part, port) = match raw.split_once(':') {
            Some((h, p)) => (h, parse_port(p, raw)?),
            None => (raw, DEFAULT_HTTPS_PORT),
        };
        if let Some(rest) = host_part.strip_prefix("*.") {
            let suffix = validate_public_domain(rest, raw, true)?;
            return Ok(Self::Wildcard { suffix, port });
        }
        if host_part.contains('*') {
            return Err(format!(
                "invalid wildcard `{raw}`: only a leading `*.` before at least two labels is allowed (e.g. `*.slack.com`)."
            ));
        }
        if host_part.parse::<IpAddr>().is_ok() {
            return Err(format!(
                "raw IP address `{host_part}` is not allowed in `permissions.network`; use a domain name or `config:<key>`."
            ));
        }
        let host = validate_public_domain(host_part, raw, false)?;
        Ok(Self::Exact { host, port })
    }

    pub(in crate::host::plugins) fn display_pattern(&self) -> String {
        match self {
            Self::Exact { host, port: DEFAULT_HTTPS_PORT } => host.clone(),
            Self::Exact { host, port } => format!("{host}:{port}"),
            Self::Wildcard { suffix, port: DEFAULT_HTTPS_PORT } => format!("*.{suffix}"),
            Self::Wildcard { suffix, port } => format!("*.{suffix}:{port}"),
            Self::Config { key } => format!("config:{key}"),
        }
    }

    /// Plain-language description for install approval cards and update warnings.
    pub(in crate::host::plugins) fn describe(&self, config_schema: &[PluginConfigField]) -> String {
        match self {
            Self::Exact { .. } | Self::Wildcard { .. } => self.display_pattern(),
            Self::Config { key } => {
                let field = config_schema.iter().find(|f| f.key == *key);
                let label = field.map(|f| f.label.trim()).filter(|s| !s.is_empty() && *s != key.as_str());
                let default_srv = field.and_then(config_default_target).map(|t| t.display_for_approval());
                match (label, default_srv) {
                    (Some(lbl), Some(srv)) => format!("server in setting `{key}` ({lbl}, defaults to `{srv}`)"),
                    (None, Some(srv)) => format!("server in setting `{key}` (defaults to `{srv}`)"),
                    (Some(lbl), None) => format!("server in setting `{key}` ({lbl})"),
                    (None, None) => format!("server in setting `{key}`"),
                }
            }
        }
    }
}

fn parse_port(raw_port: &str, entry: &str) -> std::result::Result<u16, String> {
    if raw_port.is_empty() || !raw_port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid port `{raw_port}` in `{entry}` (expected 1..=65535)."));
    }
    let port: u16 =
        raw_port.parse().map_err(|_| format!("invalid port `{raw_port}` in `{entry}` (expected 1..=65535)."))?;
    if port == 0 {
        return Err(format!("port 0 is not allowed in `{entry}` (expected 1..=65535)."));
    }
    Ok(port)
}

fn validate_public_domain(raw: &str, entry: &str, wildcard: bool) -> std::result::Result<String, String> {
    let lower = raw.to_ascii_lowercase();
    if lower.is_empty() || lower.len() > MAX_DOMAIN_LEN {
        return Err(format!("invalid server name `{entry}`."));
    }
    if lower.starts_with('.') || lower.ends_with('.') || lower.contains("..") {
        return Err(format!("invalid server name `{entry}`: empty domain label."));
    }
    if lower == "localhost" || lower.ends_with(".localhost") {
        return Err(format!("`{entry}` refers to localhost, which is only allowed through `config:<key>`."));
    }
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.len() < 2 {
        return if wildcard {
            Err(format!("invalid wildcard `{entry}`: `*.` must come before at least two labels (e.g. `*.slack.com`)."))
        } else {
            Err(format!(
                "invalid server name `{entry}`: must be a domain name with at least two labels (or use `config:<key>` for local servers)."
            ))
        };
    }
    for label in &labels {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!("invalid domain label `{label}` in `{entry}`."));
        }
    }
    // Reject all-numeric final labels (catches non-canonical IPv4 forms such as `0177.0.0.1` or `127.1`).
    if labels.last().is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit())) {
        return Err(format!(
            "raw IP address `{entry}` is not allowed in `permissions.network`; use a domain name or `config:<key>`."
        ));
    }
    Ok(lower)
}

/// Network access declared in `icebow-plugin.json`'s `permissions.network`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::host::plugins) enum NetworkPermission {
    #[default]
    Blocked,
    Unrestricted,
    Named(Vec<ServerRule>),
    Invalid(Vec<String>),
}

/// Change in network reachability between two versions of a plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::host::plugins) struct NetworkDiff {
    pub(in crate::host::plugins) widened_to_any: bool,
    pub(in crate::host::plugins) from_blocked: bool,
    pub(in crate::host::plugins) added_rules: Vec<ServerRule>,
    /// Existing `config:<key>` entries whose manifest default server was added or changed.
    pub(in crate::host::plugins) changed_config_defaults: Vec<(String, ResolvedConfigTarget)>,
}

impl NetworkDiff {
    /// Plain-language warning lines describing every network escalation in this diff.
    pub(in crate::host::plugins) fn warnings(&self, next_config: &[PluginConfigField]) -> Vec<String> {
        let mut out = Vec::new();
        if self.widened_to_any {
            out.push("Requests unrestricted network access (can reach any server).".to_owned());
            return out;
        }
        for rule in &self.added_rules {
            let desc = rule.describe(next_config);
            if self.from_blocked {
                out.push(format!("Requests network access to `{desc}`."));
            } else {
                out.push(format!("Adds network access to `{desc}`."));
            }
        }
        for (key, target) in &self.changed_config_defaults {
            let label = next_config
                .iter()
                .find(|f| f.key == *key)
                .map(|f| f.label.trim())
                .filter(|s| !s.is_empty() && *s != key.as_str());
            let srv = target.display_for_approval();
            match label {
                Some(lbl) => out.push(format!("Changes default server for setting `{key}` ({lbl}) to `{srv}`.")),
                None => out.push(format!("Changes default server for setting `{key}` to `{srv}`.")),
            }
        }
        out
    }

    /// Optional speech-recognizer escalation warning naming where dictated audio could now be sent.
    pub(in crate::host::plugins) fn recognizer_warning(
        &self,
        names: &str,
        next_config: &[PluginConfigField],
    ) -> Option<String> {
        if self.widened_to_any {
            return Some(format!("Could send what you dictate with {names} to any server."));
        }
        let mut targets: Vec<String> = self.added_rules.iter().map(|r| r.describe(next_config)).collect();
        for (_, target) in &self.changed_config_defaults {
            targets.push(target.display_for_approval());
        }
        if targets.is_empty() {
            None
        } else {
            Some(format!("Could send what you dictate with {names} to: {}.", targets.join(", ")))
        }
    }
}

impl NetworkPermission {
    pub(in crate::host::plugins) fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked)
    }

    pub(in crate::host::plugins) fn is_unrestricted(&self) -> bool {
        matches!(self, Self::Unrestricted)
    }

    pub(in crate::host::plugins) fn is_named(&self) -> bool {
        matches!(self, Self::Named(_))
    }

    pub(in crate::host::plugins) fn can_use_network(&self) -> bool {
        matches!(self, Self::Unrestricted | Self::Named(_))
    }

    pub(in crate::host::plugins) fn rules(&self) -> &[ServerRule] {
        match self {
            Self::Named(rules) => rules,
            _ => &[],
        }
    }

    pub(in crate::host::plugins) fn validate(
        &self,
        plugin_id: &str,
        config_schema: &[PluginConfigField],
    ) -> Result<()> {
        match self {
            Self::Blocked | Self::Unrestricted => Ok(()),
            Self::Invalid(raw) => {
                if raw.len() > MAX_NETWORK_RULES {
                    bail!("Plugin `{plugin_id}` lists more than {MAX_NETWORK_RULES} entries in `permissions.network`.");
                }
                for item in raw {
                    if let Err(why) = ServerRule::parse(item) {
                        bail!("Plugin `{plugin_id}` has invalid `permissions.network`: {why}");
                    }
                }
                bail!("Plugin `{plugin_id}` specifies unsupported `permissions.network` {raw:?}.");
            }
            Self::Named(rules) => {
                if rules.len() > MAX_NETWORK_RULES {
                    bail!("Plugin `{plugin_id}` lists more than {MAX_NETWORK_RULES} entries in `permissions.network`.");
                }
                let mut seen = BTreeSet::new();
                for rule in rules {
                    if !seen.insert(rule) {
                        bail!(
                            "Plugin `{plugin_id}` lists duplicate `permissions.network` entry `{}`.",
                            rule.display_pattern()
                        );
                    }
                    if let ServerRule::Config { key } = rule {
                        let Some(field) = config_schema.iter().find(|f| f.key == *key) else {
                            bail!(
                                "Plugin `{plugin_id}` references `config:{key}` in `permissions.network`, but `{key}` is not declared in `config`."
                            );
                        };
                        if field.kind != PluginConfigKind::String {
                            bail!(
                                "Plugin `{plugin_id}` references `config:{key}` in `permissions.network`, but config `{key}` must have `kind: \"string\"`."
                            );
                        }
                    }
                }
                Ok(())
            }
        }
    }

    pub(in crate::host::plugins) fn to_proto_access(
        &self,
        config_schema: &[PluginConfigField],
        config_values: &BTreeMap<String, Value>,
    ) -> PluginNetworkAccess {
        match self {
            Self::Blocked | Self::Invalid(_) => PluginNetworkAccess::None,
            Self::Unrestricted => PluginNetworkAccess::Any,
            Self::Named(rules) => {
                let mut servers = Vec::new();
                let mut config_servers = Vec::new();
                for rule in rules {
                    match rule {
                        ServerRule::Exact { .. } | ServerRule::Wildcard { .. } => {
                            servers.push(rule.display_pattern());
                        }
                        ServerRule::Config { key } => {
                            let label = config_schema
                                .iter()
                                .find(|f| f.key == *key)
                                .map(|f| f.label.trim().to_owned())
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| key.clone());
                            let server = config_values
                                .get(key)
                                .and_then(Value::as_str)
                                .and_then(parse_config_target)
                                .map(|t| t.display_host_port())
                                .unwrap_or_default();
                            config_servers.push(PluginConfigServer { key: key.clone(), label, server });
                        }
                    }
                }
                PluginNetworkAccess::Servers { servers, config_servers }
            }
        }
    }

    pub(in crate::host::plugins) fn from_proto_access(access: &PluginNetworkAccess) -> Option<Self> {
        match access {
            PluginNetworkAccess::None => Some(Self::Blocked),
            PluginNetworkAccess::Any => Some(Self::Unrestricted),
            PluginNetworkAccess::Servers { servers, config_servers } => {
                let mut rules = Vec::with_capacity(servers.len() + config_servers.len());
                for raw in servers {
                    rules.push(ServerRule::parse(raw).ok()?);
                }
                for cs in config_servers {
                    rules.push(ServerRule::Config { key: cs.key.clone() });
                }
                Some(Self::Named(rules))
            }
            PluginNetworkAccess::Unknown => None,
        }
    }

    /// Computes what new network access `next` asks for beyond `prev`, including any newly set or
    /// changed `config:<key>` manifest defaults.
    pub(in crate::host::plugins) fn diff(
        prev: &Self,
        prev_config: &[PluginConfigField],
        next: &Self,
        next_config: &[PluginConfigField],
    ) -> NetworkDiff {
        match (prev, next) {
            (Self::Unrestricted, _) | (_, Self::Blocked | Self::Invalid(_)) => NetworkDiff::default(),
            (Self::Blocked | Self::Named(_) | Self::Invalid(_), Self::Unrestricted) => {
                NetworkDiff { widened_to_any: true, ..NetworkDiff::default() }
            }
            (Self::Blocked | Self::Invalid(_), Self::Named(next_rules)) => NetworkDiff {
                widened_to_any: false,
                from_blocked: true,
                added_rules: next_rules.clone(),
                changed_config_defaults: Vec::new(),
            },
            (Self::Named(prev_rules), Self::Named(next_rules)) => {
                let added_rules: Vec<ServerRule> =
                    next_rules.iter().filter(|r| !prev_rules.contains(*r)).cloned().collect();
                let mut changed_config_defaults = Vec::new();
                for rule in next_rules {
                    if let ServerRule::Config { key } = rule
                        && prev_rules.contains(rule)
                    {
                        let prev_default = prev_config.iter().find(|f| f.key == *key).and_then(config_default_target);
                        let next_default = next_config.iter().find(|f| f.key == *key).and_then(config_default_target);
                        if let Some(next_target) = next_default
                            && prev_default.as_ref() != Some(&next_target)
                        {
                            changed_config_defaults.push((key.clone(), next_target));
                        }
                    }
                }
                NetworkDiff { widened_to_any: false, from_blocked: false, added_rules, changed_config_defaults }
            }
        }
    }

    /// Formats a compact server list for approval cards.
    pub(in crate::host::plugins) fn describe_servers(&self, config_schema: &[PluginConfigField]) -> String {
        self.rules().iter().map(|r| r.describe(config_schema)).collect::<Vec<_>>().join(", ")
    }

    /// Plain-language sentence describing where a speech recognizer plugin can send dictated audio.
    pub(in crate::host::plugins) fn describe_dictation_reach(&self, config_schema: &[PluginConfigField]) -> String {
        match self {
            Self::Blocked | Self::Invalid(_) => "It has no internet access.".to_owned(),
            Self::Unrestricted => "It can reach any server, and so could send that elsewhere.".to_owned(),
            Self::Named(_) => format!("It can send that only to: {}.", self.describe_servers(config_schema)),
        }
    }
}

impl<'de> Deserialize<'de> for NetworkPermission {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawNet {
            Bool(bool),
            List(Vec<String>),
        }
        match RawNet::deserialize(deserializer)? {
            RawNet::Bool(false) => Ok(Self::Blocked),
            RawNet::Bool(true) => Ok(Self::Unrestricted),
            RawNet::List(list) if list.is_empty() => Ok(Self::Blocked),
            RawNet::List(list) if list.len() == 1 && list[0].trim() == "*" => Ok(Self::Unrestricted),
            RawNet::List(list) => {
                if list.len() > MAX_NETWORK_RULES {
                    return Ok(Self::Invalid(list));
                }
                let mut parsed = Vec::with_capacity(list.len());
                for item in &list {
                    match ServerRule::parse(item) {
                        Ok(rule) => parsed.push(rule),
                        Err(_) => return Ok(Self::Invalid(list)),
                    }
                }
                Ok(Self::Named(parsed))
            }
        }
    }
}

/// Host extracted from a `config:<key>` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host::plugins) enum ConfigHost {
    Domain(String),
    Ip(IpAddr),
}

/// Resolved server & port from a single `config:<key>` setting value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host::plugins) struct ResolvedConfigTarget {
    pub(in crate::host::plugins) host: ConfigHost,
    pub(in crate::host::plugins) port: u16,
    pub(in crate::host::plugins) allow_plain_http: bool,
}

impl ResolvedConfigTarget {
    pub(in crate::host::plugins) fn display_host_port(&self) -> String {
        let host = match &self.host {
            ConfigHost::Domain(d) => d.clone(),
            ConfigHost::Ip(IpAddr::V4(v4)) => v4.to_string(),
            ConfigHost::Ip(IpAddr::V6(v6)) => format!("[{v6}]"),
        };
        let default_port = if self.allow_plain_http { 80 } else { DEFAULT_HTTPS_PORT };
        if !self.allow_plain_http && self.port == default_port { host } else { format!("{host}:{}", self.port) }
    }

    fn is_this_computer(&self) -> bool {
        match &self.host {
            ConfigHost::Domain(name) => name == "localhost" || name.ends_with(".localhost"),
            ConfigHost::Ip(ip) => ip.is_loopback(),
        }
    }

    pub(in crate::host::plugins) fn display_for_approval(&self) -> String {
        if self.allow_plain_http { format!("http://{}", self.display_host_port()) } else { self.display_host_port() }
    }
}

fn config_default_target(field: &PluginConfigField) -> Option<ResolvedConfigTarget> {
    field.default_value.as_str().and_then(parse_config_target)
}

/// Parses a `config:<key>` string setting into its allowed `(host, port, allow_plain_http)`.
/// Empty or malformed values return `None` (allowing nothing).
pub(in crate::host::plugins) fn parse_config_target(raw: &str) -> Option<ResolvedConfigTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let url = reqwest::Url::parse(trimmed).ok()?;
    let allow_plain_http = match url.scheme() {
        "https" => false,
        "http" => true,
        _ => return None,
    };
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let port = url.port_or_known_default()?;
    if port == 0 {
        return None;
    }
    let raw_host = url.host_str()?;
    let unbracketed = raw_host.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(raw_host);
    let host = if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        ConfigHost::Ip(ip.to_canonical())
    } else {
        ConfigHost::Domain(normalize_domain_candidate(unbracketed)?)
    };
    Some(ResolvedConfigTarget { host, port, allow_plain_http })
}

fn normalize_domain_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DOMAIN_LEN || !trimmed.is_ascii() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let clean = lower.strip_suffix('.').unwrap_or(&lower);
    if clean.is_empty() || clean.starts_with('.') || clean.ends_with('.') || clean.contains("..") {
        return None;
    }
    for label in clean.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return None;
        }
    }
    Some(clean.to_owned())
}

/// Kind of HTTP proxy request received from a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::host::plugins) enum RequestKind {
    Connect,
    PlainHttp,
}

/// Why an outbound request from a plugin was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::host::plugins) enum DenyReason {
    InvalidTarget,
    RawIpNotAllowed,
    PlainHttpNotAllowed,
    ServerNotListed,
    WrongPort,
}

impl fmt::Display for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTarget => f.write_str("invalid target"),
            Self::RawIpNotAllowed => f.write_str("raw IP address not allowed"),
            Self::PlainHttpNotAllowed => f.write_str("plain HTTP is only allowed for a configured http:// server"),
            Self::ServerNotListed => f.write_str("server not listed in permissions.network"),
            Self::WrongPort => f.write_str("port not allowed for this server"),
        }
    }
}

/// Single policy decision returned by [`SharedNetworkPolicy::decide`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::host::plugins) enum Decision {
    Allow {
        /// True only when allowed by a `config:<key>` rule; permits private/local/loopback IPs.
        allow_private: bool,
    },
    Deny(DenyReason),
}

/// Live, thread-safe named-server allowlist for one plugin slot.
pub(in crate::host::plugins) struct SharedNetworkPolicy {
    rules: Vec<ServerRule>,
    config_targets: RwLock<Vec<ResolvedConfigTarget>>,
    revision_tx: watch::Sender<u64>,
}

impl SharedNetworkPolicy {
    pub(in crate::host::plugins) fn new(rules: Vec<ServerRule>, config_values: &BTreeMap<String, Value>) -> Arc<Self> {
        let resolved = resolve_config_targets(&rules, config_values);
        let (revision_tx, _) = watch::channel(0u64);
        Arc::new(Self { rules, config_targets: RwLock::new(resolved), revision_tx })
    }

    pub(in crate::host::plugins) fn refresh(&self, config_values: &BTreeMap<String, Value>) {
        let resolved = resolve_config_targets(&self.rules, config_values);
        *self.config_targets.write().unwrap_or_else(|e| e.into_inner()) = resolved;
        self.revision_tx.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    /// Whether it lets the plugin reach more than this computer. A server whose setting is empty counts,
    /// as it isn't known where that will be.
    pub(in crate::host::plugins) fn reaches_further(&self) -> bool {
        let targets = self.config_targets.read().unwrap_or_else(|e| e.into_inner());
        self.rules.len() > targets.len() || !targets.iter().all(ResolvedConfigTarget::is_this_computer)
    }

    pub(in crate::host::plugins) fn subscribe(&self) -> watch::Receiver<u64> {
        self.revision_tx.subscribe()
    }

    /// Decides whether a plugin may reach `(raw_host, port)` using `kind`.
    pub(in crate::host::plugins) fn decide(&self, kind: RequestKind, raw_host: &str, port: u16) -> Decision {
        if port == 0 {
            return Decision::Deny(DenyReason::InvalidTarget);
        }
        let trimmed = raw_host.trim();
        if trimmed.is_empty()
            || trimmed.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '@' | '?' | '#' | '\\'))
        {
            return Decision::Deny(DenyReason::InvalidTarget);
        }
        let unbracketed = if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if inner.parse::<std::net::Ipv6Addr>().is_err() {
                return Decision::Deny(DenyReason::InvalidTarget);
            }
            inner
        } else if trimmed.starts_with('[') || trimmed.ends_with(']') {
            return Decision::Deny(DenyReason::InvalidTarget);
        } else {
            trimmed
        };

        let configs = self.config_targets.read().unwrap_or_else(|e| e.into_inner());
        if let Ok(ip) = unbracketed.parse::<IpAddr>() {
            let canonical = ip.to_canonical();
            let mut saw_host_wrong_port = false;
            let mut saw_plain_http_denied = false;
            for target in configs.iter() {
                if target.host == ConfigHost::Ip(canonical) {
                    if target.port != port {
                        saw_host_wrong_port = true;
                        continue;
                    }
                    if kind == RequestKind::PlainHttp && !target.allow_plain_http {
                        saw_plain_http_denied = true;
                        continue;
                    }
                    return Decision::Allow { allow_private: true };
                }
            }
            if saw_plain_http_denied {
                return Decision::Deny(DenyReason::PlainHttpNotAllowed);
            }
            if saw_host_wrong_port {
                return Decision::Deny(DenyReason::WrongPort);
            }
            return Decision::Deny(DenyReason::RawIpNotAllowed);
        }

        let Some(host) = normalize_domain_candidate(unbracketed) else {
            return Decision::Deny(DenyReason::InvalidTarget);
        };

        let mut saw_host_wrong_port = false;
        let mut saw_plain_http_denied = false;

        // 1. Check `config:<key>` targets first (they allow private IPs and optionally plain HTTP).
        for target in configs.iter() {
            if let ConfigHost::Domain(ref cfg_host) = target.host
                && *cfg_host == host
            {
                if target.port != port {
                    saw_host_wrong_port = true;
                    continue;
                }
                if kind == RequestKind::PlainHttp && !target.allow_plain_http {
                    saw_plain_http_denied = true;
                    continue;
                }
                return Decision::Allow { allow_private: true };
            }
        }
        drop(configs);

        // 2. Check static exact & wildcard rules (HTTPS CONNECT only, public IPs only).
        for rule in &self.rules {
            match rule {
                ServerRule::Exact { host: rule_host, port: rule_port } if *rule_host == host => {
                    if *rule_port != port {
                        saw_host_wrong_port = true;
                        continue;
                    }
                    if kind == RequestKind::PlainHttp {
                        saw_plain_http_denied = true;
                        continue;
                    }
                    return Decision::Allow { allow_private: false };
                }
                ServerRule::Wildcard { suffix, port: rule_port } if matches_wildcard(&host, suffix) => {
                    if *rule_port != port {
                        saw_host_wrong_port = true;
                        continue;
                    }
                    if kind == RequestKind::PlainHttp {
                        saw_plain_http_denied = true;
                        continue;
                    }
                    return Decision::Allow { allow_private: false };
                }
                _ => {}
            }
        }

        if saw_plain_http_denied {
            Decision::Deny(DenyReason::PlainHttpNotAllowed)
        } else if saw_host_wrong_port {
            Decision::Deny(DenyReason::WrongPort)
        } else {
            Decision::Deny(DenyReason::ServerNotListed)
        }
    }
}

fn matches_wildcard(host: &str, suffix: &str) -> bool {
    host.len() > suffix.len() + 1 && host.ends_with(suffix) && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
}

fn resolve_config_targets(rules: &[ServerRule], config_values: &BTreeMap<String, Value>) -> Vec<ResolvedConfigTarget> {
    rules
        .iter()
        .filter_map(|rule| match rule {
            ServerRule::Config { key } => {
                let raw = config_values.get(key)?.as_str()?;
                parse_config_target(raw)
            }
            _ => None,
        })
        .collect()
}
