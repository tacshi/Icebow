use serde::{Deserialize, Serialize};

use crate::{Branching, ProjectId, SessionId, rex::RexHostStatus, sync::SharedConfig};

pub const AGENT_AUTO: &str = "auto";
pub const AGENT_CUSTOM: &str = "custom";

/// Whether a host keeps its computer from idle system sleep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepAwake {
    Off,
    #[default]
    WhileBusy,
    Always,
}

impl KeepAwake {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::WhileBusy => "while_busy",
            Self::Always => "always",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "false" | "0" => Some(Self::Off),
            "while_busy" | "while-busy" | "busy" | "" => Some(Self::WhileBusy),
            "always" | "on" | "true" | "1" => Some(Self::Always),
            _ => None,
        }
    }
}

/// Which models agents may start sessions with unasked where they start them unasked, from the loosest
/// to the strictest: of two computers' choices, the greater holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum AgentModelChoice {
    #[default]
    Any,
    DefaultsOnly,
    PersonPicks,
}

impl AgentModelChoice {
    pub const ALL: [Self; 3] = [Self::Any, Self::DefaultsOnly, Self::PersonPicks];

    /// As it is kept, and set by `errand-defaults-only`, which was once on or off alone.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "false",
            Self::DefaultsOnly => "true",
            Self::PersonPicks => "pick",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "false" | "0" | "off" | "" => Some(Self::Any),
            "true" | "1" | "on" => Some(Self::DefaultsOnly),
            "pick" => Some(Self::PersonPicks),
            _ => None,
        }
    }

    /// As it is told, in `errand_defaults_only` and `errand_pick`. Versions that know the first alone
    /// still keep to the defaults where the person is to pick.
    pub const fn flags(self) -> (bool, bool) {
        (!matches!(self, Self::Any), matches!(self, Self::PersonPicks))
    }

    pub const fn of_flags(defaults_only: bool, pick: bool) -> Self {
        match (defaults_only, pick) {
            (_, true) => Self::PersonPicks,
            (true, false) => Self::DefaultsOnly,
            (false, false) => Self::Any,
        }
    }
}

/// How agents and automatic routing may use a provider without the person picking it manually.
/// Ordered from loosest to strictest: across paired computers, the stricter policy holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTeamAccess {
    /// Eligible for automatic routing, quota failover, and agent `start_session` / `consult`.
    #[default]
    Allowed,
    /// Excluded from automatic routing and quota failover; agent `start_session` and `consult`
    /// pause for the person's approval.
    Ask,
    /// Excluded from automatic routing and quota failover; agent `start_session` and `consult`
    /// are refused immediately. Still available when the person picks it manually.
    ManualOnly,
}

impl AgentTeamAccess {
    pub const ALL: [Self; 3] = [Self::Allowed, Self::Ask, Self::ManualOnly];

    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Allowed)
    }

    /// Whether automatic routing (`auto`) and automatic quota failover may pick this provider.
    pub const fn allows_auto(self) -> bool {
        matches!(self, Self::Allowed)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Ask => "ask",
            Self::ManualOnly => "manual_only",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "allowed" => Some(Self::Allowed),
            "ask" => Some(Self::Ask),
            "manual_only" | "manual-only" => Some(Self::ManualOnly),
            _ => None,
        }
    }
}

/// How Icebow routes outbound network traffic (relays, agent downloads, GitHub, pushes, and agents).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Follow the operating system and environment proxy settings.
    #[default]
    System,
    /// Connect directly, ignoring system and environment proxy settings.
    None,
    /// Route outbound traffic through an explicit custom proxy URL.
    Custom,
}

impl ProxyMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::None => "none",
            Self::Custom => "custom",
        }
    }

    pub const fn is_system(self) -> bool {
        matches!(self, Self::System)
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "system" | "auto" | "os" | "default" => Some(Self::System),
            "none" | "off" | "direct" | "no" | "no_proxy" | "no-proxy" => Some(Self::None),
            "custom" | "manual" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// Outbound proxy configuration: system proxy, direct (no proxy), or a custom proxy URL with
/// optional bypass list (`no_proxy`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProxySettings {
    #[serde(default)]
    pub mode: ProxyMode,
    /// Custom proxy URL used when `mode == ProxyMode::Custom`, e.g. `http://127.0.0.1:7890`
    /// or `socks5://127.0.0.1:1080`. Preserved across mode switches so toggling back to Custom
    /// does not lose the configured address.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Comma-separated hosts, domains, or CIDRs that bypass the custom proxy
    /// (e.g. `localhost, 127.0.0.1, .local`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub no_proxy: String,
}

/// What ends the host of an address. Programs that dial one read `\\` as `/`, so what follows it is
/// no host either.
const AFTER_AUTHORITY: [char; 4] = ['/', '\\', '?', '#'];

impl ProxySettings {
    fn is_default(&self) -> bool {
        self.mode == ProxyMode::System && self.url.is_empty() && self.no_proxy.is_empty()
    }

    /// Validates and normalizes a proxy URL. Bare `host:port` values default to `http://`.
    pub fn validate_url(raw: &str) -> Result<String, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Enter a proxy URL, such as http://127.0.0.1:7890 or socks5://127.0.0.1:1080.".to_owned());
        }
        if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("Proxy URL cannot contain spaces or control characters.".to_owned());
        }
        let (scheme, rest) = parse_proxy_scheme(trimmed)?;
        let authority = rest.split(AFTER_AUTHORITY).next().unwrap_or("");
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
        let (host, port_str) = split_proxy_host_port(host_port)?;
        if host.is_empty() {
            return Err("Proxy URL must include a host name or IP address.".to_owned());
        }
        if let Some(p) = port_str {
            validate_proxy_port(p)?;
        }
        Ok(format!("{scheme}://{rest}"))
    }

    pub fn is_socks_url(url: &str) -> bool {
        let lower = url.trim().to_ascii_lowercase();
        lower.starts_with("socks5://")
            || lower.starts_with("socks5h://")
            || lower.starts_with("socks4://")
            || lower.starts_with("socks4a://")
    }

    /// Returns `raw`, one address with or without its scheme, with embedded `user:pass@` credentials
    /// replaced by `<redacted>@`. Not for prose: what stands before an `@` in it is no credential.
    pub fn redact_url(raw: &str) -> String {
        let trimmed = raw.trim();
        let at = trimmed.find("://").map_or(0, |scheme| scheme + "://".len());
        let (scheme, rest) = trimmed.split_at(at);
        let (authority, suffix) = rest.split_at(rest.find(AFTER_AUTHORITY).unwrap_or(rest.len()));
        match authority.rsplit_once('@') {
            Some((_, host_port)) => format!("{scheme}<redacted>@{host_port}{suffix}"),
            None => trimmed.to_owned(),
        }
    }

    /// Normalizes a comma-, semicolon-, or newline-separated bypass list into a clean comma-separated
    /// string, deduplicating entries case-insensitively while preserving order.
    pub fn normalize_no_proxy(raw: &str) -> String {
        let mut seen = Vec::<String>::new();
        for part in raw.split([',', ';', '\n', '\r']) {
            let trimmed = part.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                continue;
            }
            if !seen.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
                seen.push(trimmed.to_owned());
            }
        }
        seen.join(",")
    }

    /// Validates and returns a normalized copy of these proxy settings.
    pub fn normalized(&self) -> Result<Self, String> {
        let no_proxy = Self::normalize_no_proxy(&self.no_proxy);
        let url = match self.mode {
            ProxyMode::Custom => Self::validate_url(&self.url)?,
            ProxyMode::System | ProxyMode::None => {
                if self.url.trim().is_empty() {
                    String::new()
                } else {
                    Self::validate_url(&self.url)?
                }
            }
        };
        Ok(Self { mode: self.mode, url, no_proxy })
    }
}

fn parse_proxy_scheme(trimmed: &str) -> Result<(String, &str), String> {
    match trimmed.split_once("://") {
        Some((scheme, rest)) => {
            let lower = scheme.to_ascii_lowercase();
            match lower.as_str() {
                "http" | "https" | "socks5" | "socks5h" | "socks4" | "socks4a" => Ok((lower, rest)),
                _ => Err(format!(
                    "Unsupported proxy scheme `{scheme}://`. Use http://, https://, socks5://, or socks5h://."
                )),
            }
        }
        None => {
            if trimmed.contains(":/") {
                return Err("Proxy URL must start with http://, https://, socks5://, or socks5h://.".to_owned());
            }
            Ok(("http".to_owned(), trimmed))
        }
    }
}

fn split_proxy_host_port(host_port: &str) -> Result<(&str, Option<&str>), String> {
    if host_port.is_empty() {
        return Err("Proxy URL must include a host name or IP address.".to_owned());
    }
    if let Some(after_open) = host_port.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return Err("Proxy URL has an unclosed IPv6 bracket `[`.".to_owned());
        };
        if ipv6.is_empty() {
            return Err("Proxy URL must include a host name or IP address.".to_owned());
        }
        let port = if tail.is_empty() {
            None
        } else if let Some(p) = tail.strip_prefix(':') {
            Some(p)
        } else {
            return Err("Proxy URL has an invalid host or port.".to_owned());
        };
        Ok((ipv6, port))
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        Ok((h, Some(p)))
    } else {
        Ok((host_port, None))
    }
}

fn validate_proxy_port(port: &str) -> Result<(), String> {
    match port.parse::<u16>() {
        Ok(n) if n > 0 => Ok(()),
        _ => Err(format!("Proxy port `{port}` must be a number between 1 and 65535.")),
    }
}

/// Which installation of a known agent Icebow runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    /// Follow the host's default install priority (prefer global on PATH when enabled, else Icebow's copy).
    #[default]
    Auto,
    /// Use the person's globally installed binary on PATH.
    Global,
    /// Use Icebow's managed copy under `~/.icebow/agents/<id>`.
    Managed,
    /// Use an explicit custom binary path or command wrapper configured for this agent.
    Custom,
}

impl AgentSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Global => "global",
            Self::Managed => "managed",
            Self::Custom => "custom",
        }
    }

    pub const fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" | "default" => Some(Self::Auto),
            "global" | "system" | "existing" | "path" => Some(Self::Global),
            "managed" | "icebow" => Some(Self::Managed),
            "custom" | "custom_path" => Some(Self::Custom),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentOffer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub found: bool,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub latest: String,
    #[serde(default)]
    pub installable: bool,
    #[serde(default)]
    pub installing: bool,
    /// How much of what it downloads to install has arrived, while it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched: Option<Fetched>,
    #[serde(default)]
    pub trouble: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<AgentOption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<AgentCommand>,
    /// Whether it could open a session the last time Icebow heard from it: `Some(false)` once it
    /// said it must be signed in first, `None` until Icebow knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    /// Who it is signed in as, as it says: an email and a plan, or how it signed in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
    /// The ways it signs in, each its own login, run in a terminal of Icebow's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sign_ins: Vec<SignIn>,
    /// Current quota windows, reset timers, and reset tickets for this agent, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<AgentQuota>,
    /// Whether this agent supports live quota readings from Icebow (even if a fetch failed or is pending).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quota_supported: bool,
    /// Whether the person turned this agent off in Icebow.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Whether agents and automatic routing may use this provider (`allowed`, `ask`, `manual_only`).
    #[serde(default, skip_serializing_if = "AgentTeamAccess::is_default")]
    pub team_access: AgentTeamAccess,
    /// Whether this agent supports signing out from Icebow.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_sign_out: bool,
    /// Whether a globally installed copy of this agent was found on PATH.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub global_found: bool,
    /// Resolved path of the globally installed binary on PATH, when found.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub global_path: String,
    /// Configured source preference for this agent (`auto`, `global`, `managed`, `custom`).
    #[serde(default, skip_serializing_if = "AgentSource::is_auto")]
    pub source: AgentSource,
    /// Which source is currently active (`global`, `managed`, `custom`, or `auto` when none).
    #[serde(default, skip_serializing_if = "AgentSource::is_auto")]
    pub active_source: AgentSource,
    /// Explicit custom binary path configured for this agent (used when `source == Custom`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub custom_path: String,
    /// Resolved executable path currently active for this agent, when found.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active_path: String,
    /// Whether an underlying CLI binary (e.g. `codex`, `claude`) was found for the configured
    /// source, but Icebow's ACP adapter (`codex-acp`, `claude-agent-acp`) must be installed first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_adapter: bool,
    /// The Claude Code release Icebow's copy of the adapter runs in place of the one it was built
    /// with, for an agent that lets the person choose one; `None` for one that does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<PinnedRelease>,
}

impl AgentOffer {
    /// What to call it on screen, and what its options are kept under across computers. A computer
    /// not updated yet still names agy Antigravity, and matches its own sessions by that `name`.
    pub fn called(&self) -> &str {
        if self.id == "agy" { "agy" } else { &self.name }
    }
}

/// A release of the program an ACP adapter drives, chosen in place of the one it was built with,
/// as Claude Code's comes in each Claude Agent SDK release.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PinnedRelease {
    /// What the person asked for: a version, `latest`, or nothing for the adapter's own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub asked: String,
    /// The version Icebow's copy runs now, when it runs one that was asked for.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub running: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fetching: bool,
    /// Why what was asked for could not be got, when it could not.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub trouble: String,
}

/// How much quota an agent has left, its reset timers, and any reset tickets its provider gave.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentQuota {
    /// When the host last read this agent's quota (Unix ms).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub checked_ms: u64,
    /// Active quota windows (e.g. 5-hour session window, 7-day weekly window, model-specific).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<QuotaWindow>,
    /// Provider-granted reset tickets / credits that can reset quota early, when the provider reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_tickets: Option<ResetTickets>,
    /// Optional extra/overage credit balance or unlimited status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<QuotaCredits>,
    /// Whether ordinary included usage is currently blocked even if percentages look stale.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spent: bool,
}

impl AgentQuota {
    /// The window that most constrains the agent right now: lowest remaining percentage,
    /// breaking ties by shortest window length, then earliest reset time.
    pub fn binding_window(&self) -> Option<&QuotaWindow> {
        self.windows.iter().min_by_key(|window| binding_key(window))
    }

    /// The window that most constrains an agent running `model` right now: lowest remaining
    /// percentage within that model's pool (preferring the Gemini pool when multi-pool and
    /// `model` is unknown), breaking ties by shortest window length, then earliest reset time.
    pub fn binding_window_for(&self, model: Option<&str>) -> Option<&QuotaWindow> {
        let filter = self.pool_filter(model)?;
        self.windows.iter().filter(|window| filter.matches(window)).min_by_key(|window| binding_key(window))
    }

    fn pick_summary_window(&self, mins: u64) -> Option<&QuotaWindow> {
        let mut matching = self.windows.iter().filter(|window| window.window_mins == mins);
        let first = matching.next()?;
        if is_gemini_window(first) {
            Some(first)
        } else {
            matching.find(|window| is_gemini_window(window)).or(Some(first))
        }
    }

    /// The single window to surface in the collapsed quota strip and tray summary:
    /// prefers a 5-hour window (`window_mins == 300`, preferring Gemini when an agent exposes
    /// multiple model pools such as Antigravity), otherwise a weekly window
    /// (`window_mins == 10_080`, same preference), otherwise the single binding window.
    pub fn summary_window(&self) -> Option<&QuotaWindow> {
        self.pick_summary_window(FIVE_HOUR_MINS)
            .or_else(|| self.pick_summary_window(WEEKLY_MINS))
            .or_else(|| self.binding_window_for(None))
    }

    /// The one window a compact glance shows for an agent running `model`. It comes from the pool
    /// that model draws on, or the Gemini/first pool listed when no window names it: a spent window
    /// when the pool has one, since nothing runs then, else its 5-hour window, else its weekly
    /// one, else its tightest.
    pub fn glance_window(&self, model: Option<&str>) -> Option<&QuotaWindow> {
        let filter = self.pool_filter(model)?;
        let pooled = || self.windows.iter().filter(move |window| filter.matches(window));
        let lowest_of =
            |mins: u64| pooled().filter(|window| window.window_mins == mins).min_by_key(|w| w.remaining_pct);
        pooled()
            .find(|window| window.remaining_pct == 0)
            .or_else(|| lowest_of(FIVE_HOUR_MINS))
            .or_else(|| lowest_of(WEEKLY_MINS))
            .or_else(|| pooled().min_by_key(|window| window.remaining_pct))
    }

    /// The pool whose windows name `model`, or `None` when no window does.
    pub fn pool_of(&self, model: &str) -> Option<&str> {
        self.windows
            .iter()
            .filter_map(|window| window.draws_on(model).map(|len| (len, window)))
            .max_by_key(|(len, _)| *len)
            .map(|(_, window)| window.pool.as_str())
    }

    fn pool_filter(&self, model: Option<&str>) -> Option<PoolFilter<'_>> {
        let first = self.windows.first()?;
        if let Some(pool) = model.and_then(|model| self.pool_of(model)) {
            return Some(if pool.is_empty() { PoolFilter::All } else { PoolFilter::Named(pool) });
        }
        if let Some(gemini) = self.windows.iter().find(|window| is_gemini_window(window)) {
            return Some(if gemini.pool.is_empty() {
                PoolFilter::GeminiOnly
            } else {
                PoolFilter::Named(gemini.pool.as_str())
            });
        }
        Some(if first.pool.is_empty() { PoolFilter::All } else { PoolFilter::Named(first.pool.as_str()) })
    }

    /// Whether the agent's models draw on more than one pool (Antigravity's Gemini and Claude/GPT),
    /// so that one being spent or working says nothing of another.
    pub fn has_pools(&self) -> bool {
        self.windows.iter().any(|window| window.pool != self.windows[0].pool)
    }

    /// Whether the agent's included quota is currently exhausted.
    pub fn is_spent(&self) -> bool {
        self.spent || self.windows.iter().any(|window| window.remaining_pct == 0)
    }

    /// Whether the pool for `model` (or default/Gemini pool when unknown) is currently exhausted.
    pub fn is_spent_for(&self, model: Option<&str>) -> bool {
        self.spent || self.binding_window_for(model).is_some_and(|window| window.remaining_pct == 0)
    }
}

#[derive(Clone, Copy)]
enum PoolFilter<'a> {
    Named(&'a str),
    GeminiOnly,
    All,
}

impl PoolFilter<'_> {
    fn matches(self, window: &QuotaWindow) -> bool {
        match self {
            Self::Named(pool) => window.pool.eq_ignore_ascii_case(pool),
            Self::GeminiOnly => is_gemini_window(window),
            Self::All => true,
        }
    }
}

fn binding_key(window: &QuotaWindow) -> (u8, u64, u64) {
    let mins = if window.window_mins == 0 { u64::MAX } else { window.window_mins };
    let resets = if window.resets_at_ms == 0 { u64::MAX } else { window.resets_at_ms };
    (window.remaining_pct, mins, resets)
}

const FIVE_HOUR_MINS: u64 = 300;
const WEEKLY_MINS: u64 = 10_080;

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn is_gemini_window(window: &QuotaWindow) -> bool {
    window.pool.eq_ignore_ascii_case("gemini")
        || starts_with_ignore_ascii_case(&window.id, "gemini")
        || starts_with_ignore_ascii_case(&window.label, "gemini")
}

/// One rolling or fixed quota window, normalized to remaining percentage (0..=100).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QuotaWindow {
    /// Stable key for UI diffing (e.g. "5h", "7d", "7d_sonnet", "codex:primary").
    pub id: String,
    /// Short human label (e.g. "5-hour", "Weekly", "Sonnet weekly").
    pub label: String,
    /// Remaining quota percentage, 0 (spent) to 100 (full).
    pub remaining_pct: u8,
    /// Window length in minutes, when known (e.g. 300 for 5h, 10080 for 7d).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub window_mins: u64,
    /// Unix timestamp in milliseconds when this window resets, 0 if unknown or inactive.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub resets_at_ms: u64,
    /// The pool it limits, when the agent splits its quota by model (Antigravity's
    /// "Gemini Models"); empty when every model shares it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pool: String,
    /// The models drawing on that pool, as the agent names them; empty when every model does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

impl QuotaWindow {
    /// How closely `model` is one of the models drawing on this window: the length of the
    /// listed name it is, or starts with as a whole word (`Gemini 4 Neon (High)`), if any.
    fn draws_on(&self, model: &str) -> Option<usize> {
        let model = model.trim().to_lowercase();
        self.models
            .iter()
            .map(|name| name.trim().to_lowercase())
            .filter(|name| {
                !name.is_empty()
                    && model
                        .strip_prefix(name.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| !c.is_alphanumeric()))
            })
            .map(|name| name.len())
            .max()
    }
}

/// Provider-granted quota reset tickets (Codex `rateLimitResetCredits`, Claude limit resets).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResetTickets {
    /// Number of reset tickets currently available to use.
    pub available: u32,
    /// Earliest expiry among available tickets (Unix ms), 0 if none expire or unknown.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub next_expires_ms: u64,
    /// Optional individual ticket details when supplied by the provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ResetTicket>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResetTicket {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QuotaCredits {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unlimited: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub balance: String,
}

/// How much of a download has arrived: bytes, and of how many, 0 until its server says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Fetched {
    pub done: u64,
    #[serde(default)]
    pub of: u64,
}

impl Fetched {
    /// The share of it that has arrived, once its size is known.
    pub fn share(&self) -> Option<f32> {
        (self.of > 0).then(|| (self.done as f64 / self.of as f64).clamp(0.0, 1.0) as f32)
    }
}

/// A way an agent signs in: a login of its own that runs in a terminal, so that Icebow never holds
/// what it signs in with.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SignIn {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentOption {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default)]
    pub choices: Vec<OptionChoice>,
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub chosen: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentCommand {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OptionChoice {
    pub value: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
}

/// What an agent's option sets, for the options Icebow reads by meaning rather than by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKind {
    /// The provider's model selector.
    Model,
    /// The provider's reasoning, thought-level or effort selector.
    Effort,
}

/// Normalizes vendor-specific labels for the `xhigh` effort level (such as Antigravity's
/// `"Extra"` or Claude Code / Codex's `"Xhigh"`) to `"Extra High"`, matching Antigravity's own
/// UI and Icebow's `host.extra_high` translations.
pub fn normalize_effort_choice_name(value: &str, name: &str) -> Option<&'static str> {
    let v = value.trim();
    let n = name.trim();
    let is_xhigh_value =
        v.eq_ignore_ascii_case("xhigh") || v.eq_ignore_ascii_case("extra_high") || v.eq_ignore_ascii_case("extra-high");
    let is_xhigh_name = n.eq_ignore_ascii_case("xhigh")
        || n.eq_ignore_ascii_case("extra high")
        || n.eq_ignore_ascii_case("extra_high")
        || n.eq_ignore_ascii_case("extra-high")
        || (is_xhigh_value && n.eq_ignore_ascii_case("extra"));
    (is_xhigh_name || (is_xhigh_value && n.is_empty())).then_some("Extra High")
}

impl AgentOption {
    /// What this option sets, if it is one Icebow reads by meaning.
    pub fn kind(&self) -> Option<OptionKind> {
        let model = |text: &str| text.eq_ignore_ascii_case("model");
        if model(&self.category) || model(&self.id) || model(&self.name) {
            return Some(OptionKind::Model);
        }
        let cat = self.category.to_ascii_lowercase();
        let id = self.id.to_ascii_lowercase();
        let name = self.name.to_ascii_lowercase();
        let effort = matches!(cat.as_str(), "thought_level" | "reasoning" | "effort")
            || ["thought", "reason", "effort", "think"].iter().any(|word| id.contains(word))
            || ["reason", "thought", "effort", "think"].iter().any(|word| name.contains(word));
        effort.then_some(OptionKind::Effort)
    }

    /// Display label for `choice`, normalizing known effort level synonyms (e.g. `xhigh` -> `"Extra High"`).
    pub fn choice_display_name<'a>(&self, choice: &'a OptionChoice) -> &'a str {
        if self.kind() == Some(OptionKind::Effort)
            && let Some(normalized) = normalize_effort_choice_name(&choice.value, &choice.name)
        {
            return normalized;
        }
        &choice.name
    }

    /// Normalizes known effort level display labels in place.
    pub fn normalize_effort_names(&mut self) {
        if self.kind() != Some(OptionKind::Effort) {
            return;
        }
        for choice in &mut self.choices {
            if let Some(normalized) = normalize_effort_choice_name(&choice.value, &choice.name) {
                choice.name = normalized.to_owned();
            }
        }
    }
}

impl OptionKind {
    /// The name of the choice the host has set for this kind among `options`, or nothing.
    pub fn chosen_name(self, options: &[AgentOption]) -> String {
        options.iter().find(|o| o.kind() == Some(self)).map(|o| active_option_name(o, &[])).unwrap_or_default()
    }

    /// The display name of `wanted` as a choice of this kind among `options`, or `wanted` as
    /// written when the provider has not offered that choice.
    pub fn display_name(self, options: &[AgentOption], wanted: Option<&str>) -> String {
        let Some(raw) = wanted.map(str::trim).filter(|s| !s.is_empty()) else {
            return String::new();
        };
        options
            .iter()
            .find(|o| o.kind() == Some(self))
            .and_then(|opt| match_option_choice(opt, raw).map(|choice| opt.choice_display_name(choice).to_owned()))
            .unwrap_or_else(|| raw.to_owned())
    }
}

/// Matches a requested choice string against an `AgentOption`'s offered choices by exact `value`,
/// case-insensitive `value`, or case-insensitive `name`.
pub fn match_option_choice<'a>(option: &'a AgentOption, wanted: &str) -> Option<&'a OptionChoice> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return None;
    }
    option
        .choices
        .iter()
        .find(|choice| choice.value == wanted)
        .or_else(|| option.choices.iter().find(|choice| choice.value.eq_ignore_ascii_case(wanted)))
        .or_else(|| option.choices.iter().find(|choice| choice.name.eq_ignore_ascii_case(wanted)))
        .or_else(|| {
            let wanted_norm = (option.kind() == Some(OptionKind::Effort))
                .then(|| normalize_effort_choice_name(wanted, wanted))
                .flatten()?;
            option.choices.iter().find(|choice| option.choice_display_name(choice).eq_ignore_ascii_case(wanted_norm))
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub id: String,
    pub value: String,
}

/// Resolves the active display name for `option` given optional per-session `chosen` overrides,
/// falling back to the host's configured `option.chosen`, then `option.current`.
pub fn active_option_name(option: &AgentOption, chosen: &[Chosen]) -> String {
    let Some(value) = resolve_option_value(option, chosen) else {
        return String::new();
    };
    option
        .choices
        .iter()
        .find(|c| c.value == value)
        .map_or_else(|| value.to_owned(), |c| option.choice_display_name(c).to_owned())
}

fn resolve_option_value<'a>(option: &'a AgentOption, chosen: &'a [Chosen]) -> Option<&'a str> {
    let valid = |value: &&str| {
        !value.is_empty() && (option.choices.is_empty() || option.choices.iter().any(|choice| choice.value == *value))
    };
    chosen
        .iter()
        .find(|c| c.id == option.id)
        .map(|c| c.value.as_str())
        .filter(valid)
        .or_else(|| Some(option.chosen.as_str()).filter(valid))
        .or_else(|| (!option.current.is_empty()).then_some(option.current.as_str()))
}

/// An active-hours window on the host's local clock: `[start, end)` in `0..=24`.
/// Supports same-day ranges (e.g. `9..18`) and overnight wrap-around ranges (e.g. `22..6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HourRange {
    pub start: u8,
    pub end: u8,
}

impl HourRange {
    /// Whether this window describes a real non-empty span of hours.
    pub fn is_valid(self) -> bool {
        self.start < 24 && (1..=24).contains(&self.end) && self.start != self.end
    }

    /// Whether this window covers every hour of the day (`0..24`).
    pub fn is_all_day(self) -> bool {
        self.start == 0 && self.end == 24
    }

    /// Whether `hour` (0..24) falls inside this window.
    pub fn contains(self, hour: u8) -> bool {
        if self.start < self.end {
            hour >= self.start && hour < self.end
        } else {
            hour >= self.start || hour < self.end
        }
    }
}

/// When a schedule runs, by the clock of the host's computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum When {
    Clock {
        /// Monday is 0 and Sunday 6. Empty is every day.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        days: Vec<u8>,
        /// Specific hour of day (0..24), or `None` for hourly / every-N-hours.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hour: Option<u8>,
        #[serde(default)]
        minute: u8,
        /// Hour step (2..=12) when `hour` is `None`. `None` means every hour.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_hours: Option<u8>,
        /// Optional active-hours window `[start, end)` when `hour` is `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        between: Option<HourRange>,
    },
    /// One-shot run at a specific date and time on the host's local clock; auto-pauses after firing.
    Once { year: i32, month: u8, day: u8, hour: u8, minute: u8 },
    /// A trigger from a newer host.
    #[serde(other)]
    Unknown,
}

impl Default for When {
    fn default() -> Self {
        Self::Clock { days: Vec::new(), hour: Some(9), minute: 0, every_hours: None, between: None }
    }
}

/// Zero-token pre-flight check evaluated before waking an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Gate {
    /// Only run when the project's watched trunk/branch commit changed since the last run.
    NewCommits,
    /// Only run when this shell command exits 0 (exit 1 skips; any other exit or timeout fails).
    Command { run: String },
    /// A gate from a newer host (never executed by an older host).
    #[serde(other)]
    Unknown,
}

/// Outcome of evaluating a schedule pre-flight gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateVerdict {
    Run,
    Skip,
    Fail,
    #[serde(other)]
    Unknown,
}

/// Result returned when testing a schedule gate from the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateCheck {
    pub verdict: GateVerdict,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default)]
    pub elapsed_ms: u64,
}

/// Outcome of one scheduled run in history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Running,
    Quiet,
    Attention,
    Failed,
    Skipped,
    Missed,
    #[serde(other)]
    Unknown,
}

/// One historical run of a schedule, returned on demand by `Call::ScheduleRuns`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    pub begun_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
    pub outcome: RunOutcome,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

/// What to do when a schedule comes due while its previous session is still running or waiting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum OnOverlap {
    /// Leave the previous session alone and skip this tick (`Missed::StillGoing`).
    #[default]
    Skip,
    /// Stop the previous unattended session and start a new one (never stops a session the person replied in).
    CancelPrevious,
    /// A policy from a newer host.
    #[serde(other)]
    Unknown,
}

impl OnOverlap {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Skip)
    }
}

/// What to do when a scheduled time passes while the computer is asleep or Icebow is not running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum OnMiss {
    /// Run once as soon as the computer wakes or Icebow starts.
    #[default]
    RunOnce,
    /// Skip the missed run if more than `mins` minutes have passed since it was due.
    SkipIfLate { mins: u16 },
    /// A policy from a newer host.
    #[serde(other)]
    Unknown,
}

impl OnMiss {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::RunOnce)
    }
}

/// Whether each scheduled run starts blank or receives the previous run's summary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Memory {
    /// Each run sees only the schedule prompt.
    #[default]
    Fresh,
    /// Prepend the previous completed run's one-line summary to the prompt.
    LastSummary,
    /// A memory mode from a newer host.
    #[serde(other)]
    Unknown,
}

impl Memory {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Fresh)
    }
}

/// Execution rules for a schedule.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulePolicy {
    /// Skip when the host is running on battery power.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_ac_power: bool,
    #[serde(default, skip_serializing_if = "OnMiss::is_default")]
    pub on_miss: OnMiss,
    #[serde(default, skip_serializing_if = "OnOverlap::is_default")]
    pub on_overlap: OnOverlap,
    /// Hard runtime/waiting cap (minutes) for unattended scheduled runs before stopping them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mins: Option<u16>,
    /// Suppress push notification and archive quietly when the agent reports all clear.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet_when_clear: bool,
    /// Context carried forward from the previous completed run.
    #[serde(default, skip_serializing_if = "Memory::is_default")]
    pub memory: Memory,
}

impl SchedulePolicy {
    pub fn is_default(&self) -> bool {
        !self.on_ac_power
            && self.on_miss.is_default()
            && self.on_overlap.is_default()
            && self.max_mins.is_none()
            && !self.quiet_when_clear
            && self.memory.is_default()
    }
}

/// A request that begins a new session when it is due.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    /// The host names it: empty in one it does not have yet.
    #[serde(default)]
    pub id: String,
    /// Optional short label; UI and listings fall back to the first line of `text`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub projects: Vec<ProjectId>,
    /// The agent it is for, or the host's own choice then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Per-schedule option overrides (model, effort, etc.) for the pinned `agent`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<Chosen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branching: Option<Branching>,
    pub when: When,
    /// Optional zero-token pre-flight gate evaluated before starting an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<Gate>,
    #[serde(default, skip_serializing_if = "SchedulePolicy::is_default")]
    pub policy: SchedulePolicy,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// What follows is the host's to say: when it is next begun, and how it went last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub begun_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<Missed>,
    /// Up to 5 recent notable run outcomes (excluding routine pre-flight skips) for inline dots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<RunOutcome>,
    /// Consecutive failures; the host auto-pauses the schedule once this reaches 3.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub fail_streak: u8,
    /// The plugin that keeps it, for one the person did not write. The host's to say: what a client
    /// sends here is passed over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<ScheduleKeeper>,
}

impl Schedule {
    /// This schedule with what is the person's to choose of a plugin's taken from `asked`: whether
    /// it is on, its agent and its project. All else is the plugin's.
    pub fn with_choices_of(&self, asked: &Self) -> Self {
        Self {
            paused: asked.paused,
            agent: asked.agent.clone(),
            chosen: asked.chosen.clone(),
            projects: asked.projects.clone(),
            ..self.clone()
        }
    }

    /// Whether it cannot run on its own before a project is chosen for it: it watches one.
    pub fn needs_project(&self) -> bool {
        self.gate == Some(Gate::NewCommits) && self.projects.is_empty()
    }
}

/// The plugin that keeps a schedule: it alone changes what it asks and when, and it is removed with
/// the plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleKeeper {
    /// The plugin's id, and what the plugin calls the schedule.
    pub plugin: String,
    pub key: String,
    /// The plugin's name, for people.
    #[serde(default)]
    pub name: String,
    /// Whether it comes with the plugin, rather than being added by it as it runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shipped: bool,
    /// Whether it was added turned off, and the person has not turned it on yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new: bool,
    #[serde(default, skip_serializing_if = "KeeperState::is_default")]
    pub state: KeeperState,
}

/// Whether the plugin that keeps a schedule lets it run on this computer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeeperState {
    #[default]
    On,
    /// The plugin is turned off, and its schedules rest with it.
    Off,
    /// The plugin runs its schedules on another computer. A host leaves these out of what it lists.
    Elsewhere,
    /// The plugin is not there anymore: the person can remove what it left.
    Gone,
    /// A state from a newer host.
    #[serde(other)]
    Unknown,
}

impl KeeperState {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::On)
    }
}

fn is_zero_u8(value: &u8) -> bool {
    *value == 0
}

/// Why a schedule began nothing the last time it was due.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Missed {
    /// The session it began before was still going, or waiting for the person.
    StillGoing,
    /// The scheduled time passed while asleep or stopped beyond the schedule's late window.
    Late,
    /// The pre-flight gate decided nothing needed to run.
    SkippedGate,
    /// Skipped because the computer was running on battery power.
    OnBattery,
    /// Automatically paused after consecutive failures.
    PausedAfterFailures,
    Failed {
        why: String,
    },
    /// A reason from a newer host.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostSettings {
    #[serde(default)]
    pub name: String,
    /// When the host last asked its agents whether they are signed in.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub checked_ms: u64,
    #[serde(default)]
    pub agents: Vec<AgentOffer>,
    #[serde(default)]
    pub updating: bool,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub taking: Option<String>,
    #[serde(default)]
    pub options: Vec<AgentOption>,
    #[serde(default)]
    pub commands: Vec<AgentCommand>,
    #[serde(default)]
    pub asking: bool,
    #[serde(default)]
    pub unheard: String,
    #[serde(default)]
    pub relays: String,
    #[serde(default)]
    pub tailnet: Vec<String>,
    /// Live system Tailscale status detected on this host (installed, running, IPs, MagicDNS name).
    #[serde(default, skip_serializing_if = "TailscaleStatus::is_empty")]
    pub tailscale: TailscaleStatus,
    /// Stable cryptographic host identifier (empty on older hosts or before `host.key` exists).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_id: String,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub unasked: bool,
    /// What Icebow tells each agent it starts here, piece by piece: none from a host too old to say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<Instruction>,
    /// The person's own words, told each agent after Icebow's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub own_words: String,
    /// Whether Guardian auto-review approves low-risk local dev commands and workspace edits
    /// without interrupting the person, while keeping hard gates on destructive/outward actions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guardian: bool,
    /// Whether this host prevents idle system sleep.
    #[serde(default)]
    pub keep_awake: KeepAwake,
    /// Whether this host also prevents the display from sleeping while `keep_awake` is active.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_display_awake: bool,
    /// Whether this host is actively holding an OS wake assertion right now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awake_now: bool,
    /// Whether this host is actively holding an OS display-wake assertion right now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub display_awake_now: bool,
    /// Whether paired devices may tunnel unprivileged localhost ports (e.g. dev servers) on this host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_tunnels: bool,
    /// Where this host opens Icebow in browsers, when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<crate::device::WebDoor>,
    /// The work it begins by itself, the next first: none from a host too old to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedules: Option<Vec<Schedule>>,
    /// Whether paused sessions automatically hand over to the next healthy agent in `failover_order`
    /// when their agent hits a usage limit (with a reset > 5 minutes away) or stops working.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_failover: bool,
    /// The context, in tokens, at which sessions of agents that take such a limit (Claude Code,
    /// Codex and Antigravity) compact. 0, the default, leaves it to the agent.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub compact_at: u64,
    /// Ordered list of agent IDs to try on failover. Empty means any installed healthy agent in
    /// default order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failover_order: Vec<String>,
    /// Whether sessions the person starts in an agent's own app (Claude Code or Codex, in a
    /// terminal or their desktop apps) keep coming into Icebow once they go quiet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bring_in_new: bool,
    /// How far bringing sessions in from the agents' own apps has come, while it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bringing: Option<Bringing>,
    /// Whether this host supports the plugin system (`false` when talking to an older host).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_plugins: bool,
    /// Installed host plugins and their commands, context sources, config schemas, and scorecards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<crate::PluginSummary>,
    /// Transient or failure status of cross-computer plugin reconciliation (keyed by plugin id).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub plugin_sync_states: std::collections::BTreeMap<String, crate::PluginSyncState>,
    /// First-party plugins bundled with this host that can be installed in one tap.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub built_in_plugins: Vec<crate::BuiltInPlugin>,
    /// Ordered `"<plugin>:<dock_id>"` keys pinned directly into the desktop sidebar footer (max 3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_dock: Vec<String>,
    /// Whether GitHub/Forge integration (sidebar entry, PR/CI chips, background polling, and agent prompts)
    /// is turned off on this host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub github_disabled: bool,
    /// Configured forge hosts and write-only token status (GitLab, self-hosted instances, etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forge_connections: Vec<crate::ForgeConnectionSummary>,
    /// Host-owned OAuth connection accounts (Google, Linear, Slack, etc.) with write-only status.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connectors: Vec<crate::ConnectorAccountSummary>,
    /// Browser sign-ins of the last few minutes that came back to this host and did not finish,
    /// by their `state`, with what went wrong.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub failed_sign_ins: std::collections::BTreeMap<String, String>,
    /// User-supplied OAuth client app configurations on this host (client secrets never leave Keychain).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth_apps: Vec<crate::OAuthAppSummary>,
    /// Built-in OAuth provider ids that have a bundled or environment-configured client ID ready
    /// for one-click browser sign-in without entering custom app credentials.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub builtin_oauth_providers: Vec<String>,
    /// Cross-device LWW sync snapshot for portable user configuration (roles + instructions).
    /// `None` when talking to an older host that does not support config sync yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_config: Option<SharedConfig>,
    /// When `unasked` auto-allow is on, whether agent-started sessions requesting a non-default
    /// model or option still pause at the approval card for review or swap.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub errand_defaults_only: bool,
    /// Stricter than `errand_defaults_only`, which is then on too: every session an agent starts
    /// pauses at that card, for the person to pick its provider, model and effort.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub errand_pick: bool,
    /// Whether `Auto` agent source prefers Icebow's managed copy over globally installed agents on PATH.
    /// Defaults to `false` (global installs are preferred by default).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefer_managed_agents: bool,
    /// Static hardware, OS, and coarse capability summary for this host machine.
    #[serde(default, skip_serializing_if = "MachineInfo::is_empty")]
    pub machine: MachineInfo,
    /// Outbound proxy configuration for this host (system, none, or custom URL + bypass list).
    #[serde(default, skip_serializing_if = "ProxySettings::is_default")]
    pub proxy: ProxySettings,
    /// Configured Rex servers reachable over built-in Tailscale and their live bridge status.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rex_hosts: Vec<RexHostStatus>,
    /// Maximum concurrent live sessions per team (`start_session` limit).
    #[serde(default = "default_team_max_live", skip_serializing_if = "is_default_team_max_live")]
    pub team_max_live: u32,
    /// Maximum automatic board wakes (mentions + host turn reports) between human inputs.
    #[serde(default = "default_team_max_wakes", skip_serializing_if = "is_default_team_max_wakes")]
    pub team_max_wakes: u32,
    /// Host local UTC offset in minutes (e.g. `780` for UTC+13, `-480` for UTC-8) so clients
    /// display and default host-local schedule dates accurately.
    #[serde(default, skip_serializing_if = "is_zero_i16")]
    pub tz_offset_mins: i16,
}

/// Default maximum live (non-settled/non-stopped) sessions per team.
pub const DEFAULT_TEAM_MAX_LIVE: u32 = 8;
/// Minimum configurable live sessions per team.
pub const MIN_TEAM_MAX_LIVE: u32 = 1;
/// Maximum configurable live sessions per team.
pub const MAX_TEAM_MAX_LIVE: u32 = 32;

/// Default maximum automatic board wakes (mentions + host turn reports) between human inputs.
pub const DEFAULT_TEAM_MAX_WAKES: u32 = 24;
/// Minimum configurable automatic board wakes between human inputs.
pub const MIN_TEAM_MAX_WAKES: u32 = 1;
/// Maximum configurable automatic board wakes between human inputs.
pub const MAX_TEAM_MAX_WAKES: u32 = 200;

fn default_team_max_live() -> u32 {
    DEFAULT_TEAM_MAX_LIVE
}

fn is_default_team_max_live(value: &u32) -> bool {
    *value == DEFAULT_TEAM_MAX_LIVE
}

fn default_team_max_wakes() -> u32 {
    DEFAULT_TEAM_MAX_WAKES
}

fn is_default_team_max_wakes(value: &u32) -> bool {
    *value == DEFAULT_TEAM_MAX_WAKES
}

impl HostSettings {
    pub fn agent_model_choice(&self) -> AgentModelChoice {
        AgentModelChoice::of_flags(self.errand_defaults_only, self.errand_pick)
    }

    /// Team/auto access policy for `id` (or agent display name), checking both `agents` and
    /// `shared_config` so synced policies hold even for providers only installed on a paired peer.
    pub fn provider_team_access(&self, id: &str) -> AgentTeamAccess {
        let from_offer = self
            .agents
            .iter()
            .find(|agent| agent.id == id || agent.name.eq_ignore_ascii_case(id))
            .map(|agent| agent.team_access)
            .unwrap_or_default();
        let from_shared = self
            .shared_config
            .as_ref()
            .and_then(|shared| shared.agents.team_access.get(id))
            .filter(|entry| entry.updated_ms > 0)
            .and_then(|entry| AgentTeamAccess::parse(&entry.text))
            .unwrap_or_default();
        from_offer.max(from_shared)
    }

    /// Whether `Auto` agent source prioritizes globally installed agents on PATH over Icebow's managed copy.
    pub fn prefers_global_agents(&self) -> bool {
        !self.prefer_managed_agents
    }

    /// The agent new sessions start with: the one the person picked or, while they have picked none
    /// and the host takes the first it finds, the one it takes.
    /// One the host was given as it started, by a command, stands as another agent.
    pub fn usual_agent(&self) -> String {
        if self.agent != AGENT_AUTO {
            return self.agent.clone();
        }
        let Some(taking) = self.taking.as_ref() else { return String::new() };
        let agent = self.agents.iter().find(|agent| agent.found && agent.name == *taking);
        agent.map_or_else(|| AGENT_CUSTOM.to_owned(), |agent| agent.id.clone())
    }
}

/// State of Icebow's built-in (`tsnet`) Tailscale node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddedTailscaleState {
    #[default]
    Off,
    Starting,
    NeedsLogin,
    NeedsMachineAuth,
    Running,
    Stopped,
    Error,
}

impl EmbeddedTailscaleState {
    pub fn is_off(&self) -> bool {
        *self == Self::Off
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "starting" => Self::Starting,
            "needs_login" => Self::NeedsLogin,
            "needs_machine_auth" => Self::NeedsMachineAuth,
            "running" => Self::Running,
            "stopped" => Self::Stopped,
            "error" => Self::Error,
            _ => Self::Off,
        }
    }
}

/// Live status of Icebow's built-in (`tsnet`) Tailscale node on a host or client.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EmbeddedTailscaleStatus {
    /// Whether the `icebow-tsnet` helper / embedded backend is available in this build.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub available: bool,
    /// Whether the user has enabled built-in Tailscale on this machine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enabled: bool,
    /// Current lifecycle state of the embedded `tsnet` node.
    #[serde(default, skip_serializing_if = "EmbeddedTailscaleState::is_off")]
    pub state: EmbeddedTailscaleState,
    /// Interactive browser sign-in URL when `state == NeedsLogin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    /// Tailscale IP addresses assigned to the embedded node.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ips: Vec<String>,
    /// MagicDNS hostname without a trailing dot (e.g. `icebow-rockymac.tail1234.ts.net`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    /// Tailnet display name (e.g. `tail1234.ts.net`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_name: Option<String>,
    /// Configured node hostname on the tailnet (defaults to `icebow-<machine>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Optional custom coordination server URL (e.g. Headscale).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_url: Option<String>,
    /// Last error message when `state == Error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl EmbeddedTailscaleStatus {
    pub fn is_running(&self) -> bool {
        self.enabled && self.state == EmbeddedTailscaleState::Running
    }
}

/// Optional parameters for signing in or reconfiguring Icebow's built-in Tailscale node.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TailscaleLoginRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
}

/// Another device currently visible on the built-in Tailscale tailnet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TailscalePeer {
    pub hostname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ips: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default)]
    pub online: bool,
}

/// System and built-in Tailscale status observed on a host.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TailscaleStatus {
    /// Whether system Tailscale appears to be installed on this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub installed: bool,
    /// Whether system Tailscale is currently connected and routing traffic.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub running: bool,
    /// System Tailscale IP addresses assigned to this computer (IPv4 `100.64.0.0/10` / IPv6 `fd7a:115c:a1e0::/48`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ips: Vec<String>,
    /// System MagicDNS hostname without a trailing dot (e.g. `rockypc.tail1234.ts.net`), when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    /// System tailnet display name (e.g. `example.ts.net`), when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet_name: Option<String>,
    /// Status of Icebow's built-in (`tsnet`) Tailscale node, when supported by the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedded: Option<EmbeddedTailscaleStatus>,
}

impl TailscaleStatus {
    pub fn is_empty(&self) -> bool {
        !self.installed
            && !self.running
            && self.ips.is_empty()
            && self.dns_name.is_none()
            && self.tailnet_name.is_none()
            && self.embedded.is_none()
    }

    /// Whether built-in Tailscale is currently enabled and taking precedence over system Tailscale.
    pub fn using_embedded(&self) -> bool {
        self.embedded.as_ref().is_some_and(|e| e.enabled)
    }

    /// Whether either built-in or system Tailscale is actively connected.
    pub fn effective_running(&self) -> bool {
        self.embedded.as_ref().is_some_and(EmbeddedTailscaleStatus::is_running) || self.running
    }
}

/// One GPU observed on a host machine.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MachineGpu {
    pub name: String,
    /// Dedicated VRAM in MiB when discrete/known (`0` for unified/shared memory).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub vram_mb: u64,
}

impl MachineGpu {
    fn summary(&self) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            return String::new();
        }
        if self.vram_mb >= 512 {
            let gb = (self.vram_mb + 512) / 1024;
            format!("{name} ({gb} GB)")
        } else {
            name.to_owned()
        }
    }
}

/// Static hardware, OS, and coarse capability summary for a host machine.
/// Intentionally excludes hardware serials, network identifiers, and live utilization metrics.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MachineInfo {
    /// OS family and version, e.g. `"macOS 15.4"`, `"Windows 11"`, `"Ubuntu 24.04"`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os_version: String,
    /// Normalized CPU architecture: `"arm64"`, `"x86_64"`, etc.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arch: String,
    /// CPU brand/model string, e.g. `"Apple M3 Max"` or `"AMD Ryzen 9 7950X"`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cpu: String,
    /// Logical CPU core count.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub cores: u32,
    /// Total physical RAM in MiB.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub memory_mb: u64,
    /// Detected GPUs (discrete or primary integrated/Apple Silicon).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<MachineGpu>,
    /// Coarse local capabilities (e.g. `"cuda"`, `"docker"`, `"ios-sim"`, `"android-emu"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// Short user-authored note for this computer (e.g. `"CUDA workstation"`, `"on battery"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl MachineInfo {
    pub fn is_empty(&self) -> bool {
        self.os_version.is_empty()
            && self.arch.is_empty()
            && self.cpu.is_empty()
            && self.cores == 0
            && self.memory_mb == 0
            && self.gpus.is_empty()
            && self.capabilities.is_empty()
            && self.note.is_empty()
    }

    /// Compact, single-line hardware & OS summary suitable for `list_computers`, the agent
    /// system prompt, and Settings. Falls back to `fallback_system` (e.g. `"macOS"`) when talking
    /// to an older host that does not report `MachineInfo`.
    pub fn summary(&self, fallback_system: &str) -> String {
        let mut parts = Vec::new();

        let os = if self.os_version.trim().is_empty() { fallback_system.trim() } else { self.os_version.trim() };
        let arch = self.arch.trim();
        match (os.is_empty(), arch.is_empty()) {
            (false, false) => parts.push(format!("{os}, {arch}")),
            (false, true) => parts.push(os.to_owned()),
            (true, false) => parts.push(arch.to_owned()),
            (true, true) => {}
        }

        let cpu = self.cpu.trim();
        let core_word = if self.cores == 1 { "core" } else { "cores" };
        match (cpu.is_empty(), self.cores > 0) {
            (false, true) => parts.push(format!("{cpu} ({} {core_word})", self.cores)),
            (false, false) => parts.push(cpu.to_owned()),
            (true, true) => parts.push(format!("{} {core_word}", self.cores)),
            (true, false) => {}
        }

        if self.memory_mb >= 512 {
            let gb = (self.memory_mb + 512) / 1024;
            parts.push(format!("{gb} GB RAM"));
        } else if self.memory_mb > 0 {
            parts.push(format!("{} MB RAM", self.memory_mb));
        }

        let gpus: Vec<String> = self.gpus.iter().map(MachineGpu::summary).filter(|s| !s.is_empty()).collect();
        if !gpus.is_empty() {
            parts.push(gpus.join(", "));
        }

        if parts.is_empty() { "?".to_owned() } else { parts.join(" \u{b7} ") }
    }
}

/// How far bringing sessions in has come: `done` of `of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Bringing {
    pub done: u32,
    pub of: u32,
}

/// A folder where an agent's own app kept sessions Icebow does not have yet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeptFolder {
    pub folder: String,
    /// When its app last wrote to the newest of them.
    pub newest_ms: u64,
    /// How many each agent's app kept there, the most first.
    pub agents: Vec<KeptBy>,
}

impl KeptFolder {
    pub fn sessions(&self) -> u32 {
        self.agents.iter().map(|by| by.sessions).sum()
    }
}

/// How many sessions one agent's app kept in a folder.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeptBy {
    /// The id of the agent that takes them up again in Icebow, and its name.
    pub agent: String,
    pub name: String,
    pub sessions: u32,
}

/// One piece of what Icebow tells each agent it starts on a host, after the agent's own system
/// prompt.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Instruction {
    pub id: String,
    pub name: String,
    /// The sessions it is told to, when not every one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goes_to: String,
    /// Icebow's own words.
    #[serde(default)]
    pub icebows: String,
    /// What the person put in their place; `None` while they keep Icebow's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yours: Option<String>,
    /// Whether the person may turn it off or put their own words in its place: not in what says
    /// how Icebow works.
    #[serde(default)]
    pub changeable: bool,
    /// The person turned it off, so agents are told nothing of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// The person removed this template from their list; agents are told nothing of it until
    /// restored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// Icebow's words for it changed since the person put theirs in its place.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
}

fn is_zero(ms: &u64) -> bool {
    *ms == 0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_i16(v: &i16) -> bool {
    *v == 0
}

#[cfg(test)]
mod option_tests {
    use super::*;

    #[test]
    fn active_option_name_ignores_foreign_provider_override_and_falls_back_to_valid_choice() {
        let agy_model = AgentOption {
            id: "model".into(),
            name: "Model".into(),
            about: String::new(),
            category: "model".into(),
            choices: vec![
                OptionChoice { value: "gemini-pro".into(), name: "Gemini Pro".into(), about: String::new() },
                OptionChoice { value: "gemini-flash".into(), name: "Gemini Flash".into(), about: String::new() },
            ],
            current: "gemini-pro".into(),
            chosen: "gemini-flash".into(),
        };
        let foreign = vec![Chosen { id: "model".into(), value: "sonnet".into() }];
        assert_eq!(active_option_name(&agy_model, &foreign), "Gemini Flash");

        let with_foreign_stored = AgentOption { chosen: "sonnet".into(), ..agy_model.clone() };
        assert_eq!(active_option_name(&with_foreign_stored, &foreign), "Gemini Pro");

        let valid = vec![Chosen { id: "model".into(), value: "gemini-pro".into() }];
        assert_eq!(active_option_name(&agy_model, &valid), "Gemini Pro");
    }
}

#[cfg(test)]
mod tests;
